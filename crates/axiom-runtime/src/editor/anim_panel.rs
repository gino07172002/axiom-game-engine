//! The Animation tab, drawn by Axiom UI.
use super::super::bars::{hex, Values};
use super::super::canvas::{Canvas, Gesture, Key, Painter};
use super::super::icons::Icon;
use super::super::panel::{icon, Panel, Spec};
use super::super::parts::{control, list, opens, record, text, Control, BUTTON};
use super::super::{theme, Editor};
use super::{tick_at, Ability, AnimUi, Intent, Model, LABELS, MARKER, ROW, RULER};
use crate::ui_shell::{pos2, vec2, Align2, Color32, Pos2, Rect, Ui, Vec2};
use axiom_core::ops::AbilityEventEdit;
use axiom_ui::PointerButton;
use std::collections::BTreeMap;

type Clips = BTreeMap<String, f32>;

const ENTITY: Control = control!("entity");
const CLIP: Control = control!("clip");
const POSED: Control = control!("posed");
const UNPOSED: Control = control!("unposed");
const ADD: Control = control!("add");
const SOUND: Control = control!("sound");
const EVENT_SOUND: Control = control!("event_sound");
const DELETE: Control = control!("delete");

pub(super) fn spec(scale: f32, strip: &super::CanvasCell) -> Spec {
    let muted = hex(theme::MUTED);
    let front = hex(theme::TEXT);
    let chevron = opens(scale);
    let pose = "Pose the model at the playhead in the Scene view (edit mode; nothing is written)";
    let eye = |shape, shown| {
        let shape = icon(shape, 16.0, scale);
        format!("w=30 {shape} visible=@{shown} tooltip=\"{pose}\"")
    };
    let label = |id: &str, color: &str, more: &str| {
        format!("Text #{id} @{id} h=24 font=12.5 color={color} {more}\n")
    };
    let mut document = format!(
        "use Studio\n\nWindow #root \"\":\n  Column fill gap=6:\n    \
         Text #none \"No object with an animation.player (and a loaded model) in this world.\" \
         visible=@none wrap=true font=12.5 color={muted}\n    WrapRow #bar gap=8 visible=@some:\n"
    );
    for line in [
        ENTITY.button("@entity", &chevron),
        CLIP.button("@clip", &chevron),
        POSED.toggle("\"\"", &eye(Icon::Eye, "posing")),
        UNPOSED.toggle("\"\"", &eye(Icon::EyeOff, "still")),
        label("time", &front, "font_family=monospace"),
    ] {
        document += &format!("      {line}");
    }
    document += &format!(
        "    WrapRow #unused gap=8 visible=@unused:\n      \
         Text \"No ability plays this clip, so it has no events. Abilities:\" h=24 font=12 color={muted}\n      \
         for a in @playable key=a.id:\n        \
         Button @a.label {BUTTON} bg={} color={front} -> open(@a.clip)\n    \
         Board #strip h=@strip_h visible=@some\n    WrapRow #events gap=8 visible=@used:\n",
        hex(theme::CONTROL)
    );
    let selected = "visible=@picked";
    for line in [
        ADD.button("@add", "tooltip=@add_tip"),
        SOUND.button("@sound", &chevron),
        label("to", &muted, ""),
        format!("Column w=1 h=24 bg={} {selected}\n", hex(theme::BORDER)),
        label("event", &front, selected),
        EVENT_SOUND.button("@event_sound", &format!("{chevron} {selected}")),
        DELETE.button(
            "\"Delete event\"",
            &format!("{} {selected}", icon(Icon::Delete, 14.0, scale)),
        ),
    ] {
        document += &format!("      {line}");
    }
    Spec {
        document,
        widgets: vec![("Board", strip.widget())],
    }
}

/// Where things are on the strip: the ruler, the clip's row (scrub) and one row per ability
/// (windows and event markers).
struct Strip<'a> {
    width: f32,
    rows: &'a [&'a Ability],
}

impl Strip<'_> {
    fn span(&self) -> f32 {
        (self.width - LABELS - 10.0).max(1.0)
    }
    fn x(&self, f: f32) -> f32 {
        LABELS + 5.0 + f.clamp(0.0, 1.0) * self.span()
    }
    /// The part of the clip at `x`.
    fn part(&self, x: f32) -> f32 {
        ((x - LABELS - 5.0) / self.span()).clamp(0.0, 1.0)
    }
    /// The ability whose row is at `y`.
    fn row(&self, y: f32) -> Option<&Ability> {
        let row = ((y - RULER) / ROW).floor();
        (row >= 1.0).then(|| self.rows.get(row as usize - 1).copied())?
    }
    fn marker(&self, a: &Ability, tick: u32) -> f32 {
        self.x(tick as f32 / a.duration.max(1) as f32)
    }
    fn hit(&self, p: Pos2) -> Option<(&Ability, usize)> {
        let a = self.row(p.y)?;
        let near = |(tick, _): &(u32, String)| (self.marker(a, *tick) - p.x).abs() <= MARKER + 1.0;
        a.events.iter().position(near).map(|i| (a, i))
    }
}

impl AnimUi {
    fn gesture(
        &mut self,
        gesture: Gesture,
        strip: &Strip,
        length: f32,
        editable: bool,
        intents: &mut Vec<Intent>,
    ) {
        const LEFT: PointerButton = PointerButton::Left;
        let scrub = |ui: &mut Self, x: f32| {
            ui.time = strip.part(x) * length;
            ui.preview = true;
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
                if let Some((a, i)) = strip.hit(p) {
                    intents.push(Intent::Select(Some((a.id.clone(), i))));
                    self.ability = Some(a.id.clone());
                    if editable && matches!(gesture, Gesture::DragStart { .. }) {
                        self.drag = Some((a.id.clone(), i, a.events[i].0));
                    }
                } else if p.x >= LABELS {
                    if let Some(a) = strip.row(p.y) {
                        self.ability = Some(a.id.clone());
                    }
                    intents.push(Intent::Select(None));
                    scrub(self, p.x);
                }
            }
            Gesture::Drag {
                button: LEFT, at, ..
            } => match &mut self.drag {
                Some((id, _, tick)) => {
                    if let Some(a) = strip.rows.iter().find(|a| &a.id == id) {
                        *tick = tick_at(strip.part(at.x), a.duration);
                    }
                }
                None if at.x >= LABELS => scrub(self, at.x),
                None => {}
            },
            Gesture::DragEnd { button: LEFT, .. } => {
                if let Some((id, index, tick)) = self.drag.take() {
                    let row = strip.rows.iter().find(|a| a.id == id);
                    let event = row.and_then(|a| a.events.get(index));
                    if event.is_some_and(|(t, _)| *t != tick) {
                        intents.push(Intent::Edit(id, AbilityEventEdit::Move { index, tick }));
                    }
                }
            }
            Gesture::Cancel => self.drag = None,
            _ => {}
        }
    }

    /// Draws the strip if it changed.
    fn paint(
        &self,
        canvas: &mut Canvas,
        strip: &Strip,
        size: Vec2,
        clip: &str,
        length: f32,
    ) -> bool {
        let mut key = Key::default();
        key.add((self.builds, clip, &self.ability, &self.selected, &self.drag))
            .nums([self.time, length, size.x, size.y]);
        canvas.paint(key, |p| {
            let all = Rect::from_min_size(Pos2::ZERO, size);
            p.rect(all, f32::from(theme::RADIUS), theme::FIELD, None);
            // Ruler: a tick every tenth of the clip, labelled every fifth (seconds).
            for i in 0..=10 {
                let f = i as f32 / 10.0;
                let x = strip.x(f);
                let top = if i % 5 == 0 { 3.0 } else { 10.0 };
                p.line(pos2(x, top), pos2(x, size.y), 1.0, theme::BORDER);
                if i % 5 == 0 {
                    let (dx, align) = if i == 10 {
                        (-3.0, Align2::RIGHT_TOP)
                    } else {
                        (3.0, Align2::LEFT_TOP)
                    };
                    let text = format!("{:.2}s", f * length);
                    p.mono(pos2(x + dx, 2.0), align, &text, 10.0, theme::MUTED);
                }
            }
            let row = |r: usize| RULER + ROW * r as f32;
            let left = Align2::LEFT_CENTER;
            p.text(pos2(8.0, row(0) + ROW * 0.5), left, clip, 12.0, theme::TEXT);
            let bar = [
                pos2(strip.x(0.0), row(0) + 6.0),
                pos2(strip.x(1.0), row(1) - 6.0),
            ];
            p.rect(
                Rect::from_min_max(bar[0], bar[1]),
                4.0,
                theme::CONTROL,
                None,
            );
            for (r, a) in strip.rows.iter().enumerate() {
                self.draw_ability(p, strip, a, row(r + 1));
            }
            let x = strip.x(self.time / length);
            p.line(pos2(x, 0.0), pos2(x, size.y), 1.5, theme::ERROR);
            #[cfg(test)]
            p.place("anim:strip".into(), all);
        })
    }

    fn draw_ability(&self, p: &mut Painter, strip: &Strip, a: &Ability, top: f32) {
        let current = self.ability.as_deref() == Some(a.id.as_str());
        if current {
            let row = Rect::from_min_size(pos2(0.0, top), vec2(strip.width, ROW));
            p.rect(row, 0.0, theme::ACCENT_SOFT.gamma_multiply(0.5), None);
        }
        let ink = if current { theme::ACCENT } else { theme::TEXT };
        let middle = top + ROW * 0.5;
        let left = Align2::LEFT_CENTER;
        p.text(pos2(8.0, middle), left, &a.id, 12.0, ink);
        let ticks = format!("{}t", a.duration);
        let at = pos2(LABELS - 6.0, middle);
        p.mono(at, Align2::RIGHT_CENTER, &ticks, 10.0, theme::MUTED);
        for (name, start, end) in &a.windows {
            let color = match *name {
                "active" => theme::ACCENT,
                "invulnerable" => theme::PREFAB,
                "dodge_window" => theme::SUCCESS,
                _ => theme::WARNING,
            };
            let from = strip.marker(a, *start);
            let to = strip.marker(a, *end).max(from + 2.0);
            let window = Rect::from_min_max(pos2(from, top + ROW - 7.0), pos2(to, top + ROW - 3.0));
            p.rect(window, 1.0, color.gamma_multiply(0.7), None);
        }
        for (i, (tick, sound)) in a.events.iter().enumerate() {
            let is = |id: &String, j: &usize| *id == a.id && *j == i;
            let dragged = self.drag.as_ref().filter(|(id, j, _)| is(id, j));
            let tick = dragged.map_or(*tick, |(.., t)| *t);
            let at = pos2(strip.marker(a, tick), top + ROW * 0.42);
            let selected = self.selected.as_ref().is_some_and(|(id, j)| is(id, j));
            let fill = if selected || dragged.is_some() {
                theme::WARNING
            } else {
                theme::SUCCESS
            };
            p.diamond(at, MARKER, fill, Color32::BLACK);
            let label = at + vec2(MARKER + 2.0, 0.0);
            p.text(label, left, sound, 10.0, theme::TEXT);
            #[cfg(test)]
            p.place(
                format!("anim:event:{}:{i}", a.id),
                Rect::from_center_size(at, Vec2::splat(MARKER * 2.0)),
            );
        }
    }
}

impl Editor {
    /// Settles on a clip the model has, and on what "+ Event" adds.
    fn anim_choose(&mut self, clips: &Clips, model: &Model) {
        let a = &mut self.tuning.anim;
        if a.clip.as_ref().is_none_or(|c| !clips.contains_key(c)) {
            // Prefer a clip an ability plays (its events are what the tab edits).
            let played = model.abilities.iter().map(|a| &a.clip);
            a.clip = played
                .filter(|c| clips.contains_key(*c))
                .chain(clips.keys())
                .next()
                .cloned();
        }
        let mut rows = model.rows(a.clip.as_deref().unwrap_or_default());
        let known = |id: &String| rows.clone().any(|a| &a.id == id);
        if !a.ability.as_ref().is_some_and(known) {
            if let Some(first) = rows.next() {
                a.ability = Some(first.id.clone());
            }
        }
        if a.sound.is_empty() || !model.cues.contains(&a.sound) {
            a.sound = model.cues.first().cloned().unwrap_or_default();
        }
    }

    /// A frame of the panel for the model `entity` (`None`: the world has none).
    pub(super) fn animation_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        catalog: &BTreeMap<String, Clips>,
        model: &Model,
        intents: &mut Vec<Intent>,
    ) -> anyhow::Result<()> {
        panel.about(self.tuning.anim.subject(model));
        panel.begin(ui)?;
        let editable = !self.previewing;
        for (menu, pick) in
            ["anim_entity", "anim_clip", "anim_sound"].map(|menu| (menu, self.take_pick(menu)))
        {
            let a = &mut self.tuning.anim;
            match (menu, pick) {
                (_, None) => {}
                ("anim_entity", pick) => {
                    a.entity = pick;
                    a.clip = None;
                    a.selected = None;
                }
                ("anim_clip", pick) => {
                    a.clip = pick;
                    a.time = 0.0;
                    a.selected = None;
                }
                (_, Some(sound)) => a.sound = sound,
            }
        }
        let entity = self.tuning.anim.entity.as_ref();
        let clips = entity.and_then(|e| catalog.get(e));
        let Some(clips) = clips else {
            panel.take();
            return panel.end(ui, None, |panel| {
                let mut v = panel.values();
                v.flag("none", true);
                for name in ["some", "unused", "used"] {
                    v.flag(name, false);
                }
            });
        };
        self.anim_choose(clips, model);
        if let Some(sound) = self.take_pick("anim_event_sound") {
            let a = &mut self.tuning.anim;
            let now = a.selected.clone().zip(a.event(model).cloned());
            // Another event can be selected since the menu was opened.
            if let Some(((id, index), _)) = a.menu_for.take().filter(|of| now.as_ref() == Some(of))
            {
                intents.push(Intent::Edit(id, AbilityEventEdit::Sound { index, sound }));
            }
        }
        for action in panel.take() {
            self.animation_action(ui, panel, &action, (catalog, clips), model, intents);
        }
        self.anim_choose(clips, model);
        let a = &mut self.tuning.anim;
        let clip = a.clip.clone().unwrap_or_default();
        let length = clips.get(&clip).copied().unwrap_or(0.0).max(1e-3);
        let rows: Vec<&Ability> = model.rows(&clip).collect();
        let cell = a.strip.clone();
        let mut strip = Strip {
            width: panel.size("strip").x,
            rows: &rows,
        };
        let gestures = cell.get().take(ui.input(|i| i.time), panel.holds());
        for gesture in gestures {
            a.gesture(gesture, &strip, length, editable, intents);
        }
        if !intents.is_empty() {
            // They are done after the frame.
            ui.ctx().request_repaint();
        }
        panel.end(ui, Some("strip"), |panel| {
            let a = &self.tuning.anim;
            let v = &mut panel.values();
            v.flag("none", false);
            v.flag("some", true);
            v.flag("unused", rows.is_empty());
            v.flag("used", !rows.is_empty());
            if rows.is_empty() {
                let playable = || {
                    model
                        .abilities
                        .iter()
                        .filter(|x| clips.contains_key(&x.clip))
                };
                let mut key = Key::default();
                key.add((a.builds, &a.entity));
                list(v, ["playable", "playable_key"], key, || {
                    let item = |x: &Ability| {
                        let label = format!("{} ({})", x.id, x.clip);
                        record([
                            ("id", text(&x.id)),
                            ("clip", text(&x.clip)),
                            ("label", text(label)),
                        ])
                    };
                    playable().map(item).collect()
                });
            }
            let rows_high = ROW * (1 + rows.len()) as f32;
            v.length("strip_h", RULER + rows_high + 4.0);
            a.write(v, &rows, clips, length, (model, editable));
            let size = panel.size("strip");
            strip.width = size.x;
            if a.paint(&mut cell.get(), &strip, size, &clip, length) {
                panel.redraw();
            }
        })?;
        panel.drew(self.tuning.anim.subject(model));
        #[cfg(test)]
        {
            cell.get().mark(panel.rect("strip"), &mut self.rects);
            for (key, id) in [
                ("anim:entity", "entity"),
                ("anim:clip", "clip"),
                ("anim:preview", "posed"),
                ("anim:preview", "unposed"),
                ("anim:add_event", "add"),
                ("anim:sound", "sound"),
                ("anim:event_sound", "event_sound"),
                ("anim:delete_event", "delete"),
            ] {
                self.rects
                    .extend(panel.rect(id).map(|r| (key.to_owned(), r)));
            }
        }
        Ok(())
    }

    fn animation_action(
        &mut self,
        ui: &Ui,
        panel: &Panel,
        action: &axiom_ui::ActionRef,
        (catalog, clips): (&BTreeMap<String, Clips>, &Clips),
        model: &Model,
        intents: &mut Vec<Intent>,
    ) {
        let a = &mut self.tuning.anim;
        let same = |names: &[String]| names.iter().map(|n| (n.clone(), n.clone())).collect();
        match action.name.as_str() {
            "posed" | "unposed" => a.preview = !a.preview,
            "open" => {
                a.clip = action.args.first().cloned();
                a.time = 0.0;
            }
            "add" => {
                let clip = a.clip.as_deref().unwrap_or_default();
                let length = clips.get(clip).copied().unwrap_or(0.0).max(1e-3);
                let on = |x: &&Ability| Some(&x.id) == a.ability.as_ref();
                if let Some(ability) = model.rows(clip).find(on) {
                    let tick = tick_at(a.time / length, ability.duration);
                    let sound = a.sound.clone();
                    let add = AbilityEventEdit::Add { tick, sound };
                    intents.push(Intent::Edit(ability.id.clone(), add));
                }
            }
            "delete" => {
                if let Some((id, index)) = a.selected.clone() {
                    intents.push(Intent::Edit(id, AbilityEventEdit::Remove { index }));
                }
            }
            "entity" => {
                let names = catalog.keys().map(|e| (e.clone(), e.clone())).collect();
                let now = |e: &Editor, name: &str| e.tuning.anim.entity.as_deref() == Some(name);
                self.drop_down(
                    ui,
                    panel,
                    ["animation", "entity", "anim_entity"],
                    names,
                    now,
                );
            }
            "clip" => {
                let items = clips.iter().map(|(c, d)| {
                    let mut label = format!("{c}  {d:.2} s");
                    let used = model.rows(c).count();
                    if used > 0 {
                        label += &format!("  · {used} ability");
                    }
                    (label, c.clone())
                });
                let now = |e: &Editor, clip: &str| e.tuning.anim.clip.as_deref() == Some(clip);
                self.drop_down(
                    ui,
                    panel,
                    ["animation", "clip", "anim_clip"],
                    items.collect(),
                    now,
                );
            }
            "sound" => {
                let now = |e: &Editor, cue: &str| e.tuning.anim.sound == cue;
                self.drop_down(
                    ui,
                    panel,
                    ["animation", "sound", "anim_sound"],
                    same(&model.cues),
                    now,
                );
            }
            "event_sound" => {
                a.menu_for = a.selected.clone().zip(a.event(model).cloned());
                let event = a
                    .event(model)
                    .map_or(String::new(), |(_, sound)| sound.clone());
                let now = move |_: &Editor, cue: &str| cue == event;
                let place = ["animation", "event_sound", "anim_event_sound"];
                self.drop_down(ui, panel, place, same(&model.cues), now);
            }
            _ => {}
        }
    }
}

impl AnimUi {
    /// What the controls act on.
    fn subject(&self, model: &Model) -> u64 {
        let mut key = Key::default();
        key.add((&self.entity, &self.clip, &self.ability, &self.selected));
        key.add(self.event(model)).finish()
    }

    /// The selected event.
    fn event<'a>(&self, model: &'a Model) -> Option<&'a (u32, String)> {
        let (id, index) = self.selected.as_ref()?;
        let clip = self.clip.as_deref()?;
        let row = |a: &&Ability| &a.id == id && a.clip == clip;
        model.abilities.iter().find(row)?.events.get(*index)
    }

    fn write(
        &self,
        v: &mut Values,
        rows: &[&Ability],
        clips: &Clips,
        length: f32,
        (model, editable): (&Model, bool),
    ) {
        v.text("entity", self.entity.as_deref().unwrap_or_default());
        let clip = self.clip.as_deref().unwrap_or_default();
        let whole = clips.get(clip).copied().unwrap_or(0.0);
        v.text("clip", format_args!("{clip}  {whole:.2} s"));
        v.flag("posing", self.preview);
        v.flag("still", !self.preview);
        POSED.on(v, true);
        UNPOSED.on(v, false);
        let t = self.time.min(length);
        let part = t / length * 100.0;
        v.text("time", format_args!("{t:.3} / {length:.2} s · {part:.0}%"));
        for control in [&ENTITY, &CLIP] {
            control.blocked(v, None);
        }
        let playing = (!editable).then_some(super::super::commands::PLAY_BLOCKED);
        for control in [&SOUND, &EVENT_SOUND, &DELETE] {
            control.blocked(v, playing);
        }
        let none = model.cues.is_empty().then_some("audio.library has no cues");
        ADD.blocked(v, playing.or(none));
        v.text("sound", &self.sound);
        let on = |a: &&&Ability| Some(&a.id) == self.ability.as_ref();
        if let Some(ability) = rows.iter().find(on) {
            let tick = tick_at(self.time / length, ability.duration);
            let (id, sound) = (&ability.id, &self.sound);
            v.text("add", format_args!("+ Event at tick {tick}"));
            let tip = format_args!("Adds a {sound} cue to {id} at the playhead");
            v.text("add_tip", tip);
            v.text("to", format_args!("to {id}"));
        }
        let event = self.event(model);
        v.flag("picked", event.is_some());
        if let (Some((id, index)), Some((tick, sound))) = (&self.selected, event) {
            let at = *tick as f32 * crate::world::FIXED_DT;
            v.text(
                "event",
                format_args!("{id} #{index} · tick {tick} ({at:.3} s)"),
            );
            v.text("event_sound", sound);
        }
    }
}
