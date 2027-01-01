//! The emitter list of the VFX tab, and beside it the curve and the gradient of an emitter with
//! the values of the key and the stop that are chosen as a form.
use super::super::bars::{hex, Values};
use super::super::canvas::{Canvas, CanvasCell, Gesture, Key, Painter};
use super::super::form_sheet::{settled, wait, Place};
use super::super::form_view::FORM;
use super::super::icons::Icon;
use super::super::panel::{icon, Panel, Spec};
use super::super::parts::{control, Control};
use super::super::rows::{Cell, Text};
use super::super::{theme, Action, Editor};
use super::{
    color32, color_at, color_edit, round3, size_at, size_edit, t_range, widest_gap, Model,
    OverLife, VfxEdit, VfxUi, BAR_H, CURVE_H, HANDLE, MAX_VFX_CURVE_KEYS, MIN_GAP,
};
use crate::ui_shell::{pos2, vec2, Align2, Color32, Pos2, Rect, Ui, Vec2};
use axiom_ui::PointerButton;
use serde_json::{json, Value};

const LEFT: PointerButton = PointerButton::Left;
/// Height of a row of the emitter list.
const ROW: f32 = 28.0;
/// Width of the form (the four numbers of a colour are read in it), and what is between it, the boards and their scroll bar.
const FORM_WIDTH: f32 = 370.0;
const GAP: f32 = 16.0;
/// The boards are side by side where each can be at least so wide, and never wider than the most.
const BOARD: [f32; 2] = [300.0, 640.0];
/// Height of the canvas of the gradient: the stops hang below the bar.
const STOPS_H: f32 = BAR_H + 12.0;

const KEY_ADD: Control = control!("key_add");
const KEY_REMOVE: Control = control!("key_remove");
const SIZE_RESET: Control = control!("size_reset");
const STOP_ADD: Control = control!("stop_add");
const STOP_REMOVE: Control = control!("stop_remove");
const COLOR_RESET: Control = control!("color_reset");

fn list_spec(_: f32) -> Spec {
    let document = format!(
        "use Studio\n\nWindow #root \"\":\n  Column fill gap=4:\n    \
         Text @count pad=0 wrap=true font=13 color={}\n    Rows #rows fill\n",
        hex(theme::TEXT)
    );
    Spec {
        document,
        widgets: vec![],
    }
}

fn chip(value: &str, color: Color32, more: &str) -> String {
    format!(
        "Row h=22 pad=4 radius=9 align=center bg={} {more}:\n  Text @{value} font=11.5 color={}\n",
        hex(theme::CONTROL),
        hex(color)
    )
}

/// Appends `lines`, `depth` steps in.
fn add(document: &mut String, depth: usize, lines: &str) {
    for line in lines.lines() {
        *document += &"  ".repeat(depth);
        *document += line;
        document.push('\n');
    }
}

/// The heading, the canvas and the buttons of one board, `depth` steps in.
fn board(
    document: &mut String,
    depth: usize,
    [title, id, kind]: [&str; 3],
    height: f32,
    tools: &[String],
) {
    let muted = hex(theme::MUTED);
    add(document, depth, "Column w=@col gap=4:");
    add(document, depth + 1, "Row h=24 gap=8 align=center:");
    let title = format!("Text \"{title}\" pad=0 font=11 color={muted}");
    add(document, depth + 2, &title);
    add(document, depth + 2, &chip(kind, theme::MUTED, ""));
    add(document, depth + 1, &format!("{id} h={height}"));
    add(document, depth + 1, "Row h=24 gap=8 align=center:");
    for tool in tools {
        add(document, depth + 2, tool);
    }
}

fn spec(scale: f32, [curve, gradient]: &[CanvasCell; 2]) -> Spec {
    let tool = |control: Control, shape, says: &str| {
        let icon = icon(shape, 16.0, scale);
        control.button("\"\"", &format!("w=30 {icon} tooltip=\"{says}\""))
    };
    let name = format!("Text @name h=22 pad=0 font=14 color={}", hex(theme::TEXT));
    let mut document = String::from(
        "use Studio\n\nWindow #root \"\":\n  Column fill gap=8:\n    WrapRow gap=8 align=center:\n",
    );
    add(&mut document, 3, &name);
    add(&mut document, 3, &chip("summary", theme::MUTED, ""));
    let changed = chip("draft", theme::WARNING, "visible=@changed");
    add(&mut document, 3, &changed);
    add(&mut document, 2, &format!("Row #below fill gap={GAP}:"));
    add(
        &mut document,
        3,
        "ScrollView #scroll w=@boards h=100% pad=0:",
    );
    add(&mut document, 4, &format!("WrapRow w=@in gap={GAP}:"));
    let tools = [
        tool(
            KEY_ADD,
            Icon::Add,
            "Add a key in the widest gap (or double-click the curve)",
        ),
        tool(
            KEY_REMOVE,
            Icon::Delete,
            "Remove the selected key (at least two stay)",
        ),
        SIZE_RESET.button(
            "\"Two-point\"",
            "visible=@size_list tooltip=\"Remove size_curve: back to size -> end_size (ACL: vfx ID size_curve none)\"",
        ),
    ];
    let names = ["SIZE OVER LIFE", "Curve #curve", "size_kind"];
    board(&mut document, 5, names, CURVE_H, &tools);
    let tools = [
        tool(
            STOP_ADD,
            Icon::Add,
            "Add a stop in the widest gap (or double-click the bar)",
        ),
        tool(
            STOP_REMOVE,
            Icon::Delete,
            "Remove the selected stop (at least two stay)",
        ),
        COLOR_RESET.button(
            "\"Two-stop\"",
            "visible=@color_list tooltip=\"Remove color_gradient: back to color -> end_color (ACL: vfx ID gradient none)\"",
        ),
    ];
    let names = ["COLOUR OVER LIFE", "Gradient #gradient", "color_kind"];
    board(&mut document, 5, names, STOPS_H, &tools);
    // One step in from where it is written.
    add(&mut document, 1, FORM);
    Spec {
        document,
        widgets: vec![("Curve", curve.widget()), ("Gradient", gradient.widget())],
    }
}

/// How wide the part with the boards is in a panel of `width`, and one of them.
fn widths(width: f32) -> [f32; 2] {
    let boards = (width - FORM_WIDTH - GAP).max(120.0);
    // Beside the scroll bar.
    let room = boards - 12.0;
    let two = ((room - GAP) / 2.0).floor();
    let one = if two >= BOARD[0] { two } else { room };
    [boards, one.min(BOARD[1])]
}

/// The curve's plot: life along it, sizes up to `top` metres.
struct Plot {
    inner: Rect,
    top: f64,
}

impl Plot {
    fn new(size: Vec2, v: &OverLife, drag: Option<(usize, f64)>) -> Self {
        let peak = v.size.iter().map(|k| k[1]).fold(0.0, f64::max);
        Self {
            inner: Rect::from_min_size(Pos2::ZERO, size).shrink2(vec2(14.0, 10.0)),
            top: drag.map_or_else(|| (peak * 1.6).clamp(0.2, 4.0), |(_, top)| top),
        }
    }
    fn at(&self, t: f64, size: f64) -> Pos2 {
        let r = self.inner;
        pos2(
            r.left() + t as f32 * r.width(),
            r.bottom() - (size / self.top) as f32 * r.height(),
        )
    }
    /// Life and size at a point.
    fn values(&self, p: Pos2) -> (f64, f64) {
        let r = self.inner;
        (
            f64::from((p.x - r.left()) / r.width().max(1.0)),
            f64::from((r.bottom() - p.y) / r.height().max(1.0)) * self.top,
        )
    }
    fn near(&self, v: &OverLife, p: Pos2) -> Option<usize> {
        v.size.iter().position(|k| {
            let d = self.at(k[0], k[1]) - p;
            d.x.abs() <= 3.0 * HANDLE && d.y.abs() <= 3.0 * HANDLE
        })
    }
}

/// The gradient's bar on its canvas.
fn bar(size: Vec2) -> Rect {
    Rect::from_min_size(
        pos2(HANDLE, 0.0),
        vec2((size.x - 2.0 * HANDLE).max(1.0), BAR_H),
    )
}

impl VfxUi {
    fn curve_gesture(&mut self, gesture: Gesture, size: Vec2, v: &mut OverLife) {
        let plot = Plot::new(size, v, self.drag);
        match gesture {
            Gesture::Click {
                button: LEFT,
                at,
                double,
            } => {
                if let Some(i) = plot.near(v, at) {
                    self.key = i;
                } else if double {
                    let (t, value) = plot.values(at);
                    self.add_key(v, t, Some(value));
                }
            }
            Gesture::DragStart { button: LEFT, from } => {
                // A key under the pointer, else the nearest one along life.
                let which = plot.near(v, from).unwrap_or_else(|| {
                    let away = |k: &[f64; 2]| (plot.at(k[0], 0.0).x - from.x).abs();
                    let keys = v.size.iter().map(away).enumerate();
                    keys.min_by(|a, b| a.1.total_cmp(&b.1)).map_or(0, |k| k.0)
                });
                self.drag = Some((which, plot.top));
                self.key = which;
            }
            Gesture::Drag {
                button: LEFT, at, ..
            } => {
                let Some((h, _)) = self.drag.filter(|(h, _)| *h < v.size.len()) else {
                    return;
                };
                let (t, value) = plot.values(at);
                v.size[h][1] = round3(value.clamp(v.least(h), 4.0));
                let times: Vec<f64> = v.size.iter().map(|k| k[0]).collect();
                if let Some((a, b)) = t_range(&times, h) {
                    v.size[h][0] = round3(t.clamp(a, b));
                }
            }
            Gesture::DragEnd { .. } => self.drag = None,
            _ => {}
        }
    }

    fn gradient_gesture(&mut self, gesture: Gesture, size: Vec2, v: &mut OverLife) {
        let bar = bar(size);
        let life = |x: f32| f64::from((x - bar.left()) / bar.width());
        let nearest = |x: f32, v: &OverLife| {
            let away = |s: &(f64, [f64; 4])| (bar.left() + s.0 as f32 * bar.width() - x).abs();
            let stops = v.color.iter().map(away).enumerate();
            stops.min_by(|a, b| a.1.total_cmp(&b.1))
        };
        match gesture {
            Gesture::Click {
                button: LEFT,
                at,
                double,
            } => {
                if double {
                    self.add_stop(v, life(at.x));
                } else if let Some((i, _)) = nearest(at.x, v) {
                    self.stop = i;
                }
            }
            Gesture::DragStart { button: LEFT, from } => {
                let near = nearest(from.x, v).filter(|(_, away)| *away <= 2.0 * HANDLE);
                if let Some((i, _)) = near {
                    self.stop = i;
                    self.stop_drag = Some(i);
                }
            }
            Gesture::Drag {
                button: LEFT, at, ..
            } => {
                let times: Vec<f64> = v.color.iter().map(|s| s.0).collect();
                let which = self.stop_drag.filter(|i| *i < times.len());
                if let Some((i, (a, b))) = which.and_then(|i| Some((i, t_range(&times, i)?))) {
                    v.color[i].0 = round3(life(at.x).clamp(a, b));
                }
            }
            Gesture::DragEnd { .. } => self.stop_drag = None,
            _ => {}
        }
    }

    /// Adds a key at the life `t`, if there is room; without a size, on the line.
    fn add_key(&mut self, v: &mut OverLife, t: f64, size: Option<f64>) {
        let t = round3(t.clamp(0.0, 1.0));
        let free = v.size.iter().all(|k| (k[0] - t).abs() >= MIN_GAP);
        if free && v.size.len() < MAX_VFX_CURVE_KEYS {
            let size = size.map_or_else(|| size_at(v, t), |size| size.clamp(0.0, 4.0));
            let at = v.size.partition_point(|k| k[0] < t);
            v.size.insert(at, [t, round3(size)]);
            self.key = at;
        }
    }

    fn add_stop(&mut self, v: &mut OverLife, t: f64) {
        let t = round3(t.clamp(0.0, 1.0));
        let free = v.color.iter().all(|s| (s.0 - t).abs() >= MIN_GAP);
        if free && v.color.len() < MAX_VFX_CURVE_KEYS {
            let at = v.color.partition_point(|s| s.0 < t);
            v.color.insert(at, (t, color_at(v, t).map(round3)));
            self.stop = at;
        }
    }

    fn paint_curve(&self, canvas: &mut Canvas, size: Vec2, v: &OverLife, key: Key) -> bool {
        canvas.paint(key, |p| {
            let plot = Plot::new(size, v, self.drag);
            let inner = plot.inner;
            let all = Rect::from_min_size(Pos2::ZERO, size);
            p.rect(all, f32::from(theme::RADIUS), theme::FIELD, None);
            for i in 0..=4 {
                let y = inner.bottom() - inner.height() * i as f32 / 4.0;
                let (a, b) = (pos2(inner.left(), y), pos2(inner.right(), y));
                p.line(a, b, 1.0, theme::BORDER);
            }
            let top = format!("{:.2} m", plot.top);
            p.mono(pos2(3.0, 2.0), Align2::LEFT_TOP, &top, 10.0, theme::MUTED);
            // The curve, held flat before the first and after the last key.
            let handles = v.size.iter().map(|k| plot.at(k[0], k[1]));
            let ends = [(0.0, 0), (1.0, v.size.len() - 1)];
            let [start, end] = ends.map(|(t, i)| plot.at(t, v.size[i][1]));
            let line: Vec<Pos2> = ([start].into_iter())
                .chain(handles.clone())
                .chain([end])
                .collect();
            // Filled one segment at a time (each quad is convex).
            for w in line.windows(2) {
                let foot = |p: Pos2| pos2(p.x, inner.bottom());
                let quad = [foot(w[0]), w[0], w[1], foot(w[1])];
                p.polygon(&quad, theme::ACCENT.gamma_multiply(0.15), None);
            }
            for w in line.windows(2) {
                p.line(w[0], w[1], 2.0, theme::ACCENT);
            }
            // Particles sampled along life: size and colour at 9 points.
            for i in 0..9 {
                let t = f64::from(i) / 8.0;
                let r = (size_at(v, t) / plot.top) as f32 * inner.height() * 0.25;
                let r = r.clamp(1.5, 16.0);
                let at = pos2(plot.at(t, 0.0).x, inner.bottom() - 2.0 - r);
                p.circle(at, r, color32(color_at(v, t)), None);
            }
            for (i, at) in handles.enumerate() {
                let fill = if self.drag.is_some_and(|(d, _)| d == i) {
                    theme::WARNING
                } else {
                    theme::TEXT
                };
                let edge = if self.key == i {
                    (2.5, theme::ACCENT)
                } else {
                    (1.5, Color32::BLACK)
                };
                p.circle(at, HANDLE, fill, Some(edge));
                #[cfg(test)]
                p.place(
                    format!("vfx:size_handle:{i}"),
                    Rect::from_center_size(at, Vec2::splat(2.0 * HANDLE)),
                );
            }
            #[cfg(test)]
            p.place("vfx:curve".into(), all);
        })
    }

    fn paint_gradient(&self, canvas: &mut Canvas, size: Vec2, v: &OverLife, key: Key) -> bool {
        canvas.paint(key, |p| {
            let bar = bar(size);
            // Checkerboard under the (alpha) gradient.
            let cell = BAR_H / 2.0;
            for col in 0..(bar.width() / cell).ceil() as usize {
                for row in 0..2 {
                    let shade = if (col + row) % 2 == 0 { 90 } else { 60 };
                    let at = bar.min + vec2(col as f32, row as f32) * cell;
                    let tile = Rect::from_min_size(at, Vec2::splat(cell)).intersect(bar);
                    p.rect(tile, 0.0, Color32::from_gray(shade), None);
                }
            }
            // One quad per segment, held colour before the first / after the last stop.
            let x_of = |t: f64| bar.left() + t as f32 * bar.width();
            let mut edges = vec![(0.0, color_at(v, 0.0))];
            edges.extend(v.color.iter().copied());
            edges.push((1.0, color_at(v, 1.0)));
            p.blends(edges.windows(2).map(|w| {
                let part =
                    Rect::from_x_y_ranges(x_of(w[0].0)..=x_of(w[1].0), bar.top()..=bar.bottom());
                (part, [color32(w[0].1), color32(w[1].1)])
            }));
            p.rect(bar, 2.0, Color32::TRANSPARENT, Some((1.0, theme::BORDER)));
            for (i, (t, c)) in v.color.iter().enumerate() {
                self.paint_stop(p, pos2(x_of(*t), bar.bottom() + 1.0), i, *c);
            }
            #[cfg(test)]
            p.place("vfx:gradient".into(), Rect::from_min_size(Pos2::ZERO, size));
        })
    }

    fn paint_stop(&self, p: &mut Painter, at: Pos2, i: usize, c: [f64; 4]) {
        let corners = [at, at + vec2(HANDLE, 10.0), at + vec2(-HANDLE, 10.0)];
        let edge = if self.stop == i {
            (2.0, theme::ACCENT)
        } else {
            (1.0, theme::TEXT)
        };
        // Opaque, so a fully transparent stop stays visible.
        p.polygon(&corners, color32([c[0], c[1], c[2], 1.0]), Some(edge));
        #[cfg(test)]
        p.place(
            format!("vfx:stop:{i}"),
            Rect::from_center_size(at + vec2(0.0, 5.0), vec2(2.0 * HANDLE, 10.0)),
        );
    }

    /// What a canvas shows.
    fn key(&self, size: Vec2, v: &OverLife) -> Key {
        let mut key = Key::default();
        key.add((self.key, self.stop, self.drag.map(|(i, _)| i)))
            .nums([size.x, size.y])
            .nums(self.drag.map(|(_, top)| top as f32));
        for k in &v.size {
            key.nums(k.map(|x| x as f32));
        }
        for (t, c) in &v.color {
            key.nums([*t as f32]).nums(c.map(|x| x as f32));
        }
        key
    }
}

impl OverLife {
    /// The least size of key `i`: a two-point start size is at least 0.005 (the `size` field).
    pub(super) fn least(&self, i: usize) -> f64 {
        if i == 0 && !self.size_curve {
            0.005
        } else {
            0.0
        }
    }
}

/// The emitter the details show: its values as edited, and as authored.
struct Shown<'a> {
    id: &'a str,
    summary: &'a str,
    authored: &'a OverLife,
    work: &'a mut OverLife,
}

/// The chosen key and stop as the form has them. The ends of a list stay where they are in life.
fn chosen(vfx: &VfxUi, v: &OverLife) -> Value {
    let (t, size) = (v.size[vfx.key][0], v.size[vfx.key][1]);
    let mut key = json!({"size":size});
    let times: Vec<f64> = v.size.iter().map(|k| k[0]).collect();
    if t_range(&times, vfx.key).is_some() {
        key["life"] = json!(t);
    }
    let (t, color) = v.color[vfx.stop];
    let mut stop = json!({"color":color});
    let times: Vec<f64> = v.color.iter().map(|s| s.0).collect();
    if t_range(&times, vfx.stop).is_some() {
        stop["life"] = json!(t);
    }
    json!({"key":key,"stop":stop})
}

/// What the form of [`chosen`] may be.
fn schema(vfx: &VfxUi, v: &OverLife) -> Value {
    let life = |times: Vec<f64>, i: usize| {
        let (from, to) = t_range(&times, i).unwrap_or((0.0, 1.0));
        json!({"type":"number","minimum":from,"maximum":to,"x-step":0.005,
            "description":"When in the life of a particle: 0 its birth, 1 its end"})
    };
    let key = life(v.size.iter().map(|k| k[0]).collect(), vfx.key);
    let stop = life(v.color.iter().map(|s| s.0).collect(), vfx.stop);
    json!({"type":"object","x-order":["key","stop"],
        "x-titles":{"key":format!("Key {}", vfx.key + 1),"stop":format!("Stop {}", vfx.stop + 1)},
        "properties":{
            "key":{"type":"object","x-open":true,"x-order":["life","size"],"properties":{
                "life":key,
                "size":{"type":"number","minimum":v.least(vfx.key),"maximum":4.0,"x-step":0.005,"x-unit":"m"}}},
            "stop":{"type":"object","x-open":true,"x-order":["life","color"],"properties":{
                "life":stop,
                "color":{"type":"array","x-widget":"color","minimum":0.0,"maximum":1.0}}}}})
}

/// Takes what was edited in the form: the rest keeps all its decimals.
fn edited(vfx: &VfxUi, base: &Value, value: &Value, v: &mut OverLife) {
    let number = |at: &str| {
        let now = value
            .pointer(at)
            .filter(|now| base.pointer(at) != Some(now))?;
        now.as_f64().map(round3)
    };
    let least = v.least(vfx.key);
    let key = &mut v.size[vfx.key];
    key[0] = number("/key/life").unwrap_or(key[0]);
    key[1] = number("/key/size").map_or(key[1], |size| size.clamp(least, 4.0));
    let (life, color) = &mut v.color[vfx.stop];
    *life = number("/stop/life").unwrap_or(*life);
    for (at, part) in color.iter_mut().enumerate() {
        *part = number(&format!("/stop/color/{at}")).map_or(*part, |x| x.clamp(0.0, 1.0));
    }
}

impl Editor {
    pub(super) fn vfx_list(&mut self, ui: &mut Ui, model: &Model, actions: &mut Vec<Action>) {
        self.show_panel(ui, "vfx_list", list_spec, |e, ui, panel| {
            panel.begin(ui)?;
            let clicked = panel.rows().clicks().rfind(|c| c.button == LEFT);
            let id_of = |id: &str| Key::default().add(id).finish();
            let mut emitters = model.emitters.iter();
            let picked = clicked.and_then(|c| emitters.find(|e| id_of(&e.id) == c.id));
            let selected = e.tuning.vfx.selected.as_ref();
            if let Some(emitter) = picked.filter(|e| selected != Some(&e.id)) {
                e.vfx_leave(model, actions);
                e.tuning.vfx.choose(&emitter.id);
            }
            let vfx = &mut e.tuning.vfx;
            panel.take();
            panel.end(ui, Some("rows"), |panel| {
                let count = model.emitters.len();
                let v = &mut panel.values();
                if count == 0 {
                    v.text("count", "This world has no vfx.library emitters.");
                } else {
                    v.text("count", format_args!("{count} emitters"));
                }
                let mut key = Key::default();
                key.add((vfx.builds, &vfx.selected));
                let height = panel.height("rows");
                let mut rows = panel.rows();
                rows.height = ROW;
                let changed = rows.fill(height, count, key.finish(), |at, row| {
                    let emitter = &model.emitters[at];
                    let on = vfx.selected.as_ref() == Some(&emitter.id);
                    row.id(id_of(&emitter.id)).select(on);
                    row.add(Cell::Swatch(color32(emitter.values.color[0].1)));
                    row.add(Cell::Text(Text {
                        text: emitter.id.clone(),
                        color: if on { theme::ACCENT } else { theme::TEXT },
                        size: 12.0,
                        mono: true,
                        width: 0.0,
                        cut: true,
                    }));
                });
                drop(rows);
                if changed {
                    panel.redraw();
                }
            })?;
            #[cfg(test)]
            for (at, emitter) in model.emitters.iter().enumerate() {
                if let Some(rect) = panel.row_rect("rows", at) {
                    e.rects.insert(format!("vfx:emitter:{}", emitter.id), rect);
                }
            }
            Ok(())
        });
    }

    /// The selected emitter.
    pub(super) fn vfx_details(&mut self, ui: &mut Ui, model: &Model, actions: &mut Vec<Action>) {
        let canvases = self.tuning.vfx.canvases.clone();
        let spec = |scale| spec(scale, &canvases);
        self.show_panel(ui, "vfx", spec, |e, ui, panel| {
            let selected = e.tuning.vfx.selected.clone();
            let mut emitters = model.emitters.iter();
            let Some(emitter) = emitters.find(|e| Some(&e.id) == selected.as_ref()) else {
                return Ok(());
            };
            let mut work = match &e.tuning.vfx.draft {
                Some((of, v)) if *of == emitter.id => v.clone(),
                _ => emitter.values.clone(),
            };
            let mut form = std::mem::take(&mut e.tuning.vfx.form);
            let mut shown = Shown {
                id: &emitter.id,
                summary: &emitter.summary,
                authored: &emitter.values,
                work: &mut work,
            };
            let mut reset = None;
            let result = e.vfx_frame(ui, panel, &canvases, &mut form, &mut shown, &mut reset);
            e.tuning.vfx.form = form;
            e.vfx_commit(ui, emitter, work, reset, actions);
            result
        });
    }

    fn vfx_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        canvases: &[CanvasCell; 2],
        form: &mut super::super::form_sheet::Shown,
        shown: &mut Shown,
        reset: &mut Option<VfxEdit>,
    ) -> anyhow::Result<()> {
        let subject = |vfx: &VfxUi, shown: &Shown| {
            let mut key = vfx.key(Vec2::ZERO, shown.authored);
            key.add(shown.id).finish()
        };
        panel.about(subject(&self.tuning.vfx, shown));
        panel.begin(ui)?;
        let playing = (self.previewing).then_some(super::super::commands::PLAY_BLOCKED);
        let world = self.world.clone();
        let place = Place {
            world: &world,
            version: self.world_version,
            editable: playing.is_none(),
            lists: &[],
        };
        let vfx = &mut self.tuning.vfx;
        vfx.settle(shown.work);
        // What is typed first: a click on a canvas or a button ends it, and can choose another
        // key.
        let base = chosen(vfx, shown.work);
        let of = vfx.of(shown.id, shown.work);
        form.sheet(of, |_| schema(vfx, shown.work), &base, &base);
        form.follow(&base);
        let mut value = base.clone();
        form.input(ui, panel, &place, None, &base, &mut value);
        if value != base {
            edited(vfx, &base, &value, shown.work);
        }
        let (now, holds) = (ui.input(|i| i.time), panel.holds());
        let [boards, col] = widths(panel.width());
        for (at, cell) in canvases.iter().enumerate() {
            let gestures = {
                let mut canvas = cell.get();
                canvas.inert = playing.is_some();
                canvas.take(now, holds)
            };
            for gesture in gestures {
                if gesture == Gesture::Cancel {
                    if vfx.drag.take().is_some() | vfx.stop_drag.take().is_some() {
                        shown.work.clone_from(shown.authored);
                    }
                } else if at == 0 {
                    vfx.curve_gesture(gesture, vec2(col, CURVE_H), shown.work);
                } else {
                    vfx.gradient_gesture(gesture, vec2(col, STOPS_H), shown.work);
                }
            }
        }
        for action in panel.take().into_iter().filter(|_| playing.is_none()) {
            let work = &mut *shown.work;
            match action.name.as_str() {
                "key_add" => {
                    if let Some(t) = widest_gap(work.size.iter().map(|k| k[0])) {
                        vfx.add_key(work, t, None);
                    }
                }
                "key_remove" if work.size.len() > 2 => {
                    work.size.remove(vfx.key);
                }
                "stop_add" => {
                    if let Some(t) = widest_gap(work.color.iter().map(|s| s.0)) {
                        vfx.add_stop(work, t);
                    }
                }
                "stop_remove" if work.color.len() > 2 => {
                    work.color.remove(vfx.stop);
                }
                "size_reset" => *reset = Some(VfxEdit::SizeCurve { keys: vec![] }),
                "color_reset" => *reset = Some(VfxEdit::ColorGradient { stops: vec![] }),
                _ => {}
            }
            vfx.settle(work);
        }
        let of = vfx.of(shown.id, shown.work);
        let now = chosen(vfx, shown.work);
        form.sheet(of, |_| schema(vfx, shown.work), &now, &now);
        form.follow(&now);
        let vfx = &*vfx;
        let after = subject(vfx, shown);
        let work = &*shown.work;
        let size = vec2(col, CURVE_H);
        let curve = vfx.paint_curve(&mut canvases[0].get(), size, work, vfx.key(size, work));
        let size = vec2(col, STOPS_H);
        let bar = vfx.paint_gradient(&mut canvases[1].get(), size, work, vfx.key(size, work));
        if curve || bar {
            panel.redraw();
        }
        let (result, left) = form.end(ui, panel, &place, |v| {
            v.length("boards", boards);
            v.length("in", (boards - 12.0).max(1.0));
            v.length("col", col);
            vfx.write(v, shown, playing);
        });
        if left {
            // What was typed in a field that went out of sight.
            let base = chosen(vfx, shown.work);
            let mut value = base.clone();
            if form.take(&base, &mut value) {
                edited(vfx, &base, &value, shown.work);
            }
        }
        #[cfg(test)]
        {
            form.mark(panel, &place, &mut self.rects);
            for (cell, id) in canvases.iter().zip(["curve", "gradient"]) {
                cell.get().mark(panel.rect(id), &mut self.rects);
            }
            for control in [
                KEY_ADD,
                KEY_REMOVE,
                SIZE_RESET,
                STOP_ADD,
                STOP_REMOVE,
                COLOR_RESET,
            ] {
                let rect = panel.rect(control.id);
                self.rects
                    .extend(rect.map(|r| (format!("vfx:{}", control.id), r)));
            }
        }
        panel.drew(after);
        result
    }

    /// Writes the draft once nothing is held or typed any more: one revision for each of them.
    fn vfx_commit(
        &mut self,
        ui: &Ui,
        emitter: &super::Emitter,
        work: OverLife,
        reset: Option<VfxEdit>,
        actions: &mut Vec<Action>,
    ) {
        let (id, authored) = (&emitter.id, &emitter.values);
        let vfx = &mut self.tuning.vfx;
        if let Some(edit) = reset {
            // The whole list goes, and what was not written of it.
            (vfx.draft, vfx.key, vfx.stop) = (None, 0, 0);
            actions.extend(self.vfx_edit(id, &edit));
            return;
        }
        if work == *authored {
            vfx.draft = None;
            return;
        }
        if vfx.drag.is_some() || vfx.stop_drag.is_some() || !settled(ui, self.saving) {
            vfx.draft = Some((id.clone(), work));
            return wait(ui);
        }
        vfx.draft = None;
        self.vfx_write(emitter, &work, actions);
    }

    /// Another emitter is chosen: what was edited of this one and is not written yet is, also
    /// what is still typed.
    fn vfx_leave(&mut self, model: &Model, actions: &mut Vec<Action>) {
        let vfx = &mut self.tuning.vfx;
        let selected = vfx.selected.as_ref();
        let Some(emitter) = model.emitters.iter().find(|e| Some(&e.id) == selected) else {
            return;
        };
        let mut work = match vfx.draft.take() {
            Some((of, work)) if of == emitter.id => work,
            _ => emitter.values.clone(),
        };
        vfx.settle(&work);
        let base = chosen(vfx, &work);
        let mut value = base.clone();
        if vfx.form.finish(&self.world, &base, &mut value) {
            edited(vfx, &base, &value, &mut work);
        }
        self.vfx_write(emitter, &work, actions);
    }

    fn vfx_write(&mut self, emitter: &super::Emitter, work: &OverLife, actions: &mut Vec<Action>) {
        let (id, authored) = (&emitter.id, &emitter.values);
        // Both writes of this frame have the same revision to build on: the host merges them
        // into one (as two ACL lines of one script are).
        if work.size != authored.size {
            actions.extend(self.vfx_edit(id, &size_edit(work)));
        }
        if work.color != authored.color {
            actions.extend(self.vfx_edit(id, &color_edit(work)));
        }
    }
}

impl VfxUi {
    /// The key and the stop that are chosen are there.
    fn settle(&mut self, v: &OverLife) {
        self.key = self.key.min(v.size.len() - 1);
        self.stop = self.stop.min(v.color.len() - 1);
    }

    /// What the form is about, and may be.
    fn of(&self, id: &str, v: &OverLife) -> u64 {
        let mut key = Key::default();
        key.add((id, self.key, self.stop, v.size_curve));
        for (i, times) in [
            (self.key, v.size.iter().map(|k| k[0]).collect::<Vec<_>>()),
            (self.stop, v.color.iter().map(|s| s.0).collect()),
        ] {
            let range = t_range(&times, i);
            key.nums(range.into_iter().flat_map(|(a, b)| [a as f32, b as f32]));
            key.add(times.len());
        }
        key.finish()
    }

    fn write(&self, v: &mut Values, shown: &Shown, playing: Option<&'static str>) {
        let (work, authored) = (&*shown.work, shown.authored);
        v.text("name", shown.id);
        v.text("summary", shown.summary);
        v.text("draft", "editing…");
        v.flag("changed", work != authored);
        let full = |count: usize, gap: Option<f64>| {
            let full = gap.is_none() || count >= MAX_VFX_CURVE_KEYS;
            playing.or(full.then_some("There is no room for another one"))
        };
        let few = |count: usize| playing.or((count <= 2).then_some("At least two stay"));
        let keys = work.size.len();
        if work.size_curve {
            v.text("size_kind", format_args!("curve · {keys} keys"));
        } else {
            v.text("size_kind", "two-point");
        }
        KEY_ADD.blocked(v, full(keys, widest_gap(work.size.iter().map(|k| k[0]))));
        KEY_REMOVE.blocked(v, few(keys));
        SIZE_RESET.blocked(v, playing);
        v.flag("size_list", authored.size_curve);
        let stops = work.color.len();
        if work.color_curve {
            v.text("color_kind", format_args!("gradient · {stops} stops"));
        } else {
            v.text("color_kind", "two-stop");
        }
        STOP_ADD.blocked(v, full(stops, widest_gap(work.color.iter().map(|s| s.0))));
        STOP_REMOVE.blocked(v, few(stops));
        COLOR_RESET.blocked(v, playing);
        v.flag("color_list", authored.color_curve);
    }
}
