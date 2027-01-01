//! The Event Trace tab: an Axiom UI panel with a virtual list, like the Console.
use super::*;
use crate::editor::icons;
use crate::ui_shell;

/// ID and command, text colour and background of the kind buttons, by `TraceKind`.
const KIND_PATHS: [[&str; 3]; 5] = [
    ["kind_event", "event_ink", "event_bg"],
    ["kind_rule", "rule_ink", "rule_bg"],
    ["kind_narrative", "narrative_ink", "narrative_bg"],
    ["kind_package", "package_ink", "package_bg"],
    ["kind_state", "state_ink", "state_bg"],
];

/// The Play / Pause button of a recording panel: `pause.uv`, `pause.ink`, `pause.bg`,
/// `pause.tip` are written by [`write_pause`].
pub(super) fn pause_button(scale: f32) -> String {
    let icon = panel::icon(Icon::Pause, 16.0, scale);
    let icon = icon.split(" icon_uv").next().unwrap_or_default().to_owned();
    format!(
        "Button #pause \"\" w=28 h=24 radius=5 border={} bg=@pause_bg {icon} icon_uv=@pause_uv icon_size=16 icon_tint=@pause_ink tooltip=@pause_tip -> pause",
        hex(CARD)
    )
}

/// `tips`: while paused, while running.
pub(super) fn write_pause(panel: &mut Panel, paused: bool, tips: [&str; 2]) {
    let scale = panel.rows().scale;
    let icon = if paused { Icon::Play } else { Icon::Pause };
    let [x, y, w, h] = icons::texels(icon, 16.0 * scale);
    let mut v = panel.values();
    v.text("pause_uv", format_args!("{x},{y},{w},{h}"));
    v.text("pause_tip", tips[usize::from(!paused)]);
    v.ink("pause_ink", if paused { ACCENT } else { TEXT });
    v.ink("pause_bg", if paused { theme::ACCENT_SOFT } else { CARD });
}

fn spec(scale: f32) -> Spec {
    let (card, muted) = (hex(CARD), hex(MUTED));
    let button = format!("h=24 radius=5 font=12.5 weight=400 border={card}");
    let mut document = format!(
        "use Studio\n\nWindow #root \"\":\n  Column fill gap=6:\n    WrapRow #bar gap=6 pad=4 align=center bg={card} radius=5:\n      {}\n      Button #clear \"\" w=28 {button} bg={card} {} icon_tint={} tooltip=\"Clear (trace.clear)\" -> clear\n      Box w=1 h=18 bg={}\n",
        pause_button(scale),
        panel::icon(Icon::Delete, 16.0, scale),
        hex(TEXT),
        hex(theme::BORDER),
    );
    for (kind, [id, ink, back]) in TraceKind::ALL.into_iter().zip(KIND_PATHS) {
        document += &format!(
            "      Button #{id} \"{}\" {button} bg=@{back} color=@{ink} -> {id}\n",
            kind.name()
        );
    }
    document += &format!(
        r#"      Input #filter placeholder="Filter name / object" w=150 h=24 font=12.5 <-> filter
      Text #info @info h=24 font=11 color={muted}
    Text #empty @empty visible=@is_empty wrap=true font=11 color={muted}
    Rows #rows fill
"#
    );
    Spec {
        document,
        widgets: vec![],
    }
}

/// What the bar says of the trace.
struct Info<'a>(&'a Trace);

impl std::fmt::Display for Info<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let t = self.0;
        write!(f, "{} kept", t.len())?;
        if t.paused || t.skipped > 0 {
            write!(f, " · {} skipped while paused", t.skipped)?;
        }
        if t.dropped > 0 {
            write!(f, " · {} older dropped", t.dropped)?;
        }
        if t.missed > 0 {
            write!(
                f,
                " · {} missed (runtime keeps only the newest 128 / 64)",
                t.missed
            )?;
        }
        Ok(())
    }
}

fn text(text: String, color: ui_shell::Color32, size: f32) -> Text {
    Text {
        text,
        color,
        size,
        mono: false,
        width: 0.0,
        cut: false,
    }
}

impl TraceEntry {
    fn write(&self, row: &mut Row) {
        // Entries stand in from their tick.
        row.add(Cell::Text(Text {
            width: 6.0,
            ..text(String::new(), MUTED, 11.0)
        }));
        row.add(Cell::Text(Text {
            mono: true,
            width: 64.0,
            ..text(self.kind.name().to_owned(), self.kind.color(), 11.0)
        }));
        row.add(Cell::Text(text(self.name.to_string(), TEXT, 13.5)));
        if let Some(detail) = &self.detail {
            row.add(Cell::Text(Text {
                cut: true,
                ..text(detail.to_string(), MUTED, 11.0)
            }));
        }
        if let Some(id) = &self.entity {
            row.add(Cell::Text(text(format!("→ {id}"), ACCENT, 11.0)));
        }
    }
}

impl Trace {
    /// What the panel shows of it.
    fn write(&self, panel: &mut Panel, playing: bool) {
        write_pause(
            panel,
            self.paused,
            ["Resume (trace.pause)", "Pause (trace.pause)"],
        );
        let mut v = panel.values();
        for (kind, [_, ink, back]) in TraceKind::ALL.into_iter().zip(KIND_PATHS) {
            let on = self.kinds[kind as usize];
            v.ink(ink, if on { kind.color() } else { MUTED });
            v.ink(back, if on { theme::CONTROL_HOVER } else { CARD });
        }
        v.text("filter", &self.text);
        v.text("info", Info(self));
        v.flag("is_empty", self.rows.is_empty());
        v.text(
            "empty",
            if playing {
                "No events yet. Gameplay events, rules, narrative steps, cross-package events and FSM state changes appear here, grouped by tick."
            } else {
                "Recorded during Play: gameplay events, rules, narrative steps, cross-package events and FSM state changes, grouped by tick."
            },
        );
        let height = panel.height("rows");
        let mut rows = panel.rows();
        (rows.height, rows.follow) = (ROW, !self.paused);
        let changed = rows.fill(
            height,
            self.rows.len(),
            self.builds as u64,
            |at, row| match self.rows[at] {
                TraceRow::Tick(session, tick) => {
                    // No entry has it.
                    row.id(u64::MAX);
                    row.add(Cell::Text(Text {
                        mono: true,
                        ..text(format!("tick {tick}"), TEXT, 12.0)
                    }));
                    row.add(Cell::Text(text(format!("Play #{session}"), MUTED, 11.0)));
                }
                TraceRow::Entry(seq) => {
                    row.id(seq);
                    if let Some(entry) = self.get(seq) {
                        entry.write(row);
                    }
                }
            },
        );
        drop(rows);
        if changed {
            panel.redraw();
        }
    }
}

impl Editor {
    /// Event trace tab body.
    pub(in crate::editor) fn trace_tab(&mut self, ui: &mut Ui) {
        self.show_panel(ui, "trace", spec, Self::trace_frame);
    }

    fn trace_frame(&mut self, ui: &mut Ui, panel: &mut Panel) -> anyhow::Result<()> {
        panel.begin(ui)?;
        let mut command: Option<(&'static str, String)> = None;
        for action in panel.take() {
            match action.name.as_str() {
                "pause" => command = Some(("trace.pause", String::new())),
                "clear" => command = Some(("trace.clear", String::new())),
                name => {
                    if let Some(at) = KIND_PATHS.iter().position(|[id, ..]| *id == name) {
                        let mut kinds = self.debug.trace.kinds;
                        kinds[at] = !kinds[at];
                        command = Some(("trace.filter", kinds_arg(&kinds)));
                    }
                }
            }
        }
        // Typing changes the filter; one changed by a command shows in the field.
        let typed = panel.session().state_str("filter");
        if let Some(text) = typed.filter(|t| *t != self.debug.trace.field) {
            command = Some(("trace.filter", format!("text={text}")));
        }
        let clicked = panel
            .rows()
            .clicks()
            .find(|c| c.button == axiom_ui::PointerButton::Left);
        if let Some(seq) = clicked.map(|c| c.id) {
            let entry = self.debug.trace.get(seq);
            if entry.is_some_and(|e| e.entity.is_some()) {
                command = Some(("trace.open", seq.to_string()));
            }
        }
        if let Some((id, arg)) = command {
            let arg = Some(arg.as_str()).filter(|a| !a.is_empty());
            if let Err(e) = self.run_command_with(id, arg) {
                self.set_error(format!("{e:#}"));
            }
        }
        self.debug.trace.refresh_rows();
        let (trace, playing) = (&self.debug.trace, self.previewing);
        panel.end(ui, Some("rows"), |panel| trace.write(panel, playing))?;
        let trace = &mut self.debug.trace;
        trace.field.clone_from(&trace.text);
        #[cfg(test)]
        self.mark_trace(panel);
        Ok(())
    }

    #[cfg(test)]
    fn mark_trace(&mut self, panel: &Panel) {
        self.rects.retain(|key, _| !key.starts_with("trace:"));
        let kinds = TraceKind::ALL.into_iter().zip(KIND_PATHS);
        let kinds = kinds.map(|(kind, [id, ..])| (format!("trace:kind:{}", kind.name()), id));
        let bar = [("pause", "pause"), ("clear", "clear"), ("text", "filter")];
        let bar = bar.map(|(key, id)| (format!("trace:{key}"), id));
        for (key, id) in kinds.chain(bar) {
            self.rects.extend(panel.rect(id).map(|r| (key, r)));
        }
        for (at, row) in self.debug.trace.rows.iter().enumerate() {
            let rect = panel.row_rect("rows", at);
            let key = match row {
                TraceRow::Entry(seq) => format!("trace:row:{seq}"),
                TraceRow::Tick(_, tick) => format!("trace:tick:{tick}"),
            };
            self.rects.extend(rect.map(|r| (key, r)));
        }
    }
}
