//! CPU-side material authoring and bounded WGSL surface validation.
use anyhow::{ensure, Context, Result};
use axiom_core::{local::escape, Components, Diagnostic, MaterialSlots, Registry, World};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, io::Read, path::Path};

const SOURCE_LIMIT: usize = 16 * 1024;
const MAX_PROGRAMS: usize = 16;
pub(crate) const MAX_MATERIALS: usize = 128;
pub(crate) const MAX_MATERIAL_TEXTURES: usize = 4;
pub(crate) const PARAMETER_SLOTS: usize = 16;
const MAX_SHADER_TEXTURE_BYTES: usize = 4 * 1024 * 1024;
const ABI: &str = include_str!("surface.wgsl");
const LIGHT_STUB_MARKER: &str = "// Validation-only lighting and toon stubs.";
const NEW_LIBRARY_FUNCTIONS: [&str; 18] = [
    "axiom_main_light",
    "axiom_sun_count",
    "axiom_sun",
    "axiom_light_count",
    "axiom_additional_light",
    "axiom_local_lights_banded",
    "axiom_toon_ramp",
    "axiom_toon_terminator",
    "axiom_rim",
    "axiom_face_normal",
    "axiom_ambient_light",
    "axiom_finish",
    "axiom_environment",
    "axiom_lightmap_light",
    "axiom_screen_uv",
    "axiom_scene_behind",
    "axiom_toon_style",
    "axiom_local_lights_toon",
];
const VERTEX_DEFAULT: &str = "fn vertex_offset(p: vec3<f32>, n: vec3<f32>, uv: vec2<f32>, time: f32, params: vec4<f32>) -> vec3<f32> { return p; }";
const PROBE: &str = "@fragment fn axiom_validate() -> @location(0) vec4<f32> { let displaced: vec3<f32> = vertex_offset(vec3<f32>(0.),vec3<f32>(0.,1.,0.),vec2<f32>(0.),0.,vec4<f32>(0.)); return surface(SurfaceInput(vec4<f32>(1.), vec3<f32>(0.), vec3<f32>(0.,1.,0.), vec2<f32>(0.), vec3<f32>(0.,0.,1.), 0., 1., 1., vec4<f32>(0.), vec4<f32>(1.,0.,0.,1.), vec2<f32>(0.), vec4<f32>(0.), vec4<f32>(0.), vec4<f32>(0.))); }";

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Alpha {
    #[default]
    Inherit,
    Opaque,
    Mask,
    Blend,
    Additive,
    Multiply,
}
impl Alpha {
    pub fn blended(self) -> bool {
        matches!(self, Self::Blend | Self::Additive | Self::Multiply)
    }
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Parameter {
    Float {
        slot: usize,
        default: f32,
        min: f32,
        max: f32,
    },
    Color {
        slot: usize,
        #[serde(rename = "kind")]
        _kind: ColorKind,
        default: [f64; 4],
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ColorKind {
    Color,
}

fn hdr_color(c: [f64; 4]) -> bool {
    c.into_iter().all(|v| (0.0..=16.0).contains(&v))
}

impl Parameter {
    fn slots(&self) -> (usize, usize) {
        match self {
            Self::Float { slot, .. } => (*slot, 1),
            Self::Color { slot, .. } => (*slot, 4),
        }
    }

    fn write_default(&self, slots: &mut [f32]) {
        match self {
            Self::Float { default, .. } => slots[0] = *default,
            Self::Color { default, .. } => slots.copy_from_slice(&default.map(|x| x as f32)),
        }
    }

    /// `value` into its slots of a material, unless it is outside the range.
    pub(crate) fn write(
        &self,
        value: &[f32],
        slots: &mut [f32; PARAMETER_SLOTS],
    ) -> Result<(), String> {
        let (slot, width) = self.slots();
        match self {
            Self::Float { min, max, .. } => {
                if !matches!(value, [x] if (*min..=*max).contains(x)) {
                    return Err(format!("expected a finite number in {min}..={max}"));
                }
            }
            Self::Color { .. } => {
                let rgba: Result<[f32; 4], _> = value.try_into();
                if !rgba.is_ok_and(|c| hdr_color(c.map(f64::from))) {
                    return Err("expected four finite RGBA numbers in 0..=16".into());
                }
            }
        }
        slots[slot..slot + width].copy_from_slice(value);
        Ok(())
    }

    fn write_override(&self, value: Value, slots: &mut [f32], path: &str) -> Result<()> {
        match self {
            Self::Float { min, max, .. } => {
                slots[0] = serde_json::from_value::<f32>(value)
                    .ok()
                    .filter(|x| (*min..=*max).contains(x))
                    .ok_or_else(|| {
                        Diagnostic::error(
                            "invalid_shader_parameter",
                            path,
                            format!("expected a finite number in {min}..={max}"),
                        )
                    })?;
            }
            Self::Color { .. } => {
                let rgba = serde_json::from_value::<[f64; 4]>(value)
                    .ok()
                    .filter(|c| hdr_color(*c))
                    .ok_or_else(|| {
                        Diagnostic::error(
                            "invalid_shader_parameter",
                            path,
                            "expected four finite RGBA numbers in 0..=16",
                        )
                    })?;
                slots.copy_from_slice(&rgba.map(|x| x as f32));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wgsl: Option<String>,
    #[serde(default)]
    pub parameters: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Material {
    pub shader: String,
    #[serde(default = "white")]
    pub tint: [f32; 4],
    #[serde(default)]
    pub parameters: BTreeMap<String, Value>,
    #[serde(default)]
    pub alpha: Alpha,
    #[serde(default = "cutoff")]
    pub alpha_cutoff: f32,
    #[serde(default)]
    pub double_sided: Option<bool>,
    /// Up to 4 custom texture paths (or `ui.document.images` keys), sampled via `axiom_sample_tex0..3(uv)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub textures: Vec<String>,
}
fn white() -> [f32; 4] {
    [1.0; 4]
}
fn cutoff() -> f32 {
    0.5
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Library {
    shaders: BTreeMap<String, Program>,
    materials: BTreeMap<String, Material>,
}

#[derive(Clone)]
pub struct ShaderTexture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Full-buffer content hash (computed once on decode; covers all pixels and channels).
    pub content_hash: u64,
}

#[derive(Clone)]
pub struct PreparedMaterial {
    pub shader: String,
    pub values: [f32; PARAMETER_SLOTS],
    pub tint: [f32; 4],
    pub alpha: Alpha,
    pub cutoff: f32,
    pub double_sided: Option<bool>,
    pub textures: [Option<std::sync::Arc<ShaderTexture>>; MAX_MATERIAL_TEXTURES],
}

#[derive(Default)]
pub struct Prepared {
    pub programs: BTreeMap<String, String>,
    pub materials: BTreeMap<String, PreparedMaterial>,
    /// The parameters of each shader that `materials` use.
    pub(crate) parameters: BTreeMap<String, std::sync::Arc<BTreeMap<String, Parameter>>>,
    /// The materials that move vertices, so what they draw can be outside the bounds of the mesh.
    pub displacing: std::collections::BTreeSet<String>,
}

fn builtins() -> BTreeMap<String, Program> {
    [
        ("lit", "fn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(s.base_color.rgb * (vec3<f32>(0.25 + 0.75 * s.diffuse * s.shadow) + axiom_local_light(s.world_position, s.normal)), s.base_color.a); }", BTreeMap::new()),
        ("unlit", "fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }", BTreeMap::new()),
        ("toon", "fn surface(s: SurfaceInput) -> vec4<f32> { let bands = s.params.x; let level = floor(s.diffuse * bands) / bands; let rim = pow(1.0 - clamp(dot(s.normal, s.view_direction), 0.0, 1.0), 3.0); return vec4<f32>(s.base_color.rgb * (0.25 + 0.75 * level * s.shadow) + vec3<f32>(rim * s.params.y), s.base_color.a); }", BTreeMap::from([
            ("bands".into(), json!({"slot":0, "default":3.0, "min":1.0, "max":8.0})),
            ("rim".into(), json!({"slot":1, "default":0.15, "min":0.0, "max":1.0})),
        ])),
    ].into_iter().map(|(id,wgsl,parameters)| (id.into(), Program {file:None, wgsl:Some(wgsl.into()), parameters})).collect()
}

fn prepare_parameters(
    id: &str,
    raw: BTreeMap<String, Value>,
) -> Result<BTreeMap<String, Parameter>> {
    let mut declared = BTreeMap::new();
    let mut occupied = [false; PARAMETER_SLOTS];
    for (name, value) in raw {
        let path = format!(
            "/resources/render.shaders/shaders/{}/parameters/{}",
            escape(id),
            escape(&name)
        );
        let invalid = |message: &str| Diagnostic::error("invalid_shader_parameter", &path, message);
        axiom_core::local::at(&path, axiom_core::valid_id(&name))?;
        let p: Parameter = serde_json::from_value(value).map_err(|_| {
            invalid("expected {slot, default, min, max} or {slot, kind: color, default: [r,g,b,a]}")
        })?;
        let (slot, width) = p.slots();
        if slot > PARAMETER_SLOTS - width {
            return Err(invalid("parameter must fit in slots 0..16"));
        }
        if width == 4 && !slot.is_multiple_of(4) {
            return Err(invalid("color slot must be aligned to a multiple of 4"));
        }
        let slots = &mut occupied[slot..slot + width];
        if slots.contains(&true) {
            return Err(invalid("parameter slots overlap another declaration"));
        }
        slots.fill(true);
        match &p {
            Parameter::Float {
                default, min, max, ..
            } if !min.is_finite() || !max.is_finite() || !(min..=max).contains(&default) => {
                return Err(invalid(
                    "expected a finite default within a finite min..=max range",
                ));
            }
            Parameter::Color { default, .. } if !hdr_color(*default) => {
                return Err(invalid(
                    "expected four finite default RGBA numbers in 0..=16",
                ));
            }
            _ => {}
        }
        declared.insert(name, p);
    }
    Ok(declared)
}

pub(crate) fn shader_path(id: &str) -> String {
    format!("/resources/render.shaders/shaders/{}/wgsl", escape(id))
}
fn format_location(line: u32, column: u32) -> String {
    let start = ABI.lines().count() as u32;
    if line > start {
        format!("line {}, column {column}: ", line - start)
    } else {
        String::new()
    }
}

/// The hook line and column of a `validate_hook` message (the `format_location` prefix), if
/// the error has one.
pub(crate) fn error_location(message: &str) -> Option<(u32, u32)> {
    let rest = message.strip_prefix("line ")?;
    let (line, rest) = rest.split_once(", column ")?;
    let (column, _) = rest.split_once(": ")?;
    Some((line.parse().ok()?, column.parse().ok()?))
}

fn bounded(block: &naga::Block) -> bool {
    block.iter().all(|statement| match statement {
        naga::Statement::Loop { .. } | naga::Statement::Kill | naga::Statement::Barrier(_) => false,
        naga::Statement::Block(block) => bounded(block),
        naga::Statement::If { accept, reject, .. } => bounded(accept) && bounded(reject),
        naga::Statement::Switch { cases, .. } => cases.iter().all(|case| bounded(&case.body)),
        _ => true,
    })
}

pub fn validate_hook(id: &str, hook: &str) -> Result<()> {
    let path = shader_path(id);
    let error = |message: String| Diagnostic::error("invalid_shader", &path, message);
    if hook.is_empty() || hook.len() > SOURCE_LIMIT {
        return Err(error(format!(
            "WGSL source must be 1..{SOURCE_LIMIT} bytes"
        )));
    }
    let vertex = if has_vertex_hook(hook) {
        ""
    } else {
        VERTEX_DEFAULT
    };
    let source = format!("{ABI}{hook}\n{vertex}\n{PROBE}");
    let module = naga::front::wgsl::parse_str(&source).map_err(|e| {
        let location = e
            .location(&source)
            .map(|p| format_location(p.line_number, p.line_position))
            .unwrap_or_default();
        error(format!("{location}{}", e.message()))
    })?;
    if !module.global_variables.is_empty()
        || !module.overrides.is_empty()
        || module.entry_points.len() != 1
    {
        return Err(error("surface code may contain functions and constants only. Bindings, overrides and entry points belong to Axiom".into()));
    }
    let Some((_, surface)) = module
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("surface"))
    else {
        return Err(error(
            "expected fn surface(s: SurfaceInput) -> vec4<f32>".into(),
        ));
    };
    let signature_ok = surface.arguments.len() == 1
        && module.types[surface.arguments[0].ty].name.as_deref() == Some("SurfaceInput")
        && surface.result.as_ref().is_some_and(|r| {
            matches!(
                module.types[r.ty].inner,
                naga::TypeInner::Vector {
                    size: naga::VectorSize::Quad,
                    scalar: naga::Scalar {
                        kind: naga::ScalarKind::Float,
                        width: 4
                    }
                }
            )
        });
    if !signature_ok {
        return Err(error(
            "expected fn surface(s: SurfaceInput) -> vec4<f32>".into(),
        ));
    }
    // Preserve the original expression budget, including the five original stubs and
    // optional default vertex hook. New library declarations consume none of it.
    let engine_functions = 5 + NEW_LIBRARY_FUNCTIONS.len() + usize::from(!vertex.is_empty());
    if module.functions.len().saturating_sub(engine_functions) > 16
        || module
            .functions
            .iter()
            .filter(|(_, f)| {
                !f.name
                    .as_deref()
                    .is_some_and(|name| NEW_LIBRARY_FUNCTIONS.contains(&name))
            })
            .map(|(_, f)| f.expressions.len())
            .sum::<usize>()
            > 2048
        || !module.functions.iter().all(|(_, f)| bounded(&f.body))
    {
        return Err(error("surface shader exceeds the function/expression budget or uses loops, discard or barriers".into()));
    }
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .map_err(|e| {
        let location = e
            .location(&source)
            .map(|p| format_location(p.line_number, p.line_position))
            .unwrap_or_default();
        error(format!("{location}{}", e.as_inner()))
    })?;
    validate_modules(&path, hook)
}

impl Prepared {
    pub fn from_world(world: &World) -> Result<Self> {
        if !world.resources.contains_key("render.shaders") {
            return Ok(Self::default());
        }
        let library: Library = world.resource("render.shaders")?;
        ensure!(
            library.shaders.len() <= MAX_PROGRAMS && library.materials.len() <= MAX_MATERIALS,
            "shader library exceeds budget"
        );
        let mut programs = BTreeMap::new();
        for (id, program) in builtins().into_iter().chain(library.shaders) {
            axiom_core::valid_id(&id)?;
            ensure!(
                !programs.contains_key(&id),
                "built-in shader {id} cannot be replaced"
            );
            let parameters = prepare_parameters(&id, program.parameters)?;
            if program.file.is_some() || program.wgsl.is_none() {
                return Err(Diagnostic::error(
                    "invalid_shader_source",
                    shader_path(&id),
                    "use inline wgsl or resolve a package-relative file at pack import",
                ));
            }
            let source = program.wgsl.unwrap();
            if !axiom_core::assets::BUILTIN_SHADERS.contains(&id.as_str()) {
                validate_hook(&id, &source)?;
            }
            programs.insert(id, (source, std::sync::Arc::new(parameters)));
        }
        let mut out = Self::default();
        for (id, material) in library.materials {
            axiom_core::valid_id(&id)?;
            let path = format!("/resources/render.shaders/materials/{}", escape(&id));
            let (source, parameters) = programs.get(&material.shader).ok_or_else(|| {
                Diagnostic::error("unknown_shader", format!("{path}/shader"), &material.shader)
            })?;
            let unit = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
            for (field, valid) in [
                ("tint", material.tint.into_iter().all(unit)),
                ("alpha_cutoff", unit(material.alpha_cutoff)),
            ] {
                if !valid {
                    return Err(Diagnostic::error(
                        "invalid_material",
                        format!("{path}/{field}"),
                        "expected finite 0..1 value",
                    ));
                }
            }
            let mut values = [0.; PARAMETER_SLOTS];
            for param in parameters.values() {
                let (slot, width) = param.slots();
                param.write_default(&mut values[slot..slot + width]);
            }
            for (name, value) in material.parameters {
                let path = format!("{path}/parameters/{}", escape(&name));
                let param = parameters
                    .get(&name)
                    .ok_or_else(|| Diagnostic::error("unknown_shader_parameter", &path, &name))?;
                let (slot, width) = param.slots();
                param.write_override(value, &mut values[slot..slot + width], &path)?;
            }
            ensure!(
                material.textures.len() <= MAX_MATERIAL_TEXTURES,
                "material '{id}' supports at most {MAX_MATERIAL_TEXTURES} custom textures"
            );
            let mut textures: [Option<std::sync::Arc<ShaderTexture>>; MAX_MATERIAL_TEXTURES] =
                Default::default();
            let ui_images = world
                .resources
                .get("ui.document")
                .and_then(|d| d.get("images"))
                .and_then(serde_json::Value::as_object);
            for (slot, spec) in material.textures.iter().enumerate() {
                if spec.is_empty() {
                    continue;
                }
                let img_path = ui_images
                    .and_then(|m| m.get(spec))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(spec.as_str());
                let decoded = load_shader_texture(Path::new(img_path))
                    .with_context(|| format!("{path}/textures/{slot}"))?;
                textures[slot] = Some(decoded);
            }
            if SceneInputs::of(source).behind && !material.alpha.blended() {
                return Err(Diagnostic::error(
                    "scene_behind_needs_blending",
                    format!("{path}/alpha"),
                    "axiom_scene_behind sees what is drawn before the blended surfaces: alpha must be blend, additive or multiply",
                ));
            }
            if source.contains("vertex_offset") && has_vertex_hook(source) {
                out.displacing.insert(id.clone());
            }
            out.programs
                .entry(material.shader.clone())
                .or_insert_with(|| source.clone());
            out.parameters
                .entry(material.shader.clone())
                .or_insert_with(|| parameters.clone());
            out.materials.insert(
                id,
                PreparedMaterial {
                    shader: material.shader,
                    values,
                    tint: material.tint,
                    alpha: material.alpha,
                    cutoff: material.alpha_cutoff,
                    double_sided: material.double_sided,
                    textures,
                },
            );
        }
        Ok(out)
    }
    /// Whether a part of `entity` can be drawn outside the bounds of its mesh.
    pub(crate) fn displaces(&self, entity: &axiom_core::CompiledEntity) -> bool {
        let slots = entity.material_slots.as_ref();
        !self.displacing.is_empty()
            && (entity.material.iter().map(|m| &m.id))
                .chain(slots.into_iter().flat_map(|s| {
                    let ids = s.names.values().chain(s.indices.values());
                    ids.flatten()
                }))
                .any(|id| self.displacing.contains(id))
    }
}

fn resolve_files(root: &Path, world: &mut World) -> Result<()> {
    let ui_image_keys: std::collections::BTreeSet<String> = world
        .resources
        .get("ui.document")
        .and_then(|d| d.get("images"))
        .and_then(serde_json::Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let Some(resource) = world.resources.get_mut("render.shaders") else {
        return Ok(());
    };
    let mut library: Library = serde_json::from_value(resource.clone())?;
    ensure!(
        library.shaders.len() <= MAX_PROGRAMS,
        "shader count exceeds budget"
    );
    for (id, shader) in &mut library.shaders {
        if let Some(file) = shader.file.take() {
            let source = (|| -> Result<String> {
                ensure!(
                    shader.wgsl.is_none(),
                    "shader must supply either file or wgsl"
                );
                let path = root
                    .join(&file)
                    .canonicalize()
                    .with_context(|| format!("missing shader file {file}"))?;
                ensure!(
                    !Path::new(&file).is_absolute()
                        && path.starts_with(root)
                        && path
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("wgsl")),
                    "shader file must be a .wgsl inside the package"
                );
                let mut source = String::new();
                std::fs::File::open(path)?
                    .take((SOURCE_LIMIT + 1) as u64)
                    .read_to_string(&mut source)?;
                ensure!(source.len() <= SOURCE_LIMIT, "shader file exceeds 16 KiB");
                Ok(source)
            })();
            shader.wgsl = Some(axiom_core::local::at(
                &format!("/resources/render.shaders/shaders/{}/file", escape(id)),
                source,
            )?);
        }
    }
    for (id, material) in &mut library.materials {
        ensure!(
            material.textures.len() <= MAX_MATERIAL_TEXTURES,
            "material '{id}' supports at most {MAX_MATERIAL_TEXTURES} custom textures"
        );
        for (slot, spec) in material.textures.iter_mut().enumerate() {
            if spec.is_empty() || ui_image_keys.contains(spec.as_str()) {
                continue;
            }
            let p = Path::new(spec.as_str());
            if p.is_absolute() {
                continue;
            }
            let canon = root.join(p).canonicalize().with_context(|| {
                format!("missing shader texture {spec} (material {id} slot {slot})")
            })?;
            ensure!(
                canon.starts_with(root),
                "shader texture {spec} escapes package root"
            );
            *spec = canon.to_string_lossy().into_owned();
        }
    }
    *resource = serde_json::to_value(library)?;
    Ok(())
}

fn load_shader_texture(path: &Path) -> Result<std::sync::Arc<ShaderTexture>> {
    static CACHE: std::sync::Mutex<BTreeMap<(String, u64, u128), std::sync::Arc<ShaderTexture>>> =
        std::sync::Mutex::new(BTreeMap::new());
    let meta = std::fs::metadata(path)
        .with_context(|| format!("read shader texture {}", path.display()))?;
    ensure!(
        meta.len() as usize <= MAX_SHADER_TEXTURE_BYTES,
        "shader texture {} exceeds 4 MiB",
        path.display()
    );
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let key = (path.to_string_lossy().into_owned(), meta.len(), mtime);
    if let Some(hit) = CACHE.lock().ok().and_then(|c| c.get(&key).cloned()) {
        return Ok(hit);
    }
    let bytes =
        std::fs::read(path).with_context(|| format!("read shader texture {}", path.display()))?;
    let (width, height, rgba) = crate::bound_ui::decode_png(&bytes)
        .with_context(|| format!("decode shader texture {}", path.display()))?;
    ensure!(
        width > 0 && height > 0 && width <= 4096 && height <= 4096,
        "shader texture {} dimensions out of range ({width}x{height})",
        path.display()
    );
    let content_hash = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        width.hash(&mut h);
        height.hash(&mut h);
        rgba.hash(&mut h);
        h.finish()
    };
    let tex = std::sync::Arc::new(ShaderTexture {
        width,
        height,
        rgba,
        content_hash,
    });
    if let Ok(mut c) = CACHE.lock() {
        if c.len() >= 64 {
            c.clear();
        }
        c.insert(key, tex.clone());
    }
    Ok(tex)
}

pub fn register(registry: &mut Registry) {
    registry.capabilities.insert("shader".into(), 1);
    registry.component(
        "render.material",
        "shader",
        json!({"id":"stable material ID in render.shaders.materials"}),
        |v| {
            let binding: axiom_core::MaterialBinding = serde_json::from_value(v.clone())?;
            axiom_core::valid_id(&binding.id)
        },
    );
    registry.component(
        MaterialSlots::COMPONENT,
        "shader",
        json!({
            "names": "optional map: exact glTF material name -> material ID, or null for built-in shading",
            "indices": "optional map: zero-based imported primitive index -> material ID for unnamed materials",
            "budget": format!("up to {} slots total; primitives without an entry use render.material, else built-in shading", MaterialSlots::MAX_SLOTS),
        }),
        |v| serde_json::from_value::<MaterialSlots>(v.clone())?.validate(),
    );
    registry.resource("render.shaders", "shader", json!({"shaders":"id -> {wgsl or package file, parameters: name -> {slot,default,min,max} or {slot,kind:color,default:[r,g,b,a]}; 16 float slots, RGBA aligned to 4 with finite channels 0..=16}", "materials":"id -> {shader,tint?,parameters?: name -> number or RGBA array,alpha?,alpha_cutoff?,double_sided?,textures?: [up to 4 image paths or ui.document.images keys]}"}), |v| {
        let _: Library = serde_json::from_value(v.clone())?;
        Ok(())
    });
    registry.package_resolvers.push(resolve_files);
    registry.world_validators.push(|w| {
        if !w.capabilities.contains_key("shader") {
            return Ok(());
        }
        ensure!(
            w.capabilities.contains_key("render"),
            "shader capability requires render"
        );
        let book = Prepared::from_world(w)?;
        for (kind, owner_id, components) in w
            .entities
            .iter()
            .map(|e| ("entities", e.id.as_str(), &e.components))
            .chain(
                w.prefabs
                    .iter()
                    .map(|(id, p)| ("prefabs", id.as_str(), &p.components)),
            )
        {
            if let Some(value) = components.get("render.material") {
                let binding: axiom_core::MaterialBinding = serde_json::from_value(value.clone())?;
                if !book.materials.contains_key(&binding.id) {
                    let id = escape(owner_id);
                    let prefix = if kind == "entities" { "@" } else { "" };
                    return Err(Diagnostic::error(
                        "unknown_material",
                        format!("/{kind}/{prefix}{id}/components/render.material/id"),
                        binding.id,
                    ));
                }
            }
            if let Some(value) = components.get(MaterialSlots::COMPONENT) {
                for map in ["names", "indices"] {
                    if let Some(slots) = value[map].as_object() {
                        for (key, id) in slots
                            .iter()
                            .filter_map(|(key, id)| Some((key, id.as_str()?)))
                        {
                            if !book.materials.contains_key(id) {
                                let prefix = if kind == "entities" { "@" } else { "" };
                                return Err(Diagnostic::error(
                                    "unknown_material",
                                    format!(
                                        "/{kind}/{prefix}{}/components/{}/{map}/{}",
                                        escape(owner_id),
                                        MaterialSlots::COMPONENT,
                                        escape(key)
                                    ),
                                    id,
                                ));
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    });
    registry.write_validators.push(validate_material_slots);
    registry.topics.insert("shader".into(), json!({
        "binding": {
            "render.material":{"id":"material_id"},
            "render.material_slots":{"names":{"Material Name":"material_id"},"indices":{"2":"material_id"}}
        },
        "slots": "Exact glTF material names, or zero-based imported primitive indices for unnamed materials. null = built-in shading; primitives without an entry use render.material, else built-in shading. Cube render.mesh parts ignore slots. ACL: materialslot SEL name|index KEY [MATERIAL|native]; omit MATERIAL to clear.",
        "library":"render.shaders", "abi":ABI, "hook":"fn surface(s: SurfaceInput) -> vec4<f32>",
        "parameters":{"float":{"slot":"0..16 (exclusive)","default":"finite number within min..=max","min":"finite number","max":"finite number"},"color":{"slot":"0, 4, 8, or 12; four consecutive slots","kind":"color","default":"four finite linear RGBA numbers in 0..=16"},"overrides":"number or RGBA array at /materials/ID/parameters/NAME"},
        "lighting":"Packed sun (up to 4, including the default sun when none authored) and per-view local lights (up to 32). Only sun 0 has a shadow map. Out-of-range light queries return zero.",
        "builtins":builtins(), "limits":{"source_bytes":SOURCE_LIMIT,"custom_shaders":MAX_PROGRAMS,"materials":MAX_MATERIALS,"float_parameters":PARAMETER_SLOTS, "color_parameter_slots":[0,4,8,12], "color_channel_range":[0,16],"material_slots":MaterialSlots::MAX_SLOTS},
        "alpha":["inherit","opaque","mask","blend","additive","multiply"], "geometry":["cube parts","imported triangle meshes"],
        "reload":"transactional apply/undo, CPU validate and GPU stage before runtime activation"
    }));
}

fn model_paths<'a>(world: &'a World, components: &Components) -> [Option<&'a str>; 2] {
    [
        ("animation.player", "asset", "animation.library", "assets"),
        (
            "render.static_mesh",
            "mesh",
            "render.mesh_library",
            "meshes",
        ),
    ]
    .map(|(component, field, resource, collection)| {
        let id = components.get(component)?.get(field)?.as_str()?;
        world
            .resources
            .get(resource)?
            .get(collection)?
            .get(id)?
            .get("path")?
            .as_str()
    })
}

fn validate_material_slots(world: &World, previous: Option<&World>) -> Result<()> {
    let component = MaterialSlots::COMPONENT;
    if !world
        .entities
        .iter()
        .any(|e| e.components.contains_key(component))
        && !world
            .prefabs
            .values()
            .any(|p| p.components.contains_key(component))
    {
        return Ok(());
    }
    let mut models = BTreeMap::new();
    let mut check = |owner: String, next: &Components, old: Option<&Components>| -> Result<()> {
        let Some(value) = next.get(component) else {
            return Ok(());
        };
        let paths = model_paths(world, next);
        if let Some((previous, old)) = previous.zip(old) {
            if old.get(component) == Some(value) && model_paths(previous, old) == paths {
                return Ok(());
            }
        }
        let slots: MaterialSlots = serde_json::from_value(value.clone())?;
        for source in paths.into_iter().flatten() {
            let names = models.entry(source).or_insert_with(|| {
                let path = Path::new(source);
                path.extension()
                    .filter(|ext| {
                        ext.eq_ignore_ascii_case("glb") || ext.eq_ignore_ascii_case("gltf")
                    })
                    .and_then(|_| {
                        axiom_animation::import::gltf::primitive_material_names(path).ok()
                    })
            });
            let Some(names) = names else { continue };
            let unknown = |map, key: &str, problem| {
                Diagnostic::error(
                    "unknown_material_slot",
                    format!("{owner}/components/{component}/{map}/{}", escape(key)),
                    problem,
                )
            };
            for (name, _) in slots.names.iter().filter(|(_, id)| id.is_some()) {
                if !names.iter().any(|n| n.as_deref() == Some(name)) {
                    return Err(unknown(
                        "names",
                        name,
                        format!("no primitive uses glTF material '{name}'"),
                    ));
                }
            }
            for (&index, _) in slots.indices.iter().filter(|(_, id)| id.is_some()) {
                if !matches!(names.get(index), Some(None)) {
                    return Err(unknown(
                        "indices",
                        &index.to_string(),
                        format!("primitive {index} is absent or has a named glTF material"),
                    ));
                }
            }
        }
        Ok(())
    };
    for (id, prefab) in &world.prefabs {
        check(
            format!("/prefabs/{}", escape(id)),
            &prefab.components,
            previous
                .and_then(|p| p.prefabs.get(id))
                .map(|p| &p.components),
        )?;
    }
    let old_entities: BTreeMap<_, _> = previous
        .into_iter()
        .flat_map(|w| &w.entities)
        .map(|e| (e.id.as_str(), e))
        .collect();
    for entity in &world.entities {
        if !entity.components.contains_key(component)
            && !entity
                .prefab
                .as_ref()
                .and_then(|id| world.prefabs.get(id))
                .is_some_and(|p| p.components.contains_key(component))
        {
            continue;
        }
        let next = world.resolved_components(entity);
        let old = previous
            .zip(old_entities.get(entity.id.as_str()))
            .map(|(w, e)| w.resolved_components(e));
        check(
            format!("/entities/@{}", escape(&entity.id)),
            &next,
            old.as_ref(),
        )?;
    }
    Ok(())
}

/// What a hook reads besides its own material. Each needs bind groups that the other shaders do
/// without.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SceneInputs {
    /// `axiom_lightmap_light`.
    pub lightmap: bool,
    /// `axiom_scene_behind`.
    pub behind: bool,
}

impl SceneInputs {
    pub(crate) fn of(hook: &str) -> Self {
        let [lightmap, behind] = ["axiom_lightmap_light", "axiom_scene_behind"];
        if !hook.contains(lightmap) && !hook.contains(behind) {
            return Self::default();
        }
        let Ok(module) = naga::front::wgsl::parse_str(&format!("{ABI}\n{hook}")) else {
            return Self::default();
        };
        let calls = |name: &str| {
            let mut all = module
                .functions
                .iter()
                .flat_map(|(_, f)| f.expressions.iter());
            all.any(|(_, e)| {
                matches!(e, naga::Expression::CallResult(f)
                    if module.functions[*f].name.as_deref() == Some(name))
            })
        };
        Self {
            lightmap: calls(lightmap),
            behind: calls(behind),
        }
    }

    pub(crate) fn any(self) -> bool {
        self.lightmap || self.behind
    }
}

fn has_vertex_hook(hook: &str) -> bool {
    naga::front::wgsl::parse_str(&format!("{ABI}\n{hook}")).is_ok_and(|m| {
        m.functions
            .iter()
            .any(|(_, f)| f.name.as_deref() == Some("vertex_offset"))
    })
}
/// The world-position lines of `scene.wgsl` (cube `vs_main`) and `mesh.wgsl` (`vertex_main`)
/// that a material module routes through `vertex_offset`.
/// Each must occur exactly once in its template (`inject_once`): a reformatted line would
/// otherwise compile unchanged and silently drop the vertex hook.
const CUBE_WORLD: &str = "let world = model * vec4<f32>(v.position, 1.0);";
const CUBE_WORLD_HOOKED: &str = "let world = model * vec4<f32>(vertex_offset(v.position,v.normal,vec2<f32>(0.0),g.eye_time.w,material_surface.params), 1.0);";
const MESH_WORLD: &str = "let world=d.model*vec4<f32>(position,1.);";
const MESH_WORLD_HOOKED: &str = "let world=d.model*vec4<f32>(vertex_offset(position,normal,uv,g.eye_time.w,material_surface.params),1.);";
const ABI_TEX_STUBS: [(&str, &str); 4] = [
    (
        "return vec4<f32>(1.0,1.0,1.0,0.0);",
        "return textureSample(axiom_tex0,axiom_tex_sampler,uv);",
    ),
    (
        "return vec4<f32>(1.0,1.0,1.0,1.0);",
        "return textureSample(axiom_tex1,axiom_tex_sampler,uv);",
    ),
    (
        "return vec4<f32>(1.0,1.0,1.0,2.0);",
        "return textureSample(axiom_tex2,axiom_tex_sampler,uv);",
    ),
    (
        "return vec4<f32>(1.0,1.0,1.0,3.0);",
        "return textureSample(axiom_tex3,axiom_tex_sampler,uv);",
    ),
];
const MATERIAL_WGSL: &str = include_str!("surface_material.wgsl");

/// `text` with its single `from` replaced. The inputs are compile-time templates, so a miss is
/// an engine bug caught by every test that assembles a material (`material_modules_*`).
fn inject_once(text: &str, from: &str, to: &str) -> String {
    let hits = text.matches(from).count();
    assert_eq!(
        hits, 1,
        "material template must contain `{from}` exactly once"
    );
    text.replacen(from, to, 1)
}

/// The material module source and the 1-based line where `hook` starts in it.
fn assemble(template: &str, behind: &str, hook: &str, wrapper: &str) -> (String, u32) {
    let vertex = if has_vertex_hook(hook) {
        ""
    } else {
        VERTEX_DEFAULT
    };
    let template = if template.contains("@vertex fn vs_main") {
        inject_once(template, CUBE_WORLD, CUBE_WORLD_HOOKED)
    } else {
        inject_once(template, MESH_WORLD, MESH_WORLD_HOOKED)
    };
    let (types_and_textures, _) = ABI
        .split_once(LIGHT_STUB_MARKER)
        .expect("surface ABI stub marker");
    let mut abi = types_and_textures.to_owned();
    for (from, to) in ABI_TEX_STUBS {
        abi = inject_once(&abi, from, to);
    }
    let lighting = include_str!("surface_lighting.wgsl");
    let prefix = format!("{template}\n{abi}\n{lighting}\n{behind}\n");
    let first = prefix.matches('\n').count() as u32 + 1;
    (format!("{prefix}{hook}\n{vertex}\n{wrapper}"), first)
}

#[cfg(test)]
pub(crate) fn fragment(template: &str, hook: &str, wrapper: &str) -> String {
    let behind = include_str!("scene_behind_none.wgsl");
    assemble(template, behind, hook, wrapper).0
}

/// The exact WGSL the GPU compiles for `hook` on cubes (`mesh = false`) or meshes, and the
/// line where the hook starts (CPU validation and `shader_gpu` share it). `inputs`: what it gets
/// besides its material; the functions for the others see nothing.
pub(crate) fn material_module(mesh: bool, hook: &str, inputs: SceneInputs) -> (String, u32) {
    let (base, wrapper) = if mesh {
        (
            crate::lighting::MESH_SURFACE_WGSL,
            include_str!("mesh_surface.wgsl"),
        )
    } else {
        (
            crate::lighting::SCENE_WGSL,
            include_str!("cube_surface.wgsl"),
        )
    };
    let wrapper = format!("{MATERIAL_WGSL}\n{wrapper}");
    if !inputs.any() {
        return assemble(base, include_str!("scene_behind_none.wgsl"), hook, &wrapper);
    }
    // The groups of `shader_gpu::ShaderGpu::bind_material`.
    let group = if mesh { "@group(4)" } else { "@group(2)" };
    let behind = include_str!("scene_behind.wgsl").replace("@group(BEHIND)", group);
    if !mesh {
        return assemble(base, &behind, hook, &wrapper);
    }
    let lightmap = include_str!("lightmap.wgsl").replace("@group(2) ", "@group(3) ");
    let base = inject_once(base, include_str!("lightmap_none.wgsl"), &lightmap);
    assemble(&base, &behind, hook, &wrapper)
}

#[cfg(test)]
pub(crate) fn material_source(mesh: bool, hook: &str) -> String {
    material_module(mesh, hook, SceneInputs::of(hook)).0
}

/// Parses and validates both GPU material modules of `hook`: the probe in `validate_hook`
/// does not contain the engine templates, so a hook helper named like a template function
/// (`scene_shadow`, `axiom_fog`, …) passed the probe and failed only at pipeline creation.
/// Locations inside the hook are reported as hook lines, like the probe's.
fn validate_modules(path: &str, hook: &str) -> Result<()> {
    let error = |message: String| Diagnostic::error("invalid_shader", path, message);
    let lines = hook.lines().count().max(1) as u32;
    let inputs = SceneInputs::of(hook);
    for mesh in [false, true] {
        let (source, first) = material_module(mesh, hook, inputs);
        let kind = if mesh { "mesh" } else { "cube" };
        let located = |location: Option<naga::SourceLocation>| match location {
            Some(p) if (first..first + lines).contains(&p.line_number) => {
                format!(
                    "line {}, column {}: ",
                    p.line_number - first + 1,
                    p.line_position
                )
            }
            _ => String::new(),
        };
        let module = naga::front::wgsl::parse_str(&source).map_err(|e| {
            error(format!(
                "{}{} (in the {kind} material module; names of engine WGSL functions are reserved)",
                located(e.location(&source)),
                e.message()
            ))
        })?;
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .map_err(|e| {
            error(format!(
                "{}{} (in the {kind} material module)",
                located(e.location(&source)),
                e.as_inner()
            ))
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calls(module: &naga::Module, block: &naga::Block, name: &str) -> bool {
        block.iter().any(|statement| match statement {
            naga::Statement::Call { function, .. } => {
                module.functions[*function].name.as_deref() == Some(name)
            }
            naga::Statement::Block(b) => calls(module, b, name),
            naga::Statement::If { accept, reject, .. } => {
                calls(module, accept, name) || calls(module, reject, name)
            }
            _ => false,
        })
    }

    /// Both material modules (cube `vs_main`, mesh `vertex_main`) validate and their vertex
    /// entry really calls `vertex_offset`: the hook is injected by replacing one template
    /// line, and a reformatted line used to compile unchanged without the hook.
    #[test]
    fn material_modules_route_both_vertex_entries_through_vertex_offset() {
        assert_eq!(crate::lighting::SCENE_WGSL.matches(CUBE_WORLD).count(), 1);
        assert_eq!(crate::lighting::MESH_WGSL.matches(MESH_WORLD).count(), 1);
        assert_eq!(ABI.matches(LIGHT_STUB_MARKER).count(), 1);
        let hook = "fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }";
        for (mesh, entry) in [(false, "vs_main"), (true, "vertex_main")] {
            let source = material_source(mesh, hook);
            let module = naga::front::wgsl::parse_str(&source).unwrap();
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap();
            let vertex = module
                .entry_points
                .iter()
                .find(|e| e.name == entry)
                .unwrap();
            assert!(
                calls(&module, &vertex.function.body, "vertex_offset"),
                "{entry} does not call vertex_offset"
            );
        }
    }

    #[test]
    #[should_panic(expected = "exactly once")]
    fn a_template_without_the_injection_line_is_an_engine_error() {
        let reformatted = crate::lighting::MESH_WGSL.replace(
            MESH_WORLD,
            "let world = d.model * vec4<f32>(position, 1.0);",
        );
        fragment(
            &reformatted,
            "fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }",
            "",
        );
    }

    /// A hook error inside the assembled module is reported at the hook's own line.
    #[test]
    fn assembled_module_errors_point_into_the_hook() {
        let hook = "fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }\n\nfn axiom_fog(a: f32) -> f32 { return a; }";
        let error = validate_hook("test", hook).unwrap_err();
        let error = error.downcast_ref::<Diagnostic>().unwrap().message.clone();
        assert!(error.contains("axiom_fog"), "{error}");
        assert_eq!(error_location(&error).map(|l| l.0), Some(3), "{error}");
    }

    const SEES: &str = "fn surface(s: SurfaceInput) -> vec4<f32> { let b = axiom_scene_behind(axiom_screen_uv(s.world_position) + s.normal.xz * 0.02); return vec4<f32>(b.color * b.distance + b.position, 1.0); }";
    const BAKED: &str = "fn light(s: SurfaceInput) -> vec3<f32> { let l = axiom_lightmap_light(s); return l.rgb + axiom_ambient_light(s.normal) * l.a; }\nfn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(s.base_color.rgb * light(s), 1.0); }";

    /// Only a hook that calls one of the two functions gets the bind groups, and both modules
    /// hold with and without them.
    #[test]
    fn hooks_say_which_inputs_they_need() {
        let mentioned = "// not axiom_scene_behind(uv) here\nfn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }";
        let inputs = |lightmap: bool, behind: bool| SceneInputs { lightmap, behind };
        assert_eq!(SceneInputs::of(SEES), inputs(false, true));
        assert_eq!(SceneInputs::of(BAKED), inputs(true, false));
        assert_eq!(SceneInputs::of(mentioned), SceneInputs::default());
        for hook in [SEES, BAKED, mentioned] {
            validate_hook("inputs", hook).unwrap();
            for mesh in [false, true] {
                for with in [SceneInputs::of(hook), SceneInputs::default()] {
                    let (source, _) = material_module(mesh, hook, with);
                    let module = naga::front::wgsl::parse_str(&source).unwrap();
                    let bound = module
                        .global_variables
                        .iter()
                        .filter_map(|(_, v)| v.binding.as_ref());
                    let groups = bound.map(|b| b.group).max().unwrap() + 1;
                    let expected = match (mesh, with.any()) {
                        (false, false) => 2,
                        (false, true) | (true, false) => 3,
                        (true, true) => crate::shader_gpu::MAX_BIND_GROUPS,
                    };
                    assert_eq!(groups, expected, "mesh {mesh}, {with:?}");
                    let textures = (module.global_variables.iter())
                        .filter(|(_, v)| {
                            matches!(module.types[v.ty].inner, naga::TypeInner::Image { .. })
                        })
                        .count();
                    assert!(textures as u32 <= crate::shader_gpu::MAX_SAMPLED_TEXTURES);
                }
            }
        }
    }

    /// What is behind an opaque surface is not drawn yet when the picture is copied.
    #[test]
    fn a_material_that_sees_behind_must_be_blended() {
        let world = |alpha: Option<&str>| {
            let mut world = World::empty("behind");
            let mut water = json!({"shader": "water"});
            if let Some(alpha) = alpha {
                water["alpha"] = json!(alpha);
            }
            world.resources.insert(
                "render.shaders".into(),
                json!({"shaders": {"water": {"wgsl": SEES}}, "materials": {"pool": water}}),
            );
            world
        };
        for alpha in ["blend", "additive", "multiply"] {
            Prepared::from_world(&world(Some(alpha))).unwrap();
        }
        for alpha in [None, Some("inherit"), Some("opaque"), Some("mask")] {
            let error = Prepared::from_world(&world(alpha)).err().unwrap();
            let error = error.downcast_ref::<Diagnostic>().unwrap();
            assert_eq!(error.code, "scene_behind_needs_blending");
            assert_eq!(error.path, "/resources/render.shaders/materials/pool/alpha");
        }
    }

    #[test]
    fn custom_shader_supports_textures_tangent_and_uv1() {
        let hook = r#"
fn surface(s: SurfaceInput) -> vec4<f32> {
    let mask = axiom_sample_tex0(s.uv + s.uv1 * 0.25);
    let tint = clamp(abs(s.tangent.xyz), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(s.base_color.rgb * mask.rgb * (0.5 + 0.5 * tint), s.base_color.a);
}
"#;
        validate_hook("pbr_fx", hook).unwrap();
        for mesh in [false, true] {
            let source = material_source(mesh, hook);
            let module = naga::front::wgsl::parse_str(&source).unwrap();
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap();
        }
    }

    #[test]
    fn toon_library_functions_validate_in_cube_and_mesh_modules() {
        let hook = r#"
fn surface(s: SurfaceInput) -> vec4<f32> {
    let style = axiom_toon_style();
    let n = axiom_face_normal(s.normal, style.face.xyz, style.face.w);
    let lights = axiom_local_lights_toon(s.world_position, n, s.view_direction,
        style.toon, vec4<f32>(18.0, 0.55, 0.95, 0.0));
    let lit = s.base_color.rgb * (axiom_ambient_light(n) * style.shadow_color + lights.ramp
        + lights.wrap + lights.terminator * style.skin_tint) + lights.specular
        + style.rim_color.rgb * style.rim_color.a * axiom_rim(n, s.view_direction, style.rim_power);
    return vec4<f32>(axiom_finish(lit, s.world_position), s.base_color.a);
}
"#;
        validate_hook("toon_fx", hook).unwrap();
        // Engine lighting internals stay private: only the ABI wrappers are callable.
        let private = "fn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(axiom_tone(s.base_color.rgb), 1.0); }";
        assert!(validate_hook("private", private).is_err());
    }

    #[test]
    fn material_library_gpu_matches_old_ramp_and_returns_zero_for_invalid_light_indices() {
        use bytemuck::Zeroable;
        use wgpu::util::DeviceExt;

        let instance = wgpu::Instance::new(&Default::default());
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default()))
        else {
            eprintln!("skipping material lighting readback: no GPU adapter");
            return;
        };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default(), None)).unwrap();
        let (types, _) = ABI.split_once("fn axiom_sample_tex0").unwrap();
        // Use the real light queries and ramp. The test has no shadow textures, so supply
        // deterministic visibilities at the same call sites used by the draw shaders.
        let source = format!(
            r#"
{types}
{}
{}
{}
{}
fn axiom_local_shadow(l: LocalLight, p: vec3<f32>, n: vec3<f32>) -> f32 {{ return 0.25; }}
var<private> axiom_shaded_normal: vec3<f32>;
fn sun_shadow(light: vec4<f32>, p: vec3<f32>, n: vec3<f32>) -> f32 {{ return 0.75; }}
fn old_ramp(ndl: f32, toon: vec4<f32>) -> f32 {{
    let bands=toon.x;
    let x=((ndl+toon.w)/(1.0+toon.w)-toon.z)/(1.0-toon.z);
    let w=max(toon.y*0.5/bands,0.0005);
    var level=0.0;
    for(var k=0u;k<8u;k=k+1u){{
        if f32(k)>=bands {{break;}}
        let edge=f32(k)/bands;
        level+=smoothstep(edge-w,edge+w,x);
    }}
    return level/bands;
}}
fn zero_light(l: AxiomLight) -> bool {{
    return all(l.direction == vec3<f32>(0.0)) && all(l.color == vec3<f32>(0.0))
        && l.attenuation == 0.0 && l.shadow == 0.0;
}}
// The box of light 0 is 0.5 x 0.75 x 1.25 m to each side along x, z and y (it shines down), 0.25 m
// below the light: from y -0.5 to 2.
fn clip_ok(p: vec3<f32>, n: vec3<f32>) -> bool {{
    let inside = array<vec3<f32>, 4>(vec3<f32>(0.49, 0.0, 0.0), vec3<f32>(0.0, 0.0, 0.74), vec3<f32>(0.0, -0.49, 0.0), vec3<f32>(0.49, -0.49, -0.74));
    let outside = array<vec3<f32>, 4>(vec3<f32>(0.51, 0.0, 0.0), vec3<f32>(0.0, 0.0, 0.76), vec3<f32>(0.0, -0.51, 0.0), vec3<f32>(0.0, 0.0, -0.76));
    for (var k = 0; k < 4; k++) {{
        let i = inside[k];
        let o = outside[k];
        if all(axiom_local_light(i, n) == vec3<f32>(0.0)) || axiom_additional_light(0u, i, n).attenuation == 0.0 {{ return false; }}
        if any(axiom_local_light(o, n) != vec3<f32>(0.0)) || axiom_additional_light(0u, o, n).attenuation != 0.0 {{ return false; }}
        if any(axiom_local_lights_banded(o, n, 3.0, 0.1) != vec3<f32>(0.0)) {{ return false; }}
    }}
    return true;
}}
@group(0) @binding(1) var<storage, read_write> results: array<u32, 64>;
@compute @workgroup_size(64) fn compare(@builtin(global_invocation_id) id: vec3<u32>) {{
    let n = vec3<f32>(0.0, 1.0, 0.0);
    let p = vec3<f32>(0.0);
    let x = f32(id.x) / 31.5 - 1.0;
    let toon = vec4<f32>(f32(id.x % 8u + 1u), f32(id.x % 3u) * 0.4, 0.25, 0.35);
    let actual = axiom_toon_ramp(x, toon.x, toon.y, toon.z, toon.w);
    let key = axiom_main_light(p);
    let local = axiom_additional_light(0u, p, n);
    let expected_local = vec3<f32>(0.125, 0.0625, 0.0);
    // Received intensity 1 x 0.25 x 0.25 = 0.0625 passes only the first of three band edges.
    let expected_banded = vec3<f32>(2.0, 1.0, 0.0) / 3.0;
    // The light is straight above `p`: N·L = 1, received radiance (2,1,0) x 0.25 x 0.25.
    let radiance = vec3<f32>(0.125, 0.0625, 0.0);
    let lights_toon = vec4<f32>(3.0, 0.1, 0.9, 0.5);
    let toon_lights = axiom_local_lights_toon(p, n, n, lights_toon, vec4<f32>(1.0, 0.5, 0.9, 0.0));
    let unlit_spec = axiom_local_lights_toon(p, n, n, lights_toon, vec4<f32>(0.0, 0.5, 0.9, 0.0));
    let toon_ok = all(abs(toon_lights.ramp
            - radiance * axiom_toon_ramp(1.0, 3.0, 0.1, 0.9, 0.5)) < vec3<f32>(1e-6))
        && all(abs(toon_lights.wrap - radiance) < vec3<f32>(1e-6))
        && all(abs(toon_lights.terminator
            - radiance * axiom_toon_terminator(1.0, 0.9, 0.5)) < vec3<f32>(1e-6))
        && toon_lights.terminator.x > 0.01
        && all(abs(toon_lights.specular - radiance) < vec3<f32>(1e-6))
        && all(unlit_spec.specular == vec3<f32>(0.0))
        // No authored lighting in these globals: flat ambient and an untouched finish.
        && all(axiom_ambient_light(n) == vec3<f32>(0.67))
        && all(axiom_finish(vec3<f32>(2.0), p) == vec3<f32>(2.0));
    let ok = toon_ok && abs(actual - old_ramp(x, toon)) <= 1e-6
        && axiom_sun_count() == 1u && axiom_light_count() == 1u
        && clip_ok(p, n)
        && zero_light(axiom_sun(axiom_sun_count(), p))
        && zero_light(axiom_additional_light(axiom_light_count(), p, n))
        && zero_light(axiom_sun(0xffffffffu, p))
        && zero_light(axiom_additional_light(0xffffffffu, p, n))
        && all(key.direction == n) && all(key.color == vec3<f32>(0.5))
        && key.attenuation == 1.0 && key.shadow == 0.75
        && all(local.direction == n) && all(local.color == vec3<f32>(2.0, 1.0, 0.0))
        && local.attenuation == 0.25 && local.shadow == 0.25
        && all(abs(axiom_local_light(p,n) - expected_local) < vec3<f32>(1e-6))
        && all(abs(axiom_local_lights_banded(p,n,3.0,0.1) - expected_banded) < vec3<f32>(1e-5));
    results[id.x] = select(0u, 1u, ok);
}}
"#,
            include_str!("lighting.wgsl"),
            include_str!("ibl.wgsl"),
            include_str!("toon.wgsl"),
            include_str!("surface_lighting.wgsl")
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("material library readback"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("compare"),
            compilation_options: Default::default(),
            cache: None,
        });
        let mut globals = crate::render::Globals::zeroed();
        globals.ambient[0][3] = 1.0;
        globals.accent[3] = 1.0;
        globals.suns[0].direction_shadow = [0.0, 1.0, 0.0, 1.0];
        globals.suns[0].color = [0.5; 4];
        globals.lights[0].position_range = [0.0, 1.0, 0.0, 2.0];
        globals.lights[0].color_intensity = [1.0, 0.5, 0.0, 2.0];
        globals.lights[0].direction_kind = [0.0, -1.0, 0.0, 0.0];
        globals.lights[0].axis = [1.0, 0.0, 0.0, 0.0];
        globals.lights[0].clip_middle = [0.0, 0.75, 0.0, 1.0];
        globals.lights[0].clip_half = [0.5, 0.75, 1.25, 1.0];
        globals.cells = crate::lighting::LightCells::of(&globals.lights[..1]);
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(&globals),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let result = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: result.size(),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: result.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&result, 0, &readback, 0, result.size());
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        device.poll(wgpu::Maintain::Wait);
        rx.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range();
        for (case, ok) in bytemuck::cast_slice::<u8, u32>(&bytes).iter().enumerate() {
            assert_eq!(*ok, 1, "GPU material library case {case}");
        }
    }
}
