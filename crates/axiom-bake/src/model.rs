//! Gives models without a second set of texture coordinates one, and writes it into a copy of
//! their file. Data is only added to it: vertices keep their number, and one that lies on the
//! border between two flat pieces is repeated at the end.
use crate::{scene::shown, unwrap::unwrap};
use anyhow::{bail, ensure, Context, Result};
use axiom_animation::{import::gltf, Vertex};
use axiom_runtime::{
    presentation::MeshFrame,
    static_mesh::{MeshLibrary, MeshSource, StaticMesh, COMPONENT, LIBRARY},
    WorldRuntime,
};
use base64::Engine;
use glam::{Mat3, Vec2, Vec3};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
};

const FLOAT: u64 = 5126;
const U32: u64 = 5125;

/// TEXCOORD_1 of each triangle of a mesh, in the order of its indices.
pub type Layout = Vec<[Vec2; 3]>;

/// A model file with new coordinates.
pub struct Model {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

/// Layouts by entity for those of `meshes` whose models have none, and their files.
pub fn layouts(
    runtime: &WorldRuntime,
    meshes: &[&MeshFrame],
    texels_per_meter: f32,
) -> Result<(BTreeMap<String, Layout>, Vec<Model>)> {
    let state = runtime.state();
    let library: MeshLibrary = match state.compiled.source.resources.get(LIBRARY) {
        Some(v) => serde_json::from_value(v.clone())?,
        None => MeshLibrary::default(),
    };
    let mut files: BTreeMap<PathBuf, Vec<(&MeshFrame, MeshSource)>> = BTreeMap::new();
    for mesh in meshes {
        let entity = &state.compiled.entities[state.compiled.indices[&mesh.id]];
        // The others are made by the engine, with one.
        let Some(component) = entity.components.get(COMPONENT) else {
            continue;
        };
        let named: StaticMesh = serde_json::from_value(component.clone())?;
        let source = (library.meshes.get(&named.mesh))
            .with_context(|| format!("unknown mesh '{}'", named.mesh))?;
        let of_file = files.entry(source.path.clone()).or_default();
        of_file.push((mesh, source.clone()));
    }
    let (mut layouts, mut models) = (BTreeMap::new(), vec![]);
    for (path, users) in files {
        let has = |(mesh, _): &(&MeshFrame, _)| shown(mesh).all(|(_, m)| m.pbr.has_uv1);
        if users.iter().all(has) {
            continue;
        }
        let (uv, bytes) = file(&path, &users, texels_per_meter)
            .with_context(|| format!("TEXCOORD_1 for {}", path.display()))?;
        for (mesh, source) in &users {
            layouts.insert(mesh.id.clone(), order(&uv, reflected(source)?));
        }
        models.push(Model { path, bytes });
    }
    Ok((layouts, models))
}

/// The importer turns the triangles of a file round when its basis is mirrored.
fn reflected(source: &MeshSource) -> Result<bool> {
    source.options.coordinates.unwrap_or_default().reflected()
}

fn order(uv: &[[Vec2; 3]], reflected: bool) -> Layout {
    let turn = |[a, b, c]: [Vec2; 3]| if reflected { [a, c, b] } else { [a, b, c] };
    uv.iter().copied().map(turn).collect()
}

/// From the units of the file to meters in the world, without the place.
fn stretch(mesh: &MeshFrame, source: &MeshSource) -> Mat3 {
    let unit = source
        .options
        .coordinates
        .unwrap_or_default()
        .meters_per_unit;
    Mat3::from_mat4(mesh.model) * unit
}

/// One layout for all that show a file, laid out as the smallest of them stands in the world.
fn file(
    path: &Path,
    users: &[(&MeshFrame, MeshSource)],
    texels_per_meter: f32,
) -> Result<(Layout, Vec<u8>)> {
    let size = |(m, s): &(&MeshFrame, MeshSource)| stretch(m, s).determinant().abs();
    let (mesh, source) = (users.iter())
        .min_by(|a, b| size(a).total_cmp(&size(b)))
        .context("nobody shows it")?;
    let back = stretch(mesh, source).inverse();
    ensure!(
        back.is_finite(),
        "{}: it is flat: its scale has a 0",
        mesh.id
    );
    // The coarsest texel, as large as it is on the smallest.
    let mut texel = 1.0 / texels_per_meter;
    for (other, source) in users {
        let larger = stretch(other, source) * back;
        let least = (larger.to_cols_array_2d().iter())
            .map(|c| Vec3::from_array(*c).length())
            .fold(f32::INFINITY, f32::min);
        texel = texel.max(1.0 / (texels_per_meter * least.max(1.0e-3)));
    }
    let model = Mat3::from_mat4(mesh.model);
    let positions: Vec<Vec3> = mesh.vertices.iter().map(|v| model * v.position).collect();
    let triangles = mesh.asset.indices.as_chunks::<3>().0;
    let uv = order(
        &unwrap(&positions, triangles, texel)?.uv,
        reflected(source)?,
    );
    let bytes = axiom_animation::import::read_asset(path)?;
    let bytes = with_uv1(path, &bytes, &uv)?;
    Ok((uv, bytes))
}

/// The file `bytes` with `uv`, for each triangle in the order of nodes, primitives and indices.
pub fn with_uv1(path: &Path, bytes: &[u8], uv: &[[Vec2; 3]]) -> Result<Vec<u8>> {
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    ensure!(
        extension.eq_ignore_ascii_case("glb") || extension.eq_ignore_ascii_case("gltf"),
        "only glTF files can get one"
    );
    let buffers = gltf::buffers(path, bytes)?;
    let mut file = File::parse(bytes, buffers)?;
    let meshes = file.doc["meshes"].clone();
    let count = file.doc["nodes"].as_array().map_or(0, Vec::len);
    let mut taken = BTreeSet::new();
    let mut left = uv;
    for node in 0..count {
        let Some(index) = file.doc["nodes"][node]["mesh"].as_u64() else {
            continue;
        };
        let mut mesh = meshes[index as usize].clone();
        let primitives = mesh["primitives"].as_array_mut().context("primitives")?;
        for primitive in primitives {
            left = file.primitive(primitive, left)?;
        }
        // Each place of a mesh gets its own light.
        if taken.insert(index) {
            file.doc["meshes"][index as usize] = mesh;
        } else {
            file.doc["nodes"][node]["mesh"] = json!(file.push("meshes", mesh)?);
        }
    }
    ensure!(left.is_empty(), "it has other triangles than its mesh");
    file.bytes()
}

/// A glTF document and the data added to it.
struct File {
    doc: Value,
    buffers: Vec<Vec<u8>>,
    /// Data is appended to `buffers[into]`.
    into: usize,
    glb: bool,
    /// Chunks of a .glb after its document and data, as they are.
    rest: Vec<u8>,
}

/// One kind of vertex data, close together.
struct Elements {
    data: Vec<u8>,
    size: usize,
    /// The accessor without where its data is.
    about: Map<String, Value>,
}

fn u32_at(bytes: &[u8], at: usize) -> Result<usize> {
    let four = bytes.get(at..).and_then(|b| b.first_chunk::<4>());
    Ok(u32::from_le_bytes(*four.context("the file ends early")?) as usize)
}

fn number(v: &Value) -> usize {
    v.as_u64().unwrap_or(0) as usize
}

fn component_size(kind: u64) -> Result<usize> {
    Ok(match kind {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        U32 | FLOAT => 4,
        _ => bail!("component type {kind}"),
    })
}

impl File {
    fn parse(bytes: &[u8], buffers: Vec<Vec<u8>>) -> Result<Self> {
        let glb = bytes.starts_with(b"glTF");
        let (mut text, mut rest) = (bytes, &[][..]);
        if glb {
            let end = u32_at(bytes, 8)?;
            let json = 20 + u32_at(bytes, 12)?;
            text = bytes.get(20..json).context("the file ends early")?;
            let mut at = json;
            if bytes.get(json + 4..json + 8) == Some(b"BIN\0") && json < end {
                at = json + 8 + u32_at(bytes, json)?;
            }
            rest = bytes.get(at..end).unwrap_or_default();
        }
        let mut file = Self {
            doc: serde_json::from_slice(text)?,
            buffers,
            into: 0,
            glb,
            rest: rest.to_vec(),
        };
        let own = file.doc["buffers"].get(0);
        if !glb || own.is_none_or(|b| b.get("uri").is_some()) {
            file.buffers.push(vec![]);
            file.into = file.push("buffers", json!({}))?;
        }
        Ok(file)
    }

    /// Adds to one of the lists of the document.
    fn push(&mut self, list: &str, value: Value) -> Result<usize> {
        let doc = self.doc.as_object_mut().context("not a glTF document")?;
        let list = doc.entry(list).or_insert_with(|| json!([]));
        let list = list.as_array_mut().context("not a glTF document")?;
        list.push(value);
        Ok(list.len() - 1)
    }

    fn view(&self, about: &Value, extra: usize) -> Result<(&[u8], usize)> {
        let view = &self.doc["bufferViews"][number(&about["bufferView"])];
        let from = number(&view["byteOffset"]) + number(&about["byteOffset"]);
        let data = self.buffers.get(number(&view["buffer"]));
        let data = data.and_then(|d| d.get(from..)).context("no such data")?;
        let stride = view["byteStride"].as_u64().map_or(extra, |s| s as usize);
        Ok((data, stride))
    }

    fn elements(&self, accessor: &Value) -> Result<Elements> {
        let accessor = &self.doc["accessors"][number(accessor)];
        let parts = match accessor["type"].as_str() {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") => 4,
            other => bail!("vertex data of type {other:?}"),
        };
        let size = parts * component_size(accessor["componentType"].as_u64().unwrap_or(0))?;
        let count = number(&accessor["count"]);
        let mut data = vec![0; count * size];
        if accessor.get("bufferView").is_some() {
            let (from, stride) = self.view(accessor, size)?;
            for (i, to) in data.chunks_exact_mut(size).enumerate() {
                let from = from.get(i * stride..i * stride + size);
                to.copy_from_slice(from.context("no such data")?);
            }
        }
        if let Some(sparse) = accessor.get("sparse") {
            let width = component_size(sparse["indices"]["componentType"].as_u64().unwrap_or(0))?;
            let (indices, step) = self.view(&sparse["indices"], width)?;
            let (values, stride) = self.view(&sparse["values"], size)?;
            for i in 0..number(&sparse["count"]) {
                let index = indices.get(i * step..i * step + width);
                let mut four = [0; 4];
                four[..width].copy_from_slice(index.context("no such data")?);
                let at = u32::from_le_bytes(four) as usize * size;
                let to = data.get_mut(at..at + size);
                let from = values.get(i * stride..i * stride + size);
                to.zip(from)
                    .map(|(to, from)| to.copy_from_slice(from))
                    .context("no such data")?;
            }
        }
        let mut about = accessor.as_object().context("accessor")?.clone();
        for place in ["bufferView", "byteOffset", "sparse"] {
            about.remove(place);
        }
        Ok(Elements { data, size, about })
    }

    /// Adds vertex data or indices (`target`: ARRAY_BUFFER or ELEMENT_ARRAY_BUFFER).
    fn add(&mut self, elements: &Elements, target: u32) -> Result<usize> {
        let buffer = &mut self.buffers[self.into];
        buffer.resize(buffer.len().next_multiple_of(4), 0);
        let offset = buffer.len();
        // Vertex data starts at multiples of 4.
        let stride = elements.size.next_multiple_of(4);
        for element in elements.data.chunks_exact(elements.size) {
            buffer.extend(element);
            buffer.resize(buffer.len() + stride - elements.size, 0);
        }
        let length = buffer.len() - offset;
        let mut view = json!({"buffer": self.into, "byteOffset": offset, "byteLength": length, "target": target});
        if stride != elements.size {
            view["byteStride"] = json!(stride);
        }
        let mut about = elements.about.clone();
        about.insert("bufferView".into(), json!(self.push("bufferViews", view)?));
        about.insert("count".into(), json!(elements.data.len() / elements.size));
        self.push("accessors", Value::Object(about))
    }

    /// Gives a primitive its part of `uv` and returns the rest.
    fn primitive<'a>(
        &mut self,
        primitive: &mut Value,
        uv: &'a [[Vec2; 3]],
    ) -> Result<&'a [[Vec2; 3]]> {
        ensure!(
            primitive["attributes"].get("TEXCOORD_1").is_none(),
            "a part of the model has a TEXCOORD_1 and another has none: give it to all in the model"
        );
        let material = primitive["material"].as_u64();
        let material = material.map(|m| &self.doc["materials"][m as usize]);
        ensure!(
            !material.is_some_and(reads_uv1),
            "a texture of the model uses TEXCOORD_1, which is missing: add it in the model"
        );
        let vertices =
            number(&self.doc["accessors"][number(&primitive["attributes"]["POSITION"])]["count"]);
        let mut indices: Vec<u32> = match primitive.get("indices") {
            None => (0..vertices as u32).collect(),
            Some(accessor) => {
                let e = self.elements(accessor)?;
                let wide = |b: &[u8]| b.iter().rev().fold(0, |n, &b| n << 8 | u32::from(b));
                e.data.chunks_exact(e.size).map(wide).collect()
            }
        };
        let (own, rest) = uv
            .split_at_checked(indices.len() / 3)
            .context("it has other triangles than its mesh")?;

        // The first place of each vertex stays; for others it is repeated.
        let mut places: Vec<Option<Vec2>> = vec![None; vertices];
        let mut repeated: HashMap<(u32, [u32; 2]), u32> = HashMap::new();
        let mut again: Vec<u32> = vec![];
        let before = indices.clone();
        for (index, &place) in indices.iter_mut().zip(own.iter().flatten()) {
            let known = places.get_mut(*index as usize).context("no such vertex")?;
            if *known.get_or_insert(place) == place {
                continue;
            }
            let key = (*index, place.to_array().map(f32::to_bits));
            *index = *repeated.entry(key).or_insert_with(|| {
                again.push(key.0);
                (vertices + again.len() - 1) as u32
            });
            if *index as usize == places.len() {
                places.push(Some(place));
            }
        }
        if !again.is_empty() {
            self.repeat(primitive, &before, &again)?;
            let about = json!({"componentType": U32, "type": "SCALAR"});
            let indices = Elements {
                data: indices.iter().flat_map(|i| i.to_le_bytes()).collect(),
                size: 4,
                about: about.as_object().cloned().unwrap_or_default(),
            };
            primitive["indices"] = json!(self.add(&indices, 34963)?);
        }
        let places: Vec<f32> = (places.iter())
            .flat_map(|p| p.unwrap_or_default().to_array())
            .collect();
        primitive["attributes"]["TEXCOORD_1"] = json!(self.floats(&places, 2)?);
        Ok(rest)
    }

    /// Adds the vertices `again` to all data of a primitive.
    fn repeat(&mut self, primitive: &mut Value, indices: &[u32], again: &[u32]) -> Result<()> {
        self.complete(primitive, indices)?;
        let primitive = primitive.as_object_mut().context("primitive")?;
        let mut sets: Vec<&mut Value> = vec![];
        for (key, value) in primitive.iter_mut() {
            match key.as_str() {
                "attributes" => sets.push(value),
                "targets" => sets.extend(value.as_array_mut().into_iter().flatten()),
                _ => {}
            }
        }
        for set in sets {
            for accessor in set.as_object_mut().context("attributes")?.values_mut() {
                let mut e = self.elements(accessor)?;
                for &v in again {
                    let from = v as usize * e.size;
                    e.data.extend_from_within(from..from + e.size);
                }
                *accessor = json!(self.add(&e, 34962)?);
            }
        }
        Ok(())
    }

    /// The importer makes normals and tangents that are missing out of the triangles around each
    /// vertex. With vertices repeated it would find others, so these are written down.
    fn complete(&mut self, primitive: &mut Value, indices: &[u32]) -> Result<()> {
        let attributes = &primitive["attributes"];
        let (normal, tangent) = (attributes.get("NORMAL"), attributes.get("TANGENT"));
        if normal.is_some() && tangent.is_some() {
            return Ok(());
        }
        let positions = self.read(&attributes["POSITION"])?;
        let mut vertices: Vec<Vertex> = (positions.as_chunks::<3>().0.iter())
            .map(|p| Vertex {
                position: Vec3::from_array(*p),
                normal: Vec3::ZERO,
                uv: Vec2::ZERO,
                tangent: [1.0, 0.0, 0.0, 1.0],
                uv1: Vec2::ZERO,
                joints: [0; 4],
                weights: [0.0; 4],
                sdef: None,
                dual_quaternion: false,
            })
            .collect();
        if let Some(uv) = attributes.get("TEXCOORD_0") {
            let uv = self.read(uv)?;
            for (v, uv) in vertices.iter_mut().zip(uv.as_chunks::<2>().0) {
                v.uv = Vec2::from_array(*uv);
            }
        }
        match normal {
            Some(normal) => {
                let normals = self.read(normal)?;
                for (v, n) in vertices.iter_mut().zip(normals.as_chunks::<3>().0) {
                    v.normal = Vec3::from_array(*n);
                }
            }
            None => gltf::generate_normals(&mut vertices, indices),
        }
        if tangent.is_none() {
            gltf::generate_tangents(&mut vertices, indices);
            let tangents: Vec<f32> = vertices.iter().flat_map(|v| v.tangent).collect();
            primitive["attributes"]["TANGENT"] = json!(self.floats(&tangents, 4)?);
        }
        if primitive["attributes"].get("NORMAL").is_none() {
            let normals: Vec<f32> = vertices.iter().flat_map(|v| v.normal.to_array()).collect();
            primitive["attributes"]["NORMAL"] = json!(self.floats(&normals, 3)?);
        }
        Ok(())
    }

    /// Vertex data as numbers; whole ones stand for 0..=1.
    fn read(&self, accessor: &Value) -> Result<Vec<f32>> {
        let e = self.elements(accessor)?;
        Ok(match e.about["componentType"].as_u64() {
            Some(FLOAT) => {
                let four = e.data.as_chunks::<4>().0.iter();
                four.map(|b| f32::from_le_bytes(*b)).collect()
            }
            Some(5121) => e.data.iter().map(|&b| f32::from(b) / 255.0).collect(),
            Some(5123) => {
                let two = e.data.as_chunks::<2>().0.iter();
                two.map(|b| f32::from(u16::from_le_bytes(*b)) / 65535.0)
                    .collect()
            }
            other => bail!("component type {other:?}"),
        })
    }

    fn floats(&mut self, values: &[f32], parts: usize) -> Result<usize> {
        let about = json!({"componentType": FLOAT, "type": format!("VEC{parts}")});
        let elements = Elements {
            data: values.iter().flat_map(|v| v.to_le_bytes()).collect(),
            size: parts * 4,
            about: about.as_object().cloned().unwrap_or_default(),
        };
        self.add(&elements, 34962)
    }

    fn bytes(mut self) -> Result<Vec<u8>> {
        let mut data = std::mem::take(&mut self.buffers[self.into]);
        self.doc["buffers"][self.into]["byteLength"] = json!(data.len());
        if !self.glb || self.into > 0 {
            let text = base64::engine::general_purpose::STANDARD.encode(&data);
            let uri = format!("data:application/octet-stream;base64,{text}");
            self.doc["buffers"][self.into]["uri"] = json!(uri);
        }
        let mut text = serde_json::to_vec(&self.doc)?;
        if !self.glb {
            return Ok(text);
        }
        text.resize(text.len().next_multiple_of(4), b' ');
        let mut out = b"glTF\x02\0\0\0\0\0\0\0".to_vec();
        let mut chunk = |kind: &[u8; 4], data: &[u8]| -> Result<()> {
            out.extend(u32::try_from(data.len())?.to_le_bytes());
            out.extend(kind);
            out.extend(data);
            Ok(())
        };
        chunk(b"JSON", &text)?;
        if self.into == 0 {
            data.resize(data.len().next_multiple_of(4), 0);
            chunk(b"BIN\0", &data)?;
        }
        out.extend(&self.rest);
        let length = u32::try_from(out.len())?;
        out[8..12].copy_from_slice(&length.to_le_bytes());
        Ok(out)
    }
}

/// Whether a texture of a material uses the second set.
fn reads_uv1(value: &Value) -> bool {
    match value {
        Value::Object(fields) => (fields.iter())
            .any(|(key, v)| (key == "texCoord" && v.as_u64() == Some(1)) || reads_uv1(v)),
        Value::Array(items) => items.iter().any(reads_uv1),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axiom_animation::{coordinates::Coordinates, import, Asset};

    /// Two nodes with one mesh: a square of positions (with normals and texture coordinates in
    /// one view, 16-bit indices, a sparse morph target) and a triangle of nothing but positions.
    fn document() -> (Value, Vec<u8>) {
        let mut data: Vec<u8> = vec![];
        let corners = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        for [x, y] in corners {
            let row: [f32; 8] = [x, y, x * y, 0.0, 0.6, 0.8, x, 1.0 - y];
            data.extend(row.iter().flat_map(|v| v.to_le_bytes()));
        }
        data.extend([0u16, 1, 2, 0, 2, 3].iter().flat_map(|v| v.to_le_bytes()));
        // The morph target moves vertex 2.
        data.extend([2u8, 0, 0, 0]);
        data.extend([0.0f32, 0.0, 0.5].iter().flat_map(|v| v.to_le_bytes()));
        let doc = json!({
            "asset": {"version": "2.0", "extras": {"by": "test"}},
            "buffers": [{"byteLength": data.len()}],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": 128, "byteStride": 32},
                {"buffer": 0, "byteOffset": 128, "byteLength": 12},
                {"buffer": 0, "byteOffset": 140, "byteLength": 4},
                {"buffer": 0, "byteOffset": 144, "byteLength": 12}
            ],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 1]},
                {"bufferView": 0, "byteOffset": 12, "componentType": 5126, "count": 4, "type": "VEC3"},
                {"bufferView": 0, "byteOffset": 24, "componentType": 5126, "count": 4, "type": "VEC2"},
                {"bufferView": 1, "componentType": 5123, "count": 6, "type": "SCALAR"},
                {"componentType": 5126, "count": 4, "type": "VEC3", "min": [0, 0, 0], "max": [0, 0, 0.5], "sparse": {"count": 1,
                    "indices": {"bufferView": 2, "componentType": 5121}, "values": {"bufferView": 3}}}
            ],
            "materials": [{"name": "paint", "pbrMetallicRoughness": {"baseColorFactor": [0.25, 0.5, 0.75, 1]}}],
            "meshes": [{"name": "sheet", "primitives": [
                {"attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2}, "indices": 3, "material": 0, "targets": [{"POSITION": 4}]},
                {"attributes": {"POSITION": 0}, "indices": 3, "targets": [{"POSITION": 4}]}
            ]}],
            "nodes": [{"name": "a", "mesh": 0}, {"name": "b", "mesh": 0, "translation": [3, 0, 0]}],
            "scenes": [{"nodes": [0, 1]}], "scene": 0
        });
        (doc, data)
    }

    fn glb(doc: &Value, data: &[u8]) -> Vec<u8> {
        let mut text = doc.to_string().into_bytes();
        text.resize(text.len().next_multiple_of(4), b' ');
        let mut out = b"glTF\x02\0\0\0".to_vec();
        out.extend((28 + text.len() as u32 + data.len() as u32).to_le_bytes());
        for (kind, chunk) in [(b"JSON", &text[..]), (b"BIN\0", data)] {
            out.extend((chunk.len() as u32).to_le_bytes());
            out.extend(kind);
            out.extend(chunk);
        }
        out
    }

    fn gltf_text(doc: &Value, data: &[u8]) -> Vec<u8> {
        let mut doc = doc.clone();
        let text = base64::engine::general_purpose::STANDARD.encode(data);
        doc["buffers"][0]["uri"] = json!(format!("data:application/octet-stream;base64,{text}"));
        doc.to_string().into_bytes()
    }

    fn load(name: &str, bytes: &[u8], coordinates: Option<Coordinates>) -> Asset {
        let options = import::ImportOptions {
            coordinates,
            ..Default::default()
        };
        import::load_bytes(Path::new(name), bytes, &options).unwrap()
    }

    /// All that is known about each corner but TEXCOORD_1, with what the morph targets add.
    fn corners(asset: &Asset) -> Vec<String> {
        let corner = |i: u32, mapped: bool| {
            let i = i as usize;
            let mut v = asset.vertices[i].clone();
            v.uv1 = Vec2::ZERO;
            // Made by the engine and written down, they are rounded once more when they are read.
            v.tangent = v.tangent.map(|t| (t * 1.0e4).round() + 0.0);
            v.normal = (v.normal * 1.0e4).round() + Vec3::ZERO;
            // Without coordinates any tangent will do, and another axis system picks another one.
            if !mapped {
                v.tangent = Default::default();
            }
            let own = asset.morphs.offsets[i] as usize..asset.morphs.offsets[i + 1] as usize;
            format!("{v:?} {:?}", &asset.morphs.deltas[own])
        };
        let triangles = asset.indices.as_chunks::<3>().0.iter();
        triangles
            .flat_map(|t| {
                let mapped = t
                    .iter()
                    .any(|&i| asset.vertices[i as usize].uv != Vec2::ZERO);
                t.map(|i| corner(i, mapped))
            })
            .collect()
    }

    fn uv1(asset: &Asset) -> Layout {
        let corner = |i: u32| asset.vertices[i as usize].uv1;
        let triangles = asset.indices.as_chunks::<3>().0.iter();
        triangles.map(|t| t.map(corner)).collect()
    }

    /// A place of its own for each corner of each triangle: every vertex that two share splits.
    fn places(triangles: usize) -> Layout {
        (0..triangles)
            .map(|t| {
                [0, 1, 2].map(|c| Vec2::new((t * 3 + c) as f32 / 64.0, 1.0 / (t + c + 1) as f32))
            })
            .collect()
    }

    #[test]
    fn a_model_keeps_all_it_had() {
        let (doc, data) = document();
        let uv = places(8);
        for (name, before) in [
            ("a.glb", glb(&doc, &data)),
            ("a.gltf", gltf_text(&doc, &data)),
        ] {
            let after = with_uv1(Path::new(name), &before, &uv).unwrap();
            for (coordinates, reflected) in [
                (None, false),
                (Some(Coordinates::preset("unity").unwrap()), true),
            ] {
                let [old, new] = [&before, &after].map(|b| load(name, b, coordinates));
                assert_eq!(corners(&old), corners(&new), "{name}");
                assert!(old.materials.iter().all(|m| !m.pbr.has_uv1));
                assert!(new.materials.iter().all(|m| m.pbr.has_uv1));
                assert_eq!(uv1(&new), order(&uv, reflected), "{name}");
                assert_eq!(old.morphs.deltas.len(), 4);
                let names = |a: &Asset| {
                    a.materials
                        .iter()
                        .map(|m| m.name.clone())
                        .collect::<Vec<_>>()
                };
                assert_eq!(names(&old), names(&new));
            }
        }
        // What was there is still at its place.
        let after = with_uv1(Path::new("a.glb"), &glb(&doc, &data), &uv).unwrap();
        let json = 20 + u32_at(&after, 12).unwrap();
        assert_eq!(after[json + 8..][..data.len()], data[..]);
        let after: Value = serde_json::from_slice(&after[20..json]).unwrap();
        for list in ["accessors", "bufferViews"] {
            let old = doc[list].as_array().unwrap();
            assert_eq!(after[list].as_array().unwrap()[..old.len()], old[..]);
        }
        assert_eq!(after["asset"], doc["asset"]);
    }

    #[test]
    fn vertices_are_repeated_only_where_they_must_be() {
        let (doc, data) = document();
        // The square as it is: all that share a vertex agree.
        let [a, b, c, d] = [[0.0, 0.0], [0.5, 0.0], [0.5, 0.5], [0.0, 0.5]].map(Vec2::from);
        let mut uv: Layout = [[a, b, c], [a, c, d]].repeat(4);
        let before = glb(&doc, &data);
        let count = |uv: &Layout| {
            let after = with_uv1(Path::new("a.glb"), &before, uv).unwrap();
            load("a.glb", &after, None).vertices.len()
        };
        assert_eq!(count(&uv), 16);
        // One corner elsewhere, then another.
        uv[1][1] = Vec2::ONE;
        assert_eq!(count(&uv), 17);
        uv[0][0] = Vec2::ONE;
        assert_eq!(count(&uv), 18);
    }

    #[test]
    fn a_model_that_cannot_get_one_says_why() {
        let (doc, data) = document();
        let refused = |change: &dyn Fn(&mut Value), name: &str, triangles: usize| {
            let mut doc = doc.clone();
            change(&mut doc);
            let error = with_uv1(Path::new(name), &glb(&doc, &data), &places(triangles));
            format!("{:#}", error.unwrap_err())
        };
        assert!(refused(&|_| {}, "a.glb", 7).contains("other triangles"));
        assert!(refused(&|_| {}, "a.glb", 9).contains("other triangles"));
        assert!(refused(&|_| {}, "a.pmx", 8).contains("only glTF"));
        let some = |d: &mut Value| {
            d["meshes"][0]["primitives"][1]["attributes"]["TEXCOORD_1"] = json!(2);
        };
        assert!(refused(&some, "a.glb", 8).contains("another has none"));
        let texture = |d: &mut Value| {
            d["textures"] = json!([{"source": 0}]);
            d["images"] = json!([{"bufferView": 0, "mimeType": "image/png"}]);
            d["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] =
                json!({"index": 0, "texCoord": 1});
        };
        assert!(refused(&texture, "a.glb", 8).contains("a texture of the model uses"));
    }
}
