// Light level of the toon ramp for a light cosine: 0 on the shadow side, then `bands` steps to 1.
// The skin wrap lets light reach past the terminator (wrap lighting).
fn axiom_toon_ramp(ndl:f32,bands:f32,softness:f32,threshold:f32,wrap:f32)->f32{
 let x=((ndl+wrap)/(1.0+wrap)-threshold)/(1.0-threshold);
 let w=max(softness*0.5/bands,0.0005);
 var level=0.0;
 for(var k=0u;k<8u;k=k+1u){
  if f32(k)>=bands {break;}
  let edge=f32(k)/bands;
  level+=smoothstep(edge-w,edge+w,x);
 }
 return level/bands;
}
// Skin APPROXIMATION (not subsurface scattering): a band around the terminator, tinted.
fn axiom_toon_terminator(ndl:f32,threshold:f32,wrap:f32)->f32{
 let x=(ndl+wrap)/(1.0+wrap)-threshold;
 return wrap*(1.0-smoothstep(0.0,0.35,abs(x)));
}
fn axiom_rim(n:vec3<f32>,view:vec3<f32>,power:f32)->f32{
 return pow(1.0-clamp(dot(n,view),0.0,1.0),power);
}
fn axiom_face_normal(n:vec3<f32>,face_direction:vec3<f32>,blend:f32)->vec3<f32>{
 let bent=mix(n,face_direction,blend);
 return select(n,normalize(bent),length(bent)>1e-4);
}
