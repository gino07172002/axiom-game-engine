use crate::{
    bridge::Bridge,
    editor::{self, Editor},
    render::Renderer,
    ui::{self, Action, UiState},
    world::{ActionMap, Observation, RuntimeRegistry, WorldRuntime, FIXED_DT},
};
use anyhow::{Context, Result};
use axiom_core::{parse_request, Author, Request, Store, World};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, RwLock},
    time::Instant,
};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{CursorGrabMode, Window, WindowId},
};

mod boot;

/// Watchdog for an editor scenario job (1,000,000 debug-build ticks take about 13 min).
pub const SCENARIO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20 * 60);

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

/// Drops a replaced runtime on a short-lived thread: freeing thousands of entities is
/// measurable main-thread work and nothing observes it.
/// CAS revision of an editor proposal resolution: an approval without an explicit one is
/// pinned to the revision the editor records it against (`base`), so a foreign commit in
/// between is a conflict instead of a revision Undo would silently revert. Rejections write
/// no revision and keep what they were given.
fn approval_rev(approve: bool, expected_rev: Option<i64>, base: i64) -> Option<i64> {
    if approve {
        expected_rev.or(Some(base))
    } else {
        expected_rev
    }
}

fn retire<T: Send + 'static>(value: T) {
    if std::thread::Builder::new()
        .name("axiom-retire".into())
        .spawn(move || drop(value))
        .is_err()
    {
        // Thread creation failed; the runtime was dropped with the closure on this thread.
    }
}

#[cfg(test)]
thread_local! {
    /// Tests: the next material pipeline preparation fails as the GPU would reject it.
    static FAIL_SHADER_PIPELINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Material pipelines of a runtime about to go live (headless: nothing to prepare). An error
/// keeps the last good runtime active (`activation_failed`).
fn prepare_gpu(renderer: &mut Option<Renderer>, next: &WorldRuntime) -> Result<()> {
    #[cfg(test)]
    if FAIL_SHADER_PIPELINE.with(|f| f.get()) {
        return Err(axiom_core::Diagnostic::error(
            "shader_pipeline",
            "/resources/render.shaders/shaders",
            "injected GPU pipeline failure (test)",
        ));
    }
    if let Some(renderer) = renderer {
        renderer.prepare_shaders(next.shaders())?;
    }
    Ok(())
}

pub struct RunOptions {
    pub mode: RunMode,
    pub load_slot: Option<String>,
    pub replace_world: bool,
    pub db: PathBuf,
    pub port: u16,
    pub smoke_frames: Option<u32>,
    pub screenshot: Option<PathBuf>,
    pub start_play: bool,
    /// Multi-angle batch snapshot script (`axiom snapshot --camera-script`, G-05).
    pub camera_script: Option<crate::snapshot::CameraScriptRun>,
    /// Optional explicit window size in physical pixels (`--width`/`--height`).
    pub window_size: Option<(u32, u32)>,
    /// Initial debug render overlay state (`--debug-overlay`, G-09).
    pub debug_overlay: Option<crate::presentation::DebugOverlay>,
    /// Auto-watch assets and `world.json` inside `pack_dir` for live hot reload (`--watch`, G-06).
    pub watch: bool,
    /// Source content package directory when launched with `--pack DIR`.
    pub pack_dir: Option<PathBuf>,
    /// Leaves out the frame-rate readout of a development Play window (`play --no-fps`).
    pub hide_fps: bool,
    /// Leaves out the developer bar of a development Play window (`--no-chrome`): the picture is
    /// that of the shipped game, also while it is paused.
    pub hide_chrome: bool,
}
impl Default for RunOptions {
    fn default() -> Self {
        Self {
            mode: RunMode::Play { player: None },
            load_slot: None,
            replace_world: false,
            db: PathBuf::from("data/world.sqlite"),
            port: 0,
            smoke_frames: None,
            screenshot: None,
            start_play: false,
            camera_script: None,
            window_size: None,
            debug_overlay: None,
            watch: false,
            pack_dir: None,
            hide_fps: false,
            hide_chrome: false,
        }
    }
}
impl RunOptions {
    fn is_headless(&self) -> bool {
        self.smoke_frames.is_some() || self.camera_script.is_some()
    }
}
pub enum RunMode {
    /// `player: Some(title)` is the shipped-game chrome (`axiom-player`): no developer bar,
    /// no console, the window titled `title`. `None` keeps the developer `axiom play` chrome.
    Play { player: Option<String> },
    /// `pack`: the content package directory the editor was opened with (`--pack`); File >
    /// Build Game ships that directory, never the authoring database.
    Editor {
        selected: Option<String>,
        pack: Option<PathBuf>,
    },
}
/// Where the game's interface is on the window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct HudPlace {
    /// Its part of the window (x, y, width, height in physical pixels); `None`: all of it.
    area: Option<[u32; 4]>,
    size: [u32; 2],
    /// Physical pixels per point of the interface.
    scale: f32,
}

impl HudPlace {
    /// A window position relative to the interface.
    fn at(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let [left, top, ..] = self.area.unwrap_or_default();
        [x - left as f32, y - top as f32]
    }

    /// Whether a window position is on the interface's part of the window.
    fn holds(&self, on: [f32; 2]) -> bool {
        let inside = |(v, size): (f32, u32)| v >= 0.0 && v < size as f32;
        self.area.is_none() || self.at(on).into_iter().zip(self.size).all(inside)
    }
}

/// The editor's controls over Play Maximized that were clicked.
#[derive(Default)]
struct EditorAsks {
    stop: bool,
    toggle: bool,
    step: bool,
}

struct App {
    cursor: [f32; 2],
    pointer_px: Option<[f64; 2]>,
    /// Interface drawn with Axiom UI over the frame (the frame-rate readout of a development
    /// Play window), and the last cursor position in window pixels for its input routing.
    ui_host: Option<crate::ui_host::UiHost>,
    /// The `ui.document` HUD drawn by Axiom UI (plan M2).
    content_hud: Option<crate::content_hud::ContentHud>,
    /// The host's bars over a running game, under the HUDs, and what clicks on them asked since
    /// the last frame.
    play_bars: Option<crate::play_bars::PlayBars>,
    bar_commands: Vec<crate::play_bars::BarCommand>,
    /// The release of a press the content HUD took is still to come though egui draws it now.
    hud_release: bool,
    /// Where the two HUDs were last laid out; none while nothing plays or the Game tab is hidden.
    hud_place: Option<HudPlace>,
    /// A press a HUD took is under way: its release on the game area is a click there.
    hud_click: bool,
    /// The editor's menu row, toolbar and status bar.
    bars: Option<editor::bars::Bars>,
    /// The cursor in window pixels, and whether a menu of the bars has it.
    bars_cursor: ([f32; 2], bool),
    /// The whole window in egui points: with the bars egui's own screen is what they leave.
    screen: egui::Rect,
    /// The HUDs of gameplay systems drawn by Axiom UI (plan M3), under the content HUD, and the actions of clicks on them since the last frame, each with
    /// the world it was made in and the system it is for.
    plugin_huds: Option<crate::plugin_hud::PluginHuds>,
    plugin_actions: std::collections::VecDeque<(
        (u64, i64),
        crate::plugin_hud::Control,
        String,
        crate::plugin_hud::HudCommand,
    )>,
    /// Clicks on the content HUD since the last frame, run with the frame's egui actions.
    /// They run one per frame ([`Self::take_hud_action`]), each with the world
    /// and the content (the HUD's generation) it was made in and the key of its target.
    hud_actions: HudActions,
    ui_host_cursor: [f32; 2],
    orbit_drag: bool,
    receipts: axiom_core::retry::SessionReceipts,
    history: axiom_core::observe::ObservationHistory,
    commands: std::sync::mpsc::Receiver<crate::bridge::RuntimeRequest>,
    options: RunOptions,
    store: Store,
    runtime: WorldRuntime,
    editor: Option<Editor>,
    edit_runtime: Option<WorldRuntime>,
    ui: UiState,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    keys: HashSet<KeyCode>,
    /// Pressed since the last fixed step, still held or not: a tap between two frames counts.
    tapped: HashSet<KeyCode>,
    /// Modifier keys as the system reports them: a key held while the window got the focus is
    /// in here and not in `keys`.
    modifiers: winit::keyboard::ModifiersState,
    mouse_down: bool,
    mouse_tapped: bool,
    /// Mouse wheel notches over the game not yet stepped (+ = away from the user). Each fixed
    /// step consumes one as the pseudo key `WheelUp` / `WheelDown` (input.bindings axes).
    wheel: f32,
    focused: bool,
    captured: bool,
    last: Instant,
    accumulator: f32,
    poll_elapsed: f32,
    frames: u32,
    /// Loopback `screenshot` op (one at a time) and queued `editor_view {capture}`s: one
    /// read-back at a time, each PNG written by a bounded background job.
    shots: crate::screenshot::Loopback,
    /// Who the screenshot read-back in flight (or about to be recorded) belongs to.
    grab_owner: Option<GrabOwner>,
    observation: Arc<RwLock<Observation>>,
    _bridge: Option<Bridge>,
    error: Option<anyhow::Error>,
    fps_smooth: f32,
    audio: crate::audio::Output,
    /// XInput controllers; polled only by the native host (`run`), so tests stay deterministic.
    gamepads: crate::gamepad::Gamepads,
    /// Gamepad menu buttons held last frame (D-pad up/down/left/right, A, B, Start; plan M6).
    pad_menu: [bool; 7],
    /// Player settings file (plan S1): the world it was loaded for, and the settings change
    /// counts already applied to the host and written to the file.
    settings_world: String,
    settings_applied: u64,
    settings_written: u64,
    settings_files: crate::settings_file::SettingsFiles,
    /// Settings change count last applied to the window and surface (plan S3); they may not
    /// exist yet when the audio volumes are applied.
    display_applied: u64,
    /// When the next frame may start (`display.max_fps`).
    frame_due: Instant,
    /// Window size before the player went fullscreen, restored when they return to a window.
    windowed_size: Option<winit::dpi::PhysicalSize<u32>>,
    /// File ▸ Exit requested from the editor.
    quit: bool,
    /// Main-thread phases of the last revision reload; reported as `metrics.reload`.
    last_reload: Option<ReloadTimings>,
    /// Reloads whose main-thread total exceeded the 16 ms operation budget.
    slow_reloads: u64,
    reloads: u64,
    /// Watchdog deadline for editor scenario jobs.
    scenario_timeout: std::time::Duration,
    /// Build the next revision's runtime on a worker thread while the last good runtime
    /// keeps running (windowed app and measurements); headless tests stay synchronous.
    background_activation: bool,
    activation: Option<Activation>,
    /// Editor Changes-list diff for an external revision, computed off the main thread.
    changes_job: Option<(i64, crate::jobs::Job<serde_json::Value>)>,
    /// The developer console of a Play window without an editor.
    console: Option<editor::play_console::Console>,
    /// Bounded background validation for an in-game console `undo` targeting cold HDRI assets so
    /// the frame thread never runs `ContentPackage::load` / SHA-256 hashing synchronously.
    console_undo: Option<(Request, crate::jobs::Job<Result<()>>)>,
    /// True while a console undo validator worker thread is still alive (even if detached after a
    /// watchdog timeout), guaranteeing at most ONE validator worker ever runs concurrently.
    console_undo_busy: Arc<std::sync::atomic::AtomicBool>,
    /// Model hot reload by content hash (`reload_assets`, editor `asset.reload|watch`).
    asset_reload: crate::asset_reload::Reload,
    /// Revision of the in-flight activation when `reload_assets` started it as a retry
    /// (its `cancel` stops it like an asset reload job).
    retry_rev: Option<i64>,
    /// The editor asked `asset.reload` while a revision activation was in flight: it runs
    /// once that activation is done (as a protocol `reload_assets` waits for it).
    reload_waiting: bool,
    /// Editor edits need the background writer (file database) but the last one stalled
    /// and a replacement could not start: edits are refused (and the writer retried), never
    /// committed on the main thread.
    writer_required: bool,
    /// Tests: how long `reload` takes (as reading and decoding a large revision may).
    #[cfg(test)]
    reload_stall: std::time::Duration,
    /// Frames over the 16 ms budget and the phases of the last one (`observe` -> `frame`).
    slow_frames: u64,
    last_slow_frame: Option<serde_json::Value>,
    /// Editor commits on the background writer (windowed editor and measurements);
    /// without it (headless tests, in-memory stores) they commit on this thread.
    writes: Option<Writes>,
    /// A bridge request postponed to the next frame because the write queue cannot take it
    /// yet (its order relative to later requests is kept).
    deferred_command: Option<crate::bridge::RuntimeRequest>,
    /// Who the editor writes being queued now are recorded as: the person, or an agent while
    /// a bridge request (`editor_view {command}`) is handled.
    requester: Author,
    /// Closing: pending commits are flushed, no new runtime builds start.
    closing: bool,
    /// Game interface during Play in the editor's Game tab: its own egui context whose screen
    /// is the tab's game area (created on first use, kept for the session).
    game_ctx: Option<egui::Context>,
    /// The game has keyboard (and locked mouse) input inside the Game tab.
    game_input: bool,
    /// The game context got pointer events last frame (a `PointerGone` follows on leaving).
    game_pointer: bool,
    /// The game interface style (`ui::configure`); the editor installs its own theme while it
    /// draws, so Play Maximized puts this one back.
    game_style: Arc<egui::Style>,
    /// Seconds since the editor's GPU allocator readout was refreshed (every 2 s).
    gpu_alloc_elapsed: f32,
    /// Play without editor under `AXIOM_GPU_TIMING=1`: summed section ms, summed total ms and
    /// measured frames (reported with the `--smoke-frames` result).
    play_gpu: Option<([f64; crate::gpu_timing::SECTIONS], f64, u64)>,
    /// The clock of the GPU meanwhile, from the first measured frame on.
    gpu_clock: Option<crate::gpu_clock::Watch>,
    /// Multi-angle batch snapshot runner (`axiom snapshot --camera-script`, G-05).
    script_state: Option<ScriptState>,
    /// Pack `world.json` hot-reload watcher (`--watch`, G-06).
    world_watch: Option<WorldWatch>,
}

struct ScriptState {
    shot_index: usize,
    shot_frames: u32,
    settling: crate::snapshot::Settling,
    configured: bool,
    hidden_by_shot: Vec<String>,
    results: Vec<crate::snapshot::ShotResult>,
}

struct PreparedRuntime {
    runtime: WorldRuntime,
    script_state: Option<ScriptState>,
    world_watch: Option<WorldWatch>,
    asset_reload: crate::asset_reload::Reload,
}

struct WorldWatch {
    pack_dir: PathBuf,
    last_stamp: Option<(u64, std::time::SystemTime)>,
    elapsed: f32,
}
impl WorldWatch {
    fn new(pack_dir: PathBuf) -> Self {
        let last_stamp = Self::stamp(&pack_dir);
        Self {
            pack_dir,
            last_stamp,
            elapsed: 0.0,
        }
    }
    fn stamp(pack_dir: &std::path::Path) -> Option<(u64, std::time::SystemTime)> {
        let path = if pack_dir.is_file() {
            pack_dir.to_path_buf()
        } else {
            pack_dir.join("world.json")
        };
        let meta = std::fs::metadata(path).ok()?;
        let mtime = meta.modified().ok()?;
        Some((meta.len(), mtime))
    }
}

/// Play-in-editor debug overlay, projected through the first active game view.
#[derive(Default)]
pub(crate) struct BehaviorOverlay {
    /// Trigger zone edges, pink while something is inside.
    pub(crate) zones: Vec<([f32; 2], [f32; 2], bool)>,
    /// Navigation agents' remaining routes.
    pub(crate) routes: Vec<([f32; 2], [f32; 2])>,
    /// Interactors to their focused interactables.
    pub(crate) focus: Vec<([f32; 2], [f32; 2])>,
    /// Live FSM state above each agent.
    pub(crate) labels: Vec<([f32; 2], String)>,
}

impl BehaviorOverlay {
    fn paint(&self, ctx: &egui::Context) {
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("behavior_overlay"),
        ));
        for ([ax, ay], [bx, by], occupied) in &self.zones {
            let color = if *occupied {
                egui::Color32::from_rgb(255, 92, 140)
            } else {
                egui::Color32::from_rgb(120, 230, 210)
            };
            painter.line_segment(
                [egui::pos2(*ax, *ay), egui::pos2(*bx, *by)],
                egui::Stroke::new(if *occupied { 2.0_f32 } else { 1.0 }, color),
            );
        }
        for ([ax, ay], [bx, by]) in &self.routes {
            painter.line_segment(
                [egui::pos2(*ax, *ay), egui::pos2(*bx, *by)],
                egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(170, 240, 120)),
            );
        }
        for ([ax, ay], [bx, by]) in &self.focus {
            painter.line_segment(
                [egui::pos2(*ax, *ay), egui::pos2(*bx, *by)],
                egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(255, 205, 90)),
            );
        }
        for ([x, y], text) in &self.labels {
            let galley = painter.layout_no_wrap(
                text.clone(),
                egui::FontId::monospace(12.0),
                egui::Color32::WHITE,
            );
            let rect = egui::Rect::from_center_size(
                egui::pos2(*x, *y),
                galley.size() + egui::vec2(8.0, 4.0),
            );
            painter.rect_filled(rect, 3.0, egui::Color32::from_black_alpha(170));
            painter.galley(
                rect.min + egui::vec2(4.0, 2.0),
                galley,
                egui::Color32::WHITE,
            );
        }
    }
}

/// The input the Game tab's egui context gets this frame: the window's input with the tab's
/// game area as its screen, pointer events only while `pointer`, keyboard and text only while
/// `keyboard` (never Esc, which gives the keyboard back to the editor). `left` adds a
/// `PointerGone` when the pointer just left the game.
/// Raw mouse-look motion after the player's sensitivity and Y inversion (plan S2).
pub(crate) fn look_delta(
    settings: &axiom_core::settings::PlayerSettings,
    dx: f32,
    dy: f32,
) -> (f32, f32) {
    let flip = if settings.invert_y { -1.0 } else { 1.0 };
    (dx * settings.sensitivity, dy * settings.sensitivity * flip)
}

#[cfg(test)]
mod look_tests {
    #[test]
    fn sensitivity_scales_and_invert_flips_only_y() {
        let mut s = axiom_core::settings::PlayerSettings::default();
        assert_eq!(super::look_delta(&s, 4.0, -2.0), (4.0, -2.0));
        s.sensitivity = 2.5;
        s.invert_y = true;
        assert_eq!(super::look_delta(&s, 4.0, -2.0), (10.0, 5.0));
    }
}

pub(crate) fn game_raw_input(
    mut raw: egui::RawInput,
    rect: egui::Rect,
    pointer: bool,
    keyboard: bool,
    left: bool,
) -> egui::RawInput {
    use egui::Event;
    raw.screen_rect = Some(rect);
    raw.events.retain(|event| match event {
        Event::PointerMoved(_)
        | Event::MouseMoved(_)
        | Event::PointerButton { .. }
        | Event::PointerGone
        | Event::MouseWheel { .. }
        | Event::Zoom(_)
        | Event::Touch { .. } => pointer,
        Event::Key {
            key: egui::Key::Escape,
            ..
        } => false,
        Event::Key { .. }
        | Event::Text(_)
        | Event::Copy
        | Event::Cut
        | Event::Paste(_)
        | Event::Ime(_) => keyboard,
        Event::WindowFocused(_) => true,
        _ => false,
    });
    if !keyboard {
        raw.modifiers = egui::Modifiers::NONE;
    }
    if left && !pointer {
        raw.events.push(Event::PointerGone);
    }
    raw
}

/// Wall-clock phases of one main-loop frame; only frames over budget are kept.
struct FramePhases {
    started: Instant,
    last: Instant,
    phases: [(&'static str, f64); 9],
    count: usize,
}
impl FramePhases {
    fn start(now: Instant) -> Self {
        Self {
            started: now,
            last: now,
            phases: [("", 0.0); 9],
            count: 0,
        }
    }
    fn mark(&mut self, name: &'static str) {
        let now = Instant::now();
        if self.count < self.phases.len() {
            self.phases[self.count] = (name, (now - self.last).as_secs_f64() * 1000.0);
            self.count += 1;
        }
        self.last = now;
    }
    /// A part of the phase that ends at the next `mark` (reported beside it, not subtracted).
    fn note(&mut self, name: &'static str, ms: f64) {
        if self.count < self.phases.len() {
            self.phases[self.count] = (name, ms);
            self.count += 1;
        }
    }
    /// The phases recorded so far (name, ms).
    fn marked(&self) -> &[(&'static str, f64)] {
        &self.phases[..self.count]
    }
    /// The phase breakdown when the frame exceeded the 16 ms budget.
    fn finish(self) -> Option<serde_json::Value> {
        let total = ms(self.started);
        (total > 16.0).then(|| {
            let mut phases = serde_json::Map::new();
            for (name, value) in &self.phases[..self.count] {
                phases.insert((*name).into(), serde_json::json!(value));
            }
            serde_json::json!({"total_ms":total,"phases_ms":phases})
        })
    }
}

/// One editor write in the background writer's queue (see `crate::writer`).
/// The request a screenshot read-back belongs to (loopback: its crop region and scale taken
/// when the grab was asked for).
enum GrabOwner {
    Loopback {
        id: u64,
        region: Option<egui::Rect>,
        ppp: f32,
    },
    Editor {
        id: u64,
    },
}

struct PendingWrite {
    seq: u64,
    kind: WriteKind,
    /// Submitted while earlier writes were queued: built on their optimistic world, so it is
    /// sent with the revision the previous write produced and discarded if one fails.
    chained: bool,
    /// The editor revision the request was built against (`editor.rev` at submission).
    view_rev: i64,
    stage: Stage,
    /// The request as sent (CAS revision resolved) and its expected revision.
    sent: Option<(Request, i64)>,
    /// Recorded on the revision it commits.
    author: Author,
    /// Bridge `editor_view` replies waiting for this write: (reply, response so far).
    replies: Vec<(
        std::sync::mpsc::SyncSender<serde_json::Value>,
        serde_json::Value,
    )>,
}

enum WriteKind {
    Write {
        request: Request,
        select: Option<String>,
    },
    /// Undo / redo; the target revision is resolved from the undo stack when sent.
    Restore {
        rev: i64,
        redo: bool,
    },
    RestoreTo {
        rev: i64,
    },
    Resolve {
        id: i64,
        approve: bool,
        rebase: bool,
        keep: Option<Vec<String>>,
        expected_rev: Option<i64>,
    },
}

impl WriteKind {
    /// For problem messages: what was (not) saved.
    fn label(&self) -> String {
        match self {
            WriteKind::Write { request, .. } => crate::writer::describe(request),
            WriteKind::Restore { redo: true, .. } => "redo".into(),
            WriteKind::Restore { .. } => "undo".into(),
            WriteKind::RestoreTo { rev } => format!("restore of revision {rev}"),
            WriteKind::Resolve { id, approve, .. } => format!(
                "{} of proposal #{id}",
                if *approve { "approval" } else { "rejection" }
            ),
        }
    }
}

/// What the editor shows of a queued write.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    /// Optimistic world being computed off the main thread; no further writes meanwhile.
    Staging,
    /// Shown (or changes nothing in the world): later writes may queue behind it.
    Ready,
    /// Staging refused the edit; the draft stays as typed and the commit reports the error.
    Refused,
    /// The resulting world is only known after the commit (undo, restore, proposals).
    Barrier,
}

/// Editor writes on the background writer: FIFO on the main thread, one in flight.
struct Writes {
    writer: crate::writer::Writer,
    registry: Arc<axiom_core::Registry>,
    queue: std::collections::VecDeque<PendingWrite>,
    /// Revision the next request is sent against: the editor's revision when the queue was
    /// empty, then each queued commit's result.
    chain_rev: i64,
    staging: Option<(u64, crate::jobs::Job<Result<Arc<World>>>)>,
    in_flight: Option<InFlight>,
    next_seq: u64,
    committed: u64,
    failed: u64,
    discarded: u64,
    last_commit: Option<(i64, f64)>,
    recent_ms: std::collections::VecDeque<f64>,
    commit_timeout: std::time::Duration,
    commit_grace: std::time::Duration,
    /// A previous writer stalled and was replaced by this one (its edit is unconfirmed).
    stalled: Option<String>,
}

struct InFlight {
    seq: u64,
    sent: Instant,
    interrupted: Option<Instant>,
    what: String,
}

impl Writes {
    fn busy(&self) -> Option<String> {
        if self.queue.len() >= crate::writer::MAX_PENDING {
            return Some(format!(
                "{} edits are still saving; wait for them to finish",
                self.queue.len()
            ));
        }
        self.queue.iter().find_map(|w| match w.stage {
            Stage::Ready => None,
            Stage::Staging => {
                Some("Saving: the previous edit is still being prepared; try again".into())
            }
            Stage::Refused => {
                Some("Saving: the previous edit was refused; waiting for its result".into())
            }
            Stage::Barrier => {
                Some("Saving: waiting for an undo/restore to commit; try again".into())
            }
        })
    }

    fn observation(&self) -> serde_json::Value {
        serde_json::json!({
            "pending":self.queue.len(),
            "max_pending":crate::writer::MAX_PENDING,
            "in_flight":self.in_flight.as_ref().map(|f| serde_json::json!({"what":f.what,"elapsed_ms":f.sent.elapsed().as_millis() as u64,"interrupted":f.interrupted.is_some()})),
            "committed":self.committed,
            "failed":self.failed,
            "discarded":self.discarded,
            "last_commit_rev":self.last_commit.map(|c| c.0),
            "last_commit_ms":self.last_commit.map(|c| c.1),
            "recent_ms":self.recent_ms,
            "timeout_ms":self.commit_timeout.as_millis() as u64,
            "stalled":self.stalled,
            "scope":"background writer wall clock of each editor commit (main thread does not wait)",
        })
    }
}

/// A runtime for `rev` being built off the main thread.
struct Activation {
    rev: i64,
    job: crate::jobs::Job<Result<WorldRuntime>>,
    timings: ReloadTimings,
    /// `reload_assets {cancel}` cancelled this build (a retry): it is never adopted, but it
    /// still ends in `poll_activation`, which retires the runtime off this thread and starts
    /// a newer revision requested meanwhile.
    cancelled: bool,
}

/// Watchdog for one background runtime build.
const ACTIVATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Main-thread wall-clock phases of applying one new authoring revision (milliseconds).
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct ReloadTimings {
    pub rev: i64,
    /// `Store::current`: SQLite row read + JSON decode + IR decode.
    pub read_ms: f64,
    /// Copy of the world handed to the editor.
    pub editor_clone_ms: f64,
    /// `Editor::update` (diff summary, draft reset).
    pub editor_update_ms: f64,
    /// Runtime activation phases; absent when Play preview pins its revision.
    pub reconcile: Option<crate::world::ReconcileTimings>,
    pub activation_failed: bool,
    /// The runtime was built on a worker thread (`build_ms` there, not on this thread).
    pub background: bool,
    /// Worker wall clock of the background build.
    pub build_ms: f64,
    /// Main thread when the revision was noticed: read, editor update, job start.
    pub request_ms: f64,
    /// Main thread when the built runtime was adopted: transfer, GPU prepare, swap.
    pub adopt_ms: f64,
    /// Main-thread total (`request_ms + adopt_ms` for background activations).
    pub total_ms: f64,
}

pub fn run(options: RunOptions, registry: RuntimeRegistry, initial: World) -> Result<()> {
    let mut store = Store::open_with(&options.db, registry.authoring.clone(), initial.clone())?;
    if options.replace_world {
        store.install_world(&initial)?;
    }
    run_with_store(options, registry, store)
}

/// [`run`] for a database whose first world is only built when it has no revision yet: the
/// store calls `initial` inside its open transaction (a seed pack is read only for a new
/// database, also an empty file or `:memory:`; an existing one never calls it). Not with
/// `replace_world`, which needs the world up front.
pub fn run_lazy(
    options: RunOptions,
    registry: RuntimeRegistry,
    initial: impl FnOnce() -> Result<World>,
) -> Result<()> {
    anyhow::ensure!(
        !options.replace_world,
        "replace_world needs the world up front (run)"
    );
    let store = Store::open_lazy(&options.db, registry.authoring.clone(), initial)?;
    run_with_store(options, registry, store)
}

fn run_with_store(options: RunOptions, registry: RuntimeRegistry, store: Store) -> Result<()> {
    if !options.is_headless() {
        return boot::run(options, registry, store);
    }
    let mut app = App::new(options, registry, store)?;
    app.enable_host()?;
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let ran = event_loop.run_app(&mut app);
    app.finish(ran)
}

/// One measured edit → live sample (milliseconds, main-thread wall clock).
#[derive(Clone, Debug, serde::Serialize)]
pub struct EditLiveSample {
    /// From submitting the editor write until the active runtime runs the new revision.
    pub edit_to_live_ms: f64,
    /// `Store::execute(apply)`: validation, diff, SQLite commit (on the writer thread when
    /// `writer`, otherwise on the main thread).
    pub commit_ms: f64,
    pub reload: ReloadTimings,
    /// Editor-side main-thread time attributable to this commit: submitting it, showing its
    /// optimistic world, handling its result (with the writer); the whole synchronous
    /// `editor_action` otherwise.
    pub editor_main_ms: f64,
    /// Longest single main-thread piece of the above (one frame's share).
    pub editor_piece_max_ms: f64,
    /// Submission until the optimistic world was shown (writer only).
    pub staged_ms: f64,
}

/// Headless edit → live measurement through the editor's real write path
/// (`editor::Action::Write` → background writer or `Store::execute` → `App::reload_after`).
/// No window or GPU, so `reload.reconcile.prepare_ms` excludes pipeline creation; the GPU
/// path reports the same phases live in `observe` → `metrics.reload`.
pub fn measure_edit_live(
    world: World,
    registry: RuntimeRegistry,
    db: PathBuf,
    editor: bool,
    background: bool,
    writer: bool,
    batches: Vec<Vec<axiom_core::Edit>>,
) -> Result<Vec<EditLiveSample>> {
    for path in [
        db.clone(),
        db.with_extension("sqlite-wal"),
        db.with_extension("sqlite-shm"),
    ] {
        let _ = std::fs::remove_file(path);
    }
    let store = Store::open_with(&db, registry.authoring.clone(), world)?;
    let mut app = App::new(
        RunOptions {
            mode: if editor {
                RunMode::Editor {
                    selected: None,
                    pack: None,
                }
            } else {
                RunMode::Play { player: None }
            },
            load_slot: None,
            replace_world: false,
            db,
            port: 0,
            smoke_frames: None,
            screenshot: None,
            start_play: false,
            ..Default::default()
        },
        registry,
        store,
    )?;
    let mut samples = Vec::with_capacity(batches.len());
    app.background_activation = background;
    let writer = editor && writer;
    if writer {
        app.enable_writer(None)?;
    }
    for edits in batches {
        let started = Instant::now();
        let expected = app.store.revision()?;
        let request = Request::Apply {
            expected_rev: Some(expected),
            edits,
        };
        if writer {
            app.editor_action(editor::Action::Write {
                request,
                select: None,
            })?;
            let submit_ms = ms(started);
            let (mut main_ms, mut piece_max, mut staged_ms) = (submit_ms, submit_ms, 0.0);
            // Frame loop stand-in: poll until the commit result was handled.
            while app.writes_pending() > 0 {
                let phase = Instant::now();
                let was_staging = app.writes.as_ref().is_some_and(|w| w.staging.is_some());
                if app.poll_writes(std::time::Duration::ZERO)? {
                    let piece = ms(phase);
                    main_ms += piece;
                    piece_max = piece_max.max(piece);
                    if was_staging && app.writes.as_ref().is_some_and(|w| w.staging.is_none()) {
                        staged_ms = ms(started);
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_micros(100));
                }
            }
            let writes = app.writes.as_ref().unwrap();
            anyhow::ensure!(
                writes.failed == 0,
                "editor write failed: {}",
                app.editor.as_ref().unwrap().status
            );
            let commit_ms = writes.last_commit.map_or(0.0, |c| c.1);
            app.finish_activation()?;
            let edit_to_live_ms = ms(started);
            let reload = app.last_reload.context("edit did not reload the runtime")?;
            anyhow::ensure!(
                app.runtime.rev == expected + 1 && app.runtime.activation_error.is_none(),
                "runtime did not go live at revision {}",
                expected + 1
            );
            samples.push(EditLiveSample {
                edit_to_live_ms,
                commit_ms,
                reload,
                editor_main_ms: main_ms,
                editor_piece_max_ms: piece_max,
                staged_ms,
            });
            continue;
        }
        let commit = if editor {
            app.editor_action(editor::Action::Write {
                request,
                select: None,
            })?;
            None
        } else {
            let phase = Instant::now();
            app.store.execute(request)?;
            let commit = ms(phase);
            app.reload()?;
            Some(commit)
        };
        let submitted_ms = ms(started);
        // A background build completes on a later frame; wait for it like a frame loop would.
        app.finish_activation()?;
        let edit_to_live_ms = ms(started);
        let reload = app.last_reload.context("edit did not reload the runtime")?;
        anyhow::ensure!(
            app.runtime.rev == expected + 1 && app.runtime.activation_error.is_none(),
            "runtime did not go live at revision {}",
            expected + 1
        );
        samples.push(EditLiveSample {
            edit_to_live_ms,
            commit_ms: commit.unwrap_or(
                submitted_ms
                    - if reload.background {
                        reload.request_ms
                    } else {
                        reload.total_ms
                    },
            ),
            reload,
            editor_main_ms: submitted_ms,
            editor_piece_max_ms: submitted_ms,
            staged_ms: 0.0,
        });
    }
    app.close_writes(crate::writer::SHUTDOWN_FLUSH)?;
    Ok(samples)
}

type HudActions = std::collections::VecDeque<(u64, u64, String, Action)>;

/// The value each slider of `hud` gets from the actions still to run, for
/// [`crate::content_hud::ContentHud::key`].
fn waiting_slides<'a>(
    actions: &'a HudActions,
    hud: &crate::content_hud::ContentHud,
) -> impl Fn(&str) -> Option<f64> + 'a {
    use axiom_core::gameplay::RuntimeCommand::Slide;
    let shown = (hud.world, hud.generation);
    move |slider| {
        let mut newest = actions.iter().rev();
        newest.find_map(|(world, content, _, action)| match action {
            Action::Gameplay(Slide { widget, value })
                if widget == slider && (*world, *content) == shown =>
            {
                Some(*value)
            }
            _ => None,
        })
    }
}

impl App {
    fn new(options: RunOptions, registry: RuntimeRegistry, mut store: Store) -> Result<Self> {
        // Commits on this connection (and the editor writer's) come from the person at the
        // editor unless a bridge request is being handled (`requester`).
        store.set_author(Some(Author::Human));
        let (rev, world) = store.current()?;
        let editor = Self::make_editor(&options, &registry, &world, rev);
        let runtime = WorldRuntime::new(world, rev, registry.clone())?;
        let runtime = Self::prepare_startup(&options, runtime)?;
        Self::from_runtime(options, registry, store, editor, runtime)
    }

    fn make_editor(
        options: &RunOptions,
        registry: &RuntimeRegistry,
        world: &World,
        rev: i64,
    ) -> Option<Editor> {
        match &options.mode {
            RunMode::Play { .. } => None,
            RunMode::Editor { selected, pack } => {
                let mut editor = Editor::new(world.clone(), rev, selected.clone());
                editor.set_component_hints(&registry.authoring);
                // Offer the repository's scenario files (bounded) in the Scenarios tab.
                let mut files: Vec<String> = std::fs::read_dir("examples")
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.to_string_lossy().ends_with(".scenario.json"))
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .collect();
                files.sort();
                files.truncate(64);
                editor.set_scenarios(files);
                // Per-user editor preferences live beside the database, outside revisions; a
                // database in memory has no place for them.
                if options.db.file_name().is_some() {
                    editor.set_prefs_path(options.db.with_extension("editor-prefs.json"));
                }
                editor.bridge = (options.port > 0).then_some(options.port);
                editor.set_build_pack(pack.clone());
                editor.set_build_plugins(registry.plugins.clone());
                Some(editor)
            }
        }
    }

    fn prepare_startup(options: &RunOptions, mut runtime: WorldRuntime) -> Result<PreparedRuntime> {
        if let Some(overlay) = &options.debug_overlay {
            runtime.set_debug_overlay(overlay.clone());
        }
        let script_state = options.camera_script.as_ref().map(|_| ScriptState {
            shot_index: 0,
            shot_frames: 0,
            settling: Default::default(),
            configured: false,
            hidden_by_shot: vec![],
            results: vec![],
        });
        let world_watch = if options.watch {
            options.pack_dir.clone().map(WorldWatch::new)
        } else {
            None
        };
        let mut asset_reload = crate::asset_reload::Reload::default();
        if options.watch {
            asset_reload.watch = true;
        }
        if let Some(slot) = &options.load_slot {
            anyhow::ensure!(
                matches!(options.mode, RunMode::Play { .. }),
                "editor starts from the committed scene"
            );
            runtime.load_slot(
                &options
                    .db
                    .parent()
                    .unwrap_or(std::path::Path::new("data"))
                    .join("saves"),
                slot,
            )?;
        }
        Ok(PreparedRuntime {
            runtime,
            script_state,
            world_watch,
            asset_reload,
        })
    }

    fn from_runtime(
        options: RunOptions,
        registry: RuntimeRegistry,
        store: Store,
        editor: Option<Editor>,
        prepared: PreparedRuntime,
    ) -> Result<Self> {
        let PreparedRuntime {
            runtime,
            script_state,
            world_watch,
            asset_reload,
        } = prepared;
        let rev = runtime.rev;
        let mut first_observation = runtime.observation();
        if let Some(editor) = &editor {
            first_observation
                .metrics
                .insert("editor".into(), editor.observation());
        }
        let observation = Arc::new(RwLock::new(first_observation));
        let (sender, commands) = std::sync::mpsc::sync_channel(32);
        let bridge = if options.port > 0 {
            Some(Bridge::start_with_runtime(
                options.db.clone(),
                options.port,
                observation.clone(),
                registry.authoring.clone(),
                Some(sender),
                Some(store.latest_cache()),
            )?)
        } else {
            None
        };
        let ctx = egui::Context::default();
        ui::configure(&ctx);
        let game_style = ctx.style();
        let ui = UiState {
            playing: editor.is_none() && options.start_play,
            player: matches!(options.mode, RunMode::Play { player: Some(_) }),
            no_chrome: options.hide_chrome,
            port: options.port,
            command: r#"{"op":"query"}"#.into(),
            // A shipped game does not greet the player with a revision number.
            output: if matches!(options.mode, RunMode::Play { player: Some(_) }) {
                vec![]
            } else {
                vec![format!("OK  world compiled  rev={rev}")]
            },
            ..Default::default()
        };
        Ok(Self {
            cursor: [0.5; 2],
            receipts: Default::default(),
            history: Default::default(),
            commands,
            options,
            store,
            runtime,
            editor,
            edit_runtime: None,
            ui,
            window: None,
            renderer: None,
            ctx,
            egui_state: None,
            keys: HashSet::new(),
            tapped: HashSet::new(),
            modifiers: Default::default(),
            mouse_down: false,
            mouse_tapped: false,
            pointer_px: None,
            ui_host: None,
            content_hud: None,
            play_bars: None,
            bar_commands: Vec::new(),
            hud_place: None,
            hud_click: false,
            bars: None,
            bars_cursor: ([-1.0; 2], false),
            screen: egui::Rect::NOTHING,
            hud_actions: Default::default(),
            hud_release: false,
            plugin_huds: None,
            plugin_actions: Default::default(),
            ui_host_cursor: [0.0; 2],
            orbit_drag: false,
            wheel: 0.0,
            focused: true,
            captured: false,
            last: Instant::now(),
            accumulator: 0.0,
            poll_elapsed: 0.0,
            frames: 0,
            shots: Default::default(),
            grab_owner: None,
            observation,
            _bridge: bridge,
            error: None,
            fps_smooth: 60.0,
            quit: false,
            last_reload: None,
            slow_reloads: 0,
            reloads: 0,
            scenario_timeout: SCENARIO_TIMEOUT,
            background_activation: false,
            activation: None,
            changes_job: None,
            console: None,
            console_undo: None,
            console_undo_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            asset_reload,
            retry_rev: None,
            reload_waiting: false,
            writer_required: false,
            #[cfg(test)]
            reload_stall: std::time::Duration::ZERO,
            slow_frames: 0,
            last_slow_frame: None,
            writes: None,
            deferred_command: None,
            requester: Author::Human,
            closing: false,
            audio: crate::audio::Output::new(),
            gamepads: crate::gamepad::Gamepads::new(false),
            pad_menu: [false; 7],
            settings_world: String::new(),
            settings_applied: u64::MAX,
            display_applied: u64::MAX,
            frame_due: Instant::now(),
            windowed_size: None,
            settings_written: 0,
            settings_files: Default::default(),
            game_ctx: None,
            game_input: false,
            game_pointer: false,
            game_style,
            gpu_alloc_elapsed: f32::INFINITY,
            play_gpu: crate::gpu_timing::requested_by_env().then_some((
                [0.0; crate::gpu_timing::SECTIONS],
                0.0,
                0,
            )),
            gpu_clock: None,
            script_state,
            world_watch,
        })
    }

    /// The whole window in egui points.
    fn screen(&self) -> egui::Rect {
        if self.screen.is_positive() {
            self.screen
        } else {
            self.ctx.screen_rect()
        }
    }

    /// Brings the editor's bars up to date for a window of `window` egui points, and gives what
    /// they leave of it (all of it without them).
    fn prepare_bars(&mut self, window: egui::Rect) -> egui::Rect {
        let chrome = self.chrome();
        let points = self.ctx.pixels_per_point();
        if let Some(editor) = &mut self.editor {
            editor.menu_open = false;
        }
        let (Some(bars), Some(editor)) = (&mut self.bars, &mut self.editor) else {
            return window;
        };
        if !chrome {
            bars.hide();
            return window;
        }
        let ready = if (bars.scale() - points).abs() > 1e-3 {
            // Icons are picked for a scale: another one (egui's zoom included) starts anew.
            editor::bars::Bars::new(bars.fonts(), points).map(|new| *bars = new)
        } else {
            Ok(())
        };
        let size = [window.width(), window.height()].map(|v| (v * points).round() as u32);
        let ready = ready.and_then(|()| bars.prepare(editor, size));
        if let Some(menu) = editor.panel_menu.take() {
            bars.open_panel_menu(menu, editor);
        }
        bars.check_panel_menu(|panel| editor.panels.shows(panel, &self.ctx));
        editor.set_menu_open(bars.has_panel_menu());
        match ready {
            Ok(()) => {
                let [x, y, w, h] = bars.middle();
                let middle = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
                // A window too low for the bars leaves the panels a strip, never nothing.
                middle.expand2(egui::vec2(0.0, (8.0 - h).max(0.0)))
            }
            Err(error) => {
                self.drop_bars(&error);
                window
            }
        }
    }

    /// The bars cannot be drawn: the panels take the whole window, and commands are still in the
    /// palette and on their keys.
    fn drop_bars(&mut self, error: &anyhow::Error) {
        eprintln!("Axiom UI editor bars disabled: {error:#}");
        self.bars = None;
        if let Some(editor) = &mut self.editor {
            editor.problem(error);
        }
    }

    /// Gives an event to the editor's bars, which are over everything else.
    fn bars_event(&mut self, event: &WindowEvent) -> editor::bars::Route {
        use axiom_ui::PointerButton;
        use editor::bars::Route;
        if let WindowEvent::CursorMoved { position, .. } = event {
            self.bars_cursor.0 = [position.x as f32, position.y as f32];
        }
        let (Some(bars), Some(editor)) = (&mut self.bars, &mut self.editor) else {
            return Route::Pass;
        };
        // A captured pointer has no place on screen.
        if self.captured {
            return Route::Pass;
        }
        let [x, y] = self.bars_cursor.0;
        // Nobody else has the keyboard, and the key is no shortcut of the window system.
        let free = !self.game_input
            && !self.modifiers.control_key()
            && !self.modifiers.alt_key()
            && !editor.keys_captured(&self.ctx)
            && self.ctx.memory(|m| m.focused()).is_none();
        let result = match event {
            WindowEvent::CursorMoved { .. } => bars.moved(x, y),
            WindowEvent::CursorLeft { .. } => bars.leave().map(|()| Route::Pass),
            WindowEvent::Focused(false) => {
                bars.cancel();
                Ok(Route::Pass)
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => PointerButton::Left,
                    MouseButton::Right => PointerButton::Right,
                    MouseButton::Middle => PointerButton::Middle,
                    _ => return Route::Pass,
                };
                let down = *state == ElementState::Pressed;
                let mut runs = std::mem::take(&mut editor.bar_runs);
                let route = bars.button(button, down, [x, y], editor, &mut runs);
                editor.queue_runs_of(runs, bars.gave_from_panel());
                route
            }
            WindowEvent::MouseWheel { delta, .. } => {
                use winit::event::MouseScrollDelta as Delta;
                let points = match *delta {
                    Delta::LineDelta(x, y) => [x, y].map(|v| v * crate::content_hud::WHEEL),
                    Delta::PixelDelta(p) => [p.x, p.y].map(|v| v as f32 / bars.scale()),
                };
                bars.wheel(x, y, points)
            }
            // Esc closes an open menu and does nothing else.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.physical_key == PhysicalKey::Code(KeyCode::Escape)
                    && bars.close() =>
            {
                Ok(Route::Take)
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Pressed && free => {
                let key = match event.physical_key {
                    PhysicalKey::Code(KeyCode::Tab) => "Tab",
                    PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) => "Enter",
                    PhysicalKey::Code(KeyCode::Space) => "Space",
                    PhysicalKey::Code(KeyCode::Escape) => "Escape",
                    PhysicalKey::Code(KeyCode::ArrowUp) => "ArrowUp",
                    PhysicalKey::Code(KeyCode::ArrowDown) => "ArrowDown",
                    PhysicalKey::Code(KeyCode::ArrowLeft) => "ArrowLeft",
                    PhysicalKey::Code(KeyCode::ArrowRight) => "ArrowRight",
                    PhysicalKey::Code(KeyCode::Home) => "Home",
                    PhysicalKey::Code(KeyCode::End) => "End",
                    _ => return Route::Pass,
                };
                let mut runs = std::mem::take(&mut editor.bar_runs);
                let took = bars.key(key, self.modifiers.shift_key(), editor, &mut runs);
                editor.queue_runs_of(runs, bars.gave_from_panel());
                took.map(|took| if took { Route::Take } else { Route::Pass })
            }
            _ => Ok(Route::Pass),
        };
        result.unwrap_or_else(|error| {
            self.drop_bars(&error);
            Route::Pass
        })
    }

    /// Gives a pointer event to the Axiom UI host first. `true`: the host took it, and neither
    /// egui nor the game may see it (`ui_host::UiHost::pointer` has the rule).
    fn ui_host_pointer(&mut self, event: &WindowEvent) -> bool {
        use crate::ui_host::Pointer;
        if let WindowEvent::MouseInput {
            state,
            button: MouseButton::Left,
            ..
        } = event
        {
            if std::mem::take(&mut self.hud_release) && *state == ElementState::Released {
                return true;
            }
        }
        if let WindowEvent::MouseInput { state, button, .. } = event {
            if self.plugin_hud_button(*button, *state) {
                return true;
            }
        }
        if self.ui_host.is_none()
            && self.content_hud.is_none()
            && self.plugin_huds.is_none()
            && self.play_bars.is_none()
        {
            return false;
        }
        let kind = match event {
            // A captured pointer has no place on screen: no hover.
            WindowEvent::CursorMoved { .. } if self.captured => return false,
            WindowEvent::CursorMoved { position, .. } => {
                self.ui_host_cursor = [position.x as f32, position.y as f32];
                Pointer::Move
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                // A captured pointer (mouse look) has no place on screen: its presses are the
                // game's, with their releases, and a click on the overlay that was under way
                // when the game captured the pointer runs nothing (its release is still taken).
                if self.captured {
                    let pressed = *state == ElementState::Pressed;
                    if let Some(host) = &mut self.ui_host {
                        let result = if pressed {
                            host.yield_press()
                        } else {
                            host.cancel()
                        };
                        if let Err(error) = result {
                            self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
                        }
                    }
                    if let Some(hud) = &mut self.content_hud {
                        if pressed {
                            hud.yield_press();
                        } else {
                            hud.cancel();
                        }
                    }
                    let bars = self.play_bars.as_mut().map(|bars| &mut bars.huds);
                    for huds in self.plugin_huds.as_mut().into_iter().chain(bars) {
                        if pressed {
                            huds.yield_press();
                        } else {
                            huds.cancel();
                        }
                    }
                    if pressed {
                        return false;
                    }
                }
                // The bars are drawn over egui's windows: what is seen there is what is pressed.
                let kind = match state {
                    ElementState::Pressed => Pointer::Down,
                    ElementState::Released => Pointer::Up,
                };
                if self.play_bars_pointer(kind) {
                    return true;
                }
                // egui windows (the developer console) can be dragged over the Axiom UI
                // surfaces: a press on one is egui's, with its release.
                if *state == ElementState::Pressed && self.egui_under_pointer() {
                    self.yield_press_to_others();
                    return false;
                }
                if *state == ElementState::Pressed {
                    Pointer::Down
                } else {
                    // One that came up since the press: the click ends without running.
                    if self.egui_under_pointer() {
                        self.hud_click = false;
                        if let Some(hud) = &mut self.content_hud {
                            hud.cover_click();
                        }
                        if let Some(huds) = &mut self.plugin_huds {
                            huds.cover_click();
                        }
                    }
                    Pointer::Up
                }
            }
            _ => return false,
        };
        if kind == Pointer::Move {
            self.play_bars_pointer(kind);
        }
        let [x, y] = self.ui_host_cursor;
        // The readout is drawn over the content HUD, so it is asked first; a press it takes is
        // not the HUD's, and the release of that press neither.
        let mut taken = false;
        if let Some(host) = &mut self.ui_host {
            taken = host.pointer(kind, x, y).unwrap_or_else(|error| {
                self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
                false
            });
        }
        // A press beside the Game tab's game area is the editor's; a drag or a release there
        // still belongs to the HUD that took the press.
        let beside = !self.hud_place.is_some_and(|p| p.holds([x, y]));
        let [x, y] = self.hud_place.map_or([-1.0; 2], |p| p.at([x, y]));
        let elsewhere = (taken || beside) && kind == Pointer::Down;
        if let Some(hud) = &mut self.content_hud {
            if elsewhere {
                hud.yield_press();
            } else if !taken {
                let (hud_taken, action) = hud.pointer(kind, x, y);
                taken = hud_taken;
                self.queue_hud_action(action);
            }
        }
        // The plugins' HUDs are under the content HUD.
        if let Some(huds) = &mut self.plugin_huds {
            let owned = huds.owns_release();
            let covered = |hud: &crate::content_hud::ContentHud| hud.claims(x, y);
            if kind == Pointer::Up && self.content_hud.as_ref().is_some_and(covered) {
                huds.cancel();
            }
            if elsewhere {
                huds.yield_press();
            } else if !taken {
                match huds.pointer(kind, x, y) {
                    Ok((hud_taken, command)) => {
                        taken = hud_taken;
                        self.queue_plugin_action(command);
                    }
                    Err(error) => {
                        // Whose it is does not change: egui gets no half of a click.
                        taken = match kind {
                            Pointer::Down => huds.owns_release(),
                            Pointer::Up => owned,
                            Pointer::Move => false,
                        };
                        self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
                    }
                }
            }
        }
        // A click on the HUD is one on the game area too: it gives the game the keyboard.
        match kind {
            Pointer::Down => self.hud_click = taken,
            Pointer::Up if std::mem::take(&mut self.hud_click) && taken && !beside => {
                self.set_game_input(true);
            }
            _ => {}
        }
        taken
    }

    /// One event of the left button for the host's bars. `true`: they took it, and nothing else
    /// may see it.
    fn play_bars_pointer(&mut self, kind: crate::ui_host::Pointer) -> bool {
        use crate::ui_host::Pointer;
        let on = self.ui_host_cursor;
        let beside = !self.hud_place.is_some_and(|p| p.holds(on)) || self.under_editor();
        // Beside the Game tab's game area, or under a window of the editor, they are not hit, but
        // a release is still theirs.
        let at = self.hud_place.filter(|_| !beside).map(|p| p.at(on));
        let [x, y] = at.unwrap_or([-1.0; 2]);
        let playing = self.ui.playing;
        let Some(bars) = &mut self.play_bars else {
            return false;
        };
        let owned = bars.huds.owns_release();
        let taken = match bars.pointer(kind, x, y, playing) {
            Ok((taken, command)) => {
                self.bar_commands.extend(command);
                taken
            }
            Err(error) => {
                self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
                kind == Pointer::Up && owned
            }
        };
        if taken && kind == Pointer::Down {
            self.yield_press_to_huds();
            self.hud_click = true;
        }
        // As with the HUDs: a click on the bars is one on the game area.
        if taken && kind == Pointer::Up && std::mem::take(&mut self.hud_click) && !beside {
            self.set_game_input(true);
        }
        taken
    }

    /// A window or menu of the editor is over the Game tab at the pointer.
    fn under_editor(&self) -> bool {
        let [x, y] = self.ui_host_cursor;
        let at = egui::pos2(x, y) / self.ctx.pixels_per_point();
        let layer = self.ctx.layer_id_at(at).filter(|_| self.play_in_tab());
        layer.is_some_and(|layer| layer.order != egui::Order::Background)
    }

    /// The host's bars are under the pointer.
    fn over_play_bars(&self) -> bool {
        let on = self.ui_host_cursor;
        let place = self.hud_place.filter(|p| p.holds(on));
        let Some(place) = place.filter(|_| !self.under_editor()) else {
            return false;
        };
        let [x, y] = place.at(on);
        !self.captured && (self.play_bars.as_ref()).is_some_and(|bars| bars.claims(x, y))
    }

    /// Lays the host's bars out over the game, for the HUDs below them.
    fn prepare_play_bars(&mut self, width: u32, height: u32, scale: f32) -> Result<()> {
        self.hud_place = self.hud_place_in([width, height], scale);
        // In the Game tab one of the editor's own cameras can be shown instead of the game's.
        let place = self.hud_place.filter(|_| self.play_bars.is_some());
        let overlaid = |p: &HudPlace| {
            let own = |e: &editor::Editor| p.area.is_some() && e.game.camera.is_some();
            (self.editor.as_ref()).is_some_and(|e| e.overlay && !own(e))
        };
        let overlay = match place.filter(overlaid) {
            Some(p) => {
                let [w, h] = p.size.map(|v| v as f32 / p.scale);
                self.behavior_overlay([0.0, 0.0, w, h])
            }
            None => BehaviorOverlay::default(),
        };
        let Some(bars) = &mut self.play_bars else {
            return Ok(());
        };
        let Some(HudPlace { area, size, scale }) = self.hud_place else {
            bars.huds.hide();
            self.bar_commands.clear();
            return Ok(());
        };
        let tab = area.is_some();
        bars.huds.area = area;
        let gameplay = self.runtime.state().gameplay.as_ref();
        let facts = crate::play_bars::Facts {
            ui: Some(&self.ui),
            menu: self.ui.plugin_hud && self.runtime.huds().any(|(_, hud)| hud.menu()),
            covered: self.ui.content_hud && gameplay.is_some_and(crate::bound_ui::modal_open),
            readout: self.ui_host.is_some(),
            editor: self.editor.as_ref().filter(|_| !tab).map(|e| e.overlay),
            next_key: self.runtime.next_context_key(),
            overlay,
        };
        self.ui.hud_top = bars.prepare(&self.runtime, facts, size, scale)?;
        Ok(())
    }

    /// What clicks on the bars asked since the last frame: the game's go to `actions`, the
    /// editor's are returned.
    fn take_bar_commands(&mut self, actions: &mut Vec<Action>) -> EditorAsks {
        use crate::play_bars::BarCommand;
        let mut asked = EditorAsks::default();
        for command in std::mem::take(&mut self.bar_commands) {
            match command {
                BarCommand::Act(action) => actions.push(action),
                BarCommand::Console => {
                    self.ui.console = !self.ui.console;
                    self.capture();
                }
                BarCommand::Stop => asked.stop = true,
                BarCommand::Toggle => asked.toggle = !asked.toggle,
                BarCommand::Step => asked.step = true,
                BarCommand::Overlay => {
                    if let Some(editor) = &mut self.editor {
                        editor.overlay = !editor.overlay;
                    }
                }
            }
        }
        asked
    }

    /// The bars cannot be drawn: egui draws them from now on.
    fn drop_play_bars(&mut self, error: &anyhow::Error) {
        eprintln!("Axiom UI bars disabled, egui draws them: {error:#}");
        let bars = self.play_bars.take();
        self.hud_release |= bars.is_some_and(|bars| bars.huds.owns_release());
        self.bar_commands.clear();
        self.console = None;
        self.ui.bars = false;
    }

    /// Where the game's interface goes in a window of `size` physical pixels at `scale`: all of
    /// it, or the editor's Game tab, with Play Maximized's layout shrunk into the game area.
    fn hud_place_in(&self, size: [u32; 2], scale: f32) -> Option<HudPlace> {
        if self.editing() {
            return None;
        }
        if !self.play_in_tab() {
            return Some(HudPlace {
                area: None,
                size,
                scale,
            });
        }
        let game = &self.editor.as_ref()?.game;
        if !game.visible || !game.rect.is_positive() {
            return None;
        }
        let points = self.ctx.pixels_per_point();
        let px = |v: f32| (v * points).round().max(0.0) as u32;
        let [x, y] = [px(game.rect.min.x), px(game.rect.min.y)];
        let size = [px(game.rect.max.x) - x, px(game.rect.max.y) - y].map(|v| v.max(1));
        let shrink = editor::game::hud_scale(game.rect.size(), self.screen().size());
        Some(HudPlace {
            area: Some([x, y, size[0], size[1]]),
            size,
            scale: points * shrink,
        })
    }

    /// Whether keys go to the game's interface: in the Game tab only while the game has them.
    fn hud_keys(&self) -> bool {
        self.hud_place.is_some() && (self.game_input || !self.play_in_tab())
    }

    /// Whether Tab goes through the HUDs' controls: in a Play window it is the console's.
    fn hud_tab(&self) -> bool {
        self.ui.player || self.play_in_tab()
    }

    fn hud_view(&self) -> crate::plugin_hud::HudView {
        crate::plugin_hud::HudView {
            playing: self.ui.playing,
            player: self.ui.player || self.ui.no_chrome,
            console: self.ui.console,
        }
    }

    /// The right or middle button on an area of a plugin's HUD. `true`: it took it.
    fn plugin_hud_button(&mut self, button: MouseButton, state: ElementState) -> bool {
        use crate::plugin_hud::AreaButton;
        let button = match button {
            MouseButton::Right => AreaButton::Secondary,
            MouseButton::Middle => AreaButton::Middle,
            _ => return false,
        };
        let down = state == ElementState::Pressed;
        let on = self.ui_host_cursor;
        let [x, y] = self.hud_place.map_or([-1.0; 2], |p| p.at(on));
        let covered = |hud: &crate::content_hud::ContentHud| hud.claims(x, y);
        let covered = self.captured
            || !self.hud_place.is_some_and(|p| p.holds(on))
            || self.content_hud.as_ref().is_some_and(covered)
            || self.over_play_bars()
            || self.egui_under_pointer();
        let Some(huds) = &mut self.plugin_huds else {
            return false;
        };
        if covered {
            if down {
                huds.disown(button);
                return false;
            }
            huds.cover_area(button);
        }
        huds.button(button, down, x, y)
    }

    /// Brings the plugins' HUDs up to date with the game for a window of `width` × `height`
    /// physical pixels at `scale`.
    fn prepare_plugin_huds(&mut self, width: u32, height: u32, scale: f32) -> Result<()> {
        let view = self.hud_view();
        self.hud_place = self.hud_place_in([width, height], scale);
        self.hud_click &= self.hud_place.is_some();
        let Some(huds) = &mut self.plugin_huds else {
            return Ok(());
        };
        let Some(HudPlace { area, size, scale }) = self.hud_place else {
            huds.hide();
            return Ok(());
        };
        huds.area = area;
        huds.prepare(&self.runtime, view, size[0], size[1], scale)
    }

    fn queue_plugin_action(&mut self, command: Option<(String, crate::plugin_hud::HudCommand)>) {
        if let (Some(huds), Some((system, command))) = (&self.plugin_huds, command) {
            let made = ((huds.world, huds.rev), huds.control(), system, command);
            self.plugin_actions.push_back(made);
        }
    }

    /// A modal page covers the plugins' HUDs: a click or key on them does nothing any more (a
    /// press they took keeps its release).
    fn cover_plugin_huds(&mut self) {
        if self.content_hud.as_ref().is_some_and(|hud| hud.modal()) {
            if let Some(huds) = &mut self.plugin_huds {
                huds.forget();
            }
            self.plugin_actions.clear();
        }
    }

    /// The next thing a click or key on a plugin's HUD does. One made on another world, or on a
    /// HUD that is gone, hidden, replaced (a reload) or covered now, does nothing. One per
    /// frame, like [`Self::take_hud_action`].
    fn take_plugin_action(&mut self, size: [u32; 2], scale: f32) -> Option<Action> {
        if self.plugin_actions.is_empty() {
            return None;
        }
        let ready = self
            .prepare_content_hud(size[0], size[1], scale)
            .and_then(|()| self.prepare_plugin_huds(size[0], size[1], scale));
        if let Err(error) = ready {
            self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
            self.plugin_actions.clear();
            return None;
        }
        let now = (self.runtime.world_instance_id(), self.runtime.rev);
        while let Some((world, control, system, command)) = self.plugin_actions.pop_front() {
            let huds = self.plugin_huds.as_ref();
            // Another world's system, or one a reload may have started anew, is not even asked
            // what the command does.
            if world != now || !huds.is_some_and(|huds| huds.allows(&system, &control)) {
                continue;
            }
            let hud = self.runtime.huds().find(|(id, _)| *id == system);
            let action = hud.and_then(|(_, hud)| hud.action(self.runtime.state(), &command));
            if action.is_some() {
                return action;
            }
        }
        None
    }

    /// Lays the plugins' HUDs out as this frame will show them. `false`: they do nothing in it.
    fn lay_out_plugin_huds(&mut self, size: [u32; 2], scale: f32) -> bool {
        let place = self.hud_place_in(size, scale);
        let view = self.hud_view();
        let (Some(huds), Some(HudPlace { area, size, scale })) = (&mut self.plugin_huds, place)
        else {
            return false;
        };
        huds.area = area;
        // An error comes up again when the frame is drawn, which then goes on without them.
        huds.lay_out(&self.runtime, view, size, scale).is_ok()
    }

    /// What the pointer did on the areas of the plugins' HUDs since the last frame. A modal page
    /// that the content HUD's action just opened covers them.
    fn plugin_area_frame(&mut self, size: [u32; 2], scale: f32) -> Vec<Action> {
        if !(self.plugin_huds.as_ref()).is_some_and(|huds| huds.has_area_events())
            || self.prepare_content_hud(size[0], size[1], scale).is_err()
            || !self.lay_out_plugin_huds(size, scale)
        {
            return Vec::new();
        }
        let huds = self.plugin_huds.as_mut();
        huds.map_or(Vec::new(), |huds| huds.area_actions(&self.runtime))
    }

    /// What the plugins' HUDs do by themselves this frame, asked once everything else has run: a
    /// 3D view they make room for is right in the same frame.
    fn plugin_hud_frame(&mut self, size: [u32; 2], scale: f32, dt: f32) -> Vec<Action> {
        if !self.lay_out_plugin_huds(size, scale) {
            return Vec::new();
        }
        let view = self.hud_view();
        let huds = self.plugin_huds.as_mut();
        huds.map_or(Vec::new(), |huds| huds.frame(&self.runtime, view, dt))
    }

    /// The plugins' HUDs cannot be drawn: the generic bar takes their place from now on.
    fn drop_plugin_huds(&mut self, error: &anyhow::Error) {
        eprintln!("HUDs of the systems disabled: {error:#}");
        self.hud_release |= self
            .plugin_huds
            .take()
            .is_some_and(|huds| huds.owns_release());
        self.plugin_actions.clear();
        self.ui.plugin_hud = false;
    }

    /// Brings the content HUD up to date with the game for a window of `width` × `height`
    /// physical pixels at `scale`.
    fn prepare_content_hud(&mut self, width: u32, height: u32, scale: f32) -> Result<()> {
        self.hud_place = self.hud_place_in([width, height], scale);
        let cursor = self.hud_cursor();
        let Some(hud) = &mut self.content_hud else {
            return Ok(());
        };
        let shown = self.hud_place.is_some();
        let HudPlace { area, size, scale } = self.hud_place.unwrap_or(HudPlace {
            area: None,
            size: [width, height],
            scale,
        });
        hud.area = area;
        let effects = self.runtime.system::<crate::ui_effects::UiEffects>();
        let input = crate::content_hud::HudInput {
            live: self.ui.playing && !self.ui.console,
            paused: !self.ui.playing,
            output: self.ui.output.last().map(String::as_str),
            top: self.ui.hud_top / scale,
            cursor,
            time: self.ctx.input(|i| i.time),
            fx: effects.map(|fx| fx as &dyn crate::ui_effects::EffectVisuals),
        };
        let gameplay = self.runtime.state().gameplay.as_ref();
        hud.prepare(gameplay.filter(|_| shown), size[0], size[1], scale, input)?;
        hud.world = self.runtime.world_instance_id();
        self.cover_plugin_huds();
        Ok(())
    }

    /// Where the mouse points on the HUDs: nowhere while the game holds it, outside their part
    /// of the window or over an egui window.
    fn hud_cursor(&self) -> Option<[f32; 2]> {
        let on = self.ui_host_cursor;
        let place = self.hud_place.filter(|p| p.holds(on))?;
        let points = !self.captured
            && on.iter().all(|v| *v >= 0.0)
            && !self.over_play_bars()
            && !self.egui_under_pointer();
        points.then(|| place.at(on))
    }

    /// A key for the content HUD: while a modal page is open, the arrow keys and Tab move the
    /// focus among its buttons and Enter / Space run the focused one (`bound_ui::draw`, which
    /// takes these keys without modifiers). Without one, Tab first gives the HUD the focus and
    /// Escape takes it back; in a development Play window Tab is the console's. The game still sees the
    /// key, as with egui. `true`: the HUD used it, and egui may not (one key would run a button
    /// of each). `synthetic` presses (a key already down when the window gets the focus) are
    /// nobody's, as in egui. A `repeat` moves the focus but runs nothing: actions run one per
    /// frame, and a slow frame would leave more of them waiting than were meant.
    fn content_hud_key(&mut self, key: KeyCode, synthetic: bool, repeat: bool) -> bool {
        use crate::content_hud::Nav;
        // Typing in the console is not the HUD's.
        if self.ui.console || synthetic || !self.hud_keys() {
            return false;
        }
        let tab = self.hud_tab();
        let Some(hud) = &mut self.content_hud else {
            return false;
        };
        let held = self.modifiers;
        let shift = held.shift_key();
        let modified = held.control_key() || held.alt_key() || held.super_key();
        let nav = match key {
            _ if modified => return false,
            KeyCode::Tab if tab && shift => Nav::BackTab,
            KeyCode::Tab if tab => Nav::Tab,
            KeyCode::Escape => {
                hud.blur();
                return false;
            }
            _ if shift => return false,
            KeyCode::ArrowDown | KeyCode::Tab => Nav::Next,
            KeyCode::ArrowUp => Nav::Prev,
            KeyCode::ArrowLeft => Nav::Left,
            KeyCode::ArrowRight => Nav::Right,
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => Nav::Activate,
            _ => return false,
        };
        if repeat && nav == Nav::Activate {
            return hud.focused();
        }
        let action = hud.key(nav, waiting_slides(&self.hud_actions, hud));
        let used = hud.focused();
        self.queue_hud_action(action);
        used
    }

    /// A key the content HUD did not use, for the plugins' HUDs: in the shipped player and
    /// the editor's Game tab Tab moves the focus through their buttons and Enter / Space run the focused one, as in egui. Under
    /// a modal page they get none. `true` and `repeat` as in [`Self::content_hud_key`].
    fn plugin_hud_key(&mut self, key: KeyCode, synthetic: bool, repeat: bool) -> bool {
        use crate::content_hud::Nav;
        let covered = !self.hud_keys()
            || !self.hud_tab()
            || self.content_hud.as_ref().is_some_and(|hud| hud.modal());
        let Some(huds) = &mut self.plugin_huds else {
            return false;
        };
        let held = self.modifiers;
        let modified = held.control_key() || held.alt_key() || held.super_key();
        if self.ui.console || synthetic || modified || covered {
            return false;
        }
        let nav = match key {
            KeyCode::Tab if held.shift_key() => Nav::BackTab,
            KeyCode::Tab => Nav::Tab,
            KeyCode::Escape => {
                huds.blur();
                return false;
            }
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space if !held.shift_key() => {
                Nav::Activate
            }
            _ => return false,
        };
        if repeat && nav == Nav::Activate {
            return huds.focused();
        }
        match huds.key(nav) {
            Ok((used, command)) => {
                self.queue_plugin_action(command);
                used
            }
            Err(error) => {
                self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
                false
            }
        }
    }

    /// A gamepad menu button, as the key it stands for: the D-pad moves the focus among a modal
    /// page's buttons and A runs the focused one. `true`: the HUD used it, not egui.
    fn content_hud_pad(&mut self, key: egui::Key) -> bool {
        use crate::content_hud::Nav;
        let mut used = false;
        let keys = self.hud_keys();
        if let Some(hud) = self.content_hud.as_mut().filter(|_| keys) {
            let nav = match key {
                egui::Key::Enter => Nav::Activate,
                egui::Key::ArrowUp => Nav::Prev,
                egui::Key::ArrowLeft => Nav::Left,
                egui::Key::ArrowRight => Nav::Right,
                _ => Nav::Next,
            };
            let action = hud.key(nav, waiting_slides(&self.hud_actions, hud));
            used = hud.focused();
            self.queue_hud_action(action);
        }
        used
    }

    /// The wheel scrolls the HUD's bottom panel (the camera does not get it there:
    /// [`Self::over_content_hud`]).
    /// A wheel step is a line of egui's; a touchpad gives physical pixels. With Ctrl (zoom) or
    /// Shift (sideways) it scrolls nothing, as in egui.
    /// `true`: a HUD is there, and nothing else scrolls.
    fn content_hud_wheel(&mut self, delta: winit::event::MouseScrollDelta) -> bool {
        let scale = self.hud_place.map_or(1.0, |p| p.scale);
        let points = match delta {
            winit::event::MouseScrollDelta::LineDelta(_, y) => y * crate::content_hud::WHEEL,
            winit::event::MouseScrollDelta::PixelDelta(p) => p.y as f32 / scale,
        };
        if self.over_play_bars() {
            return true;
        }
        let Some([x, y]) = self.hud_cursor() else {
            return false;
        };
        if self.modifiers.control_key() || self.modifiers.shift_key() {
            return self.over_content_hud();
        }
        if let Some(hud) = &mut self.content_hud {
            hud.wheel(points, x, y);
            if hud.claims(x, y) {
                return true;
            }
        }
        if let Some(huds) = &mut self.plugin_huds {
            if let Err(error) = huds.wheel(points, x, y) {
                self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
            }
            return huds.claims(x, y);
        }
        false
    }

    fn queue_hud_action(&mut self, action: Option<Action>) {
        // The world on screen: another one can be active already, and not drawn yet.
        if let (Some(hud), Some(action)) = (&self.content_hud, action) {
            // Each step of a held slider key gives the whole value: only the last one counts.
            if let Some((world, content, key, waiting)) = self.hud_actions.back_mut() {
                use axiom_core::gameplay::RuntimeCommand::Slide;
                let slides = |a: &Action| matches!(a, Action::Gameplay(Slide { .. }));
                if (*world, *content, &*key) == (hud.world, hud.generation, &hud.used)
                    && slides(waiting)
                    && slides(&action)
                {
                    *waiting = action;
                    return;
                }
            }
            self.hud_actions
                .push_back((hud.world, hud.generation, hud.used.clone(), action));
        }
    }

    /// The next thing the content HUD's clicks, drags and keys gave that the HUD can still do,
    /// dropping what it cannot (the console opened, the game paused or was replaced, a page
    /// closed in between). One per frame: running it can change what the next one may do.
    fn take_hud_action(&mut self, size: [u32; 2], scale: f32) -> Option<Action> {
        if self.hud_actions.is_empty() {
            return None;
        }
        if let Err(error) = self.prepare_content_hud(size[0], size[1], scale) {
            self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
            self.hud_actions.clear();
            return None;
        }
        let now = self.runtime.world_instance_id();
        while let Some((world, content, key, action)) = self.hud_actions.pop_front() {
            let hud = self.content_hud.as_ref();
            let can = |hud: &crate::content_hud::ContentHud| {
                hud.generation == content && hud.allows(&key, &action)
            };
            if world == now && hud.is_some_and(can) {
                return Some(action);
            }
        }
        None
    }

    /// The pointer is over the drawn content HUD: other buttons and the wheel are the HUD's
    /// there too (egui's areas took them), though it does nothing with them.
    fn over_content_hud(&self) -> bool {
        let on = self.ui_host_cursor;
        let Some(place) = self.hud_place.filter(|p| p.holds(on)) else {
            return false;
        };
        let [x, y] = place.at(on);
        !self.captured
            && (self.over_play_bars()
                || self
                    .content_hud
                    .as_ref()
                    .is_some_and(|hud| hud.claims(x, y))
                || self
                    .plugin_huds
                    .as_ref()
                    .is_some_and(|huds| huds.claims(x, y)))
    }

    /// The content HUD cannot be drawn: egui draws it from now on, so the content stays
    /// playable.
    fn drop_content_hud(&mut self, error: &anyhow::Error) {
        eprintln!("Axiom UI content HUD disabled, egui draws it: {error:#}");
        self.hud_release |= self
            .content_hud
            .take()
            .is_some_and(|hud| hud.owns_release());
        self.hud_actions.clear();
        self.ui.content_hud = false;
    }

    /// A press went to egui or the editor's bars: no surface of the game owns its release.
    fn yield_press_to_others(&mut self) {
        if let Some(bars) = &mut self.play_bars {
            bars.huds.yield_press();
        }
        self.yield_press_to_huds();
    }

    /// A press went to something over the readout and the HUDs: none of them owns its release.
    fn yield_press_to_huds(&mut self) {
        if let Some(host) = &mut self.ui_host {
            if let Err(error) = host.yield_press() {
                self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
            }
        }
        if let Some(hud) = &mut self.content_hud {
            hud.yield_press();
        }
        if let Some(huds) = &mut self.plugin_huds {
            huds.yield_press();
        }
    }

    /// An egui window or area (not the background layer that panels and the HUD painter use)
    /// is under the pointer, as of egui's last frame, which saw every move. Same rule as
    /// `camera_pointer_to_game`.
    fn egui_under_pointer(&self) -> bool {
        let [x, y] = self.ui_host_cursor;
        // The scrim of a modal page covers the session buttons, as egui's did.
        let covered = |layer: egui::LayerId| {
            layer.id == egui::Id::new(crate::ui::COMPACT_SESSION)
                && self.content_hud.as_ref().is_some_and(|hud| hud.modal())
        };
        let over = |ctx: &egui::Context| {
            ctx.layer_id_at(egui::pos2(x, y) / ctx.pixels_per_point())
                .is_some_and(|layer| layer.order != egui::Order::Background && !covered(layer))
        };
        // The Game tab's own egui interface is under the editor's.
        let game = self.game_ctx.as_ref().filter(|_| self.play_in_tab());
        over(&self.ctx) || game.is_some_and(over)
    }

    /// Window changes the Axiom UI host follows: a new size or scale lays it out again at once
    /// (its hit areas must match what the next frame shows), focus loss cancels a taken press,
    /// and the cursor leaving ends hover.
    fn ui_host_window(&mut self, event: &WindowEvent) {
        self.hud_click &= !matches!(event, WindowEvent::Focused(false));
        // The cursor can leave and come back with the button held: a slider goes on (egui's do).
        if let Some(hud) = &mut self.content_hud {
            if matches!(event, WindowEvent::Focused(false)) {
                hud.cancel();
            }
        }
        let bars = self.play_bars.as_mut().map(|bars| &mut bars.huds);
        for huds in self.plugin_huds.as_mut().into_iter().chain(bars) {
            let result = match event {
                WindowEvent::Focused(false) => {
                    huds.cancel();
                    Ok(())
                }
                WindowEvent::CursorLeft { .. } => huds.leave(),
                _ => Ok(()),
            };
            if let Err(error) = result {
                self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
            }
        }
        // The HUDs' hit areas follow the new size at once, like the readout's.
        let resized = match event {
            WindowEvent::Resized(size) => self
                .window
                .as_ref()
                .map(|window| (*size, window.scale_factor() as f32)),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => self
                .window
                .as_ref()
                .map(|window| (window.inner_size(), *scale_factor as f32)),
            _ => None,
        };
        if let Some((size, scale)) = resized {
            if let Err(error) = self.prepare_play_bars(size.width, size.height, scale) {
                self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
            }
            if let Err(error) = self.prepare_content_hud(size.width, size.height, scale) {
                self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
            }
            if let Err(error) = self.prepare_plugin_huds(size.width, size.height, scale) {
                self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
            }
        }
        if matches!(event, WindowEvent::CursorLeft { .. }) && self.ui_host.is_none() {
            self.ui_host_cursor = [-1.0; 2];
        }
        let Some(host) = &mut self.ui_host else {
            return;
        };
        let scale = self.window.as_ref().map(|w| w.scale_factor() as f32);
        let result = match (event, scale) {
            (WindowEvent::Focused(false), _) => host.cancel(),
            (WindowEvent::CursorLeft { .. }, _) => host.leave(),
            (WindowEvent::Resized(size), Some(scale)) => {
                host.layout(size.width, size.height, scale)
            }
            (WindowEvent::ScaleFactorChanged { scale_factor, .. }, _) => {
                let size = self.window.as_ref().map(|w| w.inner_size());
                size.map_or(Ok(()), |size| {
                    host.layout(size.width, size.height, *scale_factor as f32)
                })
            }
            _ => Ok(()),
        };
        if let Err(error) = result {
            self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
        }
        if matches!(event, WindowEvent::CursorLeft { .. }) {
            // No position until the cursor moves in again: a press before that is not the
            // overlay's.
            self.ui_host_cursor = [-1.0; 2];
        }
    }

    fn is_headless(&self) -> bool {
        self.options.is_headless()
    }

    fn poll_world_watch(&mut self, elapsed: f32) {
        let Some(watch) = &mut self.world_watch else {
            return;
        };
        watch.elapsed += elapsed;
        if watch.elapsed < 1.0 {
            return;
        }
        watch.elapsed = 0.0;
        let next_stamp = WorldWatch::stamp(&watch.pack_dir);
        if next_stamp.is_none() || next_stamp == watch.last_stamp {
            return;
        }
        watch.last_stamp = next_stamp;
        let pack_dir = watch.pack_dir.clone();
        match axiom_core::ContentPackage::load(&pack_dir, &self.store.registry) {
            Ok(pkg) => match self.store.install_world(&pkg.world) {
                Ok(_) => {
                    let _ = self.reload();
                    self.ui
                        .output
                        .push("HOT-RELOAD  world.json reloaded".into());
                }
                Err(e) => {
                    self.ui
                        .output
                        .push(format!("HOT-RELOAD  world.json apply failed: {e:#}"));
                }
            },
            Err(e) => {
                self.ui.output.push(format!(
                    "HOT-RELOAD  world.json parse/validate failed: {e:#}"
                ));
            }
        }
    }

    fn prepare_current_shot(&mut self) -> Result<Option<(crate::snapshot::Wait, u32)>> {
        let Some(run) = self.options.camera_script.clone() else {
            return Ok(None);
        };
        let Some(st) = &mut self.script_state else {
            return Ok(None);
        };
        let Some(shot) = run.script.shots.get(st.shot_index) else {
            return Ok(None);
        };
        let wait = run.script.wait(shot);
        if !st.configured {
            // Restore entities hidden by the previous shot.
            for id in st.hidden_by_shot.drain(..) {
                self.runtime.set_entity_hidden(&id, false);
            }
            if let Some(scenes) = &shot.active_scenes {
                self.runtime.set_active_scenes(Some(scenes));
            }
            for id in &shot.hide_entities {
                if self.runtime.set_entity_hidden(id, true) {
                    st.hidden_by_shot.push(id.clone());
                }
            }
            for id in &shot.show_entities {
                self.runtime.set_entity_hidden(id, false);
            }
            for raw in &shot.commands {
                let cmd: axiom_core::gameplay::RuntimeCommand =
                    serde_json::from_value(raw.clone())?;
                self.runtime.command(&cmd)?;
            }
            let fov = shot.fov.unwrap_or(run.script.default_fov);
            let near = shot.near.unwrap_or(0.05);
            let far = shot.far.unwrap_or(400.0);
            self.runtime
                .set_camera_override(Some(crate::world::CameraOverride {
                    eye: glam::Vec3::from_array(shot.eye),
                    target: glam::Vec3::from_array(shot.target),
                    fov_degrees: fov,
                    near,
                    far,
                }));
            let overlay = shot
                .debug_overlay
                .clone()
                .unwrap_or_else(|| run.default_overlay.clone());
            self.runtime.set_debug_overlay(overlay);
            st.configured = true;
            st.shot_frames = 0;
            st.settling = Default::default();
        }
        Ok(Some(wait))
    }

    /// Editor commits go to a writer thread with its own connection to the database file.
    fn enable_writer(&mut self, gate: Option<Arc<std::sync::Mutex<()>>>) -> Result<()> {
        let registry = self.store.registry.clone();
        let writer = crate::writer::Writer::spawn(
            self.options.db.clone(),
            registry.clone(),
            self.store.latest_cache(),
            gate,
        )?;
        let chain_rev = self.editor.as_ref().map_or(0, |e| e.rev);
        self.writes = Some(Writes {
            writer,
            registry: Arc::new(registry),
            queue: Default::default(),
            chain_rev,
            staging: None,
            in_flight: None,
            next_seq: 0,
            committed: 0,
            failed: 0,
            discarded: 0,
            last_commit: None,
            recent_ms: Default::default(),
            commit_timeout: crate::writer::COMMIT_TIMEOUT,
            commit_grace: crate::writer::COMMIT_GRACE,
            stalled: None,
        });
        self.sync_write_stats();
        Ok(())
    }

    fn writes_pending(&self) -> usize {
        self.writes.as_ref().map_or(0, |w| w.queue.len())
    }

    fn sync_write_stats(&mut self) {
        if let (Some(writes), Some(editor)) = (&self.writes, &mut self.editor) {
            editor.saving = writes.queue.len();
            editor.writes = writes.observation();
        }
    }

    /// Queues an editor write (main thread: bookkeeping only). Refused with a visible
    /// reason when the queue is full or the editor cannot build on the pending state yet.
    fn submit_write(&mut self, kind: WriteKind) -> Result<()> {
        let writes = self.writes.as_mut().expect("writer enabled");
        if let Some(reason) = writes.busy() {
            return Err(axiom_core::Diagnostic::error("editor_saving", "/", reason));
        }
        let editor = self.editor.as_mut().unwrap();
        let chained = !writes.queue.is_empty();
        if !chained {
            writes.chain_rev = editor.rev;
            // Without queued writes the target is known now; nothing to undo is an error
            // right away, exactly as before.
            if let WriteKind::Restore { redo, .. } = kind {
                anyhow::ensure!(
                    editor.restore_target(redo).is_some(),
                    "nothing to {}",
                    if redo { "redo" } else { "undo" }
                );
            }
        }
        let seq = writes.next_seq;
        writes.next_seq += 1;
        let stage = match &kind {
            WriteKind::Write {
                request: Request::Apply { edits, .. },
                ..
            } => {
                let base = editor.world.clone();
                let edits = edits.clone();
                let registry = writes.registry.clone();
                let job = crate::jobs::Job::spawn(
                    "stage",
                    format!("write {seq}"),
                    crate::writer::STAGE_TIMEOUT,
                    move |_| crate::writer::stage(&base, &edits, &registry),
                )?;
                if let Some((_, stale)) = writes.staging.replace((seq, job)) {
                    stale.detach();
                }
                Stage::Staging
            }
            WriteKind::Write {
                request: Request::Preview { .. },
                ..
            } => Stage::Ready,
            _ => Stage::Barrier,
        };
        writes.queue.push_back(PendingWrite {
            seq,
            kind,
            chained,
            view_rev: editor.rev,
            stage,
            sent: None,
            author: self.requester,
            replies: vec![],
        });
        let pending = writes.queue.len();
        editor.notice(format!("Saving… {pending} edit(s) pending"));
        self.dispatch_write()?;
        self.sync_write_stats();
        Ok(())
    }

    /// Sends the oldest queued write when nothing is in flight, resolving its CAS revision
    /// (and an undo/redo target) from the commits before it.
    fn dispatch_write(&mut self) -> Result<()> {
        let (Some(writes), Some(editor)) = (&mut self.writes, &mut self.editor) else {
            return Ok(());
        };
        if writes.in_flight.is_some() {
            return Ok(());
        }
        let Some(item) = writes.queue.front_mut() else {
            return Ok(());
        };
        let base = writes.chain_rev;
        let request = match &item.kind {
            WriteKind::Write { request, .. } => {
                let mut request = request.clone();
                if item.chained {
                    if let Request::Apply { expected_rev, .. }
                    | Request::Preview { expected_rev, .. } = &mut request
                    {
                        // Built on the optimistic world of the writes before it: expect
                        // the revision they produced (a foreign commit in between still
                        // conflicts). A request built on an older view keeps its own.
                        if *expected_rev == Some(item.view_rev) {
                            *expected_rev = Some(base);
                        }
                    }
                }
                Ok(request)
            }
            WriteKind::Restore { rev, redo } => {
                let target = if item.chained {
                    editor.restore_target(*redo)
                } else {
                    Some(*rev)
                };
                target
                    .map(|rev| Request::Undo {
                        rev,
                        expected_rev: Some(base),
                    })
                    .ok_or_else(|| {
                        anyhow::anyhow!("nothing to {}", if *redo { "redo" } else { "undo" })
                    })
            }
            WriteKind::RestoreTo { rev } => Ok(Request::Undo {
                rev: *rev,
                expected_rev: Some(base),
            }),
            WriteKind::Resolve {
                id,
                approve,
                rebase,
                keep,
                expected_rev,
            } => Ok(Request::ResolveProposal {
                id: *id,
                approve: *approve,
                rebase: *rebase,
                keep: keep.clone(),
                // An approval is recorded on the undo stack against `base`; without an
                // explicit revision it must commit on exactly that one, or Undo would also
                // revert a foreign commit that landed in between.
                expected_rev: approval_rev(*approve, *expected_rev, base),
            }),
        };
        let (seq, author) = (item.seq, item.author);
        let sent = request.and_then(|request| {
            let what = crate::writer::describe(&request);
            writes.writer.send(seq, request.clone(), author)?;
            item.sent = Some((request, base));
            writes.in_flight = Some(InFlight {
                seq,
                sent: Instant::now(),
                interrupted: None,
                what,
            });
            Ok(())
        });
        if let Err(error) = sent {
            // Could not even be sent (nothing to undo, writer gone): same as a failed commit.
            self.finish_write(crate::writer::Finished {
                seq,
                result: Err(error),
                ms: 0.0,
            })?;
        }
        Ok(())
    }

    /// Delivers staged worlds and commit results; once per frame (and while flushing).
    /// Never waits unless `wait` is non-zero. Returns whether anything was handled.
    fn poll_writes(&mut self, wait: std::time::Duration) -> Result<bool> {
        let Some(writes) = &mut self.writes else {
            return Ok(false);
        };
        let mut worked = false;
        let staged = writes
            .staging
            .as_mut()
            .and_then(|(seq, job)| job.poll().map(|outcome| (*seq, outcome)));
        if let Some((seq, outcome)) = staged {
            writes.staging = None;
            worked = true;
            self.staged(seq, outcome);
        }
        let mut wait = wait;
        while let Some(done) = self
            .writes
            .as_ref()
            .and_then(|w| w.writer.finished(std::mem::take(&mut wait)))
        {
            worked = true;
            self.finish_write(done)?;
            self.dispatch_write()?;
        }
        self.write_watchdog();
        self.sync_write_stats();
        Ok(worked)
    }

    fn staged(&mut self, seq: u64, outcome: crate::jobs::Outcome<Result<Arc<World>>>) {
        let (Some(writes), Some(editor)) = (&mut self.writes, &mut self.editor) else {
            return;
        };
        let Some(item) = writes.queue.iter_mut().find(|w| w.seq == seq) else {
            return;
        };
        match outcome {
            crate::jobs::Outcome::Done {
                value: Ok(world), ..
            } => {
                item.stage = Stage::Ready;
                let select = match &mut item.kind {
                    WriteKind::Write { select, .. } => select.take(),
                    _ => None,
                };
                retire(editor.apply_staged(world, select));
                let pending = writes.queue.len();
                editor.notice(format!("Saving… {pending} edit(s) pending"));
            }
            // The draft stays as typed; the commit (same validation) reports the error.
            _ => item.stage = Stage::Refused,
        }
    }

    /// One commit result, in submission order.
    fn finish_write(&mut self, done: crate::writer::Finished) -> Result<()> {
        let Some(writes) = &mut self.writes else {
            return Ok(());
        };
        if writes.queue.front().is_none_or(|w| w.seq != done.seq) {
            eprintln!("editor writer: result {} out of order; ignored", done.seq);
            return Ok(());
        }
        let mut item = writes.queue.pop_front().unwrap();
        if writes.in_flight.as_ref().is_some_and(|f| f.seq == done.seq) {
            writes.in_flight = None;
        }
        if writes.staging.as_ref().is_some_and(|(s, _)| *s == done.seq) {
            // Committed before its optimistic world arrived; the commit result is adopted.
            writes.staging.take().unwrap().1.detach();
        }
        let editor = self.editor.as_mut().unwrap();
        let what = item.kind.label();
        let (request, expected) = item.sent.take().unwrap_or((Request::Verify {}, 0));
        match done.result {
            Ok(value) => {
                writes.committed += 1;
                let rev = value["rev"].as_i64();
                if let Some(rev) = rev {
                    writes.last_commit = Some((rev, done.ms));
                }
                writes.recent_ms.push_back(done.ms);
                if writes.recent_ms.len() > 16 {
                    writes.recent_ms.pop_front();
                }
                let mut select = None;
                match item.kind {
                    WriteKind::Write { select: s, .. } => {
                        let apply = matches!(request, Request::Apply { .. });
                        editor.record(request, &value);
                        if apply {
                            if value["changed"] == true {
                                editor.record_apply(expected);
                            }
                            writes.chain_rev = rev.unwrap_or(writes.chain_rev);
                        }
                        select = s;
                    }
                    WriteKind::Restore { redo, .. } => {
                        editor.record_restore(expected, redo);
                        editor.record(request, &value);
                        writes.chain_rev = rev.unwrap_or(writes.chain_rev);
                    }
                    WriteKind::RestoreTo { .. } => {
                        editor.record(request, &value);
                        writes.chain_rev = rev.unwrap_or(writes.chain_rev);
                    }
                    WriteKind::Resolve { id, approve, .. } => {
                        editor.proposal_signature = None;
                        if approve && value["changed"] == false {
                            editor.notice(format!(
                                "Approved proposal #{id}: the current revision already has its changes; nothing was written"
                            ));
                        } else if approve {
                            editor.record_apply(expected);
                            editor.notice(format!(
                                "Approved proposal #{id} · committed revision {}",
                                value["rev"]
                            ));
                            writes.chain_rev = rev.unwrap_or(writes.chain_rev);
                        } else {
                            editor.notice(format!("Rejected proposal #{id}; nothing was written"));
                        }
                    }
                }
                editor.needs_history = true;
                let idle = writes.queue.is_empty();
                let chain_rev = writes.chain_rev;
                if !self.closing {
                    if idle {
                        // Adopt the committed world (same content as the optimistic one).
                        self.reload_after(Some(chain_rev))?;
                        if matches!(item.stage, Stage::Staging) {
                            // Committed before its optimistic world was shown.
                            self.editor.as_mut().unwrap().settle_draft();
                        }
                        if let Some(id) = select {
                            self.editor.as_mut().unwrap().select(Some(id));
                        }
                    } else {
                        // The runtime follows each commit; the editor keeps showing the
                        // optimistic world of the writes still queued.
                        self.reload()?;
                    }
                }
                self.sync_write_stats();
                let observation = self.editor.as_ref().unwrap().observation();
                for (reply, mut response) in item.replies {
                    response["editor"] = observation.clone();
                    let _ = reply.send(response);
                }
            }
            Err(error) => {
                writes.failed += 1;
                let shown = matches!(item.stage, Stage::Ready)
                    && matches!(
                        item.kind,
                        WriteKind::Write {
                            request: Request::Apply { .. },
                            ..
                        }
                    );
                // Everything queued behind it was built on its optimistic world.
                let discarded: Vec<PendingWrite> = writes.queue.drain(..).collect();
                if let Some((_, job)) = writes.staging.take() {
                    job.detach();
                }
                writes.discarded += discarded.len() as u64;
                let shown = shown || discarded.iter().any(|w| w.stage == Stage::Ready);
                let lost: Vec<String> = discarded.iter().map(|w| w.kind.label()).collect();
                let response = axiom_core::error_response(&error);
                for (reply, _) in item.replies {
                    let _ = reply.send(response.clone());
                }
                let skipped = axiom_core::error_response(&anyhow::anyhow!(
                    "not saved: an earlier queued editor write failed"
                ));
                for w in discarded {
                    for (reply, _) in w.replies {
                        let _ = reply.send(skipped.clone());
                    }
                }
                let chain_rev = writes.chain_rev;
                if !self.closing {
                    // Back to what the database holds: the commits that succeeded, or a
                    // foreign revision that made this one conflict (never overwritten).
                    let (latest, world) = self.store.current_shared()?;
                    let editor = self.editor.as_mut().unwrap();
                    if latest == editor.rev {
                        if shown {
                            retire(editor.revert_staged(world));
                        }
                        self.reload_after(None)?;
                    } else {
                        // Our earlier commits (adopted as local) or a foreign revision
                        // (adopted like any external one; its Changes list is computed
                        // against what the editor showed).
                        drop(world);
                        self.reload_after(Some(chain_rev))?;
                    }
                }
                self.sync_write_stats();
                let editor = self.editor.as_mut().unwrap();
                if !lost.is_empty() {
                    editor.problem(&axiom_core::Diagnostic::error(
                        "write_discarded",
                        "/",
                        format!(
                            "{} queued edit(s) built on a failed edit were not saved: {}",
                            lost.len(),
                            lost.join("; ")
                        ),
                    ));
                }
                editor.problem(&error);
                if !matches!(item.stage, Stage::Refused) {
                    editor.set_error(format!("Not saved ({what}): {error:#}"));
                }
                // An Inspector draft this write carried comes back unsaved (R8 F1).
                editor.restore_submitted();
                if self.closing {
                    eprintln!("editor writer: not saved ({what}): {error:#}");
                }
            }
        }
        Ok(())
    }

    /// Interrupts a commit over its deadline; detaches a writer that does not answer.
    fn write_watchdog(&mut self) {
        let Some(writes) = &mut self.writes else {
            return;
        };
        let Some(flight) = &mut writes.in_flight else {
            return;
        };
        match flight.interrupted {
            None if flight.sent.elapsed() >= writes.commit_timeout => {
                eprintln!(
                    "editor writer: {} exceeded {} ms; interrupting",
                    flight.what,
                    writes.commit_timeout.as_millis()
                );
                writes.writer.interrupt();
                flight.interrupted = Some(Instant::now());
            }
            Some(at) if at.elapsed() >= writes.commit_grace => {
                let what = flight.what.clone();
                let elapsed = flight.sent.elapsed();
                let writes = self.writes.take().unwrap();
                writes.writer.abort();
                let pending = writes.queue.len();
                for w in &writes.queue {
                    for (reply, _) in &w.replies {
                        let _ = reply.send(axiom_core::error_response(&anyhow::anyhow!(
                            "editor writer stalled; this edit was not confirmed"
                        )));
                    }
                }
                let message = format!(
                    "Editor writer stalled: {what} did not finish within {:.1} s and was detached; it may still land (check History). {} queued edit(s) not confirmed. Further edits go to a new background writer.",
                    elapsed.as_secs_f64(),
                    pending.saturating_sub(1)
                );
                eprintln!("{message}");
                let (timeout, grace) = (writes.commit_timeout, writes.commit_grace);
                let counters = (writes.committed, writes.failed, writes.discarded);
                // Never wait for the stuck thread here.
                retire(writes);
                // A replacement writer (its own connection, opened on its thread) keeps
                // editor commits off this thread and under the same watchdog. If even that
                // cannot start, edits fall back to this thread as before. (Not while
                // closing: shutdown reports the stall instead.)
                if !self.closing {
                    if let Err(error) = self.enable_writer(None) {
                        // Never fall back to commits on this thread: the next edit is
                        // refused as not writable and retries starting a writer.
                        eprintln!("editor writer could not be restarted: {error:#}");
                        self.writer_required = true;
                    }
                }
                if let Some(next) = &mut self.writes {
                    next.commit_timeout = timeout;
                    next.commit_grace = grace;
                    (next.committed, next.failed, next.discarded) = counters;
                    next.stalled = Some(message.clone());
                }
                self.sync_write_stats();
                if let Some(editor) = &mut self.editor {
                    editor.saving = 0;
                    if self.writes.is_none() {
                        editor.writes = serde_json::json!({"state":"stalled","detail":message});
                    }
                    if let Ok((latest, world)) = self.store.current_shared() {
                        if latest == editor.rev {
                            retire(editor.revert_staged(world));
                        }
                    }
                    let _ = self.reload_after(None);
                    if let Some(editor) = &mut self.editor {
                        editor.problem(&axiom_core::Diagnostic::error(
                            "writer_stalled",
                            "/",
                            message,
                        ));
                        editor.restore_submitted();
                    }
                }
            }
            _ => {}
        }
    }

    /// Flushes queued editor writes on shutdown (bounded), then joins the writer with the
    /// rest of the budget. Unconfirmed edits are reported, never dropped silently.
    fn close_writes(&mut self, limit: std::time::Duration) -> Result<()> {
        self.closing = true;
        let Some(writes) = &self.writes else {
            return Ok(());
        };
        let started = Instant::now();
        let queued = writes.queue.len();
        while self.writes_pending() > 0 && started.elapsed() < limit {
            let left = limit.saturating_sub(started.elapsed());
            self.poll_writes(left.min(std::time::Duration::from_millis(50)))?;
        }
        let Some(mut writes) = self.writes.take() else {
            anyhow::bail!("editor writer stalled during shutdown; see the messages above");
        };
        let unconfirmed = writes.queue.len();
        let joined = writes
            .writer
            .shutdown(limit.saturating_sub(started.elapsed()));
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        if queued > 0 || unconfirmed > 0 || !joined {
            eprintln!(
                "editor writer: flushed {} of {queued} pending edit(s) in {ms:.0} ms; {} commit(s) this session, {} failed",
                queued - unconfirmed,
                writes.committed,
                writes.failed
            );
        }
        if unconfirmed > 0 || !joined {
            let message = format!(
                "editor writer: {unconfirmed} edit(s) not confirmed within {:.0} s; writer {}",
                limit.as_secs_f64(),
                if joined {
                    "joined"
                } else {
                    "detached (join timed out)"
                }
            );
            writes.writer.abort();
            retire(writes);
            anyhow::bail!(message);
        }
        Ok(())
    }
    fn editing(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| !e.previewing)
    }

    /// Editor Play inside the Game tab (the editor panels stay; not Play Maximized).
    fn play_in_tab(&self) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|e| e.previewing && !e.play.maximized)
    }

    /// The editor interface is drawn (editing, or Play in the Game tab).
    fn chrome(&self) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|e| !e.previewing || !e.play.maximized)
    }

    /// Gives the keyboard (and a locked mouse, when the game asks for one) to the game in the
    /// Game tab, or takes it back; held keys are released on the way back.
    fn set_game_input(&mut self, on: bool) {
        let on = on && self.play_in_tab();
        if self.game_input == on {
            return;
        }
        self.game_input = on;
        if !on {
            self.release_input();
            self.clear_camera_pointer();
        } else {
            // Typing in an editor field would otherwise keep receiving keys.
            let focused = self.ctx.memory(|m| m.focused());
            if let Some(id) = focused {
                self.ctx.memory_mut(|m| m.surrender_focus(id));
            }
        }
        if let Some(editor) = &mut self.editor {
            editor.game.input = on;
        }
        self.capture();
    }

    /// Whether a mouse event at the cursor belongs to the game: in the Game tab only when the
    /// pointer is over its game area (a click elsewhere takes the input back and must not
    /// also reach the game), otherwise when egui did not take it.
    fn pointer_to_game(&self, consumed: bool) -> bool {
        if self.play_in_tab() {
            self.editor.as_ref().is_some_and(|e| e.game.hovered) && !self.over_content_hud()
        } else {
            !consumed && !self.over_content_hud()
        }
    }

    fn camera_pointer_available(&self) -> bool {
        self.ui.playing && !self.ui.console && self.focused && !self.runtime.ui_paused()
    }

    fn clear_camera_pointer(&mut self) {
        self.orbit_drag = false;
        self.pointer_px = None;
        self.wheel = 0.0;
    }

    fn camera_pointer_to_game(&self, consumed: bool) -> bool {
        if !self.camera_pointer_available() || self.captured || !self.pointer_to_game(consumed) {
            return false;
        }
        let Some([x, y]) = self.pointer_px else {
            return true;
        };
        let pos = egui::pos2(x as f32, y as f32) / self.ctx.pixels_per_point();
        let over_overlay = |ctx: &egui::Context, pos| {
            ctx.layer_id_at(pos)
                .is_some_and(|layer| layer.order != egui::Order::Background)
        };
        if self.play_in_tab() {
            let game = &self.editor.as_ref().unwrap().game;
            let scale = editor::game::hud_scale(game.rect.size(), self.screen().size());
            game.camera.is_none()
                && game.rect.contains(pos)
                && !over_overlay(&self.ctx, pos)
                && !self
                    .game_ctx
                    .as_ref()
                    .is_some_and(|ctx| ctx.is_using_pointer() || over_overlay(ctx, pos / scale))
        } else {
            !self.ctx.is_using_pointer() && !over_overlay(&self.ctx, pos)
        }
    }

    fn camera_pointer_move(&mut self, position: [f64; 2], consumed: bool) {
        let previous = self.pointer_px.replace(position);
        if self.orbit_drag {
            if self.camera_pointer_to_game(consumed) && self.runtime.pointer_drag() {
                if let Some([x, y]) = previous {
                    self.mouse_look((position[0] - x) as f32, (position[1] - y) as f32);
                }
            } else {
                self.orbit_drag = false;
            }
        }
    }

    fn camera_pointer_button(&mut self, down: bool, consumed: bool) {
        self.orbit_drag =
            down && self.camera_pointer_to_game(consumed) && self.runtime.pointer_drag();
    }

    fn camera_pointer_wheel(&mut self, notches: f32, consumed: bool) {
        if self.camera_pointer_to_game(consumed) && notches.is_finite() {
            self.wheel = (self.wheel + notches).clamp(-8.0, 8.0);
        }
    }

    fn window_focus(&mut self, focused: bool) {
        self.focused = focused;
        if !focused {
            self.clear_camera_pointer();
            if self.play_in_tab() || self.runtime.pointer_drag() {
                self.set_game_input(false);
                self.release_input();
            }
        }
        self.capture();
    }

    /// The first active camera's view (authored order, input contexts respected), as the
    /// runtime's frame lists it before system adjustments; no extraction.
    fn first_game_view(&self) -> Option<crate::presentation::RenderView> {
        let state = &self.runtime.state;
        let (slot, e) = state.compiled.entities.iter().enumerate().find(|(i, e)| {
            state.compiled.enabled.get(*i).copied().unwrap_or(false)
                && e.camera.as_ref().is_some_and(|c| c.active)
                && state.contexts.as_ref().is_none_or(|c| c.camera(&e.id))
        })?;
        let m = crate::trigger::world_matrix(state, slot);
        Some(crate::presentation::RenderView {
            id: e.id.clone(),
            eye: m.transform_point3(glam::Vec3::ZERO),
            forward: m.transform_vector3(-glam::Vec3::Z).normalize_or_zero(),
            up: m.transform_vector3(glam::Vec3::Y).normalize_or_zero(),
            camera: e.camera.clone()?,
            instances: vec![],
        })
    }

    fn key(&mut self, key: KeyCode, down: bool) {
        if !down {
            self.keys.remove(&key);
        } else if self.keys.insert(key) && self.takes_taps() {
            self.tapped.insert(key);
        }
    }
    /// Not while it is paused, nor in the Game tab: there the editor decides in its next pass
    /// whether the game still has the input.
    fn takes_taps(&self) -> bool {
        self.ui.playing && !self.ui.console && !self.play_in_tab() && !self.runtime.ui_paused()
    }
    fn release_input(&mut self) {
        self.keys.clear();
        self.tapped.clear();
        self.mouse_down = false;
        self.mouse_tapped = false;
    }

    /// Runs the fixed-step simulation for `real` seconds of wall time (scaled by the editor's
    /// Play time scale): whole `FIXED_DT` steps, at most 12 per frame at 1× (proportionally
    /// more when faster), the remainder carried to the next frame. Returns the steps run.
    fn advance(&mut self, real: f32) -> u32 {
        let scale = self
            .editor
            .as_ref()
            .filter(|e| e.previewing)
            .map_or(1.0, |e| e.play.time_scale);
        self.accumulator += real * scale;
        let held = |app: &Self| {
            let mut keys = app
                .keys
                .iter()
                .chain(&app.tapped)
                .map(|k| format!("{k:?}"))
                .collect::<std::collections::BTreeSet<_>>();
            if app.mouse_down || app.mouse_tapped {
                keys.insert("MouseLeft".into());
            }
            keys
        };
        let mut keys = held(self);
        let pads = *self.gamepads.poll();
        let mut input = ActionMap::from_input(&self.runtime.bindings, &keys, &pads);
        let max = (12.0 * scale.max(1.0)).ceil() as u32;
        let mut steps = 0;
        while self.accumulator >= FIXED_DT && steps < max {
            // What was only tapped is held for one step.
            if steps == 1 && (self.mouse_tapped || !self.tapped.is_empty()) {
                self.tapped.clear();
                self.mouse_tapped = false;
                keys = held(self);
                input = ActionMap::from_input(&self.runtime.bindings, &keys, &pads);
            }
            let notch = if self.wheel >= 1.0 {
                Some("WheelUp")
            } else if self.wheel <= -1.0 {
                Some("WheelDown")
            } else {
                None
            };
            let wheeled = notch.map(|key| {
                self.wheel -= self.wheel.signum();
                let mut keys = keys.clone();
                keys.insert(key.into());
                ActionMap::from_input(&self.runtime.bindings, &keys, &pads)
            });
            let input = wheeled.as_ref().unwrap_or(&input);
            if let Some(recorder) = self.recorder() {
                recorder.step(input);
            }
            self.runtime.step(input);
            self.accumulator -= FIXED_DT;
            steps += 1;
        }
        if steps == max {
            self.accumulator = 0.0;
        }
        if steps > 0 {
            self.tapped.clear();
            self.mouse_tapped = false;
        }
        steps
    }

    /// The scenario recording of this Play session, if one is running.
    fn recorder(&mut self) -> Option<&mut editor::record::Recorder> {
        self.editor
            .as_mut()
            .filter(|e| e.previewing)
            .and_then(|e| e.debug.recorder.as_mut())
    }

    /// Ends the recording (if any): writes the scenario with the Play runtime's state hash
    /// and reports the result in the status line and the Console. Before the Play runtime
    /// is replaced (Stop, Restart) or when a budget filled the recording.
    fn finish_recording(&mut self) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let Some(mut recorder) = editor.debug.recorder.take() else {
            return;
        };
        // `axiom scenario` replays on the current revision; Play ran a pinned one.
        match self.store.revision() {
            Ok(current) if current == self.runtime.rev => {}
            Ok(current) => recorder.mark_inexact(format!(
                "recorded on revision {} but the current revision is {current}",
                self.runtime.rev
            )),
            Err(e) => recorder.mark_inexact(format!("current revision unknown: {e:#}")),
        }
        // The state hash is taken now; the file is built and written off this thread.
        match crate::scenario::state_hash(&self.runtime) {
            Ok(hash) => editor.save_recording(recorder, hash),
            Err(error) => editor.set_error(format!("Recording not saved: {error:#}")),
        }
    }

    /// The window closed: a recording still running ends, and the recording file being
    /// written (by this or by an earlier Stop) is waited for up to `limit`, its result
    /// printed (R8 F11).
    fn close_recording(&mut self, limit: std::time::Duration) {
        self.finish_recording();
        if let Some(editor) = &mut self.editor {
            if editor.flush_recording(limit) {
                eprintln!("{}", editor.status);
            }
        }
    }

    /// Play ▸ Step: pauses, then advances exactly one fixed step (no input held).
    fn play_step(&mut self) {
        self.ui.playing = false;
        self.accumulator = 0.0;
        if let Some(recorder) = self.recorder() {
            recorder.step(&ActionMap::default());
        }
        self.runtime.step(&ActionMap::default());
        if let Some(editor) = &mut self.editor {
            editor.play.manual_steps += 1;
            editor.play.paused = true;
            editor.play.tick = self.runtime.state.tick;
        }
        self.capture();
    }

    /// The live Inspector's runtime state of the object selected during Play, refreshed a
    /// few times per second (results of the installed `*.inspect` actions).
    fn refresh_live_inspect(&mut self) {
        let Some(id) = self
            .editor
            .as_ref()
            .and_then(|e| e.live_target(self.runtime.state.tick))
        else {
            return;
        };
        let results = self.runtime.inspect_entity(&id);
        let tick = self.runtime.state.tick;
        if let Some(editor) = &mut self.editor {
            editor.set_live(id, tick, results);
        }
    }

    /// The Play overlay for the first active camera view inside `bounds` (x, y, w, h points).
    fn behavior_overlay(&self, bounds: [f32; 4]) -> BehaviorOverlay {
        let mut out = BehaviorOverlay::default();
        let rt = &self.runtime;
        let any = rt.system::<crate::trigger::TriggerSystem>().is_some()
            || rt.system::<crate::nav_agent::NavSystem>().is_some()
            || rt.system::<crate::fsm::FsmSystem>().is_some()
            || rt.system::<crate::interact::InteractSystem>().is_some();
        if !any {
            return out;
        }
        let first = self.first_game_view();
        let view = first.as_ref();
        if let (Some(triggers), Some(view)) =
            (self.runtime.system::<crate::trigger::TriggerSystem>(), view)
        {
            out.zones = triggers
                .wireframes(&self.runtime.state)
                .into_iter()
                .filter_map(|(a, b, occupied)| {
                    Some((view.project(a, bounds)?, view.project(b, bounds)?, occupied))
                })
                .collect();
        }
        if let (Some(nav), Some(view)) =
            (self.runtime.system::<crate::nav_agent::NavSystem>(), view)
        {
            for (at, rest) in nav.routes(&self.runtime.state) {
                let mut from = at;
                for to in rest {
                    if let (Some(a), Some(b)) =
                        (view.project(from, bounds), view.project(to, bounds))
                    {
                        out.routes.push((a, b));
                    }
                    from = to;
                }
            }
        }
        if let (Some(fsm), Some(view)) = (self.runtime.system::<crate::fsm::FsmSystem>(), view) {
            out.labels = fsm
                .labels(&self.runtime.state)
                .into_iter()
                .filter_map(|(p, text)| {
                    view.project(glam::Vec3::from_array(p), bounds)
                        .map(|s| (s, text))
                })
                .collect();
        }
        if let (Some(interact), Some(view)) = (
            self.runtime.system::<crate::interact::InteractSystem>(),
            view,
        ) {
            for (a, b) in interact.focus_lines(&self.runtime.state) {
                if let (Some(a), Some(b)) = (view.project(a, bounds), view.project(b, bounds)) {
                    out.focus.push((a, b));
                }
            }
        }
        out
    }

    fn observation(&self) -> Observation {
        let mut observation = self.runtime.observation();
        if observation.metrics.contains_key("audio") {
            observation.metrics.get_mut("audio").unwrap()["output"] = self.audio.observation();
        }
        if self.gamepads.enabled() {
            observation
                .metrics
                .insert("gamepad".into(), self.gamepads.observation());
        }
        if let Some(editor) = &self.editor {
            observation
                .metrics
                .insert("editor".into(), editor.observation());
        }
        // Only documents with panels: their layout is what AI agents check (plan M3).
        if let Some(layout) = self.content_hud.as_ref().and_then(|hud| hud.ui_layout()) {
            observation.metrics.insert("ui_layout".into(), layout);
        } else if !self.ui.layout.panels.is_empty() {
            if let Some(layout) = self.runtime.ui_layout_observation(&self.ui) {
                observation.metrics.insert("ui_layout".into(), layout);
            }
        }
        if let Some(reload) = self.reload_metrics() {
            observation.metrics.insert("reload".into(), reload);
        }
        if self.asset_reload.watch || self.asset_reload.reloads > 0 || self.asset_reload.running() {
            observation
                .metrics
                .insert("assets_reload".into(), self.asset_reload.observation());
        }
        if self.slow_frames > 0 {
            observation.metrics.insert(
                "frame".into(),
                serde_json::json!({"frames":self.frames,"slow_frames":self.slow_frames,"budget_ms":16.0,"last_slow":self.last_slow_frame}),
            );
        }
        if let Some(renderer) = &self.renderer {
            let stats = renderer.shader_stats();
            if stats.active_programs > 0 {
                observation.metrics.insert(
                    "shader_gpu".into(),
                    serde_json::json!({"last":stats,"budget_pipelines":crate::shader_gpu::MAX_PIPELINE_VARIANTS,"scene_behind_bytes":renderer.scene_behind_bytes()}),
                );
            }
            if let Some(shadows) = renderer.local_shadows_observation() {
                observation.metrics.insert("local_shadows".into(), shadows);
            }
            // Only present once the GPU drop reaper fell behind its queue budget.
            if let Some(peak) = crate::jobs::drop_backlog_peak() {
                observation
                    .metrics
                    .insert("gpu_drop_backlog_peak".into(), serde_json::json!(peak));
            }
            if let Some(ibl) = renderer.ibl_observation() {
                observation.metrics.insert("ibl".into(), ibl);
            }
            if let Some(lighting) = renderer.lighting_observation() {
                observation.metrics.insert("lighting".into(), lighting);
            }
            let drawn = renderer.stats;
            observation.metrics.insert(
                "draw".into(),
                serde_json::json!({"calls":drawn.draw_calls,"shadow_calls":drawn.shadow_draw_calls,"triangles":drawn.triangles}),
            );
            if let Some(textures) = renderer.mesh_texture_observation() {
                observation.metrics.insert("mesh_textures".into(), textures);
            }
            if let Some(lightmaps) = renderer.lightmap_observation() {
                observation.metrics.insert("lightmaps".into(), lightmaps);
            }
            if let Some(post) = renderer.post_observation() {
                observation.metrics.insert("render_post".into(), post);
            }
            if let Some(window) = &self.window {
                let mode = match window.fullscreen() {
                    None => "window",
                    Some(winit::window::Fullscreen::Borderless(_)) => "borderless",
                    Some(winit::window::Fullscreen::Exclusive(_)) => "fullscreen",
                };
                let size = window.inner_size();
                observation
                    .metrics
                    .insert("quality".into(), renderer.quality_observation());
                observation.metrics.insert(
                    "display".into(),
                    serde_json::json!({"mode":mode,"present_mode":renderer.present_mode(),"size":[size.width,size.height]}),
                );
            }
        }
        observation
    }

    fn screen_pointer(&mut self, kind: crate::world::PointerKind) {
        if let Some(window) = &self.window {
            let size = window.inner_size();
            let mut aspect = size.width.max(1) as f32 / size.height.max(1) as f32;
            let mut cursor = self.cursor;
            if self.play_in_tab() {
                // The game's screen is the Game tab's game area. A view-only camera choice is
                // not what the game's pointer rays use, so it gets no pointer then.
                let editor = self.editor.as_ref().unwrap();
                let rect = editor.game.rect;
                if !rect.is_positive() || editor.game.camera.is_some() {
                    return;
                }
                let screen = self.screen();
                let x = screen.min.x + cursor[0] * screen.width();
                let y = screen.min.y + cursor[1] * screen.height();
                cursor = [
                    (x - rect.min.x) / rect.width(),
                    (y - rect.min.y) / rect.height(),
                ];
                let inside = cursor.iter().all(|v| (0.0..=1.0).contains(v));
                if !inside && !matches!(kind, crate::world::PointerKind::PrimaryUp) {
                    return;
                }
                cursor = cursor.map(|v| v.clamp(0.0, 1.0));
                aspect = rect.width() / rect.height();
            }
            self.send_screen_pointer(kind, cursor, aspect);
        }
    }

    /// A screen pointer event at `cursor` (game area, 0..1) to the runtime, recorded into the
    /// scenario being recorded when a system acts on it.
    fn send_screen_pointer(
        &mut self,
        kind: crate::world::PointerKind,
        cursor: [f32; 2],
        aspect: f32,
    ) {
        let additive =
            self.keys.contains(&KeyCode::ShiftLeft) || self.keys.contains(&KeyCode::ShiftRight);
        let used = self.runtime.uses_screen_pointer();
        let result = self.runtime.screen_pointer(kind, cursor, aspect, additive);
        if let (true, Some(recorder)) = (used, self.recorder()) {
            match &result {
                Ok(()) => recorder.pointer(kind, cursor, aspect, additive),
                Err(e) => recorder.pointer_failed(&format!("{e:#}")),
            }
        }
        if let Err(e) = result {
            self.ui.output.push(format!("{e:#}"));
        }
    }

    /// Records a runtime command that ran during a recorded Play. A batch that failed after
    /// applying a prefix changed state the recording cannot reproduce (only successful
    /// commands are written), so the recording becomes inexact (no `state_hash` assertion).
    /// The player's settings file for world `id`: `<database folder>/settings/<id>.json`
    /// (`%APPDATA%\Axiom\<game>\settings\` for a packaged game).
    fn settings_file(&self, id: &str) -> std::path::PathBuf {
        self.options
            .db
            .parent()
            .unwrap_or(std::path::Path::new("data"))
            .join("settings")
            .join(format!("{id}.json"))
    }

    /// Player settings (plan S1), only on change: loads the file when the world changes and
    /// applies changed settings to the host (volumes, display). What a world asked for while it
    /// was built is a default: the file of the player comes before it.
    fn apply_player_settings(&mut self) {
        if self.runtime.state.compiled.source.id != self.settings_world {
            self.settings_world = self.runtime.state.compiled.source.id.clone();
            let path = self.settings_file(&self.settings_world);
            // Without a file, what is not the author's default yet is still to be written.
            self.settings_written = 0;
            if let Some(settings) = self.settings_files.unsaved(&path) {
                self.runtime.drop_queued_settings();
                self.runtime.restore_player_settings(settings);
                self.settings_written = self.runtime.player_settings().1;
            } else if path.exists() {
                let raw = axiom_core::read_bounded_string(&path, 65_536, "player settings");
                let source = &self.runtime.state.compiled.source;
                let base = axiom_core::settings::defaults(source.resources.get("game.settings"))
                    .unwrap_or_default();
                let value = raw.map_err(|e| format!("{e:#}")).and_then(|raw| {
                    serde_json::from_str::<serde_json::Value>(&raw)
                        .map_err(|e| format!("not JSON: {e}"))
                });
                let (settings, problems) = match value {
                    Ok(v) => axiom_core::settings::PlayerSettings::merged(base, &v),
                    Err(e) => (base, vec![e]),
                };
                for p in problems {
                    // A damaged file never stops the game: the default is kept.
                    self.ui.output.push(format!(
                        "settings {}: {p} (kept the default)",
                        path.display()
                    ));
                }
                self.runtime.drop_queued_settings();
                self.runtime.restore_player_settings(settings);
                self.settings_written = self.runtime.player_settings().1;
            }
            // Its count may be the one that was applied last, of the world before.
            self.settings_applied = u64::MAX;
            self.display_applied = u64::MAX;
        }
        let (settings, rev) = self.runtime.player_settings();
        let settings = *settings;
        if rev != self.settings_applied {
            self.audio
                .set_volumes(settings.master, settings.music, settings.sfx);
            self.settings_applied = rev;
        }
        if rev != self.display_applied {
            if let (Some(window), Some(renderer)) = (&self.window, &mut self.renderer) {
                renderer.set_vsync(settings.vsync);
                renderer.set_shadow_texels(settings.shadows.texels());
                renderer.player_fxaa = settings.fxaa;
                renderer.set_ssao_quality(settings.ssao);
                renderer.set_compress_textures(settings.compress_textures);
                // The editor owns its window (View ▸ Fullscreen): the player's display mode and
                // render scale apply to a played game only.
                if self.editor.is_none() {
                    renderer.set_render_scale(settings.render_scale);
                    let want = fullscreen_for(window, settings.display);
                    match (window.fullscreen().is_some(), want.is_some()) {
                        (false, true) => self.windowed_size = Some(window.inner_size()),
                        (true, false) => {
                            if let Some(size) = self.windowed_size.take() {
                                window.set_fullscreen(None);
                                let _ = window.request_inner_size(size);
                            }
                        }
                        _ => {}
                    }
                    window.set_fullscreen(want);
                }
                self.display_applied = rev;
            }
        }
    }

    /// Applies the settings and writes changed ones back, once at the end of a frame
    /// (`settings_file`, on a thread: never file I/O on the frame). A headless run
    /// reads the file and leaves it as it is.
    fn sync_player_settings(&mut self) {
        self.apply_player_settings();
        self.write_player_settings();
    }

    /// Before the program ends: the last change is applied and in the file.
    fn close_settings(&mut self, limit: std::time::Duration) {
        if self.editor.as_ref().is_none_or(|e| e.previewing) {
            self.runtime.apply_queued_settings();
        }
        self.write_player_settings();
        if !self.settings_files.wait(limit) {
            eprintln!("settings: the file is still being written");
        }
    }

    fn write_player_settings(&mut self) {
        // Of a world whose file was not read yet nothing can be written.
        if self.runtime.state.compiled.source.id != self.settings_world {
            return;
        }
        let (settings, rev) = self.runtime.player_settings();
        let settings = *settings;
        if rev != self.settings_written {
            self.settings_written = rev;
            if self.is_headless() {
                return;
            }
            let path = self.settings_file(&self.settings_world);
            self.settings_files.save(path, settings);
        }
    }

    /// Before the runtime of world `id` takes the place of this one: what still waits in this
    /// one goes to the file of its own world. Afterwards `apply_player_settings` reads the file
    /// of the new one, before its commands and steps change something.
    fn leave_world(&mut self, id: &str) {
        if id != self.runtime.state.compiled.source.id {
            self.runtime.apply_queued_settings();
            self.sync_player_settings();
        }
    }

    /// Puts `next` in the place of the runtime (Play, Stop, Restart) with the player's settings.
    fn change_runtime(&mut self, mut next: WorldRuntime) -> WorldRuntime {
        self.leave_world(&next.state.compiled.source.id);
        if next.state.compiled.source.id == self.runtime.state.compiled.source.id {
            self.runtime.carry_player_settings(&mut next);
        }
        let old = std::mem::replace(&mut self.runtime, next);
        self.apply_player_settings();
        old
    }

    /// Esc / gamepad Start (plan M6): opens or closes the document's escape page. False when
    /// the document has none (Esc then pauses the host as before).
    fn toggle_escape_page(&mut self) -> bool {
        let Some((page, open)) = self.runtime.escape_page() else {
            return false;
        };
        let command = if open {
            axiom_core::gameplay::RuntimeCommand::Close { page: Some(page) }
        } else {
            axiom_core::gameplay::RuntimeCommand::Open { page }
        };
        let result = self.runtime.command(&command);
        self.record_command(&command, &result);
        if let Err(e) = result {
            self.ui.output.push(format!("ERROR {e:#}"));
        }
        true
    }

    /// Gamepad menu buttons (plan M6), on the press edge: Start toggles the escape page, B
    /// closes the top open page, and the D-pad / A become arrow keys / Enter for the UI (a
    /// modal page takes them for focus; otherwise egui ignores them).
    fn pad_menu_input(&mut self, raw: &mut egui::RawInput) {
        if !self.gamepads.enabled() {
            return;
        }
        let levels = self.gamepads.poll().levels(0.5);
        self.pad_menu_levels(&levels, raw);
    }

    /// [`Self::pad_menu_input`] for the levels of `axiom_core::PAD_INPUTS`.
    fn pad_menu_levels(&mut self, levels: &[f32], raw: &mut egui::RawInput) {
        const NAMES: [&str; 7] = [
            "PadDpadUp",
            "PadDpadDown",
            "PadDpadLeft",
            "PadDpadRight",
            "PadA",
            "PadB",
            "PadStart",
        ];
        let mut pressed = [false; 7];
        for (k, name) in NAMES.iter().enumerate() {
            let down = axiom_core::PAD_INPUTS
                .iter()
                .position(|n| n == name)
                .is_some_and(|i| levels[i] > 0.5);
            pressed[k] = down && !self.pad_menu[k];
            self.pad_menu[k] = down;
        }
        let keys = [
            egui::Key::ArrowUp,
            egui::Key::ArrowDown,
            egui::Key::ArrowLeft,
            egui::Key::ArrowRight,
            egui::Key::Enter,
        ];
        for (k, key) in keys.into_iter().enumerate() {
            if pressed[k] && !self.content_hud_pad(key) {
                raw.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        if pressed[5] && self.runtime.top_page().is_some() {
            let command = axiom_core::gameplay::RuntimeCommand::Close { page: None };
            let result = self.runtime.command(&command);
            self.record_command(&command, &result);
        }
        if pressed[6] {
            self.toggle_escape_page();
        }
    }

    fn record_command(
        &mut self,
        command: &axiom_core::gameplay::RuntimeCommand,
        result: &Result<serde_json::Value>,
    ) {
        let Some(recorder) = self.recorder() else {
            return;
        };
        match result {
            Ok(_) => recorder.command(command),
            Err(error) => {
                if let Some(partial) = crate::world::PartialBatch::of(error) {
                    recorder.mark_inexact(format!(
                        "a batch command failed during Play after applying {} of its commands",
                        partial.applied
                    ));
                }
            }
        }
    }

    /// Relative pointer motion during mouse-look or a drag, recorded as it applies.
    /// The player's sensitivity and Y inversion (plan S2) apply here, before the simulation
    /// and the recorder, so a replay needs no settings.
    fn mouse_look(&mut self, dx: f32, dy: f32) {
        let (dx, dy) = look_delta(self.runtime.player_settings().0, dx, dy);
        self.runtime.pointer(dx, dy);
        if let Some(recorder) = self.recorder() {
            recorder.look(dx, dy);
        }
    }
    fn runtime_request(&mut self, request: Request) -> Result<serde_json::Value> {
        if let Request::EditorView {
            select,
            focus,
            dock,
            capture,
            play,
            open,
            command,
            arg,
        } = request
        {
            anyhow::ensure!(
                self.editor.is_some(),
                "editor_view requires a running editor (axiom editor)"
            );
            // Everything that can refuse the request without side effects runs first: a
            // refusal must never leave a queued edit (or a started Play) behind it.
            let shot = match capture {
                Some(name) => {
                    anyhow::ensure!(
                        !name.is_empty()
                            && name.len() <= 64
                            && name
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
                            && !name.contains(".."),
                        "capture name must be 1..64 of [A-Za-z0-9-_.]"
                    );
                    // A full capture queue refuses before any command runs.
                    self.shots.can_enqueue()?;
                    let dir = std::env::current_dir()?.join("artifacts").join("captures");
                    // The same asynchronous read-back and PNG job as the loopback
                    // `screenshot` op (the main thread never waits for the GPU or the
                    // encoder). A NAME under artifacts/captures is replaced, as before. A
                    // full capture queue refuses the request here, before any edit.
                    let shot = crate::screenshot::Request {
                        path: dir.join(format!("{name}.png")),
                        view: false,
                        asked: Instant::now(),
                        reply: None,
                        overwrite: true,
                    };
                    std::fs::create_dir_all(&dir)?;
                    Some(shot)
                }
                None => None,
            };
            anyhow::ensure!(select.len() <= 64, "editor_view selects at most 64 objects");
            // Select / dock / open targets and the command (ID, argument, drafts, and
            // availability in the mode `play` switches to) are checked before Play starts or
            // the dock switches: a refused request leaves the editor as it was.
            self.editor.as_ref().unwrap().check_remote(
                &select,
                dock.as_deref(),
                open.as_deref(),
                command.as_deref().map(|id| (id, arg.as_deref())),
                play,
            )?;
            if let Some(play) = play {
                self.editor_play(play)?;
            }
            let editor = self.editor.as_mut().ok_or_else(|| {
                anyhow::anyhow!("editor_view requires a running editor (axiom editor)")
            })?;
            editor.remote_view(&select, focus, dock.as_deref())?;
            if let Some(target) = open.as_deref() {
                editor.remote_open(target)?;
            }
            // Registered editor commands run exactly as from the menu bar or palette.
            let commanded = match command.as_deref() {
                Some(id) => Some(editor.remote_command(id, arg.as_deref())?),
                None => None,
            };
            for action in editor::coalesce(commanded.unwrap_or_default()) {
                self.editor_action(action)?;
            }
            let path = match shot {
                Some(mut shot) => {
                    let path = shot.path.clone();
                    shot.asked = Instant::now();
                    // Checked above; nothing else queues captures in between.
                    self.shots.enqueue(shot)?;
                    Some(path)
                }
                None => None,
            };
            return Ok(
                serde_json::json!({"ok":true,"editor":self.editor.as_ref().unwrap().observation(),"capture":path,"capture_ready":"read back from the next rendered frame, written by a background job"}),
            );
        }
        if let Request::ReloadAssets { watch, cancel } = request {
            // Host-level job, also while editing: the same handler as the editor's
            // asset.reload / asset.watch commands.
            return self.reload_assets(watch, cancel);
        }
        anyhow::ensure!(
            !self.editing(),
            "runtime commands are available during Play preview"
        );
        if let Request::Execute {
            request_id,
            runtime_session,
            request,
        } = request
        {
            let session = runtime_session.ok_or_else(|| {
                axiom_core::Diagnostic::error(
                    "session_required",
                    "/runtime_session",
                    "get the current runtime_session from observe",
                )
            })?;
            if let Some(response) = self.receipts.lookup(&request_id, &session, &request)? {
                return Ok(response);
            }
            anyhow::ensure!(
                session == self.runtime.runtime_session,
                "runtime session changed; refresh observe before issuing a new command"
            );
            anyhow::ensure!(
                matches!(
                    *request,
                    Request::Command { .. } | Request::Save { .. } | Request::Load { .. }
                ),
                "runtime execute only supports command/save/load"
            );
            let mut response = match self.runtime_request(*request.clone()) {
                Ok(response) => response,
                // Partly applied: the failure is the result a retry must see, so it gets a
                // receipt like a success (a retry never applies the prefix again).
                Err(error) => match crate::world::PartialBatch::of(&error) {
                    Some(partial) => partial.response(&error),
                    None => return Err(error),
                },
            };
            response["request_id"] = serde_json::json!(request_id);
            response["durability"] = serde_json::json!("runtime_session");
            self.receipts
                .insert(request_id, &session, &request, response.clone())?;
            return Ok(response);
        }
        let root = if self.editor.is_some() {
            self.options.db.with_extension("preview-saves")
        } else {
            self.options
                .db
                .parent()
                .unwrap_or(std::path::Path::new("data"))
                .join("saves")
        };
        match request {
            Request::Command {
                command,
                expected_rev,
            } => {
                anyhow::ensure!(
                    expected_rev.is_none_or(|rev| rev == self.runtime.rev),
                    "runtime revision conflict"
                );
                if expected_rev.is_none() && self.runtime.requested_rev != self.runtime.rev {
                    // The newest revision failed to activate: a command meant for "the
                    // current revision" must not silently run on the older live one.
                    return Err(axiom_core::Diagnostic::error(
                        "activation_failed",
                        "/expected_rev",
                        format!(
                            "not executed: revision {} failed to activate and the runtime still runs revision {}; fix the revision (reload_assets retries it) or pass expected_rev {} to command the running one",
                            self.runtime.requested_rev, self.runtime.rev, self.runtime.rev
                        ),
                    ));
                }
                let result = self.runtime.command(&command);
                self.record_command(&command, &result);
                result
            }
            Request::Save { slot } => {
                let result = self.runtime.save_slot(&root, &slot);
                if let (Ok(_), Some(recorder)) = (&result, self.recorder()) {
                    recorder.save(&slot);
                }
                result
            }
            Request::Load { slot } => {
                let result = self.runtime.load_slot(&root, &slot);
                if let (Ok(_), Some(recorder)) = (&result, self.recorder()) {
                    recorder.load(&slot);
                }
                result
            }
            Request::Screenshot { .. } => anyhow::bail!(
                "screenshot replies when its PNG is written; send it over the loopback bridge (axiom --connect ADDR rpc)"
            ),
            _ => anyhow::bail!("not a runtime request"),
        }
    }
    fn capture(&mut self) {
        if !self.camera_pointer_available() {
            self.clear_camera_pointer();
        }
        // In the Game tab the mouse is locked only after a click gave the game the input.
        let should = self.ui.playing
            && !self.ui.console
            && (self.game_input || !self.play_in_tab())
            && self.runtime.pointer_allowed()
            && !self.runtime.pointer_drag()
            && self.focused
            && !self.is_headless();
        let capture_starts = should && !self.captured && self.window.is_some();
        if !should && self.captured && self.window.is_some() {
            self.release_input();
        }
        if let Some(window) = &self.window {
            if should != self.captured {
                if should {
                    let _ = window
                        .set_cursor_grab(CursorGrabMode::Locked)
                        .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined));
                } else {
                    let _ = window.set_cursor_grab(CursorGrabMode::None);
                }
                window.set_cursor_visible(!should);
                self.captured = should;
            }
        }
        if capture_starts {
            self.ui_host_capture_started();
        }
    }

    /// The game captured the pointer: a click on the Axiom UI overlay under way runs nothing,
    /// even if the capture ends before the release (its release stays the overlay's), and
    /// hover ends.
    fn ui_host_capture_started(&mut self) {
        if let Some(hud) = &mut self.content_hud {
            hud.cancel();
        }
        let bars = self.play_bars.as_mut().map(|bars| &mut bars.huds);
        for huds in self.plugin_huds.as_mut().into_iter().chain(bars) {
            huds.cancel();
            if let Err(error) = huds.leave() {
                self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
            }
        }
        if let Some(host) = &mut self.ui_host {
            if let Err(error) = host.leave() {
                self.ui.output.push(format!("ERROR  Axiom UI: {error:#}"));
            }
        }
    }
    fn reload(&mut self) -> Result<()> {
        self.reload_after(None)
    }

    fn reload_after(&mut self, local_revision: Option<i64>) -> Result<()> {
        if self.closing {
            return Ok(());
        }
        let latest = self.store.revision()?;
        // While editor writes are queued the editor shows their optimistic world; it adopts
        // the database again when the queue drains (`finish_write`). The runtime follows.
        let writing = self.writes_pending() > 0;
        if (writing || self.editor.as_ref().is_none_or(|e| e.rev == latest))
            && (self.editor.as_ref().is_some_and(|e| e.previewing)
                || latest == self.runtime.requested_rev)
        {
            return Ok(());
        }
        #[cfg(test)]
        std::thread::sleep(self.reload_stall);
        let started = Instant::now();
        let (rev, world) = self.store.current_shared()?;
        let mut timings = ReloadTimings {
            rev,
            read_ms: ms(started),
            ..Default::default()
        };
        if let Some(editor) = self.editor.as_mut().filter(|_| !writing) {
            let phase = Instant::now();
            let copy = world.clone();
            timings.editor_clone_ms = ms(phase);
            let phase = Instant::now();
            let local = local_revision == Some(rev);
            if local && self.writes.is_some() {
                // This editor's own queued writes landed: keep undo, drafts and drags.
                if let Some(previous) = editor.commit_landed(rev, copy) {
                    retire(previous);
                }
            } else if self.background_activation {
                // The Changes-list diff and freeing the replaced world run off this thread.
                if let Some((previous, diff)) = editor.update_deferred(rev, copy, local) {
                    if diff {
                        let next = world.clone();
                        let job = crate::jobs::Job::spawn(
                            "changes",
                            format!("revision {rev}"),
                            ACTIVATION_TIMEOUT,
                            move |_| axiom_core::diff::summary(&previous, &next),
                        )?;
                        if let Some((_, stale)) = self.changes_job.replace((rev, job)) {
                            stale.detach();
                        }
                    } else {
                        retire(previous);
                    }
                }
            } else {
                editor.update(rev, copy, local);
            }
            timings.editor_update_ms = ms(phase);
            if editor.previewing {
                // Play uses a pinned authoring revision and discards its simulation on exit.
                timings.total_ms = ms(started);
                self.record_reload(timings);
                return Ok(());
            }
        }
        if rev != self.runtime.requested_rev {
            if self.background_activation {
                // The last good runtime keeps running and rendering; the replacement is
                // built on a worker and adopted by `poll_activation` on a later frame.
                self.runtime.requested_rev = rev;
                timings.background = true;
                if self.activation.is_none() {
                    self.start_activation(world, rev, timings, started)?;
                }
                // Otherwise the in-flight build is superseded when it finishes.
                return Ok(());
            }
            let renderer = &mut self.renderer;
            let result = self
                .runtime
                .reconcile_checked(&*world, rev, |next| prepare_gpu(renderer, next));
            if let Err(error) = result {
                timings.activation_failed = true;
                timings.total_ms = ms(started);
                self.record_reload(timings);
                self.activation_failed(rev, &error);
                return Ok(());
            }
            timings.reconcile = self.runtime.reconcile_timings;
            self.ui
                .output
                .push(format!("OK  runtime synchronized  rev={rev}"));
        }
        timings.total_ms = ms(started);
        self.record_reload(timings);
        Ok(())
    }

    fn activation_failed(&mut self, rev: i64, error: &anyhow::Error) {
        self.ui.output.push(format!("ACTIVATION FAILED: {error:#}"));
        if let Some(editor) = &mut self.editor {
            editor.set_error(format!(
                "Revision {rev} committed; activation failed · {error:#}"
            ));
        }
    }

    fn start_activation(
        &mut self,
        world: Arc<World>,
        rev: i64,
        mut timings: ReloadTimings,
        started: Instant,
    ) -> Result<()> {
        let registry = self.runtime.registry_clone();
        // Handles start above any the running runtime can issue while this builds.
        // Same-world entities keep their handles; new ones start above any the running
        // runtime can issue while this builds.
        let replacing = self.runtime.replacement(crate::world::GENERATION_HEADROOM);
        let job = crate::jobs::Job::spawn(
            "activation",
            format!("revision {rev}"),
            ACTIVATION_TIMEOUT,
            move |_| WorldRuntime::new_replacing(&*world, rev, registry, replacing),
        )?;
        timings.request_ms = ms(started);
        self.activation = Some(Activation {
            rev,
            job,
            timings,
            cancelled: false,
        });
        Ok(())
    }

    /// Non-blocking; once per frame. Adopts a finished background build on this thread
    /// (state transfer, GPU preparation, swap) or restarts it for a newer revision.
    fn poll_activation(&mut self) -> Result<()> {
        self.poll_activation_within(std::time::Duration::ZERO)
    }

    /// `poll_activation` that may wait up to `wait` (the unused part of this frame's 16 ms
    /// budget) so small revisions still go live in the frame that noticed them.
    fn poll_activation_within(&mut self, wait: std::time::Duration) -> Result<()> {
        let Some(activation) = &mut self.activation else {
            return Ok(());
        };
        let Some(outcome) = activation.job.poll_within(wait) else {
            return Ok(());
        };
        let Activation {
            rev,
            mut timings,
            job,
            cancelled,
        } = self.activation.take().unwrap();
        self.retry_rev = None;
        timings.build_ms = job.elapsed().as_secs_f64() * 1000.0;
        drop(job);
        let built = match outcome {
            crate::jobs::Outcome::Done { value, .. } => value,
            crate::jobs::Outcome::Abandoned { stop } => Err(anyhow::anyhow!(
                "runtime build for revision {rev} {}",
                stop.name()
            )),
        };
        let previewing = self.editor.as_ref().is_some_and(|e| e.previewing);
        if previewing || cancelled || rev != self.runtime.requested_rev {
            // Superseded by a newer revision, cancelled (a retry), or Play preview pinned
            // one; never adopt it.
            if let Ok(stale) = built {
                retire(stale);
            }
            // A newer revision committed while this one was building is started now (it
            // waited for this build); a cancelled retry of the newest one is not restarted.
            if !previewing
                && self.runtime.requested_rev != rev
                && self.runtime.requested_rev != self.runtime.rev
            {
                let started = Instant::now();
                let (rev, world) = self.store.current_shared()?;
                let timings = ReloadTimings {
                    rev,
                    read_ms: ms(started),
                    background: true,
                    ..Default::default()
                };
                self.runtime.requested_rev = rev;
                self.start_activation(world, rev, timings, started)?;
            }
            return Ok(());
        }
        let started = Instant::now();
        if let Ok(next) = &built {
            self.leave_world(&next.state.compiled.source.id);
        }
        let renderer = &mut self.renderer;
        let adopted = self
            .runtime
            .adopt(built, |next| prepare_gpu(renderer, next), started);
        self.apply_player_settings();
        timings.adopt_ms = ms(started);
        timings.total_ms = timings.request_ms + timings.adopt_ms;
        match adopted {
            Ok(old) => {
                timings.reconcile = self.runtime.reconcile_timings;
                // Freeing a large runtime is real work; it is not needed on this thread.
                retire(old);
                self.ui
                    .output
                    .push(format!("OK  runtime synchronized  rev={rev}"));
            }
            Err(error) => {
                timings.activation_failed = true;
                self.activation_failed(rev, &error);
            }
        }
        self.record_reload(timings);
        Ok(())
    }

    /// `reload_assets` / editor `asset.reload|watch`.
    fn reload_assets(&mut self, watch: Option<bool>, cancel: bool) -> Result<serde_json::Value> {
        if cancel {
            // Whatever an earlier `reload_assets` / `asset.reload` started: the asset reload
            // job, the retry of a failed activation (never adopted once cancelled; the
            // runtime stays on its live revision), or an editor reload still waiting.
            let mut cancelled = self.asset_reload.cancel();
            if let Some(rev) = self.retry_rev.take() {
                if let Some(retry) = self.activation.as_mut().filter(|a| a.rev == rev) {
                    // The build cannot stop mid-way; it still ends in `poll_activation`
                    // (its runtime retired off this thread, a newer revision committed
                    // meanwhile started there), it is just never adopted.
                    retry.cancelled = true;
                    cancelled = true;
                }
            }
            cancelled |= std::mem::take(&mut self.reload_waiting);
            return Ok(serde_json::json!({"ok":true,"cancelled":cancelled}));
        }
        if let Some(watch) = watch {
            self.asset_reload.set_watch(&self.runtime, watch)?;
            return Ok(serde_json::json!({"ok":true,"watch":watch}));
        }
        if let Some(rev) = self.retry_activation()? {
            // The newest revision failed to activate (e.g. a missing model file, since put
            // back): its build is retried instead of rebuilding the older live runtime.
            return Ok(serde_json::json!({
                "ok":true,"started":true,"retry":"activation","rev":rev,
                "live_rev":self.runtime.rev,
                "job":self.activation.as_ref().map(|a| a.job.observation()),
            }));
        }
        self.asset_reload.start(&self.runtime, "command")
    }

    /// Explicit retry of a failed revision activation (`reload_assets` / `asset.reload`):
    /// when the runtime is not on the requested revision and nothing is building, the
    /// newest committed revision is built again. Returns the revision, or None when there is
    /// nothing to retry.
    fn retry_activation(&mut self) -> Result<Option<i64>> {
        let previewing = self.editor.as_ref().is_some_and(|e| e.previewing);
        if previewing
            || self.activation.is_some()
            || self.runtime.requested_rev == self.runtime.rev
            || self.writes_pending() > 0
        {
            return Ok(None);
        }
        let started = Instant::now();
        let (rev, world) = self.store.current_shared()?;
        let mut timings = ReloadTimings {
            rev,
            read_ms: ms(started),
            ..Default::default()
        };
        self.runtime.requested_rev = rev;
        if self.background_activation {
            timings.background = true;
            self.start_activation(world, rev, timings, started)?;
            self.retry_rev = Some(rev);
            return Ok(Some(rev));
        }
        let renderer = &mut self.renderer;
        let result = self
            .runtime
            .reconcile_checked(&*world, rev, |next| prepare_gpu(renderer, next));
        timings.total_ms = ms(started);
        match result {
            Ok(()) => {
                timings.reconcile = self.runtime.reconcile_timings;
                self.record_reload(timings);
                Ok(Some(rev))
            }
            Err(error) => {
                timings.activation_failed = true;
                self.record_reload(timings);
                self.activation_failed(rev, &error);
                Err(error.context(format!("revision {rev} still fails to activate")))
            }
        }
    }

    /// Non-blocking; once per frame. Starts a watched reload and adopts a finished one (the
    /// same main-thread swap as a revision activation).
    fn poll_asset_reload(&mut self) {
        if let Some(ask) = self.editor.as_mut().and_then(|e| e.take_asset_reload()) {
            // The same host handler as the protocol's `reload_assets`.
            let result = match ask {
                crate::editor::AssetReloadAsk::Now if self.activation.is_some() => {
                    // Like a protocol request, a reload waits for the revision activation
                    // in flight (it reloads that revision, not the one being replaced).
                    self.reload_waiting = true;
                    Ok(serde_json::Value::Null)
                }
                crate::editor::AssetReloadAsk::Now => self.reload_assets(None, false),
                crate::editor::AssetReloadAsk::Watch(on) => self.reload_assets(Some(on), false),
            };
            if let (Err(error), Some(editor)) = (result, &mut self.editor) {
                editor.set_error(format!("Asset reload: {error:#}"));
            }
        }
        if self.reload_waiting && self.activation.is_none() {
            self.reload_waiting = false;
            if let (Err(error), Some(editor)) = (self.reload_assets(None, false), &mut self.editor)
            {
                editor.set_error(format!("Asset reload: {error:#}"));
            }
        }
        if self.asset_reload.watch_due(&self.runtime) {
            if let Err(error) = self.asset_reload.start(&self.runtime, "watch") {
                self.ui.output.push(format!("asset reload: {error:#}"));
            }
        }
        if let Some(line) = self.asset_reload.take_watch_error() {
            self.ui.output.push(line.clone());
            if let Some(editor) = &mut self.editor {
                editor.set_error(line);
            }
        }
        if let Some(editor) = &mut self.editor {
            editor.reload_watching = self.asset_reload.watch;
            // The reload job, else a running watch scan (both are host jobs).
            let job = self.asset_reload.job_observation();
            if job.is_some() || editor.host_job.is_some() {
                editor.host_job = job;
            }
        }
        let Some((result, elapsed)) = self.asset_reload.poll() else {
            return;
        };
        // A pending or failed revision activation owns the runtime's next swap (and its build
        // loads the new files anyway).
        let busy = self.activation.is_some() || self.runtime.requested_rev != self.runtime.rev;
        match self
            .asset_reload
            .decide(result, elapsed, &self.runtime, busy)
        {
            crate::asset_reload::Decision::Discard(stale) => {
                if let Some(stale) = stale {
                    retire(stale);
                }
            }
            crate::asset_reload::Decision::Adopt(next) => {
                let started = Instant::now();
                let renderer = &mut self.renderer;
                let adopted =
                    self.runtime
                        .adopt(Ok(*next), |next| prepare_gpu(renderer, next), started);
                let adopt_ms = ms(started);
                match adopted {
                    Ok(old) => {
                        retire(old);
                        self.asset_reload.adopted(Ok(()), adopt_ms);
                        if let Some(editor) = &mut self.editor {
                            editor.models_reloaded();
                        }
                    }
                    Err(error) => self.asset_reload.adopted(Err(error), adopt_ms),
                }
            }
        }
        if let Some(line) = self.asset_reload.summary() {
            self.ui.output.push(line.clone());
            if let Some(editor) = &mut self.editor {
                if line.starts_with("Asset reload ") {
                    editor.set_error(line);
                } else {
                    editor.notice(line);
                }
            }
        }
    }

    /// Unwraps `Request::Undo`, `Request::Acl { text: "undo REV" }`, and nested `Request::Execute`
    /// wrappers so interactive console undo validation ALWAYS runs off the frame thread for cold
    /// HDRI packages.
    fn console_undo_target_rev(request: &Request) -> Option<i64> {
        match request {
            Request::Undo { rev, .. } => Some(*rev),
            Request::Acl {
                text,
                preview: false,
                propose: false,
                ..
            } => axiom_core::acl::undo_target(text),
            Request::Execute { request, .. } => Self::console_undo_target_rev(request),
            _ => None,
        }
    }

    fn poll_console_undo(&mut self) -> Result<()> {
        let Some((_, job)) = &mut self.console_undo else {
            return Ok(());
        };
        let Some(outcome) = job.poll() else {
            return Ok(());
        };
        let (request, _) = self.console_undo.take().unwrap();
        match outcome {
            crate::jobs::Outcome::Done {
                value: Ok(()),
                stop: None,
            } => {
                match self.store.execute(request) {
                    Ok(v) => self.ui.output.push(v.to_string()),
                    Err(e) => self.ui.output.push(format!("ERROR  {e:#}")),
                }
                self.reload()?;
            }
            crate::jobs::Outcome::Done { value: Err(e), .. } => {
                self.ui.output.push(format!("ERROR  {e:#}"));
            }
            crate::jobs::Outcome::Done {
                stop: Some(stop), ..
            }
            | crate::jobs::Outcome::Abandoned { stop } => {
                self.ui
                    .output
                    .push(format!("ERROR  undo package validation {}", stop.name()));
            }
        }
        Ok(())
    }

    fn poll_changes(&mut self) {
        let Some((rev, job)) = &mut self.changes_job else {
            return;
        };
        let rev = *rev;
        let Some(outcome) = job.poll() else {
            return;
        };
        self.changes_job = None;
        if let (crate::jobs::Outcome::Done { value, .. }, Some(editor)) =
            (outcome, &mut self.editor)
        {
            editor.set_changes_for(rev, &value);
        }
    }

    /// Completes a pending activation before a runtime request so protocol semantics
    /// (commands see the newest committed revision) do not depend on frame timing.
    fn finish_activation(&mut self) -> Result<()> {
        while self.activation.is_some() {
            self.poll_activation()?;
            if self.activation.is_some() {
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
        }
        Ok(())
    }

    fn record_reload(&mut self, timings: ReloadTimings) {
        self.reloads += 1;
        if timings.total_ms > 16.0 {
            self.slow_reloads += 1;
        }
        self.last_reload = Some(timings);
    }

    fn reload_metrics(&self) -> Option<serde_json::Value> {
        if self.last_reload.is_none() && self.activation.is_none() {
            return None;
        }
        Some(
            serde_json::json!({"last":self.last_reload,"pending":self.activation.as_ref().map(|a| a.job.observation()),"reloads":self.reloads,"slow_reloads":self.slow_reloads,"budget_ms":16.0,"scope":"main-thread wall clock of applying a new authoring revision"}),
        )
    }

    fn editor_action(&mut self, action: editor::Action) -> Result<()> {
        let action = match action {
            editor::Action::ByAgent(action) => {
                // Asked for by an agent on an earlier frame: recorded as the agent's.
                let requester = std::mem::replace(&mut self.requester, Author::Agent);
                let result = self.editor_action(*action);
                self.requester = requester;
                self.store.set_author(Some(requester));
                return result;
            }
            action => action,
        };
        let write = matches!(
            action,
            editor::Action::Write { .. }
                | editor::Action::Restore { .. }
                | editor::Action::RestoreTo { .. }
                | editor::Action::ResolveProposal { .. }
        );
        if write && self.editor.as_ref().is_some_and(|e| e.previewing) {
            // Play runs a pinned revision; an edit made now would not show until Stop.
            return Err(axiom_core::Diagnostic::error(
                "play_read_only",
                "/play",
                "the editor is read-only during Play; stop Play to edit (agents can still apply revisions)",
            ));
        }
        if write && self.writes.is_none() && self.writer_required {
            // The stalled writer could not be replaced: try again now, and refuse the edit
            // (recoverably) rather than commit it on this thread.
            if let Err(error) = self.enable_writer(None) {
                return Err(axiom_core::Diagnostic::error(
                    "writer_unavailable",
                    "/",
                    format!("the editor cannot save right now ({error:#}); this edit was not saved, try again"),
                ));
            }
            self.writer_required = false;
        }
        if self.writes.is_some() {
            // Every editor commit goes to the background writer, in order.
            let kind = match action {
                editor::Action::Write { request, select } => WriteKind::Write { request, select },
                editor::Action::Restore { rev, redo } => WriteKind::Restore { rev, redo },
                editor::Action::RestoreTo { rev } => WriteKind::RestoreTo { rev },
                editor::Action::ResolveProposal {
                    id,
                    approve,
                    rebase,
                    keep,
                    expected_rev,
                } => WriteKind::Resolve {
                    id,
                    approve,
                    rebase,
                    keep,
                    expected_rev,
                },
                other => return self.editor_action_now(other),
            };
            return self.submit_write(kind);
        }
        self.editor_action_now(action)
    }

    /// Editor actions on this thread (all of them without a background writer).
    fn editor_action_now(&mut self, action: editor::Action) -> Result<()> {
        self.store.set_author(Some(self.requester));
        let editor = self.editor.as_mut().unwrap();
        match action {
            editor::Action::Play => {
                let result = self.editor_play(true);
                // A recording armed by play.record starts with this Play or not at all.
                let editor = self.editor.as_mut().unwrap();
                if result.is_err() || !editor.previewing {
                    editor.debug.recorder = None;
                }
                result
            }
            editor::Action::PlayStop => self.editor_play(false),
            editor::Action::RecordStop => {
                self.finish_recording();
                Ok(())
            }
            editor::Action::PlayPause => {
                if editor.previewing {
                    self.ui.playing = !self.ui.playing;
                    self.ui.console = false;
                    editor.play.paused = !self.ui.playing;
                    self.capture();
                }
                Ok(())
            }
            editor::Action::PlayStep => {
                if editor.previewing {
                    self.play_step();
                }
                Ok(())
            }
            editor::Action::Quit => {
                self.quit = true;
                Ok(())
            }
            editor::Action::ToggleFullscreen => {
                if let Some(window) = &self.window {
                    let full = window.fullscreen().is_some();
                    window.set_fullscreen(
                        (!full).then_some(winit::window::Fullscreen::Borderless(None)),
                    );
                }
                Ok(())
            }
            editor::Action::PlayClip {
                capability,
                action,
                args,
            } => {
                self.editor_play(true)?;
                let command = axiom_core::gameplay::RuntimeCommand::Call {
                    capability,
                    action,
                    args,
                };
                // ▶ on a component during a recorded Play is part of the session.
                let result = self.runtime.command(&command);
                self.record_command(&command, &result);
                if let Err(error) = result {
                    self.editor.as_mut().unwrap().problem(&error);
                }
                Ok(())
            }
            editor::Action::Write { request, select } => {
                let previous = editor.rev;
                let result = self.store.execute(request.clone())?;
                let committed = matches!(request, Request::Apply { .. });
                let next = result["rev"].as_i64();
                editor.record(request, &result);
                if committed {
                    if result["changed"] == true {
                        editor.record_apply(previous);
                    } else {
                        editor.reset_draft();
                    }
                    self.reload_after(next)?;
                    if let Some(id) = select {
                        let editor = self.editor.as_mut().unwrap();
                        editor.select(Some(id));
                    }
                }
                Ok(())
            }
            editor::Action::LoadDiff { rev } => {
                let diff = self.store.execute(Request::Diff {
                    from_rev: rev - 1,
                    to_rev: rev,
                    offset: 0,
                    limit: Some(64),
                })?;
                self.editor.as_mut().unwrap().set_history_diff(rev, diff);
                Ok(())
            }
            editor::Action::LoadGhosts { source } => {
                if let Err(error) = editor::ghost::load(editor, &self.store, source) {
                    editor.ghost_failed(source, &error);
                }
                Ok(())
            }
            editor::Action::EmptyMerge { rev } => {
                // One indexed read: the editor adopts other writers' revisions on a poll, so
                // the database decides whether the empty merge still holds (R8 F2).
                let latest = self.store.revision()?;
                editor.confirm_empty_merge(rev, latest);
                Ok(())
            }
            editor::Action::ByAgent(action) => self.editor_action(*action),
            editor::Action::PrepareMerge { proposal } => {
                if let Err(error) = editor::merge::prepare_proposal(editor, &self.store, proposal) {
                    // Shown in the merge window (e.g. the proposal was resolved meanwhile).
                    editor.merge.error = Some(format!("{error:#}"));
                }
                Ok(())
            }
            editor::Action::RestoreTo { rev } => {
                let request = Request::Undo {
                    rev,
                    expected_rev: Some(editor.rev),
                };
                let result = self.store.execute(request.clone())?;
                editor.record(request, &result);
                self.reload_after(result["rev"].as_i64())
            }
            editor::Action::ResolveProposal {
                id,
                approve,
                rebase,
                keep,
                expected_rev,
            } => {
                let result = self.store.execute(Request::ResolveProposal {
                    id,
                    approve,
                    rebase,
                    keep,
                    expected_rev: approval_rev(approve, expected_rev, editor.rev),
                })?;
                let editor = self.editor.as_mut().unwrap();
                editor.proposal_signature = None;
                if approve && result["changed"] == false {
                    editor.notice(format!(
                        "Approved proposal #{id}: the current revision already has its changes; nothing was written"
                    ));
                    Ok(())
                } else if approve {
                    editor.record_apply(editor.rev);
                    editor.notice(format!(
                        "Approved proposal #{id} · committed revision {}",
                        result["rev"]
                    ));
                    self.reload_after(result["rev"].as_i64())
                } else {
                    editor.notice(format!("Rejected proposal #{id}; nothing was written"));
                    Ok(())
                }
            }
            editor::Action::RunScenario { path } => {
                anyhow::ensure!(
                    editor.scenario_job.is_none(),
                    "a scenario is already running; cancel it first"
                );
                // Reading, parsing and the revision snapshot are bounded (1 MiB); the
                // simulation (up to 1,000,000 ticks) runs on a worker thread.
                let prepared = (|| -> Result<(crate::scenario::Scenario, i64, World)> {
                    let raw = std::fs::read_to_string(&path)?;
                    anyhow::ensure!(raw.len() <= 1_048_576, "scenario exceeds 1 MiB");
                    let scenario = serde_json::from_str(&raw)?;
                    let (rev, world) = self.store.current()?;
                    Ok((scenario, rev, world))
                })();
                let editor = self.editor.as_mut().unwrap();
                match prepared {
                    Ok((scenario, rev, world)) => {
                        let registry = self.runtime.registry_clone();
                        let job = crate::jobs::Job::spawn(
                            "scenario",
                            path,
                            self.scenario_timeout,
                            move |progress| {
                                crate::scenario::run_observed(
                                    world,
                                    rev,
                                    registry,
                                    scenario,
                                    None,
                                    Some(progress),
                                )
                                .unwrap_or_else(|e| axiom_core::error_response(&e))
                            },
                        )?;
                        editor.start_scenario(job);
                    }
                    Err(e) => editor.set_scenario_result(&path, axiom_core::error_response(&e)),
                }
                Ok(())
            }
            editor::Action::CancelScenario => {
                editor.cancel_scenario();
                Ok(())
            }
            editor::Action::Restore { rev, redo } => {
                let previous = editor.rev;
                let request = Request::Undo {
                    rev,
                    expected_rev: Some(previous),
                };
                let result = self.store.execute(request.clone())?;
                editor.record_restore(previous, redo);
                editor.record(request, &result);
                self.reload_after(result["rev"].as_i64())
            }
        }
    }

    fn prepare_runtime(&mut self, world: World, rev: i64) -> Result<WorldRuntime> {
        let next = WorldRuntime::new(world, rev, self.runtime.registry_clone())?;
        prepare_gpu(&mut self.renderer, &next)?;
        Ok(next)
    }

    fn editor_play(&mut self, play: bool) -> Result<()> {
        if self.editor.as_ref().unwrap().previewing == play {
            return Ok(());
        }
        if !play {
            // The recording ends with the Play runtime it recorded.
            self.finish_recording();
        }
        let saving = self.writes_pending();
        if play && saving > 0 {
            return Err(axiom_core::Diagnostic::error(
                "editor_saving",
                "/play",
                format!("{saving} edit(s) are still saving; Play starts from committed revisions, try again when they finish"),
            ));
        }
        if let Some(pending) = self.activation.take() {
            // Preview and stop build their runtimes from the current revision themselves.
            pending.job.detach();
            self.retry_rev = None;
        }
        let (rev, world) = self.store.current()?;
        self.editor
            .as_mut()
            .unwrap()
            .update(rev, world.clone(), false);
        if play {
            anyhow::ensure!(
                !self.editor.as_ref().unwrap().dirty(),
                "apply or reload the inspector draft before playing"
            );
            let preview = self.prepare_runtime(world, rev)?;
            self.edit_runtime = Some(self.change_runtime(preview));
        } else {
            let mut edit = self
                .edit_runtime
                .take()
                .expect("preview has an edit snapshot");
            if edit.rev != rev {
                match self.prepare_runtime(world, rev) {
                    Ok(next) => edit = next,
                    Err(error) => {
                        self.editor
                            .as_mut()
                            .unwrap()
                            .set_error(format!("Showing last renderable revision · {error:#}"));
                        edit.requested_rev = rev;
                        edit.activation_error = Some(axiom_core::error_response(&error));
                    }
                }
            }
            self.change_runtime(edit);
        }
        self.set_game_input(false);
        // Until the next frame lays the HUDs out again, nothing is where it was.
        self.hud_place = None;
        self.editor.as_mut().unwrap().set_playing(play);
        self.ui.playing = play;
        self.ui.console = false;
        // Interface textures belong to the egui context that loaded them (the window's, or the
        // Game tab's own during Play in the tab).
        self.ui.textures.clear();
        self.release_input();
        self.game_pointer = false;
        self.accumulator = 0.0;
        self.capture();
        Ok(())
    }
    /// Reply to a runtime request whose deadline passed before it could run (it did not run).
    fn expired_reply(&self) -> serde_json::Value {
        let mut reply = axiom_core::error_response(&axiom_core::Diagnostic::error(
            "runtime_timeout",
            "/",
            if self.activation.is_some() {
                "not executed: the runtime for the newest revision was still being built; observe and retry"
            } else {
                "not executed: the request waited past its deadline; observe and retry"
            },
        ));
        reply["requested_rev"] = serde_json::json!(self.runtime.requested_rev);
        reply["live_rev"] = serde_json::json!(self.runtime.rev);
        reply
    }

    /// One bridge runtime request. Returns it when it has to wait for the editor write queue
    /// (it is retried first on the next frame, keeping the order of later requests).
    fn handle_command(
        &mut self,
        command: crate::bridge::RuntimeRequest,
    ) -> Option<crate::bridge::RuntimeRequest> {
        if std::time::Instant::now() >= command.deadline {
            // Never executed after the caller gave up (the bridge has answered "timed out");
            // the reply says why in case it is still read.
            let _ = command.reply.send(self.expired_reply());
            return None;
        }
        if let Request::EditorView {
            command: run, play, ..
        } = &command.request
        {
            let busy = self.writes.as_ref().is_some_and(|w| w.busy().is_some());
            if (run.is_some() && busy) || (*play == Some(true) && self.writes_pending() > 0) {
                return Some(command);
            }
        }
        // Loopback screenshot: answered once the PNG is written (or the capture failed).
        if let Request::Screenshot { path, region } = &command.request {
            let queued = (|| -> Result<()> {
                let view = match region.as_deref() {
                    None | Some("window") => false,
                    Some("view") => true,
                    Some(other) => anyhow::bail!("region must be window|view, not {other}"),
                };
                anyhow::ensure!(self.renderer.is_some(), "no window to capture (headless)");
                let path = crate::screenshot::validate_path(path)?;
                self.shots.request(crate::screenshot::Request {
                    path,
                    view,
                    asked: Instant::now(),
                    reply: None,
                    overwrite: false,
                })
            })();
            match queued {
                Ok(()) => self.shots.set_reply(command.reply),
                Err(error) => {
                    let _ = command.reply.send(axiom_core::error_response(&error));
                }
            }
            return None;
        }
        let editor_view = matches!(command.request, Request::EditorView { .. });
        // Cancelling or toggling a reload watch does not depend on the revision.
        let host_only = matches!(
            command.request,
            Request::ReloadAssets { cancel: true, .. }
                | Request::ReloadAssets { watch: Some(_), .. }
        );
        if !editor_view && !host_only {
            // Runtime requests see the newest committed revision. Its background build is
            // never waited for on this thread: the request is retried first on later frames
            // (keeping the order of the ones behind it) and dropped with a diagnostic at its
            // deadline, so it never runs after the caller gave up.
            if let Err(error) = self.reload() {
                let _ = command.reply.send(axiom_core::error_response(&error));
                return None;
            }
            if self.activation.is_some() {
                return Some(command);
            }
        }
        if editor_view {
            if let Err(error) = self.reload() {
                let _ = command
                    .reply
                    .send(crate::world::request_error_response(&error));
                return None;
            }
        }
        if std::time::Instant::now() >= command.deadline {
            // `reload` reads and decodes a newly committed revision on this thread when its
            // runtime is not rebuilt in the background (Play keeps its pinned runtime, the
            // editor still follows): the deadline may have passed meanwhile.
            let _ = command.reply.send(self.expired_reply());
            return None;
        }
        let before = self.writes.as_ref().map_or(0, |w| w.next_seq);
        // Editor writes this request makes (`editor_view {command}`) are an agent's.
        self.requester = Author::Agent;
        let result = self.runtime_request(command.request);
        self.requester = Author::Human;
        self.store.set_author(Some(Author::Human));
        match result {
            Ok(response) => {
                // An editor command that queued a write answers when that write is committed
                // (or fails), as it did when commits ran on this thread.
                match self
                    .writes
                    .as_mut()
                    .and_then(|w| w.queue.back_mut().filter(|last| last.seq >= before))
                {
                    Some(last) => last.replies.push((command.reply, response)),
                    None => {
                        let _ = command.reply.send(response);
                    }
                }
            }
            Err(error) => {
                let mut response = crate::world::request_error_response(&error);
                if response["diagnostics"][0]["code"] == "activation_failed" {
                    response["requested_rev"] = serde_json::json!(self.runtime.requested_rev);
                    response["live_rev"] = serde_json::json!(self.runtime.rev);
                }
                let _ = command.reply.send(response);
            }
        }
        None
    }

    /// This frame's bridge requests (at most 32): a postponed one first, in arrival order.
    fn handle_commands(&mut self) {
        for _ in 0..32 {
            let command = match self.deferred_command.take() {
                Some(command) => command,
                None => match self.commands.try_recv() {
                    Ok(command) => command,
                    Err(_) => break,
                },
            };
            if let Some(waiting) = self.handle_command(command) {
                self.deferred_command = Some(waiting);
                break;
            }
        }
    }

    fn frame(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        // The frame profile includes write results and bridge requests handled here.
        let mut phases = FramePhases::start(Instant::now());
        // The player's file comes before the commands and steps of the first world.
        self.apply_player_settings();
        self.poll_writes(std::time::Duration::ZERO)?;
        self.handle_commands();
        let now = Instant::now();
        let elapsed = (now - self.last).as_secs_f32().min(0.1);
        self.last = now;
        self.fps_smooth = self.fps_smooth * 0.95 + elapsed.max(0.001).recip() * 0.05;
        self.ui.fps = self.fps_smooth;
        self.poll_elapsed += elapsed;
        self.gpu_alloc_elapsed += elapsed;
        if let Some(editor) = &mut self.editor {
            // Status-bar readouts: last frame's draw counters, bridge activity (two atomics),
            // and the wgpu allocator total at a low rate (its report lists every allocation).
            editor.bridge_activity = self._bridge.as_ref().map_or((0, None), Bridge::activity);
            if let Some(renderer) = &mut self.renderer {
                editor.frame_stats = renderer.stats;
                editor.post_status = renderer.post_status();
                // GPU pass timing only while the Profiler is shown (and not paused).
                let profiler = &mut editor.debug.profiler;
                profiler.gpu_timing = Some(renderer.timer.unavailable().map_or(Ok(()), Err));
                renderer.timer.set_enabled(profiler.wants());
                let finish = &mut renderer.finish;
                let unmeasured = renderer.timer.take(|frame| {
                    profiler.push_gpu(frame);
                    finish.record(frame);
                });
                profiler.gpu_dropped += unmeasured;
                if self.gpu_alloc_elapsed >= 2.0 {
                    self.gpu_alloc_elapsed = 0.0;
                    editor.gpu_alloc = renderer
                        .device
                        .generate_allocator_report()
                        .map(|r| r.total_allocated_bytes);
                    editor.vram = Some(renderer.vram.read());
                }
            }
        } else if let Some(renderer) = &mut self.renderer {
            // Without the editor Profiler, timestamps run only while AXIOM_GPU_TIMING asks for
            // the smoke result's `gpu_timing` or a render.environment.post setting is on, for
            // the pass times `observe` reports (render_post.gpu_ms).
            let play_gpu = &mut self.play_gpu;
            let clock = &mut self.gpu_clock;
            let adapter = &renderer.gpu;
            renderer
                .timer
                .set_enabled(play_gpu.is_some() || renderer.finish.settings.any());
            let finish = &mut renderer.finish;
            renderer.timer.take(|frame| {
                if let Some((sums, total, frames)) = play_gpu.as_mut() {
                    for (sum, ms) in sums.iter_mut().zip(frame.ms) {
                        *sum += f64::from(ms);
                    }
                    *total += f64::from(frame.total);
                    *frames += 1;
                    clock.get_or_insert_with(|| crate::gpu_clock::Watch::start(adapter.clone()));
                }
                finish.record(frame);
            });
        }
        // Proposals load immediately at startup / after a resolve, then follow the poll.
        let proposals_unknown = self
            .editor
            .as_ref()
            .is_some_and(|e| e.proposal_signature.is_none());
        phases.mark("writes_bridge");
        let poll = self.poll_elapsed >= 0.25;
        if poll {
            self.poll_elapsed = 0.0;
            // While editor writes are queued, each commit result moves the runtime on (after
            // the writer cached the decoded revision); polling meanwhile could race that
            // cache and decode the world here. A foreign revision then conflicts the next
            // queued write and is adopted when the queue drains.
            if self.writes_pending() == 0 {
                self.reload()?;
            }
        }
        if poll || proposals_unknown {
            if let Some(editor) = &self.editor {
                let signature = self.store.proposal_signature()?;
                if editor.proposal_signature != Some(signature) {
                    let rows = self.store.execute(Request::Proposals {
                        status: Some("pending".into()),
                        limit: Some(32),
                    })?;
                    self.editor
                        .as_mut()
                        .unwrap()
                        .set_proposals(signature, &rows["proposals"]);
                }
            }
        }
        phases.mark("poll_reload_proposals");
        let profiling = self
            .editor
            .as_ref()
            .is_some_and(|e| e.debug.profiler.wants());
        self.runtime.set_system_profiling(profiling);
        self.poll_world_watch(elapsed);
        let script_wait = self.prepare_current_shot()?;
        let mut steps = 0;
        let seconds = if self.is_headless() {
            1.0 / 60.0
        } else {
            elapsed
        };
        if self.ui.playing && !self.ui.console && (self.focused || self.is_headless()) {
            steps = self.advance(seconds);
        } else {
            self.accumulator = 0.0;
            self.tapped.clear();
            self.mouse_tapped = false;
        }
        self.refresh_live_inspect();
        if let Some(editor) = &mut self.editor {
            // Background jobs deliver results here; never waited for on this thread.
            editor.poll_jobs();
            editor.play.paused = !self.ui.playing;
            editor.play.tick = self.runtime.state.tick;
            editor.game.input = self.game_input;
            // Console / Event trace: runtime faults; events only during Play.
            editor.debug.collect(&self.runtime, editor.previewing);
            if profiling && editor.previewing {
                editor.debug.profiler.take_systems(&mut self.runtime);
            }
        }
        if self.recorder().is_some_and(|r| r.full.is_some()) {
            // A scenario budget is full: save what was recorded (Play continues).
            self.finish_recording();
        }
        self.poll_activation()?;
        self.poll_changes();
        self.poll_console_undo()?;
        self.poll_asset_reload();
        phases.mark("simulate");
        let window = self.window.as_ref().unwrap().clone();
        let mut raw = self.egui_state.as_mut().unwrap().take_egui_input(&window);
        self.pad_menu_input(&mut raw);
        let ctx = self.ctx.clone();
        let chrome = self.chrome();
        if let Some(window) = raw.screen_rect {
            self.screen = window;
            raw.screen_rect = Some(self.prepare_bars(window));
        }
        let in_tab = self.play_in_tab();
        // Play in the Game tab: the game's interface gets its own copy of this frame's input.
        let game_raw = in_tab.then(|| raw.clone());
        if in_tab && self.game_input && !self.ui.console {
            // The game has the keyboard: the editor keeps key presses for the Play shortcuts
            // and Esc, but no text and none of the keys egui uses to move focus to a widget or
            // press it (Tab, Space, Enter, arrows); nothing in the editor keeps focus meanwhile.
            raw.events.retain(|e| match e {
                egui::Event::Key { key, .. } => !matches!(
                    key,
                    egui::Key::Tab
                        | egui::Key::Space
                        | egui::Key::Enter
                        | egui::Key::ArrowUp
                        | egui::Key::ArrowDown
                        | egui::Key::ArrowLeft
                        | egui::Key::ArrowRight
                ),
                egui::Event::Text(_)
                | egui::Event::Paste(_)
                | egui::Event::Copy
                | egui::Event::Cut
                | egui::Event::Ime(_) => false,
                _ => true,
            });
            if let Some(id) = self.ctx.memory(|m| m.focused()) {
                self.ctx.memory_mut(|m| m.surrender_focus(id));
            }
        }
        let mut actions = vec![];
        let mut editor_actions = vec![];
        let mut stop = false;
        let mut toggle = false;
        let mut step = false;
        // Play Maximized: the debug overlay over the whole window.
        let overlay = if !chrome && !self.ui.bars && self.editor.as_ref().is_some_and(|e| e.overlay)
        {
            let screen = self.screen();
            self.behavior_overlay([screen.min.x, screen.min.y, screen.width(), screen.height()])
        } else {
            BehaviorOverlay::default()
        };
        let console = self.ui.console;
        let output = ctx.run(raw, |ctx| {
            if chrome {
                let editor = self.editor.as_mut().unwrap();
                editor.fps = self.ui.fps;
                editor_actions = editor.draw(ctx, &self.runtime);
                if in_tab && self.ui.bars {
                    let ui = &mut self.ui;
                    editor::play_console::show(editor, ctx, ui, 0.0, &mut actions);
                }
            } else {
                if self.editor.is_some() && !Arc::ptr_eq(&ctx.style(), &self.game_style) {
                    ctx.set_style(self.game_style.clone());
                }
                actions = self.runtime.draw_ui(ctx, &mut self.ui);
                if self.ui.bars {
                    let top = self.ui.hud_top / ctx.pixels_per_point();
                    let ui = &mut self.ui;
                    if let Some(editor) = &mut self.editor {
                        editor::play_console::show(editor, ctx, ui, top, &mut actions);
                    } else if let Some(console) = &mut self.console {
                        editor::play_console::show(console, ctx, ui, top, &mut actions);
                    }
                }
                if self.editor.is_some() && !self.ui.bars {
                    egui::Area::new(egui::Id::new("editor_stop"))
                        .anchor(egui::Align2::RIGHT_TOP, [-12.0, 12.0])
                        .order(egui::Order::Foreground)
                        .show(ctx, |ui| {
                            ui.horizontal(|ui| {
                                stop = ui.button("■ Stop Preview  F8").clicked();
                                toggle = ui
                                    .button(if self.ui.playing { "Pause" } else { "Resume" })
                                    .on_hover_text("Esc")
                                    .clicked();
                                step = ui
                                    .add_enabled(!self.ui.playing, egui::Button::new("Step"))
                                    .on_hover_text("Advance one fixed tick while paused")
                                    .clicked();
                            });
                            if let Some(editor) = self.editor.as_mut() {
                                ui.checkbox(&mut editor.overlay, "Behavior overlay");
                            }
                        });
                }
                if self.editor.is_some() {
                    // The open state machine with each agent's live state (Graphs tab).
                    if let Some(editor) = self.editor.as_mut() {
                        editor.play_graph_overlay(ctx, &self.runtime);
                    }
                    overlay.paint(ctx);
                }
            }
        });
        if console && !self.ui.console {
            // Its X was clicked: the game goes on with the pointer, as after Tab.
            self.capture();
        }
        // Clicking the game area gives it the keyboard; Esc or hiding the tab takes it back.
        if let Some(editor) = &mut self.editor {
            let capture = std::mem::take(&mut editor.game.capture_request);
            let release = std::mem::take(&mut editor.game.release_request);
            if release {
                self.set_game_input(false);
            } else if capture {
                self.set_game_input(true);
            }
        }
        // The game's interface (HUD, dialogue, prompts) inside the Game tab's game area.
        let mut game_frame: Option<(egui::Context, egui::FullOutput)> = None;
        if let (Some(game_raw), Some(editor)) = (game_raw, self.editor.as_ref()) {
            let (rect, hovered, visible) =
                (editor.game.rect, editor.game.hovered, editor.game.visible);
            let overlay_on = editor.overlay && editor.game.camera.is_none() && !self.ui.bars;
            if visible {
                let game_ctx = self
                    .game_ctx
                    .get_or_insert_with(|| {
                        let context = egui::Context::default();
                        ui::configure(&context);
                        context
                    })
                    .clone();
                // A press that started on the game keeps reaching it until released.
                let held = self.game_pointer && game_ctx.input(|i| i.pointer.any_down());
                let pointer = self.game_input || hovered || held;
                let left = self.game_pointer && !pointer;
                self.game_pointer = pointer;
                let mut input = game_raw_input(game_raw, rect, pointer, self.game_input, left);
                // The HUD keeps Play Maximized's layout, scaled into the game area.
                let scale = crate::editor::game::hud_scale(rect.size(), self.screen().size());
                crate::editor::game::scale_game_input(
                    &mut input,
                    scale,
                    self.ctx.pixels_per_point(),
                );
                let area = crate::editor::game::hud_rect(rect, scale);
                let overlay = if overlay_on {
                    self.behavior_overlay([area.min.x, area.min.y, area.width(), area.height()])
                } else {
                    BehaviorOverlay::default()
                };
                let out = game_ctx.run(input, |game| {
                    actions.extend(self.runtime.draw_ui(game, &mut self.ui));
                    overlay.paint(game);
                });
                game_frame = Some((game_ctx, out));
            } else {
                self.game_pointer = false;
            }
        }
        phases.mark("jobs_overlay_ui");
        self.egui_state
            .as_mut()
            .unwrap()
            .handle_platform_output(&window, output.platform_output.clone());
        for action in editor::coalesce(editor_actions) {
            if let Err(error) = self.editor_action(action) {
                self.editor.as_mut().unwrap().problem(&error);
                self.reload()?;
            }
        }
        if self.editor.as_ref().is_some_and(|e| e.needs_history) {
            let rows = self.store.execute(Request::History { limit: Some(64) })?;
            self.editor
                .as_mut()
                .unwrap()
                .set_history(&rows["revisions"]);
        }
        let asked = self.take_bar_commands(&mut actions);
        stop |= asked.stop;
        toggle ^= asked.toggle;
        step |= asked.step;
        if toggle {
            self.ui.playing = !self.ui.playing;
            self.capture();
        }
        if step && !self.ui.playing {
            self.play_step();
        }
        if stop {
            self.editor_play(false)?;
        }
        if self.quit {
            event_loop.exit();
            return Ok(());
        }
        if let Some(config) = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        {
            // What egui gave runs first and can replace the game (Restart): the HUD's waits for
            // the next frame, which checks it against what is there then.
            if actions.is_empty() {
                actions.extend(self.take_hud_action(config, window.scale_factor() as f32));
            }
            if actions.is_empty() {
                let scale = window.scale_factor() as f32;
                actions.extend(self.take_plugin_action(config, scale));
            }
        }
        let mut actions = std::collections::VecDeque::from(actions);
        let mut asked = 0;
        loop {
            let Some(action) = actions.pop_front() else {
                // Each on what the actions before it left: what the pointer did on the HUDs'
                // areas, then what the HUDs do by themselves.
                let config = self.renderer.as_ref().map(|r| &r.config);
                let Some(size) = config.map(|c| [c.width, c.height]).filter(|_| asked < 2) else {
                    break;
                };
                let scale = window.scale_factor() as f32;
                actions.extend(if asked == 0 {
                    self.plugin_area_frame(size, scale)
                } else {
                    self.plugin_hud_frame(size, scale, elapsed)
                });
                asked += 1;
                continue;
            };
            match action {
                Action::Gameplay(command) => {
                    let result = self.runtime.command(&command);
                    self.record_command(&command, &result);
                    if let Err(e) = result {
                        self.ui.output.push(format!("ERROR {e:#}"));
                    }
                }
                Action::Save | Action::Load => {
                    let request = if matches!(action, Action::Save) {
                        Request::Save {
                            slot: "quick".into(),
                        }
                    } else {
                        Request::Load {
                            slot: "quick".into(),
                        }
                    };
                    let result = self.runtime_request(request);
                    self.ui.output.push(match result {
                        Ok(v) => v.to_string(),
                        Err(e) => format!("ERROR {e:#}"),
                    });
                }
                Action::Start | Action::Resume => {
                    self.ui.playing = true;
                    self.ui.console = false;
                }
                Action::Pause => {
                    self.ui.playing = false;
                    self.capture();
                }
                Action::Restart => {
                    // A restart replaces the recorded runtime: the recording ends here.
                    self.finish_recording();
                    let (rev, world) = if self.editor.is_some() {
                        (self.runtime.rev, self.runtime.state.compiled.source.clone())
                    } else {
                        self.store.current()?
                    };
                    let replacement = self.prepare_runtime(world, rev);
                    match replacement {
                        Ok(next) => {
                            self.change_runtime(next);
                            self.ui.playing = true;
                            self.ui.console = false;
                        }
                        Err(error) => self.ui.output.push(format!("RESTART FAILED: {error:#}")),
                    }
                }
                // In the editor the game's Exit ends Play, not the editor.
                Action::Quit if self.editor.is_some() => {
                    // The rest of this batch was meant for the game that just ended.
                    self.editor_play(false)?;
                    break;
                }
                Action::Quit => event_loop.exit(),
                // A shipped game has no console; nothing may author through it.
                Action::Apply(_) if self.ui.player => {}
                Action::Apply(command) => match parse_request(&command) {
                    Ok(request)
                        if Self::console_undo_target_rev(&request).is_some()
                            && !matches!(&request, Request::Execute { request_id, .. } if self.store.has_durable_receipt(request_id)) =>
                    {
                        let rev = Self::console_undo_target_rev(&request).unwrap();
                        let cold_world = self
                            .store
                            .revision_json(rev)
                            .and_then(|raw| self.store.registry.decode(serde_json::from_str(&raw)?))
                            .ok()
                            .filter(axiom_core::has_unverified_env_paths);
                        if let Some(world) = cold_world {
                            if self.console_undo.is_some()
                                || self
                                    .console_undo_busy
                                    .load(std::sync::atomic::Ordering::Acquire)
                            {
                                self.ui.output.push(
                                    "ERROR  undo package validation is already running".into(),
                                );
                            } else {
                                let reg = self.store.registry.clone();
                                let busy = self.console_undo_busy.clone();
                                busy.store(true, std::sync::atomic::Ordering::Release);
                                struct BusyGuard(Arc<std::sync::atomic::AtomicBool>);
                                impl Drop for BusyGuard {
                                    fn drop(&mut self) {
                                        self.0.store(false, std::sync::atomic::Ordering::Release);
                                    }
                                }
                                match crate::jobs::Job::spawn(
                                    "undo_validate",
                                    format!("undo rev {rev}"),
                                    std::time::Duration::from_secs(30),
                                    move |_| {
                                        let _guard = BusyGuard(busy);
                                        axiom_core::validate_undo_env_paths_with_registry(
                                            &world, &reg,
                                        )
                                    },
                                ) {
                                    Ok(job) => {
                                        self.console_undo = Some((request, job));
                                        self.ui.output.push(format!(
                                            "VALIDATING package assets for undo rev {rev}..."
                                        ));
                                    }
                                    Err(e) => {
                                        self.console_undo_busy
                                            .store(false, std::sync::atomic::Ordering::Release);
                                        self.ui.output.push(format!("ERROR  {e:#}"));
                                    }
                                }
                            }
                        } else {
                            match self.store.execute(request) {
                                Ok(v) => self.ui.output.push(v.to_string()),
                                Err(e) => self.ui.output.push(format!("ERROR  {e:#}")),
                            }
                            self.reload()?;
                        }
                    }
                    Ok(request) => {
                        let response = if matches!(request, Request::Observe {}) {
                            Ok(
                                serde_json::json!({"ok":true,"runtime":true,"observation":self.observation()}),
                            )
                        } else if let Request::ObserveDelta {
                            cursor,
                            fields,
                            trace_limit,
                            max_bytes,
                        } = request
                        {
                            let snapshot = serde_json::json!(self.observation());
                            self.history.observe(
                                &snapshot,
                                cursor.as_deref(),
                                &fields,
                                trace_limit,
                                max_bytes,
                            )
                        } else if request.is_runtime() {
                            self.runtime_request(request)
                        } else {
                            self.store.execute(request)
                        };
                        self.ui.output.push(match response {
                            Ok(v) => v.to_string(),
                            Err(e) => format!("ERROR  {e:#}"),
                        });
                        self.reload()?;
                    }
                    Err(e) => self.ui.output.push(format!("ERROR  {e:#}")),
                },
            }
        }
        if let Some(editor) = &mut self.editor {
            // The game's output lines since the last frame go to the Console.
            let seen = editor.debug.game_output_seen.min(self.ui.output.len());
            if seen < self.ui.output.len() {
                editor
                    .debug
                    .game_output(&self.ui.output[seen..], self.runtime.state.tick);
            }
        }
        if self.ui.output.len() > 32 {
            self.ui.output.drain(..self.ui.output.len() - 32);
        }
        if let Some(editor) = &mut self.editor {
            editor.debug.game_output_seen = self.ui.output.len();
        }
        self.capture();
        if self.captured && self.play_in_tab() {
            // Windows has no Locked grab (Confined instead): keep the hidden cursor on the game
            // area so it can never click an editor widget it cannot see.
            if let (Some(window), Some(editor)) = (&self.window, &self.editor) {
                let rect = editor.game.rect;
                if rect.is_positive() {
                    let at = rect.center() * self.ctx.pixels_per_point();
                    let _ = window.set_cursor_position(winit::dpi::PhysicalPosition::new(
                        at.x as f64,
                        at.y as f64,
                    ));
                }
            }
        }
        self.audio.update(
            &self.runtime.state.audio,
            &self.runtime.runtime_session,
            self.ui.playing && !self.editing() && !self.ui.console,
            self.runtime
                .system::<crate::spatial_audio::AudioSpatialSystem>(),
        );
        if self.activation.is_some() {
            // Spend what is left of this frame's budget (minus a margin for extraction and
            // submission) waiting for a background build, so small revisions go live in the
            // frame that noticed them, as the old synchronous path did.
            let left = std::time::Duration::from_millis(12).saturating_sub(now.elapsed());
            self.poll_activation_within(left)?;
        }
        self.frames += 1;
        let final_frame = self.options.smoke_frames.is_some_and(|n| self.frames >= n);
        phases.mark("actions_history_audio");
        self.runtime.before_frame(seconds);
        let screen = self.screen();
        let frame = if self.chrome() {
            self.editor
                .as_ref()
                .unwrap()
                .render_frame(&mut self.runtime, screen)
        } else {
            self.runtime.render_frame()
        };
        phases.mark("extract");
        let look = matches!(script_wait, Some((crate::snapshot::Wait::Settled, _)))
            .then(|| crate::snapshot::look(&frame));
        // Of the world itself: a system may hide in the frame that a weight still fades.
        let fading = self.runtime.lightmaps.fading();
        let mut script_capture: Option<(String, PathBuf, u32, Option<bool>)> = None;
        if let (Some((_, frames)), Some(run), Some(st)) = (
            script_wait,
            self.options.camera_script.as_ref(),
            self.script_state.as_mut(),
        ) {
            st.shot_frames += 1;
            let settled = look.map(|look| st.settling.settled(look, fading));
            if st.shot_frames >= frames || settled == Some(true) {
                if let Some(shot) = run.script.shots.get(st.shot_index) {
                    let out = run.shot_output_path(shot);
                    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    script_capture = Some((shot.name.clone(), out, st.shot_frames, settled));
                }
            }
        }
        // Only the final `--smoke-frames` frame or a ready camera-script shot reads back synchronously.
        let mut capture_path = if let Some((_, ref path, ..)) = script_capture {
            Some(path.as_path())
        } else if final_frame {
            self.options.screenshot.as_deref()
        } else {
            None
        }
        .map(std::path::Path::to_path_buf);
        let (game_ctx, mut game_output) = game_frame.unzip();
        if !self.play_in_tab() {
            // Play stopped during this frame: upload / free its textures, draw nothing.
            if let Some(out) = &mut game_output {
                out.shapes.clear();
            }
        }
        // On-demand screenshots (loopback `screenshot`, editor `view.screenshot`) and the
        // editor Scene view display mode (view state, not content). The renderer maps the
        // grabbed frame asynchronously; it is handed over on a later frame (never waited for)
        // to the request that asked for it (`grab_owner`), so a capture never gets a frame
        // recorded before it was requested. One read-back at a time, the loopback first.
        self.shots.poll();
        let ppp = ctx.pixels_per_point();
        let take_started = Instant::now();
        if let Some(grabbed) = self.renderer.as_mut().unwrap().take_grab() {
            eprintln!(
                "screenshot: frame handed over in {:.2} ms on the main thread",
                take_started.elapsed().as_secs_f64() * 1000.0
            );
            match self.grab_owner.take() {
                Some(GrabOwner::Loopback { id, region, ppp }) => {
                    let crop = grabbed
                        .as_ref()
                        .ok()
                        .zip(region)
                        .map(|(f, r)| crate::screenshot::physical(r, ppp, f.width, f.height));
                    self.shots.grabbed(id, grabbed, crop);
                }
                Some(GrabOwner::Editor { id }) => {
                    if let Some(editor) = &mut self.editor {
                        editor.grabbed(id, grabbed, ppp);
                    }
                }
                None => {}
            }
        }
        let in_flight = self.renderer.as_ref().unwrap().grab_in_flight();
        if self.grab_owner.is_none() && !in_flight {
            // The crop region of a loopback `view` capture is taken now, at request time.
            self.grab_owner = if let Some(id) = self.shots.pending_id() {
                Some(GrabOwner::Loopback {
                    id,
                    region: self
                        .editor
                        .as_ref()
                        .filter(|_| self.shots.view())
                        .and_then(|e| e.capture_region()),
                    ppp,
                })
            } else {
                self.editor
                    .as_ref()
                    .and_then(|e| e.pending_grab())
                    .map(|id| GrabOwner::Editor { id })
            };
            self.renderer.as_mut().unwrap().grab = self.grab_owner.is_some();
        }
        self.renderer.as_mut().unwrap().unlit_view =
            self.editor.as_ref().and_then(|e| e.unlit_view());
        // The picture of this frame has what its steps and commands asked for.
        self.apply_player_settings();
        // egui's pass of this frame left the HUD out, so when the HUD turns out not to draw, the
        // captures wait for the next frame. This one is still rendered: egui's texture updates
        // are in it.
        let mut retake = false;
        let mut held_grab = false;
        if self.play_bars.is_some() {
            let config = &self.renderer.as_ref().unwrap().config;
            let (width, height) = (config.width, config.height);
            let scale = window.scale_factor() as f32;
            if let Err(error) = self.prepare_play_bars(width, height, scale) {
                self.drop_play_bars(&error);
                retake = capture_path.take().is_some();
                held_grab = std::mem::take(&mut self.renderer.as_mut().unwrap().grab);
            }
        }
        if self.content_hud.is_some() {
            let config = &self.renderer.as_ref().unwrap().config;
            let (width, height) = (config.width, config.height);
            let scale = window.scale_factor() as f32;
            if let Err(error) = self.prepare_content_hud(width, height, scale) {
                self.drop_content_hud(&error);
                retake |= capture_path.take().is_some();
                held_grab |= std::mem::take(&mut self.renderer.as_mut().unwrap().grab);
            }
        }
        if self.plugin_huds.is_some() {
            let config = &self.renderer.as_ref().unwrap().config;
            let (width, height) = (config.width, config.height);
            let scale = window.scale_factor() as f32;
            if let Err(error) = self.prepare_plugin_huds(width, height, scale) {
                self.drop_plugin_huds(&error);
                retake |= capture_path.take().is_some();
                held_grab |= std::mem::take(&mut self.renderer.as_mut().unwrap().grab);
            }
        }
        let capturing = capture_path.is_some();
        let hud_scale = (self.hud_place).map_or(window.scale_factor() as f32, |p| p.scale);
        let render_started = Instant::now();
        let rendered = self.renderer.as_mut().unwrap().render_with_overlay(
            &frame,
            &ctx,
            output,
            game_ctx.as_ref().zip(game_output),
            match (&mut self.editor, &mut self.console) {
                (Some(editor), _) => Some(&mut editor.panels),
                (None, console) => console.as_mut().map(|console| &mut console.panels),
            },
            self.play_bars
                .as_mut()
                .map(|bars| (&mut bars.huds, hud_scale, f64::from(elapsed) * 1000.0)),
            self.plugin_huds
                .as_mut()
                .map(|huds| (huds, hud_scale, f64::from(elapsed) * 1000.0)),
            self.content_hud.as_mut().map(|hud| (hud, hud_scale)),
            match (&mut self.ui_host, &mut self.bars) {
                (Some(host), _) => Some(crate::render::Overlay::Readout(
                    host,
                    window.scale_factor() as f32,
                    f64::from(elapsed) * 1000.0,
                )),
                (None, Some(bars)) => Some(crate::render::Overlay::Bars(
                    bars,
                    f64::from(elapsed) * 1000.0,
                )),
                (None, None) => None,
            },
            capture_path.as_deref(),
        )?;
        self.renderer.as_mut().unwrap().grab |= held_grab;
        if !in_flight && self.renderer.as_ref().unwrap().grab_in_flight() {
            // The whole frame (normal rendering + recording the copy), once per screenshot.
            eprintln!(
                "screenshot: grab frame rendered in {:.1} ms (no GPU wait)",
                render_started.elapsed().as_secs_f64() * 1000.0
            );
        }
        if !rendered {
            self.frames -= 1;
            return Ok(());
        }
        if let Some(error) = self.content_hud.as_mut().and_then(|hud| hud.take_failure()) {
            self.drop_content_hud(&error);
            retake |= capturing;
        }
        let console = self.console.as_mut().and_then(|c| c.take_failure());
        let failure = self.play_bars.as_mut().and_then(|b| b.huds.take_failure());
        let failure = failure.or(console);
        if let Some(error) = failure {
            self.drop_play_bars(&error);
            retake |= capturing;
        }
        if let Some(error) = self.plugin_huds.as_mut().and_then(|h| h.take_failure()) {
            self.drop_plugin_huds(&error);
            retake |= capturing;
        }
        if let Some(editor) = &mut self.editor {
            if let Some(error) = editor.panels.take_failure() {
                editor.problem(&error);
                retake |= capturing;
            }
        }
        if let Some(error) = self.bars.as_mut().and_then(|bars| bars.take_failure()) {
            self.drop_bars(&error);
            retake |= capturing;
        }
        if retake {
            self.frames -= 1;
            return Ok(());
        }
        if let (Some(look), Some(st), Some(renderer)) =
            (look, &mut self.script_state, &self.renderer)
        {
            st.settling.drawn(look, renderer.settling() || fading);
        }
        if let Some(host) = &mut self.ui_host {
            // The readout shows wall-clock time between presents, not the capped simulation
            // step.
            host.presented(Instant::now());
        }
        phases.mark("render_present");
        let acquire = self.renderer.as_ref().unwrap().last_acquire;
        phases.note(
            "render_present_acquire_wait",
            acquire.as_secs_f64() * 1000.0,
        );
        // A background build usually completes while this frame waits for the swapchain;
        // adopting here instead of next frame saves one frame of edit -> live latency.
        self.poll_activation()?;
        self.poll_changes();
        // Likewise a commit that finished during the present.
        self.poll_writes(std::time::Duration::ZERO)?;
        self.sync_player_settings();
        let mut obs = self.observation();
        obs.fps = self.fps_smooth;
        obs.frame_ms_cpu = now.elapsed().as_secs_f32() * 1000.0;
        obs.gpu = self.ui.gpu.clone();
        obs.metrics.insert(crate::bridge::READY.into(), true.into());
        if let Ok(mut value) = self.observation.write() {
            *value = obs.clone();
        }
        phases.mark("observation");
        if profiling {
            if let Some(editor) = &mut self.editor {
                editor
                    .debug
                    .profiler
                    .push_frame(phases.marked(), ms(phases.started), steps);
            }
        }
        if let Some(slow) = phases.finish() {
            self.slow_frames += 1;
            self.last_slow_frame = Some(slow);
        }
        if let Some((shot_name, shot_out, waited, settled)) = script_capture {
            let (lights_local, lights_dropped) = self
                .renderer
                .as_ref()
                .map_or((0, 0), |r| r.local_light_counts());
            let done = if let (Some(run), Some(st)) = (
                self.options.camera_script.as_ref(),
                self.script_state.as_mut(),
            ) {
                st.results.push(crate::snapshot::ShotResult {
                    name: shot_name,
                    out: shot_out,
                    frames_waited: waited,
                    settled,
                    lights_local,
                    lights_dropped,
                });
                st.shot_index += 1;
                st.configured = false;
                st.shot_frames = 0;
                st.shot_index >= run.script.shots.len()
            } else {
                true
            };
            if done {
                let results = self
                    .script_state
                    .as_ref()
                    .map(|s| s.results.clone())
                    .unwrap_or_default();
                let gpu_memory = self
                    .renderer
                    .as_ref()
                    .map(|r| crate::measure::gpu_memory(&r.device));
                let summary = serde_json::json!({
                    "ok": true,
                    "frames": self.frames,
                    "gpu": self.ui.gpu,
                    "gpu_memory": gpu_memory,
                    "process_memory": crate::measure::process_memory(),
                    "shots": results,
                });
                println!("{summary}");
                event_loop.exit();
            }
        } else if final_frame {
            if let Some(path) = &self.options.screenshot {
                let json_path = path.with_extension("json");
                std::fs::write(json_path, serde_json::to_string_pretty(&obs)?)?;
            }
            let gpu_memory = self
                .renderer
                .as_ref()
                .map(|r| crate::measure::gpu_memory(&r.device));
            let mut result = serde_json::json!({"ok":true,"frames":self.frames,"gpu":self.ui.gpu,"gpu_memory":gpu_memory,"process_memory":crate::measure::process_memory(),"observation":obs,"screenshot":self.options.screenshot});
            if let Some((sums, total, frames)) = &self.play_gpu {
                let n = (*frames).max(1) as f64;
                let unavailable = self.renderer.as_ref().and_then(|r| r.timer.unavailable());
                result["gpu_timing"] = serde_json::json!({
                    "frames": frames,
                    "unavailable": unavailable,
                    "clock": self.gpu_clock.as_ref().map(|c| c.report()),
                    "total_mean_ms": total / n,
                    "mean_ms": crate::gpu_timing::Section::ALL
                        .iter()
                        .map(|s| (s.name().to_owned(), serde_json::json!(sums[*s as usize] / n)))
                        .collect::<serde_json::Map<_, _>>(),
                });
            }
            println!("{result}");
            event_loop.exit();
        }
        Ok(())
    }
}

/// Brings `hud` (if any) up to date with the game of `runtime` and the session state of `ui`
/// for a window of `size` physical pixels at `scale`.
/// A picture is of the size that was asked for or there is none.
fn fits_window(asked: (u32, u32), got: (u32, u32)) -> Result<()> {
    anyhow::ensure!(
        asked == got,
        "the picture was to be {}x{} pixels, but the system allows a window of {}x{}: ask for a size that fits the screen",
        asked.0,
        asked.1,
        got.0,
        got.1
    );
    Ok(())
}

fn open_window(
    event_loop: &ActiveEventLoop,
    options: &RunOptions,
    world_title: &str,
) -> Result<(Arc<Window>, Renderer)> {
    let size = event_loop
        .primary_monitor()
        .map(|monitor| {
            let screen = monitor.size().to_logical::<f64>(monitor.scale_factor());
            winit::dpi::LogicalSize::new(
                (screen.width * 0.94).clamp(960.0, 1440.0),
                (screen.height * 0.88).clamp(600.0, 900.0),
            )
        })
        .unwrap_or(winit::dpi::LogicalSize::new(1280.0, 800.0));
    // QA captures at an exact size: AXIOM_WINDOW_SIZE=1920x1080 (physical pixels).
    let exact = options.window_size.or_else(|| {
        std::env::var("AXIOM_WINDOW_SIZE")
            .ok()
            .and_then(|v| {
                let (w, h) = v.split_once('x')?;
                Some((w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?))
            })
            .filter(|&(w, h)| (640..=7680).contains(&w) && (480..=4320).contains(&h))
    });
    let size: winit::dpi::Size = match exact {
        Some((w, h)) => winit::dpi::PhysicalSize::new(w, h).into(),
        None => size.into(),
    };
    let headless = options.is_headless();
    // The smallest a person can make it; a picture may be smaller.
    let smallest = winit::dpi::LogicalSize::new(960.0, 600.0);
    let smallest = (!(headless && exact.is_some())).then_some(smallest.into());
    let mut attributes = Window::default_attributes();
    attributes.min_inner_size = smallest;
    let window = Arc::new(
        event_loop.create_window(
            attributes
                .with_title(match &options.mode {
                    RunMode::Play {
                        player: Some(title),
                    } => title.clone(),
                    _ => format!(
                        "AXIOM{} / {}",
                        if matches!(&options.mode, RunMode::Editor { .. }) {
                            " Editor"
                        } else {
                            ""
                        },
                        world_title
                    ),
                })
                .with_window_icon(crate::branding::window_icon())
                .with_inner_size(size)
                .with_visible(!headless),
        )?,
    );
    if let Some(exact) = options.window_size.filter(|_| headless) {
        fits_window(exact, window.inner_size().into())?;
    }
    let mut renderer = pollster::block_on(Renderer::new(window.clone()))?;
    renderer.wait_post_build = headless;
    renderer.set_texture_cache(options.db.with_extension("textures"));
    Ok((window, renderer))
}

impl App {
    fn attach_window(&mut self, window: Arc<Window>, mut renderer: Renderer) -> Result<()> {
        let headless = self.is_headless();
        renderer.prepare_shaders(self.runtime.shaders())?;
        if let Some(editor) = &mut self.editor {
            // Asset thumbnails render off-screen on this device (from their worker).
            editor.set_gpu(renderer.device.clone(), renderer.queue.clone());
        }
        // Interactive window: revisions activate in the background from now on.
        self.background_activation = true;
        self.ui.gpu = renderer.gpu.clone();
        self.egui_state = Some(egui_winit::State::new(
            self.ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            None,
        ));
        // A development Play window (not the editor, not a shipped player, not a headless
        // capture) shows the Axiom UI frame-rate readout, on a surface it can draw on (a
        // window without an 8-bit RGBA/BGRA surface goes without it rather than failing
        // every frame).
        if self.editor.is_none()
            && !self.ui.player
            && !self.options.hide_fps
            && !headless
            && crate::ui_host::UiHost::draws_on(renderer.config.format)
        {
            let size = window.inner_size();
            let mut host = crate::ui_host::UiHost::fps_hud()?;
            host.layout(size.width, size.height, window.scale_factor() as f32)?;
            self.ui_host = Some(host);
        }
        // Axiom UI draws the game's interface, in the editor's Play too.
        if crate::ui_host::UiHost::draws_on(renderer.config.format) {
            let hud = crate::content_hud::ContentHud::new();
            self.plugin_huds = Some(crate::plugin_hud::PluginHuds::with_fonts(hud.fonts()));
            if let Some(editor) = &mut self.editor {
                editor.panels = editor::panel::Panels::with_fonts(hud.fonts());
                let scale = window.scale_factor() as f32;
                self.bars = Some(editor::bars::Bars::new(hud.fonts(), scale)?);
            } else {
                self.console = Some(editor::play_console::Console::new(hud.fonts()));
            }
            self.play_bars = Some(crate::play_bars::PlayBars::new(hud.fonts()));
            self.ui.bars = true;
            self.content_hud = Some(hud);
            self.ui.content_hud = true;
            self.ui.plugin_hud = true;
        }
        if !headless {
            let size = window.inner_size();
            if (size.width, size.height) != (renderer.config.width, renderer.config.height) {
                renderer.resize(size);
            }
            self.focused = window.has_focus();
        }
        self.window = Some(window);
        self.renderer = Some(renderer);
        self.last = Instant::now();
        self.capture();
        Ok(())
    }

    fn enable_host(&mut self) -> Result<()> {
        self.gamepads = crate::gamepad::Gamepads::new(true);
        if self.editor.is_some() {
            self.enable_writer(None)?;
        }
        Ok(())
    }

    fn finish(mut self, ran: Result<(), winit::error::EventLoopError>) -> Result<()> {
        self.close_settings(std::time::Duration::from_secs(2));
        // A scenario still being recorded, or one Stop handed to its writer job, is written now.
        self.close_recording(std::time::Duration::from_secs(10));
        // Edits submitted before the window closed are committed (or reported) before exit.
        let flushed = self.close_writes(crate::writer::SHUTDOWN_FLUSH);
        ran?;
        if let Some(error) = self.error {
            return Err(error);
        }
        flushed
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let result = (|| -> Result<()> {
            let (window, renderer) = open_window(
                event_loop,
                &self.options,
                &self.runtime.state.compiled.source.title,
            )?;
            self.attach_window(window, renderer)
        })();
        if let Err(e) = result {
            self.error = Some(e);
            event_loop.exit();
        }
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        self.ui_host_window(&event);
        let route = self.bars_event(&event);
        if route != editor::bars::Route::Pass {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
        let taken = route == editor::bars::Route::Take;
        if let WindowEvent::CursorMoved { device_id, .. } = &event {
            // Under an open menu nothing is hovered.
            if taken && !std::mem::replace(&mut self.bars_cursor.1, taken) {
                let left = WindowEvent::CursorLeft {
                    device_id: *device_id,
                };
                self.ui_host_window(&left);
                if let (Some(egui), Some(window)) = (&mut self.egui_state, &self.window) {
                    let _ = egui.on_window_event(window, &left);
                }
            }
            self.bars_cursor.1 = taken;
        }
        if taken {
            if let WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } = &event
            {
                self.yield_press_to_others();
            }
            return;
        }
        // `about_to_wait` asks for the next frame, when it is due.
        if self.ui_host_pointer(&event) {
            return;
        }
        // Enter on a focused button of a system's HUD is not also the host's (which resumes).
        let mut plugin_key = false;
        let hud_took = match &event {
            WindowEvent::MouseWheel { delta, .. } => self.content_hud_wheel(*delta),
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } if event.state == ElementState::Pressed => match event.physical_key {
                PhysicalKey::Code(key) => {
                    let (synthetic, repeat) = (*is_synthetic, event.repeat);
                    self.content_hud_key(key, synthetic, repeat) || {
                        plugin_key = self.plugin_hud_key(key, synthetic, repeat);
                        plugin_key
                    }
                }
                _ => false,
            },
            _ => false,
        };
        let consumed = if route == editor::bars::Route::Share {
            // egui draws nothing under the bars: a press there ends an edit or closes a pop-up.
            if let (Some(egui), Some(window)) = (&mut self.egui_state, &self.window) {
                let _ = egui.on_window_event(window, &event);
            }
            true
        } else if hud_took {
            true
        } else if let (Some(egui), Some(window)) = (&mut self.egui_state, &self.window) {
            egui.on_window_event(window, &event).consumed
        } else {
            false
        };
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(window) = &self.window {
                    let size = window.inner_size();
                    self.cursor = [
                        (position.x as f32 / size.width.max(1) as f32).clamp(0.0, 1.0),
                        (position.y as f32 / size.height.max(1) as f32).clamp(0.0, 1.0),
                    ];
                }
                self.camera_pointer_move([position.x, position.y], consumed);
                if self.ui.playing && !self.ui.console && !self.captured {
                    self.screen_pointer(crate::world::PointerKind::Move);
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.orbit_drag = false;
                self.pointer_px = None;
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                if self.ui.playing
                    && !self.ui.console
                    && !self.captured
                    && self.pointer_to_game(consumed)
                {
                    self.screen_pointer(crate::world::PointerKind::SecondaryDown);
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Middle,
                ..
            } => self.camera_pointer_button(state == ElementState::Pressed, consumed),
            WindowEvent::MouseWheel { delta, .. } => {
                let notches = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(p) => p.y as f32 / 50.0,
                };
                self.camera_pointer_wheel(notches, consumed);
            }
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.renderer {
                    r.resize(size);
                }
            }
            WindowEvent::Focused(value) => self.window_focus(value),
            WindowEvent::ModifiersChanged(held) => self.modifiers = held.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(key) = event.physical_key {
                    let down = event.state == ElementState::Pressed;
                    if self.editing() {
                        return;
                    }
                    if self.play_in_tab() {
                        // Keys reach the game only while it has the input. Esc never does: the
                        // editor's pass takes the input back on it (and, seeing the game had
                        // it, does not also run Esc's own shortcut).
                        if !self.game_input || key == KeyCode::Escape {
                            return;
                        }
                        self.key(key, down);
                        return;
                    }
                    if down && !event.repeat {
                        if key == KeyCode::F2 && !self.ui.player {
                            let ov = self.runtime.debug_overlay_mut();
                            ov.shading = ov.shading.next();
                            let label = ov.shading.label();
                            self.ui.output.push(format!("DEBUG  shading={label}"));
                            return;
                        }
                        if key == KeyCode::F3 && !self.ui.player {
                            let ov = self.runtime.debug_overlay_mut();
                            let next = !(ov.colliders || ov.walkable || ov.zones);
                            ov.colliders = next;
                            ov.walkable = next;
                            ov.zones = next;
                            ov.waypoints = next;
                            self.ui
                                .output
                                .push(format!("DEBUG  colliders/walkable/zones={next}"));
                            return;
                        }
                        if key == KeyCode::F4 && !self.ui.player {
                            let ov = self.runtime.debug_overlay_mut();
                            ov.lights = !ov.lights;
                            let on = ov.lights;
                            self.ui.output.push(format!("DEBUG  light_gizmos={on}"));
                            return;
                        }
                        if key == KeyCode::F8 && self.editor.is_some() {
                            if let Err(error) = self.editor_play(false) {
                                self.ui.output.push(format!("STOP FAILED: {error:#}"));
                            }
                            return;
                        }
                        if key == KeyCode::Escape {
                            if self.ui.console {
                                self.ui.console = false;
                            } else if !self.toggle_escape_page() {
                                // No escape page in the document: Esc pauses the host.
                                self.ui.playing = !self.ui.playing;
                            }
                            self.capture();
                        }
                        if key == KeyCode::Tab && !self.ui.player {
                            self.ui.console = !self.ui.console;
                            self.capture();
                        }
                        let resumes = key == KeyCode::Enter && !plugin_key;
                        if resumes && !self.ui.playing && !self.ui.console {
                            self.ui.playing = true;
                            self.capture();
                        }
                    }
                    self.key(key, down);
                    if hud_took {
                        self.tapped.remove(&key);
                    }
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                let to_game = self.pointer_to_game(consumed);
                if self.ui.playing
                    && !self.ui.console
                    && !self.captured
                    && (to_game || state == ElementState::Released)
                {
                    self.screen_pointer(if state == ElementState::Pressed {
                        crate::world::PointerKind::PrimaryDown
                    } else {
                        crate::world::PointerKind::PrimaryUp
                    });
                }
                if state == ElementState::Released {
                    self.mouse_down = false;
                } else if self.ui.playing
                    && !self.ui.console
                    && ((self.captured && !self.play_in_tab()) || to_game)
                {
                    self.mouse_down = true;
                    self.mouse_tapped = self.takes_taps();
                }
            }
            WindowEvent::RedrawRequested if !self.is_headless() => {
                if let Err(e) = self.frame(event_loop) {
                    self.error = Some(e);
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }
    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: winit::event::DeviceId,
        event: DeviceEvent,
    ) {
        if self.captured {
            if let DeviceEvent::MouseMotion { delta } = event {
                self.mouse_look(delta.0 as f32, delta.1 as f32);
            }
        }
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if event_loop.exiting() {
            return;
        }
        // Windows suppresses WM_PAINT for invisible windows. Drive GPU QA explicitly.
        if self.is_headless() && self.renderer.is_some() {
            if let Err(error) = self.frame(event_loop) {
                self.error = Some(error);
                event_loop.exit();
            }
        } else if let Some(window) = &self.window {
            // The editor draws as fast as the screen shows it: the limit is the player's.
            let limit = match self.editor {
                Some(_) => None,
                None => self.runtime.player_settings().0.frame_limit(),
            };
            if let Some(limit) = limit {
                let now = Instant::now();
                let Some(next) = next_frame(self.frame_due, now, limit) else {
                    event_loop.set_control_flow(ControlFlow::WaitUntil(self.frame_due));
                    return;
                };
                self.frame_due = next;
            }
            event_loop.set_control_flow(ControlFlow::Poll);
            window.request_redraw();
        }
    }
}

/// When the frame after the one that starts now may start, or `None` when it is not `due` yet.
/// A frame that is a little late does not delay the ones after it.
fn next_frame(due: Instant, now: Instant, limit: std::time::Duration) -> Option<Instant> {
    (now >= due).then(|| {
        let next = due + limit;
        if next > now {
            next
        } else {
            now + limit
        }
    })
}

/// The winit fullscreen state for the player's `display.mode` (plan S3). Exclusive fullscreen
/// takes the current monitor's largest mode at its highest refresh rate, or borderless when the
/// monitor lists no modes.
fn fullscreen_for(
    window: &Window,
    mode: axiom_core::settings::DisplayMode,
) -> Option<winit::window::Fullscreen> {
    use axiom_core::settings::DisplayMode;
    use winit::window::Fullscreen;
    match mode {
        DisplayMode::Window => None,
        DisplayMode::Borderless => Some(Fullscreen::Borderless(None)),
        DisplayMode::Fullscreen => Some(
            window
                .current_monitor()
                .and_then(|m| {
                    m.video_modes().max_by_key(|v| {
                        let s = v.size();
                        (
                            u64::from(s.width) * u64::from(s.height),
                            v.refresh_rate_millihertz(),
                        )
                    })
                })
                .map(Fullscreen::Exclusive)
                .unwrap_or(Fullscreen::Borderless(None)),
        ),
    }
}

#[cfg(test)]
mod play_bars_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use axiom_core::Edit;
    use serde_json::{json, Value};

    #[test]
    fn frames_keep_the_distance_of_the_limit() {
        let ms = std::time::Duration::from_millis;
        let start = Instant::now();
        let at = |n: u64| start + ms(n);
        assert_eq!(next_frame(at(33), at(20), ms(33)), None, "not yet");
        assert_eq!(next_frame(at(33), at(33), ms(33)), Some(at(66)));
        assert_eq!(
            next_frame(at(33), at(40), ms(33)),
            Some(at(66)),
            "a bit late"
        );
        assert_eq!(
            next_frame(at(33), at(500), ms(33)),
            Some(at(533)),
            "no burst"
        );
    }

    /// Editor Play starts with the player's settings, and what the game changes stays after Stop.
    #[test]
    fn play_and_stop_keep_the_players_settings() {
        let mut app = editor_app_with(World::empty("settings"));
        let mut settings = *app.runtime.player_settings().0;
        settings.master = 0.3;
        app.runtime.restore_player_settings(settings);
        let queue = |app: &mut App, music: f64| {
            let state = &mut app.runtime.state;
            state.queue_setting("audio.music", json!(music)).unwrap();
        };
        queue(&mut app, 0.7);
        app.editor_play(true).unwrap();
        settings.music = 0.7;
        assert_eq!(app.runtime.player_settings(), (&settings, 2));
        queue(&mut app, 0.2);
        app.editor_play(false).unwrap();
        settings.music = 0.2;
        assert_eq!(app.runtime.player_settings(), (&settings, 3));
        // What the editor's world asked for before Play is done, not still waiting.
        app.runtime.apply_queued_settings();
        assert_eq!(app.runtime.player_settings(), (&settings, 3));
    }

    /// Two worlds have the same count of changes and other settings.
    #[test]
    fn another_world_brings_its_own_settings() {
        let world = |id: &str, music: f64| {
            let mut world = World::empty(id);
            let defaults = json!({"defaults":{"audio.music":music}});
            world.resources.insert("game.settings".into(), defaults);
            world
        };
        let mut app = editor_app_with(world("a", 0.3));
        app.options.smoke_frames = Some(1);
        app.sync_player_settings();
        assert_eq!(app.audio.buses().0, 0.3);
        let next = app.prepare_runtime(world("b", 0.8), 2).unwrap();
        app.change_runtime(next);
        assert_eq!(app.audio.buses(), (0.8, 1.0));
        // What still waits belongs to the world that asked.
        let state = &mut app.runtime.state;
        state.queue_setting("audio.sfx", json!(0.5)).unwrap();
        app.leave_world("c");
        assert_eq!(app.settings_written, 1);
        assert_eq!(app.audio.buses(), (0.8, 0.5));
        let next = app.prepare_runtime(world("c", 0.6), 3).unwrap();
        app.change_runtime(next);
        assert_eq!(app.audio.buses(), (0.6, 1.0));
    }

    /// The preset that a plugin asks for at the start does not come back with a load or reload.
    #[test]
    fn a_rebuilt_world_does_not_ask_again() {
        let mut app = editor_app_with(World::empty("settings"));
        let mut next = app.prepare_runtime(World::empty("settings"), 2).unwrap();
        for (runtime, music) in [(&mut app.runtime, 0.2), (&mut next, 0.7)] {
            let state = &mut runtime.state;
            state.queue_setting("audio.music", json!(music)).unwrap();
        }
        app.runtime.carry_player_settings(&mut next);
        next.apply_queued_settings();
        assert_eq!(next.player_settings().0.music, 0.2);
    }

    /// A game writes what changed to the player's file; a headless run only reads the file.
    #[test]
    fn headless_runs_do_not_write_the_players_file() {
        let dir = std::env::temp_dir().join(format!("axiom-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = editor_app_with(World::empty("settings"));
        app.options.db = dir.join("world.sqlite");
        let file = app.settings_file("settings");
        let change = |app: &mut App, headless: bool, music: f32| {
            app.options.smoke_frames = headless.then_some(1);
            app.sync_player_settings();
            let mut settings = *app.runtime.player_settings().0;
            settings.music = music;
            app.runtime.restore_player_settings(settings);
            app.sync_player_settings();
        };
        change(&mut app, true, 0.3);
        assert!(app.settings_files.wait(std::time::Duration::from_secs(20)));
        assert!(!file.exists());
        for music in [0.7, 0.6, 0.5, 0.4] {
            change(&mut app, false, music);
        }
        // Coming back to the world: its last settings, written or not, come before what a plugin
        // asks for while the world is built.
        let next = app.prepare_runtime(World::empty("other"), 2).unwrap();
        app.change_runtime(next);
        assert_eq!(app.runtime.player_settings().0.music, 1.0);
        let mut next = app.prepare_runtime(World::empty("settings"), 3).unwrap();
        next.state.queue_setting("audio.music", json!(0.8)).unwrap();
        app.change_runtime(next);
        app.runtime.apply_queued_settings();
        assert_eq!(app.runtime.player_settings().0.music, 0.4);
        // The window closes before the next step.
        app.editor = None;
        let state = &mut app.runtime.state;
        state.queue_setting("audio.music", json!(0.3)).unwrap();
        app.close_settings(std::time::Duration::from_secs(20));
        let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved["audio.music"], 0.3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn camera_drag_and_wheel_yield_to_ui_and_focus_loss() {
        let registry = crate::installed_registry();
        let mut world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/action"),
            &registry.authoring,
        )
        .unwrap()
        .world;
        world.resources.get_mut("action.session").unwrap()["camera_tuning"] =
            json!({"orbit":{"pitch":0.2}});
        world.resources.get_mut("input.bindings").unwrap()["axes"]["zoom"] =
            json!({"negative":"WheelUp","positive":"WheelDown"});
        let mut app = editor_app_with(world);
        let camera = |app: &App| app.runtime.observation().metrics["action"]["camera"].clone();
        let pitch = |camera: &Value| camera["pitch"].as_f64().unwrap();
        let eye = |app: &App| app.runtime.render_frame().views[0].eye;
        // Play Maximized uses the same window-event routing as the standalone player.
        app.editor_play(true).unwrap();
        app.editor.as_mut().unwrap().play.maximized = true;
        assert!(app.ui.playing);
        let initial = camera(&app);
        let initial_eye = eye(&app);
        app.camera_pointer_move([100.0, 100.0], false);
        app.camera_pointer_button(true, true);
        app.camera_pointer_move([130.0, 150.0], false);
        app.camera_pointer_wheel(1.0, true);
        app.advance(FIXED_DT);
        assert_eq!(camera(&app), initial);
        assert_eq!(eye(&app), initial_eye);

        app.camera_pointer_button(true, false);
        app.camera_pointer_move([160.0, 170.0], false);
        app.camera_pointer_wheel(1.0, false);
        app.advance(FIXED_DT);
        let moved = camera(&app);
        assert!(pitch(&moved) > pitch(&initial));
        assert!(moved["target_distance"].as_f64().unwrap() < 5.5);
        assert_ne!(eye(&app).x, initial_eye.x);

        app.camera_pointer_move([180.0, 175.0], true);
        app.camera_pointer_move([200.0, 190.0], false);
        app.advance(FIXED_DT);
        assert!((pitch(&camera(&app)) - pitch(&moved)).abs() < 1e-5);

        app.camera_pointer_button(true, false);
        app.camera_pointer_wheel(-1.0, false);
        app.window_focus(false);
        app.camera_pointer_move([1000.0, 1000.0], false);
        app.camera_pointer_wheel(-1.0, false);
        app.window_focus(true);
        app.camera_pointer_move([1100.0, 1100.0], false);
        app.advance(FIXED_DT);
        assert!((pitch(&camera(&app)) - pitch(&moved)).abs() < 1e-5);
        assert_eq!(camera(&app)["target_distance"], moved["target_distance"]);

        app.camera_pointer_button(true, false);
        app.camera_pointer_move([1100.0, 1105.0], false);
        app.camera_pointer_button(false, true);
        app.camera_pointer_move([1150.0, 1200.0], false);
        app.advance(FIXED_DT);
        let pitch_delta = pitch(&camera(&app)) - pitch(&moved);
        assert!((pitch_delta - 5.0 * 0.0035).abs() < 1e-5, "{pitch_delta}");

        // The docked viewport can forward pointer events it consumes, while the game's
        // separate egui context gets priority over its own controls.
        let editor = app.editor.as_mut().unwrap();
        editor.play.maximized = false;
        editor.game.hovered = true;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        editor.game.rect = rect;
        let raw = || egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        };
        let _ = app.ctx.run(raw(), |_| {});
        let game_ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = game_ctx.run(raw(), |ctx| {
                egui::Area::new(egui::Id::new("wheel_ui"))
                    .fixed_pos(egui::pos2(20.0, 20.0))
                    .show(ctx, |ui| {
                        ui.allocate_exact_size(egui::vec2(100.0, 100.0), egui::Sense::click());
                    });
            });
        }
        app.game_ctx = Some(game_ctx);
        app.camera_pointer_move([60.0, 60.0], true);
        app.camera_pointer_wheel(-1.0, true);
        assert_eq!(app.wheel, 0.0);
        app.camera_pointer_move([300.0, 300.0], true);
        app.camera_pointer_wheel(-1.0, true);
        assert_eq!(app.wheel, -1.0);
    }

    #[test]
    fn editor_preview_pins_authoring_and_discards_simulation_on_stop() {
        let world =
            serde_json::from_str(include_str!("../../../content/two-cameras/world.json")).unwrap();
        let registry = crate::installed_registry();
        let store = Store::memory_with(registry.authoring.clone(), world).unwrap();
        let mut app = App::new(
            RunOptions {
                mode: RunMode::Editor {
                    selected: Some("box".into()),
                    pack: None,
                },
                load_slot: None,
                replace_world: false,
                db: PathBuf::new(),
                port: 0,
                smoke_frames: None,
                screenshot: None,
                start_play: false,
                ..Default::default()
            },
            registry,
            store,
        )
        .unwrap();
        let slot = app.runtime.state.compiled.indices["box"];
        let initial = app.runtime.state.transforms[slot].clone();
        let edit_session = app.runtime.runtime_session.clone();
        app.editor_action(editor::Action::Play).unwrap();
        assert!(!app.editing());
        assert_ne!(app.runtime.runtime_session, edit_session);
        app.runtime.step(&ActionMap::default());
        assert_ne!(app.runtime.state.transforms[slot], initial);
        let change = app
            .store
            .apply(
                Some(1),
                vec![Edit::set("title", json!("Concurrent authoring"))],
            )
            .unwrap();
        assert_eq!(change["rev"], 2);
        app.reload().unwrap();
        assert_eq!(app.runtime.rev, 1);
        assert_eq!(app.observation().metrics["editor"]["authoring_rev"], 2);
        app.editor_play(false).unwrap();
        assert!(app.editing());
        assert_eq!(app.runtime.rev, 2);
        assert_eq!(app.runtime.state.tick, 0);
        assert_eq!(app.runtime.state.transforms[slot], initial);
        assert_eq!(app.store.revision().unwrap(), 2);
    }

    /// Runs a registered editor command the way the menu / shortcut / bridge does.
    pub(super) fn command(app: &mut App, id: &str, arg: Option<&str>) -> Result<()> {
        let actions = app.editor.as_mut().unwrap().run_command_with(id, arg)?;
        for action in editor::coalesce(actions) {
            app.editor_action(action)?;
        }
        Ok(())
    }

    /// Play in the Game tab: the HUDs are laid out in the game area as Play Maximized would,
    /// smaller, take presses only there, and give nothing while the tab is hidden or Play ended.
    #[test]
    fn the_game_tab_has_the_huds_in_its_area() {
        let registry = crate::installed_registry();
        let world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/action"),
            &registry.authoring,
        )
        .unwrap()
        .world;
        let mut app = editor_app_with(world);
        app.focused = true;
        app.content_hud = Some(crate::content_hud::ContentHud::new());
        app.plugin_huds = Some(Default::default());
        (app.ui.content_hud, app.ui.plugin_hud) = (true, true);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let _ = app.ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |_| {},
        );
        let prepare = |app: &mut App| {
            app.prepare_content_hud(1280, 720, 1.0).unwrap();
            app.prepare_plugin_huds(1280, 720, 1.0).unwrap();
        };
        let lock = |app: &App| {
            let huds = app.plugin_huds.as_ref().unwrap();
            huds.rect("action.simulate", "lock_button")
        };
        let button = |app: &mut App, on: [f32; 2], state: ElementState| {
            app.ui_host_cursor = on;
            app.ui_host_pointer(&WindowEvent::MouseInput {
                device_id: winit::event::DeviceId::dummy(),
                state,
                button: MouseButton::Left,
            })
        };
        prepare(&mut app);
        assert!(app.hud_place.is_none() && lock(&app).is_none(), "editing");

        command(&mut app, "play.maximize", None).unwrap();
        command(&mut app, "play.start", None).unwrap();
        app.runtime.step(&ActionMap::default());
        prepare(&mut app);
        let maximized = lock(&app).unwrap();
        command(&mut app, "play.stop", None).unwrap();
        command(&mut app, "play.maximize", None).unwrap();
        command(&mut app, "play.start", None).unwrap();
        app.runtime.step(&ActionMap::default());
        let game = &mut app.editor.as_mut().unwrap().game;
        game.rect = egui::Rect::from_min_size(egui::pos2(300.0, 120.0), egui::vec2(640.0, 360.0));
        (game.visible, game.hovered) = (true, true);
        prepare(&mut app);
        app.plugin_huds.as_mut().unwrap().mark_drawn();
        let place = app.hud_place.unwrap();
        assert_eq!(place.area, Some([300, 120, 640, 360]));
        assert_eq!(place.scale, 0.5);
        let small = lock(&app).unwrap();
        for (small, full) in small.into_iter().zip(maximized) {
            assert!(
                (small - full * 0.5).abs() < 0.51,
                "{small} is half of {full}"
            );
        }

        let [x, y, w, h] = small;
        let centre = [x + w / 2.0, y + h / 2.0];
        let on = [centre[0] + 300.0, centre[1] + 120.0];
        assert!(!button(&mut app, centre, ElementState::Pressed));
        assert!(!button(&mut app, centre, ElementState::Released));
        app.ui_host_cursor = on;
        assert!(!app.pointer_to_game(false), "the HUD's, not the game's");
        assert!(button(&mut app, on, ElementState::Pressed));
        assert!(!app.game_input, "a press alone is no click");
        assert!(button(&mut app, on, ElementState::Released));
        assert!(app.game_input, "the click gives the game the keyboard");
        assert!(app.take_plugin_action([1280, 720], 1.0).is_some());
        assert!(app.hud_keys());
        // With the keyboard, Tab and Enter run the buttons as in the shipped player.
        assert!(app.plugin_hud_key(KeyCode::Tab, false, false));
        assert!(app.plugin_hud_key(KeyCode::Enter, false, false));
        assert!(app.take_plugin_action([1280, 720], 1.0).is_some());
        app.set_game_input(false);
        assert!(!app.hud_keys(), "the keys are the editor's");
        assert!(!app.plugin_hud_key(KeyCode::Tab, false, false));

        // Focus lost with a press held, or an editor pop-up that came up over it: the release
        // is the HUD's, runs nothing, and the keyboard stays the editor's.
        assert!(button(&mut app, on, ElementState::Pressed));
        app.ui_host_window(&WindowEvent::Focused(false));
        assert!(button(&mut app, on, ElementState::Released));
        assert!(!app.game_input && app.plugin_actions.is_empty());
        assert!(button(&mut app, on, ElementState::Pressed));
        let popup = |app: &App, open: bool| {
            for _ in 0..2 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let _ = app.ctx.run(input, |ctx| {
                    if open {
                        let area = egui::Area::new("palette".into()).fixed_pos([300.0, 120.0]);
                        area.show(ctx, |ui| ui.allocate_space(egui::vec2(640.0, 360.0)));
                    }
                });
            }
        };
        popup(&app, true);
        assert!(app.egui_under_pointer());
        assert!(button(&mut app, on, ElementState::Released));
        assert!(!app.game_input && app.plugin_actions.is_empty());
        popup(&app, false);
        assert!(!app.egui_under_pointer());

        // The tab goes into the background with a press held: its release runs nothing.
        assert!(button(&mut app, on, ElementState::Pressed));
        app.editor.as_mut().unwrap().game.visible = false;
        prepare(&mut app);
        assert!(lock(&app).is_none() && !app.over_content_hud());
        assert!(button(&mut app, on, ElementState::Released));
        assert!(app.take_plugin_action([1280, 720], 1.0).is_none());
        assert!(!button(&mut app, on, ElementState::Pressed));

        app.editor.as_mut().unwrap().game.visible = true;
        prepare(&mut app);
        assert!(lock(&app).is_some(), "back");
        command(&mut app, "play.stop", None).unwrap();
        assert!(app.hud_place.is_none());
        prepare(&mut app);
        assert!(lock(&app).is_none() && app.content_hud.as_ref().unwrap().observation().is_none());
    }

    #[test]
    fn play_in_the_game_tab_pauses_steps_and_scales_time() {
        let mut app = editor_app();
        command(&mut app, "play.start", None).unwrap();
        assert!(app.play_in_tab() && app.chrome(), "editor panels stay");
        let editor = app.editor.as_ref().unwrap().observation();
        assert_eq!(editor["play"]["state"], "playing");
        assert!(editor["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["tab"] == "game" && t["focused"] == true));
        // Pause: the simulation stops (the frame loop only advances while playing).
        command(&mut app, "play.pause", None).unwrap();
        assert!(!app.ui.playing);
        let tick = app.runtime.state.tick;
        // Step: exactly one fixed step per command, still paused.
        command(&mut app, "play.step", None).unwrap();
        assert_eq!(app.runtime.state.tick, tick + 1);
        command(&mut app, "play.step", None).unwrap();
        assert_eq!(app.runtime.state.tick, tick + 2);
        assert!(!app.ui.playing);
        let play = &app.editor.as_ref().unwrap().observation()["play"];
        assert_eq!(play["state"], "paused");
        assert_eq!(play["manual_steps"], 2);
        assert_eq!(play["tick"], tick + 2);
        // Resume, then Step while playing pauses first.
        command(&mut app, "play.pause", None).unwrap();
        assert!(app.ui.playing);
        command(&mut app, "play.step", None).unwrap();
        assert!(!app.ui.playing && app.runtime.state.tick == tick + 3);
        // Time scale: steps per real second; every step stays FIXED_DT.
        let run = |app: &mut App, scale: &str| {
            command(app, "play.time_scale", Some(scale)).unwrap();
            app.accumulator = 0.0;
            let start = app.runtime.state.tick;
            for _ in 0..60 {
                app.advance(1.0 / 60.0);
            }
            app.runtime.state.tick - start
        };
        let normal = run(&mut app, "1");
        assert!((119..=120).contains(&normal), "{normal}");
        let half = run(&mut app, "0.5");
        let quarter = run(&mut app, "0.25");
        let double = run(&mut app, "2");
        assert!((59..=60).contains(&half), "{half}");
        assert!((29..=30).contains(&quarter), "{quarter}");
        assert!((239..=240).contains(&double), "{double}");
        assert!(command(&mut app, "play.time_scale", Some("3")).is_err());
        assert_eq!(
            app.editor.as_ref().unwrap().observation()["play"]["time_scale"],
            2.0
        );
        // Bridge parity: the same command through editor_view.
        let before = app.ui.playing;
        app.runtime_request(Request::EditorView {
            select: vec![],
            focus: false,
            dock: None,
            capture: None,
            play: None,
            open: None,
            command: Some("play.pause".into()),
            arg: None,
        })
        .unwrap();
        assert_ne!(app.ui.playing, before);
        // Stop: back to the edit runtime; Play controls are unavailable.
        command(&mut app, "play.stop", None).unwrap();
        assert!(app.editing() && app.runtime.state.tick == 0);
        assert!(command(&mut app, "play.pause", None)
            .is_err_and(|e| e.to_string().contains("not playing")));
    }

    #[test]
    fn editor_writes_are_refused_during_play_with_the_reason() {
        let mut app = editor_app();
        app.editor_action(editor::Action::Play).unwrap();
        let rev = app.store.revision().unwrap();
        let write = editor::Action::Write {
            request: Request::Apply {
                expected_rev: Some(rev),
                edits: vec![Edit::set("title", json!("during play"))],
            },
            select: None,
        };
        let error = app.editor_action(write).unwrap_err();
        assert_eq!(
            axiom_core::error_response(&error)["diagnostics"][0]["code"],
            "play_read_only"
        );
        assert!(app
            .editor_action(editor::Action::Restore {
                rev: 1,
                redo: false
            })
            .is_err());
        assert_eq!(app.store.revision().unwrap(), rev, "nothing written");
        // An agent's own protocol write still works (it shows after Stop).
        app.store
            .apply(Some(rev), vec![Edit::set("title", json!("agent"))])
            .unwrap();
        app.editor_play(false).unwrap();
        assert_eq!(app.runtime.state.compiled.source.title, "agent");
    }

    #[test]
    fn play_maximized_keeps_the_full_window_preview() {
        let mut app = editor_app();
        command(&mut app, "play.maximize", None).unwrap();
        command(&mut app, "play.start", None).unwrap();
        assert!(
            !app.play_in_tab() && !app.chrome(),
            "old full-window preview"
        );
        assert!(command(&mut app, "play.maximize", None)
            .is_err_and(|e| e.to_string().contains("stop Play")));
        // The game never gets Game-tab input in this mode.
        app.set_game_input(true);
        assert!(!app.game_input);
        command(&mut app, "play.stop", None).unwrap();
        command(&mut app, "play.maximize", None).unwrap();
        command(&mut app, "play.start", None).unwrap();
        assert!(app.play_in_tab());
        app.set_game_input(true);
        assert!(app.game_input && app.editor.as_ref().unwrap().game.input);
        command(&mut app, "play.stop", None).unwrap();
        assert!(!app.game_input, "Stop takes the input back");
    }

    #[test]
    fn live_inspector_reads_the_runtime_state_of_the_selection() {
        let world: World = {
            let mut store = Store::memory_with(
                crate::installed_registry().authoring,
                serde_json::from_str(include_str!("../../../content/two-cameras/world.json"))
                    .unwrap(),
            )
            .unwrap();
            store
                .execute(Request::Acl {
                    text:
                        "tween box clip glow property=render.mesh/emission duration=1 autoplay=true"
                            .into(),
                    preview: false,
                    expected_rev: None,
                    propose: false,
                })
                .unwrap_or_else(|e| panic!("{e:#}"));
            store.current().unwrap().1
        };
        let registry = crate::installed_registry();
        let store = Store::memory_with(registry.authoring.clone(), world).unwrap();
        let mut app = App::new(
            RunOptions {
                mode: RunMode::Editor {
                    selected: Some("box".into()),
                    pack: None,
                },
                load_slot: None,
                replace_world: false,
                db: PathBuf::new(),
                port: 0,
                smoke_frames: None,
                screenshot: None,
                start_play: false,
                ..Default::default()
            },
            registry,
            store,
        )
        .unwrap();
        // Not playing: nothing is read.
        app.refresh_live_inspect();
        assert!(app.editor.as_ref().unwrap().live.id.is_empty());
        app.editor_action(editor::Action::Play).unwrap();
        for _ in 0..30 {
            app.runtime.step(&ActionMap::default());
        }
        // Inspector not drawn this frame (hidden tab, Play Maximized): nothing is read.
        app.refresh_live_inspect();
        assert!(app.editor.as_ref().unwrap().live.id.is_empty());
        app.editor.as_mut().unwrap().live.shown = true;
        app.refresh_live_inspect();
        let live = &app.editor.as_ref().unwrap().live;
        assert_eq!(live.id, "box");
        let (action, text) = live
            .results
            .iter()
            .find(|(a, _)| a == "tween.inspect")
            .expect("tween.inspect answered for box");
        assert!(text.contains("glow"), "{action}: {text}");
        // Throttled: the same tick or a fresh read is not repeated every frame.
        assert!(app
            .editor
            .as_ref()
            .unwrap()
            .live_target(app.runtime.state.tick)
            .is_none());
    }

    fn play_app(pack: &str) -> App {
        let registry = crate::installed_registry();
        let world = axiom_core::ContentPackage::load(
            format!("{}/../../content/{pack}", env!("CARGO_MANIFEST_DIR")),
            &registry.authoring,
        )
        .unwrap()
        .world;
        let store = Store::memory_with(registry.authoring.clone(), world).unwrap();
        let mut app = App::new(RunOptions::default(), registry, store).unwrap();
        app.ui.playing = true;
        app.focused = true;
        app.content_hud = Some(crate::content_hud::ContentHud::new());
        app.runtime.step(&ActionMap::default());
        app.prepare_content_hud(1280, 720, 1.0).unwrap();
        app.content_hud.as_mut().unwrap().mark_drawn();
        app
    }

    /// With few frames per second a key can go down and up between two of them.
    #[test]
    fn a_tap_between_two_frames_is_held_for_one_step() {
        // Presses the key for some of 6 steps, in frames of 3 steps or of one.
        let run = |tap: &dyn Fn(&mut App)| {
            let mut app = play_app("fps");
            tap(&mut app);
            crate::scenario::state_hash(&app.runtime).unwrap()
        };
        let slow = 3.0 * FIXED_DT + 1e-4;
        let tapped = run(&|app| {
            app.key(KeyCode::KeyW, true);
            app.key(KeyCode::KeyW, false);
            assert_eq!(app.advance(slow), 3);
            assert_eq!(app.advance(slow), 3);
        });
        let one_step = run(&|app| {
            app.key(KeyCode::KeyW, true);
            app.advance(FIXED_DT + 1e-5);
            app.key(KeyCode::KeyW, false);
            (0..5).for_each(|_| {
                app.advance(FIXED_DT + 1e-5);
            });
        });
        let nothing = run(&|app| {
            app.advance(slow);
            app.advance(slow);
        });
        assert_eq!(tapped, one_step);
        assert_ne!(tapped, nothing);
        // A frame too short for a step keeps it, a loss of the focus does not.
        let kept = run(&|app| {
            app.key(KeyCode::KeyW, true);
            app.key(KeyCode::KeyW, false);
            assert_eq!(app.advance(0.1 * FIXED_DT), 0);
            app.advance(slow);
            app.advance(slow);
        });
        assert_eq!(kept, tapped);
        let lost = run(&|app| {
            app.key(KeyCode::KeyW, true);
            app.release_input();
            app.advance(slow);
            app.advance(slow);
        });
        assert_eq!(lost, nothing);
        let paused = run(&|app| {
            app.ui.playing = false;
            app.key(KeyCode::KeyW, true);
            app.key(KeyCode::KeyW, false);
            app.ui.playing = true;
            app.advance(slow);
            app.advance(slow);
        });
        assert_eq!(paused, nothing);
    }

    /// Over the content HUD the wheel, the orbit button and the secondary button are not the
    /// game's; beside it they are.
    #[test]
    fn pointer_buttons_over_the_content_hud_are_not_the_games() {
        let mut app = play_app("adv");
        let hud = app.content_hud.as_ref().unwrap();
        let key = "button/axiom.session.save";
        let (x, y) = hud.target_centre(key).unwrap();
        app.ui_host_cursor = [x, y];
        assert!(!app.pointer_to_game(false));
        app.camera_pointer_wheel(1.0, false);
        assert_eq!(app.wheel, 0.0);
        app.ui_host_cursor = [4.0, 360.0];
        assert!(app.pointer_to_game(false));
        app.camera_pointer_wheel(1.0, false);
        assert_eq!(app.wheel, 1.0);
        assert!(!app.pointer_to_game(true), "egui's stays egui's");
        // A captured pointer has no place on screen.
        app.ui_host_cursor = [x, y];
        app.captured = true;
        assert!(app.pointer_to_game(false));
    }

    /// The gamepad's D-pad and A reach the buttons of a modal page, and what they run is
    /// dropped when the console opens before the frame runs it.
    #[test]
    fn a_gamepad_uses_the_content_huds_modal_page() {
        let mut app = play_app("axiom-town");
        let open = axiom_core::gameplay::RuntimeCommand::Open {
            page: "pause".into(),
        };
        app.runtime.command(&open).unwrap();
        app.prepare_content_hud(1280, 720, 1.0).unwrap();
        // A press and release of a named button, through the frame's gamepad routing.
        let press = |app: &mut App, name: &str| {
            let at = axiom_core::PAD_INPUTS.iter().position(|n| *n == name);
            let mut levels = [0.0; axiom_core::PAD_INPUTS.len()];
            levels[at.unwrap()] = 1.0;
            let mut raw = egui::RawInput::default();
            app.pad_menu_levels(&levels, &mut raw);
            assert!(raw.events.is_empty(), "the HUD used it, not egui too");
            app.pad_menu_levels(&[0.0; axiom_core::PAD_INPUTS.len()], &mut raw);
        };
        for name in ["PadA", "PadDpadDown", "PadA", "PadDpadUp", "PadA"] {
            press(&mut app, name);
        }
        let mut next = || match app.take_hud_action([1280, 720], 1.0) {
            Some(Action::Gameplay(c)) => c,
            _ => panic!("page buttons run commands"),
        };
        let commands = [next(), next(), next()];
        assert_ne!(commands[0], commands[1], "down moved the focus");
        assert_eq!(commands[0], commands[2], "up moved it back");
        assert!(app.take_hud_action([1280, 720], 1.0).is_none());

        // Run as the frame runs them, Down and A open the settings page, whose buttons are next.
        press(&mut app, "PadDpadDown");
        press(&mut app, "PadA");
        let command = match app.take_hud_action([1280, 720], 1.0) {
            Some(Action::Gameplay(c)) => c,
            _ => panic!("a page button runs a command"),
        };
        app.runtime.command(&command).unwrap();
        let page = |app: &App| {
            app.runtime
                .state
                .gameplay
                .as_ref()
                .unwrap()
                .pages
                .last()
                .cloned()
        };
        assert_eq!(page(&app).as_deref(), Some("settings"));
        app.prepare_content_hud(1280, 720, 1.0).unwrap();
        press(&mut app, "PadA");
        match app.take_hud_action([1280, 720], 1.0) {
            Some(Action::Gameplay(c)) => assert!(!commands.contains(&c), "{c:?}"),
            _ => panic!("the settings page has the focus"),
        }

        press(&mut app, "PadA");
        app.ui.console = true;
        assert!(app.take_hud_action([1280, 720], 1.0).is_none());
        app.ui.console = false;
        assert!(
            app.take_hud_action([1280, 720], 1.0).is_none(),
            "dropped, not kept for later"
        );
    }

    /// Keys reach the HUD in the shipped player: Tab and Enter choose in ADV. While the console is
    /// open they do not, and in development Play Tab does not start the focus.
    #[test]
    fn a_player_chooses_with_the_keyboard() {
        let mut app = play_app("adv");
        app.content_hud_key(KeyCode::Tab, false, false);
        app.content_hud_key(KeyCode::Enter, false, false);
        assert!(app.take_hud_action([1280, 720], 1.0).is_none());
        app.ui.player = true;
        let mut chosen = false;
        for _ in 0..8 {
            app.content_hud_key(KeyCode::Tab, false, false);
            app.content_hud_key(KeyCode::Enter, false, false);
            let action = app.take_hud_action([1280, 720], 1.0);
            if let Some(Action::Gameplay(c @ axiom_core::gameplay::RuntimeCommand::Choose { .. })) =
                action
            {
                app.runtime.command(&c).unwrap();
                chosen = true;
                break;
            }
        }
        assert!(chosen, "a choice is reached and run");
        app.prepare_content_hud(1280, 720, 1.0).unwrap();
        app.content_hud.as_mut().unwrap().blur();
        assert!(
            !app.content_hud_key(KeyCode::Space, false, false),
            "egui's while the HUD has no focus"
        );
        assert!(
            !app.content_hud_key(KeyCode::Tab, true, false),
            "not a real press"
        );
        assert!(
            app.content_hud_key(KeyCode::Tab, false, false),
            "not egui's too"
        );
        assert!(!app.content_hud_key(KeyCode::Space, true, false));
        assert!(
            app.hud_actions.is_empty(),
            "held while the window got the focus"
        );
        assert!(app.content_hud_key(KeyCode::Space, false, false));
        assert!(app.content_hud_key(KeyCode::Space, false, true));
        assert_eq!(app.hud_actions.len(), 1, "a held key runs it once");
        app.hud_actions.clear();
        // A click on egui's resume button where it covers one of the HUD's: egui's, and the
        // keyboard goes with it. (egui's screen is placed so that they meet.)
        app.ui.playing = false;
        let hud = app.content_hud.as_mut().unwrap();
        hud.mark_drawn();
        let (x, y) = hud.target_centre("button/axiom.session.save").unwrap();
        assert!(hud.claims(x, y) && hud.focused());
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(x - 640.0, y - 28.0),
                    egui::vec2(1280.0, 720.0),
                )),
                ..Default::default()
            };
            let ctx = app.ctx.clone();
            let _ = ctx.run(input, |ctx| {
                crate::ui::draw_generic(ctx, app.runtime.state(), &mut app.ui);
            });
        }
        app.ui_host_cursor = [x, y];
        for state in [ElementState::Pressed, ElementState::Released] {
            assert!(!app.ui_host_pointer(&WindowEvent::MouseInput {
                device_id: winit::event::DeviceId::dummy(),
                state,
                button: MouseButton::Left,
            }));
        }
        assert!(app.hud_actions.is_empty(), "the HUD's button is under it");
        app.ui.playing = true;
        assert!(!app.content_hud_key(KeyCode::Space, false, false));
        assert!(app.hud_actions.is_empty(), "the HUD lost the focus");
        app.content_hud_key(KeyCode::Tab, false, false);
        app.ui.console = true;
        app.content_hud_key(KeyCode::Enter, false, false);
        assert!(app.hud_actions.is_empty(), "typed in the console");
        app.ui.console = false;
        app.content_hud_key(KeyCode::Escape, false, false);
        app.content_hud_key(KeyCode::Enter, false, false);
        assert!(app.hud_actions.is_empty(), "Escape takes the focus off");
    }

    /// The wheel over the HUD's bottom panel scrolls it, not while the game holds the mouse; the
    /// button under the mouse is the one drawn as hovered.
    #[test]
    fn the_wheel_and_the_mouse_reach_the_content_hud() {
        let mut app = play_app("adv");
        app.ui.hud_top = 0.0;
        app.prepare_content_hud(800, 300, 1.0).unwrap();
        app.ui_host_cursor = [400.0, 250.0];
        use winit::event::MouseScrollDelta as Delta;
        let mut delta = (Delta::LineDelta(0.0, -1.0), 1.0);
        let scrolled = |app: &mut App, (delta, scale): (Delta, f32)| {
            app.content_hud
                .as_mut()
                .unwrap()
                .wheel(1000.0, 400.0, 250.0);
            app.hud_place.as_mut().unwrap().scale = scale;
            app.content_hud_wheel(delta);
            app.prepare_content_hud(800, 300, 1.0).unwrap();
            let hud = app.content_hud.as_ref().unwrap();
            let bottom = hud.observation().unwrap().bottom_scroll.as_ref();
            bottom.expect("more than fits").scroll_y
        };
        app.captured = true;
        assert_eq!(scrolled(&mut app, delta), 0.0);
        app.captured = false;
        assert_eq!(scrolled(&mut app, delta), 40.0);
        // Held since before the window had the focus: no key press came.
        for held in [
            winit::keyboard::ModifiersState::CONTROL,
            winit::keyboard::ModifiersState::SHIFT,
        ] {
            app.modifiers = held;
            assert_eq!(scrolled(&mut app, delta), 0.0, "{held:?} + wheel");
        }
        app.modifiers = Default::default();
        // 60 physical pixels of a touchpad at 200 %.
        delta = (
            Delta::PixelDelta(winit::dpi::PhysicalPosition::new(0.0, -60.0)),
            2.0,
        );
        assert_eq!(scrolled(&mut app, delta), 30.0);

        app.prepare_content_hud(1280, 720, 1.0).unwrap();
        let hud = app.content_hud.as_ref().unwrap();
        let (x, y) = hud.target_centre("button/axiom.session.save").unwrap();
        let hovered = |app: &App| app.content_hud.as_ref().unwrap().hovered();
        assert_eq!(hovered(&app), None);
        app.ui_host_cursor = [x, y];
        app.prepare_content_hud(1280, 720, 1.0).unwrap();
        assert_eq!(hovered(&app).as_deref(), Some("axiom.session.save"));
    }

    /// On an area of a system's HUD the right button and the wheel are the HUD's, unless the
    /// game holds the pointer; everywhere else they are not.
    #[test]
    fn an_area_of_a_plugin_hud_takes_the_right_button_and_the_wheel() {
        use crate::plugin_hud::AreaInput;
        let mut app = play_app("rts");
        app.plugin_huds = Some(Default::default());
        app.ui.plugin_hud = true;
        app.prepare_plugin_huds(1280, 720, 1.0).unwrap();
        let huds = app.plugin_huds.as_mut().unwrap();
        huds.mark_drawn();
        let [x, y, w, h] = huds.rect("rts.simulate", "minimap").unwrap();
        let map = [x + w / 2.0, y + h / 2.0];
        let right = |app: &mut App, state: ElementState| {
            app.ui_host_pointer(&WindowEvent::MouseInput {
                device_id: winit::event::DeviceId::dummy(),
                state,
                button: MouseButton::Right,
            })
        };
        let given = |app: &mut App| app.plugin_huds.as_mut().unwrap().take_inputs();
        app.ui_host_cursor = [map[0], 20.0];
        assert!(!right(&mut app, ElementState::Pressed));
        assert!(!right(&mut app, ElementState::Released));
        app.ui_host_cursor = map;
        assert!(!app.pointer_to_game(false));
        app.captured = true;
        assert!(!right(&mut app, ElementState::Pressed));
        app.captured = false;
        assert!(right(&mut app, ElementState::Pressed));
        assert!(right(&mut app, ElementState::Released));
        let click = AreaInput::Click(crate::plugin_hud::AreaButton::Secondary);
        assert_eq!(given(&mut app), [click]);
        // A modal page that the content HUD opens before the frame covers what waits.
        let left = |app: &mut App| {
            for state in [ElementState::Pressed, ElementState::Released] {
                assert!(app.ui_host_pointer(&WindowEvent::MouseInput {
                    device_id: winit::event::DeviceId::dummy(),
                    state,
                    button: MouseButton::Left,
                }));
            }
        };
        left(&mut app);
        assert_eq!(app.plugin_area_frame([1280, 720], 1.0).len(), 1);
        assert!(app.plugin_area_frame([1280, 720], 1.0).is_empty(), "once");
        left(&mut app);
        assert!(app.plugin_huds.as_ref().unwrap().has_area_events());
        let own = app.content_hud.take();
        let mut town = play_app("axiom-town");
        let open = axiom_core::gameplay::RuntimeCommand::Open {
            page: "pause".into(),
        };
        town.runtime.command(&open).unwrap();
        town.prepare_content_hud(1280, 720, 1.0).unwrap();
        app.content_hud = town.content_hud.take();
        app.cover_plugin_huds();
        assert!(app.plugin_area_frame([1280, 720], 1.0).is_empty());
        app.content_hud = own;
        // The game takes the pointer, or the window loses the focus, in between: the release
        // does nothing and is still the HUD's.
        assert!(right(&mut app, ElementState::Pressed));
        app.captured = true;
        app.ui_host_capture_started();
        assert!(right(&mut app, ElementState::Released));
        assert!(!right(&mut app, ElementState::Released), "once");
        app.captured = false;
        assert!(right(&mut app, ElementState::Pressed));
        app.ui_host_window(&WindowEvent::Focused(false));
        assert!(right(&mut app, ElementState::Released));
        assert!(given(&mut app).is_empty());
        // A release that never came takes no later one.
        assert!(right(&mut app, ElementState::Pressed));
        app.ui_host_window(&WindowEvent::Focused(false));
        app.captured = true;
        assert!(!right(&mut app, ElementState::Pressed));
        assert!(!right(&mut app, ElementState::Released));
        app.captured = false;

        let delta = winit::event::MouseScrollDelta::LineDelta(0.0, 1.0);
        assert!(app.content_hud_wheel(delta), "egui does not scroll too");
        assert_eq!(
            given(&mut app),
            [AreaInput::Wheel(crate::content_hud::WHEEL)]
        );
        app.captured = true;
        assert!(!app.content_hud_wheel(delta));
        assert!(given(&mut app).is_empty());
        app.captured = false;
        app.ui_host_cursor = [640.0, 360.0];
        assert!(!app.content_hud_wheel(delta));
    }

    /// A click on a system's HUD runs its action on the next frame, once, and is not the game's;
    /// when the HUDs can no longer be drawn, egui takes over and the release still to come is
    /// not the game's either.
    #[test]
    fn a_click_on_a_plugin_hud_runs_its_action_and_stays_off_the_game() {
        let mut app = play_app("action");
        app.plugin_huds = Some(Default::default());
        app.ui.plugin_hud = true;
        app.prepare_plugin_huds(1280, 720, 1.0).unwrap();
        app.plugin_huds.as_mut().unwrap().mark_drawn();
        let rect = |app: &App, id: &str| {
            let huds = app.plugin_huds.as_ref().unwrap();
            huds.rect("action.simulate", id).unwrap()
        };
        let button = |app: &mut App, state: ElementState| {
            app.ui_host_pointer(&WindowEvent::MouseInput {
                device_id: winit::event::DeviceId::dummy(),
                state,
                button: MouseButton::Left,
            })
        };
        let [x, y, w, h] = rect(&app, "lock_button");
        app.ui_host_cursor = [x + w / 2.0, y + h / 2.0];
        assert!(app.over_content_hud() && !app.pointer_to_game(false));
        assert!(button(&mut app, ElementState::Pressed));
        assert!(
            app.take_plugin_action([1280, 720], 1.0).is_none(),
            "nothing before the release"
        );
        assert!(button(&mut app, ElementState::Released));
        match app.take_plugin_action([1280, 720], 1.0) {
            Some(Action::Gameplay(axiom_core::gameplay::RuntimeCommand::Call {
                action, ..
            })) => assert_eq!(action, "lock"),
            _ => panic!("the lock command"),
        }
        assert!(app.take_plugin_action([1280, 720], 1.0).is_none());

        // The status text is the game's to click through; a captured pointer is the game's.
        let cursor = app.ui_host_cursor;
        let [x, y, ..] = rect(&app, "title");
        app.ui_host_cursor = [x + 10.0, y + 10.0];
        assert!(!button(&mut app, ElementState::Pressed));
        assert!(!button(&mut app, ElementState::Released));
        app.ui_host_cursor = cursor;
        app.captured = true;
        assert!(!button(&mut app, ElementState::Pressed));
        assert!(!button(&mut app, ElementState::Released));
        app.captured = false;
        assert!(app.take_plugin_action([1280, 720], 1.0).is_none());

        // Enter on the button Tab reached does the same, in the shipped player only.
        assert!(!app.plugin_hud_key(KeyCode::Tab, false, false));
        app.ui.player = true;
        assert!(app.plugin_hud_key(KeyCode::Tab, false, false));
        assert!(app.plugin_hud_key(KeyCode::Enter, false, false));
        assert!(app.plugin_hud_key(KeyCode::Enter, false, true), "held");
        assert_eq!(app.plugin_actions.len(), 1);
        assert!(app.take_plugin_action([1280, 720], 1.0).is_some());
        app.ui.player = false;

        // A modal page that opens over a held press drops it, and what waits; the release is
        // still the HUD's.
        button(&mut app, ElementState::Pressed);
        button(&mut app, ElementState::Released);
        button(&mut app, ElementState::Pressed);
        let own = app.content_hud.take();
        let mut town = play_app("axiom-town");
        let open = axiom_core::gameplay::RuntimeCommand::Open {
            page: "pause".into(),
        };
        town.runtime.command(&open).unwrap();
        town.prepare_content_hud(1280, 720, 1.0).unwrap();
        app.content_hud = town.content_hud.take();
        app.cover_plugin_huds();
        app.content_hud = own;
        assert!(button(&mut app, ElementState::Released));
        assert!(app.plugin_actions.is_empty());

        // So does a page that covers it before the release, though nothing was drawn since.
        button(&mut app, ElementState::Pressed);
        let mut page = play_app("axiom-town");
        page.runtime.command(&open).unwrap();
        page.prepare_content_hud(1280, 720, 1.0).unwrap();
        page.content_hud.as_mut().unwrap().mark_drawn();
        let own = std::mem::replace(&mut app.content_hud, page.content_hud.take());
        assert!(button(&mut app, ElementState::Released));
        app.content_hud = own;
        assert!(app.plugin_actions.is_empty());

        // A click made before a reload of the same world does not run after it: the system may
        // have started anew.
        button(&mut app, ElementState::Pressed);
        button(&mut app, ElementState::Released);
        assert_eq!(app.plugin_actions.len(), 1);
        let same = app.runtime.state().compiled.source.clone();
        let rev = app.runtime.rev;
        app.runtime.reconcile(same.clone(), rev + 1).unwrap();
        assert!(app.take_plugin_action([1280, 720], 1.0).is_none());
        // Nor does one held over it; its release is still the HUD's.
        assert!(button(&mut app, ElementState::Pressed));
        app.runtime.reconcile(same, rev + 2).unwrap();
        app.prepare_plugin_huds(1280, 720, 1.0).unwrap();
        assert!(button(&mut app, ElementState::Released));
        assert!(app.plugin_actions.is_empty());
        button(&mut app, ElementState::Pressed);
        button(&mut app, ElementState::Released);
        assert!(app.take_plugin_action([1280, 720], 1.0).is_some());

        // A click waiting when a reload of the same world hides the HUD runs nothing.
        button(&mut app, ElementState::Pressed);
        button(&mut app, ElementState::Released);
        assert_eq!(app.plugin_actions.len(), 1);
        let id = app.runtime.world_instance_id();
        let shown = app.runtime.state().compiled.source.clone();
        let mut hidden = shown.clone();
        hidden.resources.get_mut("action.session").unwrap()["hud"] = serde_json::json!(false);
        app.runtime.reconcile(hidden, 12).unwrap();
        assert_eq!(app.runtime.world_instance_id(), id);
        assert!(app.take_plugin_action([1280, 720], 1.0).is_none());
        app.runtime.reconcile(shown.clone(), 13).unwrap();
        app.prepare_plugin_huds(1280, 720, 1.0).unwrap();

        // Nor when it hides only the button: a document of the content's own brings its buttons.
        button(&mut app, ElementState::Pressed);
        button(&mut app, ElementState::Released);
        assert_eq!(app.plugin_actions.len(), 1);
        let mut own = shown.clone();
        let doc = serde_json::json!({"locale": "en", "catalogs": {"en": {}}, "widgets": []});
        own.resources.insert("ui.document".into(), doc);
        own.resources
            .insert("behavior.program".into(), serde_json::json!({}));
        own.capabilities
            .extend(["ui", "behavior"].map(|c| (c.into(), 1)));
        own.systems.push("behavior.execute".into());
        app.runtime.reconcile(own, 14).unwrap();
        assert!(app.take_plugin_action([1280, 720], 1.0).is_none());
        assert!(app.plugin_huds.as_ref().unwrap().shows());
        app.runtime.reconcile(shown, 15).unwrap();
        app.prepare_plugin_huds(1280, 720, 1.0).unwrap();

        // A click waiting when the world is replaced runs nothing.
        button(&mut app, ElementState::Pressed);
        button(&mut app, ElementState::Released);
        assert_eq!(app.plugin_actions.len(), 1);
        app.plugin_actions[0].0 .0 += 1;
        assert!(app.take_plugin_action([1280, 720], 1.0).is_none());

        assert!(button(&mut app, ElementState::Pressed));
        app.drop_plugin_huds(&anyhow::anyhow!("no GPU"));
        assert!(!app.ui.plugin_hud, "the generic bar is back");
        assert!(button(&mut app, ElementState::Released));
        assert!(!button(&mut app, ElementState::Released));
    }

    /// The scrim of a modal page covers the compact session buttons (Restart): a press there is
    /// the page's. Without a page it is the button's.
    #[test]
    fn a_modal_page_covers_the_compact_session_buttons() {
        let mut app = play_app("axiom-town");
        let at = egui::pos2(1240.0, 20.0);
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };
        for _ in 0..2 {
            let ctx = app.ctx.clone();
            let _ = ctx.run(input(), |ctx| {
                egui::Area::new(egui::Id::new(crate::ui::COMPACT_SESSION))
                    .anchor(egui::Align2::RIGHT_TOP, [-10.0, 10.0])
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        ui.add_sized([200.0, 30.0], egui::Button::new("RESTART"))
                    });
            });
        }
        app.ui_host_cursor = [at.x, at.y];
        assert!(app.egui_under_pointer(), "the button's");
        app.runtime
            .command(&axiom_core::gameplay::RuntimeCommand::Open {
                page: "pause".into(),
            })
            .unwrap();
        app.prepare_content_hud(1280, 720, 1.0).unwrap();
        assert!(app.content_hud.as_ref().unwrap().modal());
        assert!(!app.egui_under_pointer(), "the page's");

        // The buttons themselves: a press before the page opened does not click under it.
        app.ui.content_hud = true;
        let mut restarts = |open: bool| {
            let page = "pause".to_owned();
            let close = axiom_core::gameplay::RuntimeCommand::Close { page: None };
            let _ = app.runtime.command(&close);
            let ctx = egui::Context::default();
            let frame = |app: &mut App, events: Vec<egui::Event>| {
                let mut raw = input();
                raw.events = events;
                let mut actions = vec![];
                let mut found = None;
                let out = ctx.run(raw, |ctx| {
                    actions = crate::ui::draw_compact(ctx, app.runtime.state(), &mut app.ui);
                });
                for shape in &out.shapes {
                    if let egui::Shape::Text(text) = &shape.shape {
                        if text.galley.text() == "RESTART" {
                            found = Some(text.visual_bounding_rect().center());
                        }
                    }
                }
                (actions, found)
            };
            frame(&mut app, vec![]);
            let at = frame(&mut app, vec![]).1.expect("a RESTART button");
            let press = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            frame(&mut app, vec![egui::Event::PointerMoved(at)]);
            frame(&mut app, vec![press(true)]);
            if open {
                let open = axiom_core::gameplay::RuntimeCommand::Open { page };
                app.runtime.command(&open).unwrap();
            }
            let (actions, _) = frame(&mut app, vec![press(false)]);
            actions.iter().any(|a| matches!(a, Action::Restart))
        };
        assert!(restarts(false));
        assert!(!restarts(true));
    }

    /// A slider dragged out of the window and back goes on; losing the window's focus ends it.
    #[test]
    fn a_slider_drag_survives_the_cursor_leaving_the_window() {
        let mut app = play_app("axiom-town");
        let open = axiom_core::gameplay::RuntimeCommand::Open {
            page: "settings".into(),
        };
        app.runtime.command(&open).unwrap();
        let device_id = winit::event::DeviceId::dummy();
        let left = |state| WindowEvent::MouseInput {
            device_id,
            state,
            button: MouseButton::Left,
        };
        for (event, goes_on) in [
            (WindowEvent::CursorLeft { device_id }, true),
            (WindowEvent::Focused(false), false),
        ] {
            app.prepare_content_hud(1280, 720, 1.0).unwrap();
            let hud = app.content_hud.as_mut().unwrap();
            hud.mark_drawn();
            let (x, y) = hud.target_centre("slider/settings_master").unwrap();
            app.ui_host_cursor = [x, y];
            assert!(app.ui_host_pointer(&left(ElementState::Pressed)));
            app.ui_host_window(&event);
            app.ui_host_pointer(&WindowEvent::CursorMoved {
                device_id,
                position: winit::dpi::PhysicalPosition::new(1.0, f64::from(y)),
            });
            assert!(app.ui_host_pointer(&left(ElementState::Released)));
            // The press at the middle of the track gave 0.5; coming back left of it gives 0.
            let slid = app.hud_actions.drain(..).map(|(.., action)| match action {
                Action::Gameplay(axiom_core::gameplay::RuntimeCommand::Slide { value, .. }) => {
                    value
                }
                _ => panic!("a slide"),
            });
            let expected: &[f64] = if goes_on { &[0.0] } else { &[] };
            assert_eq!(slid.collect::<Vec<_>>(), expected);
        }
    }

    /// Presses of an arrow key before the frame that runs them add up.
    #[test]
    fn quick_slider_keys_add_up() {
        let mut app = play_app("axiom-town");
        for page in ["pause", "settings"] {
            let open = axiom_core::gameplay::RuntimeCommand::Open { page: page.into() };
            app.runtime.command(&open).unwrap();
        }
        app.prepare_content_hud(1280, 720, 1.0).unwrap();
        let value = |app: &App| {
            let g = app.runtime.state().gameplay.as_ref().unwrap();
            g.slider_value(g.slider("settings_master").unwrap())
        };
        let set = axiom_core::gameplay::RuntimeCommand::Slide {
            widget: "settings_master".into(),
            value: 0.5,
        };
        app.runtime.command(&set).unwrap();
        app.prepare_content_hud(1280, 720, 1.0).unwrap();
        let hud = app.content_hud.as_mut().unwrap();
        hud.mark_drawn();
        hud.focus_on("slider/settings_master");
        let run = |app: &mut App, presses: usize| {
            for _ in 0..presses {
                assert!(app.content_hud_key(KeyCode::ArrowRight, false, false));
                // A resize lays the HUD out in between.
                app.prepare_content_hud(1280, 700, 1.0).unwrap();
            }
            let action = app.take_hud_action([1280, 720], 1.0);
            let Some(Action::Gameplay(command)) = action else {
                panic!("a slide")
            };
            app.runtime.command(&command).unwrap();
            assert!(app.take_hud_action([1280, 720], 1.0).is_none(), "one");
            app.prepare_content_hud(1280, 720, 1.0).unwrap();
        };
        run(&mut app, 1);
        let step = value(&app) - 0.5;
        assert!(step > 0.0);
        run(&mut app, 3);
        assert!(
            (value(&app) - 0.5 - 4.0 * step).abs() < 1e-6,
            "{}",
            value(&app)
        );
        // A drag that is still to run counts too.
        use crate::ui_host::Pointer;
        let hud = app.content_hud.as_mut().unwrap();
        let (x, y) = hud.target_centre("slider/settings_master").unwrap();
        hud.pointer(Pointer::Down, x, y);
        hud.pointer(Pointer::Move, x - 60.0, y);
        let (_, action) = hud.pointer(Pointer::Up, x - 60.0, y);
        let Some(Action::Gameplay(axiom_core::gameplay::RuntimeCommand::Slide {
            value: dragged,
            ..
        })) = &action
        else {
            panic!("a slide")
        };
        let dragged = *dragged;
        app.queue_hud_action(action);
        app.content_hud
            .as_mut()
            .unwrap()
            .focus_on("slider/settings_master");
        run(&mut app, 1);
        assert!(
            (value(&app) - dragged - step).abs() < 1e-6,
            "{}",
            value(&app)
        );
        // Two sliders in turn: each goes on from its own value.
        let other = |app: &App| {
            let g = app.runtime.state().gameplay.as_ref().unwrap();
            g.slider_value(g.slider("settings_music").unwrap())
        };
        app.runtime.command(&set).unwrap();
        let music = axiom_core::gameplay::RuntimeCommand::Slide {
            widget: "settings_music".into(),
            value: 0.5,
        };
        app.runtime.command(&music).unwrap();
        app.prepare_content_hud(1280, 720, 1.0).unwrap();
        for slider in ["settings_master", "settings_music", "settings_master"] {
            let hud = app.content_hud.as_mut().unwrap();
            hud.focus_on(&format!("slider/{slider}"));
            assert!(app.content_hud_pad(egui::Key::ArrowRight));
        }
        while let Some(action) = app.take_hud_action([1280, 720], 1.0) {
            let Action::Gameplay(command) = action else {
                panic!("a slide")
            };
            app.runtime.command(&command).unwrap();
        }
        assert!((value(&app) - 0.5 - 2.0 * step).abs() < 1e-6);
        assert!((other(&app) - 0.5 - step).abs() < 1e-6);
        // What already ran does not: something else changed the setting since.
        app.runtime.command(&set).unwrap();
        app.prepare_content_hud(1280, 720, 1.0).unwrap();
        run(&mut app, 1);
        assert!((value(&app) - 0.5 - step).abs() < 1e-6, "{}", value(&app));
    }

    /// Two quick uses of a page's Close button close that page only, though the page under it has
    /// a button with the same command.
    #[test]
    fn two_quick_closes_do_not_close_the_page_below() {
        let mut app = play_app("axiom-town");
        for page in ["pause", "settings"] {
            let open = axiom_core::gameplay::RuntimeCommand::Open { page: page.into() };
            app.runtime.command(&open).unwrap();
        }
        let close = axiom_core::gameplay::RuntimeCommand::Close { page: None };
        let gameplay = app.runtime.state.gameplay.as_mut().unwrap();
        let mut compiled = (*gameplay.compiled).clone();
        for w in &mut compiled.widgets {
            if let axiom_core::gameplay::BoundWidget::Button(_, _, command, _) = w {
                *command = close.clone();
            }
        }
        gameplay.compiled = std::sync::Arc::new(compiled);
        app.prepare_content_hud(1280, 720, 1.0).unwrap();
        app.content_hud.as_mut().unwrap().mark_drawn();
        for _ in 0..2 {
            assert!(app.content_hud_key(KeyCode::Enter, false, false));
        }
        assert_eq!(app.hud_actions.len(), 2);
        let action = app.take_hud_action([1280, 720], 1.0);
        assert!(matches!(&action, Some(Action::Gameplay(c)) if *c == close));
        app.runtime.command(&close).unwrap();
        assert_eq!(app.runtime.top_page(), Some("pause"));
        assert!(app.take_hud_action([1280, 720], 1.0).is_none());
    }

    /// A click waiting for its frame is dropped when a reload changes the content of the same
    /// world: the control can do something else now.
    #[test]
    fn a_waiting_hud_click_does_not_reach_reloaded_content() {
        let mut app = play_app("adv");
        let hud = app.content_hud.as_ref().unwrap();
        let (x, y) = hud.target_centre("button/axiom.session.save").unwrap();
        for reload in [false, true] {
            app.ui_host_cursor = [x, y];
            for state in [ElementState::Pressed, ElementState::Released] {
                app.ui_host_pointer(&WindowEvent::MouseInput {
                    device_id: winit::event::DeviceId::dummy(),
                    state,
                    button: MouseButton::Left,
                });
            }
            assert_eq!(app.hud_actions.len(), 1);
            if reload {
                let world = app.runtime.world_instance_id();
                let g = app.runtime.state.gameplay.as_mut().unwrap();
                g.compiled = std::sync::Arc::new((*g.compiled).clone());
                assert_eq!(app.runtime.world_instance_id(), world);
            }
            let action = app.take_hud_action([1280, 720], 1.0);
            assert_eq!(action.is_none(), reload);
        }
    }

    /// When egui takes over drawing the HUD while a press on it is held, the release is still
    /// not the game's; the next click is.
    #[test]
    fn a_held_hud_press_keeps_its_release_when_egui_takes_over() {
        let mut app = play_app("adv");
        let hud = app.content_hud.as_ref().unwrap();
        let (x, y) = hud.target_centre("button/axiom.session.save").unwrap();
        app.ui_host_cursor = [x, y];
        let left = |state| WindowEvent::MouseInput {
            device_id: winit::event::DeviceId::dummy(),
            state,
            button: MouseButton::Left,
        };
        assert!(app.ui_host_pointer(&left(ElementState::Pressed)));
        app.drop_content_hud(&anyhow::anyhow!("test"));
        assert!(app.ui_host_pointer(&left(ElementState::Released)));
        assert!(!app.ui_host_pointer(&left(ElementState::Pressed)));
        assert!(!app.ui_host_pointer(&left(ElementState::Released)));
    }

    /// A click waiting for its frame runs in the world it was made in only: another world with
    /// the same control does not get it, nor a click on the old world's HUD still on screen.
    #[test]
    fn a_waiting_hud_click_does_not_reach_another_world() {
        let mut app = play_app("adv");
        let save = |app: &mut App| {
            let hud = app.content_hud.as_ref().unwrap();
            let (x, y) = hud.target_centre("button/axiom.session.save").unwrap();
            app.ui_host_cursor = [x, y];
            for state in [ElementState::Pressed, ElementState::Released] {
                assert!(app.ui_host_pointer(&WindowEvent::MouseInput {
                    device_id: winit::event::DeviceId::dummy(),
                    state,
                    button: MouseButton::Left,
                }));
            }
        };
        save(&mut app);
        let action = app.take_hud_action([1280, 720], 1.0);
        assert!(matches!(action, Some(Action::Save)));
        save(&mut app);
        app.runtime = play_app("axiom-town").runtime;
        assert!(app.take_hud_action([1280, 720], 1.0).is_none());
        app.content_hud.as_mut().unwrap().mark_drawn();
        save(&mut app);
        let action = app.take_hud_action([1280, 720], 1.0);
        assert!(matches!(action, Some(Action::Save)), "its own click runs");
        app.runtime = play_app("adv").runtime;
        save(&mut app);
        assert!(
            app.take_hud_action([1280, 720], 1.0).is_none(),
            "clicked on the HUD of the world before"
        );
    }

    #[test]
    fn the_axiom_ui_overlay_owns_its_clicks_and_hands_back_the_rest() {
        let world =
            serde_json::from_str(include_str!("../../../content/two-cameras/world.json")).unwrap();
        let registry = crate::installed_registry();
        let store = Store::memory_with(registry.authoring.clone(), world).unwrap();
        let mut app = App::new(RunOptions::default(), registry, store).unwrap();
        let mut host = crate::ui_host::UiHost::fps_hud().unwrap();
        host.layout(1280, 720, 1.0).unwrap();
        host.mark_shown();
        let (cx, cy) = host.target_centre("fps_chip").unwrap();
        app.ui_host = Some(host);
        let device_id = winit::event::DeviceId::dummy();
        let moved = |x: f32, y: f32| WindowEvent::CursorMoved {
            device_id,
            position: winit::dpi::PhysicalPosition::new(f64::from(x), f64::from(y)),
        };
        let left = |pressed: bool| WindowEvent::MouseInput {
            device_id,
            state: if pressed {
                ElementState::Pressed
            } else {
                ElementState::Released
            },
            button: MouseButton::Left,
        };
        let detail = |app: &App| app.ui_host.as_ref().unwrap().detail();
        // On the readout: both halves are the overlay's (egui and the game never see them).
        assert!(!app.ui_host_pointer(&moved(cx, cy)));
        assert!(app.ui_host_pointer(&left(true)));
        assert!(app.ui_host_pointer(&left(false)));
        assert!(detail(&app));
        // Elsewhere: both halves go on to egui and the game.
        assert!(!app.ui_host_pointer(&moved(640.0, 360.0)));
        assert!(!app.ui_host_pointer(&left(true)));
        assert!(!app.ui_host_pointer(&left(false)));
        // The game captures the pointer while the readout is held: the release is still the
        // overlay's (egui and the game never saw its press) but completes nothing.
        app.ui_host_pointer(&moved(cx, cy));
        assert!(app.ui_host_pointer(&left(true)));
        app.captured = true;
        assert!(app.ui_host_pointer(&left(false)));
        assert!(detail(&app));
        // Mouse look: a press over the readout is the game's, and so is its release, even
        // right after a press the overlay took.
        app.captured = false;
        assert!(app.ui_host_pointer(&left(true)));
        app.captured = true;
        assert!(!app.ui_host_pointer(&left(true)));
        assert!(!app.ui_host_pointer(&left(false)));
        app.captured = false;
        // Focus lost mid-press (Alt+Tab while holding the readout): the release that comes
        // later is still the overlay's, and the cancelled click toggled nothing.
        assert!(app.ui_host_pointer(&left(true)));
        app.ui_host_window(&WindowEvent::Focused(false));
        assert!(app.ui_host_pointer(&left(false)));
        assert!(detail(&app));
        // The cursor leaves mid-press and the release comes before any move back in: no click.
        assert!(app.ui_host_pointer(&left(true)));
        app.ui_host_window(&WindowEvent::CursorLeft { device_id });
        assert!(app.ui_host_pointer(&left(false)));
        assert!(detail(&app));
        // Back in without a move yet: the last position is gone, a press is the game's.
        assert!(!app.ui_host_pointer(&left(true)));
        assert!(!app.ui_host_pointer(&left(false)));
        app.ui_host_pointer(&moved(cx, cy));
        // Captured and released again while the readout is held (Enter, then Tab for the
        // console): the release over the readout completes nothing.
        assert!(app.ui_host_pointer(&left(true)));
        app.ui_host_capture_started();
        assert!(app.ui_host_pointer(&left(false)));
        assert!(detail(&app));
        // After all that, a plain click on the readout still works, and the next click
        // elsewhere is the game's.
        app.ui_host_pointer(&moved(cx, cy));
        assert!(app.ui_host_pointer(&left(true)));
        assert!(app.ui_host_pointer(&left(false)));
        assert!(!detail(&app));
        app.ui_host_pointer(&moved(640.0, 360.0));
        assert!(!app.ui_host_pointer(&left(true)));
        assert!(!app.ui_host_pointer(&left(false)));
        // An egui window dragged under the readout: a press on its widgets is egui's, and so is
        // the release; the readout does not toggle.
        let hover = |ctx: &egui::Context| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                events: vec![egui::Event::PointerMoved(egui::pos2(cx, cy))],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::Window::new("console")
                    .fixed_pos(egui::Pos2::ZERO)
                    .fixed_size(egui::vec2(400.0, 200.0))
                    .show(ctx, |ui| ui.label("under the readout"));
            });
        };
        app.ui_host_pointer(&moved(cx, cy));
        hover(&app.ctx);
        hover(&app.ctx);
        let before = detail(&app);
        assert!(app.egui_under_pointer());
        assert!(!app.ui_host_pointer(&left(true)));
        assert!(!app.ui_host_pointer(&left(false)));
        assert_eq!(detail(&app), before);
        // A background panel under the readout (play-mode HUDs fill the screen) is not a
        // window: the readout still takes its click.
        app.ctx = egui::Context::default();
        let panel = |ctx: &egui::Context| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                events: vec![egui::Event::PointerMoved(egui::pos2(cx, cy))],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| ui.label("title"));
            });
        };
        panel(&app.ctx);
        panel(&app.ctx);
        assert!(!app.egui_under_pointer());
        assert!(app.ui_host_pointer(&left(true)));
        assert!(app.ui_host_pointer(&left(false)));
        assert_ne!(detail(&app), before);
        app.ui_host_pointer(&moved(640.0, 360.0));
        // Touch and pen are not the overlay's (M1 limitation; see PLAN.md): they go on to egui
        // and the game as before, even over the readout.
        assert!(
            !app.ui_host_pointer(&WindowEvent::Touch(winit::event::Touch {
                device_id,
                phase: winit::event::TouchPhase::Started,
                location: winit::dpi::PhysicalPosition::new(f64::from(cx), f64::from(cy)),
                force: None,
                id: 1,
            }))
        );
        // Other buttons are never the overlay's, even on the readout, and do not toggle it.
        app.ui_host_pointer(&moved(cx, cy));
        let before = detail(&app);
        for state in [ElementState::Pressed, ElementState::Released] {
            assert!(!app.ui_host_pointer(&WindowEvent::MouseInput {
                device_id,
                state,
                button: MouseButton::Right,
            }));
        }
        assert_eq!(detail(&app), before);
        // Without a host nothing is taken.
        app.ui_host = None;
        assert!(!app.ui_host_pointer(&left(true)));
    }

    fn editor_app() -> App {
        let world =
            serde_json::from_str(include_str!("../../../content/two-cameras/world.json")).unwrap();
        editor_app_with(world)
    }

    /// Two Cameras plus 256 spinning boxes. A 1,000,000-tick scenario on the plain world
    /// finishes in ~2.5 s (debug), which a loaded machine can spend drawing one or two
    /// editor frames; the scenario-job tests then saw a finished job instead of a running
    /// one. With ~0.15 ms per tick here a long run needs minutes, so "still running when
    /// the test cancels it or the watchdog fires" no longer depends on scheduling.
    fn busy_editor_app() -> App {
        let mut world: serde_json::Value =
            serde_json::from_str(include_str!("../../../content/two-cameras/world.json")).unwrap();
        for i in 0..256 {
            let id = format!("spin/{i}");
            world["entities"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":id,"components":{
                "core.transform":{"position":[i % 16, 0, i / 16]},
                "core.motion":{"angular_velocity":[0,0.7,0]}}}));
            world["scenes"][0]["entities"]
                .as_array_mut()
                .unwrap()
                .push(json!(id));
        }
        editor_app_with(serde_json::from_value(world).unwrap())
    }

    fn editor_app_with(world: World) -> App {
        editor_app_with_registry(world, crate::installed_registry())
    }
    fn editor_app_with_registry(world: World, registry: crate::world::RuntimeRegistry) -> App {
        let store = Store::memory_with(registry.authoring.clone(), world).unwrap();
        App::new(
            RunOptions {
                mode: RunMode::Editor {
                    selected: None,
                    pack: None,
                },
                load_slot: None,
                replace_world: false,
                db: PathBuf::new(),
                port: 0,
                smoke_frames: None,
                screenshot: None,
                start_play: false,
                ..Default::default()
            },
            registry,
            store,
        )
        .unwrap()
    }

    fn scenario_file(name: &str, ticks: u32) -> String {
        let dir = std::env::temp_dir().join(format!("axiom-scenario-jobs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(
            &path,
            json!({"ticks":ticks,"assertions":[{"kind":"finite"}]}).to_string(),
        )
        .unwrap();
        path.to_string_lossy().into_owned()
    }

    /// Draws one editor frame the way `App::frame` does (poll jobs, then draw).
    fn draw(app: &mut App, ctx: &egui::Context) -> std::time::Duration {
        let started = Instant::now();
        let editor = app.editor.as_mut().unwrap();
        editor.poll_jobs();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 760.0),
                )),
                ..Default::default()
            },
            |ctx| {
                let _ = editor.draw(ctx, &app.runtime);
            },
        );
        started.elapsed()
    }

    fn wait_result(app: &mut App, ctx: &egui::Context, path: &str) -> serde_json::Value {
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        loop {
            draw(app, ctx);
            let editor = app.editor.as_ref().unwrap();
            if editor.scenario_job.is_none() {
                return editor.scenario_results[path].clone();
            }
            assert!(Instant::now() < deadline, "scenario result never arrived");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn editor_scenario_runs_in_background_with_progress_cancel_and_result() {
        let mut app = busy_editor_app();
        let ctx = egui::Context::default();
        let long = scenario_file("long.scenario.json", 1_000_000);
        let started = Instant::now();
        app.editor_action(editor::Action::RunScenario { path: long.clone() })
            .unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "starting a scenario must not run it on the main thread"
        );
        // The UI keeps drawing while the worker advances.
        let mut frames = 0;
        let mut last = 0;
        let mut slowest = std::time::Duration::ZERO;
        // The first frame builds egui's font atlas and layout caches (hundreds of ms in a
        // loaded debug build) and says nothing about the worker, so it is not timed.
        draw(&mut app, &ctx);
        while frames < 5 || last == 0 {
            slowest = slowest.max(draw(&mut app, &ctx));
            frames += 1;
            last = app
                .editor
                .as_ref()
                .unwrap()
                .scenario_job
                .as_ref()
                .unwrap()
                .progress()
                .0;
            assert!(frames < 100_000, "scenario never progressed");
        }
        println!("{frames} editor frames drawn while the scenario ran; slowest {slowest:?}");
        assert!(slowest < std::time::Duration::from_millis(250));
        let observed = app.observation().metrics["editor"]["jobs"].clone();
        assert_eq!(observed[0]["kind"], "scenario");
        assert_eq!(observed[0]["total"], 1_000_000);
        assert!(observed[0]["done"].as_u64().unwrap() < 1_000_000);
        // Only one scenario job at a time.
        assert!(app
            .editor_action(editor::Action::RunScenario { path: long.clone() })
            .is_err());
        app.editor_action(editor::Action::CancelScenario).unwrap();
        let result = wait_result(&mut app, &ctx, &long);
        assert_eq!(result["ok"], false);
        assert_eq!(result["stopped"], "cancelled");
        assert_eq!(result["diagnostics"][0]["code"], "scenario_cancelled");
        let editor = app.editor.as_ref().unwrap();
        assert!(editor.error && editor.status.contains("cancelled"));
        assert_eq!(app.observation().metrics["editor"]["jobs"], json!([]));
        assert_eq!(
            app.observation().metrics["editor"]["last_job"]["state"],
            "cancelled"
        );
        // A short scenario delivers its PASS result to the tab.
        let short = scenario_file("short.scenario.json", 30);
        app.editor_action(editor::Action::RunScenario {
            path: short.clone(),
        })
        .unwrap();
        let result = wait_result(&mut app, &ctx, &short);
        assert_eq!(result["ok"], true);
        assert_eq!(result["ticks"], 30);
        assert!(result["state_hash"].is_string());
        assert!(app.editor.as_ref().unwrap().status.contains("passed"));
    }

    #[test]
    fn editor_scenario_watchdog_stops_a_long_run() {
        let mut app = busy_editor_app();
        app.scenario_timeout = std::time::Duration::from_millis(30);
        let ctx = egui::Context::default();
        let long = scenario_file("watchdog.scenario.json", 1_000_000);
        app.editor_action(editor::Action::RunScenario { path: long.clone() })
            .unwrap();
        let result = wait_result(&mut app, &ctx, &long);
        assert_eq!(result["ok"], false);
        assert_eq!(result["stopped"], "timed_out");
        // Same input and revision through the synchronous CLI path is unaffected.
        let scenario =
            serde_json::from_value(json!({"ticks":30,"assertions":[{"kind":"finite"}]})).unwrap();
        let (rev, world) = app.store.current().unwrap();
        let cli = crate::scenario::run(world, rev, app.runtime.registry_clone(), scenario).unwrap();
        let short = scenario_file("same.scenario.json", 30);
        // The 30 ms watchdog above is only for the long run; under load a 30-tick run plus
        // its runtime build can exceed it, so the comparison run gets a normal budget.
        app.scenario_timeout = std::time::Duration::from_secs(60);
        app.editor_action(editor::Action::RunScenario {
            path: short.clone(),
        })
        .unwrap();
        let background = wait_result(&mut app, &ctx, &short);
        assert_eq!(background["state_hash"], cli["state_hash"], "{background}");
    }

    #[test]
    fn background_activation_keeps_the_last_runtime_until_the_build_is_adopted() {
        let mut app = editor_app();
        app.background_activation = true;
        for _ in 0..10 {
            app.runtime.step(&ActionMap::default());
        }
        let slot = app.runtime.state.compiled.indices["box"];
        let spun = app.runtime.state.transforms[slot].clone();
        let session = app.runtime.runtime_session.clone();
        let generation = app.runtime.state.ids[slot];
        let rev = app.store.revision().unwrap();
        app.editor_action(editor::Action::Write {
            request: Request::Apply {
                expected_rev: Some(rev),
                edits: vec![Edit::set("title", json!("Background activation"))],
            },
            select: None,
        })
        .unwrap();
        // The editor follows the commit at once; the runtime keeps the last good revision.
        assert_eq!(app.editor.as_ref().unwrap().rev, rev + 1);
        assert_eq!(app.runtime.rev, rev);
        assert_eq!(app.runtime.requested_rev, rev + 1);
        assert!(app.observation().metrics["reload"]["pending"]["kind"] == "activation");
        app.runtime.step(&ActionMap::default());
        let tick = app.runtime.state.tick;
        app.finish_activation().unwrap();
        assert_eq!(app.runtime.rev, rev + 1);
        assert_eq!(
            app.runtime.state.compiled.source.title,
            "Background activation"
        );
        // Same carry-over as a synchronous reconcile: session, tick, ids, transforms.
        assert_eq!(app.runtime.runtime_session, session);
        assert_eq!(app.runtime.state.tick, tick);
        assert_eq!(app.runtime.state.ids[slot], generation);
        assert_ne!(
            app.runtime.state.transforms[slot], spun,
            "kept simulating meanwhile"
        );
        let last = app.last_reload.unwrap();
        assert!(last.background && !last.activation_failed && last.rev == rev + 1);
        assert!(app.observation().metrics["reload"]["pending"].is_null());

        // A failed build keeps the last renderable runtime and reports the error.
        app.runtime.requested_rev = rev + 7;
        app.activation = Some(Activation {
            rev: rev + 7,
            job: crate::jobs::Job::spawn("activation", "failing", ACTIVATION_TIMEOUT, |_| {
                Err(anyhow::anyhow!("factory exploded"))
            })
            .unwrap(),
            timings: ReloadTimings::default(),
            cancelled: false,
        });
        app.finish_activation().unwrap();
        assert_eq!(app.runtime.rev, rev + 1);
        assert_eq!(app.observation().activation, "activation_failed");
        assert!(app.last_reload.unwrap().activation_failed);
        assert!(app
            .editor
            .as_ref()
            .unwrap()
            .status
            .contains("activation failed"));
    }

    /// R3 round 3 (F2): a revision whose material pipelines the GPU rejects (`shader_pipeline`,
    /// past the CPU pre-commit checks) is committed but never goes live: the last good runtime
    /// stays active and reports the diagnostic, on the synchronous and the background path;
    /// the next good revision goes live.
    #[test]
    fn a_gpu_pipeline_failure_keeps_the_last_good_revision_active() {
        for background in [false, true] {
            let mut app = editor_app();
            app.background_activation = background;
            let rev = app.store.revision().unwrap();
            app.reload().unwrap();
            app.finish_activation().unwrap();
            assert_eq!(app.runtime.rev, rev);
            app.store
                .apply(Some(rev), vec![Edit::set("title", json!("Bad pipeline"))])
                .unwrap();
            FAIL_SHADER_PIPELINE.with(|f| f.set(true));
            app.reload().unwrap();
            app.finish_activation().unwrap();
            FAIL_SHADER_PIPELINE.with(|f| f.set(false));
            assert_eq!(app.runtime.rev, rev, "background {background}");
            let observed = app.observation();
            assert_eq!(observed.activation, "activation_failed");
            let error = app.runtime.activation_error.clone().expect("reported");
            assert_eq!(
                error["diagnostics"][0]["code"], "shader_pipeline",
                "{error}"
            );
            assert!(app.last_reload.unwrap().activation_failed);
            app.store
                .apply(Some(rev + 1), vec![Edit::set("title", json!("Repaired"))])
                .unwrap();
            app.reload().unwrap();
            app.finish_activation().unwrap();
            assert_eq!(app.runtime.rev, rev + 2, "background {background}");
            assert_eq!(app.observation().activation, "applied");
        }
    }

    #[test]
    fn external_revision_change_list_is_computed_off_the_main_thread() {
        let mut app = editor_app();
        app.background_activation = true;
        let rev = app.store.revision().unwrap();
        app.store
            .apply(
                Some(rev),
                vec![Edit::set("title", json!("External writer"))],
            )
            .unwrap();
        app.reload().unwrap();
        assert_eq!(app.editor.as_ref().unwrap().rev, rev + 1);
        let deadline = Instant::now() + std::time::Duration::from_secs(20);
        while app.changes_job.is_some() {
            app.poll_changes();
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let changes = &app.editor.as_ref().unwrap().changes;
        assert!(changes.iter().any(|c| c.contains("/title")), "{changes:?}");
        app.finish_activation().unwrap();
        assert_eq!(app.runtime.rev, rev + 1);
    }

    // ---- Editor writes on the background writer ----

    /// Editor app on a file database (the writer needs its own connection) with the writer
    /// enabled; `gate` lets a test hold commits in the queue.
    fn writer_app(name: &str, gate: Option<Arc<std::sync::Mutex<()>>>) -> App {
        let dir = std::env::temp_dir().join(format!("axiom-editor-writes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join(name);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", db.display()));
        }
        // The directory is named after the process id, which Windows reuses.
        let _ = std::fs::remove_file(db.with_extension("editor-prefs.json"));
        let world =
            serde_json::from_str(include_str!("../../../content/two-cameras/world.json")).unwrap();
        let registry = crate::installed_registry();
        let store = Store::open_with(&db, registry.authoring.clone(), world).unwrap();
        let mut app = App::new(
            RunOptions {
                mode: RunMode::Editor {
                    selected: Some("box".into()),
                    pack: None,
                },
                load_slot: None,
                replace_world: false,
                db,
                port: 0,
                smoke_frames: None,
                screenshot: None,
                start_play: false,
                ..Default::default()
            },
            registry,
            store,
        )
        .unwrap();
        app.background_activation = true;
        app.enable_writer(gate).unwrap();
        app
    }

    /// Holds `gate` on another thread (the writer then waits before each commit) until the
    /// returned sender is dropped.
    fn hold(gate: &Arc<std::sync::Mutex<()>>) -> std::sync::mpsc::Sender<()> {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let (locked, ready) = std::sync::mpsc::channel();
        let gate = gate.clone();
        std::thread::spawn(move || {
            let _held = gate.lock().unwrap();
            locked.send(()).unwrap();
            let _ = wait.recv();
        });
        ready.recv().unwrap();
        release
    }

    fn move_box(app: &App, x: f32) -> editor::Action {
        editor::Action::Write {
            request: Request::Apply {
                expected_rev: Some(app.editor.as_ref().unwrap().rev),
                edits: vec![Edit::Core(axiom_core::CoreEdit::SetField {
                    target: axiom_core::local::Target::Entity { id: "box".into() },
                    field: "/components/core.transform/position".into(),
                    value: json!([x, 1.0, 0.0]),
                })],
            },
            select: None,
        }
    }

    fn box_x(world: &World) -> f64 {
        world.entity("box").unwrap().components["core.transform"]["position"][0]
            .as_f64()
            .unwrap()
    }

    /// Frame-loop stand-in: polls until the optimistic world of the last write is shown.
    fn wait_ready(app: &mut App) {
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        while app.writes.as_ref().unwrap().busy().is_some() {
            app.poll_writes(std::time::Duration::ZERO).unwrap();
            assert!(Instant::now() < deadline, "write never staged");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn drain(app: &mut App) {
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        while app.writes_pending() > 0 {
            app.poll_writes(std::time::Duration::from_millis(5))
                .unwrap();
            assert!(Instant::now() < deadline, "writes never drained");
        }
    }

    #[test]
    fn queued_editor_writes_commit_in_order_without_blocking_the_main_thread() {
        let gate = Arc::new(std::sync::Mutex::new(()));
        let mut app = writer_app("order.sqlite", Some(gate.clone()));
        let base = app.editor.as_ref().unwrap().rev;
        let held = hold(&gate);
        for x in [1.0, 2.0, 3.0] {
            let started = Instant::now();
            let action = move_box(&app, x);
            app.editor_action(action).unwrap();
            // The commit waits on the writer; submitting never does (debug build bound).
            assert!(started.elapsed() < std::time::Duration::from_millis(250));
            wait_ready(&mut app);
            // Later edits are built on the optimistic world of the queued ones.
            assert_eq!(box_x(&app.editor.as_ref().unwrap().world), x as f64);
        }
        assert_eq!(app.store.revision().unwrap(), base, "nothing committed yet");
        let observed = app.observation().metrics["editor"].clone();
        assert_eq!(observed["pending_commits"], 3);
        assert_eq!(observed["authoring_rev"], base);
        assert_eq!(observed["writes"]["in_flight"]["interrupted"], false);
        assert!(app.editor.as_ref().unwrap().status.contains("Saving"));
        drop(held);
        drain(&mut app);
        // Same order, consecutive revisions, each with exactly its own change.
        assert_eq!(app.store.revision().unwrap(), base + 3);
        for (k, x) in [1.0, 2.0, 3.0].into_iter().enumerate() {
            let rev = base + 1 + k as i64;
            let diff = app
                .store
                .execute(Request::Diff {
                    from_rev: rev - 1,
                    to_rev: rev,
                    offset: 0,
                    limit: Some(8),
                })
                .unwrap();
            let moved = diff["changes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| {
                    c["path"]
                        .as_str()
                        .unwrap()
                        .ends_with("/core.transform/position/0")
                })
                .unwrap_or_else(|| panic!("{diff}"));
            assert_eq!(moved["after"], json!(x), "{diff}");
        }
        let history = app
            .store
            .execute(Request::History { limit: Some(3) })
            .unwrap();
        assert!(history["revisions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["reason"] == "apply"));
        let editor = app.editor.as_ref().unwrap();
        assert_eq!((editor.rev, editor.saving), (base + 3, 0));
        assert_eq!(box_x(&editor.world), 3.0);
        assert_eq!(editor.restore_target(false), Some(base + 2));
        let observed = app.observation().metrics["editor"].clone();
        assert_eq!(observed["pending_commits"], 0);
        assert_eq!(observed["writes"]["committed"], 3);
        assert!(observed["last_commit_ms"].as_f64().unwrap() > 0.0);
        // The runtime follows the last commit.
        app.finish_activation().unwrap();
        assert_eq!(app.runtime.rev, base + 3);
        // Undo goes through the same queue and restores the revision before the last apply.
        app.editor_action(editor::Action::Restore {
            rev: base + 2,
            redo: false,
        })
        .unwrap();
        drain(&mut app);
        let editor = app.editor.as_ref().unwrap();
        assert_eq!(editor.rev, base + 4);
        assert_eq!(box_x(&editor.world), 2.0);
        assert_eq!(editor.restore_target(true), Some(base + 3));
        app.close_writes(std::time::Duration::from_secs(10))
            .unwrap();
    }

    #[test]
    fn ai_commit_during_an_in_flight_editor_write_is_a_conflict_not_an_overwrite() {
        let gate = Arc::new(std::sync::Mutex::new(()));
        let mut app = writer_app("conflict.sqlite", Some(gate.clone()));
        let base = app.editor.as_ref().unwrap().rev;
        let held = hold(&gate);
        for x in [5.0, 6.0] {
            let action = move_box(&app, x);
            app.editor_action(action).unwrap();
            wait_ready(&mut app);
        }
        // An AI edit lands through another connection while the first write waits.
        let mut bridge = Store::open_with(
            &app.options.db,
            app.store.registry.clone(),
            World::empty("x"),
        )
        .unwrap();
        bridge
            .apply(Some(base), vec![Edit::set("title", json!("AI edit"))])
            .unwrap();
        drop(held);
        drain(&mut app);
        // Nothing of the editor's landed on top of it; both edits are reported.
        assert_eq!(app.store.revision().unwrap(), base + 1);
        let (_, world) = app.store.current().unwrap();
        assert_eq!(world.title, "AI edit");
        assert_eq!(box_x(&world), 0.0);
        let editor = app.editor.as_ref().unwrap();
        let codes = editor.problem_codes();
        assert_eq!(codes[0], "revision_conflict", "{codes:?}");
        assert_eq!(codes[1], "write_discarded", "{codes:?}");
        assert!(editor.error && editor.status.contains("Not saved"));
        // The editor shows the database again (the AI revision), not its optimistic world.
        assert_eq!(editor.rev, base + 1);
        assert_eq!(editor.world.title, "AI edit");
        assert_eq!(box_x(&editor.world), 0.0);
        assert_eq!(editor.saving, 0);
        let writes = &app.observation().metrics["editor"]["writes"];
        assert_eq!(
            (writes["failed"].clone(), writes["discarded"].clone()),
            (json!(1), json!(1))
        );
        // Recoverable: the next edit commits normally.
        let action = move_box(&app, 7.0);
        app.editor_action(action).unwrap();
        drain(&mut app);
        assert_eq!(app.store.revision().unwrap(), base + 2);
        assert_eq!(box_x(&app.store.current().unwrap().1), 7.0);
    }

    #[test]
    fn inspector_draft_survives_a_refused_write_until_it_commits() {
        let gate = Arc::new(std::sync::Mutex::new(()));
        let mut app = writer_app("draft-kept.sqlite", Some(gate.clone()));
        let base = app.editor.as_ref().unwrap().rev;
        let held = hold(&gate);
        let action = app
            .editor
            .as_mut()
            .unwrap()
            .test_inspector_apply_position([5.0, 1.0, 0.0]);
        app.editor_action(action).unwrap();
        wait_ready(&mut app);
        // The optimistic world is shown; the Inspector shows its values, nothing unsaved.
        assert!(!app.editor.as_ref().unwrap().dirty());
        // An agent commits first: the editor's write is refused (revision conflict).
        let mut bridge = Store::open_with(
            &app.options.db,
            app.store.registry.clone(),
            World::empty("x"),
        )
        .unwrap();
        bridge
            .apply(Some(base), vec![Edit::set("title", json!("AI edit"))])
            .unwrap();
        drop(held);
        drain(&mut app);
        let editor = app.editor.as_ref().unwrap();
        assert_eq!(editor.rev, base + 1);
        // The person's edit is back as a stale draft on its own revision, mergeable.
        let (dirty, rev, merge_base, edits) = editor.test_draft_state();
        assert!(dirty && merge_base, "{}", editor.status);
        assert_eq!(rev, Some(base));
        assert!(
            edits
                .iter()
                .any(|e| e.to_string().contains("[5.0,1.0,0.0]")),
            "{edits:?}"
        );
        assert!(
            editor.status.contains("kept as an unsaved draft"),
            "{}",
            editor.status
        );

        // A write that commits drops the kept draft.
        let mut app = writer_app("draft-committed.sqlite", None);
        let action = app
            .editor
            .as_mut()
            .unwrap()
            .test_inspector_apply_position([6.0, 1.0, 0.0]);
        app.editor_action(action).unwrap();
        drain(&mut app);
        let editor = app.editor.as_mut().unwrap();
        assert!(!editor.dirty(), "{}", editor.status);
        assert!(!editor.restore_submitted(), "nothing left to restore");
    }

    #[test]
    fn a_draft_is_saved_also_when_the_commit_overtakes_its_staging() {
        let mut app = writer_app("draft-overtaken.sqlite", None);
        let action = app
            .editor
            .as_mut()
            .unwrap()
            .test_inspector_apply_position([6.0, 1.0, 0.0]);
        app.editor_action(action).unwrap();
        // The optimistic world does not arrive before the commit.
        let (hold, held) = std::sync::mpsc::channel::<()>();
        let staging = &mut app.writes.as_mut().unwrap().staging;
        let (seq, job) = staging.take().unwrap();
        job.detach();
        let late = crate::jobs::Job::spawn(
            "stage",
            "held".to_owned(),
            std::time::Duration::from_secs(60),
            move |_| {
                let _ = held.recv();
                anyhow::bail!("too late")
            },
        );
        *staging = Some((seq, late.unwrap()));
        drain(&mut app);
        drop(hold);
        let editor = app.editor.as_ref().unwrap();
        assert!(editor.status.contains("Committed"), "{}", editor.status);
        assert_eq!(box_x(&editor.world), 6.0);
        assert!(!editor.dirty(), "what was saved is no unsaved draft");
    }

    fn editor_view(
        dock: Option<&str>,
        play: Option<bool>,
        command: &str,
        arg: Option<&str>,
    ) -> Request {
        Request::EditorView {
            select: vec![],
            focus: false,
            dock: dock.map(str::to_owned),
            capture: None,
            play,
            open: None,
            command: Some(command.to_owned()),
            arg: arg.map(str::to_owned),
        }
    }

    /// Frames as `App::frame` runs them: draws, then hands the editor's actions to the host.
    fn frame_with_actions(app: &mut App, ctx: &egui::Context) {
        let editor = app.editor.as_mut().unwrap();
        editor.poll_jobs();
        let mut actions = vec![];
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 760.0),
                )),
                ..Default::default()
            },
            |ctx| actions = editor.draw(ctx, &app.runtime),
        );
        for action in editor::coalesce(actions) {
            app.editor_action(action).unwrap();
        }
    }

    /// A stale Inspector draft: typed on `box`, then an agent commits a revision.
    fn stale_draft(app: &mut App) {
        let base = app.editor.as_ref().unwrap().rev;
        app.editor.as_mut().unwrap().test_type_label("box", "Mine");
        let mut bridge = Store::open_with(
            &app.options.db,
            app.store.registry.clone(),
            World::empty("x"),
        )
        .unwrap();
        bridge
            .apply(Some(base), vec![Edit::set("title", json!("AI edit"))])
            .unwrap();
        app.reload().unwrap();
        assert_eq!(app.editor.as_ref().unwrap().rev, base + 1);
    }

    /// R8 F7 + F6 (recheck): an `editor_view` request the editor refuses changes nothing:
    /// the command, its argument and the merge source are checked before the dock switches
    /// or Play starts.
    #[test]
    fn a_refused_editor_view_request_switches_no_dock_and_starts_no_play() {
        let mut app = writer_app("view-refused.sqlite", None);
        let ctx = egui::Context::default();
        draw(&mut app, &ctx);
        stale_draft(&mut app);
        assert!(!app.editor.as_ref().unwrap().test_dock_shows("history"));
        let error = app
            .runtime_request(editor_view(
                Some("history"),
                None,
                "merge.open",
                Some("proposal:1"),
            ))
            .unwrap_err();
        let response = axiom_core::error_response(&error);
        assert_eq!(
            response["diagnostics"][0]["code"], "editor_dirty",
            "{response}"
        );
        draw(&mut app, &ctx);
        assert!(
            !app.editor.as_ref().unwrap().test_dock_shows("history"),
            "the dock did not switch"
        );
        // The draft merge itself is the agent's to open, with the dock switch.
        app.runtime_request(editor_view(
            Some("history"),
            None,
            "merge.open",
            Some("draft"),
        ))
        .unwrap();
        draw(&mut app, &ctx);
        assert!(app.editor.as_ref().unwrap().test_dock_shows("history"));
        app.editor.as_mut().unwrap().close_merge();
        // A clean editor: an invalid ui.select argument is refused before Play starts.
        app.editor.as_mut().unwrap().reset_draft();
        assert!(!app.editor.as_ref().unwrap().dirty());
        let error = app
            .runtime_request(editor_view(None, Some(true), "ui.select", Some("nope")))
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("no widget 'nope'"),
            "{error:#}"
        );
        assert!(!app.editor.as_ref().unwrap().previewing, "Play not started");
        assert!(app.editing());
    }

    /// R8 N1: a draft merge an agent commits through `editor_view` is built in the
    /// background and written on a later frame; History records it as the agent's.
    #[test]
    fn an_agents_draft_merge_commit_is_recorded_as_the_agents() {
        let mut app = writer_app("merge-author.sqlite", None);
        let ctx = egui::Context::default();
        stale_draft(&mut app);
        let wait = |app: &mut App, what: &str, done: &dyn Fn(&App) -> bool| {
            let deadline = Instant::now() + std::time::Duration::from_secs(30);
            while !done(app) {
                assert!(Instant::now() < deadline, "{what} never finished");
                std::thread::sleep(std::time::Duration::from_millis(2));
                frame_with_actions(app, &ctx);
                drain(app);
            }
        };
        app.runtime_request(editor_view(None, None, "merge.open", Some("draft")))
            .unwrap();
        wait(&mut app, "merge listing", &|app| {
            app.editor.as_ref().unwrap().merge.prepared.is_some()
        });
        let base = app.store.revision().unwrap();
        app.requester = Author::Agent;
        let committed = app.runtime_request(editor_view(None, None, "merge.commit", None));
        app.requester = Author::Human;
        committed.unwrap();
        wait(&mut app, "merge commit", &|app| {
            app.editor.as_ref().unwrap().merge.source.is_none()
        });
        drain(&mut app);
        assert_eq!(app.store.revision().unwrap(), base + 1);
        let rows = app
            .store
            .execute(Request::History { limit: Some(1) })
            .unwrap()["revisions"]
            .clone();
        assert_eq!(rows[0]["rev"], base + 1);
        assert_eq!(rows[0]["author"], "agent", "{rows}");
        assert_eq!(app.requester, Author::Human);
    }

    #[test]
    fn a_refused_draft_never_replaces_unsaved_typing_on_another_object() {
        let gate = Arc::new(std::sync::Mutex::new(()));
        let mut app = writer_app("draft-other.sqlite", Some(gate.clone()));
        let base = app.editor.as_ref().unwrap().rev;
        let held = hold(&gate);
        let action = app
            .editor
            .as_mut()
            .unwrap()
            .test_inspector_apply_position([5.0, 1.0, 0.0]);
        app.editor_action(action).unwrap();
        wait_ready(&mut app);
        // While draft A (box) waits, the person types into draft B (marker).
        app.editor
            .as_mut()
            .unwrap()
            .test_type_label("marker", "Typed B");
        let mut bridge = Store::open_with(
            &app.options.db,
            app.store.registry.clone(),
            World::empty("x"),
        )
        .unwrap();
        bridge
            .apply(Some(base), vec![Edit::set("title", json!("AI edit"))])
            .unwrap();
        drop(held);
        drain(&mut app);
        let editor = app.editor.as_ref().unwrap();
        assert_eq!(editor.rev, base + 1);
        // B stays as typed; A's unsaved edit is reported with its edit batch (R8 F1).
        assert!(editor.dirty());
        assert_eq!(
            editor.test_selected_label(),
            (Some("marker".into()), Some("Typed B".into()))
        );
        assert!(
            editor.status.contains("Your edit of box was not saved")
                && editor.status.contains("[5.0,1.0,0.0]"),
            "{}",
            editor.status
        );
    }

    #[test]
    fn undo_queued_behind_a_pending_write_and_blocked_writes_say_why() {
        let gate = Arc::new(std::sync::Mutex::new(()));
        let mut app = writer_app("undo.sqlite", Some(gate.clone()));
        let base = app.editor.as_ref().unwrap().rev;
        let held = hold(&gate);
        let action = move_box(&app, 4.0);
        app.editor_action(action).unwrap();
        wait_ready(&mut app);
        // Ctrl+Z right after a drag: the step it undoes is still being committed.
        assert!(app.editor.as_ref().unwrap().restore_target(false).is_none());
        app.editor_action(editor::Action::Restore {
            rev: 0,
            redo: false,
        })
        .unwrap();
        // Nothing can be built on an undo before it commits: refused with a reason.
        let action = move_box(&app, 9.0);
        let refused = app.editor_action(action).unwrap_err();
        let response = axiom_core::error_response(&refused);
        assert_eq!(response["diagnostics"][0]["code"], "editor_saving");
        // Play waits for committed revisions too.
        assert!(app.editor_action(editor::Action::Play).is_err());
        drop(held);
        drain(&mut app);
        assert_eq!(app.store.revision().unwrap(), base + 2);
        let history = app
            .store
            .execute(Request::History { limit: Some(1) })
            .unwrap();
        assert_eq!(history["revisions"][0]["reason"], format!("restore:{base}"));
        let editor = app.editor.as_ref().unwrap();
        assert_eq!(box_x(&editor.world), 0.0);
        assert_eq!(editor.restore_target(true), Some(base + 1));
    }

    #[test]
    fn closing_flushes_queued_writes_and_reports_unconfirmed_ones() {
        let gate = Arc::new(std::sync::Mutex::new(()));
        let mut app = writer_app("flush.sqlite", Some(gate.clone()));
        let base = app.editor.as_ref().unwrap().rev;
        let held = hold(&gate);
        for x in [1.5, 2.5] {
            let action = move_box(&app, x);
            app.editor_action(action).unwrap();
            wait_ready(&mut app);
        }
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            drop(held);
        });
        app.close_writes(std::time::Duration::from_secs(20))
            .unwrap();
        assert_eq!(app.store.revision().unwrap(), base + 2);
        assert_eq!(box_x(&app.store.current().unwrap().1), 2.5);

        // A writer that cannot finish in time: reported, never silently dropped.
        let mut app = writer_app("flush-timeout.sqlite", Some(gate.clone()));
        let held = hold(&gate);
        let action = move_box(&app, 8.0);
        app.editor_action(action).unwrap();
        let error = app
            .close_writes(std::time::Duration::from_millis(200))
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("1 edit(s) not confirmed"),
            "{error:#}"
        );
        drop(held);
        // The aborted writer refuses the edit that never started; nothing half-lands.
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(app.store.revision().unwrap(), base);
    }

    #[test]
    fn failed_editor_write_is_a_problem_and_the_queue_keeps_working() {
        let mut app = writer_app("failure.sqlite", None);
        let base = app.editor.as_ref().unwrap().rev;
        app.editor_action(editor::Action::Write {
            request: Request::Apply {
                expected_rev: Some(base),
                edits: vec![Edit::Core(axiom_core::CoreEdit::SetField {
                    target: axiom_core::local::Target::Entity {
                        id: "missing".into(),
                    },
                    field: "/label".into(),
                    value: json!("x"),
                })],
            },
            select: None,
        })
        .unwrap();
        drain(&mut app);
        assert_eq!(app.store.revision().unwrap(), base);
        let editor = app.editor.as_ref().unwrap();
        assert!(editor.error);
        assert_eq!(editor.problem_codes().len(), 1);
        assert_eq!(app.writes.as_ref().unwrap().failed, 1);
        // Refused while staging: the editor never showed it.
        assert_eq!(box_x(&editor.world), 0.0);
        let action = move_box(&app, 3.0);
        app.editor_action(action).unwrap();
        drain(&mut app);
        assert_eq!(app.store.revision().unwrap(), base + 1);
    }

    #[test]
    fn editor_view_command_replies_after_its_commit_and_waits_its_turn() {
        let gate = Arc::new(std::sync::Mutex::new(()));
        let mut app = writer_app("bridge.sqlite", Some(gate.clone()));
        let base = app.editor.as_ref().unwrap().rev;
        let entities = app.editor.as_ref().unwrap().world.entities.len();
        let held = hold(&gate);
        let command = |app: &mut App| {
            let (reply, response) = std::sync::mpsc::sync_channel(1);
            let request = crate::bridge::RuntimeRequest {
                deadline: Instant::now() + std::time::Duration::from_secs(30),
                request: Request::EditorView {
                    select: vec![],
                    focus: false,
                    dock: None,
                    capture: None,
                    play: None,
                    open: None,
                    command: Some("object.cube".into()),
                    arg: None,
                },
                reply,
            };
            (app.handle_command(request), response)
        };
        let (deferred, first) = command(&mut app);
        assert!(deferred.is_none());
        // While the first cube is being staged a second command waits for the next frame.
        let (deferred, second) = command(&mut app);
        let deferred = deferred.expect("postponed while staging");
        wait_ready(&mut app);
        assert!(app.handle_command(deferred).is_none());
        wait_ready(&mut app);
        assert!(first.try_recv().is_err(), "replied before the commit");
        drop(held);
        drain(&mut app);
        // Each reply is sent once its own write committed. The editor adopts revisions when
        // its queue drains, so the first reply names its commit in `writes`.
        let reply = first.recv().unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["editor"]["writes"]["last_commit_rev"], base + 1);
        let reply = second.recv().unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["editor"]["authoring_rev"], base + 2);
        assert_eq!(reply["editor"]["pending_commits"], 0);
        assert_eq!(app.store.revision().unwrap(), base + 2);
        assert_eq!(
            app.editor.as_ref().unwrap().world.entities.len(),
            entities + 2
        );
    }

    #[test]
    fn revisions_record_the_person_the_agent_and_the_approved_proposal() {
        let mut app = writer_app("authors.sqlite", None);
        let base = app.store.revision().unwrap();
        // The person: an editor write on the background writer.
        let action = move_box(&app, 2.0);
        app.editor_action(action).unwrap();
        drain(&mut app);
        // An agent through the bridge: editor_view {command} queues on the same writer.
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        let request = crate::bridge::RuntimeRequest {
            deadline: Instant::now() + std::time::Duration::from_secs(30),
            request: Request::EditorView {
                select: vec![],
                focus: false,
                dock: None,
                capture: None,
                play: None,
                open: None,
                command: Some("object.cube".into()),
                arg: None,
            },
            reply,
        };
        assert!(app.handle_command(request).is_none());
        drain(&mut app);
        assert_eq!(response.recv().unwrap()["ok"], true);
        assert_eq!(
            app.requester,
            Author::Human,
            "back to the person after the request"
        );
        // A proposal approved in the editor's Proposals tab.
        app.store
            .execute(Request::Propose {
                expected_rev: None,
                edits: vec![Edit::set("title", json!("Proposed"))],
                note: "title".into(),
            })
            .unwrap();
        app.editor_action(editor::Action::ResolveProposal {
            id: 1,
            approve: true,
            rebase: false,
            keep: None,
            expected_rev: None,
        })
        .unwrap();
        drain(&mut app);
        let rows = app
            .store
            .execute(Request::History { limit: Some(3) })
            .unwrap()["revisions"]
            .clone();
        let who: Vec<(Value, Value)> = rows
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["author"].clone(),
                    r.get("proposal").cloned().unwrap_or(Value::Null),
                )
            })
            .collect();
        assert_eq!(
            who,
            [
                (json!("human"), json!(1)),
                (json!("agent"), Value::Null),
                (json!("human"), Value::Null)
            ]
        );
        assert_eq!(rows[2]["rev"], base + 1);
        // The History tab gets the same rows.
        app.editor.as_mut().unwrap().set_history(&rows);
    }

    #[test]
    fn stalled_writer_is_detached_reported_and_editing_continues() {
        let gate = Arc::new(std::sync::Mutex::new(()));
        let mut app = writer_app("stall.sqlite", Some(gate.clone()));
        let base = app.editor.as_ref().unwrap().rev;
        {
            let writes = app.writes.as_mut().unwrap();
            writes.commit_timeout = std::time::Duration::from_millis(20);
            writes.commit_grace = std::time::Duration::from_millis(40);
        }
        let held = hold(&gate);
        let action = move_box(&app, 6.0);
        app.editor_action(action).unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while app.writes.as_ref().is_some_and(|w| w.stalled.is_none()) {
            app.poll_writes(std::time::Duration::ZERO).unwrap();
            assert!(Instant::now() < deadline, "watchdog never fired");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let editor = app.editor.as_ref().unwrap();
        assert_eq!(editor.problem_codes()[0], "writer_stalled");
        assert_eq!(editor.saving, 0);
        assert_eq!(box_x(&editor.world), 0.0, "optimistic world reverted");
        // A replacement writer took over, under the same watchdog; the stall stays visible.
        let writes = app.writes.as_ref().expect("replacement writer");
        assert_eq!(writes.commit_timeout, std::time::Duration::from_millis(20));
        assert!(app.observation().metrics["editor"]["writes"]["stalled"].is_string());
        // The next edit goes to it: submitting returns at once, the commit lands later.
        let action = move_box(&app, 2.0);
        app.editor_action(action).unwrap();
        assert_eq!(
            app.writes_pending(),
            1,
            "queued, not committed on this thread"
        );
        {
            let writes = app.writes.as_mut().unwrap();
            writes.commit_timeout = crate::writer::COMMIT_TIMEOUT;
            writes.commit_grace = crate::writer::COMMIT_GRACE;
        }
        drain(&mut app);
        assert_eq!(app.store.revision().unwrap(), base + 1);
        assert_eq!(box_x(&app.store.current().unwrap().1), 2.0);
        drop(held);
        std::thread::sleep(std::time::Duration::from_millis(200));
        // The detached writer refused the edit it had not started.
        assert_eq!(app.store.revision().unwrap(), base + 1);
    }

    #[test]
    fn approving_a_proposal_cannot_let_undo_revert_a_foreign_commit() {
        let gate = Arc::new(std::sync::Mutex::new(()));
        let mut app = writer_app("approve-cas.sqlite", Some(gate.clone()));
        let base = app.editor.as_ref().unwrap().rev;
        app.store
            .execute(Request::Propose {
                expected_rev: None,
                edits: vec![Edit::set("title", json!("Proposed"))],
                note: "title".into(),
            })
            .unwrap();
        let held = hold(&gate);
        // The person approves with rebase (no explicit revision) while the editor is at base.
        app.editor_action(editor::Action::ResolveProposal {
            id: 1,
            approve: true,
            rebase: true,
            keep: None,
            expected_rev: None,
        })
        .unwrap();
        // An agent commits through another connection before the approval runs.
        let mut bridge = Store::open_with(
            &app.options.db,
            app.store.registry.clone(),
            World::empty("x"),
        )
        .unwrap();
        bridge
            .apply(
                Some(base),
                vec![Edit::Core(axiom_core::CoreEdit::SetField {
                    target: axiom_core::local::Target::Entity { id: "box".into() },
                    field: "/components/core.transform/position".into(),
                    value: json!([9.0, 1.0, 0.0]),
                })],
            )
            .unwrap();
        drop(held);
        drain(&mut app);
        // The approval was pinned to the revision the editor recorded it against.
        let editor = app.editor.as_ref().unwrap();
        assert_eq!(
            editor.problem_codes()[0],
            "revision_conflict",
            "{:?}",
            editor.problem_codes()
        );
        assert_eq!(app.store.revision().unwrap(), base + 1);
        // Undo has nothing of the approval to revert, so the agent's edit cannot be lost.
        assert_ne!(editor.restore_target(false), Some(base));
        assert_eq!(box_x(&app.store.current().unwrap().1), 9.0);
        // After adopting the agent's revision the approval succeeds and undoes cleanly.
        app.editor_action(editor::Action::ResolveProposal {
            id: 1,
            approve: true,
            rebase: true,
            keep: None,
            expected_rev: None,
        })
        .unwrap();
        drain(&mut app);
        assert_eq!(app.store.revision().unwrap(), base + 2);
        assert_eq!(app.store.current().unwrap().1.title, "Proposed");
        assert_eq!(
            app.editor.as_ref().unwrap().restore_target(false),
            Some(base + 1)
        );
    }

    #[test]
    fn invalid_editor_view_capture_leaves_no_queued_edit_behind() {
        let mut app = writer_app("capture.sqlite", None);
        let base = app.editor.as_ref().unwrap().rev;
        let entities = app.editor.as_ref().unwrap().world.entities.len();
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        let request = crate::bridge::RuntimeRequest {
            deadline: Instant::now() + std::time::Duration::from_secs(30),
            request: Request::EditorView {
                select: vec![],
                focus: false,
                dock: None,
                capture: Some("bad name!".into()),
                play: None,
                open: None,
                command: Some("object.cube".into()),
                arg: None,
            },
            reply,
        };
        assert!(app.handle_command(request).is_none());
        let reply = response.recv().unwrap();
        assert_eq!(reply["ok"], false, "{reply}");
        assert!(reply["error"].as_str().unwrap().contains("capture name"));
        drain(&mut app);
        assert_eq!(app.writes_pending(), 0);
        assert_eq!(app.store.revision().unwrap(), base);
        assert_eq!(app.store.current().unwrap().1.entities.len(), entities);
    }

    /// R3 round 3: a full capture queue refuses `editor_view {command, capture}` before the
    /// command runs (it used to fail after the edit was queued, replying with an error while
    /// the edit still landed).
    #[test]
    fn a_full_capture_queue_refuses_editor_view_before_its_command() {
        let mut app = writer_app("capture-full.sqlite", None);
        let base = app.editor.as_ref().unwrap().rev;
        let entities = app.editor.as_ref().unwrap().world.entities.len();
        let dir = std::env::temp_dir().join(format!("axiom-capture-full-{}", std::process::id()));
        while app.shots.can_enqueue().is_ok() {
            app.shots
                .enqueue(crate::screenshot::Request {
                    path: dir.join("held.png"),
                    view: false,
                    asked: Instant::now(),
                    reply: None,
                    overwrite: true,
                })
                .unwrap();
        }
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        let request = crate::bridge::RuntimeRequest {
            deadline: Instant::now() + std::time::Duration::from_secs(30),
            request: Request::EditorView {
                select: vec![],
                focus: false,
                dock: None,
                capture: Some("after-cube".into()),
                play: None,
                open: None,
                command: Some("object.cube".into()),
                arg: None,
            },
            reply,
        };
        assert!(app.handle_command(request).is_none());
        let reply = response.recv().unwrap();
        assert_eq!(reply["ok"], false, "{reply}");
        assert!(
            reply["error"].as_str().unwrap().contains("already queued"),
            "{reply}"
        );
        drain(&mut app);
        assert_eq!(app.writes_pending(), 0);
        assert_eq!(app.store.revision().unwrap(), base);
        assert_eq!(app.store.current().unwrap().1.entities.len(), entities);
        assert_eq!(app.editor.as_ref().unwrap().world.entities.len(), entities);
    }

    #[test]
    fn runtime_requests_wait_for_activation_on_later_frames_never_past_their_deadline() {
        let mut app = editor_app();
        app.background_activation = true;
        app.editor_play(true).unwrap();
        let rev = app.runtime.rev;
        // A build that only finishes when released stands in for a slow activation.
        let (release, built) = std::sync::mpsc::channel::<()>();
        let world = app.store.current().unwrap().1;
        let registry = app.runtime.registry_clone();
        app.runtime.requested_rev = rev;
        app.activation = Some(Activation {
            rev,
            job: crate::jobs::Job::spawn("activation", "slow", ACTIVATION_TIMEOUT, move |_| {
                let _ = built.recv_timeout(std::time::Duration::from_secs(20));
                WorldRuntime::new(&world, rev, registry)
            })
            .unwrap(),
            timings: ReloadTimings::default(),
            cancelled: false,
        });
        let command = |deadline: std::time::Duration| {
            let (reply, response) = std::sync::mpsc::sync_channel(1);
            (
                crate::bridge::RuntimeRequest {
                    deadline: Instant::now() + deadline,
                    request: Request::Command {
                        command: axiom_core::gameplay::RuntimeCommand::Batch { commands: vec![] },
                        expected_rev: None,
                    },
                    reply,
                },
                response,
            )
        };
        // Returned for a later frame at once instead of waiting on this thread.
        let (request, response) = command(std::time::Duration::from_millis(50));
        let started = Instant::now();
        let deferred = app.handle_command(request).expect("deferred");
        assert!(started.elapsed() < std::time::Duration::from_millis(16));
        assert!(response.try_recv().is_err());
        // Past its deadline it is answered with a diagnostic and never executed.
        std::thread::sleep(std::time::Duration::from_millis(60));
        assert!(app.handle_command(deferred).is_none());
        let reply = response.recv().unwrap();
        assert_eq!(
            reply["diagnostics"][0]["code"], "runtime_timeout",
            "{reply}"
        );
        assert_eq!(reply["live_rev"], rev);
        // Once the build is adopted, a waiting request runs.
        let (request, response) = command(std::time::Duration::from_secs(30));
        let mut waiting = app.handle_command(request).expect("deferred");
        drop(release);
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        loop {
            app.poll_activation().unwrap();
            match app.handle_command(waiting) {
                Some(again) => waiting = again,
                None => break,
            }
            assert!(Instant::now() < deadline, "activation never adopted");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let reply = response.recv().unwrap();
        // An empty batch is refused by the runtime: it ran (not a timeout).
        assert_ne!(
            reply["diagnostics"][0]["code"], "runtime_timeout",
            "{reply}"
        );
    }

    #[test]
    fn reload_assets_is_a_host_request_in_edit_mode_too() {
        let mut app = editor_app();
        assert!(app.editing());
        let cancelled = app
            .runtime_request(Request::ReloadAssets {
                watch: None,
                cancel: true,
            })
            .unwrap();
        assert_eq!(cancelled["cancelled"], false);
        // Starting refuses for this world for its own reason, not because of Play.
        let error = app
            .runtime_request(Request::ReloadAssets {
                watch: None,
                cancel: false,
            })
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("no model assets"),
            "{error:#}"
        );
    }

    #[test]
    fn reload_assets_retries_a_failed_activation_of_the_newest_revision() {
        let mut app = editor_app();
        app.background_activation = true;
        let rev = app.store.revision().unwrap();
        app.store
            .apply(Some(rev), vec![Edit::set("title", json!("Retried"))])
            .unwrap();
        // The build of rev + 1 fails (e.g. a model file was missing).
        app.runtime.requested_rev = rev + 1;
        app.activation = Some(Activation {
            rev: rev + 1,
            job: crate::jobs::Job::spawn("activation", "failing", ACTIVATION_TIMEOUT, |_| {
                Err(anyhow::anyhow!("model file missing"))
            })
            .unwrap(),
            timings: ReloadTimings::default(),
            cancelled: false,
        });
        app.finish_activation().unwrap();
        assert_eq!((app.runtime.rev, app.runtime.requested_rev), (rev, rev + 1));
        // Routine polling does not rebuild the same revision.
        app.reload().unwrap();
        assert!(app.activation.is_none());
        // The file is back: an explicit reload retries that revision.
        let reply = app.reload_assets(None, false).unwrap();
        assert_eq!(reply["retry"], "activation", "{reply}");
        assert_eq!(reply["rev"], rev + 1);
        assert_eq!(reply["live_rev"], rev);
        app.finish_activation().unwrap();
        assert_eq!(app.runtime.rev, rev + 1);
        assert_eq!(app.runtime.state.compiled.source.title, "Retried");
    }

    #[test]
    fn superseded_background_build_is_restarted_for_the_newest_revision() {
        let mut app = editor_app();
        app.background_activation = true;
        let base = app.store.revision().unwrap();
        for (i, title) in ["first", "second", "third"].into_iter().enumerate() {
            app.editor_action(editor::Action::Write {
                request: Request::Apply {
                    expected_rev: Some(base + i as i64),
                    edits: vec![Edit::set("title", json!(title))],
                },
                select: None,
            })
            .unwrap();
        }
        app.finish_activation().unwrap();
        // Adoption follows the newest committed revision, never an intermediate one.
        assert_eq!(app.runtime.rev, base + 3);
        assert_eq!(app.runtime.state.compiled.source.title, "third");
        assert!(app.activation.is_none());
    }

    /// M8 acceptance: a scenario recorded in the editor's Play (keys, a pause and a single
    /// step, a bridge command, the live Inspector reading the selection) replays headless,
    /// the way `axiom scenario FILE` runs it, to the same `state_hash`.
    #[test]
    fn a_play_recording_replays_headless_to_the_same_state_hash() {
        let world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town"),
            &crate::installed_registry().authoring,
        )
        .unwrap()
        .world;
        let registry = crate::installed_registry();
        let store = Store::memory_with(registry.authoring.clone(), world).unwrap();
        let mut app = App::new(
            RunOptions {
                mode: RunMode::Editor {
                    selected: Some("npc/lumi".into()),
                    pack: None,
                },
                load_slot: None,
                replace_world: false,
                db: PathBuf::new(),
                port: 0,
                smoke_frames: None,
                screenshot: None,
                start_play: false,
                ..Default::default()
            },
            registry.clone(),
            store,
        )
        .unwrap();
        let dir = std::env::temp_dir().join(format!("axiom-m8-replay-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        app.editor.as_mut().unwrap().debug.record_dir = dir.clone();
        command(&mut app, "play.record", Some("town-take")).unwrap();
        assert!(!app.editing() && app.runtime.state.tick == 0);
        let press = |app: &mut App, keys: &[KeyCode], frames: usize| {
            app.keys = keys.iter().copied().collect();
            for _ in 0..frames {
                app.advance(1.0 / 60.0);
                app.refresh_live_inspect();
            }
        };
        app.editor.as_mut().unwrap().live.shown = true;
        press(&mut app, &[KeyCode::KeyW, KeyCode::KeyD], 125);
        press(&mut app, &[], 25);
        press(&mut app, &[KeyCode::KeyE], 1);
        press(&mut app, &[], 10);
        // A pause and one Step (an empty input) in the middle.
        command(&mut app, "play.pause", None).unwrap();
        command(&mut app, "play.step", None).unwrap();
        command(&mut app, "play.pause", None).unwrap();
        // A runtime command over the bridge (recorded at the current tick).
        let node = app.runtime.observation();
        let node = serde_json::json!(node)["gameplay"]["node"].clone();
        assert_eq!(node, "lumi", "the walk reached Lumi and talked");
        app.runtime_request(Request::Command {
            command: axiom_core::gameplay::RuntimeCommand::Choose {
                node: "lumi".into(),
                choice: "dance".into(),
            },
            expected_rev: None,
        })
        .unwrap();
        press(&mut app, &[KeyCode::KeyA], 20);
        press(&mut app, &[], 5);
        let ticks = app.runtime.state.tick;
        command(&mut app, "play.stop", None).unwrap();
        // Stopping hands the file to a background job (R8 F11); the frame loop reports it.
        let editor = app.editor.as_mut().unwrap();
        assert!(editor.debug.saving.is_some() && editor.debug.last_recording.is_none());
        assert!(editor.observation()["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|j| j["kind"] == "recording"));
        // The window closes right after Stop: the close path waits for that writer job and
        // collects its result (R8 F11 recheck), not only a recording still running.
        app.close_recording(std::time::Duration::from_secs(30));
        assert!(app.editor.as_ref().unwrap().debug.saving.is_none());
        assert!(app.editing());
        let editor = app.editor.as_ref().unwrap();
        assert!(editor.debug.recorder.is_none());
        let summary = editor
            .debug
            .last_recording
            .clone()
            .expect("recording saved");
        assert_eq!(summary["exact"], true, "{summary}");
        assert_eq!(summary["ticks"], ticks);
        let path = dir.join("town-take.scenario.json");
        assert!(
            editor.status.contains("town-take.scenario.json"),
            "{}",
            editor.status
        );
        // Replay exactly as the CLI does: parse the file, run it on the current revision.
        let raw = std::fs::read_to_string(&path).unwrap();
        let scenario: crate::scenario::Scenario = serde_json::from_str(&raw).unwrap();
        assert!(
            scenario.commands.len() == 1 && scenario.inputs.len() >= 4,
            "{raw}"
        );
        let (rev, world) = app.store.current().unwrap();
        let replay = crate::scenario::run(world.clone(), rev, registry.clone(), scenario).unwrap();
        assert_eq!(replay["ok"], true);
        assert_eq!(replay["state_hash"], summary["state_hash"], "{raw}");
        assert_eq!(replay["ticks"], ticks);
        let hash_check = replay["assertions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["assertion"]["kind"] == "state_hash")
            .unwrap();
        assert_eq!(hash_check["passed"], true);
        // A changed recording no longer passes its own state_hash assertion.
        let mut edited: crate::scenario::Scenario = serde_json::from_str(&raw).unwrap();
        edited.inputs.pop();
        assert!(crate::scenario::run(world, rev, registry, edited).is_err());
        // Never overwritten: the same name is refused while the file exists.
        assert!(command(&mut app, "play.record", Some("town-take")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Records one Play session of `content` driven by `drive`, replays the file the way
    /// `axiom scenario` does and checks the state hash; then checks that the same file
    /// without its `look` / `pointer` operations ends elsewhere (they carried state).
    fn mouse_recording_replays(content: &str, drive: impl FnOnce(&mut App)) -> Value {
        let registry = crate::installed_registry();
        let world = axiom_core::ContentPackage::load(
            format!("{}/../../content/{content}", env!("CARGO_MANIFEST_DIR")),
            &registry.authoring,
        )
        .unwrap()
        .world;
        let store = Store::memory_with(registry.authoring.clone(), world).unwrap();
        let mut app = App::new(
            RunOptions {
                mode: RunMode::Editor {
                    selected: None,
                    pack: None,
                },
                load_slot: None,
                replace_world: false,
                db: PathBuf::new(),
                port: 0,
                smoke_frames: None,
                screenshot: None,
                start_play: false,
                ..Default::default()
            },
            registry.clone(),
            store,
        )
        .unwrap();
        let dir = std::env::temp_dir().join(format!(
            "axiom-mouse-replay-{content}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        app.editor.as_mut().unwrap().debug.record_dir = dir.clone();
        command(&mut app, "play.record", Some("mouse")).unwrap();
        drive(&mut app);
        command(&mut app, "play.stop", None).unwrap();
        app.editor
            .as_mut()
            .unwrap()
            .flush_recording(std::time::Duration::from_secs(30));
        let summary = app
            .editor
            .as_ref()
            .unwrap()
            .debug
            .last_recording
            .clone()
            .expect("recording saved");
        assert_eq!(summary["exact"], true, "{summary}");
        let raw = std::fs::read_to_string(dir.join("mouse.scenario.json")).unwrap();
        let scenario: crate::scenario::Scenario = serde_json::from_str(&raw).unwrap();
        let (rev, world) = app.store.current().unwrap();
        let replay =
            crate::scenario::run(world.clone(), rev, registry.clone(), scenario.clone()).unwrap();
        assert_eq!(replay["state_hash"], summary["state_hash"], "{raw}");
        let mut stripped = scenario;
        let before = stripped.commands.len();
        stripped.commands.retain(|c| {
            !matches!(
                c.operation,
                crate::scenario::ScenarioOperation::Look { .. }
                    | crate::scenario::ScenarioOperation::Pointer { .. }
            )
        });
        assert!(stripped.commands.len() < before, "{raw}");
        stripped.assertions.clear();
        let without = crate::scenario::run(world, rev, registry, stripped).unwrap();
        assert_ne!(without["state_hash"], summary["state_hash"], "{raw}");
        let _ = std::fs::remove_dir_all(&dir);
        serde_json::from_str(&raw).unwrap()
    }

    fn frames(app: &mut App, keys: &[KeyCode], n: usize) {
        app.keys = keys.iter().copied().collect();
        for _ in 0..n {
            app.advance(1.0 / 60.0);
        }
    }

    /// FPS mouse-look (many raw deltas per frame, also after the last step) and fire clicks.
    #[test]
    fn a_recording_with_mouse_look_replays_to_the_same_state_hash() {
        let raw = mouse_recording_replays("fps", |app| {
            for frame in 0..90 {
                for i in 0..5 {
                    app.mouse_look(3.0 + (frame % 7) as f32 * 0.37, (i as f32 - 2.0) * 0.61);
                }
                app.mouse_down = frame % 30 < 4;
                frames(app, &[KeyCode::KeyW], 1);
            }
            app.mouse_down = false;
            app.mouse_look(-40.0, 5.5);
        });
        let ops = raw["commands"].as_array().unwrap();
        assert!(ops.iter().all(|c| c["operation"]["op"] == "look"), "{raw}");
        assert_eq!(ops.len(), 91, "one op per frame plus the trailing one");
        assert_eq!(ops[90]["tick"], raw["ticks"], "after the last step");
    }

    /// Axiom Street click-to-walk: a primary click on the ground sends the hero there.
    #[test]
    fn a_recording_with_click_to_walk_replays_to_the_same_state_hash() {
        mouse_recording_replays("street", |app| {
            frames(app, &[], 10);
            app.send_screen_pointer(
                crate::world::PointerKind::PrimaryDown,
                [0.62, 0.7],
                16.0 / 9.0,
            );
            app.send_screen_pointer(
                crate::world::PointerKind::PrimaryUp,
                [0.62, 0.7],
                16.0 / 9.0,
            );
            frames(app, &[], 90);
            app.send_screen_pointer(
                crate::world::PointerKind::PrimaryDown,
                [0.35, 0.8],
                16.0 / 9.0,
            );
            frames(app, &[], 60);
        });
    }

    /// RTS box selection (down, moves, up) and a right-click order.
    #[test]
    fn a_recording_with_rts_selection_replays_to_the_same_state_hash() {
        use crate::world::PointerKind;
        let raw = mouse_recording_replays("rts", |app| {
            let aspect = 16.0 / 9.0;
            frames(app, &[], 5);
            app.send_screen_pointer(PointerKind::PrimaryDown, [0.05, 0.05], aspect);
            for i in 0..12 {
                let t = 0.05 + i as f32 * 0.075;
                app.send_screen_pointer(PointerKind::Move, [t, t], aspect);
                app.send_screen_pointer(PointerKind::Move, [t + 0.01, t + 0.01], aspect);
                frames(app, &[], 1);
            }
            app.send_screen_pointer(PointerKind::PrimaryUp, [0.95, 0.95], aspect);
            frames(app, &[], 2);
            app.send_screen_pointer(PointerKind::SecondaryDown, [0.3, 0.6], aspect);
            frames(app, &[], 120);
        });
        let moves = raw["commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["operation"]["kind"] == "move")
            .count();
        assert_eq!(moves, 12, "two moves per tick coalesce: {raw}");
    }

    // ---- Round-2 review regressions (R2 recheck) ----

    fn m4_world() -> World {
        axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/m4"),
            &crate::installed_registry().authoring,
        )
        .unwrap()
        .world
    }

    /// Minerals the RTS player spent so far (each `rts.train` of a soldier spends 60).
    fn spent(app: &App) -> Value {
        json!(app.runtime.observation())["rts"]["summary"]["stats"]["spent"].clone()
    }

    fn train(building: &str) -> axiom_core::gameplay::RuntimeCommand {
        axiom_core::gameplay::RuntimeCommand::Call {
            capability: "rts".into(),
            action: "train".into(),
            args: json!({"building":building,"recipe":"soldier","count":1}),
        }
    }

    /// One bridge request handled the way `App::frame` handles it.
    fn bridge_request(app: &mut App, request: Request) -> Value {
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        let mut waiting = Some(crate::bridge::RuntimeRequest {
            deadline: Instant::now() + std::time::Duration::from_secs(30),
            request,
            reply,
        });
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        while let Some(request) = waiting.take() {
            waiting = app.handle_command(request);
            if waiting.is_some() {
                app.poll_activation().unwrap();
                assert!(Instant::now() < deadline, "request never handled");
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        if app.writes.is_some() {
            drain(app);
        }
        response.recv().unwrap()
    }

    /// `axiom play` (no editor) on a file database with a real loopback bridge whose
    /// requests this test's frame loop answers.
    fn bridged_play_app(name: &str, world: World) -> (App, String) {
        let dir = std::env::temp_dir().join(format!("axiom-r2b-bridge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join(name);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", db.display()));
        }
        let registry = crate::installed_registry();
        let store = Store::open_with(&db, registry.authoring.clone(), world).unwrap();
        let mut app = App::new(
            RunOptions {
                mode: RunMode::Play { player: None },
                load_slot: None,
                replace_world: false,
                db: db.clone(),
                port: 0,
                smoke_frames: None,
                screenshot: None,
                start_play: true,
                ..Default::default()
            },
            registry.clone(),
            store,
        )
        .unwrap();
        let (sender, commands) = std::sync::mpsc::sync_channel(32);
        let bridge = Bridge::start_with_runtime(
            db,
            0,
            app.observation.clone(),
            registry.authoring,
            Some(sender),
            None,
        )
        .unwrap();
        let address = bridge.address().to_string();
        app.commands = commands;
        app._bridge = Some(bridge);
        (app, address)
    }

    /// Sends `request` over the bridge from another thread while this thread runs the
    /// frame loop's request handling until the reply arrives.
    fn call_through_bridge(app: &mut App, address: &str, request: Request) -> Value {
        let address = address.to_owned();
        let client = std::thread::spawn(move || crate::bridge::call(&address, &request));
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        while !client.is_finished() {
            app.handle_commands();
            assert!(Instant::now() < deadline, "bridge call never answered");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        client.join().unwrap().unwrap()
    }

    /// F2: a command sent over the bridge never runs on an older revision without saying
    /// so: not after the newest revision failed to activate, and not after its deadline
    /// while the newest revision is still building (the caller gets `runtime_timeout` with
    /// both revisions, not a bare transport timeout).
    #[test]
    fn a_bridge_command_never_runs_on_the_older_revision_after_a_failed_or_slow_activation() {
        let (mut app, address) = bridged_play_app("activation.sqlite", m4_world());
        app.background_activation = true;
        let rev = app.store.revision().unwrap();
        app.store
            .apply(Some(rev), vec![Edit::set("title", json!("Next"))])
            .unwrap();
        // The build of rev + 1 fails.
        app.runtime.requested_rev = rev + 1;
        app.activation = Some(Activation {
            rev: rev + 1,
            job: crate::jobs::Job::spawn("activation", "failing", ACTIVATION_TIMEOUT, |_| {
                Err(anyhow::anyhow!("model file missing"))
            })
            .unwrap(),
            timings: ReloadTimings::default(),
            cancelled: false,
        });
        app.finish_activation().unwrap();
        assert_eq!((app.runtime.rev, app.runtime.requested_rev), (rev, rev + 1));
        let command = |expected_rev| Request::Command {
            command: train("squad/base"),
            expected_rev,
        };
        let reply = call_through_bridge(&mut app, &address, command(None));
        assert_eq!(
            reply["diagnostics"][0]["code"], "activation_failed",
            "{reply}"
        );
        assert_eq!(reply["requested_rev"], rev + 1);
        assert_eq!(reply["live_rev"], rev);
        assert_eq!(spent(&app), 0, "not executed");
        // Naming the running revision commands it on purpose.
        let reply = call_through_bridge(&mut app, &address, command(Some(rev)));
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(spent(&app), 60);

        // A build that does not finish before the request's 3 s deadline.
        let (release, built) = std::sync::mpsc::channel::<()>();
        let world = app.store.current().unwrap().1;
        let registry = app.runtime.registry_clone();
        app.activation = Some(Activation {
            rev: rev + 1,
            job: crate::jobs::Job::spawn("activation", "slow", ACTIVATION_TIMEOUT, move |_| {
                let _ = built.recv_timeout(std::time::Duration::from_secs(30));
                WorldRuntime::new(&world, rev + 1, registry)
            })
            .unwrap(),
            timings: ReloadTimings::default(),
            cancelled: false,
        });
        let started = Instant::now();
        let reply = call_through_bridge(&mut app, &address, command(None));
        assert!(started.elapsed() >= std::time::Duration::from_secs(3));
        assert_eq!(
            reply["diagnostics"][0]["code"], "runtime_timeout",
            "{reply}"
        );
        assert_eq!(reply["requested_rev"], rev + 1, "{reply}");
        assert_eq!(reply["live_rev"], rev, "{reply}");
        assert_eq!(spent(&app), 60, "not executed");
        drop(release);
        app.finish_activation().unwrap();
        assert_eq!(app.runtime.rev, rev + 1);
        // On the newest revision the same command runs.
        let reply = call_through_bridge(&mut app, &address, command(None));
        assert_eq!(reply["ok"], true, "{reply}");
    }

    /// F6: a partly applied batch over the live `execute` gets a receipt; the retry answers
    /// from it and never applies the (accumulating) prefix again. A plain `command` reports
    /// the same counts.
    #[test]
    fn a_partly_applied_live_execute_batch_applies_its_prefix_once() {
        let mut app = editor_app_with(m4_world());
        app.editor_play(true).unwrap();
        let session = app.runtime.runtime_session.clone();
        let batch = Request::Command {
            command: axiom_core::gameplay::RuntimeCommand::Batch {
                commands: vec![train("squad/base"), train("nowhere")],
            },
            expected_rev: None,
        };
        let execute = || Request::Execute {
            request_id: "live-1".into(),
            runtime_session: Some(session.clone()),
            request: Box::new(batch.clone()),
        };
        let first = bridge_request(&mut app, execute());
        assert_eq!(first["diagnostics"][0]["code"], "batch_partial", "{first}");
        assert_eq!(first["applied_count"], 1, "{first}");
        assert_eq!(spent(&app), 60);
        let again = bridge_request(&mut app, execute());
        assert_eq!(again, first);
        assert_eq!(spent(&app), 60, "the retry applied nothing");
        let plain = bridge_request(&mut app, batch.clone());
        assert_eq!(plain["applied_count"], 1, "{plain}");
        assert_eq!(plain["failed_index"], 1, "{plain}");
        assert_eq!(spent(&app), 120);
    }

    /// Codex review round 20: a stored receipt still answers the retry after the runtime is
    /// poisoned (nothing runs again), and new commands through the bridge are refused.
    #[test]
    fn a_receipt_answers_the_retry_on_a_poisoned_runtime() {
        let mut app = editor_app_with(m4_world());
        app.editor_play(true).unwrap();
        let session = app.runtime.runtime_session.clone();
        let batch = Request::Command {
            command: axiom_core::gameplay::RuntimeCommand::Batch {
                commands: vec![train("squad/base"), train("nowhere")],
            },
            expected_rev: None,
        };
        let execute = || Request::Execute {
            request_id: "live-poison".into(),
            runtime_session: Some(session.clone()),
            request: Box::new(batch.clone()),
        };
        let first = bridge_request(&mut app, execute());
        assert_eq!(first["applied_count"], 1, "{first}");
        app.runtime.state.poison_for_test();
        let again = bridge_request(&mut app, execute());
        assert_eq!(again, first);
        assert_eq!(spent(&app), 60, "the retry applied nothing");
        let plain = bridge_request(&mut app, batch.clone());
        assert!(plain.to_string().contains("unwound part way"), "{plain}");
        assert_eq!(spent(&app), 60);
    }

    /// A test system whose command `test.poison` poisons the state (as a structural batch
    /// that unwound part way would) and fails.
    struct Poisoner;
    impl crate::world::RuntimeSystem for Poisoner {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn step(&mut self, _: &mut crate::world::RuntimeState, _: &crate::ActionMap) {}
        fn command(
            &mut self,
            state: &mut crate::world::RuntimeState,
            capability: &str,
            action: &str,
            _: &Value,
        ) -> Option<anyhow::Result<Value>> {
            (capability == "test" && action == "poison").then(|| {
                state.poison_for_test();
                Err(anyhow::anyhow!("poisoned"))
            })
        }
    }

    /// Codex review round 21: a batch that poisons the runtime during its first live
    /// `execute` still gets a receipt with its applied count; the retry answers from it.
    #[test]
    fn a_batch_that_poisons_during_execute_keeps_its_receipt() {
        let mut registry = crate::installed_registry();
        registry.authoring.capabilities.insert("test".into(), 1);
        registry.authoring.systems.insert(
            "test.poisoner".into(),
            axiom_core::SystemDescriptor {
                id: "test.poisoner".into(),
                capability: "test".into(),
                phase: 990,
                reads: vec![],
                writes: vec![],
                after: vec![],
            },
        );
        registry
            .factories
            .insert("test.poisoner".into(), |_| Ok(Box::new(Poisoner)));
        registry.authoring.actions.insert(
            "test.poison".into(),
            axiom_core::TypeDescriptor {
                capability: "test".into(),
                schema: json!({"type":"object"}),
                validate: |_| Ok(()),
                normalize: None,
            },
        );
        let mut world = m4_world();
        world.capabilities.insert("test".into(), 1);
        world.systems.push("test.poisoner".into());
        let mut app = editor_app_with_registry(world, registry);
        app.editor_play(true).unwrap();
        let session = app.runtime.runtime_session.clone();
        let batch = Request::Command {
            command: axiom_core::gameplay::RuntimeCommand::Batch {
                commands: vec![
                    train("squad/base"),
                    axiom_core::gameplay::RuntimeCommand::Call {
                        capability: "test".into(),
                        action: "poison".into(),
                        args: json!({}),
                    },
                ],
            },
            expected_rev: None,
        };
        let execute = || Request::Execute {
            request_id: "live-poisons".into(),
            runtime_session: Some(session.clone()),
            request: Box::new(batch.clone()),
        };
        let first = bridge_request(&mut app, execute());
        assert_eq!(first["diagnostics"][0]["code"], "batch_partial", "{first}");
        assert_eq!(first["applied_count"], 1, "{first}");
        assert!(app.runtime.state().poisoned());
        let again = bridge_request(&mut app, execute());
        assert_eq!(again, first);
        assert_eq!(spent(&app), 60, "the retry applied nothing");
    }

    /// N2: a batch that fails after applying a prefix during a recorded Play makes the
    /// recording inexact (no `state_hash` assertion that its replay would fail).
    #[test]
    fn a_partly_applied_batch_makes_a_play_recording_inexact() {
        let mut app = editor_app_with(m4_world());
        let dir = std::env::temp_dir().join(format!("axiom-r2b-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        app.editor.as_mut().unwrap().debug.record_dir = dir.clone();
        command(&mut app, "play.record", Some("partial")).unwrap();
        frames(&mut app, &[], 10);
        let error = app
            .runtime_request(Request::Command {
                command: axiom_core::gameplay::RuntimeCommand::Batch {
                    commands: vec![
                        axiom_core::gameplay::RuntimeCommand::Call {
                            capability: "input".into(),
                            action: "activate".into(),
                            args: json!({"context":"hero"}),
                        },
                        train("nowhere"),
                    ],
                },
                expected_rev: None,
            })
            .unwrap_err();
        assert!(crate::world::PartialBatch::of(&error).is_some());
        frames(&mut app, &[], 10);
        command(&mut app, "play.stop", None).unwrap();
        // Stopping saves in a background job (R8 F11).
        app.editor
            .as_mut()
            .unwrap()
            .flush_recording(std::time::Duration::from_secs(30));
        let summary = app
            .editor
            .as_ref()
            .unwrap()
            .debug
            .last_recording
            .clone()
            .expect("recording saved");
        assert_eq!(summary["exact"], false, "{summary}");
        assert!(
            summary["inexact"].as_str().unwrap().contains("batch"),
            "{summary}"
        );
        // Without the state-hash assertion the file still replays.
        let raw = std::fs::read_to_string(dir.join("partial.scenario.json")).unwrap();
        assert!(!raw.contains("state_hash"), "{raw}");
        let (rev, world) = app.store.current().unwrap();
        let replay = crate::scenario::run(
            world,
            rev,
            crate::installed_registry(),
            serde_json::from_str(&raw).unwrap(),
        )
        .unwrap();
        assert_eq!(replay["ok"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N1: `editor_view` checks select / open / command before switching to Play, so a
    /// refused request leaves the editor (and its runtime) in edit mode.
    #[test]
    fn a_refused_editor_view_never_starts_play() {
        let mut app = editor_app();
        let session = app.runtime.runtime_session.clone();
        let view =
            |select: Vec<String>, open: Option<&str>, command: Option<&str>| Request::EditorView {
                select,
                focus: false,
                dock: None,
                capture: None,
                play: Some(true),
                open: open.map(Into::into),
                command: command.map(Into::into),
                arg: None,
            };
        for (request, code) in [
            (view(vec!["nope".into()], None, None), Some("not_found")),
            (view(vec![], Some("material:nope"), None), Some("not_found")),
            (view(vec![], Some("resource:nope"), None), Some("not_found")),
            (view(vec![], Some("graph:nope"), None), Some("not_found")),
            (view(vec![], None, Some("no.such.command")), None),
        ] {
            let reply = bridge_request(&mut app, request);
            assert_eq!(reply["ok"], false, "{reply}");
            if let Some(code) = code {
                assert_eq!(reply["diagnostics"][0]["code"], code, "{reply}");
            }
            assert!(!app.editor.as_ref().unwrap().previewing, "{reply}");
            assert!(app.editing());
            assert_eq!(app.runtime.runtime_session, session);
        }
        // A valid request still starts Play.
        let reply = bridge_request(&mut app, view(vec!["box".into()], None, None));
        assert_eq!(reply["ok"], true, "{reply}");
        assert!(app.editor.as_ref().unwrap().previewing);
    }

    /// F9: when the stalled writer could not be replaced, the next edit starts a writer
    /// again (it is queued, never committed on the main thread).
    #[test]
    fn an_edit_after_a_failed_writer_restart_starts_a_writer_again() {
        let mut app = writer_app("restart.sqlite", None);
        let base = app.editor.as_ref().unwrap().rev;
        // The state the watchdog leaves when `enable_writer` failed.
        let writes = app.writes.take().unwrap();
        retire(writes);
        app.writer_required = true;
        let action = move_box(&app, 4.0);
        app.editor_action(action).unwrap();
        assert!(app.writes.is_some(), "a writer was started for the edit");
        assert_eq!(
            app.writes_pending(),
            1,
            "queued, not committed on this thread"
        );
        assert!(!app.writer_required);
        drain(&mut app);
        assert_eq!(app.store.revision().unwrap(), base + 1);
        assert_eq!(box_x(&app.store.current().unwrap().1), 4.0);
    }

    /// A small package with one animated model (a copy of the mascot), for asset reloads.
    fn model_world(name: &str) -> World {
        let content = concat!(env!("CARGO_MANIFEST_DIR"), "/../../content");
        let dir = std::env::temp_dir().join(format!("axiom-r2b-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(
            format!("{content}/mascot/axiom-short.glb"),
            dir.join("model.glb"),
        )
        .unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            r#"{"id":"reload.test","version":1,"world":"world.json","capabilities":{"animation":1,"core":1,"render":1}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("world.json"),
            json!({"schema_version":2,"id":"reload-test","title":"Reload test","capabilities":{"animation":1,"core":1,"render":1},
                "systems":["animation.evaluate"],
                "entities":[{"id":"hero","components":{"core.transform":{},"animation.player":{"asset":"m","clip":"idle"}}}],
                "scenes":[{"id":"s","active":true,"entities":["hero"]}],
                "resources":{"animation.library":{"assets":{"m":{"path":"model.glb"}}}}})
            .to_string(),
        )
        .unwrap();
        axiom_core::ContentPackage::load(&dir, &crate::installed_registry().authoring)
            .unwrap()
            .world
    }

    fn reload_request(watch: Option<bool>, cancel: bool) -> Request {
        Request::ReloadAssets { watch, cancel }
    }

    /// F11: in an edit session with models, a reload the person started in the editor is
    /// cancelled over the loopback, and the watch toggles made there show in `observe`.
    #[test]
    fn an_editor_asset_reload_is_cancelled_and_watched_over_the_loopback() {
        let mut app = editor_app_with(model_world("f11"));
        assert!(app.editing());
        command(&mut app, "asset.reload", None).unwrap();
        app.poll_asset_reload();
        assert!(app.asset_reload.running(), "started by the editor");
        let reply = bridge_request(&mut app, reload_request(None, true));
        assert_eq!(reply["cancelled"], true, "{reply}");
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        while app.asset_reload.running() {
            app.poll_asset_reload();
            assert!(Instant::now() < deadline, "reload never ended");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let observed = app.observation().metrics["assets_reload"].clone();
        assert_eq!(observed["last"]["state"], "cancelled", "{observed}");
        let reply = bridge_request(&mut app, reload_request(Some(true), false));
        assert_eq!(reply["watch"], true, "{reply}");
        app.poll_asset_reload();
        assert!(app.editor.as_ref().unwrap().reload_watching);
        assert_eq!(app.observation().metrics["assets_reload"]["watch"], true);
        let reply = bridge_request(&mut app, reload_request(Some(false), false));
        assert_eq!(reply["watch"], false, "{reply}");
        app.poll_asset_reload();
        assert!(!app.editor.as_ref().unwrap().reload_watching);
        assert_eq!(app.observation().metrics["assets_reload"]["watch"], false);
    }

    /// F12: `reload_assets` behaves the same from the protocol and the editor while a
    /// revision activation is involved: `cancel` stops the retry it started, and the
    /// editor's `asset.reload` waits for an activation in flight instead of reloading the
    /// revision being replaced.
    #[test]
    fn reload_assets_start_and_cancel_agree_while_an_activation_is_involved() {
        let mut app = editor_app_with(model_world("f12"));
        app.background_activation = true;
        let rev = app.store.revision().unwrap();
        app.store
            .apply(Some(rev), vec![Edit::set("title", json!("Retried"))])
            .unwrap();
        app.runtime.requested_rev = rev + 1;
        app.activation = Some(Activation {
            rev: rev + 1,
            job: crate::jobs::Job::spawn("activation", "failing", ACTIVATION_TIMEOUT, |_| {
                Err(anyhow::anyhow!("model file missing"))
            })
            .unwrap(),
            timings: ReloadTimings::default(),
            cancelled: false,
        });
        app.finish_activation().unwrap();
        // Protocol: the retry starts, and the same API's cancel stops it.
        let reply = bridge_request(&mut app, reload_request(None, false));
        assert_eq!(reply["retry"], "activation", "{reply}");
        assert!(app.activation.is_some());
        let reply = bridge_request(&mut app, reload_request(None, true));
        assert_eq!(reply["cancelled"], true, "{reply}");
        app.finish_activation().unwrap();
        assert_eq!(app.runtime.rev, rev, "a cancelled retry is never adopted");
        assert!(app.activation.is_none(), "nor restarted");
        // Editor: with an activation in flight, asset.reload waits for it.
        let (release, built) = std::sync::mpsc::channel::<()>();
        let world = app.store.current().unwrap().1;
        let registry = app.runtime.registry_clone();
        app.activation = Some(Activation {
            rev: rev + 1,
            job: crate::jobs::Job::spawn("activation", "slow", ACTIVATION_TIMEOUT, move |_| {
                let _ = built.recv_timeout(std::time::Duration::from_secs(30));
                WorldRuntime::new(&world, rev + 1, registry)
            })
            .unwrap(),
            timings: ReloadTimings::default(),
            cancelled: false,
        });
        command(&mut app, "asset.reload", None).unwrap();
        app.poll_asset_reload();
        assert!(
            !app.asset_reload.running(),
            "not started on the replaced revision"
        );
        // The same cancel withdraws the waiting editor reload.
        let reply = bridge_request(&mut app, reload_request(None, true));
        assert_eq!(reply["cancelled"], true, "{reply}");
        command(&mut app, "asset.reload", None).unwrap();
        app.poll_asset_reload();
        assert!(!app.asset_reload.running());
        drop(release);
        app.finish_activation().unwrap();
        assert_eq!(app.runtime.rev, rev + 1);
        app.poll_asset_reload();
        assert!(
            app.asset_reload.running(),
            "runs once the activation is done"
        );
        let reply = bridge_request(&mut app, reload_request(None, true));
        assert_eq!(reply["cancelled"], true);
    }

    /// N1 / A-F12: an explicit activation retry of rev N is cancelled after rev N+1 was
    /// committed (it waited for the retry to finish). The cancelled build is not adopted,
    /// and N+1 still activates without another retry or commit.
    #[test]
    fn cancelling_a_superseded_retry_still_activates_the_newer_revision() {
        let mut app = editor_app();
        app.background_activation = true;
        let rev = app.store.revision().unwrap();
        app.store
            .apply(Some(rev), vec![Edit::set("title", json!("Retried"))])
            .unwrap();
        app.runtime.requested_rev = rev + 1;
        app.activation = Some(Activation {
            rev: rev + 1,
            job: crate::jobs::Job::spawn("activation", "failing", ACTIVATION_TIMEOUT, |_| {
                Err(anyhow::anyhow!("model file missing"))
            })
            .unwrap(),
            timings: ReloadTimings::default(),
            cancelled: false,
        });
        app.finish_activation().unwrap();
        assert_eq!((app.runtime.rev, app.runtime.requested_rev), (rev, rev + 1));
        let reply = bridge_request(&mut app, reload_request(None, false));
        assert_eq!(reply["retry"], "activation", "{reply}");
        // The retry's build stays in flight until released.
        let (release, built) = std::sync::mpsc::channel::<()>();
        let world = app.store.current().unwrap().1;
        let registry = app.runtime.registry_clone();
        app.activation.as_mut().unwrap().job =
            crate::jobs::Job::spawn("activation", "slow", ACTIVATION_TIMEOUT, move |_| {
                let _ = built.recv_timeout(std::time::Duration::from_secs(30));
                WorldRuntime::new(&world, rev + 1, registry)
            })
            .unwrap();
        // An agent commits rev + 2 meanwhile: it waits for the build in flight.
        app.store
            .apply(Some(rev + 1), vec![Edit::set("title", json!("Newer"))])
            .unwrap();
        app.reload().unwrap();
        assert_eq!(app.runtime.requested_rev, rev + 2);
        let reply = bridge_request(&mut app, reload_request(None, true));
        assert_eq!(reply["cancelled"], true, "{reply}");
        drop(release);
        app.finish_activation().unwrap();
        assert_eq!(app.runtime.rev, rev + 2, "the newer revision activated");
        assert_eq!(app.runtime.state.compiled.source.title, "Newer");
        assert_eq!(app.runtime.requested_rev, rev + 2);
    }

    /// N2 / F4: with the capture queue full, `editor_view {command, capture}` is refused
    /// before its edit: no write is queued, and revision and entity count stay.
    #[test]
    fn a_full_capture_queue_refuses_editor_view_before_its_edit() {
        // Its own file: a_full_capture_queue_refuses_editor_view_before_its_command runs in
        // parallel in the same process and folder ("database is locked" when they shared one).
        let mut app = writer_app("capture-full-edit.sqlite", None);
        let base = app.editor.as_ref().unwrap().rev;
        let entities = app.editor.as_ref().unwrap().world.entities.len();
        let dir = std::env::temp_dir().join(format!("axiom-r2c-shots-{}", std::process::id()));
        // One capture waiting for its frame and four queued behind it (headless: no frame
        // ever takes them).
        for n in 0..5 {
            app.shots
                .enqueue(crate::screenshot::Request {
                    path: dir.join(format!("{n}.png")),
                    view: false,
                    asked: Instant::now(),
                    reply: None,
                    overwrite: true,
                })
                .unwrap();
        }
        let request = Request::EditorView {
            select: vec![],
            focus: false,
            dock: None,
            capture: Some("full".into()),
            play: None,
            open: None,
            command: Some("object.cube".into()),
            arg: None,
        };
        let reply = bridge_request(&mut app, request);
        assert_eq!(reply["ok"], false, "{reply}");
        assert!(
            reply["error"].as_str().unwrap().contains("already queued"),
            "{reply}"
        );
        drain(&mut app);
        assert_eq!(app.writes_pending(), 0);
        assert_eq!(app.store.revision().unwrap(), base);
        assert_eq!(app.store.current().unwrap().1.entities.len(), entities);
        assert_eq!(app.editor.as_ref().unwrap().world.entities.len(), entities);
    }

    /// A-F2: `reload` may read and decode a newly committed revision on this thread (during
    /// Play the runtime stays pinned). A request whose deadline passes meanwhile is answered
    /// `runtime_timeout` and never executed.
    #[test]
    fn a_request_whose_deadline_passes_during_reload_never_runs() {
        let mut app = editor_app_with(m4_world());
        app.editor_play(true).unwrap();
        let rev = app.store.revision().unwrap();
        let command = || Request::Command {
            command: train("squad/base"),
            expected_rev: None,
        };
        app.store
            .apply(Some(rev), vec![Edit::set("title", json!("External"))])
            .unwrap();
        app.reload_stall = std::time::Duration::from_millis(400);
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        let request = crate::bridge::RuntimeRequest {
            deadline: Instant::now() + std::time::Duration::from_millis(100),
            request: command(),
            reply,
        };
        assert!(app.handle_command(request).is_none());
        let reply = response.recv().unwrap();
        assert_eq!(
            reply["diagnostics"][0]["code"], "runtime_timeout",
            "{reply}"
        );
        assert_eq!(spent(&app), 0, "not executed");
        // In time it runs.
        app.reload_stall = std::time::Duration::ZERO;
        let reply = bridge_request(&mut app, command());
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(spent(&app), 60);
    }

    /// Previous round's N1: a registered command that is unavailable in the mode
    /// `editor_view {play}` switches to is refused before the switch.
    #[test]
    fn editor_view_refuses_a_command_unavailable_in_the_mode_it_switches_to() {
        let mut app = editor_app();
        let view = |play: bool, command: &str| Request::EditorView {
            select: vec![],
            focus: false,
            dock: None,
            capture: None,
            play: Some(play),
            open: None,
            command: Some(command.into()),
            arg: None,
        };
        let entities = app.store.current().unwrap().1.entities.len();
        // An authoring edit is blocked in Play: Play does not start.
        let reply = bridge_request(&mut app, view(true, "object.cube"));
        assert_eq!(reply["ok"], false, "{reply}");
        assert!(!app.editor.as_ref().unwrap().previewing, "{reply}");
        assert_eq!(app.store.current().unwrap().1.entities.len(), entities);
        // A Play-only command is blocked in edit mode: Play does not stop.
        app.editor_play(true).unwrap();
        let reply = bridge_request(&mut app, view(false, "play.pause"));
        assert_eq!(reply["ok"], false, "{reply}");
        assert!(app.editor.as_ref().unwrap().previewing, "{reply}");
        // Available in the target mode: it runs.
        let reply = bridge_request(&mut app, view(true, "play.pause"));
        assert_eq!(reply["ok"], true, "{reply}");
    }
}
