//! The rules of the shell. What it did on random screens was recorded while a test ran the same
//! events through egui 0.31 and compared every frame.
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

/// Draws the scene and says what it saw.
fn shown(ctx: &Context, scene: &Scene) -> Seen {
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
    let mut on = |on: usize, ui: &mut Ui| {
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
            mark(ui, place, n as u8);
            if thing.twice {
                sense(ui, place, id(n), thing);
            }
            let r = sense(ui, place, id(n), thing);
            if r.clicked() && thing.typed {
                r.request_focus();
            }
            if r.has_focus() {
                let [tab, horizontal_arrows, vertical_arrows, escape] = thing.keeps;
                let filter = EventFilter {
                    tab,
                    horizontal_arrows,
                    vertical_arrows,
                    escape,
                };
                ctx.memory_mut(|m| m.set_focus_lock_filter(r.id, filter));
            }
            if thing.gives {
                if r.drag_started {
                    DragAndDrop::set_payload(ctx, n as u32);
                }
                if r.hovered() && !thing.click {
                    ctx.set_cursor_icon(CursorIcon::Grab);
                }
            } else {
                let held = r.dnd_hover_payload::<u32>();
                seen.dropped.extend(held.map(|p| (n, *p + 100)));
                let let_go = r.dnd_release_payload::<u32>();
                seen.dropped.extend(let_go.map(|p| (n, *p)));
            }
            let button = [
                PointerButton::Primary,
                PointerButton::Secondary,
                PointerButton::Middle,
            ];
            let twice = |i: &InputState| i.pointer.button_double_clicked(PointerButton::Primary);
            let focus = |m: &Memory| (m.had_focus(r.id), m.has_focus(r.id));
            let focus = ctx.memory(focus);
            let mut flags = vec![
                r.clicked(),
                r.clicked && ctx.input(twice),
                r.clicked_by(PointerButton::Secondary),
                r.hovered(),
                r.contains_pointer(),
                r.pressed,
                r.dragged,
                r.drag_started,
                r.drag_stopped,
                r.has_focus(),
                focus == (false, true),
                focus == (true, false),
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
            let by = match r.dragged {
                true => ctx.input(|i| i.pointer.delta()),
                false => Vec2::ZERO,
            };
            seen.widgets.push((n, flags, at, by.into()));
        }
    };
    let mut ui = ground(ctx);
    on(0, &mut ui);
    for n in 1..=AREAS {
        if scene.gone >> n & 1 == 0 {
            let place = rect(scene.areas[n - 1]);
            area(ctx, layer(n), place, n != AREAS, |ui| on(n, ui));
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
        let place = |at: Option<Pos2>| at.map_or([-1.0; 2], Into::into);
        let pair: fn(Vec2) -> [f32; 2] = Into::into;
        for pair in [
            pair(i.raw_scroll_delta),
            pair(p.delta()),
            place(p.latest_pos()),
            place(p.hover_pos()),
            place(p.press_origin()),
            [i.time as f32, i.stable_dt],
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
            i.modifiers != Modifiers::NONE,
        ]);
        seen.events = i.events.len();
    });
    seen.flags.push(ctx.is_using_pointer());
    seen.flags.push(DragAndDrop::has_any_payload(ctx));
    seen
}

fn area(ctx: &Context, layer: LayerId, rect: Rect, solid: bool, draw: impl FnOnce(&mut Ui)) {
    ctx.area(layer, rect, solid, draw);
}

fn ground(ctx: &Context) -> Ui {
    let layer = LayerId::background();
    Ui::new(ctx.clone(), Id::new("ground"), layer, ctx.screen_rect())
}

fn mark(ui: &Ui, rect: Rect, n: u8) {
    if rect.intersect(ui.clip_rect()).is_positive() {
        ui.paint(Mark::plain(rect, Color32::from_gray(n)));
    }
}

fn sense(ui: &Ui, rect: Rect, id: Id, thing: &Thing) -> Response {
    let sense = Sense {
        click: thing.click,
        drag: thing.drag,
    };
    ui.interact_if(thing.enabled, rect, id, sense)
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
                12 => {
                    // A little, lines, or far.
                    let (unit, by) = [
                        (MouseWheelUnit::Point, 1.0),
                        (MouseWheelUnit::Line, 1.0),
                        (MouseWheelUnit::Point, ROOM),
                    ][dice.below(3)];
                    events.push(Event::MouseWheel {
                        unit,
                        delta: vec2(dice.between(-9.0, 9.0), dice.between(-9.0, 9.0)) * by,
                        modifiers: self.modifiers,
                    });
                }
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
                        physical_key: None,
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

/// FNV-1a.
pub(super) fn hash(text: &str) -> u64 {
    let step = |h: u64, b: u8| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    text.bytes().fold(0xcbf2_9ce4_8422_2325, step)
}

/// Whatever is done to it, it does what it did when it was compared with egui: 60 screens, 250
/// frames each. A rule that is changed on purpose changes the numbers, which the failure prints.
#[test]
fn it_does_what_it_did() {
    let mut kinds = [0usize; 25];
    let (mut focused, mut dropped) = (0, 0);
    let mut did = vec![];
    for seed in 1..=60u64 {
        let dice = &mut Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut scene = scene(dice);
        let mut hand = Hand {
            at: pos2(50.0, 50.0),
            down: None,
            modifiers: Modifiers::NONE,
            time: 0.0,
        };
        let ctx = Context::default();
        let mut all = 0;
        for frame in 0..250 {
            let mut events = vec![];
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
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(ROOM, ROOM))),
                time: Some(hand.time),
                modifiers: hand.modifiers,
                events,
                focused: frame < 6 || !dice.one_in(9),
                ..Default::default()
            };
            let mut seen = Seen::default();
            let out = ctx.run(raw, |ctx| seen = shown(ctx, &scene));
            seen.cursor = format!("{:?}", out.cursor_icon);
            seen.marks = out.marks.iter().map(|m| m.color.r()).collect();
            let order = ctx.memory(|m| m.layer_ids().collect::<Vec<_>>());
            seen.layers = (order.iter())
                .filter_map(|l| (1..=AREAS).position(|n| Id::new(("area", n)) == l.id))
                .collect();
            if frame < 6 {
                continue;
            }
            all = hash(&format!("{all} {seen:?}"));
            for (_, flags, ..) in &seen.widgets {
                flags.iter().zip(&mut kinds).for_each(|(f, n)| {
                    *n += usize::from(*f);
                });
            }
            focused += usize::from(seen.focus.is_some());
            dropped += seen.dropped.len();
        }
        did.push(all);
    }
    // It is worth something only if everything happened.
    assert!(kinds.iter().all(|n| *n > 5), "{kinds:?}");
    assert!(focused > 1000 && dropped > 50, "{focused} {dropped}");
    assert!(did == DID, "{did:#x?}");
}

/// Recorded from egui 0.31.
const DID: [u64; 60] = [
    0xb2a7_82c6_77c9_92bc,
    0xdf3b_2ca8_548a_2b30,
    0xb939_303e_0103_4221,
    0xfa9b_a627_55f9_5f8d,
    0xab59_0d41_8d5b_9d8a,
    0x1ba6_40b2_7e6e_c253,
    0x2384_0956_4990_745d,
    0x6542_1cde_29e4_55eb,
    0x7b60_5c1f_1fd3_6a36,
    0x1ef9_db47_a6a0_a4ef,
    0x9166_131b_ed57_47c0,
    0x8d67_2111_f446_fb09,
    0xe6d7_592f_5671_485c,
    0xdb66_ec8c_eca6_f7e2,
    0x4c55_a202_36d3_b40a,
    0x6288_7247_7c09_25ff,
    0x1dd2_f284_1d31_ee53,
    0x6723_2a57_6cfb_8313,
    0xea40_f989_2a62_9ed5,
    0xbfd3_4623_c2d8_dede,
    0x26c6_f4e1_d94e_4401,
    0xc5e0_6e14_3da5_0b25,
    0x07c0_7af0_740c_f6c8,
    0x37ec_1cef_fcc4_e00b,
    0x1df1_c9fb_22f7_9d0e,
    0x09fe_a729_9859_bb34,
    0x864d_2036_5ed1_1461,
    0x6a41_4882_b929_39dd,
    0x1932_f927_e575_c677,
    0x061e_2189_d856_cafa,
    0x95b6_ccc8_e218_a51d,
    0x7f24_47d5_1fe7_0a0c,
    0x2e21_4211_8ae2_9a9a,
    0xec86_9da0_745a_293a,
    0x7caa_4143_4dfa_83dd,
    0xc597_e228_dfa3_6996,
    0x7e7f_717f_9733_cb85,
    0xc69d_37a6_680c_f9d9,
    0xbef4_a55c_3af2_5b56,
    0xe78d_a8ad_8bbd_5a42,
    0xeb19_742c_9d1c_e445,
    0x60fd_6d21_bf11_55d9,
    0xdcb9_730b_11aa_f553,
    0x63ae_1fcd_b1b2_94d1,
    0x301c_15d5_8c7b_46d8,
    0x9ab6_fc06_fba9_877d,
    0xc28d_8d0e_17d0_d169,
    0x54c0_7adc_582a_5c95,
    0xa670_dcdb_18a3_9879,
    0xee47_bd65_c219_b30a,
    0x4d13_96f9_4153_8654,
    0x1582_f843_aca5_460e,
    0x9132_cb63_8a13_fe2b,
    0x6477_6f00_45bc_b474,
    0x3042_a62d_c1d1_0715,
    0x8ec0_d70f_fbc4_ce87,
    0xce94_6ced_8336_c000,
    0xe4c7_9f09_0683_7958,
    0xe6e5_e4f4_94e2_3f46,
    0xf20f_23c2_0138_63c7,
];

/// Rooms are handed out below each other, at whole 32nds.
#[test]
fn rooms_are_handed_out_from_the_top() {
    let ctx = Context::default();
    ctx.run(RawInput::default(), |ctx| {
        let place = Rect::from_min_size(pos2(10.0, 20.0), vec2(100.0, 50.0));
        let mut ui = Ui::new(ctx.clone(), Id::new("a"), LayerId::background(), place);
        ui.item_spacing = vec2(3.0, 5.0);
        let at = |x, y, w, h| Rect::from_min_size(pos2(x, y), vec2(w, h));
        assert!(!ui.used.is_positive());
        let first = ui.allocate_exact_size(vec2(30.01, 10.0), Sense::hover()).0;
        assert_eq!(first, at(10.0, 20.0, 30.0, 10.0));
        assert_eq!(ui.available_rect_before_wrap(), at(10.0, 35.0, 100.0, 35.0));
        // One that is too large makes the whole larger.
        let wide = ui.allocate_space(vec2(140.0, 20.0)).1;
        assert_eq!(wide, at(10.0, 35.0, 140.0, 20.0));
        assert_eq!(ui.available_rect_before_wrap(), at(10.0, 60.0, 140.0, 10.0));
        assert_eq!(ui.used, at(10.0, 20.0, 140.0, 35.0));
        ui.add_space(4.0);
        assert_eq!(ui.available_height(), 6.0);
        // A given place moves the next one below it.
        ui.allocate_rect(at(20.0, 64.0, 10.0, 30.0), Sense::hover());
        assert_eq!(ui.available_rect_before_wrap(), at(10.0, 99.0, 140.0, 0.0));
        let child = ui.new_child(at(5.0, 5.0, 9.0, 9.0));
        assert_eq!(child.available_rect_before_wrap(), at(5.0, 5.0, 9.0, 9.0));
        assert_eq!(child.clip_rect(), place, "what is seen is its parent's");
    });
}

/// A frame around what is drawn in it, and under it.
#[test]
fn a_frame_is_as_high_as_what_is_in_it() {
    let (ground, ink) = (Color32::from_gray(9), Color32::from_gray(200));
    let out = Context::default().run(RawInput::default(), |ctx| {
        let place = Rect::from_min_size(Pos2::ZERO, vec2(100.0, 80.0));
        let mut ui = Ui::new(ctx.clone(), Id::new("a"), LayerId::background(), place);
        ui.item_spacing.y = 0.0;
        ui.framed(ground, vec2(6.0, 4.0), |ui| {
            let size = vec2(ui.available_width(), 20.0);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            ui.paint(Mark::plain(rect, ink));
        });
        assert_eq!(ui.available_rect_before_wrap().min, pos2(0.0, 28.0));
    });
    let drawn: Vec<_> = out.marks.iter().map(|m| (m.color, m.rect)).collect();
    let all = Rect::from_min_size(Pos2::ZERO, vec2(100.0, 28.0));
    let inside = Rect::from_min_size(pos2(6.0, 4.0), vec2(88.0, 20.0));
    assert_eq!(drawn, [(ground, all), (ink, inside)]);
}

/// What a widget is called does not change while what comes before it stays.
#[test]
fn names_stay() {
    let ctx = Context::default();
    let mut frames = vec![];
    for _ in 0..2 {
        ctx.run(RawInput::default(), |ctx| {
            let mut ui = ground(ctx);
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
fn keys_have_names() {
    for name in [
        "A",
        "0",
        "F12",
        "Enter",
        "Escape",
        "Space",
        "Down",
        "PageUp",
        "OpenBracket",
    ] {
        assert_eq!(Key::from_name(name).map(Key::name), Some(name));
    }
    for (other, name) in [
        ("ArrowDown", "Down"),
        ("Esc", "Escape"),
        ("[", "OpenBracket"),
    ] {
        assert_eq!(Key::from_name(other).map(Key::name), Some(name));
    }
    assert_eq!(Key::from_name("nothing"), None);
}

/// Alt and Shift may be held beyond what a shortcut asks for; Ctrl may not.
#[test]
fn a_shortcut_goes_by_its_modifiers() {
    let with = |alt, ctrl, shift| Modifiers {
        alt,
        ctrl,
        shift,
        command: ctrl,
    };
    let none = Modifiers::NONE;
    let [alt, ctrl, shift] = [
        with(true, false, false),
        with(false, true, false),
        with(false, false, true),
    ];
    for (held, wanted, is) in [
        (none, none, true),
        (shift, none, true),
        (alt, none, true),
        (ctrl, none, false),
        (none, shift, false),
        (shift, shift, true),
        (ctrl | shift, ctrl, true),
        (ctrl | shift, ctrl | shift, true),
        (ctrl, ctrl | shift, false),
        (ctrl, Modifiers::COMMAND, true),
        (shift, Modifiers::COMMAND, false),
        (ctrl | alt, ctrl, true),
    ] {
        let mut input = InputState::default();
        input.events.push(Event::Key {
            key: Key::S,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: held,
        });
        assert!(!input.consume_key(wanted, Key::A));
        assert_eq!(input.consume_key(wanted, Key::S), is, "{held:?} {wanted:?}");
        assert_eq!(input.events.is_empty(), is);
    }
}

/// The colours of the theme and some others, as egui had them.
#[test]
fn colours_are_counted_in_linear_light() {
    let of = |[r, g, b, a]: [u8; 4]| Color32::from_rgba_unmultiplied(r, g, b, a);
    let mut did = vec![];
    for color in [
        [255, 77, 109, 255],
        [13, 15, 21, 128],
        [240, 96, 96, 30],
        [7, 200, 90, 220],
    ] {
        let c = of(color);
        let all = [
            c.to_array(),
            c.to_srgba_unmultiplied(),
            c.gamma_multiply(0.5).to_array(),
        ];
        did.push(all);
    }
    assert_eq!(did, COLOURS);
    assert_eq!(linear_f32_from_gamma_u8(255), 1.0);
    assert!((0..=255).all(|v| gamma_u8_from_linear_f32(linear_f32_from_gamma_u8(v)) == v));
    assert_eq!(hsv_from_rgb([1.0, 0.0, 0.0]), (0.0, 1.0, 1.0));
    assert_eq!(hsv_from_rgb([0.5; 3]), (0.0, 0.0, 0.5));
}

/// Each colour multiplied by its alpha, back again, and half of it.
const COLOURS: [[[u8; 4]; 3]; 4] = [
    [[255, 77, 109, 255], [255, 77, 109, 255], [128, 39, 55, 128]],
    [[7, 8, 12, 128], [14, 15, 21, 128], [4, 4, 6, 64]],
    [[90, 31, 31, 30], [240, 96, 96, 30], [45, 16, 16, 15]],
    [[6, 187, 84, 220], [7, 200, 90, 220], [3, 94, 42, 110]],
];

/// Rectangles and pictures are on whole pixels, cut off where they should be, in the order they
/// are given, on both kinds of targets.
#[test]
fn rectangles_and_pictures_are_drawn() {
    use crate::editor::panel::testing::{draw_shell, read};
    const SIZE: [u32; 2] = [64, 48];
    let Some((device, queue, srgb)) = crate::content_hud::test_target(SIZE) else {
        return;
    };
    let target = |format, size| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: srgb.usage()
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    };
    // Each pixel of the picture says where it is.
    let (w, h) = (16, 12);
    let size = wgpu::Extent3d {
        width: w,
        height: h,
        depth_or_array_layers: 1,
    };
    let picture = target(wgpu::TextureFormat::Rgba8UnormSrgb, size);
    let bytes: Vec<u8> = (0..w * h)
        .flat_map(|n| [(n % w * 10) as u8, (n / w * 20) as u8, 50, 255])
        .collect();
    queue.write_texture(
        picture.as_image_copy(),
        &bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: None,
        },
        size,
    );
    let view = picture.create_view(&Default::default());
    let plain = target(wgpu::TextureFormat::Bgra8Unorm, srgb.size());
    for (target, scale) in [(&srgb, 1.0), (&plain, 1.0), (&srgb, 2.0), (&plain, 1.25)] {
        let mut quads = Quads::new(&device, &queue, target.format());
        let image = quads.add(&device, &view);
        let pixels = |x: f32, y: f32, w: f32, h: f32| {
            Rect::from_min_size(pos2(x, y) / scale, vec2(w, h) / scale)
        };
        let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        let upper = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 0.5));
        let red = Color32::from_rgb(200, 30, 60);
        let marks = vec![
            Mark::plain(pixels(4.0, 4.0, 20.0, 20.0), red),
            Mark {
                clip: pixels(0.0, 0.0, 30.0, 10.0),
                ..Mark::image(image, pixels(20.0, 2.0, 16.0, 12.0), whole)
            },
            Mark::image(image, pixels(40.0, 30.0, 16.0, 6.0), upper),
            // Half a pixel goes up.
            Mark::plain(pixels(8.5, 40.5, 3.0, 3.0), red),
            Mark::plain(
                pixels(44.0, 32.0, 4.0, 4.0),
                Color32::from_rgba_unmultiplied(255, 255, 255, 128),
            ),
        ];
        let out = Output {
            marks,
            pixels_per_point: scale,
            ..Default::default()
        };
        draw_shell((&device, &queue), &mut quads, &out, target);
        let got = read(&device, &queue, target);
        let at = |x: u32, y: u32| {
            let n = ((y * SIZE[0] + x) * 4) as usize;
            [got[n + 2], got[n + 1], got[n]]
        };
        let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2);
        let of = |x: u32, y: u32| [(x * 10) as u8, (y * 20) as u8, 50];
        let black = [0; 3];
        for (x, y, is) in [
            (3, 4, black),
            (4, 3, black),
            (4, 4, [200, 30, 60]),
            (4, 23, [200, 30, 60]),
            (4, 24, black),
            (19, 5, [200, 30, 60]),
            // The picture over it, to its edges and to where it is cut off.
            (20, 2, of(0, 0)),
            (23, 9, of(3, 7)),
            (23, 10, [200, 30, 60]),
            (29, 5, of(9, 3)),
            (30, 5, black),
            (40, 30, of(0, 0)),
            (55, 35, of(15, 5)),
            (56, 35, black),
            (55, 36, black),
            (8, 42, black),
            (9, 41, [200, 30, 60]),
            (11, 43, [200, 30, 60]),
            (12, 43, black),
        ] {
            let got = at(x, y);
            assert!(
                near(got, is),
                "{x},{y}: {got:?}, not {is:?} at {scale} on {:?}",
                target.format()
            );
        }
        // Half of white over it.
        let [r, g, b] = at(45, 33);
        // An sRGB target adds light, another one numbers.
        let half = match target.format().is_srgb() {
            true => [191, 192, 191],
            false => [213, 218, 213],
        };
        assert!(near([r, g, b], half), "{r} {g} {b}");
        assert_eq!(quads.prepare(&device, &queue, &out.marks, scale, SIZE), 5);
    }
}

/// Ctrl with + and - makes everything larger and smaller, each step a tenth.
#[test]
fn the_zoom_has_limits() {
    let ctx = Context::default();
    let press = |key, modifiers| {
        let event = Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let raw = RawInput {
            events: vec![event],
            ..Default::default()
        };
        ctx.run(raw, |_| {});
        ctx.zoom()
    };
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::COMMAND
    };
    assert_eq!(press(Key::Plus, Modifiers::NONE), 1.0);
    assert_eq!(press(Key::Plus, ctrl), 1.1);
    assert_eq!(press(Key::Num0, ctrl), 1.0);
    for _ in 0..60 {
        press(Key::Minus, ctrl);
    }
    assert_eq!(ctx.zoom(), 0.2);
    for _ in 0..60 {
        press(Key::Equals, ctrl);
    }
    assert_eq!(ctx.zoom(), 5.0);
}

/// A wheel step is a line; it is spread over some frames and nothing of it is lost. With Ctrl it
/// zooms and scrolls nothing, with Shift it goes sideways.
#[test]
fn the_wheel_scrolls_smoothly_sideways_or_zooms() {
    for held in [Modifiers::NONE, Modifiers::SHIFT, Modifiers::COMMAND] {
        let ctx = Context::default();
        let (mut by, mut frames, mut zoom) = (Vec2::ZERO, 0, 1.0);
        for frame in 0..60 {
            let wheel = Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: vec2(0.0, 2.0),
                modifiers: held,
            };
            let raw = RawInput {
                time: Some(f64::from(frame) / 60.0),
                modifiers: held,
                events: if frame == 1 { vec![wheel] } else { vec![] },
                ..Default::default()
            };
            ctx.run(raw, |ctx| {
                ctx.input(|i| {
                    by += i.smooth_scroll_delta;
                    frames += usize::from(i.smooth_scroll_delta != Vec2::ZERO);
                    zoom *= i.zoom_delta();
                });
            });
        }
        let wanted = match held {
            Modifiers::NONE => vec2(0.0, 2.0 * LINE),
            Modifiers::SHIFT => vec2(2.0 * LINE, 0.0),
            _ => Vec2::ZERO,
        };
        assert!((by - wanted).length() < 0.01, "{held:?}: {by:?}");
        assert_eq!(frames > 3, held != Modifiers::COMMAND, "{held:?}: {frames}");
        assert_eq!(zoom > 1.1, held == Modifiers::COMMAND, "{held:?}: {zoom}");
    }
}
