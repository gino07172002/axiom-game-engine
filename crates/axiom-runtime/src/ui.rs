use egui::{Align2, Color32, RichText, Stroke, Vec2};

const MINT: Color32 = Color32::from_rgb(102, 245, 205);
const WHITE: Color32 = Color32::from_rgb(231, 241, 240);

/// The area of the compact session buttons ([`draw_compact`]).
pub(crate) const COMPACT_SESSION: &str = "compact_session";

#[derive(Default)]
pub struct UiState {
    /// Current logical widget targets, usable by accessibility and native UI tests.
    pub targets: std::collections::BTreeMap<String, egui::Rect>,
    pub textures: std::collections::BTreeMap<String, egui::TextureHandle>,
    /// `ui.document` sliders: the value while a drag is held (sent once on release). The
    /// committed value lives in the runtime (`Gameplay::slider_value`).
    pub slider_drafts: std::collections::BTreeMap<String, f64>,
    pub playing: bool,
    pub console: bool,
    /// Shipped-game chrome (`RunMode::Play { player: Some(_) }`): no developer bar or console.
    pub player: bool,
    /// Neither a developer bar nor the note that the game is paused (`--no-chrome`).
    pub no_chrome: bool,
    pub command: String,
    pub output: Vec<String>,
    pub fps: f32,
    pub gpu: String,
    pub port: u16,
    /// A modal page is open (plan M6): HUD buttons outside it cannot be used.
    pub blocked: bool,
    /// Drawing the top modal page's panels now (its buttons stay usable and focusable).
    pub in_modal: bool,
    /// Keyboard / gamepad focus: index of the focused button among the compiled widgets.
    pub focus: Option<usize>,
    /// Focus moves this frame (+1 next, -1 previous) and whether the focused button fires.
    pub nav: i32,
    pub activate: bool,
    /// Buttons of the top modal page drawn this frame, in layout order (reused buffer).
    pub focusables: Vec<usize>,
    /// The document's content fonts are installed in the context drawing this pass (plan M4).
    pub fonts_ready: bool,
    /// Game HUD layout of the last frame (plan M3, `observe` `ui_layout`).
    pub layout: crate::bound_ui::UiLayout,
    /// The `ui.document` HUD is drawn by Axiom UI (`content_hud`, plan M2), not by egui.
    pub content_hud: bool,
    /// The systems' HUDs (`plugin_hud::Hud`) are drawn, so one with a menu of its own replaces
    /// the generic bar.
    pub plugin_hud: bool,
    /// The host's bars (`play_bars`) are drawn by Axiom UI: egui draws only the console.
    pub bars: bool,
    /// Window pixels egui's chrome took at the top of the window in the last frame drawn with
    /// `content_hud` (the Axiom UI HUD is laid out below them). Not egui points: egui's zoom
    /// (Ctrl +) changes those, and the Axiom UI HUD does not follow it.
    pub hud_top: f32,
    /// Panel layer transform applied to the `targets` drawn inside it (layout -> screen).
    pub target_transform: egui::emath::TSTransform,
    /// Reused per-frame buffers of the panel pass (internal; public so `UiState { .., ..Default::default() }` works outside the crate).
    pub panel_order: Vec<usize>,
    pub layout_widgets: Vec<(usize, egui::Rect)>,
    pub layout_panels: Vec<(usize, egui::Rect)>,
}
impl UiState {
    /// Records a widget target in screen space.
    pub fn target(&mut self, key: String, rect: egui::Rect) {
        self.targets
            .insert(key, self.target_transform.mul_rect(rect));
    }
}
pub enum Action {
    Gameplay(axiom_core::gameplay::RuntimeCommand),
    Save,
    Load,
    Start,
    Resume,
    Pause,
    Restart,
    Quit,
    Apply(String),
}

/// The UI fonts every context starts with: egui's defaults plus the Windows CJK fallback
/// (never redistributed: read from the system once per process). Content fonts (plan M4) are
/// added on top of these.
pub fn base_fonts() -> Option<&'static egui::FontDefinitions> {
    static FONTS: std::sync::OnceLock<Option<egui::FontDefinitions>> = std::sync::OnceLock::new();
    FONTS
        .get_or_init(|| {
            let font = std::env::var_os("WINDIR")
                .map(std::path::PathBuf::from)
                .map(|p| p.join("Fonts/msjh.ttc"))
                .and_then(|p| std::fs::read(p).ok())?;
            // Borrowed bytes: epaint copies owned font data into every context's atlas; the
            // process keeps one copy for all of them.
            let font: &'static [u8] = Box::leak(font.into_boxed_slice());
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("cjk".into(), egui::FontData::from_static(font).into());
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("cjk".into());
            Some(fonts)
        })
        .as_ref()
}

pub fn configure(ctx: &egui::Context) {
    if let Some(fonts) = base_fonts() {
        ctx.set_fonts(fonts.clone());
    }
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = Color32::from_rgb(12, 22, 27);
    style.visuals.window_fill = Color32::from_rgba_unmultiplied(12, 22, 27, 248);
    style.visuals.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(55, 79, 83));
    style.visuals.override_text_color = Some(WHITE);
    style.visuals.selection.bg_fill = Color32::from_rgb(32, 95, 82);
    style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(27, 45, 48);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(39, 77, 69);
    style.spacing.item_spacing = Vec2::new(12.0, 12.0);
    ctx.set_style(style);
}

pub fn draw_generic(
    ctx: &egui::Context,
    state: &crate::world::RuntimeState,
    ui: &mut UiState,
) -> Vec<Action> {
    let compact = state
        .gameplay
        .as_ref()
        .and_then(|g| g.compiled.ui.as_ref())
        .is_some_and(|d| d.chrome == axiom_core::gameplay::Chrome::Compact);
    if ui.no_chrome {
        let mut actions = vec![];
        draw_world_overlays(ctx, state, ui, &mut actions);
        return actions;
    }
    if ui.player {
        return draw_player(ctx, state, ui);
    }
    if compact {
        return draw_compact(ctx, state, ui);
    }
    let mut actions = vec![];
    egui::TopBottomPanel::top("world_status").show(ctx, |p| {
        p.horizontal(|p| {
            p.label(RichText::new("AXIOM / WORLD IR v2").color(MINT));
            p.separator();
            p.label(&state.compiled.source.title);
            p.separator();
            p.label(format!(
                "{} entities | {} cameras | tick {}",
                state.compiled.len(),
                state
                    .compiled
                    .entities
                    .iter()
                    .filter(|e| e.camera.as_ref().is_some_and(|c| c.active))
                    .count(),
                state.tick
            ));
            if p.button(if ui.playing { "PAUSE" } else { "RUN" }).clicked() {
                if ui.playing {
                    ui.playing = false;
                } else {
                    actions.push(Action::Start);
                }
            }
            if p.button("RESTART").clicked() {
                actions.push(Action::Restart);
            }
            if p.button("CONSOLE [TAB]").clicked() {
                ui.console = !ui.console;
            }
            if p.button("EXIT").clicked() {
                actions.push(Action::Quit);
            }
        });
    });
    draw_world_overlays(ctx, state, ui, &mut actions);
    actions
}

/// Shipped-game chrome: content UI only. Esc still pauses, so a paused game says how to resume;
/// there is no console, restart or exit button (the window closes the game).
fn draw_player(
    ctx: &egui::Context,
    state: &crate::world::RuntimeState,
    ui: &mut UiState,
) -> Vec<Action> {
    let mut actions = vec![];
    ui.console = false;
    if !ui.playing {
        egui::Area::new(egui::Id::new("player_paused"))
            .anchor(Align2::CENTER_TOP, [0.0, 12.0])
            .order(egui::Order::Foreground)
            .show(ctx, |p| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(10, 14, 20, 215))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(12, 6))
                    .show(p, |p| {
                        if p.button(RichText::new("PAUSED  ·  ESC").size(14.0))
                            .clicked()
                        {
                            actions.push(Action::Start);
                        }
                    });
            });
    }
    draw_world_overlays(ctx, state, ui, &mut actions);
    actions
}

/// Game-style chrome (`ui.document.chrome: "compact"`): a small session pill in the top-right
/// corner instead of the full-width debug bar. Console and pause behave the same.
pub(crate) fn draw_compact(
    ctx: &egui::Context,
    state: &crate::world::RuntimeState,
    ui: &mut UiState,
) -> Vec<Action> {
    let mut actions = vec![];
    egui::Area::new(egui::Id::new(COMPACT_SESSION))
        .anchor(Align2::RIGHT_TOP, [-10.0, 10.0])
        .order(egui::Order::Foreground)
        .show(ctx, |p| {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(10, 14, 20, 215))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(8, 5))
                .show(p, |p| {
                    p.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    p.horizontal(|p| {
                        // Under the scrim of a modal page, which egui does not draw then.
                        let covered = |g| ui.content_hud && crate::bound_ui::modal_open(g);
                        if state.gameplay.as_ref().is_some_and(covered) {
                            p.disable();
                        }
                        let small = |t: &str| RichText::new(t).size(13.0);
                        if !ui.playing {
                            p.label(RichText::new("PAUSED").size(13.0).color(MINT));
                        }
                        if p.button(small(if ui.playing { "PAUSE" } else { "RUN" }))
                            .clicked()
                        {
                            if ui.playing {
                                ui.playing = false;
                            } else {
                                actions.push(Action::Start);
                            }
                        }
                        if p.button(small("RESTART")).clicked() {
                            actions.push(Action::Restart);
                        }
                        if p.button(small("CONSOLE")).clicked() {
                            ui.console = !ui.console;
                        }
                        if p.button(small("EXIT")).clicked() {
                            actions.push(Action::Quit);
                        }
                    });
                });
        });
    draw_world_overlays(ctx, state, ui, &mut actions);
    actions
}

/// The host's parts under a HUD with its own menu: the console, and no bar or pause button.
pub(crate) fn draw_overlays(
    ctx: &egui::Context,
    state: &crate::world::RuntimeState,
    ui: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if ui.player {
        ui.console = false;
    }
    draw_world_overlays(ctx, state, ui, actions);
}

fn draw_world_overlays(
    ctx: &egui::Context,
    state: &crate::world::RuntimeState,
    ui: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if state.compiled.is_empty() {
        egui::Area::new("empty_world".into())
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |p| {
                p.label(RichText::new("EMPTY WORLD").size(38.0).color(MINT));
                p.label("No player, weapon, health or physics required.");
                p.label("Use the console to add typed entities and components.");
            });
    }
    draw_console(ctx, ui, actions);
}

/// The developer console, below the bars at the top.
pub(crate) fn draw_console(ctx: &egui::Context, ui: &mut UiState, actions: &mut Vec<Action>) {
    if ui.player {
        ui.console = false;
    }
    if ui.console {
        let mut room = ctx.available_rect();
        if ui.bars {
            // Drawn over egui's windows: this one stays clear of them.
            room.min.y = ctx.screen_rect().min.y + ui.hud_top / ctx.pixels_per_point();
        }
        egui::Window::new("WORLD CONSOLE / v2")
            .default_width(500.0)
            .constrain_to(room)
            .show(ctx, |p| {
                p.label("schema / query / preview / apply / verify / observe / undo");
                p.add(
                    egui::TextEdit::multiline(&mut ui.command)
                        .font(egui::TextStyle::Monospace)
                        .desired_rows(9)
                        .desired_width(f32::INFINITY),
                );
                if p.button("EXECUTE").clicked() {
                    actions.push(Action::Apply(ui.command.clone()));
                }
                egui::ScrollArea::vertical().max_height(180.0).show(p, |p| {
                    for line in &ui.output {
                        p.monospace(line);
                    }
                });
            });
    }
}

/// Static `verify` check (G-11): scans UI catalog strings, entity nameplates and initial text
/// variables against the effective font fallback chain (bundled `ui.document.theme.fonts` plus
/// built-in / host proportional fonts) and reports any characters that would render as tofu `□`.
pub fn verify_font_glyphs(w: &axiom_core::World) -> Vec<serde_json::Value> {
    use std::collections::{BTreeMap, BTreeSet};

    // Collect proportional base font byte slices + face indices.
    let default_defs;
    let defs = match base_fonts() {
        Some(f) => f,
        None => {
            default_defs = egui::FontDefinitions::default();
            &default_defs
        }
    };
    let mut base_slices: Vec<(&[u8], u32)> = vec![];
    if let Some(names) = defs.families.get(&egui::FontFamily::Proportional) {
        for name in names {
            if let Some(data) = defs.font_data.get(name) {
                base_slices.push((data.font.as_ref(), data.index));
            }
        }
    }
    let mut font_warnings: Vec<serde_json::Value> = Vec::new();
    let mut content_fonts: Vec<(String, Vec<u8>)> = vec![];
    if let Some(doc_val) = w.resources.get("ui.document") {
        if let Some(fonts) = doc_val
            .pointer("/theme/fonts")
            .and_then(serde_json::Value::as_object)
        {
            for (font_id, font) in fonts {
                if let Some(path) = font.get("path").and_then(serde_json::Value::as_str) {
                    match std::fs::read(path) {
                        Ok(bytes) => content_fonts.push((font_id.clone(), bytes)),
                        Err(err) => font_warnings.push(serde_json::json!({
                            "code": "font_load_failed",
                            "severity": "warning",
                            "path": format!("/resources/ui.document/theme/fonts/{font_id}/path"),
                            "message": format!("could not read UI font '{path}': {err}"),
                        })),
                    }
                }
            }
        }
    }
    let mut faces: Vec<ttf_parser::Face<'_>> = Vec::new();
    for (font_id, bytes) in &content_fonts {
        match ttf_parser::Face::parse(bytes, 0) {
            Ok(face) => faces.push(face),
            Err(err) => font_warnings.push(serde_json::json!({
                "code": "font_load_failed",
                "severity": "warning",
                "path": format!("/resources/ui.document/theme/fonts/{font_id}/path"),
                "message": format!("UI font '{font_id}' is not a valid TTF/OTF face: {err}"),
            })),
        }
    }
    for (bytes, index) in &base_slices {
        if let Ok(face) = ttf_parser::Face::parse(bytes, *index) {
            faces.push(face);
        }
    }
    if faces.is_empty() {
        font_warnings.push(serde_json::json!({
            "code": "font_load_failed",
            "severity": "warning",
            "path": "/resources/ui.document/theme/fonts",
            "message": "no parseable UI font faces available to verify glyph coverage",
        }));
        return font_warnings;
    }

    let mut missing_by_path: BTreeMap<String, BTreeSet<char>> = BTreeMap::new();
    let mut check_text = |path: String, text: &str| {
        for ch in text.chars() {
            if ch.is_control()
                || ch.is_whitespace()
                || matches!(ch, '\u{200B}'..='\u{200D}' | '\u{FE0E}' | '\u{FE0F}')
            {
                continue;
            }
            if !faces.iter().any(|f| f.glyph_index(ch).is_some()) {
                missing_by_path.entry(path.clone()).or_default().insert(ch);
            }
        }
    };

    fn walk_ui_text(val: &serde_json::Value, path: &str, check: &mut impl FnMut(String, &str)) {
        match val {
            serde_json::Value::Object(map) => {
                for (k, v) in map {
                    if matches!(
                        k.as_str(),
                        "text" | "label" | "title" | "speaker" | "placeholder"
                    ) {
                        if let Some(s) = v.as_str() {
                            if !s.starts_with('$') {
                                check(format!("{path}/{k}"), s);
                            }
                        }
                    } else if k != "theme" && k != "images" && k != "catalogs" {
                        walk_ui_text(v, &format!("{path}/{k}"), check);
                    }
                }
            }
            serde_json::Value::Array(arr) => {
                for (i, v) in arr.iter().enumerate() {
                    walk_ui_text(v, &format!("{path}/{i}"), check);
                }
            }
            _ => {}
        }
    }

    if let Some(doc_val) = w.resources.get("ui.document") {
        if let Some(catalogs) = doc_val
            .get("catalogs")
            .and_then(serde_json::Value::as_object)
        {
            for (locale, entries) in catalogs {
                if let Some(map) = entries.as_object() {
                    for (key, val) in map {
                        if let Some(text) = val.as_str() {
                            check_text(
                                format!("/resources/ui.document/catalogs/{locale}/{key}"),
                                text,
                            );
                        }
                    }
                }
            }
        }
        walk_ui_text(doc_val, "/resources/ui.document", &mut check_text);
    }
    if let Some(narr) = w.resources.get("narrative.graph") {
        walk_ui_text(narr, "/resources/narrative.graph", &mut check_text);
    }
    if let Some(prog) = w.resources.get("behavior.program") {
        if let Some(vars) = prog.get("variables").and_then(serde_json::Value::as_object) {
            for (name, val) in vars {
                if let Some(text) = val.as_str() {
                    check_text(
                        format!("/resources/behavior.program/variables/{name}"),
                        text,
                    );
                }
            }
        }
    }
    for e in &w.entities {
        if let Some(np) = e.components.get("ui.nameplate") {
            if let Some(text) = np.get("text").and_then(serde_json::Value::as_str) {
                check_text(
                    format!("/entities/{}/components/ui.nameplate/text", e.id),
                    text,
                );
            }
        }
    }

    const MAX_WARNINGS: usize = 32;
    let total = missing_by_path.len();
    let mut out = font_warnings;
    out.extend(missing_by_path
        .into_iter()
        .take(MAX_WARNINGS)
        .map(|(path, chars)| {
            let list: Vec<String> = chars
                .iter()
                .take(8)
                .map(|c| format!("'{c}' (U+{:04X})", *c as u32))
                .collect();
            let extra = if chars.len() > 8 {
                format!(" (+{} more)", chars.len() - 8)
            } else {
                String::new()
            };
            serde_json::json!({
                "code": "missing_glyph",
                "severity": "warning",
                "path": path,
                "message": format!(
                    "UI font lacks glyph(s): {}{extra} — will render as tofu box '□'; replace with ASCII/CJK text or bundle a font in ui.document.theme.fonts",
                    list.join(", ")
                ),
            })
        }));
    if total > MAX_WARNINGS {
        out.push(serde_json::json!({
            "code": "missing_glyph",
            "severity": "warning",
            "path": "/resources/ui.document",
            "message": format!("{} additional UI strings contain missing font glyphs (truncated at {MAX_WARNINGS})", total - MAX_WARNINGS),
        }));
    }
    out
}

#[cfg(test)]
mod glyph_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn verify_font_glyphs_flags_tofu_emoji_and_accepts_ascii() {
        let mut w = axiom_core::World::empty("glyphs");
        w.resources.insert(
            "ui.document".into(),
            json!({
                "catalogs": {
                    "en": {
                        "ok": "Health 100 / OK",
                        "bad": "Alchemy \u{1F9EA} Dice \u{1F3B2}"
                    }
                }
            }),
        );
        let warns = verify_font_glyphs(&w);
        assert_eq!(warns.len(), 1, "{warns:?}");
        assert_eq!(warns[0]["code"], "missing_glyph");
        assert!(warns[0]["message"].as_str().unwrap().contains("U+1F9EA"));
        assert!(warns[0]["path"]
            .as_str()
            .unwrap()
            .contains("/catalogs/en/bad"));

        // Missing content font file produces a font_load_failed warning instead of silent skip.
        let mut w2 = axiom_core::World::empty("missing_font");
        w2.resources.insert(
            "ui.document".into(),
            json!({
                "theme": {
                    "fonts": {
                        "custom": { "path": "nonexistent_dir/missing_font.ttf" }
                    }
                }
            }),
        );
        let warns2 = verify_font_glyphs(&w2);
        assert!(
            warns2.iter().any(|v| v["code"] == "font_load_failed"),
            "{warns2:?}"
        );
    }
}
