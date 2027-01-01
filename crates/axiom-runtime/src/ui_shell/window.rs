//! Between the window of the system and the shell.
use super::{
    pos2, vec2, Context, CursorIcon, Event, ImeEvent, Key, Modifiers, MouseWheelUnit, Output,
    PointerButton, Pos2, RawInput, Rect, Vec2,
};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::keyboard::{Key as Logical, KeyCode, NamedKey, PhysicalKey};

/// Gathers what the window says until the next frame, and does for the window what a frame wants.
pub(crate) struct Bridge {
    ctx: Context,
    start: std::time::Instant,
    input: RawInput,
    /// Of the window alone.
    scale: f32,
    /// Where the pointer is, unless it left the window.
    pointer: Option<Pos2>,
    /// The finger that is the pointer.
    finger: Option<u64>,
    /// The input method was said to have begun.
    composing: bool,
    clipboard: Clipboard,
    cursor: Option<CursorIcon>,
    /// Where the input method was told to be, if it may work.
    ime: Option<Rect>,
}

/// The system's, or without one a clipboard of the program's own.
enum Clipboard {
    System(arboard::Clipboard),
    Own(String),
}

impl Clipboard {
    fn get(&mut self) -> Option<String> {
        match self {
            Self::System(system) => system.get_text().ok(),
            Self::Own(text) => Some(text.clone()),
        }
    }

    fn set(&mut self, text: String) {
        match self {
            Self::System(system) => {
                if let Err(error) = system.set_text(text) {
                    eprintln!("the clipboard takes nothing: {error}");
                }
            }
            Self::Own(own) => *own = text,
        }
    }
}

impl Bridge {
    /// `scale`: pixels of the window per point, without the zoom.
    pub(crate) fn new(ctx: Context, scale: f32) -> Self {
        let system = arboard::Clipboard::new();
        Self {
            ctx,
            start: std::time::Instant::now(),
            input: RawInput {
                pixels_per_point: scale,
                // The window says so when it gets it.
                focused: false,
                ..Default::default()
            },
            scale,
            pointer: None,
            finger: None,
            composing: false,
            clipboard: system.map_or(Clipboard::Own(String::new()), Clipboard::System),
            cursor: None,
            ime: None,
        }
    }

    /// The input of a frame for a window of `size` pixels.
    pub(crate) fn take(&mut self, size: [u32; 2]) -> RawInput {
        self.input.pixels_per_point = self.scale * self.ctx.zoom();
        self.input.time = Some(self.start.elapsed().as_secs_f64());
        let points = vec2(size[0] as f32, size[1] as f32) / self.input.pixels_per_point;
        // A minimized window has no size: the places stay as they were.
        self.input.screen_rect =
            (points.x > 0.0 && points.y > 0.0).then(|| Rect::from_min_size(Pos2::ZERO, points));
        let events = std::mem::take(&mut self.input.events);
        RawInput {
            events,
            ..self.input.clone()
        }
    }

    /// Returns whether it is the interface's alone.
    pub(crate) fn event(&mut self, event: &WindowEvent) -> bool {
        match event {
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale = *scale_factor as f32;
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.moved(*position);
                return self.ctx.is_using_pointer();
            }
            WindowEvent::CursorLeft { .. } => self.left(),
            WindowEvent::MouseInput { state, button, .. } => {
                self.button(*button, *state == ElementState::Pressed);
                return self.ctx.wants_pointer_input();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (unit, delta) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (MouseWheelUnit::Line, vec2(*x, *y)),
                    MouseScrollDelta::PixelDelta(by) => {
                        let by = vec2(by.x as f32, by.y as f32);
                        (MouseWheelUnit::Point, by / self.input.pixels_per_point)
                    }
                };
                let modifiers = self.input.modifiers;
                self.input.events.push(Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                });
                return self.ctx.wants_pointer_input();
            }
            WindowEvent::Touch(touch) => {
                // One finger is the mouse; the others do nothing.
                if self.finger.is_some_and(|id| id != touch.id) {
                    return false;
                }
                match touch.phase {
                    TouchPhase::Started => {
                        self.finger = Some(touch.id);
                        self.moved(touch.location);
                        self.button(MouseButton::Left, true);
                    }
                    TouchPhase::Moved => {
                        self.moved(touch.location);
                        return self.ctx.is_using_pointer();
                    }
                    TouchPhase::Ended => {
                        self.finger = None;
                        self.button(MouseButton::Left, false);
                        self.left();
                    }
                    TouchPhase::Cancelled => {
                        self.finger = None;
                        self.left();
                    }
                }
                return self.ctx.wants_pointer_input();
            }
            WindowEvent::Ime(ime) => {
                self.ime(ime);
                return self.ctx.wants_keyboard_input();
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                let pressed = event.state == ElementState::Pressed;
                // Keys that were down when the window got the keyboard are not pressed now.
                if *is_synthetic && pressed {
                    return false;
                }
                let text = event.text.as_deref();
                self.key(&event.logical_key, event.physical_key, text, pressed);
                // Tab moves the focus to the first one that can have it.
                return self.ctx.wants_keyboard_input()
                    || event.logical_key == Logical::Named(NamedKey::Tab);
            }
            WindowEvent::ModifiersChanged(state) => {
                let state = state.state();
                let ctrl = state.control_key();
                self.input.modifiers = Modifiers {
                    alt: state.alt_key(),
                    ctrl,
                    shift: state.shift_key(),
                    command: ctrl,
                };
            }
            WindowEvent::Focused(focused) => {
                self.input.focused = *focused;
                self.input.events.push(Event::WindowFocused(*focused));
            }
            _ => {}
        }
        false
    }

    fn moved(&mut self, to: winit::dpi::PhysicalPosition<f64>) {
        let scale = self.input.pixels_per_point;
        let at = pos2(to.x as f32 / scale, to.y as f32 / scale);
        self.pointer = Some(at);
        self.input.events.push(Event::PointerMoved(at));
    }

    fn left(&mut self) {
        self.pointer = None;
        self.input.events.push(Event::PointerGone);
    }

    fn button(&mut self, button: MouseButton, pressed: bool) {
        let button = match button {
            MouseButton::Left => PointerButton::Primary,
            MouseButton::Right => PointerButton::Secondary,
            MouseButton::Middle => PointerButton::Middle,
            MouseButton::Back => PointerButton::Extra1,
            MouseButton::Forward => PointerButton::Extra2,
            MouseButton::Other(_) => return,
        };
        if let Some(pos) = self.pointer {
            self.input.events.push(Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: self.input.modifiers,
            });
        }
    }

    /// Windows says that it is on and off around every text that is done.
    fn ime(&mut self, ime: &Ime) {
        let begun = match ime {
            Ime::Enabled | Ime::Preedit(_, Some(_)) => true,
            Ime::Commit(_) | Ime::Disabled | Ime::Preedit(_, None) => false,
        };
        let events = &mut self.input.events;
        if begun && !self.composing {
            events.push(Event::Ime(ImeEvent::Enabled));
        }
        self.composing = begun;
        match ime {
            Ime::Preedit(text, Some(_)) => {
                events.push(Event::Ime(ImeEvent::Preedit(text.clone())));
            }
            Ime::Commit(text) => events.push(Event::Ime(ImeEvent::Commit(text.clone()))),
            _ => {}
        }
        if !begun {
            events.push(Event::Ime(ImeEvent::Disabled));
        }
    }

    fn key(&mut self, logical: &Logical, physical: PhysicalKey, text: Option<&str>, pressed: bool) {
        let held = self.input.modifiers;
        // By its place where its sign is none of ours, as on a keyboard without Latin letters.
        let place = from_physical(physical);
        if let Some(key) = from_logical(logical).or(place) {
            if pressed {
                match key {
                    Key::Cut => return self.input.events.push(Event::Cut),
                    Key::X if held.command => return self.input.events.push(Event::Cut),
                    Key::Delete if held.shift => return self.input.events.push(Event::Cut),
                    Key::Copy => return self.input.events.push(Event::Copy),
                    Key::C if held.command => return self.input.events.push(Event::Copy),
                    Key::Insert if held.ctrl => return self.input.events.push(Event::Copy),
                    Key::Paste => return self.paste(),
                    Key::V if held.command => return self.paste(),
                    Key::Insert if held.shift => return self.paste(),
                    _ => {}
                }
            }
            self.input.events.push(Event::Key {
                key,
                physical_key: place,
                pressed,
                repeat: false,
                modifiers: held,
            });
        }
        // Ctrl with a letter is a command, no text.
        let Some(text) = text.filter(|_| pressed && !held.ctrl && !held.command) else {
            return;
        };
        if !text.is_empty() && text.chars().all(printable) {
            self.input.events.push(Event::Text(text.into()));
        }
    }

    fn paste(&mut self) {
        let text = self.clipboard.get().unwrap_or_default();
        if !text.is_empty() {
            let text = text.replace("\r\n", "\n");
            self.input.events.push(Event::Paste(text));
        }
    }

    /// What the frame wants of the window.
    pub(crate) fn finish(&mut self, window: &winit::window::Window, output: &mut Output) {
        if let Some(text) = output.copied.take() {
            self.clipboard.set(text);
        }
        if self.pointer.is_none() {
            // Another program may set it meanwhile.
            self.cursor = None;
        } else if self.cursor != Some(output.cursor_icon) {
            self.cursor = Some(output.cursor_icon);
            window.set_cursor_visible(true);
            window.set_cursor(cursor(output.cursor_icon));
        }
        let Some(ime) = output.ime else {
            if self.ime.take().is_some() {
                window.set_ime_allowed(false);
            }
            return;
        };
        let scale = output.pixels_per_point;
        let Rect { min, max } = ime.rect;
        let rect = Rect::from_min_max(min * scale, max * scale);
        if self.ime.is_none() {
            window.set_ime_allowed(true);
        }
        if self.ime != Some(rect) || self.ctx.input(|i| !i.events.is_empty()) {
            self.ime = Some(rect);
            let size: Vec2 = rect.size();
            window.set_ime_cursor_area(
                winit::dpi::PhysicalPosition::new(rect.min.x, rect.min.y),
                winit::dpi::PhysicalSize::new(size.x, size.y),
            );
        }
    }
}

/// No control character, and none that systems use for keys without text.
fn printable(c: char) -> bool {
    !c.is_ascii_control()
        && !matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}' | '\u{100000}'..='\u{10fffd}')
}

fn from_logical(key: &Logical) -> Option<Key> {
    match key {
        Logical::Character(sign) => Key::from_name(sign),
        Logical::Named(NamedKey::Help) => None,
        // winit and we call them the same.
        Logical::Named(named) => Key::from_name(&format!("{named:?}")),
        _ => None,
    }
}

fn from_physical(key: PhysicalKey) -> Option<Key> {
    let PhysicalKey::Code(code) = key else {
        return None;
    };
    Some(match code {
        KeyCode::Help => return None,
        KeyCode::NumpadEnter => Key::Enter,
        KeyCode::NumpadDivide => Key::Slash,
        KeyCode::NumpadSubtract => Key::Minus,
        KeyCode::NumpadAdd => Key::Plus,
        KeyCode::BracketLeft => Key::OpenBracket,
        KeyCode::BracketRight => Key::CloseBracket,
        code => {
            let name = format!("{code:?}");
            let sign = ["Key", "Digit", "Numpad"];
            let sign = sign.iter().find_map(|front| name.strip_prefix(front));
            return Key::from_name(sign.unwrap_or(&name));
        }
    })
}

fn cursor(icon: CursorIcon) -> winit::window::CursorIcon {
    use winit::window::CursorIcon as W;
    match icon {
        CursorIcon::Default => W::Default,
        CursorIcon::PointingHand => W::Pointer,
        CursorIcon::Text => W::Text,
        CursorIcon::Crosshair => W::Crosshair,
        CursorIcon::Move => W::Move,
        CursorIcon::Grab => W::Grab,
        CursorIcon::Grabbing => W::Grabbing,
        CursorIcon::NotAllowed => W::NotAllowed,
        CursorIcon::ResizeHorizontal => W::EwResize,
        CursorIcon::ResizeVertical => W::NsResize,
        CursorIcon::ResizeNwSe => W::NwseResize,
        CursorIcon::ResizeNeSw => W::NeswResize,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_shell::{Id, LayerId, Order};
    use winit::dpi::PhysicalPosition;
    use winit::event::{DeviceId, Touch};

    fn bridge(scale: f32) -> Bridge {
        let mut bridge = Bridge::new(Context::default(), scale);
        // Never the clipboard of who runs the tests.
        bridge.clipboard = Clipboard::Own(String::new());
        bridge
    }

    fn events(bridge: &mut Bridge) -> Vec<Event> {
        bridge.take([800, 600]).events
    }

    fn press(bridge: &mut Bridge, sign: &str, code: KeyCode, text: Option<&str>) -> Vec<Event> {
        bridge.key(&Logical::Character(sign.into()), code.into(), text, true);
        events(bridge)
    }

    /// `at`: what is at its place on an American keyboard.
    fn key([key, at]: [Key; 2], pressed: bool, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: Some(at),
            pressed,
            repeat: false,
            modifiers,
        }
    }

    fn moved(x: f64, y: f64) -> WindowEvent {
        WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: PhysicalPosition::new(x, y),
        }
    }

    fn button(button: MouseButton, state: ElementState) -> WindowEvent {
        WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state,
            button,
        }
    }

    const CTRL: Modifiers = Modifiers {
        alt: false,
        ctrl: true,
        shift: false,
        command: true,
    };
    const SHIFT: Modifiers = Modifiers {
        alt: false,
        ctrl: false,
        shift: true,
        command: false,
    };

    #[test]
    fn keys_go_by_their_sign_and_without_one_of_ours_by_their_place() {
        for (sign, code, is) in [
            ("a", KeyCode::KeyQ, Some(Key::A)),
            ("7", KeyCode::Digit7, Some(Key::Num7)),
            ("+", KeyCode::NumpadAdd, Some(Key::Plus)),
            ("[", KeyCode::BracketLeft, Some(Key::OpenBracket)),
            ("/", KeyCode::Slash, Some(Key::Slash)),
            ("ㄇ", KeyCode::KeyA, Some(Key::A)),
            ("я", KeyCode::BracketRight, Some(Key::CloseBracket)),
            ("ㄉ", KeyCode::Digit2, Some(Key::Num2)),
            ("я", KeyCode::IntlBackslash, None),
        ] {
            let sign = Logical::Character(sign.into());
            let found = from_logical(&sign).or_else(|| from_physical(code.into()));
            assert_eq!(found, is, "{sign:?} {code:?}");
        }
        for (named, is) in [
            (NamedKey::Enter, Some(Key::Enter)),
            (NamedKey::Tab, Some(Key::Tab)),
            (NamedKey::Space, Some(Key::Space)),
            (NamedKey::Escape, Some(Key::Escape)),
            (NamedKey::Backspace, Some(Key::Backspace)),
            (NamedKey::Delete, Some(Key::Delete)),
            (NamedKey::Insert, Some(Key::Insert)),
            (NamedKey::ArrowLeft, Some(Key::ArrowLeft)),
            (NamedKey::ArrowDown, Some(Key::ArrowDown)),
            (NamedKey::PageUp, Some(Key::PageUp)),
            (NamedKey::Home, Some(Key::Home)),
            (NamedKey::End, Some(Key::End)),
            (NamedKey::F1, Some(Key::F1)),
            (NamedKey::F12, Some(Key::F12)),
            (NamedKey::Help, None),
            (NamedKey::Shift, None),
        ] {
            assert_eq!(from_logical(&Logical::Named(named)), is, "{named:?}");
        }
        for (code, is) in [
            (KeyCode::KeyZ, Some(Key::Z)),
            (KeyCode::Numpad5, Some(Key::Num5)),
            (KeyCode::NumpadEnter, Some(Key::Enter)),
            (KeyCode::NumpadSubtract, Some(Key::Minus)),
            (KeyCode::NumpadDivide, Some(Key::Slash)),
            (KeyCode::Comma, Some(Key::Comma)),
            (KeyCode::Equal, Some(Key::Equals)),
            (KeyCode::Help, None),
            (KeyCode::ControlLeft, None),
        ] {
            assert_eq!(from_physical(code.into()), is, "{code:?}");
        }
    }

    #[test]
    fn a_key_gives_its_text_unless_it_is_a_command() {
        let mut b = bridge(1.0);
        let none = Modifiers::NONE;
        assert_eq!(
            press(&mut b, "a", KeyCode::KeyQ, Some("a")),
            [key([Key::A, Key::Q], true, none), Event::Text("a".into())]
        );
        b.key(
            &Logical::Character("a".into()),
            KeyCode::KeyA.into(),
            None,
            false,
        );
        assert_eq!(events(&mut b), [key([Key::A; 2], false, none)]);
        // Enter and Backspace come with a control character.
        let enter = Logical::Named(NamedKey::Enter);
        b.key(&enter, KeyCode::Enter.into(), Some("\r"), true);
        assert_eq!(events(&mut b), [key([Key::Enter; 2], true, none)]);
        b.input.modifiers = CTRL;
        assert_eq!(
            press(&mut b, "s", KeyCode::KeyS, Some("s")),
            [key([Key::S; 2], true, CTRL)]
        );
    }

    #[test]
    fn the_clipboard_has_its_keys() {
        let mut b = bridge(1.0);
        b.input.modifiers = CTRL;
        assert_eq!(press(&mut b, "c", KeyCode::KeyC, None), [Event::Copy]);
        assert_eq!(press(&mut b, "x", KeyCode::KeyX, None), [Event::Cut]);
        // By its place on a keyboard without Latin letters.
        assert_eq!(press(&mut b, "с", KeyCode::KeyC, None), [Event::Copy]);
        assert_eq!(press(&mut b, "v", KeyCode::KeyV, None), [], "nothing in it");
        b.clipboard.set("one\r\ntwo".into());
        let pasted = [Event::Paste("one\ntwo".into())];
        assert_eq!(press(&mut b, "v", KeyCode::KeyV, None), pasted);
        let named = |b: &mut Bridge, named, code: KeyCode| {
            b.key(&Logical::Named(named), code.into(), None, true);
            events(b)
        };
        assert_eq!(
            named(&mut b, NamedKey::Insert, KeyCode::Insert),
            [Event::Copy]
        );
        b.input.modifiers = SHIFT;
        assert_eq!(named(&mut b, NamedKey::Insert, KeyCode::Insert), pasted);
        assert_eq!(
            named(&mut b, NamedKey::Delete, KeyCode::Delete),
            [Event::Cut]
        );
    }

    #[test]
    fn an_input_method_composes_and_gives_its_text_once() {
        let mut b = bridge(1.0);
        let says = |b: &mut Bridge, ime: Ime| {
            b.event(&WindowEvent::Ime(ime));
            events(b)
        };
        let ime = Event::Ime;
        assert_eq!(says(&mut b, Ime::Enabled), [ime(ImeEvent::Enabled)]);
        let composed = Ime::Preedit("ㄉㄥ".into(), Some((0, 6)));
        assert_eq!(
            says(&mut b, composed),
            [ime(ImeEvent::Preedit("ㄉㄥ".into()))]
        );
        assert_eq!(
            says(&mut b, Ime::Preedit(String::new(), None)),
            [ime(ImeEvent::Disabled)]
        );
        assert_eq!(
            says(&mut b, Ime::Commit("燈".into())),
            [ime(ImeEvent::Commit("燈".into())), ime(ImeEvent::Disabled)]
        );
        // The next text begins without a word from the system.
        assert_eq!(
            says(&mut b, Ime::Preedit("ㄌ".into(), Some((0, 3)))),
            [ime(ImeEvent::Enabled), ime(ImeEvent::Preedit("ㄌ".into()))]
        );
        assert_eq!(says(&mut b, Ime::Disabled), [ime(ImeEvent::Disabled)]);
    }

    #[test]
    fn places_are_in_points_of_the_window_and_the_zoom() {
        let mut b = bridge(1.5);
        b.take([800, 600]);
        b.event(&moved(300.0, 150.0));
        b.event(&button(MouseButton::Right, ElementState::Pressed));
        let raw = b.take([1500, 750]);
        let at = pos2(200.0, 100.0);
        let pressed = Event::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed: true,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(raw.events, [Event::PointerMoved(at), pressed]);
        let all = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 500.0));
        assert_eq!((raw.screen_rect, raw.pixels_per_point), (Some(all), 1.5));
        assert_eq!(b.take([0, 0]).screen_rect, None, "minimized");
        // Ctrl with = makes it larger from the next frame on, with 0 as it was.
        b.input.modifiers = CTRL;
        for (sign, code, scale) in [
            ("=", KeyCode::Equal, 1.65),
            ("+", KeyCode::NumpadAdd, 1.8),
            ("-", KeyCode::Minus, 1.65),
            ("0", KeyCode::Digit0, 1.5),
            ("-", KeyCode::Minus, 1.35),
        ] {
            b.key(&Logical::Character(sign.into()), code.into(), None, true);
            let raw = b.take([1500, 750]);
            b.ctx.clone().run(raw, |_| {});
            let now = b.take([1500, 750]).pixels_per_point;
            assert!((now - scale).abs() < 1e-4, "{sign}: {now}");
        }
        // Off the window it is nowhere: a button does nothing.
        b.event(&WindowEvent::CursorLeft {
            device_id: DeviceId::dummy(),
        });
        b.event(&button(MouseButton::Left, ElementState::Pressed));
        assert_eq!(events(&mut b), [Event::PointerGone]);
    }

    #[test]
    fn one_finger_is_the_mouse() {
        let mut b = bridge(1.0);
        let touch = |id, phase, x| {
            WindowEvent::Touch(Touch {
                device_id: DeviceId::dummy(),
                phase,
                location: PhysicalPosition::new(x, 5.0),
                force: None,
                id,
            })
        };
        let left = |x, pressed| Event::PointerButton {
            pos: pos2(x, 5.0),
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        for (id, phase, x) in [
            (1, TouchPhase::Started, 10.0),
            (2, TouchPhase::Started, 90.0),
            (1, TouchPhase::Moved, 20.0),
            (2, TouchPhase::Ended, 90.0),
            (1, TouchPhase::Ended, 20.0),
        ] {
            b.event(&touch(id, phase, x));
        }
        let to = |x| Event::PointerMoved(pos2(x, 5.0));
        let expected = [to(10.0), left(10.0, true), to(20.0), left(20.0, false)];
        let got = events(&mut b);
        assert_eq!(got[..4], expected);
        assert_eq!(got[4..], [Event::PointerGone]);
        b.event(&touch(3, TouchPhase::Started, 30.0));
        assert_eq!(events(&mut b), [to(30.0), left(30.0, true)]);
    }

    #[test]
    fn the_game_gets_what_is_not_on_the_interface() {
        let frame = |b: &mut Bridge, editor: bool| {
            let raw = b.take([800, 600]);
            b.ctx.clone().run(raw, |ctx| {
                if editor {
                    ctx.cover();
                }
                let layer = LayerId::new(Order::Middle, Id::new("window"));
                let rect = Rect::from_min_size(Pos2::ZERO, vec2(100.0, 100.0));
                ctx.area(layer, rect, true, |_| {});
            });
        };
        let wheel = WindowEvent::MouseWheel {
            device_id: DeviceId::dummy(),
            delta: MouseScrollDelta::LineDelta(0.0, 1.0),
            phase: TouchPhase::Moved,
        };
        for editor in [false, true] {
            let mut b = bridge(1.0);
            frame(&mut b, editor);
            for (x, on_window) in [(50.0, true), (400.0, false)] {
                b.event(&moved(x, 50.0));
                frame(&mut b, editor);
                frame(&mut b, editor);
                let down = button(MouseButton::Left, ElementState::Pressed);
                let up = button(MouseButton::Left, ElementState::Released);
                let say = format!("editor {editor}, at {x}");
                assert_eq!(b.event(&wheel), on_window || editor, "{say}");
                assert_eq!(b.event(&down), on_window || editor, "{say}");
                frame(&mut b, editor);
                // A move with a button held is the one's who has the button.
                assert_eq!(b.event(&moved(x + 1.0, 50.0)), on_window, "{say}");
                // And what it is moved over stays out of it.
                b.event(&moved(50.0, 50.0));
                frame(&mut b, editor);
                assert_eq!(b.event(&wheel), on_window, "{say}, held");
                b.event(&up);
                frame(&mut b, editor);
            }
        }
    }
}
