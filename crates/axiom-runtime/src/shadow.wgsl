// Sun shadow map (sun 0), shared by cube and mesh shaders (bindings 1 and 2 of group 0).
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;
// Normal of the fragment a surface hook shades, for `axiom_sun`, whose signature has none.
var<private> axiom_shaded_normal: vec3<f32>;
// Share of the 3x3 filter around `light` (clip space) that is lit at depth `bias` before it.
fn scene_shadow(light: vec4<f32>, bias: f32) -> f32 {
    let proj=light.xyz/light.w;let uv=proj.xy*vec2<f32>(0.5,-0.5)+vec2<f32>(0.5);
    var shadow=1.0;
    if all(uv>vec2<f32>(0.0)) && all(uv<vec2<f32>(1.0)) && proj.z<1.0 {
        shadow=0.0;
        for(var x=-1;x<=1;x=x+1) {for(var y=-1;y<=1;y=y+1) {
            shadow+=textureSampleCompareLevel(shadow_map,shadow_sampler,uv+vec2<f32>(f32(x),f32(y))/vec2<f32>(textureDimensions(shadow_map)),proj.z-bias)/9.0;
        }}
    }
    return shadow;
}
// Visibility of sun 0 at world point p with normal n: 1 lit, 0 shadowed. `light` is p in clip
// space of the shadow map, which belongs to sun 0 when its direction_shadow.w is set.
fn sun_shadow(light: vec4<f32>, p: vec3<f32>, n: vec3<f32>) -> f32 {
    let toward=g.suns[0].direction_shadow;
    if toward.w<=0.5 { return 1.0; }
    // Worlds without authored lighting keep their look: a bias of 0.34 m.
    if g.ambient_equator.w<0.5 { return scene_shadow(light,0.0018); }
    // As axiom_local_shadow: along the normal and toward the light, by the size of a texel. The
    // cap keeps large, coarse maps from moving shadows further off than the old fixed bias did.
    let across=vec3<f32>(g.light_vp[0].x,g.light_vp[1].x,g.light_vp[2].x);
    let texel=min(2.0/(length(across)*f32(textureDimensions(shadow_map).x)),0.136);
    let q=p+n*(1.5*texel)+toward.xyz*texel;
    return scene_shadow(g.light_vp*vec4<f32>(q,1.0),0.0);
}
