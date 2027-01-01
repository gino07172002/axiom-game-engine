//! Input Map tab: `input.bindings` as a table of button and axis actions. Clicking a key cell
//! starts "press a key": the next key press (or Mouse Left) becomes the binding in one
//! revision (`ACL: input button ACTION KEY` / `input axis ACTION POSITIVE NEGATIVE`); each row
//! also has gamepad dropdowns (`input pad ..`) and the header the stick deadzone. Keys
//! bound to more than one action are flagged (the runtime allows it; every action sees the
//! key). Esc cancels a capture; the editor's shortcuts stand down while one is running.
use super::bars::hex;
use super::canvas;
use super::icons::Icon;
use super::panel::{Panel, PanelMenu, Spec};
use super::parts::{self, control, Control, FIELD};
use super::rows::{Cell, Click, Row, Text, GAP, TOOL};
use super::{theme, Action, Dock, Editor};
use crate::ui_shell;
use crate::ui_shell::{Key, Ui};
use axiom_core::ops::{self, InputEdit};
use axiom_core::InputBindings;
use axiom_ui::PointerButton;
use serde_json::{json, Value};

/// Which key of an action a capture writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Slot {
    Button,
    Positive,
    Negative,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Capture {
    pub action: String,
    pub slot: Slot,
    /// A new axis: the positive key captured first, the negative one next (one revision).
    pub positive: Option<String>,
    /// The action does not exist yet (Add Button / Add Axis).
    pub new: bool,
    /// Modifiers held last frame (a modifier-only press arrives as a modifier change).
    pub modifiers: ui_shell::Modifiers,
    /// Pass number of the frame the tab last drew (a hidden tab does not capture).
    pub drawn: u64,
    /// Started by a command since the tab last drew: this frame's keys predate it.
    pub fresh: bool,
}

#[derive(Default)]
pub(crate) struct InputUi {
    pub capture: Option<Capture>,
    /// Name typed for Add Button / Add Axis.
    pub new_action: String,
    /// The action and side whose gamepad menu is open.
    pad: Option<(String, Slot)>,
    cache: Option<Model>,
    /// Times the table model was rebuilt (tests: not per frame).
    pub builds: usize,
}

struct Model {
    key: (i64, u64),
    bindings: Option<InputBindings>,
    conflicts: Vec<(String, Vec<String>)>,
    /// The conflicts in a line.
    clash: String,
    lines: Vec<Line>,
}

/// A row of the table.
enum Line {
    Heading([&'static str; 5]),
    Action { name: String, axis: bool },
}

const HEIGHT: f32 = 24.0;
/// The action's name, at most and at least.
const NAME: [f32; 2] = [150.0, 60.0];
/// The key and gamepad cells, at most and at least.
const CELL: [f32; 2] = [118.0, 40.0];
const PAD_MENU: &str = "input_pad";

const CREATE: Control = control!("create");
const ADD_BUTTON: Control = control!("add_button");
const ADD_AXIS: Control = control!("add_axis");
const MOUSE: Control = control!("mouse_left");
const CANCEL: Control = control!("cancel");

fn spec(_scale: f32) -> Spec {
    let (text, muted) = (hex(theme::TEXT), hex(theme::MUTED));
    let mut bar = String::new();
    for line in [
        format!("Text \"input.bindings\" h=24 font=12.5 weight=600 color={text}\n"),
        format!("Text @counts h=24 font=11.5 color={muted}\n"),
        "Text #conflicts @conflicts h=24 font=11.5 color=@conflicts_ink\n".into(),
        format!("Input #new_action placeholder=\"new action…\" w=130 {FIELD} disabled=@busy <-> name\n"),
        ADD_BUTTON.button("\"+ Button\"", "tooltip=\"Then press the key to bind\""),
        ADD_AXIS.button(
            "\"+ Axis\"",
            "tooltip=\"Press the positive key, then the negative key\"",
        ),
        format!("Box w=1 h=18 bg={}\n", hex(theme::BORDER)),
        format!("Text \"Gamepad (XInput) deadzone\" h=24 font=12.5 color={muted}\n"),
        format!("NumberInput #deadzone w=64 {FIELD} min=0 max=0.9 speed=0.005 precision=2 disabled=@busy <-> deadzone -> deadzone\n"),
    ] {
        bar += "      ";
        bar += &line;
    }
    let document = format!(
        r#"use Studio

Window #root "":
  Column fill gap=6:
    Text "This world has no input map." visible=@none h=20 font=12.5 color={muted}
    Row visible=@none:
      {create}    WrapRow #bar gap=6 align=center visible=@some:
{bar}    Text @clash visible=@has_clash wrap=true font=11.5 color={warning}
    WrapRow #capture gap=8 align=center visible=@capturing:
      Text @prompt h=24 font=12.5 color={accent}
      {mouse}      {cancel}    Rows #rows fill visible=@some
"#,
        create = CREATE.button("\"Create Input Map\"", ""),
        mouse = MOUSE.button("\"Mouse Left\"", ""),
        cancel = CANCEL.button("\"Cancel (Esc)\"", ""),
        warning = hex(theme::WARNING),
        accent = hex(theme::ACCENT),
    );
    Spec {
        document,
        widgets: vec![],
    }
}

/// How wide the parts of a row are: the name, two keys, two gamepad inputs, the bin.
#[derive(Clone, Copy)]
struct Columns {
    name: f32,
    cell: f32,
}

#[derive(PartialEq)]
enum Part {
    Name,
    Cell(usize),
    Remove,
}

impl Columns {
    fn of(width: f32) -> Self {
        // The edges, the gaps, the bin and the scroll bar.
        let room = width - 24.0 - GAP * 5.0 - TOOL;
        let name = (room - CELL[0] * 4.0).clamp(NAME[1], NAME[0]);
        let cell = ((room - name) / 4.0).clamp(CELL[1], CELL[0]);
        Self { name, cell }
    }

    /// Where the cell `at` begins; the bin is after the last one.
    fn x(&self, at: usize) -> f32 {
        6.0 + self.name + GAP + at as f32 * (self.cell + GAP)
    }

    fn part(&self, x: f32) -> Part {
        let at = (x - self.x(0) + GAP * 0.5) / (self.cell + GAP);
        if at < 0.0 {
            Part::Name
        } else if at < 4.0 {
            Part::Cell(at as usize)
        } else if x < self.x(4) + TOOL + GAP * 0.5 {
            Part::Remove
        } else {
            Part::Name
        }
    }
}

/// What the cell `at` of a row is: a key, or a gamepad input (`true`), of which side.
fn slot_of(axis: bool, at: usize) -> Option<(Slot, bool)> {
    match (axis, at) {
        (false, 0 | 2) => Some((Slot::Button, at == 2)),
        (true, 0 | 2) => Some((Slot::Positive, at == 2)),
        (true, 1 | 3) => Some((Slot::Negative, at == 3)),
        _ => None,
    }
}

/// The key or the gamepad input an action has there.
fn bound<'a>(b: &'a InputBindings, action: &str, slot: Slot, pad: bool) -> Option<&'a str> {
    let (buttons, axes) = if pad {
        (&b.gamepad.buttons, &b.gamepad.axes)
    } else {
        (&b.buttons, &b.axes)
    };
    match slot {
        Slot::Button => buttons.get(action),
        Slot::Positive => axes.get(action).map(|a| &a.positive),
        Slot::Negative => axes.get(action).map(|a| &a.negative),
    }
    .map(String::as_str)
}

fn id_of(action: &str, axis: bool) -> u64 {
    canvas::Key::default().add((action, axis)).finish()
}

impl Model {
    fn build(key: (i64, u64), bindings: Option<InputBindings>) -> Self {
        let conflicts = bindings
            .as_ref()
            .map(ops::input_conflicts)
            .unwrap_or_default();
        let clash: Vec<String> = conflicts
            .iter()
            .map(|(key, users)| format!("{} → {}", short(key), users.join(", ")))
            .collect();
        let mut lines = vec![];
        if let Some(b) = &bindings {
            let action = |axis| {
                move |name: &String| Line::Action {
                    name: name.clone(),
                    axis,
                }
            };
            lines.push(Line::Heading(["BUTTONS", "key", "", "gamepad", ""]));
            lines.extend(b.buttons.keys().map(action(false)));
            lines.push(Line::Heading(["AXES", "+", "−", "gamepad +", "gamepad −"]));
            lines.extend(b.axes.keys().map(action(true)));
        }
        Self {
            key,
            bindings,
            conflicts,
            clash: clash.join(" · "),
            lines,
        }
    }

    fn write(&self, row: &mut Row, at: usize, c: &Columns, capture: Option<&Capture>, free: bool) {
        let label = |text: &str, color, size, width| {
            Cell::Text(Text {
                text: text.to_owned(),
                color,
                size,
                mono: false,
                width,
                cut: false,
            })
        };
        let (name, axis) = match (&self.lines[at], &self.bindings) {
            (Line::Action { name, axis }, Some(_)) => (name, *axis),
            (Line::Heading(texts), _) => {
                for (i, text) in texts.iter().enumerate() {
                    let width = if i == 0 { c.name } else { c.cell };
                    row.add(label(text, theme::MUTED, 11.0, width));
                }
                return;
            }
            _ => return,
        };
        let bindings = self.bindings.as_ref().expect("matched above");
        row.id(id_of(name, axis)).tip(name);
        row.add(label(name, theme::TEXT, 12.0, c.name));
        for at in 0..4 {
            let Some((slot, pad)) = slot_of(axis, at) else {
                row.add(label("", theme::MUTED, 12.0, c.cell));
                continue;
            };
            let now = bound(bindings, name, slot, pad);
            let waits = |c: &&Capture| !pad && !c.new && c.action == *name && c.slot == slot;
            let usual = if free { theme::TEXT } else { theme::MUTED };
            let clash = |key: &str| !pad && self.conflicts.iter().any(|(k, _)| k == key);
            let (text, ink, back) = match now {
                _ if capture.filter(waits).is_some() => {
                    ("press a key…".into(), theme::ACCENT, theme::ACCENT_SOFT)
                }
                Some(key) if clash(key) => {
                    let back = theme::WARNING.gamma_multiply(0.14);
                    (short(key).to_owned(), theme::WARNING, back)
                }
                Some(key) => (short(key).to_owned(), usual, theme::FIELD),
                None => ("—".into(), theme::MUTED, theme::FIELD),
            };
            row.add(Cell::Field {
                text,
                ink,
                back,
                width: c.cell,
            });
            row.tip(["\nkey ", "\ngamepad "][usize::from(pad)]);
            row.tip(match slot {
                Slot::Button => "",
                Slot::Positive => "+ ",
                Slot::Negative => "− ",
            });
            row.tip(now.unwrap_or("—"));
        }
        if free {
            row.add(Cell::Tool(Icon::Delete, None));
            row.tip(
                "\nClick a key, then press the new one (Esc cancels). The bin removes the action",
            );
        }
    }
}

impl InputUi {
    pub fn capturing(&self, ctx: &ui_shell::Context) -> bool {
        self.capture
            .as_ref()
            .is_some_and(|c| c.drawn + 2 >= ctx.cumulative_pass_nr())
    }
    pub fn observation(&self) -> Value {
        json!({
            "capturing": self.capture.as_ref().map(|c| json!({"action":c.action,"slot":format!("{:?}", c.slot).to_lowercase(),"new":c.new})),
            "conflicts": self.cache.as_ref().map_or(0, |m| m.conflicts.len()),
        })
    }
}

/// The runtime's key name (winit `KeyCode` Debug form, see `app.rs`) of a key of the shell.
pub(crate) fn key_name(key: Key) -> Option<String> {
    let debug = format!("{key:?}");
    Some(match key {
        Key::A
        | Key::B
        | Key::C
        | Key::D
        | Key::E
        | Key::F
        | Key::G
        | Key::H
        | Key::I
        | Key::J
        | Key::K
        | Key::L
        | Key::M
        | Key::N
        | Key::O
        | Key::P
        | Key::Q
        | Key::R
        | Key::S
        | Key::T
        | Key::U
        | Key::V
        | Key::W
        | Key::X
        | Key::Y
        | Key::Z => format!("Key{debug}"),
        Key::Num0
        | Key::Num1
        | Key::Num2
        | Key::Num3
        | Key::Num4
        | Key::Num5
        | Key::Num6
        | Key::Num7
        | Key::Num8
        | Key::Num9 => format!("Digit{}", &debug[3..]),
        Key::OpenBracket => "BracketLeft".into(),
        Key::CloseBracket => "BracketRight".into(),
        Key::Backtick => "Backquote".into(),
        Key::Equals => "Equal".into(),
        Key::ArrowDown
        | Key::ArrowLeft
        | Key::ArrowRight
        | Key::ArrowUp
        | Key::Tab
        | Key::Backspace
        | Key::Enter
        | Key::Space
        | Key::Insert
        | Key::Delete
        | Key::Home
        | Key::End
        | Key::PageUp
        | Key::PageDown
        | Key::Comma
        | Key::Backslash
        | Key::Slash
        | Key::Minus
        | Key::Period
        | Key::Semicolon
        | Key::Quote => debug,
        // F1..F35 are named alike in the shell and winit.
        _ if debug.len() <= 3 && debug.starts_with('F') => debug,
        // Logical-only keys (Colon, Plus, Copy ..) have no physical key code.
        _ => return None,
    })
}

/// Key label for the table (`KeyW` → `W`, `Digit1` → `1`).
fn short(key: &str) -> &str {
    key.strip_prefix("Key")
        .or_else(|| key.strip_prefix("Digit"))
        .unwrap_or(key)
}

/// The key captured this frame: Esc → `Err(())` (cancel), else the first physical key press or
/// a newly held modifier.
fn captured(ctx: &ui_shell::Context, before: ui_shell::Modifiers) -> Option<Result<String, ()>> {
    ctx.input(|i| {
        for event in &i.events {
            if let ui_shell::Event::Key {
                key,
                physical_key,
                pressed: true,
                repeat: false,
                ..
            } = event
            {
                if *key == Key::Escape {
                    return Some(Err(()));
                }
                if let Some(name) = key_name(physical_key.unwrap_or(*key)) {
                    return Some(Ok(name));
                }
            }
        }
        let m = i.modifiers;
        for (now, was, name) in [
            (m.shift, before.shift, "ShiftLeft"),
            (m.ctrl, before.ctrl, "ControlLeft"),
            (m.alt, before.alt, "AltLeft"),
        ] {
            if now && !was {
                return Some(Ok(name.to_owned()));
            }
        }
        None
    })
}

/// The natural other half of an axis made from `input` (stick and d-pad directions, paired
/// buttons, triggers and shoulders).
fn opposite(input: &str) -> &'static str {
    const PAIRS: [(&str, &str); 12] = [
        ("PadA", "PadB"),
        ("PadX", "PadY"),
        ("PadLB", "PadRB"),
        ("PadBack", "PadStart"),
        ("PadLS", "PadRS"),
        ("PadDpadUp", "PadDpadDown"),
        ("PadDpadRight", "PadDpadLeft"),
        ("PadRT", "PadLT"),
        ("PadLStickUp", "PadLStickDown"),
        ("PadLStickRight", "PadLStickLeft"),
        ("PadRStickUp", "PadRStickDown"),
        ("PadRStickRight", "PadRStickLeft"),
    ];
    PAIRS
        .iter()
        .find_map(|&(a, b)| {
            if a == input {
                Some(b)
            } else if b == input {
                Some(a)
            } else {
                None
            }
        })
        .unwrap_or("PadLStickDown")
}

enum Intent {
    Bind(InputEdit),
    Cancel,
}

impl Editor {
    /// One `input.bindings` edit (`ACL: input button|axis|remove ..`).
    pub(super) fn input_edit(&mut self, edit: &InputEdit) -> Option<Action> {
        let result = ops::edit_input(&self.world, edit);
        self.tuning_write(result)
    }

    /// Input Map ▸ Pad cell (`ACL: input pad ACTION ..`): the gamepad input of `action`'s
    /// `slot`; `None` removes the action's gamepad binding. Picking one side of an axis that
    /// has no gamepad binding yet fills the other side with the opposite input.
    pub(super) fn input_pad_pick(
        &mut self,
        action: &str,
        slot: Slot,
        pick: Option<String>,
    ) -> Option<Action> {
        let bound = self
            .bindings()
            .and_then(|b| b.gamepad.axes.get(action).cloned());
        let action = action.to_owned();
        let edit = match (slot, pick) {
            (_, None) => InputEdit::PadRemove { action },
            (Slot::Button, Some(input)) => InputEdit::PadButton { action, input },
            (Slot::Positive, Some(input)) => InputEdit::PadAxis {
                negative: bound.map_or_else(|| opposite(&input).to_owned(), |a| a.negative),
                positive: input,
                action,
            },
            (Slot::Negative, Some(input)) => InputEdit::PadAxis {
                positive: bound.map_or_else(|| opposite(&input).to_owned(), |a| a.positive),
                negative: input,
                action,
            },
        };
        self.input_edit(&edit)
    }

    /// Input Map ▸ Deadzone (`ACL: input deadzone V`).
    pub(super) fn input_deadzone(&mut self, value: f32) -> Option<Action> {
        self.input_edit(&InputEdit::Deadzone { value })
    }

    /// `input.capture ACTION[+|-]`: starts "press a key" for an existing action's key.
    pub(super) fn input_capture_command(&mut self, arg: Option<&str>) -> anyhow::Result<()> {
        self.show_dock(Dock::InputMap);
        let Some(arg) = arg else {
            return Ok(());
        };
        let b = self.bindings();
        // A button may itself end in + or - (valid_id allows it): an exact button name wins.
        let button = b.as_ref().is_some_and(|b| b.buttons.contains_key(arg));
        let (action, slot) = match (button, arg.strip_suffix('+'), arg.strip_suffix('-')) {
            (true, ..) => (arg, Slot::Button),
            (false, Some(a), _) => (a, Slot::Positive),
            (false, None, Some(a)) => (a, Slot::Negative),
            (false, None, None) => (arg, Slot::Button),
        };
        let ok = b.as_ref().is_some_and(|b| match slot {
            Slot::Button => b.buttons.contains_key(action),
            _ => b.axes.contains_key(action),
        });
        anyhow::ensure!(
            ok,
            "input.bindings has no {} {action} (axes take ACTION+ / ACTION-)",
            if slot == Slot::Button {
                "button"
            } else {
                "axis"
            }
        );
        self.tuning.input.capture = Some(Capture {
            action: action.to_owned(),
            slot,
            positive: None,
            new: false,
            modifiers: Default::default(),
            drawn: 0,
            fresh: true,
        });
        Ok(())
    }

    fn bindings(&self) -> Option<InputBindings> {
        self.world
            .resources
            .get(ops::INPUT_BINDINGS)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    /// The Input Map tab body.
    pub(super) fn input_map_tab(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.show_panel(ui, "input_map", spec, |e, ui, panel| {
            e.input_map_frame(ui, panel, actions)
        });
    }

    fn input_map_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        actions: &mut Vec<Action>,
    ) -> anyhow::Result<()> {
        panel.begin(ui)?;
        let editable = !self.previewing;
        if !editable {
            // Play pins a revision and owns the keys: no capture survives into it.
            self.tuning.input.capture = None;
        }
        self.input_refresh();
        let picked = self.take_pick(PAD_MENU);
        if let Some((action, slot)) = picked.as_ref().and(self.tuning.input.pad.take()) {
            let pick = picked.filter(|name| !name.is_empty());
            let now = self.input_bound(&action, slot, true);
            if editable && now != pick {
                actions.extend(self.input_pad_pick(&action, slot, pick));
            }
        }
        // The key first: a click that starts a capture is not answered by a key of its frame.
        let mut intent = self.input_capture_keys(ui);
        if let Some(typed) = parts::typed(panel, ["name", "name_shown"]) {
            typed.clone_into(&mut self.tuning.input.new_action);
        }
        self.input_clicks(ui, panel, editable, actions);
        for action in panel.take() {
            match action.name.as_str() {
                "create" if editable => match self.run_command("asset.new_input_map") {
                    Ok(more) => actions.extend(more),
                    Err(e) => self.set_error(format!("{e:#}")),
                },
                "add_button" | "add_axis" if editable && self.new_action_blocked().is_none() => {
                    let name = self.tuning.input.new_action.trim().to_owned();
                    let slot = if action.name == "add_axis" {
                        Slot::Positive
                    } else {
                        Slot::Button
                    };
                    self.start_capture(ui, name, slot, true);
                }
                "mouse_left" => {
                    let key = ops::MOUSE_LEFT.to_owned();
                    intent = intent.or_else(|| self.input_captured(key));
                }
                "cancel" => intent = Some(Intent::Cancel),
                "deadzone" if editable && self.tuning.input.capture.is_none() => {
                    let value = action.args.first().and_then(|v| v.parse::<f32>().ok());
                    let now = self.bindings().map(|b| b.gamepad.deadzone);
                    if let (Some(value), Some(now)) = (value, now) {
                        if (value - now).abs() > 1e-6 {
                            actions.extend(self.input_deadzone(value));
                        }
                    }
                }
                _ => {}
            }
        }
        match intent {
            Some(Intent::Bind(edit)) => {
                let capture = self.tuning.input.capture.take();
                if capture.is_some_and(|c| c.new) {
                    self.tuning.input.new_action.clear();
                }
                actions.extend(self.input_edit(&edit));
            }
            Some(Intent::Cancel) => self.tuning.input.capture = None,
            None => {}
        }
        let blocked = self.new_action_blocked();
        let st = &self.tuning.input;
        let m = st.cache.as_ref().expect("refreshed above");
        let result = panel.end(ui, Some("rows"), |panel| {
            st.write(m, panel, editable, blocked);
        });
        #[cfg(test)]
        st.mark(m, panel, &mut self.rects);
        result
    }

    /// Brings the table up to the world.
    fn input_refresh(&mut self) {
        let key = (self.rev, self.world_version);
        let stale = |m: &Model| m.key != key;
        if self.tuning.input.cache.as_ref().is_none_or(stale) {
            self.tuning.input.cache = Some(Model::build(key, self.bindings()));
            self.tuning.input.builds += 1;
        }
    }

    /// What the action `action` has there now.
    fn input_bound(&self, action: &str, slot: Slot, pad: bool) -> Option<String> {
        let model = self.tuning.input.cache.as_ref()?;
        bound(model.bindings.as_ref()?, action, slot, pad).map(str::to_owned)
    }

    /// Why no action of the name typed can be added, if so.
    fn new_action_blocked(&self) -> Option<&'static str> {
        let st = &self.tuning.input;
        let b = st.cache.as_ref()?.bindings.as_ref()?;
        let name = st.new_action.trim();
        if self.previewing {
            Some("Stop Play first")
        } else if st.capture.is_some() {
            Some("Press the key first (Esc cancels)")
        } else if name.is_empty() {
            Some("Type its name first")
        } else if b.buttons.contains_key(name) || b.axes.contains_key(name) {
            Some("There is an action of that name")
        } else if axiom_core::valid_id(name).is_err() {
            Some("That is not a valid name")
        } else {
            None
        }
    }

    fn start_capture(&mut self, ui: &Ui, action: String, slot: Slot, new: bool) {
        self.tuning.input.capture = Some(Capture {
            action,
            slot,
            positive: None,
            new,
            modifiers: ui.input(|i| i.modifiers),
            drawn: ui.ctx().cumulative_pass_nr(),
            fresh: false,
        });
    }

    /// The key a running capture got this frame.
    fn input_capture_keys(&mut self, ui: &Ui) -> Option<Intent> {
        let pass = ui.ctx().cumulative_pass_nr();
        let typing = super::panel::typing(ui.ctx());
        let c = self.tuning.input.capture.as_mut()?;
        // Hidden for a while: keys pressed meanwhile went elsewhere; start listening anew.
        let fresh = std::mem::take(&mut c.fresh) || c.drawn + 2 < pass;
        c.drawn = pass;
        let got = if typing {
            Some(Err(()))
        } else if fresh {
            None
        } else {
            captured(ui.ctx(), c.modifiers)
        };
        c.modifiers = ui.input(|i| i.modifiers);
        match got? {
            Ok(key) => self.input_captured(key),
            Err(()) => Some(Intent::Cancel),
        }
    }

    /// `key` is what the running capture waited for.
    fn input_captured(&mut self, key: String) -> Option<Intent> {
        let bindings = self.tuning.input.cache.as_ref()?.bindings.as_ref();
        let c = self.tuning.input.capture.as_mut()?;
        // An existing action removed by another revision mid-capture: nothing to rebind.
        let Some(b) = bindings.filter(|b| c.new || bound(b, &c.action, c.slot, false).is_some())
        else {
            return Some(Intent::Cancel);
        };
        let action = c.action.clone();
        let axis = b.axes.get(&c.action);
        Some(Intent::Bind(match c.slot {
            Slot::Button => InputEdit::Button { action, key },
            Slot::Positive if c.new => {
                c.positive = Some(key);
                c.slot = Slot::Negative;
                return None;
            }
            Slot::Positive => InputEdit::Axis {
                action,
                positive: key,
                negative: axis.map(|a| a.negative.clone()).unwrap_or_default(),
            },
            Slot::Negative => InputEdit::Axis {
                action,
                positive: (c.positive.clone())
                    .or_else(|| axis.map(|a| a.positive.clone()))
                    .unwrap_or_default(),
                negative: key,
            },
        }))
    }

    /// The clicks on the table: a key, a gamepad input, the bin.
    fn input_clicks(
        &mut self,
        ui: &Ui,
        panel: &mut Panel,
        editable: bool,
        actions: &mut Vec<Action>,
    ) {
        let size = panel.size("rows");
        let mut rows = panel.rows();
        if !panel.holds() {
            // Also when the panel was hidden with a button down.
            rows.release();
        }
        let clicks: Vec<Click> = rows.clicks().collect();
        drop(rows);
        let c = Columns::of(size.x);
        for click in clicks {
            let st = &self.tuning.input;
            let lines = st.cache.as_ref().map_or(&[][..], |m| &m.lines);
            let row = lines.iter().position(|line| {
                matches!(line, Line::Action { name, axis } if id_of(name, *axis) == click.id)
            });
            let usable = editable && st.capture.is_none() && click.button == PointerButton::Left;
            let (Some(row), Some(part), true) = (row, click.part(|x, _| c.part(x)), usable) else {
                continue;
            };
            let Line::Action { name, axis } = &lines[row] else {
                continue;
            };
            let (action, axis) = (name.clone(), *axis);
            match part {
                Part::Name => {}
                Part::Remove => actions.extend(self.input_edit(&InputEdit::Remove { action })),
                Part::Cell(at) => match slot_of(axis, at) {
                    Some((slot, false)) => self.start_capture(ui, action, slot, false),
                    Some((slot, true)) => {
                        let all = axiom_ui::Rect::new(0.0, 0.0, size.x, size.y);
                        let place = panel.rows().place(all, row);
                        let (Some(place), Some(list)) = (place, panel.rect("rows")) else {
                            continue;
                        };
                        let at = list.min + ui_shell::vec2(c.x(at), place.bottom() + 2.0);
                        self.open_pad_menu(ui, at, action, slot);
                    }
                    None => {}
                },
            }
        }
    }

    fn open_pad_menu(&mut self, ui: &Ui, at: ui_shell::Pos2, action: String, slot: Slot) {
        let choice = |name: &str| (name.to_owned(), name.to_owned());
        let none = [("— (none)".to_owned(), String::new())];
        let choices: Vec<_> = (none.into_iter())
            .chain(axiom_core::PAD_INPUTS.map(choice))
            .collect();
        self.tuning.input.pad = Some((action.clone(), slot));
        self.panel_menu = Some(PanelMenu {
            panel: "input_map",
            id: PAD_MENU,
            at,
            items: Box::new(move |e| {
                let now = e.input_bound(&action, slot, true).unwrap_or_default();
                parts::choices(PAD_MENU, &choices, |value| value == now)
            }),
        });
        ui.ctx().request_repaint();
    }
}

impl InputUi {
    fn write(&self, m: &Model, panel: &mut Panel, editable: bool, blocked: Option<&str>) {
        let capture = self.capture.as_ref();
        let free = editable && capture.is_none();
        let size = panel.size("rows");
        let c = Columns::of(size.x);
        let mut key = canvas::Key::default();
        key.add((m.key, free));
        key.add(capture.map(|c| (&c.action, c.slot, c.new)));
        key.nums([c.name, c.cell]);
        let mut rows = panel.rows();
        rows.height = HEIGHT;
        let mut shape = canvas::Key::default();
        shape.nums([c.name, c.cell]);
        rows.shape = shape.finish();
        let changed = rows.fill(size.y, m.lines.len(), key.finish(), |at, row| {
            m.write(row, at, &c, capture, free);
        });
        drop(rows);
        if changed {
            panel.redraw();
        }
        let v = &mut panel.values();
        v.flag("none", m.bindings.is_none());
        v.flag("some", m.bindings.is_some());
        CREATE.blocked(v, (!editable).then_some("Stop Play first"));
        MOUSE.ready(v, theme::TEXT);
        CANCEL.ready(v, theme::TEXT);
        v.flag("capturing", capture.is_some());
        if let Some(c) = capture {
            let action = &c.action;
            match (c.slot, &c.positive) {
                (Slot::Negative, Some(p)) => v.text(
                    "prompt",
                    format_args!("New axis {action}: + {}; press the negative key…", short(p)),
                ),
                (Slot::Button, _) if c.new => {
                    v.text("prompt", format_args!("New button {action}: press a key…"));
                }
                _ if c.new => v.text(
                    "prompt",
                    format_args!("New axis {action}: press the positive key…"),
                ),
                (Slot::Button, _) => v.text("prompt", format_args!("{action}: press a key…")),
                (Slot::Positive, _) => {
                    v.text("prompt", format_args!("{action} +: press a key…"));
                }
                (Slot::Negative, _) => {
                    v.text("prompt", format_args!("{action} −: press a key…"));
                }
            }
        }
        let Some(b) = &m.bindings else { return };
        let (buttons, axes) = (b.buttons.len(), b.axes.len());
        v.text("counts", format_args!("{buttons} buttons · {axes} axes"));
        let clashes = m.conflicts.len();
        v.flag("has_clash", clashes > 0);
        v.text("clash", &m.clash);
        if clashes > 0 {
            v.text("conflicts", format_args!("{clashes} conflicting key(s)"));
            v.ink("conflicts_ink", theme::WARNING);
        } else {
            v.text("conflicts", "no conflicts");
            v.ink("conflicts_ink", theme::SUCCESS);
        }
        v.flag("busy", !free);
        for name in ["name", "name_shown"] {
            v.text(name, &self.new_action);
        }
        ADD_BUTTON.blocked(v, blocked);
        ADD_AXIS.blocked(v, blocked);
        v.number("deadzone", f64::from(b.gamepad.deadzone));
    }

    #[cfg(test)]
    fn mark(
        &self,
        m: &Model,
        panel: &Panel,
        rects: &mut std::collections::HashMap<String, ui_shell::Rect>,
    ) {
        rects.retain(|key, _| !key.starts_with("input:"));
        let mut controls = vec!["create"];
        if m.bindings.is_some() {
            controls = vec!["new_action", "add_button", "add_axis", "deadzone"];
            controls.extend((!m.conflicts.is_empty()).then_some("conflicts"));
        }
        if self.capture.is_some() {
            controls.extend(["mouse_left", "cancel"]);
        }
        for id in controls {
            rects.extend(panel.rect(id).map(|r| (format!("input:{id}"), r)));
        }
        let c = Columns::of(panel.size("rows").x);
        for (at, line) in m.lines.iter().enumerate() {
            let (Line::Action { name, axis }, Some(row)) = (line, panel.row_rect("rows", at))
            else {
                continue;
            };
            let part = |x: f32, w: f32| {
                let min = row.min + ui_shell::vec2(x, 0.0);
                ui_shell::Rect::from_min_size(min, ui_shell::vec2(w, row.height()))
            };
            for at in 0..4 {
                let Some((slot, pad)) = slot_of(*axis, at) else {
                    continue;
                };
                let kind = if pad { "pad" } else { "key" };
                let slot = format!("{slot:?}").to_lowercase();
                rects.insert(format!("input:{kind}:{name}:{slot}"), part(c.x(at), c.cell));
            }
            rects.insert(format!("input:remove:{name}"), part(c.x(4), TOOL));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The canonical key list of `axiom_core` is exactly what the native host produces:
    /// every named winit `KeyCode` (Debug form, as `app.rs` formats it) plus the pointer
    /// names; every key the Input Map can capture is in it.
    #[test]
    fn core_key_names_match_winit_and_captured_keys() {
        macro_rules! winit_names {
            ($($k:ident),* $(,)?) => {
                vec![$({
                    let name = format!("{:?}", winit::keyboard::KeyCode::$k);
                    assert_eq!(name, stringify!($k));
                    name
                }),*]
            };
        }
        let mut winit = winit_names!(
            Backquote,
            Backslash,
            BracketLeft,
            BracketRight,
            Comma,
            Digit0,
            Digit1,
            Digit2,
            Digit3,
            Digit4,
            Digit5,
            Digit6,
            Digit7,
            Digit8,
            Digit9,
            Equal,
            IntlBackslash,
            IntlRo,
            IntlYen,
            KeyA,
            KeyB,
            KeyC,
            KeyD,
            KeyE,
            KeyF,
            KeyG,
            KeyH,
            KeyI,
            KeyJ,
            KeyK,
            KeyL,
            KeyM,
            KeyN,
            KeyO,
            KeyP,
            KeyQ,
            KeyR,
            KeyS,
            KeyT,
            KeyU,
            KeyV,
            KeyW,
            KeyX,
            KeyY,
            KeyZ,
            Minus,
            Period,
            Quote,
            Semicolon,
            Slash,
            AltLeft,
            AltRight,
            Backspace,
            CapsLock,
            ContextMenu,
            ControlLeft,
            ControlRight,
            Enter,
            SuperLeft,
            SuperRight,
            ShiftLeft,
            ShiftRight,
            Space,
            Tab,
            Convert,
            KanaMode,
            Lang1,
            Lang2,
            Lang3,
            Lang4,
            Lang5,
            NonConvert,
            Delete,
            End,
            Help,
            Home,
            Insert,
            PageDown,
            PageUp,
            ArrowDown,
            ArrowLeft,
            ArrowRight,
            ArrowUp,
            NumLock,
            Numpad0,
            Numpad1,
            Numpad2,
            Numpad3,
            Numpad4,
            Numpad5,
            Numpad6,
            Numpad7,
            Numpad8,
            Numpad9,
            NumpadAdd,
            NumpadBackspace,
            NumpadClear,
            NumpadClearEntry,
            NumpadComma,
            NumpadDecimal,
            NumpadDivide,
            NumpadEnter,
            NumpadEqual,
            NumpadHash,
            NumpadMemoryAdd,
            NumpadMemoryClear,
            NumpadMemoryRecall,
            NumpadMemoryStore,
            NumpadMemorySubtract,
            NumpadMultiply,
            NumpadParenLeft,
            NumpadParenRight,
            NumpadStar,
            NumpadSubtract,
            Escape,
            Fn,
            FnLock,
            PrintScreen,
            ScrollLock,
            Pause,
            BrowserBack,
            BrowserFavorites,
            BrowserForward,
            BrowserHome,
            BrowserRefresh,
            BrowserSearch,
            BrowserStop,
            Eject,
            LaunchApp1,
            LaunchApp2,
            LaunchMail,
            MediaPlayPause,
            MediaSelect,
            MediaStop,
            MediaTrackNext,
            MediaTrackPrevious,
            Power,
            Sleep,
            AudioVolumeDown,
            AudioVolumeMute,
            AudioVolumeUp,
            WakeUp,
            Meta,
            Hyper,
            Turbo,
            Abort,
            Resume,
            Suspend,
            Again,
            Copy,
            Cut,
            Find,
            Open,
            Paste,
            Props,
            Select,
            Undo,
            Hiragana,
            Katakana,
            F1,
            F2,
            F3,
            F4,
            F5,
            F6,
            F7,
            F8,
            F9,
            F10,
            F11,
            F12,
            F13,
            F14,
            F15,
            F16,
            F17,
            F18,
            F19,
            F20,
            F21,
            F22,
            F23,
            F24,
            F25,
            F26,
            F27,
            F28,
            F29,
            F30,
            F31,
            F32,
            F33,
            F34,
            F35
        );
        winit.extend(["MouseLeft", "WheelUp", "WheelDown"].map(String::from));
        let mut core: Vec<String> = axiom_core::ops::KEY_NAMES
            .iter()
            .map(|k| (*k).to_owned())
            .collect();
        winit.sort();
        core.sort();
        assert_eq!(core, winit);
        for key in Key::ALL {
            if let Some(name) = key_name(*key) {
                assert!(axiom_core::ops::valid_key_name(&name), "{key:?} -> {name}");
            }
        }
        for name in ["ShiftLeft", "ControlLeft", "AltLeft"] {
            assert!(axiom_core::ops::valid_key_name(name));
        }
    }
}
