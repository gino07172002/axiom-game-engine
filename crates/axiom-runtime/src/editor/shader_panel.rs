//! The Shader source part of the Material panel: state, buttons, errors and the code.
use super::super::bars::{hex, Values};
use super::super::canvas::Key;
use super::super::commands::PLAY_BLOCKED;
use super::super::panel::Panel;
use super::super::parts::{self, control, list, record, text, Control};
use super::super::{theme, Action, Editor};
use super::Issue;
use axiom_ui::TypedValue;

const CHECK: Control = control!("check");
const CANCEL: Control = control!("cancel");
const APPLY: Control = control!("apply_source");
const REVERT: Control = control!("revert");
const SOURCE: [&str; 2] = ["source", "source_shown"];

/// Its lines in the document of the panel, inside a column that fills it.
pub(in crate::editor) fn document() -> String {
    let (muted, warning, error) = (hex(theme::MUTED), hex(theme::WARNING), hex(theme::ERROR));
    let chip = |id: &str, says: &str, color: &str| {
        format!(
            "          Row #{id} h=20 pad=3 radius=9 align=center bg={} visible=@is_{id}:\n            \
             Text {says} font=11.5 color={color}\n",
            hex(theme::CONTROL)
        )
    };
    let hint = "tooltip=\"Validate the source as the engine does (naga), in the background\"";
    format!(
        r#"    Column #code fill gap=6 visible=@has_source:
      Column #head gap=6:
        Text @code_title pad=0 wrap=true font=14 color={ink}
        WrapRow #badges gap=6 visible=@badges:
{valid}{errors}{stale}{edited}        Text #other visible=@is_other pad=0 wrap=true font=11 color={warning} "The shader changed in another revision; Apply would replace it, Revert loads it."
        WrapRow #buttons gap=6:
          {check}          Progress #progress w=60 h=24 visible=@running value=@done max=1 color={accent}
          {cancel}          {apply}          {revert}        Column #issue gap=4 visible=@is_errors:
          for i in @issues key=i.at:
            Text @i.message pad=0 wrap=true font=11.5 font_family=mono color={error}
      TextArea #source fill syntax="wgsl" font=12.5 font_family=monospace diagnostics=@lines disabled=@source_off <-> source
"#,
        ink = hex(theme::TEXT),
        accent = hex(theme::ACCENT),
        valid = chip("valid", "@valid", &hex(theme::SUCCESS)),
        errors = chip("errors", "@errors", &error),
        stale = chip("stale", "\"not checked since edit\"", &muted),
        edited = chip("edited", "\"edited\"", &warning),
        check = CHECK.button("\"Check\"", hint),
        cancel = CANCEL.button("\"Cancel\"", "visible=@running"),
        apply = APPLY.button("\"Apply source\"", ""),
        revert = REVERT.button("\"Revert\"", ""),
    )
}

/// The issues of the last check, if it was of `draft`.
fn issues(ui: &super::ShaderUi) -> &[Issue] {
    let checked = ui.checked.as_ref().filter(|c| c.source == ui.draft);
    checked.map_or(&[], |c| &c.issues)
}

/// The whole line of an issue, for the code to underline.
fn line(issue: &Issue) -> Option<TypedValue> {
    let line = i64::from(issue.line?.checked_sub(1)?);
    Some(record([
        ("line", TypedValue::Int(line)),
        ("col", TypedValue::Int(0)),
        ("end_col", TypedValue::Int(i64::from(u32::MAX))),
        ("message", text(&issue.message)),
    ]))
}

impl Editor {
    /// Takes what was typed in the code of the shader `id`, and brings the draft up to the world.
    pub(in crate::editor) fn shader_typed(&mut self, panel: &mut Panel, id: &str) {
        let same = self.tuning.shader.shader.as_deref() == Some(id);
        if same && !self.previewing {
            if let Some(typed) = parts::typed(panel, SOURCE) {
                typed.clone_into(&mut self.tuning.shader.draft);
            }
        }
        self.sync_shader_draft(id);
        if !same {
            panel.start_anew("source");
        }
    }

    /// Runs a button of the code of the shader `id`.
    pub(in crate::editor) fn shader_action(
        &mut self,
        name: &str,
        id: &str,
        actions: &mut Vec<Action>,
    ) {
        match name {
            "check" => self.run_into("shader.check", actions),
            "cancel" => self.run_into("shader.cancel_check", actions),
            "apply_source" => {
                let draft = self.tuning.shader.draft.clone();
                actions.extend(self.apply_shader_source(id, &draft));
            }
            "revert" => {
                self.tuning.shader.shader = None;
                self.sync_shader_draft(id);
            }
            _ => {}
        }
    }

    /// `id`: the shader with code to edit; `shader`: the one the material has.
    pub(in crate::editor) fn write_shader(
        &self,
        v: &mut Values,
        id: Option<&str>,
        shader: Option<&str>,
    ) {
        v.flag("has_source", id.is_some());
        v.flag("no_source", id.is_none() && shader.is_some());
        let Some(id) = id else {
            let shader = shader.unwrap_or_default();
            let says = format_args!("Shader {shader} is built in (no editable source).");
            return v.text("built_in", says);
        };
        let playing = self.previewing.then_some(PLAY_BLOCKED);
        let s = &self.tuning.shader;
        let (dirty, issues) = (s.draft != s.base, issues(s));
        let current = |c: &&super::Checked| c.state == "finished" && c.source == s.draft;
        let valid = s.checked.as_ref().filter(current).map(|c| c.elapsed_ms);
        v.text("code_title", format_args!("Shader source · {id}"));
        v.flag("badges", s.checked.is_some() || dirty);
        v.flag("is_valid", valid.is_some() && issues.is_empty());
        v.text(
            "valid",
            format_args!("valid · {:.1} ms", valid.unwrap_or_default()),
        );
        v.flag("is_errors", !issues.is_empty());
        v.text("errors", format_args!("{} error", issues.len()));
        v.flag("is_stale", s.checked.is_some() && valid.is_none());
        v.flag("is_edited", dirty);
        let other = dirty && super::authored(&self.world, id) != s.base;
        v.flag("is_other", other);
        let progress = s.job.as_ref().map(|job| job.progress());
        v.flag("running", progress.is_some());
        let (done, total) = progress.unwrap_or_default();
        v.number("done", done as f64 / total.max(1) as f64);
        CHECK.blocked(v, progress.map(|_| "A check is running"));
        CANCEL.blocked(v, None);
        let clean = (!dirty).then_some("The source is as saved");
        APPLY.blocked(v, playing.or(clean));
        REVERT.blocked(v, clean);
        let key = || {
            let mut key = Key::default();
            for issue in issues {
                key.add((issue.line, &issue.message));
            }
            key
        };
        list(v, ["issues", "issues_key"], key(), || {
            let item = |(at, issue): (usize, &Issue)| {
                record([("at", text(at)), ("message", text(&issue.message))])
            };
            issues.iter().enumerate().map(item).collect()
        });
        list(v, ["lines", "lines_key"], key(), || {
            issues.iter().filter_map(line).collect()
        });
        for name in SOURCE {
            v.text(name, &s.draft);
        }
        v.flag("source_off", self.previewing);
    }

    /// The places of the controls, as `shader:NAME`.
    #[cfg(test)]
    pub(in crate::editor) fn mark_shader(&mut self, panel: &Panel, shown: bool) {
        for (name, id) in [
            ("check", "check"),
            ("cancel", "cancel"),
            ("apply", "apply_source"),
            ("revert", "revert"),
            ("errors", "errors"),
            ("issue", "issue"),
            ("source", "source"),
        ] {
            self.rects.remove(&format!("shader:{name}"));
            let rect = panel.rect(id).filter(|_| shown);
            self.rects
                .extend(rect.map(|r| (format!("shader:{name}"), r)));
        }
    }
}
