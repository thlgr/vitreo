use vitreo_core::render::support::{render_color, rgba};
use vitreo_core::render::{Color, LcdParams, Pixels};
use vitreo_core::Rect;

pub(crate) const LOOSE_SLOTS: usize = 8;

pub(crate) const PAGE_LOOSE: u16 = 0;
pub(crate) const PAGE_GLYPHS: u16 = 1 << 14;
pub(crate) const PAGE_PICTURES: u16 = 2 << 14;

const NO_CLIP: [u16; 4] = [0, 0, u16::MAX, u16::MAX];

mod kind {
    pub const SOLID: u16 = 0;
    pub const FILL: u16 = 1;
    pub const STROKE: u16 = 2;
    pub const RADIAL_TWO_STOP: u16 = 3;
    pub const WEDGE: u16 = 4;
    pub const PICTURE: u16 = 5;
    pub const COMPOSITE: u16 = 6;
    pub const BOX_BLUR: u16 = 7;
    pub const SHADOW: u16 = 8;
    pub const DOWNSAMPLE: u16 = 9;
    pub const GLYPH: u16 = 10;
    pub const RADIAL_SEGMENT: u16 = 11;
    pub const KERNEL_BLUR: u16 = 12;
}

const COMPOSITE_UNDERLAY: f32 = 0.0;
const COMPOSITE_OVER: f32 = 1.0;
const COMPOSITE_RESTORE_CORNERS: f32 = 2.0;

pub(crate) const INSTANCE_ATTRIBUTES: [wgpu::VertexAttribute; 8] = wgpu::vertex_attr_array![
    0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4,
    5 => Uint16x4, 6 => Uint16x2, 7 => Float32x2,
];

// What each kind keeps in `p0`, `p1` and `p2`, where `-` is unused. `color` is the color unless noted.
//
// | kind            | p0                                      | p1                         | p2                       |
// | --------------- | --------------------------------------- | -------------------------- | ------------------------ |
// | SOLID           | -, -, alpha, -                          | -                          | -                        |
// | FILL            | radius, -, alpha, -                     | -                          | -                        |
// | STROKE          | radius, width, alpha, -                 | -                          | -                        |
// | WEDGE           | -, -, alpha, -                          | sin, cos of start, of end  | -                        |
// | RADIAL_TWO_STOP | radius, -, 1, start stop                | gradient area              | end r, g, b, end stop    |
// | RADIAL_SEGMENT  | radius, `RadialSide`, end a, start stop | gradient area              | end r, g, b, end stop    |
// | PICTURE         | -, -, opacity, invert                   | -, -, is mask, is tinted   | UV rect, all 0 for whole |
// | GLYPH           | -, -, gray contrast, -                  | atlas x, y, is mask, -     | gamma ratios             |
// | SHADOW          | box radius, inset, alpha, (1)           | `rect` in shadow, its size | (2), box in shadow       |
// | COMPOSITE       | keeps alpha, radius, 1, `COMPOSITE_*`   | area the source covers (3) | (3)                      |
// | BOX_BLUR        | axis x, y, radius, -                    | -                          | -                        |
// | KERNEL_BLUR (4) | step x, y, center weight, -             | pairs 1 and 2              | pairs 3 and 4            |
// | DOWNSAMPLE      | -                                       | grid start x, y, -, -      | source area              |
//
// 1. Box width minus shadow width, which is the same for the height.
// 2. The size of the blurred mask, or 0 and the corner radius of a shadow drawn without one.
// 3. Grid x, y, -, 1 for a source a quarter the size, which leaves `p1` unused; the rounded box for
//    `COMPOSITE_RESTORE_CORNERS`.
// 4. A pair is an offset and its weight. `color` holds pairs 5 and 6.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Instance {
    pub rect: [f32; 4],
    pub color: [f32; 4],
    pub p0: [f32; 4],
    pub p1: [f32; 4],
    pub p2: [f32; 4],
    // Target-local [l, t, r, b], cut in the vertex shader so a clip change keeps the batch.
    pub clip: [u16; 4],
    pub kind: u16,
    pub page: u16,
    pub inv_target_size: [f32; 2],
}

impl Instance {
    fn base(rect: [f32; 4], color: [f32; 4], kind: u16) -> Self {
        Self {
            rect,
            color,
            p0: [0.0; 4],
            p1: [0.0; 4],
            p2: [0.0; 4],
            clip: NO_CLIP,
            kind,
            page: PAGE_LOOSE,
            inv_target_size: [0.0; 2],
        }
    }

    fn from_rect(rect: Rect, rgb: u32, kind: u16) -> Self {
        Self::base(rect_f32(rect), rgba(rgb, 1.0), kind)
    }

    pub fn localize(&mut self, origin: Rect) {
        let (x, y) = (origin.x as f32, origin.y as f32);
        self.rect[0] -= x;
        self.rect[1] -= y;
        if matches!(self.kind, kind::RADIAL_TWO_STOP | kind::RADIAL_SEGMENT) {
            self.p1[0] -= x;
            self.p1[1] -= y;
        }
    }

    pub fn solid(rect: Rect, rgb: u32, alpha: f32) -> Self {
        let mut item = Self::from_rect(rect, rgb, kind::SOLID);
        item.p0[2] = alpha;
        item
    }

    pub fn fill(rect: Rect, rgb: u32, alpha: f32, radius: i32) -> Self {
        let mut item = Self::from_rect(rect, rgb, kind::FILL);
        item.p0 = [clamped_radius(rect, radius), 0.0, alpha.clamp(0.0, 1.0), 0.0];
        item
    }

    pub fn stroke(rect: Rect, rgb: u32, alpha: f32, radius: i32, width: i32) -> Self {
        let mut item = Self::from_rect(rect, rgb, kind::STROKE);
        item.p0 = [clamped_radius(rect, radius), width as f32, alpha.clamp(0.0, 1.0), 0.0];
        item
    }

    pub fn wedge(rect: Rect, rgb: u32, alpha: f32, start_rad: f32, end_rad: f32) -> Self {
        let (s0, c0) = start_rad.sin_cos();
        let (s1, c1) = end_rad.sin_cos();
        let mut item = Self::from_rect(rect, rgb, kind::WEDGE);
        item.p0[2] = alpha;
        item.p1 = [s0, c0, s1, c1];
        item
    }

    pub fn radial_two_stop(
        rect: [f32; 4],
        area: [f32; 4],
        radius: f32,
        start: (f32, Color),
        end: (f32, Color),
    ) -> Self {
        let [r, g, b, _] = unit_color(end.1);
        let mut item = Self::base(rect, unit_color(start.1), kind::RADIAL_TWO_STOP);
        item.p0 = [radius, 0.0, 1.0, start.0];
        item.p1 = area;
        item.p2 = [r, g, b, end.0];
        item
    }

    pub fn radial_segment(
        rect: [f32; 4],
        area: [f32; 4],
        radius: f32,
        start: (f32, Color),
        end: (f32, Color),
        side: RadialSide,
    ) -> Self {
        let [r, g, b, a] = unit_color(end.1);
        let mut item = Self::base(rect, unit_color(start.1), kind::RADIAL_SEGMENT);
        item.p0 = [radius, side as i8 as f32, a, start.0];
        item.p1 = area;
        item.p2 = [r, g, b, end.0];
        item
    }

    pub fn picture(
        rect: Rect,
        src: Pixels,
        tex_size: (u32, u32),
        is_mask: bool,
        opacity: f32,
        tint: Option<Color>,
        invert: f32,
    ) -> Self {
        let (w, h) = (tex_size.0 as f32, tex_size.1 as f32);
        let (rgb, tint_alpha) = tint.map_or((0xffffff, 1.0), render_color);
        let mut item = Self::from_rect(rect, rgb, kind::PICTURE);
        item.p0 = [0.0, 0.0, (opacity * tint_alpha).clamp(0.0, 1.0), invert.clamp(0.0, 1.0)];
        item.p1 = [0.0, 0.0, flag(is_mask), flag(tint.is_some())];
        item.p2 = [src.x as f32 / w, src.y as f32 / h, src.w as f32 / w, src.h as f32 / h];
        item
    }

    pub fn halve(target_bounds: Rect, uv_extent: Option<[f32; 2]>) -> Self {
        let mut item = Self::from_rect(target_bounds, 0xffffff, kind::PICTURE);
        item.p0[2] = 1.0;
        if let Some([u, v]) = uv_extent {
            item.p2 = [0.0, 0.0, u, v];
        }
        item
    }

    pub fn glyph(visible: Rect, rgb: u32, src_origin: [i32; 2], is_mask: bool, params: LcdParams) -> Self {
        let mut item = Self::from_rect(visible, rgb, kind::GLYPH);
        item.p0[2] = params.gray_contrast;
        item.p1 = [src_origin[0] as f32, src_origin[1] as f32, flag(is_mask), 0.0];
        item.p2 = params.gamma_ratios;
        item
    }

    pub fn shadow(
        rgb: u32,
        alpha: f32,
        bounds: Rect,
        roi: Rect,
        rect: Rect,
        radius: i32,
        inset: bool,
    ) -> Self {
        let mut item = Self::from_rect(roi, rgb, kind::SHADOW);
        item.p0 = [radius as f32, flag(inset), alpha.clamp(0.0, 1.0), (rect.w - bounds.w) as f32];
        item.p1 = [(roi.x - bounds.x) as f32, (roi.y - bounds.y) as f32, bounds.w as f32, bounds.h as f32];
        item.p2 = [0.0, 0.0, (rect.x - bounds.x) as f32, (rect.y - bounds.y) as f32];
        item
    }

    pub fn with_mask(mut self, size: (u32, u32)) -> Self {
        self.p2[0] = size.0 as f32;
        self.p2[1] = size.1 as f32;
        self
    }

    pub fn without_mask(mut self, shape_radius: i32) -> Self {
        self.p2[1] = shape_radius as f32;
        self
    }

    pub fn composite_backdrop(rect: Rect, radius: i32, area: Rect, over_layer: bool) -> Self {
        let mut item = Self::from_rect(rect, 0xffffff, kind::COMPOSITE);
        item.p0 = [0.0, radius.max(0) as f32, 1.0, if over_layer { COMPOSITE_OVER } else { COMPOSITE_UNDERLAY }];
        item.p1 = rect_f32(area);
        item
    }

    pub fn composite_scaled_backdrop(rect: Rect, radius: i32, grid_offset: [f32; 2]) -> Self {
        let mut item = Self::from_rect(rect, 0xffffff, kind::COMPOSITE);
        item.p0 = [0.0, radius.max(0) as f32, 1.0, COMPOSITE_OVER];
        item.p2 = [grid_offset[0], grid_offset[1], 0.0, 1.0];
        item
    }

    pub fn composite_layer_corner(
        rect: Rect,
        visible: Rect,
        radius: i32,
        atlas_origin: [i32; 2],
        atlas_size: (u32, u32),
    ) -> Self {
        let mut item = Self::from_rect(rect, 0xffffff, kind::COMPOSITE);
        item.p0 = [1.0, radius as f32, 1.0, COMPOSITE_UNDERLAY];
        item.p1 = [atlas_origin[0] as f32, atlas_origin[1] as f32, atlas_size.0 as f32, atlas_size.1 as f32];
        item.clip = [
            visible.x as u16,
            visible.y as u16,
            (visible.x + visible.w) as u16,
            (visible.y + visible.h) as u16,
        ];
        item
    }

    pub fn composite_scene_corner(
        rect: Rect,
        visible: Rect,
        radius: i32,
        atlas_origin: [i32; 2],
        atlas_size: (u32, u32),
    ) -> Self {
        let mut item = Self::from_rect(visible, 0xffffff, kind::COMPOSITE);
        item.p0 = [0.0, radius as f32, 1.0, COMPOSITE_RESTORE_CORNERS];
        item.p1 = [atlas_origin[0] as f32, atlas_origin[1] as f32, atlas_size.0 as f32, atlas_size.1 as f32];
        item.p2 = rect_f32(rect);
        item
    }

    pub fn box_blur(target_bounds: Rect, axis: [f32; 2], radius: i32) -> Self {
        let mut item = Self::from_rect(target_bounds, 0xffffff, kind::BOX_BLUR);
        item.p0 = [axis[0], axis[1], radius.max(1) as f32, 0.0];
        item
    }

    pub fn kernel_blur(target_bounds: Rect, step: [f32; 2], center_weight: f32, pairs: &[[f32; 2]; 6]) -> Self {
        let pack = |i: usize| [pairs[i][0], pairs[i][1], pairs[i + 1][0], pairs[i + 1][1]];
        let mut item = Self::from_rect(target_bounds, 0xffffff, kind::KERNEL_BLUR);
        item.p0 = [step[0], step[1], center_weight, 0.0];
        item.p1 = pack(0);
        item.p2 = pack(2);
        item.color = pack(4);
        item
    }

    pub fn downsample(target_bounds: Rect, grid_start: [f32; 2], roi: Rect) -> Self {
        let mut item = Self::from_rect(target_bounds, 0xffffff, kind::DOWNSAMPLE);
        item.p1 = [grid_start[0], grid_start[1], 0.0, 0.0];
        item.p2 = rect_f32(roi);
        item
    }
}

fn rect_f32(rect: Rect) -> [f32; 4] {
    [rect.x as f32, rect.y as f32, rect.w as f32, rect.h as f32]
}

fn clamped_radius(rect: Rect, radius: i32) -> f32 {
    radius.max(0).min(rect.w / 2).min(rect.h / 2) as f32
}

fn unit_color(color: Color) -> [f32; 4] {
    color.map(|channel| f32::from(channel) / 255.0)
}

fn flag(value: bool) -> f32 {
    if value { 1.0 } else { 0.0 }
}

#[derive(Clone, Copy)]
#[repr(i8)]
pub(crate) enum RadialSide {
    BeforeFirst = -1,
    Between = 0,
    AfterLast = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Shader {
    Main,
    Solid,
    Composite,
    CompositeOver,
    BoxBlur,
    Downsample,
    Picture,
    Halve,
    KernelBlur,
}

impl Shader {
    pub const ALL: [Shader; 9] = [
        Shader::Main,
        Shader::Solid,
        Shader::Composite,
        Shader::CompositeOver,
        Shader::BoxBlur,
        Shader::Downsample,
        Shader::Picture,
        Shader::Halve,
        Shader::KernelBlur,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Sampling {
    Linear,
    Nearest,
    Mirror,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextureKind {
    Mask,
    Picture,
    Target,
}

#[derive(Clone)]
pub(crate) struct Texture {
    pub raw: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub size: (u32, u32),
    pub serial: u64,
    pub kind: TextureKind,
}

impl Texture {
    pub fn bounds(&self) -> Rect {
        Rect { x: 0, y: 0, w: self.size.0 as i32, h: self.size.1 as i32 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn instances_have_the_layout_the_shaders_read() {
        assert_eq!(size_of::<Instance>(), 100);
        let offsets = [
            offset_of!(Instance, rect),
            offset_of!(Instance, color),
            offset_of!(Instance, p0),
            offset_of!(Instance, p1),
            offset_of!(Instance, p2),
            offset_of!(Instance, clip),
            offset_of!(Instance, kind),
            offset_of!(Instance, inv_target_size),
        ];
        assert_eq!(INSTANCE_ATTRIBUTES.map(|attribute| attribute.offset as usize), offsets);
        assert_eq!(offset_of!(Instance, page), offset_of!(Instance, kind) + 2);
    }
}
