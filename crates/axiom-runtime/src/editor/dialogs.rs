//! What is in the command palette, Save Layout As and the list of shortcuts, drawn by Axiom UI.
//! Their windows are still egui's (GAPS.md G-82). Preferences stays egui: Axiom UI has no number
//! field that follows its value (G-75).
use super::bars::hex;
use super::canvas::Key;
use super::commands::{Command, Palette, COMMANDS};
use super::panel::{Panel, Spec};
use super::parts::{self, control, Control, FIELD};
use super::rows::{Cell, Row, Text};
use super::window::{At, Window};
use super::{layout, theme, Action, Editor};
use axiom_ui::PointerButton;
use egui::{vec2, Color32, Ui};

const ROW: f32 = 24.0;
const PALETTE_WIDTH: f32 = 460.0;
const PALETTE_HEIGHT: f32 = 320.0;
const SHORTCUTS_WIDTH: f32 = 480.0;
const SHORTCUTS_HEIGHT: f32 = 420.0;
const SAVE_WIDTH: f32 = 280.0;

const SAVE: Control = control!("save");

fn document(width: f32, lines: &[String]) -> Spec {
    let mut document =
        format!("use Studio\n\nWindow #root \"\":\n  Column #bar w={width} gap=6 pad=0:\n");
    for line in lines {
        document += "    ";
        document += line;
        document.push('\n');
    }
    Spec {
        document,
        widgets: vec![],
    }
}

fn palette_spec(_scale: f32) -> Spec {
    let muted = hex(theme::MUTED);
    document(
        PALETTE_WIDTH,
        &[
            format!(
                "Input #query placeholder=\"Type a command…\" w={PALETTE_WIDTH} {FIELD} <-> query"
            ),
            "Rows #rows h=@list_h visible=@some".into(),
            format!("Text \"No matching command\" h=24 font=12.5 color={muted} visible=@none"),
        ],
    )
}

fn save_spec(_scale: f32) -> Spec {
    let muted = hex(theme::MUTED);
    document(
        SAVE_WIDTH,
        &[
            format!("Input #name placeholder=\"Layout name\" w={SAVE_WIDTH} {FIELD} <-> name -> save"),
            format!("Text \"Replaces the saved layout with this name\" pad=0 h=18 font=11 color={muted} visible=@taken"),
            SAVE.button("\"Save\"", "w=80"),
        ],
    )
}

fn shortcuts_spec(_scale: f32) -> Spec {
    let muted = hex(theme::MUTED);
    document(
        SHORTCUTS_WIDTH,
        &[
            format!("Rows #rows h={SHORTCUTS_HEIGHT}"),
            format!("Text #note @note pad=0 wrap=true font=11 color={muted}"),
        ],
    )
}

fn label(text: &str, color: Color32, width: f32, mono: bool) -> Cell {
    Cell::Text(Text {
        text: text.to_owned(),
        color,
        size: 12.5,
        mono,
        width,
        cut: width == 0.0,
    })
}

/// The row of a command that can be used is another one than that of one that cannot.
fn usable(command: &Command, usable: bool) -> u64 {
    Key::default().add((command.id, usable)).finish()
}

fn id_of(command: &Command) -> u64 {
    Key::default().add(command.id).finish()
}

impl Palette {
    /// The commands the words of the query are in, asked again when it changed.
    fn find(&mut self) {
        if self.found.is_some() {
            return;
        }
        let query = self.query.to_lowercase();
        let matches = |c: &&Command| {
            let [title, menu] = [c.title, c.menu].map(str::to_lowercase);
            let has = |t: &str| title.contains(t) || c.id.contains(t) || menu.contains(t);
            query.split_whitespace().all(has)
        };
        self.found = Some(COMMANDS.iter().filter(matches).collect());
    }
}

impl Editor {
    pub(super) fn palette_window(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(mut palette) = self.palette.take() else {
            return;
        };
        let mut run = None;
        let window = Window {
            name: "palette.window",
            size: vec2(PALETTE_WIDTH, self.panels.bar_height("palette")),
            at: At::Top(70.0),
            order: egui::Order::Foreground,
            ..Default::default()
        };
        self.show_window(ctx, window, |e, ui| {
            e.show_bar(ui, "palette", palette_spec, |e, ui, panel| {
                run = e.palette_frame(ui, panel, &mut palette)?;
                Ok(())
            });
        });
        let keep = run.is_none() && !ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if let Some(id) = run {
            self.invoke(id, actions);
        }
        if keep && self.palette.is_none() {
            self.palette = Some(palette);
        }
    }

    /// The command to run.
    fn palette_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        palette: &mut Palette,
    ) -> anyhow::Result<Option<&'static str>> {
        panel.begin(ui)?;
        panel.take();
        let mut run = None;
        let clicked = panel.rows().clicked();
        {
            let mut rows = panel.rows();
            if !panel.holds() {
                rows.release();
            }
            for click in rows.clicks().filter(|c| c.button == PointerButton::Left) {
                // Could be used when it was pressed, and still can.
                let clicked = COMMANDS.iter().find(|c| usable(c, true) == click.id);
                let ready = clicked.filter(|c| self.command_blocked(c.id).is_none());
                run = run.or(ready.map(|c| c.id));
            }
        }
        // What a palette just opened holds is not in the field yet.
        if palette.opened {
            if let Some(typed) = parts::typed(panel, ["query", "query_shown"]) {
                typed.clone_into(&mut palette.query);
                palette.found = None;
                palette.reveal = true;
            }
        }
        palette.find();
        let count = palette.found.as_ref().map_or(0, Vec::len);
        let [down, up, enter] = [egui::Key::ArrowDown, egui::Key::ArrowUp, egui::Key::Enter]
            .map(|key| ui.input(|i| i.num_presses(key)));
        let last = count.saturating_sub(1);
        palette.index = (palette.index.min(last) + down)
            .min(last)
            .saturating_sub(up);
        palette.reveal |= down + up > 0;
        let found = palette.found.as_deref().unwrap_or_default();
        if enter > 0 {
            run = run.or_else(|| found.get(palette.index).map(|c| c.id));
        }
        let index = palette.index;
        let mut key = Key::default();
        key.add((&palette.query, index));
        for c in found {
            key.add((self.command_blocked(c.id), self.shortcut(c.id)));
        }
        let key = key.finish();
        let write = |at: usize, row: &mut Row| {
            let c = found[at];
            let blocked = self.command_blocked(c.id);
            let ink = if blocked.is_some() {
                theme::MUTED.gamma_multiply(0.6)
            } else {
                theme::TEXT
            };
            row.id(usable(c, blocked.is_none())).select(at == index);
            row.tip(blocked.unwrap_or_default());
            row.add(label(&format!("{} › {}", c.menu, c.title), ink, 0.0, false));
            row.add(Cell::Space);
            row.add(label(self.shortcut(c.id), theme::MUTED, 0.0, true));
        };
        panel.end(ui, Some("rows"), |panel| {
            let mut v = panel.values();
            v.flag("some", count > 0);
            v.flag("none", count == 0);
            v.length("list_h", (count as f32 * ROW).clamp(ROW, PALETTE_HEIGHT));
            for name in ["query", "query_shown"] {
                v.text(name, &palette.query);
            }
            let height = panel.height("rows");
            let mut rows = panel.rows();
            rows.height = ROW;
            // After a click on one that cannot be used, what is typed is for the query.
            rows.fields = true;
            let mut changed = rows.fill(height, count, key, write);
            if height > 0.0 && std::mem::take(&mut palette.reveal) {
                rows.reveal(index);
                changed |= rows.fill(height, count, key, write);
            }
            drop(rows);
            if changed {
                panel.redraw();
            }
        })?;
        // The click took the keyboard, and nothing was run.
        let again = clicked && run.is_none();
        if (again || !palette.opened) && panel.rect("query").is_some() {
            panel.focus(ui.ctx(), "query");
            palette.opened = true;
        }
        #[cfg(test)]
        {
            self.rects.retain(|key, _| !key.starts_with("palette:"));
            for (n, c) in found.iter().enumerate() {
                let place = panel.row_rect("rows", n).filter(|r| r.is_positive());
                (self.rects).extend(place.map(|r| (format!("palette:{}", c.id), r)));
            }
        }
        Ok(run)
    }

    pub(super) fn save_layout_window(&mut self, ctx: &egui::Context) {
        let Some(mut name) = self.layout.save_as.take() else {
            return;
        };
        let mut save = false;
        let window = Window {
            name: "save_layout.window",
            title: "Save Layout As",
            size: vec2(SAVE_WIDTH, self.panels.bar_height("save_layout")),
            close: true,
            ..Default::default()
        };
        let open = self.show_window(ctx, window, |e, ui| {
            e.show_bar(ui, "save_layout", save_spec, |e, ui, panel| {
                save = e.save_layout_frame(ui, panel, &mut name)?;
                Ok(())
            });
        });
        if save {
            if let Err(e) = self.run_command_with("layout.save_as", Some(&name)) {
                self.set_error(format!("{e:#}"));
            }
        } else if open && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.layout.save_as = Some(name);
        }
    }

    /// `true`: save it under `name`.
    fn save_layout_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        name: &mut String,
    ) -> anyhow::Result<bool> {
        panel.begin(ui)?;
        if let Some(typed) = parts::typed(panel, ["name", "name_shown"]) {
            typed.clone_into(name);
        }
        let why = layout::valid_name(name).err().map(|e| e.to_string());
        let save = panel.take().iter().any(|a| a.name == "save") && why.is_none();
        panel.end(ui, None, |panel| {
            let mut v = panel.values();
            for value in ["name", "name_shown"] {
                v.text(value, &*name);
            }
            v.flag("taken", self.prefs.layouts.contains_key(name.trim()));
            SAVE.blocked(&mut v, why.as_deref());
        })?;
        if name.is_empty() && !panel.has_focus("name") && panel.rect("name").is_some() {
            panel.focus(ui.ctx(), "name");
            ui.ctx().request_repaint();
        }
        #[cfg(test)]
        for id in ["name", "save"] {
            let rect = panel.rect(id).map(|r| (format!("save_layout:{id}"), r));
            self.rects.extend(rect);
        }
        Ok(save)
    }

    pub(super) fn shortcuts_window(&mut self, ctx: &egui::Context) {
        if !self.show_shortcuts {
            return;
        }
        let window = Window {
            name: "shortcuts.window",
            title: "Keyboard Shortcuts",
            size: vec2(SHORTCUTS_WIDTH, self.panels.bar_height("shortcuts")),
            at: At::Free,
            close: true,
            ..Default::default()
        };
        self.show_shortcuts = self.show_window(ctx, window, |e, ui| {
            e.show_bar(ui, "shortcuts", shortcuts_spec, Self::shortcuts_frame);
        });
    }

    fn shortcuts_frame(&mut self, ui: &mut Ui, panel: &mut Panel) -> anyhow::Result<()> {
        panel.begin(ui)?;
        panel.take();
        // A row does nothing.
        panel.rows().clicks();
        if !panel.holds() {
            panel.rows().release();
        }
        let mut key = Key::default();
        for c in COMMANDS {
            key.add(self.shortcut(c.id));
        }
        let key = key.finish();
        panel.end(ui, Some("rows"), |panel| {
            let mut v = panel.values();
            match &self.prefs_path {
                Some(path) => v.text(
                    "note",
                    format_args!(
                        "Override in {} → \"shortcuts\": {{\"edit.duplicate\": \"Ctrl+J\"}}",
                        path.display()
                    ),
                ),
                None => v.text("note", "Preferences are not persisted in this session."),
            }
            let height = panel.height("rows");
            let mut rows = panel.rows();
            rows.height = ROW;
            let changed = rows.fill(height, COMMANDS.len(), key, |at, row| {
                let c = &COMMANDS[at];
                row.id(id_of(c));
                row.add(label(c.menu, theme::MUTED, 90.0, false));
                row.add(label(c.title, theme::TEXT, 230.0, false));
                row.add(label(self.shortcut(c.id), theme::TEXT, 0.0, true));
            });
            drop(rows);
            if changed {
                panel.redraw();
            }
        })
    }
}
