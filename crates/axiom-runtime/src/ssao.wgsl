// Screen-Space Ambient Occlusion (SSAO): depth-only spiral hemisphere estimator with
// edge-preserving normal reconstruction and separable cross-bilateral depth blur.
//
// Pass 1 (`fs_ssao`):         depth_tex -> ao_raw  (R8Unorm)
// Pass 2 (`fs_blur_h`):       ao_raw + depth_tex -> ao_temp (R8Unorm)
// Pass 3 (`fs_blur_v_apply`): ao_temp + depth_tex -> world_color (multiply blend: dst.rgb *= ao)
//
// With `grid.x` = 2 (player `quality.ssao` medium, low) a texel of the ao targets stands for 2x2
// pixels, by the first of them. Pass 3 then writes to ao_raw (`fs_blur_v`) and a fourth pass
// (`fs_enlarge_apply`) enlarges that by depth onto the world colour.
//
// Every pass runs inside the camera view's viewport & scissor rectangle and clamps every
// `textureLoad` to `[scissor.xy, scissor.zw]`, so split-screen views never bleed into neighbours.

struct SsaoUniform {
    proj: mat4x4<f32>,
    inv_proj: mat4x4<f32>,
    // Exact camera viewport (x, y, width, height) in framebuffer pixels.
    viewport: vec4<f32>,
    // Inclusive pixel clamp bounds (min_x, min_y, max_x, max_y) inside this view.
    scissor: vec4<f32>,
    // (radius_m, bias_m, intensity, power).
    params: vec4<f32>,
    // (pixels of the frame per ao texel in each direction, samples, 0, 0).
    grid: vec4<f32>,
}

@group(0) @binding(0) var depth_tex: texture_depth_2d;
@group(0) @binding(1) var ao_tex: texture_2d<f32>;
@group(0) @binding(2) var<uniform> u: SsaoUniform;

@vertex fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

// The projections of the engine are centred, so only these elements of the inverse are not 0.
fn view_w(z: f32) -> f32 {
    let w = u.inv_proj[2].w * z + u.inv_proj[3].w;
    return select(w, 1.0, abs(w) < 1e-6);
}

fn view_pos(px: vec2<i32>, z: f32) -> vec3<f32> {
    let local = (vec2<f32>(px) + vec2<f32>(0.5) - u.viewport.xy) / max(u.viewport.zw, vec2<f32>(1.0));
    let across = vec2<f32>(local.x * 2.0 - 1.0, 1.0 - local.y * 2.0);
    let side = vec2<f32>(u.inv_proj[0].x, u.inv_proj[1].y) * across;
    let w = view_w(z);
    return vec3<f32>(side, u.inv_proj[2].z * z + u.inv_proj[3].z) / w;
}

fn linear_view_z(z: f32) -> f32 {
    return (u.inv_proj[2].z * z + u.inv_proj[3].z) / view_w(z);
}

// The pixel of the frame that an ao texel stands for.
fn frame_px(texel: vec2<i32>) -> vec2<i32> {
    return clamp(texel * i32(u.grid.x), vec2<i32>(u.scissor.xy), vec2<i32>(u.scissor.zw));
}

// Minimum-depth-difference cross-neighbour normal reconstruction (eliminates silhouette halos).
fn reconstruct_normal(px: vec2<i32>, pc: vec3<f32>, i_min: vec2<i32>, i_max: vec2<i32>) -> vec3<f32> {
    let pl_px = clamp(px + vec2<i32>(-1, 0), i_min, i_max);
    let pr_px = clamp(px + vec2<i32>( 1, 0), i_min, i_max);
    let pu_px = clamp(px + vec2<i32>( 0,-1), i_min, i_max);
    let pd_px = clamp(px + vec2<i32>( 0, 1), i_min, i_max);

    let zl = textureLoad(depth_tex, pl_px, 0);
    let zr = textureLoad(depth_tex, pr_px, 0);
    let zu = textureLoad(depth_tex, pu_px, 0);
    let zd = textureLoad(depth_tex, pd_px, 0);

    let pl = view_pos(pl_px, zl);
    let pr = view_pos(pr_px, zr);
    let pu = view_pos(pu_px, zu);
    let pd = view_pos(pd_px, zd);

    // Reject cleared sky (`depth == 1.0`) without discarding real distant geometry short of far.
    let sky_z = 0.9999999;
    let dl = select(1e9, abs(pl.z - pc.z), zl < sky_z && pl_px.x != px.x);
    let dr = select(1e9, abs(pr.z - pc.z), zr < sky_z && pr_px.x != px.x);
    let du = select(1e9, abs(pu.z - pc.z), zu < sky_z && pu_px.y != px.y);
    let dd = select(1e9, abs(pd.z - pc.z), zd < sky_z && pd_px.y != px.y);

    let dx = select(pr - pc, pc - pl, dl < dr);
    let dy = select(pd - pc, pc - pu, du < dd);

    // Perspective (`proj[2][3] == -1`) looks from origin; orthographic (`proj[2][3] == 0`) along -Z.
    let view_dir = select(vec3<f32>(0.0, 0.0, 1.0), normalize(-pc), abs(u.proj[2][3]) > 0.5);
    // Normalize tangents BEFORE taking their cross product so small-scale orthographic views
    // (where |dx| * |dy| can fall below 1e-6) never trigger a false degeneracy fallback!
    let dx_len2 = dot(dx, dx);
    let dy_len2 = dot(dy, dy);
    if dx_len2 <= 1e-24 || dy_len2 <= 1e-24 || (dl > 1e8 && dr > 1e8) || (du > 1e8 && dd > 1e8) {
        return view_dir;
    }
    let ndx = dx * inverseSqrt(dx_len2);
    let ndy = dy * inverseSqrt(dy_len2);
    var n = cross(ndy, ndx);
    let n_len2 = dot(n, n);
    if n_len2 <= 1e-12 {
        return view_dir;
    }
    n = n * inverseSqrt(n_len2);
    if dot(n, view_dir) < 0.0 {
        n = -n;
    }
    return n;
}

// Jimenez Interleaved Gradient Noise (blue-noise-like per-pixel rotation without a noise texture).
fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

@fragment fn fs_ssao(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let i_min = vec2<i32>(u.scissor.xy);
    let i_max = vec2<i32>(u.scissor.zw);
    let px = frame_px(vec2<i32>(pos.xy));

    let radius = u.params.x;
    let bias = u.params.y;
    let intensity = u.params.z;
    let power = u.params.w;

    if intensity <= 0.0001 {
        return vec4<f32>(1.0);
    }
    let sky_z = 0.9999999;
    let zc = textureLoad(depth_tex, px, 0);
    if zc >= sky_z {
        return vec4<f32>(1.0);
    }

    let pc = view_pos(px, zc);
    let n = reconstruct_normal(px, pc, i_min, i_max);

    // Project a world-radius horizontal offset in view space to obtain the exact pixel radius
    // (automatically handles both perspective and orthographic projections).
    let clip_c = u.proj * vec4<f32>(pc, 1.0);
    let clip_r = u.proj * vec4<f32>(pc.x + radius, pc.y, pc.z, 1.0);
    let ndc_cx = clip_c.x / max(abs(clip_c.w), 1e-5);
    let ndc_rx = clip_r.x / max(abs(clip_r.w), 1e-5);
    let raw_r_px = abs(ndc_rx - ndc_cx) * 0.5 * u.viewport.z;

    let screen_fade = smoothstep(0.75, 2.5, raw_r_px);
    if screen_fade <= 0.001 {
        return vec4<f32>(1.0);
    }
    let max_r_px = max(min(u.viewport.z, u.viewport.w) * 0.25, 2.0);
    let r_px = clamp(raw_r_px, 1.5, max_r_px);

    let noise_angle = ign(pos.xy) * 6.2831853;
    let radius_sq = radius * radius;
    // Perspective depth precision floor bounded well below `radius`; orthographic Depth32Float is
    // linear across near..far so it uses the authored `bias` directly without distance inflation.
    let is_persp = abs(u.proj[2][3]) > 0.5;
    let depth_eps = select(0.0, min(radius * 0.15, abs(pc.z) * 5e-5), is_persp);
    let eff_bias = max(bias, depth_eps);

    var occ = 0.0;
    let samples = u.grid.y;
    for (var i = 0u; i < u32(samples); i = i + 1u) {
        let frac = (f32(i) + 0.5) / samples;
        let theta = f32(i) * 2.39996323 + noise_angle;
        let sample_r = pow(frac, 0.75) * r_px;
        let offset = vec2<f32>(cos(theta), sin(theta)) * sample_r;
        let sample_px = vec2<i32>(floor(vec2<f32>(px) + vec2<f32>(0.5) + offset));
        if sample_px.x < i_min.x || sample_px.x > i_max.x
            || sample_px.y < i_min.y || sample_px.y > i_max.y
            || (sample_px.x == px.x && sample_px.y == px.y)
        {
            continue;
        }
        let zd = textureLoad(depth_tex, sample_px, 0);
        if zd >= sky_z {
            continue;
        }
        let q = view_pos(sample_px, zd);
        let v = q - pc;
        let vv = dot(v, v);
        if vv <= 1e-12 || vv >= radius_sq {
            continue;
        }
        let dist = sqrt(vv);
        let cos_elev = (dot(v, n) - eff_bias) / dist;
        if cos_elev > 0.0 {
            let falloff = 1.0 - dist / radius;
            occ += cos_elev * falloff * falloff;
        }
    }

    let occluded = clamp(occ * (2.8 * intensity / samples) * screen_fade, 0.0, 1.0);
    let ao = clamp(pow(1.0 - occluded, power), 0.0, 1.0);
    return vec4<f32>(ao, ao, ao, 1.0);
}

// How far apart in depth two pixels of one surface may be.
fn depth_sigma(center_z: f32) -> f32 {
    let is_persp = abs(u.proj[2][3]) > 0.5;
    return max(u.params.x * 0.2, select(0.005, abs(center_z) * 0.04 + 0.005, is_persp));
}

fn bilateral_blur(pos: vec4<f32>, step_dir: vec2<i32>) -> f32 {
    let i_min = vec2<i32>(u.scissor.xy) / i32(u.grid.x);
    let i_max = vec2<i32>(u.scissor.zw) / i32(u.grid.x);
    let px = clamp(vec2<i32>(pos.xy), i_min, i_max);

    let sky_z = 0.9999999;
    let zc = textureLoad(depth_tex, frame_px(px), 0);
    if zc >= sky_z {
        return 1.0;
    }
    let center_z = linear_view_z(zc);
    let sigma = depth_sigma(center_z);
    let inv_two_sigma2 = 0.5 / (sigma * sigma);

    // About as wide on the frame with either grid.
    var weights = array<f32, 5>(0.227027, 0.194595, 0.121622, 0.054054, 0.016216);
    var reach = 4;
    if u.grid.x > 1.5 {
        weights = array<f32, 5>(0.4, 0.24, 0.06, 0.0, 0.0);
        reach = 2;
    }
    var sum = textureLoad(ao_tex, px, 0).r * weights[0];
    var w_sum = weights[0];

    for (var k = 1; k <= reach; k = k + 1) {
        let spatial = weights[k];
        for (var sign = -1; sign <= 1; sign = sign + 2) {
            let s_px = px + step_dir * (k * sign);
            if s_px.x < i_min.x || s_px.x > i_max.x || s_px.y < i_min.y || s_px.y > i_max.y {
                continue;
            }
            let zs = textureLoad(depth_tex, frame_px(s_px), 0);
            if zs >= sky_z {
                continue;
            }
            let dz = linear_view_z(zs) - center_z;
            let w = spatial * exp(-dz * dz * inv_two_sigma2);
            sum += textureLoad(ao_tex, s_px, 0).r * w;
            w_sum += w;
        }
    }
    return clamp(sum / max(w_sum, 1e-5), 0.0, 1.0);
}

@fragment fn fs_blur_h(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let ao = bilateral_blur(pos, vec2<i32>(1, 0));
    return vec4<f32>(ao, ao, ao, 1.0);
}

@fragment fn fs_blur_v(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let ao = bilateral_blur(pos, vec2<i32>(0, 1));
    return vec4<f32>(ao, ao, ao, 1.0);
}

// The ao of a pixel of the frame from the texels around it, by their distance and depth.
@fragment fn fs_enlarge_apply(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = clamp(vec2<i32>(pos.xy), vec2<i32>(u.scissor.xy), vec2<i32>(u.scissor.zw));
    let sky_z = 0.9999999;
    let zc = textureLoad(depth_tex, px, 0);
    if zc >= sky_z {
        return vec4<f32>(1.0);
    }
    let center_z = linear_view_z(zc);
    let sigma = depth_sigma(center_z);
    let grid = i32(u.grid.x);
    let first = px / grid;
    let last = vec2<i32>(u.scissor.zw) / grid;
    let part = vec2<f32>(px - first * grid) / u.grid.x;
    var sum = 0.0;
    var w_sum = 0.0;
    for (var i = 0; i < 4; i = i + 1) {
        let step_to = vec2<i32>(i & 1, i >> 1u);
        let near = mix(vec2<f32>(1.0) - part, part, vec2<f32>(step_to));
        let texel = first + step_to;
        if near.x * near.y <= 0.0 || texel.x > last.x || texel.y > last.y {
            continue;
        }
        let zs = textureLoad(depth_tex, frame_px(texel), 0);
        if zs >= sky_z {
            continue;
        }
        // Never 0: a pixel with no texel on its own surface takes what is nearest in depth.
        let w = near.x * near.y / (0.05 + abs(linear_view_z(zs) - center_z) / sigma);
        sum += textureLoad(ao_tex, texel, 0).r * w;
        w_sum += w;
    }
    if w_sum <= 0.0 {
        return vec4<f32>(1.0);
    }
    let ao = sum / w_sum;
    return vec4<f32>(ao, ao, ao, 1.0);
}

// Output multiplied onto world_color via hardware multiply blend (`dst.rgb *= ao`, `dst.a` kept).
@fragment fn fs_blur_v_apply(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let ao = bilateral_blur(pos, vec2<i32>(0, 1));
    return vec4<f32>(ao, ao, ao, 1.0);
}
