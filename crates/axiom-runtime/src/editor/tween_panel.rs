//! The tween timeline in the Inspector, drawn by Axiom UI.
use super::super::bars::{hex, Values};
use super::super::canvas::{Canvas, CanvasCell, Gesture, Key};
use super::super::panel::{Panel, Spec};
use super::super::parts::{control, ink, list, opens, record, text, typed, Control, BUTTON, FIELD};
use super::super::{theme, Editor};
use super::{
    ruler_step, track_label, Bindings, TweenRequest, TweenUi, GRID, KEY, LABELS, PLAYHEAD, ROW,
    RULER, SELECTED, TEXT,
};
use crate::ui_shell::{pos2, vec2, Align2, Color32, Pos2, Rect, Ui, Vec2};
use axiom_core::ops::TweenClipOptions;
use axiom_core::tween::{TweenClip, TweenClips, TweenMode, PROPERTIES};
use axiom_ui::PointerButton;

const MODES: [(TweenMode, &str); 3] = [
    (TweenMode::Once, "once"),
    (TweenMode::Loop, "loop"),
    (TweenMode::PingPong, "ping_pong"),
];
const MODE: Control = control!("mode");
const EVENTS: Control = control!("events");
const BIND: Control = control!("bind");
const RECORD: Control = control!("record_key");
const DELETE: Control = control!("remove_key");
const TRACK: Control = control!("add_track");
const STOP: Control = control!("stop");
const REMOVE: Control = control!("remove_clip");
/// The typed event, and what the panel last showed of it.
const PLAY_ON: [&str; 2] = ["play_on", "play_on_shown"];

const GROUND: Color32 = Color32::from_rgb(18, 22, 30);

fn spec(scale: f32, strip: &CanvasCell) -> Spec {
    let (muted, chevron) = (hex(TEXT), opens(scale));
    let label = |id: &str, more: &str| format!("Text #{id} {more} h=24 font=11 color={muted}\n");
    let mut document = format!(
        "use Studio\n\nWindow #root \"\":\n  Column #bar gap=5:\n    WrapRow #clips gap=4:\n      \
         for c in @clips key=c.name:\n        \
         Button @c.name {BUTTON} bg=@c.back border=@c.back color=@c.ink -> clip(@c.name)\n    \
         WrapRow #options gap=8:\n"
    );
    let mut add = |line: String| {
        document += "      ";
        document += &line;
    };
    add(MODE.button("@mode", &chevron));
    add(format!(
        "Checkbox #autoplay \"Autoplay\" h=24 font=12.5 color={} checked=@autoplay \
         disabled=@fixed -> autoplay\n",
        hex(theme::TEXT)
    ));
    add(label("length", "@length"));
    document += "    WrapRow #events_row gap=6:\n";
    let mut add = |line: String| {
        document += "      ";
        document += &line;
    };
    add(label(
        "play_on_title",
        "\"Play on\" tooltip=\"The clip plays whenever this behavior event fires (e.g. the interact event)\"",
    ));
    add("for p in @plays key=p.id:\n".into());
    add(format!(
        "  Text @p.text h=24 font=11 font_family=monospace color={}\n",
        hex(KEY)
    ));
    add(format!(
        "  Button \"x\" w=22 {BUTTON} bg={} disabled=@fixed tooltip=@p.tip -> unbind(@p.id)\n",
        hex(theme::CONTROL)
    ));
    add(format!(
        "Input #play_on placeholder=\"event\" w=100 {FIELD} disabled=@fixed <-> play_on\n"
    ));
    add(EVENTS.button("\"…\"", "w=28"));
    add(BIND.button("\"Bind\"", ""));
    document += "    Board #strip h=@strip_h\n";
    document += &format!("    {}", label("state", "@state"));
    document += "    WrapRow #tools gap=8:\n";
    for line in [
        RECORD.button(
            "\"Record key\"",
            "tooltip=\"Store the track's current value at the playhead\"",
        ),
        DELETE.button("\"Delete key\"", ""),
        TRACK.button("\"Add track\"", &chevron),
        STOP.button("\"Stop preview\"", "visible=@previewing"),
        REMOVE.button("\"Remove clip\"", ""),
    ] {
        document += &format!("      {line}");
    }
    Spec {
        document,
        widgets: vec![("Board", strip.widget())],
    }
}

/// Where things are on the strip.
struct Strip<'a> {
    width: f32,
    length: f32,
    clip: &'a TweenClip,
}

impl Strip<'_> {
    fn span(&self) -> f32 {
        (self.width - LABELS - 8.0).max(1.0)
    }
    fn x(&self, t: f32) -> f32 {
        LABELS + 4.0 + t / self.length * self.span()
    }
    fn time(&self, x: f32) -> f32 {
        ((x - LABELS - 4.0) / self.span() * self.length).clamp(0.0, self.length)
    }
    fn row(&self, y: f32) -> Option<usize> {
        let row = ((y - RULER) / ROW).floor();
        (row >= 0.0 && (row as usize) < self.clip.tracks.len()).then_some(row as usize)
    }
    fn high(&self) -> f32 {
        RULER + self.clip.tracks.len() as f32 * ROW + 4.0
    }
}

impl TweenUi {
    /// What the controls act on: the clip and what is in it.
    fn subject(&self) -> u64 {
        let mut key = Key::default();
        key.add((&self.clip, self.key, self.content.map(|(_, hash)| hash)));
        key.finish()
    }

    /// `Some`: a key was moved to another time (track, index, time).
    fn gesture(
        &mut self,
        gesture: Gesture,
        strip: &Strip,
        editable: bool,
    ) -> Option<(usize, usize, f32)> {
        const LEFT: PointerButton = PointerButton::Left;
        let scrub = |ui: &mut Self, x: f32| {
            if ui.live.is_none() {
                ui.time = strip.time(x);
                ui.preview = true;
            }
        };
        match gesture {
            Gesture::Click {
                button: LEFT,
                at: p,
                ..
            }
            | Gesture::DragStart {
                button: LEFT,
                from: p,
            } => {
                self.drag = None;
                let row = strip.row(p.y);
                let hit = row.and_then(|r| {
                    let mut keys = strip.clip.tracks[r].keys.iter();
                    let i = keys.position(|k| (strip.x(k.t) - p.x).abs() <= 6.0)?;
                    Some((r, i))
                });
                self.track = row.unwrap_or(self.track);
                self.key = hit.map(|(_, i)| i);
                if let Some((r, i)) = hit {
                    if editable && matches!(gesture, Gesture::DragStart { .. }) {
                        self.drag = Some((r, i, strip.clip.tracks[r].keys[i].t));
                    }
                } else if p.x >= LABELS {
                    scrub(self, p.x);
                }
            }
            Gesture::Drag {
                button: LEFT, at, ..
            } => match &mut self.drag {
                Some((_, _, t)) => *t = (strip.time(at.x) * 100.0).round() / 100.0,
                None if at.x >= LABELS => scrub(self, at.x),
                None => {}
            },
            Gesture::DragEnd { button: LEFT, .. } => {
                let (track, index, time) = self.drag.take()?;
                let key = strip.clip.tracks.get(track)?.keys.get(index)?;
                return ((key.t - time).abs() > 1e-4).then_some((track, index, time));
            }
            Gesture::Cancel => self.drag = None,
            _ => {}
        }
        None
    }

    /// Where the playhead is on `clip`.
    fn playhead(&self, clip: &str, length: f32) -> Option<f32> {
        match &self.live {
            Some((c, t)) => (c == clip).then_some(*t),
            None => Some(self.time.min(length)),
        }
    }

    /// Draws the strip if it changed; `of` is the object and its revision.
    fn paint(&self, canvas: &mut Canvas, strip: &Strip, size: Vec2, name: &str, of: Key) -> bool {
        let playhead = self.playhead(name, strip.length);
        let mut key = of;
        key.add((
            name,
            self.track,
            self.key,
            self.drag.map(|(r, i, _)| (r, i)),
        ))
        .add(playhead.is_some())
        .nums(playhead)
        .nums(self.drag.map(|(.., t)| t))
        .nums([size.x, size.y]);
        canvas.paint(key, |p| {
            let all = Rect::from_min_size(Pos2::ZERO, size);
            p.rect(all, 3.0, GROUND, None);
            let step = ruler_step(strip.length);
            let mut t = 0.0;
            while t <= strip.length + 1e-4 {
                let x = strip.x(t);
                p.line(pos2(x, RULER - 4.0), pos2(x, size.y), 1.0, GRID);
                // Labels near the right end hang left of their tick so they stay inside.
                let (x, align) = if x + 28.0 > size.x {
                    (x - 2.0, Align2::RIGHT_TOP)
                } else {
                    (x + 2.0, Align2::LEFT_TOP)
                };
                let label = format!("{t:.2}");
                let label = label.trim_end_matches('0').trim_end_matches('.');
                p.mono(pos2(x, 1.0), align, label, 9.0, TEXT);
                t += step;
            }
            for (r, track) in strip.clip.tracks.iter().enumerate() {
                let y = RULER + r as f32 * ROW + ROW * 0.5;
                let current = r == self.track;
                if current {
                    let row = Rect::from_min_size(pos2(0.0, y - ROW * 0.5), vec2(size.x, ROW));
                    let fill = Color32::from_rgba_unmultiplied(105, 222, 195, 18);
                    p.rect(row, 0.0, fill, None);
                }
                let label = track_label(&track.target, &track.property);
                let ink = if current { KEY } else { TEXT };
                p.text(pos2(4.0, y), Align2::LEFT_CENTER, &label, 10.0, ink);
                p.line(pos2(LABELS, y), pos2(size.x, y), 1.0, GRID);
                for (i, key) in track.keys.iter().enumerate() {
                    let t = match self.drag {
                        Some((dr, di, dt)) if dr == r && di == i => dt,
                        _ => key.t,
                    };
                    let at = pos2(strip.x(t), y);
                    let (radius, fill) = if current && self.key == Some(i) {
                        (5.5, SELECTED)
                    } else {
                        (4.5, KEY)
                    };
                    p.diamond(at, radius, fill, GROUND);
                    #[cfg(test)]
                    p.place(
                        format!("tween:key:{r}:{i}"),
                        Rect::from_center_size(at, Vec2::splat(radius * 2.0)),
                    );
                }
            }
            if let Some(t) = playhead {
                let x = strip.x(t);
                p.line(pos2(x, 0.0), pos2(x, size.y), 1.5, PLAYHEAD);
            }
            #[cfg(test)]
            p.place("tween:strip".into(), all);
        })
    }
}

impl Editor {
    /// The timeline of `clips` (authored, of the selected object) at `place`, seen through
    /// `clip`. During Play it shows the runtime's playback and nothing can be edited.
    pub(in crate::editor) fn tween_timeline(
        &mut self,
        ui: &mut Ui,
        [place, seen]: [Rect; 2],
        clips: &TweenClips,
        bindings: &Bindings,
        editable: bool,
    ) -> Option<TweenRequest> {
        let mut request = None;
        let cell = self.tween_strip.clone();
        let spec = |scale| spec(scale, &cell);
        self.show_bar_at(ui, [place, seen], "tween", spec, |e, ui, panel| {
            let mut state = std::mem::take(&mut e.tween_ui);
            let result = e.tween_frame(
                ui,
                panel,
                clips,
                (&mut state, bindings, editable),
                &mut request,
            );
            e.tween_ui = state;
            result
        });
        request
    }

    fn tween_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        clips: &TweenClips,
        (state, bindings, editable): (&mut TweenUi, &Bindings, bool),
        request: &mut Option<TweenRequest>,
    ) -> anyhow::Result<()> {
        let version = self.world_version;
        if state.content.is_none_or(|(of, _)| of != version) {
            let mut key = Key::default();
            key.add(format!("{:?} {clips:?} {bindings:?}", self.selected));
            let hash = key.finish();
            if state.content.is_some_and(|(_, old)| old != hash) {
                // Its track and its number may be those of another key now, also of one that is
                // only pressed yet.
                state.drag = None;
                self.tween_strip.get().cancel();
            }
            state.content = Some((version, hash));
        }
        panel.about(state.subject());
        panel.begin(ui)?;
        if let Some(event) = typed(panel, PLAY_ON) {
            state.play_on = event.to_owned();
        }
        // Another clip can be shown since the menu was opened.
        let ours = state.menu.is_some() && state.menu == state.clip;
        if let Some(event) = self.take_pick("tween_events").filter(|_| ours) {
            state.play_on = event;
        }
        // A tab names its clip: also when the picture is still of the one before.
        let late = panel.take_late(&["clip"]);
        let mut actions = panel.take();
        actions.extend(late);
        // What comes after another clip was picked was still aimed at the one before.
        let tab = actions.iter().position(|action| action.name == "clip");
        let tab = tab.and_then(|at| actions.drain(at..).next());
        let next = tab.and_then(|tab| tab.args.into_iter().next());
        let known = |c: &String| clips.clips.contains_key(c);
        // The revision of this frame can have taken it.
        let next = next.filter(known);
        if !state.clip.as_ref().is_some_and(known) {
            state.clip = clips.clips.keys().next().cloned();
            state.key = None;
        }
        let Some((name, clip)) = (state.clip.clone()).and_then(|c| {
            let clip = clips.clips.get(&c)?;
            Some((c, clip))
        }) else {
            return panel.end(ui, None, |_| {});
        };
        let options = |options| TweenRequest::Options {
            clip: name.clone(),
            options,
        };
        for action in &actions {
            match action.name.as_str() {
                "autoplay" => {
                    *request = Some(options(TweenClipOptions {
                        autoplay: Some(!clip.autoplay),
                        ..Default::default()
                    }));
                }
                "bind" => {
                    let event = std::mem::take(&mut state.play_on);
                    *request = Some(options(TweenClipOptions {
                        play_on: Some(event.trim().to_owned()),
                        ..Default::default()
                    }));
                }
                "unbind" => {
                    // The ones there are now can be others than when they were drawn.
                    let of = |play: &&super::PlayOn| action.args.first() == Some(&play.id());
                    let play = bindings.plays.iter().find(of);
                    *request = play.cloned().map(TweenRequest::Unbind);
                }
                "record_key" => *request = Some(TweenRequest::Command("tween.record_key")),
                "remove_key" => *request = Some(TweenRequest::Command("tween.remove_key")),
                "remove_clip" => *request = Some(TweenRequest::RemoveClip(name.clone())),
                "stop" => state.preview = false,
                "mode" => {
                    state.menu = Some(name.clone());
                    let modes = MODES.iter().map(|(_, n)| (n.to_string(), n.to_string()));
                    let mode = clip.mode;
                    let now = move |_: &Editor, name: &str| MODES.contains(&(mode, name));
                    self.drop_down(
                        ui,
                        panel,
                        ["tween", "mode", "tween_mode"],
                        modes.collect(),
                        now,
                    );
                }
                "events" => {
                    state.menu = Some(name.clone());
                    let events = bindings.events.iter().map(|e| (e.clone(), e.clone()));
                    let place = ["tween", "events", "tween_events"];
                    self.drop_down(ui, panel, place, events.collect(), |_, _| false);
                }
                "add_track" => {
                    state.menu = Some(name.clone());
                    let properties = PROPERTIES.iter().map(|p| (p.to_string(), p.to_string()));
                    let place = ["tween", "add_track", "tween_track"];
                    self.drop_down(ui, panel, place, properties.collect(), |_, _| false);
                }
                _ => {}
            }
        }
        if let Some(property) = self.take_pick("tween_track").filter(|_| editable && ours) {
            let clip = name.clone();
            *request = Some(TweenRequest::AddTrack { clip, property });
        }
        let picked = self.take_pick("tween_mode").filter(|_| editable && ours);
        let mode = MODES.iter().find(|(_, n)| picked.as_deref() == Some(*n));
        if let Some((mode, _)) = mode.filter(|(m, _)| *m != clip.mode) {
            *request = Some(options(TweenClipOptions {
                mode: Some(*mode),
                // loop / ping_pong never finish: drop the event instead of failing.
                on_finish: (*mode != TweenMode::Once && !clip.on_finish.is_empty())
                    .then(String::new),
                ..Default::default()
            }));
        }
        let mut strip = Strip {
            width: panel.size("strip").x,
            length: clip.length(),
            clip,
        };
        let cell = self.tween_strip.clone();
        let gestures = cell.get().take(ui.input(|i| i.time), panel.holds());
        for gesture in gestures {
            if let Some((track, index, time)) = state.gesture(gesture, &strip, editable) {
                let clip = name.clone();
                *request = Some(TweenRequest::MoveKey {
                    clip,
                    track,
                    index,
                    time,
                });
            }
        }
        panel.end(ui, Some("strip"), |panel| {
            let of = || {
                let mut key = Key::default();
                key.add((version, &self.selected));
                key
            };
            let v = &mut panel.values();
            state.write(v, clips, &strip, (bindings, editable), of);
            let size = panel.size("strip");
            strip.width = size.x;
            if state.paint(&mut cell.get(), &strip, size, &name, of()) {
                panel.redraw();
            }
        })?;
        panel.drew(state.subject());
        if next.is_some() {
            // In the next frame ([`TweenUi::switch`]): the caller runs the commands of
            // this one, and has the bindings of the clip shown in it.
            state.next = next;
            ui.ctx().request_repaint();
        }
        #[cfg(test)]
        {
            cell.get().mark(panel.rect("strip"), &mut self.rects);
            for id in [
                "mode",
                "autoplay",
                "play_on",
                "events",
                "bind",
                "record_key",
                "remove_key",
                "add_track",
                "stop",
                "remove_clip",
            ] {
                let rect = panel.rect(id);
                self.rects.extend(rect.map(|r| (format!("tween:{id}"), r)));
            }
            // The items of a loop have no name of their own: found by what they say.
            for (at, r) in panel.text_places("x")?.into_iter().enumerate() {
                let event = &bindings.plays[at].event;
                self.rects.insert(format!("tween:unbind:{event}"), r);
            }
            for name in clips.clips.keys() {
                let places = panel.text_places(name)?;
                let first = places.into_iter().next();
                self.rects
                    .extend(first.map(|r| (format!("tween:clip:{name}"), r)));
            }
        }
        Ok(())
    }
}

impl super::PlayOn {
    /// Which call it is, and of what: a number alone is another one's in the next revision.
    fn id(&self) -> String {
        format!("{}:{}:{}", self.binding, self.call, self.event)
    }
}

impl TweenUi {
    /// Shows the clip that was picked in the last frame, before anything asks which one it is.
    pub(in crate::editor) fn switch(&mut self) {
        if let Some(clip) = self.next.take() {
            self.show(clip);
        }
    }

    fn show(&mut self, clip: String) {
        self.clip = Some(clip);
        (self.key, self.track, self.drag) = (None, 0, None);
    }

    fn write(
        &self,
        v: &mut Values,
        clips: &TweenClips,
        strip: &Strip,
        (bindings, editable): (&Bindings, bool),
        of: impl Fn() -> Key,
    ) {
        let clip = strip.clip;
        let name = self.clip.as_deref().unwrap_or_default();
        let mut key = of();
        key.add(name);
        list(v, ["clips", "clips_key"], key, || {
            let item = |n: &String| {
                let [front, back] = if n == name {
                    [theme::ACCENT, theme::ACCENT_SOFT]
                } else {
                    [theme::TEXT, theme::CARD]
                };
                record([("name", text(n)), ("ink", ink(front)), ("back", ink(back))])
            };
            clips.clips.keys().map(item).collect()
        });
        let mut key = of();
        key.add(name);
        list(v, ["plays", "plays_key"], key, || {
            let item = |play: &super::PlayOn| {
                let event = &play.event;
                let back = if play.reverse { " (reverse)" } else { "" };
                record([
                    ("id", text(play.id())),
                    ("text", text(format_args!("{event}{back}"))),
                    ("tip", text(format_args!("Stop playing on {event}"))),
                ])
            };
            bindings.plays.iter().map(item).collect()
        });
        let mode = MODES.iter().find(|(m, _)| *m == clip.mode);
        v.text("mode", mode.map_or("", |(_, n)| n));
        v.flag("autoplay", clip.autoplay);
        v.flag("fixed", !editable);
        let length = strip.length;
        v.text("length", format_args!("{length:.2} s · ×{}", clip.speed));
        for name in PLAY_ON {
            v.text(name, &self.play_on);
        }
        let fixed = (!editable).then_some("Edits wait for Stop, or for the open draft");
        for control in [&MODE, &EVENTS, &RECORD, &TRACK, &REMOVE] {
            control.blocked(v, fixed);
        }
        STOP.blocked(v, fixed);
        v.flag("previewing", self.preview);
        let event = self.play_on.trim();
        let bound = bindings.plays.iter().any(|p| p.event == event);
        let why = if event.is_empty() {
            Some("Type or pick an event")
        } else {
            bound.then_some("The clip already plays on this event")
        };
        BIND.blocked(v, fixed.or(why));
        let none = self.key.is_none().then_some("Select a key");
        DELETE.blocked(v, fixed.or(none));
        v.length("strip_h", strip.high());
        match (&self.live, self.playhead(name, length)) {
            (Some(_), Some(t)) => v.text("state", format_args!("live {t:.2} s (Play)")),
            (Some((c, _)), None) => v.text("state", format_args!("live: {c} is playing")),
            _ => {
                let last = clip.tracks.len().saturating_sub(1);
                let track = clip.tracks.get(self.track.min(last));
                let track = track.map_or(String::new(), |t| track_label(&t.target, &t.property));
                let preview = if self.preview { " · previewing" } else { "" };
                let time = self.time;
                v.text(
                    "state",
                    format_args!("playhead {time:.2} s · {track}{preview}"),
                );
            }
        }
    }
}
