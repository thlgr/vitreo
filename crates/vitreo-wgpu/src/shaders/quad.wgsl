const KIND_SOLID: u32 = 0u;
const KIND_FILL: u32 = 1u;
const KIND_STROKE: u32 = 2u;
const KIND_RADIAL_TWO_STOP: u32 = 3u;
const KIND_WEDGE: u32 = 4u;
const KIND_PICTURE: u32 = 5u;
const KIND_SHADOW: u32 = 8u;
const KIND_GLYPH: u32 = 10u;
const KIND_RADIAL_SEGMENT: u32 = 11u;

const PAGE_INDEX_MASK: u32 = 0x3fffu;
const PAGE_TAG_SHIFT: u32 = 14u;
const PAGE_TAG_GLYPHS: u32 = 1u;
const PAGE_TAG_PICTURES: u32 = 2u;

struct Item {
    @location(0) rect: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) p0: vec4<f32>,
    @location(3) p1: vec4<f32>,
    @location(4) p2: vec4<f32>,
    @location(5) clip: vec4<u32>,
    @location(6) tag: vec2<u32>,
    @location(7) inv_target_size: vec2<f32>,
}

struct Quad {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat, either) rect: vec4<f32>,
    @location(2) @interpolate(flat, either) color: vec4<f32>,
    @location(3) @interpolate(flat, either) p0: vec4<f32>,
    @location(4) @interpolate(flat, either) p1: vec4<f32>,
    @location(5) @interpolate(flat, either) p2: vec4<f32>,
    @location(6) @interpolate(flat, either) tag: vec2<u32>,
}

@vertex
fn quad(@builtin(vertex_index) index: u32, item: Item) -> Quad {
    let corner = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    let whole = item.rect.xy + corner * item.rect.zw;
    // Clipping the quad here keeps shading exact because fragment shaders use pixel position
    // and the unclipped rect; only interpolated UVs need adjusting.
    let clip = vec4<f32>(item.clip);
    let pixel = min(max(whole, clip.xy), clip.zw);
    var uv = corner;
    if any(pixel != whole) {
        uv = (pixel - item.rect.xy) / max(item.rect.zw, vec2<f32>(1e-6));
    }
    if item.tag.x == KIND_PICTURE && item.p2.z > 0.0 {
        uv = item.p2.xy + uv * item.p2.zw;
    }
    var out: Quad;
    out.position = vec4<f32>(
        2.0 * pixel.x * item.inv_target_size.x - 1.0,
        1.0 - 2.0 * pixel.y * item.inv_target_size.y,
        0.0,
        1.0,
    );
    out.uv = uv;
    out.rect = item.rect;
    out.color = item.color;
    out.p0 = item.p0;
    out.p1 = item.p1;
    out.p2 = item.p2;
    out.tag = item.tag;
    return out;
}

fn rounded_coverage(rect: vec4<f32>, p: vec2<f32>, radius: f32) -> f32 {
    let end = rect.xy + rect.zw;
    if p.x < rect.x || p.y < rect.y || p.x >= end.x || p.y >= end.y {
        return 0.0;
    }
    let r = min(max(radius, 0.0), min(rect.z, rect.w) * 0.5);
    if r <= 0.0 {
        return 1.0;
    }
    if (p.x >= rect.x + r && p.x < end.x - r) || (p.y >= rect.y + r && p.y < end.y - r) {
        return 1.0;
    }
    let c = min(max(p, rect.xy + r), end - r);
    return saturate(r + 0.5 - length(p - c));
}
