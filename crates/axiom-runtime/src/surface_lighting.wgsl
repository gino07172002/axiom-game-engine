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

// The light that comes from `direction` to `p`, as the built-in mirrors see it: the reflection
// probes around `p` in their order, and the sky for what they leave.
fn axiom_environment(direction: vec3<f32>, roughness: f32, p: vec3<f32>) -> vec3<f32> {
    if dot(direction, direction) < 1e-12 { return vec3<f32>(0.0); }
    let r = normalize(direction);
    let rough = clamp(roughness, 0.04, 1.0);
    let mip = rough * ibl.sky_info.y;
    var light = vec3<f32>(0.0);
    var left = 1.0;
    let count = min(u32(ibl.header.x + 0.5), 8u);
    for (var i = 0u; i < count && left > 1e-4; i += 1u) {
        let probe = ibl.probes[i];
        let low = probe.box_min_blend.xyz;
        let high = probe.box_max_flags.xyz;
        let part = min(axiom_ibl_probe_weight(p, low, high, probe.box_min_blend.w), left);
        if part <= 1e-4 { continue; }
        var seen = r;
        if (u32(probe.box_max_flags.w + 0.5) & 1u) != 0u {
            seen = axiom_ibl_box_project(p, r, low, high, probe.center_intensity.xyz);
        }
        light += axiom_ibl_sample_cube(ibl_prefilter, seen, i32(probe.params.z + 0.5), mip)
            * (probe.center_intensity.w * part);
        left -= part;
    }
    if left > 1e-4 {
        if ibl.header.y > 0.5 {
            let sky = axiom_ibl_rot_y(r, ibl.sky_info.w);
            light += axiom_ibl_sample_cube(ibl_prefilter, sky, i32(ibl.sky_info.z + 0.5), mip)
                * (ibl.header.z * left);
        } else {
            light += axiom_sky_environment(r, 1.0 - clamp(roughness, 0.0, 1.0)) * left;
        }
    }
    return min(light, vec3<f32>(8192.0));
}

// Where the world position `p` is in the picture of this camera: 0..1, y down.
fn axiom_screen_uv(p: vec3<f32>) -> vec2<f32> {
    let at = g.view_proj * vec4<f32>(p, 1.0);
    return at.xy / max(at.w, 1e-6) * vec2<f32>(0.5, -0.5) + 0.5;
}

fn axiom_place_on_screen(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let at = g.inv_view_proj * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    // 0 at a far plane that is very far away.
    return at.xyz / max(at.w, 1e-6);
}

// The light of the surroundings where there is no picture of them.
fn axiom_nothing_behind(uv: vec2<f32>) -> AxiomBehind {
    let far = axiom_place_on_screen(uv, 1.0);
    let line = far - axiom_place_on_screen(uv, 0.0);
    var color = axiom_environment(line, 0.0, g.eye_time.xyz);
    if g.ambient_equator.w > 0.5 { color = axiom_tone(color); }
    return AxiomBehind(color, far, distance(far, g.eye_time.xyz));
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
