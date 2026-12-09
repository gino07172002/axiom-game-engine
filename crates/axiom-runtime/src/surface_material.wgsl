struct SurfaceMaterial {
    tint: vec4<f32>,
    params: vec4<f32>,
    params1: vec4<f32>,
    params2: vec4<f32>,
    params3: vec4<f32>,
    alpha: vec4<f32>,
}

fn surface_alpha(color: vec4<f32>, mode: f32, cutoff: f32, blend_kind: f32) -> vec4<f32> {
    if mode == 1.0 && color.a < cutoff { discard; }
    // Opaque/alpha-blend surfaces cap at 8192 (13 EV stops above white), additive layers cap at
    // 6.0 (worst-case 8192 + (8192 + 1000) * 6 = 63,344 < 65,504 FP16 max), and multiply layers
    // cap at 1.0 (src * dst <= dst, so multiply can never amplify HDR luminance or overflow FP16).
    let cap = select(select(8192.0, 6.0, blend_kind > 0.5), 1.0, blend_kind > 1.5);
    let finite = select(vec3<f32>(0.0), color.rgb, color.rgb == color.rgb);
    return vec4<f32>(
        clamp(finite, vec3<f32>(0.0), vec3<f32>(cap)),
        select(1.0, clamp(color.a, 0.0, 1.0), mode == 2.0),
    );
}
