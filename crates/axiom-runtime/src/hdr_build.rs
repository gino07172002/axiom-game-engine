//! Builds the pipelines `render.environment.post` needs on a worker thread, never on the main
//! thread (AGENTS.md 16 ms rule): the five post pipelines (`hdr.rs`) and, for HDR, the
//! `Rgba16Float` variants of the cube / sky, mesh and VFX pipelines and of the active material
//! programs. Until everything a setting needs is installed, the renderer keeps drawing the
//! legacy path; the results are installed together in one frame.
//!
//! One job at a time (`jobs::Job`: cooperative cancellation between pipelines, countable
//! progress, watchdog, timed join on shutdown). A request that changes while a job runs stops
//! it at its next pipeline (what it built is kept) and the current request starts once it has
//! ended: the latest request wins, nothing queues. A failed or timed
//! out build is reported (`observe` `render_post.build`, status bar) and not retried until the
//! request changes.
use crate::hdr::{Pipelines, PostInputs, Settings, HDR_FORMAT};
use crate::jobs::{Job, LiveWorkerGuard, Outcome, Progress, Stop};
use crate::shader_gpu::{Compiler, Program};
use crate::ssao::{SsaoInputs, SsaoPipelines};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::marker::PhantomData;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

/// Bitmask of wgpu error kinds captured by a [`ThreadErrorScope`].
pub(crate) mod scope_mask {
    pub const VALIDATION: u8 = 1 << 0;
    pub const INTERNAL: u8 = 1 << 1;
    pub const OUT_OF_MEMORY: u8 = 1 << 2;
    pub const ALL: u8 = VALIDATION | INTERNAL | OUT_OF_MEMORY;
}

thread_local! {
    static THREAD_ERROR_SCOPES: RefCell<Vec<(u8, Option<wgpu::Error>)>> =
        const { RefCell::new(Vec::new()) };
}

/// Installs the per-device uncaptured-error dispatcher that routes wgpu errors strictly into
/// the calling thread's active [`ThreadErrorScope`] (lock-free, zero cross-thread interference).
/// Errors emitted on threads with no matching [`ThreadErrorScope`] panic immediately, matching
/// wgpu's default fatal handler so invalid pipelines are never silently installed.
pub(crate) fn install_error_handler(device: &wgpu::Device) {
    device.on_uncaptured_error(Box::new(|err: wgpu::Error| {
        let bit = match err {
            wgpu::Error::Validation { .. } => scope_mask::VALIDATION,
            wgpu::Error::Internal { .. } => scope_mask::INTERNAL,
            wgpu::Error::OutOfMemory { .. } => scope_mask::OUT_OF_MEMORY,
        };
        let unhandled = THREAD_ERROR_SCOPES.with(|scopes| {
            let mut scopes = scopes.borrow_mut();
            if let Some(scope) = scopes.iter_mut().rev().find(|(mask, _)| (*mask & bit) != 0) {
                if scope.1.is_none() {
                    scope.1 = Some(err);
                }
                None
            } else {
                Some(err)
            }
        });
        if let Some(err) = unhandled {
            panic!("wgpu uncaptured error: {err}");
        }
    }));
}

/// Thread-local RAII wgpu error scope (`!Send`). Unlike `wgpu::Device::push_error_scope`
/// (which uses a single device-global LIFO stack in wgpu 24), scopes here are completely
/// isolated per OS thread: concurrent main-thread material edits, `hdr_build` workers, and
/// `ibl_build` workers never block each other and never consume each other's errors.
pub(crate) struct ThreadErrorScope {
    active: bool,
    _not_send: PhantomData<*const ()>,
}

impl ThreadErrorScope {
    pub(crate) fn begin(mask: u8) -> Self {
        THREAD_ERROR_SCOPES.with(|scopes| scopes.borrow_mut().push((mask, None)));
        Self {
            active: true,
            _not_send: PhantomData,
        }
    }

    pub(crate) fn finish(mut self) -> Option<wgpu::Error> {
        self.active = false;
        THREAD_ERROR_SCOPES.with(|scopes| scopes.borrow_mut().pop().and_then(|(_, err)| err))
    }
}

impl Drop for ThreadErrorScope {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let _ = THREAD_ERROR_SCOPES.with(|scopes| scopes.borrow_mut().pop());
        }
    }
}

/// Watchdog of one build (debug builds on a busy MX150 measured up to ~0.6 s).
pub const BUILD_TIMEOUT: Duration = Duration::from_secs(30);
/// Headless screenshot wait budget: spans the full `BUILD_TIMEOUT` PLUS `STOP_GRACE` (plus a
/// small scheduler margin) so a build completing just past `BUILD_TIMEOUT` still delivers
/// `Outcome::Done` instead of being abandoned on the boundary.
pub const HEADLESS_WAIT: Duration = Duration::from_millis(
    (BUILD_TIMEOUT.as_millis() + crate::jobs::STOP_GRACE.as_millis() + 250) as u64,
);

/// What a build must produce: the post pipelines, optional SSAO pipelines, and the `Rgba16Float`
/// scene/mesh/VFX/program variants needed by HDR post and/or `source: scene` reflection probes.
/// Owned solely by [`PostBuild`] so Post and IBL can never compile duplicate variants or ping-pong
/// failure latches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Need {
    pub post: bool,
    pub ssao: bool,
    pub hdr_scene: bool,
    pub hdr_mesh: bool,
    pub hdr_vfx: bool,
    /// `(id, hook)` of material programs without an HDR variant.
    pub programs: Vec<(String, String)>,
}
impl Need {
    pub fn is_empty(&self) -> bool {
        !self.post
            && !self.ssao
            && !self.hdr_scene
            && !self.hdr_mesh
            && !self.hdr_vfx
            && self.programs.is_empty()
    }
    pub fn any_hdr_world(&self) -> bool {
        self.hdr_scene || self.hdr_mesh || self.hdr_vfx
    }
}

/// Cloned wgpu handles the worker builds from (all `Send`; wgpu 24 handles are `Clone`).
pub(crate) struct Inputs {
    pub device: wgpu::Device,
    pub post: Option<PostInputs>,
    pub ssao: Option<SsaoInputs>,
    /// `(pipeline_layout, scene_shader, scene_bind_layout, polygon_mode_line)` for HDR cubes,
    /// skies, debug-line overlay, and optional cube wireframe.
    pub scene: Option<(
        wgpu::PipelineLayout,
        wgpu::ShaderModule,
        wgpu::BindGroupLayout,
        bool,
    )>,
    /// `(color_layout, mesh_shader, polygon_mode_line)` for HDR meshes, outlines, and optional
    /// mesh wireframe.
    pub mesh: Option<(wgpu::PipelineLayout, wgpu::ShaderModule, bool)>,
    pub vfx: Option<(wgpu::PipelineLayout, wgpu::ShaderModule)>,
    pub compiler: Compiler,
    pub programs: Vec<(String, String)>,
}

/// Pipelines one build made (`None` = not asked for, failed, or cancelled before it).
#[derive(Default)]
pub(crate) struct Built {
    pub post: Option<Pipelines>,
    pub ssao: Option<SsaoPipelines>,
    pub scene: Option<[wgpu::RenderPipeline; 4]>,
    pub scene_wireframe: Option<wgpu::RenderPipeline>,
    pub debug_line: Option<wgpu::RenderPipeline>,
    pub mesh: Option<(Vec<wgpu::RenderPipeline>, wgpu::RenderPipeline)>,
    pub mesh_wireframe: Option<wgpu::RenderPipeline>,
    pub vfx: Option<Vec<wgpu::RenderPipeline>>,
    pub programs: Vec<(String, Program)>,
    pub failed: Need,
    pub error: Option<String>,
    pub ms: f64,
    #[cfg(test)]
    pub(crate) _test_drop_hook: Option<crate::jobs::DropHook>,
    /// MUST stay the LAST field: Rust drops struct fields in declaration order, so when a detached
    /// worker or background drop reaper destroys an undelivered `Built`, all GPU pipelines finish
    /// destroying inside the driver BEFORE `_live_guard` decrements `live_workers` to 0.
    pub(crate) _live_guard: Option<LiveWorkerGuard>,
}

/// The worker: one step per pipeline group, checking cancellation between steps.
fn build(inputs: Inputs, progress: &Progress) -> Built {
    let started = Instant::now();
    let device = &inputs.device;
    let steps = [
        inputs.post.is_some(),
        inputs.ssao.is_some(),
        inputs.scene.is_some(),
        inputs.mesh.is_some(),
        inputs.vfx.is_some(),
    ]
    .iter()
    .filter(|s| **s)
    .count()
        + inputs.programs.len();
    progress.set_total(steps as u64);
    let mut out = Built {
        failed: Need {
            post: inputs.post.is_some(),
            ssao: inputs.ssao.is_some(),
            hdr_scene: inputs.scene.is_some(),
            hdr_mesh: inputs.mesh.is_some(),
            hdr_vfx: inputs.vfx.is_some(),
            programs: inputs.programs.clone(),
        },
        ..Built::default()
    };
    let mut done = 0;
    let mut step = |progress: &Progress| {
        done += 1;
        progress.set_done(done);
        !progress.cancelled()
    };
    let record_error = |out: &mut Built, msg: String| {
        eprintln!("{msg}");
        if out.error.is_none() {
            out.error = Some(msg);
        }
    };
    'work: {
        if let Some(post) = &inputs.post {
            let scope = ThreadErrorScope::begin(scope_mask::ALL);
            let built = post.build_pipelines(device);
            if let Some(err) = scope.finish() {
                record_error(&mut out, format!("post pipeline build failed: {err}"));
            } else {
                out.post = Some(built);
                out.failed.post = false;
            }
            if !step(progress) {
                break 'work;
            }
        }
        if let Some(ssao) = &inputs.ssao {
            match ssao.build_pipelines(device) {
                Ok(p) => {
                    out.ssao = Some(p);
                    out.failed.ssao = false;
                }
                Err(e) => record_error(&mut out, e),
            }
            if !step(progress) {
                break 'work;
            }
        }
        if let Some((layout, shader, scene_layout, polygon_mode_line)) = &inputs.scene {
            let scope = ThreadErrorScope::begin(scope_mask::ALL);
            let built = crate::render::scene_color_pipelines(
                device,
                (layout, scene_layout),
                shader,
                HDR_FORMAT,
            );
            let wire = polygon_mode_line.then(|| {
                crate::render::cube_wireframe_pipeline(device, layout, shader, HDR_FORMAT)
            });
            let debug_line = crate::render::debug_line_pipeline(device, scene_layout, HDR_FORMAT);
            if let Some(err) = scope.finish() {
                record_error(&mut out, format!("HDR scene pipeline build failed: {err}"));
            } else {
                out.scene = Some(built);
                out.scene_wireframe = wire;
                out.debug_line = Some(debug_line);
                out.failed.hdr_scene = false;
            }
            if !step(progress) {
                break 'work;
            }
        }
        if let Some((layout, shader, polygon_mode_line)) = &inputs.mesh {
            let scope = ThreadErrorScope::begin(scope_mask::ALL);
            let built = crate::mesh_render::color_pipelines(device, layout, shader, HDR_FORMAT);
            let wire = polygon_mode_line.then(|| {
                crate::mesh_render::wireframe_pipeline(device, layout, shader, HDR_FORMAT)
            });
            if let Some(err) = scope.finish() {
                record_error(&mut out, format!("HDR mesh pipeline build failed: {err}"));
            } else {
                out.mesh = Some(built);
                out.mesh_wireframe = wire;
                out.failed.hdr_mesh = false;
            }
            if !step(progress) {
                break 'work;
            }
        }
        if let Some((layout, module)) = &inputs.vfx {
            let scope = ThreadErrorScope::begin(scope_mask::ALL);
            let built = crate::vfx_gpu::draw_pipelines(device, layout, module, HDR_FORMAT);
            if let Some(err) = scope.finish() {
                record_error(&mut out, format!("HDR VFX pipeline build failed: {err}"));
            } else {
                out.vfx = Some(built);
                out.failed.hdr_vfx = false;
            }
            if !step(progress) {
                break 'work;
            }
        }
        let mut remaining_programs = Vec::new();
        for (idx, (id, hook)) in inputs.programs.iter().enumerate() {
            let scope = ThreadErrorScope::begin(scope_mask::ALL);
            let built = inputs.compiler.hdr_program(device, id, hook);
            if let Some(err) = scope.finish() {
                record_error(
                    &mut out,
                    format!("HDR material program `{id}` build failed: {err}"),
                );
                remaining_programs.push((id.clone(), hook.clone()));
            } else {
                out.programs.push((hook.clone(), built));
            }
            if !step(progress) {
                remaining_programs.extend_from_slice(&inputs.programs[idx + 1..]);
                break;
            }
        }
        out.failed.programs = remaining_programs;
    }
    out.ms = started.elapsed().as_secs_f64() * 1000.0;
    // Logged here on the worker thread: a stderr write on the main thread measured 150-290 ms in
    // hidden headless runs (redirected stderr), more than the whole build it reports.
    eprintln!(
        "post pipelines: {done}/{steps} step(s) built in {:.1} ms on a worker thread{}",
        out.ms,
        if progress.cancelled() {
            " (stopped early)"
        } else {
            ""
        }
    );
    out
}

/// State of the post pipelines for `observe` and the status bar.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    /// Nothing requested yet, or everything requested is installed.
    #[default]
    Ready,
    Building,
    Failed(String),
}

struct PostJob {
    need: Need,
    job: Job<Built>,
    cancelled: bool,
    probe_bake_epoch: u64,
}

pub struct PostBuild {
    job: Option<PostJob>,
    /// Physical live `post_pipelines` worker count (held via [`LiveWorkerGuard`] as the last field
    /// of [`Built`]) so detached/abandoned/timed-out workers NEVER overlap with a replacement.
    live_workers: Arc<AtomicUsize>,
    /// The need a build failed for (not retried until the need or `probe_bake_epoch` changes).
    failed: Option<(Need, String)>,
    last_probe_bake_epoch: u64,
    pub state: State,
    /// Worker milliseconds of the last completed build; builds completed.
    pub last_ms: f64,
    pub builds: u64,
    /// `Renderer::render` main-thread milliseconds (without the swapchain acquire wait) of the
    /// frame that started the last build and of the frame that installed it; frames drawn on
    /// the legacy path while building (`fallback_frames`).
    pub request_frame_ms: f64,
    pub install_frame_ms: f64,
    /// Main-thread milliseconds of the frame before the request, and of the last frame.
    pub before_frame_ms: f64,
    pub last_frame_ms: f64,
    pub fallback_frames: u64,
}

impl Default for PostBuild {
    fn default() -> Self {
        Self {
            job: None,
            live_workers: Arc::new(AtomicUsize::new(0)),
            failed: None,
            last_probe_bake_epoch: 0,
            state: State::Ready,
            last_ms: 0.0,
            builds: 0,
            request_frame_ms: 0.0,
            install_frame_ms: 0.0,
            before_frame_ms: 0.0,
            last_frame_ms: 0.0,
            fallback_frames: 0,
        }
    }
}

/// What `PostBuild::update` asks the renderer to do this frame.
pub(crate) enum Step {
    Nothing,
    /// Start a build of this need (the renderer clones the inputs).
    Start(Need),
    Install(Box<Built>),
}

/// Shutdown: a bounded join of the running build, then its queued `Built` (GPU pipelines and
/// textures) is destroyed on the drop reaper, never on the renderer's thread.
impl Drop for PostBuild {
    fn drop(&mut self) {
        if let Some(post) = self.job.take() {
            post.job.shutdown_off_thread(SHUTDOWN_JOIN);
        }
    }
}

/// Bounded join of a running GPU build when its owner is dropped (same as `Job`'s default).
pub(crate) const SHUTDOWN_JOIN: Duration = Duration::from_secs(2);

impl PostBuild {
    pub fn running(&self) -> bool {
        self.job.is_some()
    }

    fn idle_state(&self) -> State {
        if self.live_workers.load(Ordering::Acquire) > 0 {
            State::Building
        } else {
            State::Ready
        }
    }

    /// Clears a latched failure whenever `render.bake_probes` advances the bake epoch so the user
    /// can explicitly retry a previously failed scene-probe capture pipeline.
    pub(crate) fn sync_probe_bake_epoch(&mut self, epoch: u64) {
        if self.last_probe_bake_epoch != epoch {
            self.last_probe_bake_epoch = epoch;
            if self.failed.is_some() {
                self.failed = None;
                if self.job.is_none() {
                    self.state = self.idle_state();
                }
            }
        }
    }

    fn handle_outcome(&mut self, active: PostJob, outcome: Outcome<Built>) -> Option<Box<Built>> {
        let PostJob {
            need: running,
            job,
            cancelled,
            probe_bake_epoch,
        } = active;
        let suppress_failure = cancelled || probe_bake_epoch != self.last_probe_bake_epoch;
        match outcome {
            // Finished, or stopped early: what it built is valid and is kept.
            Outcome::Done {
                value,
                stop: None | Some(Stop::Cancelled),
            } => {
                self.last_ms = value.ms;
                self.builds += 1;
                if let Some(error) = value.error.clone() {
                    if !suppress_failure {
                        let key = if value.failed.is_empty() {
                            running
                        } else {
                            value.failed.clone()
                        };
                        self.failed = Some((key, error.clone()));
                        self.state = State::Failed(error);
                    } else {
                        self.failed = None;
                        self.state = State::Ready;
                    }
                } else {
                    self.failed = None;
                    self.state = State::Ready;
                }
                Some(Box::new(value))
            }
            Outcome::Done {
                value,
                stop: Some(Stop::TimedOut),
            } => {
                self.last_ms = value.ms;
                self.builds += 1;
                if value.failed.is_empty() && value.error.is_none() {
                    // Every requested pipeline group succeeded before the finish timestamp hit
                    // `BUILD_TIMEOUT`: install everything cleanly without latching a false failure.
                    self.failed = None;
                    self.state = State::Ready;
                } else {
                    let error = format!(
                        "post pipeline build timed out after {:.1} s (watchdog {} s); completed pipeline groups were preserved",
                        job.elapsed().as_secs_f32(),
                        BUILD_TIMEOUT.as_secs()
                    );
                    if !suppress_failure {
                        let key = if value.failed.is_empty() {
                            running
                        } else {
                            value.failed.clone()
                        };
                        self.failed = Some((key, error.clone()));
                        self.state = State::Failed(error);
                    } else {
                        self.failed = None;
                        self.state = State::Ready;
                    }
                }
                Some(Box::new(value))
            }
            Outcome::Abandoned {
                stop: Stop::Cancelled,
            } => {
                job.detach_off_thread();
                if !suppress_failure {
                    let error =
                        "post pipeline build aborted unexpectedly on worker thread".to_owned();
                    self.failed = Some((running, error.clone()));
                    self.state = State::Failed(error);
                } else {
                    self.failed = None;
                    self.state = self.idle_state();
                }
                None
            }
            Outcome::Abandoned {
                stop: Stop::TimedOut,
            } => {
                let elapsed = job.elapsed().as_secs_f32();
                job.detach_off_thread();
                let error = format!(
                    "post pipeline build timed out after {elapsed:.1} s (watchdog {} s); still on the legacy output",
                    BUILD_TIMEOUT.as_secs()
                );
                if !suppress_failure {
                    self.failed = Some((running, error.clone()));
                    self.state = State::Failed(error);
                } else {
                    self.failed = None;
                    self.state = self.idle_state();
                }
                None
            }
        }
    }

    /// Cancels or advances any running build and clears stale failures while no world view is
    /// drawn (e.g. editor UI-only tab), without starting a new build.
    pub(crate) fn sync_when_hidden(&mut self, need: &Need) -> Option<Box<Built>> {
        if let Some(active) = &mut self.job {
            if &active.need != need {
                active.job.cancel();
                active.cancelled = true;
            }
            if let Some(outcome) = active.job.poll() {
                let active = self.job.take().unwrap();
                return self.handle_outcome(active, outcome);
            }
            self.state = State::Building;
            return None;
        }
        if need.is_empty() || self.failed.as_ref().is_some_and(|(f, _)| f != need) {
            self.failed = None;
        }
        if self.failed.is_none() {
            self.state = self.idle_state();
        }
        None
    }

    /// Advances the build towards `need` (empty = nothing missing). `wait` > 0 blocks at most
    /// that long for a running job (headless screenshot frames only).
    pub(crate) fn update(&mut self, need: &Need, wait: Duration) -> Step {
        if let Some(active) = &mut self.job {
            if &active.need != need {
                // Superseded (or post turned off): stop it at its next pipeline; the current
                // request starts when it has ended (never a queue).
                active.job.cancel();
                active.cancelled = true;
            }
            let outcome = if wait.is_zero() {
                active.job.poll()
            } else {
                active.job.poll_within(wait)
            };
            let Some(outcome) = outcome else {
                self.state = State::Building;
                return Step::Nothing;
            };
            let active = self.job.take().unwrap();
            if let Some(value) = self.handle_outcome(active, outcome) {
                return Step::Install(value);
            }
            if matches!(self.state, State::Failed(_)) {
                return Step::Nothing;
            }
        }
        if need.is_empty() {
            self.failed = None;
            self.state = self.idle_state();
            return Step::Nothing;
        }
        if let Some((failed, error)) = &self.failed {
            if failed == need {
                self.state = State::Failed(error.clone());
                return Step::Nothing;
            }
            self.failed = None;
        }
        // Strictly bound physical worker concurrency to 1: never spawn a replacement while a
        // detached/abandoned worker is still inside the driver or dropping its GPU pipelines.
        if self.live_workers.load(Ordering::Acquire) > 0 {
            if !wait.is_zero() {
                let deadline = Instant::now() + wait;
                while self.live_workers.load(Ordering::Acquire) > 0 {
                    if Instant::now() >= deadline {
                        let error =
                            "post pipeline build timed out waiting for previous worker to finish"
                                .to_owned();
                        self.failed = Some((need.clone(), error.clone()));
                        self.state = State::Failed(error);
                        return Step::Nothing;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            } else {
                self.state = State::Building;
                return Step::Nothing;
            }
        }
        self.state = State::Building;
        Step::Start(need.clone())
    }

    pub(crate) fn spawn(&mut self, need: Need, inputs: Inputs) {
        let label = format!(
            "{}{}{}{} material program(s)",
            if need.post { "post + " } else { "" },
            if need.ssao { "SSAO + " } else { "" },
            if need.any_hdr_world() {
                "HDR world + "
            } else {
                ""
            },
            need.programs.len()
        );
        self.live_workers.fetch_add(1, Ordering::AcqRel);
        let live_guard = LiveWorkerGuard(Arc::clone(&self.live_workers));
        match Job::spawn("post_pipelines", label, BUILD_TIMEOUT, move |p| {
            let mut built = build(inputs, p);
            built._live_guard = Some(live_guard);
            built
        }) {
            Ok(job) => {
                self.job = Some(PostJob {
                    need,
                    job,
                    cancelled: false,
                    probe_bake_epoch: self.last_probe_bake_epoch,
                })
            }
            Err(e) => {
                let error = format!("post pipeline build could not start: {e:#}");
                self.failed = Some((need, error.clone()));
                self.state = State::Failed(error);
            }
        }
    }

    /// The running build for `observe`.
    pub(crate) fn job_observation(&self) -> Option<Value> {
        self.job.as_ref().map(|j| j.job.observation())
    }

    pub fn observation(&self) -> Value {
        let round = |v: f64| (v * 1000.0).round() / 1000.0;
        json!({
            "state": match &self.state {
                State::Ready => "ready",
                State::Building => "building",
                State::Failed(_) => "failed",
            },
            "error": match &self.state {
                State::Failed(e) => Value::String(e.clone()),
                _ => Value::Null,
            },
            "job": self.job_observation(),
            "builds": self.builds,
            "worker_ms": round(self.last_ms),
            "request_frame_ms": round(self.request_frame_ms),
            "install_frame_ms": round(self.install_frame_ms),
            "before_frame_ms": round(self.before_frame_ms),
            "fallback_frames": self.fallback_frames,
        })
    }

    /// Status-bar text while building or after a failure.
    pub fn status(&self) -> Option<(String, bool)> {
        match &self.state {
            State::Ready => None,
            State::Building => match &self.job {
                Some(active) => {
                    let (done, total) = active.job.progress();
                    Some((format!("post pipelines {done}/{total}"), false))
                }
                None => Some(("post pipelines (stopping previous build)".into(), false)),
            },
            State::Failed(e) => Some((e.clone(), true)),
        }
    }
}

/// What `settings` (and any active `source: scene` reflection probes) need that is not installed
/// yet (see `Renderer::post_need`).
#[allow(clippy::too_many_arguments)]
pub fn need(
    settings: &Settings,
    need_scene_capture: bool,
    post_built: bool,
    ssao_built: bool,
    hdr_scene_built: bool,
    hdr_mesh_built: bool,
    hdr_vfx_built: bool,
    programs: Vec<(String, String)>,
) -> Need {
    let hdr = settings.hdr.is_some();
    let need_hdr_world = hdr || need_scene_capture;
    Need {
        post: settings.finish_any() && !post_built,
        ssao: settings.ssao_active().is_some() && !ssao_built,
        hdr_scene: need_hdr_world && !hdr_scene_built,
        hdr_mesh: need_hdr_world && !hdr_mesh_built,
        hdr_vfx: hdr && !hdr_vfx_built,
        programs: if need_hdr_world { programs } else { vec![] },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn need(post: bool, hdr: bool) -> Need {
        Need {
            post,
            ssao: false,
            hdr_scene: hdr,
            hdr_mesh: hdr,
            hdr_vfx: hdr,
            programs: vec![],
        }
    }

    #[test]
    fn requests_start_once_supersede_and_failures_wait_for_a_change() {
        let mut b = PostBuild::default();
        assert!(matches!(
            b.update(&Need::default(), Duration::ZERO),
            Step::Nothing
        ));
        assert_eq!(b.state, State::Ready);
        // A need starts a build (the renderer spawns it).
        assert!(
            matches!(b.update(&need(true, true), Duration::ZERO), Step::Start(n) if n == need(true, true))
        );
        // A failed need is not retried until it changes.
        b.failed = Some((need(true, true), "boom".into()));
        assert!(matches!(
            b.update(&need(true, true), Duration::ZERO),
            Step::Nothing
        ));
        assert_eq!(b.state, State::Failed("boom".into()));
        assert!(matches!(
            b.update(&need(true, false), Duration::ZERO),
            Step::Start(_)
        ));
        assert!(b.failed.is_none());
    }

    fn test_job(need: Need, job: Job<Built>) -> PostJob {
        PostJob {
            need,
            job,
            cancelled: false,
            probe_bake_epoch: 0,
        }
    }

    #[test]
    fn a_changed_request_cancels_the_running_job_and_the_latest_one_wins() {
        let mut b = PostBuild::default();
        // A job that runs until cancelled, then returns.
        let job = Job::spawn("post_pipelines", "test", BUILD_TIMEOUT, |p: &Progress| {
            while !p.cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            Built::default()
        })
        .unwrap();
        b.job = Some(test_job(need(true, true), job));
        assert!(matches!(
            b.update(&need(true, true), Duration::ZERO),
            Step::Nothing
        ));
        assert_eq!(b.state, State::Building);
        assert!(b.status().unwrap().0.starts_with("post pipelines"));
        // A change cancels it; nothing new starts while it is stopping (one job at a time).
        let mut step = b.update(&need(true, false), Duration::ZERO);
        for _ in 0..200 {
            if b.job.is_none() {
                break;
            }
            step = b.update(&need(true, false), Duration::from_millis(50));
        }
        assert!(b.job.is_none(), "the cancelled job ended");
        // What it built before stopping is handed over (here: nothing).
        assert!(matches!(step, Step::Install(ref built) if built.post.is_none()));
        // Then the current request (the latest) starts; turned off = nothing to build.
        assert!(
            matches!(b.update(&need(true, false), Duration::ZERO), Step::Start(n) if n == need(true, false))
        );
        assert!(matches!(
            b.update(&Need::default(), Duration::ZERO),
            Step::Nothing
        ));
        assert_eq!(b.state, State::Ready);
    }

    #[test]
    fn need_lists_only_what_is_missing() {
        use axiom_core::post::{Hdr, Ssao};
        let off = Settings::default();
        assert!(super::need(
            &off,
            false,
            false,
            false,
            false,
            false,
            false,
            vec![("m".into(), "h".into())]
        )
        .is_empty());
        // Scene reflection probe in an LDR world requests only scene+mesh+used programs (no post/vfx).
        let probe_only = super::need(
            &off,
            true,
            false,
            false,
            false,
            false,
            false,
            vec![("m".into(), "h".into())],
        );
        assert!(
            !probe_only.post
                && !probe_only.ssao
                && probe_only.hdr_scene
                && probe_only.hdr_mesh
                && !probe_only.hdr_vfx
                && probe_only.programs.len() == 1
        );
        let fxaa = Settings {
            hdr: None,
            fxaa: true,
            ssao: None,
        };
        assert_eq!(
            super::need(
                &fxaa,
                false,
                false,
                false,
                false,
                false,
                false,
                vec![("m".into(), "h".into())]
            ),
            need(true, false)
        );
        let ssao_only = Settings {
            hdr: None,
            fxaa: false,
            ssao: Some(Ssao::default()),
        };
        let ns = super::need(&ssao_only, false, false, false, false, false, false, vec![]);
        assert!(!ns.post && ns.ssao && !ns.any_hdr_world());
        assert!(
            super::need(&ssao_only, false, false, true, false, false, false, vec![]).is_empty()
        );
        let hdr = Settings {
            hdr: Some(Hdr::default()),
            fxaa: false,
            ssao: None,
        };
        let n = super::need(
            &hdr,
            false,
            true,
            false,
            false,
            false,
            false,
            vec![("m".into(), "h".into())],
        );
        assert!(
            !n.post && !n.ssao && n.hdr_scene && n.hdr_mesh && n.hdr_vfx && n.programs.len() == 1
        );
        assert!(super::need(&hdr, false, true, false, true, true, true, vec![]).is_empty());
    }

    #[test]
    fn partial_ssao_failure_installs_built_groups_and_does_not_retry_loop() {
        let mut b = PostBuild::default();
        let both = Need {
            post: true,
            ssao: true,
            hdr_scene: true,
            hdr_mesh: true,
            hdr_vfx: true,
            programs: vec![],
        };
        let ssao_only = Need {
            ssao: true,
            ..Need::default()
        };
        let job = Job::spawn("post_pipelines", "partial fail", BUILD_TIMEOUT, |_| Built {
            failed: Need {
                ssao: true,
                ..Need::default()
            },
            error: Some("SSAO pipeline build failed: synthetic validation error".into()),
            ms: 1.5,
            ..Built::default()
        })
        .unwrap();
        b.job = Some(test_job(both.clone(), job));
        // Poll until completion: must return Step::Install (preserving any built pipelines) while
        // latching State::Failed against the unbuilt `ssao_only` subset.
        let mut step = Step::Nothing;
        for _ in 0..100 {
            step = b.update(&both, Duration::from_millis(20));
            if !matches!(step, Step::Nothing) {
                break;
            }
        }
        assert!(matches!(step, Step::Install(_)));
        assert!(matches!(b.state, State::Failed(ref e) if e.contains("synthetic")));
        // Next iteration after installing post+hdr sees only `ssao_only` remaining: must NOT retry!
        assert!(matches!(
            b.update(&ssao_only, Duration::ZERO),
            Step::Nothing
        ));
        assert!(matches!(b.state, State::Failed(_)));
        // Turning SSAO off clears the failure cleanly.
        assert!(matches!(
            b.update(&Need::default(), Duration::ZERO),
            Step::Nothing
        ));
        assert_eq!(b.state, State::Ready);
    }

    #[test]
    fn uncancelled_worker_panic_latches_failure_instead_of_retrying() {
        let mut b = PostBuild::default();
        let ssao_only = Need {
            ssao: true,
            ..Need::default()
        };
        let job = Job::spawn("post_pipelines", "panic", BUILD_TIMEOUT, |_| -> Built {
            panic!("simulated driver panic");
        })
        .unwrap();
        b.job = Some(test_job(ssao_only.clone(), job));
        for _ in 0..100 {
            let step = b.update(&ssao_only, Duration::from_millis(20));
            if b.job.is_none() {
                assert!(matches!(step, Step::Nothing));
                break;
            }
        }
        assert!(b.job.is_none());
        assert!(matches!(b.state, State::Failed(_)));
        // Polling again with the same need must NOT restart a crashing build.
        assert!(matches!(
            b.update(&ssao_only, Duration::ZERO),
            Step::Nothing
        ));
        assert!(matches!(b.state, State::Failed(_)));
    }

    #[test]
    fn timed_out_done_preserves_completed_groups_and_sync_when_hidden_cancels_or_clears() {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default()))
        else {
            return;
        };
        let Ok((device, _queue)) =
            pollster::block_on(adapter.request_device(&Default::default(), None))
        else {
            return;
        };
        install_error_handler(&device);
        let finish = crate::hdr::Finish::new(&device, wgpu::TextureFormat::Bgra8UnormSrgb);
        let post_inputs = finish.post_inputs();

        let mut b = PostBuild::default();
        let both = Need {
            post: true,
            ssao: true,
            ..Need::default()
        };
        let ssao_only = Need {
            ssao: true,
            ..Need::default()
        };
        // 1. Timeout via `update`: pre-build real `post` pipelines BEFORE spawning so GPU compile
        //    speed cannot affect watchdog timing; handshake via `ready_rx` so the worker is parked
        //    strictly at `while !p.cancelled()`, proving BOTH active watchdog signalling AND real
        //    pipeline preservation.
        let post1 = post_inputs.build_pipelines(&device);
        let (ready_tx1, ready_rx1) = std::sync::mpsc::channel();
        let job = Job::spawn(
            "post_pipelines",
            "timeout partial",
            Duration::from_millis(15),
            move |p| {
                let _ = ready_tx1.send(());
                while !p.cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Built {
                    post: Some(post1),
                    failed: Need {
                        ssao: true,
                        ..Need::default()
                    },
                    ms: 15.0,
                    ..Built::default()
                }
            },
        )
        .unwrap();
        ready_rx1.recv().unwrap();
        b.job = Some(test_job(both.clone(), job));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut step = Step::Nothing;
        while Instant::now() < deadline {
            step = b.update(&both, Duration::from_millis(10));
            if !matches!(step, Step::Nothing) {
                break;
            }
        }
        assert!(
            matches!(step, Step::Install(ref built) if built.post.is_some()),
            "timed-out Outcome::Done must preserve completed post pipelines"
        );
        assert!(matches!(b.state, State::Failed(ref e) if e.contains("timed out")));
        assert!(matches!(
            b.update(&ssao_only, Duration::ZERO),
            Step::Nothing
        ));
        assert!(matches!(b.state, State::Failed(_)));
        // Disabling SSAO while hidden clears the latched failure cleanly.
        assert!(b.sync_when_hidden(&Need::default()).is_none());
        assert_eq!(b.state, State::Ready);

        // 2. Watchdog timeout progression while hidden (`sync_when_hidden`): pre-built `post`
        //    pipelines + readiness handshake + `while !p.cancelled()` + generous 5s poll deadline.
        let post2 = post_inputs.build_pipelines(&device);
        let (ready_tx2, ready_rx2) = std::sync::mpsc::channel();
        let job = Job::spawn(
            "post_pipelines",
            "hidden timeout",
            Duration::from_millis(15),
            move |p| {
                let _ = ready_tx2.send(());
                while !p.cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Built {
                    post: Some(post2),
                    failed: Need {
                        ssao: true,
                        ..Need::default()
                    },
                    ms: 15.0,
                    ..Built::default()
                }
            },
        )
        .unwrap();
        ready_rx2.recv().unwrap();
        b.job = Some(test_job(both.clone(), job));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut hidden_built = None;
        while Instant::now() < deadline {
            if let Some(built) = b.sync_when_hidden(&both) {
                hidden_built = Some(built);
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            hidden_built.as_ref().is_some_and(|b| b.post.is_some()),
            "watchdog timeout while hidden must return completed post pipelines"
        );
        assert!(matches!(b.state, State::Failed(ref e) if e.contains("timed out")));
        assert!(b.sync_when_hidden(&Need::default()).is_none());
        assert_eq!(b.state, State::Ready);

        // 3. An in-flight build cancelled while hidden stops and never spawns a replacement.
        let job = Job::spawn("post_pipelines", "hidden cancel", BUILD_TIMEOUT, |p| {
            while !p.cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            Built::default()
        })
        .unwrap();
        b.job = Some(test_job(ssao_only, job));
        let mut installed = false;
        for _ in 0..200 {
            if b.sync_when_hidden(&Need::default()).is_some() {
                installed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(installed);
        assert!(!b.running());
        assert!(b.sync_when_hidden(&Need::default()).is_none());
        assert_eq!(b.state, State::Ready);
        assert!(b.sync_when_hidden(&both).is_none());
        assert!(!b.running());
    }

    #[test]
    fn hdr_step_failure_preserves_already_built_post_and_ssao() {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default()))
        else {
            return;
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&Default::default(), None))
        else {
            return;
        };
        install_error_handler(&device);
        let format = wgpu::TextureFormat::Bgra8UnormSrgb;
        let finish = crate::hdr::Finish::new(&device, format);
        let ssao = crate::ssao::SsaoGpu::new(&device, format);
        let empty_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("empty test layout"),
            bind_group_layouts: &[],
            push_constant_ranges: &[],
        });
        // Valid shader missing `vs_main` / `fs_main` so `scene_color_pipelines` hits a real wgpu
        // validation error AFTER `post` and `ssao` have already succeeded!
        let wrong_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("wrong entry points"),
            source: wgpu::ShaderSource::Wgsl(
                "@vertex fn other_vs() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }"
                    .into(),
            ),
        });
        let dummy_compiler = Compiler {
            format,
            cube: empty_layout.clone(),
            mesh: empty_layout.clone(),
            with_inputs: None,
        };
        let empty_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("empty test bgl"),
            entries: &[],
        });
        let inputs = Inputs {
            device: device.clone(),
            post: Some(finish.post_inputs()),
            ssao: Some(ssao.inputs()),
            scene: Some((empty_layout, wrong_shader, empty_bgl, false)),
            mesh: None,
            vfx: None,
            compiler: dummy_compiler,
            programs: vec![],
        };
        let progress = Progress::default();
        let built = build(inputs, &progress);
        assert!(built.post.is_some(), "post pipelines must be preserved");
        assert!(built.ssao.is_some(), "SSAO pipelines must be preserved");
        assert!(built.scene.is_none(), "invalid HDR scene must not install");
        assert!(
            built
                .error
                .as_deref()
                .is_some_and(|e| e.contains("HDR scene pipeline build failed")),
            "expected HDR scene failure diagnostic, got {:?}",
            built.error
        );
        assert_eq!(
            built.failed,
            Need {
                hdr_scene: true,
                ..Need::default()
            }
        );

        // Single-owner HDR + scene-probe partial shader failure: `{bad_a, good_b}` installs
        // `good_b` and latches ONLY `bad_a`, so subsequent frames with BOTH HDR + scene probe
        // enabled OR only scene probe enabled NEVER retry or ping-pong!
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hdr_build test globals"),
            size: crate::render::GLOBALS_SIZE,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        let shadow_view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("hdr_build test shadow"),
                size: wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let local = crate::shadow_local::LocalShadowGpu::new(&device);
        let ibl = crate::ibl::IblGpu::new(&device);
        let meshes = crate::mesh_render::MeshRenderer::new(
            &device,
            &queue,
            format,
            &globals,
            &shadow_view,
            &shadow_sampler,
            &local,
            &ibl,
        );
        let mut shaders = crate::shader_gpu::ShaderGpu::new(
            &device,
            &queue,
            format,
            meshes.layouts()[0],
            meshes.layouts(),
        );
        let bad_hook =
            "fn surface(s: SurfaceInput) -> vec4<f32> { return unknown_hdr_ident; }".to_owned();
        let good_hook =
            "fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }".to_owned();
        let mut book = crate::shader::Prepared::default();
        book.programs.insert("bad_a".into(), bad_hook.clone());
        book.programs.insert("good_b".into(), good_hook.clone());
        for (mid, sid) in [("m_bad", "bad_a"), ("m_good", "good_b")] {
            book.materials.insert(
                mid.into(),
                crate::shader::PreparedMaterial {
                    shader: sid.into(),
                    values: [0.0; crate::shader::PARAMETER_SLOTS],
                    tint: [1.0; 4],
                    alpha: crate::shader::Alpha::Opaque,
                    cutoff: 0.5,
                    double_sided: None,
                    textures: [None, None, None, None],
                },
            );
        }
        let mut pb = PostBuild::default();
        let initial_need = Need {
            programs: shaders.missing_hdr(&book),
            ..Need::default()
        };
        assert!(matches!(
            pb.update(&initial_need, Duration::ZERO),
            Step::Start(_)
        ));
        pb.spawn(
            initial_need.clone(),
            Inputs {
                device: device.clone(),
                post: None,
                ssao: None,
                scene: None,
                mesh: None,
                vfx: None,
                compiler: shaders.compiler(),
                programs: initial_need.programs.clone(),
            },
        );
        let Step::Install(built_progs) = pb.update(&initial_need, HEADLESS_WAIT) else {
            panic!("expected Step::Install for partial shader build");
        };
        assert_eq!(built_progs.programs.len(), 1);
        assert_eq!(built_progs.programs[0].0, good_hook);
        shaders.install_hdr(&book, built_progs.programs);
        assert!(matches!(pb.state, State::Failed(_)));
        // Remaining missing programs is identical for BOTH `missing_hdr` (HDR post) and
        // `missing_hdr_used` (scene probe): ONLY `bad_a`, latched with ZERO retries!
        let remaining_hdr = Need {
            programs: shaders.missing_hdr(&book),
            ..Need::default()
        };
        let remaining_probe = Need {
            programs: shaders.missing_hdr_used(&book),
            ..Need::default()
        };
        assert_eq!(remaining_hdr, remaining_probe);
        assert_eq!(
            remaining_hdr.programs,
            vec![("bad_a".to_owned(), bad_hook.clone())]
        );
        assert!(matches!(
            pb.update(&remaining_hdr, Duration::ZERO),
            Step::Nothing
        ));
        assert!(matches!(
            pb.update(&remaining_probe, Duration::ZERO),
            Step::Nothing
        ));
        assert_eq!(pb.builds, 1, "failed shared shader must not retry-loop");
    }

    #[test]
    fn detached_post_worker_blocks_overlap_through_gpu_cleanup_and_complete_timeout_succeeds() {
        let mut b = PostBuild::default();
        let main_tid = std::thread::current().id();
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let (drop_entered_tx, drop_entered_rx) =
            std::sync::mpsc::channel::<std::thread::ThreadId>();
        let (release_drop_tx, release_drop_rx) = std::sync::mpsc::channel::<()>();

        b.live_workers.fetch_add(1, Ordering::AcqRel);
        let guard = LiveWorkerGuard(Arc::clone(&b.live_workers));
        let stuck_job = Job::spawn("post_pipelines", "stuck driver", BUILD_TIMEOUT, move |_p| {
            let _ = gate_rx.recv();
            Built {
                ms: 1.0,
                _test_drop_hook: Some(crate::jobs::DropHook::new(move || {
                    let _ = drop_entered_tx.send(std::thread::current().id());
                    let _ = release_drop_rx.recv();
                })),
                _live_guard: Some(guard),
                ..Built::default()
            }
        })
        .unwrap();
        b.job = Some(test_job(need(true, true), stuck_job));

        // Change request so the job is cancelled; wait past `STOP_GRACE` so `Job::poll` abandons it.
        assert!(matches!(
            b.update(&need(true, false), Duration::ZERO),
            Step::Nothing
        ));
        let abandon_deadline = Instant::now() + crate::jobs::STOP_GRACE + Duration::from_secs(3);
        while b.job.is_some() {
            assert!(
                Instant::now() < abandon_deadline,
                "stuck cancelled job did not abandon after STOP_GRACE"
            );
            assert!(matches!(
                b.update(&need(true, false), Duration::ZERO),
                Step::Nothing
            ));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(b.live_workers.load(Ordering::Acquire), 1);

        // Repeated request changes while the detached worker is still stuck MUST NOT spawn overlaps.
        for req in [
            need(true, false),
            need(false, true),
            Need {
                ssao: true,
                ..Need::default()
            },
        ] {
            assert!(
                matches!(b.update(&req, Duration::ZERO), Step::Nothing),
                "detached post worker must block overlapping replacement spawns"
            );
            assert_eq!(b.state, State::Building);
        }

        // Hidden frame while cleanup is still active keeps `State::Building` for BOTH nonempty
        // AND empty `Need` (e.g. hiding a probe-only world where `post_need` becomes empty).
        assert!(b.sync_when_hidden(&need(false, true)).is_none());
        assert_eq!(b.state, State::Building);
        assert!(b.sync_when_hidden(&Need::default()).is_none());
        assert_eq!(
            b.state,
            State::Building,
            "hidden frame with empty Need must still report Building while detached worker cleans up"
        );
        assert!(matches!(
            b.update(&Need::default(), Duration::ZERO),
            Step::Nothing
        ));
        assert_eq!(
            b.state,
            State::Building,
            "visible frame with empty Need must still report Building while detached worker cleans up"
        );

        // Release the worker closure; it returns `Built` into the detached channel and pauses inside
        // `_test_drop_hook` (placed immediately before `_live_guard`).
        let _ = gate_tx.send(());
        let drop_tid = drop_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("detached Built destructor must run");
        assert_ne!(
            drop_tid, main_tid,
            "detached Built GPU resources must drop off the render thread"
        );
        assert_eq!(
            b.live_workers.load(Ordering::Acquire),
            1,
            "_live_guard must stay held until GPU payload fields finish dropping"
        );
        assert!(
            matches!(b.update(&need(false, true), Duration::ZERO), Step::Nothing),
            "replacement must not spawn while detached GPU cleanup is still running"
        );

        // Allow destructor to complete -> `_live_guard` decrements -> hidden frame MUST transition
        // cleanly back to `State::Ready` (never stuck showing "stopping previous build")!
        let _ = release_drop_tx.send(());
        let exit_deadline = Instant::now() + Duration::from_secs(5);
        while b.live_workers.load(Ordering::Acquire) > 0 {
            assert!(
                Instant::now() < exit_deadline,
                "detached worker did not exit"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(b.sync_when_hidden(&Need::default()).is_none());
        assert_eq!(
            b.state,
            State::Ready,
            "hidden frame with empty Need must clear Building status once detached worker cleanup ends"
        );
        assert!(b.sync_when_hidden(&need(false, true)).is_none());
        assert_eq!(
            b.state,
            State::Ready,
            "hidden frame must clear Building status once detached worker cleanup ends"
        );
        assert!(b.status().is_none());
        assert!(matches!(
            b.update(&need(false, true), Duration::ZERO),
            Step::Start(n) if n == need(false, true)
        ));

        // Queued failure from an older `probe_bake_epoch`: `render.bake_probes` advances the epoch
        // before polling the finished old job -> `update` MUST preserve any valid output via
        // `Step::Install`, ignore the old epoch's failure, and immediately allow a fresh retry!
        let probe_need = Need {
            hdr_scene: true,
            hdr_mesh: true,
            ..Need::default()
        };
        let old_epoch_failed = Job::spawn(
            "post_pipelines",
            "stale epoch failure",
            BUILD_TIMEOUT,
            move |_p| Built {
                failed: Need {
                    hdr_scene: true,
                    ..Need::default()
                },
                error: Some("transient shader failure from epoch 0".into()),
                ms: 3.5,
                ..Built::default()
            },
        )
        .unwrap();
        let wait_old_done = Instant::now() + Duration::from_secs(5);
        while !old_epoch_failed.is_worker_finished() {
            assert!(Instant::now() < wait_old_done);
            std::thread::sleep(Duration::from_millis(1));
        }
        b.job = Some(PostJob {
            need: probe_need.clone(),
            job: old_epoch_failed,
            cancelled: false,
            probe_bake_epoch: 0,
        });
        b.sync_probe_bake_epoch(1);
        let install_step = b.update(&probe_need, Duration::ZERO);
        assert!(
            matches!(install_step, Step::Install(ref built) if built.ms == 3.5),
            "queued result from prior epoch must still preserve completed outputs"
        );
        assert_eq!(
            b.state,
            State::Ready,
            "stale epoch failure must not latch State::Failed under the new bake epoch"
        );
        assert!(
            b.failed.is_none(),
            "stale epoch failure must not block the new bake epoch retry"
        );
        assert!(
            matches!(b.update(&probe_need, Duration::ZERO), Step::Start(ref n) if n == &probe_need),
            "new bake epoch must immediately retry instead of losing its retry to a queued old failure"
        );

        // A build that finishes 100% of its work just past its job timeout (inside `STOP_GRACE`)
        // MUST be received in ONE bounded wait using the production `timeout + STOP_GRACE + 250ms`
        // budget (mirroring `HEADLESS_WAIT`) without latching a false failure!
        let job_timeout = Duration::from_millis(20);
        let single_headless_wait =
            job_timeout + crate::jobs::STOP_GRACE + Duration::from_millis(250);
        let saw_cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_cancelled_worker = Arc::clone(&saw_cancelled);
        let late_complete = Job::spawn(
            "post_pipelines",
            "complete past timeout",
            job_timeout,
            move |p| {
                // Wait until the watchdog actually trips `progress.cancelled()` at `job_timeout`, then
                // finish cleanly inside `STOP_GRACE` with 100% of groups built!
                let start = Instant::now();
                while !p.cancelled() && start.elapsed() < Duration::from_secs(2) {
                    std::thread::sleep(Duration::from_millis(2));
                }
                if !p.cancelled() {
                    return Built {
                        failed: need(true, false),
                        error: Some("watchdog never signalled cancellation at job_timeout".into()),
                        ms: start.elapsed().as_secs_f64() * 1000.0,
                        ..Built::default()
                    };
                }
                saw_cancelled_worker.store(true, Ordering::Release);
                Built {
                    failed: Need::default(),
                    error: None,
                    ms: start.elapsed().as_secs_f64() * 1000.0,
                    ..Built::default()
                }
            },
        )
        .unwrap();
        b.job = Some(test_job(need(true, false), late_complete));
        let step = b.update(&need(true, false), single_headless_wait);
        assert!(
            saw_cancelled.load(Ordering::Acquire),
            "watchdog must signal progress.cancelled() at job_timeout before late completion"
        );
        assert!(
            matches!(step, Step::Install(_)),
            "single production headless wait must receive a complete result finishing inside STOP_GRACE"
        );
        assert_eq!(b.state, State::Ready);
        assert!(b.failed.is_none());
    }

    #[test]
    fn dropping_post_build_destroys_a_queued_result_on_the_drop_reaper() {
        let mut b = PostBuild::default();
        let main_tid = std::thread::current().id();
        let (drop_tx, drop_rx) = std::sync::mpsc::channel::<(std::thread::ThreadId, String)>();
        let (sent_tx, sent_rx) = std::sync::mpsc::channel::<()>();
        let job = Job::spawn("post_pipelines", "finished", BUILD_TIMEOUT, move |_p| {
            let built = Built {
                ms: 1.0,
                _test_drop_hook: Some(crate::jobs::DropHook::new(move || {
                    let _ = drop_tx.send((
                        std::thread::current().id(),
                        std::thread::current().name().unwrap_or("").to_owned(),
                    ));
                })),
                ..Built::default()
            };
            let _ = sent_tx.send(());
            built
        })
        .unwrap();
        b.job = Some(test_job(need(true, true), job));
        // The worker finished and its `Built` sits in the channel, never polled.
        sent_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(b);
        let (tid, name) = drop_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_ne!(
            tid, main_tid,
            "queued GPU result dropped on the renderer's thread"
        );
        assert_eq!(name, "axiom-gpu-drop");
    }
}
