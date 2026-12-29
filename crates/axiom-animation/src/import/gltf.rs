//! glTF 2.0/GLB interchange: indexed triangles, skins, TRS clips and base-color textures.
use super::*;
use ::gltf::{animation::util::ReadOutputs, buffer::Source};
use base64::Engine;
fn uri(root: &Path, value: &str) -> Result<Vec<u8>> {
    if let Some(data) = value.strip_prefix("data:") {
        let (header, body) = data.split_once(',').context("invalid data URI")?;
        ensure!(
            header.ends_with(";base64") && body.len() <= 178_956_972,
            "unsupported/oversize data URI"
        );
        Ok(base64::engine::general_purpose::STANDARD.decode(body)?)
    } else {
        let mut bytes = vec![];
        let mut input = value.as_bytes().iter().copied();
        while let Some(b) = input.next() {
            if b == b'%' {
                let a = input.next().context("invalid URI escape")?;
                let b = input.next().context("invalid URI escape")?;
                let digits = [a, b];
                bytes.push(u8::from_str_radix(std::str::from_utf8(&digits)?, 16)?)
            } else {
                bytes.push(b)
            }
        }
        let path = confined(root, std::str::from_utf8(&bytes)?)?;
        ensure!(
            std::fs::metadata(&path)?.len() <= 134_217_728,
            "glTF dependency exceeds 128 MiB"
        );
        Ok(std::fs::read(path)?)
    }
}
/// Parses a .gltf / .glb file. The GLB header's declared length is checked against its bytes
/// before the gltf crate sees it: the crate subtracts the 12-byte header from it unchecked and
/// allocates the result before reading.
fn parse(bytes: &[u8]) -> Result<::gltf::Gltf> {
    if bytes.starts_with(b"glTF") {
        let declared = bytes
            .get(8..12)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
        ensure!(
            declared.is_some_and(|n| (12..=bytes.len()).contains(&n)),
            "GLB header length {} does not match the {}-byte file",
            declared.map_or_else(|| "(missing)".into(), |n| n.to_string()),
            bytes.len()
        );
    }
    Ok(::gltf::Gltf::from_slice(bytes)?)
}

/// Material names in the same node/primitive order as the imported asset, reading only
/// glTF metadata. Shared mesh instances each contribute their own primitive indices.
pub fn primitive_material_names(path: &Path) -> Result<Vec<Option<String>>> {
    let meta = std::fs::metadata(path)?;
    ensure!(meta.len() <= 134_217_728, "asset file exceeds 128 MiB");
    let is_glb = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("glb"));
    let bytes = if is_glb {
        super::read_glb_json(path, meta.len())?
    } else {
        std::fs::read(path)?
    };
    let doc = ::gltf::Gltf::from_slice(&bytes)?.document;
    let mut names = Vec::new();
    for node in doc.nodes() {
        if let Some(mesh) = node.mesh() {
            for primitive in mesh.primitives() {
                ensure!(names.len() < 256, "glTF primitive budget exceeded");
                names.push(
                    primitive
                        .material()
                        .name()
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned),
                );
            }
        }
    }
    Ok(names)
}

fn read_buffers(gltf: &::gltf::Gltf, root: &Path) -> Result<Vec<Vec<u8>>> {
    let mut buffers = vec![];
    let mut total = 0;
    for b in gltf.document.buffers() {
        let data = match b.source() {
            Source::Bin => gltf.blob.as_ref().context("missing GLB BIN chunk")?.clone(),
            Source::Uri(value) => uri(root, value)?,
        };
        ensure!(data.len() >= b.length(), "truncated glTF buffer");
        total += data.len();
        ensure!(total <= 268_435_456, "total buffers exceed 256 MiB");
        buffers.push(data);
    }
    Ok(buffers)
}

/// The buffers of a .gltf / .glb file (`path`: where files it refers to are looked for), with
/// every accessor checked to lie inside of them.
pub fn buffers(path: &Path, bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
    let gltf = parse(bytes)?;
    let buffers = read_buffers(&gltf, path.parent().unwrap_or(Path::new(".")))?;
    check_accessors(&gltf.document, &buffers)?;
    Ok(buffers)
}

pub fn load(path: &Path, bytes: &[u8], options: &ImportOptions) -> Result<Asset> {
    let gltf = parse(bytes)?;
    let doc = &gltf.document;
    let root = path.parent().unwrap_or(Path::new("."));
    ensure!(
        doc.nodes().count() <= MAX_BONES
            && doc.images().count() <= 128
            && doc.materials().count() <= 256
            && doc.animations().count() <= 128,
        "glTF asset budget exceeded"
    );
    for extension in doc.extensions_required() {
        ensure!(
            matches!(
                extension,
                "KHR_materials_unlit" | "KHR_materials_emissive_strength" | "KHR_texture_transform"
            ),
            "required glTF extension is not supported: {extension}"
        );
    }
    let coord = options.coordinates.unwrap_or_default();
    let basis = coord.matrix()?;
    let buffers = read_buffers(&gltf, root)?;
    let mut textures = vec![];
    let mut decoded = 0;
    for image in doc.images() {
        let data = match image.source() {
            ::gltf::image::Source::View { view, .. } => view
                .offset()
                .checked_add(view.length())
                .and_then(|end| buffers.get(view.buffer().index())?.get(view.offset()..end))
                .with_context(|| {
                    format!(
                        "image {}: invalid image buffer view {}",
                        image.index(),
                        view.index()
                    )
                })?
                .to_vec(),
            ::gltf::image::Source::Uri { uri: value, .. } => uri(root, value)?,
        };
        super::push_texture(&mut textures, &mut decoded, &data)
            .with_context(|| format!("glTF image {}", image.index()))?;
    }
    // The gltf crate's readers compute accessor ranges unchecked (`count - 1`, `offset +
    // length`) and `unreachable!` on unexpected component types: validate every accessor
    // before any reader is built.
    check_accessors(doc, &buffers)?;
    let n = doc.nodes().count();
    ensure!(n > 0, "glTF has no nodes");
    let mut parents = vec![None; n];
    let mut bones = vec![];
    let mut names = BTreeMap::new();
    for node in doc.nodes() {
        for c in node.children() {
            ensure!(
                parents[c.index()].replace(node.index()).is_none(),
                "glTF node has multiple parents"
            );
        }
    }
    for node in doc.nodes() {
        let original = node.name().unwrap_or("").to_owned();
        let mut id = if original.is_empty() {
            format!("node/{}", node.index())
        } else {
            original.clone()
        };
        if names.contains_key(&id) {
            id = format!("{id}#{}", node.index())
        }
        ensure!(
            names.insert(id.clone(), node.index()).is_none(),
            "duplicate glTF stable node ID"
        );
        let m = Mat4::from_cols_array_2d(&node.transform().matrix());
        let rest = Trs::from_matrix(coord.transform(m)?)?;
        bones.push(Bone {
            id,
            aliases: vec![original],
            parent: parents[node.index()],
            rest,
            inverse_bind: Mat4::IDENTITY,
        });
    }
    let mut binds = BTreeMap::new();
    for skin in doc.skins() {
        let joints = skin.joints().collect::<Vec<_>>();
        let reader = skin.reader(|b| Some(buffers[b.index()].as_slice()));
        let matrices = reader
            .read_inverse_bind_matrices()
            .map(|r| r.map(|m| Mat4::from_cols_array_2d(&m)).collect::<Vec<_>>())
            .unwrap_or_else(|| vec![Mat4::IDENTITY; joints.len()]);
        ensure!(
            matrices.len() == joints.len(),
            "skin inverse bind count mismatch"
        );
        for (j, m) in joints.iter().zip(matrices) {
            let m = coord.transform(m)?;
            if let Some(previous) = binds.insert(j.index(), m) {
                ensure!(m.abs_diff_eq(previous,1e-4),"multiple skins require different inverse binds for the same joint; split the assets");
            }
            bones[j.index()].inverse_bind = m;
        }
    }
    let skeleton = Skeleton { bones }.compile()?;
    let mut vertices = vec![];
    let mut indices = vec![];
    let mut materials = vec![];
    let diagnostics = vec![];
    let mut morphs = morph::Builder::default();
    // Node index -> the asset morph targets of its mesh (weight channels target nodes).
    let mut morph_nodes: BTreeMap<usize, Vec<u16>> = BTreeMap::new();
    for node in doc.nodes() {
        if let Some(mesh) = node.mesh() {
            let joint_map = node
                .skin()
                .map(|s| s.joints().map(|j| j.index()).collect::<Vec<_>>());
            let node_id = skeleton.source.bones[node.index()].id.clone();
            let targets = mesh_targets(&node, &mesh, &node_id, &mut morphs)?;
            if !targets.is_empty() {
                morph_nodes.insert(node.index(), targets.clone());
            }
            for primitive in mesh.primitives() {
                ensure!(
                    primitive.mode() == ::gltf::mesh::Mode::Triangles,
                    "only triangle primitives are supported"
                );
                ensure!(
                    primitive.morph_targets().count() == targets.len(),
                    "every primitive of glTF mesh {} must have the same morph targets",
                    mesh.index()
                );
                ensure!(
                    primitive.get(&::gltf::Semantic::Joints(1)).is_none(),
                    "more than four skin influences must be reduced by the exporter"
                );
                let reader = primitive.reader(|b| Some(buffers[b.index()].as_slice()));
                let positions = reader
                    .read_positions()
                    .context("mesh has no POSITION")?
                    .collect::<Vec<_>>();
                ensure!(
                    vertices.len() + positions.len() <= MAX_VERTICES,
                    "vertex budget exceeded"
                );
                let normals = reader.read_normals().map(|v| v.collect::<Vec<_>>());
                let uv = reader
                    .read_tex_coords(0)
                    .map(|v| v.into_f32().collect::<Vec<_>>());
                let uv1 = reader
                    .read_tex_coords(1)
                    .map(|v| v.into_f32().collect::<Vec<_>>());
                let has_uv1 = uv1.is_some();
                let tangents = reader.read_tangents().map(|v| v.collect::<Vec<_>>());
                let js = reader
                    .read_joints(0)
                    .map(|v| v.into_u16().collect::<Vec<_>>());
                let ws = reader
                    .read_weights(0)
                    .map(|v| v.into_f32().collect::<Vec<_>>());
                if joint_map.is_some() {
                    ensure!(
                        js.as_ref().is_some_and(|x| x.len() == positions.len())
                            && ws.as_ref().is_some_and(|x| x.len() == positions.len()),
                        "skinned primitive requires JOINTS_0 and WEIGHTS_0"
                    );
                }
                ensure!(
                    normals.as_ref().is_none_or(|v| v.len() == positions.len())
                        && uv.as_ref().is_none_or(|v| v.len() == positions.len())
                        && uv1.as_ref().is_none_or(|v| v.len() == positions.len())
                        && tangents.as_ref().is_none_or(|v| v.len() == positions.len()),
                    "vertex attribute count mismatch"
                );
                let reflected = coord.reflected()?;
                let base = vertices.len() as u32;
                for (i, p) in positions.iter().enumerate() {
                    let mut joints = [node.index(), 0, 0, 0];
                    let mut weights = [1., 0., 0., 0.];
                    if let Some(map) = &joint_map {
                        let j = js.as_ref().unwrap()[i];
                        weights = ws.as_ref().unwrap()[i];
                        let sum: f32 = weights.iter().sum();
                        ensure!(
                            sum > 1e-6 && weights.iter().all(|w| w.is_finite() && *w >= 0.),
                            "invalid glTF weights"
                        );
                        for k in 0..4 {
                            weights[k] /= sum;
                            joints[k] = if weights[k] > 0. {
                                *map.get(j[k] as usize)
                                    .context("joint index out of skin range")?
                            } else {
                                0
                            };
                        }
                    }
                    let uv0 = uv.as_ref().map_or(Vec2::ZERO, |v| Vec2::from_array(v[i]));
                    let uv1_val = uv1.as_ref().map_or(uv0, |v| Vec2::from_array(v[i]));
                    let tangent = match &tangents {
                        Some(ts) => {
                            let t = ts[i];
                            let dir = basis
                                .transform_vector3(Vec3::new(t[0], t[1], t[2]))
                                .normalize_or(Vec3::X);
                            let handed = if t[3] < 0.0 { -1.0 } else { 1.0 };
                            let w = if reflected { -handed } else { handed };
                            [dir.x, dir.y, dir.z, w]
                        }
                        None => [1.0, 0.0, 0.0, 1.0],
                    };
                    vertices.push(Vertex {
                        position: coord.point(Vec3::from_array(*p))?,
                        normal: basis
                            .transform_vector3(
                                normals.as_ref().map_or(Vec3::Y, |v| Vec3::from_array(v[i])),
                            )
                            .normalize_or_zero(),
                        uv: uv0,
                        tangent,
                        uv1: uv1_val,
                        joints,
                        weights,
                        sdef: None,
                        dual_quaternion: false,
                    });
                }
                let start = indices.len() as u32;
                let mut local = reader
                    .read_indices()
                    .map(|v| v.into_u32().collect::<Vec<_>>())
                    .unwrap_or_else(|| (0..positions.len() as u32).collect());
                ensure!(
                    local.len().is_multiple_of(3)
                        && indices.len() + local.len() <= MAX_INDICES
                        && local.iter().all(|i| (*i as usize) < positions.len()),
                    "invalid mesh index buffer"
                );
                if reflected {
                    for t in local.as_chunks_mut::<3>().0 {
                        t.swap(1, 2)
                    }
                }
                if normals.is_none() {
                    generate_normals(
                        &mut vertices[base as usize..base as usize + positions.len()],
                        &local,
                    );
                }
                if tangents.is_none() {
                    generate_tangents(
                        &mut vertices[base as usize..base as usize + positions.len()],
                        &local,
                    );
                }
                indices.extend(local.into_iter().map(|i| i + base));
                for (j, (dp, dn, _)) in reader.read_morph_targets().enumerate() {
                    let dp = dp.map(|v| v.collect::<Vec<_>>());
                    let dn = dn.map(|v| v.collect::<Vec<_>>());
                    ensure!(
                        dp.as_ref().is_none_or(|v| v.len() == positions.len())
                            && dn.as_ref().is_none_or(|v| v.len() == positions.len()),
                        "morph target attribute count mismatch"
                    );
                    for i in 0..positions.len() {
                        let p = dp.as_ref().map_or(Vec3::ZERO, |v| Vec3::from_array(v[i]));
                        let n = dn.as_ref().map_or(Vec3::ZERO, |v| Vec3::from_array(v[i]));
                        morphs.push(
                            base + i as u32,
                            targets[j],
                            // `coord.point` without re-validating the basis per vertex.
                            basis.transform_vector3(p) * coord.meters_per_unit,
                            basis.transform_vector3(n),
                        )?;
                    }
                }
                let mat = primitive.material();
                let pbr = mat.pbr_metallic_roughness();
                let parse_info_uv =
                    |info: &::gltf::texture::Info<'_>, slot: &str| -> Result<UvTransform> {
                        let mut uv = UvTransform {
                            tex_coord: info.tex_coord(),
                            ..Default::default()
                        };
                        if let Some(x) = info.texture_transform() {
                            uv.offset = x.offset();
                            uv.scale = x.scale();
                            uv.rotation = x.rotation();
                            if let Some(tc) = x.tex_coord() {
                                uv.tex_coord = tc;
                            }
                        }
                        ensure!(
                            uv.tex_coord <= 1,
                            "{slot} requires TEXCOORD_0 or TEXCOORD_1 (got TEXCOORD_{})",
                            uv.tex_coord
                        );
                        ensure!(
                            uv.offset
                                .iter()
                                .chain(uv.scale.iter())
                                .all(|v| v.is_finite())
                                && uv.rotation.is_finite(),
                            "{slot} has non-finite KHR_texture_transform"
                        );
                        Ok(uv)
                    };
                let parse_ext_uv = |base_tc: u32,
                                    ext: Option<&serde_json::Value>,
                                    slot: &str|
                 -> Result<UvTransform> {
                    let mut uv = UvTransform {
                        tex_coord: base_tc,
                        ..Default::default()
                    };
                    if let Some(ext_val) = ext {
                        let obj = ext_val.as_object().with_context(|| {
                            format!("{slot} KHR_texture_transform must be a JSON object")
                        })?;
                        if let Some(raw_off) = obj.get("offset") {
                            let arr = raw_off.as_array().with_context(|| {
                                format!("{slot} KHR_texture_transform.offset must be an array")
                            })?;
                            ensure!(
                                arr.len() == 2,
                                "{slot} KHR_texture_transform.offset must have 2 elements"
                            );
                            uv.offset = [
                                arr[0].as_f64().with_context(|| {
                                    format!(
                                        "{slot} KHR_texture_transform.offset[0] must be a number"
                                    )
                                })? as f32,
                                arr[1].as_f64().with_context(|| {
                                    format!(
                                        "{slot} KHR_texture_transform.offset[1] must be a number"
                                    )
                                })? as f32,
                            ];
                        }
                        if let Some(raw_scale) = obj.get("scale") {
                            let arr = raw_scale.as_array().with_context(|| {
                                format!("{slot} KHR_texture_transform.scale must be an array")
                            })?;
                            ensure!(
                                arr.len() == 2,
                                "{slot} KHR_texture_transform.scale must have 2 elements"
                            );
                            uv.scale = [
                                arr[0].as_f64().with_context(|| {
                                    format!(
                                        "{slot} KHR_texture_transform.scale[0] must be a number"
                                    )
                                })? as f32,
                                arr[1].as_f64().with_context(|| {
                                    format!(
                                        "{slot} KHR_texture_transform.scale[1] must be a number"
                                    )
                                })? as f32,
                            ];
                        }
                        if let Some(raw_rot) = obj.get("rotation") {
                            let rot = raw_rot.as_f64().with_context(|| {
                                format!("{slot} KHR_texture_transform.rotation must be a number")
                            })?;
                            uv.rotation = rot as f32;
                        }
                        if let Some(raw_tc) = obj.get("texCoord") {
                            let tc = raw_tc.as_u64().with_context(|| {
                                format!(
                                    "{slot} KHR_texture_transform.texCoord must be a non-negative integer"
                                )
                            })?;
                            ensure!(
                                tc <= 1,
                                "{slot} requires TEXCOORD_0 or TEXCOORD_1 (got TEXCOORD_{tc})"
                            );
                            uv.tex_coord = tc as u32;
                        }
                    }
                    ensure!(
                        uv.tex_coord <= 1,
                        "{slot} requires TEXCOORD_0 or TEXCOORD_1 (got TEXCOORD_{})",
                        uv.tex_coord
                    );
                    ensure!(
                        uv.offset
                            .iter()
                            .chain(uv.scale.iter())
                            .all(|v| v.is_finite())
                            && uv.rotation.is_finite(),
                        "{slot} has non-finite KHR_texture_transform"
                    );
                    Ok(uv)
                };
                let base_tex = pbr.base_color_texture();
                let (texture, uv_transform) = match &base_tex {
                    Some(t) => (
                        Some(t.texture().source().index()),
                        parse_info_uv(t, "base color")?,
                    ),
                    None => (None, UvTransform::default()),
                };
                let normal_tex = mat.normal_texture();
                let (normal_texture, uv_normal) = match &normal_tex {
                    Some(t) => (
                        Some(t.texture().source().index()),
                        parse_ext_uv(
                            t.tex_coord(),
                            t.extension_value("KHR_texture_transform"),
                            "normal texture",
                        )?,
                    ),
                    None => (None, UvTransform::default()),
                };
                let normal_scale = normal_tex
                    .as_ref()
                    .map_or(1.0, |t| t.scale())
                    .clamp(0.0, 4.0);
                let mr_tex = pbr.metallic_roughness_texture();
                let (metallic_roughness_texture, uv_mr) = match &mr_tex {
                    Some(t) => (
                        Some(t.texture().source().index()),
                        parse_info_uv(t, "metallicRoughness texture")?,
                    ),
                    None => (None, UvTransform::default()),
                };
                let occ_tex = mat.occlusion_texture();
                let (occlusion_texture, uv_ao) = match &occ_tex {
                    Some(t) => (
                        Some(t.texture().source().index()),
                        parse_ext_uv(
                            t.tex_coord(),
                            t.extension_value("KHR_texture_transform"),
                            "occlusion texture",
                        )?,
                    ),
                    None => (None, UvTransform::default()),
                };
                let occlusion_strength = occ_tex
                    .as_ref()
                    .map_or(1.0, |t| t.strength())
                    .clamp(0.0, 1.0);
                let em_tex = mat.emissive_texture();
                let (emissive_texture, uv_emissive) = match &em_tex {
                    Some(t) => (
                        Some(t.texture().source().index()),
                        parse_info_uv(t, "emissive texture")?,
                    ),
                    None => (None, UvTransform::default()),
                };
                let emissive_factor = mat.emissive_factor();
                let emissive_strength = mat.emissive_strength().unwrap_or(1.0).clamp(0.0, 100.0);
                let unlit = mat.unlit();
                let raw_metallic = pbr.metallic_factor().clamp(0.0, 1.0);
                let raw_roughness = pbr.roughness_factor().clamp(0.0, 1.0);
                // Bare glTFs omitting pbrMetallicRoughness default to (metallic=1, roughness=1);
                // treat that un-authored default with no PBR textures as matte legacy so old
                // fixtures do not unexpectedly turn metallic.
                let has_pbr_factors = metallic_roughness_texture.is_some()
                    || normal_texture.is_some()
                    || occlusion_texture.is_some()
                    || raw_metallic < 0.999
                    || raw_roughness < 0.999;
                let (metallic_factor, roughness_factor) = if has_pbr_factors {
                    (raw_metallic, raw_roughness)
                } else {
                    (0.0, 1.0)
                };
                let alpha = match mat.alpha_mode() {
                    ::gltf::material::AlphaMode::Opaque => AlphaMode::Opaque,
                    ::gltf::material::AlphaMode::Mask => {
                        AlphaMode::Mask(mat.alpha_cutoff().unwrap_or(0.5))
                    }
                    ::gltf::material::AlphaMode::Blend => AlphaMode::Blend,
                };
                materials.push(Material {
                    id: format!("{}/{}/{}", node.index(), mesh.index(), primitive.index()),
                    name: mat.name().map(str::to_owned),
                    first_index: start,
                    index_count: indices.len() as u32 - start,
                    color: pbr.base_color_factor(),
                    texture,
                    double_sided: mat.double_sided(),
                    alpha,
                    groups: part_groups(&[mesh.name(), mat.name(), node.name()]),
                    pbr: PbrMaterial {
                        metallic_factor,
                        roughness_factor,
                        has_pbr_factors,
                        normal_texture,
                        normal_scale,
                        metallic_roughness_texture,
                        occlusion_texture,
                        occlusion_strength,
                        emissive_texture,
                        emissive_factor,
                        emissive_strength,
                        unlit,
                        uv_transform,
                        uv_normal,
                        uv_mr,
                        uv_ao,
                        uv_emissive,
                        has_uv1,
                    },
                });
            }
        }
    }
    let morphs = morphs.finish(vertices.len())?;
    let mut clips = vec![];
    // Channels may share accessors and a weights channel copies its times per target, so the
    // keys are budgeted from accessor counts before anything is collected: per clip the same
    // 2,000,000 values `Clip::compile_for` allows (times per track never exceed its values in
    // a valid clip), per asset [`MAX_ANIMATION_KEYS`].
    let mut asset_keys = 0usize;
    for animation in doc.animations() {
        let (mut values, mut times) = (0usize, 0usize);
        for channel in animation.channels() {
            let sampler = channel.sampler();
            let tracks = match channel.target().property() {
                ::gltf::animation::Property::MorphTargetWeights => morph_nodes
                    .get(&channel.target().node().index())
                    .map_or(1, Vec::len),
                _ => 1,
            };
            values = values.saturating_add(sampler.output().count());
            times = times.saturating_add(sampler.input().count().saturating_mul(tracks));
        }
        asset_keys = asset_keys.saturating_add(values).saturating_add(times);
        ensure!(
            values <= 2_000_000 && times <= 2_000_000,
            "glTF animation {}: key budget exceeded ({values} values, {times} times; limit 2000000 each)",
            animation.index()
        );
        ensure!(
            asset_keys <= MAX_ANIMATION_KEYS,
            "glTF animations exceed the asset key budget of {MAX_ANIMATION_KEYS}"
        );
    }
    for animation in doc.animations() {
        let mut tracks = vec![];
        let mut morph_tracks = vec![];
        let mut duration = 0.0_f32;
        for channel in animation.channels() {
            let sampler = channel.sampler();
            let reader = channel.reader(|b| Some(buffers[b.index()].as_slice()));
            let times = reader
                .read_inputs()
                .context("animation input missing")?
                .collect::<Vec<_>>();
            ensure!(times.len() <= 1_000_000, "animation key budget exceeded");
            if let Some(t) = times.last() {
                duration = duration.max(*t)
            }
            let interpolation = match sampler.interpolation() {
                ::gltf::animation::Interpolation::Step => clip::Interpolation::Step,
                ::gltf::animation::Interpolation::Linear => clip::Interpolation::Linear,
                ::gltf::animation::Interpolation::CubicSpline => clip::Interpolation::CubicSpline,
            };
            let outputs = reader.read_outputs().context("animation output missing")?;
            if let ReadOutputs::MorphTargetWeights(weights) = outputs {
                let node = channel.target().node().index();
                let targets = morph_nodes.get(&node).with_context(|| {
                    format!("weights channel targets node {node}, whose mesh has no morph targets")
                })?;
                let values = weights.into_f32().collect::<Vec<_>>();
                let n = targets.len();
                let factor = if interpolation == clip::Interpolation::CubicSpline {
                    3
                } else {
                    1
                };
                ensure!(
                    values.len() == times.len() * n * factor,
                    "morph weight output count mismatch"
                );
                // glTF interleaves the targets per key (cubic: in-tangents, values,
                // out-tangents, each n wide); a track holds one target's keys.
                for (j, &target) in targets.iter().enumerate() {
                    let mut track = Vec::with_capacity(times.len() * factor);
                    for k in 0..times.len() {
                        for part in 0..factor {
                            track.push(values[(k * factor + part) * n + j]);
                        }
                    }
                    morph_tracks.push(clip::MorphTrack {
                        target: morphs.targets[target as usize].id.clone(),
                        interpolation,
                        times: times.clone(),
                        values: track,
                    });
                }
                continue;
            }
            let (property, values) = match outputs {
                ReadOutputs::Translations(v) => (
                    clip::Property::Translation,
                    v.map(|v| coord.point(Vec3::from_array(v)).map(|v| v.extend(0.)))
                        .collect::<Result<Vec<_>>>()?,
                ),
                ReadOutputs::Scales(v) => (
                    clip::Property::Scale,
                    v.map(|v| {
                        coordinates::scale_in_basis(basis, Vec3::from_array(v))
                            .map(|scale| scale.extend(0.))
                    })
                    .collect::<Result<Vec<_>>>()?,
                ),
                ReadOutputs::Rotations(v) => (
                    clip::Property::Rotation,
                    v.into_f32()
                        .map(|q| {
                            let xyz = basis.transform_vector3(Vec3::new(q[0], q[1], q[2]))
                                * basis.determinant().signum();
                            xyz.extend(q[3])
                        })
                        .collect(),
                ),
                ReadOutputs::MorphTargetWeights(_) => unreachable!("handled above"),
            };
            tracks.push(clip::Track {
                bone: skeleton.source.bones[channel.target().node().index()]
                    .id
                    .clone(),
                property,
                interpolation,
                times,
                values,
            });
        }
        clips.push(clip::Clip {
            id: animation
                .name()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("animation/{}", animation.index())),
            duration,
            tracks,
            morphs: morph_tracks,
        });
    }
    let has_skin = doc.skins().next().is_some();
    Ok(Asset {
        key: String::new(),
        skeleton,
        vertices,
        indices,
        materials,
        textures,
        clips,
        diagnostics,
        humanoid: None,
        morphs,
        has_skin,
    })
}

/// Smooth normals, larger triangles counting for more, for a primitive without `NORMAL`.
pub fn generate_normals(vertices: &mut [Vertex], indices: &[u32]) {
    let mut generated = vec![Vec3::ZERO; vertices.len()];
    for t in indices.as_chunks::<3>().0 {
        let p = |i: u32| vertices[i as usize].position;
        let normal = (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0]));
        for &i in t {
            generated[i as usize] += normal;
        }
    }
    for (v, n) in vertices.iter_mut().zip(generated) {
        v.normal = n.try_normalize().unwrap_or(Vec3::Y);
    }
}

/// Generates area-weighted smooth vertex tangents with Gram-Schmidt orthogonalization and
/// bitangent handedness (`w = ±1`) when a glTF primitive does not author `TANGENT`.
pub fn generate_tangents(verts: &mut [Vertex], indices: &[u32]) {
    let mut tan1 = vec![Vec3::ZERO; verts.len()];
    let mut tan2 = vec![Vec3::ZERO; verts.len()];
    for tri in indices.as_chunks::<3>().0 {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        let p0 = verts[i0].position;
        let p1 = verts[i1].position;
        let p2 = verts[i2].position;
        let uv0 = verts[i0].uv;
        let uv1 = verts[i1].uv;
        let uv2 = verts[i2].uv;
        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let du1 = uv1.x - uv0.x;
        let dv1 = uv1.y - uv0.y;
        let du2 = uv2.x - uv0.x;
        let dv2 = uv2.y - uv0.y;
        let det = du1 * dv2 - du2 * dv1;
        if det.abs() > 1e-8 {
            let inv = 1.0 / det;
            let sdir = (e1 * dv2 - e2 * dv1) * inv;
            let tdir = (e2 * du1 - e1 * du2) * inv;
            if sdir.is_finite() && tdir.is_finite() {
                for &idx in &[i0, i1, i2] {
                    tan1[idx] += sdir;
                    tan2[idx] += tdir;
                }
            }
        }
    }
    for (i, v) in verts.iter_mut().enumerate() {
        let n = v.normal.try_normalize().unwrap_or(Vec3::Y);
        let t = tan1[i];
        let ortho = (t - n * n.dot(t)).try_normalize().unwrap_or_else(|| {
            let helper = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
            n.cross(helper).normalize_or(Vec3::X)
        });
        let w = if n.cross(ortho).dot(tan2[i]) < 0.0 {
            -1.0
        } else {
            1.0
        };
        v.tangent = [ortho.x, ortho.y, ortho.z, w];
    }
}

/// Registers the morph targets of `mesh` as instanced by `node` (names from the
/// `extras.targetNames` convention, else the index; default weights from the node, else the
/// mesh) and returns their asset indices. A name an earlier node already took is prefixed with
/// this node's bone ID.
fn mesh_targets(
    node: &::gltf::Node,
    mesh: &::gltf::Mesh,
    node_id: &str,
    morphs: &mut morph::Builder,
) -> Result<Vec<u16>> {
    let count = mesh
        .primitives()
        .next()
        .map_or(0, |p| p.morph_targets().count());
    if count == 0 {
        return Ok(vec![]);
    }
    let at = mesh
        .name()
        .map_or_else(|| format!("mesh/{}", mesh.index()), str::to_owned);
    if count > morph::MAX_TARGETS_PER_MESH {
        return Err(morph::MorphBudget {
            what: "targets_per_mesh",
            limit: morph::MAX_TARGETS_PER_MESH,
            requested: count,
            at,
        }
        .into());
    }
    let names: Vec<String> = mesh
        .extras()
        .as_ref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw.get()).ok())
        .and_then(|v| {
            v["targetNames"].as_array().map(|a| {
                a.iter()
                    .map(|n| n.as_str().unwrap_or_default().to_owned())
                    .collect()
            })
        })
        .unwrap_or_default();
    let defaults = node.weights().or(mesh.weights()).unwrap_or(&[]);
    let mut out = Vec::with_capacity(count);
    for j in 0..count {
        let name = names
            .get(j)
            .filter(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| j.to_string());
        let id = if morphs.has(&name) {
            format!("{node_id}/{name}")
        } else {
            name
        };
        let default = defaults.get(j).copied().unwrap_or(0.0);
        out.push(morphs.add_target(id, default, &at)?);
    }
    Ok(out)
}

/// Animation keys (values and times, over all clips) one asset may hold.
pub const MAX_ANIMATION_KEYS: usize = 16_000_000;

/// Largest dense size of one accessor the importer reads (the total buffer budget).
const MAX_ACCESSOR_BYTES: usize = 268_435_456;

/// Checks, with checked arithmetic, everything the gltf crate's accessor readers assume:
/// buffer views inside their buffers, every accessor (and its sparse indices and values)
/// non-empty and inside its view with a stride of at least one element, and the dimensions
/// and component types the readers this importer uses accept. The dense-size budget applies
/// to the accessors the importer reads (a sparse accessor expands to `count` elements); an
/// accessor nothing reads is never expanded.
fn check_accessors(doc: &::gltf::Document, buffers: &[Vec<u8>]) -> Result<()> {
    for view in doc.views() {
        let len = buffers.get(view.buffer().index()).map_or(0, Vec::len);
        ensure!(
            view.offset()
                .checked_add(view.length())
                .is_some_and(|end| end <= len),
            "glTF buffer view {} lies outside buffer {}",
            view.index(),
            view.buffer().index()
        );
    }
    for a in doc.accessors() {
        let i = a.index();
        let elem = a.size();
        ensure!(a.count() > 0, "glTF accessor {i}: count must be at least 1");
        if let Some(view) = a.view() {
            span(i, "", a.offset(), a.count(), elem, &view)?;
        }
        if let Some(sparse) = a.sparse() {
            let n = sparse.count();
            ensure!(
                n > 0 && n <= a.count(),
                "glTF accessor {i}: sparse count must be in 1..={}",
                a.count()
            );
            let indices = sparse.indices();
            span(
                i,
                "sparse indices ",
                indices.offset(),
                n,
                indices.index_type().size(),
                &indices.view(),
            )?;
            let values = sparse.values();
            span(
                i,
                "sparse values ",
                values.offset(),
                n,
                elem,
                &values.view(),
            )?;
        }
    }
    use ::gltf::accessor::{DataType as T, Dimensions as D};
    use ::gltf::Semantic as S;
    const FLOAT: &[T] = &[T::F32];
    const NORMALIZED: &[T] = &[T::I8, T::U8, T::I16, T::U16, T::F32];
    let expect = |a: ::gltf::Accessor, what: &str, dims: D, types: &[T]| -> Result<()> {
        ensure!(
            a.count()
                .checked_mul(a.size())
                .is_some_and(|n| n <= MAX_ACCESSOR_BYTES),
            "glTF accessor {}: exceeds 256 MiB",
            a.index()
        );
        ensure!(
            a.dimensions() == dims && types.contains(&a.data_type()),
            "glTF accessor {} ({what}) must be {dims:?} of {types:?}, found {:?} of {:?}",
            a.index(),
            a.dimensions(),
            a.data_type()
        );
        Ok(())
    };
    for mesh in doc.meshes() {
        for p in mesh.primitives() {
            for (semantic, a) in p.attributes() {
                match semantic {
                    S::Positions | S::Normals => expect(a, "POSITION/NORMAL", D::Vec3, FLOAT)?,
                    S::Tangents => expect(a, "TANGENT", D::Vec4, FLOAT)?,
                    S::TexCoords(0) => expect(a, "TEXCOORD_0", D::Vec2, &[T::U8, T::U16, T::F32])?,
                    S::TexCoords(1) => expect(a, "TEXCOORD_1", D::Vec2, &[T::U8, T::U16, T::F32])?,
                    S::Joints(0) => expect(a, "JOINTS_0", D::Vec4, &[T::U8, T::U16])?,
                    S::Weights(0) => expect(a, "WEIGHTS_0", D::Vec4, &[T::U8, T::U16, T::F32])?,
                    _ => {}
                }
            }
            if let Some(a) = p.indices() {
                expect(a, "indices", D::Scalar, &[T::U8, T::U16, T::U32])?;
            }
            for target in p.morph_targets() {
                for a in [target.positions(), target.normals(), target.tangents()]
                    .into_iter()
                    .flatten()
                {
                    expect(a, "morph target", D::Vec3, FLOAT)?;
                }
            }
        }
    }
    for skin in doc.skins() {
        if let Some(a) = skin.inverse_bind_matrices() {
            expect(a, "inverseBindMatrices", D::Mat4, FLOAT)?;
        }
    }
    for animation in doc.animations() {
        for channel in animation.channels() {
            let sampler = channel.sampler();
            expect(sampler.input(), "animation input", D::Scalar, FLOAT)?;
            let output = sampler.output();
            use ::gltf::animation::Property as P;
            match channel.target().property() {
                P::Translation | P::Scale => expect(output, "animation output", D::Vec3, FLOAT)?,
                P::Rotation => expect(output, "animation output", D::Vec4, NORMALIZED)?,
                P::MorphTargetWeights => expect(output, "animation output", D::Scalar, NORMALIZED)?,
            }
        }
    }
    Ok(())
}

/// `count` elements of `elem` bytes from `offset` (strided by the view) end inside `view`.
fn span(
    accessor: usize,
    what: &str,
    offset: usize,
    count: usize,
    elem: usize,
    view: &::gltf::buffer::View,
) -> Result<()> {
    let stride = view.stride().unwrap_or(elem);
    ensure!(
        elem > 0 && stride >= elem,
        "glTF accessor {accessor}: {what}byteStride {stride} is smaller than its {elem}-byte element"
    );
    let end = count
        .checked_sub(1)
        .and_then(|n| n.checked_mul(stride))
        .and_then(|n| n.checked_add(offset))
        .and_then(|n| n.checked_add(elem));
    ensure!(
        end.is_some_and(|end| end <= view.length()),
        "glTF accessor {accessor}: {what}range exceeds buffer view {}",
        view.index()
    );
    Ok(())
}

/// The non-empty, distinct names that also select a primitive.
fn part_groups(names: &[Option<&str>]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for n in names.iter().flatten() {
        if !n.is_empty() && !out.iter().any(|g| g == n) {
            out.push((*n).to_owned());
        }
    }
    out
}
