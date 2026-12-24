//! The Profiler tab: an Axiom UI panel. Its body (the graph and the tables, whose numbers change
//! with every measured frame) is one widget that draws [`Sheet`]; the document only gives it room
//! and scrolls it, so new numbers lay nothing out again.
use super::trace_panel::{pause_button, write_pause};
use super::*;
use crate::editor::rows::{color, family, TIP};
use axiom_ui::{
    indexmap::IndexMap, Affine2D, DisplayCmd, Length, MeshVertex, PaintFill, PointerButton, Rect,
    Shape, TextAlign, TypedValue, WidgetEventCtx, WidgetPaintCtx, WidgetPaintProvider,
};
use egui::Color32;
use std::sync::{Mutex, MutexGuard};

/// Body height below which the graph is thin and rows are tight (graph, captions and two full
/// tables need about this much).
const FULL_BODY: f32 = 300.0;
/// Row-name column of the short-dock GPU strip.
const NAME_WIDTH: f32 = 56.0;
/// Narrowest body the strip fits with every pass group and the frame total (8 columns of at
/// least 44 + 6 spacing); narrower docks keep the vertical table.
const STRIP_WIDTH: f32 = NAME_WIDTH + 8.0 * 50.0;
/// Room of the body's scroll bar.
const BAR: f32 = 12.0;
/// The top of the graph (ms), and the budget of a frame at 60 Hz.
const GRAPH_MS: f32 = 33.4;
const BUDGET_MS: f32 = 16.7;
const GRAPH: &str = "CPU ms per frame, last 240 frames (grey = swapchain wait; red line = 16.7 ms; bars over it are red)";
// Tooltips are not wrapped (GAPS.md G-100): these bring their own lines.
/// What the Profiler measures (its header's tooltip).
const MEASURED: &str = "Main-thread wall time of each frame phase (Instant). Not GPU time.
render_present = world + UI encoding, submit and present, including the swapchain wait
shown separately as \"acquire wait\" (grey in the graph).
Systems = each runtime system's step(), summed over this frame's fixed steps (Play only).";
const GPU_MEASURED: &str = "GPU time from timestamp queries the renderer writes between its pass groups (only while this tab is visible):
vfx_compute, shadows (sun depth), world (each camera view), vfx_draw, post,
game_ui (Game tab interface), ui (editor interface).
Each value is the GPU time between the previous timestamp and the one after that group, summed per frame.
Results are read back asynchronously a few frames late; a frame is not measured while every
readback slot is still busy. Not CPU time.";
const DEBUG_BUILD: &str = "Debug builds are several times slower; compare release numbers only";

/// The body as it was last built: commands from its own top left corner.
#[derive(Default)]
pub(super) struct Sheet {
    key: u64,
    out: Vec<DisplayCmd>,
    /// Places that say more while the pointer rests on them.
    tips: Vec<(Rect, String)>,
    height: f32,
    /// Places the tests ask for.
    #[cfg(test)]
    marks: Vec<(&'static str, Rect)>,
}

fn locked(sheet: &Mutex<Sheet>) -> MutexGuard<'_, Sheet> {
    // Only this thread uses it, and it is built anew as a whole.
    sheet.lock().unwrap_or_else(|e| e.into_inner())
}

impl Sheet {
    fn text(&mut self, text: String, [x, y]: [f32; 2], size: f32, mono: bool, ink: Color32) {
        self.out.push(DisplayCmd::DrawGlyphRun {
            font_family: family(mono).into(),
            text,
            x,
            y,
            size,
            weight: 400,
            color: color(ink),
            align: TextAlign::Left,
            max_width: None,
            glyphs: vec![],
        });
    }

    /// One fixed-width table cell of 16 points, cut short where it does not fit.
    fn cell(&mut self, x: f32, y: f32, width: f32, right: bool, text: &str, ink: Color32) -> Rect {
        // The advance of the monospace face at this size.
        const ADVANCE: f32 = 6.95;
        let fits = (width / ADVANCE) as usize;
        let count = text.chars().count();
        let text: String = if count > fits {
            let start = text.chars().take(fits.saturating_sub(1));
            start.chain(['…']).collect()
        } else {
            text.to_owned()
        };
        let room = width - count.min(fits) as f32 * ADVANCE;
        let left = if right { x + room.max(0.0) } else { x };
        self.text(text, [left, y + 8.0], 11.5, true, ink);
        Rect::new(x, y, width, 16.0)
    }

    /// A caption at the pen; it moves below it.
    fn caption(&mut self, pen: &mut Pen, text: impl Into<String>, ink: Color32) -> Rect {
        let text = text.into();
        let lines = (text.chars().count() as f32 * 5.6 / pen.width)
            .ceil()
            .max(1.0);
        let place = Rect::new(pen.x, pen.y, pen.width, 15.0 * lines);
        self.text(text, [pen.x, pen.y + 7.5], 11.0, false, ink);
        if let Some(DisplayCmd::DrawGlyphRun { max_width, .. }) = self.out.last_mut() {
            *max_width = (lines > 1.0).then_some(pen.width);
        }
        pen.y += place.h + pen.gap;
        place
    }

    /// One table row: a name column and three right-aligned value columns.
    fn row(&mut self, pen: &mut Pen, name: &str, values: [&str; 3], ink: Color32) -> Rect {
        let name_width = (pen.width - 3.0 * 70.0).clamp(90.0, 220.0);
        self.cell(pen.x, pen.y, name_width, false, name, ink);
        for (at, value) in values.into_iter().enumerate() {
            let x = pen.x + name_width + 6.0 + at as f32 * 70.0;
            self.cell(x, pen.y, 64.0, true, value, ink);
        }
        let place = Rect::new(pen.x, pen.y, name_width + 210.0, 16.0);
        pen.y += 16.0 + pen.gap;
        place
    }

    fn values(&mut self, pen: &mut Pen, name: &str, v: [f32; 3], digits: usize, ink: Color32) {
        let v = v.map(|v| format!("{v:.digits$}"));
        self.row(pen, name, [&v[0], &v[1], &v[2]], ink);
    }

    #[cfg(test)]
    fn mark(&mut self, name: &'static str, place: Rect) {
        self.marks.push((name, place));
    }

    fn build(&mut self, p: &Profiler, playing: bool, width: f32, compact: bool) {
        self.out.clear();
        self.tips.clear();
        #[cfg(test)]
        self.marks.clear();
        let mut pen = Pen {
            x: 0.0,
            y: 0.0,
            width,
            gap: if compact { 3.0 } else { 6.0 },
        };
        match p.gpu_timing {
            Some(Ok(())) => {}
            Some(Err(why)) => {
                self.caption(&mut pen, format!("GPU timing unavailable: {why}."), WARNING);
            }
            None => {
                let why = "GPU timing unavailable: no GPU renderer.";
                self.caption(&mut pen, why, WARNING);
            }
        }
        let gpu_on = p.gpu_timing == Some(Ok(()));
        // A short dock (the Default bottom dock: about 110 points at 1366x768, about 240 at
        // 1920x1080, where the vertical tables also ran below the fold): the GPU pass groups as
        // a four-row strip on top, a thin graph and tight rows, so every GPU number is visible
        // without scrolling.
        let strip = compact && gpu_on && width >= STRIP_WIDTH;
        if strip {
            self.gpu_strip(&mut pen, p);
        }
        if !compact {
            self.caption(&mut pen, GRAPH, MUTED);
        }
        let graph = Rect::new(0.0, pen.y, width, if compact { 28.0 } else { 64.0 });
        self.graph(p, graph);
        if compact {
            self.tips.push((graph, GRAPH.into()));
        }
        pen.y += graph.h + 4.0 + pen.gap;
        // CPU phases and GPU pass groups side by side whenever two tables fit, both above the
        // fold.
        if gpu_on && !strip && width >= 760.0 {
            let half = (width - 8.0) * 0.5;
            let mut left = Pen { width: half, ..pen };
            let mut right = Pen {
                x: half + 8.0,
                ..left
            };
            self.cpu_table(&mut left, p);
            self.gpu_table(&mut right, p);
            pen.y = left.y.max(right.y);
        } else {
            self.cpu_table(&mut pen, p);
            if gpu_on && !strip {
                pen.y += 4.0;
                self.gpu_table(&mut pen, p);
            }
        }
        pen.y += 4.0;
        if p.systems.is_empty() || !playing {
            let why = "Systems: measured while playing (the edit runtime does not step).";
            self.caption(&mut pen, why, MUTED);
        } else {
            let head = ["last ms", "avg ms", "peak ms"];
            self.row(&mut pen, "system step()", head, MUTED);
            for row in &p.systems {
                self.values(&mut pen, &row.name, [row.last, row.avg, row.peak], 3, TEXT);
            }
        }
        self.height = pen.y;
    }

    /// Rolling graph: CPU (frame minus swapchain wait) per frame, 16.7 ms budget line.
    fn graph(&mut self, p: &Profiler, place: Rect) {
        self.out.push(DisplayCmd::DrawGeometry {
            shape: Shape::rounded_rect(place.x, place.y, place.w, place.h, 4.0),
            fill: Some(PaintFill::Solid(color(theme::FIELD))),
            stroke: None,
            shadow: None,
            antialias: true,
        });
        let y = |ms: f32| place.bottom() - (ms / GRAPH_MS).clamp(0.0, 1.0) * (place.h - 4.0);
        let (mut vertices, mut indices) = (vec![], vec![]);
        let mut block = |x: f32, right: f32, top: f32, bottom: f32, ink: Color32| {
            let first = vertices.len() as u32;
            for pos in [[x, top], [right, top], [right, bottom], [x, bottom]] {
                vertices.push(MeshVertex {
                    pos,
                    uv: [0.0; 2],
                    color: color(ink),
                });
            }
            indices.extend([0, 1, 2, 0, 2, 3].map(|at| first + at));
        };
        let line = y(BUDGET_MS);
        let ink = ERROR.gamma_multiply(0.5);
        block(place.x, place.right(), line - 0.5, line + 0.5, ink);
        let bar = place.w / FRAMES as f32;
        for (at, s) in (FRAMES - p.len..).zip(p.samples()) {
            let x = place.x + at as f32 * bar;
            let right = (x + bar.max(1.0)).min(place.right());
            let cpu = (s.total - s.acquire).max(0.0);
            let ink = if cpu > BUDGET_MS { ERROR } else { SUCCESS };
            block(x, right, y(cpu), place.bottom(), ink.gamma_multiply(0.8));
            if s.acquire > 0.0 {
                block(x, right, y(s.total), y(cpu), MUTED.gamma_multiply(0.35));
            }
        }
        self.out.push(DisplayCmd::DrawMesh {
            vertices,
            indices,
            texture: None,
        });
        #[cfg(test)]
        self.mark("profiler:graph", place);
    }

    /// The main-thread phase table (last, mean and max over the window).
    fn cpu_table(&mut self, pen: &mut Pen, p: &Profiler) {
        if p.len == 0 {
            let why = if p.paused { "Paused." } else { "Collecting…" };
            self.caption(pen, why, MUTED);
            return;
        }
        let mut sum = [0.0f32; PHASES];
        let mut max = [0.0f32; PHASES];
        let (mut total, mut acquire, mut steps, mut worst) = (0.0f32, 0.0f32, 0u32, 0.0f32);
        for s in p.samples() {
            for i in 0..p.phase_count {
                sum[i] += s.phases[i];
                max[i] = max[i].max(s.phases[i]);
            }
            total += s.total;
            acquire += s.acquire;
            steps += u32::from(s.steps);
            worst = worst.max(s.total - s.acquire);
        }
        let n = p.len as f32;
        let last = p.frames[(p.head + FRAMES - 1) % FRAMES];
        self.row(pen, "phase", ["last ms", "mean ms", "max ms"], MUTED);
        for i in 0..p.phase_count {
            let v = [last.phases[i], sum[i] / n, max[i]];
            self.values(pen, p.names[i], v, 2, TEXT);
        }
        let v = [last.acquire, acquire / n].map(|v| format!("{v:.2}"));
        self.row(pen, "acquire wait", [&v[0], &v[1], ""], MUTED);
        let v = [last.total - last.acquire, (total - acquire) / n, worst];
        self.values(pen, "frame CPU", v, 2, ACCENT);
        let steps = format!("{:.2} fixed steps / frame (mean)", steps as f32 / n);
        self.caption(pen, steps, MUTED);
    }

    /// The GPU pass-group table (timestamp queries).
    fn gpu_table(&mut self, pen: &mut Pen, p: &Profiler) {
        let title = format!(
            "GPU (timestamp queries) · {} frames measured · {} not measured · hover for scope",
            p.gpu_len, p.gpu_dropped
        );
        let title = self.caption(pen, title, MUTED);
        self.tips.push((title, GPU_MEASURED.into()));
        #[cfg(test)]
        self.mark("profiler:gpu", title);
        let Some((mean, total, max, worst)) = p.gpu_stats() else {
            let why = if p.paused {
                "Paused."
            } else {
                "Waiting for the first readback…"
            };
            self.caption(pen, why, MUTED);
            return;
        };
        let last = p.gpu_last();
        let head = ["last ms", "mean ms", "max ms"];
        self.row(pen, "GPU pass group", head, MUTED);
        for s in Section::ALL {
            let i = s as usize;
            if max[i] > 0.0 {
                self.values(pen, s.name(), [last.ms[i], mean[i], max[i]], 3, TEXT);
            }
        }
        #[cfg(test)]
        self.mark(
            "profiler:gpu:frame",
            Rect::new(pen.x, pen.y, pen.width, 16.0),
        );
        self.values(pen, "frame GPU", [last.total, total, worst], 3, ACCENT);
    }

    /// Short dock: the GPU pass groups as columns and last / mean / max as rows (four rows, so
    /// it fits the 1366x768 bottom dock).
    fn gpu_strip(&mut self, pen: &mut Pen, p: &Profiler) {
        let Some((mean, total, max, worst)) = p.gpu_stats() else {
            let why = if p.paused {
                "GPU (timestamp queries): paused."
            } else {
                "GPU (timestamp queries): waiting for the first readback…"
            };
            let _title = self.caption(pen, why, MUTED);
            #[cfg(test)]
            self.mark("profiler:gpu", _title);
            return;
        };
        let last = p.gpu_last();
        let shown = |s: &Section| max[*s as usize] > 0.0;
        let columns = Section::ALL.iter().filter(|s| shown(s)).count() + 1;
        let width = ((pen.width - NAME_WIDTH) / columns as f32 - 6.0).clamp(44.0, 96.0);
        for (row, name) in ["GPU ms", "last", "mean", "max"].into_iter().enumerate() {
            let head = self.cell(pen.x, pen.y, NAME_WIDTH, false, name, MUTED);
            if row == 0 {
                let counts = format!(
                    "Timestamp queries: {} frames measured, {} not measured.\n{GPU_MEASURED}",
                    p.gpu_len, p.gpu_dropped
                );
                self.tips.push((head, counts));
                #[cfg(test)]
                self.mark("profiler:gpu", head);
            }
            let mut x = pen.x + NAME_WIDTH + 6.0;
            let mut cell = |sheet: &mut Self, name: &str, v: [f32; 3], ink: Color32| {
                if row == 0 {
                    let ink = if ink == TEXT { MUTED } else { ink };
                    sheet.cell(x, pen.y, width, true, name, ink);
                } else {
                    let value = format!("{:.3}", v[row - 1]);
                    sheet.cell(x, pen.y, width, true, &value, ink);
                }
                x += width + 6.0;
            };
            for s in Section::ALL.into_iter().filter(shown) {
                let i = s as usize;
                cell(self, s.name(), [last.ms[i], mean[i], max[i]], TEXT);
            }
            cell(self, "frame", [last.total, total, worst], ACCENT);
            #[cfg(test)]
            if row == 3 {
                let place = Rect::new(pen.x, pen.y, pen.width, 16.0);
                self.mark("profiler:gpu:frame", place);
            }
            pen.y += 16.0 + pen.gap;
        }
    }
}

/// Where the next line goes, how wide it may be, and the room below it.
#[derive(Clone, Copy)]
struct Pen {
    x: f32,
    y: f32,
    width: f32,
    gap: f32,
}

/// The widget that draws [`Sheet`].
struct SheetWidget(Arc<Mutex<Sheet>>);

impl WidgetPaintProvider for SheetWidget {
    fn emit_display_cmds(
        &self,
        _rect: Rect,
        _props: &IndexMap<String, TypedValue>,
        _state: &IndexMap<String, TypedValue>,
        _out: &mut Vec<DisplayCmd>,
    ) {
    }

    fn emit_display_cmds_ctx(&self, ctx: &WidgetPaintCtx<'_>, out: &mut Vec<DisplayCmd>) {
        out.push(DisplayCmd::Group {
            matrix: Affine2D::translate(ctx.rect.x, ctx.rect.y),
            children: locked(&self.0).out.clone(),
        });
    }

    fn on_pointer_event(
        &self,
        ctx: &mut WidgetEventCtx<'_>,
        kind: &str,
        _button: PointerButton,
        x: f32,
        y: f32,
    ) -> bool {
        if kind == "pointermove" {
            let sheet = locked(&self.0);
            let over =
                |(place, _): &&(Rect, String)| place.contains(x - ctx.rect.x, y - ctx.rect.y);
            let tip = sheet.tips.iter().find(over).map_or("", |(_, tip)| tip);
            let shown = ctx.state.get(TIP).and_then(TypedValue::as_str);
            if shown.unwrap_or_default() != tip {
                (ctx.state).insert(TIP.into(), TypedValue::String(tip.to_owned()));
            }
        }
        false
    }
}

fn spec(scale: f32, sheet: Arc<Mutex<Sheet>>) -> Spec {
    let (card, muted) = (hex(CARD), hex(MUTED));
    let (build, ink) = if cfg!(debug_assertions) {
        ("debug build", WARNING)
    } else {
        ("release build", SUCCESS)
    };
    let document = format!(
        r#"use Studio

Window #root "":
  Column fill gap=6:
    WrapRow #bar gap=6 pad=4 align=center bg={card} radius=5:
      {pause}
      Button #reset "" w=28 h=24 radius=5 border={card} bg={card} {reset} icon_tint={text} tooltip="Reset (profiler.reset)" -> reset
      Text #build "{build}" hit h=20 font=11.5 radius=9 bg={control} color={ink} tooltip="{DEBUG_BUILD}"
      Text #frames @frames hit h=24 font=11 color={muted} tooltip=@measured
      Text #gpu @gpu hit visible=@has_gpu h=24 font=11 color={accent} tooltip=@gpu_measured
    ScrollView #body fill:
      Sheet #sheet h=@sheet_h
"#,
        pause = pause_button(scale),
        reset = panel::icon(Icon::Reset, 16.0, scale),
        text = hex(TEXT),
        control = hex(theme::CONTROL),
        ink = hex(ink),
        accent = hex(ACCENT),
    );
    Spec {
        document,
        widgets: vec![("Sheet", Arc::new(SheetWidget(sheet)))],
    }
}

impl Profiler {
    /// What the panel shows of it.
    fn write(&self, panel: &mut Panel, playing: bool) {
        write_pause(
            panel,
            self.paused,
            ["Resume (profiler.pause)", "Pause (profiler.pause)"],
        );
        let body = panel.size("body");
        let (width, compact) = ((body.x - BAR).max(60.0), body.y < FULL_BODY);
        let mut key = std::hash::DefaultHasher::new();
        (self.measured, self.paused, self.gpu_timing).hash(&mut key);
        (self.gpu_dropped, playing, width.to_bits(), compact).hash(&mut key);
        let key = key.finish();
        let mut sheet = locked(&self.sheet);
        if sheet.key == key {
            return;
        }
        sheet.key = key;
        sheet.build(self, playing, width, compact);
        let height = TypedValue::Length(Length::Px(sheet.height.ceil()));
        drop(sheet);
        let mut v = panel.values();
        v.text(
            "frames",
            format_args!(
                "{} frames · CPU wall time (main thread) · hover for scope",
                self.len
            ),
        );
        v.text("measured", MEASURED);
        v.text("gpu_measured", GPU_MEASURED);
        let gpu = self.gpu_stats();
        v.flag("has_gpu", gpu.is_some());
        if let Some((_, mean, _, worst)) = gpu {
            v.text(
                "gpu",
                format_args!("GPU {mean:.2} ms mean · {worst:.2} max (timestamp queries)"),
            );
        }
        panel.session().set_state("sheet_h", height);
        panel.redraw();
    }
}

impl Editor {
    /// Profiler tab body.
    pub(in crate::editor) fn profiler_tab(&mut self, ui: &mut Ui) {
        self.debug.profiler.visible = true;
        let sheet = self.debug.profiler.sheet.clone();
        let spec = |scale| {
            // The document is new: its values are written again.
            locked(&sheet).key = 0;
            spec(scale, sheet.clone())
        };
        self.show_panel(ui, "profiler", spec, Self::profiler_frame);
    }

    fn profiler_frame(&mut self, ui: &mut Ui, panel: &mut Panel) -> anyhow::Result<()> {
        panel.begin(ui)?;
        for action in panel.take() {
            let id = match action.name.as_str() {
                "pause" => "profiler.pause",
                _ => "profiler.reset",
            };
            if let Err(e) = self.run_command(id) {
                self.set_error(format!("{e:#}"));
            }
        }
        let (profiler, playing) = (&self.debug.profiler, self.previewing);
        panel.end(ui, Some("body"), |panel| profiler.write(panel, playing))?;
        #[cfg(test)]
        self.mark_profiler(panel);
        Ok(())
    }

    #[cfg(test)]
    fn mark_profiler(&mut self, panel: &Panel) {
        self.rects.retain(|key, _| !key.starts_with("profiler:"));
        for id in ["pause", "reset", "body", "build", "frames"] {
            let rect = panel.rect(id).map(|r| (format!("profiler:{id}"), r));
            self.rects.extend(rect);
        }
        let Some(at) = panel.rect("sheet") else {
            return;
        };
        for (name, r) in &locked(&self.debug.profiler.sheet).marks {
            let min = at.min + egui::vec2(r.x, r.y);
            let rect = egui::Rect::from_min_size(min, egui::vec2(r.w, r.h));
            self.rects.insert((*name).to_owned(), rect);
        }
    }
}
