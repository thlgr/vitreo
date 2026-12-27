use vitreo_core::render::{Color, Draw, Pixels, Rect};

pub const WHITE: Color = [255; 4];
pub const BLACK: Color = [0, 0, 0, 255];
pub const RED: Color = [255, 0, 0, 255];
pub const GREEN: Color = [0, 200, 0, 255];
pub const BLUE: Color = [0, 0, 255, 255];
pub const TEAL: Color = [20, 140, 160, 255];
pub const NOTHING: Color = [0; 4];

pub fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x: x as f32, y: y as f32, w: w as f32, h: h as f32 }
}

pub fn pixels(x: i32, y: i32, w: u32, h: u32) -> Pixels {
    Pixels { x, y, w, h }
}

pub fn within(area: Pixels, x: i32, y: i32) -> bool {
    x >= area.x && y >= area.y && x < area.x + area.w as i32 && y < area.y + area.h as i32
}

pub fn fill(rect: Rect, color: Color) -> Draw<'static> {
    Draw::Fill { rect, radius: 0.0, color }
}

/// A different opaque color at nearly every pixel of a 64 by 64 scene.
pub fn pattern(x: i32, y: i32) -> Color {
    [(x * 4) as u8, (y * 4) as u8, ((x ^ y) * 4) as u8, 255]
}

pub fn levels(color: Color) -> [f32; 4] {
    color.map(f32::from)
}

/// Premultiplied `color` over `under`, covering this much of the pixel.
pub fn blend(under: Color, color: [f32; 4], coverage: f32) -> Color {
    let left = 1.0 - coverage * color[3] / 255.0;
    std::array::from_fn(|i| (color[i] * coverage + f32::from(under[i]) * left).round() as u8)
}

pub fn over(under: Color, color: Color) -> Color {
    blend(under, levels(color), 1.0)
}

/// How much of the pixel a box with round corners covers: all or nothing along its sides, and one
/// pixel of slope along the corners' arcs.
pub fn coverage(rect: Rect, radius: f32, x: i32, y: i32) -> f32 {
    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
    let (right, bottom) = (rect.x + rect.w, rect.y + rect.h);
    if px < rect.x || py < rect.y || px >= right || py >= bottom {
        return 0.0;
    }
    let r = radius.min(rect.w.min(rect.h) * 0.5);
    let dx = (rect.x + r - px).max(px - (right - r)).max(0.0);
    let dy = (rect.y + r - py).max(py - (bottom - r)).max(0.0);
    if r <= 0.0 || dx == 0.0 || dy == 0.0 {
        return 1.0;
    }
    (r + 0.5 - dx.hypot(dy)).clamp(0.0, 1.0)
}

/// The radius of each of the three boxes that make a blur.
pub fn box_radius(blur: i32) -> i32 {
    (blur as f32 * 0.56).round().max(1.0) as i32
}

/// A line averaged three times over `2 * radius + 1` values, mirrored at its ends.
pub fn blurred(line: &[f32], radius: i32) -> Vec<f32> {
    let len = line.len() as i32;
    let mut line = line.to_vec();
    for _ in 0..3 {
        line = (0..len)
            .map(|at| {
                let sum: f32 = (at - radius..=at + radius)
                    .map(|i| {
                        let i = i.rem_euclid(2 * len);
                        line[i.min(2 * len - 1 - i) as usize]
                    })
                    .sum();
                sum / (2 * radius + 1) as f32
            })
            .collect();
    }
    line
}
