@group(2) @binding(0) var<uniform> material_surface: SurfaceMaterial;
@group(2) @binding(1) var axiom_tex0: texture_2d<f32>;
@group(2) @binding(2) var axiom_tex1: texture_2d<f32>;
@group(2) @binding(3) var axiom_tex2: texture_2d<f32>;
@group(2) @binding(4) var axiom_tex3: texture_2d<f32>;
@group(2) @binding(5) var axiom_tex_sampler: sampler;

// This primitive's `render.toon` settings (all zero without `render.toon`).
fn axiom_toon_style() -> AxiomToonStyle {
    let rim = unpack4x8unorm(d.colors.y);
    return AxiomToonStyle(d.toon, unpack4x8unorm(d.colors.x).rgb, rim, d.style.x,
        unpack4x8unorm(d.colors.z).rgb, vec4<f32>(d.face.xyz, d.style.y));
}

@fragment fn fs_surface(v: Out, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let uv = mesh_uv_slot(v.uv, v.uv1, d.uv_base, d.uv_rot0.x, 0u);
    let n = normalize(v.normal) * select(-1.0, 1.0, front);
    let t_raw = v.tangent.xyz - n * dot(n, v.tangent.xyz);
    let t_dir = select(vec3<f32>(1.0, 0.0, 0.0), normalize(t_raw), length(t_raw) > 1e-5);
    let light = g.suns[0].direction_shadow.xyz;
    axiom_shaded_normal = n;
    let inherit = material_surface.alpha.x < 0.0;
    let mode = select(material_surface.alpha.x, d.params.x, inherit);
    // A hook may cut out by any channel, so for that all of them are read from the full size.
    let whole = textureSampleLevel(base, base_sampler, uv, 0.0) * d.color;
    let base_color = select(mesh_base(uv, false), whole, mode == 1.0);
    let color = mesh_decal(base_color, uv, v.world, n)
        * material_surface.tint;
    if mesh_faded(v.clip.xy, v.world) { discard; }
    let result = surface(SurfaceInput(color, v.world, n, uv,
        normalize(g.eye_time.xyz - v.world), g.eye_time.w, max(dot(n, light), 0.0),
        mesh_shadow(v.world, n), material_surface.params, vec4<f32>(t_dir, v.tangent.w), v.uv1,
        material_surface.params1, material_surface.params2, material_surface.params3));
    return surface_alpha(
        result,
        mode,
        select(material_surface.alpha.y, d.params.y, inherit),
        material_surface.alpha.z,
    );
}

// The light of the `render.lightmap` layers here, and the share of the ambient light that stays.
fn axiom_lightmap_light(s: SurfaceInput) -> vec4<f32> {
    if d.uv_rot1.w < 0.5 { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }
    return vec4<f32>(axiom_lightmap(s.uv1, d.lightmap, d.lightmap_amount), d.uv_rot1.w - 1.0);
}
