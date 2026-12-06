// GPU IBL precomputation passes (Phase E1):
// - fs_brdf_lut: Split-sum GGX BRDF integration LUT (Rg16Float 128x128).
// - fs_equirect_to_cube: Equirectangular HDR/PNG -> 6-face RH cubemap.
// - fs_gradient_to_cube: Analytic trilight gradient -> 6-face RH cubemap.
// - fs_cube_downsample: Box-filtered cubemap mip generation for firefly-free prefiltering.
// - fs_prefilter_ggx: Importance-sampled GGX specular prefilter cubemap mips (roughness 0..1).
// - fs_irradiance: Cosine-weighted Lambertian diffuse irradiance cubemap (16x16).

const PI: f32 = 3.14159265359;

struct BakeParams {
    // x = face (0..5), y = roughness (0..1) or src_mip, z = rotation_rad, w = intensity
    face_rough_rot_int: vec4<f32>,
    sky: vec4<f32>,
    equator: vec4<f32>,
    ground: vec4<f32>,
}

@group(0) @binding(0) var<uniform> bake: BakeParams;
@group(0) @binding(1) var bake_sampler: sampler;
@group(1) @binding(0) var equirect_tex: texture_2d<f32>;
@group(1) @binding(1) var src_cube: texture_cube<f32>;

struct BakeOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex fn vs_full(@builtin(vertex_index) i: u32) -> BakeOut {
    let p = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let xy = p[i];
    var out: BakeOut;
    out.pos = vec4<f32>(xy, 0.0, 1.0);
    // uv=(0,0) top-left, uv=(1,1) bottom-right matching framebuffer pixel coords.
    out.uv = vec2<f32>(xy.x * 0.5 + 0.5, 0.5 - xy.y * 0.5);
    return out;
}

// World-space unit direction for face (0..5) and framebuffer UV in [0,1]^2.
// Matches right-handed look_at_rh capture cameras with Z-flipped hardware cube lookup
// (`to_cube_dir(w) = vec3(w.x, w.y, -w.z)`), preserving standard triangle winding and
// seamless hardware cubemap filtering across all 12 edges.
fn bake_world_dir(face: u32, uv01: vec2<f32>) -> vec3<f32> {
    let u = uv01.x * 2.0 - 1.0;
    let v = uv01.y * 2.0 - 1.0;
    switch face {
        case 0u: { return normalize(vec3<f32>( 1.0, -v,  u)); }
        case 1u: { return normalize(vec3<f32>(-1.0, -v, -u)); }
        case 2u: { return normalize(vec3<f32>(  u,  1.0, -v)); }
        case 3u: { return normalize(vec3<f32>(  u, -1.0,  v)); }
        case 4u: { return normalize(vec3<f32>(  u, -v, -1.0)); }
        default: { return normalize(vec3<f32>( -u, -v,  1.0)); }
    }
}

// Edge-aligned direction mapping for `texture_2d_array<f32>` cubemap faces:
// texel 0 center maps to -1.0 and texel (res-1) center maps to +1.0 so shared edges and
// corners across adjacent faces evaluate the identical world direction on hardware `src_cube`,
// guaranteeing seamless C0 continuity without cube-array GPU capabilities.
fn bake_world_dir_edge(face: u32, uv01: vec2<f32>, res: f32) -> vec3<f32> {
    let uv_edge = (uv01 * res - vec2<f32>(0.5)) / max(res - 1.0, 1.0);
    return bake_world_dir(face, clamp(uv_edge, vec2<f32>(0.0), vec2<f32>(1.0)));
}

fn to_cube_dir(w: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(w.x, w.y, -w.z);
}

fn radical_inverse_vdc(bits_in: u32) -> f32 {
    var bits = (bits_in << 16u) | (bits_in >> 16u);
    bits = ((bits & 0x55555555u) << 1u) | ((bits & 0xAAAAAAAAu) >> 1u);
    bits = ((bits & 0x33333333u) << 2u) | ((bits & 0xCCCCCCCCu) >> 2u);
    bits = ((bits & 0x0F0F0F0Fu) << 4u) | ((bits & 0xF0F0F0F0u) >> 4u);
    bits = ((bits & 0x00FF00FFu) << 8u) | ((bits & 0xFF00FF00u) >> 8u);
    return f32(bits) * 2.3283064365386963e-10;
}

fn hammersley(i: u32, n: u32) -> vec2<f32> {
    return vec2<f32>(f32(i) / f32(n), radical_inverse_vdc(i));
}

fn importance_sample_ggx(xi: vec2<f32>, n: vec3<f32>, roughness: f32) -> vec3<f32> {
    let a = roughness * roughness;
    let phi = 2.0 * PI * xi.x;
    let cos_theta = sqrt((1.0 - xi.y) / max(1.0 + (a * a - 1.0) * xi.y, 1e-6));
    let sin_theta = sqrt(max(1.0 - cos_theta * cos_theta, 0.0));
    let h = vec3<f32>(cos(phi) * sin_theta, sin(phi) * sin_theta, cos_theta);
    let up = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(n.z) < 0.999);
    let tangent = normalize(cross(up, n));
    let bitangent = cross(n, tangent);
    return normalize(tangent * h.x + bitangent * h.y + n * h.z);
}

fn geometry_schlick_ggx_ibl(ndv: f32, roughness: f32) -> f32 {
    let a = roughness;
    let k = (a * a) * 0.5;
    return ndv / max(ndv * (1.0 - k) + k, 1e-5);
}

fn geometry_smith_ibl(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, roughness: f32) -> f32 {
    let ndv = max(dot(n, v), 0.0);
    let ndl = max(dot(n, l), 0.0);
    return geometry_schlick_ggx_ibl(ndv, roughness) * geometry_schlick_ggx_ibl(ndl, roughness);
}

@fragment fn fs_brdf_lut(in: BakeOut) -> @location(0) vec4<f32> {
    let ndv = clamp(in.uv.x, 0.001, 1.0);
    let roughness = clamp(in.uv.y, 0.001, 1.0);
    let v = vec3<f32>(sqrt(max(1.0 - ndv * ndv, 0.0)), 0.0, ndv);
    let n = vec3<f32>(0.0, 0.0, 1.0);
    var a = 0.0;
    var b = 0.0;
    const SAMPLES: u32 = 128u;
    for (var i = 0u; i < SAMPLES; i = i + 1u) {
        let xi = hammersley(i, SAMPLES);
        let h = importance_sample_ggx(xi, n, roughness);
        let l = normalize(2.0 * dot(v, h) * h - v);
        let ndl = max(l.z, 0.0);
        let ndh = max(h.z, 0.001);
        let vdh = max(dot(v, h), 0.0);
        if ndl > 0.0 {
            let g = geometry_smith_ibl(n, v, l, roughness);
            let g_vis = (g * vdh) / max(ndh * ndv, 1e-5);
            let fc = pow(1.0 - vdh, 5.0);
            a += (1.0 - fc) * g_vis;
            b += fc * g_vis;
        }
    }
    return vec4<f32>(a / f32(SAMPLES), b / f32(SAMPLES), 0.0, 1.0);
}

@fragment fn fs_equirect_to_cube(in: BakeOut) -> @location(0) vec4<f32> {
    let face = u32(bake.face_rough_rot_int.x + 0.5);
    let rot = bake.face_rough_rot_int.z;
    let intensity = bake.face_rough_rot_int.w;
    let w = bake_world_dir(face, in.uv);
    let c = cos(rot);
    let s = sin(rot);
    let d = vec3<f32>(w.x * c - w.z * s, w.y, w.x * s + w.z * c);
    let phi = atan2(d.z, d.x);
    let theta = asin(clamp(d.y, -1.0, 1.0));
    let u = fract(phi / (2.0 * PI) + 0.5);
    let v = clamp(0.5 - theta / PI, 0.0005, 0.9995);
    let rgb = min(textureSampleLevel(equirect_tex, bake_sampler, vec2<f32>(u, v), 0.0).rgb * intensity, vec3<f32>(65000.0));
    return vec4<f32>(max(rgb, vec3<f32>(0.0)), 1.0);
}

@fragment fn fs_gradient_to_cube(in: BakeOut) -> @location(0) vec4<f32> {
    let face = u32(bake.face_rough_rot_int.x + 0.5);
    let w = bake_world_dir(face, in.uv);
    let y = clamp(w.y, -1.0, 1.0);
    var col = bake.equator.rgb;
    if y >= 0.0 {
        col = mix(bake.equator.rgb, bake.sky.rgb, y);
    } else {
        col = mix(bake.equator.rgb, bake.ground.rgb, -y);
    }
    return vec4<f32>(max(col * bake.face_rough_rot_int.w, vec3<f32>(0.0)), 1.0);
}

fn sanitize_hdr(c: vec3<f32>) -> vec3<f32> {
    let finite = select(vec3<f32>(0.0), c, c == c);
    return clamp(finite, vec3<f32>(0.0), vec3<f32>(65000.0));
}

@fragment fn fs_cube_downsample(in: BakeOut) -> @location(0) vec4<f32> {
    let face = u32(bake.face_rough_rot_int.x + 0.5);
    let src_mip = bake.face_rough_rot_int.y;
    let half_texel = bake.face_rough_rot_int.z;
    var acc = vec3<f32>(0.0);
    let offsets = array<vec2<f32>, 4>(
        vec2<f32>(-half_texel, -half_texel),
        vec2<f32>( half_texel, -half_texel),
        vec2<f32>(-half_texel,  half_texel),
        vec2<f32>( half_texel,  half_texel),
    );
    for (var i = 0u; i < 4u; i = i + 1u) {
        let dir = to_cube_dir(bake_world_dir(face, clamp(in.uv + offsets[i], vec2<f32>(0.0), vec2<f32>(1.0))));
        acc += sanitize_hdr(textureSampleLevel(src_cube, bake_sampler, dir, src_mip).rgb);
    }
    return vec4<f32>(min(acc * 0.25, vec3<f32>(65000.0)), 1.0);
}

@fragment fn fs_prefilter_ggx(in: BakeOut) -> @location(0) vec4<f32> {
    let face = u32(bake.face_rough_rot_int.x + 0.5);
    let roughness = clamp(bake.face_rough_rot_int.y, 0.0, 1.0);
    let dst_res = max(bake.face_rough_rot_int.z, 2.0);
    let n = bake_world_dir_edge(face, in.uv, dst_res);
    if roughness < 0.01 {
        let c = sanitize_hdr(textureSampleLevel(src_cube, bake_sampler, to_cube_dir(n), 0.0).rgb);
        return vec4<f32>(c, 1.0);
    }
    let r = n;
    let v = r;
    const SAMPLES: u32 = 64u;
    let a = roughness * roughness;
    let a2 = max(a * a, 0.0004);
    // Texel solid angle of 128x128 base cube face.
    let sa_texel = 4.0 * PI / (6.0 * 128.0 * 128.0);
    var acc = vec3<f32>(0.0);
    var total_weight = 0.0;
    for (var i = 0u; i < SAMPLES; i = i + 1u) {
        let xi = hammersley(i, SAMPLES);
        let h = importance_sample_ggx(xi, n, roughness);
        let l = normalize(2.0 * dot(v, h) * h - v);
        let ndl = max(dot(n, l), 0.0);
        if ndl > 0.0 {
            let ndh = max(dot(n, h), 0.001);
            let hdv = max(dot(h, v), 0.001);
            let denom = ndh * ndh * (a2 - 1.0) + 1.0;
            let d = a2 / (PI * denom * denom);
            let pdf = max((d * ndh) / (4.0 * hdv), 0.0001);
            let sa_sample = 1.0 / (f32(SAMPLES) * pdf + 0.0001);
            let mip = clamp(0.5 * log2(sa_sample / sa_texel), 0.0, 4.0);
            let sample_col = sanitize_hdr(textureSampleLevel(src_cube, bake_sampler, to_cube_dir(l), mip).rgb);
            acc += sample_col * ndl;
            total_weight += ndl;
        }
    }
    return vec4<f32>(sanitize_hdr(acc / max(total_weight, 1e-5)), 1.0);
}

@fragment fn fs_irradiance(in: BakeOut) -> @location(0) vec4<f32> {
    let face = u32(bake.face_rough_rot_int.x + 0.5);
    let dst_res = max(bake.face_rough_rot_int.z, 2.0);
    let n = bake_world_dir_edge(face, in.uv, dst_res);
    let up = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(n.y) < 0.999);
    let right = normalize(cross(up, n));
    let ortho_up = cross(n, right);
    var acc = vec3<f32>(0.0);
    var weight_sum = 0.0;
    const N_PHI: u32 = 32u;
    const N_THETA: u32 = 8u;
    for (var ip = 0u; ip < N_PHI; ip = ip + 1u) {
        let phi = (f32(ip) + 0.5) * (2.0 * PI / f32(N_PHI));
        let cp = cos(phi);
        let sp = sin(phi);
        for (var it = 0u; it < N_THETA; it = it + 1u) {
            let theta = (f32(it) + 0.5) * (0.5 * PI / f32(N_THETA));
            let st = sin(theta);
            let ct = cos(theta);
            let tangent_dir = vec3<f32>(st * cp, st * sp, ct);
            let sample_w = normalize(tangent_dir.x * right + tangent_dir.y * ortho_up + tangent_dir.z * n);
            let w_term = ct * st;
            // Sample mip 2 (32x32) of the downsampled source cube for smooth, noise-free convolution.
            let col = sanitize_hdr(textureSampleLevel(src_cube, bake_sampler, to_cube_dir(sample_w), 2.0).rgb);
            acc += col * w_term;
            weight_sum += w_term;
        }
    }
    return vec4<f32>(sanitize_hdr(acc / max(weight_sum, 1e-5)), 1.0);
}
