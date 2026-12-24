//! What the editor's bars show and run: the toolbar (world, revision, undo / redo, Play group,
//! Agent API, preferences) and the status bar. `bars.rs` lays them out and draws them. Every
//! button runs a registry command or the same action its menu item produces.
use super::bars::{BarRun, Values};
use super::theme::{self, ACCENT, MUTED, SUCCESS, TEXT, WARNING};
use super::{Action, Editor};
use egui::Color32;

const MIB: f64 = 1024.0 * 1024.0;

impl Editor {
    /// Theme and icon atlas for this context: built and uploaded once.
    pub(super) fn chrome_setup(&mut self, ctx: &egui::Context) {
        let style = self
            .theme
            .get_or_insert_with(|| theme::style(&ctx.style()))
            .clone();
        if !std::sync::Arc::ptr_eq(&ctx.style(), &style) {
            ctx.set_style(style);
        }
        if !self.icons_tried {
            self.icons_tried = true;
            match super::icons::Atlas::load(ctx) {
                Ok(atlas) => {
                    self.icons = atlas.icons();
                    self.icon_atlas = Some(atlas);
                }
                Err(e) => self.set_error(format!("Editor icons unavailable: {e:#}")),
            }
        }
    }

    /// Runs what a control of the bars gave.
    pub(super) fn run_bar(&mut self, run: BarRun, actions: &mut Vec<Action>) {
        match run {
            BarRun::Invoke(id) => self.invoke(id, actions),
            BarRun::Command(id, arg) => match self.run_command_with(id, arg.as_deref()) {
                Ok(more) => actions.extend(more),
                Err(e) => self.set_error(format!("{e:#}")),
            },
            BarRun::Scene(scene) => self.scene = scene,
            BarRun::BuildDialog => self.open_build_dialog(),
            BarRun::OpenBuilt => self.open_built(),
            BarRun::Pick(menu, value) => self.panel_pick = Some((menu, value)),
        }
    }

    /// What the bars show now. `live`: also the numbers that change all the time.
    pub(super) fn write_bars(&self, v: &mut Values, live: bool) {
        self.write_tools(v, live);
        self.write_status(v, live);
    }

    /// The scene the Hierarchy is filtered to, else the active ones.
    fn scene_name(&self, none: &'static str) -> String {
        if let Some(scene) = &self.scene {
            return scene.clone();
        }
        let mut active = self.world.scenes.iter().filter(|s| s.active);
        match (active.next(), active.count()) {
            (None, _) => none.into(),
            (Some(s), 0) => s.id.clone(),
            (Some(s), more) => format!("{} +{more}", s.id),
        }
    }

    fn write_tools(&self, v: &mut Values, live: bool) {
        use super::ui::truncate;
        v.text("world", truncate(&self.world.title, 28));
        v.text(
            "world_tip",
            format_args!("{} · world ID {}", self.world.title, self.world.id),
        );
        v.text("scene", truncate(&self.scene_name("All objects"), 20));
        // No unsaved state: every edit is a revision committed by the background writer.
        if self.saving > 0 {
            v.text(
                "rev",
                format_args!("REV {} · writing {}", self.rev, self.saving),
            );
            v.text("rev_tip", "Edits queued on the background writer (the scene already shows them). Every edit is committed as a revision; there is nothing to save.");
        } else {
            v.text("rev", format_args!("REV {}", self.rev));
            v.text("rev_tip", "Current revision. Every edit is committed as a revision (nothing to save); History restores any of them.");
        }
        for (names, cmd, redo) in [
            (["undo_tip", "undo_off", "undo_tint"], "edit.undo", false),
            (["redo_tip", "redo_off", "redo_tint"], "edit.redo", true),
        ] {
            let title = super::commands::command(cmd).map_or(cmd, |c| c.title);
            let off = self.dirty()
                || self.restore_action(redo).is_none()
                || self.command_blocked(cmd).is_some();
            let tip = format_args!("{title}  {}", self.shortcut_text(cmd));
            v.tool(names, tip, off, TEXT);
        }
        let blocked = self.command_blocked("play.start");
        let (fill, ink) = if self.previewing {
            (theme::ACCENT_SOFT, TEXT)
        } else {
            (ACCENT, Color32::WHITE)
        };
        v.text(
            "play_title",
            if self.previewing { "Running" } else { "Run" },
        );
        let shade = if blocked.is_some() { 0.5 } else { 1.0 };
        v.ink("play_bg", fill.gamma_multiply(shade));
        v.ink("play_ink", ink.gamma_multiply(shade));
        v.flag("play_off", blocked.is_some());
        let place = if self.prefs.play_maximized {
            "whole window"
        } else {
            "Game tab"
        };
        match blocked {
            Some(why) => v.text("play_tip", why),
            None => v.text(
                "play_tip",
                format_args!("Play in the {place} ({})", self.shortcut_text("play.start")),
            ),
        }
        v.tool(
            ["target_tip", "target_off", "target_tint"],
            format_args!("Play in the Game tab or the whole window"),
            self.previewing,
            TEXT,
        );
        let held = self.previewing && self.play.paused;
        v.flag("held", held);
        v.flag("running", !held);
        let recording = self.debug.recorder.as_ref().filter(|_| self.previewing);
        let record = if recording.is_some() {
            "Stop recording and save the scenario (Play continues)"
        } else {
            "Play and record input + commands to examples/NAME.scenario.json"
        };
        for (names, cmd, tip, on) in [
            (
                ["resume_tip", "resume_off", "resume_tint"],
                "play.pause",
                "Resume",
                true,
            ),
            (
                ["pause_tip", "pause_off", "pause_tint"],
                "play.pause",
                "Pause",
                false,
            ),
            (
                ["step_tip", "step_off", "step_tint"],
                "play.step",
                "Step one fixed tick (1/120 s)",
                false,
            ),
            (
                ["stop_tip", "stop_off", "stop_tint"],
                "play.stop",
                "Stop (back to editing)",
                false,
            ),
            (
                ["record_tip", "record_off", "record_tint"],
                "play.record",
                record,
                recording.is_some(),
            ),
        ] {
            let off = self.command_blocked(cmd).is_some();
            let tip = format_args!("{tip}  {}", self.shortcut_text(cmd));
            v.tool(names, tip, off, if on { ACCENT } else { TEXT });
        }
        v.flag("previewing", self.previewing);
        v.text("scale", format_args!("{}×", self.play.time_scale));
        v.flag("is_recording", recording.is_some());
        v.flag("has_chip", self.previewing || self.prefs.play_maximized);
        v.ink(
            "chip_ink",
            match (self.previewing, self.play.paused) {
                (false, _) => MUTED,
                (true, true) => WARNING,
                (true, false) => ACCENT,
            },
        );
        if !self.previewing {
            v.text("chip", "Maximized");
            v.text(
                "chip_tip",
                "Play uses the whole window (the editor panels hide; F8 stops)",
            );
        } else if live {
            let state = if self.play.paused {
                "PAUSED"
            } else {
                "PLAYING"
            };
            v.text("chip", format_args!("{state} · tick {}", self.play.tick));
            v.text("chip_tip", "");
        }
        if let Some(r) = recording.filter(|_| live) {
            v.text("recording", format_args!("● REC {} ticks", r.ticks));
            let (path, inputs, commands) = (r.path.display(), r.inputs_len(), r.commands_len());
            let why = r.inexact.as_deref().unwrap_or("");
            let note = if why.is_empty() {
                ""
            } else {
                "\nWill not replay exactly: "
            };
            v.text(
                "recording_tip",
                format_args!(
                    "Recording to {path} ({inputs} input changes, {commands} commands){note}{why}"
                ),
            );
        }
        self.write_agent(v);
    }

    /// Bridge status: port, requests served, recent activity.
    fn write_agent(&self, v: &mut Values) {
        let (requests, since) = self.bridge_activity;
        let recent = since.is_some_and(|d| d.as_secs_f32() < 5.0);
        let Some(port) = self.bridge else {
            v.text("agent", "Agent API  off");
            v.ink("agent_dot", MUTED.gamma_multiply(0.6));
            v.text("agent_tip", "Bridge off (start the editor with --port to let agents connect). Click: AI / Protocol tab.");
            return;
        };
        v.text("agent", format_args!("Agent API  :{port} · {requests} req"));
        v.ink(
            "agent_dot",
            if recent {
                SUCCESS
            } else {
                SUCCESS.gamma_multiply(0.55)
            },
        );
        let state = if recent { "active" } else { "idle" };
        v.text(
            "agent_tip",
            format_args!("Loopback bridge 127.0.0.1:{port} · {state} · {requests} request(s). Click: AI / Protocol tab."),
        );
    }

    /// Status text, world facts, render counters, Edit / Play mode, bridge, FPS.
    fn write_status(&self, v: &mut Values, live: bool) {
        v.ink("status_dot", if self.error { WARNING } else { SUCCESS });
        v.ink("status_ink", if self.error { WARNING } else { TEXT });
        v.text("message", &self.status);
        let scene = self.scene_name("global");
        let scene = super::ui::truncate(&scene, 18);
        v.fact(
            ("has_scene_name", "scene_name"),
            Some(format_args!("Scene: {scene}")),
        );
        let entities = self.world.entities.len();
        v.fact(
            ("has_entities", "entities"),
            Some(format_args!("Entities {entities}")),
        );
        let selected = self.selection().len();
        v.fact(
            ("has_selected", "selected"),
            Some(format_args!("{selected} selected")),
        );
        let count = |n: usize| (n > 0).then_some(n);
        let (proposals, problems) = (count(self.proposals.len()), count(self.problems.len()));
        match proposals {
            Some(n) => v.fact(
                ("has_proposals", "proposals"),
                Some(format_args!("{n} proposal(s)")),
            ),
            None => v.fact(("has_proposals", "proposals"), None),
        }
        match problems {
            Some(n) => v.fact(
                ("has_problems", "problems"),
                Some(format_args!("{n} problem(s)")),
            ),
            None => v.fact(("has_problems", "problems"), None),
        }
        match count(self.saving) {
            Some(n) => v.fact(
                ("has_writing", "writing"),
                Some(format_args!("writing {n}…")),
            ),
            None => v.fact(("has_writing", "writing"), None),
        }
        let (building, built) = self.build_status();
        v.flag("has_building", building.is_some());
        v.flag("has_built", built.is_some());
        v.text("built", "Open built game");
        if let Some(path) = built {
            v.text(
                "built_tip",
                format_args!("Open {} in Explorer", path.display()),
            );
        }
        if let Some(b) = building.filter(|_| live) {
            v.text(
                "building",
                format_args!("build {}/{} · {:.1} s", b.done, b.total, b.seconds),
            );
            v.text(
                "building_tip",
                format_args!(
                    "Building {} in the background (click: Build Game dialog with Cancel)",
                    b.out.display()
                ),
            );
        }
        for (names, failed) in [
            (("has_post", "post"), false),
            (("has_post_failed", "post_failed"), true),
        ] {
            match self.post_status.as_ref().filter(|(_, e)| *e == failed) {
                Some((text, _)) => v.fact(names, Some(format_args!("{text}"))),
                None => v.fact(names, None),
            }
        }
        let screenshot = self
            .screenshot_running()
            .then_some(format_args!("screenshot…"));
        v.fact(("has_screenshot", "screenshot"), screenshot);
        let dropped = self.frame_stats.local_lights_dropped;
        match dropped {
            0 => v.fact(("has_lights", "lights"), None),
            n => v.fact(
                ("has_lights", "lights"),
                Some(format_args!("Lights dropped: {n}")),
            ),
        }
        match self.assets.thumbs.running().map(|job| job.progress()) {
            Some((done, total)) => v.fact(
                ("has_thumbnails", "thumbnails"),
                Some(format_args!("thumbnails {done}/{total}")),
            ),
            None => v.fact(("has_thumbnails", "thumbnails"), None),
        }
        match (&self.scenario_job, live) {
            (Some(job), true) => {
                let (done, total) = job.progress();
                let seconds = job.elapsed().as_secs_f32();
                v.fact(
                    ("has_scenario", "scenario"),
                    Some(format_args!(
                        "scenario {done}/{total} ticks · {seconds:.1} s"
                    )),
                );
            }
            (Some(_), false) => {}
            (None, _) => v.fact(("has_scenario", "scenario"), None),
        }
        if live {
            let s = &self.frame_stats;
            v.fact(
                ("has_draws", "draws"),
                Some(format_args!(
                    "Draw {} + {} UI",
                    s.draw_calls, s.ui_draw_calls
                )),
            );
            let triangles = grouped(s.triangles);
            v.fact(
                ("has_triangles", "triangles"),
                Some(format_args!("Tris {triangles}")),
            );
            v.fact(
                ("has_fps", "fps"),
                Some(format_args!("{:.0} FPS", self.fps)),
            );
            let (gpu, tip) = vram_text(self.vram.as_ref(), self.gpu_alloc);
            v.fact(("has_vram", "vram"), Some(format_args!("{gpu}")));
            v.text("vram_tip", tip);
        }
        match self.bridge {
            Some(port) => v.fact(
                ("has_bridge", "bridge"),
                Some(format_args!("bridge 127.0.0.1:{port}")),
            ),
            None => v.fact(("has_bridge", "bridge"), Some(format_args!("bridge off"))),
        }
        // Edit / Play mode: the same commands as Play ▸ Play / Stop.
        for ([bg, ink, off, tip], cmd, play, about) in [
            (
                [
                    "edit_mode_bg",
                    "edit_mode_ink",
                    "edit_mode_off",
                    "edit_mode_tip",
                ],
                "play.stop",
                false,
                "Stop Play and edit",
            ),
            (
                [
                    "play_mode_bg",
                    "play_mode_ink",
                    "play_mode_off",
                    "play_mode_tip",
                ],
                "play.start",
                true,
                "Play in the Game tab",
            ),
        ] {
            let on = self.previewing == play;
            v.ink(
                bg,
                if on {
                    theme::ACCENT_SOFT
                } else {
                    theme::CONTROL
                },
            );
            v.ink(ink, if on { TEXT } else { MUTED });
            v.flag(off, !on && self.command_blocked(cmd).is_some());
            v.text(tip, format_args!("{about} ({})", self.shortcut_text(cmd)));
        }
    }
}

/// Status bar video memory: this process's dedicated video memory from the OS (`vram.rs`),
/// else the wgpu allocator total, else a dash with the reason in the tooltip.
pub(super) fn vram_text(
    vram: Option<&crate::vram::VramReading>,
    alloc: Option<u64>,
) -> (String, String) {
    use crate::vram::VramReading;
    let alloc_line = match alloc {
        Some(bytes) => format!("wgpu allocator total: {:.0} MiB", bytes as f64 / MIB),
        None => {
            "wgpu allocator total: not reported by this backend (wgpu 24 reports it only on D3D12)"
                .into()
        }
    };
    match vram {
        Some(VramReading::Bytes {
            local,
            shared,
            budget,
        }) => {
            let gib = |b: u64| b as f64 / (MIB * 1024.0);
            let text = if *local >= 1 << 30 {
                format!("VRAM {:.2} GiB", gib(*local))
            } else {
                format!("VRAM {:.0} MiB", *local as f64 / MIB)
            };
            (
                text,
                format!(
                    "Video memory this process uses on the render adapter (DXGI QueryVideoMemoryInfo, all APIs, swapchain and driver memory included), refreshed every 2 s.\nDedicated: {:.0} MiB of a {:.2} GiB budget\nShared system memory: {:.0} MiB\n{alloc_line}",
                    *local as f64 / MIB,
                    gib(*budget),
                    *shared as f64 / MIB,
                ),
            )
        }
        other => {
            let why = match other {
                Some(VramReading::Unavailable(why)) => why.as_str(),
                _ => "not read yet (the first reading comes with the first rendered frame)",
            };
            match alloc {
                Some(bytes) => (
                    format!("GPU alloc {:.0} MiB", bytes as f64 / MIB),
                    format!("wgpu allocator total, refreshed every 2 s (excludes swapchain images and driver memory). Per-process video memory unavailable: {why}"),
                ),
                None => (
                    "VRAM –".into(),
                    format!("Video memory unavailable: {why}.\n{alloc_line}"),
                ),
            }
        }
    }
}

/// 1780321 -> "1,780,321".
pub(super) fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn grouped_thousands() {
        assert_eq!(super::grouped(0), "0");
        assert_eq!(super::grouped(999), "999");
        assert_eq!(super::grouped(1000), "1,000");
        assert_eq!(super::grouped(1_780_321), "1,780,321");
    }

    #[test]
    fn vram_text_prefers_the_os_reading_and_explains_a_missing_one() {
        use crate::vram::VramReading;
        let mib = 1024 * 1024;
        let bytes = VramReading::Bytes {
            local: 300 * mib,
            shared: 20 * mib,
            budget: 1536 * mib,
        };
        let (text, tip) = super::vram_text(Some(&bytes), None);
        assert_eq!(text, "VRAM 300 MiB");
        assert!(tip.contains("Shared system memory: 20 MiB") && tip.contains("1.50 GiB budget"));
        let big = VramReading::Bytes {
            local: 1290 * mib,
            shared: 0,
            budget: 4096 * mib,
        };
        assert_eq!(super::vram_text(Some(&big), None).0, "VRAM 1.26 GiB");
        let gone = VramReading::Unavailable("no DXGI adapter matches PCI 10de:1d12".into());
        let (text, tip) = super::vram_text(Some(&gone), None);
        assert_eq!(text, "VRAM –");
        assert!(tip.contains("no DXGI adapter matches") && tip.contains("D3D12"));
        assert_eq!(
            super::vram_text(Some(&gone), Some(64 * mib)).0,
            "GPU alloc 64 MiB"
        );
        assert!(super::vram_text(None, None).1.contains("not read yet"));
    }
}
