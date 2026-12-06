//! Runtime side of baked lightmaps (`render.lightmaps` / `render.lightmap`, Phase E3): resolves
//! each mesh entity's atlas once per runtime build, so frames only clone an `Arc`.
use anyhow::{Context, Result};
use axiom_core::lightmap::{RenderLightmap, RenderLightmaps, LIGHTMAP, LIGHTMAPS};
use std::collections::BTreeMap;
use std::sync::Arc;

/// One mesh entity's lightmap: the verified canonical atlas path and its UV1 placement.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshLightmap {
    /// `render.lightmaps` map ID, for diagnostics.
    pub map: String,
    pub path: String,
    pub scale_offset: [f32; 4],
    pub intensity: f32,
}

/// Atlas ID -> canonical path of the world's `render.lightmaps`.
pub struct Atlases(BTreeMap<String, String>);

impl Atlases {
    pub fn of(state: &crate::world::RuntimeState) -> Result<Self> {
        let Some(value) = state.compiled.source.resources.get(LIGHTMAPS) else {
            return Ok(Self(BTreeMap::new()));
        };
        let maps: RenderLightmaps = serde_json::from_value(value.clone())?;
        Ok(Self(
            maps.maps.into_iter().map(|(id, m)| (id, m.path)).collect(),
        ))
    }

    /// The lightmap of the entity in `slot`, if it has `render.lightmap`.
    pub fn for_slot(
        &self,
        state: &crate::world::RuntimeState,
        slot: usize,
    ) -> Result<Option<Arc<MeshLightmap>>> {
        let entity = &state.compiled.entities[slot];
        let Some(raw) = entity.components.get(LIGHTMAP) else {
            return Ok(None);
        };
        let lightmap: RenderLightmap = serde_json::from_value(raw.clone())?;
        let path = self
            .0
            .get(&lightmap.map)
            .with_context(|| format!("{}: unknown lightmap '{}'", entity.id, lightmap.map))?;
        Ok(Some(Arc::new(MeshLightmap {
            map: lightmap.map,
            path: path.clone(),
            scale_offset: lightmap.scale_offset,
            intensity: lightmap.intensity,
        })))
    }
}

/// Declared atlas path -> JSON pointer of its `render.lightmaps` map's `path` (one of them
/// when maps share an atlas), from the authoring pointers of the world's environment images.
pub fn atlas_pointers(compiled: &axiom_core::CompiledWorld) -> BTreeMap<String, String> {
    let prefix = format!("/resources/{LIGHTMAPS}/maps/");
    axiom_core::collect_world_env_paths_with_ptrs(&compiled.source)
        .into_iter()
        .filter(|(ptr, _)| ptr.starts_with(&prefix))
        .map(|(ptr, path)| (path, ptr))
        .collect()
}

/// Probe-signature hash of sampled atlases: `(path, (width, height, bytes_hash))` in path order.
pub fn atlas_signature<'a>(atlases: impl Iterator<Item = (&'a str, (u32, u32, u64))>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for (path, source) in atlases {
        path.hash(&mut h);
        source.hash(&mut h);
    }
    h.finish()
}

/// The `Draw` uniform fields of a primitive: `lightmap` (scale_offset) and `lightmap_params`
/// (`x` = 1 when the atlas is bound, `y` = intensity). An atlas that is not uploaded yet
/// leaves the primitive on the ambient / IBL diffuse light.
pub(crate) fn draw_fields(lightmap: Option<&MeshLightmap>, bound: bool) -> ([f32; 4], [f32; 4]) {
    match lightmap {
        Some(lm) if bound => (lm.scale_offset, [1.0, lm.intensity, 0.0, 0.0]),
        _ => ([1.0, 1.0, 0.0, 0.0], [0.0; 4]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draw_fields_enable_only_a_bound_atlas() {
        let lm = MeshLightmap {
            map: "room".into(),
            path: "room.hdr".into(),
            scale_offset: [0.5, 0.25, 0.5, 0.0],
            intensity: 2.0,
        };
        assert_eq!(
            draw_fields(Some(&lm), true),
            ([0.5, 0.25, 0.5, 0.0], [1.0, 2.0, 0.0, 0.0])
        );
        let off = ([1.0, 1.0, 0.0, 0.0], [0.0; 4]);
        assert_eq!(draw_fields(Some(&lm), false), off);
        assert_eq!(draw_fields(None, true), off);
    }
}
