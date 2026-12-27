use std::rc::{Rc, Weak};
use std::sync::Arc;

use super::{
    on_scale, shows, span_from, to_rect, Bitmap, Color, ElementRect, Error, Filter, Format, Glyph,
    GlyphKey, GlyphKind, GlyphOut, Id, Op, Pixels, Recorder, Rect, Size, Status, Style, Upload,
    UploadData, Usage,
};
use crate::element::Face;
use crate::raster::render_color;

#[derive(Clone, Copy)]
pub(super) struct GlyphSlot {
    pub(super) atlas: Id,
    pub(super) src: Pixels,
    pub(super) left: i32,
    pub(super) top: i32,
}

pub(super) struct GlyphPage {
    pub(super) id: Id,
    pub(super) size: u32,
    pub(super) x: u32,
    pub(super) y: u32,
    pub(super) row_h: u32,
}

pub(super) struct ImageEntry {
    pub(super) weak: Weak<Bitmap>,
    pub(super) id: Id,
    pub(super) size: Size,
}

// Uploaded at one displayed size; decoded CPU pixels are released after upload.
pub(super) struct PathImage {
    pub(super) id: Id,
    pub(super) src: Pixels,
    // It lies in one of the `picture_pages`, and goes with the page.
    pub(super) paged: bool,
    pub(super) last_used: u64,
}

const PATH_IMAGE_BUDGET: usize = 64 * 1024 * 1024;
const PATH_IMAGE_VARIANTS: usize = 3;
// A picture no larger than this on either side shares a texture with others.
pub(super) const PAGED_PICTURE: u32 = 64;
const PICTURE_PAGE: u32 = 256;
// With this many full, all of them go and what is still shown is made again.
const PICTURE_PAGES: usize = 16;

impl PathImage {
    fn bytes(&self) -> usize {
        if self.paged { 0 } else { self.src.w as usize * self.src.h as usize * 4 }
    }
}

pub(super) fn whole(size: Size) -> Pixels {
    Pixels { x: 0, y: 0, w: size[0], h: size[1] }
}

fn room_in(pages: &mut [GlyphPage], width: u32, height: u32) -> Option<(usize, u32, u32)> {
    for (i, page) in pages.iter_mut().enumerate() {
        if page.x + width <= page.size && height <= page.row_h {
            let x = page.x;
            page.x += width + 1;
            return Some((i, x, page.y));
        }
        if width <= page.size && page.y + page.row_h + 1 + height <= page.size {
            page.y += page.row_h + 1;
            page.x = width + 1;
            page.row_h = height;
            return Some((i, 0, page.y));
        }
    }
    None
}

/// One byte for a mask pixel: the mean of its subpixels, or its alpha where they are all the same.
fn coverage(pixel: u32) -> u8 {
    let [b, g, r, a] = pixel.to_le_bytes();
    if r == g && g == b {
        return a;
    }
    ((u32::from(r) + u32::from(g) + u32::from(b) + 1) / 3) as u8
}

const GLYPH_PAGE: u32 = 256;

impl Recorder {
    pub(crate) fn measure(
        &mut self,
        text: &str,
        size: i32,
        weight: i32,
        italic: bool,
        strike: bool,
        face: Face,
        letter_spacing: f32,
    ) -> (i32, i32) {
        let (w, h) = self.text.measure(text, Style { size, weight, italic, strike, face, letter_spacing });
        if self.scale == 1.0 {
            return (w, h);
        }
        ((w as f32 / self.scale).ceil() as i32, (h as f32 / self.scale).round() as i32)
    }


    pub(crate) fn text(
        &mut self,
        value: &str,
        x: i32,
        y: i32,
        size: i32,
        weight: i32,
        italic: bool,
        strike: bool,
        face: Face,
        letter_spacing: f32,
        color: u32,
        clip: Option<ElementRect>,
    ) -> Status {
        let clip = self.clipped(clip);
        if clip.w <= 0 || clip.h <= 0 {
            return Ok(());
        }
        let clip_rect = to_rect(clip);
        let mut items = std::mem::take(&mut self.text_scratch);
        items.clear();
        let style = Style { size, weight, italic, strike, face, letter_spacing };
        if let Err(error) = self.text.layout(value, style, &mut items) {
            self.text_scratch = items;
            return Err(Error::Driver {
                operation: "text engine layout",
                code: error.raw_os_error().unwrap_or(-1) as i64,
            });
        }
        let color = render_color(color, 1.0);
        // Gray coverage reads its gamma and contrast from the LCD parameters too.
        let lcd = matches!(self.formats.glyph, Format::LcdRgb8 | Format::Mask8);
        let kind = if self.formats.glyph == Format::LcdRgb8 && self.lcd.level > 0.0 {
            GlyphKind::Lcd
        } else {
            GlyphKind::Coverage
        };
        let mut start = self.glyph_arena.len();
        let mut result = Ok(());
        let origin = [on_scale(x, self.scale), on_scale(y, self.scale)];
        for item in &items {
            match *item {
                GlyphOut::Glyph { key, x, y } => match self.glyph(key, origin[0].saturating_add(x), origin[1].saturating_add(y), clip_rect) {
                    Ok(Some((slot, dst))) => self.glyph_arena.push(Glyph { atlas: slot.atlas, src: slot.src, dst, kind }),
                    Ok(None) => {}
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                },
                GlyphOut::Rect(mut rect) => {
                    rect.x = rect.x.saturating_add(origin[0]);
                    rect.y = rect.y.saturating_add(origin[1]);
                    let rect = to_rect(rect);
                    if !shows(rect, clip_rect) {
                        continue;
                    }
                    self.flush_glyphs(start, color, lcd, clip_rect);
                    self.push_op(Op::Fill { rect, radius: 0.0, color }, clip_rect);
                    start = self.glyph_arena.len();
                }
            }
        }
        if result.is_ok() {
            self.flush_glyphs(start, color, lcd, clip_rect);
        } else {
            self.glyph_arena.truncate(start);
        }
        self.text_scratch = items;
        result
    }

    fn flush_glyphs(&mut self, start: usize, color: Color, lcd: bool, clip: Rect) {
        let end = self.glyph_arena.len();
        if end > start {
            self.push_op(
                Op::Text {
                    glyphs: span_from(start, end),
                    color,
                    lcd,
                },
                clip,
            );
        }
    }

    pub(crate) fn underline(&mut self, style: Style) -> Option<(i32, i32)> {
        let (top, thick) = self.text.underline(style)?;
        let back = |v: i32| (v as f32 / self.scale).round() as i32;
        Some((back(top), back(thick).max(1)))
    }

    pub(crate) fn text_mask(&mut self, value: &str, style: Style) -> Option<(u32, u32, Vec<u8>)> {
        let (w, h) = self.text.measure(value, style);
        let (w, h) = (w.max(1), h.max(1));
        let mut items = Vec::new();
        self.text.layout(value, style, &mut items).ok()?;
        let mut out = vec![0u8; w as usize * h as usize];
        let mut put = |x: i32, y: i32, a: u8| {
            if x >= 0 && y >= 0 && x < w && y < h {
                let at = &mut out[y as usize * w as usize + x as usize];
                *at = (*at).max(a);
            }
        };
        for item in items {
            match item {
                GlyphOut::Glyph { key, x, y } => {
                    let Some(mask) = self.text.rasterize(key).filter(|m| m.valid() && m.width > 0) else { continue };
                    for (i, px) in mask.pixels.iter().enumerate() {
                        let (col, line) = (i as u32 % mask.width, i as u32 / mask.width);
                        put(x + mask.left + col as i32, y + mask.top + line as i32, (px >> 24) as u8);
                    }
                }
                GlyphOut::Rect(r) => (r.y..r.y + r.h).for_each(|y| (r.x..r.x + r.w).for_each(|x| put(x, y, 255))),
            }
        }
        let (w, h) = (w as u32, h as u32);
        if self.scale == 1.0 {
            return Some((w, h, out));
        }
        let to = |len: u32| ((len as f32 / self.scale).ceil() as u32).max(1);
        let (tw, th) = (to(w), to(h));
        let span = |i: u32, len: u32| {
            let from = ((i as f32 * self.scale) as u32).min(len - 1);
            from..(((i + 1) as f32 * self.scale).ceil() as u32).clamp(from + 1, len)
        };
        let mut small = Vec::with_capacity(tw as usize * th as usize);
        for y in 0..th {
            for x in 0..tw {
                let (xs, ys) = (span(x, w), span(y, h));
                let count = xs.len() as u32 * ys.len() as u32;
                let sum: u32 = ys.flat_map(|y| xs.clone().map(move |x| (y * w + x) as usize)).map(|at| u32::from(out[at])).sum();
                small.push((sum / count) as u8);
            }
        }
        Some((tw, th, small))
    }

    fn glyph(
        &mut self,
        key: GlyphKey,
        x: i32,
        y: i32,
        clip: Rect,
    ) -> Result<Option<(GlyphSlot, Rect)>, Error> {
        let slot = if let Some(&cached) = self.glyphs.get(&key) {
            let Some(slot) = cached else { return Ok(None) };
            slot
        } else {
            let Some(mask) = self.text.rasterize(key) else { return Ok(None) };
            if !mask.valid() {
                return Err(Error::InvalidArgument("invalid glyph mask"));
            }
            if mask.width == 0 || mask.height == 0 {
                self.glyphs.insert(key, None);
                return Ok(None);
            }
            let width = mask.width.checked_add(2).ok_or(Error::OutOfMemory)?;
            let height = mask.height.checked_add(2).ok_or(Error::OutOfMemory)?;
            let page = GLYPH_PAGE.max(width).max(height)
                .min(self.limits.texture[0])
                .min(self.limits.texture[1]);
            if width > page || height > page {
                return Err(Error::OutOfMemory);
            }
            let (index, px, py) = self.alloc_glyph(width, height, page);
            let id = self.glyph_pages[index].id;
            let format = self.formats.glyph;
            let bpp = format.bytes_per_pixel();
            let (mw, padded_w, padded_h) = (mask.width as usize, width as usize, height as usize);
            let mut bytes = vec![0; padded_w * padded_h * bpp];
            for (y, row) in mask.pixels.chunks_exact(mw).enumerate() {
                let dst = &mut bytes[((y + 1) * padded_w + 1) * bpp..((y + 1) * padded_w + 1 + mw) * bpp];
                match format {
                    Format::Mask8 => {
                        for (out, &pixel) in dst.iter_mut().zip(row) {
                            *out = coverage(pixel);
                        }
                    }
                    Format::LcdRgb8 => {
                        for (out, pixel) in dst.chunks_exact_mut(3).zip(row) {
                            let [b, g, r, _] = pixel.to_le_bytes();
                            out.copy_from_slice(&[r, g, b]);
                        }
                    }
                    Format::Bgra8 | Format::Rgba8 => {
                        for (out, pixel) in dst.chunks_exact_mut(4).zip(row) {
                            let a = (pixel >> 24) as u8;
                            out.copy_from_slice(&[a, a, a, a]);
                        }
                    }
                }
            }
            self.uploads.push_back(Upload::Write {
                id,
                region: Pixels { x: px as i32, y: py as i32, w: width, h: height },
                stride: padded_w * bpp,
                data: UploadData::Bytes(bytes),
            });
            let slot = GlyphSlot {
                atlas: id,
                src: Pixels { x: px as i32 + 1, y: py as i32 + 1, w: mask.width, h: mask.height },
                left: mask.left,
                top: mask.top,
            };
            self.glyphs.insert(key, Some(slot));
            slot
        };
        let dst = Rect {
            x: x.saturating_add(slot.left) as f32,
            y: y.saturating_add(slot.top) as f32,
            w: slot.src.w as f32,
            h: slot.src.h as f32,
        };
        Ok(shows(dst, clip).then_some((slot, dst)))
    }

    fn alloc_picture(&mut self, width: u32, height: u32) -> (Id, u32, u32) {
        if let Some((i, x, y)) = room_in(&mut self.picture_pages, width, height) {
            return (self.picture_pages[i].id, x, y);
        }
        if self.picture_pages.len() == PICTURE_PAGES {
            // A recording that draws from them is not replayed any more: their IDs are gone.
            self.retire_after_present.extend(self.picture_pages.drain(..).map(|page| page.id));
            self.path_images.retain(|_, image| !image.paged);
        }
        let id = self.id();
        let size = PICTURE_PAGE;
        self.uploads.push_back(Upload::Create { id, size: [size, size], format: self.formats.image, usage: Usage::Sampled });
        self.picture_pages.push(GlyphPage { id, size, x: width + 1, y: 0, row_h: height });
        (id, 0, 0)
    }

    // Repeats the 1px border so linear filtering doesn't bleed from neighboring atlas cells.
    fn page_picture(&mut self, pixels: &[u32], size: Size) -> (Id, Pixels) {
        let [w, h] = size;
        let (id, x, y) = self.alloc_picture(w + 2, h + 2);
        let mut cell = Vec::with_capacity((w as usize + 2) * (h as usize + 2));
        for row in 0..h + 2 {
            let from = (row.clamp(1, h) - 1) as usize * w as usize;
            let line = &pixels[from..from + w as usize];
            cell.push(line[0]);
            cell.extend_from_slice(line);
            cell.push(line[w as usize - 1]);
        }
        let data = UploadData::Pixels(cell);
        self.uploads.push_back(Upload::Write {
            id,
            region: Pixels { x: x as i32, y: y as i32, w: w + 2, h: h + 2 },
            stride: (w as usize + 2) * 4,
            data: if self.formats.image == Format::Rgba8 { data.into_rgba() } else { data },
        });
        (id, Pixels { x: x as i32 + 1, y: y as i32 + 1, w, h })
    }

    fn alloc_glyph(&mut self, width: u32, height: u32, size: u32) -> (usize, u32, u32) {
        if let Some(room) = room_in(&mut self.glyph_pages, width, height) {
            return room;
        }
        let id = self.id();
        self.uploads.push_back(Upload::Create {
            id,
            size: [size, size],
            format: self.formats.glyph,
            usage: Usage::Sampled,
        });
        self.glyph_pages.push(GlyphPage {
            id,
            size,
            x: width + 1,
            y: 0,
            row_h: height,
        });
        (self.glyph_pages.len() - 1, 0, 0)
    }

    pub(crate) fn image(
        &mut self,
        bitmap: &Rc<Bitmap>,
        dst: ElementRect,
        filter: Filter,
        opacity: f32,
        tint: Option<Color>,
        invert: f32,
    ) -> Status {
        let key = Rc::as_ptr(bitmap) as usize;
        let size = [bitmap.width as u32, bitmap.height as u32];
        let resident = self.images.get(&key).and_then(|entry| {
            (entry.size == size
                && entry
                    .weak
                    .upgrade()
                    .is_some_and(|other| Rc::ptr_eq(&other, bitmap)))
            .then_some(entry.id)
        });
        let id = match resident {
            Some(id) => id,
            None => {
                if let Some(old) = self.images.remove(&key) {
                    self.retire_after_present.push(old.id);
                }
                let id = self.upload_bitmap(UploadData::Image(bitmap.clone()), size);
                self.images.insert(
                    key,
                    ImageEntry {
                        weak: Rc::downgrade(bitmap),
                        id,
                        size,
                    },
                );
                id
            }
        };
        self.emit_full_image(id, size, dst, filter, opacity, tint, invert);
        Ok(())
    }

    pub(crate) fn native_frame(&mut self, slot: &mut Option<(Id, Size)>, size: Size) -> Id {
        if let Some((id, current)) = *slot {
            if current == size && id.generation() == self.generation {
                return id;
            }
            self.retire_native(id);
        }
        let id = self.id();
        self.live_ids.insert(id);
        *slot = Some((id, size));
        id
    }

    pub(crate) fn retire_native(&mut self, id: Id) {
        if id.generation() == self.generation && self.live_ids.contains(&id) {
            self.retire_after_present.push(id);
        }
    }

    pub(crate) fn native_image(&mut self, id: Id, size: Size, dst: ElementRect) {
        // A native frame changes without the row knowing.
        if let Some(taping) = self.taping.as_mut() {
            taping.ok = false;
        }
        if id.generation() != self.generation {
            return;
        }
        self.emit_full_image(id, size, dst, Filter::Linear, 1.0, None, 0.0);
    }

    pub(crate) fn has_cached_image(&self, identity: u64, size: Size) -> bool {
        let size = size.map(|len| on_scale(len as i32, self.scale).max(0) as u32);
        size[0] > 0 && size[1] > 0 && self.path_images.contains_key(&(identity, size[0], size[1]))
    }

    pub(crate) fn draw_cached_image(
        &mut self,
        identity: u64,
        rect: ElementRect,
        tint: Option<Color>,
        invert: f32,
        provide: impl FnOnce() -> Option<(Size, Arc<Vec<u32>>)>,
    ) -> bool {
        if rect.w <= 0 || rect.h <= 0 || self.raster_clip().is_none() {
            return false;
        }
        let of = |len: i32| on_scale(len, self.scale).max(1) as u32;
        let key = (identity, of(rect.w), of(rect.h));
        let resident = match self.path_images.get_mut(&key) {
            Some(image) => {
                image.last_used = self.clock;
                Some((image.id, image.src))
            }
            None => None,
        };
        let mut uploaded = false;
        let drawn = resident.or_else(|| {
            let (src_size, pixels) = provide()?;
            if src_size[0] == 0
                || src_size[1] == 0
                || (src_size[0] as usize).checked_mul(src_size[1] as usize) != Some(pixels.len())
            {
                return None;
            }
            let size = [src_size[0].min(key.1).max(1), src_size[1].min(key.2).max(1)];
            let data = if size == src_size {
                UploadData::SharedPixels(pixels)
            } else {
                UploadData::Pixels(downscale(&pixels, src_size, size))
            };
            let paged = size[0].max(size[1]) <= PAGED_PICTURE;
            let (id, src) = if paged {
                let pixels = match &data {
                    UploadData::SharedPixels(pixels) => pixels.as_slice(),
                    UploadData::Pixels(pixels) => pixels,
                    _ => unreachable!(),
                };
                self.page_picture(pixels, size)
            } else {
                (self.upload_bitmap(data, size), whole(size))
            };
            self.keep_path_image(key, PathImage { id, src, paged, last_used: self.clock });
            uploaded = true;
            Some((id, src))
        });
        // While another size decodes, stretch the largest variant already resident.
        let drawn = drawn.or_else(|| {
            self.path_images
                .iter()
                .filter(|(other, _)| other.0 == identity)
                .max_by_key(|(_, image)| image.src.w as u64 * image.src.h as u64)
                .map(|(_, image)| (image.id, image.src))
        });
        if let Some((id, src)) = drawn {
            self.emit_image(id, src, rect, Filter::Linear, 1.0, tint, invert);
        }
        uploaded
    }

    fn keep_path_image(&mut self, key: (u64, u32, u32), image: PathImage) {
        self.path_image_bytes += image.bytes();
        self.path_images.insert(key, image);
        let variants = self.path_images.keys().filter(|k| k.0 == key.0).count();
        if variants > PATH_IMAGE_VARIANTS {
            self.evict_path_image(|k| k.0 == key.0 && *k != key);
        }
        while self.path_image_bytes > PATH_IMAGE_BUDGET && self.path_images.len() > 1 {
            if !self.evict_path_image(|k| *k != key) { break; }
        }
    }

    fn evict_path_image(&mut self, eligible: impl Fn(&(u64, u32, u32)) -> bool) -> bool {
        let oldest = self
            .path_images
            .iter()
            .filter(|(key, _)| eligible(key))
            .min_by_key(|(_, image)| image.last_used)
            .map(|(key, _)| *key);
        let Some(image) = oldest.and_then(|key| self.path_images.remove(&key)) else { return false };
        self.path_image_bytes -= image.bytes();
        if !image.paged { self.retire_after_present.push(image.id); }
        true
    }

    fn upload_bitmap(&mut self, data: UploadData, size: Size) -> Id {
        let id = self.id();
        let format = self.formats.image;
        self.uploads.push_back(Upload::Create {
            id,
            size,
            format,
            usage: Usage::Sampled,
        });
        let data = if format == Format::Rgba8 { data.into_rgba() } else { data };
        self.uploads.push_back(Upload::Write {
            id,
            region: Pixels {
                x: 0,
                y: 0,
                w: size[0],
                h: size[1],
            },
            stride: size[0] as usize * 4,
            data,
        });
        id
    }
}

pub(crate) fn downscale(pixels: &[u32], src: Size, size: Size) -> Vec<u32> {
    let (sw, sh) = (src[0] as usize, src[1] as usize);
    let (dw, dh) = (size[0] as usize, size[1] as usize);
    let spans = |from: usize, to: usize| -> Vec<(usize, usize, Vec<f32>)> {
        let scale = from as f32 / to as f32;
        (0..to)
            .map(|i| {
                let (start, end) = (i as f32 * scale, (i + 1) as f32 * scale);
                let first = start.floor() as usize;
                let last = (end.ceil() as usize).min(from).max(first + 1);
                let weights = (first..last)
                    .map(|p| ((p + 1) as f32).min(end) - (p as f32).max(start))
                    .collect();
                (first, last, weights)
            })
            .collect()
    };
    let columns = spans(sw, dw);
    let rows = spans(sh, dh);
    let mut horizontal = vec![[0f32; 4]; dw * sh];
    for y in 0..sh {
        let line = &pixels[y * sw..(y + 1) * sw];
        for (x, (first, _, weights)) in columns.iter().enumerate() {
            let mut sum = [0f32; 4];
            for (offset, weight) in weights.iter().enumerate() {
                let pixel = line[first + offset].to_le_bytes();
                for c in 0..4 {
                    sum[c] += pixel[c] as f32 * weight;
                }
            }
            horizontal[y * dw + x] = sum;
        }
    }
    let area = (sw as f32 / dw as f32) * (sh as f32 / dh as f32);
    let mut out = Vec::with_capacity(dw * dh);
    for (first, _, weights) in &rows {
        for x in 0..dw {
            let mut sum = [0f32; 4];
            for (offset, weight) in weights.iter().enumerate() {
                let pixel = horizontal[(first + offset) * dw + x];
                for c in 0..4 {
                    sum[c] += pixel[c] * weight;
                }
            }
            let channel = |c: usize| (sum[c] / area).round().clamp(0.0, 255.0) as u8;
            out.push(u32::from_le_bytes([channel(0), channel(1), channel(2), channel(3)]));
        }
    }
    out
}
