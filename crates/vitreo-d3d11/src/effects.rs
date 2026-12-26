use std::ffi::c_void;
use std::ptr::null_mut;

use vitreo_core::raster::{blur_support, shadow_shape};
use vitreo_core::Rect;

use super::device::Device;
use super::draw::{
    target_local, Draw, Instance, ShadowSlot, KERNEL, MAX_EFFECT_PIXELS, SHADOW_BUDGET,
    SOURCE_SLOT,
};

impl Draw {
    pub(crate) fn backdrop(&mut self, device: &Device, rect: Rect, blur: i32, radius: i32) -> Result<(), String> {
        if blur <= 0 || rect.w <= 0 || rect.h <= 0 {
            return Ok(());
        }
        self.flush(device)?;
        let (width, height) = (self.under(device).width(), self.under(device).height());
        let destination = self.target(device);
        let (rtv, size) = (destination.raw_rtv(), (destination.width(), destination.height()));
        let local = self.layer_bounds().unwrap_or(Rect { x: 0, y: 0, w: 0, h: 0 });
        let output_clip = target_local(self.clip, local);
        let bounds = rect.intersect(Rect { x: 0, y: 0, w: width as i32, h: height as i32 });
        let visible = bounds.intersect(self.clip);
        if visible.w <= 0 || visible.h <= 0 {
            return Ok(());
        }
        if blur >= 12 && bounds.w >= 8 && bounds.h >= 8 {
            let radii = scaled_blur_radii(blur);
            let support = (radii.iter().sum::<i32>() + 1) * 4 + 4;
            let roi = bounds.intersect(visible.inflate(support));
            if roi.w >= 8 && roi.h >= 8 {
                if (roi.w as i64).saturating_mul(roi.h as i64) > MAX_EFFECT_PIXELS {
                    return Err("backdrop region exceeds the GPU effect surface limit".into());
                }
                return self.backdrop_scaled(device, rect, roi, radii, radius);
            }
        }
        let radius_px = (blur as f32 * 0.56).round().max(1.0) as i32;
        if let Some(boxes) = halved_blur_boxes(radius_px) {
            let roi = halved_roi(bounds, visible, 2 * boxes.iter().sum::<i32>() + 2);
            if (roi.w as i64).saturating_mul(roi.h as i64) > MAX_EFFECT_PIXELS {
                return Err("backdrop region exceeds the GPU effect surface limit".into());
            }
            return self.backdrop_halved(device, rect, roi, radius, boxes);
        }
        let roi = bounds.intersect(visible.inflate(radius_px * 3));
        if roi.w <= 0 || roi.h <= 0 {
            return Ok(());
        }
        if (roi.w as i64).saturating_mul(roi.h as i64) > MAX_EFFECT_PIXELS {
            return Err("backdrop region exceeds the GPU effect surface limit".into());
        }
        // Rounded corners on the scene need the unblurred source for the final composite; otherwise reuse it as scratch.
        let keeps_source = radius > 0 && self.layer_bounds().is_none();
        let dim = (roi.w as u32, roi.h as u32);
        let [source, a] = self.acquire_surfaces(device, [dim, dim])?;
        let b = if keeps_source {
            match self.acquire_surface(device, dim.0, dim.1) {
                Ok(index) => index,
                Err(error) => {
                    self.release_surface(a);
                    self.release_surface(source);
                    return Err(error);
                }
            }
        } else {
            source
        };
        let result = (|| {
            device.copy_region(self.under(device), roi, &self.surfaces[source].as_ref().unwrap().texture, 0, 0)
                .map_err(|error| error.to_string())?;
            let current = self.blur_three_passes(device, source, a, b, radius_px)?;
            let mut item = Instance::new(target_local(rect, local), 0xffffff, 6);
            let texture_target = self.layer_bounds().is_some();
            item.p0 = [0.0, radius.max(0) as f32, 1.0, if texture_target { 1.0 } else { 0.0 }];
            item.p1 = [(roi.x - local.x) as f32, (roi.y - local.y) as f32, roi.w as f32, roi.h as f32];
            let blurred = self.surfaces[current].as_ref().unwrap().texture.raw_srv();
            let original = self.surfaces[source].as_ref().unwrap().texture.raw_srv();
            self.draw_now(device, std::slice::from_ref(&item), rtv, size, output_clip, blurred, original, !texture_target, false)
        })();
        if keeps_source {
            self.release_surface(b);
        }
        self.release_surface(a);
        self.release_surface(source);
        result
    }

    // Half-res blur aligned to the blurred box's corner so partial repaints match full repaints.
    fn backdrop_halved(
        &mut self,
        device: &Device,
        rect: Rect,
        roi: Rect,
        radius: i32,
        boxes: &[i32],
    ) -> Result<(), String> {
        let (half_w, half_h) = ((roi.w as u32).div_ceil(2), (roi.h as u32).div_ceil(2));
        let (scene_w, scene_h) = (self.under(device).width(), self.under(device).height());
        // Whole-scene layer blur can downsample directly from the scene without a scratch copy.
        let whole = roi.x == 0 && roi.y == 0 && roi.w as u32 == scene_w && roi.h as u32 == scene_h;
        let copied = !(whole && self.layer_bounds().is_some());
        let [a, b] = self.acquire_surfaces(device, [(half_w, half_h), (half_w, half_h)])?;
        let source = if copied {
            match self.acquire_surface(device, half_w * 2, half_h * 2) {
                Ok(index) => Some(index),
                Err(error) => {
                    self.release_surface(b);
                    self.release_surface(a);
                    return Err(error);
                }
            }
        } else {
            None
        };
        let result = (|| {
            let scene = self.under(device);
            let halved = Rect { x: 0, y: 0, w: half_w as i32, h: half_h as i32 };
            let mut halve = Instance::new(halved, 0xffffff, 5);
            halve.p0[2] = 1.0;
            halve.page = SOURCE_SLOT;
            let from = if let Some(source) = source {
                let copy = &self.surfaces[source].as_ref().unwrap().texture;
                // An odd side ends on half a cell: its last pixels are repeated to fill the cell.
                let (last_x, last_y) = (roi.x + roi.w - 1, roi.y + roi.h - 1);
                let (odd_w, odd_h) = (roi.w % 2 == 1, roi.h % 2 == 1);
                let parts = [
                    (true, roi, 0, 0),
                    (odd_w, Rect { x: last_x, y: roi.y, w: 1, h: roi.h }, roi.w, 0),
                    (odd_h, Rect { x: roi.x, y: last_y, w: roi.w, h: 1 }, 0, roi.h),
                    (odd_w && odd_h, Rect { x: last_x, y: last_y, w: 1, h: 1 }, roi.w, roi.h),
                ];
                for (wanted, from, x, y) in parts {
                    if wanted {
                        device.copy_region(scene, from, copy, x, y).map_err(|error| error.to_string())?;
                    }
                }
                copy.raw_srv()
            } else {
                halve.p2 = [0.0, 0.0, (half_w * 2) as f32 / scene_w as f32, (half_h * 2) as f32 / scene_h as f32];
                scene.raw_srv()
            };
            let to = self.surfaces[a].as_ref().unwrap().texture.raw_rtv();
            self.draw_now(device, std::slice::from_ref(&halve), to, (half_w, half_h), halved, from, null_mut(), true, true)?;
            self.blur_radii(device, a, b, boxes)?;
            let local = self.layer_bounds().unwrap_or(Rect { x: 0, y: 0, w: 0, h: 0 });
            let texture_target = self.layer_bounds().is_some();
            let mut item = Instance::new(target_local(rect, local), 0xffffff, 6);
            item.p0 = [0.0, radius.max(0) as f32, 1.0, if texture_target { 1.0 } else { 0.0 }];
            item.p1 = [(roi.x - local.x) as f32, (roi.y - local.y) as f32, (half_w * 2) as f32, (half_h * 2) as f32];
            let blurred = self.surfaces[a].as_ref().unwrap().texture.raw_srv();
            let original = source.map_or(blurred, |source| self.surfaces[source].as_ref().unwrap().texture.raw_srv());
            let target = self.target(device);
            let (rtv, size) = (target.raw_rtv(), (target.width(), target.height()));
            self.draw_now(device, std::slice::from_ref(&item), rtv, size, target_local(self.clip, local),
                blurred, original, !texture_target, false)
        })();
        for index in [Some(b), Some(a), source].into_iter().flatten() { self.release_surface(index); }
        result
    }

    fn backdrop_scaled(
        &mut self,
        device: &Device,
        rect: Rect,
        roi: Rect,
        radii: [i32; 3],
        radius: i32,
    ) -> Result<(), String> {
        let support = radii.iter().sum::<i32>() + 1;
        let grid_x = roi.x.div_euclid(4) - support;
        let grid_y = roi.y.div_euclid(4) - support;
        let grid_right = (roi.x + roi.w + 3).div_euclid(4) + support;
        let grid_bottom = (roi.y + roi.h + 3).div_euclid(4) + support;
        // Pad to multiples of 32 for surface reuse; blur support keeps ROI samples inside the unpadded grid.
        let width = ((grid_right - grid_x) as u32).next_multiple_of(32);
        let height = ((grid_bottom - grid_y) as u32).next_multiple_of(32);
        let local = self.layer_bounds().unwrap_or(Rect { x: 0, y: 0, w: 0, h: 0 });
        let mut item = Instance::new(target_local(rect, local), 0xffffff, 6);
        item.p0 = [0.0, radius.max(0) as f32, 1.0, 1.0];
        item.p1 = [roi.x as f32, roi.y as f32, roi.w as f32, roi.h as f32];
        item.p2 = [grid_x as f32 - local.x as f32 / 4.0, grid_y as f32 - local.y as f32 / 4.0, 0.0, 1.0];
        let [a, b] = self.acquire_surfaces(device, [(width, height), (width, height)])?;
        let result = (|| {
            let full = Rect { x: 0, y: 0, w: width as i32, h: height as i32 };
            let mut downsample = Instance::new(full, 0xffffff, 9);
            downsample.p1 = [(grid_x * 4 - roi.x) as f32, (grid_y * 4 - roi.y) as f32, 0.0, 0.0];
            downsample.p2 = [roi.x as f32, roi.y as f32, roi.w as f32, roi.h as f32];
            let src = self.under(device).raw_srv();
            let dst = self.surfaces[a].as_ref().unwrap().texture.raw_rtv();
            self.draw_now(device, std::slice::from_ref(&downsample), dst, (width, height), full, src, null_mut(), true, false)?;
            self.blur_radii(device, a, b, &radii)?;
            let blurred = self.surfaces[a].as_ref().unwrap().texture.raw_srv();
            let target = self.target(device);
            self.draw_now(device, &[item], target.raw_rtv(), (target.width(), target.height()),
                target_local(self.clip, local), blurred, null_mut(), false, false)
        })();
        self.release_surface(b);
        self.release_surface(a);
        result
    }

    pub(crate) fn shadow(
        &mut self,
        device: &Device,
        rect: Rect,
        color: u32,
        alpha: f32,
        blur: i32,
        radius: i32,
        offset: [i32; 2],
        spread: i32,
        inset: bool,
    ) -> Result<(), String> {
        if alpha <= 0.0 || rect.w <= 0 || rect.h <= 0 {
            return Ok(());
        }
        let support = blur_support(blur);
        let radius = radius.max(0).min(rect.w / 2).min(rect.h / 2);
        let (cast, shape_radius) = shadow_shape(rect, radius, offset, spread, inset);
        let empty = cast.w == 0 || cast.h == 0;
        let bounds = cast.inflate(support);
        let roi = if inset { rect } else { bounds }.intersect(self.clip);
        if roi.w <= 0 || roi.h <= 0 || (empty && !inset) {
            return Ok(());
        }
        let mut item = Self::shadow_instance(color, alpha, bounds, roi, rect, radius, inset);
        if support == 0 || empty {
            item.p2[1] = shape_radius as f32;
            return self.queue(device, item);
        }
        // The middle row and column are constant after the three box passes.
        let compact = 2 * (2 * support as i64 + shape_radius as i64) + 1;
        let padded_width = (cast.w as i64 + support as i64 * 2).min(compact);
        let padded_height = (cast.h as i64 + support as i64 * 2).min(compact);
        if padded_width <= 0
            || padded_height <= 0
            || padded_width * padded_height > MAX_EFFECT_PIXELS
        {
            return Err("shadow surface exceeds the GPU effect surface limit".into());
        }
        let sw = padded_width as u32;
        let sh = padded_height as u32;
        let key = (sw, sh, blur, shape_radius);
        item.p2[0] = sw as f32;
        item.p2[1] = sh as f32;
        self.clock = self.clock.wrapping_add(1);
        if let Some(index) = self
            .shadows
            .iter()
            .position(|slot| slot.key == key && slot.texture.generation() == device.generation())
        {
            let srv = {
                let slot = &mut self.shadows[index];
                slot.last_used = self.clock;
                slot.texture.raw_srv()
            };
            return self.queue_shadow(device, item, srv);
        }
        self.flush(device)?;
        let [mask, a, b] = self.acquire_surfaces(device, [(sw, sh), (sw, sh), (sw, sh)])?;
        let result = (|| {
            self.clear_surface(device, mask)?;
            let local_shape = Rect {
                x: support,
                y: support,
                w: sw as i32 - support * 2,
                h: sh as i32 - support * 2,
            };
            let mut shape = Instance::new(local_shape, 0xffffff, 1);
            shape.p0[0] = shape_radius as f32;
            shape.p0[2] = 1.0;
            self.draw_now(
                device,
                std::slice::from_ref(&shape),
                self.surfaces[mask].as_ref().unwrap().texture.raw_rtv(),
                (sw, sh),
                Rect { x: 0, y: 0, w: sw as i32, h: sh as i32 },
                null_mut(),
                null_mut(),
                false,
                false,
            )?;
            let current = self.blur_three_passes(device, mask, a, b, (support / 3).max(1))?;
            match self.cache_shadow(device, current, key)? {
                Some(srv) => self.queue_shadow(device, item, srv),
                None => {
                    let srv = self.surfaces[current].as_ref().unwrap().texture.raw_srv();
                    self.draw_shadow(device, item, srv)
                }
            }
        })();
        self.release_surface(b);
        self.release_surface(a);
        self.release_surface(mask);
        result
    }

    fn shadow_instance(color: u32, alpha: f32, bounds: Rect, roi: Rect, rect: Rect, radius: i32, inset: bool) -> Instance {
        let mut item = Instance::new(roi, color, 8);
        item.p0 = [radius as f32, if inset { 1.0 } else { 0.0 }, alpha.clamp(0.0, 1.0), (rect.w - bounds.w) as f32];
        item.p1 = [
            (roi.x - bounds.x) as f32, (roi.y - bounds.y) as f32,
            bounds.w as f32, bounds.h as f32,
        ];
        item.p2 = [0.0, 0.0, (rect.x - bounds.x) as f32, (rect.y - bounds.y) as f32];
        item
    }

    fn queue_shadow(&mut self, device: &Device, mut item: Instance, mask: *mut c_void) -> Result<(), String> {
        // The mask is read through the batch's sampler, which must filter linearly.
        if self.pending_nearest {
            self.flush(device)?;
            self.pending_nearest = false;
        }
        item.page = self.page_slot(device, mask)?;
        self.queue(device, item)
    }

    fn draw_shadow(&mut self, device: &Device, mut item: Instance, source: *mut c_void) -> Result<(), String> {
        item.page = SOURCE_SLOT;
        let target = self.target(device);
        let origin = self.layer_bounds().unwrap_or(Rect { x: 0, y: 0, w: 0, h: 0 });
        item.rect[0] -= origin.x as f32;
        item.rect[1] -= origin.y as f32;
        self.draw_now(
            device,
            std::slice::from_ref(&item),
            target.raw_rtv(),
            (target.width(), target.height()),
            target_local(self.clip, origin),
            source,
            null_mut(),
            false,
            false,
        )
    }

    fn cache_shadow(&mut self, device: &Device, surface: usize, key: (u32, u32, i32, i32)) -> Result<Option<*mut c_void>, String> {
        let bytes = key.0 as usize * key.1 as usize * 4;
        if bytes > SHADOW_BUDGET {
            return Ok(None);
        }
        while self.shadow_bytes.saturating_add(bytes) > SHADOW_BUDGET {
            let Some(index) = self
                .shadows
                .iter()
                .enumerate()
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(index, _)| index)
            else {
                return Ok(None);
            };
            self.release_page(device, self.shadows[index].texture.raw_srv())?;
            self.shadow_bytes = self.shadow_bytes.saturating_sub(self.shadows[index].bytes);
            self.shadows.swap_remove(index);
        }
        let Some(slot) = self.surfaces.get_mut(surface).and_then(Option::take) else {
            return Ok(None);
        };
        self.surface_bytes = self.surface_bytes.saturating_sub(slot.bytes);
        self.shadow_bytes = self.shadow_bytes.saturating_add(bytes);
        let shadow = ShadowSlot {
            texture: slot.texture,
            bytes,
            key,
            last_used: self.clock,
        };
        let srv = shadow.texture.raw_srv();
        self.shadows.push(shadow);
        Ok(Some(srv))
    }

    fn blur_three_passes(&mut self, device: &Device, src: usize, a: usize, b: usize, radius: i32) -> Result<usize, String> {
        let mut current = src;
        for pass in 0..6 {
            let target = if pass % 2 == 0 { a } else { b };
            let dir = if pass % 2 == 0 { [1.0, 0.0] } else { [0.0, 1.0] };
            self.blur_pass(device, current, target, dir, radius)?;
            current = target;
        }
        Ok(current)
    }

    fn blur_radii(&mut self, device: &Device, a: usize, b: usize, radii: &[i32]) -> Result<(), String> {
        if let Some((middle, pairs)) = joined_boxes(radii) {
            for (from, to, axis) in [(a, b, [1.0, 0.0]), (b, a, [0.0, 1.0])] {
                let source = self.surfaces[from].as_ref().unwrap().texture.raw_srv();
                let texture = &self.surfaces[to].as_ref().unwrap().texture;
                let (target, size) = (texture.raw_rtv(), (texture.width(), texture.height()));
                let full = Rect { x: 0, y: 0, w: size.0 as i32, h: size.1 as i32 };
                let mut item = Instance::new(full, 0xffffff, KERNEL);
                item.p0 = [axis[0] / size.0 as f32, axis[1] / size.1 as f32, middle, 0.0];
                let two = |i: usize| [pairs[i][0], pairs[i][1], pairs[i + 1][0], pairs[i + 1][1]];
                (item.p1, item.p2, item.color) = (two(0), two(2), two(4));
                self.draw_now(device, &[item], target, size, full, source, null_mut(), true, true)?;
            }
            return Ok(());
        }
        for &radius in radii {
            self.blur_pass(device, a, b, [1.0, 0.0], radius.max(1))?;
            self.blur_pass(device, b, a, [0.0, 1.0], radius.max(1))?;
        }
        Ok(())
    }

    fn blur_pass(
        &mut self,
        device: &Device,
        source: usize,
        target: usize,
        direction: [f32; 2],
        radius: i32,
    ) -> Result<(), String> {
        let source_tex = self
            .surfaces
            .get(source)
            .and_then(Option::as_ref)
            .ok_or_else(|| "GPU blur source lease was lost".to_string())?
            .texture
            .raw_srv();
        let target_texture = &self
            .surfaces
            .get(target)
            .and_then(Option::as_ref)
            .ok_or_else(|| "GPU blur target lease was lost".to_string())?
            .texture;
        let target_rtv = target_texture.raw_rtv();
        let size = (target_texture.width(), target_texture.height());
        let mut item = Instance::new(
            Rect {
                x: 0,
                y: 0,
                w: size.0 as i32,
                h: size.1 as i32,
            },
            0xffffff,
            7,
        );
        item.p0 = [direction[0], direction[1], radius.max(1) as f32, 0.0];
        self.draw_now(
            device,
            std::slice::from_ref(&item),
            target_rtv,
            size,
            Rect {
                x: 0,
                y: 0,
                w: size.0 as i32,
                h: size.1 as i32,
            },
            source_tex,
            null_mut(),
            true,
            true,
        )
    }
}

// Half-res box radii matching the variance of 3 full-res passes of `radius` (accounting for 2x scale variance).
fn halved_blur_boxes(radius: i32) -> Option<&'static [i32]> {
    Some(match radius {
        2 => &[1, 1],
        3 => &[1, 2],
        4 => &[1, 2, 2],
        5 => &[2, 2, 3],
        6 => &[2, 3, 3],
        _ => return None,
    })
}

fn halved_roi(bounds: Rect, visible: Rect, support: i32) -> Rect {
    let span = |origin: i32, size: i32, from: i32, to: i32| {
        let start = (from - support - origin).max(0) / 2 * 2;
        let end = ((to + support - origin + 1) / 2 * 2).min(size);
        (origin + start, end - start)
    };
    let (x, w) = span(bounds.x, bounds.w, visible.x, visible.x + visible.w);
    let (y, h) = span(bounds.y, bounds.h, visible.y, visible.y + visible.h);
    Rect { x, y, w, h }
}

// Convolves `radii` into a single 1D kernel packed as (center, up to 6 linear-sampled [offset, weight] pairs).
fn joined_boxes(radii: &[i32]) -> Option<(f32, [[f32; 2]; 6])> {
    let reach = radii.iter().map(|&radius| radius.max(1) as usize).sum::<usize>();
    if radii.len() < 2 || reach > 12 {
        return None;
    }
    let mut kernel = vec![1.0f64];
    for &radius in radii {
        let width = 2 * radius.max(1) as usize + 1;
        let mut wider = vec![0.0; kernel.len() + width - 1];
        for (i, weight) in kernel.iter().enumerate() {
            for sum in &mut wider[i..i + width] {
                *sum += weight / width as f64;
            }
        }
        kernel = wider;
    }
    let mut pairs = [[0.0; 2]; 6];
    for (i, (pair, texels)) in pairs.iter_mut().zip(kernel[reach + 1..].chunks(2)).enumerate() {
        let weight: f64 = texels.iter().sum();
        let further = texels.get(1).map_or(0.0, |second| second / weight);
        *pair = [((2 * i + 1) as f64 + further) as f32, weight as f32];
    }
    Some((kernel[reach] as f32, pairs))
}

#[cfg(test)]
#[test]
fn joined_boxes_weigh_what_the_boxes_do() {
    let (middle, pairs) = joined_boxes(&[1, 1]).unwrap();
    assert!((middle - 3.0 / 9.0).abs() < 1e-6);
    assert!((pairs[0][0] - (1.0 + 1.0 / 3.0)).abs() < 1e-6 && (pairs[0][1] - 3.0 / 9.0).abs() < 1e-6);
    assert_eq!(pairs[1], [0.0; 2]);
    for radii in [&[2, 2, 3][..], &[4, 4, 4], &[3, 2]] {
        let (middle, pairs) = joined_boxes(radii).unwrap();
        assert!((middle + 2.0 * pairs.iter().map(|pair| pair[1]).sum::<f32>() - 1.0).abs() < 1e-5);
    }
    assert!(joined_boxes(&[5, 4, 4]).is_none() && joined_boxes(&[3]).is_none());
}

fn scaled_blur_radii(blur: i32) -> [i32; 3] {
    let radius = ((blur as f32 * 0.56).round() as i32).max(1);
    let variance = (radius * (radius + 1)) as f32 / 16.0;
    let low = ((1.0 + 4.0 * variance).sqrt() * 0.5 - 0.5).floor() as i32;
    let high_count =
        ((3.0 * (variance - (low * (low + 1)) as f32)) / (2 * low + 2) as f32).round() as i32;
    [
        low + i32::from(high_count >= 2),
        low + i32::from(high_count >= 1),
        low + i32::from(high_count >= 3),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_halved_blur_reads_whole_cells_counted_from_its_own_corner() {
        let bounds = Rect { x: 3, y: 0, w: 101, h: 60 };
        let all = halved_roi(bounds, bounds, 6);
        assert_eq!((all.x, all.y, all.w, all.h), (3, 0, 101, 60), "all of it, the odd last cell cut");
        let part = halved_roi(bounds, Rect { x: 40, y: 21, w: 9, h: 5 }, 6);
        assert_eq!((part.x, part.y, part.w, part.h), (33, 14, 22, 18));
        assert!((part.x - bounds.x) % 2 == 0 && part.w % 2 == 0, "cells line up with the whole blur's");
        let edge = halved_roi(bounds, Rect { x: 100, y: 50, w: 4, h: 10 }, 6);
        assert_eq!((edge.x + edge.w, edge.y + edge.h), (104, 60), "cut to the box");
    }

    #[test]
    fn a_halved_blur_spreads_as_the_full_one_does() {
        for radius in 2..=6 {
            let boxes = halved_blur_boxes(radius).unwrap();
            let halved: f32 = boxes.iter().map(|k| (k * (k + 1)) as f32 / 3.0).sum();
            let (full, got) = ((radius * (radius + 1)) as f32, 1.0 + 4.0 * halved);
            assert!((got / full).sqrt() > 0.97 && (got / full).sqrt() < 1.06, "radius {radius}: {got} for {full}");
        }
        assert!(halved_blur_boxes(1).is_none() && halved_blur_boxes(7).is_none());
    }
}