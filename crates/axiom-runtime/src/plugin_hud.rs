//! HUDs of gameplay systems, drawn by Axiom UI (plan M3).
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
//!
//! Buttons and sliders give commands ([`Hud::action`]). An element the HUD names in
//! [`Hud::areas`] (a map, a view to turn) gives the HUD the pointer itself instead: every button
//! and the wheel, gathered between frames ([`Hud::area`]).

use crate::{
    bound_ui::PreparedImage,
    content_hud::{straight_alpha, Nav},
    marks::{Marks, Painter},
    ui::Action,
    ui_host::{check_target, Pointer},
    world::{RuntimeState, WorldRuntime},
};
use anyhow::{Context, Result};
use axiom_ui::{
    wgpu, App, FontSystem, KeyModifiers, PointerButton, ResourceHandle, TextureFilter, UiKeyEvent,
    UiSession,
};
use std::{
    borrow::Cow, cell::RefCell, collections::BTreeMap, fmt::Write, rc::Rc, sync::Arc, time::Instant,
};

/// How far (logical pixels) the pointer may move in a click on an area.
const CLICK_SLOP: f32 = 6.0;
/// The longest time between the two clicks of a double click.
const DOUBLE_CLICK_MS: u128 = 300;

/// What a HUD may know about its host.
#[derive(Clone, Copy, Debug, Default)]
pub struct HudView {
    pub playing: bool,
    /// Shipped-game chrome: no developer hints.
    pub player: bool,
    /// The developer console is open (the game waits): a HUD that would cover it hides.
    pub console: bool,
}

/// A button of the mouse on an area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AreaButton {
    Primary,
    Secondary,
    Middle,
}

/// What the pointer did on an area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AreaInput {
    /// Moved this far (logical pixels) with the button held since the last frame.
    Drag(AreaButton, [f32; 2]),
    /// Pressed and released in place.
    Click(AreaButton),
    /// The second of two quick left clicks; its `Click` came right before.
    DoubleClick,
    /// The wheel, in logical pixels, positive away from the user.
    Wheel(f32),
}

/// The pointer on one of a HUD's areas.
#[derive(Clone, Debug, PartialEq)]
pub struct AreaEvent {
    /// The element's ID in the document.
    pub id: String,
    pub input: AreaInput,
    /// Where the pointer is in the window; a drag can leave the area.
    pub at: [f32; 2],
    /// The area, `[x, y, w, h]` in the window.
    pub rect: [f32; 4],
}

/// A command a control of the document gave.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HudCommand {
    pub name: String,
    /// The number at the path of the same name when the command was given: what a slider bound
    /// with `<-> name -> name` was set to.
    pub value: Option<f64>,
}

/// One frame of a HUD on screen.
pub struct HudFrame<'a> {
    /// Seconds since the last one.
    pub dt: f32,
    /// Logical size of the window.
    pub size: [f32; 2],
    entry: &'a Entry,
}

impl HudFrame<'_> {
    /// Where an element of the document is, `[x, y, w, h]` in the window: in a scroll view, as far
    /// as it is scrolled, also out of sight.
    pub fn rect(&self, id: &str) -> Option<[f32; 4]> {
        self.entry.rect(id)
    }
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
    /// The HUD starts, pauses and ends the game itself: the host draws no bar or pause button.
    fn menu(&self) -> bool {
        false
    }
    /// What the document's `-> command` does.
    fn action(&self, _state: &RuntimeState, _command: &HudCommand) -> Option<Action> {
        None
    }
    /// The IDs of the elements that give the pointer to [`Self::area`]. One that draws nothing
    /// needs the flag `hit`.
    fn areas(&self) -> &[&str] {
        &[]
    }
    /// What the pointer does on one of [`Self::areas`].
    fn area(&self, _state: &RuntimeState, _event: &AreaEvent) -> Option<Action> {
        None
    }
    /// Something the HUD does by itself, asked once per drawn frame while its document is
    /// shown: a camera that follows the layout or turns with real time.
    fn frame(&self, _state: &RuntimeState, _view: &HudView, _frame: &HudFrame) -> Option<Action> {
        None
    }
}

/// The bound values of one HUD. Writing a value it already has changes nothing.
pub struct HudValues<'a> {
    session: &'a mut UiSession,
    scratch: &'a mut String,
    /// The control under a press.
    held: Option<&'a str>,
    fresh: bool,
    revised: bool,
    reveal: &'a mut Option<(String, String)>,
    pictures: &'a mut Vec<Picture>,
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
    /// Shows the picture `id` of the content's `ui.document.images` in what the document binds
    /// with `texture=@path` (`Image texture=@icon w=48 h=48 fit="contain"`); nothing for an ID
    /// that the content does not have, such as "".
    pub fn image(&mut self, path: &str, id: &str) {
        if let Some(picture) = self.pictures.iter_mut().find(|p| p.path == path) {
            if picture.id != id {
                id.clone_into(&mut picture.id);
            }
            return;
        }
        self.pictures.push(Picture {
            path: path.to_owned(),
            id: id.to_owned(),
            image: None,
        });
    }
    /// The value of the slider `#name <-> name -> name`. While the pointer drags it, it keeps
    /// what the pointer gives. Returns what it shows.
    pub fn slider(&mut self, name: &str, value: f64) -> f64 {
        if self.held == Some(name) {
            return self.session.state_f64(name).unwrap_or(value);
        }
        self.number(name, value);
        value
    }
    /// [`Self::fresh`], or the content was revised since the last update: texts taken from it
    /// can be different.
    pub fn revised(&self) -> bool {
        self.revised
    }

    /// The document was just built: values that never change need writing only now.
    pub fn fresh(&self) -> bool {
        self.fresh
    }
    /// Scrolls the `ScrollView` `view` so that the element `id` in it is in the middle.
    pub fn reveal(&mut self, view: &str, id: &str) {
        *self.reveal = Some((view.to_owned(), id.to_owned()));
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

/// A picture that a document shows.
struct Picture {
    path: String,
    /// Its ID in `ui.document.images`.
    id: String,
    image: Option<Arc<PreparedImage>>,
}

/// The pictures on the renderer of a session, which belongs to a device and a format.
#[derive(Default)]
struct Uploaded {
    on: Option<(wgpu::Device, wgpu::TextureFormat)>,
    images: Vec<(Arc<PreparedImage>, ResourceHandle)>,
}

struct Entry {
    /// The system's ID in the world's schedule.
    system: String,
    /// Its number among all HUDs built: a new document is another HUD.
    build: u64,
    document: String,
    session: UiSession,
    /// Commands the session gave since they were last taken.
    commands: Rc<RefCell<Vec<HudCommand>>>,
    /// The elements that give the pointer to the HUD.
    areas: Vec<String>,
    pictures: Vec<Picture>,
    uploaded: Uploaded,
    /// `Hud::update` has not run on this document yet.
    fresh: bool,
    shown: bool,
    /// The content revision `Hud::update` last ran on.
    rev: i64,
    /// Logical window size of the last layout.
    size: [f32; 2],
}

/// A press on an area.
struct AreaPress {
    system: String,
    id: String,
    button: AreaButton,
    /// Where it began and where the pointer was last, in logical pixels.
    from: [f32; 2],
    last: [f32; 2],
    /// It has gone too far to be a click.
    moved: bool,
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
    area_press: Option<AreaPress>,
    /// The system on one of whose areas the pointer is, as of its last move.
    area_hover: Option<String>,
    /// What the pointer did on the areas since the last frame, by the build of the HUD: what was
    /// done on one document means nothing on the next.
    area_events: Vec<(u64, AreaEvent)>,
    /// The last left click on an area, with the build of its HUD.
    area_click: Option<(Instant, u64, [f32; 2])>,
    /// The next release of the right and of the middle button is the HUDs' (as `owns_release`).
    owns_buttons: [bool; 2],
    builds: u64,
    failure: Option<anyhow::Error>,
    /// The part of the target the HUDs are drawn in, as `ContentHud::area`.
    pub(crate) area: Option<[u32; 4]>,
    /// The one of the last layout: pointer positions were measured in it.
    placed: Option<[u32; 4]>,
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
        let on = match self.session.screen_rect(&id) {
            Some(r) if r.w > 0.0 && r.h > 0.0 => [(x - r.x) / r.w, (y - r.y) / r.h],
            _ => [0.5; 2],
        };
        self.control(id, on)
    }

    /// Where `id` is (logical): a hidden widget has an empty rectangle, given as none.
    fn rect(&self, id: &str) -> Option<[f32; 4]> {
        let r = self.session.screen_rect(id)?;
        (r.w > 0.0 && r.h > 0.0).then_some([r.x, r.y, r.w, r.h])
    }

    fn has(&self, id: &str) -> bool {
        self.rect(id).is_some()
    }

    /// Finds what the pictures show now, and lets go of what the content no longer has.
    fn find_pictures(&mut self, images: Option<&BTreeMap<String, Arc<PreparedImage>>>) {
        for picture in &mut self.pictures {
            let image = images.and_then(|images| images.get(&picture.id));
            if picture.image.as_ref().map(Arc::as_ptr) != image.map(Arc::as_ptr) {
                picture.image = image.cloned();
            }
        }
        let session = &mut self.session;
        self.uploaded.images.retain(|(image, handle)| {
            let kept = images.is_some_and(|all| all.values().any(|i| Arc::ptr_eq(i, image)));
            if !kept {
                session.release_texture(*handle);
            }
            kept
        });
    }

    /// Uploads the pictures that are shown for the first time and binds them all.
    fn show_pictures(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
    ) {
        if self.pictures.is_empty() {
            return;
        }
        // The session makes a new renderer for another device or format.
        let same = |(on, as_): &(wgpu::Device, _)| on == device && *as_ == format;
        if !self.uploaded.on.as_ref().is_some_and(same) {
            self.uploaded.images.clear();
            self.uploaded.on = Some((device.clone(), format));
        }
        for picture in &self.pictures {
            let mut handle = 0;
            if let Some(image) = &picture.image {
                let images = &mut self.uploaded.images;
                let known = images.iter().find(|(i, _)| Arc::ptr_eq(i, image));
                handle = match known {
                    Some((_, handle)) => handle.id,
                    None => {
                        let [w, h] = image.image.size;
                        let new = self.session.upload_texture_rgba(
                            device,
                            queue,
                            format,
                            w as u32,
                            h as u32,
                            &straight_alpha(image),
                            false,
                            TextureFilter::Linear,
                        );
                        images.push((image.clone(), new));
                        new.id
                    }
                };
            }
            if self.session.state_f64(&picture.path) != Some(f64::from(handle)) {
                self.session.set_state(&picture.path, f64::from(handle));
            }
        }
    }

    /// Lays the document out, and scrolls to what the HUD asked to see.
    fn lay_out(&mut self, w: f32, h: f32, reveal: Option<(String, String)>) -> Result<()> {
        if self.session.needs_repaint() || self.size != [w, h] {
            self.session.resolve_display_list(w, h, 0.0)?;
            self.size = [w, h];
        }
        if let Some((view, id)) = reveal {
            let rects = self.rect(&view).zip(self.rect(&id));
            if let Some(([_, top, _, height], [_, y, _, h])) = rects {
                let (x, by) = self.session.scroll_offset(1, &view).unwrap_or_default();
                let y = by + y - top - (height - h) * 0.5;
                self.session.scroll_to(1, &view, x, y);
                self.session
                    .resolve_display_list(self.size[0], self.size[1], 0.0)?;
            }
        }
        Ok(())
    }

    /// The pointer at `on` (0..1) of `id` can use it.
    fn usable(&self, id: &str, on: [f32; 2]) -> bool {
        let Some(r) = self.session.screen_rect(id) else {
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
            area_press: None,
            area_hover: None,
            area_events: Vec::new(),
            area_click: None,
            owns_buttons: [false; 2],
            builds: 0,
            failure: None,
            area: None,
            placed: None,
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
        self.bring_up(runtime, runtime.huds(), view, [width, height], scale, true)
    }

    /// [`Self::prepare`] for one HUD that is not a system's (the host's own bars).
    pub(crate) fn prepare_one(
        &mut self,
        runtime: &WorldRuntime,
        (id, hud): (&str, &dyn Hud),
        view: HudView,
        size: [u32; 2],
        scale: f32,
    ) -> Result<()> {
        let one = std::iter::once((id, hud));
        self.bring_up(runtime, one, view, size, scale, true)
    }

    /// [`Self::prepare`] without the marks: enough for [`Self::frame`] to see the HUDs as this
    /// frame will show them.
    pub(crate) fn lay_out(
        &mut self,
        runtime: &WorldRuntime,
        view: HudView,
        size: [u32; 2],
        scale: f32,
    ) -> Result<()> {
        self.bring_up(runtime, runtime.huds(), view, size, scale, false)
    }

    fn bring_up<'a>(
        &mut self,
        runtime: &WorldRuntime,
        huds: impl Iterator<Item = (&'a str, &'a dyn Hud)>,
        view: HudView,
        [width, height]: [u32; 2],
        scale: f32,
        paint: bool,
    ) -> Result<()> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        if runtime.rev != self.rev {
            // A reload can start the system anew: a press made before it does nothing after.
            self.cancel();
            self.area_events.clear();
            self.rev = runtime.rev;
        }
        let world = runtime.world_instance_id();
        if world != self.world {
            // A click under way and the focus were made on the world that is gone.
            self.cancel();
            self.blur();
            self.area_events.clear();
            self.world = world;
        }
        let viewport = crate::ui_host::viewport([width, height], None, scale);
        let moved = std::mem::replace(&mut self.placed, self.area) != self.area;
        if moved || viewport.scale_factor != self.scale {
            // Where a press began and what waits were measured at the old place and scale.
            self.cancel();
            self.area_events.clear();
        }
        self.scale = viewport.scale_factor;
        let [w, h] = viewport.logical_size;
        let mut count = 0;
        let state = runtime.state();
        if paint {
            self.marks.begin(state.gameplay.as_ref(), [w, h]);
        }
        let [px, py] = self.last;
        for (system, hud) in huds {
            let fonts = self
                .fonts
                .get_or_insert_with(|| Arc::new(FontSystem::with_system_defaults()));
            if paint {
                hud.paint(
                    state,
                    &view,
                    &mut Painter {
                        marks: &mut self.marks,
                        fonts,
                        gameplay: state.gameplay.as_ref(),
                        pointer: (self.area_hover.as_deref() == Some(system))
                            .then_some([px / self.scale, py / self.scale]),
                    },
                );
            }
            let document = hud.document();
            if document.is_empty() {
                continue;
            }
            self.entry(count, system, document, hud.areas())
                .with_context(|| format!("HUD of {system}"))?;
            let pressed = self.gesture.as_deref() == Some(system);
            let entry = &mut self.entries[count];
            let mut reveal = None;
            entry.shown = hud.update(
                state,
                &view,
                &mut HudValues {
                    session: &mut entry.session,
                    scratch: &mut self.scratch,
                    held: pressed.then_some(self.pressed.id.as_str()),
                    revised: std::mem::replace(&mut entry.rev, runtime.rev) != runtime.rev
                        || entry.fresh,
                    fresh: std::mem::take(&mut entry.fresh),
                    reveal: &mut reveal,
                    pictures: &mut entry.pictures,
                },
            );
            entry.find_pictures(state.gameplay.as_ref().map(|g| &g.images));
            // Hit areas follow the values and the size at once.
            if entry.shown {
                entry.lay_out(w, h, reveal)?;
            }
            count += 1;
        }
        self.entries.truncate(count);
        let gone = |system: &String| !self.entries.iter().any(|e| e.shown && &e.system == system);
        let area = self.area_press.as_ref().map(|p| &p.system);
        if self.gesture.as_ref().is_some_and(gone) || area.is_some_and(gone) {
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
    fn entry(
        &mut self,
        at: usize,
        system: &str,
        document: Cow<'_, str>,
        areas: &[&str],
    ) -> Result<()> {
        let same = |e: &Entry| e.system == system && e.document == document;
        if self.entries.get(at).is_some_and(same) {
            return Ok(());
        }
        // The systems before this one are in place, so what is here is stale from here on.
        let gone = |on: &String| self.entries[at..].iter().any(|e| &e.system == on);
        let area = self.area_press.as_ref().map(|p| &p.system);
        if self.gesture.as_ref().is_some_and(gone) || area.is_some_and(gone) {
            self.cancel();
        }
        self.entries.truncate(at);
        self.builds += 1;
        let fonts = self
            .fonts
            .get_or_insert_with(|| Arc::new(FontSystem::with_system_defaults()));
        let commands = Rc::new(RefCell::new(Vec::new()));
        let given = commands.clone();
        let session = App::new()
            .fonts(fonts.clone())
            .load_aul(document.as_ref())
            .command("*", move |c| {
                let name = c.action.name.clone();
                let value = c.get_f64(&name);
                given.borrow_mut().push(HudCommand { name, value });
            })
            .into_session()?;
        self.entries.push(Entry {
            system: system.to_owned(),
            build: self.builds,
            document: document.into_owned(),
            session,
            commands,
            areas: areas.iter().map(|id| (*id).to_owned()).collect(),
            pictures: Vec::new(),
            uploaded: Uploaded::default(),
            fresh: true,
            shown: false,
            rev: 0,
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

    /// The area of a HUD under a point (window pixels): the HUD's place and the area's.
    fn area_at(&self, x: f32, y: f32) -> Option<(usize, usize)> {
        let at = self.at(x, y)?;
        let entry = &self.entries[at];
        let hit = (entry.session).hit_test(1, x / self.scale, y / self.scale)?;
        let area = entry.areas.iter().position(|id| *id == hit.author_id)?;
        Some((at, area))
    }

    /// Begins a press on the area under a point, if there is one.
    fn press_area(&mut self, button: AreaButton, x: f32, y: f32) -> bool {
        let Some((at, area)) = self.area_at(x, y) else {
            return false;
        };
        let from = [x / self.scale, y / self.scale];
        self.area_press = Some(AreaPress {
            system: self.entries[at].system.clone(),
            id: self.entries[at].areas[area].clone(),
            button,
            from,
            last: from,
            moved: false,
        });
        true
    }

    fn drag_area(&mut self, x: f32, y: f32) {
        let at = [x / self.scale, y / self.scale];
        let Some(press) = &mut self.area_press else {
            return;
        };
        press.moved |= (at[0] - press.from[0]).hypot(at[1] - press.from[1]) > CLICK_SLOP;
        if !press.moved {
            return;
        }
        let by = [at[0] - press.last[0], at[1] - press.last[1]];
        press.last = at;
        let (system, id, button) = (press.system.clone(), press.id.clone(), press.button);
        self.give_area(system, id, AreaInput::Drag(button, by), at);
    }

    /// Ends the press on an area with this button. `true`: there was one.
    fn release_area(&mut self, button: AreaButton, x: f32, y: f32) -> bool {
        let Some(press) = self.area_press.take_if(|p| p.button == button) else {
            return false;
        };
        let at = [x / self.scale, y / self.scale];
        // A click is let go where it began: on the area, with nothing over it.
        let on = self.area_at(x, y).map(|(entry, area)| {
            let entry = &self.entries[entry];
            (entry.build, &entry.system, &entry.areas[area])
        });
        let Some((build, ..)) = on.filter(|(_, s, i)| **s == press.system && **i == press.id)
        else {
            return true;
        };
        if press.moved {
            return true;
        }
        let AreaPress { system, id, .. } = press;
        self.give_area(system.clone(), id.clone(), AreaInput::Click(button), at);
        if button == AreaButton::Primary {
            let now = Instant::now();
            let second = self.area_click.take().is_some_and(|(when, on, from)| {
                now.duration_since(when).as_millis() <= DOUBLE_CLICK_MS
                    && on == build
                    && (at[0] - from[0]).hypot(at[1] - from[1]) <= CLICK_SLOP
            });
            if second {
                self.give_area(system, id, AreaInput::DoubleClick, at);
            } else {
                self.area_click = Some((now, build, at));
            }
        }
        true
    }

    /// Keeps an event for the next frame. Moves and wheel steps add up.
    fn give_area(&mut self, system: String, id: String, input: AreaInput, at: [f32; 2]) {
        let entry = self.entries.iter().find(|e| e.system == system);
        let Some((build, rect)) = entry.and_then(|e| Some((e.build, e.rect(&id)?))) else {
            return;
        };
        for (on, kept) in &mut self.area_events {
            if *on != build || kept.id != id {
                continue;
            }
            kept.input = match (kept.input, input) {
                (AreaInput::Drag(a, p), AreaInput::Drag(b, q)) if a == b => {
                    AreaInput::Drag(a, [p[0] + q[0], p[1] + q[1]])
                }
                (AreaInput::Wheel(a), AreaInput::Wheel(b)) => AreaInput::Wheel(a + b),
                _ => continue,
            };
            (kept.at, kept.rect) = (at, rect);
            return;
        }
        let event = AreaEvent {
            id,
            input,
            at,
            rect,
        };
        self.area_events.push((build, event));
    }

    /// The right or middle button at `(x, y)` window pixels. `true`: an area took it, and
    /// nothing else may see it.
    pub fn button(&mut self, button: AreaButton, down: bool, x: f32, y: f32) -> bool {
        if !down {
            self.release_area(button, x, y);
            return self.disown(button);
        }
        // The left button keeps what it holds.
        let free = self.area_press.is_none() && self.gesture.is_none();
        let taken = free && self.press_area(button, x, y);
        self.disown(button);
        if let Some(owns) = self.owns_button(button) {
            *owns = taken;
        }
        taken
    }

    fn owns_button(&mut self, button: AreaButton) -> Option<&mut bool> {
        match button {
            AreaButton::Primary => None,
            AreaButton::Secondary => Some(&mut self.owns_buttons[0]),
            AreaButton::Middle => Some(&mut self.owns_buttons[1]),
        }
    }

    /// The next release of this button is not the HUDs'. `true`: it was, even if what the press
    /// began was cancelled.
    pub(crate) fn disown(&mut self, button: AreaButton) -> bool {
        self.owns_button(button).is_some_and(std::mem::take)
    }

    /// The wheel at `(x, y)` window pixels, in logical pixels: an area gets it, or the scroll
    /// view under the pointer.
    pub fn wheel(&mut self, points: f32, x: f32, y: f32) -> Result<()> {
        let at = [x / self.scale, y / self.scale];
        if let Some((entry, area)) = self.area_at(x, y) {
            let entry = &self.entries[entry];
            let (system, id) = (entry.system.clone(), entry.areas[area].clone());
            self.give_area(system, id, AreaInput::Wheel(points), at);
        } else if let Some(entry) = self.at(x, y) {
            let session = &mut self.entries[entry].session;
            session.wheel_event(1, at[0], at[1], 0.0, points)?;
        }
        Ok(())
    }

    /// Drops what the pointer did and holds: something covers the HUDs.
    pub(crate) fn forget(&mut self) {
        self.cancel();
        self.blur();
        self.area_events.clear();
    }

    /// Something not the HUDs' came up over the point of the left button's release to come: a
    /// click runs nothing, while a slider keeps where it was dragged.
    pub(crate) fn cover_click(&mut self) {
        let slides = |e: &Entry| {
            Some(&e.system) == self.gesture.as_ref()
                && e.session.state_f64(&self.pressed.id).is_some()
        };
        if !self.entries.iter().any(slides) {
            self.cancel();
        }
    }

    /// As [`Self::cover_click`], for the button of a press on an area.
    pub(crate) fn cover_area(&mut self, button: AreaButton) {
        self.area_press.take_if(|p| p.button == button);
    }

    /// The HUDs are not on screen (the editor's Game tab is hidden, or nothing plays): they draw
    /// nothing and take nothing until the next [`Self::prepare`].
    pub(crate) fn hide(&mut self) {
        self.forget();
        self.entries.iter_mut().for_each(|e| e.shown = false);
        self.marks.begin(None, [1.0; 2]);
        self.drawn = false;
    }

    pub(crate) fn has_area_events(&self) -> bool {
        !self.area_events.is_empty()
    }

    /// What the pointer did on the areas since the last frame does this. Ask after
    /// [`Self::lay_out`] for this `runtime`, and run it before [`Self::frame`]: it can change
    /// what the HUDs show.
    pub fn area_actions(&mut self, runtime: &WorldRuntime) -> Vec<Action> {
        let events = std::mem::take(&mut self.area_events);
        if (runtime.world_instance_id(), runtime.rev) != (self.world, self.rev) {
            return Vec::new();
        }
        let state = runtime.state();
        let mut actions = Vec::new();
        for (system, hud) in runtime.huds() {
            let shown = |e: &&Entry| e.shown && e.system == system;
            let Some(entry) = self.entries.iter().find(shown) else {
                continue;
            };
            let own = events.iter().filter(|(on, _)| *on == entry.build);
            actions.extend(own.filter_map(|(_, event)| hud.area(state, event)));
        }
        actions
    }

    /// What the HUDs do by themselves this frame. Ask after [`Self::lay_out`] for this
    /// `runtime`.
    pub fn frame(&mut self, runtime: &WorldRuntime, view: HudView, dt: f32) -> Vec<Action> {
        if (runtime.world_instance_id(), runtime.rev) != (self.world, self.rev) {
            return Vec::new();
        }
        let state = runtime.state();
        let mut actions = Vec::new();
        for (system, hud) in runtime.huds() {
            let shown = |e: &&Entry| e.shown && e.system == system;
            let Some(entry) = self.entries.iter().find(shown) else {
                continue;
            };
            let frame = HudFrame {
                dt,
                size: entry.size,
                entry,
            };
            actions.extend(hud.frame(state, &view, &frame));
        }
        actions
    }

    /// Routes one event of the left button at `(x, y)` window pixels. `true`: a HUD took it, and
    /// nothing else may see it; with it, the command it gave and the system that gives it.
    pub fn pointer(
        &mut self,
        kind: Pointer,
        x: f32,
        y: f32,
    ) -> Result<(bool, Option<(String, HudCommand)>)> {
        match kind {
            Pointer::Move => {
                self.last = [x, y];
                self.drag_area(x, y);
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
                    self.press_area(AreaButton::Primary, x, y);
                    self.send(at, "pointerdown")?;
                }
                Ok((at.is_some(), None))
            }
            Pointer::Up => {
                let taken = std::mem::take(&mut self.owns_release);
                self.release_area(AreaButton::Primary, x, y);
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
    fn command(&mut self, at: usize) -> Option<HudCommand> {
        std::mem::take(&mut *self.entries[at].commands.borrow_mut()).pop()
    }

    /// Only the topmost HUD under the pointer shows hover.
    fn hover(&mut self) -> Result<()> {
        let [x, y] = self.last;
        let top = self.at(x, y);
        let area = self.area_at(x, y);
        self.area_hover = area.map(|(at, _)| self.entries[at].system.clone());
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
        self.area_press = None;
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
    pub fn key(&mut self, nav: Nav) -> Result<(bool, Option<(String, HudCommand)>)> {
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
        let size = [target.width(), target.height()];
        let viewport = crate::ui_host::viewport(size, self.area, scale);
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
            entry.show_pictures(device, queue, target.format());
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

    /// Tests: what the pointer did on areas since the last frame.
    #[cfg(test)]
    pub(crate) fn take_inputs(&mut self) -> Vec<AreaInput> {
        let events = std::mem::take(&mut self.area_events);
        events.into_iter().map(|(_, event)| event.input).collect()
    }

    /// Tests: the text at a path of `system`'s HUD.
    #[cfg(test)]
    pub(crate) fn text(&self, system: &str, path: &str) -> Option<String> {
        let entry = self.entries.iter().find(|e| e.system == system)?;
        entry.session.state_str(path).map(str::to_owned)
    }

    /// Where a widget of `system`'s HUD is, `[x, y, w, h]` in window pixels (tests and tools).
    pub fn rect(&self, system: &str, id: &str) -> Option<[f32; 4]> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.shown && e.system == system)?;
        Some(entry.rect(id)?.map(|v| v * self.scale))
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

    impl From<&str> for HudCommand {
        fn from(name: &str) -> Self {
            Self {
                name: name.into(),
                value: None,
            }
        }
    }

    fn click(huds: &mut PluginHuds, (x, y): (f32, f32)) -> Option<(String, HudCommand)> {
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
                match hud.action(runtime.state(), &command) {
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
            assert_eq!(enter(&mut huds).map(|c| c.name).as_deref(), Some(command));
        }
        for command in ["lock", "dodge"] {
            assert!(huds.key(Nav::BackTab).unwrap().0);
            assert_eq!(enter(&mut huds).map(|c| c.name).as_deref(), Some(command));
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
        huds.entry(0, ID, Two.document(), &[]).unwrap();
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
        assert_eq!(click(&mut huds, at).unwrap().1.name, "a");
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
        assert_eq!(huds.key(Nav::Activate).unwrap().1.unwrap().1.name, "a");
        let control = huds.control();
        set(&mut huds, true, true);
        assert!(!huds.allows(ID, &control));
        set(&mut huds, true, false);

        // Given on the press (`on press`), let go over another button.
        assert!(huds.pointer(Pointer::Down, at.0, at.1).unwrap().0);
        huds.entries[0].commands.borrow_mut().push("a".into());
        set(&mut huds, false, false);
        let (x, y) = centre(&huds, "b");
        assert_eq!(
            huds.pointer(Pointer::Up, x, y).unwrap().1.unwrap().1.name,
            "a"
        );
        assert!(!huds.allows(ID, &huds.control()), "not b's");
        set(&mut huds, true, false);

        // A key on the other button while the mouse holds this one: each keeps its own.
        assert!(huds.pointer(Pointer::Down, at.0, at.1).unwrap().0);
        for _ in 0..2 {
            assert!(huds.key(Nav::Tab).unwrap().0);
        }
        assert_eq!(huds.key(Nav::Activate).unwrap().1.unwrap().1.name, "b");
        assert_eq!(huds.control().id, "b");
        assert_eq!(
            huds.pointer(Pointer::Up, at.0, at.1)
                .unwrap()
                .1
                .unwrap()
                .1
                .name,
            "a"
        );
        assert_eq!(huds.control().id, "a");

        // Another HUD that comes up over a held button gets no click through it.
        assert!(huds.pointer(Pointer::Down, at.0, at.1).unwrap().0);
        huds.entry(1, "over", Two.document(), &[]).unwrap();
        let over = &mut huds.entries[1];
        over.session.set_state("on", true);
        over.session
            .resolve_display_list(1280.0, 720.0, 0.0)
            .unwrap();
        over.shown = true;
        assert_eq!(huds.pointer(Pointer::Up, at.0, at.1).unwrap(), (true, None));
    }

    /// A document shows the content's pictures by their IDs, each uploaded once.
    #[test]
    fn a_document_shows_pictures_of_the_content() {
        let registry = crate::installed_registry();
        let world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town"),
            &registry.authoring,
        )
        .unwrap()
        .world;
        let mut runtime = WorldRuntime::new(world, 1, registry).unwrap();
        crate::bound_ui::prepare_assets(runtime.state.gameplay.as_mut()).unwrap();
        let images = runtime.state.gameplay.unwrap().images;
        let mut huds = written(
            "use Studio

Window #root \"\" pointer_events=none:
  Row anchor=top-left offset=20,20 gap=12:
    Image #a texture=@a w=40 h=40
    Image #b texture=@b w=40 h=40
    Image #c texture=@c w=40 h=40
",
        );
        let Some((device, queue, target)) = crate::content_hud::test_target([1280, 720]) else {
            return;
        };
        let mut show = |ids: [&str; 3], images| {
            let entry = &mut huds.entries[0];
            let (mut scratch, mut reveal) = (String::new(), None);
            let mut values = HudValues {
                session: &mut entry.session,
                scratch: &mut scratch,
                held: None,
                fresh: true,
                revised: true,
                reveal: &mut reveal,
                pictures: &mut entry.pictures,
            };
            for (path, id) in ["a", "b", "c"].into_iter().zip(ids) {
                values.image(path, id);
            }
            entry.find_pictures(images);
            huds.render_or_fail(&device, &queue, &target, 1.0, 16.0);
            assert!(huds.take_failure().is_none());
            let entry = &mut huds.entries[0];
            let shown = ["a", "b", "c"].map(|path| entry.session.state_f64(path).unwrap());
            (shown, entry.uploaded.images.len())
        };
        let ([a, b, c], uploaded) = show(["tracker", "dialog", "missing"], Some(&images));
        assert!(a > 0.0 && b > 0.0 && a != b);
        assert_eq!((c, uploaded), (0.0, 2));
        // The same picture twice, and one that was there before.
        let shown = show(["dialog", "dialog", ""], Some(&images));
        assert_eq!(shown, ([b, b, 0.0], 2));
        assert_eq!(
            show(["tracker", "dialog", ""], Some(&images)).0,
            [a, b, 0.0]
        );
        // Another content has other pictures, or none.
        let mut other = images.clone();
        other.retain(|id, _| id == "dialog");
        assert_eq!(
            show(["tracker", "dialog", ""], Some(&other)),
            ([0.0, b, 0.0], 1)
        );
        assert_eq!(show(["tracker", "dialog", ""], None), ([0.0; 3], 0));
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
        huds.entry(0, ID, Covered.document(), &[]).unwrap();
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
                assert_eq!(
                    click(&mut huds, (x + 10.0, y + h / 2.0)).unwrap().1.name,
                    "a"
                );
            }
            assert_eq!(huds.allows(ID, &huds.control()), !off);
        }
    }

    /// HUDs with one document, laid out in a 1280 × 720 window.
    fn written(document: &str) -> PluginHuds {
        let mut huds = PluginHuds::default();
        huds.entry(0, ID, document.into(), &[]).unwrap();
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

    /// The FPS HUD: its menu while the game is stopped (in place of the host's bar), the status,
    /// crosshair and sentinels' health while it runs, and nothing over the console.
    #[test]
    fn the_fps_hud_has_a_menu_a_round_and_a_result() {
        use axiom_ui::DisplayCmd;
        const FPS: &str = "fps.simulate";
        let registry = crate::installed_registry();
        let world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/fps"),
            &registry.authoring,
        )
        .unwrap()
        .world;
        let mut runtime = WorldRuntime::new(world, 1, registry).unwrap();
        let mut huds = PluginHuds::default();
        let show = |huds: &mut PluginHuds, runtime: &WorldRuntime, view: HudView| {
            huds.prepare(runtime, view, 1280, 720, 1.0).unwrap();
            huds.mark_drawn();
        };
        let act = |runtime: &WorldRuntime, given: Option<(String, HudCommand)>| {
            let (system, command) = given.expect("a command");
            assert_eq!(system, FPS);
            let hud = runtime.huds().find(|(id, _)| *id == FPS).unwrap().1;
            hud.action(runtime.state(), &command).expect("an action")
        };
        let at = |huds: &PluginHuds, id: &str| {
            let [x, y, w, h] = huds.rect(FPS, id).unwrap_or_else(|| panic!("{id}"));
            assert!(
                x >= 0.0 && y >= 0.0 && x + w <= 1280.0 && y + h <= 720.0,
                "{id}"
            );
            (x + w / 2.0, y + h / 2.0)
        };
        let value = |huds: &PluginHuds, path: &str| {
            let text = huds.entries[0].session.state_str(path);
            text.unwrap().to_owned()
        };

        let stopped = HudView::default();
        show(&mut huds, &runtime, stopped);
        assert!(huds.marks.is_empty() && huds.rect(FPS, "health").is_none());
        assert_eq!(value(&huds, "start"), "ENTER SIMULATION  >");
        for (id, start) in [("start", true), ("menu_restart", false)] {
            let at = at(&huds, id);
            match act(&runtime, click(&mut huds, at)) {
                Action::Start => assert!(start, "{id}"),
                Action::Restart => assert!(!start, "{id}"),
                _ => panic!("{id}"),
            }
        }
        let exit = at(&huds, "exit");
        assert!(matches!(
            act(&runtime, click(&mut huds, exit)),
            Action::Quit
        ));

        // The host's bar is not drawn beside it, but its console is.
        let areas = |runtime: &WorldRuntime, console: bool, plugin_hud: bool| {
            let ctx = egui::Context::default();
            let mut ui = crate::ui::UiState {
                console,
                plugin_hud,
                ..Default::default()
            };
            let mut top = 0.0;
            for _ in 0..2 {
                let _ = ctx.run(Default::default(), |ctx| {
                    runtime.draw_ui(ctx, &mut ui);
                    top = ctx.available_rect().top();
                });
            }
            let window = egui::Id::new("WORLD CONSOLE / v2");
            (top, ctx.memory(|m| m.area_rect(window)).is_some())
        };
        assert_eq!(areas(&runtime, false, true), (0.0, false));
        assert_eq!(areas(&runtime, true, true), (0.0, true));

        let playing = HudView {
            playing: true,
            ..stopped
        };
        runtime.step(&ActionMap::default());
        show(&mut huds, &runtime, playing);
        assert!(huds.rect(FPS, "start").is_none() && huds.rect(FPS, "again").is_none());
        assert_eq!(value(&huds, "health"), "+  100");
        assert_eq!(value(&huds, "cleared"), "00  /  08  CLEARED");
        assert_eq!(value(&huds, "health_color"), "#e7f1f0");
        let lines = |huds: &PluginHuds| {
            let commands = huds.marks.list.commands.iter();
            commands
                .filter(|c| matches!(c, DisplayCmd::DrawLine { .. }))
                .count()
        };
        assert_eq!(lines(&huds), 4, "the crosshair");
        let (x, y) = at(&huds, "health");
        assert!(!huds.claims(x, y), "the status lets presses through");
        show(&mut huds, &runtime, stopped);
        assert_eq!(value(&huds, "start"), "RESUME SIMULATION  >");

        let console = HudView {
            console: true,
            ..playing
        };
        show(&mut huds, &runtime, console);
        assert!(!huds.shows());

        // Standing still loses the round.
        for _ in 0..120 {
            for _ in 0..120 {
                runtime.step(&ActionMap::default());
            }
            show(&mut huds, &runtime, playing);
            if huds.rect(FPS, "again").is_some() {
                break;
            }
        }
        assert_eq!(value(&huds, "verdict"), "SIGNAL LOST");
        assert_eq!(value(&huds, "health_color"), "#ffb25b");
        let again = at(&huds, "again");
        assert!(matches!(
            act(&runtime, click(&mut huds, again)),
            Action::Restart
        ));
    }

    /// The duet HUD leads from the invitation through the moves, whose buttons press what the
    /// keys do, and its marker crosses the beat bar.
    #[test]
    fn the_duet_hud_invites_begins_and_presses_moves() {
        const DUET: &str = "rhythm.play";
        let registry = crate::installed_registry();
        let world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/love-no-war"),
            &registry.authoring,
        )
        .unwrap()
        .world;
        let mut runtime = WorldRuntime::new(world, 1, registry).unwrap();
        let playing = HudView {
            playing: true,
            ..Default::default()
        };
        let mut huds = PluginHuds::default();
        let show = |huds: &mut PluginHuds, runtime: &WorldRuntime, view: HudView| {
            huds.prepare(runtime, view, 1280, 720, 1.0).unwrap();
            huds.mark_drawn();
        };
        let press = |huds: &mut PluginHuds, runtime: &mut WorldRuntime, id: &str| {
            let [x, y, w, h] = huds.rect(DUET, id).unwrap_or_else(|| panic!("{id}"));
            let (_, command) = click(huds, (x + w / 2.0, y + h / 2.0)).expect(id);
            let hud = runtime.huds().find(|(id, _)| *id == DUET).unwrap().1;
            let Some(Action::Gameplay(command)) = hud.action(runtime.state(), &command) else {
                panic!("{id}: a command")
            };
            runtime.command(&command).unwrap();
            command
        };
        // Stopped: the button is there and does nothing.
        show(&mut huds, &runtime, HudView::default());
        let [x, y, w, h] = huds.rect(DUET, "invite").unwrap();
        assert_eq!(click(&mut huds, (x + w / 2.0, y + h / 2.0)), None);

        show(&mut huds, &runtime, playing);
        assert!(huds.rect(DUET, "begin").is_none() && huds.rect(DUET, "beat").is_none());
        press(&mut huds, &mut runtime, "invite");
        show(&mut huds, &runtime, playing);
        assert!(huds.rect(DUET, "invite").is_none());
        press(&mut huds, &mut runtime, "begin");
        show(&mut huds, &runtime, playing);
        let [left, _, width, _] = huds.rect(DUET, "beat").unwrap();
        let marker = |huds: &PluginHuds| huds.rect(DUET, "marker").unwrap()[0];
        let start = marker(&huds);
        for _ in 0..600 {
            runtime.step(&ActionMap::default());
            show(&mut huds, &runtime, playing);
            if marker(&huds) > left + width * 0.5 {
                break;
            }
        }
        assert!(
            (left - 5.0..left + 1.0).contains(&start),
            "{start} from {left}"
        );
        assert!(marker(&huds) > left + width * 0.5);
        // The last button presses the last input.
        let RuntimeCommand::Call { action, args, .. } = press(&mut huds, &mut runtime, "move_2")
        else {
            panic!("a call")
        };
        let bindings = &runtime.state().compiled.source.resources["rhythm.sequence"]["moves"];
        let mut inputs: Vec<&str> = (bindings.as_object().unwrap().values())
            .map(|m| m["input"].as_str().unwrap())
            .collect();
        inputs.sort_unstable();
        inputs.dedup();
        assert_eq!(
            (action.as_str(), args["input"].as_str()),
            ("press", Some(inputs[2]))
        );
        show(&mut huds, &runtime, playing);
        press(&mut huds, &mut runtime, "stop");
        show(&mut huds, &runtime, playing);
        assert!(huds.rect(DUET, "beat").is_none() && huds.rect(DUET, "invite").is_some());
    }

    /// The content's world in play, and its HUDs brought up to date with it.
    struct Stage {
        runtime: WorldRuntime,
        huds: PluginHuds,
    }

    const PLAYING: HudView = HudView {
        playing: true,
        player: false,
        console: false,
    };

    impl Stage {
        fn new(pack: &str) -> Self {
            let registry = crate::installed_registry();
            let path = format!("{}/../../content/{pack}", env!("CARGO_MANIFEST_DIR"));
            let package = axiom_core::ContentPackage::load(path, &registry.authoring).unwrap();
            let runtime = WorldRuntime::new(package.world, 1, registry).unwrap();
            let mut stage = Self {
                runtime,
                huds: PluginHuds::default(),
            };
            stage.show();
            stage.huds.mark_drawn();
            stage
        }

        fn show(&mut self) {
            self.huds
                .prepare(&self.runtime, PLAYING, 1280, 720, 1.0)
                .unwrap();
        }

        /// One frame: the gameplay commands of the HUDs, run.
        fn frame(&mut self, dt: f32) -> Vec<(String, serde_json::Value)> {
            let size = [1280, 720];
            (self.huds.lay_out(&self.runtime, PLAYING, size, 1.0)).unwrap();
            let actions = self.huds.area_actions(&self.runtime);
            let mut calls: Vec<_> = actions.into_iter().map(|a| self.run(a)).collect();
            (self.huds.lay_out(&self.runtime, PLAYING, size, 1.0)).unwrap();
            let actions = self.huds.frame(&self.runtime, PLAYING, dt);
            calls.extend(actions.into_iter().map(|a| self.run(a)));
            self.show();
            calls
        }

        fn run(&mut self, action: Action) -> (String, serde_json::Value) {
            let Action::Gameplay(command) = action else {
                panic!("a gameplay command")
            };
            self.runtime.command(&command).unwrap();
            let RuntimeCommand::Call { action, args, .. } = command else {
                panic!("a call")
            };
            (action, args)
        }

        fn centre(&self, system: &str, id: &str) -> [f32; 2] {
            let [x, y, w, h] = self.huds.rect(system, id).unwrap_or_else(|| panic!("{id}"));
            [x + w * 0.5, y + h * 0.5]
        }

        /// Clicks a control: what it does, not run.
        fn click(&mut self, system: &str, id: &str) -> Action {
            let [x, y] = self.centre(system, id);
            let (_, command) = click(&mut self.huds, (x, y)).expect(id);
            let hud = self.runtime.huds().find(|(on, _)| *on == system).unwrap().1;
            hud.action(self.runtime.state(), &command).expect(id)
        }
    }

    const TOUR: &str = "showcase.navigate";

    /// The atlas HUD walks the tour, keeps the exhibit in sight in the catalog, gives the 3D
    /// view the room the panels leave, and edits the content with the exhibit's slider.
    #[test]
    fn the_atlas_hud_tours_and_edits() {
        let mut stage = Stage::new("effects-tour");
        let calls = stage.frame(0.0);
        assert_eq!(calls[0].0, "viewport");
        let [x, y, w, h] = stage.huds.rect(TOUR, "view").unwrap();
        assert!(x >= 250.0 && y >= 52.0 && x + w <= 1280.5 && y + h < 660.0);
        let fits = |stage: &Stage, calls: &[(String, serde_json::Value)]| {
            let given: [f32; 4] = serde_json::from_value(calls[0].1["rect"].clone()).unwrap();
            let [x, y, w, h] = stage.huds.rect(TOUR, "view").unwrap();
            let shown = [x / 1280.0, y / 720.0, w / 1280.0, h / 720.0];
            given
                .into_iter()
                .zip(shown)
                .all(|(a, b)| (a - b).abs() < 1e-4)
        };
        assert!(fits(&stage, &calls));
        assert!(stage.frame(0.0).is_empty(), "only when it changes");

        let scrolled = |stage: &Stage| {
            let session = &stage.huds.entries[0].session;
            session.scroll_offset(1, "stations").unwrap().1
        };
        assert_eq!(scrolled(&stage), 0.0);
        let [cx, cy] = stage.centre(TOUR, "catalog");
        stage.huds.wheel(-60.0, cx, cy).unwrap();
        stage.show();
        assert_eq!(scrolled(&stage), 60.0);

        let action = stage.click(TOUR, "next");
        assert_eq!(stage.run(action).0, "next");
        // The exhibit's panel is higher: the 3D view makes room in the same frame.
        let calls = stage.frame(0.0);
        assert!(stage.huds.rect(TOUR, "view").unwrap()[3] < h - 10.0);
        assert!(fits(&stage, &calls));
        assert!(stage.huds.rect(TOUR, "previous").is_some());
        // The last exhibit is far down the catalog.
        let action = stage.click(TOUR, "previous");
        stage.run(action);
        stage.show();
        let [_, top, _, height] = stage.huds.rect(TOUR, "stations").unwrap();
        let [_, y, _, h] = stage.huds.rect(TOUR, "station_35").unwrap();
        assert!(
            y >= top && y + h <= top + height + 0.5,
            "{y} in {top}+{height}"
        );

        // Metalness: 0 to 1, stored as 1.
        let action = stage.click(TOUR, "overview");
        stage.run(action);
        stage.show();
        let action = stage.click(TOUR, "station_2");
        assert_eq!(stage.run(action).1["station"], "mat/03-metalness");
        stage.show();
        let [x, y, w, h] = stage.huds.rect(TOUR, "control_0").unwrap();
        let (x, y) = (x + w * 0.25, y + h * 0.5);
        assert!(stage.huds.pointer(Pointer::Down, x, y).unwrap().0);
        stage.show();
        let shown = |stage: &Stage| {
            let entry = &stage.huds.entries[0];
            let label = entry.session.state_str("label_0").unwrap().to_owned();
            (label, entry.session.state_f64("control_0").unwrap())
        };
        let (label, held) = shown(&stage);
        assert!((0.1..0.5).contains(&held), "{held}");
        assert!(label.ends_with(&format!("{held:.2}")), "{label} at {held}");
        let (_, command) = stage.huds.pointer(Pointer::Up, x, y).unwrap();
        let command = command.unwrap().1;
        let hud = stage.runtime.huds().find(|(on, _)| *on == TOUR).unwrap().1;
        let Some(Action::Apply(edit)) = hud.action(stage.runtime.state(), &command) else {
            panic!("an edit")
        };
        let edit: serde_json::Value = serde_json::from_str(&edit).unwrap();
        assert_eq!(edit["expected_rev"], 1);
        let edit = &edit["edits"][0];
        assert_eq!(edit["field"], "/materials/metal/parameters/metalness");
        assert!((edit["value"].as_f64().unwrap() - held).abs() < 1e-3);
        // The content was not changed: the label goes back to what is stored.
        stage.show();
        assert!(shown(&stage).0.ends_with("1.00"));

        // A revision that arrives while the slider is held ends the drag: letting go sends no
        // edit made from what is gone.
        assert!(stage.huds.pointer(Pointer::Down, x, y).unwrap().0);
        stage.show();
        assert!(!shown(&stage).0.ends_with("1.00"));
        let world = stage.runtime.state().compiled.source.clone();
        stage.runtime.reconcile(world, 5).unwrap();
        stage.show();
        stage.huds.pointer(Pointer::Move, x + 9.0, y).unwrap();
        stage.show();
        assert!(shown(&stage).0.ends_with("1.00"));
        let (taken, command) = stage.huds.pointer(Pointer::Up, x + 9.0, y).unwrap();
        assert!(taken && command.is_none(), "{command:?}");
    }

    /// Dragging the atlas's 3D view turns the camera or moves it, the wheel zooms, a double
    /// click resets it, and a click on the overview map enters the exhibit there.
    #[test]
    fn the_atlas_view_takes_the_mouse() {
        let mut stage = Stage::new("effects-tour");
        stage.frame(0.0);
        let [vx, vy, vw, vh] = stage.huds.rect(TOUR, "view").unwrap();
        // A drag across the overview map moves it and enters nothing, wherever it ends.
        let [x, y] = stage.centre(TOUR, "view");
        stage.huds.pointer(Pointer::Down, x, y).unwrap();
        stage.huds.pointer(Pointer::Move, x + 120.0, y).unwrap();
        stage.huds.pointer(Pointer::Up, x + 120.0, y).unwrap();
        let calls = stage.frame(0.0);
        assert_eq!((calls.len(), calls[0].0.as_str()), (1, "view"));
        let pan = calls[0].1["pan"][0].as_f64().unwrap() as f32;
        assert!((pan - 120.0 / vw).abs() < 1e-4, "{pan}");
        assert!(stage.runtime.observation().metrics["showcase"]["active"].is_null());
        stage.run(Action::Gameplay(RuntimeCommand::Call {
            capability: "showcase".into(),
            action: "reset_view".into(),
            args: serde_json::json!({}),
        }));
        stage.frame(0.0);
        let mut entered = None;
        'map: for y in 1..8 {
            for x in 1..12 {
                let at = (vx + vw * x as f32 / 12.0, vy + vh * y as f32 / 8.0);
                assert_eq!(click(&mut stage.huds, at), None);
                let calls = stage.frame(0.0);
                if let Some((name, args)) = calls.first() {
                    // Clicks this close in time but apart in place are no double click.
                    assert_eq!(name, "focus");
                    entered = args["station"].as_str().map(str::to_owned);
                    // Look for an exhibit whose panel leaves the 3D view less room: that is
                    // known in this frame.
                    if calls.len() == 1 {
                        assert!(stage.frame(0.0).is_empty());
                        let action = stage.click(TOUR, "overview");
                        stage.run(action);
                        stage.frame(0.0);
                        continue;
                    }
                    assert_eq!(calls[1].0, "viewport");
                    let [.., h] = stage.huds.rect(TOUR, "view").unwrap();
                    assert!(h < vh);
                    let given = calls[1].1["rect"][3].as_f64().unwrap() as f32;
                    assert!((given - h / 720.0).abs() < 1e-4, "{given}");
                    break 'map;
                }
            }
        }
        let active = stage.runtime.observation().metrics["showcase"]["active"].clone();
        assert_eq!(active.as_str(), entered.as_deref());
        assert!(entered.is_some());
        assert!(stage.frame(0.0).is_empty(), "the 3D view fits already");

        let [x, y] = stage.centre(TOUR, "view");
        assert!(stage.huds.pointer(Pointer::Down, x, y).unwrap().0);
        for by in [4.0, 10.0, 30.0] {
            stage.huds.pointer(Pointer::Move, x + by, y).unwrap();
        }
        let calls = stage.frame(0.0);
        assert_eq!(calls.len(), 1, "one frame, one turn");
        let turned = calls[0].1["orbit"].as_f64().unwrap();
        assert!((turned + 30.0 * 0.008).abs() < 1e-5, "{turned}");
        // The drag goes on outside the view, and its release is no click.
        stage.huds.pointer(Pointer::Move, 5.0, 5.0).unwrap();
        assert!(stage.frame(0.0)[0].1["orbit"].as_f64().unwrap() > 0.0);
        assert!(stage.huds.pointer(Pointer::Up, 5.0, 5.0).unwrap().0);
        assert!(stage.frame(0.0).is_empty());

        assert!(stage.huds.button(AreaButton::Secondary, true, x, y));
        stage.huds.pointer(Pointer::Move, x + 0.1 * vw, y).unwrap();
        // The other button's release is not this press's.
        assert!(!stage.huds.button(AreaButton::Middle, false, x, y));
        assert!(stage.huds.button(AreaButton::Secondary, false, x, y));
        let pan = stage.frame(0.0)[0].1["pan"][0].as_f64().unwrap();
        assert!((pan - 0.1).abs() < 1e-4, "{pan}");
        let [hx, hy] = stage.centre(TOUR, "header");
        assert!(!stage.huds.button(AreaButton::Secondary, true, hx, hy));

        stage.huds.wheel(40.0, x, y).unwrap();
        stage.huds.wheel(40.0, x, y).unwrap();
        let calls = stage.frame(0.0);
        assert_eq!(calls.len(), 1);
        let zoom = calls[0].1["zoom"].as_f64().unwrap();
        assert!((zoom - (-80.0f64 * 0.0018).exp()).abs() < 1e-4, "{zoom}");

        click(&mut stage.huds, (x, y));
        assert!(stage.frame(0.0).is_empty(), "one click does nothing here");
        click(&mut stage.huds, (x, y));
        assert_eq!(stage.frame(0.0)[0].0, "reset_view");

        let action = stage.click(TOUR, "orbit");
        stage.run(action);
        stage.show();
        let turn = stage.frame(0.05)[0].1.clone();
        assert!((turn["orbit"].as_f64().unwrap() - 0.0125).abs() < 1e-6);
        assert_eq!(turn["auto"], true);

        // What was done before something covered the HUDs is dropped.
        let action = stage.click(TOUR, "orbit");
        stage.run(action);
        stage.show();
        stage.huds.wheel(40.0, x, y).unwrap();
        stage.huds.forget();
        assert!(stage.frame(0.0).is_empty());

        // However the mouse alternates, a frame gets one drag and one wheel event.
        assert!(stage.huds.button(AreaButton::Secondary, true, x, y));
        for by in [10.0, 20.0, 30.0] {
            stage.huds.pointer(Pointer::Move, x + by, y).unwrap();
            stage.huds.wheel(10.0, x, y).unwrap();
        }
        let calls = stage.frame(0.0);
        assert_eq!(calls.len(), 2);
        let pan = calls[0].1["pan"][0].as_f64().unwrap() as f32;
        assert!((pan - 30.0 / vw).abs() < 1e-4, "{pan}");
        let zoom = calls[1].1["zoom"].as_f64().unwrap();
        assert!((zoom - (-30.0f64 * 0.0018).exp()).abs() < 1e-4, "{zoom}");

        // The next exhibit comes up with the button held: neither the drag so far nor the rest
        // of it moves that one's camera, and the release is still the HUD's.
        stage.huds.pointer(Pointer::Move, x + 60.0, y).unwrap();
        stage.run(Action::Gameplay(RuntimeCommand::Call {
            capability: "showcase".into(),
            action: "next".into(),
            args: serde_json::json!({"direction": 1}),
        }));
        let quiet = |calls: Vec<(String, serde_json::Value)>| {
            assert!(
                calls.iter().all(|(name, _)| name == "viewport"),
                "{calls:?}"
            );
        };
        quiet(stage.frame(0.0));
        stage.huds.pointer(Pointer::Move, x + 90.0, y).unwrap();
        quiet(stage.frame(0.0));
        assert!(stage.huds.button(AreaButton::Secondary, false, x, y));
        assert!(!stage.huds.button(AreaButton::Secondary, false, x, y));

        // Another place (the editor's Game tab moves) or scale with a press held: where it
        // began, and what waits, mean nothing there.
        stage.frame(0.0);
        assert!(stage.huds.button(AreaButton::Middle, true, x, y));
        stage.huds.pointer(Pointer::Move, x + 40.0, y).unwrap();
        stage.huds.area = Some([30, 0, 1280, 720]);
        stage.show();
        stage.huds.pointer(Pointer::Move, x + 10.0, y).unwrap();
        assert!(stage.huds.take_inputs().is_empty());
        assert!(stage.huds.button(AreaButton::Middle, false, x, y));
        assert!(stage.huds.button(AreaButton::Middle, true, x, y));
        (stage.huds)
            .prepare(&stage.runtime, PLAYING, 2560, 1440, 2.0)
            .unwrap();
        stage.huds.pointer(Pointer::Move, x + 1.0, y).unwrap();
        assert!(stage.huds.take_inputs().is_empty());
        assert!(stage.huds.button(AreaButton::Middle, false, x, y));
    }

    /// New content under the same document: the atlas shows its texts, and the catalog stays
    /// where the player scrolled it.
    #[test]
    fn the_atlas_follows_a_content_edit() {
        let mut stage = Stage::new("effects-tour");
        let action = stage.click(TOUR, "next");
        stage.run(action);
        stage.show();
        let title = |stage: &Stage| {
            let session = &stage.huds.entries[0].session;
            session.state_str("title_0").unwrap().to_owned()
        };
        let build = stage.huds.entries[0].build;
        let old = title(&stage);
        let [cx, cy] = stage.centre(TOUR, "catalog");
        stage.huds.wheel(-60.0, cx, cy).unwrap();
        let mut world = stage.runtime.state().compiled.source.clone();
        let text = serde_json::to_string(&world.resources["showcase.tour"]).unwrap();
        let quoted = serde_json::to_string(&old).unwrap();
        assert!(text.contains(&quoted));
        let edited = text.replace(&quoted, "\"Renamed\"");
        (world.resources).insert(
            "showcase.tour".into(),
            serde_json::from_str(&edited).unwrap(),
        );
        stage.runtime = WorldRuntime::new(world, 2, crate::installed_registry()).unwrap();
        let next = serde_json::json!({"direction": 1});
        (stage.runtime)
            .command(&RuntimeCommand::Call {
                capability: "showcase".into(),
                action: "next".into(),
                args: next,
            })
            .unwrap();
        stage.show();
        assert_eq!(title(&stage), "Renamed");
        assert_eq!(stage.huds.entries[0].build, build, "the same document");
        let session = &stage.huds.entries[0].session;
        assert_eq!(session.scroll_offset(1, "stations").unwrap().1, 60.0);
    }

    /// On the minimap the left button moves the camera to the place under it, held or not, and
    /// the right one sends the selected units there. A world without a minimap takes no press.
    #[test]
    fn the_minimap_moves_the_camera_and_the_selection() {
        const RTS: &str = "rts.simulate";
        let mut stage = Stage::new("rts");
        stage.show();
        let grid = &stage.runtime.state().compiled.source.resources["rts.session"]["grid"];
        let number = |v: &serde_json::Value| v.as_f64().unwrap() as f32;
        let (cell, origin) = (
            number(&grid["cell_size"]),
            [0, 1].map(|i| number(&grid["origin"][i])),
        );
        let size = ["width", "height"].map(|side| number(&grid[side]) * cell);
        let [x, y, w, h] = stage.huds.rect(RTS, "minimap").unwrap();
        assert!((w / h - size[0] / size[1]).abs() < 0.01);
        let at = |fx: f32, fy: f32| (x + w * fx, y + h * fy);
        let place = |fx: f32, fy: f32| [origin[0] + size[0] * fx, origin[1] + size[1] * fy];
        let same = |args: &serde_json::Value, want: [f32; 2]| {
            (0..2).all(|i| (number(&args[i]) - want[i]).abs() < 0.1)
        };
        click(&mut stage.huds, at(0.5, 0.25));
        let calls = stage.frame(0.0);
        assert_eq!((calls.len(), calls[0].0.as_str()), (1, "camera"));
        assert!(same(&calls[0].1["center"], place(0.5, 0.25)));

        let (px, py) = at(0.25, 0.5);
        stage.huds.pointer(Pointer::Down, px, py).unwrap();
        let (px, py) = at(0.75, 0.5);
        stage.huds.pointer(Pointer::Move, px, py).unwrap();
        let calls = stage.frame(0.0);
        assert!(same(&calls[0].1["center"], place(0.75, 0.5)));
        stage.huds.pointer(Pointer::Up, px, py).unwrap();

        let right = |stage: &mut Stage| {
            let (px, py) = at(0.3, 0.5);
            assert!(stage.huds.button(AreaButton::Secondary, true, px, py));
            assert!(stage.huds.button(AreaButton::Secondary, false, px, py));
            stage.frame(0.0)
        };
        assert!(right(&mut stage).is_empty(), "nothing is selected");
        let select: RuntimeCommand =
            serde_json::from_str(include_str!("../../../examples/rts-select.command.json"))
                .unwrap();
        stage.runtime.command(&select).unwrap();
        let calls = right(&mut stage);
        assert_eq!(calls[0].0, "move");
        assert!(same(&calls[0].1["destination"], place(0.3, 0.5)));

        // Pressed on the edge and let go beside the map: no order.
        let (px, py) = (x + 1.0, y + h * 0.5);
        assert!(stage.huds.button(AreaButton::Secondary, true, px, py));
        assert!(stage
            .huds
            .button(AreaButton::Secondary, false, px - 3.0, py));
        assert!(stage.frame(0.0).is_empty());

        let bench = Stage::new("rts-bench");
        assert!(!bench.huds.shows());
    }

    /// With two HUDs Tab goes from the last button of one to the first of the other, and
    /// Shift+Tab the same way back, over the ends.
    #[test]
    fn tab_goes_through_two_huds_both_ways() {
        let runtime = world(|_| {});
        let mut huds = huds(&runtime, 1.0);
        let hud = runtime.huds().next().unwrap().1;
        huds.entry(1, "second", hud.document(), &[]).unwrap();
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
            (system == ID, command.name)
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
        let action = runtime
            .huds()
            .next()
            .unwrap()
            .1
            .action(runtime.state(), &command);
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
