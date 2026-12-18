//! Host for interface drawn with Axiom UI (`D:\Axiom_UI`), the UI system that replaces egui
//! (`docs/plans/axiom-ui-migration/PLAN.md`).
//!
//! A [`UiHost`] owns one Axiom UI session, decides which pointer input the session takes, and
//! draws the session over a finished frame. The routing rule lives here and nowhere else: the
//! session takes a press only when it lands on one of the widgets the host lists as
//! interactive, and then also the matching release, wherever it lands. Everything else goes on
//! to egui and the game exactly as before.

use anyhow::{Context, Result};
use axiom_ui::{wgpu, App, PointerButton, UiSession, UiViewport};

/// The frame-rate readout of a development Play session (M1 of the migration plan). Clicking it
/// switches between the frame rate alone and the frame rate with the frame time.
const FPS_HUD: &str = r#"use Studio

Window #root "":
  Column pad=8:
    Button #fps_chip @hud.fps w=170 h=26 -> hud.toggle
"#;

/// Widgets of [`FPS_HUD`] that take presses.
const FPS_HUD_TARGETS: &[&str] = &["fps_chip"];

/// How often the readout text changes: often enough to read, rarely enough that the label is
/// not rebuilt (and the session re-laid out) every frame.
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
    /// Logical size and scale of the last layout, used to turn window pixels into the logical
    /// coordinates of the session's widgets.
    scale: f32,
    /// A press the session took: its release goes to the session too.
    pressed: bool,
    /// Last pointer position given to the session, in its logical coordinates.
    last: [f32; 2],
    since_readout: f32,
    laid_out: bool,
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
        Ok(Self {
            session,
            targets: FPS_HUD_TARGETS,
            scale: 1.0,
            pressed: false,
            last: [-1.0; 2],
            // The first frame writes the readout.
            since_readout: READOUT_PERIOD_S,
            laid_out: false,
        })
    }

    /// Whether the readout shows the frame time as well.
    pub fn detail(&self) -> bool {
        self.session.state_bool("hud.detail").unwrap_or(false)
    }

    /// The readout text.
    pub fn readout(&self) -> &str {
        self.session.state_str("hud.fps").unwrap_or("")
    }

    /// Advances the readout by `elapsed_s` seconds of a frame with the smoothed rate `fps`.
    /// The text changes at most every [`READOUT_PERIOD_S`] (and right after a toggle).
    pub fn update_fps(&mut self, fps: f32, elapsed_s: f32) {
        self.since_readout += elapsed_s;
        if self.since_readout < READOUT_PERIOD_S {
            return;
        }
        self.since_readout = 0.0;
        self.write_readout(fps);
    }

    fn write_readout(&mut self, fps: f32) {
        let fps = fps.max(0.0);
        let text = if self.detail() {
            format!("FPS {:.0} · {:.1} ms", fps, 1000.0 / fps.max(0.001))
        } else {
            format!("FPS {fps:.0}")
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

    /// Whether the point (physical window pixels) is on an interactive widget.
    pub fn claims(&self, x: f32, y: f32) -> bool {
        if !self.laid_out {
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
    /// session took it, in which case nothing else may see it.
    ///
    /// A press is taken only on an interactive widget; the release of a taken press is taken
    /// wherever it lands, so a click that starts on the readout ends there. Moves are passed to
    /// the session for hover and are never taken.
    pub fn pointer(&mut self, kind: Pointer, x: f32, y: f32) -> Result<bool> {
        let take = match kind {
            Pointer::Move => false,
            Pointer::Down => self.claims(x, y),
            Pointer::Up => std::mem::take(&mut self.pressed),
        };
        if kind == Pointer::Move || take {
            let name = match kind {
                Pointer::Move => "pointermove",
                Pointer::Down => "pointerdown",
                Pointer::Up => "pointerup",
            };
            let (lx, ly) = (x / self.scale, y / self.scale);
            self.last = [lx, ly];
            self.session
                .pointer_event(1, name, PointerButton::Left, lx, ly)?;
        }
        if kind == Pointer::Down {
            // Every press starts a new pairing: a taken press whose release never came (let go
            // outside the window, focus lost) must not take the release of a later press that
            // went to egui or the game.
            self.pressed = take;
        }
        if kind == Pointer::Up && take {
            // A toggle shows at once instead of at the next readout period.
            self.since_readout = READOUT_PERIOD_S;
        }
        Ok(take)
    }

    /// Ends a taken press whose release will not come (the window lost focus, or the game
    /// captured the pointer): the session cancels it without running its command, and the
    /// next release is no longer the session's.
    pub fn cancel(&mut self) -> Result<()> {
        if std::mem::take(&mut self.pressed) {
            let [x, y] = self.last;
            self.session
                .pointer_event(1, "pointercancel", PointerButton::Left, x, y)?;
        }
        Ok(())
    }

    /// The cursor left the window: hover ends. A taken press keeps its release.
    pub fn leave(&mut self) -> Result<()> {
        self.last = [-1.0; 2];
        self.session
            .pointer_event(1, "pointermove", PointerButton::Left, -1.0, -1.0)?;
        Ok(())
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

    /// Draws the session over `target` (a finished frame of `format`), compositing over what
    /// is there. Submits its own command buffer (Axiom UI GAPS G-1).
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        scale: f32,
        dt_ms: f64,
    ) -> Result<u32> {
        let viewport = UiViewport::full(width, height, scale);
        self.scale = viewport.scale_factor;
        let stats = self
            .session
            .render_to_texture(device, queue, target, format, viewport, dt_ms, None)?;
        self.laid_out = true;
        Ok(stats.draw_calls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laid_out(scale: f32) -> UiHost {
        let mut host = UiHost::fps_hud().unwrap();
        host.layout(1280, 720, scale).unwrap();
        host
    }

    fn chip_centre(host: &UiHost) -> (f32, f32) {
        host.target_centre("fps_chip").expect("chip laid out")
    }

    #[test]
    fn the_readout_sits_in_the_top_left_corner() {
        let host = laid_out(1.0);
        let r = host.session.layout_rect("fps_chip").unwrap();
        assert!(r.x < 40.0 && r.y < 40.0, "{r:?}");
        assert!(r.w > 100.0 && r.h > 10.0, "{r:?}");
    }

    #[test]
    fn a_click_on_the_readout_toggles_the_frame_time_and_is_taken() {
        let mut host = laid_out(1.0);
        host.update_fps(60.0, 1.0);
        assert_eq!(host.readout(), "FPS 60");
        let (x, y) = chip_centre(&host);
        assert!(host.pointer(Pointer::Down, x, y).unwrap());
        assert!(host.pointer(Pointer::Up, x, y).unwrap());
        assert!(host.detail());
        // The toggle shows on the next frame, not a readout period later.
        host.update_fps(60.0, 0.0);
        assert_eq!(host.readout(), "FPS 60 · 16.7 ms");
        // A second click switches back.
        host.pointer(Pointer::Down, x, y).unwrap();
        host.pointer(Pointer::Up, x, y).unwrap();
        assert!(!host.detail());
    }

    #[test]
    fn presses_elsewhere_are_left_for_egui_and_the_game() {
        let mut host = laid_out(1.0);
        assert!(!host.pointer(Pointer::Down, 640.0, 360.0).unwrap());
        assert!(!host.pointer(Pointer::Up, 640.0, 360.0).unwrap());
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
        // The next click is the game's, both halves.
        assert!(!host.pointer(Pointer::Down, 640.0, 360.0).unwrap());
        assert!(!host.pointer(Pointer::Up, 640.0, 360.0).unwrap());
    }

    #[test]
    fn a_cancelled_press_runs_nothing_and_gives_up_its_release() {
        let mut host = laid_out(1.0);
        let (x, y) = chip_centre(&host);
        assert!(host.pointer(Pointer::Down, x, y).unwrap());
        host.cancel().unwrap();
        // The release that follows (back in the window) is not the session's, and the
        // readout did not toggle.
        assert!(!host.pointer(Pointer::Up, x, y).unwrap());
        assert!(!host.detail());
        // Cancelling with nothing pressed changes nothing.
        host.cancel().unwrap();
        assert!(host.pointer(Pointer::Down, x, y).unwrap());
        assert!(host.pointer(Pointer::Up, x, y).unwrap());
        assert!(host.detail());
    }

    #[test]
    fn leaving_the_window_keeps_a_taken_release() {
        let mut host = laid_out(1.0);
        let (x, y) = chip_centre(&host);
        assert!(host.pointer(Pointer::Down, x, y).unwrap());
        host.leave().unwrap();
        assert!(host.pointer(Pointer::Up, x, y).unwrap());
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
        assert!(host.pointer(Pointer::Down, x, y).unwrap());
    }

    #[test]
    fn nothing_is_taken_before_the_first_layout() {
        let mut host = UiHost::fps_hud().unwrap();
        assert!(!host.pointer(Pointer::Down, 10.0, 10.0).unwrap());
    }

    #[test]
    fn the_readout_changes_at_most_four_times_a_second() {
        let mut host = laid_out(1.0);
        host.update_fps(60.0, 0.0);
        assert_eq!(host.readout(), "FPS 60");
        host.update_fps(30.0, 0.1);
        assert_eq!(host.readout(), "FPS 60");
        host.update_fps(30.0, 0.2);
        assert_eq!(host.readout(), "FPS 30");
    }
}
