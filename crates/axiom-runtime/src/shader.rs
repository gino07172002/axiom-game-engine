//! CPU-side material authoring and bounded WGSL surface validation.
use anyhow::{ensure, Context, Result};
use axiom_core::{local::escape, Components, Diagnostic, MaterialSlots, Registry, World};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, io::Read, path::Path};

const SOURCE_LIMIT: usize = 16 * 1024;
const MAX_PROGRAMS: usize = 16;
pub(crate) const MAX_MATERIALS: usize = 128;
pub(crate) const MAX_MATERIAL_TEXTURES: usize = 4;
const MAX_SHADER_TEXTURE_BYTES: usize = 4 * 1024 * 1024;
const ABI: &str = include_str!("surface.wgsl");
const VERTEX_DEFAULT: &str = "fn vertex_offset(p: vec3<f32>, n: vec3<f32>, uv: vec2<f32>, time: f32, params: vec4<f32>) -> vec3<f32> { return p; }";
const PROBE: &str = "@fragment fn axiom_validate() -> @location(0) vec4<f32> { let displaced: vec3<f32> = vertex_offset(vec3<f32>(0.),vec3<f32>(0.,1.,0.),vec2<f32>(0.),0.,vec4<f32>(0.)); return surface(SurfaceInput(vec4<f32>(1.), vec3<f32>(0.), vec3<f32>(0.,1.,0.), vec2<f32>(0.), vec3<f32>(0.,0.,1.), 0., 1., 1., vec4<f32>(0.), vec4<f32>(1.,0.,0.,1.), vec2<f32>(0.))); }";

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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    pub slot: usize,
    pub default: f32,
    pub min: f32,
    pub max: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wgsl: Option<String>,
    #[serde(default)]
    pub parameters: BTreeMap<String, Parameter>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Material {
    pub shader: String,
    #[serde(default = "white")]
    pub tint: [f32; 4],
    #[serde(default)]
    pub parameters: BTreeMap<String, f32>,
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
    pub values: [f32; 4],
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
}

fn builtins() -> BTreeMap<String, Program> {
    [
        ("lit", "fn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(s.base_color.rgb * (vec3<f32>(0.25 + 0.75 * s.diffuse * s.shadow) + axiom_local_light(s.world_position, s.normal)), s.base_color.a); }", BTreeMap::new()),
        ("unlit", "fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }", BTreeMap::new()),
        ("toon", "fn surface(s: SurfaceInput) -> vec4<f32> { let bands = s.params.x; let level = floor(s.diffuse * bands) / bands; let rim = pow(1.0 - clamp(dot(s.normal, s.view_direction), 0.0, 1.0), 3.0); return vec4<f32>(s.base_color.rgb * (0.25 + 0.75 * level * s.shadow) + vec3<f32>(rim * s.params.y), s.base_color.a); }", BTreeMap::from([
            ("bands".into(), Parameter {slot:0, default:3.0, min:1.0, max:8.0}),
            ("rim".into(), Parameter {slot:1, default:0.15, min:0.0, max:1.0}),
        ])),
    ].into_iter().map(|(id,wgsl,parameters)| (id.into(), Program {file:None, wgsl:Some(wgsl.into()), parameters})).collect()
}

fn valid_params(params: &BTreeMap<String, Parameter>) -> Result<()> {
    let mut slots = [false; 4];
    for (name, p) in params {
        axiom_core::valid_id(name)?;
        ensure!(
            p.slot < slots.len() && !slots[p.slot],
            "parameter {name} needs a unique slot in 0..4"
        );
        slots[p.slot] = true;
        ensure!(
            p.min.is_finite()
                && p.max.is_finite()
                && p.default.is_finite()
                && p.min <= p.default
                && p.default <= p.max,
            "invalid default/range for parameter {name}"
        );
    }
    Ok(())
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
    let engine_functions = 5 + usize::from(!has_vertex_hook(hook));
    if module.functions.len().saturating_sub(engine_functions) > 16
        || module
            .functions
            .iter()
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
        let mut programs = builtins();
        for (id, program) in library.shaders {
            axiom_core::valid_id(&id)?;
            ensure!(
                !programs.contains_key(&id),
                "built-in shader {id} cannot be replaced"
            );
            axiom_core::local::at(
                &format!(
                    "/resources/render.shaders/shaders/{}/parameters",
                    escape(&id)
                ),
                valid_params(&program.parameters),
            )?;
            if program.file.is_some() || program.wgsl.is_none() {
                return Err(Diagnostic::error(
                    "invalid_shader_source",
                    shader_path(&id),
                    "use inline wgsl or resolve a package-relative file at pack import",
                ));
            }
            validate_hook(&id, program.wgsl.as_deref().unwrap())?;
            programs.insert(id, program);
        }
        let mut out = Self::default();
        for (id, material) in library.materials {
            axiom_core::valid_id(&id)?;
            let path = format!("/resources/render.shaders/materials/{}", escape(&id));
            let p = programs.get(&material.shader).ok_or_else(|| {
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
            let mut values = [0.; 4];
            for param in p.parameters.values() {
                values[param.slot] = param.default;
            }
            for (name, value) in material.parameters {
                let path = format!("{path}/parameters/{}", escape(&name));
                let param = p
                    .parameters
                    .get(&name)
                    .ok_or_else(|| Diagnostic::error("unknown_shader_parameter", &path, &name))?;
                if !value.is_finite() || !(param.min..=param.max).contains(&value) {
                    return Err(Diagnostic::error(
                        "invalid_shader_parameter",
                        path,
                        format!("expected {}..{}", param.min, param.max),
                    ));
                }
                values[param.slot] = value;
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
            out.programs
                .entry(material.shader.clone())
                .or_insert_with(|| p.wgsl.clone().unwrap());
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
    registry.resource("render.shaders", "shader", json!({"shaders":"id -> {wgsl or package file, parameters: name -> {slot,default,min,max}}", "materials":"id -> {shader,tint?,parameters?,alpha?,alpha_cutoff?,double_sided?,textures?: [up to 4 image paths or ui.document.images keys]}"}), |v| {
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
        "builtins":builtins(), "limits":{"source_bytes":SOURCE_LIMIT,"custom_shaders":MAX_PROGRAMS,"materials":MAX_MATERIALS,"float_parameters":4,"material_slots":MaterialSlots::MAX_SLOTS},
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

fn has_vertex_hook(hook: &str) -> bool {
    naga::front::wgsl::parse_str(&format!("{ABI}\n{hook}")).is_ok_and(|m| {
        m.functions
            .iter()
            .any(|(_, f)| f.name.as_deref() == Some("vertex_offset"))
    })
}
/// The world-position lines of `scene.wgsl` (cube `vs_main`) and `mesh.wgsl` (`vertex_main`)
/// that a material module routes through `vertex_offset`, and the ABI's local-light stub.
/// Each must occur exactly once in its template (`inject_once`): a reformatted line would
/// otherwise compile unchanged and silently drop the vertex hook.
const CUBE_WORLD: &str = "let world = model * vec4<f32>(v.position, 1.0);";
const CUBE_WORLD_HOOKED: &str = "let world = model * vec4<f32>(vertex_offset(v.position,v.normal,vec2<f32>(0.0),g.eye_time.w,material_surface.params), 1.0);";
const MESH_WORLD: &str = "let world=d.model*vec4<f32>(position,1.);";
const MESH_WORLD_HOOKED: &str = "let world=d.model*vec4<f32>(vertex_offset(position,normal,uv,g.eye_time.w,material_surface.params),1.);";
const ABI_LIGHT_STUB: &str = "return vec3<f32>(0.0);";
const ABI_LIGHT: &str = "return axiom_lighting(p,n);";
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
fn assemble(template: &str, hook: &str, wrapper: &str) -> (String, u32) {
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
    let mut abi = inject_once(ABI, ABI_LIGHT_STUB, ABI_LIGHT);
    for (from, to) in ABI_TEX_STUBS {
        abi = inject_once(&abi, from, to);
    }
    let prefix = format!("{template}\n{abi}\n");
    let first = prefix.matches('\n').count() as u32 + 1;
    (format!("{prefix}{hook}\n{vertex}\n{wrapper}"), first)
}

#[cfg(test)]
pub(crate) fn fragment(template: &str, hook: &str, wrapper: &str) -> String {
    assemble(template, hook, wrapper).0
}

/// The exact WGSL the GPU compiles for `hook` on cubes (`mesh = false`) or meshes, and the
/// line where the hook starts (CPU validation and `shader_gpu` share it).
fn material_module(mesh: bool, hook: &str) -> (String, u32) {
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
    assemble(base, hook, &format!("{MATERIAL_WGSL}\n{wrapper}"))
}

pub(crate) fn material_source(mesh: bool, hook: &str) -> String {
    material_module(mesh, hook).0
}

/// Parses and validates both GPU material modules of `hook`: the probe in `validate_hook`
/// does not contain the engine templates, so a hook helper named like a template function
/// (`scene_shadow`, `axiom_fog`, …) passed the probe and failed only at pipeline creation.
/// Locations inside the hook are reported as hook lines, like the probe's.
fn validate_modules(path: &str, hook: &str) -> Result<()> {
    let error = |message: String| Diagnostic::error("invalid_shader", path, message);
    let lines = hook.lines().count().max(1) as u32;
    for mesh in [false, true] {
        let (source, first) = material_module(mesh, hook);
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
        assert_eq!(ABI.matches(ABI_LIGHT_STUB).count(), 1);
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
}
