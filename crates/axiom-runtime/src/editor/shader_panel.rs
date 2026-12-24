//! The head of the Shader source card, drawn by Axiom UI: state, buttons and errors. The code
//! below it is still egui's (GAPS.md G-122).
use super::super::bars::hex;
use super::super::canvas::Key;
use super::super::commands::PLAY_BLOCKED;
use super::super::panel::{Panel, Spec};
use super::super::parts::{control, list, record, text, Control};
use super::super::{theme, Action, Editor};
use super::Issue;
use egui::Ui;

const CHECK: Control = control!("check");
const CANCEL: Control = control!("cancel");
const APPLY: Control = control!("apply");
const REVERT: Control = control!("revert");

fn spec(_: f32) -> Spec {
    let (muted, warning, error) = (hex(theme::MUTED), hex(theme::WARNING), hex(theme::ERROR));
    let chip = |id: &str, says: &str, color: &str| {
        format!(
            "Row #{id} h=20 pad=3 radius=9 align=center bg={} visible=@is_{id}:\n        \
             Text {says} font=11.5 color={color}\n",
            hex(theme::CONTROL)
        )
    };
    let mut document = format!(
        "use Studio\n\nWindow #root \"\":\n  Column #bar gap=6:\n    \
         Text @title pad=0 wrap=true font=14 color={}\n    \
         WrapRow #badges gap=6 visible=@badges:\n",
        hex(theme::TEXT)
    );
    let mut add = |line: &str| {
        document += "      ";
        document += line;
    };
    add(&chip("valid", "@valid", &hex(theme::SUCCESS)));
    add(&chip("errors", "@errors", &error));
    add(&chip("stale", "\"not checked since edit\"", &muted));
    add(&chip("edited", "\"edited\"", &warning));
    document += &format!(
        "    Text #other visible=@is_other pad=0 wrap=true font=11 color={warning} \"The shader changed in \
         another revision; Apply would replace it, Revert loads it.\"\n    WrapRow #buttons gap=6:\n"
    );
    let mut add = |line: &str| {
        document += "      ";
        document += line;
    };
    let hint = "tooltip=\"Validate the source as the engine does (naga), in the background\"";
    add(&CHECK.button("\"Check\"", hint));
    add(&format!(
        "Progress #progress w=60 h=24 visible=@running value=@done max=1 color={}\n",
        hex(theme::ACCENT)
    ));
    add(&CANCEL.button("\"Cancel\"", "visible=@running"));
    add(&APPLY.button("\"Apply source\"", ""));
    add(&REVERT.button("\"Revert\"", ""));
    document += &format!(
        "    Column #issue gap=4 visible=@is_errors:\n      for i in @issues key=i.at:\n        \
         Text @i.message pad=0 wrap=true font=11.5 font_family=mono color={error}\n"
    );
    Spec {
        document,
        widgets: vec![],
    }
}

/// The issues of the last check, if it was of `draft`.
pub(super) fn issues(ui: &super::ShaderUi) -> &[Issue] {
    let checked = ui.checked.as_ref().filter(|c| c.source == ui.draft);
    checked.map_or(&[], |c| &c.issues)
}

impl Editor {
    /// `other`: the source changed in another revision.
    pub(super) fn shader_head(
        &mut self,
        ui: &mut Ui,
        id: &str,
        other: bool,
        actions: &mut Vec<Action>,
    ) {
        self.show_bar(ui, "shader", spec, |e, ui, panel| {
            e.shader_head_frame(ui, panel, id, other, actions)
        });
    }

    fn shader_head_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        id: &str,
        other: bool,
        actions: &mut Vec<Action>,
    ) -> anyhow::Result<()> {
        panel.about(Key::default().add(id).finish());
        panel.begin(ui)?;
        for action in panel.take() {
            match action.name.as_str() {
                "check" => self.run_into("shader.check", actions),
                "cancel" => self.run_into("shader.cancel_check", actions),
                "apply" => {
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
        let playing = self.previewing.then_some(PLAY_BLOCKED);
        let s = &self.tuning.shader;
        panel.end(ui, None, |panel| {
            let v = &mut panel.values();
            let (dirty, issues) = (s.draft != s.base, issues(s));
            let current = |c: &&super::Checked| c.state == "finished" && c.source == s.draft;
            let valid = s.checked.as_ref().filter(current).map(|c| c.elapsed_ms);
            v.text("title", format_args!("Shader source · {id}"));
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
            v.flag("is_other", other);
            let progress = s.job.as_ref().map(|job| job.progress());
            v.flag("running", progress.is_some());
            let (done, total) = progress.unwrap_or_default();
            v.number("done", done as f64 / total.max(1) as f64);
            CHECK.blocked(v, progress.map(|_| "A check is running"));
            CANCEL.blocked(v, None);
            let clean = (!dirty).then_some("The source is as saved");
            APPLY.blocked(v, playing.or(clean));
            REVERT.blocked(v, clean.filter(|_| !other));
            let mut key = Key::default();
            for issue in issues {
                key.add(&issue.message);
            }
            list(v, ["issues", "issues_key"], key, || {
                let item = |(at, issue): (usize, &Issue)| {
                    record([("at", text(at)), ("message", text(&issue.message))])
                };
                issues.iter().enumerate().map(item).collect()
            });
        })?;
        panel.drew(Key::default().add(id).finish());
        #[cfg(test)]
        for id in ["check", "cancel", "apply", "revert", "errors", "issue"] {
            let rect = panel.rect(id);
            self.rects.extend(rect.map(|r| (format!("shader:{id}"), r)));
        }
        Ok(())
    }
}
