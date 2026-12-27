// Reflection Probes & Image-Based Lighting (Phase E1, bindings 6-10 of group 0).
// Shared by scene (render.mesh cubes), mesh (GLB / static_mesh / geometry), and custom surface shaders.
// Cube array slots 0..7 = active reflection probes, wherever each stays (`params.z`); slot 8 = global sky IBL.
struct GpuReflectionProbe {
    // xyz = world center, w = specular intensity
    center_intensity: vec4<f32>,
    // xyz = box min (world), w = blend distance (meters)
    box_min_blend: vec4<f32>,
    // xyz = box max (world), w = flags (bit 0 = box_projection)
    box_max_flags: vec4<f32>,
    // x = diffuse_intensity, y = priority, z = cube array slot (0..7), w = reserved
    params: vec4<f32>,
}
struct IblGlobals {
    // x = active probe count (0..8), y = has_sky_ibl (0 or 1), z = sky_ibl_intensity, w = sky_diffuse_scale
    header: vec4<f32>,
    // x = sky_background_mode (0 = analytic, 1 = equirectangular cube slot 8), y = max_mip (4.0), z = sky_slot (8.0), w = sky_rotation_rad
    sky_info: vec4<f32>,
    probes: array<GpuReflectionProbe, 8>,
}
@group(0) @binding(6) var<uniform> ibl: IblGlobals;
@group(0) @binding(7) var ibl_prefilter: texture_2d_array<f32>;
@group(0) @binding(8) var ibl_irradiance: texture_2d_array<f32>;
@group(0) @binding(9) var ibl_brdf: texture_2d<f32>;
@group(0) @binding(10) var ibl_sampler: sampler;

struct IblContribution {
    diffuse: vec3<f32>,
    specular: vec3<f32>,
}

// Samples one integer mip of an edge-aligned `texture_2d_array<f32>` cubemap face where
// texel 0 center maps to -1.0 and texel (dim-1) center maps to +1.0, eliminating edge seams.
fn axiom_ibl_sample_cube_mip(
    tex: texture_2d_array<f32>,
    uv: vec2<f32>,
    layer: i32,
    mip: u32,
) -> vec3<f32> {
    let dim = max(vec2<f32>(textureDimensions(tex, i32(mip))), vec2<f32>(2.0));
    let scale = (dim - vec2<f32>(1.0)) / dim;
    let uv01 = (uv * 0.5 + vec2<f32>(0.5)) * scale + vec2<f32>(0.5) / dim;
    return textureSampleLevel(tex, ibl_sampler, uv01, layer, f32(mip)).rgb;
}

// Samples a 6-faces-per-slot cubemap array stored as `texture_2d_array<f32>` (baseline WebGPU,
// zero optional GPU capabilities required). Performs per-mip edge-aligned sampling and manual
// trilinear mip interpolation so all 12 cube edges and 8 corners stay C0-seamless at every mip.
fn axiom_ibl_sample_cube(
    tex: texture_2d_array<f32>,
    w: vec3<f32>,
    slot: i32,
    mip: f32,
) -> vec3<f32> {
    let d = vec3<f32>(w.x, w.y, -w.z);
    let a = abs(d);
    var face = 0;
    var uv = vec2<f32>(0.0, 0.0);
    if a.x >= a.y && a.x >= a.z {
        if d.x >= 0.0 {
            face = 0;
            uv = vec2<f32>(-d.z, -d.y) / max(a.x, 1e-5);
        } else {
            face = 1;
            uv = vec2<f32>(d.z, -d.y) / max(a.x, 1e-5);
        }
    } else if a.y >= a.z {
        if d.y >= 0.0 {
            face = 2;
            uv = vec2<f32>(d.x, d.z) / max(a.y, 1e-5);
        } else {
            face = 3;
            uv = vec2<f32>(d.x, -d.z) / max(a.y, 1e-5);
        }
    } else if d.z >= 0.0 {
        face = 4;
        uv = vec2<f32>(d.x, -d.y) / max(a.z, 1e-5);
    } else {
        face = 5;
        uv = vec2<f32>(-d.x, -d.y) / max(a.z, 1e-5);
    }
    uv = clamp(uv, vec2<f32>(-1.0), vec2<f32>(1.0));
    let layer = slot * 6 + face;
    let max_mip = max(f32(textureNumLevels(tex)) - 1.0, 0.0);
    let m = clamp(mip, 0.0, max_mip);
    let m0 = u32(floor(m));
    let m1 = min(m0 + 1u, u32(max_mip + 0.5));
    let frac = m - f32(m0);
    let c0 = axiom_ibl_sample_cube_mip(tex, uv, layer, m0);
    if m0 == m1 || frac < 1e-4 {
        return c0;
    }
    let c1 = axiom_ibl_sample_cube_mip(tex, uv, layer, m1);
    return mix(c0, c1, frac);
}

fn axiom_ibl_rot_y(v: vec3<f32>, rad: f32) -> vec3<f32> {
    if abs(rad) < 1e-5 {
        return v;
    }
    let c = cos(rad);
    let s = sin(rad);
    return vec3<f32>(v.x * c - v.z * s, v.y, v.x * s + v.z * c);
}

fn axiom_ibl_sky_background(d: vec3<f32>) -> vec3<f32> {
    let slot = i32(ibl.sky_info.z + 0.5);
    return min(
        axiom_ibl_sample_cube(ibl_prefilter, axiom_ibl_rot_y(d, ibl.sky_info.w), slot, 0.0) * ibl.header.z,
        vec3<f32>(8192.0),
    );
}

fn axiom_ibl_box_project(
    p: vec3<f32>,
    r: vec3<f32>,
    bmin: vec3<f32>,
    bmax: vec3<f32>,
    center: vec3<f32>,
) -> vec3<f32> {
    let sx = select(1.0, r.x, abs(r.x) >= 1e-5);
    let sy = select(1.0, r.y, abs(r.y) >= 1e-5);
    let sz = select(1.0, r.z, abs(r.z) >= 1e-5);
    let tx = select(1e20, max((bmax.x - p.x) / sx, (bmin.x - p.x) / sx), abs(r.x) >= 1e-5);
    let ty = select(1e20, max((bmax.y - p.y) / sy, (bmin.y - p.y) / sy), abs(r.y) >= 1e-5);
    let tz = select(1e20, max((bmax.z - p.z) / sz, (bmin.z - p.z) / sz), abs(r.z) >= 1e-5);
    let dist = min(min(tx, ty), tz);
    if dist <= 0.0 || dist >= 1e19 {
        return r;
    }
    let hit = p + r * dist;
    return normalize(hit - center);
}

fn axiom_ibl_probe_weight(p: vec3<f32>, bmin: vec3<f32>, bmax: vec3<f32>, blend: f32) -> f32 {
    let d_lo = p - bmin;
    let d_hi = bmax - p;
    let margin = min(min(min(d_lo.x, d_hi.x), min(d_lo.y, d_hi.y)), min(d_lo.z, d_hi.z));
    if margin <= 0.0 {
        return 0.0;
    }
    if blend <= 1e-4 {
        return 1.0;
    }
    let t = clamp(margin / blend, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

// Maximum spatial weight of any active probe at `world_pos` (0 when outside all ready probes).
fn axiom_ibl_max_probe_weight(world_pos: vec3<f32>) -> f32 {
    let probe_count = min(u32(ibl.header.x + 0.5), 8u);
    var best = 0.0;
    for (var i = 0u; i < probe_count; i = i + 1u) {
        let p = ibl.probes[i];
        best = max(best, axiom_ibl_probe_weight(world_pos, p.box_min_blend.xyz, p.box_max_flags.xyz, p.box_min_blend.w));
        if best >= 0.999 {
            break;
        }
    }
    return best;
}

// True when either global sky IBL is active or `world_pos` lies inside at least one ready probe.
fn axiom_ibl_has_influence(world_pos: vec3<f32>) -> bool {
    if ibl.header.y > 0.5 {
        return true;
    }
    return axiom_ibl_max_probe_weight(world_pos) > 1e-4;
}

// Evaluates indirect diffuse + specular IBL at `world_pos`.
// Uses Karis (2013) split-sum (`f0 * brdf.x + brdf.y`), independent specular and diffuse probe
// blend weights (so specular-only probes never suppress global HDRI diffuse), linear
// `diffuse_intensity`, and exact legacy ambient/reflection outside probe volumes when no global
// HDRI sky is active.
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
    let probe_count = min(u32(ibl.header.x + 0.5), 8u);
    let has_sky_ibl = ibl.header.y > 0.5;
    if probe_count == 0u && !has_sky_ibl {
        let diff_base = select(base, base * (1.0 - metallic), use_specular);
        let spec = select(vec3<f32>(0.0), axiom_reflection(base, n, view, metallic, smoothness) * ao, use_specular);
        return IblContribution(diff_base * axiom_ambient(n) * ao, spec);
    }
    let roughness = clamp(1.0 - smoothness, 0.04, 1.0);
    let nv = clamp(dot(n, view), 0.001, 1.0);
    let r = reflect(-view, n);
    let f0 = mix(vec3<f32>(0.04), base, metallic);
    let f_rough = f0 + (max(vec3<f32>(1.0 - roughness), f0) - f0) * pow(1.0 - nv, 5.0);
    let brdf = textureSampleLevel(ibl_brdf, ibl_sampler, vec2<f32>(nv, roughness), 0.0).rg;
    let spec_weight = f0 * brdf.x + vec3<f32>(brdf.y);
    let ibl_kd = select(vec3<f32>(1.0), (vec3<f32>(1.0) - f_rough) * (1.0 - metallic), use_specular);
    let legacy_kd = select(vec3<f32>(1.0), vec3<f32>(1.0 - metallic), use_specular);
    let mip = roughness * ibl.sky_info.y;
    let amb = axiom_ambient(n);

    var spec_acc = vec3<f32>(0.0);
    var diff_acc = vec3<f32>(0.0);
    var spec_w = 0.0;
    var diff_w = 0.0;
    for (var i = 0u; i < probe_count; i = i + 1u) {
        if spec_w >= 0.999 && diff_w >= 0.999 {
            break;
        }
        let p = ibl.probes[i];
        let w = axiom_ibl_probe_weight(world_pos, p.box_min_blend.xyz, p.box_max_flags.xyz, p.box_min_blend.w);
        if w <= 1e-4 {
            continue;
        }
        let slot = i32(p.params.z + 0.5);
        let take_s = min(w, 1.0 - spec_w);
        if take_s > 1e-4 {
            if use_specular {
                let box_proj = (u32(p.box_max_flags.w + 0.5) & 1u) != 0u;
                var r_dir = r;
                if box_proj {
                    r_dir = axiom_ibl_box_project(world_pos, r, p.box_min_blend.xyz, p.box_max_flags.xyz, p.center_intensity.xyz);
                }
                let prefiltered = axiom_ibl_sample_cube(ibl_prefilter, r_dir, slot, mip);
                spec_acc += prefiltered * p.center_intensity.w * spec_weight * take_s;
            }
            spec_w += take_s;
        }
        let d_int = max(p.params.x, 0.0);
        if d_int > 1e-4 {
            let take_d = min(w * min(d_int, 1.0), 1.0 - diff_w);
            if take_d > 1e-4 {
                let irr = axiom_ibl_sample_cube(ibl_irradiance, n, slot, 0.0);
                diff_acc += ibl_kd * base * irr * max(d_int, 1.0) * take_d;
                diff_w += take_d;
            }
        }
    }
    let rem_s = max(1.0 - spec_w, 0.0);
    if rem_s > 1e-4 && use_specular {
        if has_sky_ibl {
            let sky_slot = i32(ibl.sky_info.z + 0.5);
            let prefiltered = axiom_ibl_sample_cube(ibl_prefilter, axiom_ibl_rot_y(r, ibl.sky_info.w), sky_slot, mip);
            spec_acc += prefiltered * ibl.header.z * spec_weight * rem_s;
        } else {
            spec_acc += axiom_reflection(base, n, view, metallic, smoothness) * rem_s;
        }
    }
    let rem_d = max(1.0 - diff_w, 0.0);
    if rem_d > 1e-4 {
        if has_sky_ibl && ibl.header.w > 1e-4 {
            let sky_slot = i32(ibl.sky_info.z + 0.5);
            let irr = axiom_ibl_sample_cube(ibl_irradiance, axiom_ibl_rot_y(n, ibl.sky_info.w), sky_slot, 0.0);
            diff_acc += ibl_kd * base * irr * (ibl.header.w * ibl.header.z) * rem_d;
        } else {
            diff_acc += legacy_kd * base * amb * rem_d;
        }
    }
    return IblContribution(
        min(diff_acc * ao, vec3<f32>(8192.0)),
        min(spec_acc * ao, vec3<f32>(8192.0)),
    );
}
