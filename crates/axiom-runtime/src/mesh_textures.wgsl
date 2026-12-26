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

// The four quarters of a texel: with an even size exactly the four texels it stands for.
fn quarter(uv: vec2<f32>, i: u32) -> vec4<f32> {
 let size = vec2<f32>(max(textureDimensions(larger) / 2u, vec2<u32>(1u)));
 let side = vec2<f32>(f32(i & 1u), f32(i >> 1u)) - vec2<f32>(0.5);
 return textureSampleLevel(larger, linear_clamp, uv + side * 0.5 / size, 0.0);
}

fn mean(uv: vec2<f32>) -> vec4<f32> {
 return (quarter(uv, 0u) + quarter(uv, 1u) + quarter(uv, 2u) + quarter(uv, 3u)) * 0.25;
}

@fragment fn average(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
 return mean(uv);
}

@fragment fn average_opaque(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
 var plain = vec4<f32>(0.0);
 var seen = vec3<f32>(0.0);
 for (var i = 0u; i < 4u; i += 1u) {
  let q = quarter(uv, i);
  plain += q * 0.25;
  seen += q.rgb * q.a * 0.25;
 }
 if plain.a <= 0.0 { return plain; }
 return vec4<f32>(seen / plain.a, plain.a);
}

@fragment fn average_normal(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
 let q = mean(uv);
 let n = q.xyz * 2.0 - vec3<f32>(1.0);
 return vec4<f32>(n / max(length(n), 0.0001) * 0.5 + vec3<f32>(0.5), q.a);
}
