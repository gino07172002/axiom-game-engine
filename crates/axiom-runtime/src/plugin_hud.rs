//! HUDs of gameplay systems, drawn by Axiom UI (plan M3; replaces `legacy_hud::LegacyHud`).
//!
//! A system implements [`Hud`]: it gives an AUL document, writes the values the document binds
//! once per frame, and says what each of the document's commands does. What moves with the game
//! (name tags, health bars, a crosshair) it draws each frame instead, below the documents of all
//! systems ([`crate::marks`]). It names no UI backend: [`PluginHuds`] owns the Axiom UI
//! sessions, lays them out, routes the mouse and draws.
//!
//! A press is taken when it lands on something the document draws that does not have
//! `pointer_events=none`; the release of a taken press is taken wherever it lands, the release
//! of any other press never is, and moves are never taken (the rule of [`crate::ui_host`]).

use crate::{
    content_hud::Nav,
    marks::{Marks, Painter},
    ui::Action,
    ui_host::{check_target, Pointer},
    world::{RuntimeState, WorldRuntime},
};
use anyhow::{Context, Result};
use axiom_ui::{
    wgpu, App, FontSystem, KeyModifiers, PointerButton, UiKeyEvent, UiSession, UiViewport,
};
use std::{borrow::Cow, cell::RefCell, fmt::Write, rc::Rc, sync::Arc};

/// What a HUD may know about its host.
#[derive(Clone, Copy, Debug, Default)]
pub struct HudView {
    pub playing: bool,
    /// Shipped-game chrome: no developer hints.
    pub player: bool,
}

/// A system's HUD. Return it from [`crate::world::RuntimeSystem::hud`].
pub trait Hud {
    /// The AUL document. A different text than last frame's builds the HUD anew, so keep what
    /// changes during play in values. Empty for a HUD that only paints.
    fn document(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }
    /// Writes the values the document binds (`@path`). `false`: the document is not shown. Not
    /// called without a document.
    fn update(&self, _state: &RuntimeState, _view: &HudView, _values: &mut HudValues) -> bool {
        true
    }
    /// Draws what moves with the game, every frame, whether the document is shown or not.
    fn paint(&self, _state: &RuntimeState, _view: &HudView, _painter: &mut Painter) {}
    /// What the document's `-> command` does.
    fn action(&self, _command: &str) -> Option<Action> {
        None
    }
}

/// The bound values of one HUD. Writing a value it already has changes nothing.
pub struct HudValues<'a> {
    session: &'a mut UiSession,
    scratch: &'a mut String,
}

impl HudValues<'_> {
    pub fn text(&mut self, path: &str, value: impl std::fmt::Display) {
        self.scratch.clear();
        // Writing to a String fails only when the value's own Display does.
        let _ = write!(self.scratch, "{value}");
        if self.session.state_str(path) != Some(self.scratch.as_str()) {
            self.session.set_state(path, self.scratch.as_str());
        }
    }
    pub fn number(&mut self, path: &str, value: f64) {
        if self.session.state_f64(path) != Some(value) {
            self.session.set_state(path, value);
        }
    }
    pub fn flag(&mut self, path: &str, value: bool) {
        if self.session.state_bool(path) != Some(value) {
            self.session.set_state(path, value);
        }
    }
}

/// The control that gave a command: which HUD it is on, its ID there, and where on it (0..1) the
/// pointer could use it then (one that never can, such as the text on a control, is not asked
/// again).
#[derive(Clone, Default)]
pub(crate) struct Control {
    build: u64,
    id: String,
    usable: Option<[f32; 2]>,
}

struct Entry {
    /// The system's ID in the world's schedule.
    system: String,
    /// Its number among all HUDs built: a new document is another HUD.
    build: u64,
    document: String,
    session: UiSession,
    /// Commands the session gave since they were last taken.
    commands: Rc<RefCell<Vec<String>>>,
    shown: bool,
    /// Logical window size of the last layout.
    size: [f32; 2],
}

/// The HUDs of the systems of one world, in schedule order (later ones are on top).
pub struct PluginHuds {
    /// The world the HUDs show: what a click on them belongs to.
    pub(crate) world: u64,
    /// The revision of that world they show.
    pub(crate) rev: i64,
    entries: Vec<Entry>,
    /// What the systems painted this frame.
    pub(crate) marks: Marks,
    fonts: Option<Arc<FontSystem>>,
    scratch: String,
    scale: f32,
    /// Last pointer position given to the sessions, in window pixels.
    last: [f32; 2],
    /// The HUDs have been drawn: before that nothing is visible, so no press is taken.
    drawn: bool,
    /// The release that comes next belongs to the HUDs (its press was taken).
    owns_release: bool,
    /// The system whose HUD has a press that its release would complete.
    gesture: Option<String>,
    /// The system whose HUD has the keyboard.
    focus: Option<String>,
    /// The control under the press of `gesture`: what that gives is this one's.
    pressed: Control,
    /// The control that gave the last command.
    used: Control,
    builds: u64,
    failure: Option<anyhow::Error>,
}

impl Entry {
    /// `id`, used at `on` (0..1 of its rectangle).
    fn control(&self, id: String, on: [f32; 2]) -> Control {
        Control {
            build: self.build,
            usable: self.usable(&id, on).then_some(on),
            id,
        }
    }

    /// The control at a point of the window (logical).
    fn control_at(&self, x: f32, y: f32) -> Control {
        let hit = self.session.hit_test(1, x, y);
        let id = hit.map(|hit| hit.author_id).unwrap_or_default();
        let on = match self.session.layout_rect(&id) {
            Some(r) if r.w > 0.0 && r.h > 0.0 => [(x - r.x) / r.w, (y - r.y) / r.h],
            _ => [0.5; 2],
        };
        self.control(id, on)
    }

    /// `id` is laid out: a hidden widget has an empty rectangle.
    fn has(&self, id: &str) -> bool {
        let rect = self.session.layout_rect(id);
        rect.is_some_and(|r| r.w > 0.0 && r.h > 0.0)
    }

    /// The pointer at `on` (0..1) of `id` can use it.
    fn usable(&self, id: &str, on: [f32; 2]) -> bool {
        let Some(r) = self.session.layout_rect(id) else {
            return false;
        };
        let hit = (self.session).hit_test(1, r.x + r.w * on[0], r.y + r.h * on[1]);
        hit.is_some_and(|hit| hit.interactive && hit.author_id == id)
    }
}

impl Default for PluginHuds {
    fn default() -> Self {
        Self {
            world: 0,
            rev: 0,
            entries: Vec::new(),
            marks: Marks::default(),
            fonts: None,
            scratch: String::new(),
            scale: 1.0,
            last: [-1.0; 2],
            drawn: false,
            owns_release: false,
            gesture: None,
            focus: None,
            pressed: Control::default(),
            used: Control::default(),
            builds: 0,
            failure: None,
        }
    }
}

impl PluginHuds {
    /// HUDs that draw with these fonts instead of loading their own.
    pub(crate) fn with_fonts(fonts: Arc<FontSystem>) -> Self {
        Self {
            fonts: Some(fonts),
            ..Self::default()
        }
    }

    /// Brings the HUDs up to date with `runtime` for a window of `width` × `height` physical
    /// pixels at `scale`. A minimized window (no pixels) keeps its layout.
    pub fn prepare(
        &mut self,
        runtime: &WorldRuntime,
        view: HudView,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<()> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        if runtime.rev != self.rev {
            // A reload can start the system anew: a press made before it does nothing after.
            self.cancel();
            self.rev = runtime.rev;
        }
        let world = runtime.world_instance_id();
        if world != self.world {
            // A click under way and the focus were made on the world that is gone.
            self.cancel();
            self.blur();
            self.world = world;
        }
        let viewport = UiViewport::full(width, height, scale);
        self.scale = viewport.scale_factor;
        let [w, h] = viewport.logical_size;
        let mut count = 0;
        let state = runtime.state();
        self.marks.begin(state.gameplay.as_ref(), [w, h]);
        for (system, hud) in runtime.huds() {
            let fonts = self
                .fonts
                .get_or_insert_with(|| Arc::new(FontSystem::with_system_defaults()));
            hud.paint(
                state,
                &view,
                &mut Painter {
                    marks: &mut self.marks,
                    fonts,
                    gameplay: state.gameplay.as_ref(),
                },
            );
            let document = hud.document();
            if document.is_empty() {
                continue;
            }
            self.entry(count, system, document)
                .with_context(|| format!("HUD of {system}"))?;
            let entry = &mut self.entries[count];
            entry.shown = hud.update(
                state,
                &view,
                &mut HudValues {
                    session: &mut entry.session,
                    scratch: &mut self.scratch,
                },
            );
            // Hit areas follow the values and the size at once.
            if entry.shown && (entry.session.needs_repaint() || entry.size != [w, h]) {
                entry.session.resolve_display_list(w, h, 0.0)?;
                entry.size = [w, h];
            }
            count += 1;
        }
        self.entries.truncate(count);
        let gone = |system: &String| !self.entries.iter().any(|e| e.shown && &e.system == system);
        if self.gesture.as_ref().is_some_and(gone) {
            self.cancel();
        }
        // Nor does the focus wait on a control that is hidden for one that comes back.
        let holds = |system: &String| {
            let entry = self.entries.iter().find(|e| e.shown && &e.system == system);
            entry.is_some_and(|e| e.session.focused_id(1).is_some_and(|id| e.has(id)))
        };
        if self.focus.as_ref().is_some_and(|system| !holds(system)) {
            self.blur();
        }
        Ok(())
    }

    /// Makes entry `at` the HUD of `system` with its present document.
    fn entry(&mut self, at: usize, system: &str, document: Cow<'_, str>) -> Result<()> {
        let same = |e: &Entry| e.system == system && e.document == document;
        if self.entries.get(at).is_some_and(same) {
            return Ok(());
        }
        // The systems before this one are in place, so what is here is stale from here on.
        self.entries.truncate(at);
        if self.gesture.as_deref() == Some(system) {
            self.gesture = None;
        }
        self.builds += 1;
        let fonts = self
            .fonts
            .get_or_insert_with(|| Arc::new(FontSystem::with_system_defaults()));
        let commands = Rc::new(RefCell::new(Vec::new()));
        let given = commands.clone();
        let session = App::new()
            .fonts(fonts.clone())
            .load_aul(document.as_ref())
            .command("*", move |c| given.borrow_mut().push(c.action.name.clone()))
            .into_session()?;
        self.entries.push(Entry {
            system: system.to_owned(),
            build: self.builds,
            document: document.into_owned(),
            session,
            commands,
            shown: false,
            size: [0.0; 2],
        });
        Ok(())
    }

    /// The shown HUD under a point (window pixels), topmost first.
    fn at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.drawn {
            return None;
        }
        let (x, y) = (x / self.scale, y / self.scale);
        self.entries.iter().rposition(|e| {
            e.shown
                && e.session
                    .hit_test(1, x, y)
                    .is_some_and(|hit| hit.blocks_pointer)
        })
    }

    /// Whether a HUD takes the pointer at a point (window pixels).
    pub fn claims(&self, x: f32, y: f32) -> bool {
        self.at(x, y).is_some()
    }

    /// Routes one event of the left button at `(x, y)` window pixels. `true`: a HUD took it, and
    /// nothing else may see it; with it, the command it gave and the system that gives it.
    pub fn pointer(
        &mut self,
        kind: Pointer,
        x: f32,
        y: f32,
    ) -> Result<(bool, Option<(String, String)>)> {
        match kind {
            Pointer::Move => {
                self.last = [x, y];
                self.hover()?;
                Ok((false, None))
            }
            Pointer::Down => {
                self.cancel();
                self.blur();
                let at = self.at(x, y);
                self.owns_release = at.is_some();
                if let Some(at) = at {
                    self.last = [x, y];
                    self.gesture = Some(self.entries[at].system.clone());
                    // A press that was cancelled can have given one already (`on press`).
                    self.entries[at].commands.borrow_mut().clear();
                    // Whatever the gesture gives, on the press or the release, is this one's.
                    self.pressed = self.entries[at].control_at(x / self.scale, y / self.scale);
                    self.send(at, "pointerdown")?;
                }
                Ok((at.is_some(), None))
            }
            Pointer::Up => {
                let taken = std::mem::take(&mut self.owns_release);
                let system = self.gesture.take().filter(|_| taken);
                let Some((at, system)) = system
                    .and_then(|s| Some((self.entries.iter().position(|e| e.system == s)?, s)))
                else {
                    return Ok((taken, None));
                };
                self.last = [x, y];
                // Another HUD came up over it meanwhile: no click under that one.
                if self.at(x, y).is_some_and(|top| top > at) {
                    self.entries[at].session.cancel_pointer_on_surface(1);
                    return Ok((true, None));
                }
                self.used = std::mem::take(&mut self.pressed);
                self.send(at, "pointerup")?;
                let command = self.command(at);
                Ok((true, command.map(|c| (system, c))))
            }
        }
    }

    /// The command the input just sent gave.
    fn command(&mut self, at: usize) -> Option<String> {
        std::mem::take(&mut *self.entries[at].commands.borrow_mut()).pop()
    }

    /// Only the topmost HUD under the pointer shows hover.
    fn hover(&mut self) -> Result<()> {
        let [x, y] = self.last;
        let top = self.at(x, y);
        for at in 0..self.entries.len() {
            let pressed = self.gesture.as_ref() == Some(&self.entries[at].system);
            if Some(at) == top || pressed {
                self.send(at, "pointermove")?;
            } else {
                self.entries[at].session.pointer_event(
                    1,
                    "pointermove",
                    PointerButton::Left,
                    -1.0,
                    -1.0,
                )?;
            }
        }
        Ok(())
    }

    fn send(&mut self, at: usize, kind: &str) -> Result<()> {
        let (x, y) = (self.last[0] / self.scale, self.last[1] / self.scale);
        self.entries[at]
            .session
            .pointer_event(1, kind, PointerButton::Left, x, y)?;
        Ok(())
    }

    /// A press that went elsewhere: any gesture is cancelled and the next release is not the
    /// HUDs'.
    pub fn yield_press(&mut self) {
        self.cancel();
        self.blur();
        self.owns_release = false;
    }

    /// Drops a press under way without running its command. Its release is still taken.
    pub fn cancel(&mut self) {
        if let Some(system) = self.gesture.take() {
            if let Some(at) = self.entries.iter().position(|e| e.system == system) {
                self.entries[at].session.cancel_pointer_on_surface(1);
            }
        }
    }

    /// The control that gave the last command.
    pub(crate) fn control(&self) -> Control {
        self.used.clone()
    }

    /// Whether a command `control` of `system`'s HUD gave earlier may still run: that HUD is
    /// shown, and the control on it and not disabled.
    pub(crate) fn allows(&self, system: &str, control: &Control) -> bool {
        let same = |e: &&Entry| e.shown && e.system == system && e.build == control.build;
        let entry = self.entries.iter().find(same);
        let usable = |e: &Entry| control.usable.is_none_or(|on| e.usable(&control.id, on));
        entry.is_some_and(|e| e.has(&control.id) && usable(e))
    }

    /// A HUD has the keyboard: Enter and Space are its own.
    pub fn focused(&self) -> bool {
        self.drawn && self.focus.is_some()
    }

    /// Takes the keyboard off the HUDs.
    pub fn blur(&mut self) {
        if let Some(system) = self.focus.take() {
            if let Some(entry) = self.entries.iter_mut().find(|e| e.system == system) {
                entry.session.set_focus(1, None, false);
            }
        }
    }

    /// A key: Tab and Shift+Tab move the focus through the HUDs' controls, one HUD after the
    /// other, and Enter or Space run the focused one. `true`: a HUD used it; with it, the
    /// command it gave and the system that gives it.
    pub fn key(&mut self, nav: Nav) -> Result<(bool, Option<(String, String)>)> {
        let at = (self.focus.as_ref())
            .and_then(|s| self.entries.iter().position(|e| e.shown && &e.system == s));
        if !self.drawn {
            return Ok((false, None));
        }
        let reverse = match nav {
            Nav::Tab => false,
            Nav::BackTab => true,
            Nav::Activate => {
                let on = at.and_then(|at| {
                    let control = self.entries[at].session.focused_id(1)?;
                    Some((at, control.to_owned()))
                });
                let Some((at, control)) = on else {
                    return Ok((false, None));
                };
                self.used = self.entries[at].control(control, [0.5; 2]);
                self.entries[at].commands.borrow_mut().clear();
                self.press_key(at, "Enter", false)?;
                let system = self.entries[at].system.clone();
                return Ok((true, self.command(at).map(|c| (system, c))));
            }
            _ => return Ok((false, None)),
        };
        let n = self.entries.len();
        let mut inside = at;
        let mut at = at.unwrap_or(if reverse { n.saturating_sub(1) } else { 0 });
        for _ in 0..=n {
            if self.entries.get(at).is_some_and(|e| e.shown) {
                // A click leaves its button focused in the session: that is not a place to go on
                // from. The last control in this direction is the first one from the other end.
                let from = self.entries[at].session.focused_id(1).map(str::to_owned);
                let from = from.filter(|_| inside == Some(at));
                self.entries[at].session.set_focus(1, None, false);
                let mut leaves = false;
                if let Some(from) = from {
                    self.press_key(at, "Tab", !reverse)?;
                    let session = &mut self.entries[at].session;
                    leaves = session.focused_id(1) == Some(&from);
                    session.set_focus(1, (!leaves).then_some(&from), true);
                }
                if !leaves {
                    self.press_key(at, "Tab", reverse)?;
                    let entry = &self.entries[at];
                    if entry.session.focused_id(1).is_some() {
                        self.focus = Some(entry.system.clone());
                        return Ok((true, None));
                    }
                }
            }
            inside = None;
            at = if reverse { at + n.max(1) - 1 } else { at + 1 } % n.max(1);
        }
        self.focus = None;
        Ok((false, None))
    }

    fn press_key(&mut self, at: usize, key: &str, shift: bool) -> Result<()> {
        let mut event = UiKeyEvent::press(key);
        event.modifiers = KeyModifiers {
            shift,
            ..Default::default()
        };
        self.entries[at].session.key_event_on_surface(1, &event)?;
        Ok(())
    }

    /// The pointer left the window: hover ends.
    pub fn leave(&mut self) -> Result<()> {
        self.last = [-1.0; 2];
        self.hover()
    }

    /// The release that comes next belongs to a HUD.
    pub fn owns_release(&self) -> bool {
        self.owns_release
    }

    /// Something is on screen.
    pub fn shows(&self) -> bool {
        self.entries.iter().any(|e| e.shown)
    }

    /// The last draw failed, and the host has not taken why yet.
    pub fn failed(&self) -> bool {
        self.failure.is_some()
    }

    pub fn take_failure(&mut self) -> Option<anyhow::Error> {
        self.failure.take()
    }

    /// Draws the HUDs over `target` (a finished frame). A failure is kept for the host
    /// ([`Self::take_failure`]) instead of ending the game. Returns the draw calls.
    pub fn render_or_fail(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        scale: f32,
        dt_ms: f64,
    ) -> u32 {
        match self.render(device, queue, target, scale, dt_ms) {
            Ok(draws) => draws,
            Err(error) => {
                self.failure = Some(error);
                0
            }
        }
    }

    fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        scale: f32,
        dt_ms: f64,
    ) -> Result<u32> {
        let shows = self.shows();
        if !shows && self.marks.is_empty() {
            return Ok(0);
        }
        check_target(target)?;
        let viewport = UiViewport::full(target.width(), target.height(), scale);
        let view = target.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("plugin HUDs"),
        });
        let mut draws = 0;
        if let Some(fonts) = self.fonts.as_ref().filter(|_| !self.marks.is_empty()) {
            draws += self.marks.encode(
                device,
                queue,
                &mut encoder,
                &view,
                target.format(),
                viewport,
                fonts,
            )?;
        }
        for entry in self.entries.iter_mut().filter(|e| e.shown) {
            draws += entry
                .session
                .encode_to_view(
                    device,
                    queue,
                    &mut encoder,
                    &view,
                    None,
                    target.format(),
                    viewport,
                    dt_ms,
                    None,
                    None,
                )
                .with_context(|| format!("HUD of {}", entry.system))?
                .draw_calls;
        }
        queue.submit([encoder.finish()]);
        // Marks take no press.
        self.drawn |= shows;
        Ok(draws)
    }

    /// Tests without a GPU: treat the HUDs as drawn.
    #[cfg(test)]
    pub(crate) fn mark_drawn(&mut self) {
        self.drawn = true;
    }

    /// Where a widget of `system`'s HUD is, `[x, y, w, h]` in window pixels (tests and tools).
    pub fn rect(&self, system: &str, id: &str) -> Option<[f32; 4]> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.shown && e.system == system)?;
        let r = entry.session.layout_rect(id)?;
        // A hidden widget has an empty one.
        (r.w > 0.0 && r.h > 0.0).then(|| [r.x, r.y, r.w, r.h].map(|v| v * self.scale))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::ActionMap;
    use axiom_core::gameplay::RuntimeCommand;

    const ID: &str = "action.simulate";

    fn world(edit: impl FnOnce(&mut axiom_core::World)) -> WorldRuntime {
        let registry = crate::installed_registry();
        let mut world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/action"),
            &registry.authoring,
        )
        .unwrap()
        .world;
        edit(&mut world);
        let mut runtime = WorldRuntime::new(world, 1, registry).unwrap();
        runtime.step(&ActionMap::default());
        runtime
    }

    fn huds(runtime: &WorldRuntime, scale: f32) -> PluginHuds {
        let mut huds = PluginHuds::default();
        prepare(&mut huds, runtime, scale);
        huds.mark_drawn();
        huds
    }

    fn prepare(huds: &mut PluginHuds, runtime: &WorldRuntime, scale: f32) {
        let [w, h] = [1280.0, 720.0].map(|v| (v * scale) as u32);
        huds.prepare(runtime, HudView::default(), w, h, scale)
            .unwrap();
    }

    fn centre(huds: &PluginHuds, id: &str) -> (f32, f32) {
        let [x, y, w, h] = huds.rect(ID, id).unwrap_or_else(|| panic!("{id} laid out"));
        (x + w / 2.0, y + h / 2.0)
    }

    fn click(huds: &mut PluginHuds, (x, y): (f32, f32)) -> Option<(String, String)> {
        assert!(huds.pointer(Pointer::Down, x, y).unwrap().0);
        let (taken, command) = huds.pointer(Pointer::Up, x, y).unwrap();
        assert!(taken);
        command
    }

    #[test]
    fn each_button_gives_its_action_at_any_scale() {
        let runtime = world(|_| {});
        for scale in [1.0, 2.0] {
            let mut huds = huds(&runtime, scale);
            for (id, name) in [
                ("attack", "attack"),
                ("dodge", "dodge"),
                ("lock_button", "lock"),
            ] {
                let at = centre(&huds, id);
                let (system, command) = click(&mut huds, at).expect("a command");
                assert_eq!(system, ID);
                let hud = runtime.huds().find(|(id, _)| *id == system).unwrap().1;
                match hud.action(&command) {
                    Some(Action::Gameplay(RuntimeCommand::Call {
                        capability, action, ..
                    })) => assert_eq!((capability.as_str(), action.as_str()), ("action", name)),
                    _ => panic!("{id} calls the action system"),
                }
            }
        }
    }

    #[test]
    fn the_status_lets_presses_through_and_the_control_panel_does_not() {
        let runtime = world(|_| {});
        let mut huds = huds(&runtime, 1.0);
        for id in ["status", "title", "health"] {
            let (x, y) = centre(&huds, id);
            assert!(!huds.claims(x, y), "{id}");
            assert_eq!(huds.pointer(Pointer::Down, x, y).unwrap(), (false, None));
            assert_eq!(huds.pointer(Pointer::Up, x, y).unwrap(), (false, None));
        }
        assert!(!huds.claims(640.0, 360.0));
        // Beside the buttons, on the panel: taken, but nothing runs.
        let [x, y, ..] = huds.rect(ID, "controls").unwrap();
        assert_eq!(click(&mut huds, (x + 3.0, y + 3.0)), None);
    }

    #[test]
    fn a_press_let_go_elsewhere_or_cancelled_runs_nothing() {
        let runtime = world(|_| {});
        let mut huds = huds(&runtime, 1.0);
        let (x, y) = centre(&huds, "attack");
        assert!(huds.pointer(Pointer::Down, x, y).unwrap().0);
        assert_eq!(
            huds.pointer(Pointer::Up, 640.0, 300.0).unwrap(),
            (true, None),
            "the release of a taken press is taken"
        );
        assert!(huds.pointer(Pointer::Down, x, y).unwrap().0);
        huds.cancel();
        assert_eq!(huds.pointer(Pointer::Up, x, y).unwrap(), (true, None));
        assert!(huds.pointer(Pointer::Down, x, y).unwrap().0);
        huds.yield_press();
        assert_eq!(huds.pointer(Pointer::Up, x, y).unwrap(), (false, None));
        // A replaced world drops the click made on the old one.
        assert!(huds.pointer(Pointer::Down, x, y).unwrap().0);
        prepare(&mut huds, &world(|_| {}), 1.0);
        assert_eq!(huds.pointer(Pointer::Up, x, y).unwrap(), (true, None));
    }

    /// What a press gave before it was cancelled does not come with the next click.
    #[test]
    fn a_cancelled_press_leaves_no_command_behind() {
        let runtime = world(|_| {});
        let mut huds = huds(&runtime, 1.0);
        let (x, y) = centre(&huds, "attack");
        assert!(huds.pointer(Pointer::Down, x, y).unwrap().0);
        // As a document's `on press` does.
        let given = |huds: &PluginHuds| {
            let mut commands = huds.entries[0].commands.borrow_mut();
            commands.push("attack".into());
        };
        given(&huds);
        huds.cancel();
        let [x, y, ..] = huds.rect(ID, "controls").unwrap();
        assert_eq!(huds.pointer(Pointer::Up, x + 3.0, y + 3.0).unwrap().1, None);
        given(&huds);
        assert_eq!(click(&mut huds, (x + 3.0, y + 3.0)), None);
    }

    /// Tab goes through the buttons and round again, Shift+Tab back; Enter runs the focused one.
    /// Without Tab, after a click and after a press elsewhere, Enter is not the HUD's.
    #[test]
    fn tab_and_enter_run_the_buttons() {
        let runtime = world(|_| {});
        let mut huds = huds(&runtime, 1.0);
        let enter = |huds: &mut PluginHuds| {
            let (used, command) = huds.key(Nav::Activate).unwrap();
            assert_eq!(used, command.is_some());
            command.map(|(system, command)| {
                assert_eq!(system, ID);
                command
            })
        };
        assert_eq!(enter(&mut huds), None);
        let at = centre(&huds, "dodge");
        assert!(click(&mut huds, at).is_some());
        assert_eq!(enter(&mut huds), None, "a click gives no focus");
        for command in ["attack", "dodge", "lock", "attack"] {
            assert!(huds.key(Nav::Tab).unwrap().0);
            prepare(&mut huds, &runtime, 1.0);
            assert_eq!(enter(&mut huds).as_deref(), Some(command));
        }
        for command in ["lock", "dodge"] {
            assert!(huds.key(Nav::BackTab).unwrap().0);
            assert_eq!(enter(&mut huds).as_deref(), Some(command));
        }
        huds.pointer(Pointer::Down, 640.0, 300.0).unwrap();
        assert_eq!(enter(&mut huds), None);
        // Another world with the same HUD does not inherit the focus.
        assert!(huds.key(Nav::Tab).unwrap().0);
        prepare(&mut huds, &world(|_| {}), 1.0);
        assert_eq!(enter(&mut huds), None);
        // Nor does the HUD itself when it was hidden meanwhile, in the same world.
        let mut reloaded = world(|_| {});
        prepare(&mut huds, &reloaded, 1.0);
        assert!(huds.key(Nav::Tab).unwrap().0);
        let shown = reloaded.state().compiled.source.clone();
        let mut off = shown.clone();
        off.resources.get_mut("action.session").unwrap()["hud"] = serde_json::json!(false);
        reloaded.reconcile(off, 2).unwrap();
        prepare(&mut huds, &reloaded, 1.0);
        assert!(!huds.focused());
        reloaded.reconcile(shown, 3).unwrap();
        prepare(&mut huds, &reloaded, 1.0);
        assert_eq!(enter(&mut huds), None);
        // A HUD without buttons on screen has nothing to focus.
        let hidden = world(|w| {
            w.resources.get_mut("action.session").unwrap()["hud"] = serde_json::json!(false);
        });
        prepare(&mut huds, &hidden, 1.0);
        assert_eq!(huds.key(Nav::Tab).unwrap(), (false, None));
        // Nor have no HUDs at all, after some were drawn.
        huds.entries.clear();
        for nav in [Nav::Tab, Nav::BackTab, Nav::Activate] {
            assert_eq!(huds.key(nav).unwrap(), (false, None));
        }
    }

    /// A command waiting to run is the pressed control's, and runs only while that one can be used.
    #[test]
    fn a_waiting_command_needs_its_own_control() {
        struct Two;
        impl Hud for Two {
            fn document(&self) -> Cow<'_, str> {
                "use Studio

Window #root \"\" pointer_events=none:
  Column anchor=top-left offset=20,20 gap=12 pointer_events=auto:
    Button #a \"A\" w=80 h=22 visible=@on disabled=@off -> a
    Button #b \"B\" w=80 h=22 -> b
"
                .into()
            }
            fn update(&self, _: &RuntimeState, _: &HudView, _: &mut HudValues) -> bool {
                true
            }
        }
        let mut huds = PluginHuds::default();
        huds.entry(0, ID, Two.document()).unwrap();
        huds.mark_drawn();
        let set = |huds: &mut PluginHuds, on: bool, off: bool| {
            let entry = &mut huds.entries[0];
            entry.session.set_state("on", on);
            entry.session.set_state("off", off);
            let size = [1280.0, 720.0];
            entry
                .session
                .resolve_display_list(size[0], size[1], 0.0)
                .unwrap();
            entry.shown = true;
        };
        set(&mut huds, true, false);
        let at = centre(&huds, "a");
        assert_eq!(click(&mut huds, at).unwrap().1, "a");
        let control = huds.control();
        assert!(huds.allows(ID, &control));
        set(&mut huds, true, true);
        assert!(!huds.allows(ID, &control), "disabled");
        // Something the pointer never could use itself has to be there only.
        let text = Control {
            usable: None,
            ..control.clone()
        };
        assert!(huds.allows(ID, &text));
        set(&mut huds, false, false);
        assert!(!huds.allows(ID, &control), "hidden");
        assert!(!huds.allows(ID, &text), "hidden");
        set(&mut huds, true, false);
        assert!(huds.allows(ID, &control), "usable again");
        // By key as well.
        assert!(huds.key(Nav::Tab).unwrap().0);
        assert_eq!(huds.key(Nav::Activate).unwrap().1.unwrap().1, "a");
        let control = huds.control();
        set(&mut huds, true, true);
        assert!(!huds.allows(ID, &control));
        set(&mut huds, true, false);

        // Given on the press (`on press`), let go over another button.
        assert!(huds.pointer(Pointer::Down, at.0, at.1).unwrap().0);
        huds.entries[0].commands.borrow_mut().push("a".into());
        set(&mut huds, false, false);
        let (x, y) = centre(&huds, "b");
        assert_eq!(huds.pointer(Pointer::Up, x, y).unwrap().1.unwrap().1, "a");
        assert!(!huds.allows(ID, &huds.control()), "not b's");
        set(&mut huds, true, false);

        // A key on the other button while the mouse holds this one: each keeps its own.
        assert!(huds.pointer(Pointer::Down, at.0, at.1).unwrap().0);
        for _ in 0..2 {
            assert!(huds.key(Nav::Tab).unwrap().0);
        }
        assert_eq!(huds.key(Nav::Activate).unwrap().1.unwrap().1, "b");
        assert_eq!(huds.control().id, "b");
        assert_eq!(
            huds.pointer(Pointer::Up, at.0, at.1).unwrap().1.unwrap().1,
            "a"
        );
        assert_eq!(huds.control().id, "a");

        // Another HUD that comes up over a held button gets no click through it.
        assert!(huds.pointer(Pointer::Down, at.0, at.1).unwrap().0);
        huds.entry(1, "over", Two.document()).unwrap();
        let over = &mut huds.entries[1];
        over.session.set_state("on", true);
        over.session
            .resolve_display_list(1280.0, 720.0, 0.0)
            .unwrap();
        over.shown = true;
        assert_eq!(huds.pointer(Pointer::Up, at.0, at.1).unwrap(), (true, None));
    }

    /// A button whose middle is covered is asked again where it was pressed.
    #[test]
    fn a_partly_covered_button_is_checked_where_it_was_pressed() {
        struct Covered;
        impl Hud for Covered {
            fn document(&self) -> Cow<'_, str> {
                "use Studio

Window #root \"\" pointer_events=none:
  Stack fill:
    Button #a \"A\" anchor=top-left offset=20,20 w=200 h=22 pointer_events=auto disabled=@off -> a
    Button #b \"B\" anchor=top-left offset=100,20 w=120 h=22 pointer_events=auto -> b
"
                .into()
            }
            fn update(&self, _: &RuntimeState, _: &HudView, _: &mut HudValues) -> bool {
                true
            }
        }
        let mut huds = PluginHuds::default();
        huds.entry(0, ID, Covered.document()).unwrap();
        huds.mark_drawn();
        for off in [false, true] {
            let entry = &mut huds.entries[0];
            entry.session.set_state("off", off);
            entry
                .session
                .resolve_display_list(1280.0, 720.0, 0.0)
                .unwrap();
            entry.shown = true;
            if !off {
                let [x, y, w, h] = huds.rect(ID, "a").unwrap();
                let middle = huds.entries[0].control_at(x + w / 2.0, y + h / 2.0);
                assert_eq!(middle.id, "b", "covered");
                assert_eq!(click(&mut huds, (x + 10.0, y + h / 2.0)).unwrap().1, "a");
            }
            assert_eq!(huds.allows(ID, &huds.control()), !off);
        }
    }

    /// HUDs with one document, laid out in a 1280 × 720 window.
    fn written(document: &str) -> PluginHuds {
        let mut huds = PluginHuds::default();
        huds.entry(0, ID, document.into()).unwrap();
        huds.mark_drawn();
        let entry = &mut huds.entries[0];
        entry
            .session
            .resolve_display_list(1280.0, 720.0, 0.0)
            .unwrap();
        entry.shown = true;
        huds
    }

    /// A press handler can `emit` a command; the release gives it. One that does what it may
    /// not (here: write a value of the host) fails, and the press stays the HUD's all the same.
    #[test]
    fn a_press_handler_emits_its_command_and_a_failing_one_keeps_the_press() {
        let document = |command: &str| {
            format!(
                "use Studio

Window #root \"\" pointer_events=none:
  Box #a anchor=top-left offset=20,20 w=80 h=22 pointer_events=auto:
    on press:
      {command}
"
            )
        };
        let mut huds = written(&document("emit a"));
        let at = centre(&huds, "a");
        assert_eq!(click(&mut huds, at), Some((ID.into(), "a".into())));

        let mut huds = written(&document("set value = 1"));
        let (x, y) = centre(&huds, "a");
        let error = huds.pointer(Pointer::Down, x, y).unwrap_err();
        assert!(format!("{error:#}").contains("not permitted"), "{error:#}");
        assert!(huds.owns_release());
        assert_eq!(huds.pointer(Pointer::Up, x, y).unwrap(), (true, None));
    }

    /// A list squeezed to nothing does not end the game (Axiom UI GAPS G-68).
    #[test]
    fn a_tiny_scroll_view_is_laid_out() {
        for (w, h) in [(4, 4), (16, 16), (200, 20), (20, 200)] {
            for bars in ["vertical", "horizontal", "both"] {
                let huds = written(&format!(
                    "use Studio

Window #root \"\":
  ScrollView #list w={w} h={h} scroll_bars={bars}:
    Column w=900 h=900:
      Text \"a\"
"
                ));
                assert!(huds.rect(ID, "list").is_some(), "{w} {h} {bars}");
            }
        }
    }

    /// With two HUDs Tab goes from the last button of one to the first of the other, and
    /// Shift+Tab the same way back, over the ends.
    #[test]
    fn tab_goes_through_two_huds_both_ways() {
        let runtime = world(|_| {});
        let mut huds = huds(&runtime, 1.0);
        let hud = runtime.huds().next().unwrap().1;
        huds.entry(1, "second", hud.document()).unwrap();
        let second = &mut huds.entries[1];
        second.session.set_state("controls", true);
        second
            .session
            .resolve_display_list(1280.0, 720.0, 0.0)
            .unwrap();
        second.shown = true;
        let mut visit = |nav: Nav| {
            assert!(huds.key(nav).unwrap().0);
            let (system, command) = huds.key(Nav::Activate).unwrap().1.unwrap();
            (system == ID, command)
        };
        let ring: Vec<(bool, String)> = [true, false]
            .into_iter()
            .flat_map(|first| ["attack", "dodge", "lock"].map(|c| (first, c.to_owned())))
            .collect();
        for at in 0..8 {
            assert_eq!(visit(Nav::Tab), ring[at % 6], "{at}");
        }
        // At the second button of the first HUD now.
        for back in 1..8 {
            assert_eq!(visit(Nav::BackTab), ring[(7 + 6 - back) % 6], "-{back}");
        }
    }

    #[test]
    fn values_follow_the_game_and_hide_what_does_not_apply() {
        let mut runtime = world(|_| {});
        let mut huds = huds(&runtime, 1.0);
        let text = |huds: &PluginHuds, path: &str| {
            let text = huds.entries[0].session.state_str(path);
            text.unwrap().to_owned()
        };
        assert_eq!(text(&huds, "title"), "Ember Court");
        assert_eq!(text(&huds, "lock"), "LOCK · free");
        for id in ["target", "victory", "defeat", "ability"] {
            assert!(huds.rect(ID, id).is_none(), "{id} is hidden");
        }
        let at = centre(&huds, "lock_button");
        let (_, command) = click(&mut huds, at).unwrap();
        let action = runtime.huds().next().unwrap().1.action(&command);
        let Some(Action::Gameplay(command)) = action else {
            panic!("a command")
        };
        runtime.command(&command).unwrap();
        runtime.step(&ActionMap::default());
        prepare(&mut huds, &runtime, 1.0);
        assert_ne!(text(&huds, "lock"), "LOCK · free");
        assert!(huds.rect(ID, "target").is_some(), "the target's bar shows");
    }

    #[test]
    fn unchanged_values_lay_nothing_out_again() {
        let runtime = world(|_| {});
        let mut huds = huds(&runtime, 1.0);
        let frames = huds.entries[0].session.engine.counters.total_frames;
        prepare(&mut huds, &runtime, 1.0);
        assert_eq!(huds.entries[0].session.engine.counters.total_frames, frames);
    }

    #[test]
    fn a_system_that_hides_its_hud_takes_no_press() {
        let hidden = world(|w| {
            w.resources.get_mut("action.session").unwrap()["hud"] = serde_json::json!(false);
        });
        // Shown first, so there is a layout that must stop counting.
        let mut huds = huds(&world(|_| {}), 1.0);
        let [x, y, w, h] = huds.rect(ID, "controls").unwrap();
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        assert!(huds.claims(x, y));
        prepare(&mut huds, &hidden, 1.0);
        assert!(!huds.shows());
        assert!(!huds.claims(x, y));
        // With a ui.document of its own the content brings the buttons.
        let own = world(|w| {
            let doc = serde_json::json!({"locale":"en","catalogs":{"en":{}},"widgets":[]});
            w.resources.insert("ui.document".into(), doc);
            w.resources
                .insert("behavior.program".into(), serde_json::json!({}));
            w.capabilities
                .extend(["ui", "behavior"].map(|c| (c.into(), 1)));
            w.systems.push("behavior.execute".into());
        });
        prepare(&mut huds, &own, 1.0);
        assert!(huds.shows());
        assert_eq!(huds.rect(ID, "controls"), None);
    }

    #[test]
    fn a_minimized_window_keeps_the_layout() {
        let runtime = world(|_| {});
        let mut huds = huds(&runtime, 1.0);
        let before = huds.rect(ID, "controls");
        huds.prepare(&runtime, HudView::default(), 0, 0, 1.0)
            .unwrap();
        assert_eq!(huds.rect(ID, "controls"), before);
    }
}
