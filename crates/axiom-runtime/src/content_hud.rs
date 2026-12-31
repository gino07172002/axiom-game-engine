//! The content HUD (`ui.document`) drawn by Axiom UI (plan M2): the engine's document is
//! converted once per content into the adapter's schema, lowered to a display list from a
//! snapshot of the gameplay state whenever that snapshot (or the window) changes, and drawn over
//! the frame after egui.
//!
//! The adapter also draws what the egui HUD draws besides the document's widgets
//! (`bound_ui::draw`): the session controls, the default interaction prompt, the fault and the
//! last output line.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use axiom_core::gameplay::{BoundSlider, BoundWidget, CompiledGameplay, RuntimeCommand};
use axiom_ui::{
    wgpu, AxiomWgpuRenderer, DisplayCmd, DisplayList, FontSystem, Insets, ResourceHandle,
};
use axiom_ui_axiom_adapter as adapter;

use crate::bound_ui::PreparedImage;
use crate::gameplay::Gameplay;
use crate::ui::Action;
use crate::ui_effects::EffectVisuals;
use crate::ui_host::Pointer;

/// Prefix of the IDs of the adapter's session controls (save, load and locale buttons).
const SESSION: &str = "axiom.session.";
/// Logical pixels one wheel notch scrolls the bottom panel by (egui's).
pub(crate) const WHEEL: f32 = 40.0;

/// The engine's `ui.document` in the adapter's schema (the two are kept field-compatible; a
/// document the adapter cannot read is an error, never a partial HUD).
pub fn adapter_document(doc: &axiom_core::gameplay::UiDocument) -> Result<adapter::UiDocument> {
    let value = serde_json::to_value(doc).context("serialize ui.document")?;
    serde_json::from_value(value).context("ui.document is not readable by the Axiom UI adapter")
}

fn scalar(v: &axiom_core::gameplay::Scalar) -> adapter::Scalar {
    use axiom_core::gameplay::Scalar;
    match v {
        Scalar::Bool(b) => adapter::Scalar::Bool(*b),
        Scalar::Int(i) => adapter::Scalar::Int(*i),
        Scalar::Number(n) => adapter::Scalar::Number(*n),
        Scalar::Text(t) => adapter::Scalar::Text(t.clone()),
    }
}

/// The gameplay state the document shows. Texts the engine resolves itself (speaker, line,
/// choices, prompt) are given resolved, so they read exactly as the egui HUD shows them.
pub(crate) fn snapshot(g: &Gameplay, doc: &adapter::UiDocument) -> adapter::UiRuntimeSnapshot {
    let c = &g.compiled;
    let node = g.node.map(|n| &c.nodes[n]);
    adapter::UiRuntimeSnapshot {
        locale: g.locale.clone().unwrap_or_else(|| doc.locale.clone()),
        variables: c
            .variables
            .iter()
            .zip(&g.values)
            .map(|(id, v)| (id.clone(), scalar(v)))
            .collect(),
        speaker: node.map_or(String::new(), |n| g.text(&n.speaker)),
        line: node.map_or(String::new(), |n| g.text(&n.text)),
        ending: g.ending.clone(),
        prompt: g.prompt.as_ref().map(|p| g.prompt_text(p)),
        choices: g
            .choices()
            .into_iter()
            .map(|ch| (ch.id.clone(), g.text(&ch.text)))
            .collect(),
        open_pages: g.pages.clone(),
        active_node: node.map_or(String::new(), |n| n.id.clone()),
        slider_values: c
            .widgets
            .iter()
            .filter_map(|w| match w {
                BoundWidget::Slider(s) => Some((s.id.clone(), g.slider_value(s))),
                _ => None,
            })
            .collect(),
        settings: BTreeMap::new(),
        // Given with their parameters instead ([`animation_reads`]).
        animation_reads: BTreeMap::new(),
    }
}

fn animation_reads(g: &Gameplay) -> adapter::lowering::AnimationParamReads {
    g.compiled
        .animation_reads
        .iter()
        .zip(&g.animation)
        .filter_map(|(read, v)| {
            let field = serde_json::to_value(read.field).ok()?;
            let key = (
                read.entity.clone(),
                field.as_str()?.to_owned(),
                read.param.clone(),
            );
            Some((key, scalar(v)))
        })
        .collect()
}

/// How the running `ui.effects` change each widget (only the changed ones).
fn widget_effects(
    g: &Gameplay,
    fx: Option<&dyn EffectVisuals>,
) -> BTreeMap<String, adapter::WidgetVisualOverride> {
    let Some(fx) = fx else {
        return BTreeMap::new();
    };
    let widgets = g.compiled.widgets.iter().enumerate();
    widgets
        .filter_map(|(i, w)| {
            let v = fx.visual(i);
            (!v.is_identity()).then(|| {
                let change = adapter::WidgetVisualOverride {
                    alpha: v.alpha,
                    offset: v.offset,
                    scale: v.scale,
                    number_override: v.number,
                    forced_visible: v.forced,
                };
                (axiom_core::gameplay::bound_widget_id(w).to_owned(), change)
            })
        })
        .collect()
}

/// A progress bar pulses now, so the HUD changes with time alone.
fn flashes(g: &Gameplay, effects: &BTreeMap<String, adapter::WidgetVisualOverride>) -> bool {
    g.compiled.widgets.iter().any(|w| match w {
        BoundWidget::Progress(p) => {
            let rolled = effects.get(&p.id).and_then(|e| e.number_override);
            let value = rolled.unwrap_or_else(|| crate::ui_effects::number(&g.values[p.variable]));
            p.flash.is_some_and(|flash| p.fraction(value) >= flash.at)
        }
        _ => false,
    })
}

/// Refuses a document with an ID under [`SESSION`]: the HUD could not tell the adapter's session
/// controls from the author's (an authored `axiom.session.save` must run its own command). The
/// host falls back to the egui HUD, which has no such IDs.
fn check_reserved(g: &Gameplay) -> Result<()> {
    let widgets = g.compiled.widgets.iter();
    for id in widgets.map(axiom_core::gameplay::bound_widget_id) {
        anyhow::ensure!(
            !id.starts_with(SESSION),
            "ui.document ID {id} is under {SESSION}, which the Axiom UI HUD keeps for its own controls"
        );
    }
    Ok(())
}

/// Whether `list` draws the image `handle`.
pub(crate) fn draws_image(commands: &[DisplayCmd], handle: ResourceHandle) -> bool {
    commands.iter().any(|c| match c {
        DisplayCmd::Group { children, .. }
        | DisplayCmd::Clip { children, .. }
        | DisplayCmd::Layer { children, .. } => draws_image(children, handle),
        DisplayCmd::DrawImage { texture, .. } => *texture == handle,
        _ => false,
    })
}

/// What the HUD shows besides the gameplay state, from the host.
#[derive(Clone, Copy, Default)]
pub struct HudInput<'a> {
    /// The game runs and the console is closed: buttons, choices and sliders can be used.
    pub live: bool,
    /// The game is stopped: the session controls say so.
    pub paused: bool,
    /// The host's last output line.
    pub output: Option<&'a str>,
    /// Logical pixels the host's chrome (the development bar) takes at the top of the window:
    /// the HUD is laid out below it.
    pub top: f32,
    /// The mouse in physical window pixels while it can point at the HUD.
    pub cursor: Option<[f32; 2]>,
    /// Seconds, for pulsing progress bars.
    pub time: f64,
    /// The running `ui.effects`.
    pub fx: Option<&'a dyn EffectVisuals>,
}

/// Everything a lowering depends on besides the document: the same one again draws the same.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shown {
    snapshot: adapter::UiRuntimeSnapshot,
    reads: adapter::lowering::AnimationParamReads,
    effects: BTreeMap<String, adapter::WidgetVisualOverride>,
    fade: Option<adapter::ScreenFadeOverride>,
    fault: Option<String>,
    output: Option<String>,
    /// Beside the session controls: that the game is paused.
    status: Option<String>,
    live: bool,
    /// Only while something pulses: otherwise the HUD does not depend on it.
    time: f64,
    /// Logical window size, and the logical pixels at its top the HUD is laid out below.
    viewport: [f32; 2],
    top: f32,
    scroll: f32,
    /// The adapter's IDs of the buttons under the mouse, held down and focused.
    marks: Marks,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Marks {
    hovered: Option<String>,
    pressed: Option<String>,
    focused: Option<String>,
}

/// A keyboard move of the focus among the controls of an open modal page (`bound_ui::draw`), or
/// without one among all controls: there nothing is focused until Tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Next,
    Prev,
    /// [`Nav::Next`] and [`Nav::Prev`] that also start the focus where there is none.
    Tab,
    BackTab,
    /// On a slider: a step down or up. Elsewhere [`Nav::Prev`] and [`Nav::Next`].
    Left,
    Right,
    Activate,
}

/// The GPU side, made on the device and for the format of the target it draws on.
pub(crate) struct Gpu {
    device: wgpu::Device,
    format: wgpu::TextureFormat,
    pub(crate) renderer: AxiomWgpuRenderer,
    /// Images on this renderer.
    uploaded: Vec<ResourceHandle>,
}

impl Gpu {
    /// The one in `slot` for `device` and `format`. The renderer's resources belong to one of
    /// each; another one gets a new renderer (unlike a session's: GAPS G-18).
    pub(crate) fn get<'a>(
        slot: &'a mut Option<Self>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
    ) -> &'a mut Self {
        slot.take_if(|gpu| &gpu.device != device || gpu.format != format);
        slot.get_or_insert_with(|| Self {
            device: device.clone(),
            format,
            renderer: AxiomWgpuRenderer::new(device, queue, format),
            uploaded: Vec::new(),
        })
    }

    /// Uploads those of `images` that `commands` draw, each once (one on a page that never opens
    /// costs nothing), and releases what is no longer among them.
    pub(crate) fn upload(
        &mut self,
        queue: &wgpu::Queue,
        images: &[(ResourceHandle, Arc<PreparedImage>)],
        commands: &[DisplayCmd],
    ) {
        self.uploaded.retain(|handle| {
            let keep = images.iter().any(|(h, _)| h == handle);
            if !keep {
                self.renderer.release_texture(*handle);
            }
            keep
        });
        for (handle, image) in images {
            if self.uploaded.contains(handle) || !draws_image(commands, *handle) {
                continue;
            }
            let [w, h] = image.image.size;
            let rgba = straight_alpha(image);
            self.renderer.upload_rgba_texture(
                &self.device,
                queue,
                *handle,
                w as u32,
                h as u32,
                &rgba,
            );
            self.uploaded.push(*handle);
        }
    }
}

/// Axiom UI draws images with straight alpha; egui keeps them premultiplied.
pub(crate) fn straight_alpha(image: &PreparedImage) -> Vec<u8> {
    let pixels = image.image.pixels.iter();
    pixels.flat_map(|c| c.to_srgba_unmultiplied()).collect()
}

/// What a target does when used.
#[derive(Clone, Debug)]
enum Run {
    Command(RuntimeCommand),
    Save,
    Load,
    /// Dragging sets a draft; the release sends one `slide` when it differs from `committed`.
    Slide {
        slider: Box<BoundSlider>,
        committed: f64,
    },
}

impl Run {
    fn action(&self) -> Option<Action> {
        match self {
            Run::Command(c) => Some(Action::Gameplay(c.clone())),
            Run::Save => Some(Action::Save),
            Run::Load => Some(Action::Load),
            Run::Slide { .. } => None,
        }
    }

    /// Whether using this can give `action` (a slider gives any value of its own).
    fn gives(&self, action: &Action) -> bool {
        match (self, action) {
            (Run::Save, Action::Save) | (Run::Load, Action::Load) => true,
            (Run::Command(a), Action::Gameplay(b)) => a == b,
            (Run::Slide { slider, .. }, Action::Gameplay(RuntimeCommand::Slide { widget, .. })) => {
                slider.id == *widget
            }
            _ => false,
        }
    }
}

/// A button, choice or slider of the drawn HUD, in logical window coordinates.
struct Target {
    /// `button/<id>`, `choice/<n>/<widget>/<id>` (two widgets can show the same choices; IDs can
    /// hold a slash, so `n` is the length of the widget's) or `slider/<id>`: a click is a press and a release on the same target.
    key: String,
    /// The adapter's ID for it.
    id: String,
    rect: [f32; 4],
    /// Radius of a slider's knob: at an end of the track half of it hangs over `rect`.
    knob: f32,
    /// The surface it is drawn on ([`surface`]).
    surface: usize,
    /// What using it does; none while it cannot be used (the game is paused, the console is
    /// open, its condition is false, or a modal page above it is open).
    run: Option<Run>,
    /// The keyboard can focus it: a usable button of the top modal page, or any usable button or
    /// choice while no modal page is open. Sliders too.
    focusable: bool,
    /// Place among the focusable ones.
    order: usize,
}

impl Target {
    fn hit(&self, x: f32, y: f32) -> bool {
        let [left, top, w, h] = self.rect;
        let on_knob = || {
            let Some(Run::Slide { slider, committed }) = &self.run else {
                return false;
            };
            let span = (slider.max - slider.min).max(f64::EPSILON);
            let at = left + w * ((committed - slider.min) / span).clamp(0.0, 1.0) as f32;
            contains(&[at - self.knob, top, self.knob * 2.0, h], x, y)
        };
        contains(&self.rect, x, y) || on_knob()
    }
}

/// The key and the use of the control of `widget` (its choice `choice`); no use while its
/// condition is false. None: it is not a control.
fn control(
    g: &Gameplay,
    widget: &BoundWidget,
    choice: Option<&str>,
) -> Option<(String, Option<Run>)> {
    Some(match (widget, choice) {
        (BoundWidget::Button(id, _, command, when), None) => (
            format!("button/{id}"),
            g.test(when).then(|| Run::Command(command.clone())),
        ),
        (BoundWidget::Choices(id), Some(choice)) => (
            format!("choice/{}/{id}/{choice}", id.len()),
            g.node.map(|n| {
                Run::Command(RuntimeCommand::Choose {
                    node: g.compiled.nodes[n].id.clone(),
                    choice: choice.to_owned(),
                })
            }),
        ),
        (BoundWidget::Slider(s), None) => (
            format!("slider/{}", s.id),
            g.test(&s.when).then(|| Run::Slide {
                slider: s.clone(),
                committed: g.slider_value(s),
            }),
        ),
        _ => return None,
    })
}

/// A slider being dragged.
struct Drag {
    rect: [f32; 4],
    slider: Box<BoundSlider>,
    committed: f64,
    value: f64,
}

impl Drag {
    /// The value under logical `x` on the slider's track (its full width, as the adapter draws
    /// it), snapped like a `slide` command.
    fn at(&self, x: f32) -> f64 {
        let s = &self.slider;
        let frac = ((x - self.rect[0]) / self.rect[2].max(1.0)).clamp(0.0, 1.0) as f64;
        s.snap(s.min + frac * (s.max - s.min))
            .unwrap_or(self.committed)
    }
}

fn contains(r: &[f32; 4], x: f32, y: f32) -> bool {
    x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3]
}

/// Whether `panel` (or the widget it holds) belongs to `page`: its root panel is one of the
/// page's. Parents come from the observation; a cycle there ends the walk.
fn on_page<'a>(
    observation: &'a adapter::LayoutObservation,
    page: &axiom_core::ui_theme::UiPage,
    mut panel: Option<&'a str>,
) -> bool {
    for _ in 0..=observation.panels.len() {
        let Some(id) = panel else { return false };
        if page.panels.iter().any(|p| p == id) {
            return true;
        }
        panel = observation
            .panels
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| p.parent.as_deref());
    }
    false
}

/// The place in the paint order of the root panel or region that holds a widget or panel of the
/// last lowering (higher is drawn later): `panel` is the panel holding it, or itself. The
/// adapter draws the bottom panel, then the root panels (with those of open pages, by `z`), then
/// the regions, then the top modal page.
fn surface(
    observation: &adapter::LayoutObservation,
    doc: &adapter::UiDocument,
    modal: bool,
    id: &str,
    panel: Option<&str>,
) -> usize {
    let panels = &observation.panels;
    let find = |id: &str| panels.iter().position(|p| p.id == id);
    let Some(mut root) = panel.and_then(find) else {
        let at = |name: &str| observation.regions.iter().position(|r| r.region == name);
        let placed = doc
            .regions
            .get(id)
            .and_then(|r| serde_json::to_value(r).ok());
        let region = match placed.as_ref().and_then(|r| r.as_str()) {
            Some(name) => at(name),
            // The session controls are in the bottom panel, or without one at the top right.
            None => at("document").or_else(|| at("top_right")),
        };
        return region.map_or(0, |at| region_surface(observation, at));
    };
    for _ in 0..panels.len() {
        match panels[root].parent.as_deref().and_then(find) {
            Some(parent) => root = parent,
            None => break,
        }
    }
    let paged = |page: &adapter::UiPage| page.panels.contains(&panels[root].id);
    if modal && doc.pages.values().any(paged) {
        root += panels.len() + observation.regions.len();
    }
    root + 1
}

/// The surface of region `at` of the observation: the bottom document panel is under every
/// panel, the others are over them.
fn region_surface(observation: &adapter::LayoutObservation, at: usize) -> usize {
    if observation.regions[at].region == "document" {
        0
    } else {
        observation.panels.len() + at + 1
    }
}

/// A `ui.document` HUD drawn by Axiom UI. It takes the presses that land on it the way
/// [`crate::ui_host::UiHost`] does: the release of a taken press is taken wherever it lands, the
/// release of any other press never is, and moves are never taken.
pub struct ContentHud {
    /// The world the HUD shows, by the host's number for it: what a click on it belongs to.
    pub(crate) world: u64,
    /// Counts the compiled contents shown: a click belongs to the one it was made on (a reload
    /// can bind the same control to something else).
    pub(crate) generation: u64,
    /// The compiled gameplay `doc` was converted from, and how many of its content fonts and
    /// images were ready then (they are read off the main thread and can arrive later).
    source: Option<(Arc<CompiledGameplay>, usize, usize)>,
    doc: Option<adapter::CompiledUiDocument>,
    /// What the list was lowered from.
    shown: Shown,
    /// Window pixels per logical unit.
    scale: f32,
    /// How far the bottom panel is scrolled, in logical pixels.
    scroll: f32,
    list: Option<DisplayList>,
    /// Counts the lists made.
    pub(crate) lowered: u64,
    observation: Option<adapter::LayoutObservation>,
    fonts: Arc<FontSystem>,
    /// Content fonts in `fonts` by their document ID, with the engine's name for the file's
    /// bytes.
    loaded_fonts: BTreeMap<String, egui::FontFamily>,
    /// Another HUD draws with `fonts` too, with the same files: none is taken away here.
    shares_fonts: bool,
    /// The document's images by ID with their handles, and the last handle given out. An image
    /// with the same file and bytes keeps its handle (and its upload) across conversions; a
    /// handle never names another image.
    textures: BTreeMap<String, adapter::UploadedTextureInfo>,
    images: Vec<(ResourceHandle, Arc<PreparedImage>)>,
    last_image: u32,
    gpu: Option<Gpu>,
    /// Buttons, choices and sliders of the last lowering.
    targets: Vec<Target>,
    /// Rectangles a press is taken on (panels, regions and widgets), logical coordinates, each
    /// with its surface ([`surface`]).
    areas: Vec<([f32; 4], usize)>,
    /// A modal page is open: its scrim covers the window, so every press is the HUD's.
    modal: bool,
    /// Key of the keyboard-focused target.
    focus: Option<String>,
    /// The list has been drawn: before that nothing is visible, so no press is taken.
    drawn: bool,
    /// The release that comes next belongs to the HUD (its press was taken).
    owns_release: bool,
    /// Key of the target the taken press landed on and what a click on it does, until it is
    /// released, cancelled or can no longer do that.
    pressed: Option<(String, Action)>,
    /// Key of the target that gave the last action ([`Self::pointer`], [`Self::key`]).
    pub(crate) used: String,
    /// The slider the taken press landed on, until it is released or cancelled.
    drag: Option<Drag>,
    /// Why the last draw failed, until the host takes it.
    failure: Option<anyhow::Error>,
    /// The part of the target the HUD is drawn in (x, y, width, height in pixels), when it is
    /// not all of it (the editor's Game tab). [`Self::prepare`] gets this size, and positions
    /// are relative to it.
    pub(crate) area: Option<[u32; 4]>,
}

impl ContentHud {
    pub fn new() -> Self {
        Self::with_fonts(Arc::new(FontSystem::with_system_defaults()))
    }

    /// A HUD that something else draws, with `fonts` that it shares with the game's HUD. Its
    /// pictures are numbered from `pictures` on.
    pub(crate) fn for_canvas(fonts: Arc<FontSystem>, pictures: u32) -> Self {
        Self {
            shares_fonts: true,
            last_image: pictures,
            ..Self::with_fonts(fonts)
        }
    }

    fn with_fonts(fonts: Arc<FontSystem>) -> Self {
        Self {
            world: 0,
            generation: 0,
            source: None,
            doc: None,
            shown: Shown::default(),
            scale: 1.0,
            scroll: 0.0,
            list: None,
            lowered: 0,
            observation: None,
            fonts,
            loaded_fonts: BTreeMap::new(),
            shares_fonts: false,
            textures: BTreeMap::new(),
            images: Vec::new(),
            last_image: 0,
            gpu: None,
            targets: Vec::new(),
            areas: Vec::new(),
            modal: false,
            focus: None,
            drawn: false,
            owns_release: false,
            pressed: None,
            used: String::new(),
            drag: None,
            failure: None,
            area: None,
        }
    }

    /// The fonts the HUD draws with: the system's, and the content's under their document IDs.
    pub(crate) fn fonts(&self) -> Arc<FontSystem> {
        self.fonts.clone()
    }

    /// The last [`Self::render_or_fail`] drew nothing, and the host has not taken why yet.
    pub fn failed(&self) -> bool {
        self.failure.is_some()
    }

    /// Why the last [`Self::render_or_fail`] drew nothing, once.
    pub fn take_failure(&mut self) -> Option<anyhow::Error> {
        self.failure.take()
    }

    /// [`Self::render`], keeping an error for [`Self::take_failure`]. Draw calls made.
    pub fn render_or_fail(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        scale: f32,
    ) -> u32 {
        match self.render(device, queue, target, scale) {
            Ok(calls) => calls,
            Err(error) => {
                self.failure = Some(error);
                0
            }
        }
    }

    /// Brings the display list and the targets up to date with `g` for a window of `width` ×
    /// `height` physical pixels at `scale`. Without gameplay nothing is drawn or taken; without
    /// a document only the default prompt is drawn.
    pub fn prepare(
        &mut self,
        g: Option<&Gameplay>,
        width: u32,
        height: u32,
        scale: f32,
        input: HudInput,
    ) -> Result<()> {
        if width == 0 || height == 0 {
            return Ok(()); // A minimized window: what was laid out stays for when it is back.
        }
        let Some(g) = g else {
            self.source = None;
            self.doc = None;
            self.list = None;
            self.observation = None;
            self.targets.clear();
            self.areas.clear();
            self.modal = false;
            self.focus = None;
            self.drawn = false;
            self.pressed = None;
            self.drag = None;
            return Ok(());
        };
        let current = self.source.as_ref().is_some_and(|(c, fonts, images)| {
            Arc::ptr_eq(c, &g.compiled) && *fonts == g.fonts.len() && *images == g.images.len()
        });
        if !current {
            let same =
                |(c, ..): &(Arc<CompiledGameplay>, usize, usize)| Arc::ptr_eq(c, &g.compiled);
            if !self.source.as_ref().is_some_and(same) {
                self.generation += 1;
            }
            check_reserved(g)?;
            let doc = self.convert(g)?;
            let doc = adapter::CompiledUiDocument::compile(&doc).context("compile ui.document")?;
            self.doc = Some(doc);
            self.source = Some((g.compiled.clone(), g.fonts.len(), g.images.len()));
            self.list = None;
            self.pressed = None;
            self.drag = None;
        }
        let window = crate::ui_host::viewport([width, height], None, scale);
        self.scale = window.scale_factor;
        let viewport = window.logical_size;
        let top = if input.top.is_finite() {
            input.top.clamp(0.0, (viewport[1] - 1.0).max(0.0))
        } else {
            0.0
        };
        let mut snapshot = snapshot(g, &self.doc.as_ref().unwrap().expanded);
        let effects = widget_effects(g, input.fx);
        // The drag shows its value in the snapshot, so it hides a setting that something else
        // changed meanwhile: the release compares with the setting as it is now.
        let mut moved = false;
        if let Some(drag) = &self.drag {
            moved = drag.committed != g.slider_value(&drag.slider);
            snapshot
                .slider_values
                .insert(drag.slider.id.clone(), drag.value);
        }
        // Content without a document shows only the prompt, as in egui.
        let document = g.compiled.ui.is_some();
        let mut shown = Shown {
            snapshot,
            reads: animation_reads(g),
            time: if flashes(g, &effects) {
                input.time
            } else {
                0.0
            },
            effects,
            fade: g.screen_fade().map(|(config, amount, caption)| {
                // The engine's amount: a timed fade is part way while its variable is at the end.
                adapter::ScreenFadeOverride {
                    color: config.color,
                    amount: amount as f32,
                    caption: caption.map(str::to_owned),
                    caption_class: config.caption_class.clone(),
                }
            }),
            fault: g.fault.as_ref().filter(|_| document).map(|f| f.to_string()),
            output: input.output.filter(|_| document).map(str::to_owned),
            status: (g.compiled.ui.as_ref())
                .filter(|doc| input.paused && doc.session_controls)
                .map(|_| crate::bound_ui::chrome(g, "axiom.paused", "PAUSED / 按 RUN 繼續")),
            live: input.live,
            viewport,
            top,
            scroll: self.scroll,
            marks: self.marks(input.cursor),
        };
        if self.list.is_some() && shown == self.shown {
            if moved {
                self.build_targets(g, input.live);
            }
            return Ok(());
        }
        self.lower(g, &shown)?;
        // What is under the mouse, held or focused can be another control of the new layout.
        let marks = self.marks(input.cursor);
        if marks != shown.marks {
            shown.marks = marks;
            self.lower(g, &shown)?;
        }
        self.shown = shown;
        Ok(())
    }

    /// The buttons to draw as hovered, pressed and focused.
    fn marks(&self, cursor: Option<[f32; 2]>) -> Marks {
        let id = |key: &String| {
            let target = self.targets.iter().find(|t| &t.key == key);
            target.map(|t| t.id.clone())
        };
        // While a button is held only it can look hovered (egui's rule); a drag keeps the rest.
        let hovered = cursor
            .filter(|&[x, y]| self.drag.is_none() && self.drawn && self.claims(x, y))
            .and_then(|[x, y]| self.target_at(x, y))
            .filter(|t| t.run.is_some())
            .filter(|t| self.pressed.as_ref().is_none_or(|(key, _)| *key == t.key));
        Marks {
            hovered: hovered.map(|t| t.id.clone()),
            pressed: self.pressed.as_ref().and_then(|(key, _)| id(key)),
            focused: self.focus.as_ref().and_then(id),
        }
    }

    fn lower(&mut self, g: &Gameplay, shown: &Shown) -> Result<()> {
        let options = adapter::LoweringOptions {
            measurer: Some(&*self.fonts),
            safe_inset: Insets {
                top: shown.top,
                ..Insets::default()
            },
            interactive: shown.live,
            hovered: shown.marks.hovered.clone(),
            pressed: shown.marks.pressed.clone(),
            focused: shown.marks.focused.clone(),
            widget_effects: shown.effects.clone(),
            time_s: shown.time,
            animation_read_params: shown.reads.clone(),
            pre_localized_text: true,
            strict_locale_fallback: true,
            fault: shown.fault.clone(),
            last_output: shown.output.clone(),
            session_status_text: shown.status.clone(),
            screen_fade: shown.fade.clone(),
            bottom_scroll_y: shown.scroll,
            ..Default::default()
        };
        let doc = self.doc.as_ref().unwrap();
        let (list, observation) = doc
            .lower(&shown.snapshot, shown.viewport, &self.textures, &options)
            .context("lower ui.document")?;
        self.scroll = observation
            .bottom_scroll
            .as_ref()
            .map_or(0.0, |s| s.scroll_y);
        self.list = Some(list);
        self.lowered += 1;
        self.observation = Some(observation);
        self.build_targets(g, shown.live);
        Ok(())
    }

    /// The targets of the last lowering with what using each does, under the rules of the
    /// egui HUD (`bound_ui.rs`): buttons, choices and sliders do nothing while the game is
    /// paused or the console is open, and under an open modal page only that page's buttons
    /// can be used (its scrim covers the rest).
    fn build_targets(&mut self, g: &Gameplay, live: bool) {
        self.targets.clear();
        self.areas.clear();
        let (Some(observation), Some(doc)) = (&self.observation, &self.doc) else {
            return;
        };
        let doc = &doc.expanded;
        let top = g.compiled.ui.as_ref().and_then(|doc| {
            g.pages
                .iter()
                .rev()
                .find_map(|open| doc.pages.get(open).filter(|page| page.modal))
        });
        self.modal = top.is_some();
        let on_top = |panel: Option<&str>| top.is_none_or(|top| on_page(observation, top, panel));
        let modal = self.modal;
        for hit in &observation.hit_targets {
            use adapter::HitTargetKind as Kind;
            let panel = observation
                .widgets
                .iter()
                .find(|w| w.id == hit.widget_id)
                .and_then(|w| w.panel.as_deref());
            let usable = on_top(panel);
            let mut target = Target {
                key: format!("button/{}", hit.widget_id),
                id: hit.id.clone(),
                rect: hit.rect,
                knob: 0.0,
                surface: surface(observation, doc, modal, &hit.widget_id, panel),
                run: None,
                focusable: false,
                order: 0,
            };
            if let Kind::SessionControl { action, .. } = &hit.kind {
                // They work while paused, as the egui HUD's do.
                let run = match action.as_str() {
                    "save" => Some(Run::Save),
                    "load" => Some(Run::Load),
                    _ => action.strip_prefix("locale:").map(|locale| {
                        Run::Command(RuntimeCommand::Locale {
                            locale: locale.to_owned(),
                        })
                    }),
                };
                target.focusable = usable && run.is_some();
                target.run = run.filter(|_| usable);
                self.targets.push(target);
                continue;
            }
            // `enabled`: a widget kept on screen only by an exit effect is shown, not usable.
            let usable = usable && live && hit.enabled;
            let widget = g
                .compiled
                .widgets
                .iter()
                .find(|b| axiom_core::gameplay::bound_widget_id(b) == hit.widget_id);
            let choice = match &hit.kind {
                Kind::Choice { choice_id, .. } => Some(choice_id.as_str()),
                _ => None,
            };
            let Some((key, run)) = widget.and_then(|w| control(g, w, choice)) else {
                continue;
            };
            target.key = key;
            if let Kind::Slider { track_rect, .. } = &hit.kind {
                // Grabbed by its track and knob, not by the label above them.
                let [x, y, w, _] = *track_rect;
                let top = (y - 4.0 * observation.scale).max(hit.rect[1]);
                let bottom = hit.rect[1] + hit.rect[3];
                target.rect = [x, top, w, (bottom - top).max(0.0)];
                target.knob = 6.0 * observation.scale;
            }
            target.run = run.filter(|_| usable);
            target.focusable = target.run.is_some();
            self.targets.push(target);
        }
        // Controls scrolled out of the bottom panel are not drawn, but the keyboard reaches them.
        let choices = g.choices();
        for id in &observation.focus_order {
            if !live || modal || self.targets.iter().any(|t| &t.id == id) {
                continue;
            }
            let named = |id: &str| {
                let is = |b: &&BoundWidget| axiom_core::gameplay::bound_widget_id(b) == id;
                g.compiled.widgets.iter().find(is)
            };
            let of_choice = || {
                let (widget, at) = id.strip_prefix("choice:")?.rsplit_once(':')?;
                let choice = choices.get(at.parse::<usize>().ok()?)?;
                Some((named(widget)?, Some(choice.id.as_str())))
            };
            let Some((widget, choice)) = named(id).map(|w| (w, None)).or_else(of_choice) else {
                continue;
            };
            let Some((key, Some(run))) = control(g, widget, choice) else {
                continue;
            };
            self.targets.push(Target {
                key,
                id: id.clone(),
                rect: [0.0; 4],
                knob: 0.0,
                surface: 0,
                run: Some(run),
                focusable: true,
                order: 0,
            });
        }
        // The session controls are not in the adapter's order: they come first.
        for target in &mut self.targets {
            let at = observation
                .focus_order
                .iter()
                .position(|id| id == &target.id);
            target.order = at.map_or(0, |at| at + 1);
        }
        // The default prompt is not in the observation: it is not interactive (the egui HUD's
        // is not either), so presses on it go on to the game.
        let regions = observation.regions.iter().enumerate();
        self.areas
            .extend(regions.map(|(i, r)| (r.rect, region_surface(observation, i))));
        let panels = observation
            .panels
            .iter()
            .map(|p| (&p.id, Some(&p.id), p.rect));
        let widgets = observation
            .widgets
            .iter()
            .map(|w| (&w.id, w.panel.as_ref(), w.rect));
        self.areas
            .extend(panels.chain(widgets).map(|(id, panel, rect)| {
                let on = surface(observation, doc, modal, id, panel.map(String::as_str));
                (rect, on)
            }));
        // A press goes on only while its target still does what it did when pressed.
        if let Some((key, action)) = self.pressed.take() {
            let same =
                |t: &Target| t.key == key && t.run.as_ref().is_some_and(|r| r.gives(&action));
            if self.targets.iter().any(same) {
                self.pressed = Some((key, action));
            }
        }
        // A drag goes on only while its slider can be used, on the track as it is now (its
        // page can close, the game pause or the window resize under it).
        if let Some(drag) = self.drag.take() {
            self.drag = self.targets.iter().find_map(|t| match &t.run {
                Some(Run::Slide { slider, committed }) if slider.id == drag.slider.id => {
                    Some(Drag {
                        // Scrolled out of the bottom panel it has no track: the last one stays.
                        rect: if t.rect[2] > 0.0 { t.rect } else { drag.rect },
                        slider: slider.clone(),
                        committed: *committed,
                        value: drag.value,
                    })
                }
                _ => None,
            });
        }
        // Focus stays on its control while that can be focused, else moves to the first button of
        // a modal page (a page without: its first choice, else its first slider).
        let focusables = || self.targets.iter().filter(|t| t.focusable);
        let kept = self
            .focus
            .take()
            .filter(|key| focusables().any(|t| &t.key == key));
        let slides = |t: &&Target| matches!(t.run, Some(Run::Slide { .. }));
        let first = || {
            let button = |t: &&Target| t.key.starts_with("button/");
            let first = focusables().min_by_key(|t| (!button(t), slides(t), t.order));
            first.filter(|_| self.modal)
        };
        self.focus = kept.or_else(|| first().map(|t| t.key.clone()));
    }

    /// A modal page is open: its scrim covers the window.
    pub(crate) fn modal(&self) -> bool {
        self.modal
    }

    /// Takes the keyboard focus off the HUD; an open modal page keeps its own.
    pub fn blur(&mut self) {
        if !self.modal {
            self.focus = None;
        }
    }

    /// Scrolls the bottom panel when it is what shows at `(x, y)` physical window pixels and has
    /// more than fits, by `points` logical pixels (> 0: up).
    pub fn wheel(&mut self, points: f32, x: f32, y: f32) {
        if self.modal || !points.is_finite() || !self.claims(x, y) {
            return;
        }
        let Some(observation) = &self.observation else {
            return;
        };
        if observation.region_rect("document").is_some() && self.surface_at(x, y) == Some(0) {
            if let Some(to) = observation.scroll_bottom_by(self.scroll, points) {
                self.scroll = to;
            }
        }
    }

    /// The HUD has the keyboard focus: the keys [`Self::key`] takes are its own.
    pub fn focused(&self) -> bool {
        self.drawn && self.focus.is_some()
    }

    fn slides(&self, target: usize) -> bool {
        matches!(self.targets[target].run, Some(Run::Slide { .. }))
    }

    /// A key: moves the focus among the targets it can be on (wrapping), runs the focused one
    /// or moves the focused slider. What the bottom panel has scrolled out is scrolled into view.
    /// Without a modal page nothing happens until Tab gives the HUD the focus. `waiting` is the
    /// value a slider gets from what is still to run: its keys go on from there.
    pub fn key(&mut self, nav: Nav, waiting: impl Fn(&str) -> Option<f64>) -> Option<Action> {
        let starts = self.modal || matches!(nav, Nav::Tab | Nav::BackTab);
        if !self.drawn || (self.focus.is_none() && !starts) {
            return None;
        }
        let mut focusables: Vec<usize> = (0..self.targets.len())
            .filter(|&i| self.targets[i].focusable)
            .collect();
        focusables.sort_by_key(|&i| self.targets[i].order);
        let at = self
            .focus
            .as_ref()
            .and_then(|key| focusables.iter().position(|&i| &self.targets[i].key == key));
        let n = focusables.len() as i32;
        match (nav, at) {
            (_, None) if n == 0 => None,
            (Nav::Activate, Some(at)) => {
                let target = &self.targets[focusables[at]];
                self.used.clone_from(&target.key);
                target.run.as_ref().and_then(Run::action)
            }
            (Nav::Activate, None) => None,
            (Nav::Left | Nav::Right, Some(at)) if self.slides(focusables[at]) => {
                let target = &self.targets[focusables[at]];
                let Some(Run::Slide { slider, committed }) = &target.run else {
                    return None;
                };
                // The authored bounds, not the drawn track: the
                // slider can still be scrolled out of view.
                let from = waiting(&slider.id).unwrap_or(*committed);
                let unit = if slider.integer {
                    1.0
                } else {
                    (slider.max - slider.min) / 20.0
                };
                let step = slider.step.unwrap_or(unit);
                let step = if nav == Nav::Right { step } else { -step };
                let value = slider.snap(from + step).ok()?;
                self.used.clone_from(&target.key);
                (value != from).then(|| {
                    Action::Gameplay(RuntimeCommand::Slide {
                        widget: slider.id.clone(),
                        value,
                    })
                })
            }
            (_, at) => {
                let step = if matches!(nav, Nav::Next | Nav::Tab | Nav::Right) {
                    1
                } else {
                    -1
                };
                let start = if nav == Nav::BackTab { n - 1 } else { 0 };
                let next = at.map_or(start, |at| (at as i32 + step).rem_euclid(n)) as usize;
                let target = &self.targets[focusables[next]];
                self.focus = Some(target.key.clone());
                let observation = self.observation.as_ref();
                let shown =
                    observation.and_then(|o| o.scroll_bottom_to_focus(self.scroll, &target.id));
                self.scroll = shown.unwrap_or(self.scroll);
                None
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn hovered(&self) -> Option<String> {
        self.shown.marks.hovered.clone()
    }

    #[cfg(test)]
    pub(crate) fn focus_on(&mut self, key: &str) {
        self.focus = Some(key.to_owned());
    }

    #[cfg(test)]
    pub(crate) fn mark_drawn(&mut self) {
        self.drawn = true;
    }

    #[cfg(test)]
    pub(crate) fn target_centre(&self, key: &str) -> Option<(f32, f32)> {
        let t = self.targets.iter().find(|t| t.key == key)?;
        let [x, y, w, h] = t.rect.map(|v| v * self.scale);
        Some((x + w / 2.0, y + h / 2.0))
    }

    /// Whether using the target `key` of the HUD as last prepared can still give `action`: a
    /// click waits for the frame to run, and the game can be paused, replaced or on another page
    /// (with a button of its own for the same command) by then.
    pub fn allows(&self, key: &str, action: &Action) -> bool {
        self.targets
            .iter()
            .filter(|t| t.key == key)
            .filter_map(|t| t.run.as_ref())
            .any(|run| run.gives(action))
    }

    /// The release that comes next belongs to the HUD.
    pub fn owns_release(&self) -> bool {
        self.owns_release
    }

    /// Whether a press at `(x, y)` physical window pixels lands on the drawn HUD.
    pub fn claims(&self, x: f32, y: f32) -> bool {
        if !self.drawn || self.list.is_none() {
            return false;
        }
        let (x, y) = (x / self.scale, y / self.scale);
        self.modal || self.areas.iter().any(|(r, _)| contains(r, x, y))
    }

    /// The topmost surface at `(x, y)` physical window pixels.
    fn surface_at(&self, x: f32, y: f32) -> Option<usize> {
        let (x, y) = (x / self.scale, y / self.scale);
        let on = |(r, _): &&([f32; 4], usize)| contains(r, x, y);
        self.areas.iter().filter(on).map(|(_, s)| *s).max()
    }

    fn target_at(&self, x: f32, y: f32) -> Option<&Target> {
        // Only the topmost surface there gets the press, also where it has no target (egui's
        // areas do the same); on it, later targets are drawn over earlier ones.
        let top = self.surface_at(x, y)?;
        let (x, y) = (x / self.scale, y / self.scale);
        self.targets
            .iter()
            .rev()
            .find(|t| t.surface == top && t.hit(x, y))
    }

    /// Routes one pointer event at `(x, y)` physical window pixels: whether the HUD took it
    /// (nothing else may see it then), and the action of a completed click or drag. Moves are
    /// never taken; one moves the slider being dragged.
    pub fn pointer(&mut self, kind: Pointer, x: f32, y: f32) -> (bool, Option<Action>) {
        match kind {
            Pointer::Move => {
                if let Some(drag) = &mut self.drag {
                    drag.value = drag.at(x / self.scale);
                }
                (false, None)
            }
            Pointer::Down => {
                let take = self.claims(x, y);
                self.owns_release = take;
                self.blur();
                self.pressed = None;
                self.drag = None;
                let target = self.target_at(x, y).filter(|_| take);
                match target.map(|t| (&t.run, t)) {
                    Some((Some(Run::Slide { slider, committed }), t)) => {
                        let mut drag = Drag {
                            rect: t.rect,
                            slider: slider.clone(),
                            committed: *committed,
                            value: *committed,
                        };
                        drag.value = drag.at(x / self.scale);
                        self.drag = Some(drag);
                    }
                    // A target that does nothing now does not start a click: it could do
                    // something by the release.
                    Some((run, t)) => {
                        let action = run.as_ref().and_then(Run::action);
                        self.pressed = action.map(|a| (t.key.clone(), a));
                    }
                    None => {}
                }
                (take, None)
            }
            Pointer::Up => {
                let take = std::mem::take(&mut self.owns_release);
                let pressed = self.pressed.take();
                if let Some(drag) = self.drag.take() {
                    self.used = format!("slider/{}", drag.slider.id);
                    let slide = (take && drag.value != drag.committed).then(|| {
                        Action::Gameplay(RuntimeCommand::Slide {
                            widget: drag.slider.id.clone(),
                            value: drag.value,
                        })
                    });
                    return (take, slide);
                }
                let clicked = pressed
                    .filter(|(key, _)| take && self.target_at(x, y).is_some_and(|t| &t.key == key));
                let action = clicked.map(|(key, action)| {
                    self.used = key;
                    action
                });
                (take, action)
            }
        }
    }

    /// A press that egui, the game or the readout got instead: the next release is not the
    /// HUD's, nor is the keyboard any more.
    pub fn yield_press(&mut self) {
        self.blur();
        self.owns_release = false;
        self.pressed = None;
        self.drag = None;
    }

    /// Something else is over the point of the release to come: a click runs nothing, while a
    /// slider keeps where it was dragged.
    pub(crate) fn cover_click(&mut self) {
        self.pressed = None;
    }

    /// Drops a pending click or drag without running it (focus lost, pointer
    /// captured). The release that follows, if any, is still taken.
    pub fn cancel(&mut self) {
        self.pressed = None;
        self.drag = None;
    }

    /// The document of `g` in the adapter's schema (an empty one without a document). Its fonts
    /// are loaded under their document IDs; one that is not ready yet is drawn with the default
    /// font. Gives the document's prepared images new handles.
    fn convert(&mut self, g: &Gameplay) -> Result<adapter::UiDocument> {
        self.textures.clear();
        let old = std::mem::take(&mut self.images);
        let Some(core) = &g.compiled.ui else {
            let empty = serde_json::json!({
                "session_controls": false, "locale": "en", "catalogs": {}, "widgets": []
            });
            return serde_json::from_value(empty).context("empty ui.document");
        };
        let mut doc = core.clone();
        // The engine resolves the fade (direction, timing, caption): [`Shown::fade`].
        doc.fade = None;
        if doc.session_controls {
            // Save and load read as `bound_ui::chrome` gives them: the catalog's text, else the
            // built-in one.
            if doc.catalogs.is_empty() {
                doc.catalogs.insert(doc.locale.clone(), BTreeMap::new());
            }
            for catalog in doc.catalogs.values_mut() {
                for (key, text) in [("axiom.save", "SAVE / 存檔"), ("axiom.load", "LOAD / 讀檔")]
                {
                    let entry = catalog.entry(key.to_owned());
                    entry.or_insert_with(|| text.to_owned());
                }
            }
        }
        let (fonts, shared) = (&self.fonts, self.shares_fonts);
        self.loaded_fonts.retain(|id, _| {
            let keep = g.fonts.contains_key(id);
            if !keep && !shared {
                fonts.remove_font_family(id);
            }
            keep
        });
        for (id, font) in &g.fonts {
            // Loading an ID again replaces its font.
            if self.loaded_fonts.get(id) != Some(&font.family) {
                self.fonts
                    .load_font_bytes_shared(id, font.bytes.to_vec())
                    .map_err(anyhow::Error::msg)
                    .with_context(|| format!("load font {}", font.path))?;
                self.loaded_fonts.insert(id.clone(), font.family.clone());
            }
        }
        for (id, image) in &g.images {
            let kept = old.iter().find(|(_, o)| o.key == image.key);
            let handle = kept.map_or_else(
                || {
                    self.last_image += 1;
                    ResourceHandle::new(self.last_image, 1)
                },
                |(handle, _)| *handle,
            );
            let [w, h] = image.image.size;
            self.textures.insert(
                id.clone(),
                adapter::UploadedTextureInfo {
                    handle,
                    width: w as f32,
                    height: h as f32,
                },
            );
            self.images.push((handle, image.clone()));
        }
        adapter_document(&doc)
    }

    /// Something on it changes with time alone.
    pub(crate) fn pulses(&self) -> bool {
        self.shown.time != 0.0
    }

    /// Reads the fonts and images of the content again.
    pub(crate) fn reload(&mut self) {
        self.source = None;
    }

    /// What the last lowering draws.
    pub(crate) fn commands(&self) -> &[DisplayCmd] {
        self.list.as_ref().map_or(&[], |list| &list.commands)
    }

    /// The document's images with their handles.
    pub(crate) fn pictures(&self) -> &[(ResourceHandle, Arc<PreparedImage>)] {
        &self.images
    }

    /// The layout of the last lowering, in logical window coordinates.
    pub fn observation(&self) -> Option<&adapter::LayoutObservation> {
        self.observation.as_ref()
    }

    /// `observe`'s `ui_layout` (plan M3) in window pixels, as the egui HUD reports it
    /// (`bound_ui::layout_observation`): the document's regions (with the session controls in the
    /// top-right one), its panels and the widgets in them; not the bottom document panel or the
    /// widgets outside panels. None when no region or panel is drawn.
    pub fn ui_layout(&self) -> Option<serde_json::Value> {
        let mut observation = self.observation.clone()?;
        observation.widgets.retain(|w| w.panel.is_some());
        observation.regions.retain(|r| r.region != "document");
        // The adapter's own additions, not part of the engine's `ui_layout`.
        observation.hit_targets.clear();
        observation.focus_order.clear();
        observation.focus_commands.clear();
        observation.bottom_scroll = None;
        for w in &mut observation.widgets {
            w.content_rect = None;
        }
        if observation.panels.is_empty() && observation.regions.is_empty() {
            return None;
        }
        // Diagnostics about what is left out go with it.
        let named: std::collections::BTreeSet<String> = observation
            .regions
            .iter()
            .map(|r| format!("region:{}", r.region))
            .chain(observation.panels.iter().map(|p| format!("panel:{}", p.id)))
            .chain(
                observation
                    .widgets
                    .iter()
                    .map(|w| format!("widget:{}", w.id)),
            )
            .collect();
        observation.diagnostics.retain(|d| match d {
            adapter::UiLayoutDiagnostic::UiOffscreen { id, .. } => named.contains(id),
            adapter::UiLayoutDiagnostic::UiOverlap { ids } => {
                ids.iter().all(|id| named.contains(id))
            }
        });
        observation.scale = (observation.scale * self.scale * 1000.0).round() / 1000.0;
        let px = |v: &mut f32| *v = (*v * self.scale * 10.0).round() / 10.0;
        observation.screen.iter_mut().for_each(px);
        let rects = observation
            .regions
            .iter_mut()
            .map(|r| &mut r.rect)
            .chain(observation.panels.iter_mut().map(|p| &mut p.rect))
            .chain(observation.widgets.iter_mut().map(|w| &mut w.rect));
        for rect in rects {
            rect.iter_mut().for_each(px);
        }
        for d in &mut observation.diagnostics {
            if let adapter::UiLayoutDiagnostic::UiOffscreen { rect, .. } = d {
                rect.iter_mut().for_each(px);
            }
        }
        serde_json::to_value(observation).ok()
    }

    /// Draws the HUD over `target` (a finished frame), compositing over what is there. A
    /// target the overlay cannot draw on is refused ([`crate::ui_host::check_target`]).
    /// Submits its own command buffer (Axiom UI GAPS G-1).
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        scale: f32,
    ) -> Result<u32> {
        let Some(list) = &self.list else {
            return Ok(0);
        };
        crate::ui_host::check_target(target)?;
        let format = target.format();
        let gpu = Gpu::get(&mut self.gpu, device, queue, format);
        gpu.upload(queue, &self.images, &list.commands);
        let size = [target.width(), target.height()];
        let viewport = crate::ui_host::viewport(size, self.area, scale);
        // Without the target's texture a fading widget is blended straight onto it: a window's
        // surface need not allow copies from it.
        let view = target.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("content HUD"),
        });
        let stats = gpu
            .renderer
            .encode_to_view(
                device,
                queue,
                &mut encoder,
                &view,
                None,
                viewport,
                list,
                &self.fonts,
                None,
                None,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))
            .context("draw ui.document")?;
        queue.submit([encoder.finish()]);
        self.drawn = true;
        Ok(stats.draw_calls)
    }
}

impl Default for ContentHud {
    fn default() -> Self {
        Self::new()
    }
}

/// A device and a target of `size` a HUD can be drawn on; none on a machine without a GPU.
///
/// The tests share one device, as the window has one: with many made and dropped at a time, some
/// textures are dead ones, as after an idle time (`gpu_idle`). Without a graphics card each has
/// its own: with one for all the unit tests ended with the exit code 0x87D on such a machine
/// (once, cause not found).
#[cfg(test)]
pub(crate) fn test_target(size: [u32; 2]) -> Option<(wgpu::Device, wgpu::Queue, wgpu::Texture)> {
    static SHARED: std::sync::OnceLock<Option<(wgpu::Device, wgpu::Queue, bool)>> =
        std::sync::OnceLock::new();
    let (mut device, mut queue, software) = SHARED.get_or_init(test_device).clone()?;
    if software {
        (device, queue, _) = test_device()?;
    }
    crate::gpu_idle::take_dead_texture(&device);
    let target = test_texture(&device, size);
    Some((device, queue, target))
}

/// The same on a device of its own.
#[cfg(test)]
pub(crate) fn other_target(size: [u32; 2]) -> Option<(wgpu::Device, wgpu::Queue, wgpu::Texture)> {
    let (device, queue, _) = test_device()?;
    let target = test_texture(&device, size);
    Some((device, queue, target))
}

/// `true`: it draws without a graphics card.
#[cfg(test)]
fn test_device() -> Option<(wgpu::Device, wgpu::Queue, bool)> {
    // Kept for the process: with the last instance the driver is unloaded, and tests in other
    // threads crash in it now and then.
    static INSTANCE: std::sync::OnceLock<wgpu::Instance> = std::sync::OnceLock::new();
    let instance = INSTANCE.get_or_init(|| wgpu::Instance::new(&Default::default()));
    let Some(gpu) =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        eprintln!("no GPU adapter: skipped");
        return None;
    };
    let software = gpu.get_info().device_type == wgpu::DeviceType::Cpu;
    let (device, queue) =
        pollster::block_on(gpu.request_device(&Default::default(), None)).unwrap();
    Some((device, queue, software))
}

#[cfg(test)]
pub(crate) fn test_texture(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("HUD target"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{ActionMap, WorldRuntime};

    fn pack(name: &str) -> WorldRuntime {
        let world = axiom_core::ContentPackage::load(
            format!("{}/../../content/{name}", env!("CARGO_MANIFEST_DIR")),
            &crate::installed_registry().authoring,
        )
        .unwrap()
        .world;
        let mut r = WorldRuntime::new(world, 1, crate::installed_registry()).unwrap();
        r.step(&ActionMap::default());
        r
    }

    fn input(live: bool) -> HudInput<'static> {
        HudInput {
            live,
            ..Default::default()
        }
    }

    /// The HUD of `r` laid out for a 1280 × 720 window at scale 1, treated as drawn.
    fn hud(r: &WorldRuntime, live: bool) -> ContentHud {
        let mut hud = ContentHud::new();
        hud.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(live))
            .unwrap();
        hud.drawn = true;
        hud
    }

    fn again(h: &mut ContentHud, g: &Gameplay, input: HudInput) {
        h.prepare(Some(g), 1280, 720, 1.0, input).unwrap();
    }

    fn centre(hud: &ContentHud, key: &str) -> (f32, f32) {
        let t = hud
            .targets
            .iter()
            .find(|t| t.key == key)
            .unwrap_or_else(|| panic!("no target {key}"));
        (t.rect[0] + t.rect[2] / 2.0, t.rect[1] + t.rect[3] / 2.0)
    }

    /// Press and release at `at` and `to`: (press taken, release taken, command run).
    fn click(
        hud: &mut ContentHud,
        at: (f32, f32),
        to: (f32, f32),
    ) -> (bool, bool, Option<RuntimeCommand>) {
        let (down, none) = hud.pointer(Pointer::Down, at.0, at.1);
        assert!(none.is_none(), "a press runs nothing");
        let (up, action) = hud.pointer(Pointer::Up, to.0, to.1);
        let command = action.map(|a| match a {
            Action::Gameplay(c) => c,
            _ => panic!("the HUD only runs gameplay commands"),
        });
        (down, up, command)
    }

    /// The key of the target of the choice `id`.
    fn choice_key(h: &ContentHud, id: &str) -> String {
        let end = format!("/{id}");
        let is = |t: &&Target| t.key.starts_with("choice/") && t.key.ends_with(&end);
        h.targets.iter().find(is).unwrap().key.clone()
    }

    /// A click on each ADV choice runs the `choose` command the egui HUD runs for it; paused,
    /// the same click is taken but runs nothing; a press that moves to another choice before
    /// its release runs nothing; a press beside the HUD is not taken.
    #[test]
    fn clicks_on_the_adv_choices_run_their_choose_command() {
        let mut r = pack("adv");
        let (node, choices) = {
            let g = r.state().gameplay.as_ref().unwrap();
            let node = g.compiled.nodes[g.node.unwrap()].id.clone();
            let ids: Vec<String> = g.choices().iter().map(|c| c.id.clone()).collect();
            (node, ids)
        };
        assert!(choices.len() >= 2, "the ADV start offers two choices");
        let mut paused = hud(&r, false);
        let at = centre(&paused, &choice_key(&paused, &choices[0]));
        assert_eq!(click(&mut paused, at, at), (true, true, None));

        let mut h = hud(&r, true);
        for id in &choices {
            let at = centre(&h, &choice_key(&h, id));
            let expected = RuntimeCommand::Choose {
                node: node.clone(),
                choice: id.clone(),
            };
            assert_eq!(click(&mut h, at, at), (true, true, Some(expected)));
        }
        let first = centre(&h, &choice_key(&h, &choices[0]));
        let second = centre(&h, &choice_key(&h, &choices[1]));
        assert_eq!(click(&mut h, first, second), (true, true, None));
        assert_eq!(click(&mut h, (2.0, 2.0), first), (false, false, None));

        // Not drawn yet: nothing is visible, nothing is taken.
        h.drawn = false;
        assert_eq!(click(&mut h, first, first), (false, false, None));

        // The chosen command moves the story on; the next lowering offers the next node.
        r.command(&RuntimeCommand::Choose {
            node,
            choice: choices[0].clone(),
        })
        .unwrap();
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        assert!(
            !h.targets
                .iter()
                .any(|t| t.key.ends_with(&format!("/{}", choices[0]))),
            "the first node's choices are gone"
        );
    }

    /// The choice rectangles the HUD uses are the button backgrounds the adapter
    /// draws for the choices, and hold their labels, at scale 1 and 2.
    #[test]
    fn choice_targets_are_the_drawn_choice_buttons() {
        let r = pack("adv");
        let g = r.state().gameplay.as_ref().unwrap();
        for scale in [1.0, 2.0] {
            let mut h = ContentHud::new();
            let [width, height] = [1280.0, 720.0].map(|v| (v * scale) as u32);
            h.prepare(Some(g), width, height, scale, input(true))
                .unwrap();
            let list = h.list.as_ref().unwrap();
            let backgrounds: Vec<[f32; 4]> = list
                .commands
                .iter()
                .filter_map(|c| match c {
                    axiom_ui::DisplayCmd::DrawGeometry {
                        shape: axiom_ui::Shape::Rect { x, y, w, h, .. },
                        ..
                    } => Some([*x, *y, *w, *h]),
                    _ => None,
                })
                .collect();
            let choices = g.choices();
            assert!(choices.len() >= 2);
            for choice in choices {
                let label = g.text(&choice.text);
                let t = h
                    .targets
                    .iter()
                    .find(|t| t.key == choice_key(&h, &choice.id))
                    .unwrap();
                // The observation rounds to tenths of a pixel.
                let same = |b: &[f32; 4]| (0..4).all(|i| (b[i] - t.rect[i]).abs() <= 0.1);
                assert!(
                    backgrounds.iter().any(same),
                    "no button drawn at {:?} (scale {scale})",
                    t.rect
                );
                let (x, y) = list
                    .commands
                    .iter()
                    .find_map(|c| match c {
                        axiom_ui::DisplayCmd::DrawGlyphRun { text, x, y, .. } if *text == label => {
                            Some((*x, *y))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("label {label} not drawn"));
                assert!(
                    contains(&t.rect, x, y),
                    "{label} at {x},{y} outside {:?}",
                    t.rect
                );
            }
        }
    }

    /// Under an open modal page every press is the HUD's, and only the page's buttons run.
    #[test]
    fn under_a_modal_page_only_its_buttons_run() {
        let mut r = pack("axiom-town");
        r.command(&RuntimeCommand::Open {
            page: "pause".into(),
        })
        .unwrap();
        let mut h = hud(&r, true);
        assert!(
            h.claims(2.0, 2.0),
            "the scrim takes presses outside the page"
        );
        let doc = r
            .state()
            .gameplay
            .as_ref()
            .unwrap()
            .compiled
            .ui
            .clone()
            .unwrap();
        let page = &doc.pages["pause"];
        let observation = h.observation.clone().unwrap();
        let mut on_page_buttons = 0;
        for t in &h.targets {
            let id = t
                .key
                .trim_start_matches("button/")
                .trim_start_matches("choice/");
            let panel = observation
                .widgets
                .iter()
                .find(|w| w.id == id)
                .and_then(|w| w.panel.as_deref());
            let inside = t.key.starts_with("button/") && on_page(&observation, page, panel);
            assert_eq!(t.run.is_some(), inside, "{}", t.key);
            on_page_buttons += usize::from(inside);
        }
        assert!(on_page_buttons >= 2, "the pause page has buttons");
        let resume = centre(&h, "button/pause_resume");
        let (down, up, command) = click(&mut h, resume, resume);
        assert!(down && up && command.is_some(), "pause_resume runs");
    }

    /// Press and release at `at` and `to`: (press taken, release taken, action run).
    fn click_action(
        hud: &mut ContentHud,
        at: (f32, f32),
        to: (f32, f32),
    ) -> (bool, bool, Option<Action>) {
        let (down, none) = hud.pointer(Pointer::Down, at.0, at.1);
        assert!(none.is_none(), "a press runs nothing");
        let (up, action) = hud.pointer(Pointer::Up, to.0, to.1);
        (down, up, action)
    }

    fn glyphs(hud: &ContentHud) -> Vec<String> {
        hud.list
            .as_ref()
            .unwrap()
            .commands
            .iter()
            .filter_map(|c| match c {
                axiom_ui::DisplayCmd::DrawGlyphRun { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Rectangles of the focus rings drawn.
    fn rings(hud: &ContentHud) -> Vec<[f32; 4]> {
        let commands = hud.list.as_ref().unwrap().commands.iter();
        let ring = |c: &DisplayCmd| match c {
            DisplayCmd::DrawGeometry {
                shape: axiom_ui::Shape::Rect { x, y, w, h, .. },
                fill: None,
                stroke: Some(s),
                ..
            } if (s.color.r, s.color.g, s.color.b) == (255, 214, 102) => Some([*x, *y, *w, *h]),
            _ => None,
        };
        commands.filter_map(ring).collect()
    }

    fn panels(hud: &ContentHud) -> Vec<&str> {
        let o = hud.observation.as_ref().unwrap();
        o.panels.iter().map(|p| p.id.as_str()).collect()
    }

    /// A root panel with nothing visible in it is not drawn (the egui HUD skips it) until it has
    /// something to show.
    #[test]
    fn empty_root_panels_are_left_out_until_they_show_something() {
        let r = pack("axiom-town");
        let g = r.state().gameplay.as_ref().unwrap();
        assert!(g.prompt.is_none());
        let mut h = hud(&r, true);
        assert!(!panels(&h).contains(&"prompt_bar"), "{:?}", panels(&h));
        assert!(panels(&h).contains(&"tracker"));
        let shown = prompted(g, true);
        h.prepare(Some(&shown), 1280, 720, 1.0, input(true))
            .unwrap();
        assert!(panels(&h).contains(&"prompt_bar"), "{:?}", panels(&h));
        h.prepare(Some(g), 1280, 720, 1.0, input(true)).unwrap();
        assert!(!panels(&h).contains(&"prompt_bar"));
    }

    /// `ui_layout` drops the diagnostics about what it leaves out (the bottom document region,
    /// widgets outside panels) and keeps the others.
    #[test]
    fn ui_layout_drops_diagnostics_about_what_it_leaves_out() {
        use adapter::UiLayoutDiagnostic as D;
        let r = pack("axiom-town");
        let mut h = hud(&r, true);
        let o = h.observation.as_mut().unwrap();
        o.regions.push(adapter::ObservedRegion {
            region: "document".into(),
            rect: [0.0, 600.0, 1280.0, 120.0],
        });
        o.widgets.push(adapter::ObservedWidget {
            id: "loose".into(),
            panel: None,
            rect: [-50.0, 0.0, 10.0, 10.0],
            content_rect: None,
        });
        o.diagnostics = vec![
            D::UiOverlap {
                ids: ["region:document".into(), "panel:dialog".into()],
            },
            D::UiOffscreen {
                id: "widget:loose".into(),
                rect: [-50.0, 0.0, 10.0, 10.0],
            },
            D::UiOverlap {
                ids: ["widget:loose".into(), "widget:title".into()],
            },
            D::UiOverlap {
                ids: ["panel:tracker".into(), "panel:dialog".into()],
            },
        ];
        let layout = h.ui_layout().unwrap();
        assert_eq!(
            layout["diagnostics"],
            serde_json::json!([{"code": "ui_overlap", "ids": ["panel:tracker", "panel:dialog"]}])
        );
    }

    /// While a modal page is open, a page opened before it is not drawn and its buttons do
    /// nothing (the settings page opened from the pause menu replaces it on screen).
    #[test]
    fn a_page_under_the_top_modal_page_is_not_drawn() {
        let mut r = pack("axiom-town");
        for page in ["pause", "settings"] {
            r.command(&RuntimeCommand::Open { page: page.into() })
                .unwrap();
        }
        let h = hud(&r, true);
        assert!(panels(&h).contains(&"settings_menu"), "{:?}", panels(&h));
        assert!(!panels(&h).contains(&"pause_menu"), "{:?}", panels(&h));
        assert!(!h.targets.iter().any(|t| t.key == "button/pause_resume"));
        assert!(h.targets.iter().any(|t| t.key == "button/settings_back"));
    }

    /// Below a development bar the whole HUD moves down: the list is drawn under the bar, every
    /// target and area is below it, the screen stays the window and a click runs the button
    /// drawn there.
    #[test]
    fn below_a_bar_the_hud_and_its_targets_move_down() {
        let mut r = pack("axiom-town");
        r.command(&RuntimeCommand::Open {
            page: "pause".into(),
        })
        .unwrap();
        let mut h = ContentHud::new();
        let top = 30.0;
        h.prepare(
            r.state().gameplay.as_ref(),
            1280,
            720,
            1.0,
            HudInput { top, ..input(true) },
        )
        .unwrap();
        h.drawn = true;
        assert_eq!(h.list.as_ref().unwrap().viewport_height, 720.0);
        let o = h.observation.as_ref().unwrap();
        assert_eq!(o.screen, [1280.0, 720.0]);
        assert!(h.targets.iter().all(|t| t.rect[1] >= top));
        assert!(h.areas.iter().all(|(a, _)| a[1] >= top));
        let tracker = o.panel_rect("tracker").unwrap();
        // The document keeps the scale of the whole window.
        let whole = hud(&r, true);
        let without = whole.observation().unwrap();
        assert_eq!(o.scale, without.scale);
        let moved = tracker[1] - without.panel_rect("tracker").unwrap()[1];
        assert!((moved - top).abs() < 0.2, "{tracker:?}");
        let resume = centre(&h, "button/pause_resume");
        let (down, up, command) = click(&mut h, resume, resume);
        assert!(down && up && command.is_some());
        // A bar taller than the window is cut to it.
        h.prepare(
            r.state().gameplay.as_ref(),
            1280,
            720,
            1.0,
            HudInput {
                top: 5000.0,
                ..input(true)
            },
        )
        .unwrap();
        assert_eq!(h.shown.top, 719.0);
    }

    /// `g` with `prompt` shown, and without its document when `document` is false.
    fn prompted(g: &Gameplay, document: bool) -> Gameplay {
        let mut g = g.clone();
        g.prompt = Some(crate::gameplay::Prompt {
            key: "E".into(),
            text: "Open the gate".into(),
        });
        if !document {
            let mut c = (*g.compiled).clone();
            c.ui = None;
            c.widgets.clear();
            g.compiled = Arc::new(c);
            g.images.clear();
            g.fonts.clear();
        }
        g
    }

    /// A press on a choice that cannot be used starts no click, even when it can be used by the
    /// release; and one that stops being usable while held runs nothing either.
    #[test]
    fn a_press_runs_only_what_its_target_did_when_pressed() {
        let r = pack("adv");
        let g = r.state().gameplay.as_ref().unwrap();
        let key = choice_key(&hud(&r, true), &g.choices()[0].id);
        let live = |h: &mut ContentHud, live: bool| {
            h.prepare(Some(g), 1280, 720, 1.0, input(live)).unwrap();
        };
        let mut h = hud(&r, false);
        let (x, y) = centre(&h, &key);
        assert!(h.pointer(Pointer::Down, x, y).0);
        live(&mut h, true);
        let (taken, action) = h.pointer(Pointer::Up, x, y);
        assert!(taken && action.is_none(), "pressed while paused");
        // Held through a pause.
        let (x, y) = centre(&h, &key);
        assert!(h.pointer(Pointer::Down, x, y).0);
        live(&mut h, false);
        live(&mut h, true);
        let (taken, action) = h.pointer(Pointer::Up, x, y);
        assert!(taken && action.is_none(), "paused in between");
        assert!(click(&mut h, (x, y), (x, y)).2.is_some());
        // The same button now runs another command.
        assert!(h.pointer(Pointer::Down, x, y).0);
        let mut other = prompted(g, true);
        other.prompt = None;
        let mut c = (*other.compiled).clone();
        c.nodes[g.node.unwrap()].id.push('2');
        other.compiled = Arc::new(c);
        h.source.as_mut().unwrap().0 = other.compiled.clone();
        h.prepare(Some(&other), 1280, 720, 1.0, input(true))
            .unwrap();
        let (taken, action) = h.pointer(Pointer::Up, x, y);
        assert!(taken && action.is_none(), "another node's choice");
    }

    /// A panel or region drawn over a button takes the button's clicks, whatever it holds.
    #[test]
    fn what_is_drawn_over_a_button_takes_its_clicks() {
        let r = pack("adv");
        let base = r.state().gameplay.as_ref().unwrap();
        let id_of = |choices: bool| {
            let found = base.compiled.widgets.iter().find(|w| match w {
                BoundWidget::Choices(_) => choices,
                BoundWidget::Text(..) => !choices,
                _ => false,
            });
            axiom_core::gameplay::bound_widget_id(found.unwrap()).to_owned()
        };
        let (choices, text) = (id_of(true), id_of(false));
        // Whether a click on the first choice runs it, with the text placed by `place`.
        let runs = |place: &dyn Fn(&mut serde_json::Value)| {
            let mut g = prompted(base, true);
            g.prompt = None;
            let mut c = (*g.compiled).clone();
            let mut doc = serde_json::to_value(c.ui.as_ref().unwrap()).unwrap();
            doc["panels"] = serde_json::json!([
                {"id": "under", "anchor": "center", "width": 400, "children": [choices]},
            ]);
            place(&mut doc);
            c.ui = Some(serde_json::from_value(doc).unwrap());
            g.compiled = Arc::new(c);
            let mut h = ContentHud::new();
            // Tall, so that the bottom panel (the other widgets) does not reach the centre.
            h.prepare(Some(&g), 1280, 1700, 1.0, input(true)).unwrap();
            h.drawn = true;
            let at = centre(&h, &choice_key(&h, &g.choices()[0].id));
            let (down, up, command) = click(&mut h, at, at);
            assert!(down && up);
            command.is_some()
        };
        let panel = |z: i32| {
            let text = text.clone();
            move |doc: &mut serde_json::Value| {
                doc["panels"]
                    .as_array_mut()
                    .unwrap()
                    .push(serde_json::json!({
                        "id": "over", "anchor": "center", "width": 500, "height": 300, "z": z,
                        "children": [text],
                    }));
            }
        };
        assert!(!runs(&panel(1)), "a panel over the button");
        assert!(runs(&panel(-1)), "a panel under the button");
        // Nested: the panel that holds the button's panel is drawn over the text's.
        let nested =
            |doc: &mut serde_json::Value| {
                panel(1)(doc);
                doc["panels"].as_array_mut().unwrap().push(serde_json::json!({
                "id": "top", "anchor": "center", "width": 420, "z": 2, "children": ["under"],
            }));
            };
        assert!(runs(&nested), "a panel in a panel over the text's");
        let region = |doc: &mut serde_json::Value| {
            doc["panels"][0]["z"] = 5.into();
            doc["regions"] = serde_json::json!({ text.as_str(): "center" });
        };
        assert!(!runs(&region), "regions are drawn over panels");
    }

    /// The editor's canvas draws with the fonts of the game's HUD: it takes none away.
    #[test]
    fn a_canvas_leaves_the_shared_fonts() {
        let mut r = pack("axiom-town");
        crate::bound_ui::prepare_assets(r.state.gameplay.as_mut()).unwrap();
        let game = hud(&r, true);
        let count = game.fonts.font_count();
        let mut canvas = ContentHud::for_canvas(game.fonts.clone(), 0);
        for fonts in [true, false] {
            let g = r.state.gameplay.as_mut().unwrap();
            if !fonts {
                g.fonts.clear();
            }
            canvas
                .prepare(Some(g), 1280, 720, 1.0, input(true))
                .unwrap();
            assert_eq!(canvas.loaded_fonts.is_empty(), !fonts);
            assert_eq!(game.fonts.font_count(), count);
        }
    }

    /// A changed font file replaces the font of its family instead of joining or missing it.
    #[test]
    fn a_changed_font_file_replaces_the_loaded_one() {
        let mut r = pack("axiom-town");
        crate::bound_ui::prepare_assets(r.state.gameplay.as_mut()).unwrap();
        let mut h = hud(&r, true);
        let count = h.fonts.font_count();
        let loaded = h.loaded_fonts.clone();
        assert_eq!(loaded.len(), 1);
        // The same file again keeps the font system.
        h.source = None;
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        assert_eq!(h.fonts.font_count(), count);
        let g = r.state.gameplay.as_mut().unwrap();
        for font in g.fonts.values_mut() {
            let mut bytes = (*font.bytes).clone();
            bytes.extend([0; 4]);
            *font = Arc::new(crate::bound_ui::PreparedFont {
                path: font.path.clone(),
                bytes: Arc::new(bytes),
                family: egui::FontFamily::Name("ui:changed".into()),
            });
        }
        h.source = None;
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        assert!(h.loaded_fonts.keys().eq(loaded.keys()), "the same IDs");
        assert_ne!(h.loaded_fonts, loaded, "the new file");
        assert_eq!(h.fonts.font_count(), count, "the old face is gone");
        // A font the document no longer has goes too.
        r.state.gameplay.as_mut().unwrap().fonts.clear();
        h.source = None;
        again(&mut h, r.state().gameplay.as_ref().unwrap(), input(true));
        assert!(h.loaded_fonts.is_empty() && h.fonts.font_count() < count);
    }

    /// Dragging a settings slider moves its knob with the pointer and sends one `slide` on the
    /// release, snapped to its step, wherever the release lands; a release at the committed
    /// value, a cancelled drag and a drag while paused send nothing.
    #[test]
    fn dragging_a_slider_sends_one_slide_on_release() {
        let mut r = pack("axiom-town");
        r.command(&RuntimeCommand::Open {
            page: "settings".into(),
        })
        .unwrap();
        let g = r.state().gameplay.as_ref().unwrap();
        let slider = g
            .compiled
            .widgets
            .iter()
            .find_map(|w| match w {
                BoundWidget::Slider(s) if s.id == "settings_master" => Some(s.clone()),
                _ => None,
            })
            .unwrap();
        let committed = g.slider_value(&slider);
        let mut h = hud(&r, true);
        let t = h
            .targets
            .iter()
            .find(|t| t.key == "slider/settings_master")
            .unwrap();
        assert!(matches!(t.run, Some(Run::Slide { .. })), "usable");
        let [x, y, w, height] = t.rect;
        let mid = y + height / 2.0;
        let along = |frac: f64| x + w * frac as f32;
        let target = if committed > 0.5 { 0.25 } else { 0.75 };

        let (down, _) = h.pointer(Pointer::Down, along(0.1), mid);
        assert!(down);
        assert!(matches!(
            h.pointer(Pointer::Move, along(target), mid),
            (false, None)
        ));
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        let expected = slider
            .snap(slider.min + target * (slider.max - slider.min))
            .unwrap();
        assert_eq!(
            h.shown.snapshot.slider_values["settings_master"], expected,
            "the knob shows the draft"
        );
        let (up, action) = h.pointer(Pointer::Up, 3.0, 3.0);
        assert!(up, "the release of a taken press is taken anywhere");
        match action {
            Some(Action::Gameplay(RuntimeCommand::Slide { widget, value })) => {
                assert_eq!((widget.as_str(), value), ("settings_master", expected));
            }
            _ => panic!("one slide on the release"),
        }

        // On the label above the track: the HUD's, but it sets nothing.
        let widget = h.observation().unwrap().widget_rect("settings_master");
        let label = widget.unwrap()[1] + 8.0;
        assert!(h.pointer(Pointer::Down, along(0.1), label).0);
        assert!(h.drag.is_none());
        assert!(matches!(
            h.pointer(Pointer::Up, along(0.1), label),
            (true, None)
        ));
        // The grab area holds the knob the adapter draws.
        let knob = h.list.as_ref().unwrap().commands.iter().any(|c| match c {
            DisplayCmd::DrawGeometry {
                shape: axiom_ui::Shape::Circle { x: cx, y: cy, r },
                ..
            } => *cx >= x - 0.1 && *cx <= x + w + 0.1 && *cy - r >= y && *cy + r <= y + height,
            _ => false,
        });
        assert!(knob, "the knob is inside the grab area");

        // Released where it started: the committed value, nothing to send.
        let frac = (committed - slider.min) / (slider.max - slider.min);
        h.pointer(Pointer::Down, along(frac), mid);
        assert!(h.pointer(Pointer::Up, along(frac), mid).1.is_none());
        // Something else changes the setting under a drag held still: the release still sends
        // the value shown.
        h.pointer(Pointer::Down, along(frac), mid);
        h.pointer(Pointer::Move, along(target), mid);
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        h.pointer(Pointer::Move, along(frac), mid);
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        r.command(&RuntimeCommand::Slide {
            widget: slider.id.clone(),
            value: expected,
        })
        .unwrap();
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        match h.pointer(Pointer::Up, along(frac), mid).1 {
            Some(Action::Gameplay(RuntimeCommand::Slide { value, .. })) => {
                assert_eq!(value, committed);
            }
            _ => panic!("the setting is not at the value shown any more"),
        }
        // Cancelled (focus lost) before the release.
        h.pointer(Pointer::Down, along(0.1), mid);
        h.pointer(Pointer::Move, along(target), mid);
        h.cancel();
        assert!(matches!(
            h.pointer(Pointer::Up, along(target), mid),
            (true, None)
        ));

        let mut paused = hud(&r, false);
        paused.pointer(Pointer::Down, along(0.1), mid);
        paused.pointer(Pointer::Move, along(target), mid);
        assert!(matches!(
            paused.pointer(Pointer::Up, along(target), mid),
            (true, None)
        ));
    }

    fn town(edit: impl FnOnce(&mut serde_json::Value)) -> WorldRuntime {
        let registry = crate::installed_registry();
        let mut world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town"),
            &registry.authoring,
        )
        .unwrap()
        .world;
        edit(world.resources.get_mut("ui.document").unwrap());
        WorldRuntime::new(world, 1, registry).unwrap()
    }

    /// Both halves of the knob start a drag where it is; the space past the other end of the
    /// track does not.
    #[test]
    fn a_slider_is_grabbed_by_its_track_and_its_whole_knob() {
        let mut r = pack("axiom-town");
        r.command(&RuntimeCommand::Open {
            page: "settings".into(),
        })
        .unwrap();
        for value in [0.0, 1.0] {
            r.command(&RuntimeCommand::Slide {
                widget: "settings_master".into(),
                value,
            })
            .unwrap();
            let mut h = hud(&r, true);
            let key = "slider/settings_master";
            let t = h.targets.iter().find(|t| t.key == key).unwrap();
            let Some(Run::Slide { committed, .. }) = &t.run else {
                panic!("usable")
            };
            assert_eq!(*committed, value, "the slider goes from 0 to 1");
            let [x, y, w, height] = t.rect;
            let (at, other, out) = if value == 0.0 {
                (x, x + w, 5.0)
            } else {
                (x + w, x, -5.0)
            };
            let mut grabs = |px: f32| {
                assert!(h.pointer(Pointer::Down, px, y + height / 2.0).0);
                let grabbed = h.drag.is_some();
                h.cancel();
                h.pointer(Pointer::Up, px, y);
                grabbed
            };
            assert!(grabs(at + 5.0) && grabs(at - 5.0), "the knob at {value}");
            assert!(grabs(other - out), "the track");
            assert!(!grabs(other + out), "past the track at {value}");
        }
    }

    /// A page that closes (or a game that pauses) under a drag ends it: the release is still
    /// the HUD's and sends nothing. A resize moves the track under it.
    #[test]
    fn a_drag_ends_with_its_slider_and_follows_a_resize() {
        let settings = || RuntimeCommand::Open {
            page: "settings".into(),
        };
        let mut r = pack("axiom-town");
        r.command(&settings()).unwrap();
        let track = |h: &ContentHud| {
            let key = "slider/settings_master";
            h.targets.iter().find(|t| t.key == key).unwrap().rect
        };
        let start = |h: &mut ContentHud| {
            let [x, y, w, height] = track(h);
            assert!(h.pointer(Pointer::Down, x + w * 0.1, y + height / 2.0).0);
            assert!(h.drag.is_some());
        };
        let mut h = hud(&r, true);
        start(&mut h);
        h.prepare(r.state().gameplay.as_ref(), 1600, 900, 1.0, input(true))
            .unwrap();
        assert_eq!(h.drag.as_ref().unwrap().rect, track(&h), "the new track");

        h.prepare(r.state().gameplay.as_ref(), 1600, 900, 1.0, input(false))
            .unwrap();
        assert!(matches!(h.pointer(Pointer::Up, 5.0, 5.0), (true, None)));

        let mut h = hud(&r, true);
        start(&mut h);
        r.command(&RuntimeCommand::Close { page: None }).unwrap();
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        assert!(matches!(h.pointer(Pointer::Up, 5.0, 5.0), (true, None)));
    }

    /// Without a modal page, Tab gives the HUD the focus and Enter runs the focused choice; until
    /// then, after a press and after Escape the keys are the game's alone.
    #[test]
    fn tab_and_enter_choose_an_adv_choice() {
        let r = pack("adv");
        let g = r.state().gameplay.as_ref().unwrap();
        let mut h = hud(&r, true);
        for nav in [Nav::Activate, Nav::Next, Nav::Prev] {
            assert!(h.key(nav, |_| None).is_none() && h.focus.is_none());
        }
        let second = &g.choices()[1].id;
        let key = choice_key(&h, second);
        let count = h.targets.len();
        for _ in 0..count {
            h.key(Nav::Tab, |_| None);
            if h.focus.as_ref() == Some(&key) {
                break;
            }
        }
        again(&mut h, g, input(true));
        assert_eq!(rings(&h).len(), 1, "the focus shows");
        match h.key(Nav::Activate, |_| None) {
            Some(Action::Gameplay(RuntimeCommand::Choose { choice, .. })) => {
                assert_eq!(&choice, second);
            }
            _ => panic!("Enter runs the focused choice"),
        }
        h.blur();
        again(&mut h, g, input(true));
        assert!(rings(&h).is_empty() && h.key(Nav::Activate, |_| None).is_none());
        h.key(Nav::BackTab, |_| None);
        let last = h.targets.iter().rfind(|t| t.focusable).unwrap().key.clone();
        assert_eq!(h.focus, Some(last));
        h.pointer(Pointer::Down, 2.0, 2.0);
        assert!(h.focus.is_none(), "a press elsewhere takes the focus off");
        // Paused, a choice cannot be used.
        let mut paused = hud(&r, false);
        for _ in 0..count {
            paused.key(Nav::Tab, |_| None);
            assert_ne!(paused.focus.as_ref(), Some(&key));
        }
    }

    /// The left and right arrows move a focused slider by its step, and stop at its ends.
    #[test]
    fn arrows_move_a_focused_slider() {
        let mut r = pack("axiom-town");
        for page in ["pause", "settings"] {
            r.command(&RuntimeCommand::Open { page: page.into() })
                .unwrap();
        }
        let slides = |r: &mut WorldRuntime, h: &mut ContentHud, nav: Nav| -> Option<f64> {
            again(h, r.state().gameplay.as_ref().unwrap(), input(true));
            let action = h.key(nav, |_| None)?;
            assert!(h.allows(&h.used.clone(), &action));
            let Action::Gameplay(command) = action else {
                panic!("a slider slides")
            };
            r.command(&command).unwrap();
            match command {
                RuntimeCommand::Slide { widget, value } => {
                    assert_eq!(widget, "settings_master");
                    Some(value)
                }
                other => panic!("{other:?}"),
            }
        };
        let mut h = hud(&r, true);
        assert!(
            h.focus.as_ref().unwrap().starts_with("button/"),
            "a button first"
        );
        for _ in 0..h.targets.len() {
            if h.focus.as_deref() != Some("slider/settings_master") {
                h.key(Nav::Next, |_| None);
            }
        }
        assert_eq!(h.focus.as_deref(), Some("slider/settings_master"));
        while slides(&mut r, &mut h, Nav::Left).is_some() {}
        let slider = r.state().gameplay.as_ref().unwrap();
        let slider = slider.slider("settings_master").unwrap().clone();
        let up: Vec<f64> = std::iter::from_fn(|| slides(&mut r, &mut h, Nav::Right)).collect();
        assert!(up.len() > 1 && up.windows(2).all(|w| w[0] < w[1]), "{up:?}");
        assert_eq!(*up.last().unwrap(), slider.max);
        assert_eq!(h.focus.as_deref(), Some("slider/settings_master"));
    }

    /// The session controls say that the game is paused, in the content's words.
    #[test]
    fn the_session_controls_say_the_game_is_paused() {
        let r = pack("adv");
        let g = r.state().gameplay.as_ref().unwrap();
        let words = crate::bound_ui::chrome(g, "axiom.paused", "PAUSED / 按 RUN 繼續");
        let mut h = hud(&r, true);
        for paused in [true, false] {
            again(
                &mut h,
                g,
                HudInput {
                    paused,
                    ..input(!paused)
                },
            );
            assert_eq!(glyphs(&h).contains(&words), paused);
        }
    }

    /// A root panel over the bottom document panel covers it and takes its clicks.
    #[test]
    fn a_root_panel_covers_the_bottom_panel() {
        let mut world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/adv"),
            &crate::installed_registry().authoring,
        )
        .unwrap()
        .world;
        let doc = world.resources.get_mut("ui.document").unwrap();
        doc["panels"] = serde_json::json!([{
            "id": "over", "anchor": "bottom", "width": 900, "height": 600, "children": ["over_save"],
        }]);
        doc["widgets"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "kind": "button", "id": "over_save", "text": "title",
                "command": {"kind": "locale", "locale": "en"},
            }));
        let mut r = WorldRuntime::new(world, 1, crate::installed_registry()).unwrap();
        r.step(&ActionMap::default());
        let mut h = hud(&r, true);
        let g = r.state().gameplay.as_ref().unwrap();
        let choice = centre(&h, &choice_key(&h, &g.choices()[0].id));
        assert_eq!(click(&mut h, choice, choice), (true, true, None));
        let over = centre(&h, "button/over_save");
        assert!(matches!(
            click(&mut h, over, over).2,
            Some(RuntimeCommand::Locale { .. })
        ));
    }

    /// Two widgets that show the same choices are separate stops for Tab, also where joining
    /// their IDs with the choices' would give the same text.
    #[test]
    fn tab_passes_two_widgets_with_the_same_choices() {
        let r = pack("adv");
        let mut g = r.state().gameplay.as_ref().unwrap().clone();
        let mut c = (*g.compiled).clone();
        let choices = &mut c.nodes[g.node.unwrap()].choices;
        choices[0].id = "x/y".into();
        choices[1].id = "y".into();
        let first = c.widgets.iter().find_map(|w| match w {
            BoundWidget::Choices(id) => Some(id.clone()),
            _ => None,
        });
        let again = format!("{}/x", first.unwrap());
        c.widgets.push(BoundWidget::Choices(again.clone()));
        let doc = c.ui.as_mut().unwrap();
        doc.widgets.push(
            serde_json::from_value(serde_json::json!({"kind": "choices", "id": again})).unwrap(),
        );
        g.compiled = Arc::new(c);
        let mut h = ContentHud::new();
        h.prepare(Some(&g), 1280, 720, 1.0, input(true)).unwrap();
        h.drawn = true;
        let count = h.targets.iter().filter(|t| t.focusable).count();
        let choices = h.targets.iter().filter(|t| t.key.starts_with("choice/"));
        assert_eq!(choices.count(), g.choices().len() * 2);
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..count {
            h.key(Nav::Tab, |_| None);
            seen.insert(h.focus.clone().unwrap());
        }
        assert_eq!(seen.len(), count, "every button once");
    }

    /// A page opened after a modal one is drawn under its scrim and does not cover its buttons.
    #[test]
    fn a_page_opened_over_a_modal_page_does_not_cover_it() {
        let mut r = town(|doc| {
            doc["panels"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "id": "help", "anchor": "center", "width": 1200, "height": 680, "z": 9,
                    "children": ["help_text"],
                }));
            doc["widgets"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "kind": "text", "id": "help_text", "binding": {"kind": "key", "id": "title"},
                }));
            doc["pages"]["help"] = serde_json::json!({"panels": ["help"], "modal": false});
        });
        for page in ["pause", "help"] {
            r.command(&RuntimeCommand::Open { page: page.into() })
                .unwrap();
        }
        let mut h = hud(&r, true);
        assert!(panels(&h).contains(&"help"), "{:?}", panels(&h));
        let resume = centre(&h, "button/pause_resume");
        assert!(click(&mut h, resume, resume).2.is_some());
    }

    /// An action waits for the frame to run: it is allowed only while the HUD as it is then
    /// could still give it.
    #[test]
    fn a_waiting_action_is_dropped_when_the_hud_can_no_longer_give_it() {
        let mut r = pack("adv");
        let g = r.state().gameplay.as_ref().unwrap();
        let mut h = hud(&r, true);
        let at = centre(&h, &choice_key(&h, &g.choices()[0].id));
        h.pointer(Pointer::Down, at.0, at.1);
        let action = h.pointer(Pointer::Up, at.0, at.1).1.unwrap();
        let (key, save) = (h.used.clone(), "button/axiom.session.save");
        assert!(h.allows(&key, &action) && h.allows(save, &Action::Save));
        assert!(!h.allows(save, &action), "another button's");
        h.prepare(Some(g), 1280, 720, 1.0, input(false)).unwrap();
        assert!(!h.allows(&key, &action), "paused");
        assert!(h.allows(save, &Action::Save), "saving works while paused");
        let Action::Gameplay(command) = &action else {
            panic!("a choice runs a command")
        };
        r.command(command).unwrap();
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        assert!(!h.allows(&key, &action), "the story moved on");

        let mut r = pack("axiom-town");
        r.command(&RuntimeCommand::Open {
            page: "settings".into(),
        })
        .unwrap();
        let mut h = hud(&r, true);
        let slide = Action::Gameplay(RuntimeCommand::Slide {
            widget: "settings_master".into(),
            value: 0.5,
        });
        let key = "slider/settings_master";
        assert!(h.allows(key, &slide));
        assert!(!h.allows(save, &Action::Save), "under a modal page");
        r.command(&RuntimeCommand::Close { page: None }).unwrap();
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        assert!(!h.allows(key, &slide), "its page closed");
    }

    /// An authored ID that could pass for a control of the HUD is refused (the host then draws
    /// the egui HUD, where the button runs its own command).
    #[test]
    fn an_authored_id_under_the_hud_prefix_is_refused() {
        const SAVE: &str = "axiom.session.save";
        let r = town(|doc| {
            doc["widgets"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "kind": "button", "id": SAVE, "text": "settings_master",
                    "command": {"kind": "open", "page": "settings"}
                }));
            let panel = &mut doc["panels"][0]["children"];
            panel.as_array_mut().unwrap().push(SAVE.into());
        });
        let mut h = ContentHud::new();
        let error = h
            .prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap_err();
        assert!(error.to_string().contains(SAVE), "{error:#}");
    }

    /// A timed fade is drawn at the engine's amount, not at its variable's value.
    #[test]
    fn a_timed_fade_is_drawn_part_way() {
        let mut r = town(|doc| {
            doc["fade"] = serde_json::json!({
                "variable": "coins", "ticks": 4, "color": [1, 2, 3, 200], "direction": "from_color"
            });
        });
        let curtain = |r: &WorldRuntime| {
            let h = hud(r, true);
            let alpha = h
                .list
                .as_ref()
                .unwrap()
                .commands
                .iter()
                .find_map(|c| match c {
                    DisplayCmd::DrawGeometry {
                        fill: Some(axiom_ui::PaintFill::Solid(c)),
                        ..
                    } if (c.r, c.g, c.b) == (1, 2, 3) => Some(c.a),
                    _ => None,
                });
            alpha
        };
        assert_eq!(curtain(&r), None, "20 coins: fully clear");
        let g = r.state.gameplay.as_mut().unwrap();
        let coins = g.compiled.variables.iter().position(|v| v == "coins");
        g.values[coins.unwrap()] = axiom_core::gameplay::Scalar::Int(0);
        r.step(&ActionMap::default());
        assert_eq!(curtain(&r), Some(50), "a quarter of 200 after 1 of 4 steps");
    }

    /// At 2 window pixels per logical unit, window coordinates reach the choice drawn there.
    #[test]
    fn a_click_in_window_pixels_reaches_the_choice_at_scale_2() {
        let r = pack("adv");
        let g = r.state().gameplay.as_ref().unwrap();
        let mut h = ContentHud::new();
        h.prepare(Some(g), 2560, 1440, 2.0, input(true)).unwrap();
        h.mark_drawn();
        let choice = g.choices()[1].id.clone();
        let logical = centre(&h, &choice_key(&h, &choice));
        let at = (logical.0 * 2.0, logical.1 * 2.0);
        match click(&mut h, at, at) {
            (true, true, Some(RuntimeCommand::Choose { choice: c, .. })) => assert_eq!(c, choice),
            other => panic!("{other:?}"),
        }
    }

    /// An image keeps its handle while its file is the same, so it is not uploaded again, and
    /// an image that nothing draws is not uploaded at all.
    #[test]
    fn images_keep_their_handles_and_only_drawn_ones_count() {
        let mut r = pack("adv");
        crate::bound_ui::prepare_assets(r.state.gameplay.as_mut()).unwrap();
        let mut h = hud(&r, true);
        assert_eq!(h.images.len(), 1, "the station picture");
        let first = h.images[0].0;
        assert!(draws_image(&h.list.as_ref().unwrap().commands, first));
        assert!(!draws_image(
            &h.list.as_ref().unwrap().commands,
            ResourceHandle::new(first.id + 1, 1)
        ));
        h.source = None;
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        assert_eq!(h.images[0].0, first, "the same file");
        let g = r.state.gameplay.as_mut().unwrap();
        for image in g.images.values_mut() {
            Arc::make_mut(image).key.push('x');
        }
        h.source = None;
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        assert_ne!(h.images[0].0, first, "another file");
    }

    /// On a machine with a GPU: a list Axiom UI refuses to draw is not drawn; the HUD keeps the
    /// error for the host instead of failing the frame.
    #[test]
    fn a_hud_that_cannot_be_drawn_reports_it_instead_of_failing() {
        let Some((device, queue, target)) = test_target([1280, 720]) else {
            return;
        };
        let mut r = pack("adv");
        crate::bound_ui::prepare_assets(r.state.gameplay.as_mut()).unwrap();
        let mut h = hud(&r, true);
        assert!(h.render_or_fail(&device, &queue, &target, 1.0) > 0);
        assert!(h.take_failure().is_none());
        // A fading widget too, though nothing can be copied from this target (a window's surface
        // need not allow it).
        let g = r.state().gameplay.as_ref().unwrap();
        let fx = Fx(
            0,
            crate::ui_effects::Visual {
                alpha: 0.5,
                ..crate::ui_effects::Visual::IDENTITY
            },
        );
        let fading = HudInput {
            fx: Some(&fx),
            ..input(true)
        };
        again(&mut h, g, fading);
        let layer = |c: &DisplayCmd| matches!(c, DisplayCmd::Layer { .. });
        assert!(h.list.as_ref().unwrap().commands.iter().any(layer));
        assert!(h.render_or_fail(&device, &queue, &target, 1.0) > 0);
        assert!(h.take_failure().is_none());
        again(&mut h, g, input(true));
        for c in &mut h.list.as_mut().unwrap().commands {
            if let DisplayCmd::DrawImage { src_rect, .. } = c {
                src_rect.w += 100.0;
            }
        }
        assert_eq!(h.render_or_fail(&device, &queue, &target, 1.0), 0);
        let error = format!("{:#}", h.take_failure().expect("the error is kept"));
        assert!(error.contains("src_rect"), "{error}");
        assert!(h.take_failure().is_none(), "taken once");
    }

    /// The session controls of a document that keeps them: locale buttons, save and load run
    /// what the egui HUD's run, also while paused.
    #[test]
    fn session_controls_switch_locale_save_and_load() {
        let r = pack("adv");
        let g = r.state().gameplay.as_ref().unwrap();
        let doc = g.compiled.ui.as_ref().unwrap();
        assert!(doc.session_controls && doc.catalogs.len() >= 2);
        let mut h = hud(&r, false);
        let save = centre(&h, "button/axiom.session.save");
        assert!(matches!(
            click_action(&mut h, save, save),
            (true, true, Some(Action::Save))
        ));
        let load = centre(&h, "button/axiom.session.load");
        assert!(matches!(
            click_action(&mut h, load, load),
            (true, true, Some(Action::Load))
        ));
        for locale in doc.catalogs.keys() {
            let at = centre(&h, &format!("button/axiom.session.locale.{locale}"));
            match click_action(&mut h, at, at) {
                (true, true, Some(Action::Gameplay(RuntimeCommand::Locale { locale: l }))) => {
                    assert_eq!(&l, locale)
                }
                _ => panic!("locale {locale}"),
            }
        }
        let labels = glyphs(&h);
        for text in [
            crate::bound_ui::chrome(g, "axiom.save", "SAVE / 存檔"),
            crate::bound_ui::chrome(g, "axiom.load", "LOAD / 讀檔"),
        ] {
            assert!(labels.contains(&text), "{text} not drawn in {labels:?}");
        }
        let output = Some("last line");
        again(
            &mut h,
            g,
            HudInput {
                output,
                ..input(true)
            },
        );
        let labels = glyphs(&h);
        assert!(
            labels.iter().any(|l| l == "last line"),
            "the last output line"
        );
    }

    /// Without an authored prompt widget the HUD shows the interaction prompt, also for
    /// content without a document; the prompt takes no press and is not part of `ui_layout`.
    #[test]
    fn the_default_prompt_shows_without_taking_presses() {
        let r = pack("adv");
        let base = r.state().gameplay.as_ref().unwrap();
        for document in [true, false] {
            let g = prompted(base, document);
            let mut h = ContentHud::new();
            h.prepare(Some(&g), 1280, 720, 1.0, input(true)).unwrap();
            h.drawn = true;
            let text = g.prompt_text(g.prompt.as_ref().unwrap());
            assert!(glyphs(&h).contains(&text), "prompt drawn ({document})");
            if !document {
                // Nothing else is drawn: a press on the prompt goes on to the game.
                assert!(h.areas.is_empty() && !h.claims(640.0, 470.0));
                assert!(h.ui_layout().is_none());
            }
            let mut gone = g.clone();
            gone.prompt = None;
            h.prepare(Some(&gone), 1280, 720, 1.0, input(true)).unwrap();
            assert!(!glyphs(&h).contains(&text));
        }
    }

    /// Under a modal page the keys move the focus among its usable buttons, wrapping, and run
    /// the focused one, which is drawn differently (its class's `hover` look, as in egui). Without a modal page keys do nothing.
    #[test]
    fn keys_move_the_focus_on_a_modal_page() {
        let mut r = pack("axiom-town");
        let mut free = hud(&r, true);
        assert_eq!(free.focus, None);
        assert!(
            free.key(Nav::Activate, |_| None).is_none() && free.key(Nav::Next, |_| None).is_none()
        );

        r.command(&RuntimeCommand::Open {
            page: "pause".into(),
        })
        .unwrap();
        let mut h = hud(&r, true);
        let focusable: Vec<String> = h
            .targets
            .iter()
            .filter(|t| t.focusable)
            .map(|t| t.key.clone())
            .collect();
        assert!(focusable.len() >= 3, "{focusable:?}");
        assert_eq!(h.focus.as_deref(), Some(focusable[0].as_str()));
        let g = r.state().gameplay.as_ref().unwrap();
        let looks = |h: &ContentHud| h.list.clone().unwrap();
        let first = looks(&h);
        assert_eq!(
            h.shown.marks.focused.as_deref(),
            focusable[0].strip_prefix("button/")
        );
        h.key(Nav::Next, |_| None);
        assert_eq!(h.focus.as_deref(), Some(focusable[1].as_str()));
        again(&mut h, g, input(true));
        assert_eq!(
            h.shown.marks.focused.as_deref(),
            focusable[1].strip_prefix("button/")
        );
        assert_ne!(looks(&h), first, "the focus shows");
        h.key(Nav::Prev, |_| None);
        h.key(Nav::Prev, |_| None);
        assert_eq!(
            h.focus.as_deref(),
            focusable.last().map(String::as_str),
            "wraps"
        );
        h.key(Nav::Next, |_| None);
        let expected = match &h
            .targets
            .iter()
            .find(|t| t.key == focusable[0])
            .unwrap()
            .run
        {
            Some(Run::Command(c)) => c.clone(),
            _ => panic!("a page button runs a command"),
        };
        match h.key(Nav::Activate, |_| None) {
            Some(Action::Gameplay(c)) => assert_eq!(c, expected),
            _ => panic!("Enter runs the focused button"),
        }
        // Paused: nothing on the page can be used, so nothing is focused.
        let paused = hud(&r, false);
        assert_eq!(paused.focus, None);
    }

    /// The choices of a dialogue under an open modal page cannot be chosen (the page's scrim
    /// covers them).
    #[test]
    fn choices_under_a_modal_page_do_nothing() {
        let r = pack("adv");
        let mut g = r.state().gameplay.as_ref().unwrap().clone();
        let mut c = (*g.compiled).clone();
        let doc = c.ui.as_mut().unwrap();
        doc.panels.push(
            serde_json::from_value(serde_json::json!({"id": "menu", "anchor": "center"})).unwrap(),
        );
        doc.pages.insert(
            "menu".into(),
            serde_json::from_value(serde_json::json!({"panels": ["menu"]})).unwrap(),
        );
        g.compiled = Arc::new(c);
        g.pages = vec!["menu".into()];
        let mut h = ContentHud::new();
        h.prepare(Some(&g), 1280, 720, 1.0, input(true)).unwrap();
        let choices: Vec<&Target> = h
            .targets
            .iter()
            .filter(|t| t.key.starts_with("choice/"))
            .collect();
        assert!(!choices.is_empty());
        assert!(choices.iter().all(|t| t.run.is_none()));
    }

    /// A modal page opens with the focus on a button, not on a choice above it: Enter must not
    /// choose what nobody pointed at.
    #[test]
    fn a_modal_page_starts_on_a_button_before_its_choices() {
        let mut world = pack("adv").state().compiled.source.clone();
        let doc = world.resources.get_mut("ui.document").unwrap();
        for widget in [
            serde_json::json!({"kind": "choices", "id": "menu_choices"}),
            serde_json::json!({
                "kind": "button", "id": "menu_close", "text": "title",
                "command": {"kind": "close"},
            }),
        ] {
            doc["widgets"].as_array_mut().unwrap().push(widget);
        }
        doc["panels"] = serde_json::json!([{
            "id": "menu", "anchor": "center", "width": 400, "height": 400,
            "children": ["menu_choices", "menu_close"],
        }]);
        doc["pages"] = serde_json::json!({"menu": {"panels": ["menu"]}});
        let mut r = WorldRuntime::new(world, 1, crate::installed_registry()).unwrap();
        r.step(&ActionMap::default());
        r.command(&RuntimeCommand::Open {
            page: "menu".into(),
        })
        .unwrap();
        let mut h = hud(&r, true);
        let choice = |t: &&Target| t.focusable && t.key.starts_with("choice/");
        assert!(h.targets.iter().find(choice).is_some());
        assert_eq!(h.focus.as_deref(), Some("button/menu_close"));
        h.key(Nav::Prev, |_| None);
        assert!(h.focus.as_ref().unwrap().starts_with("choice/"), "above it");
    }

    /// The document's images are lowered as textured draws with the handles the HUD uploads
    /// them under (a placeholder box without them).
    #[test]
    fn images_are_drawn_from_their_uploaded_textures() {
        let r = pack("adv");
        let g = r.state().gameplay.as_ref().unwrap();
        assert!(!g.images.is_empty(), "adv has an image");
        let mut h = ContentHud::new();
        h.prepare(Some(g), 1280, 720, 1.0, input(true)).unwrap();
        assert_eq!(h.images.len(), g.images.len());
        let drawn: Vec<ResourceHandle> = h
            .list
            .as_ref()
            .unwrap()
            .commands
            .iter()
            .filter_map(|c| match c {
                axiom_ui::DisplayCmd::DrawImage { texture, .. } => Some(*texture),
                _ => None,
            })
            .collect();
        assert!(!drawn.is_empty(), "an image is drawn");
        for handle in drawn {
            assert!(h.images.iter().any(|(h, _)| *h == handle));
        }
    }

    /// The labels of the save and load buttons fit on one line (Axiom UI GAPS G-67).
    #[test]
    fn the_session_buttons_hold_their_labels_on_one_line() {
        let h = hud(&pack("adv"), true);
        let mut seen = 0;
        for c in &h.list.as_ref().unwrap().commands {
            let DisplayCmd::DrawGlyphRun {
                text,
                size,
                weight,
                font_family,
                max_width: Some(max),
                ..
            } = c
            else {
                continue;
            };
            if ["SAVE / 存檔", "LOAD / 讀檔"].contains(&text.as_str()) {
                let fonts: &dyn axiom_ui::TextMeasurer = &*h.fonts;
                let line = fonts.measure_text_weighted(text, font_family, *size, *weight, None);
                assert!(line.0 <= *max, "{text}: {} in {max}", line.0);
                seen += 1;
            }
        }
        assert_eq!(seen, 2);
    }

    /// `ui_layout` reports the document's own panels and widgets, not the HUD's additions.
    #[test]
    fn ui_layout_leaves_out_the_hud_additions() {
        let r = pack("axiom-town");
        let h = hud(&r, true);
        assert!(!h.observation().unwrap().hit_targets.is_empty());
        let layout = h.ui_layout().unwrap().to_string();
        for extra in [SESSION, "hit_targets", "focus_order", "content_rect"] {
            assert!(!layout.contains(extra), "{layout}");
        }
        assert!(layout.contains("\"tracker\""));
    }

    /// The fill of the button background drawn at a target.
    fn fill(h: &ContentHud, key: &str) -> axiom_ui::Color {
        let [x, y, w, _] = h.targets.iter().find(|t| t.key == key).unwrap().rect;
        let commands = h.list.as_ref().unwrap().commands.iter();
        let mut found = commands.filter_map(|c| match c {
            DisplayCmd::DrawGeometry {
                shape:
                    axiom_ui::Shape::Rect {
                        x: bx,
                        y: by,
                        w: bw,
                        ..
                    },
                fill: Some(axiom_ui::PaintFill::Solid(color)),
                ..
            } if (bx - x).abs() < 0.1 && (by - y).abs() < 0.1 && (bw - w).abs() < 0.1 => {
                Some(*color)
            }
            _ => None,
        });
        found.next().expect("a button there")
    }

    /// A choice looks different under the mouse, held down and while paused; what looks hovered
    /// is only what a click would run; the mouse elsewhere gives the plain look back. Save and
    /// load keep their look while paused. (GAPS G-7, G-29)
    #[test]
    fn buttons_show_hover_press_and_pause() {
        let r = pack("adv");
        let g = r.state().gameplay.as_ref().unwrap();
        let mut h = hud(&r, true);
        let key = choice_key(&h, &g.choices()[0].id);
        let save = "button/axiom.session.save";
        let (plain, plain_save) = (fill(&h, &key), fill(&h, save));
        let (x, y) = centre(&h, &key);
        let at = |x: f32, y: f32, live| HudInput {
            cursor: Some([x, y]),
            ..input(live)
        };
        again(&mut h, g, at(x, y, true));
        let hovered = fill(&h, &key);
        assert_ne!(hovered, plain);
        h.pointer(Pointer::Down, x, y);
        again(&mut h, g, at(x, y, true));
        let pressed = fill(&h, &key);
        assert!(pressed != plain && pressed != hovered);
        // Held, the mouse over another button: only the held one shows it.
        let (sx, sy) = centre(&h, save);
        again(&mut h, g, at(sx, sy, true));
        assert_eq!(fill(&h, save), plain_save);
        h.pointer(Pointer::Up, 2.0, 2.0);
        again(&mut h, g, at(2.0, 2.0, true));
        assert_eq!(fill(&h, &key), plain);
        again(&mut h, g, at(x, y, false));
        let paused = fill(&h, &key);
        assert!(paused != plain && paused != hovered, "greyed out");
        assert_eq!(fill(&h, save), plain_save, "usable while paused");
        // The current locale's button is marked. (G-33)
        let locale = |l: &str| format!("button/axiom.session.locale.{l}");
        let current = h.shown.snapshot.locale.clone();
        let doc = g.compiled.ui.as_ref().unwrap();
        let other = doc.catalogs.keys().find(|l| **l != current).unwrap();
        assert_ne!(fill(&h, &locale(&current)), fill(&h, &locale(other)));
    }

    /// Sixteen choices in a low window: the bottom panel scrolls with the wheel, and every
    /// choice can be scrolled to and clicked; the wheel elsewhere scrolls nothing. (GAPS G-50)
    #[test]
    fn the_wheel_scrolls_a_bottom_panel_that_does_not_fit() {
        let r = pack("adv");
        let mut g = r.state().gameplay.as_ref().unwrap().clone();
        let mut c = (*g.compiled).clone();
        let choices = &mut c.nodes[g.node.unwrap()].choices;
        let one = choices[0].clone();
        *choices = (0..16)
            .map(|i| {
                let mut choice = one.clone();
                choice.id = format!("c{i}");
                choice
            })
            .collect();
        g.compiled = Arc::new(c);
        let mut h = ContentHud::new();
        let low = |h: &mut ContentHud| {
            h.prepare(Some(&g), 800, 480, 1.0, input(true)).unwrap();
        };
        low(&mut h);
        h.drawn = true;
        h.wheel(-WHEEL, 2.0, 2.0);
        assert_eq!(h.scroll, 0.0, "not over the panel");
        let mut run = std::collections::BTreeSet::new();
        for _ in 0..60 {
            let drawn = h.targets.iter().filter(|t| t.rect[3] > 0.0);
            let keys: Vec<String> = drawn.map(|t| t.key.clone()).collect();
            for key in keys.iter().filter(|k| k.starts_with("choice/")) {
                let at = centre(&h, key);
                match click(&mut h, at, at).2 {
                    Some(RuntimeCommand::Choose { choice, .. }) => run.insert(choice),
                    other => panic!("{key} at {at:?}: {other:?}"),
                };
            }
            h.wheel(-WHEEL, 400.0, 400.0);
            low(&mut h);
            // Choices scrolled out of the panel leave the space above it to the game.
            let panel = h.observation().unwrap().region_rect("document").unwrap();
            assert!(panel[1] > 20.0);
            for y in 0..panel[1] as u32 {
                assert!(!h.claims(400.0, y as f32), "{y}");
            }
            assert!(h.claims(400.0, panel[1] + 10.0));
        }
        assert_eq!(run.len(), 16, "{run:?}");
        let end = h.scroll;
        assert!(end > 20.0);
        h.wheel(-WHEEL, 400.0, 400.0);
        low(&mut h);
        assert_eq!(h.scroll, end, "stops at the end");
        for _ in 0..60 {
            h.wheel(WHEEL, 400.0, 400.0);
        }
        low(&mut h);
        assert_eq!(h.scroll, 0.0, "and at the top");
        // Tab reaches every choice, also those scrolled out, and scrolls to it; Enter runs it.
        let mut run = std::collections::BTreeSet::new();
        for _ in 0..h.targets.iter().filter(|t| t.focusable).count() {
            h.key(Nav::Tab, |_| None);
            low(&mut h);
            let focus = h.focus.clone().unwrap();
            if !focus.starts_with("choice/") {
                continue;
            }
            let target = h.targets.iter().find(|t| t.key == focus).unwrap();
            assert!(
                target.rect[3] > 20.0,
                "{focus} is in view: {:?}",
                target.rect
            );
            match h.key(Nav::Activate, |_| None) {
                Some(Action::Gameplay(RuntimeCommand::Choose { choice, .. })) => run.insert(choice),
                _ => panic!("Enter runs {focus}"),
            };
        }
        assert_eq!(run.len(), 16, "{run:?}");
        // In a window where all fits there is nothing to scroll.
        h.prepare(Some(&g), 1600, 1600, 1.0, input(true)).unwrap();
        h.wheel(-WHEEL, 800.0, 1500.0);
        assert_eq!(h.scroll, 0.0);
    }

    /// A slider dragged while the wheel scrolls it out of the bottom panel keeps following the
    /// mouse along its track.
    #[test]
    fn a_dragged_slider_scrolled_out_of_view_keeps_its_value() {
        let mut world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/adv"),
            &crate::installed_registry().authoring,
        )
        .unwrap()
        .world;
        let widgets = &mut world.resources.get_mut("ui.document").unwrap()["widgets"];
        widgets.as_array_mut().unwrap().insert(
            0,
            serde_json::json!({
                "kind": "slider", "id": "volume", "text": "title", "min": 0, "max": 1,
                "step": 0.05, "command": {"kind": "setting", "key": "audio.master"},
            }),
        );
        let mut r = WorldRuntime::new(world, 1, crate::installed_registry()).unwrap();
        r.step(&ActionMap::default());
        let g = r.state().gameplay.as_ref().unwrap();
        let mut h = ContentHud::new();
        let low = |h: &mut ContentHud| {
            h.prepare(Some(g), 800, 300, 1.0, input(true)).unwrap();
        };
        low(&mut h);
        h.drawn = true;
        let (x, y) = centre(&h, "slider/volume");
        assert!(h.pointer(Pointer::Down, x, y).0);
        let track = |h: &ContentHud| {
            let slider = h.targets.iter().find(|t| t.key == "slider/volume");
            slider.unwrap().rect
        };
        for _ in 0..40 {
            h.wheel(-WHEEL, x, y);
            low(&mut h);
        }
        assert_eq!(track(&h)[2], 0.0, "scrolled out");
        h.pointer(Pointer::Move, x + 1.0, y);
        let value = h.drag.as_ref().unwrap().value;
        assert!((value - 0.5).abs() < 0.051, "{value}");
        h.cancel();

        // Reached with Tab there, its keys work before it is scrolled into view.
        low(&mut h);
        assert_eq!(track(&h)[2], 0.0, "still scrolled out");
        let from = g.slider_value(g.slider("volume").unwrap());
        h.focus_on("slider/volume");
        match h.key(Nav::Left, |_| None) {
            Some(Action::Gameplay(RuntimeCommand::Slide { value, .. })) => {
                assert!((value - (from - 0.05)).abs() < 1e-6, "{value}");
            }
            _ => panic!("a slide"),
        }
    }

    /// Windows gives a minimized window no size: the layout stays as it was.
    #[test]
    fn a_minimized_window_keeps_the_layout() {
        let r = pack("adv");
        let mut h = hud(&r, true);
        let before = h.list.clone();
        for (width, height) in [(0, 0), (1280, 0), (0, 720)] {
            h.prepare(r.state().gameplay.as_ref(), width, height, 1.0, input(true))
                .unwrap();
            assert!(h.list.is_some() && h.list == before);
        }
    }

    /// On a machine with a GPU: a widget that fades while it slides is drawn where it slides to,
    /// not cut off at its place in the layout.
    #[test]
    fn a_fading_widget_is_drawn_where_it_slides_to() {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let Some(gpu) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let (device, queue) =
            pollster::block_on(gpu.request_device(&Default::default(), None)).unwrap();
        let mut r = pack("adv");
        crate::bound_ui::prepare_assets(r.state.gameplay.as_mut()).unwrap();
        let g = r.state().gameplay.as_ref().unwrap();
        let widgets = &g.compiled.widgets;
        let choices = widgets
            .iter()
            .position(|w| matches!(w, BoundWidget::Choices(_)))
            .unwrap();
        let mut h = hud(&r, true);
        let mut pixels = |alpha: f32, offset: [f32; 2]| -> Vec<u8> {
            let fx = Fx(
                choices,
                crate::ui_effects::Visual {
                    alpha,
                    offset,
                    ..crate::ui_effects::Visual::IDENTITY
                },
            );
            let input = HudInput {
                fx: Some(&fx),
                ..input(true)
            };
            again(&mut h, g, input);
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("content HUD target"),
                size: wgpu::Extent3d {
                    width: 1280,
                    height: 720,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            h.render(&device, &queue, &target, 1.0).unwrap();
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("content HUD read-back"),
                size: 1280 * 720 * 4,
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
                        bytes_per_row: Some(1280 * 4),
                        rows_per_image: Some(720),
                    },
                },
                target.size(),
            );
            queue.submit([encoder.finish()]);
            buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::Maintain::Wait);
            let bytes = buffer.slice(..).get_mapped_range().to_vec();
            bytes
        };
        let differ = |a: &[u8], b: &[u8]| {
            let far = |(a, b): &(&u8, &u8)| a.abs_diff(**b) > 24;
            a.iter().zip(b).filter(far).count()
        };
        let slid = [0.0, -300.0];
        let opaque = pixels(1.0, slid);
        let moved = differ(&opaque, &pixels(1.0, [0.0, 0.0]));
        assert!(moved > 1000, "the slide shows: {moved}");
        // Nearly opaque, so it is blended as a layer but looks the same.
        let faded = differ(&opaque, &pixels(0.99, slid));
        assert!(faded < moved / 100, "{faded} of {moved}");
    }

    /// In a part of the window the HUDs look exactly as in a window of that size, and nothing
    /// of them is outside it.
    #[test]
    fn huds_in_a_part_of_the_window_stay_inside_it() {
        let Some((device, queue, _)) = test_target([64, 64]) else {
            return;
        };
        let pixels = |[w, h]: [u32; 2], draw: &mut dyn FnMut(&wgpu::Texture)| -> Vec<u8> {
            let size = wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            };
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("HUD area target"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            draw(&target);
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("HUD area read-back"),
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
                        rows_per_image: Some(h),
                    },
                },
                size,
            );
            queue.submit([encoder.finish()]);
            buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::Maintain::Wait);
            let bytes = buffer.slice(..).get_mapped_range().to_vec();
            bytes
        };
        let (window, area) = ([1280, 720], [300, 120, 640, 360]);
        let [x, y, w, h] = area;
        let check = |name: &str, draw: &mut dyn FnMut(&wgpu::Texture, Option<[u32; 4]>)| {
            let alone = pixels([w, h], &mut |t| draw(t, None));
            let within = pixels(window, &mut |t| draw(t, Some(area)));
            assert!(alone.iter().any(|v| *v > 0), "{name}: something is drawn");
            for (i, pixel) in within.as_chunks::<4>().0.iter().enumerate() {
                let (px, py) = (i as u32 % window[0], i as u32 / window[0]);
                let inside = (x..x + w).contains(&px) && (y..y + h).contains(&py);
                if !inside {
                    assert_eq!(*pixel, [0; 4], "{name}: ({px}, {py}) is outside");
                    continue;
                }
                let at = (((py - y) * w + px - x) * 4) as usize;
                let same = (pixel.iter().zip(&alone[at..])).all(|(a, b)| a.abs_diff(*b) <= 2);
                assert!(same, "{name}: ({px}, {py}) differs");
            }
        };
        let r = pack("axiom-town");
        let mut content = ContentHud::new();
        content
            .prepare(r.state().gameplay.as_ref(), w, h, 0.5, input(true))
            .unwrap();
        assert_eq!(content.observation().unwrap().screen, [1280.0, 720.0]);
        check("content", &mut |target, area| {
            content.area = area;
            content.render(&device, &queue, target, 0.5).unwrap();
        });
        let r = pack("rts");
        let mut huds = crate::plugin_hud::PluginHuds::default();
        let view = crate::plugin_hud::HudView {
            playing: true,
            ..Default::default()
        };
        huds.prepare(&r, view, w, h, 0.5).unwrap();
        // A mark over every edge.
        let fonts = FontSystem::with_system_defaults();
        crate::marks::Painter {
            marks: &mut huds.marks,
            fonts: &fonts,
            gameplay: None,
            pointer: None,
        }
        .outline([-20.0, -20.0, 1320.0, 760.0], 60.0, [255; 4]);
        check("plugins", &mut |target, area| {
            huds.area = area;
            assert!(huds.render_or_fail(&device, &queue, target, 0.5, 16.0) > 0);
        });
        // The window can be smaller than the area measured just before.
        huds.area = Some([300, 120, 640, 360]);
        pixels([512, 256], &mut |t| {
            assert!(huds.render_or_fail(&device, &queue, t, 0.5, 16.0) > 0);
        });
        assert!(huds.take_failure().is_none());
    }

    /// No window is too low for the HUD.
    #[test]
    fn a_window_of_any_height_lays_out() {
        let r = pack("adv");
        for height in (1..=400).rev() {
            let mut h = ContentHud::new();
            h.prepare(r.state().gameplay.as_ref(), 1280, height, 1.0, input(true))
                .unwrap_or_else(|e| panic!("{height}: {e:#}"));
        }
    }

    struct Fx(usize, crate::ui_effects::Visual);
    impl EffectVisuals for Fx {
        fn visual(&self, widget: usize) -> crate::ui_effects::Visual {
            if widget == self.0 {
                self.1
            } else {
                crate::ui_effects::Visual::IDENTITY
            }
        }
    }

    /// `ui.effects` change what their widget draws and nothing else: an alpha gives it a layer,
    /// a rolled number replaces the shown one, and an exit effect keeps a button on screen that
    /// cannot be used. (GAPS G-21)
    #[test]
    fn effects_change_their_widget_only() {
        use crate::ui_effects::Visual;
        let r = pack("adv");
        let g = r.state().gameplay.as_ref().unwrap();
        let widgets = &g.compiled.widgets;
        let choices = widgets
            .iter()
            .position(|w| matches!(w, BoundWidget::Choices(_)))
            .unwrap();
        let mut h = hud(&r, true);
        let plain = h.list.clone().unwrap().commands.len();
        let layers = |h: &ContentHud| {
            let commands = h.list.as_ref().unwrap().commands.iter();
            let alpha = commands.filter_map(|c| match c {
                DisplayCmd::Layer { opacity, .. } => Some(*opacity),
                _ => None,
            });
            alpha.collect::<Vec<_>>()
        };
        let half = Visual {
            alpha: 0.5,
            ..Visual::IDENTITY
        };
        let fx = Fx(choices, half);
        let with = |fx| HudInput {
            fx: Some(fx),
            ..input(true)
        };
        again(&mut h, g, with(&fx));
        assert_eq!(layers(&h), [0.5]);
        assert!(h
            .targets
            .iter()
            .any(|t| t.key.starts_with("choice/") && t.run.is_some()));
        again(&mut h, g, input(true));
        assert!(layers(&h).is_empty());
        assert_eq!(h.list.as_ref().unwrap().commands.len(), plain);

        let mut r = town(|doc| {
            let widgets = doc["widgets"].as_array_mut().unwrap();
            widgets.push(serde_json::json!({
                "kind": "text", "id": "purse", "binding": {"kind": "variable", "id": "coins"},
            }));
            widgets.push(serde_json::json!({
                "kind": "button", "id": "bye", "text": "title",
                "command": {"kind": "close"},
                "when": {"kind": "not", "condition": {"kind": "always"}},
            }));
            let children = doc["panels"][0]["children"].as_array_mut().unwrap();
            children.extend(["purse".into(), "bye".into()]);
        });
        r.step(&ActionMap::default());
        let g = r.state().gameplay.as_ref().unwrap();
        let index = |id: &str| {
            let is = |w: &BoundWidget| axiom_core::gameplay::bound_widget_id(w) == id;
            g.compiled.widgets.iter().position(is).unwrap()
        };
        let mut h = hud(&r, true);
        assert!(glyphs(&h).contains(&"20".to_owned()), "{:?}", glyphs(&h));
        assert!(!h.targets.iter().any(|t| t.key == "button/bye"));
        let roll = Fx(
            index("purse"),
            Visual {
                number: Some(13.4),
                ..Visual::IDENTITY
            },
        );
        again(&mut h, g, with(&roll));
        assert!(glyphs(&h).contains(&"13".to_owned()), "{:?}", glyphs(&h));
        let exit = Fx(
            index("bye"),
            Visual {
                forced: true,
                ..Visual::IDENTITY
            },
        );
        again(&mut h, g, with(&exit));
        let bye = h.targets.iter().find(|t| t.key == "button/bye").unwrap();
        assert!(bye.run.is_none() && !bye.focusable);
    }

    /// Time alone draws the HUD again only while a progress bar is high enough to pulse.
    /// (GAPS G-24)
    #[test]
    fn a_progress_bar_pulses_only_above_its_threshold() {
        let r = town(|doc| {
            let bar = serde_json::json!({
                "kind": "progress", "id": "gauge", "variable": "coins", "max": 40.0,
                "flash": {"at": 0.75, "hz": 1.0},
            });
            doc["widgets"].as_array_mut().unwrap().push(bar);
            let children = doc["panels"][0]["children"].as_array_mut().unwrap();
            children.push("gauge".into());
        });
        let mut g = r.state().gameplay.as_ref().unwrap().clone();
        let coins = g.compiled.variables.iter().position(|v| v == "coins");
        for (value, pulses) in [(20, false), (30, true)] {
            g.values[coins.unwrap()] = axiom_core::gameplay::Scalar::Int(value);
            let mut h = ContentHud::new();
            let mut at = |time| {
                again(
                    &mut h,
                    &g,
                    HudInput {
                        time,
                        ..input(true)
                    },
                );
                h.list.clone().unwrap()
            };
            assert_eq!(at(0.0) != at(0.5), pulses, "{value} of 40");
        }
    }

    /// The ADV dialogue broken over several lines moves what follows it down: nothing the HUD
    /// draws in the bottom panel overlaps the line. (GAPS G-41, G-57)
    #[test]
    fn a_long_line_takes_the_height_it_wraps_to() {
        let r = pack("adv");
        let mut g = r.state().gameplay.as_ref().unwrap().clone();
        let height = |g: &Gameplay| {
            let mut h = ContentHud::new();
            again(&mut h, g, input(true));
            h.observation().unwrap().region_rect("document").unwrap()[3]
        };
        let short = height(&g);
        let mut c = (*g.compiled).clone();
        let node = &mut c.nodes[g.node.unwrap()];
        // Wide letters, which a guess from the number of letters gets wrong.
        node.text = "WWWW MMMM ".repeat(30);
        g.compiled = Arc::new(c);
        assert!(height(&g) > short + 30.0, "{} {short}", height(&g));
        let mut h = ContentHud::new();
        again(&mut h, &g, input(true));
        let list = h.list.as_ref().unwrap();
        let runs: Vec<(f32, f32, &str, f32)> = list
            .commands
            .iter()
            .filter_map(|c| match c {
                DisplayCmd::DrawGlyphRun {
                    text,
                    y,
                    size,
                    max_width,
                    ..
                } => Some((*y, *size, text.as_str(), max_width.unwrap())),
                _ => None,
            })
            .collect();
        let line = runs.iter().position(|r| r.2.starts_with("WWWW")).unwrap();
        let (y, size, text, width) = runs[line];
        let (wide, tall) =
            axiom_ui::TextMeasurer::measure_text(&*h.fonts, text, "sans-serif", size, Some(width));
        assert!(
            (wide - width).abs() <= 1.0,
            "measured with the HUD's fonts: {wide} {width}"
        );
        assert!(tall > size * 2.0, "it wraps");
        let next = runs[line + 1];
        assert!(
            next.0 - next.1 * 0.7 >= y - size * 0.7 + tall - size,
            "{next:?} under {y}+{tall}"
        );
    }

    /// Every shipped content pack with a `ui.document` converts to the adapter's schema and
    /// lowers to a display list.
    #[test]
    fn every_shipped_ui_document_converts_and_lowers() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../content");
        let mut seen = 0;
        for entry in std::fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path().join("world.json");
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let world: serde_json::Value = serde_json::from_str(&text).unwrap();
            let Some(doc) = world.pointer("/resources/ui.document") else {
                continue;
            };
            let doc: axiom_core::gameplay::UiDocument = serde_json::from_value(doc.clone())
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let converted =
                adapter_document(&doc).unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
            let snapshot = adapter::UiRuntimeSnapshot::for_document(&converted);
            adapter::lower_to_display_list(
                &converted,
                &snapshot,
                [1280.0, 720.0],
                &BTreeMap::new(),
            )
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            seen += 1;
        }
        assert!(seen >= 9, "only {seen} content packs with a ui.document");
    }
}
