fn axiom_sun_count() -> u32 {
    return min(u32(g.ambient_sky.w), 4u);
}

fn axiom_sun(i: u32, p: vec3<f32>) -> AxiomLight {
    if i >= axiom_sun_count() { return AxiomLight(); }
    let sun = g.suns[i];
    var shadow = 1.0;
    if i == 0u { shadow = min(sun_shadow(g.light_vp * vec4<f32>(p, 1.0)), 1.0); }
    return AxiomLight(sun.direction_shadow.xyz, sun.color.rgb, 1.0, shadow);
}

fn axiom_main_light(p: vec3<f32>) -> AxiomLight {
    return axiom_sun(0u, p);
}

fn axiom_additional_light(i: u32, p: vec3<f32>, n: vec3<f32>) -> AxiomLight {
    if i >= axiom_light_count() { return AxiomLight(); }
    let light = g.lights[i];
    let sample = local_light_sample(light, p, n);
    let attenuation = sample.falloff * sample.cone;
    var shadow = 1.0;
    if attenuation > 0.0 { shadow = axiom_local_shadow(light, p, n); }
    var direction = vec3<f32>(0.0, 1.0, 0.0);
    if dot(sample.delta, sample.delta) > 0.0 { direction = normalize(sample.delta); }
    return AxiomLight(direction, light.color_intensity.rgb * light.color_intensity.w,
        attenuation, shadow);
}

fn axiom_local_light(p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    return axiom_lighting(p, n);
}

fn axiom_local_lights_banded(p: vec3<f32>, n: vec3<f32>, bands: f32, softness: f32) -> vec3<f32> {
    var color = vec3<f32>(0.0);
    let count = axiom_light_count();
    for (var i = 0u; i < count; i += 1u) {
        let light = axiom_additional_light(i, p, n);
        // Band the whole received intensity, so the falloff edge becomes rings instead of a
        // smooth blob.
        let intensity = max(dot(n, light.direction), 0.0) * light.attenuation * light.shadow;
        color += axiom_toon_ramp(intensity, bands, softness, 0.0, 0.0) * light.color;
    }
    return color;
}
