//! The preferences that are numbers, as fields in the window under the snap button and in
//! Preferences, and the rest of that window. Drawn by Axiom UI in egui's frames (GAPS.md G-82).
use super::bars::{hex, Values};
use super::panel::{Panel, Spec};
use super::parts::{control, Control, FIELD};
use super::window::{At, Window};
use super::{theme, Editor};
use egui::Ui;

const WIDTH: f32 = 340.0;
const SNAP_WIDTH: f32 = 190.0;

const RESET: Control = control!("reset");

/// The increments of the snapping: the field, the value it had when it was written, what it is
/// called, its range, how far a point of a drag goes and its unit.
struct Step {
    id: &'static str,
    shown: &'static str,
    label: &'static str,
    range: [f32; 2],
    speed: f32,
    unit: &'static str,
}

const STEPS: [Step; 3] = [
    Step {
        id: "move",
        shown: "move_shown",
        label: "Snap move",
        range: super::commands::SNAP_MOVE,
        speed: 0.01,
        unit: "m",
    },
    Step {
        id: "rotate",
        shown: "rotate_shown",
        label: "Snap rotate",
        range: super::commands::SNAP_ROTATE,
        speed: 0.5,
        unit: "°",
    },
    Step {
        id: "scale",
        shown: "scale_shown",
        label: "Snap scale",
        range: super::commands::SNAP_SCALE,
        speed: 0.01,
        unit: "",
    },
];

fn document(width: f32, lines: impl IntoIterator<Item = String>) -> Spec {
    let mut document =
        format!("use Studio\n\nWindow #root \"\":\n  Column #bar w={width} gap=6:\n");
    for line in lines {
        for line in line.lines() {
            document += "    ";
            document += line;
            document.push('\n');
        }
    }
    Spec {
        document,
        widgets: vec![],
    }
}

fn fields() -> impl Iterator<Item = String> {
    let text = hex(theme::TEXT);
    STEPS.iter().map(move |s| {
        let [from, to] = s.range;
        format!(
            "Row gap=8 align=center:\n  Text \"{}\" w=100 h=24 pad=0 font=12.5 color={text}\n  \
             NumberInput #{id} w=80 {FIELD} min={from} max={to} speed={} precision=3 \
             unit=\"{}\" <-> {id}",
            s.label,
            s.speed,
            s.unit,
            id = s.id
        )
    })
}

fn snap_spec(_scale: f32) -> Spec {
    let muted = hex(theme::MUTED);
    let title = format!("Text \"SNAP INCREMENTS\" h=18 pad=0 font=11 color={muted}");
    document(SNAP_WIDTH, std::iter::once(title).chain(fields()))
}

fn prefs_spec(_scale: f32) -> Spec {
    let (text, muted) = (hex(theme::TEXT), hex(theme::MUTED));
    let check = |id: &str, label: &str, tip: &str| {
        format!("Checkbox #{id} \"{label}\" h=24 font=12.5 color={text} checked=@{id}{tip} -> {id}")
    };
    let live = " tooltip=\"Commit Inspector edits on release / Enter (one revision each). Off: edit a draft, then Apply.\"";
    let rest = [
        check("snap", "Snap enabled", ""),
        check("live", "Live Inspector", live),
        check("grid", "Always show grid", ""),
        RESET.button("\"Reset shortcuts to defaults\"", ""),
        format!("Text #note @note pad=0 wrap=true font=11 color={muted}"),
    ];
    document(WIDTH, fields().chain(rest))
}

impl Editor {
    /// The fields of the window under the snap button.
    pub(super) fn snap_fields(&mut self, ui: &mut Ui) {
        ui.set_width(SNAP_WIDTH);
        self.show_bar(ui, "snap_steps", snap_spec, |e, ui, panel| {
            panel.begin(ui)?;
            panel.take();
            e.steps_typed(panel);
            panel.end(ui, None, |panel| e.write_steps(&mut panel.values()))?;
            #[cfg(test)]
            e.mark_steps(panel, "snap");
            Ok(())
        });
    }

    pub(super) fn preferences_window(&mut self, ctx: &egui::Context) {
        if !self.show_prefs {
            return;
        }
        let window = Window {
            name: "preferences.window",
            title: "Preferences",
            size: egui::vec2(WIDTH, self.panels.bar_height("preferences")),
            at: At::Free,
            close: true,
            ..Default::default()
        };
        self.show_prefs = self.show_window(ctx, window, |e, ui| {
            e.show_bar(ui, "preferences", prefs_spec, Self::preferences_frame);
        });
    }

    fn preferences_frame(&mut self, ui: &mut Ui, panel: &mut Panel) -> anyhow::Result<()> {
        panel.begin(ui)?;
        self.steps_typed(panel);
        for action in panel.take() {
            let prefs = &mut self.prefs;
            match action.name.as_str() {
                "snap" => prefs.snap = !prefs.snap,
                "live" => prefs.live_inspector = !prefs.live_inspector,
                "grid" => prefs.grid = !prefs.grid,
                "reset" => prefs.shortcuts.clear(),
                _ => {}
            }
        }
        panel.end(ui, None, |panel| {
            let v = &mut panel.values();
            self.write_steps(v);
            v.flag("snap", self.prefs.snap);
            v.flag("live", self.prefs.live_inspector);
            v.flag("grid", self.prefs.grid);
            let none = self.prefs.shortcuts.is_empty();
            RESET.blocked(v, none.then_some("They are the defaults"));
            match &self.prefs_path {
                Some(path) => v.text("note", format_args!("Saved to {}", path.display())),
                None => v.text("note", "Not persisted in this session."),
            }
        })?;
        #[cfg(test)]
        self.mark_steps(panel, "prefs");
        Ok(())
    }

    fn steps(&mut self) -> [&mut f32; 3] {
        let prefs = &mut self.prefs;
        [
            &mut prefs.snap_move,
            &mut prefs.snap_rotate_degrees,
            &mut prefs.snap_scale,
        ]
    }

    /// Takes what the fields have, unless that is what was written into them: the other window
    /// has the same ones.
    fn steps_typed(&mut self, panel: &mut Panel) {
        let session = panel.session();
        for (step, value) in STEPS.iter().zip(self.steps()) {
            let now = session.state_f64(step.id);
            if let Some(now) = now.filter(|_| now != session.state_f64(step.shown)) {
                *value = (now as f32).clamp(step.range[0], step.range[1]);
            }
        }
    }

    fn write_steps(&self, v: &mut Values) {
        let prefs = &self.prefs;
        let values = [prefs.snap_move, prefs.snap_rotate_degrees, prefs.snap_scale];
        for (step, value) in STEPS.iter().zip(values) {
            v.number(step.id, f64::from(value));
            v.number(step.shown, f64::from(value));
        }
    }

    #[cfg(test)]
    fn mark_steps(&mut self, panel: &Panel, name: &str) {
        let fields = STEPS.iter().map(|s| s.id);
        for id in fields.chain(["snap", "live", "grid", "reset"]) {
            let rect = panel.rect(id).map(|r| (format!("{name}:{id}"), r));
            self.rects.extend(rect);
        }
    }
}
