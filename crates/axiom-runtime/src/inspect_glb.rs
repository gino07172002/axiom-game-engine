//! Standalone GLB / glTF inspector (`axiom inspect-glb`, G-05 / G-17).
//!
//! Loads a single `.glb`/`.gltf` file without a `world.json`, computes bounding boxes,
//! material/PBR summaries, and a coplanar z-fighting overlap report, and optionally
//! synthesizes a studio preview `World` + multi-angle turntable `CameraScript`.
use crate::snapshot::{CameraScript, CameraShot};
use anyhow::{ensure, Result};
use axiom_animation::import::{self, ImportOptions};
use axiom_core::{
    Ambient, Camera, Entity, Fog, MeshPart, Projection, RenderEnvironment, RenderLight, RenderMesh,
    RenderSettings, Transform, World,
};
use glam::{Quat, Vec2, Vec3};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct InspectOptions {
    /// Plane distance tolerance in meters for coplanar overlap detection.
    pub overlap_eps: f32,
    /// Minimum overlapping area in square meters to report a coplanar overlap warning.
    pub min_overlap_area: f32,
    /// Minimum dot product between triangle normals to be treated as coplanar/same-facing.
    pub normal_cos_threshold: f32,
}

impl Default for InspectOptions {
    fn default() -> Self {
        Self {
            overlap_eps: 0.005,
            min_overlap_area: 1e-4,
            normal_cos_threshold: 0.995,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct MaterialReport {
    pub id: String,
    pub name: Option<String>,
    pub triangle_count: usize,
    pub base_color: [f32; 4],
    pub has_base_texture: bool,
    pub has_normal_texture: bool,
    pub has_mr_texture: bool,
    pub has_ao_texture: bool,
    pub has_emissive_texture: bool,
    pub metallic_factor: f32,
    pub roughness_factor: f32,
    pub emissive_factor: [f32; 3],
    pub emissive_strength: f32,
    pub unlit: bool,
    pub has_uv_transform: bool,
    pub uses_uv1: bool,
    pub double_sided: bool,
    pub alpha: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct CoplanarOverlapGroup {
    pub material_a: String,
    pub material_b: String,
    pub pair_count: usize,
    pub total_area_m2: f32,
    pub max_pair_area_m2: f32,
    pub sample_centers: Vec<[f32; 3]>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CoplanarReport {
    pub warning_groups: Vec<CoplanarOverlapGroup>,
    pub total_overlapping_pairs: usize,
    pub total_overlap_area_m2: f32,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct GlbReport {
    pub file: String,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub size: [f32; 3],
    pub center: [f32; 3],
    pub bounding_radius: f32,
    pub vertex_count: usize,
    pub index_count: usize,
    pub triangle_count: usize,
    pub bone_count: usize,
    pub has_skin: bool,
    pub clip_count: usize,
    pub morph_target_count: usize,
    pub texture_count: usize,
    pub materials: Vec<MaterialReport>,
    pub coplanar_overlaps: CoplanarReport,
    pub diagnostics: Vec<String>,
}

/// Evaluates rest-pose world positions for every vertex in `asset`.
pub fn rest_positions(asset: &axiom_animation::Asset) -> Vec<Vec3> {
    let globals = &asset.skeleton.rest_global;
    let mut out = Vec::with_capacity(asset.vertices.len());
    for v in &asset.vertices {
        let mut p = Vec3::ZERO;
        let mut w_sum = 0.0f32;
        for k in 0..4 {
            let w = v.weights[k];
            if w > 0.0 {
                let j = v.joints[k];
                let m = globals.get(j).copied().unwrap_or(glam::Mat4::IDENTITY);
                let ibm = asset
                    .skeleton
                    .source
                    .bones
                    .get(j)
                    .map_or(glam::Mat4::IDENTITY, |b| b.inverse_bind);
                p += (m * ibm).transform_point3(v.position) * w;
                w_sum += w;
            }
        }
        if w_sum > 1e-5 {
            out.push(p / w_sum);
        } else {
            out.push(v.position);
        }
    }
    out
}

pub fn inspect_glb_file(path: &Path, opts: &InspectOptions) -> Result<GlbReport> {
    let asset = import::load(path, &ImportOptions::default())?;
    Ok(inspect_asset(path, &asset, opts))
}

pub fn inspect_asset(
    path: &Path,
    asset: &axiom_animation::Asset,
    opts: &InspectOptions,
) -> GlbReport {
    let positions = rest_positions(asset);
    let mut bmin = Vec3::splat(f32::INFINITY);
    let mut bmax = Vec3::splat(f32::NEG_INFINITY);
    for &p in &positions {
        bmin = bmin.min(p);
        bmax = bmax.max(p);
    }
    if !bmin.is_finite() {
        bmin = Vec3::ZERO;
        bmax = Vec3::ZERO;
    }
    let size = bmax - bmin;
    let center = (bmin + bmax) * 0.5;
    let radius = (size.length() * 0.5).max(0.25);

    let materials: Vec<MaterialReport> = asset
        .materials
        .iter()
        .map(|m| MaterialReport {
            id: m.id.clone(),
            name: m.name.clone(),
            triangle_count: (m.index_count as usize) / 3,
            base_color: m.color,
            has_base_texture: m.texture.is_some(),
            has_normal_texture: m.pbr.normal_texture.is_some(),
            has_mr_texture: m.pbr.metallic_roughness_texture.is_some(),
            has_ao_texture: m.pbr.occlusion_texture.is_some(),
            has_emissive_texture: m.pbr.emissive_texture.is_some(),
            metallic_factor: m.pbr.metallic_factor,
            roughness_factor: m.pbr.roughness_factor,
            emissive_factor: m.pbr.emissive_factor,
            emissive_strength: m.pbr.emissive_strength,
            unlit: m.pbr.unlit,
            has_uv_transform: m.pbr.any_uv_transform(),
            uses_uv1: m.pbr.uses_uv1(),
            double_sided: m.double_sided,
            alpha: match m.alpha {
                axiom_animation::AlphaMode::Opaque => "opaque".into(),
                axiom_animation::AlphaMode::Mask(c) => format!("mask({c:.2})"),
                axiom_animation::AlphaMode::Blend => "blend".into(),
            },
        })
        .collect();

    let coplanar_overlaps = detect_coplanar_overlaps(asset, &positions, opts);

    GlbReport {
        file: path.display().to_string(),
        bounds_min: bmin.to_array(),
        bounds_max: bmax.to_array(),
        size: size.to_array(),
        center: center.to_array(),
        bounding_radius: radius,
        vertex_count: asset.vertices.len(),
        index_count: asset.indices.len(),
        triangle_count: asset.indices.len() / 3,
        bone_count: asset.skeleton.source.bones.len(),
        has_skin: asset.has_skin,
        clip_count: asset.clips.len(),
        morph_target_count: asset.morphs.targets.len(),
        texture_count: asset.textures.len(),
        materials,
        coplanar_overlaps,
        diagnostics: asset.diagnostics.clone(),
    }
}

struct TriInfo {
    mat_idx: usize,
    v: [Vec3; 3],
    normal: Vec3,
    d: f32,
    bmin: Vec3,
    bmax: Vec3,
}

fn detect_coplanar_overlaps(
    asset: &axiom_animation::Asset,
    positions: &[Vec3],
    opts: &InspectOptions,
) -> CoplanarReport {
    let eps = opts.overlap_eps.max(1e-5);
    let min_area = opts.min_overlap_area.max(1e-7);
    let cos_thresh = opts.normal_cos_threshold.clamp(0.9, 0.99999);

    let mut tris: Vec<TriInfo> = Vec::with_capacity(asset.indices.len() / 3);
    for (mat_idx, m) in asset.materials.iter().enumerate() {
        let start = m.first_index as usize;
        let end = (start + m.index_count as usize).min(asset.indices.len());
        let mut i = start;
        while i + 2 < end {
            let a = positions[asset.indices[i] as usize];
            let b = positions[asset.indices[i + 1] as usize];
            let c = positions[asset.indices[i + 2] as usize];
            let cross = (b - a).cross(c - a);
            let len = cross.length();
            if len > 2e-6 {
                let n = cross / len;
                let d = n.dot(a);
                let bmin = a.min(b).min(c) - Vec3::splat(eps);
                let bmax = a.max(b).max(c) + Vec3::splat(eps);
                tris.push(TriInfo {
                    mat_idx,
                    v: [a, b, c],
                    normal: n,
                    d,
                    bmin,
                    bmax,
                });
            }
            i += 3;
        }
    }

    // Quantize plane normal (20 bins per component) and plane offset (2 * eps bins).
    let n_scale = 20.0f32;
    let d_step = (eps * 2.0).max(1e-4);
    let mut buckets: BTreeMap<(i32, i32, i32, i32), Vec<usize>> = BTreeMap::new();
    for (idx, t) in tris.iter().enumerate() {
        let key = (
            (t.normal.x * n_scale).round() as i32,
            (t.normal.y * n_scale).round() as i32,
            (t.normal.z * n_scale).round() as i32,
            (t.d / d_step).floor() as i32,
        );
        buckets.entry(key).or_default().push(idx);
    }

    const MAX_PAIR_TESTS: usize = 200_000;
    let mut pair_tests = 0usize;
    let mut truncated = false;
    let mut groups: OverlapGroups = BTreeMap::new();

    for (&(qx, qy, qz, qd), list) in &buckets {
        // Check within bucket and against all lexicographically-greater neighbor (normal, d)
        // buckets so near-coplanar faces straddling a quantized normal/plane boundary are caught.
        for (a_pos, &ia) in list.iter().enumerate() {
            let ta = &tris[ia];
            for &ib in &list[a_pos + 1..] {
                pair_tests += 1;
                if pair_tests > MAX_PAIR_TESTS {
                    truncated = true;
                    break;
                }
                check_pair(ta, &tris[ib], eps, cos_thresh, min_area, &mut groups);
            }
            if truncated {
                break;
            }
            'neighbors: for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for dd in -1..=1 {
                            if (dx, dy, dz, dd) <= (0, 0, 0, 0) {
                                continue;
                            }
                            if let Some(next_list) =
                                buckets.get(&(qx + dx, qy + dy, qz + dz, qd + dd))
                            {
                                for &ib in next_list {
                                    pair_tests += 1;
                                    if pair_tests > MAX_PAIR_TESTS {
                                        truncated = true;
                                        break 'neighbors;
                                    }
                                    check_pair(
                                        ta,
                                        &tris[ib],
                                        eps,
                                        cos_thresh,
                                        min_area,
                                        &mut groups,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            if truncated {
                break;
            }
        }
        if truncated {
            break;
        }
    }

    let mat_label = |idx: usize| -> String {
        let m = &asset.materials[idx];
        m.name.clone().unwrap_or_else(|| m.id.clone())
    };
    let mut warning_groups: Vec<CoplanarOverlapGroup> = groups
        .into_iter()
        .map(
            |((ma, mb), (pair_count, total_area_m2, max_pair_area_m2, sample_centers))| {
                CoplanarOverlapGroup {
                    material_a: mat_label(ma),
                    material_b: mat_label(mb),
                    pair_count,
                    total_area_m2,
                    max_pair_area_m2,
                    sample_centers,
                }
            },
        )
        .collect();
    warning_groups.sort_by(|a, b| {
        b.total_area_m2
            .partial_cmp(&a.total_area_m2)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let total_overlapping_pairs = warning_groups.iter().map(|g| g.pair_count).sum();
    let total_overlap_area_m2 = warning_groups.iter().map(|g| g.total_area_m2).sum();
    CoplanarReport {
        warning_groups,
        total_overlapping_pairs,
        total_overlap_area_m2,
        truncated,
    }
}

type OverlapGroups = BTreeMap<(usize, usize), (usize, f32, f32, Vec<[f32; 3]>)>;

fn check_pair(
    ta: &TriInfo,
    tb: &TriInfo,
    eps: f32,
    cos_thresh: f32,
    min_area: f32,
    groups: &mut OverlapGroups,
) {
    // Only report different-material coplanar faces (same-material interior seams are not z-fighting).
    if ta.mat_idx == tb.mat_idx {
        return;
    }
    if ta.normal.dot(tb.normal) < cos_thresh {
        return;
    }
    if (ta.d - tb.d).abs() > eps {
        return;
    }
    if ta.bmax.x < tb.bmin.x
        || tb.bmax.x < ta.bmin.x
        || ta.bmax.y < tb.bmin.y
        || tb.bmax.y < ta.bmin.y
        || ta.bmax.z < tb.bmin.z
        || tb.bmax.z < ta.bmin.z
    {
        return;
    }
    // Check max vertex distance of tb to ta's plane.
    if tb
        .v
        .iter()
        .any(|&p| (ta.normal.dot(p) - ta.d).abs() > eps * 1.5)
    {
        return;
    }
    let area = triangle_overlap_area_2d(ta, tb);
    if area > min_area {
        let key = if ta.mat_idx < tb.mat_idx {
            (ta.mat_idx, tb.mat_idx)
        } else {
            (tb.mat_idx, ta.mat_idx)
        };
        let entry = groups.entry(key).or_insert((0, 0.0, 0.0, Vec::new()));
        entry.0 += 1;
        entry.1 += area;
        entry.2 = entry.2.max(area);
        if entry.3.len() < 5 {
            let ca = (ta.v[0] + ta.v[1] + ta.v[2]) / 3.0;
            let cb = (tb.v[0] + tb.v[1] + tb.v[2]) / 3.0;
            entry.3.push(((ca + cb) * 0.5).to_array());
        }
    }
}

fn triangle_overlap_area_2d(ta: &TriInfo, tb: &TriInfo) -> f32 {
    let n = ta.normal;
    let helper = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
    let u = n.cross(helper).normalize();
    let v = n.cross(u);
    let origin = ta.v[0];
    let proj = |p: Vec3| -> Vec2 {
        let d = p - origin;
        Vec2::new(d.dot(u), d.dot(v))
    };
    let mut a = [proj(ta.v[0]), proj(ta.v[1]), proj(ta.v[2])];
    if cross2(a[1] - a[0], a[2] - a[0]) < 0.0 {
        a.swap(1, 2);
    }
    let mut poly = vec![proj(tb.v[0]), proj(tb.v[1]), proj(tb.v[2])];
    if cross2(poly[1] - poly[0], poly[2] - poly[0]) < 0.0 {
        poly.swap(1, 2);
    }
    for edge in 0..3 {
        let e0 = a[edge];
        let e1 = a[(edge + 1) % 3];
        let dir = e1 - e0;
        let mut next = Vec::with_capacity(poly.len() + 1);
        for i in 0..poly.len() {
            let s = poly[i];
            let e = poly[(i + 1) % poly.len()];
            let ds = cross2(dir, s - e0);
            let de = cross2(dir, e - e0);
            let s_in = ds >= -1e-6;
            let e_in = de >= -1e-6;
            if s_in && e_in {
                next.push(e);
            } else if s_in && !e_in {
                let denom = ds - de;
                if denom.abs() > 1e-8 {
                    next.push(s + (e - s) * (ds / denom));
                }
            } else if !s_in && e_in {
                let denom = ds - de;
                if denom.abs() > 1e-8 {
                    next.push(s + (e - s) * (ds / denom));
                }
                next.push(e);
            }
        }
        poly = next;
        if poly.len() < 3 {
            return 0.0;
        }
    }
    let mut area2 = 0.0f32;
    for i in 0..poly.len() {
        let p0 = poly[i];
        let p1 = poly[(i + 1) % poly.len()];
        area2 += cross2(p0, p1);
    }
    area2.abs() * 0.5
}

fn cross2(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

/// Builds a standalone studio inspection `World` + `CameraScript` for a single GLB file.
pub fn build_studio_world(
    glb_path: &Path,
    report: &GlbReport,
    turntable: Option<u32>,
    views: &[String],
    show_reference: bool,
) -> Result<(World, CameraScript)> {
    let abs = glb_path
        .canonicalize()
        .unwrap_or_else(|_| glb_path.to_path_buf());
    let mut w = World::empty("inspect-glb");
    w.title = format!(
        "Inspect: {}",
        glb_path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "model.glb".into())
    );
    w.capabilities.insert("render".into(), 1);
    w.capabilities.insert("camera".into(), 1);
    w.capabilities.insert("debug".into(), 1);
    w.systems.push(crate::static_mesh::SYSTEM.into());

    let center = Vec3::from_array(report.center);
    let bmin = Vec3::from_array(report.bounds_min);
    let bmax = Vec3::from_array(report.bounds_max);
    let radius = report.bounding_radius.max(0.5);
    let floor_y = bmin.y;
    let extent = (radius * 2.8).clamp(8.0, 200.0);

    w.resources.insert(
        "render.settings".into(),
        json!(RenderSettings {
            accent: [0.35, 0.55, 0.65],
            shadow_extent: extent,
            shadow_follow_camera: true,
            shadow_distance: None,
        }),
    );
    w.resources.insert(
        "render.environment".into(),
        json!(RenderEnvironment {
            ambient: Some(Ambient::Gradient {
                sky: [0.58, 0.64, 0.72],
                equator: [0.46, 0.48, 0.50],
                ground: [0.28, 0.28, 0.30],
                intensity: 1.0,
            }),
            fog: Some(Fog {
                color: [0.22, 0.24, 0.27],
                density: 0.002,
            }),
            sky: Some(axiom_core::Sky::Gradient {
                zenith_color: [0.18, 0.20, 0.24],
                horizon_color: [0.30, 0.32, 0.35],
                ground_color: [0.15, 0.16, 0.18],
                exponent: 1.2,
                intensity: 1.0,
            }),
            post: None,
        }),
    );
    w.resources.insert(
        crate::static_mesh::LIBRARY.into(),
        json!({
            "meshes": {
                "subject": {
                    "path": abs.to_string_lossy(),
                    "external": true
                }
            }
        }),
    );

    // Subject entity mounted via first-class render.static_mesh (zero animation.player quota)
    let mut subject = Entity::new("subject");
    subject.set("core.transform", Transform::default())?;
    subject.set(
        crate::static_mesh::COMPONENT,
        json!({
            "mesh": "subject",
            "cast_shadow": true
        }),
    )?;
    w.entities.push(subject);

    // Studio grid floor (1m reference grid)
    let floor_span = (radius * 6.0).clamp(16.0, 240.0);
    let mut floor = Entity::new("studio/floor");
    floor.set(
        "core.transform",
        Transform {
            position: [center.x, floor_y - 0.05, center.z],
            scale: [floor_span, 0.1, floor_span],
            ..Default::default()
        },
    )?;
    floor.set(
        "render.mesh",
        RenderMesh {
            parts: vec![MeshPart {
                transform: Transform::default(),
                color: [0.24, 0.26, 0.29],
                emission: 0.0,
                grid: true,
                tags: vec!["studio_floor".into()],
            }],
        },
    )?;
    w.entities.push(floor);

    // Optional 1.70m human-height reference figure beside the model
    if show_reference {
        let ref_x = bmax.x + (radius * 0.35).clamp(0.8, 3.0);
        let mut ref_fig = Entity::new("studio/human_scale_ref");
        ref_fig.set(
            "core.transform",
            Transform {
                position: [ref_x, floor_y, center.z],
                ..Default::default()
            },
        )?;
        ref_fig.set(
            "render.mesh",
            RenderMesh {
                parts: vec![
                    MeshPart {
                        transform: Transform {
                            position: [0.0, 0.72, 0.0],
                            scale: [0.42, 1.44, 0.24],
                            ..Default::default()
                        },
                        color: [0.30, 0.62, 0.78],
                        emission: 0.0,
                        grid: false,
                        tags: vec!["scale_ref".into()],
                    },
                    MeshPart {
                        transform: Transform {
                            position: [0.0, 1.58, 0.0],
                            scale: [0.22, 0.24, 0.22],
                            ..Default::default()
                        },
                        color: [0.42, 0.76, 0.90],
                        emission: 0.0,
                        grid: false,
                        tags: vec!["scale_ref".into()],
                    },
                ],
            },
        )?;
        w.entities.push(ref_fig);
    }

    // Key sun light with shadows
    let mut sun = Entity::new("studio/key_sun");
    let sun_dir = Vec3::new(-0.45, -0.78, -0.42).normalize();
    sun.set(
        "core.transform",
        Transform {
            position: [0.0, 20.0, 0.0],
            rotation: Quat::from_rotation_arc(-Vec3::Z, sun_dir).to_array(),
            scale: [1.0; 3],
        },
    )?;
    sun.set(
        "render.light",
        RenderLight::directional([1.0, 0.97, 0.93], 1.5, true),
    )?;
    w.entities.push(sun);

    // Fill directional light
    let mut fill = Entity::new("studio/fill_sun");
    let fill_dir = Vec3::new(0.6, -0.35, 0.55).normalize();
    fill.set(
        "core.transform",
        Transform {
            position: [0.0, 10.0, 0.0],
            rotation: Quat::from_rotation_arc(-Vec3::Z, fill_dir).to_array(),
            scale: [1.0; 3],
        },
    )?;
    fill.set(
        "render.light",
        RenderLight::directional([0.68, 0.78, 0.95], 0.55, false),
    )?;
    w.entities.push(fill);

    // Default active camera (iso 3/4 view)
    let dist = (radius / (22.5_f32.to_radians().sin())) * 1.15;
    let make_shot = |name: &str, yaw_deg: f32, pitch_deg: f32| -> CameraShot {
        let yaw = yaw_deg.to_radians();
        let pitch = pitch_deg.to_radians();
        let offset = Vec3::new(
            yaw.sin() * pitch.cos(),
            pitch.sin(),
            yaw.cos() * pitch.cos(),
        ) * dist;
        CameraShot {
            name: name.into(),
            out: None,
            eye: (center + offset).to_array(),
            target: center.to_array(),
            fov: Some(45.0),
            near: Some((dist * 0.005).clamp(0.02, 0.5)),
            far: Some((dist * 8.0).max(200.0)),
            active_scenes: None,
            hide_entities: vec![],
            show_entities: vec![],
            commands: vec![],
            debug_overlay: None,
            wait_frames: Some(3),
            wait: None,
        }
    };

    let shots: Vec<CameraShot> = if let Some(n) = turntable {
        ensure!((1..=64).contains(&n), "turntable count must be in 1..=64");
        (0..n)
            .map(|i| {
                let deg = i as f32 * 360.0 / n as f32;
                make_shot(&format!("turn_{i:02}_{:03}", deg.round() as u32), deg, 20.0)
            })
            .collect()
    } else {
        let list: Vec<&str> = if views.is_empty() {
            vec!["front", "back", "left", "right", "iso"]
        } else {
            views.iter().map(String::as_str).collect()
        };
        let mut out = Vec::with_capacity(list.len());
        for v in list {
            let shot = match v.to_ascii_lowercase().as_str() {
                "front" => make_shot("front", 0.0, 10.0),
                "back" => make_shot("back", 180.0, 10.0),
                "left" => make_shot("left", -90.0, 10.0),
                "right" => make_shot("right", 90.0, 10.0),
                "top" => make_shot("top", 0.0, 78.0),
                "iso" | "iso_45" | "quarter" => make_shot("iso", 38.0, 28.0),
                other => anyhow::bail!(
                    "unknown inspect view '{other}' (expected front|back|left|right|top|iso)"
                ),
            };
            out.push(shot);
        }
        out
    };

    let first_eye = Vec3::from_array(shots[0].eye);
    let forward = (center - first_eye).normalize_or(-Vec3::Z);
    let mut cam = Entity::new("studio/camera");
    cam.set(
        "core.transform",
        Transform {
            position: first_eye.to_array(),
            rotation: Quat::from_rotation_arc(-Vec3::Z, forward).to_array(),
            scale: [1.0; 3],
        },
    )?;
    cam.set(
        "render.camera",
        Camera {
            projection: Projection::Perspective { fov_degrees: 45.0 },
            near: (dist * 0.005).clamp(0.02, 0.5),
            far: (dist * 8.0).max(200.0),
            viewport: [0.0, 0.0, 1.0, 1.0],
            active: true,
        },
    )?;
    w.entities.push(cam);

    let script = CameraScript {
        default_wait_frames: 3,
        wait: Default::default(),
        default_fov: 45.0,
        shots,
    };
    Ok((w, script))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axiom_animation::morph::Morphs;
    use axiom_animation::{AlphaMode, Asset, Material, Vertex};
    use glam::Vec2;

    #[test]
    fn coplanar_detector_flags_different_material_z_fighting_only() {
        use axiom_animation::{Bone, Skeleton, Trs};
        let skeleton = Skeleton {
            bones: vec![Bone {
                id: "root".into(),
                aliases: vec![],
                parent: None,
                rest: Trs::default(),
                inverse_bind: glam::Mat4::IDENTITY,
            }],
        }
        .compile()
        .unwrap();
        let v = |x: f32, y: f32, z: f32| Vertex {
            position: Vec3::new(x, y, z),
            normal: Vec3::Y,
            uv: Vec2::ZERO,
            tangent: [1.0, 0.0, 0.0, 1.0],
            uv1: Vec2::ZERO,
            joints: [0; 4],
            weights: [1.0, 0.0, 0.0, 0.0],
            sdef: None,
            dual_quaternion: false,
        };
        // Two overlapping quads on y=0 with different materials (overlap area = 1.0 m^2).
        let vertices = vec![
            v(0.0, 0.0, 0.0),
            v(0.0, 0.0, 1.0),
            v(1.0, 0.0, 1.0),
            v(1.0, 0.0, 0.0),
            v(0.0, 0.001, 0.0),
            v(0.0, 0.001, 1.0),
            v(1.0, 0.001, 1.0),
            v(1.0, 0.001, 0.0),
        ];
        let indices = vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7];
        let asset = Asset {
            key: "test".into(),
            skeleton,
            vertices,
            indices,
            materials: vec![
                Material {
                    id: "m0".into(),
                    name: Some("wall_plaster".into()),
                    first_index: 0,
                    index_count: 6,
                    color: [1.0; 4],
                    texture: None,
                    double_sided: false,
                    alpha: AlphaMode::Opaque,
                    groups: vec![],
                    pbr: Default::default(),
                },
                Material {
                    id: "m1".into(),
                    name: Some("wainscot_wood".into()),
                    first_index: 6,
                    index_count: 6,
                    color: [1.0; 4],
                    texture: None,
                    double_sided: false,
                    alpha: AlphaMode::Opaque,
                    groups: vec![],
                    pbr: Default::default(),
                },
            ],
            textures: vec![],
            clips: vec![],
            diagnostics: vec![],
            humanoid: None,
            morphs: Morphs::default(),
            has_skin: false,
        };
        let report = inspect_asset(Path::new("test.glb"), &asset, &InspectOptions::default());
        assert_eq!(report.coplanar_overlaps.warning_groups.len(), 1);
        let g = &report.coplanar_overlaps.warning_groups[0];
        assert_eq!(g.material_a, "wall_plaster");
        assert_eq!(g.material_b, "wainscot_wood");
        assert!((g.total_area_m2 - 1.0).abs() < 0.05, "{}", g.total_area_m2);
    }
}
