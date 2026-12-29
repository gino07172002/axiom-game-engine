struct In {
    @location(0) position: vec3<f32>, @location(1) normal: vec3<f32>,
    @location(2) m0: vec4<f32>, @location(3) m1: vec4<f32>, @location(4) m2: vec4<f32>, @location(5) m3: vec4<f32>,
    @location(6) color: vec4<f32>, @location(7) material: vec4<f32>
}
struct Out { @builtin(position) position: vec4<f32>, @location(0) world: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) color: vec4<f32>, @location(3) material: vec4<f32>, @location(4) light: vec4<f32> }
@vertex fn vs_main(v: In) -> Out {
    let model = mat4x4<f32>(v.m0, v.m1, v.m2, v.m3);
    let world = model * vec4<f32>(v.position, 1.0);
    var out: Out; out.position=g.view_proj*world; out.world=world.xyz;
    // Box faces are axis aligned in local space, so normalized basis transformation is exact.
    out.normal=normalize((model*vec4<f32>(v.normal,0.0)).xyz);
    out.color=v.color;out.material=v.material;out.light=g.light_vp*world;return out;
}
@vertex fn vs_shadow(v: In) -> @builtin(position) vec4<f32> {
    return g.light_vp*mat4x4<f32>(v.m0,v.m1,v.m2,v.m3)*vec4<f32>(v.position,1.0);
}
@fragment fn fs_main(v: Out) -> @location(0) vec4<f32> {
    let n=normalize(v.normal);
    let debug_mode = g.view_params.w;
    if debug_mode > 1.5 && debug_mode < 2.5 {
        return vec4<f32>(n * 0.5 + vec3<f32>(0.5), 1.0);
    }
    if debug_mode > 2.5 && debug_mode < 3.5 {
        let an = abs(n);
        let uv = select(select(v.world.xy, v.world.zy, an.x >= an.y && an.x >= an.z), v.world.xz, an.y >= an.x && an.y >= an.z);
        let cell = floor(uv * 2.0);
        let chk = ((cell.x + cell.y) - 2.0 * floor((cell.x + cell.y) * 0.5));
        let col = mix(vec3<f32>(0.16, 0.19, 0.24), vec3<f32>(0.85, 0.88, 0.92), chk);
        return vec4<f32>(col, 1.0);
    }
    if debug_mode > 3.5 {
        return vec4<f32>(0.25, 0.92, 0.78, 1.0);
    }
    let shadow=sun_shadow(v.light,v.world,n);
    var base=v.color.rgb;
    let emission=v.material.x;
    let grid_width=max(fwidth(v.world.xz/2.0),vec2<f32>(0.001));
    if v.material.y>0.5 {
        let p=v.world.xz;let grid=abs(fract(p/2.0-vec2<f32>(0.5))-vec2<f32>(0.5))/grid_width;
        let line=1.0-min(min(grid.x,grid.y),1.0);
        base=mix(base,vec3<f32>(0.22,0.32,0.34),line*0.38);
    }
    let view=normalize(g.eye_time.xyz-v.world);
    var direct=vec3<f32>(0.0);var spec=vec3<f32>(0.0);
    for(var i=0u;i<min(u32(g.ambient_sky.w),4u);i=i+1u) {
        let sun=g.suns[i];let ld=sun.direction_shadow.xyz;
        let lit_by=select(1.0,shadow,sun.direction_shadow.w>0.5);
        direct+=sun.color.rgb*max(dot(n,ld),0.0)*lit_by;
        spec+=sun.specular.rgb*(pow(max(dot(n,normalize(ld+view)),0.0),48.0)*0.17*lit_by);
    }
    // material.zw = render.surface (metallic, smoothness + 1; 0 = no render.surface);
    // view_params.w = 1 is the Unlit display (no reflections or probes).
    let use_surface = v.material.w > 0.5 && g.view_params.w < 0.5;
    let metallic = select(0.0, v.material.z, use_surface);
    let smoothness = select(0.0, v.material.w - 1.0, use_surface);
    let diffuse = base * (1.0 - metallic);
    let has_ibl = g.view_params.w < 0.5 && axiom_ibl_has_influence(v.world);
    var lit: vec3<f32>;
    if has_ibl {
        let ibl_out = axiom_ibl(v.world, n, view, base, metallic, smoothness, 1.0, use_surface);
        lit = ibl_out.diffuse + diffuse * direct + spec + base * emission + ibl_out.specular;
    } else {
        var reflection = vec3<f32>(0.0);
        if use_surface {
            reflection = axiom_reflection(base, n, view, metallic, smoothness);
        }
        lit = diffuse * (axiom_ambient(n) + direct) + spec + base * emission + reflection;
    }
    lit+=diffuse*axiom_lighting(v.world,n);
    lit=axiom_fog(lit,v.world);
    lit=axiom_tone(lit);
    return vec4<f32>(lit,1.0);
}
@vertex fn vs_sky(@builtin(vertex_index) i:u32)->@builtin(position) vec4<f32> {
    let p=array<vec2<f32>,3>(vec2<f32>(-1.0,-1.0),vec2<f32>(3.0,-1.0),vec2<f32>(-1.0,3.0));return vec4<f32>(p[i],1.0,1.0);
}
// The world direction through a pixel. NDC comes from the pixel and the
// view's viewport rectangle: a vs_sky that indexes its corner array and also passes NDC
// as a varying crashed the NVIDIA MX150 Vulkan driver (32.0.15.6614) in pipeline creation.
fn axiom_sky_direction(p:vec2<f32>)->vec3<f32> {
    let rel=(p-g.sky_viewport.xy)/max(g.sky_viewport.zw,vec2<f32>(1.0));
    let ndc=vec2<f32>(rel.x*2.0-1.0,1.0-rel.y*2.0);
    let near=g.inv_view_proj*vec4<f32>(ndc,0.0,1.0);
    let far=g.inv_view_proj*vec4<f32>(ndc,1.0,1.0);
    return normalize(far.xyz/far.w-near.xyz/near.w);
}
fn axiom_sky_color(sky:vec3<f32>)->vec4<f32> {
    return vec4<f32>(select(min(sky,vec3<f32>(1.0)),clamp(select(vec3<f32>(0.0),sky,sky==sky),vec3<f32>(0.0),vec3<f32>(8192.0)),g.ambient_ground.w>0.5),1.0);
}
@fragment fn fs_sky(@builtin(position) p:vec4<f32>)->@location(0) vec4<f32> {
    if g.sky_zenith.w<0.5 {
        // Legacy background: a fixed screen-space gradient (pixels from the top).
        let horizon=clamp(axiom_window_pixels(p.y)/1000.0,0.0,1.0);
        return vec4<f32>(mix(vec3<f32>(0.018,0.032,0.055),vec3<f32>(0.12,0.18,0.21),horizon),1.0);
    }
    let d=axiom_sky_direction(p.xy);
    var sky=vec3<f32>(0.0);
    if ibl.sky_info.x>0.5 {
        sky=axiom_ibl_sky_background(d);
    } else {
        sky=axiom_sky(d,true);
    }
    return axiom_sky_color(sky);
}
// The background from the picture of the sky itself; the cube of the reflections is too coarse.
@group(1) @binding(0) var axiom_sky_picture:texture_2d<f32>;
fn axiom_sky_texel(at:vec2<i32>,size:vec2<i32>)->vec3<f32> {
    // Its left and right edges meet.
    let x=((at.x%size.x)+size.x)%size.x;
    return textureLoad(axiom_sky_picture,vec2<i32>(x,clamp(at.y,0,size.y-1)),0).rgb;
}
@fragment fn fs_sky_picture(@builtin(position) p:vec4<f32>)->@location(0) vec4<f32> {
    let toward=axiom_sky_direction(p.xy);
    // Another picture is still loading.
    if ibl.sky_info.x<0.5 {return axiom_sky_color(axiom_sky(toward,true));}
    // As fs_equirect_to_cube in ibl_bake.wgsl.
    let d=axiom_ibl_rot_y(toward,ibl.sky_info.w);
    let uv=vec2<f32>(atan2(d.z,d.x)/6.28318530718+0.5,0.5-asin(clamp(d.y,-1.0,1.0))/3.14159265359);
    let size=vec2<i32>(textureDimensions(axiom_sky_picture));
    let at=uv*vec2<f32>(size)-vec2<f32>(0.5);let low=vec2<i32>(floor(at));let part=at-floor(at);
    let top=mix(axiom_sky_texel(low,size),axiom_sky_texel(low+vec2<i32>(1,0),size),part.x);
    let bottom=mix(axiom_sky_texel(low+vec2<i32>(0,1),size),axiom_sky_texel(low+vec2<i32>(1,1),size),part.x);
    return axiom_sky_color(max(mix(top,bottom,part.y),vec3<f32>(0.0))*ibl.header.z);
}