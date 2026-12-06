// Stub for shaders that share `lighting.wgsl` without binding IBL cubemaps (e.g. VFX).
struct IblContribution {
    diffuse: vec3<f32>,
    specular: vec3<f32>,
}
fn axiom_ibl(
    world_pos: vec3<f32>,
    n: vec3<f32>,
    view: vec3<f32>,
    base: vec3<f32>,
    metallic: f32,
    smoothness: f32,
    ao: f32,
    use_specular: bool,
) -> IblContribution {
    let diff_base = select(base, base * (1.0 - metallic), use_specular);
    let spec = select(vec3<f32>(0.0), axiom_reflection(base, n, view, metallic, smoothness) * ao, use_specular);
    return IblContribution(diff_base * axiom_ambient(n) * ao, spec);
}
