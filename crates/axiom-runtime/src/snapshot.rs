//! Batch multi-angle camera snapshot script (`axiom snapshot --camera-script`, G-05).
//!
//! Boots the GPU once and executes a sequence of shots in a single hidden-window run,
//! switching cameras, active scenes, hidden entities, runtime commands and debug overlays
//! without copying packs or cold-starting per screenshot.
use crate::presentation::DebugOverlay;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// What a shot waits for before it is taken.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wait {
    /// `wait_frames` frames.
    #[default]
    Frames,
    /// Until nothing is being built, loaded or baked and lights, environment and the look of the
    /// meshes have stayed the same for [`SETTLED_FRAMES`]; `wait_frames` (else
    /// [`SETTLED_LIMIT`]) at most. What moves or plays an animation is not waited for.
    Settled,
}
pub const SETTLED_FRAMES: u32 = 3;
pub const SETTLED_LIMIT: u32 = 300;

/// How long the picture of a shot has been the same.
#[derive(Debug, Default)]
pub(crate) struct Settling {
    look: Option<u64>,
    same: u32,
}
impl Settling {
    /// A frame was drawn; `busy`: something of it was not ready.
    pub(crate) fn drawn(&mut self, look: u64, busy: bool) {
        let same = self.look.replace(look) == Some(look) && !busy;
        self.same = if same { self.same + 1 } else { 0 };
    }
    /// Whether a frame that looks like this one, not drawn yet, goes on with that. `busy`: it
    /// is on its way to another look.
    pub(crate) fn settled(&self, look: u64, busy: bool) -> bool {
        self.same >= SETTLED_FRAMES && self.look == Some(look) && !busy
    }
}

/// What light, environment, camera and material changes leave a trace in; not where things are.
pub(crate) fn look(frame: &crate::presentation::RenderFrame) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let h = &mut DefaultHasher::new();
    let world = crate::ibl::frame_world_signature(frame);
    (world.scene, world.sky).hash(h);
    for light in &frame.scene_lights {
        crate::ibl::hash_scene_light(light, h);
    }
    for view in &frame.views {
        for v in view
            .eye
            .to_array()
            .into_iter()
            .chain(view.forward.to_array())
        {
            v.to_bits().hash(h);
        }
    }
    // Also those that no mesh in the frame uses: a strict capture needs their atlases.
    for weight in frame.lightmaps.weights.iter() {
        weight.value.to_bits().hash(h);
    }
    for (index, values) in frame.materials.iter() {
        index.hash(h);
        values.hash(h);
    }
    frame.cube_materials.hash(h);
    frame.instances.len().hash(h);
    for cube in &frame.instances {
        (
            cube.color.map(f32::to_bits),
            cube.material.map(f32::to_bits),
        )
            .hash(h);
    }
    for mesh in &frame.meshes {
        (&mesh.id, &mesh.material, mesh.hidden).hash(h);
        crate::presentation::surface_params(mesh.surface)
            .map(f32::to_bits)
            .hash(h);
        if let Some(lightmap) = &mesh.lightmap {
            for layer in &lightmap.layers {
                (&layer.path, layer.scale_offset.map(f32::to_bits)).hash(h);
                (layer.intensity.to_bits(), layer.weight).hash(h);
            }
            lightmap.ambient.hash(h);
        }
    }
    h.finish()
}

fn default_wait() -> u32 {
    4
}
fn default_fov() -> f32 {
    55.0
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CameraScript {
    #[serde(default = "default_wait")]
    pub default_wait_frames: u32,
    #[serde(default)]
    pub wait: Wait,
    #[serde(default = "default_fov")]
    pub default_fov: f32,
    pub shots: Vec<CameraShot>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CameraShot {
    pub name: String,
    #[serde(default)]
    pub out: Option<PathBuf>,
    #[serde(alias = "position")]
    pub eye: [f32; 3],
    #[serde(alias = "look_at")]
    pub target: [f32; 3],
    #[serde(default)]
    pub fov: Option<f32>,
    #[serde(default)]
    pub near: Option<f32>,
    #[serde(default)]
    pub far: Option<f32>,
    #[serde(default)]
    pub active_scenes: Option<Vec<String>>,
    #[serde(default)]
    pub hide_entities: Vec<String>,
    #[serde(default)]
    pub show_entities: Vec<String>,
    #[serde(default)]
    pub commands: Vec<Value>,
    #[serde(default)]
    pub debug_overlay: Option<DebugOverlay>,
    #[serde(default)]
    pub wait_frames: Option<u32>,
    /// Replaces the `wait` of the script.
    #[serde(default)]
    pub wait: Option<Wait>,
}

#[derive(Clone, Debug)]
pub struct CameraScriptRun {
    pub script: CameraScript,
    pub out_dir: PathBuf,
    pub default_overlay: DebugOverlay,
}

#[derive(Clone, Debug, Serialize)]
pub struct ShotResult {
    pub name: String,
    pub out: PathBuf,
    pub frames_waited: u32,
    /// Of a shot that waited for it: whether the picture settled within the limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settled: Option<bool>,
    pub lights_local: usize,
    pub lights_dropped: usize,
}

impl CameraScript {
    pub(crate) fn wait(&self, shot: &CameraShot) -> (Wait, u32) {
        let wait = shot.wait.unwrap_or(self.wait);
        let frames = shot.wait_frames.unwrap_or(match wait {
            Wait::Frames => self.default_wait_frames,
            Wait::Settled => SETTLED_LIMIT,
        });
        (wait, frames)
    }
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("read camera script {}", path.display()))?;
        let script: Self = serde_json::from_str(&text)
            .with_context(|| format!("parse camera script {}", path.display()))?;
        script.validate()?;
        Ok(script)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.shots.is_empty() && self.shots.len() <= 256,
            "camera script must contain 1..=256 shots"
        );
        ensure!(
            self.default_wait_frames >= 1 && self.default_wait_frames <= 600,
            "default_wait_frames must be in 1..=600"
        );
        ensure!(
            self.default_fov.is_finite() && (10.0..=150.0).contains(&self.default_fov),
            "default_fov must be in 10..=150"
        );
        for (i, s) in self.shots.iter().enumerate() {
            ensure!(!s.name.is_empty(), "shot[{i}] name must not be empty");
            ensure!(
                s.eye.iter().all(|v| v.is_finite()) && s.target.iter().all(|v| v.is_finite()),
                "shot '{}' has non-finite eye/target",
                s.name
            );
            let dist_sq = (s.eye[0] - s.target[0]).powi(2)
                + (s.eye[1] - s.target[1]).powi(2)
                + (s.eye[2] - s.target[2]).powi(2);
            ensure!(
                dist_sq.is_finite() && dist_sq > 1e-8,
                "shot '{}' eye and target must be distinct",
                s.name
            );
            if let Some(fov) = s.fov {
                ensure!(
                    fov.is_finite() && (10.0..=150.0).contains(&fov),
                    "shot '{}' fov must be in 10..=150",
                    s.name
                );
            }
            if let Some(near) = s.near {
                ensure!(
                    near.is_finite() && (0.005..=100.0).contains(&near),
                    "shot '{}' near must be finite in 0.005..=100",
                    s.name
                );
            }
            if let Some(far) = s.far {
                let near = s.near.unwrap_or(0.05);
                ensure!(
                    far.is_finite() && far > near + 0.1 && far <= 100_000.0,
                    "shot '{}' far must be finite in (near + 0.1)..=100000",
                    s.name
                );
            }
            if let Some(w) = s.wait_frames {
                ensure!(
                    (1..=600).contains(&w),
                    "shot '{}' wait_frames must be in 1..=600",
                    s.name
                );
            }
        }
        Ok(())
    }
}

impl CameraScriptRun {
    pub fn shot_output_path(&self, shot: &CameraShot) -> PathBuf {
        match &shot.out {
            Some(p) if p.is_absolute() => p.clone(),
            Some(p) => self.out_dir.join(p),
            None => {
                let clean: String = shot
                    .name
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                self.out_dir.join(format!("{clean}.png"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_camera_script_with_aliases_and_defaults() {
        let json = r#"{
            "shots": [
                {"name": "front", "position": [0, 2, 5], "look_at": [0, 1, 0]},
                {"name": "iso", "eye": [4, 4, 4], "target": [0, 0, 0], "fov": 45, "wait_frames": 2}
            ]
        }"#;
        let script: CameraScript = serde_json::from_str(json).unwrap();
        script.validate().unwrap();
        assert_eq!(script.default_wait_frames, 4);
        assert_eq!(script.default_fov, 55.0);
        assert_eq!(script.shots.len(), 2);
        let run = CameraScriptRun {
            script,
            out_dir: PathBuf::from("out"),
            default_overlay: Default::default(),
        };
        assert_eq!(
            run.shot_output_path(&run.script.shots[0]),
            PathBuf::from("out/front.png")
        );
    }

    #[test]
    fn a_shot_waits_for_frames_or_until_the_picture_settles() {
        let json = r#"{
            "wait": "settled", "default_wait_frames": 9,
            "shots": [
                {"name": "a", "eye": [0, 2, 5], "target": [0, 1, 0]},
                {"name": "b", "eye": [0, 2, 5], "target": [0, 1, 0], "wait_frames": 40},
                {"name": "c", "eye": [0, 2, 5], "target": [0, 1, 0], "wait": "frames"}
            ]
        }"#;
        let script: CameraScript = serde_json::from_str(json).unwrap();
        let waits: Vec<_> = script.shots.iter().map(|s| script.wait(s)).collect();
        assert_eq!(
            waits,
            [
                (Wait::Settled, SETTLED_LIMIT),
                (Wait::Settled, 40),
                (Wait::Frames, 9)
            ]
        );

        let mut settling = Settling::default();
        let mut after = |look, busy| {
            settling.drawn(look, busy);
            settling.settled(look, false)
        };
        // A light fades (1 to 3), then a probe is still to be baked, then nothing happens.
        for (look, busy) in [(1, false), (2, false), (3, false), (3, true)] {
            assert!(!after(look, busy));
        }
        assert_eq!([0; 4].map(|_| after(3, false)), [false, false, true, true]);
        assert!(!settling.settled(3, true), "a fade begins");
        assert!(!settling.settled(4, false), "the next frame changes");
        settling.drawn(4, false);
        assert!(!settling.settled(4, false), "it changed again");
    }

    #[test]
    fn the_look_of_a_frame_follows_its_light_and_not_what_moves() {
        let registry = crate::world::RuntimeRegistry::core();
        let world = axiom_core::World::empty("look");
        let runtime = crate::world::WorldRuntime::new(&world, 1, registry).unwrap();
        let mut frame = runtime.render_frame();
        frame.instances = vec![crate::presentation::Instance::new(
            glam::Mat4::IDENTITY,
            [1.0; 3],
            0.0,
            false,
        )];
        let before = look(&frame);
        frame.instances[0].model[3][0] = 2.0;
        frame.tick += 1;
        assert_eq!(look(&frame), before);
        frame.instances[0].color[0] = 0.5;
        assert_ne!(look(&frame), before);
        frame.instances[0].color[0] = 1.0;
        frame.environment.ambient = Some(axiom_core::Ambient::Sky { intensity: 0.5 });
        assert_ne!(look(&frame), before);
    }
}
