//! The state the host and its interface share, and what the interface asks the host to do.

#[derive(Default)]
pub struct UiState {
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
    /// Pixels the host's bars take at the top of the window: the content HUD is laid out below.
    pub hud_top: f32,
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

/// Static `verify` check (G-11): scans UI catalog strings, entity nameplates and initial text
/// variables against the fonts the HUD draws with (the document's own, then the system's) and
/// reports the characters none of them has: they are drawn as tofu `□`.
pub fn verify_font_glyphs(w: &axiom_core::World) -> Vec<serde_json::Value> {
    use std::collections::{BTreeMap, BTreeSet};

    let fonts = axiom_ui::FontSystem::with_system_defaults();
    let mut families = vec!["sans-serif".to_owned()];
    let mut font_warnings: Vec<serde_json::Value> = Vec::new();
    let authored = w.resources.get("ui.document");
    let authored = authored.and_then(|doc| doc.pointer("/theme/fonts")?.as_object());
    for (id, font) in authored.into_iter().flatten() {
        let Some(path) = font.get("path").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let loaded = match std::fs::read(path) {
            Ok(bytes) => fonts
                .load_font_bytes_shared(id, bytes)
                .map_err(|e| format!("UI font '{id}' is not a valid TTF/OTF face: {e}")),
            Err(e) => Err(format!("could not read UI font '{path}': {e}")),
        };
        match loaded {
            Ok(_) => families.push(id.clone()),
            Err(message) => font_warnings.push(serde_json::json!({
                "code": "font_load_failed",
                "severity": "warning",
                "path": format!("/resources/ui.document/theme/fonts/{id}/path"),
                "message": message,
            })),
        }
    }
    let mut known: BTreeMap<char, bool> = BTreeMap::new();

    let mut missing_by_path: BTreeMap<String, BTreeSet<char>> = BTreeMap::new();
    let mut check_text = |path: String, text: &str| {
        for ch in text.chars() {
            if ch.is_control()
                || ch.is_whitespace()
                || matches!(ch, '\u{200B}'..='\u{200D}' | '\u{FE0E}' | '\u{FE0F}')
            {
                continue;
            }
            let has = |ch| families.iter().any(|family| fonts.has_glyph(family, ch));
            if !*known.entry(ch).or_insert_with(|| has(ch)) {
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
    fn verify_reports_what_the_huds_fonts_lack() {
        let mut w = axiom_core::World::empty("glyphs");
        w.resources.insert(
            "ui.document".into(),
            json!({
                "catalogs": {
                    "en": {
                        "ok": "Health 100 / OK",
                        "bad": "Cuneiform \u{12000}"
                    }
                }
            }),
        );
        let warns = verify_font_glyphs(&w);
        assert_eq!(warns.len(), 1, "{warns:?}");
        assert_eq!(warns[0]["code"], "missing_glyph");
        assert!(warns[0]["message"].as_str().unwrap().contains("U+12000"));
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
