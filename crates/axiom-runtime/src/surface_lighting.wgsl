fn axiom_sun_count() -> u32 {
    return min(u32(g.ambient_sky.w), 4u);
}

fn axiom_sun(i: u32, p: vec3<f32>) -> AxiomLight {
    if i >= axiom_sun_count() { return AxiomLight(); }
    let sun = g.suns[i];
    var shadow = 1.0;
    if i == 0u { shadow = min(sun_shadow(g.light_vp * vec4<f32>(p, 1.0), p, axiom_shaded_normal), 1.0); }
    return AxiomLight(sun.direction_shadow.xyz, sun.color.rgb, 1.0, shadow);
}

fn axiom_main_light(p: vec3<f32>) -> AxiomLight {
    return axiom_sun(0u, p);
}

fn axiom_additional_light(i: u32, p: vec3<f32>, n: vec3<f32>) -> AxiomLight {
    if i >= axiom_light_count() { return AxiomLight(); }
    let light = g.lights[i];
    let sample = local_light_sample(light, p, n);
    var attenuation = sample.falloff * sample.cone;
    if axiom_light_clipped(i, p) { attenuation = 0.0; }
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
        // The first step of the ramp starts below 0.
        if axiom_light_clipped(i, p) { continue; }
        let light = axiom_additional_light(i, p, n);
        // Band the whole received intensity, so the falloff edge becomes rings instead of a
        // smooth blob.
        let intensity = max(dot(n, light.direction), 0.0) * light.attenuation * light.shadow;
        color += axiom_toon_ramp(intensity, bands, softness, 0.0, 0.0) * light.color;
    }
    return color;
}

fn axiom_ambient_light(n: vec3<f32>) -> vec3<f32> {
    // Without authored lighting the built-in toon path uses a flat 0.67 ambient.
    if g.ambient_equator.w < 0.5 { return vec3<f32>(0.67); }
    return axiom_ambient(n);
}

fn axiom_finish(lit: vec3<f32>, p: vec3<f32>) -> vec3<f32> {
    if g.ambient_equator.w < 0.5 { return lit; }
    return axiom_tone(axiom_fog(lit, p));
}

fn axiom_local_lights_toon(p: vec3<f32>, n: vec3<f32>, view: vec3<f32>, toon: vec4<f32>,
    specular: vec4<f32>) -> AxiomToonLights {
    var out = AxiomToonLights();
    var left = axiom_lights_at(p);
    while left != 0u {
        let i = firstTrailingBit(left);
        left &= left - 1u;
        if !axiom_light_reaches(i, p) { continue; }
        let light = axiom_additional_light(i, p, n);
        if light.attenuation <= 0.0 { continue; }
        let radiance = light.color * (light.attenuation * light.shadow);
        let ndl = dot(n, light.direction);
        out.ramp += radiance * axiom_toon_ramp(ndl, toon.x, toon.y, toon.z, toon.w);
        out.wrap += radiance * max((ndl + toon.w) / (1.0 + toon.w), 0.0);
        out.terminator += radiance * axiom_toon_terminator(ndl, toon.z, toon.w);
        let half_vector = light.direction + view;
        if specular.x > 0.0 && dot(half_vector, half_vector) > 1e-8 {
            let ndh = max(dot(n, normalize(half_vector)), 0.0);
            out.specular += radiance * smoothstep(specular.y, specular.z, pow(ndh, specular.x));
        }
    }
    return out;
}
