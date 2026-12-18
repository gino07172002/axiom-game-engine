//! Engine separation M1 (DEP-02, AI-01): the neutral `standard_registry` is the legacy
//! `installed_registry` minus gameplay, and every pack that needs no gameplay runs the same
//! on both.
use axiom_core::{ContentPackage, Diagnostic, World};
use axiom_runtime::world::{ActionMap, RuntimeRegistry, WorldRuntime};
use std::path::{Path, PathBuf};

const GAMEPLAY: [&str; 6] = ["fps", "rts", "action", "combat", "rhythm", "showcase"];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load(pack: &Path, registry: &RuntimeRegistry) -> World {
    ContentPackage::load(pack, &registry.authoring)
        .unwrap()
        .world
}

#[test]
fn standard_registry_has_no_gameplay_and_is_a_subset_of_the_legacy_one() {
    let standard = axiom_runtime::standard_registry();
    let legacy = axiom_official::installed_registry();
    let a = &standard.authoring;
    for id in GAMEPLAY {
        assert!(!a.capabilities.contains_key(id), "capability {id}");
        assert!(!a.topics.contains_key(id), "topic {id}");
    }
    let owned = |capability: &str| GAMEPLAY.contains(&capability);
    assert!(a.components.values().all(|d| !owned(&d.capability)));
    assert!(a.resources.values().all(|d| !owned(&d.capability)));
    assert!(a.actions.values().all(|d| !owned(&d.capability)));
    assert!(a.systems.values().all(|d| !owned(&d.capability)));
    assert!(standard
        .factories
        .keys()
        .all(|id| !GAMEPLAY.iter().any(|g| id.starts_with(&format!("{g}.")))));
    // Same descriptors where both have an entry.
    let l = &legacy.authoring;
    for (id, v) in &a.capabilities {
        assert_eq!(l.capabilities.get(id), Some(v), "capability {id}");
    }
    for (id, d) in &a.components {
        assert_eq!(l.components[id].schema, d.schema, "component {id}");
    }
    for (id, d) in &a.resources {
        assert_eq!(l.resources[id].schema, d.schema, "resource {id}");
    }
    for (id, d) in &a.actions {
        assert_eq!(l.actions[id].schema, d.schema, "action {id}");
    }
    for (id, d) in &a.systems {
        // `after` may name gameplay systems that standard worlds never schedule.
        assert_eq!(l.systems[id].phase, d.phase, "system {id}");
        assert_eq!(l.systems[id].capability, d.capability, "system {id}");
    }
    for id in standard.factories.keys() {
        assert!(legacy.factories.contains_key(id), "factory {id}");
    }
    assert_eq!(
        a.topics
            .keys()
            .filter(|t| !l.topics.contains_key(*t))
            .count(),
        0
    );
}

#[test]
fn base_registry_is_the_core_alone() {
    let base = axiom_runtime::base_registry();
    assert_eq!(
        base.factories.keys().collect::<Vec<_>>(),
        vec!["behavior.execute", "motion.integrate"]
    );
    assert!(base.authoring.topics.contains_key("plugins"));
    let empty = load(&root().join("content/empty"), &base);
    let mut runtime = WorldRuntime::new(empty, 1, base).unwrap();
    runtime.step(&ActionMap::default());
    assert_eq!(runtime.state().tick, 1);
}

/// Every content pack whose capabilities the neutral registry provides runs identically
/// (same state hash after 240 fixed steps) on the neutral and on the legacy registry; packs
/// that need gameplay are refused by the neutral one with `missing_capability`.
#[test]
fn neutral_packs_run_identically_and_gameplay_packs_are_refused() {
    let standard = axiom_runtime::standard_registry();
    let legacy = axiom_official::installed_registry();
    let mut neutral = vec![];
    let mut refused = vec![];
    let mut packs: Vec<_> = std::fs::read_dir(root().join("content"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("world.json").exists())
        .collect();
    packs.sort();
    for pack in packs {
        let name = pack.file_name().unwrap().to_string_lossy().into_owned();
        let Ok(package) = ContentPackage::load(&pack, &legacy.authoring) else {
            // Not a loadable committed pack in this checkout (e.g. an untracked work in
            // progress); nothing to compare.
            continue;
        };
        let world = package.world;
        let gameplay = world
            .capabilities
            .keys()
            .any(|c| !standard.authoring.capabilities.contains_key(c));
        // Components a plugin owns (core.health since ADR-SEP-04) also need that plugin.
        let owned = world
            .entities
            .iter()
            .flat_map(|e| e.components.keys())
            .chain(world.prefabs.values().flat_map(|p| p.components.keys()))
            .find(|c| {
                !standard.authoring.components.contains_key(*c)
                    && !world.component_schemas.contains_key(*c)
            })
            .cloned();
        if let (false, Some(component)) = (gameplay, &owned) {
            let error = WorldRuntime::new(world, 1, standard.clone())
                .err()
                .unwrap_or_else(|| panic!("{name} uses {component} but built"));
            assert!(
                format!("{error:#}").contains(component.as_str()),
                "{name}: {error:#}"
            );
            refused.push(name);
            continue;
        }
        if gameplay {
            let error = WorldRuntime::new(world, 1, standard.clone())
                .err()
                .unwrap_or_else(|| panic!("{name} needs gameplay but built"));
            let code = error
                .chain()
                .find_map(|e| e.downcast_ref::<Diagnostic>())
                .map(|d| d.code.clone());
            assert_eq!(
                code.as_deref(),
                Some("missing_capability"),
                "{name}: {error:#}"
            );
            refused.push(name);
            continue;
        }
        let run = |registry: RuntimeRegistry| {
            let mut r = WorldRuntime::new(world.clone(), 1, registry).unwrap();
            for _ in 0..240 {
                r.step(&ActionMap::default());
            }
            axiom_runtime::scenario::state_hash(&r).unwrap()
        };
        assert_eq!(run(standard.clone()), run(legacy.clone()), "{name}");
        neutral.push(name);
    }
    assert!(neutral.contains(&"empty".to_owned()), "{neutral:?}");
    assert!(refused.contains(&"fps".to_owned()), "{refused:?}");
    eprintln!("neutral: {neutral:?}\nneeds gameplay: {refused:?}");
}

/// Separation M2/M3: no gameplay is part of `axiom-runtime`; the official host adds every
/// official genre as a versioned plugin.
#[test]
fn official_host_adds_every_genre_as_a_plugin() {
    let official = axiom_official::official_registry();
    // M3: the former built-in genres are plugins too, registered in their old order.
    assert_eq!(
        official.plugins,
        [
            "axiom.stats",
            "axiom.fps",
            "axiom.rts",
            "axiom.action",
            "axiom.combat",
            "axiom.rhythm",
            "axiom.showcase"
        ]
    );
    let installed = &official.authoring.topics["plugins"]["installed"];
    assert_eq!(
        installed["axiom.combat"]["provides"]["extensions"],
        serde_json::json!(["combat"])
    );
    let topic = &official.authoring.topics["plugins"]["installed"];
    assert_eq!(
        topic["axiom.rhythm"]["provides"]["capabilities"],
        serde_json::json!(["rhythm"])
    );
    assert_eq!(
        topic["axiom.showcase"]["provides"]["capabilities"],
        serde_json::json!(["showcase"])
    );
    assert_eq!(topic["axiom.rhythm"]["version"], env!("CARGO_PKG_VERSION"));
}
