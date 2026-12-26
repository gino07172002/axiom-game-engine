// Enlarges the world drawn with fewer pixels (`world_scale.rs`) to the window.
@group(0) @binding(0) var world: texture_2d<f32>;
@group(0) @binding(1) var linear_clamp: sampler;

struct Corner {
 @builtin(position) position: vec4<f32>,
 @location(0) uv: vec2<f32>,
}

@vertex fn vertex(@builtin(vertex_index) i: u32) -> Corner {
 let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
 return Corner(vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0), p);
}

@fragment fn fragment(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
 return vec4<f32>(textureSampleLevel(world, linear_clamp, uv, 0.0).rgb, 1.0);
}
