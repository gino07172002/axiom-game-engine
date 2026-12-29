// params = (alpha mode, alpha cutoff, render.surface metallic, smoothness + 1; 0 = none).
// Stylized look (mesh_style.rs; all zero = none): toon = (bands, 0 = no toon; softness;
// threshold; skin wrap), style = (rim power, face blend, outline width: > 0 m, < 0 px;
// decal opacity), face = (face direction xyz in world; decal mode: 0 none, 1 alpha,
// 2 multiply, 3 add, + 4 projected), decal_u/v/w = rows giving (image u, image v, box depth)
// from (uv, 0, 1) or (world, 1), colors = RGBA8 shadow, rim (a = strength), skin tint, outline.
// lightmap = scale_offset of TEXCOORD_1 (uv1 * xy + zw) in the atlas of each layer;
// lightmap_amount = its weight times intensity (0 = not sampled); uv_rot1.w = 0: no lightmap, else
// 1 + the share of the ambient / IBL diffuse light that is added.
struct Draw { color:vec4<f32>, params:vec4<f32>, toon:vec4<f32>, style:vec4<f32>, face:vec4<f32>, decal_u:vec4<f32>, decal_v:vec4<f32>, decal_w:vec4<f32>, colors:vec4<u32>, emissive:vec4<f32>, pbr:vec4<f32>, pbr_flags:vec4<f32>, uv_base:vec4<f32>, uv_normal:vec4<f32>, uv_mr:vec4<f32>, uv_ao:vec4<f32>, uv_emissive:vec4<f32>, uv_rot0:vec4<f32>, uv_rot1:vec4<f32>, lightmap:array<vec4<f32>,4>, lightmap_amount:vec4<f32> }
@group(1) @binding(0) var<uniform> d:Draw;
@group(1) @binding(1) var base:texture_2d<f32>;
@group(1) @binding(2) var base_sampler:sampler;
@group(1) @binding(3) var decal_map:texture_2d<f32>;
@group(1) @binding(4) var decal_sampler:sampler;
@group(1) @binding(5) var normal_map:texture_2d<f32>;
@group(1) @binding(6) var mr_map:texture_2d<f32>;
@group(1) @binding(7) var ao_map:texture_2d<f32>;
@group(1) @binding(8) var emissive_map:texture_2d<f32>;
struct Out { @builtin(position) clip:vec4<f32>, @location(0) normal:vec3<f32>, @location(1) uv:vec2<f32>, @location(2) world:vec3<f32>, @location(3) tangent:vec4<f32>, @location(4) uv1:vec2<f32> }
// Of the instance: meshes that differ in nothing else are one draw.
struct AxiomPlace { @location(5) x:vec4<f32>, @location(6) y:vec4<f32>, @location(7) z:vec4<f32>, @location(8) w:vec4<f32>, @location(9) normal_x:vec3<f32>, @location(10) normal_y:vec3<f32>, @location(11) normal_z:vec3<f32> }
fn axiom_place_model(p:AxiomPlace)->mat4x4<f32>{return mat4x4<f32>(p.x,p.y,p.z,p.w);}
fn axiom_place_normal(p:AxiomPlace)->mat3x3<f32>{return mat3x3<f32>(p.normal_x,p.normal_y,p.normal_z);}
@vertex fn vertex_main(@location(0) position:vec3<f32>,@location(1) normal:vec3<f32>,@location(2) uv:vec2<f32>,@location(3) tangent:vec4<f32>,@location(4) uv1:vec2<f32>,place:AxiomPlace)->Out{
 let model=axiom_place_model(place);
 let world=model*vec4<f32>(position,1.);
 var o:Out;o.clip=g.view_proj*world;o.normal=axiom_place_normal(place)*normal;o.uv=uv;o.world=world.xyz;
 o.tangent=vec4<f32>((model*vec4<f32>(tangent.xyz,0.)).xyz,tangent.w);o.uv1=uv1;return o;
}
// Sun depth pass (authored lighting only): meshes cast into the same map as cubes.
// The transform is of the instance: all entities with one mesh are one draw.
@vertex fn vs_mesh_shadow(@location(0) position:vec3<f32>,@location(5) x:vec4<f32>,@location(6) y:vec4<f32>,@location(7) z:vec4<f32>,@location(8) w:vec4<f32>)->@builtin(position) vec4<f32>{
 return g.light_vp*mat4x4<f32>(x,y,z,w)*vec4<f32>(position,1.0);
}
// Whether this pixel of a mesh that fades close to the camera (uv_rot1.y + 32) is left out: ever
// more of them towards the eye, by an ordered 4x4 pattern.
fn mesh_faded(pixel:vec2<f32>,world:vec3<f32>)->bool{
 if g.near_fade.x<=0.0 || (u32(d.uv_rot1.y+0.5)&32u)==0u {return false;}
 let there=(distance(world,g.eye_time.xyz)-g.near_fade.y)/(g.near_fade.x-g.near_fade.y);
 let p=vec2<u32>(pixel)&vec2<u32>(3u);
 let q=p.x^p.y;
 let rank=((q&1u)<<3u)|((p.y&1u)<<2u)|(q&2u)|((p.y&2u)>>1u);
 return there<(f32(rank)+0.5)/16.0;
}
// render.outline inverted hull: front faces culled, pushed out along the world normal. Pixel
// widths become meters at the vertex's depth (a pixel spans 2*w/(height*P11) world units; P11 is
// the length of view_proj's second row, the view rotation being orthonormal), so camera-facing
// vertices move toward the camera like the meter mode instead of sliding sideways on screen
// (which flips small triangles' winding and lets the hull cover the surface). Position only.
struct Outline { @builtin(position) clip:vec4<f32>, @location(0) world:vec3<f32> }
@vertex fn vs_outline(@location(0) position:vec3<f32>,@location(1) normal:vec3<f32>,place:AxiomPlace)->Outline{
 let p=(axiom_place_model(place)*vec4<f32>(position,1.0)).xyz;
 let m=axiom_place_normal(place)*normal;
 let nl=length(m);
 var n=vec3<f32>(0.0);
 if nl>1e-8 {n=m/nl;}
 var width=d.style.z;
 if width<0.0 {
  let p11=max(length(vec3<f32>(g.view_proj[0].y,g.view_proj[1].y,g.view_proj[2].y)),1e-6);
  let w=(g.view_proj*vec4<f32>(p,1.0)).w;
  width=-width*2.0*w/(max(axiom_window_pixels(g.sky_viewport.w),1.0)*p11);
 }
 let world=p+n*width;
 return Outline(g.view_proj*vec4<f32>(world,1.0),world);
}
@fragment fn fs_outline(v:Outline)->@location(0) vec4<f32>{
 if mesh_faded(v.clip.xy,v.world) {discard;}
 return vec4<f32>(unpack4x8unorm(d.colors.w).rgb,1.0);
}
// Sun-0 shadow at a world position; 1 without authored lighting (the legacy look has none).
fn mesh_shadow(world:vec3<f32>,n:vec3<f32>)->f32{
 if g.ambient_equator.w<0.5 {return 1.0;}
 return sun_shadow(g.light_vp*vec4<f32>(world,1.0),world,n);
}
// render.decal over a base colour (alpha unchanged). `n` is the shaded side's normal.
fn mesh_decal(color:vec4<f32>,uv:vec2<f32>,world:vec3<f32>,n:vec3<f32>)->vec4<f32>{
 var mode=d.face.w;
 if mode<0.5 {return color;}
 var p=vec4<f32>(uv,0.0,1.0);
 if mode>3.5 {
  if dot(n,d.decal_w.xyz)<=0.0 {return color;}
  p=vec4<f32>(world,1.0);mode=mode-4.0;
 }
 let t=vec3<f32>(dot(d.decal_u,p),dot(d.decal_v,p),dot(d.decal_w,p));
 if any(t.xy<vec2<f32>(0.0)) || any(t.xy>vec2<f32>(1.0)) || abs(t.z)>0.5 {return color;}
 let s=textureSampleLevel(decal_map,decal_sampler,t.xy,0.0);
 let a=s.a*d.style.w;
 if mode<1.5 {return vec4<f32>(mix(color.rgb,s.rgb,a),color.a);}
 if mode<2.5 {return vec4<f32>(mix(color.rgb,color.rgb*s.rgb,a),color.a);}
 return vec4<f32>(color.rgb+s.rgb*a,color.a);
}
// render.toon: banded sun light with tinted shadows, rim, optional face direction and skin
// approximation; the same ambient, local lights, fog and tone curve as the lit path.
fn toon_fragment(color:vec4<f32>,n:vec3<f32>,world:vec3<f32>,alpha:f32)->vec4<f32>{
 let view=normalize(g.eye_time.xyz-world);
 let ns=axiom_face_normal(n,d.face.xyz,d.style.y);
 let shadow_tint=unpack4x8unorm(d.colors.x).rgb;
 let rim=unpack4x8unorm(d.colors.y);
 let skin=unpack4x8unorm(d.colors.z).rgb;
 let authored=g.ambient_equator.w>0.5;
 var ambient=vec3<f32>(0.67);
 var key=vec3<f32>(0.0);var lit0=0.0;var term=0.0;var sun0=vec3<f32>(0.33);
 if authored {
  ambient=axiom_ambient(ns);
  let shadow=smoothstep(0.35,0.65,mesh_shadow(world,n));
  for(var i=0u;i<min(u32(g.ambient_sky.w),4u);i=i+1u){
   let sun=g.suns[i];
   let ndl=dot(ns,sun.direction_shadow.xyz);
   let r=axiom_toon_ramp(ndl,d.toon.x,d.toon.y,d.toon.z,d.toon.w)*select(1.0,shadow,i==0u);
   key+=sun.color.rgb*r;
   if i==0u {lit0=r;term=axiom_toon_terminator(ndl,d.toon.z,d.toon.w)*shadow;sun0=sun.color.rgb;}
  }
 } else {
  // Legacy look: its fixed key light, banded.
  let ndl=dot(ns,normalize(vec3<f32>(-0.4,0.8,0.5)));
  lit0=axiom_toon_ramp(ndl,d.toon.x,d.toon.y,d.toon.z,d.toon.w);term=axiom_toon_terminator(ndl,d.toon.z,d.toon.w);key=vec3<f32>(0.33*lit0);
 }
 let shade=mix(shadow_tint,vec3<f32>(1.0),lit0);
 var lit=color.rgb*(ambient*shade+key+skin*term*sun0+axiom_lighting(world,ns));
 lit+=rim.rgb*rim.a*axiom_rim(n,view,d.style.x);
 if !authored {return vec4<f32>(lit,alpha);}
 lit=axiom_fog(lit,world);
 return vec4<f32>(axiom_tone(lit),alpha);
}
// Per-slot KHR_texture_transform + UV set selector (TEXCOORD_0 vs TEXCOORD_1): scale -> rotate -> offset.
fn mesh_uv_slot(uv0:vec2<f32>,uv1:vec2<f32>,xform:vec4<f32>,rot:f32,bit:u32)->vec2<f32>{
 let mask=u32(d.uv_rot1.y+0.5);
 let uv=select(uv0,uv1,(mask&(1u<<bit))!=0u);
 let s=uv*xform.zw;
 if abs(rot)<1e-6 {return s+xform.xy;}
 let c=cos(rot);let sn=sin(rot);
 return vec2<f32>(c*s.x-sn*s.y,sn*s.x+c*s.y)+xform.xy;
}
// The base color. What a cut-out (`mask`) covers is read from the full size: averaged, the wires of
// a fence would fall below the threshold with distance.
fn mesh_base(uv:vec2<f32>,mask:bool)->vec4<f32>{
 var color=textureSample(base,base_sampler,uv);
 if mask {color.a=textureSampleLevel(base,base_sampler,uv,0.0).a;}
 return color*d.color;
}
// Tangent-space normal mapping (G-02).
// Builds an orthonormal Gram-Schmidt TBN basis on the unflipped geometric normal `n_geom`
// (matching `generate_tangents` in `gltf.rs`), then flips the final perturbed normal once for
// back-facing double-sided triangles (`!front`) per glTF 2.0. Switches to the scale-invariant
// screen-space cotangent frame whenever the normal map uses TEXCOORD_1 or has rotation / flip /
// non-uniform KHR_texture_transform scale.
fn mesh_perturb_normal(
 n_geom:vec3<f32>,front:bool,t_in:vec4<f32>,uv:vec2<f32>,
 dp1:vec3<f32>,dp2:vec3<f32>,duv1:vec2<f32>,duv2:vec2<f32>
)->vec3<f32>{
 let n_out=select(-n_geom,n_geom,front);
 if d.pbr_flags.y<0.5 {return n_out;}
 let texel=textureSample(normal_map,base_sampler,uv).xyz;
 var map=texel*2.0-vec3<f32>(1.0);
 // A compressed normal map has no blue: what is left of a length of 1.
 if texel.z==0.0 {map.z=sqrt(max(1.0-dot(map.xy,map.xy),0.0));}
 let ts=vec3<f32>(map.xy*d.pbr.z,max(map.z,0.001));
 let mask=u32(d.uv_rot1.y+0.5);
 let need_cot=((mask&2u)!=0u)
  || (abs(d.uv_rot0.y)>=1e-6)
  || (d.uv_normal.z<=0.0)
  || (d.uv_normal.w<=0.0)
  || (abs(d.uv_normal.z-d.uv_normal.w)>1e-4);
 if need_cot {
  let det=duv1.x*duv2.y-duv1.y*duv2.x;
  let uv_scale=dot(duv1,duv1)*dot(duv2,duv2);
  if uv_scale>0.0 && (det*det)>(uv_scale*1e-12) {
   let sgn=select(-1.0,1.0,det>=0.0);
   let t_cot=(dp1*duv2.y-dp2*duv1.y)*sgn;
   let b_cot=(dp2*duv1.x-dp1*duv2.x)*sgn;
   let t_p=t_cot-n_geom*dot(n_geom,t_cot);
   let b_p=b_cot-n_geom*dot(n_geom,b_cot);
   let t2=dot(t_p,t_p);
   let b2=dot(b_p,b_p);
   if t2>1e-30 && b2>1e-30 {
    let t=t_p*inverseSqrt(t2);
    let w=select(-1.0,1.0,dot(cross(n_geom,t),b_p)>=0.0);
    let b=cross(n_geom,t)*w;
    let p=normalize(t*ts.x+b*ts.y+n_geom*ts.z);
    return select(-p,p,front);
   }
  }
 }
 let t_raw=t_in.xyz-n_geom*dot(n_geom,t_in.xyz);
 let t2=dot(t_raw,t_raw);
 if t2<=1e-12 {return n_out;}
 let t=t_raw*inverseSqrt(t2);
 let b=cross(n_geom,t)*t_in.w;
 let p=normalize(t*ts.x+b*ts.y+n_geom*ts.z);
 return select(-p,p,front);
}
// Compact Cook-Torrance GGX direct specular term for PBR metallic-roughness materials.
fn pbr_ggx(n:vec3<f32>,v:vec3<f32>,l:vec3<f32>,f0:vec3<f32>,roughness:f32)->vec3<f32>{
 let ndl=max(dot(n,l),0.0);
 let ndv=max(dot(n,v),0.001);
 if ndl<=0.0 {return vec3<f32>(0.0);}
 let h=normalize(l+v);
 let ndh=max(dot(n,h),0.0);
 let vdh=max(dot(v,h),0.0);
 let a=roughness*roughness;
 let a2=max(a*a,0.0004);
 let denom=ndh*ndh*(a2-1.0)+1.0;
 let d_term=a2/(3.14159265*denom*denom);
 let k=(roughness+1.0)*(roughness+1.0)*0.125;
 let gv=ndv/(ndv*(1.0-k)+k);
 let gl=ndl/(ndl*(1.0-k)+k);
 let f=f0+(vec3<f32>(1.0)-f0)*pow(1.0-vdh,5.0);
 return (d_term*gv*gl*f)/(4.0*ndv*ndl+0.0001)*ndl;
}
// The highlight of a local light, as if all of it came from the point of the lamp nearest to the
// reflected ray (approximate, like the diffuse light of area lights).
fn axiom_mesh_highlight(light:LocalLight,p:vec3<f32>,n:vec3<f32>,view:vec3<f32>,f0:vec3<f32>,roughness:f32)->vec3<f32>{
 let kind=light.direction_kind.w;let axis=light.direction_kind.xyz;let r=reflect(-view,n);
 var to=light.position_range.xyz-p;var size=light.axis.w;
 if kind>1.5 {
  // Where the ray meets the plane of the lamp, else far along it; then the nearest point on the lamp.
  let toward=dot(r,axis);var far=light.position_range.w;
  if toward<-0.001 {far=min(dot(to,axis)/toward,far*16.0);}
  let local=r*far-to;let right=light.axis.xyz;let up=cross(right,axis);
  var on=vec2<f32>(dot(local,right),dot(local,up));let half=light.params.zw;
  if kind<2.5 {on=clamp(on,-half,half);} else {on*=min(1.0,half.x/max(length(on),0.00001));}
  to+=right*on.x+up*on.y;size=min(half.x,half.y);
 } else {
  let across=r*dot(to,r)-to;to+=across*min(1.0,size/max(length(across),0.00001));
 }
 // A lamp of some size spreads its highlight: as bright in sum, so darker.
 let a=max(roughness*roughness,0.02);let wide=min(a+0.5*size/max(length(to),0.0001),1.0);
 return pbr_ggx(n,view,normalize(to),f0,roughness)*(a/wide)*(a/wide);
}
struct AxiomMeshLight {diffuse:vec3<f32>,specular:vec3<f32>}
// `axiom_lighting`, and the highlights of the lights that have them.
fn axiom_mesh_light(p:vec3<f32>,n:vec3<f32>,view:vec3<f32>,f0:vec3<f32>,roughness:f32,glossy:bool)->AxiomMeshLight{
 var out:AxiomMeshLight;var left=axiom_lights_at(p);while left!=0u {
  let i=firstTrailingBit(left);left&=left-1u;
  if axiom_light_clipped(i,p) {continue;}
  let light=g.lights[i];let sample=local_light_sample(light,p,n);
  if sample.falloff*sample.ndl*sample.cone<=0.0 {continue;}
  let visible=axiom_local_shadow(light,p,n);
  out.diffuse+=light.color_intensity.rgb*light.color_intensity.w*sample.falloff*sample.ndl*sample.cone*visible;
  let amount=light.clip_middle.w;
  if glossy && amount>0.0 && visible>0.0 {
   let power=light.color_intensity.rgb*light.color_intensity.w*sample.falloff*sample.cone*visible*amount;
   out.specular+=power*axiom_mesh_highlight(light,p,n,view,f0,roughness);
  }
 }return out;
}
@fragment fn fragment_main(v:Out,@builtin(front_facing) front:bool)->@location(0) vec4<f32>{
 let uv_b=mesh_uv_slot(v.uv,v.uv1,d.uv_base,d.uv_rot0.x,0u);
 let uv_n=mesh_uv_slot(v.uv,v.uv1,d.uv_normal,d.uv_rot0.y,1u);
 let uv_m=mesh_uv_slot(v.uv,v.uv1,d.uv_mr,d.uv_rot0.z,2u);
 let uv_a=mesh_uv_slot(v.uv,v.uv1,d.uv_ao,d.uv_rot0.w,3u);
 let uv_e=mesh_uv_slot(v.uv,v.uv1,d.uv_emissive,d.uv_rot1.x,4u);
 // Compute screen-space derivatives in uniform control flow (before alpha-cutout discard).
 let dp1=dpdx(v.world);
 let dp2=dpdy(v.world);
 let duv1=dpdx(uv_n);
 let duv2=dpdy(uv_n);
 var color=mesh_base(uv_b,d.params.x>0.5 && d.params.x<1.5);
 if d.params.x>0.5 && color.a<max(d.params.y,0.003){discard;}
 if mesh_faded(v.clip.xy,v.world) {discard;}
 let n_geom=normalize(v.normal);
 var n=mesh_perturb_normal(n_geom,front,v.tangent,uv_n,dp1,dp2,duv1,duv2);
 let debug_mode=g.view_params.w;
 if debug_mode>1.5 && debug_mode<2.5 {return vec4<f32>(n*0.5+vec3<f32>(0.5),1.0);}
 if debug_mode>2.5 && debug_mode<3.5 {
  let cell=floor(uv_b*8.0);
  let chk=(cell.x+cell.y)-2.0*floor((cell.x+cell.y)*0.5);
  let base_chk=mix(vec3<f32>(0.15,0.18,0.24),vec3<f32>(0.88,0.90,0.94),chk);
  let tint=vec3<f32>(fract(uv_b.x)*0.35+0.65,fract(uv_b.y)*0.35+0.65,0.85);
  return vec4<f32>(base_chk*tint,1.0);
 }
 if debug_mode>3.5 {return vec4<f32>(0.32,0.95,0.82,1.0);}
 color=mesh_decal(color,uv_b,v.world,n);
 let alpha=select(1.,color.a,d.params.x>1.5);
 var emissive=d.emissive.rgb;
 if d.uv_rot1.z>0.5 {emissive=emissive*textureSample(emissive_map,base_sampler,uv_e).rgb;}
 // KHR_materials_unlit (G-13): flat self-illuminated output, drives HDR bloom when > 1.
 if d.emissive.w>0.5 && debug_mode<0.5 {
  var u=color.rgb+emissive;
  if g.ambient_equator.w>0.5 {
   u=axiom_fog(u,v.world);
   return vec4<f32>(axiom_tone(u),alpha);
  }
  return vec4<f32>(u,alpha);
 }
 // view_params.w = 1: Unlit display (flat base colour: no toon look, no reflections).
 if d.toon.x>0.5 && debug_mode<0.5 {
  let toon_out=toon_fragment(color,n,v.world,alpha);
  return vec4<f32>(toon_out.rgb+emissive,toon_out.a);
 }
 if g.ambient_equator.w>0.5 {
  // Authored lighting: ambient (with AO) + suns (GGX specular when PBR) + local + sky reflection + emissive.
  let shadow=mesh_shadow(v.world,select(-n_geom,n_geom,front));
  let view=normalize(g.eye_time.xyz-v.world);
  var ao=1.0;
  if d.pbr_flags.w>0.5 {ao=mix(1.0,textureSample(ao_map,base_sampler,uv_a).r,d.pbr.w);}
  var metallic=0.0;
  var roughness=1.0;
  var raw_smoothness=0.0;
  var use_pbr=false;
  if d.params.w>0.5 && debug_mode<0.5 {
   metallic=d.params.z;
   raw_smoothness=d.params.w-1.0;
   roughness=clamp(1.0-raw_smoothness,0.04,1.0);
   use_pbr=true;
  } else if d.pbr_flags.x>0.5 && debug_mode<0.5 {
   metallic=d.pbr.x;
   roughness=d.pbr.y;
   raw_smoothness=1.0-roughness;
   use_pbr=true;
  }
  if d.pbr_flags.z>0.5 && use_pbr {
   let mr=textureSample(mr_map,base_sampler,uv_m);
   roughness=clamp(roughness*mr.g,0.04,1.0);
   raw_smoothness=1.0-roughness;
   metallic=clamp(metallic*mr.b,0.0,1.0);
  }
  let f0=mix(vec3<f32>(0.04),color.rgb,metallic);
  var direct=vec3<f32>(0.0);
  var spec=vec3<f32>(0.0);
  for(var i=0u;i<min(u32(g.ambient_sky.w),4u);i=i+1u){
   let sun=g.suns[i];
   let ld=sun.direction_shadow.xyz;
   let vis=select(1.0,shadow,i==0u);
   direct+=sun.color.rgb*max(dot(n,ld),0.0)*vis;
   if use_pbr {
    spec+=sun.specular.rgb*sun.color.rgb*pbr_ggx(n,view,ld,f0,roughness)*vis;
   }
  }
  let diffuse=select(color.rgb,color.rgb*(1.0-metallic),use_pbr);
  let has_ibl=debug_mode<0.5 && axiom_ibl_has_influence(v.world);
  // Baked Indirect: a bound lightmap replaces the ambient / IBL diffuse light, or all but a share.
  var kept=1.0;
  var lightmap=vec3<f32>(0.0);
  if debug_mode<0.5 && d.uv_rot1.w>0.5 {
   kept=d.uv_rot1.w-1.0;
   lightmap=axiom_lightmap(v.uv1,d.lightmap,d.lightmap_amount);
  }
  let local=axiom_mesh_light(v.world,n,view,f0,roughness,use_pbr);
  spec+=local.specular;
  var lit:vec3<f32>;
  if has_ibl {
   let ibl_out=axiom_ibl(v.world,n,view,color.rgb,metallic,raw_smoothness,ao,use_pbr);
   let indirect=ibl_out.diffuse*kept+diffuse*lightmap*ao;
   lit=indirect+diffuse*(direct+local.diffuse)+spec+ibl_out.specular+emissive;
  } else {
   let reflection=select(vec3<f32>(0.0),axiom_reflection(color.rgb,n,view,metallic,raw_smoothness)*ao,use_pbr);
   let ambient=axiom_ambient(n)*kept+lightmap;
   lit=diffuse*(ambient*ao+direct+local.diffuse)+spec+reflection+emissive;
  }
  lit=axiom_fog(lit,v.world);
  return vec4<f32>(axiom_tone(lit),alpha);
 }
 // Legacy look (no authored directional light or environment): flat key light + emissive.
 // In probe-only worlds, pixels inside ready reflection probe volumes smoothly blend into IBL
 // while pixels outside (or while probes are pending/failed) preserve the exact legacy look.
 let lighting=0.67+0.33*max(dot(n,normalize(vec3<f32>(-0.4,0.8,0.5))),0.);
 let legacy_rgb=color.rgb*(vec3<f32>(lighting)+axiom_lighting(v.world,n))+emissive;
 if debug_mode<0.5 && ibl.header.x>0.5 {
  let pw=axiom_ibl_max_probe_weight(v.world);
  if pw>1e-4 {
   let view=normalize(g.eye_time.xyz-v.world);
   var ao=1.0;
   if d.pbr_flags.w>0.5 {ao=mix(1.0,textureSample(ao_map,base_sampler,uv_a).r,d.pbr.w);}
   var metallic=0.0;
   var roughness=1.0;
   var raw_smoothness=0.0;
   var use_pbr=false;
   if d.params.w>0.5 {
    metallic=d.params.z;
    raw_smoothness=d.params.w-1.0;
    roughness=clamp(1.0-raw_smoothness,0.04,1.0);
    use_pbr=true;
   } else if d.pbr_flags.x>0.5 {
    metallic=d.pbr.x;
    roughness=d.pbr.y;
    raw_smoothness=1.0-roughness;
    use_pbr=true;
   }
   if d.pbr_flags.z>0.5 && use_pbr {
    let mr=textureSample(mr_map,base_sampler,uv_m);
    roughness=clamp(roughness*mr.g,0.04,1.0);
    raw_smoothness=1.0-roughness;
    metallic=clamp(metallic*mr.b,0.0,1.0);
   }
   let diffuse=select(color.rgb,color.rgb*(1.0-metallic),use_pbr);
   let ibl_out=axiom_ibl(v.world,n,view,color.rgb,metallic,raw_smoothness,ao,use_pbr);
   let probe_lit=axiom_tone(ibl_out.diffuse+diffuse*axiom_lighting(v.world,n)+ibl_out.specular+emissive);
   let leg_out=select(legacy_rgb,clamp(select(vec3<f32>(0.0),legacy_rgb,legacy_rgb==legacy_rgb),vec3<f32>(0.0),vec3<f32>(8192.0)),g.ambient_ground.w>0.5);
   return vec4<f32>(mix(leg_out,probe_lit,pw),alpha);
  }
 }
 let leg_out=select(legacy_rgb,clamp(select(vec3<f32>(0.0),legacy_rgb,legacy_rgb==legacy_rgb),vec3<f32>(0.0),vec3<f32>(8192.0)),g.ambient_ground.w>0.5);
 return vec4<f32>(leg_out,alpha);
}
