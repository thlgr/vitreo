cbuffer Target : register(b0) {
    float2 target_size;
    float2 target_padding;
};

struct InstanceInput {
    float4 rect : RECT;
    float4 color : COLOR;
    float4 p0 : PARAM_A;
    float4 p1 : PARAM_B;
    float4 p2 : PARAM_C;
    uint kind : KIND;
    uint4 clip : CLIP;
    uint page : PAGE;
};

struct PixelInput {
    float4 position : SV_POSITION;
    float2 uv : TEXCOORD0;
    nointerpolation float4 rect : RECT;
    nointerpolation float4 color : COLOR;
    nointerpolation float4 p0 : PARAM_A;
    nointerpolation float4 p1 : PARAM_B;
    nointerpolation float4 p2 : PARAM_C;
    nointerpolation uint kind : KIND;
    nointerpolation uint page : PAGE;
};

PixelInput vs_main(InstanceInput input, uint vertex_id : SV_VertexID) {
    static const float2 corners[6] = {
        float2(0, 0), float2(1, 0), float2(0, 1),
        float2(0, 1), float2(1, 0), float2(1, 1)
    };
    float2 uv = corners[vertex_id];
    float2 pixel = input.rect.xy + uv * input.rect.zw;
    // Cutting the quad to the clip keeps every kind exact, since shading uses the
    // pixel position and the unclipped rect; only interpolated UVs move with it.
    float2 clipped = clamp(pixel, (float2)input.clip.xy, (float2)input.clip.zw);
    if (any(clipped != pixel)) {
        uv = (clipped - input.rect.xy) / max(input.rect.zw, float2(1e-6, 1e-6));
        pixel = clipped;
    }
    PixelInput output;
    output.position = float4(2.0 * pixel.x / target_size.x - 1.0,
                             1.0 - 2.0 * pixel.y / target_size.y, 0.0, 1.0);
    output.uv = input.kind == 5 && input.p2.z > 0.0 ? input.p2.xy + uv * input.p2.zw : uv;
    output.rect = input.rect;
    output.color = input.color;
    output.p0 = input.p0;
    output.p1 = input.p1;
    output.p2 = input.p2;
    output.kind = input.kind;
    output.page = input.page;
    return output;
}

Texture2D source_texture : register(t0);
Texture2D auxiliary_texture : register(t1);
SamplerState linear_sampler : register(s0);

// Every atlas page and image a batch reads is bound at once and an instance names its slot,
// so text whose glyphs sit on different pages, or that sits between images, is still one draw.
#define BATCH_SLOTS 32
Texture2D batch_textures[BATCH_SLOTS] : register(t2);

// Glyphs map texel to pixel.
float3 glyph_texel(uint slot, int3 at) {
    [branch] switch (slot) {
        case 0: return batch_textures[0].Load(at).rgb;
        case 1: return batch_textures[1].Load(at).rgb;
        case 2: return batch_textures[2].Load(at).rgb;
        case 3: return batch_textures[3].Load(at).rgb;
        case 4: return batch_textures[4].Load(at).rgb;
        case 5: return batch_textures[5].Load(at).rgb;
        case 6: return batch_textures[6].Load(at).rgb;
        case 7: return batch_textures[7].Load(at).rgb;
        case 8: return batch_textures[8].Load(at).rgb;
        case 9: return batch_textures[9].Load(at).rgb;
        case 10: return batch_textures[10].Load(at).rgb;
        case 11: return batch_textures[11].Load(at).rgb;
        case 12: return batch_textures[12].Load(at).rgb;
        case 13: return batch_textures[13].Load(at).rgb;
        case 14: return batch_textures[14].Load(at).rgb;
        case 15: return batch_textures[15].Load(at).rgb;
        case 16: return batch_textures[16].Load(at).rgb;
        case 17: return batch_textures[17].Load(at).rgb;
        case 18: return batch_textures[18].Load(at).rgb;
        case 19: return batch_textures[19].Load(at).rgb;
        case 20: return batch_textures[20].Load(at).rgb;
        case 21: return batch_textures[21].Load(at).rgb;
        case 22: return batch_textures[22].Load(at).rgb;
        case 23: return batch_textures[23].Load(at).rgb;
        case 24: return batch_textures[24].Load(at).rgb;
        case 25: return batch_textures[25].Load(at).rgb;
        case 26: return batch_textures[26].Load(at).rgb;
        case 27: return batch_textures[27].Load(at).rgb;
        case 28: return batch_textures[28].Load(at).rgb;
        case 29: return batch_textures[29].Load(at).rgb;
        case 30: return batch_textures[30].Load(at).rgb;
        default: return batch_textures[31].Load(at).rgb;
    }
}

// Images have one mip level, so level 0 is what Sample would read.
float4 batch_sample(uint slot, float2 uv) {
    [branch] switch (slot) {
        case 0: return batch_textures[0].SampleLevel(linear_sampler, uv, 0);
        case 1: return batch_textures[1].SampleLevel(linear_sampler, uv, 0);
        case 2: return batch_textures[2].SampleLevel(linear_sampler, uv, 0);
        case 3: return batch_textures[3].SampleLevel(linear_sampler, uv, 0);
        case 4: return batch_textures[4].SampleLevel(linear_sampler, uv, 0);
        case 5: return batch_textures[5].SampleLevel(linear_sampler, uv, 0);
        case 6: return batch_textures[6].SampleLevel(linear_sampler, uv, 0);
        case 7: return batch_textures[7].SampleLevel(linear_sampler, uv, 0);
        case 8: return batch_textures[8].SampleLevel(linear_sampler, uv, 0);
        case 9: return batch_textures[9].SampleLevel(linear_sampler, uv, 0);
        case 10: return batch_textures[10].SampleLevel(linear_sampler, uv, 0);
        case 11: return batch_textures[11].SampleLevel(linear_sampler, uv, 0);
        case 12: return batch_textures[12].SampleLevel(linear_sampler, uv, 0);
        case 13: return batch_textures[13].SampleLevel(linear_sampler, uv, 0);
        case 14: return batch_textures[14].SampleLevel(linear_sampler, uv, 0);
        case 15: return batch_textures[15].SampleLevel(linear_sampler, uv, 0);
        case 16: return batch_textures[16].SampleLevel(linear_sampler, uv, 0);
        case 17: return batch_textures[17].SampleLevel(linear_sampler, uv, 0);
        case 18: return batch_textures[18].SampleLevel(linear_sampler, uv, 0);
        case 19: return batch_textures[19].SampleLevel(linear_sampler, uv, 0);
        case 20: return batch_textures[20].SampleLevel(linear_sampler, uv, 0);
        case 21: return batch_textures[21].SampleLevel(linear_sampler, uv, 0);
        case 22: return batch_textures[22].SampleLevel(linear_sampler, uv, 0);
        case 23: return batch_textures[23].SampleLevel(linear_sampler, uv, 0);
        case 24: return batch_textures[24].SampleLevel(linear_sampler, uv, 0);
        case 25: return batch_textures[25].SampleLevel(linear_sampler, uv, 0);
        case 26: return batch_textures[26].SampleLevel(linear_sampler, uv, 0);
        case 27: return batch_textures[27].SampleLevel(linear_sampler, uv, 0);
        case 28: return batch_textures[28].SampleLevel(linear_sampler, uv, 0);
        case 29: return batch_textures[29].SampleLevel(linear_sampler, uv, 0);
        case 30: return batch_textures[30].SampleLevel(linear_sampler, uv, 0);
        default: return batch_textures[31].SampleLevel(linear_sampler, uv, 0);
    }
}

float rounded_coverage(float4 rect, float2 p, float radius) {
    if (p.x < rect.x || p.y < rect.y || p.x >= rect.x + rect.z || p.y >= rect.y + rect.w) return 0.0;
    float r = clamp(radius, 0.0, min(rect.z, rect.w) * 0.5);
    if (r <= 0.0) return 1.0;
    if ((p.x >= rect.x + r && p.x < rect.x + rect.z - r) ||
        (p.y >= rect.y + r && p.y < rect.y + rect.w - r)) return 1.0;
    float2 c = clamp(p, rect.xy + r, rect.xy + rect.zw - r);
    return saturate(r + 0.5 - length(p - c));
}

float4 shape_color(PixelInput input) {
    float2 pixel = input.position.xy;
    if (input.kind == 0) {
        float a = saturate(input.p0.z);
        return float4(input.color.rgb * a, a);
    }
    if (input.kind == 1) {
        float a = saturate(input.p0.z) * rounded_coverage(input.rect, pixel, input.p0.x);
        return float4(input.color.rgb * a, a);
    }
    if (input.kind == 2) {
        float outer = rounded_coverage(input.rect, pixel, input.p0.x);
        float4 inner_rect = input.rect + float4(input.p0.y, input.p0.y, -2.0 * input.p0.y, -2.0 * input.p0.y);
        float inner = rounded_coverage(inner_rect, pixel, max(input.p0.x - input.p0.y, 0.0));
        float a = saturate(input.p0.z) * max(outer - inner, 0.0);
        return float4(input.color.rgb * a, a);
    }
    if (input.kind == 3) {
        float2 d = 2.0 * (pixel - input.p1.xy) / max(input.p1.zw, float2(1.0, 1.0)) - 1.0;
        float distance = sqrt(dot(d, d) * 0.5);
        float t = input.p2.w == input.p0.w ? (distance < input.p0.w ? 0.0 : 1.0)
            : saturate((distance - input.p0.w) / (input.p2.w - input.p0.w));
        float3 rgb = lerp(input.color.rgb, input.p2.rgb, t);
        float a = saturate(input.p0.z) * rounded_coverage(input.rect, pixel, input.p0.x);
        return float4(rgb * a, a);
    }
    if (input.kind == 11) {
        float2 d = 2.0 * (pixel - input.p1.xy) / input.p1.zw - 1.0;
        float distance = sqrt(dot(d, d) * 0.5);
        float lo = input.p0.w;
        float hi = input.p2.w;
        if ((input.p0.y <= 0.0 && distance >= hi) ||
            (input.p0.y >= 0.0 && distance < lo)) return 0.0;
        float t = hi > lo ? (distance - lo) / (hi - lo) : 0.0;
        float4 color = lerp(input.color, float4(input.p2.rgb, input.p0.z), t);
        return color * rounded_coverage(input.rect, pixel, input.p0.x);
    }
    if (input.kind == 4) {
        float2 c = input.rect.xy + input.rect.zw * 0.5;
        float radius = min(input.rect.z, input.rect.w) * 0.5;
        float2 d = pixel - c;
        float circle = length(d) - radius;
        float edge0 = d.x * input.p1.x - d.y * input.p1.y;
        float edge1 = d.y * input.p1.w - d.x * input.p1.z;
        float a = input.p0.z * saturate(0.5 - max(circle, max(edge0, edge1)));
        return float4(input.color.rgb * a, a);
    }
    if (input.kind == 5) {
        float4 sample_color = input.page < BATCH_SLOTS ? batch_sample(input.page, input.uv)
            : source_texture.Sample(linear_sampler, input.uv);
        float3 rgb = input.p1.w > 0.5 ? input.color.rgb * sample_color.a : sample_color.rgb;
        rgb = lerp(rgb, sample_color.aaa - rgb, saturate(input.p0.w));
        float a = sample_color.a * saturate(input.p0.z);
        return float4(rgb * saturate(input.p0.z), a);
    }
    if (input.kind == 6) {
        float2 uv = (pixel - input.p1.xy) / max(input.p1.zw, float2(1.0, 1.0));
        if (input.p0.w > 1.5) {
            float keep = 1.0 - saturate(input.p0.z) * rounded_coverage(input.p2, pixel, input.p0.y);
            return float4(source_texture.Sample(linear_sampler, uv).rgb * keep, keep);
        }
        float2 sample_uv = uv;
        if (input.p2.w > 0.5) {
            uint width, height;
            source_texture.GetDimensions(width, height);
            float2 global = (2.0 * (pixel - 0.5) - 3.0) / 8.0 - input.p2.xy + 0.5;
            sample_uv = global / float2(width, height);
        }
        float4 rendered = source_texture.Sample(linear_sampler, sample_uv);
        float clip = rounded_coverage(input.rect, pixel, input.p0.y);
        float amount = saturate(input.p0.z) * clip;
        if (input.p0.w > 0.5) return float4(rendered.rgb * amount, amount);
        float4 underlay = auxiliary_texture.Sample(linear_sampler, uv);
        return float4(lerp(underlay.rgb, rendered.rgb, amount),
            input.p0.x > 0.5 ? lerp(underlay.a, rendered.a, amount) : 1.0);
    }
    if (input.kind == 7) {
        uint width, height;
        source_texture.GetDimensions(width, height);
        float2 texel = input.p0.xy / float2(width, height);
        int radius = (int)input.p0.z;
        float4 sum = 0.0;
        [loop]
        for (int i = -radius; i <= radius; ++i) {
            sum += source_texture.Sample(linear_sampler, input.uv + texel * i);
        }
        return sum / (2.0 * radius + 1.0);
    }
    if (input.kind == 8) {
        float2 local = pixel - input.rect.xy + input.p1.xy;
        // Both sizes are off by the same: an even shape, grown or shrunk on every side.
        float inside = rounded_coverage(float4(input.p2.zw, input.p1.zw + input.p0.w), local, input.p0.x);
        bool inset = input.p0.y > 0.5;
        float side = inset ? inside : 1.0 - inside;
        if (side <= 0.0) return 0.0;
        if (input.p2.x <= 0.0) {
            float edge = rounded_coverage(float4(0.0, 0.0, input.p1.zw), local, input.p2.y);
            float solid = side * (inset ? 1.0 - edge : edge) * saturate(input.p0.z);
            return float4(input.color.rgb * solid, solid);
        }
        float2 size = input.p2.xy;
        float2 middle = size * 0.5;
        float2 right = max(middle, local - (input.p1.zw - size));
        float2 sample_pixel = float2(local.x < middle.x ? local.x : right.x,
                                    local.y < middle.y ? local.y : right.y);
        float2 mask_uv = sample_pixel / size;
        float mask = (input.page < BATCH_SLOTS ? batch_sample(input.page, mask_uv)
            : source_texture.SampleLevel(linear_sampler, mask_uv, 0)).a;
        if (any(local < 0.0) || any(local >= input.p1.zw)) mask = 0.0;
        float a = side * (inset ? 1.0 - mask : mask) * saturate(input.p0.z);
        return float4(input.color.rgb * a, a);
    }
    if (input.kind == 9) {
        uint width, height;
        source_texture.GetDimensions(width, height);
        float2 start = input.p1.xy + (pixel - 0.5) * 4.0;
        float4 sum = 0.0;
        float2 extent = input.p2.zw;
        [unroll]
        for (int y = 0; y < 2; ++y) {
            [unroll]
            for (int x = 0; x < 2; ++x) {
                float2 tap = start + float2(2 * x + 1, 2 * y + 1);
                float2 mirrored = (1.0 - abs(2.0 * frac(tap / (2.0 * extent)) - 1.0)) * extent;
                float2 uv = (input.p2.xy + clamp(mirrored, 0.5, extent - 0.5)) / float2(width, height);
                sum += source_texture.SampleLevel(linear_sampler, uv, 0);
            }
        }
        return sum * 0.25;
    }
    return float4(0, 0, 0, 0);
}

float text_intensity(float3 color) {
    return dot(color, float3(0.25, 0.5, 0.25));
}

// Match Skia's SkMaskGamma::apply_contrast across both dark and light backgrounds.
float3 text_contrast(float3 alpha, float k) {
    return alpha + (1.0 - alpha) * k * alpha;
}

float3 text_alpha_correction(float3 a, float3 f, float4 g) {
    return a + a * (1.0 - a) * ((g.x * f + g.y) * a + (g.z * f + g.w));
}

struct TextOutput {
    float4 color : SV_Target0;
    float4 weights : SV_Target1;
};

TextOutput text_color(PixelInput input) {
    float2 local = input.position.xy - input.rect.xy;
    float3 glyph = glyph_texel(input.page, int3(input.p1.xy + local, 0));
    float3 color = input.color.rgb;
    float gray = (glyph.r + glyph.g + glyph.b) / 3.0;
    TextOutput output;
    if (input.p0.x > 0.5) {
        float a = text_alpha_correction(text_contrast(gray.xxx, input.p0.z), text_intensity(color).xxx, input.p2).x;
        output.color = float4(color * a, a);
        output.weights = a.xxxx;
    } else {
        float3 coverage = lerp(gray.xxx, glyph, input.p0.w);
        float3 a = text_alpha_correction(text_contrast(coverage, input.p0.y), color, input.p2);
        float m = max(a.r, max(a.g, a.b));
        output.color = float4(color * a, m);
        output.weights = float4(a, m);
    }
    return output;
}

// A plain picture alone in its draw (`Draw::shading`): what kind 5 does without tint or invert.
float4 ps_picture(PixelInput input) : SV_Target0 {
    return source_texture.Sample(linear_sampler, input.uv) * saturate(input.p0.z);
}

// One axis of a blur (`joined_boxes`): the middle texel and up to six pairs on either side, each
// read by one linear sample.
float4 sides(PixelInput input, float2 pair) {
    float2 away = input.p0.xy * pair.x;
    return (source_texture.SampleLevel(linear_sampler, input.uv + away, 0)
        + source_texture.SampleLevel(linear_sampler, input.uv - away, 0)) * pair.y;
}

float4 ps_kernel(PixelInput input) : SV_Target0 {
    float4 sum = source_texture.SampleLevel(linear_sampler, input.uv, 0) * input.p0.z + sides(input, input.p1.xy);
    [branch] if (input.p1.w > 0.0) sum += sides(input, input.p1.zw);
    [branch] if (input.p2.y > 0.0) sum += sides(input, input.p2.xy);
    [branch] if (input.p2.w > 0.0) sum += sides(input, input.p2.zw);
    [branch] if (input.color.y > 0.0) sum += sides(input, input.color.xy);
    [branch] if (input.color.w > 0.0) sum += sides(input, input.color.zw);
    return sum;
}

// One shader and one dual-source blend for every kind, so text and shapes share a batch.
// A shape's second output is its alpha, which makes the blend plain premultiplied over.
TextOutput ps_main(PixelInput input) {
    if (input.kind == 10) return text_color(input);
    TextOutput output;
    output.color = shape_color(input);
    output.weights = output.color.aaaa;
    return output;
}
