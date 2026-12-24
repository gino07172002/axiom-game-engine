//! The duet HUD: the invitation, the answer and, while dancing, the beat with its window and a
//! button for every move.
use super::{control, short_key, Duet, Phase};
use axiom_runtime::{
    plugin_hud::{Hud, HudCommand, HudValues, HudView},
    ui::Action,
    world::RuntimeState,
};
use serde_json::json;
use std::{borrow::Cow, fmt::Write};

/// Width of the beat bar, in logical pixels.
const BAR: f32 = 564.0;
/// Where on the bar (0..1) a move is due.
const DUE: f32 = 0.70;

/// The document for `moves` move buttons and a window this long (in beats).
pub(crate) fn document(moves: usize, window: f32) -> String {
    let window = window * DUE;
    let (left, width) = ((DUE - window) * BAR, window * 2.0 * BAR);
    let mut document = format!(
        r##"use Studio

Window #root "" pointer_events=none:
  Stack fill:
    Column anchor=top-left offset=18,52 gap=2:
      Text "AFTER HOURS  /  SIDE A" font=11 font_family=Consolas color=#fcc385
      Text "MAKE LOVE" font=30 color=#eed7e0
      Text "NO WAR" font=30 color=#eed7e0
    Column #panel anchor=bottom offset=0,-18 w=600 pad=18 gap=8 radius=8 bg=#180b19ee border=#693859 pointer_events=auto:
      Row w={BAR}:
        Text #title @title w=400 font=18 color=#eed7e0
        Text @sync w=164 font=13 font_family=Consolas text_align=right color=#fcc385
      Text @detail w={BAR} font=12 color=#eed7e0
      Row #ask gap=9 visible=@asks:
        Button #invite @invite h=24 weight=400 color=#fcc385 visible=@can_invite disabled=@waits -> invite
        Button #begin @begin h=24 weight=400 color=#fcc385 visible=@can_begin disabled=@waits -> begin
      Stack #beat w={BAR} h=12 visible=@dancing:
        Box w={BAR} h=12 radius=4 bg=#49233d
        Box anchor=top-left offset={left},0 w={width} h=12 radius=3 bg=#fcc385
        Box #marker anchor=top-left x=@marker y=1 w=10 h=10 radius=5 bg=#ffffff
      Text #move @move font=14 weight=700 color=#f280ac visible=@dancing
      Row #moves gap=9 visible=@dancing:
"##
    );
    for i in 0..moves {
        // Writing to a String cannot fail.
        let _ = writeln!(
            document,
            "        Button #move_{i} @key_{i} h=24 weight=400 disabled=@waits -> press_{i}"
        );
    }
    document.push_str("        Button #stop @stop h=24 weight=400 disabled=@waits -> stop\n");
    document
}

impl Hud for Duet {
    fn document(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.document)
    }

    fn update(&self, _state: &RuntimeState, view: &HudView, values: &mut HudValues) -> bool {
        use Phase::*;
        let phase = self.progress.phase;
        let (title, detail) = self.lines();
        values.text("title", title);
        values.text("detail", detail);
        values.text(
            "sync",
            format_args!(
                "{:02}/{:02}  SYNC",
                self.progress.hits,
                self.sequence.order.len()
            ),
        );
        let again = match phase {
            Finale => "Dance again",
            Retry => "Invite again",
            _ => "Invite",
        };
        let key = short_key(&self.invite_key);
        values.text("invite", format_args!("{again}  [{key}]"));
        values.text("begin", format_args!("Begin together  [{key}]"));
        values.flag(
            "can_invite",
            matches!(phase, Waiting | Stopped | Finale | Retry),
        );
        values.flag("can_begin", phase == Ready);
        values.flag("asks", !matches!(phase, Dancing | Declined | Finishing));
        values.flag("waits", !view.playing || view.console);
        values.flag("dancing", phase == Dancing);
        if phase == Dancing {
            let movement = &self.sequence.moves[&self.sequence.order[self.progress.index]];
            let key = short_key(&self.inputs[&movement.input]);
            values.text("move", format_args!("{}  [{key}]", movement.label));
            let remaining = (i128::from(self.target()) - i128::from(self.tick)) as f32;
            let at = DUE - remaining / self.sequence.beat_ticks as f32 * DUE;
            // Whole pixels: between two of them nothing is laid out again.
            let x = (at.clamp(0.0, 1.0) * BAR - 5.0).round();
            values.number("marker", f64::from(x));
        }
        for (path, key) in self.keys.iter().zip(self.inputs.values()) {
            values.text(path, short_key(key));
        }
        let key = short_key(&self.stop_key);
        values.text("stop", format_args!("Step away  [{key}]"));
        true
    }

    fn action(&self, _state: &RuntimeState, command: &HudCommand) -> Option<Action> {
        let command = command.name.as_str();
        if let Some(i) = command.strip_prefix("press_") {
            let input = self.inputs.keys().nth(i.parse().ok()?)?;
            return Some(control("press", json!({"input": input})));
        }
        ["invite", "begin", "stop"]
            .contains(&command)
            .then(|| control(command, json!({})))
    }
}
