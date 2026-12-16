// The editor discovery topic (editor/commands.rs) is one large serde_json::json! literal.
#![recursion_limit = "512"]
pub mod action;
pub mod animation;
pub mod animation_demo;
pub mod app;
mod asset_reload;
mod audio;
pub mod audio_file;
pub mod audio_mix;
pub mod benchmark;
pub mod bound_ui;
pub mod branding;
pub mod bridge;
pub mod camera_rig;
pub mod checkpoint;
pub mod combat;
mod editor;
pub mod events;
pub mod facing;
pub mod fps;
pub mod fsm;
pub mod gamepad;
pub mod gameplay;
pub mod geometry;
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
pub mod measure;
mod mesh_render;
pub mod mesh_style;
pub mod nameplate;
pub mod narrative;
pub mod nav_agent;
pub mod packaging;
pub mod path_follow;
pub mod physics;
pub mod postfx;
mod postfx_gpu;
pub mod presentation;
pub mod render;
mod rhythm;
pub mod rts;
pub mod rts_stress;
pub mod scenario;
mod screenshot;
pub mod shader;
mod shader_gpu;
pub mod shadow_local;
pub mod showcase;
pub mod snapshot;
pub mod spatial_audio;
pub mod ssao;
pub mod static_mesh;
pub mod trigger;
pub mod tween;
pub mod ui;
pub mod ui_effects;
pub mod vfx;
pub mod vfx_gpu;
pub mod vram;
pub mod world;
pub mod writer;
pub use app::{run, RunMode, RunOptions};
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
    nameplate::register(r);
    ui_effects::register(r);
    vfx::register(r);
    postfx::register(r);
    shader::register(&mut r.authoring);
    r.authoring.package_resolvers.push(ibl::resolve_package);
    editor::register_topics(&mut r.authoring);
    r.authoring.verify_warnings.push(ui::verify_font_glyphs);
}
/// Legacy composition (transitional, see `docs/plans/engine-separation`): the standard
/// engine plus the official FPS, RTS, Action, Combat, Rhythm and Showcase modules that still
/// live in this crate. Registration order is the historical one, so content validated by
/// earlier builds sees the same validator order. New hosts should start from
/// [`standard_registry`] and add only the gameplay they need.
pub fn installed_registry() -> world::RuntimeRegistry {
    let mut r = world::RuntimeRegistry::core();
    fps::register(&mut r);
    rts::register(&mut r);
    animation::register(&mut r);
    audio::register(&mut r);
    spatial_audio::register(&mut r);
    input::register(&mut r);
    action::register(&mut r);
    combat::register(&mut r);
    rhythm::register(&mut r);
    geometry::register(&mut r);
    static_mesh::register(&mut r);
    fsm::register(&mut r);
    trigger::register(&mut r);
    interact::register(&mut r);
    path_follow::register(&mut r);
    tween::register(&mut r);
    nav_agent::register(&mut r);
    physics::register(&mut r);
    camera_rig::register(&mut r);
    nameplate::register(&mut r);
    ui_effects::register(&mut r);
    vfx::register(&mut r);
    postfx::register(&mut r);
    showcase::register(&mut r);
    shader::register(&mut r.authoring);
    r.authoring.package_resolvers.push(ibl::resolve_package);
    editor::register_topics(&mut r.authoring);
    r.authoring.verify_warnings.push(ui::verify_font_glyphs);
    r
}
