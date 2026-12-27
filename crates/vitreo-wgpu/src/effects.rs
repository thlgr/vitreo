use super::cache::ShadowKey;
use super::draw::{draw_effect, draw_effect_replace, Draw, DrawCtx, EffectPass, MAX_EFFECT_PIXELS};
use super::shader::{Instance, Sampling, Shader, Texture};
use vitreo_core::render::support::{
    blur_support, halved_blur_boxes, halved_roi, joined_boxes, scaled_blur_radii, shadow_shape, target_local,
};
use vitreo_core::render::{Error, Filter, Status};
use vitreo_core::Rect;

#[derive(Debug, PartialEq)]
enum BlurPath {
    Quarter([i32; 3]),
    Half(&'static [i32]),
    Full(i32),
}

fn choose_blur(bounds: Rect, visible: Rect, blur: i32) -> (BlurPath, Rect) {
    if blur >= 12 && bounds.w >= 8 && bounds.h >= 8 {
        let radii = scaled_blur_radii(blur);
        let support = (radii.iter().sum::<i32>() + 1) * 4 + 4;
        let roi = bounds.intersect(visible.inflate(support));
        if roi.w >= 8 && roi.h >= 8 {
            return (BlurPath::Quarter(radii), roi);
        }
    }
    let radius = (blur as f32 * 0.56).round().max(1.0) as i32;
    if let Some(boxes) = halved_blur_boxes(radius) {
        let roi = halved_roi(bounds, visible, 2 * boxes.iter().sum::<i32>() + 2);
        return (BlurPath::Half(boxes), roi);
    }
    (BlurPath::Full(radius), bounds.intersect(visible.inflate(radius * 3)))
}

impl Draw {
    fn draw_full_surface(
        ctx: &mut DrawCtx<'_>,
        item: Instance,
        target: &Texture,
        shader: Shader,
        source: &Texture,
        sampling: Sampling,
    ) {
        let effect = EffectPass { shader, source, auxiliary: None, sampling };
        draw_effect_replace(ctx, item, target, effect);
    }

    pub(super) fn backdrop(&mut self, ctx: &mut DrawCtx<'_>, rect: Rect, blur: i32, radius: i32) -> Status {
        if blur <= 0 || rect.w <= 0 || rect.h <= 0 {
            return Ok(());
        }
        self.flush_batch(ctx);
        let bounds = rect.intersect(self.backdrop_source(ctx.scene).bounds());
        let visible = bounds.intersect(self.clip);
        if visible.w <= 0 || visible.h <= 0 {
            return Ok(());
        }
        let (path, roi) = choose_blur(bounds, visible, blur);
        if i64::from(roi.w) * i64::from(roi.h) > MAX_EFFECT_PIXELS {
            return Err(Error::OutOfMemory);
        }
        match path {
            BlurPath::Quarter(radii) => self.backdrop_quarter(ctx, rect, roi, radii, radius),
            BlurPath::Half(boxes) => self.backdrop_half(ctx, rect, roi, radius, boxes),
            BlurPath::Full(blur_radius) => self.backdrop_full(ctx, rect, roi, radius, blur_radius),
        }
    }

    fn backdrop_full(&mut self, ctx: &mut DrawCtx<'_>, rect: Rect, roi: Rect, radius: i32, blur_radius: i32) -> Status {
        // Rounded corners on the scene need the unblurred source at the end; otherwise reuse it as scratch.
        let keeps_source = radius > 0 && self.layer.is_none();
        let size = (roi.w as u32, roi.h as u32);
        let source = self.acquire_surface(ctx, size)?;
        let a = self.acquire_surface(ctx, size)?;
        let b = if keeps_source { self.acquire_surface(ctx, size)? } else { source };
        ctx.frame.copy(self.backdrop_source(ctx.scene), roi, self.surfaces.get(source), 0, 0);
        let blurred = self.blur_three_passes(ctx, source, a, b, blur_radius);
        self.composite_backdrop(ctx, rect, radius, roi, blurred, source);
        for index in [source, a, b] {
            self.surfaces.release(index);
        }
        Ok(())
    }

    // Half-resolution blur aligned to the box's corner so partial repaints match full repaints.
    fn backdrop_half(&mut self, ctx: &mut DrawCtx<'_>, rect: Rect, roi: Rect, radius: i32, boxes: &[i32]) -> Status {
        let half = ((roi.w as u32).div_ceil(2), (roi.h as u32).div_ceil(2));
        let full = (half.0 * 2, half.1 * 2);
        let under_size = self.backdrop_source(ctx.scene).size;
        let covers_all = roi.x == 0 && roi.y == 0 && (roi.w as u32, roi.h as u32) == under_size;
        let needs_copy = !(covers_all && self.layer.is_some());
        let a = self.acquire_surface(ctx, half)?;
        let b = self.acquire_surface(ctx, half)?;
        let source = if needs_copy { Some(self.acquire_surface(ctx, full)?) } else { None };
        let (halve, from) = match source {
            Some(source) => {
                let copy = self.surfaces.get(source);
                copy_padded_roi(ctx, self.backdrop_source(ctx.scene), roi, copy);
                (Instance::halve(self.surfaces.get(a).bounds(), None), copy)
            }
            None => {
                let uv_extent = [full.0 as f32 / under_size.0 as f32, full.1 as f32 / under_size.1 as f32];
                (Instance::halve(self.surfaces.get(a).bounds(), Some(uv_extent)), self.backdrop_source(ctx.scene))
            }
        };
        Self::draw_full_surface(ctx, halve, self.surfaces.get(a), Shader::Halve, from, Sampling::Mirror);
        self.blur_radii(ctx, a, b, boxes);
        let area = Rect { w: full.0 as i32, h: full.1 as i32, ..roi };
        self.composite_backdrop(ctx, rect, radius, area, a, source.unwrap_or(a));
        for index in [Some(a), Some(b), source].into_iter().flatten() {
            self.surfaces.release(index);
        }
        Ok(())
    }

    fn composite_backdrop(
        &self,
        ctx: &mut DrawCtx<'_>,
        rect: Rect,
        radius: i32,
        area: Rect,
        blurred: usize,
        original: usize,
    ) {
        let origin = self.origin();
        let layered = self.layer.is_some();
        let item = Instance::composite_backdrop(target_local(rect, origin), radius, target_local(area, origin), layered);
        let effect = EffectPass {
            shader: if layered { Shader::CompositeOver } else { Shader::Composite },
            source: self.surfaces.get(blurred),
            auxiliary: Some(self.surfaces.get(original)),
            sampling: Sampling::Linear,
        };
        let target = self.target(ctx.scene);
        draw_effect(ctx, &[item], target, target_local(self.clip, origin), effect);
    }

    fn backdrop_quarter(
        &mut self,
        ctx: &mut DrawCtx<'_>,
        rect: Rect,
        roi: Rect,
        radii: [i32; 3],
        radius: i32,
    ) -> Status {
        let support = radii.iter().sum::<i32>() + 1;
        let grid_x = roi.x.div_euclid(4) - support;
        let grid_y = roi.y.div_euclid(4) - support;
        let grid_right = (roi.x + roi.w + 3).div_euclid(4) + support;
        let grid_bottom = (roi.y + roi.h + 3).div_euclid(4) + support;
        // Rounding to multiples of 32 improves surface pool reuse across slight size changes.
        let size = (
            ((grid_right - grid_x) as u32).next_multiple_of(32),
            ((grid_bottom - grid_y) as u32).next_multiple_of(32),
        );
        let a = self.acquire_surface(ctx, size)?;
        let b = self.acquire_surface(ctx, size)?;
        let small = self.surfaces.get(a);
        let grid_start = [(grid_x * 4 - roi.x) as f32, (grid_y * 4 - roi.y) as f32];
        let downsample = Instance::downsample(small.bounds(), grid_start, roi);
        Self::draw_full_surface(ctx, downsample, small, Shader::Downsample, self.backdrop_source(ctx.scene), Sampling::Linear);
        self.blur_radii(ctx, a, b, &radii);
        let origin = self.origin();
        let grid_offset = [grid_x as f32 - origin.x as f32 / 4.0, grid_y as f32 - origin.y as f32 / 4.0];
        let item = Instance::composite_scaled_backdrop(target_local(rect, origin), radius, roi, grid_offset);
        let effect = EffectPass {
            shader: Shader::CompositeOver,
            source: self.surfaces.get(a),
            auxiliary: None,
            sampling: Sampling::Linear,
        };
        let target = self.target(ctx.scene);
        draw_effect(ctx, &[item], target, target_local(self.clip, origin), effect);
        self.surfaces.release(b);
        self.surfaces.release(a);
        Ok(())
    }

    pub(super) fn shadow(
        &mut self,
        ctx: &mut DrawCtx<'_>,
        rect: Rect,
        rgb: u32,
        alpha: f32,
        blur: i32,
        radius: i32,
        offset: [i32; 2],
        spread: i32,
        inset: bool,
    ) -> Status {
        if alpha <= 0.0 || rect.w <= 0 || rect.h <= 0 {
            return Ok(());
        }
        let support = blur_support(blur);
        let radius = radius.max(0).min(rect.w / 2).min(rect.h / 2);
        let (cast, shape_radius) = shadow_shape(rect, radius, offset, spread, inset);
        let empty = cast.w == 0 || cast.h == 0;
        if empty && !inset {
            return Ok(());
        }
        let bounds = if empty { collapsed_inset_bounds(rect) } else { cast.inflate(support) };
        let roi = if inset { rect } else { bounds }.intersect(self.clip);
        if roi.w <= 0 || roi.h <= 0 {
            return Ok(());
        }
        let mut item = Instance::shadow(rgb, alpha, bounds, roi, rect, radius, inset);
        if support == 0 || empty {
            item.p2[1] = shape_radius as f32;
            self.push_instance(ctx, item);
            return Ok(());
        }
        // After three box passes, the middle row and column are constant and can be nine-sliced.
        let compact = 2 * (2 * i64::from(support) + i64::from(shape_radius)) + 1;
        let width = (i64::from(cast.w) + i64::from(support) * 2).min(compact);
        let height = (i64::from(cast.h) + i64::from(support) * 2).min(compact);
        if width * height > MAX_EFFECT_PIXELS {
            return Err(Error::OutOfMemory);
        }
        let size = (width as u32, height as u32);
        let key = ShadowKey { width: size.0, height: size.1, blur, shape_radius };
        item.p2[0] = size.0 as f32;
        item.p2[1] = size.1 as f32;
        if let Some(mask) = self.shadows.get(key) {
            self.queue_shadow(ctx, item, &mask);
            return Ok(());
        }
        self.render_and_queue_shadow(ctx, item, key, size, support)
    }

    fn render_and_queue_shadow(
        &mut self,
        ctx: &mut DrawCtx<'_>,
        item: Instance,
        key: ShadowKey,
        size: (u32, u32),
        support: i32,
    ) -> Status {
        let mask = self.acquire_surface(ctx, size)?;
        let a = self.acquire_surface(ctx, size)?;
        let b = self.acquire_surface(ctx, size)?;
        ctx.frame.clear(self.surfaces.get(mask), [0; 4]);
        let inner = Rect { x: support, y: support, w: size.0 as i32 - support * 2, h: size.1 as i32 - support * 2 };
        self.draw_mask_shape(ctx, Instance::fill(inner, 0xffffff, 1.0, key.shape_radius), mask);
        let blurred = self.blur_three_passes(ctx, mask, a, b, (support / 3).max(1));
        let bytes = size.0 as usize * size.1 as usize * 4;
        if self.shadows.fits_budget(bytes) {
            while let Some(evicted) = self.shadows.evict_one_for(bytes) {
                self.unbind_texture(ctx, evicted.serial);
            }
            let texture = self.surfaces.remove(blurred);
            self.queue_shadow(ctx, item, &texture);
            self.shadows.insert(key, texture, bytes);
        } else {
            let texture = self.surfaces.get(blurred).clone();
            self.queue_shadow(ctx, item, &texture);
            // Uncached mask returns to the pool immediately, so flush before another effect overwrites it.
            self.unbind_texture(ctx, texture.serial);
        }
        for index in [mask, a, b] {
            self.surfaces.release(index);
        }
        Ok(())
    }

    fn queue_shadow(&mut self, ctx: &mut DrawCtx<'_>, mut item: Instance, mask: &Texture) {
        self.set_filter(ctx, Filter::Linear);
        item.page = self.bind_loose_slot(ctx, mask);
        self.push_instance(ctx, item);
    }

    fn blur_three_passes(&self, ctx: &mut DrawCtx<'_>, source: usize, a: usize, b: usize, radius: i32) -> usize {
        if let Some((middle, pairs)) = joined_boxes(&[radius; 3]) {
            self.kernel_axis(ctx, source, a, [1.0, 0.0], middle, &pairs);
            self.kernel_axis(ctx, a, b, [0.0, 1.0], middle, &pairs);
            return b;
        }
        self.blur_axis(ctx, source, a, [1.0, 0.0], radius);
        self.blur_axis(ctx, a, b, [0.0, 1.0], radius);
        for _ in 0..2 {
            self.blur_axis(ctx, b, a, [1.0, 0.0], radius);
            self.blur_axis(ctx, a, b, [0.0, 1.0], radius);
        }
        b
    }

    fn blur_radii(&self, ctx: &mut DrawCtx<'_>, a: usize, b: usize, radii: &[i32]) {
        if let Some((middle, pairs)) = joined_boxes(radii) {
            self.kernel_axis(ctx, a, b, [1.0, 0.0], middle, &pairs);
            self.kernel_axis(ctx, b, a, [0.0, 1.0], middle, &pairs);
            return;
        }
        for &radius in radii {
            self.blur_axis(ctx, a, b, [1.0, 0.0], radius);
            self.blur_axis(ctx, b, a, [0.0, 1.0], radius);
        }
    }

    fn kernel_axis(
        &self,
        ctx: &mut DrawCtx<'_>,
        from: usize,
        to: usize,
        axis: [f32; 2],
        middle: f32,
        pairs: &[[f32; 2]; 6],
    ) {
        let target = self.surfaces.get(to);
        let step = [axis[0] / target.size.0 as f32, axis[1] / target.size.1 as f32];
        let item = Instance::kernel_blur(target.bounds(), step, middle, pairs);
        Self::draw_full_surface(ctx, item, target, Shader::KernelBlur, self.surfaces.get(from), Sampling::Mirror);
    }

    fn blur_axis(&self, ctx: &mut DrawCtx<'_>, from: usize, to: usize, axis: [f32; 2], radius: i32) {
        let target = self.surfaces.get(to);
        let item = Instance::box_blur(target.bounds(), axis, radius);
        Self::draw_full_surface(ctx, item, target, Shader::BoxBlur, self.surfaces.get(from), Sampling::Mirror);
    }
}

// Repeat the last row/column when an odd ROI ends on half a 2x2 cell.
fn copy_padded_roi(ctx: &mut DrawCtx<'_>, source: &Texture, roi: Rect, target: &Texture) {
    let (last_x, last_y) = (roi.x + roi.w - 1, roi.y + roi.h - 1);
    let (odd_w, odd_h) = (roi.w % 2 == 1, roi.h % 2 == 1);
    let parts = [
        (true, roi, 0, 0),
        (odd_w, Rect { x: last_x, y: roi.y, w: 1, h: roi.h }, roi.w, 0),
        (odd_h, Rect { x: roi.x, y: last_y, w: roi.w, h: 1 }, 0, roi.h),
        (odd_w && odd_h, Rect { x: last_x, y: last_y, w: 1, h: 1 }, roi.w, roi.h),
    ];
    for (needed, part, dst_x, dst_y) in parts {
        if needed {
            ctx.frame.copy(source, part, target, dst_x, dst_y);
        }
    }
}

// Shrink equally on both axes until a side collapses, matching the shader's uniform delta reconstruction.
fn collapsed_inset_bounds(rect: Rect) -> Rect {
    rect.inflate(-(rect.w.min(rect.h) + 1) / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backdrop_takes_the_smallest_copy_its_blur_allows() {
        let bounds = Rect { x: 0, y: 0, w: 200, h: 100 };
        let path = |bounds, blur| choose_blur(bounds, bounds, blur).0;
        assert_eq!(path(bounds, 1), BlurPath::Full(1));
        assert!(matches!(path(bounds, 4), BlurPath::Half(_)));
        assert!(matches!(path(bounds, 11), BlurPath::Half(_)));
        assert!(matches!(path(bounds, 12), BlurPath::Quarter(_)));
        let thin = Rect { h: 7, ..bounds };
        assert_eq!(path(thin, 40), BlurPath::Full(22));
    }

    #[test]
    fn a_blur_reads_as_far_past_what_shows_as_it_reaches() {
        let bounds = Rect { x: 0, y: 0, w: 200, h: 100 };
        let (_, roi) = choose_blur(bounds, Rect { x: 50, y: 0, w: 10, h: 10 }, 1);
        assert_eq!((roi.x, roi.y, roi.w, roi.h), (47, 0, 16, 13));
    }

    #[test]
    fn a_hole_that_is_gone_leaves_the_box_whole() {
        for (w, h) in [(24, 20), (7, 30), (1, 1)] {
            let rect = Rect { x: 5, y: 9, w, h };
            let bounds = collapsed_inset_bounds(rect);
            assert!(bounds.w <= 0 || bounds.h <= 0);
            assert_eq!(rect.w - bounds.w, rect.h - bounds.h);
        }
    }
}
