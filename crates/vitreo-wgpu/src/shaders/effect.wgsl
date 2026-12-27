@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var auxiliary: texture_2d<f32>;
@group(0) @binding(2) var source_sampler: sampler;

fn texel_at(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(source, source_sampler, uv, 0.0);
}

@fragment
fn solid(in: Quad) -> @location(0) vec4<f32> {
    let a = saturate(in.p0.z);
    return vec4<f32>(in.color.rgb * a, a);
}

@fragment
fn plain(in: Quad) -> @location(0) vec4<f32> {
    return texel_at(in.uv) * saturate(in.p0.z);
}

@fragment
fn composite(in: Quad) -> @location(0) vec4<f32> {
    let pixel = in.position.xy;
    let uv = (pixel - in.p1.xy) / max(in.p1.zw, vec2<f32>(1.0));
    let restore_corners = in.p0.w > 1.5;
    if restore_corners {
        let keep = 1.0 - saturate(in.p0.z) * rounded_coverage(in.p2, pixel, in.p0.y);
        return vec4<f32>(texel_at(uv).rgb * keep, keep);
    }
    var sample_uv = uv;
    let use_scaled_grid = in.p2.w > 0.5;
    if use_scaled_grid {
        let grid = (2.0 * (pixel - 0.5) - 3.0) / 8.0 - in.p2.xy + 0.5;
        sample_uv = grid / vec2<f32>(textureDimensions(source));
    }
    let rendered = texel_at(sample_uv);
    let amount = saturate(in.p0.z) * rounded_coverage(in.rect, pixel, in.p0.y);
    let blend_over = in.p0.w > 0.5;
    if blend_over {
        return vec4<f32>(rendered.rgb * amount, amount);
    }
    let underlay = textureSampleLevel(auxiliary, source_sampler, uv, 0.0);
    let preserve_alpha = in.p0.x > 0.5;
    let a = select(1.0, mix(underlay.a, rendered.a, amount), preserve_alpha);
    return vec4<f32>(mix(underlay.rgb, rendered.rgb, amount), a);
}

@fragment
fn box_blur(in: Quad) -> @location(0) vec4<f32> {
    let texel = in.p0.xy / vec2<f32>(textureDimensions(source));
    let radius = i32(in.p0.z);
    var sum = vec4<f32>(0.0);
    for (var i = -radius; i <= radius; i++) {
        sum += texel_at(in.uv + texel * f32(i));
    }
    return sum / (2.0 * f32(radius) + 1.0);
}

@fragment
fn downsample(in: Quad) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(source));
    let start = in.p1.xy + (in.position.xy - 0.5) * 4.0;
    let extent = in.p2.zw;
    var sum = vec4<f32>(0.0);
    for (var y = 0; y < 2; y++) {
        for (var x = 0; x < 2; x++) {
            let tap = start + vec2<f32>(f32(2 * x + 1), f32(2 * y + 1));
            let mirrored = (1.0 - abs(2.0 * fract(tap / (2.0 * extent)) - 1.0)) * extent;
            let inside = min(max(mirrored, vec2<f32>(0.5)), extent - 0.5);
            sum += texel_at((in.p2.xy + inside) / size);
        }
    }
    return sum * 0.25;
}

fn sample_pair(in: Quad, pair: vec2<f32>) -> vec4<f32> {
    let offset = in.p0.xy * pair.x;
    return (texel_at(in.uv + offset) + texel_at(in.uv - offset)) * pair.y;
}

@fragment
fn kernel(in: Quad) -> @location(0) vec4<f32> {
    var sum = texel_at(in.uv) * in.p0.z + sample_pair(in, in.p1.xy);
    if in.p1.w > 0.0 { sum += sample_pair(in, in.p1.zw); }
    if in.p2.y > 0.0 { sum += sample_pair(in, in.p2.xy); }
    if in.p2.w > 0.0 { sum += sample_pair(in, in.p2.zw); }
    if in.color.y > 0.0 { sum += sample_pair(in, in.color.xy); }
    if in.color.w > 0.0 { sum += sample_pair(in, in.color.zw); }
    return sum;
}
