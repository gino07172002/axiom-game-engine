//! Host for interface drawn with Axiom UI (`D:\Axiom_UI`), the UI system that replaces egui
//! (`docs/plans/axiom-ui-migration/PLAN.md`).
//!
//! A [`UiHost`] owns one Axiom UI session, decides which pointer input the session takes, and
//! draws the session over a finished frame. The routing rule lives here and nowhere else:
//!
//! - A press is taken only when it lands on one of the widgets the host lists as interactive.
//!   Every press decides who owns the next release: the release of a taken press is taken
//!   wherever it lands, the release of any other press never is. Nothing else changes that, so
//!   the shell and the game never see a release without its press, nor a press without its release.
//! - A taken press can be cancelled before its release (the window lost focus, the game
//!   captured the pointer, the cursor left the window): the session drops the gesture without
//!   running its command, and the release, when it comes, is still taken and does nothing.
//! - Moves go to the session for hover and are never taken.
//!
//! Everything not taken goes on to the shell and the game exactly as before. Only the mouse is
//! routed: touch and pen events never reach the host (per-contact ownership is part of the
//! input routing planned before M4).

use anyhow::{Context, Result};
use axiom_ui::{wgpu, App, PointerButton, UiSession, UiViewport};

/// The frame-rate readout of a development Play session (M1 of the migration plan). Clicking it
/// switches between the frame rate alone and the frame rate with the frame time.
const FPS_HUD: &str = r#"use Studio

Window #root "":
  Column pad=8:
    Button #fps_chip @hud.fps w=170 h=26 -> hud.toggle
"#;

const LOADING: &str = r#"use Studio

Window #root "":
  Column fill align=center justify=center gap=12 pad=24:
    Text @title w=420 wrap=true font=26 color=#e6ebf4
    Progress #progress text=@progress w=420 h=22 min=0 max=1 value=@fraction font=12 bg=#232b38 bar_color=#517cb8
"#;

fn loading_progress((done, total): (usize, usize)) -> (f64, String) {
    if total == 0 {
        (0.0, "Loading world…".into())
    } else {
        (
            done.min(total) as f64 / total as f64,
            format!("{done} / {total}"),
        )
    }
}

/// Widgets of [`FPS_HUD`] that take presses.
const FPS_HUD_TARGETS: &[&str] = &["fps_chip"];

/// The readout averages the frames of each window this long and changes once per window: often
/// enough to read, rarely enough that the label is not rebuilt (and the session re-laid out)
/// every frame.
const READOUT_PERIOD_S: f32 = 0.25;

/// A pointer event as the host sees it, in physical window pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    Move,
    Down,
    Up,
}

pub struct UiHost {
    session: UiSession,
    targets: &'static [&'static str],
    /// Scale of the last layout, used to turn window pixels into the logical coordinates of the
    /// session's widgets.
    scale: f32,
    /// The release that comes next belongs to the session (its press was taken).
    owns_release: bool,
    /// The session has a press that its release would complete (not cancelled).
    gesture: bool,
    /// Last pointer position given to the session, in its logical coordinates.
    last: [f32; 2],
    laid_out: bool,
    /// The overlay has been drawn at least once: before that nothing is visible, so no press
    /// may be taken.
    drawn: bool,
    /// The device the session's GPU resources were made on (Axiom UI keeps them, keyed only by
    /// format, and cannot move them to another device: GAPS G-18).
    device: Option<wgpu::Device>,
    /// When the last frame was presented.
    last_present: Option<std::time::Instant>,
    /// Frames and wall-clock seconds of the current readout window.
    frames: u32,
    window_s: f32,
    /// Frame rate and frame time (ms) of the last complete window.
    shown: Option<(f32, f32)>,
}

impl UiHost {
    /// The frame-rate readout.
    pub fn fps_hud() -> Result<Self> {
        let session = App::new()
            .load_aul(FPS_HUD)
            .state("hud.fps", "FPS --")
            .state("hud.detail", false)
            .command("hud.toggle", |c| {
                let detail = c.get_bool("hud.detail").unwrap_or(false);
                c.set("hud.detail", !detail);
            })
            .into_session()
            .context("Axiom UI frame-rate readout")?;
        Ok(Self::new(session, FPS_HUD_TARGETS))
    }

    pub(crate) fn loading(title: &str) -> Result<Self> {
        let (fraction, progress) = loading_progress((0, 0));
        let session = App::new()
            .load_aul(LOADING)
            .state("title", title)
            .state("progress", progress)
            .state("fraction", fraction)
            .into_session()
            .context("Axiom UI loading screen")?;
        Ok(Self::new(session, &[]))
    }

    pub(crate) fn set_loading_progress(&mut self, counts: (usize, usize)) {
        let (fraction, progress) = loading_progress(counts);
        self.session.set_state("progress", progress);
        self.session.set_state("fraction", fraction);
    }

    fn new(session: UiSession, targets: &'static [&'static str]) -> Self {
        Self {
            session,
            targets,
            scale: 1.0,
            owns_release: false,
            gesture: false,
            last: [-1.0; 2],
            laid_out: false,
            drawn: false,
            device: None,
            last_present: None,
            frames: 0,
            window_s: 0.0,
            shown: None,
        }
    }

    /// Whether the readout shows the frame time as well.
    pub fn detail(&self) -> bool {
        self.session.state_bool("hud.detail").unwrap_or(false)
    }

    /// The readout text.
    pub fn readout(&self) -> &str {
        self.session.state_str("hud.fps").unwrap_or("")
    }

    /// A frame was presented at `now`. The readout measures wall-clock time between presents,
    /// so a slow present (waiting for the surface) and attempts that presented nothing count
    /// in full, in the window they belong to. It changes when a [`READOUT_PERIOD_S`] window
    /// completes. A frame counts once it is submitted for presentation: wgpu does not report a
    /// present the swapchain rejected afterwards (Vulkan out-of-date), so the rate is of
    /// submitted frames.
    pub fn presented(&mut self, now: std::time::Instant) {
        let Some(last) = self.last_present.replace(now) else {
            return;
        };
        self.frames += 1;
        self.window_s += now.saturating_duration_since(last).as_secs_f32();
        if self.window_s >= READOUT_PERIOD_S {
            let frames = self.frames as f32;
            self.shown = Some((frames / self.window_s, self.window_s * 1000.0 / frames));
            self.frames = 0;
            self.window_s = 0.0;
            self.write_readout();
        }
    }

    fn write_readout(&mut self) {
        let text = match self.shown {
            None => "FPS --".to_owned(),
            Some((fps, ms)) if self.detail() => format!("FPS {fps:.0} · {ms:.1} ms"),
            Some((fps, _)) => format!("FPS {fps:.0}"),
        };
        if self.readout() != text {
            self.session.set_state("hud.fps", text);
        }
    }

    /// Lays the session out for a window of `width` × `height` physical pixels at `scale`
    /// without drawing (the renderer does the same before drawing). Input before the first
    /// layout is never taken.
    pub fn layout(&mut self, width: u32, height: u32, scale: f32) -> Result<()> {
        let viewport = UiViewport::full(width, height, scale);
        self.scale = viewport.scale_factor;
        let [w, h] = viewport.logical_size;
        self.session.resolve_display_list(w, h, 0.0)?;
        self.laid_out = true;
        Ok(())
    }

    /// Whether the point (physical window pixels) is on an interactive widget that has been
    /// drawn.
    pub fn claims(&self, x: f32, y: f32) -> bool {
        if !self.laid_out || !self.drawn {
            return false;
        }
        let (x, y) = (x / self.scale, y / self.scale);
        self.targets.iter().any(|id| {
            self.session
                .layout_rect(id)
                .is_some_and(|r| x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h)
        })
    }

    /// Routes one pointer event at `(x, y)` physical window pixels. Returns `true` when the
    /// session took it, in which case nothing else may see it (the module documentation has the
    /// rule).
    pub fn pointer(&mut self, kind: Pointer, x: f32, y: f32) -> Result<bool> {
        let (lx, ly) = (x / self.scale, y / self.scale);
        match kind {
            Pointer::Move => {
                self.last = [lx, ly];
                self.send("pointermove")?;
                Ok(false)
            }
            Pointer::Down => {
                // A gesture whose release never came ends here (the chip does not stay
                // pressed).
                self.cancel()?;
                let take = self.claims(x, y);
                self.owns_release = take;
                self.gesture = take;
                if take {
                    self.last = [lx, ly];
                    self.send("pointerdown")?;
                }
                Ok(take)
            }
            Pointer::Up => {
                let take = std::mem::take(&mut self.owns_release);
                if take && std::mem::take(&mut self.gesture) {
                    self.last = [lx, ly];
                    self.send("pointerup")?;
                    // A toggle shows at once instead of at the end of the readout window.
                    self.write_readout();
                }
                Ok(take)
            }
        }
    }

    /// A press that the shell or the game got instead (the pointer is captured, so the host was
    /// never asked): any gesture is cancelled and the next release is not the session's.
    pub fn yield_press(&mut self) -> Result<()> {
        self.cancel()?;
        self.owns_release = false;
        Ok(())
    }

    /// Drops a pending gesture without running its command (the window lost focus, the game
    /// captured the pointer). The release that follows, if any, is still taken.
    pub fn cancel(&mut self) -> Result<()> {
        if std::mem::take(&mut self.gesture) {
            self.send("pointercancel")?;
        }
        Ok(())
    }

    /// The cursor left the window: hover ends, and so does a pending gesture (a release outside
    /// the window is no click). The release itself stays taken.
    pub fn leave(&mut self) -> Result<()> {
        self.cancel()?;
        self.last = [-1.0; 2];
        self.send("pointermove")
    }

    fn send(&mut self, kind: &str) -> Result<()> {
        let [x, y] = self.last;
        self.session
            .pointer_event(1, kind, PointerButton::Left, x, y)?;
        Ok(())
    }

    /// Tests without a GPU: treat the overlay as drawn.
    #[cfg(test)]
    pub(crate) fn mark_shown(&mut self) {
        self.drawn = true;
    }

    /// The centre of an interactive widget in window pixels (tests drive input with it).
    #[cfg(test)]
    pub(crate) fn target_centre(&self, id: &str) -> Option<(f32, f32)> {
        let r = self.session.layout_rect(id)?;
        Some((
            (r.x + r.w / 2.0) * self.scale,
            (r.y + r.h / 2.0) * self.scale,
        ))
    }

    /// The overlay can draw on targets of `format`. Axiom UI fills its fallback texture with
    /// four bytes in the target's format (GAPS G-19), so only 8-bit RGBA/BGRA targets are
    /// safe; the sRGB window surfaces the renderer prefers are among them.
    pub fn draws_on(format: wgpu::TextureFormat) -> bool {
        matches!(
            format,
            wgpu::TextureFormat::Rgba8Unorm
                | wgpu::TextureFormat::Rgba8UnormSrgb
                | wgpu::TextureFormat::Bgra8Unorm
                | wgpu::TextureFormat::Bgra8UnormSrgb
        )
    }

    /// Draws the session over `target` (a finished frame; its size and format are the
    /// target's own), compositing over what is there. A target that cannot be drawn on (no
    /// render-attachment usage, layered, multisampled, mipmapped, or not 8-bit RGBA/BGRA) is refused, not
    /// drawn. Clicks are taken only once a frame has been drawn. Submits its own command buffer (Axiom UI GAPS G-1).
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        scale: f32,
        dt_ms: f64,
    ) -> Result<u32> {
        if let Some(bound) = &self.device {
            anyhow::ensure!(
                bound == device,
                "this Axiom UI host draws on another GPU device; create a new host for this one"
            );
        }
        check_target(target)?;
        // Only a target that passed the checks binds the host to its device (Axiom UI creates
        // its GPU resources on the first draw).
        if self.device.is_none() {
            self.device = Some(device.clone());
        }
        let (width, height, format) = (target.width(), target.height(), target.format());
        let viewport = UiViewport::full(width, height, scale);
        self.scale = viewport.scale_factor;
        let stats = self
            .session
            .render_to_texture(device, queue, target, format, viewport, dt_ms, None)?;
        self.laid_out = true;
        self.drawn = true;
        Ok(stats.draw_calls)
    }
}

/// The viewport of an interface drawn at `scale` in `area` (x, y, width, height in pixels; the
/// whole target without one) of a target of `target` pixels. Nothing is drawn outside the area.
pub(crate) fn viewport(target: [u32; 2], area: Option<[u32; 4]>, scale: f32) -> UiViewport {
    let [tw, th] = target.map(|v| v.max(1));
    // The target can be smaller than when the area was measured (a resize in between).
    let area = area.map(|[x, y, w, h]| {
        let (x, y) = (x.min(tw), y.min(th));
        [x, y, w.min(tw - x), h.min(th - y)]
    });
    let [x, y, w, h] = area.unwrap_or([0, 0, tw, th]);
    // `UiViewport::full` allows no scale under 0.5; the Game tab goes down to a quarter.
    let scale = scale.max(0.1);
    UiViewport {
        origin_px: [x as f32, y as f32],
        size_px: [tw, th],
        logical_size: [w, h].map(|v| v.max(1) as f32 / scale),
        scale_factor: scale,
        scissor_px: area,
    }
}

/// Refuses a target Axiom UI cannot draw on: no render-attachment usage, layered, multisampled,
/// mipmapped, or not 8-bit RGBA/BGRA ([`UiHost::draws_on`]).
pub(crate) fn check_target(target: &wgpu::Texture) -> Result<()> {
    anyhow::ensure!(
        target
            .usage()
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT),
        "the Axiom UI overlay needs a render-attachment target"
    );
    anyhow::ensure!(
        target.dimension() == wgpu::TextureDimension::D2
            && target.depth_or_array_layers() == 1
            && target.sample_count() == 1
            && target.mip_level_count() == 1,
        "the Axiom UI overlay draws on one single-sampled 2D layer without mip levels"
    );
    anyhow::ensure!(
        UiHost::draws_on(target.format()),
        "the Axiom UI overlay draws only on 8-bit RGBA/BGRA targets, not {:?}",
        target.format()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loading_readout_shows_counts_when_a_total_is_known() {
        assert_eq!(loading_progress((0, 0)), (0.0, "Loading world…".into()));
        assert_eq!(loading_progress((0, 4)), (0.0, "0 / 4".into()));
        assert_eq!(loading_progress((5, 4)), (1.0, "5 / 4".into()));
        let mut host = UiHost::loading("Example world").unwrap();
        host.set_loading_progress((1, 4));
        host.layout(1280, 720, 1.0).unwrap();
        assert_eq!(host.session.state_str("title"), Some("Example world"));
        assert_eq!(host.session.state_str("progress"), Some("1 / 4"));
        assert_eq!(host.session.state_f64("fraction"), Some(0.25));
    }

    fn laid_out(scale: f32) -> UiHost {
        let mut host = UiHost::fps_hud().unwrap();
        host.layout(1280, 720, scale).unwrap();
        host.mark_shown();
        host
    }

    fn chip_centre(host: &UiHost) -> (f32, f32) {
        host.target_centre("fps_chip").expect("chip laid out")
    }

    /// `n` presented frames of `dt` seconds (after a first present that starts the clock).
    fn frames(host: &mut UiHost, n: u32, dt: f32) {
        let mut now = match host.last_present {
            Some(last) => last,
            None => {
                let now = std::time::Instant::now();
                host.presented(now);
                now
            }
        };
        for _ in 0..n {
            now += std::time::Duration::from_secs_f32(dt);
            host.presented(now);
        }
    }

    fn click(host: &mut UiHost, x: f32, y: f32) -> (bool, bool) {
        let down = host.pointer(Pointer::Down, x, y).unwrap();
        let up = host.pointer(Pointer::Up, x, y).unwrap();
        (down, up)
    }

    #[test]
    fn the_readout_sits_in_the_top_left_corner() {
        let host = laid_out(1.0);
        let r = host.session.layout_rect("fps_chip").unwrap();
        // Wholly inside the 1280x720 window, starting near its top-left corner.
        assert!(
            (0.0..40.0).contains(&r.x) && (0.0..40.0).contains(&r.y),
            "{r:?}"
        );
        assert!(r.x + r.w <= 1280.0 && r.y + r.h <= 720.0, "{r:?}");
        assert!(r.w > 100.0 && r.h > 10.0, "{r:?}");
    }

    #[test]
    fn a_click_on_the_readout_toggles_the_frame_time_and_is_taken() {
        let mut host = laid_out(1.0);
        frames(&mut host, 13, 0.02);
        assert_eq!(host.readout(), "FPS 50");
        let (x, y) = chip_centre(&host);
        assert_eq!(click(&mut host, x, y), (true, true));
        assert!(host.detail());
        // The toggle shows at once, not at the end of the next window.
        assert_eq!(host.readout(), "FPS 50 · 20.0 ms");
        // A second click switches back.
        click(&mut host, x, y);
        assert!(!host.detail());
        assert_eq!(host.readout(), "FPS 50");
    }

    #[test]
    fn slow_frames_show_as_slow() {
        let mut host = laid_out(1.0);
        let (x, y) = chip_centre(&host);
        click(&mut host, x, y);
        // 5 frames a second: well past the simulation's 0.1 s step cap.
        frames(&mut host, 2, 0.2);
        assert_eq!(host.readout(), "FPS 5 · 200.0 ms");
    }

    #[test]
    fn time_between_presents_counts_in_full() {
        let mut host = laid_out(1.0);
        let start = std::time::Instant::now();
        host.presented(start);
        // 12 quick frames, then one that waited 1 s for the surface: the window it closes
        // holds that second (13 frames in 1.12 s), it is not charged to the next window.
        let mut now = start;
        for _ in 0..12 {
            now += std::time::Duration::from_millis(10);
            host.presented(now);
        }
        now += std::time::Duration::from_secs(1);
        host.presented(now);
        assert_eq!(host.readout(), "FPS 12");
    }

    #[test]
    fn the_readout_changes_once_per_window() {
        let mut host = laid_out(1.0);
        assert_eq!(host.readout(), "FPS --");
        frames(&mut host, 13, 0.02);
        assert_eq!(host.readout(), "FPS 50");
        // Faster frames inside the next window do not show until it completes.
        frames(&mut host, 10, 0.01);
        assert_eq!(host.readout(), "FPS 50");
        frames(&mut host, 16, 0.01);
        assert_eq!(host.readout(), "FPS 100");
    }

    #[test]
    fn presses_elsewhere_are_left_for_the_editor_and_the_game() {
        let mut host = laid_out(1.0);
        assert_eq!(click(&mut host, 640.0, 360.0), (false, false));
        // Moves are never taken, even over the readout.
        let (x, y) = chip_centre(&host);
        assert!(!host.pointer(Pointer::Move, x, y).unwrap());
        assert!(!host.detail());
    }

    #[test]
    fn a_release_follows_its_press() {
        let mut host = laid_out(1.0);
        let (x, y) = chip_centre(&host);
        // Pressed outside, released on the readout: neither is taken.
        assert!(!host.pointer(Pointer::Down, 640.0, 360.0).unwrap());
        assert!(!host.pointer(Pointer::Up, x, y).unwrap());
        // Pressed on the readout, released outside: both are taken (the game never sees a
        // release without its press).
        assert!(host.pointer(Pointer::Down, x, y).unwrap());
        assert!(host.pointer(Pointer::Up, 640.0, 360.0).unwrap());
    }

    #[test]
    fn a_lost_release_does_not_take_the_next_one() {
        let mut host = laid_out(1.0);
        let (x, y) = chip_centre(&host);
        // Pressed on the readout; the release never arrives (let go outside the window).
        assert!(host.pointer(Pointer::Down, x, y).unwrap());
        assert!(!host.session.engine.pressed.is_empty());
        // The next click is the game's, both halves, and the stale gesture is over: the
        // readout no longer shows as pressed.
        assert!(!host.pointer(Pointer::Down, 640.0, 360.0).unwrap());
        assert!(!host.gesture);
        assert!(host.session.engine.pressed.is_empty());
        assert!(!host.pointer(Pointer::Up, 640.0, 360.0).unwrap());
        // A click on the readout afterwards toggles it exactly once.
        assert_eq!(click(&mut host, x, y), (true, true));
        assert!(host.detail());
    }

    #[test]
    fn a_cancelled_press_keeps_its_release_but_runs_nothing() {
        let mut host = laid_out(1.0);
        let (x, y) = chip_centre(&host);
        assert!(host.pointer(Pointer::Down, x, y).unwrap());
        host.cancel().unwrap();
        // The release that follows is still the session's (its press never reached the shell or
        // the game), and the readout did not toggle.
        assert!(host.pointer(Pointer::Up, x, y).unwrap());
        assert!(!host.detail());
        // Cancelling with nothing pressed changes nothing.
        host.cancel().unwrap();
        assert_eq!(click(&mut host, x, y), (true, true));
        assert!(host.detail());
    }

    #[test]
    fn a_yielded_press_gives_its_release_away() {
        let mut host = laid_out(1.0);
        let (x, y) = chip_centre(&host);
        assert!(host.pointer(Pointer::Down, x, y).unwrap());
        // The game got a press (pointer captured): the release is the game's.
        host.yield_press().unwrap();
        assert!(!host.pointer(Pointer::Up, x, y).unwrap());
        assert!(!host.detail());
    }

    #[test]
    fn a_release_outside_the_window_is_no_click() {
        let mut host = laid_out(1.0);
        let (x, y) = chip_centre(&host);
        assert!(host.pointer(Pointer::Down, x, y).unwrap());
        host.leave().unwrap();
        // The release comes before any move back in, at the last in-window position.
        assert!(host.pointer(Pointer::Up, x, y).unwrap());
        assert!(!host.detail());
    }

    #[test]
    fn a_new_scale_moves_the_hit_area_at_once() {
        let mut host = laid_out(1.0);
        let (x, y) = chip_centre(&host);
        // At 2x the readout covers twice the pixels: a point past its 1x edge is on it now.
        let r = host.session.layout_rect("fps_chip").unwrap();
        let past = (r.x + r.w + 20.0, y);
        assert!(!host.claims(past.0, past.1));
        host.layout(2560, 1440, 2.0).unwrap();
        assert!(host.claims(past.0, past.1));
        assert!(host.claims(x, y));
    }

    #[test]
    fn window_pixels_are_scaled_to_the_layout() {
        let mut host = laid_out(2.0);
        let r = host.session.layout_rect("fps_chip").unwrap();
        // The logical rectangle doubled is where the readout is on a 2x window.
        let (x, y) = ((r.x + r.w - 2.0) * 2.0, (r.y + r.h - 2.0) * 2.0);
        assert!(host.claims(x, y));
        assert!(!host.claims(x + 8.0, y + 8.0));
        // The click completes on the readout itself (the session gets logical coordinates).
        assert_eq!(click(&mut host, x, y), (true, true));
        assert!(host.detail());
    }

    #[test]
    fn nothing_is_taken_before_the_overlay_is_drawn() {
        // Laid out (the window opened) but no frame with the overlay presented yet.
        let mut host = UiHost::fps_hud().unwrap();
        host.layout(1280, 720, 1.0).unwrap();
        let (x, y) = host.target_centre("fps_chip").unwrap();
        assert!(!host.pointer(Pointer::Down, x, y).unwrap());
        assert!(!host.pointer(Pointer::Up, x, y).unwrap());
        host.mark_shown();
        assert!(host.pointer(Pointer::Down, x, y).unwrap());
    }

    #[test]
    fn nothing_is_taken_before_the_first_layout() {
        let mut host = UiHost::fps_hud().unwrap();
        assert!(!host.pointer(Pointer::Down, 10.0, 10.0).unwrap());
    }

    /// On a machine with a GPU: the overlay draws on whatever frame it is given, at that
    /// frame's size (a smaller one after a larger one), over what is already there (the rest
    /// of the frame is kept), takes clicks only once it has drawn, and refuses targets it
    /// cannot draw on.
    #[test]
    fn draws_over_the_target_at_its_size_and_refuses_targets_it_cannot_draw_on() {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let Some(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default(), None)).unwrap();
        const SCENE: [u8; 4] = [10, 20, 30, 255];
        let mipmapped = |width: u32, height: u32, format, usage, mip_level_count| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("overlay target"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            });
            if usage.contains(wgpu::TextureUsages::COPY_DST) {
                let texels = SCENE.repeat((width * height) as usize);
                queue.write_texture(
                    texture.as_image_copy(),
                    &texels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 4),
                        rows_per_image: Some(height),
                    },
                    texture.size(),
                );
            }
            texture
        };
        let target =
            |width: u32, height: u32, format, usage| mipmapped(width, height, format, usage, 1);
        // Width × 4 bytes is a multiple of 256 for the sizes used here.
        let read_back = |texture: &wgpu::Texture| -> Vec<u8> {
            let (width, height) = (texture.width(), texture.height());
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("overlay read-back"),
                size: u64::from(width * height * 4),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 4),
                        rows_per_image: Some(height),
                    },
                },
                texture.size(),
            );
            queue.submit([encoder.finish()]);
            buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::Maintain::Wait);
            let bytes = buffer.slice(..).get_mapped_range().to_vec();
            bytes
        };
        let pixel = |bytes: &[u8], width: u32, x: f32, y: f32| -> [u8; 4] {
            let at = ((y as u32 * width + x as u32) * 4) as usize;
            bytes[at..at + 4].try_into().unwrap()
        };
        let frame = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST;
        let rgba = wgpu::TextureFormat::Rgba8Unorm;
        let mut host = UiHost::fps_hud().unwrap();
        host.layout(1280, 720, 1.0).unwrap();
        let (cx, cy) = host.target_centre("fps_chip").unwrap();
        // Laid out but not drawn yet: a click on the readout's place is left to the game.
        assert!(!host.pointer(Pointer::Down, cx, cy).unwrap());
        assert!(!host.pointer(Pointer::Up, cx, cy).unwrap());
        // A completed window of 60 Hz presents: the readout has a rate to show.
        let start = std::time::Instant::now();
        for i in 0..=20u32 {
            host.presented(start + std::time::Duration::from_millis(16) * i);
        }
        assert!(host.readout().starts_with("FPS 6"), "{}", host.readout());
        // The chip's pixels (its label included), to compare after the click.
        let chip = |bytes: &[u8]| -> Vec<u8> {
            let mut out = Vec::new();
            for y in (cy - 10.0) as u32..(cy + 10.0) as u32 {
                let row = ((y * 1280 + (cx - 80.0) as u32) * 4) as usize;
                out.extend_from_slice(&bytes[row..row + 160 * 4]);
            }
            out
        };
        let big = target(1280, 720, rgba, frame);
        assert!(host.render(&device, &queue, &big, 1.0, 16.0).unwrap() > 0);
        let bytes = read_back(&big);
        let short_label = chip(&bytes);
        assert_ne!(pixel(&bytes, 1280, cx, cy), SCENE, "the readout is drawn");
        assert_eq!(
            pixel(&bytes, 1280, 1000.0, 600.0),
            SCENE,
            "the rest of the frame is kept"
        );
        // Drawn: the readout now takes its click.
        assert!(host.pointer(Pointer::Down, cx, cy).unwrap());
        assert!(host.pointer(Pointer::Up, cx, cy).unwrap());
        assert!(host.detail());
        // The click shows in the drawn label, not only in the session state.
        let again = target(1280, 720, rgba, frame);
        assert!(host.render(&device, &queue, &again, 1.0, 16.0).unwrap() > 0);
        assert_ne!(
            chip(&read_back(&again)),
            short_label,
            "the drawn label changes with the frame time shown"
        );
        let small = target(640, 360, rgba, frame);
        assert!(host.render(&device, &queue, &small, 1.0, 16.0).unwrap() > 0);
        let bytes = read_back(&small);
        assert_ne!(
            pixel(&bytes, 640, cx, cy),
            SCENE,
            "the readout is drawn on the smaller frame"
        );
        assert_eq!(
            pixel(&bytes, 640, 600.0, 340.0),
            SCENE,
            "and the rest of it is kept"
        );
        let sampled = target(640, 360, rgba, wgpu::TextureUsages::TEXTURE_BINDING);
        assert!(host.render(&device, &queue, &sampled, 1.0, 16.0).is_err());
        let hdr = target(
            640,
            360,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        assert!(host.render(&device, &queue, &hdr, 1.0, 16.0).is_err());
        let mips = mipmapped(640, 360, rgba, wgpu::TextureUsages::RENDER_ATTACHMENT, 2);
        assert!(host.render(&device, &queue, &mips, 1.0, 16.0).is_err());
        let unusual = |layers: u32, sample_count: u32| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("unusual target"),
                size: wgpu::Extent3d {
                    width: 640,
                    height: 360,
                    depth_or_array_layers: layers,
                },
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format: rgba,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
        };
        assert!(host
            .render(&device, &queue, &unusual(2, 1), 1.0, 16.0)
            .is_err());
        if adapter
            .get_texture_format_features(rgba)
            .flags
            .sample_count_supported(4)
        {
            assert!(host
                .render(&device, &queue, &unusual(1, 4), 1.0, 16.0)
                .is_err());
        }
        // The sRGB BGRA surface Windows (DX12/Vulkan) prefers is drawn the same way.
        for format in [
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Bgra8UnormSrgb,
        ] {
            assert!(UiHost::draws_on(format), "{format:?}");
        }
        let mut bgra_host = UiHost::fps_hud().unwrap();
        bgra_host.layout(1280, 720, 1.0).unwrap();
        for i in 0..=20u32 {
            bgra_host.presented(start + std::time::Duration::from_millis(16) * i);
        }
        let bgra = target(1280, 720, wgpu::TextureFormat::Bgra8UnormSrgb, frame);
        assert!(bgra_host.render(&device, &queue, &bgra, 1.0, 16.0).unwrap() > 0);
        let bytes = read_back(&bgra);
        assert_ne!(pixel(&bytes, 1280, cx, cy), SCENE);
        assert_eq!(pixel(&bytes, 1280, 1000.0, 600.0), SCENE);
        // Its label is drawn too: it changes with a click, as on the RGBA target.
        assert!(bgra_host.pointer(Pointer::Down, cx, cy).unwrap());
        assert!(bgra_host.pointer(Pointer::Up, cx, cy).unwrap());
        let bgra_again = target(1280, 720, wgpu::TextureFormat::Bgra8UnormSrgb, frame);
        assert!(
            bgra_host
                .render(&device, &queue, &bgra_again, 1.0, 16.0)
                .unwrap()
                > 0
        );
        assert_ne!(chip(&read_back(&bgra_again)), chip(&bytes));
        // At 200 % (a high-DPI window) the readout is drawn twice as large: a point past its 1×
        // right edge, still inside the 2× chip, is covered.
        let mut hidpi = UiHost::fps_hud().unwrap();
        hidpi.layout(1280, 720, 2.0).unwrap();
        let (hx, hy) = hidpi.target_centre("fps_chip").unwrap();
        let one_x_right_edge = cx + 85.0;
        let probe = hx + 120.0;
        assert!(
            probe > one_x_right_edge + 40.0,
            "{probe} vs {one_x_right_edge}"
        );
        let wide = target(1280, 720, rgba, frame);
        assert!(hidpi.render(&device, &queue, &wide, 2.0, 16.0).unwrap() > 0);
        let bytes = read_back(&wide);
        assert_ne!(
            pixel(&bytes, 1280, probe, hy),
            SCENE,
            "the chip is drawn at 2×"
        );
        assert_eq!(pixel(&bytes, 1280, 1000.0, 600.0), SCENE);
        // Once it has drawn, a host stays on its device; a refused first draw binds nothing.
        let (other, other_queue) =
            pollster::block_on(adapter.request_device(&Default::default(), None)).unwrap();
        let elsewhere = other.create_texture(&wgpu::TextureDescriptor {
            label: Some("other device target"),
            size: wgpu::Extent3d {
                width: 640,
                height: 360,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: rgba,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        assert!(host
            .render(&other, &other_queue, &elsewhere, 1.0, 16.0)
            .is_err());
        let mut fresh = UiHost::fps_hud().unwrap();
        fresh.layout(640, 360, 1.0).unwrap();
        assert!(fresh.render(&device, &queue, &hdr, 1.0, 16.0).is_err());
        assert!(
            fresh
                .render(&other, &other_queue, &elsewhere, 1.0, 16.0)
                .unwrap()
                > 0
        );
        device.poll(wgpu::Maintain::Wait);
        other.poll(wgpu::Maintain::Wait);
    }
}
