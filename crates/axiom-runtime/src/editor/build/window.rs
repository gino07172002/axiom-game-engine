//! The Build Game dialog. Its window is still egui's, like every floating window until Axiom UI
//! has them (GAPS.md G-82); what is in it is an Axiom UI panel.
use super::*;
use crate::editor::bars::hex;
use crate::editor::panel::{Panel, Spec};
use crate::editor::theme::{ACCENT_SOFT, CARD, CONTROL, FIELD, TEXT};

const WIDTH: f32 = 440.0;

fn spec(_scale: f32) -> Spec {
    let (muted, warning, card) = (hex(MUTED), hex(WARNING), hex(CARD));
    let control = hex(CONTROL);
    let button = format!(
        "h=24 radius=5 font=12.5 weight=400 bg={control} border={control} color={}",
        hex(TEXT)
    );
    let label = format!("w=100 h=24 font=12.5 color={}", hex(TEXT));
    let document = format!(
        r#"use Studio

Window #root "":
  ScrollView fill pad=0 bg={card}:
    Column #bar w={WIDTH} gap=6 pad=0:
      Text @pack pad=0 wrap=true font=12.5 color={muted}
      Text "Builds from the pack folder on disk. Edits that exist only in the editor database are not included." pad=0 wrap=true font=11 color={warning}
      Row gap=10 align=center:
        Text "Output folder" pad=0 {label}
        Input #out w=300 h=24 font=12.5 disabled=@running <-> out
      Row gap=10 align=center:
        Text "Title" pad=0 {label}
        Input #title w=300 h=24 font=12.5 disabled=@running <-> title
      Row gap=10 align=center:
        Box w=100 h=24
        Checkbox #force "Replace an existing build" font=12.5 disabled=@running tooltip="Only a folder written by a previous build is replaced" <-> force
      Text "Relative paths are under the editor's working folder (dist/ is git-ignored)." pad=0 wrap=true font=11 color={muted}
      Progress #progress text=@progress visible=@running h=18 min=0 max=1 value=@done font=11 bg={field} bar_color={done}
      Row gap=6 align=center visible=@running:
        Button #cancel "Cancel" {button} disabled=@stopping -> cancel
        Text "cancelling…" visible=@stopping font=12.5 color={warning}
      Text #result @result visible=@has_result pad=0 wrap=true font=12.5 color=@result_ink
      Row gap=6 align=center visible=@idle:
        Button #build "Build" {button} disabled=@incomplete -> build
        Button #close "Close" {button} -> close
        Button #open "Open folder" {button} visible=@has_built -> open
"#,
        field = hex(FIELD),
        done = hex(ACCENT_SOFT),
    );
    Spec {
        document,
        widgets: vec![],
    }
}

impl BuildGame {
    fn write(&self, panel: &mut Panel, dialog: &Dialog) {
        let running = self.running.as_ref();
        let mut v = panel.values();
        match &self.pack {
            Some(pack) => v.text("pack", format_args!("Pack: {}", pack.display())),
            None => v.text("pack", "Pack: "),
        }
        v.text("out", &dialog.out);
        v.text("title", &dialog.title);
        v.flag("force", dialog.force);
        v.flag("running", running.is_some());
        v.flag("idle", running.is_none());
        let empty = |text: &str| text.trim().is_empty();
        v.flag("incomplete", empty(&dialog.out) || empty(&dialog.title));
        let last = self.last.as_ref().filter(|_| running.is_none());
        let ok = last.is_some_and(|last| last["ok"] == true);
        v.flag("has_result", last.is_some());
        v.flag("has_built", ok && self.built.is_some());
        v.ink("result_ink", if ok { SUCCESS } else { WARNING });
        let text = |value: &'static str| last.and_then(|last| last[value].as_str());
        let number = |value| last.and_then(|last| last[value].as_f64()).unwrap_or(0.0);
        if ok {
            v.text(
                "result",
                format_args!(
                    "Built {} · {} files · {:.1} MB · {:.1} s",
                    text("out").unwrap_or(""),
                    number("files"),
                    number("bytes") / 1048576.0,
                    number("elapsed_ms") / 1000.0
                ),
            );
        } else if last.is_some() {
            let (state, error) = (text("state").unwrap_or("failed"), text("error"));
            v.text(
                "result",
                format_args!("Build {state}: {}", error.unwrap_or("")),
            );
        }
        if let Some(run) = running {
            let (done, total) = (&run.progress.done, &run.progress.total);
            let (done, total) = (done.load(Relaxed), total.load(Relaxed));
            let seconds = run.job.elapsed().as_secs_f32();
            v.text(
                "progress",
                format_args!("{done}/{total} files · {seconds:.1} s"),
            );
            v.flag("stopping", run.progress.cancel.load(Relaxed));
            let done = done as f64 / total.max(1) as f64;
            if panel.session().state_f64("done") != Some(done) {
                panel.session().set_state("done", done);
            }
        }
    }
}

impl Editor {
    /// The Build Game dialog (allocates only while open).
    pub(in crate::editor) fn build_window(&mut self, ctx: &egui::Context) {
        #[cfg(test)]
        self.rects.retain(|key, _| !key.starts_with("build:"));
        let Some(mut dialog) = self.build.dialog.take() else {
            return;
        };
        let mut close = false;
        egui::Window::new("Build Game")
            .id(egui::Id::new("build_game"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 90.0])
            .show(ctx, |ui| {
                ui.set_width(WIDTH);
                self.show_bar(ui, "build", spec, |editor, ui, panel| {
                    close = editor.build_frame(ui, panel, &mut dialog)?;
                    Ok(())
                });
            });
        if !close {
            self.build.dialog = Some(dialog);
        }
    }

    /// `true`: close it.
    fn build_frame(
        &mut self,
        ui: &mut egui::Ui,
        panel: &mut Panel,
        dialog: &mut Dialog,
    ) -> Result<bool> {
        panel.begin(ui)?;
        // What a dialog just opened holds is not in the fields yet.
        if std::mem::replace(&mut dialog.shown, true) {
            let session = panel.session();
            for (name, value) in [("out", &mut dialog.out), ("title", &mut dialog.title)] {
                match session.state_str(name) {
                    Some(typed) if typed != value => typed.clone_into(value),
                    _ => {}
                }
            }
            dialog.force = session.state_bool("force").unwrap_or(dialog.force);
        }
        let mut close = false;
        for action in panel.take() {
            let result = match action.name.as_str() {
                "cancel" => {
                    self.cancel_build();
                    Ok(())
                }
                "build" => self.start_build(&dialog.out, &dialog.title, dialog.force, None),
                "open" => {
                    self.open_built();
                    Ok(())
                }
                "close" => {
                    close = true;
                    Ok(())
                }
                _ => Ok(()),
            };
            if let Err(e) = result {
                self.set_error(format!("{e:#}"));
            }
        }
        panel.end(ui, None, |panel| self.build.write(panel, dialog))?;
        #[cfg(test)]
        for id in [
            "out", "title", "force", "progress", "cancel", "result", "build", "close", "open",
        ] {
            let rect = panel.rect(id).map(|r| (format!("build:{id}"), r));
            self.rects.extend(rect);
        }
        Ok(close)
    }
}
