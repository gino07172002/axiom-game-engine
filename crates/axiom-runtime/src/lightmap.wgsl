// Baked lightmap atlases of the built-in mesh pipelines (render.lightmap, Phase E3): the linear
// indirect-diffuse irradiance of up to four layers, sampled at TEXCOORD_1 and added up. Custom
// surface materials own @group(2) and assemble lightmap_none.wgsl instead.
@group(2) @binding(0) var lightmap_sampler:sampler;
@group(2) @binding(1) var lightmap_0:texture_2d<f32>;
@group(2) @binding(2) var lightmap_1:texture_2d<f32>;
@group(2) @binding(3) var lightmap_2:texture_2d<f32>;
@group(2) @binding(4) var lightmap_3:texture_2d<f32>;
fn axiom_lightmap(uv:vec2<f32>,scale_offset:array<vec4<f32>,4>,amount:vec4<f32>)->vec3<f32>{
 let a=scale_offset[0];let b=scale_offset[1];let c=scale_offset[2];let d=scale_offset[3];
 var light=vec3<f32>(0.0);
 if amount.x>0.0 {light+=textureSampleLevel(lightmap_0,lightmap_sampler,uv*a.xy+a.zw,0.0).rgb*amount.x;}
 if amount.y>0.0 {light+=textureSampleLevel(lightmap_1,lightmap_sampler,uv*b.xy+b.zw,0.0).rgb*amount.y;}
 if amount.z>0.0 {light+=textureSampleLevel(lightmap_2,lightmap_sampler,uv*c.xy+c.zw,0.0).rgb*amount.z;}
 if amount.w>0.0 {light+=textureSampleLevel(lightmap_3,lightmap_sampler,uv*d.xy+d.zw,0.0).rgb*amount.w;}
 return light;
}
