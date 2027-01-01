//! The files a `ui.document` names (images, fonts), read and checked off the main thread, and what
//! the host asks about the document while the HUD (`content_hud`) shows it.
use crate::gameplay::Gameplay;
use anyhow::{ensure, Context, Result};

pub struct PreparedFont {
    /// The file it was read from (the editor preview reuses it for the same path).
    pub path: String,
    pub bytes: std::sync::Arc<Vec<u8>>,
    /// Tells the file's bytes from any other font's.
    pub name: String,
}

#[derive(Clone)]
pub struct PreparedImage {
    pub key: String,
    /// Width and height in pixels.
    pub size: [u32; 2],
    /// Straight alpha, one row after another.
    pub rgba: Vec<u8>,
}
pub fn prepare_assets(g: Option<&mut Gameplay>) -> Result<()> {
    let Some(g) = g else { return Ok(()) };
    let Some(ui) = &g.compiled.ui else {
        return Ok(());
    };
    for (id, path) in &ui.images {
        // One bounded read: a file that grows after a size check cannot exceed the budget.
        let (raw, (w, h, rgba)) = axiom_core::read_bounded(
            std::path::Path::new(path),
            IMAGE_BYTES as usize,
            "UI image asset",
        )
        .and_then(|raw| decode_png(&raw).map(|decoded| (raw, decoded)))
        .with_context(|| format!("ui.document image {id}"))?;
        let fingerprint = raw.iter().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ *b as u64).wrapping_mul(0x100000001b3)
        });
        g.images.insert(
            id.clone(),
            std::sync::Arc::new(PreparedImage {
                key: format!("{path}/{fingerprint:x}"),
                size: [w, h],
                rgba,
            }),
        );
    }
    // Content fonts: one bounded read and a parse check here (world activation runs off the
    // main thread), so the main thread only hands checked bytes to the HUD.
    for (id, font) in ui.theme.iter().flat_map(|t| &t.fonts) {
        let raw = axiom_core::read_bounded(
            std::path::Path::new(&font.path),
            axiom_core::ui_theme::FONT_BYTES as usize,
            "UI font asset",
        )
        .with_context(|| format!("ui.document font {id}"))?;
        ttf_parser::Face::parse(&raw, 0).map_err(|e| {
            anyhow::anyhow!("ui.document font {id}: not a TrueType / OpenType font ({e})")
        })?;
        let fingerprint = raw.iter().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ *b as u64).wrapping_mul(0x100000001b3)
        });
        g.fonts.insert(
            id.clone(),
            std::sync::Arc::new(PreparedFont {
                path: font.path.clone(),
                bytes: std::sync::Arc::new(raw),
                name: format!("ui:{id}:{fingerprint:x}"),
            }),
        );
    }
    Ok(())
}

/// Byte budget of one image asset file (UI images, mesh decals).
pub(crate) const IMAGE_BYTES: u64 = 4_194_304;
/// Decodes a PNG image asset to RGBA8 (at most 2048 x 2048 for UI/decals).
pub(crate) fn decode_png(raw: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    decode_png_bounded(raw, 2048, 2048)
}

/// Decodes a PNG image asset to RGBA8 bounded by `max_w x max_h`.
pub(crate) fn decode_png_bounded(
    raw: &[u8],
    max_w: u32,
    max_h: u32,
) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(raw));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info()?;
    let (w, h) = (reader.info().width, reader.info().height);
    ensure!(
        w > 0 && h > 0 && w <= max_w && h <= max_h,
        "PNG image dimensions {w}x{h} exceed budget {max_w}x{max_h}"
    );
    let mut bytes = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut bytes)?;
    let bytes = &bytes[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => bytes
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        png::ColorType::Grayscale => bytes.iter().flat_map(|c| [*c, *c, *c, 255]).collect(),
        png::ColorType::GrayscaleAlpha => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        _ => anyhow::bail!("unsupported PNG color format"),
    };
    Ok((w, h, rgba))
}
/// An engine UI string (plan U1): the catalog's `key` (`axiom.save` …) in the current locale
/// when the document has it, else the built-in bilingual text.
pub(crate) fn chrome(g: &Gameplay, key: &str, default: &str) -> String {
    let text = g.text(key);
    if text == key {
        default.to_owned()
    } else {
        text
    }
}

/// A modal page of the document is open.
pub(crate) fn modal_open(g: &Gameplay) -> bool {
    let doc = g.compiled.ui.as_ref();
    doc.is_some_and(|doc| top_modal(doc, g).is_some())
}

/// The top open modal page, if any.
fn top_modal<'a>(doc: &'a axiom_core::gameplay::UiDocument, g: &Gameplay) -> Option<&'a str> {
    g.pages.iter().rev().find_map(|open| {
        doc.pages
            .get_key_value(open)
            .filter(|(_, p)| p.modal)
            .map(|(k, _)| k.as_str())
    })
}
