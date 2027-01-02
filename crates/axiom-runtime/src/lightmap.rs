//! Runtime side of baked lightmaps (`render.lightmaps` / `render.lightmap`, Phase E3): resolves
//! each mesh entity's atlases once per runtime build, so frames only clone an `Arc`, and keeps
//! the weights `render.lightmap_weights` fades.
use anyhow::{ensure, Context, Result};
use axiom_core::lightmap::{
    atlas_texels, validate_needed_together, validate_weight, AtlasUses, LightmapWeightsArgs,
    RenderLightmap, RenderLightmaps, LIGHTMAP, LIGHTMAPS, MAX_LIGHTMAP_LAYERS, MAX_WEIGHT_SECONDS,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// One mesh entity's lightmap: the atlases whose light is added up.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshLightmap {
    /// At most `MAX_LIGHTMAP_LAYERS`.
    pub layers: Vec<LightmapLayer>,
    /// Index into [`FrameLightmaps::weights`]: the share of ambient / IBL diffuse light that
    /// stays; none = nothing.
    pub ambient: Option<usize>,
}

/// One atlas of a mesh: the verified canonical path and its UV1 placement.
#[derive(Clone, Debug, PartialEq)]
pub struct LightmapLayer {
    /// `render.lightmaps` map ID, for diagnostics.
    pub map: String,
    pub path: String,
    pub scale_offset: [f32; 4],
    pub intensity: f32,
    /// Index into [`FrameLightmaps::weights`]; none = 1.
    pub weight: Option<usize>,
}

/// A weight in one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightmapWeight {
    /// A hash of its name: a probe tells one weight from another that took its place by it.
    pub name: u64,
    pub value: f32,
    /// The value before the fade that is under way, else `value`, and how often it has changed:
    /// reflection probes are baked again once, when a fade is over.
    pub settled: f32,
    pub changes: u32,
    /// The atlases stay on the GPU at 0.
    pub keep: bool,
}

/// What a frame's meshes need to know about `render.lightmaps`.
#[derive(Clone, Debug, Default)]
pub struct FrameLightmaps {
    /// Declared atlas path -> JSON pointer of its `path` field, so a strict headless capture
    /// names the map whose atlas failed.
    pub ptrs: Arc<BTreeMap<String, String>>,
    /// By name order. A system may change them in `extract`: `value` is what shows, and reflection
    /// probes are baked again when `settled` or `changes` differ.
    pub weights: Arc<Vec<LightmapWeight>>,
    /// The declared atlases that only layers with a weight of 0 name, and nothing but lightmaps:
    /// they do not show. Those in `kept` are on the GPU all the same.
    pub idle: Arc<BTreeSet<String>>,
    /// The atlases of weights with `keep`: on the GPU whether a mesh in view shows them or not.
    pub kept: Arc<BTreeSet<String>>,
}

const ALWAYS: LightmapWeight = LightmapWeight {
    name: 0,
    value: 1.0,
    settled: 1.0,
    changes: 0,
    keep: false,
};

impl LightmapLayer {
    /// How much of it there is. A weight that does not exist gives none of it.
    pub(crate) fn amount(&self, weights: &[LightmapWeight]) -> LightmapWeight {
        match self.weight {
            None => ALWAYS,
            Some(i) => weights.get(i).copied().unwrap_or(LightmapWeight {
                value: 0.0,
                settled: 0.0,
                ..ALWAYS
            }),
        }
    }
    /// It shows, or its atlas has to be on the GPU all the same.
    pub(crate) fn wanted(&self, weights: &[LightmapWeight]) -> bool {
        let amount = self.amount(weights);
        amount.value > 0.0 || amount.keep
    }
}

impl MeshLightmap {
    /// The same atlases at other places, one for each layer.
    pub(crate) fn moved(&self, places: &[[f32; 4]]) -> Result<Arc<Self>> {
        let layers = self.layers.len();
        anyhow::ensure!(
            places.len() == layers,
            "lightmap_scale_offsets has {} places; the render.lightmap of the entity has {layers} layers",
            places.len()
        );
        let mut moved = self.clone();
        for (layer, place) in moved.layers.iter_mut().zip(places) {
            layer.scale_offset = *place;
        }
        Ok(Arc::new(moved))
    }
    pub(crate) fn ambient(&self, weights: &[LightmapWeight]) -> f32 {
        let weight = self.ambient.and_then(|i| weights.get(i));
        weight.map_or(0.0, |w| w.value)
    }
}

/// The atlas paths and the weight indices of the world's `render.lightmaps`.
pub struct Atlases {
    paths: BTreeMap<String, String>,
    weights: Vec<String>,
}

fn authored(source: &axiom_core::World) -> Result<RenderLightmaps> {
    let value = source.resources.get(LIGHTMAPS);
    Ok(value
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()?
        .unwrap_or_default())
}

impl Atlases {
    pub fn of(state: &crate::world::RuntimeState) -> Result<Self> {
        let lightmaps = authored(&state.compiled.source)?;
        Ok(Self {
            paths: (lightmaps.maps.into_iter())
                .map(|(id, m)| (id, m.path))
                .collect(),
            weights: lightmaps.weights.into_keys().collect(),
        })
    }

    fn weight(&self, entity: &str, name: Option<&String>) -> Result<Option<usize>> {
        name.map(|name| {
            self.weights
                .binary_search(name)
                .ok()
                .with_context(|| format!("{entity}: unknown lightmap weight '{name}'"))
        })
        .transpose()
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
        let layers = (lightmap.all_layers().into_iter())
            .map(|layer| {
                let path = self.paths.get(&layer.map);
                let path = path
                    .with_context(|| format!("{}: unknown lightmap '{}'", entity.id, layer.map))?;
                Ok(LightmapLayer {
                    path: path.clone(),
                    map: layer.map,
                    scale_offset: layer.scale_offset,
                    intensity: layer.intensity,
                    weight: self.weight(&entity.id, layer.weight.as_ref())?,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Some(Arc::new(MeshLightmap {
            layers,
            ambient: self.weight(&entity.id, lightmap.ambient.as_ref())?,
        })))
    }
}

/// A fade of one weight, in fixed steps: a command sent when it should be over finds it over.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fade {
    from: f32,
    to: f32,
    step: u32,
    steps: u32,
}

impl Fade {
    /// Before it is over.
    fn value(&self) -> f32 {
        self.from + (self.to - self.from) * (self.step as f32 / self.steps as f32)
    }
}

fn fixed_steps(seconds: f32) -> u32 {
    (seconds / crate::world::FIXED_DT).round() as u32
}

/// A weight the game has changed, as a checkpoint holds it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedWeight {
    value: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fade: Option<Fade>,
    /// `LightmapWeight::settled` while it fades.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settled: Option<f32>,
    /// On its way back to the authored value.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    clearing: bool,
}

#[derive(Clone)]
struct Weight {
    name: String,
    authored: f32,
    /// The game has changed it: an edit of the authored value does not show.
    changed: bool,
    clearing: bool,
    fade: Option<Fade>,
}

impl Weight {
    /// What it is or will be.
    fn target(&self, now: &LightmapWeight) -> f32 {
        self.fade.map_or(now.value, |f| f.to)
    }
}

/// The texels of a world's atlases as its files were when it was built, for those that have a
/// size. Read before the world runs (at most `MAX_LIGHTMAPS` headers) and not again: switching a
/// light does not wait for a disk, and what fits does not depend on when a file changes.
#[derive(Default)]
pub(crate) struct AtlasSizes(BTreeMap<String, Option<u64>>);

impl AtlasSizes {
    fn read<'a>(paths: impl Iterator<Item = &'a String>) -> Self {
        Self(paths.map(|p| (p.clone(), atlas_texels(p))).collect())
    }

    fn total(&self, paths: &BTreeSet<&str>) -> u64 {
        let sizes = paths.iter().filter_map(|path| self.0.get(*path));
        sizes.flatten().sum()
    }

    /// Whether the file at `path` is an atlas with another size now. Reads its header.
    pub(crate) fn changed(&self, path: &str) -> bool {
        let built = self.0.get(path);
        built.is_some_and(|texels| *texels != atlas_texels(path))
    }
}

/// The weights of the running world. Simulation state: they move with the fixed step.
#[derive(Clone)]
pub(crate) struct Weights {
    list: Vec<Weight>,
    uses: Arc<AtlasUses>,
    /// Atlases that are also a sky or the image of a probe.
    shared: Arc<BTreeSet<String>>,
    pub(crate) sizes: Arc<AtlasSizes>,
    frame: FrameLightmaps,
}

impl Weights {
    pub(crate) fn of(compiled: &axiom_core::CompiledWorld) -> Result<Self> {
        let lightmaps = authored(&compiled.source)?;
        let components = compiled.entities.iter();
        let components = components.filter_map(|e| e.components.get(LIGHTMAP));
        let name_hash = |name: &String| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            name.hash(&mut h);
            h.finish()
        };
        let now = lightmaps.weights.iter().map(|(name, w)| LightmapWeight {
            name: name_hash(name),
            value: w.value,
            settled: w.value,
            changes: 0,
            keep: w.keep,
        });
        let uses = AtlasUses::new(
            compiled.source.resources.get(LIGHTMAPS),
            components.map(Cow::Borrowed),
        );
        let ptrs = atlas_pointers(compiled);
        let (mut shared, mut kept) = (BTreeSet::new(), BTreeSet::new());
        let mut sizes = AtlasSizes::default();
        if !lightmaps.weights.is_empty() {
            sizes = AtlasSizes::read(ptrs.keys());
            let keep = |name: &str| lightmaps.weights.get(name).is_some_and(|w| w.keep);
            kept.extend(uses.weighted(keep).into_iter().map(str::to_owned));
        }
        if !ptrs.is_empty() {
            let images = axiom_core::collect_world_env_paths_with_ptrs(&compiled.source);
            shared.extend((images.into_iter()).filter_map(|(ptr, path)| {
                (!ptr.starts_with(&atlas_prefix()) && ptrs.contains_key(&path)).then_some(path)
            }));
        }
        let mut weights = Self {
            uses: Arc::new(uses),
            shared: Arc::new(shared),
            sizes: Arc::new(sizes),
            frame: FrameLightmaps {
                ptrs: Arc::new(ptrs),
                weights: Arc::new(now.collect()),
                idle: Default::default(),
                kept: Arc::new(kept),
            },
            list: (lightmaps.weights.into_iter())
                .map(|(name, w)| Weight {
                    name,
                    authored: w.value,
                    changed: false,
                    clearing: false,
                    fade: None,
                })
                .collect(),
        };
        weights.find_idle();
        Ok(weights)
    }

    pub(crate) fn frame(&self) -> FrameLightmaps {
        self.frame.clone()
    }

    /// The atlases that neither show nor stay on the GPU.
    pub(crate) fn dormant(&self) -> BTreeSet<String> {
        let FrameLightmaps { idle, kept, .. } = &self.frame;
        idle.difference(kept).cloned().collect()
    }

    /// `path` is an atlas, and nothing else.
    pub(crate) fn only_atlas(&self, path: &str) -> bool {
        self.frame.ptrs.contains_key(path) && !self.shared.contains(path)
    }

    fn index(&self, name: &str) -> Option<usize> {
        self.list
            .binary_search_by(|w| w.name.as_str().cmp(name))
            .ok()
    }

    /// The paths needed when `on` says which weights are not 0; those with `keep` always are.
    fn needed(&self, on: impl Fn(usize) -> bool) -> BTreeSet<&str> {
        let on =
            |name: &str| (self.index(name)).is_some_and(|i| self.frame.weights[i].keep || on(i));
        self.uses.needed(on)
    }

    fn find_idle(&mut self) {
        if self.list.is_empty() {
            return;
        }
        let shows =
            |name: &str| (self.index(name)).is_some_and(|i| self.frame.weights[i].value > 0.0);
        let needed = self.uses.needed(shows);
        let idle = self.frame.ptrs.keys();
        let idle: BTreeSet<String> = idle
            .filter(|path| !needed.contains(path.as_str()) && !self.shared.contains(*path))
            .cloned()
            .collect();
        if *self.frame.idle != idle {
            self.frame.idle = Arc::new(idle);
        }
    }

    /// The atlases needed now, and by the fades under way.
    fn needed_now(&self) -> BTreeSet<&str> {
        let now = &self.frame.weights;
        self.needed(|i| now[i].value > 0.0 || self.list[i].target(&now[i]) > 0.0)
    }

    /// Whether `needed` fits on the GPU; no more than `before` always does.
    fn validate_needed(&self, needed: &BTreeSet<&str>, before: &BTreeSet<&str>) -> Result<()> {
        if needed.is_subset(before) {
            return Ok(());
        }
        validate_needed_together(self.sizes.total(needed))
    }

    /// `args` checked against this world without changing anything: the index and the new value
    /// of each weight.
    pub(crate) fn check(&self, args: &LightmapWeightsArgs) -> Result<Vec<(usize, f32)>> {
        let mut targets = vec![];
        for (name, value) in &args.weights {
            let index = self.index(name).ok_or_else(|| {
                axiom_core::Diagnostic::error(
                    "unknown_lightmap_weight",
                    format!("/command/args/weights/{}", axiom_core::local::escape(name)),
                    format!("{name} is not a weight of {LIGHTMAPS}"),
                )
            })?;
            targets.push((index, *value));
        }
        if args.clear {
            for (i, w) in self.list.iter().enumerate() {
                if w.changed && !args.weights.contains_key(&w.name) {
                    targets.push((i, w.authored));
                }
            }
        }
        let now = &self.frame.weights;
        let after = self.needed(|i| match targets.iter().find(|(t, _)| *t == i) {
            Some((_, to)) => *to > 0.0 || (fixed_steps(args.duration) > 0 && now[i].value > 0.0),
            None => now[i].value > 0.0 || self.list[i].target(&now[i]) > 0.0,
        });
        self.validate_needed(&after, &self.needed_now())?;
        Ok(targets)
    }

    pub(crate) fn set(&mut self, args: &LightmapWeightsArgs) -> Result<()> {
        for (i, to) in self.check(args)? {
            let clearing = !args.weights.contains_key(&self.list[i].name);
            let weight = &mut self.list[i];
            let from = self.frame.weights[i].value;
            if weight.fade.is_none() && from == to {
                weight.changed = !clearing;
                continue;
            }
            weight.changed = true;
            weight.clearing = clearing;
            weight.fade = Some(Fade {
                from,
                to,
                step: 0,
                steps: fixed_steps(args.duration),
            });
        }
        self.advance(0);
        Ok(())
    }

    pub(crate) fn fading(&self) -> bool {
        self.list.iter().any(|w| w.fade.is_some())
    }

    /// One fixed step.
    pub(crate) fn step(&mut self) {
        if self.fading() {
            self.advance(1);
        }
    }

    fn advance(&mut self, steps: u32) {
        let now = Arc::make_mut(&mut self.frame.weights);
        // Which atlases are idle only changes with a weight that leaves or reaches 0.
        let mut switched = false;
        for (weight, now) in self.list.iter_mut().zip(now) {
            let Some(fade) = &mut weight.fade else {
                continue;
            };
            let was = now.value > 0.0;
            fade.step += steps;
            if fade.step < fade.steps {
                now.value = fade.value();
            } else {
                now.value = fade.to;
                now.settled = fade.to;
                now.changes = now.changes.wrapping_add(1);
                weight.fade = None;
                weight.changed &= !weight.clearing;
                weight.clearing = false;
            }
            switched |= was != (now.value > 0.0);
        }
        if switched {
            self.find_idle();
        }
    }

    /// What the game changed in `old`, the same world before an edit, stays, unless the atlases
    /// this needs do not fit together with those the edit needs: then the authored weights show.
    pub(crate) fn carry(&mut self, old: &Self) {
        let authored = self.frame.weights.clone();
        self.take_changes(old);
        self.fall_back(&authored);
    }

    /// Back to the `authored` weights if those the game changed need more than fits.
    fn fall_back(&mut self, authored: &[LightmapWeight]) {
        let at_start = self.needed(|i| authored[i].value > 0.0);
        if self.validate_needed(&self.needed_now(), &at_start).is_err() {
            for (weight, now) in (self.list.iter_mut()).zip(Arc::make_mut(&mut self.frame.weights))
            {
                (weight.changed, weight.clearing, weight.fade) = (false, false, None);
                (now.value, now.settled) = (weight.authored, weight.authored);
                now.changes = now.changes.wrapping_add(1);
            }
        }
        self.find_idle();
    }

    fn take_changes(&mut self, old: &Self) {
        let now = Arc::make_mut(&mut self.frame.weights);
        for (weight, now) in self.list.iter_mut().zip(now) {
            let Some(i) = old.index(&weight.name) else {
                continue;
            };
            let (from, was) = (&old.list[i], &old.frame.weights[i]);
            now.changes = was.changes;
            if !from.changed {
                continue;
            }
            (now.value, now.settled) = (was.value, was.settled);
            (weight.changed, weight.clearing, weight.fade) = (true, from.clearing, from.fade);
            // On the way back to a value that is another one now: from here, in the time left.
            let clearing = weight.fade.as_mut().filter(|_| from.clearing);
            if let Some(fade) = clearing.filter(|f| f.to != weight.authored) {
                *fade = Fade {
                    from: was.value,
                    to: weight.authored,
                    step: 0,
                    steps: fade.steps - fade.step,
                };
            }
        }
    }

    pub(crate) fn save(&self) -> BTreeMap<String, SavedWeight> {
        let all = self.list.iter().zip(self.frame.weights.iter());
        all.filter(|(w, _)| w.changed)
            .map(|(w, now)| {
                let saved = SavedWeight {
                    value: now.value,
                    fade: w.fade,
                    settled: w.fade.map(|_| now.settled),
                    clearing: w.clearing,
                };
                (w.name.clone(), saved)
            })
            .collect()
    }

    /// As they were saved, unless the atlases have grown since and do not fit any more.
    pub(crate) fn restore(&mut self, saved: &BTreeMap<String, SavedWeight>) -> Result<()> {
        let authored = self.frame.weights.clone();
        for (name, saved) in saved {
            let i = self
                .index(name)
                .with_context(|| format!("checkpoint has an unknown lightmap weight {name}"))?;
            validate_weight(saved.value)?;
            saved.settled.map_or(Ok(()), validate_weight)?;
            if let Some(fade) = &saved.fade {
                validate_weight(fade.from)?;
                validate_weight(fade.to)?;
                ensure!(
                    fade.step < fade.steps && fade.steps <= fixed_steps(MAX_WEIGHT_SECONDS),
                    "checkpoint has an invalid fade of the lightmap weight {name}"
                );
            }
            let weight = &mut self.list[i];
            weight.changed = true;
            // Anywhere but at the authored value it ends as a change of the game.
            let back = |f: Fade| f.to == weight.authored;
            weight.clearing = saved.clearing && saved.fade.is_some_and(back);
            weight.fade = saved.fade;
            let now = &mut Arc::make_mut(&mut self.frame.weights)[i];
            // What the next step shows is what the budget is checked with.
            now.value = saved.fade.map_or(saved.value, |f| f.value());
            now.settled = saved.fade.and(saved.settled).unwrap_or(saved.value);
            // Not as the world started: a layer that still loads is not lit by the ambient light.
            now.changes = now.changes.wrapping_add(1);
        }
        self.fall_back(&authored);
        Ok(())
    }

    /// `metrics.lightmap_weights`: the value of each weight, with the whole fade while there is
    /// one (a replay hashes it). None in a world without weights.
    pub(crate) fn observation(&self) -> Option<Value> {
        let all = self.list.iter().zip(self.frame.weights.iter());
        let all = all.map(|(w, now)| {
            let value = match w.fade {
                None => json!(now.value),
                Some(Fade {
                    from,
                    to,
                    step,
                    steps,
                }) => {
                    json!({"value": now.value, "from": from, "to": to, "step": step, "steps": steps})
                }
            };
            (w.name.clone(), value)
        });
        (!self.list.is_empty()).then(|| Value::Object(all.collect()))
    }
}

fn atlas_prefix() -> String {
    format!("/resources/{LIGHTMAPS}/maps/")
}

/// Declared atlas path -> JSON pointer of its `render.lightmaps` map's `path` (one of them
/// when maps share an atlas), from the authoring pointers of the world's environment images.
pub fn atlas_pointers(compiled: &axiom_core::CompiledWorld) -> BTreeMap<String, String> {
    let prefix = atlas_prefix();
    axiom_core::collect_world_env_paths_with_ptrs(&compiled.source)
        .into_iter()
        .filter(|(ptr, _)| ptr.starts_with(&prefix))
        .map(|(ptr, path)| (path, ptr))
        .collect()
}

impl FrameLightmaps {
    /// The declared atlases that show neither by the weights of the world nor on `meshes`.
    pub(crate) fn unwanted<'a>(
        &'a self,
        meshes: &[crate::presentation::MeshFrame],
    ) -> BTreeSet<&'a str> {
        let mut idle: BTreeSet<&str> = self.idle.iter().map(String::as_str).collect();
        // A system that changed the weights in `extract`.
        for layer in meshes
            .iter()
            .flat_map(|m| &m.lightmap)
            .flat_map(|l| &l.layers)
        {
            if !idle.is_empty() && layer.amount(&self.weights).value > 0.0 {
                idle.remove(layer.path.as_str());
            }
        }
        idle
    }
}

/// The lightmap fields of a primitive's `Draw` uniform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DrawLayers {
    pub(crate) scale_offset: [[f32; 4]; MAX_LIGHTMAP_LAYERS],
    /// Weight times intensity; 0 = not sampled.
    pub(crate) amount: [f32; MAX_LIGHTMAP_LAYERS],
    /// 0: the ambient / IBL diffuse light as without a lightmap; else 1 + the share of it that
    /// is added to the layers.
    pub(crate) baked: f32,
}

impl DrawLayers {
    pub(crate) const NONE: Self = Self {
        scale_offset: [[1.0, 1.0, 0.0, 0.0]; MAX_LIGHTMAP_LAYERS],
        amount: [0.0; MAX_LIGHTMAP_LAYERS],
        baked: 0.0,
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::WorldRuntime;

    /// Two floors: `a` shows the sky always and two lamps by weight, `b` the lamp only.
    fn world(maps: Value, weights: Value) -> axiom_core::World {
        let mut world = axiom_core::World::empty("layers");
        for capability in ["core", "render", "save"] {
            world.capabilities.insert(capability.into(), 1);
        }
        world.systems.push("geometry.prepare".into());
        world.resources.insert(
            LIGHTMAPS.into(),
            json!({ "maps": maps, "weights": weights }),
        );
        for (id, lightmap) in [
            (
                "a",
                json!({"map": "sky", "ambient": "day", "layers": [
                    {"map": "lamp", "weight": "lamp", "intensity": 2.0},
                    {"map": "hall", "weight": "hall"},
                ]}),
            ),
            ("b", json!({"map": "lamp", "weight": "lamp"})),
        ] {
            let mut entity = axiom_core::Entity::new(id);
            for (component, value) in [
                ("core.transform", json!({})),
                ("render.geometry", json!({"shape": "plane"})),
                (LIGHTMAP, lightmap),
            ] {
                entity.components.insert(component.into(), value);
            }
            world.entities.push(entity);
        }
        world
    }

    fn lab() -> axiom_core::World {
        world(
            json!({
                "sky": {"path": "D:/nowhere/layers_sky.hdr"},
                "lamp": {"path": "D:/nowhere/layers_lamp.hdr"},
                "hall": {"path": "D:/nowhere/layers_hall.hdr"},
            }),
            json!({"day": {"value": 0.25}, "lamp": {"value": 0}, "hall": {"value": 0, "keep": true}}),
        )
    }

    fn run(world: axiom_core::World) -> WorldRuntime {
        WorldRuntime::new(world, 1, crate::installed_registry()).unwrap()
    }

    fn set(runtime: &mut WorldRuntime, args: Value) -> Result<Value> {
        runtime.command(&axiom_core::gameplay::RuntimeCommand::Call {
            capability: "render".into(),
            action: "lightmap_weights".into(),
            args,
        })
    }

    fn steps(runtime: &mut WorldRuntime, count: usize) {
        for _ in 0..count {
            runtime.step(&Default::default());
        }
    }

    fn weight(runtime: &WorldRuntime, name: &str) -> LightmapWeight {
        let i = runtime.lightmaps.index(name).unwrap();
        runtime.render_frame().lightmaps.weights[i]
    }

    fn idle(runtime: &WorldRuntime) -> Vec<String> {
        runtime
            .render_frame()
            .lightmaps
            .idle
            .iter()
            .cloned()
            .collect()
    }

    #[test]
    fn a_mesh_gets_its_layers_and_the_index_of_their_weights() {
        let frame = run(lab()).render_frame();
        let of = |id: &str| {
            let mesh = frame.meshes.iter().find(|m| m.id == id).unwrap();
            mesh.lightmap.clone().unwrap()
        };
        let a = of("a");
        let maps: Vec<_> = a.layers.iter().map(|l| l.map.as_str()).collect();
        assert_eq!(maps, ["sky", "lamp", "hall"]);
        assert_eq!(a.layers[1].path, "D:/nowhere/layers_lamp.hdr");
        assert_eq!(a.layers[1].intensity, 2.0);
        // By name: day, hall, lamp.
        let weights: Vec<_> = a.layers.iter().map(|l| l.weight).collect();
        assert_eq!(weights, [None, Some(2), Some(1)]);
        assert_eq!(a.ambient(&frame.lightmaps.weights), 0.25);
        let wanted: Vec<_> = (a.layers.iter())
            .map(|l| l.wanted(&frame.lightmaps.weights))
            .collect();
        assert_eq!(wanted, [true, false, true], "hall keeps its atlas at 0");
        assert_eq!(of("b").layers[0].weight, Some(2));
        assert_eq!(of("b").ambient(&frame.lightmaps.weights), 0.0);
    }

    #[test]
    fn weights_fade_with_the_fixed_step_and_settle_once() {
        let mut runtime = run(lab());
        let (hall, lamp) = ("D:/nowhere/layers_hall.hdr", "D:/nowhere/layers_lamp.hdr");
        assert_eq!(idle(&runtime), [hall, lamp]);
        set(&mut runtime, json!({"weights": {"lamp": 2}, "duration": 1})).unwrap();
        assert_eq!(weight(&runtime, "lamp").value, 0.0);
        steps(&mut runtime, 60);
        let half = weight(&runtime, "lamp");
        assert!((half.value - 1.0).abs() < 0.01, "{half:?}");
        assert_eq!((half.settled, half.changes), (0.0, 0));
        assert_eq!(idle(&runtime), [hall]);
        let observed = runtime.observation().metrics["lightmap_weights"].clone();
        let fade = json!({"value": half.value, "from": 0.0, "to": 2.0, "step": 60, "steps": 120});
        assert_eq!(observed["lamp"], fade);
        assert!(runtime.lightmaps.fading());
        assert_eq!(observed["day"], 0.25);
        // Turned back half way: it starts from what is shown.
        set(
            &mut runtime,
            json!({"weights": {"lamp": 0}, "duration": 0.5}),
        )
        .unwrap();
        let back = weight(&runtime, "lamp");
        assert_eq!((back.value, back.settled), (half.value, 0.0));
        steps(&mut runtime, 60);
        let off = weight(&runtime, "lamp");
        assert_eq!((off.value, off.settled, off.changes), (0.0, 0.0, 1));
        assert_eq!(idle(&runtime), [hall, lamp]);
        // Without a duration at once, and again to the same value changes nothing.
        for _ in 0..2 {
            set(&mut runtime, json!({"weights": {"lamp": 1.5}})).unwrap();
            let on = weight(&runtime, "lamp");
            assert_eq!((on.value, on.settled, on.changes), (1.5, 1.5, 2));
        }
        set(&mut runtime, json!({"clear": true, "weights": {"day": 1}})).unwrap();
        assert_eq!(weight(&runtime, "lamp").value, 0.0);
        assert_eq!(weight(&runtime, "day").value, 1.0);
        assert_eq!(
            runtime.lightmaps.save().keys().collect::<Vec<_>>(),
            ["day"],
            "a cleared weight is the authored one again"
        );
    }

    #[test]
    fn a_refused_command_changes_no_weight() {
        let mut runtime = run(lab());
        let code = |e: anyhow::Error| {
            let d = e.downcast_ref::<axiom_core::Diagnostic>().unwrap();
            (d.code.clone(), d.path.clone())
        };
        let unknown = set(&mut runtime, json!({"weights": {"lamp": 1, "x/y": 1}})).unwrap_err();
        assert_eq!(
            code(unknown),
            (
                "unknown_lightmap_weight".into(),
                "/command/args/weights/x~1y".into()
            )
        );
        for bad in [
            json!({}),
            json!({"weights": {"lamp": -1}}),
            json!({"weights": {"lamp": 17}}),
            json!({"weights": {"lamp": 1}, "duration": 61}),
            json!({"weights": {"lamp": 1}, "seconds": 1}),
        ] {
            assert!(set(&mut runtime, bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(weight(&runtime, "lamp").value, 0.0);
        // A batch is checked as a whole before its first command runs.
        let call = |args: Value| axiom_core::gameplay::RuntimeCommand::Call {
            capability: "render".into(),
            action: "lightmap_weights".into(),
            args,
        };
        let batch = axiom_core::gameplay::RuntimeCommand::Batch {
            commands: vec![
                call(json!({"weights": {"lamp": 1}})),
                call(json!({"weights": {"none": 1}})),
            ],
        };
        assert!(runtime.command(&batch).is_err());
        assert_eq!(weight(&runtime, "lamp").value, 0.0);
    }

    fn batch(runtime: &mut WorldRuntime, all: &[Value]) -> Result<Value> {
        let call = |args: &Value| axiom_core::gameplay::RuntimeCommand::Call {
            capability: "render".into(),
            action: "lightmap_weights".into(),
            args: args.clone(),
        };
        let commands = all.iter().map(call).collect();
        runtime.command(&axiom_core::gameplay::RuntimeCommand::Batch { commands })
    }

    #[test]
    fn weights_that_need_too_many_texels_together_are_refused() {
        let dir = std::env::temp_dir().join(format!("axiom_lm_layers_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let write = |name: &str, side: u32| {
            let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
            b.extend_from_slice(&side.to_be_bytes());
            b.extend_from_slice(&side.to_be_bytes());
            b.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
            let path = dir.join(name);
            std::fs::write(&path, b).unwrap();
            let path = path.to_string_lossy().into_owned();
            axiom_core::record_verified_env_path(path.clone(), dir.clone());
            json!({ "path": path })
        };
        let png = |name| write(name, 2048);
        // Beside the two that are always there the sky and one of the other two fit, with a little
        // room to spare.
        let maps = json!({"sky": write("s.png", 1024), "lamp": png("l.png"), "hall": png("h.png"),
            "floor": png("f.png"), "roof": png("r.png")});
        let weights = json!({"day": {}, "lamp": {"value": 0}, "hall": {"value": 0}});
        let mut runtime = run(world(maps, weights));
        set(&mut runtime, json!({"weights": {"lamp": 1}})).unwrap();
        let refused = set(&mut runtime, json!({"weights": {"hall": 1}})).unwrap_err();
        let diagnostic = refused.downcast_ref::<axiom_core::Diagnostic>().unwrap();
        assert_eq!(diagnostic.code, "lightmap_budget");
        assert_eq!(weight(&runtime, "hall").value, 0.0);
        // Both are there while one fades into the other; at once they are not.
        let swap = json!({"lamp": 0, "hall": 1});
        assert!(set(&mut runtime, json!({"weights": swap, "duration": 1})).is_err());
        set(&mut runtime, json!({ "weights": swap })).unwrap();
        assert_eq!(weight(&runtime, "hall").value, 1.0);
        // A batch counts them in order, before the first of its commands runs.
        let on = |name: &str| json!({"weights": {name: 1}});
        let off = |name: &str| json!({"weights": {name: 0}});
        batch(&mut runtime, &[off("hall"), on("lamp")]).unwrap();
        let refused = batch(&mut runtime, &[off("day"), on("hall")]).unwrap_err();
        let diagnostic = refused.downcast_ref::<axiom_core::Diagnostic>().unwrap();
        assert_eq!(diagnostic.code, "lightmap_budget");
        assert_eq!(weight(&runtime, "day").value, 1.0);
        batch(&mut runtime, &[off("lamp"), on("hall")]).unwrap();
        // A fade that is under way needs both as well.
        set(&mut runtime, json!({"weights": {"hall": 0}, "duration": 1})).unwrap();
        assert!(set(&mut runtime, json!({"weights": {"lamp": 1}})).is_err());
        // Until the very step it is over.
        steps(&mut runtime, 119);
        assert!(set(&mut runtime, json!({"weights": {"lamp": 1}})).is_err());
        steps(&mut runtime, 1);
        // The hall is as authored again: an edit of it shows.
        set(&mut runtime, json!({"weights": {"lamp": 1}, "clear": true})).unwrap();
        // An edit that needs another atlas from the start: both do not fit, the edit counts.
        let mut edited = runtime.state().compiled.source.clone();
        let lightmaps = edited.resources.get_mut(LIGHTMAPS).unwrap();
        lightmaps["weights"]["hall"]["value"] = json!(1);
        runtime.reconcile(edited.clone(), 2).unwrap();
        let values = ["hall", "lamp"].map(|name| weight(&runtime, name).value);
        assert_eq!(values, [1.0, 0.0]);
        // Without it what the game changed stays.
        set(&mut runtime, json!({"weights": {"lamp": 1, "hall": 0}})).unwrap();
        let lightmaps = edited.resources.get_mut(LIGHTMAPS).unwrap();
        lightmaps["weights"]["day"]["value"] = json!(0.5);
        runtime.reconcile(edited.clone(), 3).unwrap();
        let values = ["day", "hall", "lamp"].map(|name| weight(&runtime, name).value);
        assert_eq!(values, [0.5, 0.0, 1.0]);
        // Saved while the atlas of the hall was small: when it has grown, the authored weights.
        // The size of a file counts from the next build of the world.
        write("h.png", 1);
        assert!(batch(&mut runtime, &[on("hall")]).is_err());
        let lightmaps = edited.resources.get_mut(LIGHTMAPS).unwrap();
        lightmaps["weights"]["day"]["value"] = json!(0.25);
        runtime.reconcile(edited, 4).unwrap();
        batch(&mut runtime, &[on("hall")]).unwrap();
        let saved = runtime.checkpoint().unwrap();
        for (side, lamp) in [(1, 1.0), (2048, 0.0)] {
            write("h.png", side);
            runtime.restore_checkpoint(&saved).unwrap();
            let values = ["hall", "lamp"].map(|name| weight(&runtime, name).value);
            assert_eq!(values, [1.0, lamp]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A probe that was baked in the middle of a fade does not hold for the weight that an edit
    /// puts in its place, whatever its numbers are.
    #[test]
    fn a_renamed_weight_is_another_one_to_the_probes() {
        let mut runtime = run(lab());
        set(&mut runtime, json!({"weights": {"lamp": 1}, "duration": 1})).unwrap();
        steps(&mut runtime, 60);
        let old = weight(&runtime, "lamp");
        assert!(old.value > 0.4);
        let signature = |runtime: &WorldRuntime| {
            let frame = runtime.render_frame();
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for mesh in &frame.meshes {
                crate::ibl::hash_mesh(mesh, &frame.lightmaps.weights, &mut h);
            }
            h.finish()
        };
        let before = signature(&runtime);
        let mut renamed = lab();
        for entity in &mut renamed.entities {
            let lightmap = entity.components.get_mut(LIGHTMAP).unwrap();
            let text = lightmap.to_string();
            let text = text.replace(r#""weight":"lamp""#, r#""weight":"lamq""#);
            *lightmap = serde_json::from_str(&text).unwrap();
        }
        let weights = &mut renamed.resources.get_mut(LIGHTMAPS).unwrap()["weights"];
        weights.as_object_mut().unwrap().remove("lamp");
        weights["lamq"] = json!({"value": 0});
        runtime.reconcile(renamed, 2).unwrap();
        let new = weight(&runtime, "lamq");
        assert_eq!(new.value, 0.0);
        assert_eq!((new.settled, new.changes), (old.settled, old.changes));
        assert_ne!(signature(&runtime), before);
        // What was not renamed is as the world started it.
        assert_eq!(weight(&runtime, "day").changes, 0);
    }

    /// Its file may be another one now: an old upload does not count when it is switched on.
    #[test]
    fn a_new_world_does_not_rely_on_old_decodes_of_what_is_off() {
        let maps = json!({
            "sky": {"path": "D:/nowhere/marked_sky.hdr"},
            "lamp": {"path": "D:/nowhere/marked_lamp.hdr"},
            "hall": {"path": "D:/nowhere/marked_hall.hdr"},
        });
        let weights = json!({"day": {}, "lamp": {"value": 0}, "hall": {"value": 0}});
        let before = crate::ibl::publish_token();
        let _runtime = run(world(maps, weights));
        for path in ["D:/nowhere/marked_lamp.hdr", "D:/nowhere/marked_hall.hdr"] {
            assert!(crate::ibl::published_since(path, before), "{path}");
        }
    }

    #[test]
    fn checkpoints_and_edits_keep_what_the_game_changed() {
        let mut runtime = run(lab());
        set(&mut runtime, json!({"weights": {"lamp": 1}, "duration": 1})).unwrap();
        set(&mut runtime, json!({"weights": {"day": 0.75}})).unwrap();
        steps(&mut runtime, 30);
        // On to another value: it still counts as off for what waits for the end.
        set(
            &mut runtime,
            json!({"weights": {"lamp": 1}, "duration": 0.5}),
        )
        .unwrap();
        let saved = runtime.checkpoint().unwrap();
        let text = serde_json::to_string(&saved).unwrap();
        let saved: crate::checkpoint::Checkpoint = serde_json::from_str(&text).unwrap();
        let mut loaded = run(lab());
        loaded.restore_checkpoint(&saved).unwrap();
        for runtime in [&mut runtime, &mut loaded] {
            steps(runtime, 30);
        }
        for name in ["day", "hall", "lamp"] {
            let (a, b) = (weight(&runtime, name), weight(&loaded, name));
            assert_eq!(a.value.to_bits(), b.value.to_bits(), "{name}");
            assert_eq!(a.settled, b.settled, "{name}");
        }
        assert_eq!(idle(&runtime), idle(&loaded));
        // The layer's atlas may still have to load: its absence is not the start of the world.
        assert!(weight(&loaded, "day").changes > 0);
        let mut wrong = saved.clone();
        let weights = std::mem::take(&mut wrong.lightmap_weights);
        wrong
            .lightmap_weights
            .insert("gone".into(), weights["lamp"].clone());
        assert!(run(lab()).restore_checkpoint(&wrong).is_err());
        // "On its way back" to what is not the authored value: a change of the game, and kept.
        let mut wrong = saved.clone();
        wrong.lightmap_weights.get_mut("lamp").unwrap().clearing = true;
        let mut loaded = run(lab());
        loaded.restore_checkpoint(&wrong).unwrap();
        steps(&mut loaded, 60);
        assert_eq!(weight(&loaded, "lamp").value, 1.0);
        let again = loaded.checkpoint().unwrap();
        assert!(again.lightmap_weights.contains_key("lamp"));

        // An edit of another weight, and of one the game has changed.
        let mut edited = lab();
        let lightmaps = edited.resources.get_mut(LIGHTMAPS).unwrap();
        lightmaps["weights"]["hall"]["value"] = json!(0.5);
        lightmaps["weights"]["day"]["value"] = json!(0.1);
        runtime.reconcile(edited, 2).unwrap();
        assert_eq!(weight(&runtime, "hall").value, 0.5);
        assert_eq!(weight(&runtime, "day").value, 0.75);
        steps(&mut runtime, 61);
        assert_eq!(weight(&runtime, "lamp").value, 1.0);
        set(&mut runtime, json!({"clear": true, "duration": 1})).unwrap();
        steps(&mut runtime, 60);
        // An edit of the value it returns to: on from here, in the time that is left.
        let half = weight(&runtime, "day").value;
        let mut edited = runtime.state().compiled.source.clone();
        edited.resources.get_mut(LIGHTMAPS).unwrap()["weights"]["day"]["value"] = json!(0.9);
        runtime.reconcile(edited, 3).unwrap();
        assert_eq!(weight(&runtime, "day").value, half);
        steps(&mut runtime, 1);
        assert!((weight(&runtime, "day").value - half).abs() < 0.02);
        steps(&mut runtime, 61);
        assert_eq!(weight(&runtime, "day").value, 0.9);
    }

    /// The atlases of weights with `keep`, and one that is an idle layer but also the sky.
    #[test]
    fn kept_and_shared_atlases() {
        let runtime = run(lab());
        let kept = runtime.render_frame().lightmaps.kept;
        assert_eq!(
            kept.iter().collect::<Vec<_>>(),
            ["D:/nowhere/layers_hall.hdr"]
        );
        let mut world = lab();
        world.resources.insert(
            "render.environment".into(),
            json!({"sky": {"mode": "equirectangular", "path": "D:/nowhere/layers_lamp.hdr"}}),
        );
        assert_eq!(idle(&run(world)), ["D:/nowhere/layers_hall.hdr"]);
        let dormant = runtime.lightmaps.dormant();
        assert_eq!(
            dormant.iter().collect::<Vec<_>>(),
            ["D:/nowhere/layers_lamp.hdr"]
        );
    }

    /// The meshes of a frame decide too: a system may change the weights while extracting.
    #[test]
    fn atlases_that_nothing_shows_are_unwanted() {
        let mut frame = run(lab()).render_frame();
        let (hall, lamp) = ("D:/nowhere/layers_hall.hdr", "D:/nowhere/layers_lamp.hdr");
        let unwanted = |frame: &crate::presentation::RenderFrame| -> Vec<String> {
            let unwanted = frame.lightmaps.unwanted(&frame.meshes);
            unwanted.into_iter().map(str::to_owned).collect()
        };
        assert_eq!(unwanted(&frame), [hall, lamp]);
        Arc::make_mut(&mut frame.lightmaps.weights)[2].value = 1.0;
        assert_eq!(unwanted(&frame), [hall]);
    }

    /// A settled snapshot waits for a weight that still fades, also when no mesh in the frame uses
    /// it: a strict capture needs its atlas until it is off.
    #[test]
    fn the_look_of_a_frame_follows_every_weight() {
        let mut frame = run(lab()).render_frame();
        frame.meshes.clear();
        let before = crate::snapshot::look(&frame);
        Arc::make_mut(&mut frame.lightmaps.weights)[2].value = 0.5;
        assert_ne!(crate::snapshot::look(&frame), before);
    }

    /// A probe is baked again once for a lamp that fades in, when it is all there: not for every
    /// value on the way, nor when its atlas arrives on the GPU.
    #[test]
    fn a_probe_counts_a_fade_when_it_is_over() {
        let mut runtime = run(lab());
        let probe = crate::presentation::SceneProbe {
            id: "probe".into(),
            position: glam::Vec3::Y,
            probe: serde_json::from_value(json!({
                "box_extents": [5.0, 5.0, 5.0],
                "source": {"mode": "scene", "near": 0.1, "far": 10.0}
            }))
            .unwrap(),
        };
        let sign = |runtime: &WorldRuntime, uploaded: bool| {
            let mut frame = runtime.render_frame();
            // Nothing else that changes with time.
            frame.tick = 0;
            let atlas = |_: &str| uploaded.then_some((1, 1, 7));
            crate::probe_reach::signatures(&frame, std::slice::from_ref(&probe), &atlas)[0]
        };
        let all = json!({"day": 0, "hall": 1, "lamp": 1});
        let off = sign(&runtime, true);
        set(&mut runtime, json!({"weights": {"lamp": 1}, "duration": 1})).unwrap();
        assert_eq!(sign(&runtime, true), off);
        steps(&mut runtime, 60);
        assert_eq!(sign(&runtime, true), off, "on the way");
        steps(&mut runtime, 61);
        let on = sign(&runtime, true);
        assert_ne!(on, off);
        assert_ne!(
            sign(&runtime, false),
            on,
            "baked before its atlas was there"
        );
        steps(&mut runtime, 10);
        assert_eq!(sign(&runtime, true), on);
        // Off again: something else may have had it baked half way.
        set(&mut runtime, json!({"weights": {"lamp": 0}, "duration": 1})).unwrap();
        steps(&mut runtime, 121);
        assert_ne!(sign(&runtime, true), off);
        let before = sign(&runtime, true);
        set(&mut runtime, json!({ "weights": all })).unwrap();
        assert_ne!(sign(&runtime, true), before);
    }

    /// An atlas that arrives while its layer is still at 0 changes nothing for a probe.
    #[test]
    fn a_probe_does_not_wait_for_a_layer_at_zero() {
        let mut runtime = run(world(
            json!({"sky": {"path": "s.hdr"}, "lamp": {"path": "l.hdr"}, "hall": {"path": "h.hdr"}}),
            json!({"day": {}, "lamp": {"value": 0}, "hall": {"value": 0}}),
        ));
        let probe = serde_json::from_value(json!({
            "box_extents": [5.0, 5.0, 5.0],
            "source": {"mode": "scene", "near": 0.1, "far": 10.0}
        }));
        let probe = crate::presentation::SceneProbe {
            id: "probe".into(),
            position: glam::Vec3::Y,
            probe: probe.unwrap(),
        };
        let sign = |runtime: &WorldRuntime, lamp: bool| {
            let atlas = |path: &str| (lamp || path != "l.hdr").then_some((1, 1, 7));
            let frame = runtime.render_frame();
            crate::probe_reach::signatures(&frame, std::slice::from_ref(&probe), &atlas)[0]
        };
        assert_eq!(sign(&runtime, true), sign(&runtime, false));
        set(&mut runtime, json!({"weights": {"lamp": 1}})).unwrap();
        assert_ne!(sign(&runtime, true), sign(&runtime, false));
    }

    /// A strict capture asks for the atlases that show, not for all a world has.
    #[test]
    fn a_capture_does_not_need_an_atlas_at_zero() {
        let Some((device, _)) = crate::mesh_textures::tests::device() else {
            return;
        };
        let mut frame = run(lab()).render_frame();
        let lamp = "D:/nowhere/layers_lamp.hdr";
        frame.declared_env_images = Arc::new([lamp.to_owned()].into());
        let mut ibl = crate::ibl::IblGpu::new(&device);
        assert!(ibl.revalidate_headless_declared_images(&frame).is_ok());
        Arc::make_mut(&mut frame.lightmaps.weights)[2].value = 1.0;
        let missing = ibl.revalidate_headless_declared_images(&frame);
        assert_eq!(missing.err().map(|(path, _)| path).as_deref(), Some(lamp));
    }

    /// The real shader: the layers are added up, each from its own part of its own atlas, and one
    /// with the amount 0 is not looked at.
    #[test]
    fn the_shader_adds_the_layers() {
        use wgpu::util::DeviceExt;
        let Some((device, queue)) = crate::mesh_textures::tests::device() else {
            return;
        };
        let source = [
            include_str!("lightmap.wgsl"),
            "@group(0) @binding(0) var<storage, read_write> data: array<vec4<f32>, 6>;
@compute @workgroup_size(1) fn sum() {
    let rects = array<vec4<f32>, 4>(data[0], data[1], data[2], data[3]);
    data[5] = vec4<f32>(axiom_lightmap(vec2<f32>(0.5), rects, data[4]), 1.0);
}",
        ]
        .concat()
        .replace("@group(2)", "@group(1)");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("sum"),
            compilation_options: Default::default(),
            cache: None,
        });
        // Two texels each: the left one is 1, 2, 4 or 8 in red, the right one the same in green.
        let half = |v: f32| crate::ibl::f32_to_f16(v);
        let atlas = |v: f32| {
            let texels = [half(v), 0, 0, half(1.0), 0, half(v), 0, half(1.0)];
            let texture = device.create_texture_with_data(
                &queue,
                &wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width: 2,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba16Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                bytemuck::cast_slice(&texels),
            );
            texture.create_view(&Default::default())
        };
        let atlases = [1.0, 2.0, 4.0, 8.0].map(atlas);
        let sampler = device.create_sampler(&Default::default());
        let sum = |amount: [f32; 4]| -> [f32; 3] {
            let (left, right) = ([0.5, 1.0, 0.0, 0.0], [0.5, 1.0, 0.5, 0.0]);
            let data = [left, right, left, right, amount, [0.0; 4]];
            let storage = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&data),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            });
            let read = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 16,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
            let bind = |group, entries: &[wgpu::BindGroupEntry]| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &pipeline.get_bind_group_layout(group),
                    entries,
                })
            };
            let data = bind(0, &[entry(0, storage.as_entire_binding())]);
            let mut entries = vec![entry(0, wgpu::BindingResource::Sampler(&sampler))];
            for (i, view) in atlases.iter().enumerate() {
                entries.push(entry(
                    i as u32 + 1,
                    wgpu::BindingResource::TextureView(view),
                ));
            }
            let textures = bind(1, &entries);
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &data, &[]);
                pass.set_bind_group(1, &textures, &[]);
                pass.dispatch_workgroups(1, 1, 1);
            }
            encoder.copy_buffer_to_buffer(&storage, 80, &read, 0, 16);
            queue.submit([encoder.finish()]);
            let slice = read.slice(..);
            slice.map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::Maintain::Wait);
            let texel: [f32; 4] = *bytemuck::from_bytes(&slice.get_mapped_range());
            [texel[0], texel[1], texel[2]]
        };
        assert_eq!(sum([1.0, 0.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
        assert_eq!(sum([1.0, 0.5, 2.0, 0.25]), [9.0, 3.0, 0.0]);
        assert_eq!(sum([0.0; 4]), [0.0; 3]);
    }
}
