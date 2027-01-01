//! What the mouse and the keyboard did since the last frame.
use super::{vec2, Key, Pos2, Rect, Vec2};

/// Further than this from where it went down, a press is no click.
const CLICK_REACH: f32 = 6.0;
/// Held longer than this, a press is no click.
const CLICK_TIME: f64 = 0.8;
const DOUBLE_CLICK_TIME: f64 = 0.3;
/// Points of a step of a mouse wheel.
pub(crate) const LINE: f32 = 40.0;
/// How much a point of the wheel with Ctrl zooms.
const ZOOM: f32 = 1.0 / 200.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Modifiers {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    /// The key of the system's shortcuts: Ctrl.
    pub command: bool,
}

impl Modifiers {
    pub(crate) const NONE: Self = Self {
        alt: false,
        ctrl: false,
        shift: false,
        command: false,
    };
    pub(crate) const ALT: Self = Self {
        alt: true,
        ..Self::NONE
    };
    pub(crate) const CTRL: Self = Self {
        ctrl: true,
        ..Self::NONE
    };
    pub(crate) const SHIFT: Self = Self {
        shift: true,
        ..Self::NONE
    };
    pub(crate) const COMMAND: Self = Self {
        command: true,
        ..Self::NONE
    };

    pub(crate) fn is_none(self) -> bool {
        self == Self::NONE
    }

    pub(crate) fn any(self) -> bool {
        !self.is_none()
    }

    /// `wanted` is held; Alt and Shift may be held besides, Ctrl may not.
    fn matches_logically(self, wanted: Self) -> bool {
        let system = if wanted.ctrl || wanted.command {
            (self.ctrl || !wanted.ctrl) && (self.command || !wanted.command)
        } else {
            !self.ctrl && !self.command
        };
        (self.alt || !wanted.alt) && (self.shift || !wanted.shift) && system
    }
}

impl std::ops::BitOr for Modifiers {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self {
            alt: self.alt | other.alt,
            ctrl: self.ctrl | other.ctrl,
            shift: self.shift | other.shift,
            command: self.command | other.command,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerButton {
    Primary,
    Secondary,
    Middle,
    Extra1,
    Extra2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MouseWheelUnit {
    Point,
    Line,
    Page,
}

/// What an input method says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ImeEvent {
    Enabled,
    /// It is composing this.
    Preedit(String),
    Commit(String),
    Disabled,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Event {
    Copy,
    Cut,
    Paste(String),
    Text(String),
    Key {
        key: Key,
        pressed: bool,
        /// It was down already; the input state says so, not who gives the event.
        repeat: bool,
        modifiers: Modifiers,
    },
    PointerMoved(Pos2),
    PointerButton {
        pos: Pos2,
        button: PointerButton,
        pressed: bool,
        modifiers: Modifiers,
    },
    /// It left the window.
    PointerGone,
    MouseWheel {
        unit: MouseWheelUnit,
        delta: Vec2,
        modifiers: Modifiers,
    },
    Ime(ImeEvent),
    WindowFocused(bool),
}

/// Which keys a focused part keeps; the others move the focus, or end it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EventFilter {
    pub tab: bool,
    pub horizontal_arrows: bool,
    pub vertical_arrows: bool,
    pub escape: bool,
}

impl EventFilter {
    pub(super) fn keeps(self, key: Key) -> bool {
        match key {
            Key::Tab => self.tab,
            Key::ArrowUp | Key::ArrowDown => self.vertical_arrows,
            Key::ArrowLeft | Key::ArrowRight => self.horizontal_arrows,
            Key::Escape => self.escape,
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CursorIcon {
    #[default]
    Default,
    PointingHand,
    Text,
    Crosshair,
    Move,
    Grab,
    Grabbing,
    NotAllowed,
    ResizeHorizontal,
    ResizeVertical,
    ResizeNwSe,
    ResizeNeSw,
}

/// What the window gives for a frame.
#[derive(Clone, Debug)]
pub(crate) struct RawInput {
    /// As before if not given.
    pub screen_rect: Option<Rect>,
    pub pixels_per_point: f32,
    /// Seconds; without it a frame's time goes by.
    pub time: Option<f64>,
    /// How long a frame lasts when one follows the other.
    pub predicted_dt: f32,
    pub modifiers: Modifiers,
    pub events: Vec<Event>,
    /// The window has the keyboard.
    pub focused: bool,
}

impl Default for RawInput {
    fn default() -> Self {
        Self {
            screen_rect: None,
            pixels_per_point: 1.0,
            time: None,
            predicted_dt: 1.0 / 60.0,
            modifiers: Modifiers::NONE,
            events: vec![],
            focused: true,
        }
    }
}

/// What happened to the buttons, in order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Press {
    Down(PointerButton),
    /// With how many clicks this makes, if it is one.
    Up(PointerButton, Option<u32>),
}

#[derive(Clone, Debug)]
pub(crate) struct PointerState {
    time: f64,
    latest_pos: Option<Pos2>,
    interact_pos: Option<Pos2>,
    delta: Vec2,
    down: [bool; 5],
    press_origin: Option<Pos2>,
    press_time: Option<f64>,
    /// Since the last press.
    strayed: bool,
    /// Of the last two clicks.
    clicks: [f64; 2],
    pub(super) presses: Vec<Press>,
}

impl Default for PointerState {
    fn default() -> Self {
        Self {
            time: f64::NEG_INFINITY,
            latest_pos: None,
            interact_pos: None,
            delta: Vec2::ZERO,
            down: [false; 5],
            press_origin: None,
            press_time: None,
            strayed: false,
            clicks: [f64::NEG_INFINITY; 2],
            presses: vec![],
        }
    }
}

impl PointerState {
    fn begin(&mut self, time: f64, events: &[Event]) {
        self.time = time;
        self.presses.clear();
        let before = self.latest_pos;
        self.interact_pos = before;
        for event in events {
            match *event {
                Event::PointerMoved(at) => {
                    (self.latest_pos, self.interact_pos) = (Some(at), Some(at));
                    let far = |from: Pos2| from.distance(at) > CLICK_REACH;
                    self.strayed |= self.press_origin.is_some_and(far);
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    (self.latest_pos, self.interact_pos) = (Some(pos), Some(pos));
                    if pressed {
                        (self.press_origin, self.press_time) = (Some(pos), Some(time));
                        self.strayed = false;
                        self.presses.push(Press::Down(button));
                    } else {
                        let click = self.could_any_button_be_click().then(|| self.click());
                        self.presses.push(Press::Up(button, click));
                        (self.press_origin, self.press_time) = (None, None);
                    }
                    self.down[button as usize] = pressed;
                }
                Event::PointerGone => self.latest_pos = None,
                _ => {}
            }
        }
        self.delta = match (before, self.latest_pos) {
            (Some(from), Some(to)) => to - from,
            _ => Vec2::ZERO,
        };
    }

    /// Counts a click now.
    fn click(&mut self) -> u32 {
        let [last, before] = self.clicks.map(|at| self.time - at);
        self.clicks = [self.time, self.clicks[0]];
        if before < 2.0 * DOUBLE_CLICK_TIME {
            3
        } else if last < DOUBLE_CLICK_TIME {
            2
        } else {
            1
        }
    }

    /// Where it is, unless it left the window.
    pub(crate) fn latest_pos(&self) -> Option<Pos2> {
        self.latest_pos
    }

    pub(crate) fn hover_pos(&self) -> Option<Pos2> {
        self.latest_pos
    }

    /// The same, also in the frame in which it left.
    pub(crate) fn interact_pos(&self) -> Option<Pos2> {
        self.interact_pos
    }

    /// Since the last frame.
    pub(crate) fn delta(&self) -> Vec2 {
        self.delta
    }

    /// Where the button went down that is held.
    pub(crate) fn press_origin(&self) -> Option<Pos2> {
        self.press_origin
    }

    pub(crate) fn any_pressed(&self) -> bool {
        self.presses.iter().any(|p| matches!(p, Press::Down(_)))
    }

    pub(crate) fn any_released(&self) -> bool {
        self.presses.iter().any(|p| matches!(p, Press::Up(..)))
    }

    pub(super) fn any_click(&self) -> bool {
        (self.presses.iter()).any(|p| matches!(p, Press::Up(_, Some(_))))
    }

    pub(crate) fn any_down(&self) -> bool {
        self.down.contains(&true)
    }

    pub(crate) fn button_pressed(&self, button: PointerButton) -> bool {
        self.presses.contains(&Press::Down(button))
    }

    pub(crate) fn button_released(&self, button: PointerButton) -> bool {
        let up = |p: &Press| matches!(p, Press::Up(b, _) if *b == button);
        self.presses.iter().any(up)
    }

    pub(crate) fn button_clicked(&self, button: PointerButton) -> bool {
        let click = |p: &Press| matches!(p, Press::Up(b, Some(_)) if *b == button);
        self.presses.iter().any(click)
    }

    pub(crate) fn button_double_clicked(&self, button: PointerButton) -> bool {
        self.presses.contains(&Press::Up(button, Some(2)))
    }

    pub(crate) fn button_down(&self, button: PointerButton) -> bool {
        self.down[button as usize]
    }

    pub(crate) fn primary_pressed(&self) -> bool {
        self.button_pressed(PointerButton::Primary)
    }

    pub(crate) fn primary_released(&self) -> bool {
        self.button_released(PointerButton::Primary)
    }

    pub(crate) fn primary_down(&self) -> bool {
        self.button_down(PointerButton::Primary)
    }

    pub(crate) fn secondary_down(&self) -> bool {
        self.button_down(PointerButton::Secondary)
    }

    pub(crate) fn middle_down(&self) -> bool {
        self.button_down(PointerButton::Middle)
    }

    /// A button is held, or was let go just now, near where it went down and not for long.
    pub(super) fn could_any_button_be_click(&self) -> bool {
        let long = |from: f64| self.time - from > CLICK_TIME;
        (self.any_down() || self.any_released())
            && !self.strayed
            && !self.press_time.is_some_and(long)
    }

    /// A button is held, and that is no click any more.
    pub(super) fn is_decidedly_dragging(&self) -> bool {
        (self.any_down() || self.any_released())
            && !self.any_pressed()
            && !self.could_any_button_be_click()
            && !self.any_click()
    }
}

/// The input of a frame.
#[derive(Clone, Debug)]
pub(crate) struct InputState {
    pub pointer: PointerState,
    /// What the wheel did in this frame.
    pub raw_scroll_delta: Vec2,
    /// The same spread over some frames.
    pub smooth_scroll_delta: Vec2,
    /// What is still to come of it, and of the zoom.
    unscrolled: Vec2,
    unzoomed: f32,
    zoom: f32,
    pub(super) screen_rect: Rect,
    pub(super) pixels_per_point: f32,
    pub time: f64,
    /// Since the last frame, or what a frame lasts if none was asked for.
    pub stable_dt: f32,
    pub(super) predicted_dt: f32,
    pub modifiers: Modifiers,
    keys_down: Vec<Key>,
    pub events: Vec<Event>,
    /// The window has the keyboard.
    pub focused: bool,
}

impl Default for InputState {
    fn default() -> Self {
        Self {
            pointer: PointerState::default(),
            raw_scroll_delta: Vec2::ZERO,
            smooth_scroll_delta: Vec2::ZERO,
            unscrolled: Vec2::ZERO,
            unzoomed: 0.0,
            zoom: 1.0,
            screen_rect: Rect::from_min_size(Pos2::ZERO, vec2(10_000.0, 10_000.0)),
            pixels_per_point: 1.0,
            time: 0.0,
            stable_dt: 1.0 / 60.0,
            predicted_dt: 1.0 / 60.0,
            modifiers: Modifiers::NONE,
            keys_down: vec![],
            events: vec![],
            focused: false,
        }
    }
}

/// The part of `rest` for this frame; the last point goes at once.
fn part(rest: &mut f32, share: f32) -> f32 {
    let now = if rest.abs() < 1.0 {
        *rest
    } else {
        share * *rest
    };
    *rest -= now;
    now
}

impl InputState {
    /// `follows`: the last frame asked for this one.
    pub(super) fn begin(&mut self, mut new: RawInput, follows: bool) {
        let time = new.time.unwrap_or(self.time + f64::from(new.predicted_dt));
        self.stable_dt = if follows {
            (time - self.time) as f32
        } else {
            new.predicted_dt
        };
        self.time = time;
        self.predicted_dt = new.predicted_dt;
        self.screen_rect = new.screen_rect.unwrap_or(self.screen_rect);
        self.pixels_per_point = new.pixels_per_point;
        (self.modifiers, self.focused) = (new.modifiers, new.focused);
        self.pointer.begin(time, &new.events);
        self.raw_scroll_delta = Vec2::ZERO;
        self.smooth_scroll_delta = Vec2::ZERO;
        let mut zoom = 0.0;
        for event in &mut new.events {
            match event {
                Event::Key {
                    key,
                    pressed,
                    repeat,
                    ..
                } => {
                    let down = self.keys_down.iter().position(|k| k == key);
                    match (*pressed, down) {
                        (true, down) => {
                            *repeat = down.is_some();
                            if down.is_none() {
                                self.keys_down.push(*key);
                            }
                        }
                        (false, Some(at)) => drop(self.keys_down.swap_remove(at)),
                        (false, None) => {}
                    }
                }
                Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                } => {
                    let mut by = match unit {
                        MouseWheelUnit::Point => *delta,
                        MouseWheelUnit::Line => *delta * LINE,
                        MouseWheelUnit::Page => *delta * self.screen_rect.height(),
                    };
                    if modifiers.shift {
                        by = vec2(by.x + by.y, 0.0);
                    }
                    self.raw_scroll_delta += by;
                    // A touchpad is smooth already.
                    let smooth = *unit == MouseWheelUnit::Point && by.length() < 8.0;
                    match (modifiers.ctrl || modifiers.command, smooth) {
                        (true, true) => zoom += by.y,
                        (true, false) => self.unzoomed += by.y,
                        (false, true) => self.smooth_scroll_delta += by,
                        (false, false) => self.unscrolled += by,
                    }
                }
                _ => {}
            }
        }
        // 90 % of the way in a tenth of a second.
        let share = 1.0 - (1.0_f32 - 0.9).powf(self.stable_dt.min(0.1) / 0.1);
        for axis in 0..2 {
            self.smooth_scroll_delta[axis] += part(&mut self.unscrolled[axis], share);
        }
        zoom += part(&mut self.unzoomed, share);
        self.zoom = (ZOOM * zoom).exp();
        self.events = new.events;
    }

    /// Something happened, or the wheel is not done: another frame is to follow.
    pub(super) fn goes_on(&self) -> bool {
        let rest = self.unscrolled.abs();
        !self.events.is_empty() || rest.x.max(rest.y) > 0.2 || self.unzoomed.abs() > 0.2
    }

    /// How much Ctrl and the wheel zoom in this frame; 1 is not at all.
    pub(crate) fn zoom_delta(&self) -> f32 {
        self.zoom
    }

    pub(crate) fn num_presses(&self, key: Key) -> usize {
        let press = |e: &&Event| matches!(e, Event::Key { key: k, pressed: true, .. } if *k == key);
        self.events.iter().filter(press).count()
    }

    pub(crate) fn key_pressed(&self, key: Key) -> bool {
        self.num_presses(key) > 0
    }

    pub(crate) fn key_down(&self, key: Key) -> bool {
        self.keys_down.contains(&key)
    }

    /// Takes the presses of `key` out, so that nobody else sees them.
    pub(crate) fn consume_key(&mut self, modifiers: Modifiers, key: Key) -> bool {
        let before = self.events.len();
        self.events.retain(|e| {
            !matches!(e, Event::Key { key: k, pressed: true, modifiers: held, .. }
                if *k == key && held.matches_logically(modifiers))
        });
        self.events.len() < before
    }
}
