//! `bake.json`: what the world itself does not say about its lightmaps.
use anyhow::{ensure, Context, Result};
use axiom_core::lightmap::MAX_LIGHTMAP_LAYERS;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    #[serde(default = "texels_per_meter")]
    pub texels_per_meter: f32,
    /// Rays that leave each texel.
    #[serde(default = "samples")]
    pub samples: u32,
    /// Surfaces the light is thrown back by on its way.
    #[serde(default = "bounces")]
    pub bounces: u32,
    /// Smooth the noise that few rays leave.
    #[serde(default = "yes")]
    pub denoise: bool,
    /// Entities that get a lightmap. As in every list of entities here, `*` stands for any text.
    pub targets: Vec<String>,
    /// Entities that are not there for the bake.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Groups of entities with the same mesh that show the light of the first, to save room.
    #[serde(default)]
    pub shared: Vec<Vec<String>>,
    pub layers: Vec<Layer>,
}

/// Light that goes into one map.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    /// ID in `render.lightmaps`, and the name of the file. What does not fit goes into `<map>-2`
    /// and so on.
    pub map: String,
    /// The weight of `render.lightmaps` that turns the layer on and off.
    #[serde(default)]
    pub weight: Option<String>,
    /// The ambient light or the sky of the world.
    #[serde(default)]
    pub environment: bool,
    #[serde(default)]
    pub lights: Vec<String>,
    /// Also what comes straight from the lights. They are off in the world that is written, as
    /// they would light everything twice.
    #[serde(default)]
    pub direct: bool,
}

fn texels_per_meter() -> f32 {
    16.0
}
fn samples() -> u32 {
    64
}
fn yes() -> bool {
    true
}
fn bounces() -> u32 {
    4
}

impl Job {
    pub fn parse(text: &str) -> Result<Self> {
        let job: Self = serde_json::from_str(text).context("bake job")?;
        job.validate()?;
        Ok(job)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            (0.1..=1024.0).contains(&self.texels_per_meter),
            "texels_per_meter must be 0.1..1024"
        );
        ensure!(
            (1..=16384).contains(&self.samples),
            "samples must be 1..16384"
        );
        ensure!(self.bounces <= 16, "bounces must be 0..16");
        ensure!(!self.targets.is_empty(), "targets names no entity");
        ensure!(
            (1..=MAX_LIGHTMAP_LAYERS).contains(&self.layers.len()),
            "a job has 1..{MAX_LIGHTMAP_LAYERS} layers (got {})",
            self.layers.len()
        );
        ensure!(
            self.shared.iter().all(|group| !group.is_empty()),
            "shared has an empty group"
        );
        for (i, layer) in self.layers.iter().enumerate() {
            ensure!(
                self.layers[..i].iter().all(|l| l.map != layer.map),
                "two layers have the map '{}'",
                layer.map
            );
            ensure!(
                layer
                    .weight
                    .as_ref()
                    .is_none_or(|w| (1..=64).contains(&w.len())),
                "layer '{}': weight must be a name of 1..64 bytes",
                layer.map
            );
            let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
            ensure!(
                (1..=64).contains(&layer.map.len()) && layer.map.chars().all(plain),
                "map '{}' must be 1..64 letters, digits, - or _",
                layer.map
            );
            ensure!(
                layer.environment || !layer.lights.is_empty(),
                "layer '{}' has no light: name lights or set environment",
                layer.map
            );
            ensure!(
                !layer.direct || !layer.lights.is_empty(),
                "layer '{}': direct needs lights",
                layer.map
            );
        }
        Ok(())
    }
}

/// Whether `text` is `pattern`, in which `*` stands for any text.
pub fn matches(pattern: &str, text: &str) -> bool {
    let Some((head, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let Some(mut text) = text.strip_prefix(head) else {
        return false;
    };
    let mut parts: Vec<&str> = rest.split('*').collect();
    let tail = parts.pop().unwrap_or_default();
    for part in parts {
        let Some(at) = text.find(part) else {
            return false;
        };
        text = &text[at + part.len()..];
    }
    text.ends_with(tail)
}

/// The `ids` that `patterns` name, in the order of `ids`. A pattern that names none is an error.
pub fn select<'a>(
    what: &str,
    patterns: &[String],
    ids: impl Iterator<Item = &'a str> + Clone,
) -> Result<Vec<&'a str>> {
    for pattern in patterns {
        ensure!(
            ids.clone().any(|id| matches(pattern, id)),
            "{what} '{pattern}' names nothing that is there"
        );
    }
    Ok(ids
        .filter(|id| patterns.iter().any(|p| matches(p, id)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_star_stands_for_any_text() {
        for (pattern, text, yes) in [
            ("chair", "chair", true),
            ("chair", "chair-1", false),
            ("chair-*", "chair-1", true),
            ("chair-*", "a-chair-1", false),
            ("*", "", true),
            ("*-lamp", "hall-lamp", true),
            ("*-lamp", "hall-lamp-2", false),
            ("a*b*c", "a-b-b-c", true),
            ("a*b*c", "a-c-b", false),
            ("ab*ba", "aba", false),
        ] {
            assert_eq!(matches(pattern, text), yes, "{pattern} {text}");
        }
        let ids = ["b", "a1", "a2"];
        let named = |p: &[&str]| {
            let p: Vec<String> = p.iter().map(|p| p.to_string()).collect();
            select("target", &p, ids.into_iter()).map_err(|e| e.to_string())
        };
        assert_eq!(named(&["a*", "a1", "b"]).unwrap(), ["b", "a1", "a2"]);
        assert_eq!(
            named(&["a*", "c"]).unwrap_err(),
            "target 'c' names nothing that is there"
        );
    }

    #[test]
    fn jobs_that_make_no_sense_are_refused() {
        let job = |change: &str| {
            let base = r#"{"targets":["a"],"layers":[{"map":"m","environment":true}]}"#;
            let mut value: serde_json::Value = serde_json::from_str(base).unwrap();
            axiom_core::merge_json(&mut value, &serde_json::from_str(change).unwrap());
            Job::parse(&value.to_string()).map_err(|e| format!("{e:#}"))
        };
        let good = job("{}").unwrap();
        assert_eq!((good.samples, good.bounces), (64, 4));
        for (change, error) in [
            (r#"{"texels_per_meter":0}"#, "texels_per_meter"),
            (r#"{"samples":0}"#, "samples"),
            (r#"{"bounces":17}"#, "bounces"),
            (r#"{"targets":[]}"#, "targets"),
            (r#"{"target":["a"]}"#, "unknown field"),
            (r#"{"layers":[]}"#, "1..4 layers"),
            (r#"{"shared":[[]]}"#, "empty group"),
            (
                r#"{"layers":[{"map":"m","environment":true},{"map":"m","environment":true}]}"#,
                "two layers",
            ),
            (
                r#"{"layers":[{"map":"m","environment":true,"weight":""}]}"#,
                "weight must be",
            ),
            (
                r#"{"layers":[{"map":"../m","environment":true}]}"#,
                "letters",
            ),
            (r#"{"layers":[{"map":"m"}]}"#, "no light"),
            (
                r#"{"layers":[{"map":"m","environment":true,"direct":true}]}"#,
                "direct needs lights",
            ),
        ] {
            let refused = job(change).unwrap_err();
            assert!(refused.contains(error), "{change}: {refused}");
        }
    }
}
