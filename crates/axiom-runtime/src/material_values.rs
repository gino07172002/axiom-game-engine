//! Materials of `render.shaders` whose values change while the world runs, without a new revision,
//! new pipelines or an upload of the other materials. The action `render.material_values` keeps
//! them with the simulation ([`Materials`]); a system can give others for one frame in `extract`
//! ([`RenderFrame::set_material_parameter`]).
use crate::{
    presentation::RenderFrame,
    shader::{Prepared, PreparedMaterial, PARAMETER_SLOTS},
};
use anyhow::{ensure, Result};
use axiom_core::{local::escape, Diagnostic};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// What a material shows in a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MaterialValues {
    pub tint: [f32; 4],
    pub parameters: [f32; PARAMETER_SLOTS],
}

impl MaterialValues {
    pub(crate) fn authored(material: &PreparedMaterial) -> Self {
        Self {
            tint: material.tint,
            parameters: material.values,
        }
    }

    pub(crate) fn hash(&self, h: &mut impl std::hash::Hasher) {
        for v in self.tint.iter().chain(&self.parameters) {
            h.write_u32(v.to_bits());
        }
    }
}

/// The materials of a frame that do not show their authored values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameMaterials(Vec<(usize, MaterialValues)>);

impl FrameMaterials {
    /// Each with its place among [`Prepared::materials`].
    pub(crate) fn iter(&self) -> impl Iterator<Item = &(usize, MaterialValues)> {
        self.0.iter()
    }

    pub(crate) fn get(&self, index: usize) -> Option<&MaterialValues> {
        (self.0.iter()).find_map(|(i, values)| (*i == index).then_some(values))
    }

    /// Changes what the material at `index` shows. The authored values are not kept.
    fn change(
        &mut self,
        index: usize,
        material: &PreparedMaterial,
        change: impl FnOnce(&mut MaterialValues),
    ) {
        let authored = MaterialValues::authored(material);
        let at = self.0.iter().position(|(i, _)| *i == index);
        let mut values = at.map_or(authored, |at| self.0.swap_remove(at).1);
        change(&mut values);
        if values != authored {
            self.0.push((index, values));
        }
    }
}

fn find<'a>(book: &'a Prepared, id: &str) -> Option<(usize, &'a PreparedMaterial)> {
    let mut all = book.materials.iter().enumerate();
    all.find_map(|(i, (key, material))| (key == id).then_some((i, material)))
}

fn valid_tint(tint: [f32; 4]) -> bool {
    tint.into_iter().all(|v| (0.0..=1.0).contains(&v))
}

/// Writes the parameter `name` of `material` into its slots.
fn write(
    book: &Prepared,
    material: &PreparedMaterial,
    name: &str,
    value: &[f32],
    slots: &mut [f32; PARAMETER_SLOTS],
) -> Result<(), String> {
    let declared = book.parameters.get(&material.shader);
    let parameter = declared
        .and_then(|p| p.get(name))
        .ok_or_else(|| format!("shader {} has no parameter '{name}'", material.shader))?;
    parameter.write(value, slots)
}

impl RenderFrame {
    /// Shows the parameter `name` of a `render.shaders` material as `value` in this frame (one
    /// number, or the four of a colour), whatever the action `render.material_values` made it.
    /// For `RuntimeSystem::extract`: it is no simulation state. Refused: a material or a
    /// parameter that does not exist, and a value outside its range.
    pub fn set_material_parameter(
        &mut self,
        material: &str,
        name: &str,
        value: &[f32],
    ) -> Result<()> {
        let (index, prepared) = find(&self.shaders, material)
            .ok_or_else(|| anyhow::anyhow!("unknown material '{material}'"))?;
        let mut slots = self
            .materials
            .get(index)
            .map_or(prepared.values, |values| values.parameters);
        write(&self.shaders, prepared, name, value, &mut slots)
            .map_err(|problem| anyhow::anyhow!("material {material}: {problem}"))?;
        self.materials
            .change(index, prepared, |values| values.parameters = slots);
        Ok(())
    }

    /// The same for the `tint` of a material: linear RGBA, each 0..1.
    pub fn set_material_tint(&mut self, material: &str, tint: [f32; 4]) -> Result<()> {
        ensure!(valid_tint(tint), "material {material}: tint must be 0..1");
        let (index, prepared) = find(&self.shaders, material)
            .ok_or_else(|| anyhow::anyhow!("unknown material '{material}'"))?;
        self.materials
            .change(index, prepared, |values| values.tint = tint);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum Number {
    Float(f32),
    Color([f32; 4]),
}

impl Number {
    fn as_slice(&self) -> &[f32] {
        match self {
            Self::Float(v) => std::slice::from_ref(v),
            Self::Color(v) => v,
        }
    }
}

/// What the game changed of one material.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MaterialChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    tint: Option<[f32; 4]>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    parameters: BTreeMap<String, Number>,
}

/// `render.material_values`.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct MaterialValuesArgs {
    /// None: back to the authored values.
    materials: BTreeMap<String, Option<MaterialChange>>,
    clear: bool,
}

impl MaterialValuesArgs {
    pub(crate) fn parse(value: &Value) -> Result<Self> {
        ensure!(
            value.is_object(),
            "render.material_values arguments must be an object"
        );
        let args: Self = serde_json::from_value(value.clone())?;
        ensure!(
            args.clear || !args.materials.is_empty(),
            "render.material_values needs materials or clear"
        );
        Ok(args)
    }
}

pub(crate) fn action_schema() -> Value {
    json!({
        "materials?": "{ID of render.shaders.materials: {tint?: [r,g,b,a] 0..1, parameters?: {NAME: number or [r,g,b,a]}} or null}: values within the declared ranges; what is left out stays; null goes back to the authored values",
        "clear?": "bool: every material that materials does not name goes back to its authored values",
        "effect": "shows from the next frame, on everything that has the material; no new revision, saved in checkpoints. alpha, textures and the shader itself cannot be changed this way",
        "observe": "metrics.material_values"
    })
}

/// The changed materials of the running world. Simulation state.
#[derive(Clone, Default)]
pub(crate) struct Materials {
    changed: BTreeMap<String, MaterialChange>,
    frame: FrameMaterials,
}

impl Materials {
    pub(crate) fn frame(&self) -> FrameMaterials {
        self.frame.clone()
    }

    /// Whether `args` hold for this world; changes nothing.
    pub(crate) fn check(book: &Prepared, args: &MaterialValuesArgs) -> Result<()> {
        for (id, change) in &args.materials {
            let path = format!("/command/args/materials/{}", escape(id));
            let Some((_, material)) = find(book, id) else {
                return Err(Diagnostic::error("unknown_material", path, id));
            };
            let Some(change) = change else { continue };
            if !change.tint.is_none_or(valid_tint) {
                let path = format!("{path}/tint");
                return Err(Diagnostic::error(
                    "invalid_material",
                    path,
                    "expected finite 0..1 value",
                ));
            }
            for (name, value) in &change.parameters {
                let mut slots = material.values;
                write(book, material, name, value.as_slice(), &mut slots).map_err(|problem| {
                    let path = format!("{path}/parameters/{}", escape(name));
                    Diagnostic::error("invalid_shader_parameter", path, problem)
                })?;
            }
        }
        Ok(())
    }

    pub(crate) fn set(&mut self, book: &Prepared, args: MaterialValuesArgs) -> Result<()> {
        Self::check(book, &args)?;
        if args.clear {
            self.changed.retain(|id, _| args.materials.contains_key(id));
        }
        for (id, change) in args.materials {
            match change {
                None => {
                    self.changed.remove(&id);
                }
                Some(change) => {
                    let now = self.changed.entry(id).or_default();
                    now.tint = change.tint.or(now.tint);
                    now.parameters.extend(change.parameters);
                }
            }
        }
        self.build_frame(book);
        Ok(())
    }

    /// Drops what does not hold for `book`.
    fn build_frame(&mut self, book: &Prepared) {
        self.frame = FrameMaterials::default();
        let frame = &mut self.frame;
        self.changed.retain(|id, change| {
            let Some((index, material)) = find(book, id) else {
                return false;
            };
            let mut values = MaterialValues::authored(material);
            values.tint = change.tint.unwrap_or(values.tint);
            change.parameters.retain(|name, value| {
                write(
                    book,
                    material,
                    name,
                    value.as_slice(),
                    &mut values.parameters,
                )
                .is_ok()
            });
            let some = change.tint.is_some() || !change.parameters.is_empty();
            if some && values != MaterialValues::authored(material) {
                frame.0.push((index, values));
            }
            some
        });
    }

    /// What the game changed in `old`, the same world before an edit, stays as far as the
    /// materials and parameters are still there.
    pub(crate) fn carry(&mut self, old: &Self, book: &Prepared) {
        self.changed = old.changed.clone();
        self.build_frame(book);
    }

    pub(crate) fn save(&self) -> BTreeMap<String, MaterialChange> {
        self.changed.clone()
    }

    pub(crate) fn restore(
        &mut self,
        book: &Prepared,
        saved: &BTreeMap<String, MaterialChange>,
    ) -> Result<()> {
        let materials = saved.iter().map(|(id, c)| (id.clone(), Some(c.clone())));
        let args = MaterialValuesArgs {
            materials: materials.collect(),
            clear: true,
        };
        self.set(book, args)
    }

    /// `metrics.material_values`: what the game changed. None when it changed nothing.
    pub(crate) fn observation(&self) -> Option<Value> {
        (!self.changed.is_empty()).then(|| json!(self.changed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::WorldRuntime;

    const HOOK: &str = "fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color * s.params.x + s.params1; }";

    fn world() -> axiom_core::World {
        let mut world = axiom_core::World::empty("materials");
        for capability in ["core", "render", "shader", "save"] {
            world.capabilities.insert(capability.into(), 1);
        }
        world.systems.push("geometry.prepare".into());
        world.resources.insert(
            "render.shaders".into(),
            json!({
                "shaders": {"glow": {"wgsl": HOOK, "parameters": {
                    "power": {"slot": 0, "default": 0.5, "min": 0, "max": 4},
                    "light": {"slot": 4, "kind": "color", "default": [0, 0, 0, 0]},
                }}},
                "materials": {
                    "lamp": {"shader": "glow", "tint": [1, 1, 1, 1]},
                    "sign": {"shader": "glow", "parameters": {"power": 1}},
                },
            }),
        );
        let mut entity = axiom_core::Entity::new("a");
        for (component, value) in [
            ("core.transform", json!({})),
            ("render.geometry", json!({"shape": "plane"})),
            ("render.material", json!({"id": "lamp"})),
        ] {
            entity.components.insert(component.into(), value);
        }
        world.entities.push(entity);
        world
    }

    fn run(world: axiom_core::World) -> WorldRuntime {
        WorldRuntime::new(world, 1, crate::installed_registry()).unwrap()
    }

    fn call(args: Value) -> axiom_core::gameplay::RuntimeCommand {
        axiom_core::gameplay::RuntimeCommand::Call {
            capability: "render".into(),
            action: "material_values".into(),
            args,
        }
    }

    fn set(runtime: &mut WorldRuntime, args: Value) -> Result<Value> {
        runtime.command(&call(args))
    }

    /// The tint and the parameters of `id` in the next frame.
    fn shown(runtime: &WorldRuntime, id: &str) -> ([f32; 4], [f32; PARAMETER_SLOTS]) {
        let frame = runtime.render_frame();
        let (index, material) = find(&frame.shaders, id).unwrap();
        let authored = MaterialValues::authored(material);
        let values = frame.materials.get(index).unwrap_or(&authored);
        (values.tint, values.parameters)
    }

    #[test]
    fn the_action_changes_what_it_names_and_goes_back() {
        let mut runtime = run(world());
        assert_eq!(runtime.render_frame().materials, FrameMaterials::default());
        assert!(!runtime
            .observation()
            .metrics
            .contains_key("material_values"));
        let lamp = json!({"tint": [1, 0.5, 0, 1], "parameters": {"power": 3}});
        set(&mut runtime, json!({"materials": {"lamp": lamp}})).unwrap();
        let light = json!({"parameters": {"light": [2, 4, 8, 1]}});
        set(
            &mut runtime,
            json!({"materials": {"lamp": light, "sign": light}}),
        )
        .unwrap();
        let (tint, slots) = shown(&runtime, "lamp");
        assert_eq!(tint, [1.0, 0.5, 0.0, 1.0]);
        assert_eq!(slots[..8], [3.0, 0.0, 0.0, 0.0, 2.0, 4.0, 8.0, 1.0]);
        assert_eq!(shown(&runtime, "sign").1[0], 1.0);
        assert_eq!(
            runtime.observation().metrics["material_values"]["lamp"],
            json!({"tint": [1.0, 0.5, 0.0, 1.0],
                "parameters": {"power": 3.0, "light": [2.0, 4.0, 8.0, 1.0]}})
        );
        // Back: one by its name, then the rest.
        set(&mut runtime, json!({"materials": {"sign": null}})).unwrap();
        assert_eq!(shown(&runtime, "sign").1[4], 0.0);
        assert_eq!(shown(&runtime, "lamp").1[4], 2.0);
        let sign = json!({"materials": {"sign": {"parameters": {"power": 2}}}, "clear": true});
        set(&mut runtime, sign).unwrap();
        assert_eq!(shown(&runtime, "sign").1[0], 2.0);
        assert_eq!(
            shown(&runtime, "lamp"),
            ([1.0; 4], {
                let mut slots = [0.0; PARAMETER_SLOTS];
                slots[0] = 0.5;
                slots
            })
        );
        // The authored values are none that the renderer has to write.
        set(
            &mut runtime,
            json!({"materials": {"sign": {"parameters": {"power": 1}}}}),
        )
        .unwrap();
        assert_eq!(runtime.render_frame().materials, FrameMaterials::default());
    }

    #[test]
    fn a_refused_command_changes_no_material() {
        let mut runtime = run(world());
        let power = |v: Value| json!({"materials": {"lamp": {"parameters": {"power": v}}}});
        for (args, path) in [
            (
                power(json!(5)),
                "/command/args/materials/lamp/parameters/power",
            ),
            (
                power(json!([1, 1, 1, 1])),
                "/command/args/materials/lamp/parameters/power",
            ),
            (
                json!({"materials": {"lamp": {"tint": [1, 1, 2, 1]}}}),
                "/command/args/materials/lamp/tint",
            ),
            (
                json!({"materials": {"lamp": {"parameters": {"light": 1}}}}),
                "/command/args/materials/lamp/parameters/light",
            ),
            (
                json!({"materials": {"lamp": {"parameters": {"power": 1, "none": 1}}}}),
                "/command/args/materials/lamp/parameters/none",
            ),
            (
                json!({"materials": {"lamp": {"parameters": {"power": 1}}, "x/y": {}}}),
                "/command/args/materials/x~1y",
            ),
        ] {
            let error = set(&mut runtime, args.clone()).unwrap_err();
            let error = error.downcast_ref::<Diagnostic>().unwrap();
            assert_eq!(error.path, path, "{args}");
        }
        for args in [
            json!({}),
            json!({"materials": {}}),
            json!({"materials": {"lamp": {"alpha": "blend"}}}),
            json!({"materials": {"lamp": {}}, "duration": 1}),
        ] {
            assert!(set(&mut runtime, args.clone()).is_err(), "{args}");
        }
        // A batch is checked as a whole before its first command runs.
        let batch = axiom_core::gameplay::RuntimeCommand::Batch {
            commands: vec![call(power(json!(2))), call(power(json!(9)))],
        };
        assert!(runtime.command(&batch).is_err());
        assert_eq!(runtime.render_frame().materials, FrameMaterials::default());
    }

    #[test]
    fn checkpoints_and_edits_keep_the_changed_values() {
        let mut runtime = run(world());
        let args = json!({"materials": {
            "lamp": {"parameters": {"power": 0.1, "light": [1, 1, 1, 1]}},
            "sign": {"tint": [0, 1, 0, 1]},
        }});
        set(&mut runtime, args).unwrap();
        let text = serde_json::to_string(&runtime.checkpoint().unwrap()).unwrap();
        let saved: crate::checkpoint::Checkpoint = serde_json::from_str(&text).unwrap();
        let mut loaded = run(world());
        set(
            &mut loaded,
            json!({"materials": {"sign": {"parameters": {"power": 4}}}}),
        )
        .unwrap();
        loaded.restore_checkpoint(&saved).unwrap();
        for id in ["lamp", "sign"] {
            assert_eq!(shown(&loaded, id), shown(&runtime, id), "{id}");
        }
        let mut wrong = saved.clone();
        let lamp = wrong.material_values.remove("lamp").unwrap();
        wrong.material_values.insert("gone".into(), lamp);
        assert!(run(world()).restore_checkpoint(&wrong).is_err());

        // An edit of the shader: what is no longer declared goes, the rest stays.
        let mut edited = world();
        let shaders = edited.resources.get_mut("render.shaders").unwrap();
        let parameters = shaders["shaders"]["glow"]["parameters"]
            .as_object_mut()
            .unwrap();
        parameters.remove("light");
        runtime.reconcile(edited, 2).unwrap();
        let (_, slots) = shown(&runtime, "lamp");
        assert_eq!(slots[..5], [0.1, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(shown(&runtime, "sign").0, [0.0, 1.0, 0.0, 1.0]);
        let mut edited = world();
        let shaders = edited.resources.get_mut("render.shaders").unwrap();
        shaders["materials"].as_object_mut().unwrap().remove("sign");
        runtime.reconcile(edited, 3).unwrap();
        assert_eq!(runtime.checkpoint().unwrap().material_values.len(), 1);
    }

    #[test]
    fn a_system_can_give_a_frame_other_values() {
        let mut runtime = run(world());
        set(
            &mut runtime,
            json!({"materials": {"lamp": {"parameters": {"power": 2}}}}),
        )
        .unwrap();
        let mut frame = runtime.render_frame();
        frame
            .set_material_parameter("lamp", "light", &[1.0, 2.0, 3.0, 1.0])
            .unwrap();
        frame.set_material_tint("sign", [0.5; 4]).unwrap();
        let before = frame.materials.clone();
        assert!(frame
            .set_material_parameter("lamp", "power", &[9.0])
            .is_err());
        assert!(frame
            .set_material_parameter("lamp", "none", &[1.0])
            .is_err());
        assert!(frame
            .set_material_parameter("none", "power", &[1.0])
            .is_err());
        assert!(frame.set_material_tint("sign", [f32::NAN; 4]).is_err());
        assert_eq!(frame.materials, before);
        let lamp = frame.materials.get(0).unwrap();
        assert_eq!(lamp.parameters[..7], [2.0, 0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
        assert_eq!(frame.materials.get(1).unwrap().tint, [0.5; 4]);
        // The authored tint is no change.
        frame.set_material_tint("sign", [1.0; 4]).unwrap();
        assert!(frame.materials.get(1).is_none());
        // The next frame is as the action left it.
        assert_eq!(shown(&runtime, "lamp").1[4], 0.0);
        assert_eq!(shown(&runtime, "lamp").1[0], 2.0);
    }

    /// Only the materials that a frame shows otherwise than the last are written.
    #[test]
    fn the_gpu_has_what_the_frame_shows() {
        let Some((device, queue)) = crate::mesh_textures::tests::device() else {
            return;
        };
        let runtime = run(world());
        let mut frame = runtime.render_frame();
        let mut bank = crate::shader_gpu::tests::Bank::new(&device, &queue, &frame.shaders);
        assert_eq!(bank.read(0)[..8], [1.0, 1.0, 1.0, 1.0, 0.5, 0.0, 0.0, 0.0]);
        let writes = |bank: &mut crate::shader_gpu::tests::Bank, frame: &RenderFrame| {
            let before = bank.shaders.stats.value_uploads;
            bank.shaders.show(&queue, &frame.shaders, &frame.materials);
            bank.shaders.stats.value_uploads - before
        };
        assert_eq!(writes(&mut bank, &frame), 0);
        frame
            .set_material_parameter("sign", "power", &[3.0])
            .unwrap();
        assert_eq!(writes(&mut bank, &frame), 1);
        assert_eq!(writes(&mut bank, &frame), 0);
        assert_eq!(bank.read(1)[4], 3.0);
        assert_eq!(bank.read(0)[4], 0.5);
        frame.set_material_tint("lamp", [0.25; 4]).unwrap();
        assert_eq!(writes(&mut bank, &frame), 1);
        assert_eq!(bank.read(0)[..5], [0.25, 0.25, 0.25, 0.25, 0.5]);
        // Another book is not touched by the values of this one.
        let other = run(world()).render_frame();
        assert_eq!(writes(&mut bank, &other), 0);
        assert_eq!(bank.read(1)[4], 3.0);
        frame.materials = FrameMaterials::default();
        assert_eq!(writes(&mut bank, &frame), 2);
        assert_eq!(bank.read(1)[4], 1.0);
        assert_eq!(bank.read(0)[..5], [1.0, 1.0, 1.0, 1.0, 0.5]);
        // A new book is uploaded as authored: what is changed has to be written again.
        frame
            .set_material_parameter("sign", "power", &[3.0])
            .unwrap();
        writes(&mut bank, &frame);
        frame.shaders = other.shaders.clone();
        bank.shaders
            .prepare(&device, &queue, &frame.shaders)
            .unwrap();
        assert_eq!(bank.read(1)[4], 1.0);
        assert_eq!(writes(&mut bank, &frame), 1);
        assert_eq!(bank.read(1)[4], 3.0);
    }
}
