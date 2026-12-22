//! The content HUD (`ui.document`) drawn by Axiom UI (plan M2): the engine's document is
//! converted once per content into the adapter's schema, lowered to a display list from a
//! snapshot of the gameplay state whenever that snapshot (or the window) changes, and drawn over
//! the frame after egui.
//!
//! What the egui HUD draws besides the document's widgets (`bound_ui::draw`: session controls,
//! the default interaction prompt, the fault and the last output line) is added to the
//! converted document as widgets and panels of its own, with IDs under [`EXTRA`].

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use axiom_core::gameplay::{BoundSlider, BoundText, BoundWidget, CompiledGameplay, RuntimeCommand};
use axiom_ui::{
    wgpu, Affine2D, AxiomWgpuRenderer, Color, DisplayCmd, DisplayList, FontSystem, ResourceHandle,
    Shape, StrokeStyle, UiViewport,
};
use axiom_ui_axiom_adapter as adapter;

use crate::bound_ui::PreparedImage;
use crate::gameplay::Gameplay;
use crate::ui::Action;
use crate::ui_host::Pointer;

/// Prefix of the IDs of the widgets, panels, variables and panel style the HUD adds.
const EXTRA: &str = "axiom.hud.";
const SESSION: &str = "axiom.hud.session";
const DEV: &str = "axiom.hud.dev";
const LOCALE: &str = "axiom.hud.locale.";
const SAVE: &str = "axiom.hud.save";
const LOAD: &str = "axiom.hud.load";
const PAUSED: &str = "axiom.hud.paused";
const PROMPT_PANEL: &str = "axiom.hud.prompt_panel";
const PROMPT: &str = "axiom.hud.prompt";
const FAULT: &str = "axiom.hud.fault";
const OUTPUT: &str = "axiom.hud.output";
const BACKDROP: &str = "axiom.hud.backdrop";
/// Variables holding the engine's screen fade amount and caption.
const FADE: &str = "axiom.hud.fade";
const FADE_CAPTION: &str = "axiom.hud.fade_caption";
/// The page that holds the root panels left out of a lowering (never open).
const HIDDEN: &str = "axiom.hud.hidden";

/// Focus ring of a keyboard-focused button (`bound_ui`'s `FOCUS`).
const FOCUS: Color = Color::rgba(255, 214, 102, 255);

/// The engine's `ui.document` in the adapter's schema (the two are kept field-compatible; a
/// document the adapter cannot read is an error, never a partial HUD).
pub fn adapter_document(doc: &axiom_core::gameplay::UiDocument) -> Result<adapter::UiDocument> {
    let value = serde_json::to_value(doc).context("serialize ui.document")?;
    serde_json::from_value(value).context("ui.document is not readable by the Axiom UI adapter")
}

/// The family name a font file declares (typographic family first, as the font database
/// matches it), or none when it has no readable one.
fn font_family(bytes: &[u8]) -> Option<String> {
    let face = ttf_parser::Face::parse(bytes, 0).ok()?;
    let names = face.names();
    [
        ttf_parser::name_id::TYPOGRAPHIC_FAMILY,
        ttf_parser::name_id::FAMILY,
    ]
    .into_iter()
    .find_map(|id| {
        names
            .into_iter()
            .filter(|n| n.name_id == id && n.is_unicode())
            .find_map(|n| n.to_string())
    })
}

/// The gameplay state the document shows. Texts the engine resolves itself (speaker, line,
/// choices, prompt) are given resolved, so they read exactly as the egui HUD shows them.
pub fn snapshot(g: &Gameplay, doc: &adapter::UiDocument) -> adapter::UiRuntimeSnapshot {
    let c = &g.compiled;
    let node = g.node.map(|n| &c.nodes[n]);
    let scalar = |v: &axiom_core::gameplay::Scalar| match v {
        axiom_core::gameplay::Scalar::Bool(b) => adapter::Scalar::Bool(*b),
        axiom_core::gameplay::Scalar::Int(i) => adapter::Scalar::Int(*i),
        axiom_core::gameplay::Scalar::Number(n) => adapter::Scalar::Number(*n),
        axiom_core::gameplay::Scalar::Text(t) => adapter::Scalar::Text(t.clone()),
    };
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
        // The adapter keys reads by entity and field only (GAPS G-27): a `param` read is
        // indistinguishable from another `param` read of the same entity.
        animation_reads: c
            .animation_reads
            .iter()
            .zip(&g.animation)
            .filter_map(|(read, v)| {
                let field = serde_json::to_value(read.field).ok()?;
                Some(((read.entity.clone(), field.as_str()?.to_owned()), scalar(v)))
            })
            .collect(),
    }
}

fn text_widget(id: &str, binding: adapter::TextBinding) -> adapter::Widget {
    adapter::Widget::Text {
        id: id.to_owned(),
        binding,
        when: adapter::Condition::default(),
    }
}

/// A button whose click the HUD routes itself ([`ContentHud::build_targets`]); the adapter
/// only draws it, so its command is never run (the adapter has no host commands: GAPS G-32).
fn host_button(id: String, text: &str, action: &str) -> adapter::Widget {
    adapter::Widget::Button {
        id,
        text: text.to_owned(),
        command: adapter::RuntimeCommand::Call {
            capability: "axiom.host".into(),
            action: action.into(),
            args: serde_json::Value::Null,
        },
        when: adapter::Condition::default(),
    }
}

fn panel(id: &str, anchor: adapter::Region, offset: [f32; 2]) -> adapter::UiPanel {
    adapter::UiPanel {
        id: id.to_owned(),
        anchor,
        offset,
        width: None,
        height: None,
        layout: adapter::PanelLayout::Column,
        columns: None,
        gap: None,
        z: None,
        style: None,
        children: Vec::new(),
    }
}

/// Adds to `doc` (converted from `g`'s document, or an empty one when `authored` is false)
/// what the egui HUD draws besides the document's widgets (`bound_ui::draw`). Returns the
/// default prompt's panel: the caller adds it only while a prompt is shown, since a panel draws
/// its backdrop even when its text is empty.
fn add_extras(
    doc: &mut adapter::UiDocument,
    g: &Gameplay,
    authored: bool,
) -> Option<adapter::UiPanel> {
    use adapter::{Region, TextBinding, TextStyle};
    let backdrop = || adapter::PanelStyle {
        fill: Some([12, 16, 24, 205]),
        corner: Some(8.0),
        padding: Some(10.0),
        frame: None,
    };
    // The egui HUD's dark frame behind its floating areas.
    let mut uses_backdrop = false;
    let core = g.compiled.ui.as_ref().filter(|_| authored);
    if let Some(core) = core.filter(|d| d.session_controls) {
        let mut widgets = vec![text_widget(DEV, TextBinding::Variable { id: DEV.into() })];
        doc.styles.insert(DEV.into(), TextStyle::Label);
        for locale in core.catalogs.keys() {
            widgets.push(adapter::Widget::Button {
                id: format!("{LOCALE}{locale}"),
                text: locale.clone(),
                command: adapter::RuntimeCommand::Locale {
                    locale: locale.clone(),
                },
                when: adapter::Condition::default(),
            });
        }
        widgets.push(host_button(SAVE.into(), "axiom.save", "save"));
        widgets.push(host_button(LOAD.into(), "axiom.load", "load"));
        widgets.push(text_widget(
            PAUSED,
            TextBinding::Variable { id: PAUSED.into() },
        ));
        // Save / load read as `bound_ui::chrome` gives them: the catalog's text, else the
        // built-in one.
        if doc.catalogs.is_empty() {
            doc.catalogs.insert(doc.locale.clone(), BTreeMap::new());
        }
        for catalog in doc.catalogs.values_mut() {
            for (key, default) in [("axiom.save", "SAVE / 存檔"), ("axiom.load", "LOAD / 讀檔")]
            {
                catalog
                    .entry(key.to_owned())
                    .or_insert_with(|| default.to_owned());
            }
        }
        if doc.regions.values().any(|r| *r == Region::TopRight) {
            // The document has a top-right region: the controls join it, first.
            for w in &widgets {
                doc.regions.insert(w.id().to_owned(), Region::TopRight);
            }
            doc.widgets.splice(0..0, widgets);
        } else {
            let mut session = panel(SESSION, Region::TopRight, [-14.0, 14.0]);
            session.layout = adapter::PanelLayout::Row;
            session.gap = Some(6.0);
            session.style = Some(BACKDROP.into());
            session.children = widgets.iter().map(|w| w.id().to_owned()).collect();
            uses_backdrop = true;
            doc.panels.push(session);
            doc.widgets.extend(widgets);
        }
    }
    let authored_prompt = g
        .compiled
        .widgets
        .iter()
        .any(|w| matches!(w, BoundWidget::Text(_, BoundText::Prompt, _)));
    let prompt = (!authored_prompt).then(|| {
        doc.widgets
            .push(text_widget(PROMPT, TextBinding::Prompt {}));
        let mut prompt = panel(PROMPT_PANEL, Region::Center, [0.0, 110.0]);
        prompt.children = vec![PROMPT.into()];
        match doc.theme.as_ref().and_then(|t| t.prompt.clone()) {
            Some(themed) => {
                if let Some(class) = themed.class {
                    doc.classes.insert(PROMPT.into(), class);
                }
                prompt.style = themed.style;
            }
            None => {
                doc.styles.insert(PROMPT.into(), TextStyle::Value);
                prompt.style = Some(BACKDROP.into());
                uses_backdrop = true;
            }
        }
        prompt
    });
    if let Some(core) = core {
        doc.widgets.push(text_widget(
            FAULT,
            TextBinding::Variable { id: FAULT.into() },
        ));
        doc.styles.insert(FAULT.into(), TextStyle::Banner);
        // The egui HUD shows the last output line in its bottom document panel only.
        if bottom_panel(core, g) {
            doc.widgets.push(text_widget(
                OUTPUT,
                TextBinding::Variable { id: OUTPUT.into() },
            ));
            doc.styles.insert(OUTPUT.into(), TextStyle::Muted);
        }
    }
    if uses_backdrop {
        doc.theme
            .get_or_insert_with(Default::default)
            .panel
            .insert(BACKDROP.into(), backdrop());
    }
    prompt
}

/// Refuses a document that uses an ID under [`EXTRA`]: the HUD could not tell its own controls
/// from the author's (an authored `axiom.hud.save` must run its own command). The host falls
/// back to the egui HUD, which has no such IDs.
fn check_reserved(g: &Gameplay) -> Result<()> {
    let Some(doc) = &g.compiled.ui else {
        return Ok(());
    };
    let widgets = g
        .compiled
        .widgets
        .iter()
        .map(axiom_core::gameplay::bound_widget_id);
    let styles = doc.theme.iter().flat_map(|t| t.panel.keys());
    let ids = widgets
        .chain(doc.panels.iter().map(|p| p.id.as_str()))
        .chain(doc.pages.keys().map(String::as_str))
        .chain(g.compiled.variables.iter().map(String::as_str))
        .chain(styles.map(String::as_str));
    for id in ids {
        anyhow::ensure!(
            !id.starts_with(EXTRA),
            "ui.document ID {id} is under {EXTRA}, which the Axiom UI HUD keeps for its own controls"
        );
    }
    Ok(())
}

/// Whether `list` draws the image `handle`.
fn draws_image(commands: &[DisplayCmd], handle: ResourceHandle) -> bool {
    commands.iter().any(|c| match c {
        DisplayCmd::Group { children, .. }
        | DisplayCmd::Clip { children, .. }
        | DisplayCmd::Layer { children, .. } => draws_image(children, handle),
        DisplayCmd::DrawImage { texture, .. } => *texture == handle,
        _ => false,
    })
}

/// Whether the egui HUD draws its bottom document panel for `core`: the document places no
/// widget in a region or panel, or leaves one out (`bound_ui::draw`). Without it the session
/// controls sit in the top-right region.
fn bottom_panel(core: &axiom_core::gameplay::UiDocument, g: &Gameplay) -> bool {
    let placed = |w: &BoundWidget| {
        core.regions
            .contains_key(axiom_core::gameplay::bound_widget_id(w))
            || crate::bound_ui::in_panel(core, w)
    };
    (core.regions.is_empty() && core.panels.is_empty())
        || g.compiled.widgets.iter().any(|w| !placed(w))
}

/// Puts `panels` on a closed page for one lowering, so the adapter leaves them out (it draws a
/// panel even when nothing in it is visible: GAPS G-34): a page of their own while the document
/// has room for one, else a closed page of the document. Returns how to undo it, none when
/// nothing was done.
fn park(
    doc: &mut adapter::UiDocument,
    open: &[String],
    panels: impl Iterator<Item = String>,
) -> Option<(String, Option<usize>)> {
    let mut panels = panels.peekable();
    panels.peek()?;
    if doc.pages.len() < adapter::uidoc::MAX_PAGES && !doc.pages.contains_key(HIDDEN) {
        doc.pages.insert(
            HIDDEN.into(),
            adapter::UiPage {
                panels: panels.collect(),
                modal: false,
                pause: false,
                escape: false,
            },
        );
        return Some((HIDDEN.into(), None));
    }
    let (key, page) = doc
        .pages
        .iter_mut()
        .find(|(key, _)| !open.iter().any(|o| o == *key))?;
    let len = page.panels.len();
    page.panels.extend(panels);
    Some((key.clone(), Some(len)))
}

fn unpark(doc: &mut adapter::UiDocument, parked: Option<(String, Option<usize>)>) {
    match parked {
        Some((key, None)) => {
            doc.pages.remove(&key);
        }
        Some((key, Some(len))) => {
            if let Some(page) = doc.pages.get_mut(&key) {
                page.panels.truncate(len);
            }
        }
        None => {}
    }
}

/// What the HUD shows besides the gameplay state, from the host.
#[derive(Clone, Copy, Debug, Default)]
pub struct HudInput<'a> {
    /// The game runs and the console is closed: buttons, choices and sliders can be used.
    pub live: bool,
    /// The game runs (otherwise the session controls say it is paused).
    pub playing: bool,
    /// The shipped player: no developer label in the session controls.
    pub player: bool,
    /// The host's last output line.
    pub output: Option<&'a str>,
    /// Logical pixels the host's chrome (the development bar) takes at the top of the window:
    /// the HUD is laid out in the window below it, as the egui HUD is (GAPS G-38).
    pub top: f32,
}

/// A keyboard move of the focus among the buttons of an open modal page (`bound_ui::draw`), or
/// without one among all buttons and choices: there nothing is focused until Tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Next,
    Prev,
    /// [`Nav::Next`] and [`Nav::Prev`] that also start the focus where there is none.
    Tab,
    BackTab,
    Activate,
}

/// The GPU side, made on the device and for the format of the target it draws on.
struct Gpu {
    device: wgpu::Device,
    format: wgpu::TextureFormat,
    renderer: AxiomWgpuRenderer,
    /// Images of the document on this renderer.
    uploaded: Vec<ResourceHandle>,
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
    rect: [f32; 4],
    /// Radius of a slider's knob: at an end of the track half of it hangs over `rect`.
    knob: f32,
    /// The surface it is drawn on ([`surface`]).
    surface: usize,
    /// What using it does; none while it cannot be used (the game is paused, the console is
    /// open, its condition is false, or a modal page above it is open).
    run: Option<Run>,
    /// The keyboard can focus it: a usable button of the top modal page, or any usable button or
    /// choice while no modal page is open.
    focusable: bool,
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

/// Rectangles of the choice buttons inside the `Choices` widget at `rect`, as the adapter
/// splits it (`lowering.rs`, the `Widget::Choices` arm of `draw_widget`): the observation
/// has only the widget's rectangle (GAPS G-28).
fn choice_rects(rect: [f32; 4], n: usize, scale: f32) -> impl Iterator<Item = [f32; 4]> {
    let gap = 6.0 * scale;
    let rows = n.max(1) as f32;
    let height = ((rect[3] - gap * (rows - 1.0)) / rows).max(28.0 * scale);
    (0..n).map(move |i| {
        [
            rect[0],
            rect[1] + i as f32 * (height + gap),
            rect[2],
            height,
        ]
    })
}

/// Where a press on the `Slider` widget at `rect` grabs it: its track and knob, not the label
/// above them (the adapter's `Widget::Slider` arm of `draw_widget`; GAPS G-35).
fn slider_track(rect: [f32; 4], scale: f32) -> [f32; 4] {
    let label = 18.0 * scale;
    [rect[0], rect[1] + label, rect[2], rect[3] - label]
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
/// adapter draws the root panels, then the regions, then the panels of open pages.
fn surface(
    observation: &adapter::LayoutObservation,
    doc: &adapter::UiDocument,
    id: &str,
    panel: Option<&str>,
) -> usize {
    let panels = &observation.panels;
    let find = |id: &str| panels.iter().position(|p| p.id == id);
    let Some(mut root) = panel.and_then(find) else {
        let region = doc
            .regions
            .get(id)
            .and_then(|r| serde_json::to_value(r).ok());
        let name = region.as_ref().and_then(|r| r.as_str());
        let regions = &observation.regions;
        let at = regions
            .iter()
            .position(|r| r.region == name.unwrap_or("document"));
        return panels.len() + at.unwrap_or(0);
    };
    for _ in 0..panels.len() {
        match panels[root].parent.as_deref().and_then(find) {
            Some(parent) => root = parent,
            None => break,
        }
    }
    let paged = |page: &adapter::UiPage| page.panels.contains(&panels[root].id);
    if doc.pages.values().any(paged) {
        root += panels.len() + observation.regions.len();
    }
    root
}

/// Moves a list lowered for the window below its top `top` logical pixels down by `top`, into
/// a window `height` logical pixels high (Axiom UI has no inset to lay out in: GAPS G-38).
fn below(
    list: &mut DisplayList,
    observation: &mut adapter::LayoutObservation,
    top: f32,
    height: f32,
) {
    let children = std::mem::take(&mut list.commands);
    list.commands.push(DisplayCmd::Group {
        matrix: Affine2D::translate(0.0, top),
        children,
    });
    list.viewport_height = height;
    observation.screen[1] = (height * 10.0).round() / 10.0;
    let rects = observation
        .regions
        .iter_mut()
        .map(|r| &mut r.rect)
        .chain(observation.panels.iter_mut().map(|p| &mut p.rect))
        .chain(observation.widgets.iter_mut().map(|w| &mut w.rect));
    for rect in rects {
        rect[1] += top;
    }
    for d in &mut observation.diagnostics {
        if let adapter::UiLayoutDiagnostic::UiOffscreen { rect, .. } = d {
            rect[1] += top;
        }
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
    doc: Option<adapter::UiDocument>,
    /// The default prompt's panel, added to `doc` only to lower it while a prompt is shown.
    prompt_panel: Option<adapter::UiPanel>,
    snapshot: adapter::UiRuntimeSnapshot,
    /// Logical window size the list was lowered for, the logical pixels at its top it was laid
    /// out below, and window pixels per logical unit.
    viewport: [f32; 2],
    top: f32,
    scale: f32,
    /// The root panels (indices in the document) the last lowering left out because nothing in
    /// them is visible (the egui HUD skips them), and a buffer for the next ones.
    hidden: Vec<usize>,
    spare: Vec<usize>,
    /// The session controls stand for the egui HUD's top-right region in `ui_layout`.
    session_region: bool,
    list: Option<DisplayList>,
    /// The last command of `list` is the focus ring.
    ring: bool,
    observation: Option<adapter::LayoutObservation>,
    fonts: FontSystem,
    /// Content fonts in `fonts`: the family each file declares, and the engine's name for the
    /// file's bytes.
    loaded_fonts: Vec<(String, egui::FontFamily)>,
    /// The document's images by ID with their handles, and the last handle given out. An image
    /// with the same file and bytes keeps its handle (and its upload) across conversions; a
    /// handle never names another image.
    textures: BTreeMap<String, adapter::UploadedTextureInfo>,
    images: Vec<(ResourceHandle, Arc<PreparedImage>)>,
    last_image: u32,
    gpu: Option<Gpu>,
    /// Buttons, choices and sliders of the last lowering, and whether they were built for a
    /// running game.
    targets: Vec<Target>,
    targets_live: bool,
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
}

impl ContentHud {
    pub fn new() -> Self {
        Self {
            world: 0,
            generation: 0,
            source: None,
            doc: None,
            prompt_panel: None,
            snapshot: adapter::UiRuntimeSnapshot::default(),
            viewport: [0.0; 2],
            top: 0.0,
            scale: 1.0,
            hidden: Vec::new(),
            spare: Vec::new(),
            session_region: false,
            list: None,
            ring: false,
            observation: None,
            fonts: FontSystem::with_system_defaults(),
            loaded_fonts: Vec::new(),
            textures: BTreeMap::new(),
            images: Vec::new(),
            last_image: 0,
            gpu: None,
            targets: Vec::new(),
            targets_live: false,
            areas: Vec::new(),
            modal: false,
            focus: None,
            drawn: false,
            owns_release: false,
            pressed: None,
            used: String::new(),
            drag: None,
            failure: None,
        }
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
        let Some(g) = g else {
            self.source = None;
            self.doc = None;
            self.prompt_panel = None;
            self.list = None;
            self.ring = false;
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
            let mut doc = self.convert(g)?;
            self.prompt_panel = add_extras(&mut doc, g, g.compiled.ui.is_some());
            self.session_region = g
                .compiled
                .ui
                .as_ref()
                .is_some_and(|core| core.session_controls && !bottom_panel(core, g));
            self.doc = Some(doc);
            self.source = Some((g.compiled.clone(), g.fonts.len(), g.images.len()));
            self.list = None;
            self.pressed = None;
            self.drag = None;
        }
        let window = UiViewport::full(width, height, scale);
        self.scale = window.scale_factor;
        let viewport = window.logical_size;
        let top = if input.top.is_finite() {
            input.top.clamp(0.0, (viewport[1] - 1.0).max(0.0))
        } else {
            0.0
        };
        let mut snapshot = snapshot(g, self.doc.as_ref().unwrap());
        // Pages opened below the top modal page are not drawn while it is open (`bound_ui`:
        // a settings page opened from the pause menu replaces it on screen); the modal page is
        // drawn over the ones opened after it, which its scrim dims with the rest.
        if let Some(doc) = &g.compiled.ui {
            if let Some(at) = g
                .pages
                .iter()
                .rposition(|open| doc.pages.get(open).is_some_and(|p| p.modal))
            {
                snapshot.open_pages.drain(..at);
                snapshot.open_pages.rotate_left(1);
            }
        }
        let mut hidden = std::mem::take(&mut self.spare);
        crate::bound_ui::empty_root_panels(g, &mut hidden);
        let text = |s: String| adapter::Scalar::Text(s);
        let extras = [
            (
                DEV,
                if input.player {
                    String::new()
                } else {
                    "AXIOM / NARRATIVE".into()
                },
            ),
            (
                PAUSED,
                if input.playing {
                    String::new()
                } else {
                    crate::bound_ui::chrome(g, "axiom.paused", "PAUSED / 按 RUN 繼續")
                },
            ),
            (
                FAULT,
                g.fault.as_ref().map(|f| f.to_string()).unwrap_or_default(),
            ),
            (OUTPUT, input.output.unwrap_or_default().to_owned()),
        ];
        for (id, value) in extras {
            snapshot.variables.insert(id.to_owned(), text(value));
        }
        if let Some((_, amount, caption)) = g.screen_fade() {
            // The engine's amount: a timed fade is part way while its variable is at the end.
            snapshot
                .variables
                .insert(FADE.into(), adapter::Scalar::Number(amount));
            snapshot
                .variables
                .insert(FADE_CAPTION.into(), text(caption.unwrap_or("").to_owned()));
        }
        // The snapshot shows the dragged value, so it hides a setting that something else
        // changed meanwhile: the release compares with the setting as it is now.
        let mut moved = false;
        if let Some(drag) = &self.drag {
            moved = drag.committed != g.slider_value(&drag.slider);
            snapshot
                .slider_values
                .insert(drag.slider.id.clone(), drag.value);
        }
        if self.list.is_some()
            && snapshot == self.snapshot
            && viewport == self.viewport
            && top == self.top
            && hidden == self.hidden
        {
            self.spare = hidden;
            if input.live != self.targets_live || moved {
                self.build_targets(g, input.live);
            }
            return Ok(());
        }
        let doc = self.doc.as_mut().unwrap();
        let prompted = snapshot.prompt.is_some() && self.prompt_panel.is_some();
        if prompted {
            doc.panels.push(self.prompt_panel.clone().unwrap());
        }
        let core = g.compiled.ui.as_ref();
        let parked = park(
            doc,
            &snapshot.open_pages,
            hidden
                .iter()
                .filter_map(|&i| core.map(|core| core.panels[i].id.clone())),
        );
        let lowered = adapter::lower_to_display_list(
            doc,
            &snapshot,
            [viewport[0], viewport[1] - top],
            &self.textures,
        )
        .context("lower ui.document");
        unpark(doc, parked);
        if prompted {
            doc.panels.pop();
        }
        let (mut list, mut observation) = match lowered {
            Ok(lowered) => lowered,
            Err(error) => {
                self.spare = hidden;
                return Err(error);
            }
        };
        if top > 0.0 {
            below(&mut list, &mut observation, top, viewport[1]);
        }
        self.spare = std::mem::replace(&mut self.hidden, hidden);
        self.snapshot = snapshot;
        self.viewport = viewport;
        self.top = top;
        self.list = Some(list);
        self.ring = false;
        self.observation = Some(observation);
        self.build_targets(g, input.live);
        Ok(())
    }

    /// The targets of the last lowering with what using each does, under the rules of the
    /// egui HUD (`bound_ui.rs`): buttons, choices and sliders do nothing while the game is
    /// paused or the console is open, and under an open modal page only that page's buttons
    /// can be used (its scrim covers the rest).
    fn build_targets(&mut self, g: &Gameplay, live: bool) {
        self.targets.clear();
        self.areas.clear();
        self.targets_live = live;
        let (Some(observation), Some(doc)) = (&self.observation, &self.doc) else {
            return;
        };
        let top = g.compiled.ui.as_ref().and_then(|doc| {
            g.pages
                .iter()
                .rev()
                .find_map(|open| doc.pages.get(open).filter(|page| page.modal))
        });
        self.modal = top.is_some();
        let on_top = |panel: Option<&str>| top.is_none_or(|top| on_page(observation, top, panel));
        let node = g.node.map(|n| &g.compiled.nodes[n]);
        for w in &observation.widgets {
            let usable = on_top(w.panel.as_deref());
            let surface = surface(observation, doc, &w.id, w.panel.as_deref());
            if let Some(rest) = w.id.strip_prefix(EXTRA) {
                // The session controls work while paused, as the egui HUD's do.
                let run = match rest {
                    "save" => Some(Run::Save),
                    "load" => Some(Run::Load),
                    _ => rest.strip_prefix("locale.").map(|locale| {
                        Run::Command(RuntimeCommand::Locale {
                            locale: locale.to_owned(),
                        })
                    }),
                };
                if let Some(run) = run {
                    self.targets.push(Target {
                        key: format!("button/{}", w.id),
                        rect: w.rect,
                        knob: 0.0,
                        surface,
                        run: usable.then_some(run),
                        focusable: usable && top.is_none(),
                    });
                }
                continue;
            }
            let Some(widget) = g
                .compiled
                .widgets
                .iter()
                .find(|b| axiom_core::gameplay::bound_widget_id(b) == w.id)
            else {
                continue;
            };
            match widget {
                BoundWidget::Button(id, _, command, when) => {
                    let run =
                        (live && usable && g.test(when)).then(|| Run::Command(command.clone()));
                    self.targets.push(Target {
                        key: format!("button/{id}"),
                        rect: w.rect,
                        knob: 0.0,
                        surface,
                        focusable: run.is_some(),
                        run,
                    });
                }
                BoundWidget::Choices(_) => {
                    let choices = g.choices();
                    let rects = choice_rects(w.rect, choices.len(), observation.scale);
                    for (choice, rect) in choices.into_iter().zip(rects) {
                        self.targets.push(Target {
                            key: format!("choice/{}/{}/{}", w.id.len(), w.id, choice.id),
                            rect,
                            knob: 0.0,
                            surface,
                            run: node.filter(|_| live && usable).map(|n| {
                                Run::Command(RuntimeCommand::Choose {
                                    node: n.id.clone(),
                                    choice: choice.id.clone(),
                                })
                            }),
                            focusable: live && usable && top.is_none(),
                        });
                    }
                }
                BoundWidget::Slider(s) => self.targets.push(Target {
                    key: format!("slider/{}", s.id),
                    rect: slider_track(w.rect, observation.scale),
                    knob: 6.0 * observation.scale,
                    surface,
                    run: (live && usable && g.test(&s.when)).then(|| Run::Slide {
                        slider: s.clone(),
                        committed: g.slider_value(s),
                    }),
                    focusable: false,
                }),
                _ => {}
            }
        }
        // The default prompt is not interactive (the egui HUD's is not either): presses on
        // it go on to the game.
        let shown = |id: &str| id != PROMPT_PANEL && id != PROMPT;
        let after_panels = observation.panels.len();
        let regions = observation.regions.iter().enumerate();
        self.areas
            .extend(regions.map(|(i, r)| (r.rect, after_panels + i)));
        let panels = observation
            .panels
            .iter()
            .map(|p| (&p.id, Some(&p.id), p.rect));
        let widgets = observation
            .widgets
            .iter()
            .map(|w| (&w.id, w.panel.as_ref(), w.rect));
        self.areas
            .extend(
                panels
                    .chain(widgets)
                    .filter(|(id, ..)| shown(id))
                    .map(|(id, panel, rect)| {
                        let on = surface(observation, doc, id, panel.map(String::as_str));
                        (rect, on)
                    }),
            );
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
                        rect: t.rect,
                        slider: slider.clone(),
                        committed: *committed,
                        value: drag.value,
                    })
                }
                _ => None,
            });
        }
        // Focus stays on its button while that can be focused, else moves to the first one of a
        // modal page.
        let focusables = || self.targets.iter().filter(|t| t.focusable);
        let kept = self
            .focus
            .take()
            .filter(|key| focusables().any(|t| &t.key == key));
        let first = || focusables().next().filter(|_| self.modal);
        self.focus = kept.or_else(|| first().map(|t| t.key.clone()));
        self.place_ring();
    }

    /// Draws the focus ring around the focused button (replacing the last one).
    fn place_ring(&mut self) {
        let Some(list) = &mut self.list else {
            return;
        };
        if std::mem::take(&mut self.ring) {
            list.commands.pop();
        }
        let rect = self
            .focus
            .as_ref()
            .and_then(|key| self.targets.iter().find(|t| &t.key == key))
            .map(|t| t.rect);
        if let Some([x, y, w, h]) = rect {
            let scale = self.observation.as_ref().map_or(1.0, |o| o.scale);
            let pad = 2.0 * scale;
            list.commands.push(DisplayCmd::DrawGeometry {
                shape: Shape::Rect {
                    x: x - pad,
                    y: y - pad,
                    w: w + pad * 2.0,
                    h: h + pad * 2.0,
                    radius: 4.0 * scale,
                },
                fill: None,
                stroke: Some(StrokeStyle {
                    color: FOCUS,
                    width: 2.0 * scale,
                }),
                shadow: None,
                antialias: true,
            });
            self.ring = true;
        }
    }

    /// Takes the keyboard focus off the HUD; an open modal page keeps its own.
    pub fn blur(&mut self) {
        if !self.modal && self.focus.take().is_some() {
            self.place_ring();
        }
    }

    /// The HUD has the keyboard focus: the keys [`Self::key`] takes are its own.
    pub fn focused(&self) -> bool {
        self.drawn && self.focus.is_some()
    }

    /// A key: moves the focus among the targets it can be on (wrapping) or runs the focused one.
    /// Without a modal page nothing happens until Tab gives the HUD the focus.
    pub fn key(&mut self, nav: Nav) -> Option<Action> {
        let starts = self.modal || matches!(nav, Nav::Tab | Nav::BackTab);
        if !self.drawn || (self.focus.is_none() && !starts) {
            return None;
        }
        let focusables: Vec<usize> = (0..self.targets.len())
            .filter(|&i| self.targets[i].focusable)
            .collect();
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
            (_, at) => {
                let step = if matches!(nav, Nav::Next | Nav::Tab) {
                    1
                } else {
                    -1
                };
                let start = if nav == Nav::BackTab { n - 1 } else { 0 };
                let next = at.map_or(start, |at| (at as i32 + step).rem_euclid(n)) as usize;
                self.focus = Some(self.targets[focusables[next]].key.clone());
                self.place_ring();
                None
            }
        }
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

    fn target_at(&self, x: f32, y: f32) -> Option<&Target> {
        let (x, y) = (x / self.scale, y / self.scale);
        // Only the topmost surface there gets the press, also where it has no target (egui's
        // areas do the same); on it, later targets are drawn over earlier ones.
        let on = |(r, _): &&([f32; 4], usize)| contains(r, x, y);
        let top = self.areas.iter().filter(on).map(|(_, s)| *s).max()?;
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

    /// Drops a pending click or drag without running it (focus lost, pointer
    /// captured). The release that follows, if any, is still taken.
    pub fn cancel(&mut self) {
        self.pressed = None;
        self.drag = None;
    }

    /// The document of `g` in the adapter's schema (an empty one without a document), its
    /// theme fonts named by the family the font files declare: Axiom UI looks fonts up by that
    /// name, not by the document's font ID (GAPS G-22). A font that is not ready yet keeps its
    /// ID (drawn with the default font). Gives the document's prepared images new handles.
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
        if let Some(fade) = &mut doc.fade {
            // The engine resolves the fade (direction, timing, caption text).
            fade.variable = FADE.into();
            fade.direction = axiom_core::gameplay::FadeDirection::ToColor;
            fade.caption = None;
            fade.caption_variable = Some(FADE_CAPTION.into());
        }
        let mut families = BTreeMap::new();
        let content_fonts: Vec<_> = g
            .fonts
            .iter()
            .filter_map(|(id, font)| Some((id, font, font_family(&font.bytes)?)))
            .collect();
        // A changed file declares the family of the one it replaces, and a font system cannot
        // drop a font (GAPS G-54): start a new one. The renderer's glyphs belong to the old one.
        let replaced = self.loaded_fonts.iter().any(|(family, key)| {
            content_fonts.iter().any(|(_, _, f)| f == family)
                && !content_fonts.iter().any(|(_, font, _)| font.family == *key)
        });
        if replaced {
            self.fonts = FontSystem::with_system_defaults();
            self.loaded_fonts.clear();
            self.gpu = None;
        }
        for (id, font, family) in content_fonts {
            if !self.loaded_fonts.iter().any(|(_, key)| *key == font.family) {
                self.fonts
                    .load_font_bytes(&family, font.bytes.to_vec())
                    .map_err(anyhow::Error::msg)
                    .with_context(|| format!("load font {}", font.path))?;
                self.loaded_fonts
                    .push((family.clone(), font.family.clone()));
            }
            families.insert(id.clone(), family);
        }
        if let Some(theme) = &mut doc.theme {
            let fonts = theme
                .text
                .values_mut()
                .map(|c| &mut c.font)
                .chain(theme.button.values_mut().map(|c| &mut c.font));
            for font in fonts {
                if let Some(family) = font.as_ref().and_then(|id| families.get(id)) {
                    *font = Some(family.clone());
                }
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

    /// The layout of the last lowering, in logical window coordinates.
    pub fn observation(&self) -> Option<&adapter::LayoutObservation> {
        self.observation.as_ref()
    }

    /// `observe`'s `ui_layout` (plan M3) in window pixels, as the egui HUD reports it
    /// (`bound_ui::layout_observation`): the document's regions, its panels and the widgets in
    /// them, and the session controls as the top-right region where the egui HUD puts them there;
    /// not the bottom document panel, the widgets outside panels or the HUD's other additions.
    /// None when no region or panel is drawn.
    pub fn ui_layout(&self) -> Option<serde_json::Value> {
        let mut observation = self.observation.clone()?;
        let session = observation
            .panels
            .iter()
            .find(|p| self.session_region && p.id == SESSION)
            .map(|p| p.rect);
        observation.panels.retain(|p| !p.id.starts_with(EXTRA));
        observation
            .widgets
            .retain(|w| w.panel.is_some() && !w.id.starts_with(EXTRA));
        observation.regions.retain(|r| r.region != "document");
        let session_name = format!("panel:{SESSION}");
        if let Some(rect) = session {
            // Regions in the egui HUD's order (`Region`'s).
            let order = |name: &str| {
                serde_json::from_value::<axiom_core::gameplay::Region>(name.into()).ok()
            };
            let at = observation
                .regions
                .iter()
                .position(|r| order(&r.region) > order("top_right"))
                .unwrap_or(observation.regions.len());
            observation.regions.insert(
                at,
                adapter::ObservedRegion {
                    region: "top_right".into(),
                    rect,
                },
            );
            for d in &mut observation.diagnostics {
                let ids: &mut [String] = match d {
                    adapter::UiLayoutDiagnostic::UiOffscreen { id, .. } => std::slice::from_mut(id),
                    adapter::UiLayoutDiagnostic::UiOverlap { ids } => ids,
                };
                for id in ids.iter_mut().filter(|id| **id == session_name) {
                    *id = "region:top_right".into();
                }
            }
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
        // The renderer's resources belong to one device and format; another one gets a new
        // renderer (this HUD owns its renderer, unlike a session: GAPS G-18).
        if !self
            .gpu
            .as_ref()
            .is_some_and(|gpu| &gpu.device == device && gpu.format == format)
        {
            self.gpu = Some(Gpu {
                device: device.clone(),
                format,
                renderer: AxiomWgpuRenderer::new(device, queue, format),
                uploaded: Vec::new(),
            });
        }
        let gpu = self.gpu.as_mut().unwrap();
        // Images of an older content are released; an image is uploaded once, when it is first
        // drawn (one on a page that never opens costs nothing).
        let images = &self.images;
        gpu.uploaded.retain(|handle| {
            let keep = images.iter().any(|(h, _)| h == handle);
            if !keep {
                gpu.renderer.release_texture(*handle);
            }
            keep
        });
        for (handle, image) in images {
            if gpu.uploaded.contains(handle) || !draws_image(&list.commands, *handle) {
                continue;
            }
            let [w, h] = image.image.size;
            // Axiom UI draws images with straight alpha; egui keeps them premultiplied.
            let rgba: Vec<u8> = image
                .image
                .pixels
                .iter()
                .flat_map(|c| c.to_srgba_unmultiplied())
                .collect();
            gpu.renderer
                .upload_rgba_texture(device, queue, *handle, w as u32, h as u32, &rgba);
            gpu.uploaded.push(*handle);
        }
        let viewport = UiViewport::full(target.width(), target.height(), scale);
        let stats = gpu
            .renderer
            .render_to_texture(device, queue, target, viewport, list, &self.fonts, None)
            .map_err(|e| anyhow::anyhow!("{e}"))
            .context("draw ui.document")?;
        self.drawn = true;
        Ok(stats.draw_calls)
    }
}

impl Default for ContentHud {
    fn default() -> Self {
        Self::new()
    }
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
            playing: live,
            player: false,
            output: None,
            top: 0.0,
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

    /// The choice rectangles the HUD computes (GAPS G-28) are the button backgrounds the adapter
    /// draws for the choices, and hold their labels, at scale 1 and 2.
    #[test]
    fn choice_targets_are_the_drawn_choice_buttons() {
        let r = pack("adv");
        let g = r.state().gameplay.as_ref().unwrap();
        for scale in [1.0, 2.0] {
            let mut h = ContentHud::new();
            h.prepare(Some(g), 1280, 720, scale, input(true)).unwrap();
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

    fn panels(hud: &ContentHud) -> Vec<&str> {
        let o = hud.observation.as_ref().unwrap();
        o.panels.iter().map(|p| p.id.as_str()).collect()
    }

    /// A root panel with nothing visible in it is not drawn (the egui HUD skips it) until it has
    /// something to show; the document keeps its pages.
    #[test]
    fn empty_root_panels_are_left_out_until_they_show_something() {
        let r = pack("axiom-town");
        let g = r.state().gameplay.as_ref().unwrap();
        assert!(g.prompt.is_none());
        let mut h = hud(&r, true);
        let pages = h.doc.as_ref().unwrap().pages.len();
        assert!(!panels(&h).contains(&"prompt_bar"), "{:?}", panels(&h));
        assert!(panels(&h).contains(&"tracker"));
        let shown = prompted(g, true);
        h.prepare(Some(&shown), 1280, 720, 1.0, input(true))
            .unwrap();
        assert!(panels(&h).contains(&"prompt_bar"), "{:?}", panels(&h));
        h.prepare(Some(g), 1280, 720, 1.0, input(true)).unwrap();
        assert!(!panels(&h).contains(&"prompt_bar"));
        let doc = h.doc.as_ref().unwrap();
        assert_eq!(doc.pages.len(), pages);
        assert!(!doc.pages.contains_key(HIDDEN));
    }

    /// A change of the hidden panels alone lays the HUD out again.
    #[test]
    fn a_change_of_the_hidden_panels_lays_the_hud_out_again() {
        let r = pack("axiom-town");
        let mut h = hud(&r, true);
        assert!(!h.hidden.is_empty(), "prompt_bar is hidden");
        h.hidden.clear();
        h.observation.as_mut().unwrap().panels.clear();
        h.prepare(r.state().gameplay.as_ref(), 1280, 720, 1.0, input(true))
            .unwrap();
        assert!(panels(&h).contains(&"tracker"), "laid out again");
        assert!(!h.hidden.is_empty());
    }

    /// `ui_layout` drops the diagnostics about what it leaves out (the bottom document region,
    /// widgets outside panels, the HUD's additions) and keeps the others.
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
                ids: [format!("widget:{SAVE}"), "widget:title".into()],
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

    /// Hidden panels go on a page of their own while the document has room for one, else on a
    /// closed page of the document; with every page open nothing is hidden. Undoing restores
    /// the document.
    #[test]
    fn hidden_panels_go_on_a_closed_page() {
        let r = pack("axiom-town");
        let core = r
            .state()
            .gameplay
            .as_ref()
            .unwrap()
            .compiled
            .ui
            .clone()
            .unwrap();
        let mut doc = adapter_document(&core).unwrap();
        let before = doc.clone();
        let parked = park(&mut doc, &[], ["tracker".to_owned()].into_iter());
        assert_eq!(parked, Some((HIDDEN.to_owned(), None)));
        assert_eq!(doc.pages[HIDDEN].panels, ["tracker"]);
        unpark(&mut doc, parked);
        assert_eq!(doc, before);
        assert_eq!(park(&mut doc, &[], std::iter::empty()), None);

        let mut k = 0;
        while doc.pages.len() < adapter::uidoc::MAX_PAGES {
            doc.pages.insert(
                format!("extra{k}"),
                adapter::UiPage {
                    panels: vec![],
                    modal: false,
                    pause: false,
                    escape: false,
                },
            );
            k += 1;
        }
        let full = doc.clone();
        let mut open: Vec<String> = doc.pages.keys().cloned().collect();
        let closed = open.remove(1);
        let len = doc.pages[&closed].panels.len();
        let parked = park(&mut doc, &open, ["tracker".to_owned()].into_iter());
        assert_eq!(parked, Some((closed.clone(), Some(len))));
        assert_eq!(doc.pages[&closed].panels.last().unwrap(), "tracker");
        unpark(&mut doc, parked);
        assert_eq!(doc, full);
        open.push(closed);
        assert_eq!(
            park(&mut doc, &open, ["tracker".to_owned()].into_iter()),
            None
        );
        assert_eq!(doc, full);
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
        let list = h.list.as_ref().unwrap();
        assert!(matches!(
            &list.commands[0],
            DisplayCmd::Group { matrix, .. } if *matrix == Affine2D::translate(0.0, top)
        ));
        assert_eq!(list.viewport_height, 720.0);
        let o = h.observation.as_ref().unwrap();
        assert_eq!(o.screen, [1280.0, 720.0]);
        assert!(h.targets.iter().all(|t| t.rect[1] >= top));
        assert!(h.areas.iter().all(|(a, _)| a[1] >= top));
        let tracker = o.panel_rect("tracker").unwrap();
        // Its offset of 10 is scaled to the window below the bar.
        assert!(tracker[1] > top + 9.0, "{tracker:?}");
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
        assert_eq!(h.top, 719.0);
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
        h.targets_live = false;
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
            h.prepare(Some(&g), 1280, 720, 1.0, input(true)).unwrap();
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
        assert_eq!(h.loaded_fonts.len(), 1);
        assert_eq!(h.loaded_fonts[0].0, loaded[0].0, "the same family");
        assert_ne!(h.loaded_fonts[0].1, loaded[0].1, "the new file");
        assert_eq!(h.fonts.font_count(), count, "the old face is gone");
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
            h.snapshot.slider_values["settings_master"], expected,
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
                shape: Shape::Circle { x: cx, y: cy, r },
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
            assert!(h.key(nav).is_none() && h.focus.is_none());
        }
        let second = &g.choices()[1].id;
        let key = choice_key(&h, second);
        let count = h.targets.len();
        for _ in 0..count {
            h.key(Nav::Tab);
            if h.focus.as_ref() == Some(&key) {
                break;
            }
        }
        assert!(h.ring, "the focus shows");
        match h.key(Nav::Activate) {
            Some(Action::Gameplay(RuntimeCommand::Choose { choice, .. })) => {
                assert_eq!(&choice, second);
            }
            _ => panic!("Enter runs the focused choice"),
        }
        h.blur();
        assert!(!h.ring && h.key(Nav::Activate).is_none());
        h.key(Nav::BackTab);
        let last = h.targets.iter().rfind(|t| t.focusable).unwrap().key.clone();
        assert_eq!(h.focus, Some(last));
        h.pointer(Pointer::Down, 2.0, 2.0);
        assert!(h.focus.is_none(), "a press elsewhere takes the focus off");
        // Paused, a choice cannot be used.
        let mut paused = hud(&r, false);
        for _ in 0..count {
            paused.key(Nav::Tab);
            assert_ne!(paused.focus.as_ref(), Some(&key));
        }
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
            h.key(Nav::Tab);
            seen.insert(h.focus.clone().unwrap());
        }
        assert_eq!(seen.len(), count, "every button once");
    }

    /// A page opened after a modal one is drawn under it and does not cover its buttons.
    #[test]
    fn a_page_opened_over_a_modal_page_stays_under_it() {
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
        let panels = &h.observation().unwrap().panels;
        let at = |id: &str| panels.iter().position(|p| p.id == id).unwrap();
        let g = r.state().gameplay.as_ref().unwrap();
        let pause = &g.compiled.ui.as_ref().unwrap().pages["pause"].panels[0];
        assert!(at("help") < at(pause), "drawn first");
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
        let (key, save) = (h.used.clone(), "button/axiom.hud.save");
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

    /// On a machine with a GPU: a frame image whose slices are wider than it (valid content the
    /// egui HUD draws) cannot be drawn by Axiom UI; the HUD keeps the error for the host
    /// instead of failing the frame.
    #[test]
    fn a_hud_that_cannot_be_drawn_reports_it_instead_of_failing() {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let Some(gpu) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let (device, queue) =
            pollster::block_on(gpu.request_device(&Default::default(), None)).unwrap();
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
            format: wgpu::TextureFormat::Bgra8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let mut r = pack("adv");
        crate::bound_ui::prepare_assets(r.state.gameplay.as_mut()).unwrap();
        let mut h = hud(&r, true);
        assert!(h.render_or_fail(&device, &queue, &target, 1.0) > 0);
        assert!(h.take_failure().is_none());
        for c in &mut h.list.as_mut().unwrap().commands {
            if let DisplayCmd::DrawImage {
                nine_slice,
                src_rect,
                ..
            } = c
            {
                let slices = serde_json::json!({"margins": [src_rect.w as u16, 0, 1, 0]});
                *nine_slice = serde_json::from_value(slices).unwrap();
            }
        }
        assert_eq!(h.render_or_fail(&device, &queue, &target, 1.0), 0);
        let error = format!("{:#}", h.take_failure().expect("the error is kept"));
        assert!(error.contains("nine_slice"), "{error}");
        assert!(h.take_failure().is_none(), "taken once");
    }

    /// The session controls of a document that keeps them: locale buttons, save and load run
    /// what the egui HUD's run, also while paused; the paused label shows only while paused and
    /// the developer label never in the shipped player.
    #[test]
    fn session_controls_switch_locale_save_and_load() {
        let r = pack("adv");
        let g = r.state().gameplay.as_ref().unwrap();
        let doc = g.compiled.ui.as_ref().unwrap();
        assert!(doc.session_controls && doc.catalogs.len() >= 2);
        let mut h = hud(&r, false);
        let save = centre(&h, "button/axiom.hud.save");
        assert!(matches!(
            click_action(&mut h, save, save),
            (true, true, Some(Action::Save))
        ));
        let load = centre(&h, "button/axiom.hud.load");
        assert!(matches!(
            click_action(&mut h, load, load),
            (true, true, Some(Action::Load))
        ));
        for locale in doc.catalogs.keys() {
            let at = centre(&h, &format!("button/axiom.hud.locale.{locale}"));
            match click_action(&mut h, at, at) {
                (true, true, Some(Action::Gameplay(RuntimeCommand::Locale { locale: l }))) => {
                    assert_eq!(&l, locale)
                }
                _ => panic!("locale {locale}"),
            }
        }
        let paused = crate::bound_ui::chrome(g, "axiom.paused", "PAUSED / 按 RUN 繼續");
        let labels = glyphs(&h);
        for text in [
            crate::bound_ui::chrome(g, "axiom.save", "SAVE / 存檔"),
            crate::bound_ui::chrome(g, "axiom.load", "LOAD / 讀檔"),
            paused.clone(),
            "AXIOM / NARRATIVE".into(),
        ] {
            assert!(labels.contains(&text), "{text} not drawn in {labels:?}");
        }
        let mut player = ContentHud::new();
        player
            .prepare(
                Some(g),
                1280,
                720,
                1.0,
                HudInput {
                    live: true,
                    playing: true,
                    player: true,
                    output: Some("last line"),
                    top: 0.0,
                },
            )
            .unwrap();
        let labels = glyphs(&player);
        assert!(!labels.contains(&paused) && !labels.iter().any(|l| l == "AXIOM / NARRATIVE"));
        assert!(
            labels.iter().any(|l| l == "last line"),
            "the last output line"
        );
    }

    /// Without an authored prompt widget the HUD shows the interaction prompt in its own panel,
    /// also for content without a document; the prompt takes no press and is not part of
    /// `ui_layout`, and its panel is gone with the prompt.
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
            let rect = h.observation().unwrap().panel_rect(PROMPT_PANEL).unwrap();
            let text_rect = h.observation().unwrap().widget_rect(PROMPT).unwrap();
            assert!(
                !h.areas.iter().any(|(a, _)| *a == rect || *a == text_rect),
                "the prompt is not interactive ({document})"
            );
            if !document {
                // Nothing else is drawn: a press on the prompt goes on to the game.
                let (x, y) = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
                assert!(!h.claims(x, y));
                assert!(h.ui_layout().is_none());
            }
            let mut gone = g.clone();
            gone.prompt = None;
            h.prepare(Some(&gone), 1280, 720, 1.0, input(true)).unwrap();
            assert!(!h.observation().unwrap().has_panel(PROMPT_PANEL));
        }
    }

    /// Under a modal page the keys move the focus among its usable buttons, wrapping, and run
    /// the focused one; the focus ring is drawn around it. Without a modal page keys do nothing.
    #[test]
    fn keys_move_the_focus_on_a_modal_page() {
        let mut r = pack("axiom-town");
        let mut free = hud(&r, true);
        assert_eq!(free.focus, None);
        assert!(free.key(Nav::Activate).is_none() && free.key(Nav::Next).is_none());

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
        let ring = |h: &ContentHud| match h.list.as_ref().unwrap().commands.last() {
            Some(axiom_ui::DisplayCmd::DrawGeometry {
                shape: axiom_ui::Shape::Rect { x, y, w, h: rh, .. },
                fill: None,
                stroke: Some(_),
                ..
            }) => [*x, *y, *w, *rh],
            _ => panic!("no focus ring"),
        };
        let rect =
            |h: &ContentHud, key: &str| h.targets.iter().find(|t| t.key == key).unwrap().rect;
        assert_eq!(h.focus.as_deref(), Some(focusable[0].as_str()));
        let around = |r: [f32; 4], f: [f32; 4]| f[0] < r[0] && f[1] < r[1] && f[2] > r[2];
        assert!(around(rect(&h, &focusable[0]), ring(&h)));
        h.key(Nav::Next);
        assert_eq!(h.focus.as_deref(), Some(focusable[1].as_str()));
        assert!(around(rect(&h, &focusable[1]), ring(&h)));
        let rings = h
            .list
            .as_ref()
            .unwrap()
            .commands
            .iter()
            .filter(|c| {
                matches!(
                    c,
                    axiom_ui::DisplayCmd::DrawGeometry {
                        fill: None,
                        stroke: Some(_),
                        ..
                    }
                )
            })
            .count();
        assert_eq!(rings, 1, "one focus ring");
        h.key(Nav::Prev);
        h.key(Nav::Prev);
        assert_eq!(
            h.focus.as_deref(),
            focusable.last().map(String::as_str),
            "wraps"
        );
        h.key(Nav::Next);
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
        match h.key(Nav::Activate) {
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

    /// `ui_layout` reports the document's own panels and widgets, not the HUD's additions.
    #[test]
    fn ui_layout_leaves_out_the_hud_additions() {
        let r = pack("axiom-town");
        let h = hud(&r, true);
        assert!(h.observation().unwrap().has_panel(SESSION));
        let layout = h.ui_layout().unwrap().to_string();
        assert!(!layout.contains(EXTRA), "{layout}");
        assert!(layout.contains("\"tracker\""));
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
