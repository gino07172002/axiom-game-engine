// Baked lightmap atlas of the built-in mesh pipelines (render.lightmap, Phase E3): linear
// indirect-diffuse irradiance sampled at TEXCOORD_1. Custom surface materials own @group(2)
// and assemble lightmap_none.wgsl instead.
@group(2) @binding(0) var lightmap_atlas:texture_2d<f32>;
@group(2) @binding(1) var lightmap_sampler:sampler;
fn axiom_lightmap(uv:vec2<f32>)->vec3<f32>{
 return textureSampleLevel(lightmap_atlas,lightmap_sampler,uv,0.0).rgb;
}
