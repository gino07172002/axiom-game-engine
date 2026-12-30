//! The package that is written: a copy of the source with its maps and what refers to them.
use crate::{
    hdr,
    job::Layer,
    model::Model,
    scene::{Lamp, Light, Target},
    Places,
};
use anyhow::{ensure, Context, Result};
use axiom_core::{lightmap::MAX_LIGHTMAPS, ContentPackage, PackageManifest};
use axiom_runtime::{world::RuntimeRegistry, WorldRuntime};
use glam::Vec3;
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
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

/// Gives a new file or folder its name. Windows refuses that while a file in it is open: a
/// [`WorldRuntime`] goes on to decode the images of its world on a thread of its own after it is
/// gone, and other programs (virus scanners, indexers) look through new files.
pub fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match fs::rename(from, to) {
            Err(e) if cfg!(windows) && busy(&e) && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

fn busy(e: &std::io::Error) -> bool {
    // Access denied, and in use by another program.
    matches!(e.raw_os_error(), Some(5 | 32))
}

/// The folder as long as it is not finished. Gone when dropped.
struct Partial(PathBuf);
impl Drop for Partial {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.0);
        }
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

/// What is baked and where it goes.
pub struct Plan<'a> {
    pub layers: &'a [Layer],
    pub lights: &'a [Light],
    pub targets: &'a [Target],
    pub places: &'a Places,
    pub models: &'a [Model],
}

impl Plan<'_> {
    /// The maps by layer and page.
    fn maps(&self) -> impl Iterator<Item = (usize, usize, String)> + '_ {
        let pages = self.places.pages.len();
        (0..self.layers.len())
            .flat_map(move |layer| (0..pages).map(move |page| (layer, page)))
            .map(|(layer, page)| (layer, page, self.map(layer, page)))
    }

    fn map(&self, layer: usize, page: usize) -> String {
        let map = &self.layers[layer].map;
        match page {
            0 => map.clone(),
            _ => format!("{map}-{}", page + 1),
        }
    }

    /// The target whose light an entity shows.
    fn target(&self, id: &Value) -> Option<usize> {
        let shows = |t: &Target| *id == t.id || t.shared.iter().any(|s| *id == *s);
        self.targets.iter().position(shows)
    }

    /// Lamps with their direct light in a map.
    fn off(&self) -> impl Iterator<Item = (&String, &Lamp)> {
        let direct = self.lights.iter().filter(|l| l.direct);
        direct.flat_map(|l| l.ids.iter().zip(&l.lamps))
    }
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
    pub fn inside<'a>(&self, model: &'a Model) -> Result<&'a Path> {
        model.path.strip_prefix(&self.pack).with_context(|| {
            format!(
                "{} needs a TEXCOORD_1, and is not in the package",
                model.path.display()
            )
        })
    }

    /// Whether what is baked can be written, before it is.
    pub fn check(&self, plan: &Plan) -> Result<()> {
        for model in plan.models {
            self.inside(model)?;
        }
        // Light in two layers that both show is there twice; weights can show one at a time.
        let layers: Vec<_> = plan.layers.iter().zip(plan.lights).collect();
        for (i, (layer, light)) in layers.iter().enumerate() {
            for (other, theirs) in &layers[..i] {
                if layer.weight.is_some() && other.weight.is_some() {
                    continue;
                }
                let both = light.ids.iter().find(|id| theirs.ids.contains(id));
                let both = both.map(String::as_str);
                let sky = layer.environment && other.environment;
                if let Some(what) = both.or(sky.then_some("the environment")) {
                    anyhow::bail!(
                        "the layers '{}' and '{}' both have the light of {what}: give both a weight, or it is there twice",
                        other.map,
                        layer.map
                    );
                }
            }
        }
        let targets = (plan.targets.iter()).flat_map(|t| std::iter::once(&t.id).chain(&t.shared));
        for id in targets.chain(plan.off().map(|(id, _)| id)) {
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
        let known = &self.world["resources"]["render.lightmaps"]["maps"];
        let maps: BTreeSet<String> = plan.maps().map(|(_, _, map)| map).collect();
        ensure!(
            maps.len() == plan.maps().count(),
            "two layers would have the same map: give them other names"
        );
        let old = known.as_object().into_iter().flat_map(|m| m.keys());
        let count = maps.len() + old.filter(|m| !maps.contains(*m)).count();
        ensure!(
            count <= MAX_LIGHTMAPS,
            "the world would have {count} lightmaps, more than {MAX_LIGHTMAPS}"
        );
        for map in &maps {
            let names = |lightmap: &Value| {
                let layers = lightmap["layers"].as_array();
                lightmap["map"] == **map
                    || layers.is_some_and(|l| l.iter().any(|l| l["map"] == **map))
            };
            for entity in self.world["entities"].as_array().into_iter().flatten() {
                ensure!(
                    plan.target(&entity["id"]).is_some()
                        || !names(&entity["components"]["render.lightmap"]),
                    "{} shows the map '{map}' and is not a target: name another map",
                    entity["id"]
                );
            }
            let file = file_of(map);
            ensure!(
                known[map]["path"] == file || !self.pack.join(&file).exists(),
                "the package has a {file} already: name another map"
            );
        }
        Ok(())
    }

    /// The world with the new maps on the targets.
    fn world(&self, plan: &Plan) -> Result<Value> {
        let mut world = self.world.clone();
        let resources = object(&mut world, "resources")?;
        let lightmaps = (resources.entry("render.lightmaps")).or_insert_with(|| json!({}));
        let maps = object(lightmaps, "maps")?;
        for (_, _, map) in plan.maps() {
            let file = file_of(&map);
            maps.insert(map, json!({"path": file}));
        }
        for weight in plan.layers.iter().filter_map(|l| l.weight.as_ref()) {
            let weights = object(lightmaps, "weights")?;
            // At once when it is turned on: its image stays loaded.
            (weights.entry(weight)).or_insert_with(|| json!({"value": 1, "keep": true}));
        }
        let entities = world["entities"].as_array_mut();
        for entity in entities.into_iter().flatten() {
            let target = plan.target(&entity["id"]);
            let lamp = plan.off().find(|(id, _)| entity["id"] == id.as_str());
            if target.is_none() && lamp.is_none() {
                continue;
            }
            let components = object(entity, "components")?;
            if let Some(i) = target {
                components.insert("render.lightmap".into(), lightmap(plan, i));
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

    /// Writes the package with `images` by layer and page, and says which maps it has.
    pub fn write(
        &self,
        plan: &Plan,
        images: &[Vec<Vec<Vec3>>],
        registry: &RuntimeRegistry,
    ) -> Result<Vec<Value>> {
        let world = self.world(plan)?;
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
        let mut partial = Partial(partial);
        copy(&self.pack, &partial.0)?;
        fs::create_dir_all(partial.0.join("lightmaps"))?;
        let mut maps = vec![];
        for (layer, page, map) in plan.maps() {
            let (width, height) = plan.places.pages[page];
            let image = hdr::encode(&images[layer][page], width, height)?;
            let file = partial.0.join(file_of(&map));
            fs::write(&file, &image).with_context(|| format!("write {}", file.display()))?;
            maps.push(json!({"id": map, "width": width, "height": height, "bytes": image.len()}));
        }
        fs::write(partial.0.join(&self.world_path), text)?;
        for model in plan.models {
            let path = self.inside(model)?;
            fs::write(partial.0.join(path), &model.bytes)
                .with_context(|| format!("write {}", path.display()))?;
        }
        let package = ContentPackage::load(&partial.0, &registry.authoring);
        let package = package.context("the package written")?;
        if !plan.models.is_empty() {
            WorldRuntime::new(package.world, 1, registry.clone()).context("the models written")?;
        }
        if let Err(e) = rename(&partial.0, &self.out) {
            // It took long to make.
            let whole = std::mem::take(&mut partial.0);
            return Err(e).with_context(|| {
                let (whole, out) = (whole.display(), self.out.display());
                format!("the package is complete in {whole}, but cannot be renamed to {out}")
            });
        }
        Ok(maps)
    }
}

/// `render.lightmap` of the target `i`.
fn lightmap(plan: &Plan, i: usize) -> Value {
    let (page, rect) = plan.places.rects[i];
    let (width, height) = plan.places.pages[page];
    let place = rect.scale_offset(width, height);
    let mut layers = (plan.layers.iter().enumerate()).map(|(layer, about)| {
        let mut value = json!({"map": plan.map(layer, page), "scale_offset": place});
        if let Some(weight) = &about.weight {
            value["weight"] = json!(weight);
        }
        value
    });
    let mut first = layers.next().unwrap_or_default();
    let rest: Vec<_> = layers.collect();
    if !rest.is_empty() {
        first["layers"] = json!(rest);
    }
    first
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn a_folder_with_an_open_file_gets_its_name_when_it_is_closed() {
        let root = std::env::temp_dir().join(format!("axiom-bake-rename-{}", std::process::id()));
        let (from, to) = (root.join("from"), root.join("to"));
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("model"), "it").unwrap();
        let mut options = fs::OpenOptions::new();
        // Nobody else may move it.
        let open = (options.read(true).share_mode(1))
            .open(from.join("model"))
            .unwrap();
        assert!(busy(&fs::rename(&from, &to).unwrap_err()));
        let reader = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(open);
        });
        rename(&from, &to).unwrap();
        reader.join().unwrap();
        assert_eq!(fs::read(to.join("model")).unwrap(), b"it");
        // What is not in the way for a moment is told at once.
        let started = Instant::now();
        assert!(rename(&from, &to).is_err());
        fs::create_dir(&from).unwrap();
        assert!(rename(&from, &to).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        fs::remove_dir_all(&root).unwrap();
    }
}
