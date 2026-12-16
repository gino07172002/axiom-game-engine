//! Seeded, bounded effects. CPU and GPU evaluation share the same analytic particle contract.
use crate::{presentation::RenderFrame, world::*};
use anyhow::{ensure, Context, Result};
use axiom_core::*;
use bytemuck::{Pod, Zeroable};
use glam::{Vec3, Vec4};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    any::Any,
    collections::{BTreeMap, VecDeque},
};

pub const MAX_PARTICLES: usize = 8192;
const MAX_TRAIL_POINTS: usize = 96;
/// Keys of `size_curve` / stops of `color_gradient` (the GPU uniform has room for this many).
pub const MAX_CURVE_KEYS: usize = 8;
/// One `size_curve` key: particle size (m) at normalized age `t`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SizeKey {
    pub t: f32,
    pub size: f32,
}
/// One `color_gradient` stop: RGBA at normalized age `t`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ColorStop {
    pub t: f32,
    pub color: [f32; 4],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Emitter {
    pub backend: String,
    pub renderer: String,
    pub count: u32,
    pub seed: u32,
    pub origin: [f32; 3],
    pub velocity: [f32; 3],
    pub acceleration: [f32; 3],
    pub spread: f32,
    pub lifetime: f32,
    pub size: f32,
    pub end_size: f32,
    pub color: [f32; 4],
    pub end_color: [f32; 4],
    /// Size over life through 2..=8 keys (linear between keys, held outside them); replaces
    /// `size` -> `end_size` for particles when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_curve: Option<Vec<SizeKey>>,
    /// Colour over life through 2..=8 stops; replaces `color` -> `end_color` for particles.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_gradient: Option<Vec<ColorStop>>,
    pub field: String,
    pub floor: Option<f32>,
    pub bounce: f32,
    pub attachment: Option<String>,
    pub bone: Option<String>,
    pub texture_mask: Option<Vec<String>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub start_paused: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden_when_paused: bool,
}
impl Default for Emitter {
    fn default() -> Self {
        Self {
            backend: "cpu".into(),
            renderer: "sprite".into(),
            count: 128,
            seed: 1,
            origin: [0.0; 3],
            velocity: [0.0, 2.0, 0.0],
            acceleration: [0.0, -1.0, 0.0],
            spread: 0.6,
            lifetime: 3.0,
            size: 0.12,
            end_size: 0.03,
            color: [0.2, 0.8, 1.0, 0.9],
            end_color: [0.2, 0.5, 1.0, 0.0],
            size_curve: None,
            color_gradient: None,
            field: "fountain".into(),
            floor: None,
            bounce: 0.65,
            attachment: None,
            bone: None,
            texture_mask: None,
            start_paused: false,
            hidden_when_paused: false,
        }
    }
}
impl Emitter {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.bone.is_none() || self.attachment.is_some(),
            "bone attachment requires an entity"
        );
        ensure!(
            self.renderer != "ribbon" || self.count == 1,
            "one ribbon emitter represents one trail"
        );
        ensure!(
            ["cpu", "gpu"].contains(&self.backend.as_str())
                && ["sprite", "mesh", "ribbon", "light"].contains(&self.renderer.as_str())
                && ["fountain", "smoke", "snow", "texture"].contains(&self.field.as_str()),
            "unknown VFX evaluator or renderer"
        );
        ensure!(
            (1..=2048).contains(&self.count)
                && (0.05..=30.0).contains(&self.lifetime)
                && (0.0..=20.0).contains(&self.spread)
                && (0.005..=4.0).contains(&self.size)
                && (0.0..=4.0).contains(&self.end_size)
                && (0.0..=1.0).contains(&self.bounce),
            "VFX count/lifetime/size budget invalid"
        );
        ensure!(
            self.origin
                .iter()
                .chain(&self.velocity)
                .chain(&self.acceleration)
                .all(|v| v.is_finite() && v.abs() <= 1000.0)
                && self
                    .color
                    .iter()
                    .chain(&self.end_color)
                    .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
                && self
                    .floor
                    .is_none_or(|v| v.is_finite() && v.abs() <= 1000.0),
            "invalid VFX values"
        );
        ensure!(
            self.backend != "gpu" || self.floor.is_none(),
            "GPU analytic backend does not support CPU collision constraints"
        );
        ensure!(self.backend!="gpu"||["sprite","mesh"].contains(&self.renderer.as_str()),"GPU backend supports sprite and mesh trajectories; ribbon/light require the CPU backend");
        ensure!(
            self.backend != "gpu" || self.texture_mask.is_none(),
            "GPU analytic backend does not sample authored bitmap masks"
        );
        let times_ok = |ts: &[f32]| {
            (2..=MAX_CURVE_KEYS).contains(&ts.len())
                && ts.iter().all(|t| t.is_finite() && (0.0..=1.0).contains(t))
                && ts.windows(2).all(|w| w[0] < w[1])
        };
        if let Some(keys) = &self.size_curve {
            ensure!(
                times_ok(&keys.iter().map(|k| k.t).collect::<Vec<_>>())
                    && keys
                        .iter()
                        .all(|k| k.size.is_finite() && (0.0..=4.0).contains(&k.size)),
                "size_curve needs 2..={MAX_CURVE_KEYS} keys with t 0..1 strictly increasing and size 0..4"
            );
        }
        if let Some(stops) = &self.color_gradient {
            ensure!(
                times_ok(&stops.iter().map(|s| s.t).collect::<Vec<_>>())
                    && stops
                        .iter()
                        .flat_map(|s| s.color)
                        .all(|v| v.is_finite() && (0.0..=1.0).contains(&v)),
                "color_gradient needs 2..={MAX_CURVE_KEYS} stops with t 0..1 strictly increasing and channels 0..1"
            );
        }
        if let Some(mask) = &self.texture_mask {
            ensure!(
                !mask.is_empty()
                    && mask.len() <= 64
                    && !mask[0].is_empty()
                    && mask[0].len() <= 64
                    && mask
                        .iter()
                        .all(|r| r.len() == mask[0].len()
                            && r.bytes().all(|b| b == b'0' || b == b'1'))
                    && mask.iter().any(|r| r.contains('1')),
                "VFX bitmap mask must be a nonempty rectangular 1-bit image <=64x64"
            );
        }
        Ok(())
    }
    pub fn field_id(&self) -> u32 {
        match self.field.as_str() {
            "smoke" => 1,
            "snow" => 2,
            "texture" => 3,
            _ => 0,
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Library {
    pub emitters: BTreeMap<String, Emitter>,
}
impl Library {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.emitters.len() <= 64, "VFX emitter budget exceeded");
        let mut total = 0;
        for (id, e) in &self.emitters {
            valid_id(id)?;
            axiom_core::local::at(
                &format!(
                    "/resources/vfx.library/emitters/{}",
                    axiom_core::local::escape(id)
                ),
                e.validate(),
            )?;
            total += e.count as usize;
        }
        ensure!(total <= MAX_PARTICLES, "VFX particle budget exceeded");
        ensure!(
            self.emitters
                .values()
                .filter(|e| e.renderer == "light")
                .map(|e| e.count)
                .sum::<u32>()
                <= 32,
            "VFX local light budget exceeded (32)"
        );
        Ok(())
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Particle {
    pub position_size: [f32; 4],
    pub color: [f32; 4],
    pub misc: [f32; 4],
}
#[derive(Clone, Debug)]
pub struct Batch {
    pub id: String,
    pub emitter: Emitter,
    pub time: f32,
    pub origin: Vec3,
    pub particles: Vec<Particle>,
}
#[derive(Clone, Debug)]
pub struct Ribbon {
    pub points: Vec<Vec3>,
    pub width: f32,
    pub color: [f32; 4],
    /// Entity the emitter is attached to (editor-view hiding), if any.
    pub attachment: Option<String>,
    /// The emitter's curves, applied along the trail (head = age 0, tail = age 1) in place of
    /// the constant `width` / `color`; without them the ribbon keeps its constant look.
    pub size_curve: Option<Vec<SizeKey>>,
    pub color_gradient: Option<Vec<ColorStop>>,
}
impl Ribbon {
    /// Width and colour at trail point `index` of `len` (before the tail alpha fade).
    pub fn style_at(&self, index: usize, len: usize) -> (f32, [f32; 4]) {
        let age = 1.0 - index as f32 / len.saturating_sub(1).max(1) as f32;
        let width = self.size_curve.as_ref().map_or(self.width, |keys| {
            piecewise(keys.iter().map(|k| (k.t, [k.size])), age)[0]
        });
        let color = self.color_gradient.as_ref().map_or(self.color, |stops| {
            piecewise(stops.iter().map(|s| (s.t, s.color)), age)
        });
        (width, color)
    }
}
#[derive(Clone, Debug)]
pub struct Light {
    pub position: Vec3,
    pub radius: f32,
    pub color: [f32; 3],
    pub intensity: f32,
    /// Entity the emitting VFX is attached to (editor-view hiding), if any.
    pub attachment: Option<String>,
}
#[derive(Clone, Default)]
pub struct Frame {
    pub batches: Vec<Batch>,
    pub ribbons: Vec<Ribbon>,
}
pub fn random(seed: u32, index: u32, salt: u32) -> f32 {
    let mut v = seed
        .wrapping_add(index.wrapping_mul(747796405))
        .wrapping_add(salt.wrapping_mul(2891336453));
    v = ((v >> ((v >> 28) + 4)) ^ v).wrapping_mul(277803737);
    v = (v >> 22) ^ v;
    (v & 0x00ffffff) as f32 / 16777216.0
}
/// Piecewise-linear value at `t` through `(t, value)` keys sorted by `t`: the first value
/// before the first key, the last after the last. The GPU compute pass (vfx_compute.wgsl,
/// `curve`) uses the same operations in the same order.
fn piecewise<const N: usize>(keys: impl Iterator<Item = (f32, [f32; N])>, t: f32) -> [f32; N] {
    let mut prev: Option<(f32, [f32; N])> = None;
    for (kt, v) in keys {
        match prev {
            None if t <= kt => return v,
            Some((pt, pv)) if t <= kt => {
                let u = (t - pt) / (kt - pt);
                return std::array::from_fn(|i| pv[i] + (v[i] - pv[i]) * u);
            }
            _ => prev = Some((kt, v)),
        }
    }
    prev.map_or([0.0; N], |(_, v)| v)
}
pub fn size_at(e: &Emitter, t: f32) -> f32 {
    match &e.size_curve {
        Some(keys) => piecewise(keys.iter().map(|k| (k.t, [k.size])), t)[0],
        None => e.size + (e.end_size - e.size) * t,
    }
}
pub fn color_at(e: &Emitter, t: f32) -> [f32; 4] {
    match &e.color_gradient {
        Some(stops) => piecewise(stops.iter().map(|s| (s.t, s.color)), t),
        None => Vec4::from_array(e.color)
            .lerp(Vec4::from_array(e.end_color), t)
            .to_array(),
    }
}
/// The set pixels `(x, y)` of a 1-bit `texture_mask`, row by row (the order `evaluate`
/// indexes). Built once per emitter (`VfxSystem`), not per particle.
pub fn mask_pixels(mask: &[String]) -> Vec<(u16, u16)> {
    mask.iter()
        .enumerate()
        .flat_map(|(y, row)| {
            row.bytes()
                .enumerate()
                .filter(|&(_, b)| b == b'1')
                .map(move |(x, _)| (x as u16, y as u16))
        })
        .collect()
}
/// One particle of `e` (see `evaluate_masked`); builds the mask table on every call, so
/// loops over many particles use `evaluate_masked` with `mask_pixels` instead.
pub fn evaluate(e: &Emitter, index: u32, time: f32, origin: Vec3) -> Particle {
    let pixels = e
        .texture_mask
        .as_deref()
        .map(mask_pixels)
        .unwrap_or_default();
    evaluate_masked(e, &pixels, index, time, origin)
}
/// One particle of `e`; `pixels` = `mask_pixels` of its `texture_mask` (empty without one).
pub fn evaluate_masked(
    e: &Emitter,
    pixels: &[(u16, u16)],
    index: u32,
    time: f32,
    origin: Vec3,
) -> Particle {
    let r = |s| random(e.seed, index, s);
    let age = (time / e.lifetime + r(0)).fract() * e.lifetime;
    let t = age / e.lifetime;
    let mut spawn = Vec3::new((r(1) - 0.5) * e.spread, 0.0, (r(2) - 0.5) * e.spread);
    let mut velocity = Vec3::from_array(e.velocity)
        + Vec3::new(
            (r(3) - 0.5) * e.spread,
            r(4) * e.spread,
            (r(5) - 0.5) * e.spread,
        );
    if e.field == "snow" {
        spawn = Vec3::new((r(1) - 0.5) * 3.5, 3.5, (r(2) - 0.5) * 3.5);
        velocity.y = -velocity.y.abs();
    }
    if let Some(mask) = e.texture_mask.as_ref().filter(|_| !pixels.is_empty()) {
        let (x, y) = pixels[index as usize % pixels.len()];
        let (x, y) = (usize::from(x), usize::from(y));
        spawn = Vec3::new(
            (x as f32 / (mask[0].len().max(2) - 1) as f32 - 0.5) * 3.0,
            (1.0 - y as f32 / (mask.len().max(2) - 1) as f32) * 2.5,
            0.0,
        );
    }
    let acceleration = Vec3::from_array(e.acceleration);
    let mut p = origin + spawn + velocity * age + acceleration * age * age * 0.5;
    if e.field == "smoke" {
        p.x += (age * 2.1 + r(5) * 6.0).sin() * age * 0.16;
        p.z += (age * 1.7 + r(2) * 6.0).cos() * age * 0.16;
    }
    if let Some(floor) = e.floor {
        // Solve each impact against the same analytic ballistic trajectory, then reflect velocity.
        let mut remaining = age;
        let mut y = (origin.y + spawn.y).max(floor);
        let mut vy = velocity.y;
        for _ in 0..8 {
            let g = acceleration.y;
            let impact = if g.abs() < 1e-6 {
                if vy < 0.0 {
                    (floor - y) / vy
                } else {
                    f32::INFINITY
                }
            } else {
                let d = vy * vy - 2.0 * g * (y - floor);
                if d >= 0.0 {
                    (-vy - d.sqrt()) / g
                } else {
                    f32::INFINITY
                }
            };
            if impact > 0.00001 && impact < remaining {
                y = floor;
                vy = -(vy + g * impact) * e.bounce;
                remaining -= impact;
            } else {
                y += vy * remaining + g * remaining * remaining * 0.5;
                break;
            }
        }
        p.y = y.max(floor);
    }
    Particle {
        position_size: [p.x, p.y, p.z, size_at(e, t)],
        color: color_at(e, t),
        misc: [
            r(6) * std::f32::consts::TAU + age * 0.6,
            if e.renderer == "mesh" { 1.0 } else { 0.0 },
            t,
            0.0,
        ],
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Running {
    time: f32,
    paused: bool,
    trail: VecDeque<Vec3>,
    /// `mask_pixels` of the emitter's `texture_mask` (empty without one).
    #[serde(skip)]
    mask: Vec<(u16, u16)>,
}
pub struct VfxSystem {
    pub library: Library,
    running: BTreeMap<String, Running>,
}

fn emitter_arg(args: &Value) -> Result<&str> {
    args["id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .context("invalid emitter ID")
}

fn paused_arg(args: &Value) -> Result<bool> {
    args["paused"].as_bool().context("paused bool required")
}

impl VfxSystem {
    /// World origin of `e`. `matrices` is the caller's lazily built world matrix table, shared
    /// by every emitter of one `step` / `extract` / command (built at most once, only when an
    /// emitter is attached to an entity without a live bone socket).
    fn origin(state: &RuntimeState, e: &Emitter, matrices: &mut Option<Vec<glam::Mat4>>) -> Vec3 {
        if let Some(id) = &e.attachment {
            if let Some(bone) = &e.bone {
                if let Some(m) = state
                    .animation_cues
                    .sockets
                    .get(&(id.clone(), bone.clone()))
                {
                    return m.transform_point3(Vec3::from_array(e.origin));
                }
            }
            if let Some(&slot) = state.compiled.indices.get(id) {
                let matrices = matrices.get_or_insert_with(|| state.matrices());
                return matrices[slot].transform_point3(Vec3::from_array(e.origin));
            }
        }
        Vec3::from_array(e.origin)
    }
}
impl RuntimeSystem for VfxSystem {
    fn as_any(&self) -> &dyn Any {
        self
    }
    /// Tests swap the prebuilt mask table (`extract_and_inspect_use_the_prebuilt_mask_table`).
    #[cfg(test)]
    fn as_any_mut(&mut self) -> Option<&mut dyn Any> {
        Some(self)
    }
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn save_state(&self, _: &RuntimeState) -> Option<Result<Value>> {
        Some(serde_json::to_value(&self.running).map_err(Into::into))
    }
    fn load_state(&mut self, _: &mut RuntimeState, value: &Value) -> Result<()> {
        let saved: BTreeMap<String, Running> = serde_json::from_value(value.clone())?;
        ensure!(
            saved.keys().eq(self.running.keys()),
            "checkpoint VFX emitters do not match the content"
        );
        for (id, r) in &saved {
            let emitter = &self.library.emitters[id];
            ensure!(
                (r.time / emitter.lifetime).is_finite()
                    && r.time >= 0.0
                    && r.trail.len() <= MAX_TRAIL_POINTS
                    && (r.trail.is_empty() || (r.time > 0.0 && emitter.renderer == "ribbon"))
                    && r.trail.iter().all(|point| point.is_finite()),
                "invalid checkpoint VFX playback for emitter {id}"
            );
        }
        for (id, mut r) in saved {
            let old = self.running.get_mut(&id).expect("same emitter IDs");
            r.mask = std::mem::take(&mut old.mask);
            *old = r;
        }
        Ok(())
    }
    fn step(&mut self, state: &mut RuntimeState, _input: &ActionMap) {
        let mut matrices = None;
        for (id, e) in &self.library.emitters {
            let r = self.running.get_mut(id).unwrap();
            if r.paused {
                continue;
            }
            r.time += FIXED_DT;
            // Only a running ribbon records its origin.
            if e.renderer == "ribbon" {
                let origin = Self::origin(state, e, &mut matrices);
                r.trail.push_back(origin);
                if r.trail.len() > MAX_TRAIL_POINTS {
                    r.trail.pop_front();
                }
            }
        }
    }
    fn command(
        &mut self,
        state: &mut RuntimeState,
        cap: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<Value>> {
        if cap != "vfx" {
            return None;
        }
        Some((|| {
            let id = emitter_arg(args)?;
            let e = self.library.emitters.get(id).context("emitter not found")?;
            let r = self.running.get_mut(id).unwrap();
            match action {
                "restart" => {
                    r.time = 0.0;
                    r.trail.clear();
                }
                "pause" => {
                    r.paused = paused_arg(args)?;
                }
                "inspect" => {}
                _ => anyhow::bail!("unknown VFX action"),
            }
            let time = r.time;
            let paused = r.paused;
            let trail = r.trail.len();
            let origin = Self::origin(state, e, &mut None);
            let sample = (0..e.count.min(8))
                .map(|i| evaluate_masked(e, &r.mask, i, time, origin).position_size)
                .collect::<Vec<_>>();
            let mut result = json!({"id":id,"backend":e.backend,"renderer":e.renderer,"time":time,"paused":paused,"count":e.count,"trail_points":trail,"cpu_reference_sample":sample,"gpu_note":if e.backend=="gpu"{Some("reference values; GPU execution is checked separately by readback")}else{None}});
            if e.hidden_when_paused {
                result["hidden"] = json!(paused);
            }
            Ok(result)
        })())
    }
    fn check_command(
        &self,
        _: &RuntimeState,
        cap: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<()>> {
        (cap == "vfx").then(|| {
            let id = emitter_arg(args)?;
            ensure!(self.running.contains_key(id), "emitter not found");
            if action == "pause" {
                paused_arg(args)?;
            }
            Ok(())
        })
    }
    fn transfer(
        &mut self,
        old: &dyn RuntimeSystem,
        _previous: &RuntimeState,
        _next: &mut RuntimeState,
    ) -> Result<()> {
        let old = old
            .as_any()
            .downcast_ref::<Self>()
            .context("VFX transfer type")?;
        for (id, r) in &mut self.running {
            if self.library.emitters.get(id) == old.library.emitters.get(id) {
                if let Some(p) = old.running.get(id) {
                    r.time = p.time;
                    r.paused = p.paused;
                    r.trail = p.trail.clone();
                }
            }
        }
        Ok(())
    }
    fn extract(&self, state: &RuntimeState, frame: &mut RenderFrame) {
        let mut matrices = None;
        for (id, e) in &self.library.emitters {
            let r = &self.running[id];
            if r.paused && e.hidden_when_paused {
                continue;
            }
            if e.renderer == "ribbon" {
                frame.vfx.ribbons.push(Ribbon {
                    points: r.trail.iter().copied().collect(),
                    width: e.size,
                    color: e.color,
                    attachment: e.attachment.clone(),
                    size_curve: e.size_curve.clone(),
                    color_gradient: e.color_gradient.clone(),
                });
                continue;
            }
            let origin = Self::origin(state, e, &mut matrices);
            let particles: Vec<Particle> = if e.backend == "cpu" {
                (0..e.count)
                    .map(|i| evaluate_masked(e, &r.mask, i, r.time, origin))
                    .collect()
            } else {
                vec![]
            };
            if e.renderer == "light" {
                // Light emitters are CPU only (`Emitter::validate`): the particles above.
                for p in particles.iter().take(32) {
                    frame.lights.push(Light {
                        position: Vec3::new(
                            p.position_size[0],
                            p.position_size[1],
                            p.position_size[2],
                        ),
                        radius: 2.0,
                        color: [p.color[0], p.color[1], p.color[2]],
                        intensity: 1.8 * p.color[3],
                        attachment: e.attachment.clone(),
                    });
                }
            }
            frame.vfx.batches.push(Batch {
                id: id.clone(),
                emitter: e.clone(),
                time: r.time,
                origin,
                particles,
            });
        }
    }
    fn metrics(&self) -> BTreeMap<String, Value> {
        let emitters = self.running.iter().map(|(id, r)| {
            let e = &self.library.emitters[id];
            let mut value = json!({"backend":e.backend,"count":e.count,"time":r.time,"paused":r.paused,"trail_points":r.trail.len()});
            if e.hidden_when_paused {
                value["hidden"] = json!(r.paused);
            }
            (id, value)
        });
        BTreeMap::from([(
            "vfx".into(),
            json!({"emitters": emitters.collect::<BTreeMap<_, _>>() }),
        )])
    }
}
pub fn register(r: &mut RuntimeRegistry) {
    r.authoring.capabilities.insert("vfx".into(), 1);
    r.authoring.resource("vfx.library","vfx",json!({"emitters":"stable ID -> seeded emitter: backend cpu|gpu, renderer sprite|mesh|ribbon|light, count, lifetime, origin, velocity, acceleration, color/end_color, size/end_size, optional size_curve [{t,size}] and color_gradient [{t,color}] (2..8 keys, t 0..1 increasing; replace the two-point size/colour for particles; on a ribbon they set width/colour along the trail, head t=0 to tail t=1, else a ribbon uses size and color only), field fountain|smoke|snow|texture, optional floor/bounce, attachment/bone and 1-bit texture_mask, start_paused (bool, default false, freezes local time at zero until resumed), hidden_when_paused (bool, default false, skips all rendering while paused)"}),|v|serde_json::from_value::<Library>(v.clone())?.validate());
    r.authoring.systems.insert(
        "vfx.simulate".into(),
        SystemDescriptor {
            id: "vfx.simulate".into(),
            capability: "vfx".into(),
            phase: 70,
            reads: vec!["vfx.library".into()],
            writes: vec![],
            after: vec!["animation.evaluate".into(), "motion.integrate".into()],
        },
    );
    for action in ["restart", "inspect"] {
        r.authoring.action(
            &format!("vfx.{action}"),
            "vfx",
            json!({"id":"emitter stable ID"}),
            |v| emitter_arg(v).map(drop),
        );
    }
    r.authoring.action(
        "vfx.pause",
        "vfx",
        json!({"id":"emitter stable ID","paused":"required bool; true freezes local time and trail, false resumes from the same time"}),
        |v| {
            emitter_arg(v)?;
            paused_arg(v).map(drop)
        },
    );
    r.factories.insert("vfx.simulate".into(), |state| {
        let library: Library = state.compiled.source.resource("vfx.library")?;
        library.validate()?;
        let mut running = BTreeMap::new();
        for (id, e) in &library.emitters {
            if let Some(entity) = &e.attachment {
                ensure!(
                    state.compiled.indices.contains_key(entity),
                    "VFX attachment entity missing"
                );
                if let Some(bone) = &e.bone {
                    ensure!(
                        state
                            .animation_cues
                            .bone_names
                            .get(entity)
                            .is_some_and(|names| names.contains(bone)),
                        "VFX attachment bone missing"
                    );
                    state
                        .animation_cues
                        .socket_requests
                        .entry(entity.clone())
                        .or_default()
                        .insert(bone.clone());
                }
            }
            running.insert(
                id.clone(),
                Running {
                    time: 0.0,
                    paused: e.start_paused,
                    trail: VecDeque::new(),
                    mask: e
                        .texture_mask
                        .as_deref()
                        .map(mask_pixels)
                        .unwrap_or_default(),
                },
            );
        }
        Ok(Box::new(VfxSystem { library, running }))
    });
    r.authoring.topics.insert("vfx".into(),json!({"library":"vfx.library","actions":["vfx.restart","vfx.pause","vfx.inspect"],"pause":"vfx.pause {id, paused:false} resumes the frozen emitter clock; restart resets time and trail and keeps the pause state","observe":"project /vfx/emitters/<stable-id>; hidden reports pause visibility for emitters with hidden_when_paused","gpu":"analytic trajectories evaluated in a compute pass; validation readback compares CPU reference","checkpoints":"preserve emitter time, pause state and ribbon trail"}));
}

#[cfg(test)]
mod tests {
    use super::*;
    use axiom_core::gameplay::RuntimeCommand;

    fn vfx_world(emitters: Value) -> World {
        let mut world: World =
            serde_json::from_str(include_str!("../../../content/two-cameras/world.json")).unwrap();
        world.capabilities.extend([
            ("animation".into(), 1),
            ("vfx".into(), 1),
            ("save".into(), 1),
        ]);
        world
            .systems
            .extend(["animation.evaluate".into(), "vfx.simulate".into()]);
        world
            .resources
            .insert("animation.library".into(), json!({"assets":{}}));
        world
            .resources
            .insert("vfx.library".into(), json!({"emitters":emitters}));
        world
    }

    fn runtime(world: World) -> WorldRuntime {
        WorldRuntime::new(world, 1, crate::installed_registry()).unwrap()
    }

    fn call(runtime: &mut WorldRuntime, action: &str, args: Value) -> Result<Value> {
        runtime.command(&RuntimeCommand::Call {
            capability: "vfx".into(),
            action: action.into(),
            args,
        })
    }

    #[test]
    fn initially_paused_emitters_resume_on_a_fresh_local_clock() {
        let emitters = json!({
            "cpu":{"count":8,"seed":40,"field":"texture","texture_mask":["10","11"],"attachment":"marker"},
            "gpu":{"count":8,"backend":"gpu","seed":41},
            "light":{"count":1,"renderer":"light"},
            "mesh":{"count":4,"backend":"gpu","renderer":"mesh"},
            "ribbon":{"count":1,"renderer":"ribbon","attachment":"marker"}
        });
        let mut paused = emitters.clone();
        for e in paused.as_object_mut().unwrap().values_mut() {
            e["start_paused"] = json!(true);
            e["hidden_when_paused"] = json!(true);
        }
        paused["visible"] = json!({"start_paused":true,"count":1});
        let mut r = runtime(vfx_world(paused));
        for _ in 0..17 {
            r.step(&ActionMap::default());
        }
        let frame = r.render_frame();
        assert_eq!(frame.vfx.batches.len(), 1);
        assert_eq!(frame.vfx.batches[0].id, "visible");
        assert_eq!(frame.vfx.batches[0].time, 0.0);
        assert!(frame.lights.is_empty());
        assert!(frame.vfx.ribbons.is_empty());
        let metrics = &r.observation().metrics["vfx"]["emitters"];
        for id in ["cpu", "gpu", "light", "mesh", "ribbon"] {
            assert_eq!(metrics[id]["time"], 0.0);
            assert_eq!(metrics[id]["paused"], true);
            assert_eq!(metrics[id]["hidden"], true);
            assert_eq!(metrics[id]["trail_points"], 0);
            let reply = call(&mut r, "pause", json!({"id":id,"paused":false})).unwrap();
            assert_eq!(reply["result"]["time"], 0.0);
            assert_eq!(reply["result"]["hidden"], false);
        }

        let mut fresh = runtime(vfx_world(emitters));
        let legacy = &fresh.observation().metrics["vfx"]["emitters"]["cpu"];
        assert_eq!(
            legacy,
            &json!({"backend":"cpu","count":8,"time":0.0,"paused":false,"trail_points":0})
        );
        for tick in 0..8 {
            for runtime in [&mut fresh, &mut r] {
                let marker = runtime.state.compiled.indices["marker"];
                runtime.state.transforms[marker].as_mut().unwrap().position[0] = 2.0 + tick as f32;
            }
            let expected = fresh.render_frame();
            let resumed = r.render_frame();
            assert_eq!(expected.vfx.batches.len(), 4);
            assert_eq!(resumed.vfx.batches.len(), 5);
            for (a, b) in expected.vfx.batches.iter().zip(&resumed.vfx.batches[..4]) {
                assert_eq!(a.id, b.id);
                assert_eq!(a.origin, b.origin);
                assert_eq!(a.time, b.time);
                assert_eq!(a.emitter.seed, b.emitter.seed);
                assert_eq!(
                    bytemuck::cast_slice::<_, u8>(&a.particles),
                    bytemuck::cast_slice::<_, u8>(&b.particles)
                );
            }
            assert_eq!(
                expected.vfx.ribbons[0].points,
                resumed.vfx.ribbons[0].points
            );
            assert_eq!(expected.lights[0].position, resumed.lights[0].position);
            assert_eq!(expected.lights[0].intensity, resumed.lights[0].intensity);
            r.step(&ActionMap::default());
            fresh.step(&ActionMap::default());
        }
    }

    #[test]
    fn vfx_checkpoint_and_reload_keep_live_pause_time_and_trail() {
        let world = vfx_world(json!({
            "cpu":{"count":8,"field":"texture","texture_mask":["10","11"],"start_paused":true},
            "held":{"count":1,"start_paused":true,"hidden_when_paused":true},
            "ribbon":{"renderer":"ribbon","count":1,"hidden_when_paused":true,"attachment":"marker"}
        }));
        let mut r = runtime(world.clone());
        call(&mut r, "pause", json!({"id":"cpu","paused":false})).unwrap();
        for tick in 0..100 {
            let marker = r.state.compiled.indices["marker"];
            r.state.transforms[marker].as_mut().unwrap().position[0] = tick as f32 / 10.0;
            r.step(&ActionMap::default());
        }
        call(&mut r, "pause", json!({"id":"ribbon","paused":true})).unwrap();
        let before = r.observation().metrics["vfx"].clone();
        assert_eq!(
            before["emitters"]["ribbon"]["trail_points"],
            MAX_TRAIL_POINTS
        );
        assert!(r.render_frame().vfx.ribbons.is_empty());
        r.reconcile(world.clone(), 2).unwrap();
        assert_eq!(r.observation().metrics["vfx"], before);

        let saved = serde_json::to_vec(&r.checkpoint().unwrap()).unwrap();
        let saved: crate::checkpoint::Checkpoint = serde_json::from_slice(&saved).unwrap();
        let mut restored = runtime(world);
        restored.restore_checkpoint(&saved).unwrap();
        assert_eq!(restored.observation().metrics["vfx"], before);
        assert_eq!(before["emitters"]["held"]["time"], 0.0);
        assert_eq!(before["emitters"]["held"]["paused"], true);
        assert!(restored.render_frame().vfx.ribbons.is_empty());
        let mut missing_state = saved.clone();
        missing_state.systems.remove("vfx.simulate");
        missing_state.system_versions.remove("vfx.simulate");
        assert!(restored.restore_checkpoint(&missing_state).is_err());
        let mut wrong_state = saved;
        wrong_state.systems.get_mut("vfx.simulate").unwrap()["ribbon"]["time"] = json!(-1);
        assert!(restored.restore_checkpoint(&wrong_state).is_err());
        assert_eq!(restored.observation().metrics["vfx"], before);

        for runtime in [&mut r, &mut restored] {
            call(runtime, "pause", json!({"id":"ribbon","paused":false})).unwrap();
        }
        for _ in 0..3 {
            let a = r.render_frame();
            let b = restored.render_frame();
            assert_eq!(a.vfx.ribbons[0].points, b.vfx.ribbons[0].points);
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&a.vfx.batches[0].particles),
                bytemuck::cast_slice::<_, u8>(&b.vfx.batches[0].particles)
            );
            r.step(&ActionMap::default());
            restored.step(&ActionMap::default());
        }
        call(&mut restored, "pause", json!({"id":"ribbon","paused":true})).unwrap();
        let restart = call(&mut restored, "restart", json!({"id":"ribbon"})).unwrap();
        assert_eq!(restart["result"]["time"], 0.0);
        assert_eq!(restart["result"]["trail_points"], 0);
        assert_eq!(restart["result"]["paused"], true);
    }

    #[test]
    fn vfx_rejects_invalid_pause_configuration_and_batch_arguments() {
        for field in ["start_paused", "hidden_when_paused"] {
            let mut emitter = json!({});
            emitter[field] = json!("true");
            let world = vfx_world(json!({"fx":emitter}));
            let error = world
                .compile(&crate::installed_registry().authoring)
                .unwrap_err();
            assert!(format!("{error:#}").contains("expected a boolean"));
        }
        let mut r = runtime(vfx_world(json!({"fx":{}})));
        r.step(&ActionMap::default());
        let before = r.observation().metrics["vfx"].clone();
        for args in [
            json!({"id":"fx"}),
            json!({"id":"fx","paused":1}),
            json!({"id":"missing","paused":true}),
        ] {
            let result = r.command(&RuntimeCommand::Batch {
                commands: vec![
                    RuntimeCommand::Call {
                        capability: "vfx".into(),
                        action: "restart".into(),
                        args: json!({"id":"fx"}),
                    },
                    RuntimeCommand::Call {
                        capability: "vfx".into(),
                        action: "pause".into(),
                        args,
                    },
                ],
            });
            assert!(result.is_err());
            assert_eq!(r.observation().metrics["vfx"], before);
        }
    }

    /// The per-emitter mask table gives bit-identical particles to the old per-particle scan
    /// (same row-major order), so seeded results do not change.
    #[test]
    fn a_prebuilt_mask_table_matches_the_per_particle_scan() {
        let mask: Vec<String> = (0..64)
            .map(|y| {
                (0..64)
                    .map(|x| if (x * 7 + y * 3) % 5 == 0 { '1' } else { '0' })
                    .collect()
            })
            .collect();
        let e = Emitter {
            count: 2048,
            field: "texture".into(),
            texture_mask: Some(mask.clone()),
            ..Emitter::default()
        };
        e.validate().unwrap();
        // The scan `evaluate` used to run for every particle.
        let reference: Vec<(usize, usize)> = mask
            .iter()
            .enumerate()
            .flat_map(|(y, row)| {
                row.bytes()
                    .enumerate()
                    .filter_map(move |(x, b)| (b == b'1').then_some((x, y)))
            })
            .collect();
        let table = mask_pixels(&mask);
        assert_eq!(
            table
                .iter()
                .map(|&(x, y)| (usize::from(x), usize::from(y)))
                .collect::<Vec<_>>(),
            reference
        );
        let origin = Vec3::new(1.0, 2.0, 3.0);
        for i in 0..e.count {
            // The old scan, independent of `mask_pixels`: the (i % set)-th set pixel. A
            // one-entry table makes `evaluate_masked` use exactly that pixel.
            let scanned = reference[i as usize % reference.len()];
            let old = [(scanned.0 as u16, scanned.1 as u16)];
            let a = evaluate_masked(&e, &old, i, 1.25, origin);
            let b = evaluate_masked(&e, &table, i, 1.25, origin);
            assert_eq!(
                bytemuck::bytes_of(&a),
                bytemuck::bytes_of(&b),
                "particle {i}"
            );
        }
    }

    /// R3 round 3 (F4): `extract` (every particle) and `vfx.inspect` read the emitter's
    /// prebuilt table (`Running.mask`) instead of scanning the mask per particle: with the
    /// table swapped for a different one, every output follows the table.
    #[test]
    fn extract_and_inspect_use_the_prebuilt_mask_table() {
        let mask: Vec<String> = (0..64)
            .map(|y| {
                (0..64)
                    .map(|x| if (x * 7 + y * 3) % 5 == 0 { '1' } else { '0' })
                    .collect()
            })
            .collect();
        let e = Emitter {
            count: 2048,
            field: "texture".into(),
            texture_mask: Some(mask.clone()),
            ..Emitter::default()
        };
        let mut world: Value =
            serde_json::from_str(include_str!("../../../content/two-cameras/world.json")).unwrap();
        world["capabilities"]["vfx"] = json!(1);
        world["capabilities"]["animation"] = json!(1);
        let systems = world["systems"].as_array_mut().unwrap();
        systems.push(json!("animation.evaluate"));
        systems.push(json!("vfx.simulate"));
        world["resources"]["animation.library"] = json!({"assets":{}});
        world["resources"]["vfx.library"] = json!({"emitters":{"fx":e}});
        let world: axiom_core::World = serde_json::from_value(world).unwrap();
        let mut runtime = crate::WorldRuntime::new(world, 1, crate::installed_registry()).unwrap();
        // A table the per-particle scan would never produce: the set pixels reversed.
        let mut swapped = mask_pixels(&mask);
        swapped.reverse();
        let system = runtime.system_mut::<VfxSystem>().unwrap();
        system.running.get_mut("fx").unwrap().mask = swapped.clone();
        let time = system.running["fx"].time;
        let frame = runtime.render_frame();
        let batch = frame.vfx.batches.iter().find(|b| b.id == "fx").unwrap();
        assert_eq!(batch.particles.len(), 2048);
        let mut differs = 0;
        for (i, p) in batch.particles.iter().enumerate() {
            let expected = evaluate_masked(&e, &swapped, i as u32, time, batch.origin);
            assert_eq!(bytemuck::bytes_of(p), bytemuck::bytes_of(&expected), "{i}");
            differs += usize::from(
                bytemuck::bytes_of(p)
                    != bytemuck::bytes_of(&evaluate(&e, i as u32, time, batch.origin)),
            );
        }
        assert!(
            differs > 1000,
            "the swapped table changes the output ({differs})"
        );
        let inspected = runtime
            .command(&axiom_core::gameplay::RuntimeCommand::Call {
                capability: "vfx".into(),
                action: "inspect".into(),
                args: json!({"id":"fx"}),
            })
            .unwrap();
        let sample = inspected["result"]["cpu_reference_sample"].clone();
        let expected: Vec<[f32; 4]> = (0..8)
            .map(|i| evaluate_masked(&e, &swapped, i, time, batch.origin).position_size)
            .collect();
        assert_eq!(sample, json!(expected));
    }

    /// Without curves a ribbon keeps its constant width / colour; with them the trail runs
    /// from age 0 at the head (newest point) to 1 at the tail.
    #[test]
    fn ribbon_curves_style_the_trail_and_are_optional() {
        let mut ribbon = Ribbon {
            points: vec![Vec3::ZERO; 5],
            width: 0.2,
            color: [1.0, 0.5, 0.25, 1.0],
            attachment: None,
            size_curve: None,
            color_gradient: None,
        };
        for i in 0..5 {
            assert_eq!(ribbon.style_at(i, 5), (0.2, [1.0, 0.5, 0.25, 1.0]));
        }
        ribbon.size_curve = Some(vec![
            SizeKey { t: 0.0, size: 0.4 },
            SizeKey { t: 1.0, size: 0.0 },
        ]);
        ribbon.color_gradient = Some(vec![
            ColorStop {
                t: 0.0,
                color: [1.0; 4],
            },
            ColorStop {
                t: 1.0,
                color: [0.0, 0.0, 1.0, 1.0],
            },
        ]);
        assert_eq!(ribbon.style_at(4, 5), (0.4, [1.0; 4]));
        assert_eq!(ribbon.style_at(0, 5), (0.0, [0.0, 0.0, 1.0, 1.0]));
        assert_eq!(ribbon.style_at(2, 5).0, 0.2);
        assert_eq!(
            ribbon.style_at(0, 1).0,
            0.0,
            "one point: no division by zero"
        );
    }
}
