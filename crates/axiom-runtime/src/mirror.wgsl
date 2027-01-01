// A flat mirror (planar.rs): what the mirrored camera saw, over whatever is behind the pane.
struct AxiomMirror {model:mat4x4<f32>,tint:vec4<f32>,look:vec4<f32>,normal:vec4<f32>}
// tint.w = opacity; look = (fresnel, ripple strength, ripples per metre, ripple speed).
@group(1) @binding(0) var<uniform> mirror: AxiomMirror;
@group(1) @binding(1) var mirrored: texture_2d<f32>;
@group(1) @binding(2) var mirrored_sampler: sampler;
struct Out {@builtin(position) position:vec4<f32>,@location(0) world:vec3<f32>,@location(1) metres:vec2<f32>}
@vertex fn vs_mirror(@builtin(vertex_index) i:u32)->Out {
 let corner=vec2<f32>(f32(i&1u),f32(i>>1u))-0.5;
 let world=mirror.model*vec4<f32>(corner,0.0,1.0);
 var out:Out;
 out.position=g.view_proj*world;out.world=world.xyz;
 out.metres=corner*vec2<f32>(length(mirror.model[0].xyz),length(mirror.model[1].xyz));
 return out;
}
// The slope of a few waves that run across the pane.
fn mirror_slope(p:vec2<f32>,time:f32)->vec2<f32> {
 let a=vec2<f32>(0.8,0.6);let b=vec2<f32>(-0.5,0.866);let c=vec2<f32>(0.3,-0.954);
 return (a*cos(dot(p,a)+time)+b*cos(dot(p,b)*1.7+time*1.3)+c*cos(dot(p,c)*2.9+time*1.9))/3.0;
}
@fragment fn fs_mirror(v:Out)->@location(0) vec4<f32> {
 var uv=(v.position.xy-g.sky_viewport.xy)/max(g.sky_viewport.zw,vec2<f32>(1.0));
 // The mirrored camera has left and right changed.
 uv.x=1.0-uv.x;
 let to_eye=g.eye_time.xyz-v.world;
 if mirror.look.y>0.0 {
  uv+=mirror_slope(v.metres*mirror.look.z*6.2831853,g.eye_time.w*mirror.look.w)*mirror.look.y/max(length(to_eye),1.0);
 }
 let color=textureSampleLevel(mirrored,mirrored_sampler,uv,0.0).rgb*mirror.tint.rgb;
 let facing=clamp(abs(dot(normalize(to_eye),mirror.normal.xyz)),0.0,1.0);
 let glancing=0.02+0.98*pow(1.0-facing,5.0);
 return vec4<f32>(color,mirror.tint.w*mix(1.0,glancing,mirror.look.x));
}
