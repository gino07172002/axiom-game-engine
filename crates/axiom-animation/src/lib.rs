//! Bounded skeletal assets, poses and constraints. No renderer, window or genre dependencies.
pub mod attach;
pub mod authoring;
pub mod choreography;
pub mod clip;
pub mod controller;
pub mod coordinates;
pub mod humanoid;
pub mod ik;
pub mod import;
pub mod morph;
pub mod rig;
pub mod skin;
pub mod twist;
use anyhow::{ensure, Context, Result};
use glam::{Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_BONES: usize = 1024;
pub const MAX_VERTICES: usize = 500_000;
pub const MAX_INDICES: usize = 3_000_000;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Trs {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}
impl Default for Trs {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }
}
impl Trs {
    pub fn matrix(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
    }
    pub fn from_matrix(m: Mat4) -> Result<Self> {
        ensure!(
            m.is_finite() && m.determinant().abs() > 1e-10,
            "singular/non-finite bone matrix"
        );
        let (scale, rotation, translation) = m.to_scale_rotation_translation();
        let result = Self {
            scale,
            rotation: rotation.normalize(),
            translation,
        };
        result.validate()?;
        ensure!(
            result.matrix().abs_diff_eq(m, 2e-3),
            "sheared transforms must be baked to TRS before import"
        );
        Ok(result)
    }
    pub fn validate(self) -> Result<()> {
        ensure!(
            self.translation.is_finite()
                && self.scale.is_finite()
                && self.scale.abs().min_element() > 1e-6
                && self.rotation.is_finite()
                && (self.rotation.length_squared() - 1.0).abs() < 0.002,
            "invalid bone TRS"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bone {
    pub id: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub parent: Option<usize>,
    pub rest: Trs,
    pub inverse_bind: Mat4,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skeleton {
    pub bones: Vec<Bone>,
}
#[derive(Clone, Debug)]
pub struct CompiledSkeleton {
    pub source: Skeleton,
    pub indices: BTreeMap<String, usize>,
    pub order: Vec<usize>,
    pub rest_global: Vec<Mat4>,
}
impl Skeleton {
    pub fn compile(&self) -> Result<CompiledSkeleton> {
        ensure!(
            !self.bones.is_empty() && self.bones.len() <= MAX_BONES,
            "bone count must be 1..{MAX_BONES}"
        );
        let mut indices = BTreeMap::new();
        for (i, b) in self.bones.iter().enumerate() {
            ensure!(
                !b.id.is_empty() && b.id.len() <= 256 && indices.insert(b.id.clone(), i).is_none(),
                "duplicate/invalid bone ID: {}",
                b.id
            );
            b.rest.validate()?;
            ensure!(
                b.inverse_bind.is_finite() && b.inverse_bind.determinant().abs() > 1e-10,
                "invalid inverse bind: {}",
                b.id
            );
            ensure!(
                b.parent.is_none_or(|p| p < self.bones.len() && p != i),
                "invalid bone parent: {}",
                b.id
            );
        }
        fn visit(i: usize, b: &[Bone], marks: &mut [u8], order: &mut Vec<usize>) -> Result<()> {
            ensure!(marks[i] != 1, "bone parent cycle: {}", b[i].id);
            if marks[i] == 2 {
                return Ok(());
            }
            marks[i] = 1;
            if let Some(p) = b[i].parent {
                visit(p, b, marks, order)?
            }
            marks[i] = 2;
            order.push(i);
            Ok(())
        }
        let mut order = vec![];
        let mut marks = vec![0; self.bones.len()];
        for i in 0..self.bones.len() {
            visit(i, &self.bones, &mut marks, &mut order)?
        }
        let mut rest_global = vec![Mat4::IDENTITY; self.bones.len()];
        for &i in &order {
            rest_global[i] = self.bones[i]
                .parent
                .map_or(Mat4::IDENTITY, |p| rest_global[p])
                * self.bones[i].rest.matrix();
        }
        Ok(CompiledSkeleton {
            source: self.clone(),
            indices,
            order,
            rest_global,
        })
    }
}
impl CompiledSkeleton {
    pub fn bone(&self, id: &str) -> Result<usize> {
        self.indices
            .get(id)
            .copied()
            .with_context(|| format!("bone not found: {id}"))
    }
    pub fn rest_pose(&self) -> Pose {
        Pose {
            local: self.source.bones.iter().map(|b| b.rest).collect(),
        }
    }
    /// Writes the rest pose into `out` (its buffer is reused once sized).
    pub fn rest_into(&self, out: &mut Pose) {
        out.local.clear();
        out.local.extend(self.source.bones.iter().map(|b| b.rest));
    }
    /// [`Self::globals`] into a reused buffer.
    pub fn globals_into(&self, pose: &Pose, out: &mut Vec<Mat4>) -> Result<()> {
        ensure!(
            pose.local.len() == self.source.bones.len(),
            "pose/skeleton size mismatch"
        );
        out.clear();
        out.resize(pose.local.len(), Mat4::IDENTITY);
        for &i in &self.order {
            pose.local[i].validate()?;
            out[i] = self.source.bones[i]
                .parent
                .map_or(Mat4::IDENTITY, |p| out[p])
                * pose.local[i].matrix();
        }
        Ok(())
    }
    pub fn globals(&self, pose: &Pose) -> Result<Vec<Mat4>> {
        ensure!(
            pose.local.len() == self.source.bones.len(),
            "pose/skeleton size mismatch"
        );
        let mut out = vec![Mat4::IDENTITY; pose.local.len()];
        for &i in &self.order {
            pose.local[i].validate()?;
            out[i] = self.source.bones[i]
                .parent
                .map_or(Mat4::IDENTITY, |p| out[p])
                * pose.local[i].matrix();
        }
        Ok(out)
    }
    pub fn rebind(&mut self) {
        for (i, b) in self.source.bones.iter_mut().enumerate() {
            b.inverse_bind = self.rest_global[i].inverse()
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pose {
    pub local: Vec<Trs>,
}
impl Pose {
    /// In place: `self = blend(self, other, weight)` (same math as [`Self::blend`]).
    pub fn blend_toward(&mut self, other: &Self, weight: f32) -> Result<()> {
        ensure!(
            self.local.len() == other.local.len()
                && weight.is_finite()
                && (0.0..=1.0).contains(&weight),
            "invalid pose blend"
        );
        if weight == 0.0 {
            return Ok(());
        }
        for (a, b) in self.local.iter_mut().zip(&other.local) {
            if weight == 1.0 {
                *a = *b;
            } else {
                *a = Trs {
                    translation: a.translation.lerp(b.translation, weight),
                    scale: a.scale.lerp(b.scale, weight),
                    rotation: a.rotation.slerp(b.rotation, weight).normalize(),
                };
            }
        }
        Ok(())
    }
    /// In place: `self = blend(from, self, weight)` (a cross-fade out of `from`).
    pub fn blend_from(&mut self, from: &Self, weight: f32) -> Result<()> {
        ensure!(
            self.local.len() == from.local.len()
                && weight.is_finite()
                && (0.0..=1.0).contains(&weight),
            "invalid pose blend"
        );
        if weight == 1.0 {
            return Ok(());
        }
        for (b, a) in self.local.iter_mut().zip(&from.local) {
            if weight == 0.0 {
                *b = *a;
            } else {
                *b = Trs {
                    translation: a.translation.lerp(b.translation, weight),
                    scale: a.scale.lerp(b.scale, weight),
                    rotation: a.rotation.slerp(b.rotation, weight).normalize(),
                };
            }
        }
        Ok(())
    }
    pub fn blend(a: &Self, b: &Self, weight: f32) -> Result<Self> {
        ensure!(
            a.local.len() == b.local.len() && weight.is_finite() && (0.0..=1.0).contains(&weight),
            "invalid pose blend"
        );
        if weight == 0.0 {
            return Ok(a.clone());
        }
        if weight == 1.0 {
            return Ok(b.clone());
        }
        Ok(Self {
            local: a
                .local
                .iter()
                .zip(&b.local)
                .map(|(a, b)| Trs {
                    translation: a.translation.lerp(b.translation, weight),
                    scale: a.scale.lerp(b.scale, weight),
                    rotation: a.rotation.slerp(b.rotation, weight).normalize(),
                })
                .collect(),
        })
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Sdef {
    pub c: Vec3,
    pub r0: Vec3,
    pub r1: Vec3,
}
fn default_tangent() -> [f32; 4] {
    [1.0, 0.0, 0.0, 1.0]
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Vertex {
    pub position: Vec3,
    pub normal: Vec3,
    pub uv: Vec2,
    #[serde(default = "default_tangent")]
    pub tangent: [f32; 4],
    #[serde(default)]
    pub uv1: Vec2,
    pub joints: [usize; 4],
    pub weights: [f32; 4],
    #[serde(default)]
    pub sdef: Option<Sdef>,
    #[serde(default)]
    pub dual_quaternion: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct SkinnedVertex {
    pub position: Vec3,
    pub normal: Vec3,
    pub uv: Vec2,
    pub tangent: [f32; 4],
    pub uv1: Vec2,
}
#[derive(Clone, Debug)]
pub struct Texture {
    pub width: u32,
    pub height: u32,
    /// Equal images made by [`Texture::new`] have the same `Arc`, whichever asset holds them.
    pub pixels: std::sync::Arc<Pixels>,
}
impl Texture {
    /// Takes the pixels of a live texture with the same content when there is one.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        use std::hash::{DefaultHasher, Hasher};
        use std::sync::{Arc, Mutex, PoisonError, Weak};
        type Live = std::collections::HashMap<(u32, u32, u64), Weak<Pixels>>;
        static LIVE: Mutex<Option<Live>> = Mutex::new(None);
        let mut hasher = DefaultHasher::new();
        hasher.write(&rgba);
        let content = hasher.finish();
        let key = (width, height, content);
        let live = |pixels: &Option<Live>| pixels.as_ref()?.get(&key)?.upgrade();
        let known = live(&LIVE.lock().unwrap_or_else(PoisonError::into_inner));
        // Compared outside the lock.
        let known = known.filter(|known| *known.read() == rgba);
        let pixels = known.unwrap_or_else(|| {
            let mut all = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
            // Another thread may have loaded the same image meanwhile.
            if let Some(known) = live(&all).filter(|known| *known.read() == rgba) {
                return known;
            }
            let pixels = Arc::new(Pixels::new(rgba, content));
            let all = all.get_or_insert_default();
            all.retain(|_, pixels| pixels.strong_count() > 0);
            all.insert(key, Arc::downgrade(&pixels));
            pixels
        });
        Self {
            width,
            height,
            pixels,
        }
    }
}
/// The pixels of a [`Texture`], RGBA, four bytes each. Those of a picture file need not stay in
/// memory: after [`Self::release`] they are decoded again when somebody reads them.
pub struct Pixels {
    len: usize,
    content: u64,
    kept: std::sync::Mutex<Option<std::sync::Arc<Vec<u8>>>>,
    /// Those last read, for as long as somebody has them. Locked while they are decoded.
    last: std::sync::Mutex<std::sync::Weak<Vec<u8>>>,
    /// The picture file they came from, when it is much smaller.
    file: std::sync::OnceLock<Box<[u8]>>,
}
impl Pixels {
    /// Images with fewer bytes always keep their pixels.
    const SMALL: usize = 64 * 64 * 4;

    fn new(rgba: Vec<u8>, content: u64) -> Self {
        let (len, rgba) = (rgba.len(), std::sync::Arc::new(rgba));
        Self {
            len,
            content,
            last: std::sync::Mutex::new(std::sync::Arc::downgrade(&rgba)),
            kept: std::sync::Mutex::new(Some(rgba)),
            file: Default::default(),
        }
    }
    /// Keeps `bytes`, a picture file with these pixels, to read them from later.
    pub(crate) fn came_from(&self, bytes: &[u8]) {
        if self.len >= Self::SMALL && bytes.len() <= self.len / 2 {
            self.file.get_or_init(|| bytes.into());
        }
    }
    /// The pixels. Decoding them again can take many milliseconds, see [`Self::kept`].
    pub fn read(&self) -> std::sync::Arc<Vec<u8>> {
        use std::sync::{Arc, PoisonError};
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(pixels) = &*kept {
            return pixels.clone();
        }
        drop(kept);
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        last.upgrade().unwrap_or_else(|| {
            let file = self.file.get().expect("released only with a file");
            let pixels = import::decode_again(file).expect("it was decoded before");
            let pixels = Arc::new(pixels);
            *last = Arc::downgrade(&pixels);
            pixels
        })
    }
    /// Lets go of the pixels when they can be decoded again. Whether they are gone.
    pub fn release(&self) -> bool {
        let released = self.file.get().is_some();
        if released {
            *(self.kept.lock()).unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
        released
    }
    /// Whether [`Self::read`] has nothing to decode.
    pub fn kept(&self) -> bool {
        (self.kept.lock())
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }
    /// How many bytes [`Self::read`] gives.
    pub fn bytes(&self) -> usize {
        self.len
    }
    /// A hash of the pixels.
    pub fn content(&self) -> u64 {
        self.content
    }
}
impl std::fmt::Debug for Pixels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes, content {:016x}", self.len, self.content)
    }
}
fn default_uv_scale() -> [f32; 2] {
    [1.0, 1.0]
}
/// glTF `KHR_texture_transform` & UV attribute set (`TEXCOORD_0` / `TEXCOORD_1`) per texture slot.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct UvTransform {
    #[serde(default)]
    pub offset: [f32; 2],
    #[serde(default = "default_uv_scale")]
    pub scale: [f32; 2],
    #[serde(default)]
    pub rotation: f32,
    /// UV attribute set index (`0` = `TEXCOORD_0`, `1` = `TEXCOORD_1`).
    #[serde(default)]
    pub tex_coord: u32,
}
impl Default for UvTransform {
    fn default() -> Self {
        Self {
            offset: [0.0, 0.0],
            scale: [1.0, 1.0],
            rotation: 0.0,
            tex_coord: 0,
        }
    }
}
impl UvTransform {
    pub fn is_identity(&self) -> bool {
        self.offset == [0.0, 0.0]
            && self.scale == [1.0, 1.0]
            && self.rotation == 0.0
            && self.tex_coord == 0
    }
}
/// glTF 2.0 PBR texture slots, factors, emissive, unlit, and per-slot UV set/transform (G-02 / G-13).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PbrMaterial {
    pub metallic_factor: f32,
    pub roughness_factor: f32,
    /// True when the material explicitly authored PBR maps or metallic/roughness factors.
    pub has_pbr_factors: bool,
    pub normal_texture: Option<usize>,
    pub normal_scale: f32,
    pub metallic_roughness_texture: Option<usize>,
    pub occlusion_texture: Option<usize>,
    pub occlusion_strength: f32,
    pub emissive_texture: Option<usize>,
    pub emissive_factor: [f32; 3],
    pub emissive_strength: f32,
    pub unlit: bool,
    /// Base color texture UV transform / UV set (kept named `uv_transform` for compatibility).
    #[serde(default)]
    pub uv_transform: UvTransform,
    #[serde(default)]
    pub uv_normal: UvTransform,
    #[serde(default)]
    pub uv_mr: UvTransform,
    #[serde(default)]
    pub uv_ao: UvTransform,
    #[serde(default)]
    pub uv_emissive: UvTransform,
    /// The primitive carries its own `TEXCOORD_1`; without it the importer copies UV0 into UV1,
    /// which cannot address a baked lightmap atlas.
    #[serde(default)]
    pub has_uv1: bool,
}
impl PbrMaterial {
    pub fn any_uv_transform(&self) -> bool {
        [
            &self.uv_transform,
            &self.uv_normal,
            &self.uv_mr,
            &self.uv_ao,
            &self.uv_emissive,
        ]
        .iter()
        .any(|u| !u.is_identity())
    }
    pub fn uses_uv1(&self) -> bool {
        [
            self.uv_transform.tex_coord,
            self.uv_normal.tex_coord,
            self.uv_mr.tex_coord,
            self.uv_ao.tex_coord,
            self.uv_emissive.tex_coord,
        ]
        .contains(&1)
    }
}
impl Default for PbrMaterial {
    fn default() -> Self {
        Self {
            metallic_factor: 0.0,
            roughness_factor: 1.0,
            has_pbr_factors: false,
            normal_texture: None,
            normal_scale: 1.0,
            metallic_roughness_texture: None,
            occlusion_texture: None,
            occlusion_strength: 1.0,
            emissive_texture: None,
            emissive_factor: [0.0; 3],
            emissive_strength: 1.0,
            unlit: false,
            uv_transform: UvTransform::default(),
            uv_normal: UvTransform::default(),
            uv_mr: UvTransform::default(),
            uv_ao: UvTransform::default(),
            uv_emissive: UvTransform::default(),
            has_uv1: false,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Material {
    pub id: String,
    /// Authored material name (glTF `material.name`), when the file has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub first_index: u32,
    pub index_count: u32,
    pub color: [f32; 4],
    pub texture: Option<usize>,
    pub double_sided: bool,
    pub alpha: AlphaMode,
    /// Other names that select this primitive (`animation.player.hidden`,
    /// `animation.visibility`): its glTF mesh, material and node names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// PBR maps, emissive, unlit and UV transform parameters.
    #[serde(default)]
    pub pbr: PbrMaterial,
}
/// One bit per material (primitive) of an asset (at most 256 materials).
pub type PartMask = [u64; 4];
/// Whether material `i` is set in `mask`.
pub fn part_set(mask: &PartMask, i: usize) -> bool {
    i < 256 && mask[i / 64] & (1 << (i % 64)) != 0
}
/// How many materials before `i` are set in `mask`.
pub fn parts_set_before(mask: &PartMask, i: usize) -> usize {
    (0..mask.len())
        .map(|word| match i.saturating_sub(word * 64) {
            0 => 0,
            n if n < 64 => (mask[word] & ((1 << n) - 1)).count_ones() as usize,
            _ => mask[word].count_ones() as usize,
        })
        .sum()
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlphaMode {
    Opaque,
    Mask(f32),
    Blend,
}
#[derive(Clone, Debug)]
pub struct Asset {
    pub key: String,
    pub skeleton: CompiledSkeleton,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub materials: Vec<Material>,
    pub textures: Vec<Texture>,
    pub clips: Vec<clip::Clip>,
    pub diagnostics: Vec<String>,
    pub humanoid: Option<humanoid::Profile>,
    pub morphs: morph::Morphs,
    /// True if the source file contains skeletal skins (false for static architectural/prop GLBs).
    pub has_skin: bool,
}
impl Asset {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.vertices.len() <= MAX_VERTICES
                && self.indices.len() <= MAX_INDICES
                && self.indices.len().is_multiple_of(3)
                && self.materials.len() <= 256,
            "mesh budget/topology invalid"
        );
        for v in &self.vertices {
            ensure!(
                v.position.is_finite()
                    && v.normal.is_finite()
                    && v.uv.is_finite()
                    && v.uv1.is_finite()
                    && v.tangent.iter().all(|t| t.is_finite()),
                "non-finite vertex"
            );
            let sum: f32 = v.weights.iter().sum();
            ensure!(
                (sum - 1.0).abs() < 0.001 && v.weights.iter().all(|w| w.is_finite() && *w >= 0.0),
                "invalid skin weights"
            );
            ensure!(
                v.joints
                    .iter()
                    .all(|j| *j < self.skeleton.source.bones.len()),
                "skin joint out of range"
            );
            ensure!(
                v.sdef.is_none_or(|d| d.c.is_finite()
                    && d.r0.is_finite()
                    && d.r1.is_finite()
                    && v.weights[2] == 0.0
                    && v.weights[3] == 0.0),
                "invalid SDEF vertex"
            );
        }
        ensure!(
            self.indices
                .iter()
                .all(|i| (*i as usize) < self.vertices.len()),
            "triangle index out of range"
        );
        let mut expected = 0;
        for m in &self.materials {
            ensure!(
                m.first_index as usize == expected && m.index_count.is_multiple_of(3),
                "non-contiguous material range"
            );
            expected += m.index_count as usize;
            ensure!(
                m.color.iter().all(|v| v.is_finite())
                    && m.texture.is_none_or(|i| i < self.textures.len()),
                "invalid material"
            );
        }
        ensure!(
            expected == self.indices.len(),
            "material index coverage mismatch"
        );
        self.morphs.validate(self.vertices.len())?;
        let mut clip_ids = std::collections::BTreeSet::new();
        for clip in &self.clips {
            ensure!(
                clip_ids.insert(&clip.id),
                "duplicate asset clip ID: {}",
                clip.id
            );
            clip.compile_for(&self.skeleton, &self.morphs)?;
        }
        Ok(())
    }
    /// Materials (primitives) `selector` names: a material ID or one of its `groups`.
    pub fn parts(&self, selector: &str) -> PartMask {
        let mut mask = [0; 4];
        for (i, m) in self.materials.iter().enumerate().take(256) {
            if m.id == selector || m.groups.iter().any(|g| g == selector) {
                mask[i / 64] |= 1 << (i % 64);
            }
        }
        mask
    }
    pub fn summary(&self) -> serde_json::Value {
        let mut out = self.base_summary();
        if !self.morphs.is_empty() {
            out["morph_targets"] = serde_json::json!(self
                .morphs
                .targets
                .iter()
                .map(|t| &t.id)
                .collect::<Vec<_>>());
        }
        out
    }
    fn base_summary(&self) -> serde_json::Value {
        serde_json::json!({"key":self.key,"bones":self.skeleton.source.bones.len(),"vertices":self.vertices.len(),"triangles":self.indices.len()/3,"materials":self.materials.len(),"textures":self.textures.len(),"clips":self.clips.iter().map(|c|serde_json::json!({"id":c.id,"duration":c.duration,"tracks":c.tracks.len()})).collect::<Vec<_>>(),"sdef_vertices":self.vertices.iter().filter(|v|v.sdef.is_some()).count(),"qdef_vertices":self.vertices.iter().filter(|v|v.dual_quaternion).count(),"diagnostics":self.diagnostics})
    }
}
