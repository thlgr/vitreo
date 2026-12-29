use crate::render::{Batch, Color, Draw, Format, Load, Op, Pass, Pixels, Target};
use crate::Rect;

use super::blur_support;

/// The batches a backend keeps past the call that handed them, and emptied ones to give back.
#[derive(Default)]
pub struct Handed {
    pub batches: Vec<Batch>,
    pub spare: Vec<Batch>,
}

impl Handed {
    pub fn take(&mut self, batch: &mut Batch, pending: bool) -> usize {
        if !pending {
            for mut read in self.batches.drain(..) {
                read.clear();
                self.spare.push(read);
            }
        }
        let back = self.spare.pop().unwrap_or_default();
        self.batches.push(std::mem::replace(batch, back));
        self.batches.len() - 1
    }
}

#[inline]
pub fn scroll_fits(scene: [u32; 2], source: Pixels, dy: i32) -> bool {
    let [width, height] = scene;
    !(source.x < 0
        || source.y < 0
        || source.w == 0
        || source.h == 0
        || source.w > width.saturating_sub(source.x as u32)
        || source.h > height.saturating_sub(source.y as u32)
        || dy == 0
        || dy.unsigned_abs() >= source.h)
}

/// A pass, its draws lent for the call or in a batch the backend was handed.
#[derive(Clone, Copy)]
pub struct Drawn<'a> {
    pub target: Target,
    pub origin: [i32; 2],
    pub load: Load,
    pub damage: &'a [Pixels],
    pub draws: Draws<'a>,
}

impl<'a> Drawn<'a> {
    #[inline]
    pub fn lent(pass: Pass<'a>) -> Self {
        Self { target: pass.target, origin: pass.origin, load: pass.load, damage: pass.damage, draws: Draws::Lent(pass.draws) }
    }
}

#[derive(Clone, Copy)]
pub enum Draws<'a> {
    Lent(&'a [Draw<'a>]),
    Handed(&'a Batch, &'a [Op]),
}

impl<'a> Draws<'a> {
    #[inline]
    pub fn len(self) -> usize {
        match self {
            Draws::Lent(draws) => draws.len(),
            Draws::Handed(_, ops) => ops.len(),
        }
    }

    #[inline]
    pub fn get(self, index: usize) -> Draw<'a> {
        match self {
            Draws::Lent(draws) => draws[index],
            Draws::Handed(batch, ops) => batch.draw(&ops[index]),
        }
    }

    #[inline]
    pub fn after(self, index: usize) -> Self {
        match self {
            Draws::Lent(draws) => Draws::Lent(&draws[index..]),
            Draws::Handed(batch, ops) => Draws::Handed(batch, &ops[index..]),
        }
    }

    #[inline]
    pub fn iter(self) -> impl Iterator<Item = Draw<'a>> {
        (0..self.len()).map(move |index| self.get(index))
    }
}

#[inline]
pub fn render_color(color: Color) -> (u32, f32) {
    let a = color[3] as u32;
    if a == 0 {
        return (0, 0.0);
    }
    let straight = |channel: u8| ((channel as u32 * 255 + a / 2) / a).min(255);
    (
        straight(color[0]) << 16 | straight(color[1]) << 8 | straight(color[2]),
        a as f32 / 255.0,
    )
}

#[inline]
pub fn rgba(color: u32, alpha: f32) -> [f32; 4] {
    [
        channel(color, 16),
        channel(color, 8),
        channel(color, 0),
        alpha,
    ]
}

#[inline]
fn channel(color: u32, shift: u32) -> f32 {
    ((color >> shift) & 255) as f32 / 255.0
}

#[inline]
pub fn target_local(mut rect: Rect, origin: Rect) -> Rect {
    rect.x -= origin.x;
    rect.y -= origin.y;
    rect
}

#[inline]
pub fn corner_squares(rect: Rect, r: i32) -> [(Rect, i32, i32); 4] {
    let right = rect.x + rect.w - r;
    let bottom = rect.y + rect.h - r;
    [
        (Rect { x: rect.x, y: rect.y, w: r, h: r }, 0, 0),
        (Rect { x: right, y: rect.y, w: r, h: r }, r, 0),
        (Rect { x: rect.x, y: bottom, w: r, h: r }, 0, r),
        (Rect { x: right, y: bottom, w: r, h: r }, r, r),
    ]
}

/// Whether a draw touches a visible corner of a rounded clip: without one it needs no offscreen group.
pub(super) fn reaches_corner(draws: Draws<'_>, rect: Rect, radius: i32, visible: Rect) -> bool {
    let r = radius.clamp(0, (rect.w / 2).min(rect.h / 2).max(0));
    let corners = [
        Rect { x: rect.x, y: rect.y, w: r, h: r },
        Rect { x: rect.x + rect.w - r, y: rect.y, w: r, h: r },
        Rect { x: rect.x, y: rect.y + rect.h - r, w: r, h: r },
        Rect { x: rect.x + rect.w - r, y: rect.y + rect.h - r, w: r, h: r },
    ]
    .map(|corner| corner.intersect(visible));
    let touches = |bounds: Rect| {
        corners.iter().any(|corner| {
            let hit = corner.intersect(bounds);
            hit.w > 0 && hit.h > 0
        })
    };
    let mut clips = vec![visible];
    for op in draws.iter() {
        let clip = *clips.last().unwrap();
        let bounds = match op {
            Draw::PushClip { rect, .. } => {
                clips.push(clip.intersect(rect.to_pixel_rect()));
                continue;
            }
            Draw::PopClip => {
                clips.pop();
                if clips.is_empty() {
                    return false;
                }
                continue;
            }
            Draw::Text { glyphs, .. } => {
                if glyphs.iter().any(|glyph| touches(glyph.dst.to_pixel_rect().intersect(clip))) {
                    return true;
                }
                continue;
            }
            Draw::Fill { rect, .. }
            | Draw::Stroke { rect, .. }
            | Draw::Wedge { rect, .. }
            | Draw::Radial { rect, .. }
            | Draw::Backdrop { rect, .. } => rect.to_pixel_rect(),
            Draw::Image { dst, .. } => dst.to_pixel_rect(),
            Draw::Shadow { rect, inset: true, .. } => rect.to_pixel_rect(),
            Draw::Shadow { rect, offset, blur, spread, .. } => {
                let mut shadow = rect.to_pixel_rect();
                shadow.x += native_scalar(offset[0]);
                shadow.y += native_scalar(offset[1]);
                shadow.inflate(blur_support(native_scalar(blur)) + native_scalar(spread) + 1)
            }
        };
        if touches(bounds.intersect(clip)) {
            return true;
        }
    }
    true
}

#[inline]
pub(super) fn rounds(rect: Rect, radius: i32, clip: Rect) -> bool {
    let r = radius.clamp(0, (rect.w / 2).min(rect.h / 2).max(0));
    if r == 0 {
        return false;
    }
    let inside_x = clip.x >= rect.x + r && clip.x + clip.w <= rect.x + rect.w - r;
    let inside_y = clip.y >= rect.y + r && clip.y + clip.h <= rect.y + rect.h - r;
    !(inside_x || inside_y)
}

pub fn convert_pixels(format: Format, region: Pixels, stride: usize, bytes: &[u8]) -> Vec<u32> {
    let (w, h) = (region.w as usize, region.h as usize);
    let row_bytes = w * format.bytes_per_pixel();
    let mut pixels = vec![0u32; w * h];
    for y in 0..h {
        format.decode_row_bgra(&bytes[y * stride..y * stride + row_bytes], &mut pixels[y * w..(y + 1) * w]);
    }
    pixels
}

#[inline]
pub fn native_scalar(value: f32) -> i32 {
    value.round().clamp(i32::MIN as f32, i32::MAX as f32) as i32
}
