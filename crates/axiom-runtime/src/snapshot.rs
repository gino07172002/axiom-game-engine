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
    pub lights_local: usize,
    pub lights_dropped: usize,
}

impl CameraScript {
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
}
