//! The same events through egui and through the shell, frame by frame.
use super::*;

/// Numbers that are the same in every run.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// One of `n`.
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    /// Of a 32nd, which both keep as it is.
    fn between(&mut self, min: f32, max: f32) -> f32 {
        let steps = ((max - min) * 32.0) as usize;
        min + self.below(steps + 1) as f32 / 32.0
    }

    fn rect(&mut self, room: f32, size: [f32; 2]) -> [f32; 4] {
        let (w, h) = (
            self.between(size[0], size[1]),
            self.between(size[0], size[1]),
        );
        [self.between(-10.0, room), self.between(-10.0, room), w, h]
    }
}

const ROOM: f32 = 300.0;
const WIDGETS: usize = 7;
const AREAS: usize = 4;

/// What is on the screen: surfaces, and widgets on them.
struct Scene {
    /// Left, top, width, height.
    areas: [[f32; 4]; AREAS],
    widgets: Vec<Thing>,
    /// Which areas and widgets are left out in this frame.
    gone: u64,
    consume: bool,
    raise: Option<usize>,
    /// Milliseconds, if a later frame is asked for.
    wake: Option<u64>,
}

struct Thing {
    /// 0 is the background, the others the areas.
    on: usize,
    rect: [f32; 4],
    clip: [f32; 4],
    click: bool,
    drag: bool,
    enabled: bool,
    /// Takes the keyboard when it is clicked.
    typed: bool,
    /// Tab, arrows to the sides, arrows up and down, Escape.
    keeps: [bool; 4],
    gives: bool,
    /// It is asked for twice in a frame.
    twice: bool,
}

/// A widget, what happened to it, where the pointer has it, and how far it was dragged.
type Told = (usize, Vec<bool>, Option<[f32; 2]>, [f32; 2]);

/// What can be seen of the widgets, and of the window.
#[derive(Debug, Default, PartialEq)]
struct Seen {
    widgets: Vec<Told>,
    focus: Option<usize>,
    /// From below, as in `Scene`.
    layers: Vec<usize>,
    at: Option<usize>,
    numbers: Vec<f32>,
    flags: Vec<bool>,
    events: usize,
    /// In the order they are drawn.
    marks: Vec<u8>,
    cursor: String,
    dropped: Vec<(usize, u32)>,
}

/// The same scene with the same names of either.
macro_rules! shown {
    ($name:ident, $of:ident, $area:ident, $ground:ident, $mark:ident, $sense:ident) => {
        fn $name(ctx: &$of::Context, scene: &Scene) -> Seen {
            use $of::{pos2, vec2, DragAndDrop, Id, Key, LayerId, Modifiers, Order, Rect};
            let rect = |[x, y, w, h]: [f32; 4]| Rect::from_min_size(pos2(x, y), vec2(w, h));
            let layer = |n: usize| match n {
                0 => LayerId::background(),
                n => {
                    let order = [Order::Middle, Order::Foreground, Order::Tooltip][n.max(2) - 2];
                    LayerId::new(order, Id::new(("area", n)))
                }
            };
            let id = |n: usize| Id::new(("widget", n));
            let mut seen = Seen::default();
            if scene.consume {
                let taken = ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::A));
                seen.flags.push(taken);
            }
            let mut on = |on: usize, ui: &mut $of::Ui| {
                for (n, thing) in scene.widgets.iter().enumerate() {
                    if thing.on != on || scene.gone >> (n + 8) & 1 == 1 {
                        continue;
                    }
                    let corner = match on {
                        0 => vec2(0.0, 0.0),
                        on => vec2(scene.areas[on - 1][0], scene.areas[on - 1][1]),
                    };
                    let place = rect(thing.rect).translate(corner);
                    ui.set_clip_rect(rect(thing.clip).translate(corner));
                    $mark(ui, place, n as u8);
                    if thing.twice {
                        $sense(ui, place, id(n), thing);
                    }
                    let r = $sense(ui, place, id(n), thing);
                    if r.clicked() && thing.typed {
                        r.request_focus();
                    }
                    if r.has_focus() {
                        let [tab, horizontal_arrows, vertical_arrows, escape] = thing.keeps;
                        let filter = $of::EventFilter {
                            tab,
                            horizontal_arrows,
                            vertical_arrows,
                            escape,
                        };
                        ctx.memory_mut(|m| m.set_focus_lock_filter(r.id, filter));
                    }
                    if thing.gives {
                        r.dnd_set_drag_payload(n as u32);
                    } else {
                        let held = r.dnd_hover_payload::<u32>();
                        seen.dropped.extend(held.map(|p| (n, *p + 100)));
                        let let_go = r.dnd_release_payload::<u32>();
                        seen.dropped.extend(let_go.map(|p| (n, *p)));
                    }
                    let button = [
                        $of::PointerButton::Primary,
                        $of::PointerButton::Secondary,
                        $of::PointerButton::Middle,
                    ];
                    let mut flags = vec![
                        r.clicked(),
                        r.double_clicked(),
                        r.secondary_clicked(),
                        r.hovered(),
                        r.contains_pointer(),
                        r.is_pointer_button_down_on(),
                        r.dragged(),
                        r.drag_started(),
                        r.drag_stopped(),
                        r.has_focus(),
                        r.gained_focus(),
                        r.lost_focus(),
                        r.hover_pos().is_some(),
                    ];
                    for button in button {
                        flags.extend([
                            r.clicked_by(button),
                            r.dragged_by(button),
                            r.drag_started_by(button),
                            r.drag_stopped_by(button),
                        ]);
                    }
                    let at = r.interact_pointer_pos().map(Into::into);
                    seen.widgets.push((n, flags, at, r.drag_delta().into()));
                }
            };
            let mut ui = $ground(ctx);
            on(0, &mut ui);
            for n in 1..=AREAS {
                if scene.gone >> n & 1 == 0 {
                    let place = rect(scene.areas[n - 1]);
                    $area(ctx, layer(n), place, n != AREAS, |ui| on(n, ui));
                }
            }
            drop(ui);
            if let Some(n) = scene.raise {
                ctx.move_to_top(layer(n));
            }
            if let Some(ms) = scene.wake {
                ctx.request_repaint_after(std::time::Duration::from_millis(ms));
            }
            let name = |l: LayerId| (0..=AREAS).position(|n| layer(n) == l);
            seen.focus = ctx.memory(|m| m.focused()).map(|f| {
                let widget = (0..scene.widgets.len()).position(|n| id(n) == f);
                let area = || (1..=AREAS).position(|n| layer(n).id.with("move") == f);
                widget.or_else(|| Some(100 + area()?)).unwrap_or(1000)
            });
            let pos = ctx.input(|i| i.pointer.interact_pos());
            seen.at = pos.and_then(|at| ctx.layer_id_at(at)).and_then(name);
            ctx.input(|i| {
                let p = &i.pointer;
                let place = |at: Option<$of::Pos2>| at.map_or([-1.0; 2], Into::into);
                let pair: fn($of::Vec2) -> [f32; 2] = Into::into;
                for pair in [
                    pair(i.raw_scroll_delta),
                    pair(i.smooth_scroll_delta),
                    pair(p.delta()),
                    place(p.latest_pos()),
                    place(p.hover_pos()),
                    place(p.press_origin()),
                    [i.time as f32, i.stable_dt],
                    [i.zoom_delta(), 0.0],
                ] {
                    seen.numbers.extend(pair);
                }
                let key = [Key::Tab, Key::Space, Key::A, Key::Escape];
                seen.flags.extend(key.map(|k| i.key_down(k)));
                seen.flags.extend(key.map(|k| i.key_pressed(k)));
                seen.flags.extend([
                    p.any_pressed(),
                    p.any_released(),
                    p.any_down(),
                    p.primary_pressed(),
                    p.primary_released(),
                    p.primary_down(),
                    p.secondary_down(),
                    p.middle_down(),
                    i.focused,
                    i.modifiers.any(),
                ]);
                seen.events = i.events.len();
            });
            seen.flags.push(ctx.is_using_pointer());
            seen.flags.push(DragAndDrop::has_any_payload(ctx));
            seen
        }
    };
}

fn their_area(
    ctx: &egui::Context,
    layer: egui::LayerId,
    rect: egui::Rect,
    solid: bool,
    draw: impl FnOnce(&mut egui::Ui),
) {
    let area = egui::Area::new(layer.id).order(layer.order);
    let area = area.fixed_pos(rect.min).constrain(false).fade_in(false);
    area.interactable(solid).show(ctx, |ui| {
        ui.set_min_size(rect.size());
        draw(ui);
    });
}

fn our_area(ctx: &Context, layer: LayerId, rect: Rect, solid: bool, draw: impl FnOnce(&mut Ui)) {
    ctx.area(layer, rect, solid, draw);
}

fn their_ground(ctx: &egui::Context) -> egui::Ui {
    egui::Ui::new(ctx.clone(), "ground".into(), egui::UiBuilder::new())
}

fn our_ground(ctx: &Context) -> Ui {
    let layer = LayerId::background();
    Ui::new(ctx.clone(), Id::new("ground"), layer, ctx.screen_rect())
}

fn their_mark(ui: &egui::Ui, rect: egui::Rect, n: u8) {
    if rect.intersect(ui.clip_rect()).is_positive() {
        let color = egui::Color32::from_gray(n);
        ui.painter().rect_filled(rect, 0.0, color);
    }
}

fn our_mark(ui: &Ui, rect: Rect, n: u8) {
    if rect.intersect(ui.clip_rect()).is_positive() {
        ui.paint(Mark::plain(rect, Color32::from_gray(n)));
    }
}

fn their_sense(ui: &egui::Ui, rect: egui::Rect, id: egui::Id, thing: &Thing) -> egui::Response {
    let sense = match (thing.click, thing.drag) {
        (true, true) => egui::Sense::click_and_drag(),
        (true, false) => egui::Sense::click(),
        (false, true) => egui::Sense::drag(),
        (false, false) => egui::Sense::hover(),
    };
    let widget = egui::WidgetRect {
        id,
        layer_id: ui.layer_id(),
        rect,
        interact_rect: ui.clip_rect().intersect(rect),
        sense,
        enabled: thing.enabled,
    };
    // `Ui::interact` of a part of a disabled one.
    let mut part = egui::Ui::new(
        ui.ctx().clone(),
        id.with("part"),
        egui::UiBuilder::new()
            .layer_id(widget.layer_id)
            .max_rect(egui::Rect::from_min_size(
                egui::pos2(-9e3, -9e3),
                egui::Vec2::ZERO,
            )),
    );
    part.set_clip_rect(ui.clip_rect());
    if !thing.enabled {
        part.disable();
    }
    part.interact(rect, id, sense)
}

fn our_sense(ui: &Ui, rect: Rect, id: Id, thing: &Thing) -> Response {
    let sense = Sense {
        click: thing.click,
        drag: thing.drag,
    };
    ui.interact_if(thing.enabled, rect, id, sense)
}

shown!(
    theirs,
    egui,
    their_area,
    their_ground,
    their_mark,
    their_sense
);
mod shell {
    pub(super) use super::super::*;
}
shown!(ours, shell, our_area, our_ground, our_mark, our_sense);

fn their_modifiers(m: Modifiers) -> egui::Modifiers {
    egui::Modifiers {
        alt: m.alt,
        ctrl: m.ctrl,
        shift: m.shift,
        mac_cmd: false,
        command: m.command,
    }
}

fn their_event(event: &Event) -> egui::Event {
    let place = |p: Pos2| egui::pos2(p.x, p.y);
    match event.clone() {
        Event::Copy => egui::Event::Copy,
        Event::Cut => egui::Event::Cut,
        Event::Paste(text) => egui::Event::Paste(text),
        Event::Text(text) => egui::Event::Text(text),
        Event::Key {
            key,
            pressed,
            repeat,
            modifiers,
        } => egui::Event::Key {
            key: egui::Key::from_name(key.name()).unwrap(),
            physical_key: None,
            pressed,
            repeat,
            modifiers: their_modifiers(modifiers),
        },
        Event::PointerMoved(pos) => egui::Event::PointerMoved(place(pos)),
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        } => egui::Event::PointerButton {
            pos: place(pos),
            button: match button {
                PointerButton::Primary => egui::PointerButton::Primary,
                PointerButton::Secondary => egui::PointerButton::Secondary,
                PointerButton::Middle => egui::PointerButton::Middle,
                PointerButton::Extra1 => egui::PointerButton::Extra1,
                PointerButton::Extra2 => egui::PointerButton::Extra2,
            },
            pressed,
            modifiers: their_modifiers(modifiers),
        },
        Event::PointerGone => egui::Event::PointerGone,
        Event::MouseWheel {
            unit,
            delta,
            modifiers,
        } => egui::Event::MouseWheel {
            unit: match unit {
                MouseWheelUnit::Point => egui::MouseWheelUnit::Point,
                MouseWheelUnit::Line => egui::MouseWheelUnit::Line,
                MouseWheelUnit::Page => egui::MouseWheelUnit::Page,
            },
            delta: egui::vec2(delta.x, delta.y),
            modifiers: their_modifiers(modifiers),
        },
        Event::Ime(event) => egui::Event::Ime(match event {
            ImeEvent::Enabled => egui::ImeEvent::Enabled,
            ImeEvent::Preedit(text) => egui::ImeEvent::Preedit(text),
            ImeEvent::Commit(text) => egui::ImeEvent::Commit(text),
            ImeEvent::Disabled => egui::ImeEvent::Disabled,
        }),
        Event::WindowFocused(focused) => egui::Event::WindowFocused(focused),
    }
}

/// Somebody at the mouse and the keyboard.
struct Hand {
    at: Pos2,
    down: Option<PointerButton>,
    modifiers: Modifiers,
    time: f64,
}

impl Hand {
    fn acts(&mut self, dice: &mut Dice, scene: &Scene) -> Vec<Event> {
        let mut events = vec![];
        if dice.one_in(6) {
            self.modifiers = Modifiers {
                alt: dice.one_in(6),
                shift: dice.one_in(3),
                ..Modifiers::NONE
            };
            let ctrl = dice.one_in(4);
            (self.modifiers.ctrl, self.modifiers.command) = (ctrl, ctrl);
        }
        for _ in 0..dice.below(4) {
            match dice.below(16) {
                0..=3 => {
                    // To an edge of something, or a little further.
                    let thing = &scene.widgets[dice.below(scene.widgets.len())];
                    let corner = match thing.on {
                        0 => [0.0; 2],
                        on => [scene.areas[on - 1][0], scene.areas[on - 1][1]],
                    };
                    let near = |dice: &mut Dice, axis: usize| {
                        let along = [0.0, 0.5, 1.0][dice.below(3)] * thing.rect[axis + 2];
                        corner[axis] + thing.rect[axis] + along + dice.between(-6.0, 6.0)
                    };
                    self.at = pos2(near(dice, 0), near(dice, 1));
                    events.push(Event::PointerMoved(self.at));
                }
                4 | 5 => {
                    self.at += vec2(dice.between(-4.0, 4.0), dice.between(-4.0, 4.0));
                    events.push(Event::PointerMoved(self.at));
                }
                6..=10 => {
                    let buttons = [
                        PointerButton::Primary,
                        PointerButton::Primary,
                        PointerButton::Secondary,
                        PointerButton::Middle,
                    ];
                    let pressed = self.down.is_none();
                    let button = self.down.take().unwrap_or(buttons[dice.below(4)]);
                    self.down = pressed.then_some(button);
                    events.push(Event::PointerButton {
                        pos: self.at,
                        button,
                        pressed,
                        modifiers: self.modifiers,
                    });
                }
                11 => events.push(match dice.below(3) {
                    0 => Event::PointerGone,
                    1 => Event::Text("x".into()),
                    _ => Event::Ime(ImeEvent::Commit("字".into())),
                }),
                12 => events.push(Event::MouseWheel {
                    unit: [
                        MouseWheelUnit::Point,
                        MouseWheelUnit::Line,
                        MouseWheelUnit::Page,
                    ][dice.below(3)],
                    delta: vec2(dice.between(-9.0, 9.0), dice.between(-9.0, 9.0)),
                    modifiers: self.modifiers,
                }),
                _ => {
                    let keys = [
                        Key::Tab,
                        Key::Tab,
                        Key::ArrowUp,
                        Key::ArrowDown,
                        Key::ArrowLeft,
                        Key::ArrowRight,
                        Key::Space,
                        Key::Enter,
                        Key::Escape,
                        Key::A,
                    ];
                    events.push(Event::Key {
                        key: keys[dice.below(keys.len())],
                        pressed: !dice.one_in(3),
                        repeat: false,
                        modifiers: self.modifiers,
                    });
                }
            }
        }
        // Several frames in the time of a double click, and now and then a long pause.
        self.time += [0.016, 0.05, 0.1, 0.25, 0.9][dice.below(5)];
        events
    }
}

fn scene(dice: &mut Dice) -> Scene {
    let areas = [(); AREAS].map(|()| dice.rect(200.0, [60.0, 150.0]));
    let widgets = (0..=AREAS).flat_map(|on| [on; WIDGETS]).map(|on| {
        let thin = dice.one_in(4);
        let mut rect = dice.rect(if on == 0 { 250.0 } else { 90.0 }, [3.0, 60.0]);
        if thin {
            rect[dice.below(2) + 2] = dice.between(1.0, 6.0);
        }
        Thing {
            on,
            rect,
            clip: if dice.one_in(4) {
                dice.rect(50.0, [40.0, 200.0])
            } else {
                [-500.0, -500.0, 1500.0, 1500.0]
            },
            click: dice.one_in(2),
            drag: dice.one_in(3),
            enabled: !dice.one_in(8),
            typed: dice.one_in(2),
            keeps: [(); 4].map(|()| dice.one_in(3)),
            gives: dice.one_in(2),
            twice: dice.one_in(4),
        }
    });
    let widgets = widgets.collect();
    Scene {
        areas,
        widgets,
        gone: 0,
        consume: false,
        raise: None,
        wake: None,
    }
}

/// Both do the same with whatever is done to them: 60 screens, 250 frames each.
#[test]
fn it_does_what_egui_does() {
    let mut kinds = [0usize; 25];
    let mut focused = 0;
    let mut dropped = 0;
    for seed in 1..=60u64 {
        let dice = &mut Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut scene = scene(dice);
        let mut hand = Hand {
            at: pos2(50.0, 50.0),
            down: None,
            modifiers: Modifiers::NONE,
            time: 0.0,
        };
        let (their, our) = (egui::Context::default(), Context::default());
        let mut last: Vec<String> = vec![];
        for frame in 0..250 {
            let mut events = vec![];
            // egui takes some frames to learn the sizes of its areas.
            if frame > 5 {
                events = hand.acts(dice, &scene);
                if dice.one_in(8) {
                    scene.gone ^= 1 << dice.below(8 + scene.widgets.len());
                }
                if dice.one_in(10) {
                    let [x, y, ..] = &mut scene.areas[dice.below(AREAS)];
                    (*x, *y) = (dice.between(0.0, 200.0), dice.between(0.0, 200.0));
                }
                scene.consume = dice.one_in(3);
                scene.raise = dice.one_in(20).then(|| 1 + dice.below(AREAS));
                scene.wake = dice.one_in(4).then(|| [0, 10, 100][dice.below(3)]);
            } else {
                hand.time += 0.02;
            }
            let focus = frame < 6 || !dice.one_in(9);
            last.push(format!("{frame} {} {events:?}", hand.time));
            let their_raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(ROOM, ROOM),
                )),
                time: Some(hand.time),
                modifiers: their_modifiers(hand.modifiers),
                events: events.iter().map(their_event).collect(),
                focused: focus,
                ..Default::default()
            };
            let our_raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(ROOM, ROOM))),
                time: Some(hand.time),
                modifiers: hand.modifiers,
                events,
                focused: focus,
                ..Default::default()
            };
            let (mut a, mut b) = (Seen::default(), Seen::default());
            let out = their.run(their_raw, |ctx| a = theirs(ctx, &scene));
            a.cursor = format!("{:?}", out.platform_output.cursor_icon);
            a.marks = (out.shapes.iter())
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r) => Some(r.fill.r()),
                    _ => None,
                })
                .collect();
            let order = their.memory(|m| m.layer_ids().collect::<Vec<_>>());
            a.layers = (order.iter())
                .filter_map(|l| {
                    let area = |n: usize| egui::Id::new(("area", n)) == l.id;
                    (1..=AREAS).position(area)
                })
                .collect();
            let out = our.run(our_raw, |ctx| b = ours(ctx, &scene));
            b.cursor = format!("{:?}", out.cursor_icon);
            b.marks = out.marks.iter().map(|m| m.color.r()).collect();
            let order = our.memory(|m| m.layers().collect::<Vec<_>>());
            b.layers = (order.iter())
                .filter_map(|l| (1..=AREAS).position(|n| Id::new(("area", n)) == l.id))
                .collect();
            if frame < 6 {
                continue;
            }
            let told = &last[last.len().saturating_sub(6)..];
            for (x, y) in a.widgets.iter().zip(&b.widgets) {
                let t = &scene.widgets[x.0];
                let (on, rect, click, drag) = (t.on, t.rect, t.click, t.drag);
                assert_eq!(
                    x, y,
                    "seed {seed}: {told:#?} on {on} {rect:?} {click} {drag}"
                );
            }
            assert_eq!(a, b, "seed {seed}: {told:#?}");
            for (_, flags, ..) in &a.widgets {
                flags.iter().zip(&mut kinds).for_each(|(f, n)| {
                    *n += usize::from(*f);
                });
            }
            focused += usize::from(a.focus.is_some());
            dropped += a.dropped.len();
        }
    }
    // It is worth something only if everything happened.
    eprintln!("{kinds:?}, {focused} frames with a focus, {dropped} drops");
    assert!(kinds.iter().all(|n| *n > 5), "{kinds:?}");
    assert!(focused > 1000 && dropped > 50, "{focused} {dropped}");
}

/// Rooms are handed out at the same places.
#[test]
fn rooms_are_where_egui_puts_them() {
    let dice = &mut Dice(77);
    for _ in 0..200 {
        let [x, y, w, h] = dice.rect(200.0, [20.0, 300.0]);
        let spacing = [dice.between(0.0, 9.0), dice.between(0.0, 9.0)];
        let steps: Vec<[f32; 5]> = (0..8)
            .map(|_| {
                let [x, y, w, h] = dice.rect(300.0, [0.0, 120.0]);
                [dice.below(4) as f32, x, y, w + 0.01, h + 0.02]
            })
            .collect();
        let run = |ctx: &egui::Context| {
            let place = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
            let builder = egui::UiBuilder::new().max_rect(place);
            let mut ui = egui::Ui::new(ctx.clone(), "a".into(), builder);
            ui.spacing_mut().item_spacing = spacing.into();
            let mut all = vec![];
            for &[kind, x, y, w, h] in &steps {
                let rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
                let size = rect.size();
                let hover = egui::Sense::hover();
                let got = match kind as u32 {
                    0 => ui.allocate_exact_size(size, hover).0,
                    1 => ui.allocate_rect(rect, hover).rect,
                    2 => ui.allocate_space(size).1,
                    _ => ui
                        .new_child(egui::UiBuilder::new().max_rect(rect))
                        .available_rect_before_wrap(),
                };
                let room = ui.available_rect_before_wrap();
                all.push([got.min, got.max, room.min, room.max].map(<[f32; 2]>::from));
                all.push(
                    [ui.clip_rect().min, ui.clip_rect().max, room.min, room.max]
                        .map(<[f32; 2]>::from),
                );
            }
            all
        };
        let mut a = vec![];
        let _ = egui::Context::default().run(Default::default(), |ctx| a = run(ctx));
        let run = |ctx: &Context| {
            let place = Rect::from_min_size(pos2(x, y), vec2(w, h));
            let mut ui = Ui::new(ctx.clone(), Id::new("a"), LayerId::background(), place);
            ui.item_spacing = spacing.into();
            let mut all = vec![];
            for &[kind, x, y, w, h] in &steps {
                let rect = Rect::from_min_size(pos2(x, y), vec2(w, h));
                let got = match kind as u32 {
                    0 => ui.allocate_exact_size(rect.size(), Sense::hover()).0,
                    1 => ui.allocate_rect(rect, Sense::hover()).rect,
                    2 => ui.allocate_space(rect.size()).1,
                    _ => ui.new_child(rect).available_rect_before_wrap(),
                };
                let room = ui.available_rect_before_wrap();
                all.push([got.min, got.max, room.min, room.max].map(<[f32; 2]>::from));
                all.push(
                    [ui.clip_rect().min, ui.clip_rect().max, room.min, room.max]
                        .map(<[f32; 2]>::from),
                );
            }
            all
        };
        let mut b = vec![];
        Context::default().run(RawInput::default(), |ctx| b = run(ctx));
        assert_eq!(a, b, "{steps:?}");
    }
}

/// What a widget is called does not change while what comes before it stays.
#[test]
fn names_stay() {
    let ctx = Context::default();
    let mut frames = vec![];
    for _ in 0..2 {
        ctx.run(RawInput::default(), |ctx| {
            let mut ui = our_ground(ctx);
            let size = vec2(5.0, 5.0);
            let mut ids = vec![ui.allocate_space(size).0, ui.allocate_space(size).0];
            for _ in 0..2 {
                let mut child = ui.new_child(ui.max_rect());
                ids.push(child.allocate_space(size).0);
                ids.push(child.new_child(ui.max_rect()).allocate_space(size).0);
            }
            frames.push(ids);
        });
    }
    assert_eq!(frames[0], frames[1]);
    let mut ids = frames.remove(0);
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 6, "two have one name");
}

#[test]
fn keys_are_called_the_same() {
    assert_eq!(Key::ALL.len(), egui::Key::ALL.len());
    for (ours, theirs) in Key::ALL.iter().zip(egui::Key::ALL) {
        assert_eq!(ours.name(), theirs.name());
        for name in [
            theirs.name(),
            theirs.symbol_or_name(),
            &format!("{theirs:?}"),
        ] {
            let wanted = egui::Key::from_name(name).map(egui::Key::name);
            assert_eq!(Key::from_name(name).map(Key::name), wanted, "{name}");
        }
    }
    assert_eq!(Key::from_name("nothing"), None);
}

#[test]
fn a_shortcut_goes_by_the_same_modifiers() {
    let all = || {
        (0..16).map(|n| Modifiers {
            alt: n & 1 > 0,
            ctrl: n & 2 > 0,
            shift: n & 4 > 0,
            command: n & 8 > 0,
        })
    };
    for held in all() {
        for wanted in all() {
            let press = Event::Key {
                key: Key::S,
                pressed: true,
                repeat: false,
                modifiers: held,
            };
            let mut input = InputState::default();
            input.events.push(press);
            let theirs = their_modifiers(held).matches_logically(their_modifiers(wanted));
            assert_eq!(
                input.consume_key(wanted, Key::S),
                theirs,
                "{held:?} {wanted:?}"
            );
            assert_eq!(input.events.is_empty(), theirs);
            let or = their_modifiers(held) | their_modifiers(wanted);
            assert_eq!(their_modifiers(held | wanted), or);
        }
    }
}

#[test]
fn places_are_counted_the_same() {
    let dice = &mut Dice(5);
    let of = |r: egui::Rect| [r.min.x, r.min.y, r.max.x, r.max.y];
    let ours = |r: Rect| [r.min.x, r.min.y, r.max.x, r.max.y];
    for _ in 0..3000 {
        // Inside out now and then.
        let n = [(); 8].map(|()| dice.between(-20.0, 20.0) + 0.013);
        let (a, b) = (
            Rect::from_min_max(pos2(n[0], n[1]), pos2(n[2], n[3])),
            Rect::from_min_max(pos2(n[4], n[5]), pos2(n[6], n[7])),
        );
        let (x, y) = (
            egui::Rect::from_min_max(egui::pos2(n[0], n[1]), egui::pos2(n[2], n[3])),
            egui::Rect::from_min_max(egui::pos2(n[4], n[5]), egui::pos2(n[6], n[7])),
        );
        let (p, q) = (pos2(n[5], n[2]), egui::pos2(n[5], n[2]));
        assert_eq!(ours(a.union(b)), of(x.union(y)));
        assert_eq!(ours(a.intersect(b)), of(x.intersect(y)));
        assert_eq!(ours(a.expand(n[4])), of(x.expand(n[4])));
        assert_eq!(ours(a.shrink2(b.size())), of(x.shrink2(y.size())));
        assert_eq!(ours(a.translate(b.size())), of(x.translate(y.size())));
        assert_eq!(
            ours(a.round_ui()),
            of(egui::emath::GuiRounding::round_ui(x))
        );
        assert_eq!(
            ours(Rect::from_center_size(p, b.size())),
            of(egui::Rect::from_center_size(q, y.size()))
        );
        assert_eq!(
            ours(Rect::from_two_pos(a.min, a.max)),
            of(egui::Rect::from_two_pos(x.min, x.max))
        );
        assert_eq!(
            [
                a.contains(p),
                a.contains_rect(b),
                a.intersects(b),
                a.is_positive(),
                a.is_negative(),
                a.is_finite(),
            ],
            [
                x.contains(q),
                x.contains_rect(y),
                x.intersects(y),
                x.is_positive(),
                x.is_negative(),
                x.is_finite(),
            ]
        );
        assert_eq!(a.distance_sq_to_pos(p), x.distance_sq_to_pos(q));
        assert_eq!(a.area(), x.width() * x.height());
        let corners = |p: [Pos2; 9]| p.map(<[f32; 2]>::from);
        assert_eq!(
            corners([
                a.left_top(),
                a.center_top(),
                a.right_top(),
                a.left_center(),
                a.center(),
                a.right_center(),
                a.left_bottom(),
                a.center_bottom(),
                a.right_bottom(),
            ]),
            [
                x.left_top(),
                x.center_top(),
                x.right_top(),
                x.left_center(),
                x.center(),
                x.right_center(),
                x.left_bottom(),
                x.center_bottom(),
                x.right_bottom(),
            ]
            .map(<[f32; 2]>::from)
        );
        let (v, w) = (a.size(), x.size());
        assert_eq!(v.length(), w.length());
        assert_eq!(
            <[f32; 2]>::from(v.normalized()),
            <[f32; 2]>::from(w.normalized())
        );
        assert_eq!(
            <[f32; 2]>::from(Rot2::from_angle(n[7]) * v),
            <[f32; 2]>::from(egui::emath::Rot2::from_angle(n[7]) * w)
        );
        assert_eq!(
            <[f32; 2]>::from(a.min.lerp(a.max, 0.3)),
            <[f32; 2]>::from(x.min.lerp(x.max, 0.3))
        );
    }
}

#[test]
fn colours_are_counted_the_same() {
    use egui::ecolor;
    let dice = &mut Dice(9);
    for v in 0..=255 {
        assert_eq!(
            linear_f32_from_gamma_u8(v),
            ecolor::linear_f32_from_gamma_u8(v)
        );
    }
    for n in -10..3000 {
        let v = n as f32 / 2500.0;
        assert_eq!(
            gamma_u8_from_linear_f32(v),
            ecolor::gamma_u8_from_linear_f32(v)
        );
    }
    for _ in 0..20_000 {
        let [r, g, b, a] = (dice.next() as u32).to_le_bytes();
        let by = dice.between(0.0, 1.0);
        let ours = Color32::from_rgba_unmultiplied(r, g, b, a);
        let theirs = egui::Color32::from_rgba_unmultiplied(r, g, b, a);
        assert_eq!(ours.to_array(), theirs.to_array());
        assert_eq!(ours.to_srgba_unmultiplied(), theirs.to_srgba_unmultiplied());
        assert_eq!(
            ours.gamma_multiply(by).to_array(),
            theirs.gamma_multiply(by).to_array()
        );
        assert_eq!(
            ours.linear_multiply(by).to_array(),
            theirs.linear_multiply(by).to_array()
        );
        assert_eq!(
            Color32::from_white_alpha(a).to_array(),
            egui::Color32::from_white_alpha(a).to_array()
        );
        let rgb = [r, g, b].map(|v| f32::from(v) / 255.0);
        assert_eq!(hsv_from_rgb(rgb), ecolor::hsv_from_rgb(rgb));
    }
}

/// Rectangles and pictures come out on the same pixels in the same colours, on both kinds of
/// targets.
#[test]
fn it_draws_what_egui_draws() {
    use crate::editor::panel::testing::{draw_egui, read};
    const SIZE: [u32; 2] = [256, 192];
    let Some((device, queue, srgb)) = crate::content_hud::test_target(SIZE) else {
        return;
    };
    let plain = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: srgb.size(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8Unorm,
        usage: srgb.usage(),
        view_formats: &[],
    });
    let dice = &mut Dice(31);
    let bytes: Vec<u8> = (0..40 * 30)
        .flat_map(|_| {
            let [r, g, b, a] = (dice.next() as u32).to_le_bytes();
            Color32::from_rgba_unmultiplied(r, g, b, a).to_array()
        })
        .collect();
    let picture = wgpu::util::DeviceExt::create_texture_with_data(
        &device,
        &queue,
        &wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 40,
                height: 30,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &bytes,
    );
    let view = picture.create_view(&Default::default());
    for (target, scale) in [(&srgb, 1.0), (&plain, 1.0), (&plain, 1.25), (&plain, 1.5)] {
        let format = target.format();
        let mut egui = egui_wgpu::Renderer::new(&device, format, None, 1, false);
        let nearest = wgpu::FilterMode::Nearest;
        let theirs = egui.register_native_texture(&device, &view, nearest);
        let mut quads = Quads::new(&device, &queue, format);
        let image = quads.add(&device, &view);
        // A removed one makes room, and a picture that is gone is not drawn.
        let gone = quads.add(&device, &view);
        quads.remove(gone);
        let mut marks = vec![Mark::image(gone, Rect::EVERYTHING, Rect::ZERO)];
        let mut shapes = vec![];
        for n in 0..24 {
            let [x, y, w, h] = dice.rect(150.0, [4.0, 90.0]);
            let rect = Rect::from_min_size(pos2(x, y), vec2(w, h));
            let [cx, cy, cw, ch] = dice.rect(100.0, [30.0, 200.0]);
            let clip = Rect::from_min_size(pos2(cx, cy), vec2(cw, ch));
            let [r, g, b, a] = (dice.next() as u32).to_le_bytes();
            let color = Color32::from_rgba_unmultiplied(r, g, b, a);
            let part = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, [0.5, 1.0][n % 2]));
            let their = |r: Rect| {
                egui::Rect::from_min_max(egui::pos2(r.min.x, r.min.y), egui::pos2(r.max.x, r.max.y))
            };
            let plain = egui::Color32::from_rgba_unmultiplied(r, g, b, a);
            let (mark, shape) = if n % 3 == 0 {
                // A panel's picture has a pixel for each of the window.
                let size = (vec2(40.0, 30.0 * part.height())) / scale;
                let at = (rect.min.to_vec2() * scale).round().to_pos2() / scale;
                let rect = Rect::from_min_size(at, size);
                (
                    Mark::image(image, rect, part),
                    egui::Shape::image(theirs, their(rect), their(part), egui::Color32::WHITE),
                )
            } else {
                (
                    Mark::plain(rect, color),
                    egui::Shape::rect_filled(their(rect), 0.0, plain),
                )
            };
            marks.push(Mark { clip, ..mark });
            shapes.push((their(clip), shape));
        }
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(SIZE[0] as f32, SIZE[1] as f32) / scale,
        );
        ctx.set_pixels_per_point(scale);
        let input = || egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        // The scale counts from the second frame on; the first one brings egui's white pixel.
        let mut textures = ctx.run(input(), |_| {}).textures_delta;
        let mut out = ctx.run(input(), |ctx| {
            for (clip, shape) in shapes.drain(..) {
                let painter = ctx.layer_painter(egui::LayerId::background());
                painter.with_clip_rect(clip).add(shape);
            }
        });
        textures.append(std::mem::take(&mut out.textures_delta));
        out.textures_delta = textures;
        assert_eq!(out.pixels_per_point, scale);
        draw_egui((&device, &queue), &mut egui, &ctx, out, target);
        let wanted = read(&device, &queue, target);
        let calls = quads.prepare(&device, &queue, &marks, scale, SIZE);
        assert_eq!(calls, 24, "one each, without the one that is gone");
        let mut encoder = device.create_command_encoder(&Default::default());
        let view = target.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        quads.draw(&mut pass);
        drop(pass);
        queue.submit([encoder.finish()]);
        let got = read(&device, &queue, target);
        assert!(got.iter().any(|b| *b != 0 && *b != 255), "nothing drawn");
        let off = |(a, b): (&u8, &u8)| a.abs_diff(*b) > 2;
        let wrong = got.iter().zip(&wanted).filter(|p| off(*p)).count();
        let most = (got.iter().zip(&wanted)).map(|(a, b)| a.abs_diff(*b)).max();
        assert_eq!(wrong, 0, "{format:?} at {scale}, {most:?}");
    }
}
