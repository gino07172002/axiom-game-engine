//! Material inspector ▸ Shader source: the custom shader's WGSL surface code with line
//! numbers. Check validates the draft the way the engine does (`shader::validate_hook`, naga
//! parse + validate) on a background job (explicit, one at a time, cancellable, 10 s
//! watchdog, joined with a timeout when the editor goes away) and underlines the
//! line of a `line N, column M`. Apply writes the source (`ACL: shader ID source ".."`);
//! the world validator compiles it again on commit and refuses an invalid hook.
use super::{Action, Editor};
use crate::jobs::{Job, Outcome};
use axiom_core::{ops, World};
use serde_json::{json, Value};
use std::time::Duration;

#[path = "shader_panel.rs"]
mod panel;
pub(super) use panel::document;

const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
const JOIN_LIMIT: Duration = Duration::from_millis(500);

/// One validation message; `line` / `column` are 1-based in the hook (no location when the
/// error is not tied to a line, e.g. a missing `surface` function).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Issue {
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub message: String,
}

/// What a finished check found, for the source it checked.
#[derive(Clone, Debug)]
pub(crate) struct Checked {
    pub source: String,
    pub issues: Vec<Issue>,
    pub elapsed_ms: f64,
    pub state: &'static str,
}

#[derive(Default)]
pub(crate) struct ShaderUi {
    /// The custom shader under edit and its source as authored at load.
    pub shader: Option<String>,
    pub base: String,
    pub draft: String,
    /// The source `shader.draft` last put in `draft` (an agent's, replaceable again while
    /// nobody typed over it).
    pub remote: Option<String>,
    pub job: Option<Job<(String, Vec<Issue>, f64)>>,
    pub checked: Option<Checked>,
}

impl Drop for ShaderUi {
    fn drop(&mut self) {
        if let Some(job) = &mut self.job {
            job.shutdown(JOIN_LIMIT);
        }
    }
}

impl ShaderUi {
    pub fn observation(&self) -> Value {
        json!({
            "shader":self.shader,
            "dirty":self.draft != self.base,
            "running":self.job.as_ref().map(Job::observation),
            "checked":self.checked.as_ref().map(|c| json!({
                "state":c.state,
                "current":c.source == self.draft,
                "elapsed_ms":(c.elapsed_ms * 100.0).round() / 100.0,
                "issues":c.issues.iter().map(|i| json!({"line":i.line,"column":i.column,"message":i.message})).collect::<Vec<_>>(),
            })),
        })
    }
}

/// The source of the shader `id` as it is in `world`.
fn authored<'a>(world: &'a World, id: &str) -> &'a str {
    let library = world.resources.get(ops::SHADER_LIBRARY);
    let at = format!("/shaders/{}/wgsl", axiom_core::local::escape(id));
    let source = library.and_then(|l| l.pointer(&at));
    source.and_then(Value::as_str).unwrap_or_default()
}

/// `validate_hook`'s verdict on `source` as issues (none = valid).
pub(crate) fn check(id: &str, source: &str) -> Vec<Issue> {
    match crate::shader::validate_hook(id, source) {
        Ok(()) => vec![],
        Err(e) => {
            let message = e
                .downcast_ref::<axiom_core::Diagnostic>()
                .map_or_else(|| format!("{e:#}"), |d| d.message.clone());
            let at = crate::shader::error_location(&message);
            vec![Issue {
                line: at.map(|a| a.0),
                column: at.map(|a| a.1),
                message,
            }]
        }
    }
}

impl Editor {
    /// The custom shader of the material open in the Inspector, if it has one.
    pub(super) fn shader_under_edit(&self) -> Option<String> {
        let id = self.material.as_ref()?.value["shader"].as_str()?;
        self.world
            .resources
            .get(ops::SHADER_LIBRARY)?
            .get("shaders")?
            .get(id)?
            .get("wgsl")?;
        Some(id.to_owned())
    }

    /// The open shader's source typed in the Inspector and not applied (not an agent's
    /// `shader.draft`), named.
    pub(super) fn shader_unsaved(&self) -> Option<String> {
        let s = &self.tuning.shader;
        let id = s.shader.as_ref()?;
        (s.draft != s.base
            && s.remote.as_ref() != Some(&s.draft)
            && self.shader_under_edit().as_ref() == Some(id))
        .then(|| format!("WGSL source of shader {id}"))
    }

    /// Writes the shader source draft (`ACL: shader ID source ".."`).
    pub(super) fn apply_shader_source(&mut self, id: &str, wgsl: &str) -> Option<Action> {
        let result = ops::set_shader_source(&self.world, id, wgsl);
        self.tuning_write(result)
    }

    /// `shader.check`: validates the draft of the open material's shader in the background.
    pub(super) fn shader_check_command(&mut self) -> anyhow::Result<()> {
        let id = self
            .shader_under_edit()
            .ok_or_else(|| anyhow::anyhow!("open a material with a custom shader first"))?;
        self.sync_shader_draft(&id);
        let source = self.tuning.shader.draft.clone();
        let job = Job::spawn("shader_check", id.clone(), CHECK_TIMEOUT, move |progress| {
            progress.set_total(1);
            if progress.cancelled() {
                return (source, vec![], 0.0);
            }
            let started = std::time::Instant::now();
            let issues = check(&id, &source);
            progress.set_done(1);
            (source, issues, started.elapsed().as_secs_f64() * 1000.0)
        })?;
        self.tuning.shader.job = Some(job);
        self.notice("Checking shader…");
        Ok(())
    }

    /// `shader.draft "WGSL"` (view state): replaces the open shader's draft, as typing in the
    /// source box would (Check / Apply then act on it). Source the person typed and did not
    /// apply is never replaced (`editor_dirty`).
    pub(super) fn shader_draft_command(&mut self, arg: Option<&str>) -> anyhow::Result<()> {
        let id = self
            .shader_under_edit()
            .ok_or_else(|| anyhow::anyhow!("open a material with a custom shader first"))?;
        let Some(arg) = arg else {
            // From the menu: the person types in the Shader source box.
            self.show_dock(super::Dock::Inspector);
            return Ok(());
        };
        let source: String = serde_json::from_str(arg).map_err(|_| {
            anyhow::anyhow!("shader.draft takes the source as a JSON string (\"..\\n..\")")
        })?;
        anyhow::ensure!(
            source.len() <= ops::MAX_SHADER_SOURCE,
            "shader source is at most {} bytes",
            ops::MAX_SHADER_SOURCE
        );
        self.sync_shader_draft(&id);
        if let Some(draft) = self.shader_unsaved() {
            // Typed in the Shader source box and not applied: never replaced remotely.
            return Err(super::unsaved_draft(&draft));
        }
        let s = &mut self.tuning.shader;
        s.draft = source.clone();
        s.remote = Some(source);
        Ok(())
    }

    pub(super) fn cancel_shader_check(&mut self) {
        if let Some(job) = &mut self.tuning.shader.job {
            job.cancel();
        }
    }

    /// Once per frame (from `poll_jobs`): collects a finished check.
    pub(crate) fn poll_shader_check(&mut self) {
        let Some(job) = &mut self.tuning.shader.job else {
            return;
        };
        let Some(outcome) = job.poll() else {
            return;
        };
        let label = job.label.clone();
        let wall_ms = job.elapsed().as_secs_f64() * 1000.0;
        self.tuning.shader.job = None;
        let checked = match outcome {
            Outcome::Done {
                value: (source, issues, ms),
                stop: None,
            } => Checked {
                source,
                issues,
                elapsed_ms: ms,
                state: "finished",
            },
            Outcome::Done {
                stop: Some(stop), ..
            }
            | Outcome::Abandoned { stop } => Checked {
                source: String::new(),
                issues: vec![],
                elapsed_ms: wall_ms,
                state: stop.name(),
            },
        };
        self.last_job = Some(
            json!({"kind":"shader_check","label":label,"state":checked.state,"issues":checked.issues.len(),"elapsed_ms":(wall_ms * 100.0).round() / 100.0}),
        );
        match (checked.state, checked.issues.first()) {
            ("finished", None) => {
                self.notice(format!("Shader {label}: OK · {:.1} ms", checked.elapsed_ms))
            }
            ("finished", Some(issue)) => self.set_error(format!(
                "Shader {label}: {} · {:.1} ms",
                issue.message, checked.elapsed_ms
            )),
            (state, _) => self.set_error(format!("Shader check {state} after {wall_ms:.0} ms")),
        }
        // A cancelled / timed-out check keeps the last finished result.
        if checked.state == "finished" {
            self.tuning.shader.checked = Some(checked);
        }
    }

    /// Loads `id`'s authored source into the draft when another shader is open, or when the
    /// authored source changed and the draft had no edits.
    fn sync_shader_draft(&mut self, id: &str) {
        let authored = authored(&self.world, id);
        let s = &mut self.tuning.shader;
        if s.shader.as_deref() != Some(id) {
            s.shader = Some(id.to_owned());
            s.base = authored.to_owned();
            s.draft = authored.to_owned();
            s.checked = None;
        } else if s.base != authored && s.draft == s.base {
            s.base = authored.to_owned();
            s.draft = authored.to_owned();
        } else if s.base != authored && s.draft == authored {
            // Our Apply landed.
            s.base = authored.to_owned();
        }
    }
}
