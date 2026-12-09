fn surface(s: SurfaceInput) -> vec4<f32> {
    let key = axiom_main_light(s.world_position);
    let bands = round(s.params1.y);
    let softness = s.params1.x;
    let level = axiom_toon_ramp(dot(s.normal, key.direction), bands, softness, 0.12, 0.1);
    let ramp = level * key.attenuation * key.shadow;
    let base = mix(s.params.rgb, s.params2.rgb * key.color, ramp);
    let fill = axiom_local_lights_banded(s.world_position, s.normal, bands, softness);
    let rim = axiom_rim(s.normal, s.view_direction, 1.5);
    return vec4<f32>(base + fill + s.params3.rgb * rim, 1.0);
}
