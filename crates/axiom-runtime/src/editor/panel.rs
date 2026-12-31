//! Panels of the editor drawn by Axiom UI (plan M4b). A panel is one Axiom UI session that fills
//! its dock tab; the frames of the dock are panels too (`dock_area`). It draws into a texture of
//! its own, which egui shows as an image: so egui's floating windows and pop-ups stay above or
//! below it as they are ordered, and a panel that did not change is not drawn again. All panels
//! share one renderer and the fonts.
//!
//! While the windows are egui's, a panel gets its input through egui ([`Panel::begin`]): egui knows
//! what is on top and which widget has the keyboard.
//!
//! A frame of a panel, in [`Editor::show_panel`]: [`Panel::begin`] (input), the commands the
//! input gave ([`Panel::take`]), [`Panel::end`] (values, layout).
use super::bars::{BarRun, Values};
use super::icons::{self, Icon};
use super::rows::{self, Rows, RowsWidget};
use super::{theme, Editor};
use anyhow::{Context, Result};
use axiom_ui::{
    wgpu, ActionRef, App, AxiomWgpuRenderer, Color, FontSystem, KeyModifiers, PointerButton,
    ResourceHandle, TypedValue, UiKeyEvent, UiSession, WidgetPaintProvider,
};
use egui::{Color32, Event, ImeEvent, Key, Pos2, TextureId, Ui};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

/// The icon atlas on the panels' renderer: `icon_texture=1`.
pub(crate) const ICONS: u32 = 1;

/// The texture a panel draws into.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// How much higher than its place a bar is laid out: what it has more to show makes it higher in
/// the next frame, and its tooltips have room below it.
const SLACK: f32 = 400.0;

/// The room of the name that goes with the pointer.
const GHOST: egui::Vec2 = egui::vec2(260.0, 22.0);

/// What a panel is made of.
pub(crate) struct Spec {
    pub document: String,
    /// Widgets of the panel's own, by the kind the document names them with. `Rows` is always
    /// there ([`Panel::rows`]).
    pub widgets: Vec<(&'static str, Arc<dyn WidgetPaintProvider>)>,
}

pub(crate) type PanelItems = dyn Fn(&Editor) -> Vec<PanelItem>;

/// A menu a panel opens. The bars show it, over the whole window: a panel can be too small. It
/// closes when its panel is no longer shown.
pub(crate) struct PanelMenu {
    /// The name of the panel ([`Editor::show_panel`]).
    pub panel: &'static str,
    /// A press that closes it does not open the same one again.
    pub id: &'static str,
    /// Window points.
    pub at: Pos2,
    /// The entries as the editor is now; asked again while the menu is open. None closes it.
    pub items: Box<PanelItems>,
}

pub(crate) struct PanelItem {
    pub label: String,
    pub checked: bool,
    pub disabled: bool,
    /// Why, if there is more to say than the label does.
    pub why: &'static str,
    pub run: BarRun,
    pub shortcut: String,
    /// The submenu it is in; one with the entries beside it of the same name.
    pub group: Option<&'static str>,
    /// A line comes before it.
    pub line: bool,
}

impl PanelItem {
    pub(crate) fn new(label: impl Into<String>, run: BarRun) -> Self {
        Self {
            label: label.into(),
            checked: false,
            disabled: false,
            why: "",
            run,
            shortcut: String::new(),
            group: None,
            line: false,
        }
    }

    /// The registry command `id` as it is now.
    pub(crate) fn command(editor: &Editor, id: &'static str, label: &str) -> Self {
        let blocked = editor.command_blocked(id);
        Self {
            disabled: blocked.is_some(),
            why: blocked.unwrap_or_default(),
            shortcut: editor.shortcut_text(id),
            ..Self::new(label, BarRun::Command(id, None))
        }
    }
}

/// Pictures the host gives the panels to draw. Whoever adds one keeps it as an [`Image`]: when
/// that is dropped, its texture goes.
#[derive(Clone, Default)]
pub(crate) struct Images(Arc<Mutex<Uploads>>);

#[derive(Default)]
struct Uploads {
    last: u32,
    added: Vec<(ResourceHandle, [u32; 2], Vec<u8>)>,
    dropped: Vec<ResourceHandle>,
}

pub(crate) struct Image {
    handle: ResourceHandle,
    images: Images,
}

impl Images {
    fn uploads(&self) -> MutexGuard<'_, Uploads> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds a picture of straight RGBA; it is uploaded before the panels are drawn next.
    pub(crate) fn add(&self, size: [u32; 2], rgba: Vec<u8>) -> Image {
        let mut uploads = self.uploads();
        uploads.last += 1;
        let handle = ResourceHandle::new(ICONS + uploads.last, 1);
        drop(uploads);
        self.add_as(handle, size, rgba)
    }

    /// The same under a number of the caller's own.
    pub(crate) fn add_as(&self, handle: ResourceHandle, size: [u32; 2], rgba: Vec<u8>) -> Image {
        self.uploads().added.push((handle, size, rgba));
        Image {
            handle,
            images: self.clone(),
        }
    }

    /// The panels still have `image`: with a new device, all are gone.
    pub(crate) fn has(&self, image: &Image) -> bool {
        Arc::ptr_eq(&self.0, &image.images.0)
    }

    /// How many are to be uploaded, and to be released.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> (usize, usize) {
        let uploads = self.uploads();
        (uploads.added.len(), uploads.dropped.len())
    }

    fn apply(&self, gpu: &mut Gpu, queue: &wgpu::Queue) {
        let mut uploads = self.uploads();
        for handle in uploads.dropped.drain(..) {
            gpu.renderer.release_texture(handle);
        }
        for (handle, [w, h], rgba) in uploads.added.drain(..) {
            (gpu.renderer).upload_rgba_texture(&gpu.device, queue, handle, w, h, &rgba);
        }
    }
}

impl Image {
    pub(crate) fn handle(&self) -> ResourceHandle {
        self.handle
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        let mut uploads = self.images.uploads();
        let waits = uploads.added.iter().position(|(h, ..)| *h == self.handle);
        match waits {
            Some(at) => drop(uploads.added.swap_remove(at)),
            None => uploads.dropped.push(self.handle),
        }
    }
}

/// The editor's Axiom UI panels, by name.
#[derive(Default)]
pub(crate) struct Panels {
    fonts: Option<Arc<FontSystem>>,
    list: Vec<(&'static str, Panel)>,
    gpu: Option<Gpu>,
    images: Images,
    failure: Option<anyhow::Error>,
    /// Panels that failed: they stay empty (their commands are in the menus and the palette).
    broken: Vec<&'static str>,
}

struct Gpu {
    device: wgpu::Device,
    renderer: AxiomWgpuRenderer,
}

pub(crate) struct Panel {
    session: UiSession,
    given: Rc<RefCell<Vec<ActionRef>>>,
    rows: Arc<Mutex<Rows>>,
    scratch: String,
    scale: f32,
    /// Its place in the window, in egui points on whole pixels.
    place: egui::Rect,
    /// [`SLACK`] of a bar, 0 of a panel that fills its tab.
    slack: f32,
    /// Something else is there, over this one: what happens in it is not for this one.
    pub(super) apart: Vec<egui::Rect>,
    /// Its ground is whatever it lies on.
    pub(super) clear: bool,
    /// What of it can be seen of its place.
    seen: egui::Rect,
    /// What its controls act on: now, in the last picture, and in the one the held button went
    /// down on ([`Panel::about`]).
    subject: u64,
    drawn: u64,
    aimed: u64,
    /// Given for the picture of another subject.
    late: Vec<ActionRef>,
    /// Buttons held that went down in the panel (left, right, middle).
    held: [bool; 3],
    hovered: bool,
    /// It has the keyboard: a control of it is focused.
    keys: bool,
    /// Typed after the click that opens a field ([`Rows::fields`]), which has the keyboard from
    /// the next frame on.
    early: Vec<Event>,
    /// The keys of those this frame.
    replayed: Vec<Key>,
    /// There is no picture ([`Panel::out_of_sight`]): nothing is there to be used.
    blank: bool,
    /// The room of its last layout ([`Panel::room`]); none before the first.
    laid: [f32; 2],
    /// An input method is composing text.
    composing: bool,
    modifiers: KeyModifiers,
    revision: i64,
    /// The egui pass it was last shown in, and the layer.
    pass: u64,
    layer: egui::LayerId,
    /// Its name in egui's focus.
    id: egui::Id,
    /// Drawn this frame.
    shown: bool,
    /// The texture is behind the session.
    stale: bool,
    texture: Option<wgpu::Texture>,
    /// The texture's name in egui.
    image: Option<TextureId>,
}

impl Panels {
    pub(crate) fn with_fonts(fonts: Arc<FontSystem>) -> Self {
        Self {
            fonts: Some(fonts),
            ..Default::default()
        }
    }

    pub(super) fn fonts(&mut self) -> Arc<FontSystem> {
        #[cfg(test)]
        if self.fonts.is_none() {
            // Reading the system's fonts for every editor of every test takes minutes.
            static FONTS: std::sync::OnceLock<Arc<FontSystem>> = std::sync::OnceLock::new();
            let fonts = FONTS.get_or_init(|| Arc::new(FontSystem::with_system_defaults()));
            self.fonts = Some(fonts.clone());
        }
        self.fonts
            .get_or_insert_with(|| Arc::new(FontSystem::with_system_defaults()))
            .clone()
    }

    /// Takes the panel `name` out for a frame, made from `spec` (given the scale) when there is
    /// none for the scale of `ctx`.
    fn open(
        &mut self,
        name: &'static str,
        ctx: &egui::Context,
        spec: impl FnOnce(f32) -> Spec,
    ) -> Result<Panel> {
        let scale = ctx.pixels_per_point();
        let at = self.list.iter().position(|(n, _)| *n == name);
        let old = at.map(|at| self.list.swap_remove(at).1);
        match old {
            Some(panel) if (panel.scale - scale).abs() < 1e-3 => Ok(panel),
            old => {
                // Icons are picked for a scale: another one starts anew, in the same image.
                let mut new = Panel::new(self.fonts(), scale, spec(scale))
                    .with_context(|| format!("the {name} panel"))?;
                new.image = old.and_then(|old| old.image);
                Ok(new)
            }
        }
    }

    /// The events of this frame that are for a text field of a panel: until a press elsewhere if
    /// it has the keyboard, and from a press on one to the next elsewhere.
    pub(super) fn typed_after_a_press(&self, ctx: &egui::Context) -> Vec<Range<usize>> {
        let now = ctx.cumulative_pass_nr();
        let shown = self.list.iter().map(|(_, panel)| panel);
        let shown = shown.filter(|panel| panel.pass + 1 >= now);
        let typing = |panel: &Panel| panel.keys && panel.session.is_text_input_focused(1);
        let typing = shown.clone().any(typing);
        if !typing && presses(ctx).is_empty() {
            return vec![];
        }
        let shown: Vec<&Panel> = shown.collect();
        // The buttons each panel holds: as it does, a press while there is one counts for nothing.
        let mut held: Vec<_> = shown.iter().map(|panel| panel.held).collect();
        // Not under the lock on the input: `owns` asks the context too.
        let buttons: Vec<(usize, Pos2, usize, bool)> = ctx.input(|i| {
            let button = |(at, e): (usize, &Event)| match e {
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => Some((at, *pos, slot(*button)?.0, *pressed)),
                _ => None,
            };
            i.events.iter().enumerate().filter_map(button).collect()
        });
        let mut ranges: Vec<Range<usize>> = vec![];
        let mut from = typing.then_some(0);
        for (at, place, slot, pressed) in buttons {
            if !pressed {
                held.iter_mut().for_each(|held| held[slot] = false);
                continue;
            }
            let hit = shown.iter().position(|panel| panel.owns(ctx, place));
            if hit.is_some_and(|hit| held[hit].contains(&true)) {
                continue;
            }
            let field = hit.is_some_and(|hit| {
                held[hit][slot] = true;
                shown[hit].field_at(place) || shown[hit].opens_a_field(place)
            });
            ranges.extend(from.take().map(|from| from..at));
            from = field.then_some(at);
        }
        let end = ctx.input(|i| i.events.len());
        ranges.extend(from.map(|from| from..end));
        ranges
    }

    pub(super) fn bar_height(&self, name: &str) -> f32 {
        let panel = self.list.iter().find(|(n, _)| *n == name);
        let height = panel.map_or(0.0, |(_, panel)| panel.height("bar"));
        // One not laid out yet gets a line.
        if height > 0.0 {
            height.ceil()
        } else {
            32.0
        }
    }

    /// Where pictures for the panels are added.
    pub(crate) fn images(&self) -> &Images {
        &self.images
    }

    pub(crate) fn take_failure(&mut self) -> Option<anyhow::Error> {
        self.failure.take()
    }

    /// Whether the panel `name` was shown in the last frame of `ctx`.
    pub(crate) fn shows(&self, name: &str, ctx: &egui::Context) -> bool {
        let mut panels = self.list.iter().filter(|(n, _)| *n == name);
        panels.any(|(_, panel)| panel.pass + 1 >= ctx.cumulative_pass_nr())
    }

    /// Whether the panel `name` was shown in this pass of `ctx`.
    pub(super) fn shown_now(&self, name: &str, ctx: &egui::Context) -> bool {
        let mut panels = self.list.iter().filter(|(n, _)| *n == name);
        panels.any(|(_, panel)| panel.pass == ctx.cumulative_pass_nr())
    }

    /// Draws the panels that changed into their textures, before egui (`egui`) shows them. One
    /// that fails keeps its last picture, and the host gets the reason. Returns the draw calls.
    pub(crate) fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        egui: &mut egui_wgpu::Renderer,
    ) -> u32 {
        self.try_render(device, queue, egui).unwrap_or_else(|e| {
            self.failure = Some(e);
            0
        })
    }

    /// Another device has other textures, and another egui renderer their names.
    pub(super) fn forget_gpu(&mut self) {
        // Without one, what was added waits for it.
        if self.gpu.take().is_none() {
            return;
        }
        self.images = Images::default();
        for (_, panel) in &mut self.list {
            (panel.image, panel.texture) = (None, None);
            // What was written this frame names pictures of the old device: from the next one on.
            (panel.stale, panel.shown) = (true, false);
        }
    }

    fn try_render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        egui: &mut egui_wgpu::Renderer,
    ) -> Result<u32> {
        if self.gpu.as_ref().is_some_and(|gpu| &gpu.device != device) {
            self.forget_gpu();
        }
        if self.gpu.is_none() && self.list.iter().any(|(_, panel)| panel.shown) {
            self.gpu = Some(Gpu::new(device, queue)?);
        }
        if let Some(gpu) = &mut self.gpu {
            self.images.apply(gpu, queue);
        }
        let (mut draws, mut result) = (0, Ok(()));
        for (_, panel) in &mut self.list {
            if !std::mem::take(&mut panel.shown) {
                // A hidden panel holds no texture: its image is one pixel until it shows again.
                if let (Some(_), Some(id)) = (panel.texture.take(), panel.image) {
                    let blank = texture(device, [1, 1]).create_view(&Default::default());
                    let nearest = wgpu::FilterMode::Nearest;
                    egui.update_egui_texture_from_wgpu_texture(device, &blank, nearest, id);
                }
                continue;
            }
            let fonts = self.fonts.as_ref().context("panels have fonts")?;
            let gpu = self.gpu.as_mut().context("made above")?;
            match panel.render(gpu, queue, fonts, egui) {
                Ok(calls) => draws += calls,
                Err(error) => result = Err(error),
            }
        }
        result.map(|()| draws)
    }
}

/// What has panels and windows: the editor, or a Play window without one.
pub(crate) trait Host: Sized {
    fn panels(&mut self) -> &mut Panels;
    fn windows(&mut self) -> &mut super::window::Windows;
    /// A panel cannot be shown, and will not be tried again.
    fn failed(&mut self, error: anyhow::Error);
}

impl Host for Editor {
    fn panels(&mut self) -> &mut Panels {
        &mut self.panels
    }

    fn windows(&mut self) -> &mut super::window::Windows {
        &mut self.windows
    }

    fn failed(&mut self, error: anyhow::Error) {
        self.problem(&error);
    }
}

/// Shows the panel `name` in the rest of `ui`: `frame` runs it. One that fails is reported
/// once and stays empty.
pub(super) fn show_panel<H: Host>(
    host: &mut H,
    ui: &mut Ui,
    name: &'static str,
    spec: impl FnOnce(f32) -> Spec,
    frame: impl FnOnce(&mut H, &mut Ui, &mut Panel) -> Result<()>,
) {
    if host.panels().broken.contains(&name) {
        return;
    }
    let result = (host.panels())
        .open(name, ui.ctx(), spec)
        .and_then(|mut panel| {
            let result = frame(host, ui, &mut panel);
            host.panels().list.push((name, panel));
            result
        });
    if let Err(error) = result {
        host.panels().broken.push(name);
        host.failed(error);
    }
}

impl Editor {
    /// [`show_panel`] in the rest of `ui`.
    pub(super) fn show_panel(
        &mut self,
        ui: &mut Ui,
        name: &'static str,
        spec: impl FnOnce(f32) -> Spec,
        frame: impl FnOnce(&mut Self, &mut Ui, &mut Panel) -> Result<()>,
    ) {
        show_panel(self, ui, name, spec, frame);
    }

    /// What was picked in the menu `menu` of a panel.
    pub(super) fn take_pick(&mut self, menu: &str) -> Option<String> {
        let pick = self.panel_pick.take_if(|(m, _)| *m == menu);
        pick.map(|(_, value)| value)
    }

    /// Shows the panel `name` across `ui`, as high as its control `bar`: the controls above or
    /// below a part of the tab that is still egui's.
    pub(super) fn show_bar(
        &mut self,
        ui: &mut Ui,
        name: &'static str,
        spec: impl FnOnce(f32) -> Spec,
        frame: impl FnOnce(&mut Self, &mut Ui, &mut Panel) -> Result<()>,
    ) {
        let before = self.panels.bar_height(name);
        let size = egui::vec2(ui.available_width(), before);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        self.show_bar_at(ui, [rect, ui.clip_rect()], name, spec, frame);
    }

    /// The same at `place`, seen through `clip`; the caller keeps `Panels::bar_height` free.
    pub(super) fn show_bar_at(
        &mut self,
        ui: &mut Ui,
        [place, clip]: [egui::Rect; 2],
        name: &'static str,
        spec: impl FnOnce(f32) -> Spec,
        frame: impl FnOnce(&mut Self, &mut Ui, &mut Panel) -> Result<()>,
    ) {
        let before = self.panels.bar_height(name);
        let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(place));
        inside.set_clip_rect(clip);
        self.show_panel(&mut inside, name, spec, |editor, ui, panel| {
            panel.slack = SLACK;
            frame(editor, ui, panel)
        });
        if self.panels.bar_height(name) != before {
            ui.ctx().request_repaint();
        }
    }
}

impl Editor {
    /// Shows what was drawn over a view, at its place; the pointer goes through it.
    pub(super) fn show_sketch(
        &mut self,
        ui: &mut Ui,
        name: &'static str,
        cell: &super::canvas::CanvasCell,
        sketch: super::canvas::Sketch,
    ) {
        let area = sketch.area();
        let changed = cell.show(sketch);
        let spec = |_| Spec {
            document: "use Studio\n\nWindow #root \"\":\n  Board #canvas fill\n".into(),
            widgets: vec![("Board", cell.widget())],
        };
        self.show_panel(ui, name, spec, |_, ui, panel| {
            panel.clear = true;
            panel.look_at(ui, area);
            panel.take();
            if changed {
                panel.redraw();
            }
            panel.end(ui, None, |_| {})
        });
    }
}

impl Gpu {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Self> {
        let mut renderer = AxiomWgpuRenderer::new(device, queue, FORMAT);
        let (rgba, w, h) = icons::atlas()?;
        let handle = ResourceHandle::new(ICONS, 1);
        renderer.upload_rgba_texture(device, queue, handle, w, h, &rgba);
        Ok(Self {
            device: device.clone(),
            renderer,
        })
    }
}

fn texture(device: &wgpu::Device, [width, height]: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("editor panel"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// The properties of an icon in a document for `scale`.
pub(super) fn icon(icon: Icon, size: f32, scale: f32) -> String {
    let [x, y, w, h] = icons::texels(icon, size * scale);
    format!("icon_texture={ICONS} icon_uv=\"{x},{y},{w},{h}\" icon_size={size}")
}

/// A button's properties for `icon` behind its text.
pub(super) fn right_icon(what: Icon, size: f32, scale: f32) -> String {
    icon(what, size, scale).replace("icon_", "right_icon_")
}

impl Panel {
    fn new(fonts: Arc<FontSystem>, scale: f32, spec: Spec) -> Result<Self> {
        let given = Rc::new(RefCell::new(Vec::new()));
        let commands = given.clone();
        let rows = Arc::new(Mutex::new(Rows::new(scale)));
        let mut app = App::new()
            .fonts(fonts)
            .register_widget("Rows", Arc::new(RowsWidget(rows.clone())))
            .command("*", move |c| commands.borrow_mut().push(c.action.clone()));
        for (kind, widget) in spec.widgets {
            app = app.register_widget(kind, widget);
        }
        Ok(Self {
            session: app.load_aul(spec.document).into_session()?,
            given,
            rows,
            scratch: String::new(),
            scale,
            place: egui::Rect::NOTHING,
            slack: 0.0,
            seen: egui::Rect::NOTHING,
            apart: vec![],
            clear: false,
            subject: 0,
            drawn: 0,
            aimed: 0,
            late: vec![],
            held: [false; 3],
            hovered: false,
            keys: false,
            early: vec![],
            replayed: vec![],
            blank: false,
            laid: [0.0; 2],
            composing: false,
            modifiers: KeyModifiers::default(),
            revision: 0,
            pass: 0,
            layer: egui::LayerId::background(),
            id: egui::Id::NULL,
            shown: false,
            stale: true,
            texture: None,
            image: None,
        })
    }

    pub(crate) fn session(&mut self) -> &mut UiSession {
        &mut self.session
    }

    pub(super) fn values(&mut self) -> Values<'_> {
        Values::new(&mut self.session, &mut self.scratch)
    }

    /// The rows of the panel's `Rows` widget.
    pub(crate) fn rows(&self) -> MutexGuard<'_, Rows> {
        self.rows.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The place of a control in the window (egui points), also in something scrolled.
    pub(crate) fn rect(&self, id: &str) -> Option<egui::Rect> {
        let r = self.session.screen_rect(id)?;
        let at = self.place.min + egui::vec2(r.x, r.y);
        (r.w > 0.0 && r.h > 0.0).then(|| egui::Rect::from_min_size(at, egui::vec2(r.w, r.h)))
    }

    /// Where the text `label` is drawn in the window, each time: the items of a `for` have no
    /// ID of their own.
    #[cfg(test)]
    pub(super) fn text_places(&mut self, label: &str) -> Result<Vec<egui::Rect>> {
        use axiom_ui::DisplayCmd as C;
        fn walk(commands: &[C], label: &str, out: &mut Vec<Pos2>) {
            for command in commands {
                match command {
                    C::Group { children, .. }
                    | C::Clip { children, .. }
                    | C::Layer { children, .. } => walk(children, label, out),
                    C::DrawGlyphRun { text, x, y, .. } if text == label => {
                        out.push(egui::pos2(*x, *y));
                    }
                    _ => {}
                }
            }
        }
        self.lay_out()?;
        let mut places = vec![];
        let [w, h] = self.room();
        let list = self.session.resolve_display_list_ref(w, h, 0.0)?;
        walk(&list.commands, label, &mut places);
        let to = self.place.min.to_vec2();
        let rect = |at: Pos2| egui::Rect::from_center_size(at + to, egui::Vec2::splat(4.0));
        Ok(places.into_iter().map(rect).collect())
    }

    /// The place of row `row` of the widget `id` in the window, if it is on screen.
    #[cfg(test)]
    pub(crate) fn row_rect(&self, id: &str, row: usize) -> Option<egui::Rect> {
        let r = self.rows().place(self.session.layout_rect(id)?, row)?;
        let at = self.place.min + egui::vec2(r.x, r.y);
        Some(egui::Rect::from_min_size(at, egui::vec2(r.w, r.h)).intersect(self.rect(id)?))
    }

    /// The place in the window of a part of the widget `id`, from the widget's own.
    #[cfg(test)]
    pub(crate) fn place_of(
        &self,
        id: &str,
        part: impl FnOnce(axiom_ui::Rect) -> Option<axiom_ui::Rect>,
    ) -> Option<egui::Rect> {
        let r = part(self.session.layout_rect(id)?)?;
        let at = self.place.min + egui::vec2(r.x, r.y);
        let part = egui::Rect::from_min_size(at, egui::vec2(r.w, r.h));
        Some(part.intersect(self.rect(id)?)).filter(|part| part.is_positive())
    }

    /// The height the last layout gave the control `id`.
    pub(crate) fn height(&self, id: &str) -> f32 {
        self.session.layout_rect(id).map_or(0.0, |r| r.h.max(0.0))
    }

    /// The size the last layout gave the control `id`.
    pub(crate) fn size(&self, id: &str) -> egui::Vec2 {
        let size = |r: axiom_ui::Rect| egui::vec2(r.w.max(0.0), r.h.max(0.0));
        self.session.layout_rect(id).map_or(egui::Vec2::ZERO, size)
    }

    /// The host changed what a widget draws without changing a property of it.
    pub(crate) fn redraw(&mut self) {
        self.revision += 1;
        // Any value the host writes has the session paint again.
        self.session.set_state("panel.revision", self.revision);
    }

    /// What the panel's controls act on now (a hash), if that can change without the panel; said
    /// before [`Panel::begin`]. A control does nothing for the picture of another subject, also
    /// when it was pressed there and let go now. [`Panel::drew`] says what the picture shows.
    pub(crate) fn about(&mut self, subject: u64) {
        self.subject = subject;
        if self.pass == 0 {
            // No picture yet.
            self.drawn = subject;
        }
    }

    /// Said after [`Panel::end`].
    pub(crate) fn drew(&mut self, subject: u64) {
        (self.subject, self.drawn) = (subject, subject);
    }

    /// The commands the input gave.
    pub(crate) fn take(&mut self) -> Vec<ActionRef> {
        self.late.clear();
        std::mem::take(&mut *self.given.borrow_mut())
    }

    /// Of the commands for the picture of another subject ([`Panel::about`]), the ones that
    /// are not about it; asked before [`Panel::take`].
    pub(crate) fn take_late(&mut self, names: &[&str]) -> Vec<ActionRef> {
        self.late.retain(|a| names.contains(&a.name.as_str()));
        std::mem::take(&mut self.late)
    }

    /// Puts the panel at `room`. Without [`Panel::begin`] it is only looked at: the pointer is
    /// for what is behind it.
    pub(crate) fn look_at(&mut self, ui: &Ui, room: egui::Rect) {
        let scale = self.scale;
        // On whole pixels: the image is shown one to one.
        let min = room.min.to_vec2() * scale;
        let max = room.max.to_vec2() * scale;
        let (min, max) = (min.ceil() / scale, max.floor() / scale);
        self.place = egui::Rect::from_min_max(min.to_pos2(), max.max(min).to_pos2());
        self.seen = self.place.intersect(ui.clip_rect());
    }

    /// Takes the rest of `ui` for the panel and gives the session its input.
    pub(crate) fn begin(&mut self, ui: &mut Ui) -> Result<()> {
        let room = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(room, egui::Sense::click_and_drag());
        self.look_at(ui, room);
        let pass = ui.ctx().cumulative_pass_nr();
        if std::mem::replace(&mut self.pass, pass) + 1 < pass {
            // It was hidden: whatever was held or focused then is not any more.
            self.release();
            self.leave();
            response.surrender_focus();
        }
        (self.layer, self.id) = (response.layer_id, response.id);
        // Its parts are about to be elsewhere, or gone: what was pressed or dragged ends.
        if self.holds() && self.laid != self.room() {
            self.release();
        }
        self.input(ui, &response)
    }

    /// Whether what happens at `at` is for the panel: it is there, and nothing over it.
    pub(super) fn owns(&self, ctx: &egui::Context, at: Pos2) -> bool {
        !self.is_apart(at) && self.clear(ctx, at)
    }

    /// `at` is in one of [`Self::apart`].
    pub(super) fn is_apart(&self, at: Pos2) -> bool {
        self.apart.iter().any(|r| r.contains(at))
    }

    /// Nothing but [`Self::apart`] is over the panel at `at`.
    fn clear(&self, ctx: &egui::Context, at: Pos2) -> bool {
        let top = ctx.layer_id_at(at);
        let background = self.layer.order == egui::Order::Background;
        !self.blank && self.seen.contains(at) && top.map_or(background, |top| top == self.layer)
    }

    /// A text field is at a place of the window.
    fn field_at(&self, at: Pos2) -> bool {
        let [x, y] = self.local(at);
        let hit = self.session.hit_test(1, x, y);
        hit.is_some_and(|hit| matches!(&*hit.kind, "Input" | "NumberInput" | "TextArea"))
    }

    fn is_number(&self, id: &str) -> bool {
        let place = self.session.screen_rect(id);
        let middle = place.map(|r| (r.x + r.w * 0.5, r.y + r.h * 0.5));
        let hit = middle.and_then(|(x, y)| self.session.hit_test(1, x, y));
        hit.is_some_and(|hit| &*hit.kind == "NumberInput")
    }

    /// A click there opens one ([`Rows::fields`]).
    fn opens_a_field(&self, at: Pos2) -> bool {
        self.rows().fields && self.rect("rows").is_some_and(|r| r.contains(at))
    }

    /// A mouse button is held that went down on the panel.
    pub(crate) fn holds(&self) -> bool {
        self.held != [false; 3]
    }

    /// Gives the keyboard to the control `id`, which was laid out.
    /// It starts anew: what was typed into it for another subject cannot be brought back in it.
    pub(crate) fn focus(&mut self, ctx: &egui::Context, id: &str) {
        self.start_anew(id);
        let pass = ctx.cumulative_pass_nr();
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(TYPING), pass));
        ctx.memory_mut(|m| m.request_focus(self.id));
        self.keys = true;
        self.session.set_focus(1, Some(id), false);
    }

    /// The text field `id` is for another subject now: nothing typed for the one before can be
    /// brought back in it.
    pub(crate) fn start_anew(&mut self, id: &str) {
        self.session.reset_edit_state(1, id);
    }

    /// Marks all of the text in the field `id`, which has just started anew.
    pub(crate) fn select_all(&mut self, id: &str) {
        self.set_widget(id, "sel_anchor", TypedValue::Int(0));
    }

    /// A value the widget `id` keeps to itself: whether it is open.
    pub(crate) fn widget(&self, id: &str, key: &str) -> Option<&TypedValue> {
        let engine = &self.session.engine;
        let id = engine.instance_id_by_author(id)?;
        engine.instances.state(&id)?.get(key)
    }

    pub(crate) fn set_widget(&mut self, id: &str, key: &str, value: TypedValue) {
        let engine = &mut self.session.engine;
        let state = engine.instance_id_by_author(id);
        if let Some(state) = state.and_then(|id| engine.instances.state_mut(&id)) {
            state.insert(key.to_owned(), value);
            engine.mark_dirty_paint();
        }
    }

    /// A key went down for the panel, also one typed before the field it is for was open.
    pub(crate) fn pressed(&self, ui: &Ui, key: Key) -> bool {
        self.replayed.contains(&key) || ui.input(|i| i.key_pressed(key))
    }

    /// The control `id` has the keyboard.
    pub(crate) fn has_focus(&self, id: &str) -> bool {
        self.keys && self.session.focused_id(1) == Some(id)
    }

    /// Ends every press without a click.
    fn release(&mut self) {
        if std::mem::take(&mut self.held) != [false; 3] {
            self.session.cancel_pointer_on_surface(1);
        }
        // The widget hears of a cancelled press only while the pointer is on it.
        self.rows().release();
    }

    /// An input method shows `text`, not yet written, in the field; empty: it is done.
    fn compose(&mut self, text: &str) {
        self.composing = !text.is_empty();
        self.session.ime_preedit(1, text, None);
    }

    /// The keyboard is no longer the panel's.
    fn leave(&mut self) {
        self.compose("");
        self.early.clear();
        if std::mem::take(&mut self.keys) {
            self.session.set_focus(1, None, false);
        }
    }

    fn input(&mut self, ui: &Ui, response: &egui::Response) -> Result<()> {
        let ctx = ui.ctx();
        let at = ctx.input(|i| i.pointer.latest_pos());
        let apart = at.is_some_and(|at| self.is_apart(at));
        let over = response.contains_pointer() && !self.blank && !apart;
        let had = self.keys;
        if !response.has_focus() {
            // Escape: egui took the keyboard before the panel hears of the key. A number that
            // was typed is not written then, as it is by going elsewhere.
            let id = self.session.focused_id(1).filter(|_| self.keys);
            let id = id.filter(|_| ctx.input(|i| i.key_pressed(Key::Escape)));
            if let Some(id) = id.filter(|id| self.is_number(id)).map(str::to_owned) {
                self.start_anew(&id);
            }
            self.leave();
        } else {
            self.keys = true;
            // Tab and the arrows move in the panel; Escape leaves it.
            let filter = egui::EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: false,
            };
            ctx.memory_mut(|m| m.set_focus_lock_filter(response.id, filter));
        }
        // The pointer can be elsewhere by the end of the frame.
        let pressed = over && ctx.input(|i| i.pointer.any_pressed())
            || presses(ctx).into_iter().any(|at| self.owns(ctx, at));
        let left = self.keys && ctx.input(|i| i.pointer.any_pressed());
        let busy = over || pressed || left || self.hovered || self.held.contains(&true);
        // The Tab that brought the keyboard here is not for the panel's controls. A press can
        // give a field the keyboard for what comes after it in the same frame.
        let arrived = self.keys && !had;
        let keys = !arrived && (self.keys || pressed);
        // Nothing is copied while the pointer is elsewhere.
        let mut events = std::mem::take(&mut self.early);
        self.replayed.clear();
        self.replayed.extend(events.iter().filter_map(|e| match e {
            Event::Key {
                key, pressed: true, ..
            } => Some(*key),
            _ => None,
        }));
        ctx.input(|i| {
            let wanted = |e: &&Event| match e {
                Event::PointerMoved(_)
                | Event::PointerButton { .. }
                | Event::PointerGone
                | Event::WindowFocused(false)
                | Event::MouseWheel { .. } => busy,
                Event::Copy
                | Event::Cut
                | Event::Paste(_)
                | Event::Text(_)
                | Event::Key { .. }
                | Event::Ime(_) => keys,
                _ => false,
            };
            events.extend(i.events.iter().filter(wanted).cloned());
        });
        if busy || keys {
            let modifiers = modifiers(ctx.input(|i| i.modifiers));
            if modifiers != self.modifiers {
                self.modifiers = modifiers;
                self.session.set_modifiers(1, modifiers);
            }
        }
        if arrived {
            // On to its first control.
            self.key("Tab")?;
        }
        for event in &events {
            let typed = matches!(
                event,
                Event::Text(_)
                    | Event::Key { .. }
                    | Event::Paste(_)
                    | Event::Copy
                    | Event::Cut
                    | Event::Ime(_)
            );
            if typed && !self.keys {
                let opens = self.rows().fields && self.rows().clicked();
                self.early.extend(opens.then(|| event.clone()));
                continue;
            }
            let before = self.given.borrow().len();
            let release = matches!(event, Event::PointerButton { pressed: false, .. });
            self.event(ctx, response, over, event)?;
            if self.drawn != self.subject || (release && self.aimed != self.subject) {
                self.late.extend(self.given.borrow_mut().drain(before..));
            }
        }
        if self.holds() && !ctx.input(|i| i.pointer.any_down()) {
            // Released while the panel was hidden.
            self.release();
        }
        if self.hovered && !over && !self.held.contains(&true) {
            // Something is over the panel, or the pointer left: hover ends.
            self.pointer("pointermove", PointerButton::Left, None)?;
        }
        self.hovered = over;
        if over || self.held.contains(&true) {
            ctx.set_cursor_icon(cursor(self.session.current_cursor_icon(1)));
        }
        if self.keys && self.session.is_text_input_focused(1) {
            let pass = ctx.cumulative_pass_nr();
            ctx.data_mut(|d| d.insert_temp(egui::Id::new(TYPING), pass));
            // Lets the system's input method work, and puts its window at the caret.
            let field = self.session.focused_id(1).map(str::to_owned);
            let caret = self.session.ime_cursor_area(1);
            if let (Some(rect), Some(caret)) = (field.and_then(|id| self.rect(&id)), caret) {
                let min = self.global([caret.x, caret.y]);
                let cursor_rect = egui::Rect::from_min_size(min, egui::vec2(caret.w, caret.h));
                ctx.output_mut(|o| o.ime = Some(egui::output::IMEOutput { rect, cursor_rect }));
            }
        }
        Ok(())
    }

    fn event(
        &mut self,
        ctx: &egui::Context,
        response: &egui::Response,
        over: bool,
        event: &Event,
    ) -> Result<()> {
        match event {
            Event::PointerMoved(at) if over || self.held.contains(&true) => {
                self.pointer("pointermove", PointerButton::Left, Some(*at))?;
            }
            Event::PointerButton {
                pos,
                button,
                pressed,
                ..
            } => {
                let Some((slot, button)) = slot(*button) else {
                    return Ok(());
                };
                if *pressed {
                    // Where the pointer still is, egui has the last word.
                    let still = ctx.input(|i| i.pointer.latest_pos()) == Some(*pos);
                    if !self.owns(ctx, *pos) || (still && !over) {
                        // What is typed after it is not for the panel.
                        if self.keys {
                            response.surrender_focus();
                            self.leave();
                        }
                        return Ok(());
                    }
                    // One at a time: what the editor's own widgets do with a press goes by it.
                    if self.holds() {
                        return Ok(());
                    }
                    // What was typed for a field that the last click opened is not for the next.
                    self.early.clear();
                    self.held[slot] = true;
                    self.aimed = self.drawn;
                    self.pointer("pointerdown", button, Some(*pos))?;
                    // A field takes the keyboard, anything else leaves it to the shortcuts.
                    let field = self.session.is_text_input_focused(1);
                    if field {
                        response.request_focus();
                    } else if self.keys {
                        response.surrender_focus();
                    }
                    self.keys = field;
                } else if self.held[slot] && self.place.contains(*pos) && {
                    let still = ctx.input(|i| i.pointer.latest_pos()) == Some(*pos);
                    let apart = self.is_apart(*pos);
                    !self.clear(ctx, *pos) || (still && !over && !apart)
                } {
                    // Something came over the panel meanwhile.
                    self.release();
                } else if std::mem::take(&mut self.held[slot]) {
                    self.pointer("pointerup", button, Some(*pos))?;
                }
            }
            Event::PointerGone | Event::WindowFocused(false) => self.release(),
            Event::MouseWheel { unit, delta, .. } if over => {
                let step = match unit {
                    egui::MouseWheelUnit::Point => 1.0,
                    egui::MouseWheelUnit::Line => ctx.options(|o| o.line_scroll_speed),
                    egui::MouseWheelUnit::Page => self.place.height(),
                };
                if let Some(at) = ctx.input(|i| i.pointer.hover_pos()) {
                    let ([x, y], d) = (self.local(at), *delta * step);
                    self.session.wheel_event(1, x, y, d.x, d.y)?;
                }
            }
            Event::Copy => self.copy(ctx, "c")?,
            Event::Cut => self.copy(ctx, "x")?,
            Event::Paste(text) => {
                let _ = self.session.clipboard.set_text(text.clone());
                self.command_key("v")?;
            }
            Event::Text(text) if !self.composing => {
                self.session.text_input_on_surface(1, text)?;
            }
            Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers: held,
                ..
            } if !self.composing => {
                let mut event = UiKeyEvent::press(key_name(*key));
                event.modifiers = modifiers(*held);
                event.repeat = *repeat;
                self.session.key_event_on_surface(1, &event)?;
            }
            Event::Ime(ImeEvent::Commit(text)) => {
                self.compose("");
                self.session.text_input_on_surface(1, text)?;
            }
            Event::Ime(ImeEvent::Preedit(text)) => self.compose(text),
            Event::Ime(ImeEvent::Disabled) => self.compose(""),
            _ => {}
        }
        Ok(())
    }

    /// Where a place in the panel is in the window.
    pub(crate) fn global(&self, at: [f32; 2]) -> Pos2 {
        self.place.min + egui::Vec2::from(at)
    }

    fn local(&self, at: Pos2) -> [f32; 2] {
        (at - self.place.min).into()
    }

    /// `None`: nowhere in the panel.
    fn pointer(&mut self, kind: &str, button: PointerButton, at: Option<Pos2>) -> Result<()> {
        let [x, y] = at.map_or([-1.0; 2], |at| self.local(at));
        self.session.pointer_event(1, kind, button, x, y)?;
        Ok(())
    }

    fn key(&mut self, name: &str) -> Result<()> {
        self.session
            .key_event_on_surface(1, &UiKeyEvent::press(name))?;
        Ok(())
    }

    fn command_key(&mut self, name: &str) -> Result<()> {
        let mut event = UiKeyEvent::press(name);
        event.modifiers.ctrl = true;
        self.session.key_event_on_surface(1, &event)?;
        Ok(())
    }

    fn copy(&mut self, ctx: &egui::Context, key: &str) -> Result<()> {
        // The session has a clipboard of its own: what the key puts there goes to the system's.
        let _ = self.session.clipboard.set_text(String::new());
        self.command_key(key)?;
        let text = self.session.clipboard.get_text();
        if !text.is_empty() {
            ctx.copy_text(text);
        }
        Ok(())
    }

    /// Brings the panel up to date and shows it. `write` writes the values; it is called again
    /// if that changed the size of the widget `list`, whose content depends on it.
    pub(crate) fn end(
        &mut self,
        ui: &Ui,
        list: Option<&str>,
        mut write: impl FnMut(&mut Self),
    ) -> Result<()> {
        let now = ui.input(|i| (i.time * 1000.0) as u64);
        self.session.tick_time(1, now);
        self.shown = self.place.width() >= 1.0 && self.place.height() >= 1.0;
        if !self.shown {
            self.out_of_sight(ui);
            return Ok(());
        }
        for _ in 0..3 {
            let before = list.map(|id| self.size(id));
            write(self);
            self.stale |= self.session.needs_redraw();
            self.lay_out()?;
            if list.map(|id| self.size(id)) == before {
                break;
            }
        }
        self.blank = false;
        // A field that went away, or was scrolled out of sight, takes no more keys: they are the
        // editor's again.
        let typed = self.session.focused_id(1).filter(|_| self.keys);
        if typed.is_some_and(|id| self.session.engine.visible_rect(id).is_none()) {
            ui.memory_mut(|m| m.surrender_focus(self.id));
            self.leave();
        }
        if self.session.needs_redraw() {
            // An animation, or a tooltip about to show.
            self.stale = true;
            ui.ctx().request_repaint();
        }
        if let Some(image) = self.image {
            let [_, all] = self.pixels(f32::INFINITY);
            let part = self.pixels(0.0)[1] as f32 / all as f32;
            let uv = |from: f32, to: f32| egui::Rect::from_x_y_ranges(0.0..=1.0, from..=to);
            (ui.painter()).image(image, self.place, uv(0.0, part), Color32::WHITE);
            if part < 1.0 {
                // A tooltip hangs out of the bar.
                let size = egui::vec2(self.place.width(), self.slack);
                let below = egui::Rect::from_min_size(self.place.left_bottom(), size);
                let layer = egui::LayerId::new(egui::Order::Tooltip, ui.id().with("tip"));
                let painter = ui.ctx().layer_painter(layer);
                painter.image(image, below, uv(part, 1.0), Color32::WHITE);
            }
        } else {
            // The first frame makes the image.
            ui.ctx().request_repaint();
        }
        Ok(())
    }

    /// There is no picture: what is pressed or typed until there is one again is not for it, nor
    /// is the release of a button held now.
    fn out_of_sight(&mut self, ui: &Ui) {
        self.blank = true;
        self.release();
        if self.keys {
            ui.memory_mut(|m| m.surrender_focus(self.id));
        }
        self.leave();
    }

    fn lay_out(&mut self) -> Result<()> {
        let [w, h] = self.room();
        self.laid = [w, h];
        self.session.resolve_display_list_ref(w, h, 0.0)?;
        Ok(())
    }

    /// How wide it is.
    pub(crate) fn width(&self) -> f32 {
        self.place.width()
    }

    /// The size it is laid out in.
    fn room(&self) -> [f32; 2] {
        [self.place.width(), self.place.height() + self.slack]
    }

    /// The size of its texture: a bar with a tooltip has up to `more` of the slack too.
    fn pixels(&self, more: f32) -> [u32; 2] {
        let mut size = self.place.size();
        if self.slack > 0.0 && self.session.active_tooltip(1).is_some() {
            size.y += self.slack.min(more);
        }
        [size.x, size.y].map(|v| (v * self.scale).round() as u32)
    }

    fn render(
        &mut self,
        gpu: &mut Gpu,
        queue: &wgpu::Queue,
        fonts: &FontSystem,
        egui: &mut egui_wgpu::Renderer,
    ) -> Result<u32> {
        let logical = self.room();
        let limit = gpu.device.limits().max_texture_dimension_2d;
        let size = self.pixels(f32::INFINITY).map(|v| v.clamp(1, limit));
        let fits = |t: &wgpu::Texture| [t.width(), t.height()] == size;
        let kept = self.texture.take_if(|t| fits(t));
        if let (Some(_), false) = (&kept, self.stale) {
            self.texture = kept;
            return Ok(0);
        }
        let fresh = kept.is_none();
        let target = kept.unwrap_or_else(|| texture(&gpu.device, size));
        let view = target.create_view(&Default::default());
        let viewport = crate::ui_host::viewport(size, None, self.scale);
        let list = (self.session).resolve_display_list_ref(logical[0], logical[1], 0.0)?;
        let mut encoder = (gpu.device).create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("editor panel"),
        });
        // A bar is part of what egui draws around it.
        let ground = if self.slack > 0.0 || self.clear {
            Color::rgba(0, 0, 0, 0)
        } else {
            rows::color(theme::SURFACE)
        };
        let stats = gpu
            .renderer
            .encode_to_view(
                &gpu.device,
                queue,
                &mut encoder,
                &view,
                None,
                viewport,
                list,
                fonts,
                Some(ground),
                None,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))
            .context("draw an editor panel")?;
        queue.submit([encoder.finish()]);
        let nearest = wgpu::FilterMode::Nearest;
        match self.image {
            None => {
                let id = egui.register_native_texture(&gpu.device, &view, nearest);
                self.image = Some(id);
            }
            Some(id) if fresh => {
                egui.update_egui_texture_from_wgpu_texture(&gpu.device, &view, nearest, id);
            }
            Some(_) => {}
        }
        self.texture = Some(target);
        self.stale = false;
        Ok(stats.draw_calls)
    }
}

impl Editor {
    /// Something was taken along out of a panel: `name` beside the pointer.
    pub(super) fn drag_ghost(&mut self, ctx: &egui::Context, name: &str) {
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        let Some(at) = ctx.pointer_latest_pos() else {
            return;
        };
        let place = egui::Rect::from_min_size(at + egui::vec2(14.0, -11.0), GHOST);
        let area = egui::Area::new(egui::Id::new("panel_drag_ghost")).order(egui::Order::Tooltip);
        let area = area.fixed_pos(place.min).constrain(false).fade_in(false);
        area.interactable(false).show(ctx, |ui| {
            ui.set_min_size(GHOST);
            let cell = self.drag_name.clone();
            let sketch = cell.sketch(ctx, place);
            let middle = place.left_center() + egui::vec2(2.0, 0.0);
            sketch.text(middle, egui::Align2::LEFT_CENTER, name, 13.0, theme::ACCENT);
            self.show_sketch(ui, "drag_ghost", &cell, sketch);
        });
    }
}

/// Where buttons went down in this frame.
fn presses(ctx: &egui::Context) -> Vec<Pos2> {
    let press = |e: &Event| match e {
        Event::PointerButton {
            pos, pressed: true, ..
        } => Some(*pos),
        _ => None,
    };
    ctx.input(|i| i.events.iter().filter_map(press).collect())
}

/// Which of the three buttons a panel knows it is.
fn slot(button: egui::PointerButton) -> Option<(usize, PointerButton)> {
    match button {
        egui::PointerButton::Primary => Some((0, PointerButton::Left)),
        egui::PointerButton::Secondary => Some((1, PointerButton::Right)),
        egui::PointerButton::Middle => Some((2, PointerButton::Middle)),
        _ => None,
    }
}

/// The last pass a panel's text field had the keyboard in, in egui's memory.
const TYPING: &str = "axiom_ui_typing";

/// Whether the keyboard goes to a text field, of egui or of a panel: then keys and the clipboard
/// are not the editor's.
pub(super) fn typing(ctx: &egui::Context) -> bool {
    let last = ctx.data(|d| d.get_temp::<u64>(egui::Id::new(TYPING)));
    typing_in_egui(ctx) || last.is_some_and(|pass| pass + 1 >= ctx.cumulative_pass_nr())
}

pub(super) fn typing_in_egui(ctx: &egui::Context) -> bool {
    let field = ctx.memory(|m| m.focused());
    field.is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some())
}

fn modifiers(m: egui::Modifiers) -> KeyModifiers {
    KeyModifiers {
        shift: m.shift,
        ctrl: m.ctrl || m.command,
        alt: m.alt,
        ..Default::default()
    }
}

/// Axiom UI's name of a key.
fn key_name(key: egui::Key) -> String {
    match key {
        egui::Key::ArrowLeft => "ArrowLeft".into(),
        egui::Key::ArrowRight => "ArrowRight".into(),
        egui::Key::ArrowUp => "ArrowUp".into(),
        egui::Key::ArrowDown => "ArrowDown".into(),
        key if key.name().len() == 1 => key.name().to_ascii_lowercase(),
        key => key.name().to_owned(),
    }
}

fn cursor(name: &str) -> egui::CursorIcon {
    use egui::CursorIcon as C;
    match name {
        "pointer" => C::PointingHand,
        "text" => C::Text,
        "ew-resize" | "col-resize" => C::ResizeHorizontal,
        "ns-resize" | "row-resize" => C::ResizeVertical,
        "nwse-resize" => C::ResizeNwSe,
        "nesw-resize" => C::ResizeNeSw,
        "grab" => C::Grab,
        "grabbing" => C::Grabbing,
        "move" => C::Move,
        "crosshair" => C::Crosshair,
        "not-allowed" => C::NotAllowed,
        _ => C::Default,
    }
}

#[cfg(test)]
impl Panels {
    fn get(&self, name: &str) -> &Panel {
        let panel = self.list.iter().find(|(n, _)| *n == name);
        &panel.unwrap_or_else(|| panic!("no panel {name}")).1
    }
    pub(super) fn rect(&self, name: &str, id: &str) -> Option<egui::Rect> {
        self.get(name).rect(id)
    }
    /// The flag `name` of the document.
    pub(super) fn flag(&mut self, name: &str, flag: &str) -> Option<bool> {
        let panel = self.list.iter_mut().find(|(n, _)| *n == name);
        panel.expect("no panel").1.session().state_bool(flag)
    }
    /// Where the panel shows the text `label`.
    pub(super) fn places(&mut self, name: &str, label: &str) -> Vec<egui::Rect> {
        let panel = self.list.iter_mut().find(|(n, _)| *n == name);
        panel.expect("no panel").1.text_places(label).unwrap()
    }
    /// The panel shows the text `label`.
    pub(super) fn says(&mut self, name: &str, label: &str) -> bool {
        let mut panels = self.list.iter_mut().filter(|(n, _)| *n == name);
        panels.any(|(_, panel)| !panel.text_places(label).unwrap().is_empty())
    }
    pub(super) fn text_place(&mut self, name: &str, label: &str) -> egui::Rect {
        let panel = self.list.iter_mut().find(|(n, _)| *n == name);
        panel.unwrap().1.text_places(label).unwrap()[0]
    }
    pub(super) fn rect_of(&self, name: &str, id: &str) -> egui::Rect {
        self.get(name).rect(id).unwrap()
    }
    /// Clicks on rows that nobody asked for yet.
    pub(super) fn clicks(&self, name: &str) -> usize {
        self.get(name).rows().clicks().len()
    }
    /// The panel would be drawn again.
    pub(super) fn stale(&self, name: &str) -> bool {
        self.get(name).stale
    }
    pub(super) fn has_texture(&self, name: &str) -> bool {
        self.get(name).texture.is_some()
    }
    pub(super) fn tooltip(&self, name: &str) -> Option<String> {
        self.get(name).session.active_tooltip(1)
    }
    /// How far the `ScrollView` `id` of the panel is scrolled down.
    pub(super) fn scrolled(&self, name: &str, id: &str) -> f32 {
        let offset = self.get(name).session.scroll_offset(1, id);
        offset.map_or(0.0, |(_, y)| y)
    }
    /// Times the rows of the panel were written.
    pub(super) fn fills(&self, name: &str) -> usize {
        self.get(name).rows().fills
    }
    /// The panel `name` has a picture.
    pub(super) fn drawn(&self, name: &str) -> bool {
        let panel = self.list.iter().find(|(n, _)| *n == name);
        panel.is_some_and(|(_, panel)| !panel.blank)
    }
    /// As if every panel had just been drawn.
    pub(super) fn mark_drawn(&mut self) {
        for (_, panel) in &mut self.list {
            panel.stale = false;
        }
    }
}

/// Pictures for the tests of panels and bars.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// The bytes of a target whose width is a multiple of 64.
    pub(crate) fn read(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
    ) -> Vec<u8> {
        let (w, h) = (target.width(), target.height());
        assert_eq!(w * 4 % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT, 0);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(w * h * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, Result::unwrap);
        let _ = device.poll(wgpu::Maintain::Wait);
        let pixels = buffer.slice(..).get_mapped_range().to_vec();
        pixels
    }

    /// The editor as the window shows it (without the bars), and its BGRA bytes. Written to
    /// `AXIOM_PANEL_PNG` + `name` + `.png`. `None`: no GPU.
    pub(in crate::editor) fn picture(
        editor: &mut Editor,
        runtime: &crate::world::WorldRuntime,
        name: &str,
        size: [u32; 2],
    ) -> Option<Vec<u8>> {
        picture_of(editor, name, size, None, |editor, ctx| {
            editor.draw(ctx, runtime);
        })
    }

    /// The same of what `draw` draws, with the pointer resting at `pointer`.
    pub(in crate::editor) fn picture_of(
        editor: &mut Editor,
        name: &str,
        size: [u32; 2],
        pointer: Option<Pos2>,
        mut draw: impl FnMut(&mut Editor, &egui::Context),
    ) -> Option<Vec<u8>> {
        let (device, queue, target) = crate::content_hud::test_target(size)?;
        let mut egui = egui_wgpu::Renderer::new(&device, target.format(), None, 1, false);
        editor.panels.forget_gpu();
        let ctx = egui::Context::default();
        let mut draws = 0;
        for frame in 0..8 {
            let moved = pointer.filter(|_| frame == 2);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(size[0] as f32, size[1] as f32),
                )),
                time: Some(f64::from(frame)),
                events: moved.map(Event::PointerMoved).into_iter().collect(),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| draw(editor, ctx));
            draws = editor.panels.render(&device, &queue, &mut egui);
            if let Some(error) = editor.panels.take_failure() {
                panic!("{name}: {error:#}");
            }
            assert!(
                editor.panels.broken.is_empty(),
                "{:?}: {}",
                editor.panels.broken,
                editor.status
            );
            draw_egui((&device, &queue), &mut egui, &ctx, out, &target);
        }
        assert_eq!(draws, 0, "{name}: nothing new, drawn again");
        let pixels = read(&device, &queue, &target);
        if let Ok(path) = std::env::var("AXIOM_PANEL_PNG") {
            write_png(&format!("{path}{name}.png"), size, &pixels);
        }
        Some(pixels)
    }

    /// Writes the bytes of a BGRA target.
    pub(crate) fn write_png(path: &str, size: [u32; 2], pixels: &[u8]) {
        let mut rgba = pixels.to_vec();
        for p in rgba.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        let file = std::fs::File::create(path).unwrap();
        let mut png = png::Encoder::new(file, size[0], size[1]);
        png.set_color(png::ColorType::Rgba);
        png.write_header().unwrap().write_image_data(&rgba).unwrap();
    }

    /// Draws a frame of egui on a cleared target, as the renderer does.
    pub(in crate::editor) fn draw_egui(
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        egui: &mut egui_wgpu::Renderer,
        ctx: &egui::Context,
        out: egui::FullOutput,
        target: &wgpu::Texture,
    ) {
        for (id, delta) in &out.textures_delta.set {
            egui.update_texture(device, queue, *id, delta);
        }
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [target.width(), target.height()],
            pixels_per_point: out.pixels_per_point,
        };
        let jobs = ctx.tessellate(out.shapes, out.pixels_per_point);
        let mut encoder = device.create_command_encoder(&Default::default());
        egui.update_buffers(device, queue, &mut encoder, &jobs, &screen);
        let view = target.create_view(&Default::default());
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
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
        egui.render(&mut pass.forget_lifetime(), &jobs, &screen);
        queue.submit([encoder.finish()]);
    }

    /// `cargo test -p axiom-runtime --lib measure_rows -- --ignored --nocapture`
    #[test]
    #[ignore = "prints timings"]
    fn measure_rows_frame_cost() {
        use crate::editor::rows::{Cell, Text};
        let size = [1920, 1080];
        let fonts = Arc::new(FontSystem::with_system_defaults());
        let document =
            "use Studio\n\nWindow #root \"\":\n  Column fill gap=0:\n    Rows #rows fill\n";
        let spec = Spec {
            document: document.into(),
            widgets: vec![],
        };
        let mut panel = Panel::new(fonts.clone(), 1.0, spec).unwrap();
        let area = egui::vec2(size[0] as f32, size[1] as f32);
        panel.place = egui::Rect::from_min_size(Pos2::ZERO, area);
        let mut gpu = crate::content_hud::test_target(size).map(|(device, queue, _)| {
            let egui = egui_wgpu::Renderer::new(&device, FORMAT, None, 1, false);
            (Gpu::new(&device, &queue).unwrap(), queue, egui)
        });
        let ctx = egui::Context::default();
        for count in [40, 4000] {
            for (name, step, draw) in [
                ("idle", 0.0, true),
                ("scrolled each frame, no GPU", 7.0, false),
                ("scrolled each frame", 7.0, true),
            ] {
                let mut times = vec![];
                for frame in 0..200 {
                    let _ = ctx.run(Default::default(), |ctx| {
                        egui::Area::new("a".into()).show(ctx, |ui| {
                            let start = std::time::Instant::now();
                            let y = if frame % 200 < 100 { -step } else { step };
                            if step > 0.0 {
                                panel.session.wheel_event(1, 9.0, 9.0, 0.0, y).unwrap();
                            }
                            let write = |panel: &mut Panel| {
                                let view = panel.height("rows");
                                let mut rows = panel.rows();
                                rows.height = 22.0;
                                let changed = rows.fill(view, count, 1, |at, row| {
                                    for (text, cut) in
                                        [("12345", false), ("runtime", false), ("message", true)]
                                    {
                                        row.add(Cell::Text(Text {
                                            text: format!("{text} {at}"),
                                            color: theme::TEXT,
                                            size: 12.0,
                                            mono: false,
                                            width: 0.0,
                                            cut,
                                        }));
                                    }
                                });
                                drop(rows);
                                if changed {
                                    panel.redraw();
                                }
                            };
                            panel.end(ui, Some("rows"), write).unwrap();
                            if let (true, Some((gpu, queue, egui))) = (draw, &mut gpu) {
                                panel.render(gpu, queue, &fonts, egui).unwrap();
                            }
                            times.push(start.elapsed().as_secs_f64() * 1000.0);
                        });
                    });
                }
                times.sort_by(f64::total_cmp);
                eprintln!(
                    "{count} rows, {name}: median {:.3} ms, p95 {:.3} ms",
                    times[100], times[190]
                );
            }
        }
    }

    /// Lines that move each frame, as over the Scene: egui's painter and a canvas in a panel.
    /// `cargo test -p axiom-runtime --lib measure_lines -- --ignored --nocapture`
    #[test]
    #[ignore = "prints timings"]
    fn measure_lines_that_move() {
        use crate::editor::canvas::{CanvasCell, Key};
        let size = [1408, 896];
        let Some((device, queue, target)) = crate::content_hud::test_target(size) else {
            return;
        };
        let area = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(1408.0, 896.0));
        let ends = |k: usize, frame: usize| {
            let a = Pos2::new((k * 37 % 1400) as f32, (k * 91 % 890) as f32);
            let by = egui::vec2(((k + frame) % 23) as f32, 9.0);
            [a, a + by]
        };
        let ink = Color32::from_rgb(255, 110, 110);
        for count in [100, 1000, 5000] {
            for ours in [false, true] {
                let mut egui = egui_wgpu::Renderer::new(&device, target.format(), None, 1, false);
                let ctx = egui::Context::default();
                let fonts = Arc::new(FontSystem::with_system_defaults());
                let cell = CanvasCell::default();
                let spec = Spec {
                    document: "use Studio\n\nWindow #root \"\":\n  Board #canvas fill\n".into(),
                    widgets: vec![("Board", cell.widget())],
                };
                let mut panel = Panel::new(fonts.clone(), 1.0, spec).unwrap();
                panel.place = area;
                panel.clear = true;
                let mut gpu = Gpu::new(&device, &queue).unwrap();
                let mut times = vec![];
                for frame in 0..120 {
                    let input = egui::RawInput {
                        screen_rect: Some(area),
                        ..Default::default()
                    };
                    let start = std::time::Instant::now();
                    let out = ctx.run(input, |ctx| {
                        egui::Area::new("a".into()).show(ctx, |ui| {
                            if !ours {
                                let painter = ui.painter().with_clip_rect(area);
                                for k in 0..count {
                                    let stroke = egui::Stroke::new(1.3_f32, ink);
                                    painter.line_segment(ends(k, frame), stroke);
                                }
                                return;
                            }
                            let write = |panel: &mut Panel| {
                                let mut key = Key::default();
                                key.add(frame);
                                let changed = cell.get().paint(key, |p| {
                                    for k in 0..count {
                                        let [a, b] = ends(k, frame);
                                        p.line(a, b, 1.3, ink);
                                    }
                                });
                                if changed {
                                    panel.redraw();
                                }
                            };
                            panel.end(ui, Some("canvas"), write).unwrap();
                        });
                    });
                    if ours {
                        panel.render(&mut gpu, &queue, &fonts, &mut egui).unwrap();
                    }
                    draw_egui((&device, &queue), &mut egui, &ctx, out, &target);
                    times.push(start.elapsed().as_secs_f64() * 1000.0);
                    let _ = device.poll(wgpu::Maintain::Wait);
                }
                times.drain(..20);
                times.sort_by(f64::total_cmp);
                eprintln!(
                    "{count} lines, {}: median {:.3} ms, p95 {:.3} ms",
                    if ours { "panel" } else { "egui" },
                    times[50],
                    times[95]
                );
            }
        }
    }
}
