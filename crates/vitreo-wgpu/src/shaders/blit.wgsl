@group(0) @binding(0) var scene: texture_2d<f32>;

@vertex
fn cover(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    return vec4<f32>(corner * 4.0 - 1.0, 0.0, 1.0);
}

fn texel(position: vec4<f32>) -> vec3<f32> {
    return textureLoad(scene, vec2<i32>(position.xy), 0).rgb;
}

@fragment
fn copied(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(texel(position), 1.0);
}

// Undo sRGB encoding when presenting to an sRGB surface so raw byte values pass through unchanged.
@fragment
fn decoded(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let c = texel(position);
    let low = c / 12.92;
    let high = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return vec4<f32>(select(high, low, c <= vec3<f32>(0.04045)), 1.0);
}
