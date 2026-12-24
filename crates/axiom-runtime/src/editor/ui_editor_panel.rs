//! The controls above the canvas of the UI Editor, drawn by Axiom UI. The canvas is the game's
//! own HUD code on egui, and the forms beside it are still egui's (GAPS.md G-123).
use super::super::bars::hex;
use super::super::canvas::Key;
use super::super::panel::{Panel, Spec};
use super::super::parts::{control, ink, list, opens, record, text, Control, BUTTON};
use super::super::{theme, Editor};
use super::{UiEditorState, RESOLUTIONS};
use axiom_core::gameplay::UiDocument;
use egui::Ui;

const RESOLUTION: Control = control!("resolution");
const ZOOM: Control = control!("zoom");

fn spec(scale: f32) -> Spec {
    let (text, muted) = (hex(theme::TEXT), hex(theme::MUTED));
    let label = |what: &str| format!("Text {what} h=24 pad=0 font=12.5\n");
    let line = format!("Column w=1 h=24 bg={}\n", hex(theme::BORDER));
    let mut document = String::from(
        "use Studio\n\nWindow #root \"\":\n  Column #bar:\n    WrapRow gap=8 align=center:\n",
    );
    for part in [
        label(&format!("\"Resolution\" color={text}")),
        RESOLUTION.button("@resolution", &opens(scale)),
        line.clone(),
        label(&format!("\"Locale\" color={text}")),
        format!(
            "for l in @locales key=l.name:\n        \
             Button @l.name {BUTTON} bg=@l.back border=@l.back color=@l.ink -> locale(@l.name)\n"
        ),
        label("#missing @missing color=@missing_ink tooltip=@missing_tip"),
        label(&format!("@same visible=@is_same color={muted}")),
        line.clone(),
        format!(
            "Checkbox #nameplates \"Nameplates\" h=24 font=12.5 color={text} \
             checked=@nameplates -> nameplates\n"
        ),
        line,
        // Fixed width: the toolbar must not rewrap (and move the canvas) while zooming.
        ZOOM.button(
            "@zoom",
            "w=56 tooltip=\"Zoom (100 % = fit to the tab): wheel over the canvas zooms around \
             the pointer, middle-drag pans; click to fit\"",
        ),
    ] {
        document += "      ";
        document += &part;
    }
    Spec {
        document,
        widgets: vec![],
    }
}

/// What the bar shows of the document.
pub(super) struct Shown<'a> {
    pub doc: &'a UiDocument,
    pub locale: &'a str,
    pub missing: &'a [String],
    pub same: usize,
}

impl Editor {
    pub(super) fn ui_editor_bar(&mut self, ui: &mut Ui, st: &mut UiEditorState, shown: &Shown) {
        self.show_bar(ui, "ui_editor", spec, |e, ui, panel| {
            e.ui_editor_bar_frame(ui, panel, st, shown)
        });
    }

    fn ui_editor_bar_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        st: &mut UiEditorState,
        shown: &Shown,
    ) -> anyhow::Result<()> {
        panel.begin(ui)?;
        for action in panel.take() {
            match action.name.as_str() {
                "resolution" => {
                    let names = RESOLUTIONS.iter().map(|(name, ..)| name.to_string());
                    let choices = names.map(|name| (name.clone(), name)).collect();
                    let now = |e: &Editor, name: &str| {
                        RESOLUTIONS[e.ui_editor.resolution.min(3)].0 == name
                    };
                    let place = ["ui_editor", "resolution", "ui_resolution"];
                    self.drop_down(ui, panel, place, choices, now);
                }
                "locale" => st.locale = action.args.first().cloned(),
                "nameplates" => st.hide_nameplates = !st.hide_nameplates,
                "zoom" => st.fit(),
                _ => {}
            }
        }
        if let Some(name) = self.take_pick("ui_resolution") {
            let at = RESOLUTIONS.iter().position(|(n, ..)| *n == name);
            st.resolution = at.unwrap_or(st.resolution);
        }
        // A locale that was picked is the one shown from the next frame on.
        let Shown {
            doc,
            locale,
            missing,
            same,
        } = shown;
        panel.end(ui, None, |panel| {
            let v = &mut panel.values();
            v.text("resolution", RESOLUTIONS[st.resolution.min(3)].0);
            let mut key = Key::default();
            key.add(locale);
            for name in doc.catalogs.keys() {
                key.add(name);
            }
            list(v, ["locales", "locales_key"], key, || {
                let item = |name: &String| {
                    let [front, back] = if name == locale {
                        [theme::ACCENT, theme::ACCENT_SOFT]
                    } else {
                        [theme::TEXT, theme::SURFACE]
                    };
                    record([
                        ("name", text(name)),
                        ("ink", ink(front)),
                        ("back", ink(back)),
                    ])
                };
                doc.catalogs.keys().map(item).collect()
            });
            if missing.is_empty() {
                v.text("missing", "no missing strings");
                v.ink("missing_ink", theme::MUTED);
            } else {
                v.text(
                    "missing",
                    format_args!("{} missing string(s)", missing.len()),
                );
                v.ink("missing_ink", theme::WARNING);
            }
            v.text("missing_tip", Lines(&missing[..missing.len().min(24)]));
            v.flag("is_same", *same > 0);
            v.text("same", format_args!("{same} same as {}", doc.locale));
            v.flag("nameplates", !st.hide_nameplates);
            v.text("zoom", format_args!("{:.0}%", st.zoom() * 100.0));
            RESOLUTION.blocked(v, None);
            ZOOM.blocked(v, None);
        })?;
        #[cfg(test)]
        {
            for id in ["resolution", "zoom", "nameplates", "missing"] {
                let rect = panel.rect(id);
                self.rects
                    .extend(rect.map(|r| (format!("ui_editor:{id}"), r)));
            }
            for name in doc.catalogs.keys() {
                let rect = panel.text_places(name)?.first().copied();
                self.rects
                    .extend(rect.map(|r| (format!("ui_locale:{name}"), r)));
            }
        }
        Ok(())
    }
}

/// One line each.
struct Lines<'a>(&'a [String]);

impl std::fmt::Display for Lines<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, line) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("\n")?;
            }
            f.write_str(line)?;
        }
        Ok(())
    }
}
