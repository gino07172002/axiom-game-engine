// Shared per-view globals and lighting (prepended to scene, mesh and VFX shaders).
// Local light kinds (direction_kind.w): 0 point, 1 spot, 2 area rect, 3 area disk.
// params: spot = (cos inner half-angle, cos outer half-angle, shadow face, shadow texel);
// point = (0, 0, shadow face, shadow texel) (shadow_local.wgsl; face 0 = unshadowed);
// area = (0, 0, half width/radius, half height).
// axis = (area right axis xyz, point/spot source radius). clip_middle.w = strength of the highlight.
struct LocalLight {position_range:vec4<f32>,color_intensity:vec4<f32>,direction_kind:vec4<f32>,params:vec4<f32>,axis:vec4<f32>,clip_middle:vec4<f32>,clip_half:vec4<f32>}
// direction_shadow.xyz points TOWARD the light; w = 1 when this sun samples the shadow map.
struct SunLight {direction_shadow:vec4<f32>,color:vec4<f32>,specular:vec4<f32>}
// accent.w = local light count; ambient_sky.w = sun count; ambient_equator.w = 1 when the world
// authors lighting (directional light or render.environment); fog = (rgb, k) with 1-exp(-d²k).
// Sky (render.environment sky; lighting.rs SkyParams): sky_zenith.w = mode (0 none = legacy
// screen gradient, 1 gradient, 2 procedural), sky_horizon.w = shape, sky_ground.w = scale,
// sky_sun = (cos sun-disk half angle (> 1 = no disk), haze, r, 0). Sun = suns[0]. A framebuffer pixel
// is 1 + r pixels of the window (display.render_scale): sizes authored in pixels go by the window.
// cells: which lights may reach the points of a cell, a bit each (lighting.rs, LightCells);
// cells_from = (corner of cell 0, cells per metre).
// near_fade = (metres from the eye where all of a mesh that fades is there, where nothing is; 0 = off).
// sun_far = the sun shadow maps wider than light_vp, sun_levels.x = how many there are (sun_levels.rs).
// sky_viewport = this view's viewport (x, y, width, height) in framebuffer pixels.
// ambient_ground.w = 1 while the view renders into the HDR target (render.environment.post.hdr):
// lit shaders then write linear radiance and the post pass tone maps (hdr.rs).
struct Globals { view_proj: mat4x4<f32>, light_vp: mat4x4<f32>, eye_time: vec4<f32>, accent: vec4<f32>, lights:array<LocalLight,32>, view_params:vec4<f32>, suns:array<SunLight,4>, ambient_sky:vec4<f32>, ambient_equator:vec4<f32>, ambient_ground:vec4<f32>, fog:vec4<f32>, inv_view_proj: mat4x4<f32>, sky_zenith:vec4<f32>, sky_horizon:vec4<f32>, sky_ground:vec4<f32>, sky_sun:vec4<f32>, sky_viewport:vec4<f32>, cells_from:vec4<f32>, cells_count:vec4<f32>, cells:array<vec4<u32>,256>, near_fade:vec4<f32>, sun_far:array<mat4x4<f32>,2>, sun_levels:vec4<f32>, sky_from:array<vec4<f32>,4> }
@group(0) @binding(0) var<uniform> g: Globals;
fn axiom_window_pixels(framebuffer:f32)->f32 {return framebuffer*(1.0+g.sky_sun.z);}

// Sky radiance toward unit direction d (the formula of SkyParams::radiance); disk adds the sun.
fn axiom_sky(d:vec3<f32>,disk:bool)->vec3<f32> {
 let sky=axiom_sky_of(g.sky_zenith,g.sky_horizon,g.sky_ground,g.sky_sun.xy,d,disk);
 // Another sky fades out over it (sky_sun.w = what is left of it).
 if g.sky_sun.w<=0.0 {return sky;}
 return mix(sky,axiom_sky_of(g.sky_from[0],g.sky_from[1],g.sky_from[2],g.sky_from[3].xy,d,disk),g.sky_sun.w);
}
fn axiom_sky_of(zenith:vec4<f32>,horizon:vec4<f32>,ground:vec4<f32>,sun:vec2<f32>,d:vec3<f32>,disk:bool)->vec3<f32> {
 let mode=zenith.w;let y=clamp(d.y,-1.0,1.0);
 var c:vec3<f32>;
 if y>=0.0 {
  var t=pow(y,horizon.w);
  if mode>1.5&&mode<2.5 {t=1.0-pow(1.0-y,horizon.w);}
  c=mix(horizon.rgb,zenith.rgb,t);
 } else {
  c=mix(horizon.rgb,ground.rgb,smoothstep(0.0,1.0,clamp(-y/0.17,0.0,1.0)));
 }
 c*=ground.w;
 if mode>1.5&&mode<2.5 {
  let cs=max(dot(d,g.suns[0].direction_shadow.xyz),0.0);let above=clamp((y+0.02)/0.04,0.0,1.0);
  var glow=pow(cs,12.0)*sun.y*above;
  if disk&&sun.x<=1.0 {
   let edge=max(1.0-sun.x,0.000001)*0.25;
   glow+=smoothstep(0.0,1.0,clamp((cs-(sun.x-edge))/(2.0*edge),0.0,1.0))*12.0*above;
  }
  c+=g.suns[0].color.rgb*glow*ground.w;
 }
 return c;
}
// Environment seen along reflection r: the authored sky blurred toward the ambient trilight
// as smoothness drops (no sky authored: the trilight). Not a probe: other objects never show.
fn axiom_sky_environment(r:vec3<f32>,smoothness:f32)->vec3<f32> {
 let blur=axiom_ambient(r);
 if g.sky_zenith.w<0.5 {return blur;}
 return mix(blur,axiom_sky(r,smoothness>0.95),smoothness*smoothness);
}
// render.surface reflection added to a lit colour: Schlick Fresnel with the roughness-aware
// grazing term; metallic tints by the base colour. The caller scales its diffuse by 1-metallic.
fn axiom_reflection(base:vec3<f32>,n:vec3<f32>,view:vec3<f32>,metallic:f32,smoothness:f32)->vec3<f32> {
 let nv=clamp(dot(n,view),0.0,1.0);
 let f0=mix(vec3<f32>(0.04),base,metallic);
 let fresnel=f0+(max(vec3<f32>(smoothness),f0)-f0)*pow(1.0-nv,5.0);
 return axiom_sky_environment(reflect(-view,n),smoothness)*fresnel;
}

// Hemisphere ("trilight") ambient: equator at the horizon, sky up, ground down.
fn axiom_ambient(n:vec3<f32>)->vec3<f32> {
 let t=clamp(n.y,-1.0,1.0);
 if t>=0.0 {return mix(g.ambient_equator.rgb,g.ambient_sky.rgb,t);}
 return mix(g.ambient_equator.rgb,g.ambient_ground.rgb,-t);
}
// The built-in tone curve of the lit paths; finite Rgba16Float clamp (8192.0 leaves headroom for
// stacked additive surfaces without ever overflowing 65504.0).
fn axiom_tone(lit:vec3<f32>)->vec3<f32> {
 if g.ambient_ground.w>0.5 {return clamp(select(vec3<f32>(0.0),lit,lit==lit),vec3<f32>(0.0),vec3<f32>(8192.0));}
 return lit/(lit+vec3<f32>(0.7));
}
fn axiom_fog(lit:vec3<f32>,p:vec3<f32>)->vec3<f32> {
 let distance=length(g.eye_time.xyz-p);
 return mix(lit,g.fog.rgb,1.0-exp(-distance*distance*g.fog.w));
}
struct LocalLightSample { delta:vec3<f32>, falloff:f32, ndl:f32, cone:f32 }
// Area lights use the closest point on the rect/disk and a one-sided emitter cosine.
fn local_light_sample(light:LocalLight,p:vec3<f32>,n:vec3<f32>)->LocalLightSample {
 let kind=light.direction_kind.w;let axis=light.direction_kind.xyz;
 var at=light.position_range.xyz;
 if kind>1.5 {
  let local=p-at;let right=light.axis.xyz;
  if kind<2.5 {
   let up=cross(right,axis);
   at+=right*clamp(dot(local,right),-light.params.z,light.params.z)+up*clamp(dot(local,up),-light.params.w,light.params.w);
  } else {
   let planar=local-axis*dot(local,axis);at+=planar*min(1.0,light.params.z/max(length(planar),0.00001));
  }
 }
 let d=at-p;let distance=length(d);let falloff=pow(max(1.0-distance/light.position_range.w,0.0),2.0);
 let l=normalize(d+vec3<f32>(0.00001));
 let wrap=clamp(light.axis.w/max(distance,0.0001),0.0,1.0)*select(1.0,0.0,kind>1.5);
 let ndl=max((dot(n,l)+wrap)/(1.0+wrap),0.0);
 var cone=1.0;
 if kind>0.5&&kind<1.5 {cone=smoothstep(light.params.y,light.params.x,dot(-l,axis));}
 if kind>1.5 {cone=max(dot(-l,axis),0.0);}
 return LocalLightSample(d,falloff,ndl,cone);
}
fn axiom_light_count()->u32 {return min(u32(g.accent.w),32u);}
// Whether the point is outside the box light `i` stays in (render.light.clip).
fn axiom_light_clipped(i:u32,p:vec3<f32>)->bool {
 let half=g.lights[i].clip_half;if half.w<0.5 {return false;}
 let d=p-g.lights[i].clip_middle.xyz;let x=g.lights[i].axis.xyz;let z=g.lights[i].direction_kind.xyz;
 return any(abs(vec3<f32>(dot(d,x),dot(d,cross(x,z)),dot(d,z)))>half.xyz);
}
// Whether light `i` can light the point: past its range the falloff is 0 anyway. An area light
// counts from its nearest point, at most the sum of its half sizes away from the middle.
fn axiom_light_reaches(i:u32,p:vec3<f32>)->bool {
 let at=g.lights[i].position_range;let d=p-at.xyz;var reach=at.w;
 if g.lights[i].direction_kind.w>1.5 {reach+=g.lights[i].params.z+g.lights[i].params.w;}
 return dot(d,d)<reach*reach && !axiom_light_clipped(i,p);
}
// The lights that may reach the point, a bit each: to ask each light costs more than all else of a
// pixel when there are many.
fn axiom_lights_at(p:vec3<f32>)->u32 {
 let cell=floor((p-g.cells_from.xyz)*g.cells_from.w);let count=g.cells_count.xyz;
 if any(cell<vec3<f32>(0.0))||any(cell>=count) {return 0u;}
 let i=u32(cell.x+count.x*(cell.y+count.y*cell.z));
 return g.cells[i>>2u][i&3u];
}
fn axiom_lighting(p:vec3<f32>,n:vec3<f32>)->vec3<f32> {
 var color=vec3<f32>(0.0);var left=axiom_lights_at(p);while left!=0u {
  let i=firstTrailingBit(left);left&=left-1u;
  if axiom_light_clipped(i,p) {continue;}
  let light=g.lights[i];let sample=local_light_sample(light,p,n);
  if sample.falloff*sample.ndl*sample.cone<=0.0 {continue;}
  let visible=axiom_local_shadow(light,p,n);
  color+=light.color_intensity.rgb*light.color_intensity.w*sample.falloff*sample.ndl*sample.cone*visible;
 }return color;
}
