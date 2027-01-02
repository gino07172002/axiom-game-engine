pub mod bundle;
pub mod gltf;
pub mod pmx;
use crate::*;
use std::path::{Path, PathBuf};
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ImportOptions {
    pub coordinates: Option<coordinates::Coordinates>,
    pub strict: bool,
}
/// Importable skeletal formats: (file extension, description). [`load`] dispatches on these
/// extensions and `discover animation` lists them.
pub const FORMATS: [(&str, &str); 4] = [
    ("pmx", "PMX 2.0/2.1"),
    ("gltf", "glTF 2.0"),
    ("glb", "GLB (binary glTF 2.0)"),
    ("axrig", "Unity export bridge bundle (.axrig v1)"),
];
/// Largest asset file an importer reads.
const MAX_ASSET_FILE: u64 = 134_217_728;
/// The bytes of an asset file, for [`load_bytes`] and [`signature`].
pub fn read_asset(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    ensure!(len <= MAX_ASSET_FILE, "asset file exceeds 128 MiB");
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(MAX_ASSET_FILE + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_ASSET_FILE,
        "asset file exceeds 128 MiB"
    );
    Ok(bytes)
}
pub fn load(path: &Path, options: &ImportOptions) -> Result<Asset> {
    load_bytes(path, &read_asset(path)?, options)
}
/// [`load`] of a file whose `bytes` were read already; files it refers to are read here.
pub fn load_bytes(path: &Path, bytes: &[u8], options: &ImportOptions) -> Result<Asset> {
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut asset = match extension.as_str() {
        "pmx" => pmx::load(path, bytes, options)?,
        "gltf" | "glb" => gltf::load(path, bytes, options)?,
        "axrig" => bundle::load(path, bytes, options)?,
        _ => anyhow::bail!(
            "supported skeletal formats: {}; bake .blend/FBX/Unity curves through the export bridge",
            FORMATS.map(|(e, _)| format!(".{e}")).join(", ")
        ),
    };
    // A successful import also fills the clip index, so validating a revision that uses an
    // asset this process already imported parses nothing. Keyed by the content clip IDs are
    // read from, as `clip_ids` reads it.
    let clip_key =
        clip_source(&extension, bytes).map(|source| (source.len(), content_hash(source)));
    asset.key = format!("{:016x}", asset_hash(&asset, bytes, options)?);
    asset.validate()?;
    if options.strict {
        ensure!(
            asset.diagnostics.is_empty(),
            "strict asset import: {}",
            asset.diagnostics.join("; ")
        );
    }
    if let Some((len, hash)) = clip_key {
        remember_clip_ids(
            path,
            (len, hash),
            Arc::new(asset.clips.iter().map(|c| c.id.clone()).collect()),
        );
    }
    Ok(asset)
}
/// Names the content of an imported asset: its file, and what came from others.
fn asset_hash(asset: &Asset, bytes: &[u8], options: &ImportOptions) -> Result<u64> {
    use std::hash::Hasher;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    hash.write(bytes);
    hash.write(&serde_json::to_vec(options)?);
    for v in &asset.vertices {
        let floats = [
            &v.position.to_array()[..],
            &v.normal.to_array(),
            &v.uv.to_array(),
        ];
        for f in floats.into_iter().flatten().chain(&v.weights) {
            hash.write_u32(f.to_bits());
        }
        for j in v.joints {
            hash.write_usize(j);
        }
    }
    for index in &asset.indices {
        hash.write_u32(*index);
    }
    for t in &asset.textures {
        hash.write_u32(t.width);
        hash.write_u32(t.height);
        hash.write_u64(t.pixels.content());
    }
    Ok(hash.finish())
}
use std::sync::{Arc, Mutex, PoisonError, Weak};
/// (length, hash) of the bytes clip IDs are read from: the GLB JSON chunk, else the file.
type ClipKey = (usize, u64);
type ClipEntry = (ClipKey, Arc<Vec<String>>);
/// Clip IDs per asset path with the content version they were read from. A content key, not
/// the file's length and modification time: a replaced file that kept both must not reuse the
/// old IDs.
static CLIP_INDEX: Mutex<BTreeMap<PathBuf, ClipEntry>> = Mutex::new(BTreeMap::new());
fn remember_clip_ids(path: &Path, key: ClipKey, ids: Arc<Vec<String>>) {
    if let Ok(mut cache) = CLIP_INDEX.lock() {
        if cache.len() >= 64 && !cache.contains_key(path) {
            cache.clear();
        }
        cache.insert(path.to_path_buf(), (key, ids));
    }
}
/// Hash of `bytes` (std's SipHash, optimized even in debug builds; stable within a process).
fn content_hash(bytes: &[u8]) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write(bytes);
    h.finish()
}
/// The part of an asset file clip IDs come from: the JSON chunk of a GLB, the whole file of a
/// `.gltf` / `.axrig`; `None` for formats without clips in the file (PMX) or a malformed GLB.
fn clip_source<'a>(extension: &str, bytes: &'a [u8]) -> Option<&'a [u8]> {
    match extension {
        "gltf" | "axrig" => Some(bytes),
        "glb" => {
            let len = u32::from_le_bytes(bytes.get(12..16)?.try_into().ok()?) as usize;
            (bytes.get(16..20)? == b"JSON").then_some(())?;
            bytes.get(20..20usize.checked_add(len)?)
        }
        _ => None,
    }
}
/// Whether importing this file may read others. Only a `false` is certain.
fn reads_others(path: &Path, bytes: &[u8]) -> bool {
    let glb = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("glb"));
    let Some(json) = clip_source("glb", bytes).filter(|_| glb) else {
        return true;
    };
    // The name of the field, also when its letters are escaped.
    let holds = |text: &[u8]| json.windows(text.len()).any(|part| part == text);
    holds(b"\"uri\"") || holds(b"\\u00")
}
/// How many files beside an asset are looked at.
const MAX_COMPANIONS: usize = 512;
/// A key of all that an import depends on: the path, the options, the `bytes` of the file and,
/// when it may read others, the size and modification time of every file under its folder.
/// `None` when these are too many or cannot be listed.
pub fn signature(path: &Path, bytes: &[u8], options: &ImportOptions) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    serde_json::to_string(options).ok()?.hash(&mut hasher);
    bytes.hash(&mut hasher);
    if !reads_others(path, bytes) {
        return Some(hasher.finish());
    }
    let root = path.parent().unwrap_or(Path::new("."));
    let mut pending = vec![root.to_path_buf()];
    let mut files = vec![];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).ok()? {
            let entry = entry.ok()?;
            let meta = entry.metadata().ok()?;
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                files.push((entry.path(), meta.len(), meta.modified().ok()));
            }
            if files.len() + pending.len() > MAX_COMPANIONS {
                return None;
            }
        }
    }
    files.sort();
    files.hash(&mut hasher);
    Some(hasher.finish())
}
/// The clip IDs importing `path` yields (glTF animations, `.axrig` clips; PMX has none),
/// without importing it: only the glTF JSON / the bundle's clip IDs are parsed. Cached per
/// process by path and a hash of that JSON (an import of the same file fills the cache too),
/// so a hit still reads the JSON (of a GLB only its JSON chunk) but does not parse it.
/// `Ok(None)` for an unknown extension.
pub fn clip_ids(path: &Path) -> Result<Option<Arc<Vec<String>>>> {
    let meta = std::fs::metadata(path)?;
    ensure!(meta.len() <= 134_217_728, "asset file exceeds 128 MiB");
    #[derive(Deserialize)]
    struct Named {
        #[serde(default)]
        name: Option<String>,
    }
    #[derive(Deserialize)]
    struct Animations {
        #[serde(default)]
        animations: Vec<Named>,
    }
    #[derive(Deserialize)]
    struct Id {
        id: String,
    }
    #[derive(Deserialize)]
    struct Clips {
        #[serde(default)]
        clips: Vec<Id>,
    }
    let gltf_ids = |json: &[u8]| -> Result<Vec<String>> {
        let doc: Animations = serde_json::from_slice(json)?;
        Ok(doc
            .animations
            .into_iter()
            .enumerate()
            .map(|(i, a)| a.name.unwrap_or_else(|| format!("animation/{i}")))
            .collect())
    };
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    // The JSON clip IDs are read from (the whole file except for a GLB).
    let source = match extension.as_str() {
        "pmx" => return Ok(Some(Arc::new(vec![]))),
        "gltf" | "axrig" => std::fs::read(path)?,
        "glb" => read_glb_json(path, meta.len())?,
        _ => return Ok(None),
    };
    let key = (source.len(), content_hash(&source));
    if let Some((cached, ids)) = CLIP_INDEX.lock().ok().and_then(|c| c.get(path).cloned()) {
        if cached == key {
            return Ok(Some(ids));
        }
    }
    let ids = if extension == "axrig" {
        let bundle: Clips = serde_json::from_slice(&source)?;
        bundle.clips.into_iter().map(|c| c.id).collect()
    } else {
        gltf_ids(&source)?
    };
    let ids = Arc::new(ids);
    remember_clip_ids(path, key, ids.clone());
    Ok(Some(ids))
}

fn read_glb_json(path: &Path, file_len: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut header = [0u8; 20];
    file.read_exact(&mut header)?;
    ensure!(
        &header[0..4] == b"glTF" && &header[16..20] == b"JSON",
        "invalid GLB header"
    );
    let len = u32::from_le_bytes(header[12..16].try_into()?) as u64;
    ensure!(20 + len <= file_len, "truncated GLB JSON chunk");
    let mut json = vec![];
    file.take(len).read_to_end(&mut json)?;
    ensure!(json.len() as u64 == len, "truncated GLB JSON chunk");
    Ok(json)
}
pub fn confined(root: &Path, uri: &str) -> Result<PathBuf> {
    ensure!(
        !uri.contains(':') && !uri.starts_with('/') && !uri.starts_with('\\'),
        "asset reference must be relative"
    );
    let root = root.canonicalize()?;
    let p = root
        .join(uri.replace('\\', "/"))
        .canonicalize()
        .with_context(|| format!("missing asset dependency {uri}"))?;
    ensure!(p.starts_with(root), "asset dependency escapes root: {uri}");
    Ok(p)
}
/// Largest encoded image an importer accepts.
pub const MAX_ENCODED_TEXTURE: usize = 33_554_432;
/// Decoded RGBA bytes all textures of one asset may hold together.
pub const MAX_DECODED_TEXTURES: usize = 268_435_456;
/// Reads an image file, never more than [`MAX_ENCODED_TEXTURE`] + 1 bytes (a larger file is
/// refused without reading it whole).
pub fn read_texture_file(path: &Path) -> Result<Vec<u8>> {
    read_texture(std::fs::File::open(path)?)
}
/// Reads an encoded image from `input`, consuming at most [`MAX_ENCODED_TEXTURE`] + 1 bytes.
pub fn read_texture(input: impl std::io::Read) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = vec![];
    input
        .take(MAX_ENCODED_TEXTURE as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_ENCODED_TEXTURE,
        "encoded image exceeds 32 MiB"
    );
    Ok(bytes)
}
/// Decodes an encoded image and appends it, keeping the asset's total within
/// [`MAX_DECODED_TEXTURES`]. The RGBA size is checked from the image header before decoding,
/// so an image that would exceed the remaining budget is never decoded.
pub fn push_texture(
    textures: &mut Vec<Texture>,
    decoded: &mut usize,
    bytes: &[u8],
) -> Result<usize> {
    let t = decode(bytes, |width, height| {
        let total = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .and_then(|n| n.checked_add(*decoded));
        ensure!(
            total.is_some_and(|t| t <= MAX_DECODED_TEXTURES),
            "decoded textures exceed 256 MiB"
        );
        Ok(())
    })?;
    // The decoder may disagree with the header; the budget holds for what was decoded.
    let total = decoded.saturating_add(t.pixels.bytes());
    ensure!(
        total <= MAX_DECODED_TEXTURES,
        "decoded textures exceed 256 MiB"
    );
    *decoded = total;
    textures.push(t);
    Ok(textures.len() - 1)
}
fn limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(67_108_864);
    limits
}
/// Length and two hashes of an encoded picture.
type PictureKey = (usize, u64, u64);
/// What it was decoded to, while some asset has it.
#[derive(Default)]
struct Decoded {
    width: u32,
    height: u32,
    pixels: Weak<Pixels>,
}
static DECODED: Mutex<BTreeMap<PictureKey, Arc<Mutex<Decoded>>>> = Mutex::new(BTreeMap::new());
#[cfg(test)]
thread_local! {
    /// Pictures this thread decoded.
    static DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
fn picture_key(bytes: &[u8]) -> PictureKey {
    use std::hash::Hasher;
    let mut second = std::collections::hash_map::DefaultHasher::new();
    second.write_u8(1);
    second.write(bytes);
    (bytes.len(), content_hash(bytes), second.finish())
}
/// Decodes `bytes`, or takes the pixels of the same picture in another asset. A thread that
/// wants a picture another one is decoding waits for it. `check` is for [`decode_new`].
fn decode(bytes: &[u8], check: impl FnOnce(u32, u32) -> Result<()>) -> Result<Texture> {
    ensure!(
        bytes.len() <= MAX_ENCODED_TEXTURE,
        "encoded image exceeds 32 MiB"
    );
    let key = picture_key(bytes);
    let known = {
        let mut all = DECODED.lock().unwrap_or_else(PoisonError::into_inner);
        if !all.contains_key(&key) {
            // Those nobody waits for and no asset has.
            all.retain(|_, known| {
                Arc::get_mut(known).is_none_or(|known| {
                    let known = known.get_mut().unwrap_or_else(PoisonError::into_inner);
                    known.pixels.strong_count() > 0
                })
            });
        }
        all.entry(key).or_default().clone()
    };
    let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(pixels) = known.pixels.upgrade() {
        return Ok(Texture {
            width: known.width,
            height: known.height,
            pixels,
        });
    }
    #[cfg(test)]
    DECODES.with(|n| n.set(n.get() + 1));
    let (width, height, rgba) = decode_new(bytes, check)?;
    let texture = Texture::new(width, height, rgba);
    texture.pixels.came_from(bytes);
    *known = Decoded {
        width: texture.width,
        height: texture.height,
        pixels: Arc::downgrade(&texture.pixels),
    };
    Ok(texture)
}
/// Decodes `bytes` with one decoder (a JPEG decoder copies the whole input when it is
/// created), calling `check` with the header's dimensions before any pixel is decoded.
fn decode_new(
    bytes: &[u8],
    check: impl FnOnce(u32, u32) -> Result<()>,
) -> Result<(u32, u32, Vec<u8>)> {
    use image::ImageDecoder;
    let format = image::guess_format(bytes).unwrap_or(image::ImageFormat::Tga);
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    reader.limits(limits());
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    check(width, height)?;
    // As `ImageReader::decode` does: the output buffer counts against the allocation limit.
    let mut limits = limits();
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let image = image::DynamicImage::from_decoder(decoder)?.to_rgba8();
    let (width, height) = image.dimensions();
    Ok((width, height, image.into_raw()))
}
/// The pixels of a picture that was decoded before.
pub(crate) fn decode_again(bytes: &[u8]) -> Result<Vec<u8>> {
    #[cfg(test)]
    DECODES.with(|n| n.set(n.get() + 1));
    Ok(decode_new(bytes, |_, _| Ok(()))?.2)
}
pub fn texture(bytes: &[u8]) -> Result<Texture> {
    decode(bytes, |_, _| Ok(()))
}
#[cfg(test)]
mod loading_tests {
    use super::*;

    fn png(shade: u8) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(vec![]);
        image::RgbaImage::from_pixel(8, 4, image::Rgba([shade, 7, 91, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }
    fn decodes(work: impl FnOnce()) -> usize {
        let before = DECODES.with(std::cell::Cell::get);
        work();
        DECODES.with(std::cell::Cell::get) - before
    }

    #[test]
    fn a_picture_is_decoded_once_while_it_is_held() {
        let (a, b) = (png(11), png(12));
        let first = texture(&a).unwrap();
        let mut again = None;
        assert_eq!(decodes(|| again = Some(texture(&a).unwrap())), 0);
        let again = again.unwrap();
        assert!(Arc::ptr_eq(&first.pixels, &again.pixels));
        assert_eq!((again.width, again.height), (8, 4));
        let other = texture(&b).unwrap();
        assert_ne!(other.pixels.read(), first.pixels.read());
        assert_ne!(other.pixels.content(), first.pixels.content());
        // The budget of the asset holds for a picture that is known, too.
        let mut nearly = MAX_DECODED_TEXTURES - 8 * 4 * 4 + 1;
        assert!(push_texture(&mut vec![], &mut nearly, &a).is_err());
        nearly -= 1;
        assert!(push_texture(&mut vec![], &mut nearly, &a).is_ok());
        drop((first, again));
        assert_eq!(decodes(|| drop(texture(&a).unwrap())), 1);
        // One that cannot be decoded is an error every time.
        for _ in 0..2 {
            assert!(texture(&a[..a.len() / 2]).is_err());
        }
    }

    #[test]
    fn released_pixels_are_decoded_again_from_the_file() {
        let encode = |side: u32, level| {
            let texel = |x: u32, y: u32| image::Rgba([(x * 2) as u8, (y * 2) as u8, 17, 255]);
            let mut bytes = vec![];
            let encoder = image::codecs::png::PngEncoder::new_with_quality(
                &mut bytes,
                level,
                image::codecs::png::FilterType::Sub,
            );
            let picture = image::RgbaImage::from_fn(side, side, texel);
            picture.write_with_encoder(encoder).unwrap();
            bytes
        };
        use image::codecs::png::CompressionType::{Best, Fast, Uncompressed};
        let file = encode(64, Best);
        let first = texture(&file).unwrap();
        let before = first.pixels.read();
        assert!(first.pixels.kept());
        assert!(first.pixels.release() && !first.pixels.kept());
        // While somebody has them, and then once for all that have them at a time.
        assert_eq!(decodes(|| drop(first.pixels.read())), 0);
        let copy = (*before).clone();
        drop(before);
        let again = decodes(|| {
            let (a, b) = (first.pixels.read(), first.pixels.read());
            assert!(Arc::ptr_eq(&a, &b) && *a == copy);
        });
        assert_eq!(again, 1);
        assert_eq!(decodes(|| drop(first.pixels.read())), 1, "not kept");
        // The same file in another asset is the same texture, and decodes nothing.
        let mut same = None;
        assert_eq!(decodes(|| same = Some(texture(&file).unwrap())), 0);
        assert!(Arc::ptr_eq(&same.unwrap().pixels, &first.pixels));
        // So are the same pixels from another file.
        let other = encode(64, Fast);
        assert_ne!(other, file);
        assert!(Arc::ptr_eq(&texture(&other).unwrap().pixels, &first.pixels));
        drop(first);
        // Nothing to win: few pixels, or a file that is as large. And no file at all.
        let small = texture(&encode(63, Best)).unwrap();
        let large = texture(&encode(64, Uncompressed)).unwrap();
        let made = Texture::new(64, 64, vec![9; 64 * 64 * 4]);
        for texture in [small, large, made] {
            assert!(!texture.pixels.release() && texture.pixels.kept());
            assert_eq!(texture.pixels.read().len(), texture.pixels.bytes());
        }
    }

    #[test]
    fn threads_that_want_the_same_picture_decode_it_once() {
        let picture = png(13);
        let start = std::sync::Barrier::new(4);
        let decoded: Vec<_> = std::thread::scope(|scope| {
            let threads = [(); 4].map(|_| {
                scope.spawn(|| {
                    start.wait();
                    let mut held = None;
                    let n = decodes(|| held = Some(texture(&picture).unwrap()));
                    start.wait();
                    drop(held);
                    n
                })
            });
            threads.map(|t| t.join().unwrap()).to_vec()
        });
        assert_eq!(decoded.iter().sum::<usize>(), 1, "{decoded:?}");
    }

    /// The same file with another picture beside it is another asset.
    #[test]
    fn the_key_names_the_pictures_an_asset_refers_to() {
        let folder = std::env::temp_dir().join(format!("axiom-asset-key-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut corners = vec![];
        let floats = [
            [0f32, 0., 0., 1., 0., 0., 0., 1., 0.].as_slice(),
            &[0., 0., 1., 0., 0., 1., 0., 0., 1.],
            &[0., 0., 1., 0., 0., 1.],
        ];
        for f in floats.concat() {
            corners.extend(f.to_le_bytes());
        }
        corners.extend([0u8, 0, 1, 0, 2, 0]);
        std::fs::write(folder.join("a.bin"), &corners).unwrap();
        let file = serde_json::json!({
            "asset": {"version": "2.0"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "panel", "mesh": 0}],
            "images": [{"uri": "a.png"}],
            "textures": [{"source": 0}],
            "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
            "meshes": [{"primitives": [{
                "attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2},
                "indices": 3,
                "material": 0
            }]}],
            "buffers": [{"uri": "a.bin", "byteLength": corners.len()}],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": 36},
                {"buffer": 0, "byteOffset": 36, "byteLength": 36},
                {"buffer": 0, "byteOffset": 72, "byteLength": 24},
                {"buffer": 0, "byteOffset": 96, "byteLength": 6}
            ],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0]},
                {"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3"},
                {"bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC2"},
                {"bufferView": 3, "componentType": 5123, "count": 3, "type": "SCALAR"}
            ]
        });
        let path = folder.join("a.gltf");
        std::fs::write(&path, file.to_string()).unwrap();
        let key = |shade| {
            std::fs::write(folder.join("a.png"), png(shade)).unwrap();
            load(&path, &Default::default()).unwrap().key
        };
        let first = key(21);
        assert_ne!(first, key(22));
        assert_eq!(first, key(21));
        // So is one with another corner, or with other options.
        corners[0..4].copy_from_slice(&(-1f32).to_le_bytes());
        std::fs::write(folder.join("a.bin"), &corners).unwrap();
        let moved = key(21);
        assert_ne!(first, moved);
        let strict = ImportOptions {
            strict: true,
            ..Default::default()
        };
        assert_ne!(moved, load(&path, &strict).unwrap().key);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_glb_that_refers_to_no_file_does_not_depend_on_its_folder() {
        let folder = std::env::temp_dir().join(format!("axiom-signature-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let glb = |json: &str| {
            let mut bytes = b"glTF\x02\0\0\0\0\0\0\0".to_vec();
            bytes.extend((json.len() as u32).to_le_bytes());
            bytes.extend(b"JSON");
            bytes.extend(json.as_bytes());
            bytes
        };
        let sign = |name: &str, bytes: &[u8]| {
            signature(&folder.join(name), bytes, &Default::default()).unwrap()
        };
        let own = glb(r#"{"images":[{"bufferView":0}]}"#);
        let refers = glb(r#"{"images":[{"uri":"a.png"}]}"#);
        let escaped = glb(r#"{"images":[{"\u0075ri":"a.png"}]}"#);
        let cases = [
            ("a.glb", &own, false),
            ("A.GLB", &own, false),
            ("a.glb", &refers, true),
            ("a.glb", &escaped, true),
            ("a.gltf", &own, true),
            ("a.pmx", &own, true),
        ];
        let sign_all = || cases.map(|(name, bytes, _)| sign(name, bytes));
        let before = sign_all();
        assert_eq!(before, sign_all());
        std::fs::write(folder.join("a.png"), b"new").unwrap();
        let after = sign_all();
        for (i, (name, _, depends)) in cases.iter().enumerate() {
            assert_eq!(before[i] != after[i], *depends, "{name} {i}");
        }
        assert_ne!(sign("a.glb", &own), sign("b.glb", &own));
        assert_ne!(sign("a.glb", &own), sign("a.glb", &refers));
        let strict = ImportOptions {
            strict: true,
            ..Default::default()
        };
        assert_ne!(
            signature(&folder.join("a.glb"), &own, &strict),
            Some(sign("a.glb", &own))
        );
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
