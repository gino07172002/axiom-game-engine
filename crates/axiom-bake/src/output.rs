//! The package that is written: a copy of the source with its maps and what refers to them.
use crate::{
    model::Model,
    scene::{Lamp, Light, Target},
    Baked,
};
use anyhow::{ensure, Context, Result};
use axiom_core::{ContentPackage, PackageManifest};
use axiom_runtime::{world::RuntimeRegistry, WorldRuntime};
use serde_json::{json, Map, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Largest world a package may have.
const WORLD_BYTES: usize = 4 * 1024 * 1024;

pub struct Output {
    pack: PathBuf,
    out: PathBuf,
    /// Relative to the package.
    world_path: PathBuf,
    world: Value,
}

/// The folder as long as it is not finished. Gone when dropped.
struct Partial(PathBuf);
impl Drop for Partial {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir(to).with_context(|| format!("create {}", to.display()))?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy(&source, &target)?;
        } else {
            ensure!(kind.is_file(), "{} is a link", source.display());
            fs::copy(&source, &target).with_context(|| format!("copy {}", source.display()))?;
        }
    }
    Ok(())
}

fn file_of(map: &str) -> String {
    format!("lightmaps/{map}.hdr")
}

/// The object at `key` of `value`, made when there is none.
fn object<'a>(value: &'a mut Value, key: &str) -> Result<&'a mut Map<String, Value>> {
    let parent = value
        .as_object_mut()
        .context("world.json: an object is missing")?;
    let child = parent.entry(key).or_insert_with(|| json!({}));
    child
        .as_object_mut()
        .with_context(|| format!("world.json: {key} is not an object"))
}

impl Output {
    pub fn prepare(pack: &Path, out: &Path) -> Result<Self> {
        let pack = pack
            .canonicalize()
            .with_context(|| format!("package {}", pack.display()))?;
        ensure!(
            fs::symlink_metadata(out).is_err(),
            "{} exists already: name a new folder",
            out.display()
        );
        let name = out.file_name().context("out must name a folder")?;
        let parent = match out.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let parent = parent
            .canonicalize()
            .with_context(|| format!("folder of {}", out.display()))?;
        ensure!(
            !parent.starts_with(&pack),
            "out must not be inside of the package"
        );
        let read = |path: &Path| {
            fs::read_to_string(path).with_context(|| format!("read {}", path.display()))
        };
        let manifest: PackageManifest = serde_json::from_str(&read(&pack.join("manifest.json"))?)?;
        let world_path = PathBuf::from(manifest.world);
        let world = serde_json::from_str(&read(&pack.join(&world_path))?)?;
        Ok(Self {
            out: parent.join(name),
            pack,
            world_path,
            world,
        })
    }

    fn entity(&self, id: &str) -> Option<&Value> {
        let entities = self.world.get("entities")?.as_array()?;
        entities.iter().find(|e| e["id"] == id)
    }

    /// The path of a model in the package.
    fn inside<'a>(&self, model: &'a Model) -> Result<&'a Path> {
        model.path.strip_prefix(&self.pack).with_context(|| {
            format!(
                "{} needs a TEXCOORD_1, and is not in the package",
                model.path.display()
            )
        })
    }

    /// Whether what is baked can be written, before it is.
    pub fn check(
        &self,
        map: &str,
        targets: &[Target],
        models: &[Model],
        light: &Light,
        direct: bool,
    ) -> Result<()> {
        for model in models {
            self.inside(model)?;
        }
        let lamps = light.ids.iter().filter(|_| direct);
        for id in targets.iter().map(|t| &t.id).chain(lamps) {
            let entity = self.entity(id).with_context(|| {
                format!(
                    "{id} is not in {}: a package it depends on has it",
                    self.world_path.display()
                )
            })?;
            let prefab = entity["prefab"].as_str().unwrap_or_default();
            ensure!(
                self.world["prefabs"][prefab]["components"]["render.lightmap"].is_null(),
                "{id}: its prefab '{prefab}' has a render.lightmap, which would mix with the new one"
            );
        }
        let names = |lightmap: &Value| {
            let layers = lightmap["layers"].as_array();
            lightmap["map"] == map || layers.is_some_and(|l| l.iter().any(|l| l["map"] == map))
        };
        for entity in self.world["entities"].as_array().into_iter().flatten() {
            let target = targets.iter().any(|t| entity["id"] == t.id);
            ensure!(
                target || !names(&entity["components"]["render.lightmap"]),
                "{} shows the map '{map}' and is not a target: name another map",
                entity["id"]
            );
        }
        let file = file_of(map);
        let known = &self.world["resources"]["render.lightmaps"]["maps"][map]["path"];
        ensure!(
            *known == file || !self.pack.join(&file).exists(),
            "the package has a {file} already: name another map"
        );
        Ok(())
    }

    /// The world with the map `map` on the targets.
    fn world(
        &self,
        map: &str,
        targets: &[Target],
        baked: &Baked,
        off: &[(&String, &Lamp)],
    ) -> Result<Value> {
        let mut world = self.world.clone();
        let resources = object(&mut world, "resources")?;
        let lightmaps = (resources.entry("render.lightmaps")).or_insert_with(|| json!({}));
        object(lightmaps, "maps")?.insert(map.into(), json!({"path": file_of(map)}));
        let entities = world["entities"].as_array_mut();
        for entity in entities.into_iter().flatten() {
            let target = targets.iter().position(|t| entity["id"] == t.id);
            let lamp = off.iter().find(|(id, _)| entity["id"] == id.as_str());
            if target.is_none() && lamp.is_none() {
                continue;
            }
            let components = object(entity, "components")?;
            if let Some(i) = target {
                let rect = baked.rects[i].scale_offset(baked.width, baked.height);
                let lightmap = json!({"map": map, "scale_offset": rect});
                components.insert("render.lightmap".into(), lightmap);
            }
            if let Some((_, lamp)) = lamp {
                let light = (components.entry("render.light")).or_insert_with(|| json!({}));
                let light = light.as_object_mut().context("render.light")?;
                if matches!(lamp, Lamp::Sun(..)) {
                    // A world without a directional light gets the built-in one: it stays, dark.
                    light.insert("intensity".into(), json!(0));
                    light.insert("shadows".into(), json!(false));
                } else {
                    light.insert("enabled".into(), json!(false));
                }
            }
        }
        Ok(world)
    }

    /// Returns the models it changed.
    #[allow(clippy::too_many_arguments)]
    pub fn write(
        &self,
        map: &str,
        image: &[u8],
        targets: &[Target],
        models: &[Model],
        baked: &Baked,
        light: &Light,
        direct: bool,
        registry: &RuntimeRegistry,
    ) -> Result<Vec<PathBuf>> {
        let lamps = light.ids.iter().zip(&light.lamps);
        let off: Vec<_> = lamps.filter(|_| direct).collect();
        let world = self.world(map, targets, baked, &off)?;
        let mut text = serde_json::to_string_pretty(&world)?;
        if text.len() > WORLD_BYTES {
            text = world.to_string();
        }
        let mut name = self.out.file_name().unwrap_or_default().to_os_string();
        name.push(".partial");
        let partial = self.out.with_file_name(name);
        ensure!(
            fs::symlink_metadata(&partial).is_err(),
            "{} is left from a bake that did not end: delete it",
            partial.display()
        );
        let partial = Partial(partial);
        copy(&self.pack, &partial.0)?;
        let file = partial.0.join(file_of(map));
        fs::create_dir_all(file.parent().context("lightmaps")?)?;
        fs::write(&file, image).with_context(|| format!("write {}", file.display()))?;
        fs::write(partial.0.join(&self.world_path), text)?;
        let mut changed = vec![];
        for model in models {
            let path = self.inside(model)?;
            fs::write(partial.0.join(path), &model.bytes)
                .with_context(|| format!("write {}", path.display()))?;
            changed.push(path.to_path_buf());
        }
        let package = ContentPackage::load(&partial.0, &registry.authoring);
        let package = package.context("the package written")?;
        if !changed.is_empty() {
            WorldRuntime::new(package.world, 1, registry.clone()).context("the models written")?;
        }
        fs::rename(&partial.0, &self.out)
            .with_context(|| format!("finish {}", self.out.display()))?;
        Ok(changed)
    }
}
