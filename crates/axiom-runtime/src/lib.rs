// The editor discovery topic (editor/commands.rs) is one large serde_json::json! literal.
#![recursion_limit = "512"]
// Lets sources written against the public crate path (`axiom_runtime::...`) compile inside
// this crate's own unit tests (see `test_support`).
extern crate self as axiom_runtime;
pub mod animation;
pub mod app;
mod asset_reload;
mod audio;
pub mod audio_file;
pub mod audio_mix;
mod blended;
pub mod bound_ui;
pub mod branding;
pub mod bridge;
pub mod camera_rig;
pub mod character;
pub mod checkpoint;
pub mod collision;
pub mod content_hud;
mod editor;
pub mod events;
pub mod extension;
pub mod facing;
pub mod fsm;
pub mod gamepad;
pub mod gameplay;
pub mod geometry;
mod gpu_clock;
mod gpu_idle;
pub mod gpu_timing;
pub mod hdr;
pub mod hdr_build;
pub mod ibl;
mod input;
pub mod inspect_glb;
pub mod interact;
pub mod jobs;
pub mod lighting;
pub mod lightmap;
mod load_many;
pub(crate) mod loading;
pub mod marks;
pub mod material_values;
pub mod measure;
mod mesh_render;
pub mod mesh_style;
mod mesh_textures;
pub mod nameplate;
pub mod narrative;
pub mod nav_agent;
pub mod packaging;
pub mod path_follow;
pub mod physics;
pub(crate) mod play_bars;
pub mod plugin_hud;
pub mod postfx;
mod postfx_gpu;
pub mod presentation;
pub mod probe_reach;
pub mod render;
mod rooms;
pub mod scenario;
mod scene_behind;
mod screenshot;
mod settings_file;
pub mod shader;
mod shader_gpu;
pub mod shadow_local;
pub mod snapshot;
pub mod spatial_audio;
pub mod ssao;
pub mod static_mesh;
pub mod sun_levels;
mod texture_jobs;
pub mod trigger;
pub mod tween;
pub mod ui;
pub mod ui_effects;
pub mod ui_host;
// The editor does not stand on it yet; see docs/plans/axiom-ui-migration/PLAN-M10.md.
#[cfg(test)]
#[allow(dead_code, unused_imports)]
mod ui_shell;
pub mod vfx;
pub mod vfx_gpu;
pub mod vram;
pub mod world;
mod world_scale;
pub mod writer;
pub use app::{run, run_lazy, RunMode, RunOptions};
pub use editor::validate_thumbnails_gpu;
pub use world::{ActionMap, WorldRuntime};
/// The engine core alone (no engine modules, no gameplay): see [`world::RuntimeRegistry::core`].
pub fn base_registry() -> world::RuntimeRegistry {
    world::RuntimeRegistry::core()
}
/// The neutral engine: core plus every generic engine module (animation, audio, input,
/// geometry, meshes, FSM, triggers, interaction, paths, tweens, navigation, physics, camera
/// rigs, nameplates, UI effects, VFX, post effects, shaders, image packages, editor topics).
/// No genre or demo plugin: a game adds the ones it needs with `try_add`/`with`.
pub fn standard_registry() -> world::RuntimeRegistry {
    let mut r = base_registry();
    register_standard_modules(&mut r);
    r
}
fn register_standard_modules(r: &mut world::RuntimeRegistry) {
    animation::register(r);
    audio::register(r);
    spatial_audio::register(r);
    input::register(r);
    geometry::register(r);
    static_mesh::register(r);
    fsm::register(r);
    trigger::register(r);
    interact::register(r);
    path_follow::register(r);
    tween::register(r);
    nav_agent::register(r);
    physics::register(r);
    camera_rig::register(r);
    character::register(r);
    nameplate::register(r);
    ui_effects::register(r);
    vfx::register(r);
    postfx::register(r);
    shader::register(&mut r.authoring);
    r.authoring.package_resolvers.push(ibl::resolve_package);
    editor::register_topics(&mut r.authoring);
    r.authoring.verify_warnings.push(ui::verify_font_glyphs);
}
#[cfg(test)]
pub(crate) use test_support::official_registry as installed_registry;
/// Test-only composition for this crate's unit tests, which exercise the editor and runtime
/// on the official content: the same plugins as `axiom_official::official_registry()`,
/// compiled from the plugin crates' sources (a library cannot depend on a crate that depends
/// on it). Never part of a build that ships.
#[cfg(test)]
pub(crate) mod test_support {
    #[allow(dead_code, unused_imports)]
    #[path = "../../../plugins/action/src/lib.rs"]
    mod action;
    #[allow(dead_code, unused_imports)]
    #[path = "../../../plugins/combat/src/lib.rs"]
    mod combat;
    #[allow(dead_code, unused_imports)]
    #[path = "../../../plugins/fps/src/lib.rs"]
    mod fps;
    #[allow(dead_code, unused_imports)]
    #[path = "../../../plugins/rhythm/src/lib.rs"]
    mod rhythm;
    #[allow(dead_code, unused_imports)]
    #[path = "../../../plugins/rts/src/lib.rs"]
    mod rts;
    #[allow(dead_code, unused_imports)]
    #[path = "../../../plugins/showcase/src/lib.rs"]
    mod showcase;
    #[allow(dead_code, unused_imports)]
    #[path = "../../../plugins/stats/src/lib.rs"]
    mod stats;
    pub(crate) fn official_registry() -> crate::world::RuntimeRegistry {
        let mut r = crate::standard_registry();
        r.try_add(stats::StatsPlugin).unwrap();
        r.try_add(fps::FpsPlugin).unwrap();
        r.try_add(rts::RtsPlugin).unwrap();
        r.try_add(action::ActionPlugin).unwrap();
        r.try_add(combat::CombatPlugin).unwrap();
        r.try_add(rhythm::RhythmPlugin).unwrap();
        r.try_add(showcase::ShowcasePlugin).unwrap();
        r
    }
}
