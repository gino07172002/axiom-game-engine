//! The Effects Atlas HUD: header, catalog and the exhibit's panel around the 3D view. The view
//! itself is an area: dragging turns or moves the camera, the wheel zooms, and on the overview
//! map a click enters an exhibit.
use super::{call, nearest, Pedestal, Showcase, ORBIT_RATE};
use axiom_core::gameplay::RuntimeCommand;
use axiom_runtime::{
    marks::{Painter, TextStyle},
    plugin_hud::{AreaButton, AreaEvent, AreaInput, Hud, HudCommand, HudFrame, HudValues, HudView},
    ui::Action,
    world::RuntimeState,
};
use serde_json::{json, Value};
use std::{borrow::Cow, fmt::Write};

const MINT: [u8; 4] = [102, 245, 205, 255];
const GOLD: [u8; 4] = [242, 184, 108, 255];

impl Showcase {
    /// The document for the exhibit shown. Every exhibit has its own, so its sliders start at
    /// their own values and the catalog comes up scrolled to it.
    pub(crate) fn write_document(&self) -> String {
        let mut out = String::from(
            r##"use Studio

Window #root "" pointer_events=none:
  Column fill gap=0:
    Row #header h=52 pad=10 gap=10 align=center bg=#0d151b pointer_events=auto:
      Text "AXIOM / EFFECTS ATLAS" font=18 color=#66f5cd
      Button #previous @previous h=26 weight=400 visible=@inside tooltip="上一站 (←)" -> previous
      Text #place @place font=14 weight=700 color=#f2b86c
      Button #next @next h=26 weight=400 tooltip="下一站 (→)" -> next
      Box fill h=1
      Button #overview "總覽地圖 [O]" h=26 weight=400 disabled=@outside -> overview
      Button #play "PLAY" h=26 weight=400 visible=@stopped -> play
      Button #pause "PAUSE" h=26 weight=400 visible=@playing -> pause
      Button #exit "EXIT" h=26 weight=400 -> exit
    Row fill gap=0:
      Column #catalog w=250 pad=8 gap=6 bg=#0d151b pointer_events=auto:
        Text "FEATURE TOUR" font=12 color=#f2b86c
        Text "點選展台，或在地圖上點展示座" font=13 color=#8c9ca0
        ScrollView #stations w=234 fill:
          Column w=222 gap=2:
"##,
        );
        // Writing to a String cannot fail.
        let mut category = "";
        for (i, id) in self.order().into_iter().enumerate() {
            let station = &self.tour.stations[id];
            if station.category != category {
                category = &station.category;
                let title = if category == "materials" {
                    "MATERIALS / 材質"
                } else {
                    "PARTICLES / 粒子"
                };
                let _ = writeln!(out, "            Text \"{title}\" font=13 color=#66f5cd");
            }
            let bg = if self.active.as_ref() == Some(id) {
                "#205c4e"
            } else {
                "#0d151b"
            };
            let _ = writeln!(
                out,
                "            Button #station_{i} @title_{i} w=220 h=22 weight=400 text_align=left bg={bg} \
                 border={bg} tooltip=@about_{i} -> station_{i}"
            );
        }
        out.push_str(
            r##"      Column fill gap=0:
        Box #view fill hit pointer_events=auto
        Column #inspector min_h=100 pad=10 gap=6 bg=#0d151b pointer_events=auto:
"##,
        );
        let Some(station) = self.active.as_ref().map(|id| &self.tour.stations[id]) else {
            out.push_str(
                r##"          Text "A field guide to surfaces, light and motion" font=20 color=#66f5cd
          Text @guide font=13 color=#d0d0d0
          Text "左鍵拖曳平移地圖 · 滾輪縮放 · 點選展台進入 · → 開始導覽" font=11 color=#8c9ca0
"##,
            );
            return out;
        };
        out.push_str(
            r##"          Row gap=10 align=center:
            Text #title @title font=18 color=#66f5cd
            Text @implementation font=13 color=#f2b86c
            Button #orbit @orbit h=24 weight=400 -> orbit
            Button #reset "重置視角" h=24 weight=400 -> reset
"##,
        );
        if station.emitter.is_some() {
            out.push_str("            Button #replay \"重播 VFX\" h=24 weight=400 -> replay\n");
        }
        out.push_str("          Text #description @description font=13 color=#d0d0d0\n");
        if !station.controls.is_empty() {
            out.push_str("          Row gap=10 align=center:\n");
        }
        for (i, control) in station.controls.iter().enumerate() {
            let (min, max) = (control.min, control.max);
            let _ = writeln!(
                out,
                "            Slider #control_{i} w=240 h=22 min={min} max={max} show_value=false \
                 <-> control_{i} -> control_{i}\n            \
                 Text #label_{i} @label_{i} font=13 color=#d0d0d0"
            );
        }
        out.push_str(
            r##"          Text "左鍵拖曳旋轉 · 右鍵拖曳平移 · 滾輪縮放 · 雙擊重置視角 · ←/→ 上一站/下一站 · O 總覽地圖" font=11 color=#8c9ca0
"##,
        );
        out
    }

    /// The exhibit's place in the tour.
    fn index(&self) -> Option<usize> {
        let id = self.active.as_ref()?;
        self.order().iter().position(|p| *p == id)
    }
}

/// What a control of an exhibit is set to in the content.
fn stored(state: &RuntimeState, control: &super::Control) -> f64 {
    let resource = state.compiled.source.resources.get(&control.resource);
    resource
        .and_then(|v| v.pointer(&control.field))
        .and_then(Value::as_f64)
        .unwrap_or(control.default)
}

impl Hud for Showcase {
    fn document(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.document)
    }

    fn menu(&self) -> bool {
        true
    }

    fn update(&self, state: &RuntimeState, view: &HudView, values: &mut HudValues) -> bool {
        let station = self.active.as_ref().map(|id| &self.tour.stations[id]);
        if values.revised() {
            let order = self.order();
            for (i, id) in order.iter().enumerate() {
                let station = &self.tour.stations[*id];
                values.text(&format!("title_{i}"), &station.title);
                values.text(&format!("about_{i}"), &station.description);
            }
            let index = self.index();
            values.flag("inside", index.is_some());
            values.flag("outside", index.is_none());
            let at = |i: usize| self.short(order[i % order.len()]);
            values.text("next", format_args!("{} →", at(index.map_or(0, |i| i + 1))));
            if let Some(i) = index {
                let before = at(i + order.len() - 1);
                values.text("previous", format_args!("← {before}"));
                values.text("place", format_args!("{} / {}", i + 1, order.len()));
                if values.fresh() {
                    values.reveal("stations", &format!("station_{i}"));
                }
            } else {
                values.text("place", "總覽地圖");
                values.text(
                    "guide",
                    format_args!(
                        "{} 個獨立展台。點地圖上的展示座或左側清單進入；也可按 → 從第一站依序參觀。\
                         材質與效果參數可儲存為內容修訂。",
                        order.len()
                    ),
                );
            }
            if let Some(station) = station {
                values.text("title", &station.title);
                values.text("implementation", &station.implementation);
                values.text("description", &station.description);
            }
        }
        values.flag("playing", view.playing);
        values.flag("stopped", !view.playing);
        if let Some(station) = station {
            values.text(
                "orbit",
                if self.orbit {
                    "停止環繞"
                } else {
                    "自動環繞"
                },
            );
            for ((name, label), control) in CONTROLS.iter().zip(&station.controls) {
                let shown = values.slider(name, stored(state, control));
                values.text(label, format_args!("{}  {shown:.2}", control.label));
            }
        }
        true
    }

    fn paint(&self, state: &RuntimeState, _view: &HudView, painter: &mut Painter) {
        if self.active.is_some() {
            return;
        }
        let pedestals = self.pedestals(state, painter.size());
        let hovered = painter.pointer().and_then(|at| nearest(&pedestals, at));
        let mut label = |p: &Pedestal| {
            let hot = hovered == Some(p.id);
            // Codes stay readable when zoomed out; the hovered pedestal shows its full name.
            let name = self.short(p.id);
            let text = if hot {
                name
            } else {
                name.split(' ').next().unwrap_or_default()
            };
            let style = TextStyle {
                size: if hot { 14.0 } else { 12.0 },
                color: if hot { [0, 0, 0, 255] } else { MINT },
                ..Default::default()
            };
            let [w, h] = painter.text_size(text, &style);
            let (w, h) = (w + 10.0, h + 4.0);
            let [x, y] = p.label;
            let back = if hot { GOLD } else { [8, 14, 18, 190] };
            painter.rect([x - w * 0.5, y - h * 0.5, w, h], 4.0, back);
            painter.text(p.label, [0.5, 0.5], text, &style);
        };
        // The hovered label comes last so its full name sits on top of its neighbours.
        for p in pedestals.iter().filter(|p| hovered != Some(p.id)) {
            label(p);
        }
        for p in pedestals.iter().filter(|p| hovered == Some(p.id)) {
            label(p);
        }
    }

    fn action(&self, state: &RuntimeState, command: &HudCommand) -> Option<Action> {
        let number =
            |prefix: &str| -> Option<usize> { command.name.strip_prefix(prefix)?.parse().ok() };
        let station = || self.tour.stations.get(self.active.as_ref()?);
        if let Some(i) = number("station_") {
            let order = self.order();
            return Some(call("focus", json!({"station": order.get(i)?})));
        }
        if let Some(i) = number("control_") {
            let control = station()?.controls.get(i)?;
            // Sliders count in f32.
            let value = (command.value? * 1000.0).round() / 1000.0;
            let edit = json!({"op":"apply","expected_rev":state.revision,"edits":[{
                "kind":"set_field","target":{"kind":"resource","id":control.resource},
                "field":control.field,"value":value.clamp(control.min, control.max)}]});
            return Some(Action::Apply(edit.to_string()));
        }
        match command.name.as_str() {
            "previous" => Some(call("next", json!({"direction":-1}))),
            "next" => Some(call("next", json!({"direction":1}))),
            "overview" => Some(call("overview", json!({}))),
            "play" => Some(Action::Start),
            "pause" => Some(Action::Pause),
            "exit" => Some(Action::Quit),
            "orbit" => Some(call("orbit", json!({"enabled":!self.orbit}))),
            "reset" => Some(call("reset_view", json!({}))),
            "replay" => Some(Action::Gameplay(RuntimeCommand::Call {
                capability: "vfx".into(),
                action: "restart".into(),
                args: json!({"id":station()?.emitter.as_ref()?}),
            })),
            _ => None,
        }
    }

    fn areas(&self) -> &[&str] {
        &["view"]
    }

    fn area(&self, state: &RuntimeState, event: &AreaEvent) -> Option<Action> {
        let [_, _, w, h] = event.rect;
        let view = |mut args: Value| {
            args["aspect"] = json!(w / h);
            Some(call("view", args))
        };
        match event.input {
            AreaInput::Drag(AreaButton::Primary, [x, y]) if self.active.is_some() => {
                view(json!({"orbit": -x * 0.008, "pitch": y * 0.006}))
            }
            AreaInput::Drag(_, [x, y]) => view(json!({"pan": [x / w, y / h]})),
            AreaInput::Wheel(points) => view(json!({"zoom": (-points * 0.0018).exp()})),
            AreaInput::DoubleClick => Some(call("reset_view", json!({}))),
            AreaInput::Click(AreaButton::Primary) if self.active.is_none() => {
                // The window's size follows from the view's: its camera covers it.
                let slot = state.compiled.indices[&self.tour.camera];
                let vp = state.compiled.entities[slot].camera.as_ref()?.viewport;
                let pedestals = self.pedestals(state, [w / vp[2], h / vp[3]]);
                let id = nearest(&pedestals, event.at)?;
                Some(call("focus", json!({"station":id})))
            }
            AreaInput::Click(_) => None,
        }
    }

    /// The 3D view keeps to the space the panels leave, and turns with real time.
    fn frame(&self, state: &RuntimeState, view: &HudView, frame: &HudFrame) -> Option<Action> {
        let ([w, h], [x, y, vw, vh]) = (frame.size, frame.rect("view")?);
        let desired = [x / w, y / h, vw / w, vh / h];
        let slot = state.compiled.indices[&self.tour.camera];
        let viewport = state.compiled.entities[slot].camera.as_ref()?.viewport;
        let off = |(a, b): (f32, f32)| (a - b).abs() > 0.002;
        if desired.into_iter().zip(viewport).any(off) {
            return Some(call("viewport", json!({"rect":desired})));
        }
        (self.active.is_some() && self.orbit && view.playing).then(|| {
            let turn = ORBIT_RATE * frame.dt.min(0.1);
            call("view", json!({"orbit":turn,"aspect":vw / vh,"auto":true}))
        })
    }
}

/// An exhibit has at most this many controls (`Tour::validate`): the path of each one's slider
/// and of its label.
const CONTROLS: [(&str, &str); 4] = [
    ("control_0", "label_0"),
    ("control_1", "label_1"),
    ("control_2", "label_2"),
    ("control_3", "label_3"),
];
