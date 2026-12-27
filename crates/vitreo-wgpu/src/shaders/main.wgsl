@group(0) @binding(0) var glyph_pages: texture_2d_array<f32>;
@group(0) @binding(1) var picture_pages: texture_2d_array<f32>;
@group(0) @binding(2) var loose0: texture_2d<f32>;
@group(0) @binding(3) var loose1: texture_2d<f32>;
@group(0) @binding(4) var loose2: texture_2d<f32>;
@group(0) @binding(5) var loose3: texture_2d<f32>;
@group(0) @binding(6) var loose4: texture_2d<f32>;
@group(0) @binding(7) var loose5: texture_2d<f32>;
@group(0) @binding(8) var loose6: texture_2d<f32>;
@group(0) @binding(9) var loose7: texture_2d<f32>;
@group(0) @binding(10) var batch_sampler: sampler;

fn sample_page(page: u32, uv: vec2<f32>) -> vec4<f32> {
    let index = page & PAGE_INDEX_MASK;
    var color = vec4<f32>(0.0);
    switch page >> PAGE_TAG_SHIFT {
        case PAGE_TAG_GLYPHS: { color = textureSampleLevel(glyph_pages, batch_sampler, uv, index, 0.0).rrrr; }
        case PAGE_TAG_PICTURES: { color = textureSampleLevel(picture_pages, batch_sampler, uv, index, 0.0); }
        default: {
            switch index {
                case 0u: { color = textureSampleLevel(loose0, batch_sampler, uv, 0.0); }
                case 1u: { color = textureSampleLevel(loose1, batch_sampler, uv, 0.0); }
                case 2u: { color = textureSampleLevel(loose2, batch_sampler, uv, 0.0); }
                case 3u: { color = textureSampleLevel(loose3, batch_sampler, uv, 0.0); }
                case 4u: { color = textureSampleLevel(loose4, batch_sampler, uv, 0.0); }
                case 5u: { color = textureSampleLevel(loose5, batch_sampler, uv, 0.0); }
                case 6u: { color = textureSampleLevel(loose6, batch_sampler, uv, 0.0); }
                default: { color = textureSampleLevel(loose7, batch_sampler, uv, 0.0); }
            }
        }
    }
    return color;
}

fn glyph_coverage(page: u32, at: vec2<i32>, is_mask: bool) -> f32 {
    let index = page & PAGE_INDEX_MASK;
    var texel = vec4<f32>(0.0);
    switch page >> PAGE_TAG_SHIFT {
        case PAGE_TAG_GLYPHS: { return textureLoad(glyph_pages, at, index, 0).r; }
        case PAGE_TAG_PICTURES: { texel = textureLoad(picture_pages, at, index, 0); }
        default: {
            switch index {
                case 0u: { texel = textureLoad(loose0, at, 0); }
                case 1u: { texel = textureLoad(loose1, at, 0); }
                case 2u: { texel = textureLoad(loose2, at, 0); }
                case 3u: { texel = textureLoad(loose3, at, 0); }
                case 4u: { texel = textureLoad(loose4, at, 0); }
                case 5u: { texel = textureLoad(loose5, at, 0); }
                case 6u: { texel = textureLoad(loose6, at, 0); }
                default: { texel = textureLoad(loose7, at, 0); }
            }
        }
    }
    if is_mask {
        return texel.r;
    }
    return (texel.r + texel.g + texel.b) / 3.0;
}

fn stroke(in: Quad, pixel: vec2<f32>) -> vec4<f32> {
    let outer = rounded_coverage(in.rect, pixel, in.p0.x);
    let hole = in.rect + vec4<f32>(in.p0.y, in.p0.y, -2.0 * in.p0.y, -2.0 * in.p0.y);
    let inner = rounded_coverage(hole, pixel, max(in.p0.x - in.p0.y, 0.0));
    let a = saturate(in.p0.z) * max(outer - inner, 0.0);
    return vec4<f32>(in.color.rgb * a, a);
}

fn radial_two_stop(in: Quad, pixel: vec2<f32>) -> vec4<f32> {
    let d = 2.0 * (pixel - in.p1.xy) / max(in.p1.zw, vec2<f32>(1.0)) - 1.0;
    let far = sqrt(dot(d, d) * 0.5);
    var t = 0.0;
    if in.p2.w == in.p0.w {
        t = select(1.0, 0.0, far < in.p0.w);
    } else {
        t = saturate((far - in.p0.w) / (in.p2.w - in.p0.w));
    }
    let rgb = mix(in.color.rgb, in.p2.rgb, t);
    let a = saturate(in.p0.z) * rounded_coverage(in.rect, pixel, in.p0.x);
    return vec4<f32>(rgb * a, a);
}

fn radial_segment(in: Quad, pixel: vec2<f32>) -> vec4<f32> {
    let d = 2.0 * (pixel - in.p1.xy) / in.p1.zw - 1.0;
    let far = sqrt(dot(d, d) * 0.5);
    let lo = in.p0.w;
    let hi = in.p2.w;
    if (in.p0.y <= 0.0 && far >= hi) || (in.p0.y >= 0.0 && far < lo) {
        return vec4<f32>(0.0);
    }
    var t = 0.0;
    if hi > lo {
        t = (far - lo) / (hi - lo);
    }
    let color = mix(in.color, vec4<f32>(in.p2.rgb, in.p0.z), t);
    return color * rounded_coverage(in.rect, pixel, in.p0.x);
}

fn wedge(in: Quad, pixel: vec2<f32>) -> vec4<f32> {
    let center = in.rect.xy + in.rect.zw * 0.5;
    let radius = min(in.rect.z, in.rect.w) * 0.5;
    let d = pixel - center;
    let circle = length(d) - radius;
    let edge0 = d.x * in.p1.x - d.y * in.p1.y;
    let edge1 = d.y * in.p1.w - d.x * in.p1.z;
    let a = in.p0.z * saturate(0.5 - max(circle, max(edge0, edge1)));
    return vec4<f32>(in.color.rgb * a, a);
}

fn picture(in: Quad) -> vec4<f32> {
    var texel = sample_page(in.tag.y, in.uv);
    let is_mask = in.p1.z > 0.5;
    if is_mask {
        texel = texel.rrrr;
    }
    var rgb = texel.rgb;
    let tinted = in.p1.w > 0.5;
    if tinted {
        rgb = in.color.rgb * texel.a;
    }
    rgb = mix(rgb, texel.aaa - rgb, saturate(in.p0.w));
    return vec4<f32>(rgb, texel.a) * saturate(in.p0.z);
}

fn shadow(in: Quad, pixel: vec2<f32>) -> vec4<f32> {
    let local = pixel - in.rect.xy + in.p1.xy;
    // `rect` and `bounds` differ by the same delta on both axes, so `p0.w` adjusts both width and height.
    let inside = rounded_coverage(vec4<f32>(in.p2.zw, in.p1.zw + in.p0.w), local, in.p0.x);
    let inset = in.p0.y > 0.5;
    let side = select(1.0 - inside, inside, inset);
    if side <= 0.0 {
        return vec4<f32>(0.0);
    }
    var mask = 0.0;
    if in.p2.x <= 0.0 {
        mask = rounded_coverage(vec4<f32>(0.0, 0.0, in.p1.zw), local, in.p2.y);
    } else if all(local >= vec2<f32>(0.0)) && all(local < in.p1.zw) {
        let size = in.p2.xy;
        let middle = size * 0.5;
        let right = max(middle, local - (in.p1.zw - size));
        mask = sample_page(in.tag.y, select(right, local, local < middle) / size).a;
    }
    let a = side * select(mask, 1.0 - mask, inset) * saturate(in.p0.z);
    return vec4<f32>(in.color.rgb * a, a);
}

// Match Skia's SkMaskGamma::apply_contrast across both dark and light backgrounds.
fn text_contrast(alpha: f32, k: f32) -> f32 {
    return alpha + (1.0 - alpha) * k * alpha;
}

fn text_alpha_correction(a: f32, f: f32, g: vec4<f32>) -> f32 {
    return a + a * (1.0 - a) * ((g.x * f + g.y) * a + (g.z * f + g.w));
}

fn glyph(in: Quad, pixel: vec2<f32>) -> vec4<f32> {
    let at = vec2<i32>(in.p1.xy + pixel - in.rect.xy);
    let coverage = glyph_coverage(in.tag.y, at, in.p1.z > 0.5);
    let intensity = dot(in.color.rgb, vec3<f32>(0.25, 0.5, 0.25));
    let a = text_alpha_correction(text_contrast(coverage, in.p0.z), intensity, in.p2);
    return vec4<f32>(in.color.rgb * a, a);
}

@fragment
fn batched(in: Quad) -> @location(0) vec4<f32> {
    let pixel = in.position.xy;
    var color = vec4<f32>(0.0);
    switch in.tag.x {
        case KIND_SOLID: {
            let a = saturate(in.p0.z);
            color = vec4<f32>(in.color.rgb * a, a);
        }
        case KIND_FILL: {
            let a = saturate(in.p0.z) * rounded_coverage(in.rect, pixel, in.p0.x);
            color = vec4<f32>(in.color.rgb * a, a);
        }
        case KIND_STROKE: { color = stroke(in, pixel); }
        case KIND_RADIAL_TWO_STOP: { color = radial_two_stop(in, pixel); }
        case KIND_WEDGE: { color = wedge(in, pixel); }
        case KIND_PICTURE: { color = picture(in); }
        case KIND_SHADOW: { color = shadow(in, pixel); }
        case KIND_GLYPH: { color = glyph(in, pixel); }
        case KIND_RADIAL_SEGMENT: { color = radial_segment(in, pixel); }
        default: {}
    }
    return color;
}
