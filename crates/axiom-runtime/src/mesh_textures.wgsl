// Makes a level of a mesh texture from the one twice as large (`mesh_textures.rs`).
@group(0) @binding(0) var larger: texture_2d<f32>;
@group(0) @binding(1) var linear_clamp: sampler;

struct Corner {
 @builtin(position) position: vec4<f32>,
 @location(0) uv: vec2<f32>,
}

@vertex fn vertex(@builtin(vertex_index) i: u32) -> Corner {
 let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
 return Corner(vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0), p);
}

// The middles of the four quarters of a texel: with an even size exactly the four texels it stands
// for.
fn quarter_uv(uv: vec2<f32>, i: u32) -> vec2<f32> {
 let size = vec2<f32>(max(textureDimensions(larger) / 2u, vec2<u32>(1u)));
 let side = vec2<f32>(f32(i & 1u), f32(i >> 1u)) - vec2<f32>(0.5);
 return uv + side * 0.5 / size;
}
fn quarter(uv: vec2<f32>, i: u32) -> vec4<f32> {
 return textureSampleLevel(larger, linear_clamp, quarter_uv(uv, i), 0.0);
}
// The same with the colors weighted by their alpha.
fn opaque_quarter(uv: vec2<f32>, i: u32) -> vec4<f32> {
 let last = vec2<i32>(textureDimensions(larger)) - vec2<i32>(1);
 let at = quarter_uv(uv, i) * vec2<f32>(last + vec2<i32>(1)) - vec2<f32>(0.5);
 let first = floor(at);
 var sum = vec4<f32>(0.0);
 for (var j = 0; j < 4; j += 1) {
  let step_to = vec2<i32>(j & 1, j >> 1u);
  let near = mix(vec2<f32>(1.0) - (at - first), at - first, vec2<f32>(step_to));
  let texel = textureLoad(larger, clamp(vec2<i32>(first) + step_to, vec2<i32>(0), last), 0);
  sum += vec4<f32>(texel.rgb * texel.a, texel.a) * near.x * near.y;
 }
 return sum;
}

fn mean(uv: vec2<f32>) -> vec4<f32> {
 return (quarter(uv, 0u) + quarter(uv, 1u) + quarter(uv, 2u) + quarter(uv, 3u)) * 0.25;
}

@fragment fn average(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
 return mean(uv);
}

@fragment fn average_opaque(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
 var seen = vec4<f32>(0.0);
 for (var i = 0u; i < 4u; i += 1u) { seen += opaque_quarter(uv, i) * 0.25; }
 if seen.a <= 0.0 { return mean(uv); }
 return vec4<f32>(seen.rgb / seen.a, seen.a);
}

@fragment fn average_normal(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
 let q = mean(uv);
 let n = q.xyz * 2.0 - vec3<f32>(1.0);
 return vec4<f32>(n / max(length(n), 0.0001) * 0.5 + vec3<f32>(0.5), q.a);
}
