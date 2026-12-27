use super::cache::{rgba_bytes, BindGroupCache, BindGroupKey, ShadowCache, SurfacePool};
use super::frame::Frame;
use super::gpu::{Gpu, Metric};
use super::pages::Pages;
use super::shader::{
    kind, Instance, RadialSide, Sampling, Shader, Texture, TextureKind, LOOSE_SLOTS, PAGE_GLYPHS, PAGE_LOOSE,
    PAGE_PICTURES,
};
use std::time::Instant;
use vitreo_core::idhash::IdMap;
use vitreo_core::render::support::{
    corner_squares, native_scalar, reaches_corner, render_color, rounds, target_local, Drawn,
};
use vitreo_core::render::{
    self, Color, Error, Filter, Glyph, GlyphKind, Id, LcdParams, Load, Pixels, Status,
};
use vitreo_core::Rect;

const BATCH_CAPACITY: usize = 1024;
const LARGE_PICTURE_PIXELS: i64 = 256 * 256;
pub(super) const MAX_EFFECT_PIXELS: i64 = 16 * 1024 * 1024;

pub(crate) enum TextureStorage {
    Loose(Texture),
    GlyphPage(u32),
    PicturePage(u32),
}

pub(crate) struct Resource {
    pub storage: TextureStorage,
    pub size: (u32, u32),
    pub is_mask: bool,
}

pub(crate) struct DrawCtx<'a> {
    pub gpu: &'a Gpu,
    pub frame: &'a mut Frame,
    pub scene: &'a Texture,
    pub resources: &'a IdMap<Id, Resource>,
    pub glyphs: &'a Pages,
    pub pictures: &'a Pages,
}

pub(super) struct EffectPass<'a> {
    pub(super) shader: Shader,
    pub(super) source: &'a Texture,
    pub(super) auxiliary: Option<&'a Texture>,
    pub(super) sampling: Sampling,
}

pub(super) struct Layer {
    texture: Texture,
    bounds: Rect,
    opaque: bool,
}

struct RoundedClip {
    underlay: usize,
    rect: Rect,
    roi: Rect,
    radius: i32,
}

struct ClipFrame {
    prior: Rect,
    within_single_region: bool,
    rounded: Option<RoundedClip>,
}

pub(crate) struct Draw {
    items: Vec<Instance>,
    loose: Vec<Texture>,
    nearest: bool,
    last_loose: Option<u64>,
    groups: BindGroupCache<wgpu::BindGroup>,
    pub(super) clip: Rect,
    pub(super) layer: Option<Layer>,
    regions: Vec<Rect>,
    clips: Vec<ClipFrame>,
    pub(super) surfaces: SurfacePool<Texture>,
    pub(super) shadows: ShadowCache,
}

impl Draw {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            loose: Vec::new(),
            nearest: false,
            last_loose: None,
            groups: BindGroupCache::new(),
            clip: Rect { x: 0, y: 0, w: 0, h: 0 },
            layer: None,
            regions: Vec::new(),
            clips: Vec::new(),
            surfaces: SurfacePool::new(),
            shadows: ShadowCache::new(),
        }
    }

    pub fn pass(&mut self, ctx: &mut DrawCtx<'_>, target: Option<&Texture>, opaque: bool, pass: Drawn<'_>) -> Status {
        let bounds = match target {
            Some(texture) => Rect { x: pass.origin[0], y: pass.origin[1], ..texture.bounds() },
            None => ctx.scene.bounds(),
        };
        let mut regions = std::mem::take(&mut self.regions);
        collect_damage_regions(pass.damage, pass.origin, bounds, &mut regions);
        let mut result = Ok(());
        if !regions.is_empty() {
            if let Some(texture) = target {
                self.flush_batch(ctx);
                self.layer = Some(Layer { texture: texture.clone(), bounds, opaque });
            }
            result = self.execute(ctx, &regions, pass);
            if result.is_err() {
                self.discard();
            } else if target.is_some() {
                self.flush_batch(ctx);
                self.layer = None;
            }
        }
        self.regions = regions;
        result
    }

    fn execute(&mut self, ctx: &mut DrawCtx<'_>, regions: &[Rect], pass: Drawn<'_>) -> Status {
        if let Load::Clear(color) = pass.load {
            for &region in regions {
                self.clear_rect(ctx, region, color);
            }
        }
        let single_region = regions.len() == 1;
        let mut active_clip = regions.iter().skip(1).fold(regions[0], |a, b| a.union(*b));
        let mut within_single_region = single_region || regions.iter().any(|region| region.contains_rect(active_clip));
        for (index, op) in pass.draws.iter().enumerate() {
            match op {
                render::Draw::PushClip { rect, radius } => {
                    let rect = rect.to_pixel_rect();
                    let radius = native_scalar(radius);
                    let next_clip = active_clip.intersect(rect);
                    let rounded = if next_clip.w > 0
                        && next_clip.h > 0
                        && rounds(rect, radius, next_clip)
                        && reaches_corner(pass.draws.after(index + 1), rect, radius, next_clip)
                    {
                        self.clip = active_clip;
                        self.begin_rounded_clip(ctx, rect, radius)?
                    } else {
                        None
                    };
                    self.clips.push(ClipFrame { prior: active_clip, within_single_region, rounded });
                    active_clip = next_clip;
                    within_single_region =
                        single_region || regions.iter().any(|region| region.contains_rect(active_clip));
                }
                render::Draw::PopClip => {
                    let frame = self.clips.pop().ok_or(Error::InvalidArgument("unbalanced clip stack"))?;
                    if let Some(rounded) = frame.rounded {
                        self.end_rounded_clip(ctx, rounded)?;
                    }
                    active_clip = frame.prior;
                    within_single_region = frame.within_single_region;
                }
                _ if active_clip.w <= 0 || active_clip.h <= 0 => {}
                draw if within_single_region => self.paint(ctx, active_clip, draw)?,
                draw => {
                    for &region in regions {
                        let clip = active_clip.intersect(region);
                        if clip.w > 0 && clip.h > 0 {
                            self.paint(ctx, clip, draw)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn paint(&mut self, ctx: &mut DrawCtx<'_>, clip: Rect, draw: render::Draw<'_>) -> Status {
        self.clip = clip;
        match draw {
            render::Draw::Fill { rect, radius, color } => {
                let (rgb, alpha) = render_color(color);
                self.draw_fill(ctx, rect.to_pixel_rect(), rgb, alpha, native_scalar(radius));
            }
            render::Draw::Stroke { rect, radius, width, color } => {
                let (rgb, alpha) = render_color(color);
                self.draw_stroke(ctx, rect.to_pixel_rect(), rgb, alpha, native_scalar(radius), native_scalar(width));
            }
            render::Draw::Wedge { rect, start_rad, end_rad, color } => {
                let (rgb, alpha) = render_color(color);
                self.draw_wedge(ctx, rect.to_pixel_rect(), start_rad, end_rad, rgb, alpha);
            }
            render::Draw::Radial { rect, area, radius, stops } => {
                self.draw_radial(ctx, rect, area, radius, stops);
            }
            render::Draw::Text { glyphs, color, lcd } => {
                self.draw_text(ctx, glyphs, color, lcd.copied().unwrap_or_default())?;
            }
            render::Draw::Image { id, src, dst, filter, opacity, tint, invert } => {
                let resource = ctx
                    .resources
                    .get(&id)
                    .ok_or(Error::InvalidArgument("image texture is unavailable"))?;
                self.draw_image(ctx, resource, src, dst, filter, opacity, tint, invert);
            }
            render::Draw::Shadow { rect, radius, offset, blur, spread, inset, color } => {
                let (rgb, alpha) = render_color(color);
                self.shadow(
                    ctx,
                    rect.to_pixel_rect(),
                    rgb,
                    alpha,
                    native_scalar(blur),
                    native_scalar(radius),
                    [native_scalar(offset[0]), native_scalar(offset[1])],
                    native_scalar(spread),
                    inset,
                )?;
            }
            render::Draw::Backdrop { rect, radius, blur } => {
                self.backdrop(ctx, rect.to_pixel_rect(), native_scalar(blur), native_scalar(radius))?;
            }
            render::Draw::PushClip { .. } | render::Draw::PopClip => {}
        }
        Ok(())
    }

    fn draw_fill(&mut self, ctx: &mut DrawCtx<'_>, rect: Rect, rgb: u32, alpha: f32, radius: i32) {
        if alpha <= 0.0 || rect.w <= 0 || rect.h <= 0 {
            return;
        }
        self.push_instance(ctx, Instance::fill(rect, rgb, alpha, radius));
    }

    fn draw_stroke(&mut self, ctx: &mut DrawCtx<'_>, rect: Rect, rgb: u32, alpha: f32, radius: i32, width: i32) {
        if width <= 0 || rect.w <= 0 || rect.h <= 0 || alpha <= 0.0 {
            return;
        }
        self.push_instance(ctx, Instance::stroke(rect, rgb, alpha, radius, width));
    }

    fn draw_wedge(&mut self, ctx: &mut DrawCtx<'_>, rect: Rect, start_rad: f32, end_rad: f32, rgb: u32, alpha: f32) {
        if rect.w <= 0 || rect.h <= 0 || alpha <= 0.0 {
            return;
        }
        self.push_instance(ctx, Instance::wedge(rect, rgb, alpha, start_rad, end_rad));
    }

    fn draw_radial(
        &mut self,
        ctx: &mut DrawCtx<'_>,
        rect: render::Rect,
        area: render::Rect,
        radius: f32,
        stops: &[(f32, Color)],
    ) {
        let (Some(&first), Some(&last)) = (stops.first(), stops.last()) else { return };
        if rect.w <= 0.0 || rect.h <= 0.0 || area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let rect_f = [rect.x, rect.y, rect.w, rect.h];
        let area_f = [area.x, area.y, area.w, area.h];
        if let &[start, end] = stops {
            if start.1[3] == 255 && end.1[3] == 255 && area.w >= 1.0 && area.h >= 1.0 {
                self.push_instance(ctx, Instance::radial_two_stop(rect_f, area_f, radius, start, end));
                return;
            }
        }
        self.push_instance(ctx, Instance::radial_segment(rect_f, area_f, radius, first, first, RadialSide::BeforeFirst));
        for pair in stops.windows(2) {
            if pair[0].0 < pair[1].0 {
                self.push_instance(ctx, Instance::radial_segment(rect_f, area_f, radius, pair[0], pair[1], RadialSide::Between));
            }
        }
        self.push_instance(ctx, Instance::radial_segment(rect_f, area_f, radius, last, last, RadialSide::AfterLast));
    }

    fn draw_text(&mut self, ctx: &mut DrawCtx<'_>, glyphs: &[Glyph], color: Color, params: LcdParams) -> Status {
        let mut cached_atlas: Option<(Id, &Resource)> = None;
        for glyph in glyphs {
            let resource = match cached_atlas {
                Some((id, resource)) if id == glyph.atlas => resource,
                _ => {
                    let resource = ctx
                        .resources
                        .get(&glyph.atlas)
                        .ok_or(Error::InvalidArgument("text atlas is unavailable"))?;
                    cached_atlas = Some((glyph.atlas, resource));
                    resource
                }
            };
            self.draw_glyph(ctx, resource, glyph, color, params);
        }
        Ok(())
    }

    fn draw_image(
        &mut self,
        ctx: &mut DrawCtx<'_>,
        resource: &Resource,
        src: Pixels,
        dst: render::Rect,
        filter: Filter,
        opacity: f32,
        tint: Option<Color>,
        invert: f32,
    ) {
        if dst.w <= 0.0 || dst.h <= 0.0 || opacity <= 0.0 {
            return;
        }
        self.set_filter(ctx, filter);
        let rect = dst.to_pixel_rect();
        let (rgb, tint_alpha) = tint.map_or((0xffffff, 1.0), render_color);
        let mut item = Instance::picture(
            rect,
            rgb,
            opacity * tint_alpha,
            invert,
            src,
            resource.size,
            resource.is_mask,
            tint.is_some(),
        );
        let shown = rect.intersect(self.clip);
        let is_large = i64::from(shown.w) * i64::from(shown.h) >= LARGE_PICTURE_PIXELS;
        let is_plain = tint.is_none() && invert <= 0.0 && !resource.is_mask;
        if let (TextureStorage::Loose(source), true) = (&resource.storage, is_large && is_plain) {
            self.flush_batch(ctx);
            if let Some(item) = self.clip_and_localize(item) {
                let target = self.target(ctx.scene);
                let sampling = if self.nearest { Sampling::Nearest } else { Sampling::Linear };
                let effect = EffectPass { shader: Shader::Picture, source, auxiliary: None, sampling };
                draw_effect(ctx, &[item], target, target.bounds(), effect);
            }
            return;
        }
        item.page = self.bind_page(ctx, &resource.storage);
        self.push_instance(ctx, item);
    }

    fn draw_glyph(&mut self, ctx: &mut DrawCtx<'_>, resource: &Resource, glyph: &Glyph, color: Color, params: LcdParams) {
        let Glyph { src, dst, kind: glyph_kind, .. } = *glyph;
        if glyph_kind == GlyphKind::Color {
            let opacity = f32::from(color[3]) / 255.0;
            return self.draw_image(ctx, resource, src, dst, Filter::Linear, opacity, None, 0.0);
        }
        let rect = dst.to_pixel_rect();
        let visible = rect.intersect(self.clip);
        let (rgb, alpha) = render_color(color);
        if visible.w <= 0 || visible.h <= 0 || alpha <= 0.0 {
            return;
        }
        let page = self.bind_page(ctx, &resource.storage);
        let src_origin = [src.x + visible.x - rect.x, src.y + visible.y - rect.y];
        let item = Instance::glyph(visible, rgb, page, src_origin, resource.is_mask, params);
        self.push_instance(ctx, item);
    }

    fn bind_page(&mut self, ctx: &mut DrawCtx<'_>, storage: &TextureStorage) -> u16 {
        match storage {
            TextureStorage::Loose(texture) => self.bind_loose_slot(ctx, texture),
            TextureStorage::GlyphPage(layer) => PAGE_GLYPHS | *layer as u16,
            TextureStorage::PicturePage(layer) => PAGE_PICTURES | *layer as u16,
        }
    }

    pub(super) fn bind_loose_slot(&mut self, ctx: &mut DrawCtx<'_>, texture: &Texture) -> u16 {
        if self.last_loose != Some(texture.serial) {
            self.last_loose = Some(texture.serial);
            ctx.gpu.tally.add(Metric::PageSwitches, 1);
        }
        if self.items.len() == BATCH_CAPACITY {
            self.flush_batch(ctx);
        }
        let slot = match self.loose.iter().position(|bound| bound.serial == texture.serial) {
            Some(slot) => slot,
            None => {
                if self.loose.len() == LOOSE_SLOTS {
                    self.flush_batch(ctx);
                }
                self.loose.push(texture.clone());
                self.loose.len() - 1
            }
        };
        PAGE_LOOSE | slot as u16
    }

    // Must be called before `bind_loose_slot` so a filter change flushes before binding into the next batch.
    pub(super) fn set_filter(&mut self, ctx: &mut DrawCtx<'_>, filter: Filter) {
        let nearest = filter == Filter::Nearest;
        if self.nearest != nearest {
            self.flush_batch(ctx);
            self.nearest = nearest;
        }
    }

    pub(super) fn push_instance(&mut self, ctx: &mut DrawCtx<'_>, item: Instance) {
        let Some(item) = self.clip_and_localize(item) else { return };
        if self.items.len() == BATCH_CAPACITY {
            self.flush_batch(ctx);
        }
        self.items.push(item);
    }

    fn clip_and_localize(&self, mut item: Instance) -> Option<Instance> {
        let origin = self.origin();
        let clip = target_local(self.clip, origin);
        let edge = |value: i32| value.clamp(0, i32::from(u16::MAX)) as u16;
        item.clip = [edge(clip.x), edge(clip.y), edge(clip.x + clip.w), edge(clip.y + clip.h)];
        if item.clip[0] >= item.clip[2] || item.clip[1] >= item.clip[3] {
            return None;
        }
        item.rect[0] -= origin.x as f32;
        item.rect[1] -= origin.y as f32;
        if matches!(item.kind, kind::RADIAL_TWO_STOP | kind::RADIAL_SEGMENT) {
            item.p1[0] -= origin.x as f32;
            item.p1[1] -= origin.y as f32;
        }
        Some(item)
    }

    pub(super) fn origin(&self) -> Rect {
        self.layer.as_ref().map_or(Rect { x: 0, y: 0, w: 0, h: 0 }, |layer| layer.bounds)
    }

    pub(super) fn target<'t>(&'t self, scene: &'t Texture) -> &'t Texture {
        self.layer.as_ref().map_or(scene, |layer| &layer.texture)
    }

    pub(super) fn backdrop_source<'t>(&'t self, scene: &'t Texture) -> &'t Texture {
        match &self.layer {
            Some(layer) if layer.opaque && (layer.bounds.x, layer.bounds.y) == (0, 0) => &layer.texture,
            _ => scene,
        }
    }

    pub fn flush(&mut self, ctx: &mut DrawCtx<'_>) -> Status {
        self.flush_batch(ctx);
        Ok(())
    }

    pub(super) fn flush_batch(&mut self, ctx: &mut DrawCtx<'_>) {
        if !self.items.is_empty() {
            let target = self.layer.as_ref().map_or(ctx.scene, |layer| &layer.texture);
            draw_batch(&mut self.groups, ctx, &self.items, target, &self.loose, self.nearest);
            self.items.clear();
        }
        self.loose.clear();
    }

    pub(super) fn draw_mask_shape(&mut self, ctx: &mut DrawCtx<'_>, item: Instance, surface: usize) {
        draw_batch(&mut self.groups, ctx, &[item], self.surfaces.get(surface), &[], false);
    }

    fn clear_rect(&mut self, ctx: &mut DrawCtx<'_>, rect: Rect, color: Color) {
        self.flush_batch(ctx);
        let local = target_local(rect, self.origin());
        let all = self.target(ctx.scene).bounds();
        if local.contains_rect(all) && matches!(color[3], 0 | 255) {
            let color = if color[3] == 0 { [0; 4] } else { color };
            ctx.frame.clear(self.target(ctx.scene), color);
            return;
        }
        let (rgb, alpha) = render_color(color);
        let item = Instance::solid(local, rgb, alpha);
        ctx.frame.draw(&[item], self.target(ctx.scene), local.intersect(all), Shader::Solid, None, &[]);
    }

    fn begin_rounded_clip(&mut self, ctx: &mut DrawCtx<'_>, rect: Rect, radius: i32) -> Result<Option<RoundedClip>, Error> {
        self.flush_batch(ctx);
        let origin = self.origin();
        let rect = target_local(rect, origin);
        let roi = rect
            .intersect(self.target(ctx.scene).bounds())
            .intersect(target_local(self.clip, origin));
        let radius = radius.clamp(0, (rect.w / 2).min(rect.h / 2));
        if roi.w <= 0 || roi.h <= 0 || radius <= 0 {
            return Ok(None);
        }
        // Only the corner squares need an underlay snapshot; interior pixels match rectangular clipping.
        let underlay = self.acquire_corner_surface(ctx, 2 * radius as u32)?;
        let clip = RoundedClip { underlay, rect, roi, radius };
        self.copy_corners(ctx, &clip, underlay);
        Ok(Some(clip))
    }

    fn copy_corners(&self, ctx: &mut DrawCtx<'_>, clip: &RoundedClip, surface: usize) {
        for (area, dst_x, dst_y) in corner_areas(clip.rect, clip.radius, clip.roi) {
            ctx.frame.copy(self.target(ctx.scene), area, self.surfaces.get(surface), dst_x, dst_y);
        }
    }

    fn end_rounded_clip(&mut self, ctx: &mut DrawCtx<'_>, clip: RoundedClip) -> Status {
        self.flush_batch(ctx);
        let atlas_size = self.surfaces.get(clip.underlay).size;
        // Layers carry alpha, so corners must blend both the rendered pixels and the saved underlay.
        let rendered = match self.layer {
            Some(_) => {
                let surface = self.acquire_surface(ctx, atlas_size)?;
                self.copy_corners(ctx, &clip, surface);
                Some(surface)
            }
            None => None,
        };
        let mut corners = [Instance::solid(Rect { x: 0, y: 0, w: 0, h: 0 }, 0, 0.0); 4];
        let mut count = 0;
        for (square, qx, qy) in corner_squares(clip.rect, clip.radius) {
            let visible = square.intersect(clip.roi);
            if visible.w <= 0 || visible.h <= 0 {
                continue;
            }
            let atlas_origin = [square.x - qx, square.y - qy];
            corners[count] = if rendered.is_some() {
                Instance::composite_layer_corner(clip.rect, visible, clip.radius, atlas_origin, atlas_size)
            } else {
                Instance::composite_scene_corner(clip.rect, visible, clip.radius, atlas_origin, atlas_size)
            };
            count += 1;
        }
        if count > 0 {
            let underlay = self.surfaces.get(clip.underlay);
            let (shader, source, auxiliary) = match rendered {
                Some(surface) => (Shader::Composite, self.surfaces.get(surface), Some(underlay)),
                None => (Shader::CompositeOver, underlay, None),
            };
            let effect = EffectPass { shader, source, auxiliary, sampling: Sampling::Linear };
            let target = self.target(ctx.scene);
            draw_effect(ctx, &corners[..count], target, clip.roi, effect);
        }
        if let Some(surface) = rendered {
            self.surfaces.release(surface);
        }
        self.surfaces.release(clip.underlay);
        Ok(())
    }

    pub fn scroll(&mut self, ctx: &mut DrawCtx<'_>, source: Pixels, dy: i32) -> Status {
        self.flush_batch(ctx);
        let roi = Rect { x: source.x, y: source.y, w: source.w as i32, h: source.h as i32 };
        let band_height = roi.h.min((MAX_EFFECT_PIXELS / i64::from(roi.w)) as i32);
        let scratch = self.acquire_scroll_surface(ctx, (roi.w as u32, band_height as u32))?;
        let surface = self.surfaces.get(scratch);
        let distance = dy.abs();
        let moved_rows = roi.h - distance;
        let mut copied = 0;
        while copied < moved_rows {
            let height = band_height.min(moved_rows - copied);
            // Walk opposite to the scroll direction so each band is read before being overwritten.
            let y = roi.y + if dy > 0 { moved_rows - copied - height } else { distance + copied };
            ctx.frame.copy(ctx.scene, Rect { y, h: height, ..roi }, surface, 0, 0);
            ctx.frame.copy(surface, Rect { x: 0, y: 0, w: roi.w, h: height }, ctx.scene, roi.x, y + dy);
            copied += height;
        }
        self.surfaces.release(scratch);
        Ok(())
    }

    fn acquire_scroll_surface(&mut self, ctx: &DrawCtx<'_>, size: (u32, u32)) -> Result<usize, Error> {
        let max_bytes = rgba_bytes(size).saturating_mul(2);
        if let Some(index) = self.surfaces.reuse_fit_within(size, max_bytes) {
            return Ok(index);
        }
        self.acquire_surface(ctx, size)
    }

    fn acquire_corner_surface(&mut self, ctx: &DrawCtx<'_>, side: u32) -> Result<usize, Error> {
        if let Some(index) = self.surfaces.reuse_smallest_fit((side, side)) {
            return Ok(index);
        }
        let (width, height) = self.target(ctx.scene).size;
        let padded = side.next_multiple_of(128);
        let (w, h) = (padded.min(width.max(side)), padded.min(height.max(side)));
        if i64::from(w) * i64::from(h) <= MAX_EFFECT_PIXELS {
            self.acquire_surface(ctx, (w, h))
        } else {
            self.acquire_surface(ctx, (side, side))
        }
    }

    pub(super) fn acquire_surface(&mut self, ctx: &DrawCtx<'_>, size: (u32, u32)) -> Result<usize, Error> {
        let (w, h) = size;
        if w == 0 || h == 0 || w.max(h) > ctx.gpu.max_side || i64::from(w) * i64::from(h) > MAX_EFFECT_PIXELS {
            return Err(Error::OutOfMemory);
        }
        if let Some(index) = self.surfaces.reuse_exact(size) {
            return Ok(index);
        }
        let wanted_bytes = w as usize * h as usize * 4;
        let groups = &mut self.groups;
        if !self.surfaces.evict_to_fit(wanted_bytes, |texture| groups.forget(texture.serial)) {
            return Err(Error::OutOfMemory);
        }
        let texture = ctx.gpu.texture(size, TextureKind::Target)?;
        Ok(self.surfaces.insert(texture, size))
    }

    pub(super) fn unbind_texture(&mut self, ctx: &mut DrawCtx<'_>, serial: u64) {
        if self.loose.iter().any(|bound| bound.serial == serial) {
            self.flush_batch(ctx);
        }
        self.forget(serial);
    }

    pub fn discard(&mut self) {
        self.items.clear();
        self.loose.clear();
        self.nearest = false;
        self.layer = None;
        self.clips.clear();
        self.surfaces.release_all();
    }

    pub fn take_surface(&mut self, size: (u32, u32)) -> Option<Texture> {
        self.surfaces.take_exact(size)
    }

    pub fn park_surface(&mut self, texture: Texture) {
        let size = texture.size;
        let groups = &mut self.groups;
        self.surfaces.park(texture, size, Instant::now(), |evicted| groups.forget(evicted.serial));
    }

    pub fn forget(&mut self, serial: u64) {
        self.groups.forget(serial);
    }

    pub fn trim(&mut self) -> bool {
        let now = Instant::now();
        let groups = &mut self.groups;
        let surfaces_left = self.surfaces.trim(now, |texture| {
            groups.forget(texture.serial);
            texture.raw.destroy();
        });
        let shadows_left = self.shadows.trim(now, |texture| {
            groups.forget(texture.serial);
            texture.raw.destroy();
        });
        surfaces_left | shadows_left
    }
}

fn collect_damage_regions(damage: &[Pixels], origin: [i32; 2], bounds: Rect, out: &mut Vec<Rect>) {
    out.clear();
    for rect in damage {
        let region = Rect {
            x: origin[0].saturating_add(rect.x),
            y: origin[1].saturating_add(rect.y),
            w: rect.w.min(i32::MAX as u32) as i32,
            h: rect.h.min(i32::MAX as u32) as i32,
        }
        .intersect(bounds);
        if region.w > 0 && region.h > 0 {
            out.push(region);
        }
    }
}

fn corner_areas(rect: Rect, radius: i32, roi: Rect) -> impl Iterator<Item = (Rect, i32, i32)> {
    let spans = |start: i32, length: i32| {
        if length == 2 * radius {
            [Some((start, length, 0)), None]
        } else {
            [Some((start, radius, 0)), Some((start + length - radius, radius, radius))]
        }
    };
    let (columns, rows) = (spans(rect.x, rect.w), spans(rect.y, rect.h));
    rows.into_iter().flatten().flat_map(move |(y, h, to_y)| {
        columns.into_iter().flatten().filter_map(move |(x, w, to_x)| {
            let area = Rect { x, y, w, h }.intersect(roi);
            (area.w > 0 && area.h > 0).then_some((area, to_x + area.x - x, to_y + area.y - y))
        })
    })
}

pub(super) fn draw_effect(
    ctx: &mut DrawCtx<'_>,
    items: &[Instance],
    target: &Texture,
    clip: Rect,
    effect: EffectPass<'_>,
) {
    let EffectPass { shader, source, auxiliary, sampling } = effect;
    // Caching effect bind groups across frames showed no measurable gain.
    let group = ctx.gpu.effect_group(source, auxiliary, sampling);
    let reads = [source.serial, auxiliary.unwrap_or(source).serial];
    ctx.frame.draw(items, target, clip, shader, Some(&group), &reads);
}

pub(super) fn draw_effect_replace(ctx: &mut DrawCtx<'_>, item: Instance, target: &Texture, effect: EffectPass<'_>) {
    let EffectPass { shader, source, auxiliary, sampling } = effect;
    let group = ctx.gpu.effect_group(source, auxiliary, sampling);
    let reads = [source.serial, auxiliary.unwrap_or(source).serial];
    ctx.frame.draw_replace(item, target, shader, &group, &reads);
}

fn draw_batch(
    groups: &mut BindGroupCache<wgpu::BindGroup>,
    ctx: &mut DrawCtx<'_>,
    items: &[Instance],
    target: &Texture,
    loose: &[Texture],
    nearest: bool,
) {
    let (gpu, glyphs, pictures) = (ctx.gpu, ctx.glyphs.array(), ctx.pictures.array());
    let sampling = if nearest { Sampling::Nearest } else { Sampling::Linear };
    let key = BindGroupKey::new([glyphs, pictures].into_iter().chain(loose).map(|texture| texture.serial), sampling);
    let group = groups.get_or_insert(key, || gpu.batch_group(glyphs, pictures, loose, nearest));
    ctx.frame.draw(items, target, target.bounds(), Shader::Main, Some(group), key.reads());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_that_touch_are_copied_as_one() {
        let area = |x, y, w, h| Rect { x, y, w, h };
        let copies = |rect, r, roi| corner_areas(rect, r, roi).collect::<Vec<_>>();
        let circle = area(5, 7, 40, 40);
        assert_eq!(copies(circle, 20, circle), [(circle, 0, 0)]);
        let lying = area(5, 7, 100, 40);
        assert_eq!(copies(lying, 20, lying), [(area(5, 7, 20, 40), 0, 0), (area(85, 7, 20, 40), 20, 0)]);
        let standing = area(5, 7, 40, 100);
        assert_eq!(copies(standing, 20, standing), [(area(5, 7, 40, 20), 0, 0), (area(5, 87, 40, 20), 0, 20)]);
        let plain = area(5, 7, 60, 50);
        assert_eq!(
            copies(plain, 8, plain),
            [
                (area(5, 7, 8, 8), 0, 0),
                (area(57, 7, 8, 8), 8, 0),
                (area(5, 49, 8, 8), 0, 8),
                (area(57, 49, 8, 8), 8, 8),
            ]
        );
        assert_eq!(copies(area(0, 0, 41, 40), 20, area(0, 0, 41, 40)).len(), 2);
        assert_eq!(copies(circle, 20, area(10, 30, 100, 100)), [(area(10, 30, 35, 17), 5, 23)]);
        assert_eq!(copies(plain, 8, area(0, 10, 60, 30)), [(area(5, 10, 8, 5), 0, 3), (area(57, 10, 3, 5), 8, 3)]);
        assert!(copies(plain, 8, area(20, 0, 20, 100)).is_empty());
    }
}
