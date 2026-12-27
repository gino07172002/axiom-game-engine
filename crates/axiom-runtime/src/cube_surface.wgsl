@group(1) @binding(0) var<uniform> material_surface: SurfaceMaterial;
@group(1) @binding(1) var axiom_tex0: texture_2d<f32>;
@group(1) @binding(2) var axiom_tex1: texture_2d<f32>;
@group(1) @binding(3) var axiom_tex2: texture_2d<f32>;
@group(1) @binding(4) var axiom_tex3: texture_2d<f32>;
@group(1) @binding(5) var axiom_tex_sampler: sampler;

fn axiom_toon_style() -> AxiomToonStyle {
    return AxiomToonStyle();
}

@fragment fn fs_surface(v: Out, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let n = normalize(v.normal) * select(-1.0, 1.0, front);
    let light = g.suns[0].direction_shadow.xyz;
    axiom_shaded_normal = n;
    let a = abs(n);
    var uv = v.world.xy;
    var tan_dir = vec3<f32>(1.0, 0.0, 0.0);
    if a.y >= max(a.x, a.z) { uv = v.world.xz; tan_dir = vec3<f32>(1.0, 0.0, 0.0); }
    else if a.x >= a.z { uv = v.world.zy; tan_dir = vec3<f32>(0.0, 0.0, 1.0); }
    let t_ortho = normalize(tan_dir - n * dot(n, tan_dir) + vec3<f32>(1e-5, 0.0, 0.0));
    let result = surface(SurfaceInput(v.color * material_surface.tint, v.world, n, uv,
        normalize(g.eye_time.xyz - v.world), g.eye_time.w, max(dot(n, light), 0.0),
        sun_shadow(v.light, v.world, n), material_surface.params, vec4<f32>(t_ortho, 1.0), uv,
        material_surface.params1, material_surface.params2, material_surface.params3));
    return surface_alpha(
        result,
        max(0.0, material_surface.alpha.x),
        material_surface.alpha.y,
        material_surface.alpha.z,
    );
}

// Cubes have no lightmap.
fn axiom_lightmap_light(s: SurfaceInput) -> vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, 1.0);
}
