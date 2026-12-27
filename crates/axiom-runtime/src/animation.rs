//! Generic skeletal capability: prepare assets once, evaluate typed poses at fixed steps.
use crate::{
    presentation::{Instance, MeshFrame, RenderFrame},
    world::*,
};
use anyhow::{ensure, Context, Result};
use axiom_animation::{
    authoring::*,
    clip::CompiledClip,
    humanoid::Retargeter,
    ik::{CompiledIk, IkResult},
    twist::CompiledTwist,
    *,
};
use axiom_core::gameplay::{RuntimeCommand, Scalar};
use axiom_core::local::at;
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{any::Any, collections::BTreeMap, sync::Arc};

mod attach;
#[path = "animation_choreo.rs"]
mod choreo;
#[path = "animation_parts.rs"]
mod parts;
mod rig;

#[derive(Clone, Default)]
pub(crate) struct AnimationCues {
    pub pending: Vec<PlayArgs>,
    pub catalog: BTreeMap<String, BTreeMap<String, f32>>,
    pub bone_names: BTreeMap<String, std::collections::BTreeSet<String>>,
    pub socket_requests: BTreeMap<String, std::collections::BTreeSet<String>>,
    pub sockets: BTreeMap<(String, String), Mat4>,
    /// What hangs on another entity (`animation.attachment`), with the ID of that one.
    pub held: BTreeMap<String, String>,
    /// Entities whose one-shot clip (or controller one-shot state) has reached its end
    /// (FSM `clip_finished`). Changed only when an entity enters or leaves the set.
    pub finished: std::collections::BTreeSet<String>,
}
/// Playback options for [`RuntimeState::play_animation`]; the same rules and defaults as the
/// `animation.play` action.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayOptions {
    pub looping: bool,
    /// Cross-fade from the current pose, 0..=10 seconds.
    pub fade_seconds: f32,
    /// Playback rate, -8..=8.
    pub speed: f32,
}
impl Default for PlayOptions {
    fn default() -> Self {
        Self {
            looping: true,
            fade_seconds: 0.0,
            speed: 1.0,
        }
    }
}
/// Animation services for native systems, including plugin systems outside this crate.
impl RuntimeState {
    /// Queues `clip` on an `animation.player` entity. The animation system applies it in its
    /// next `step` or `finish_step`: within the current fixed step when queued from another
    /// system's `step`, otherwise (commands, a `finish_step` that runs after the animation
    /// system's) at the start of the next one. A later request for the same entity replaces
    /// an earlier one that has not been applied yet, and so does a later `animation.play`
    /// command. A queued play is kept by checkpoints and by reloads of the same world that keep
    /// its entity and clip. Entities driven by `animation.animator` ignore
    /// direct plays (counted in the animation metrics), as they ignore `animation.play`.
    pub fn play_animation(&mut self, entity: &str, clip: &str, options: PlayOptions) -> Result<()> {
        ensure!(
            options.fade_seconds.is_finite()
                && (0.0..=10.0).contains(&options.fade_seconds)
                && options.speed.is_finite()
                && options.speed.abs() <= 8.0,
            "invalid playback parameters (fade_seconds 0..10, speed -8..8)"
        );
        let clips = self
            .animation_cues
            .catalog
            .get(entity)
            .with_context(|| format!("{entity} is not an active animation.player"))?;
        ensure!(clips.contains_key(clip), "{entity} has no clip {clip}");
        self.cancel_animation_play(entity);
        self.animation_cues.pending.push(PlayArgs {
            entity: entity.into(),
            clip: clip.into(),
            fade_seconds: options.fade_seconds,
            looping: options.looping,
            speed: options.speed,
        });
        Ok(())
    }
    /// Removes a queued play for this entity without affecting its current playback.
    /// Returns whether a request was removed.
    pub fn cancel_animation_play(&mut self, entity: &str) -> bool {
        let pending = &mut self.animation_cues.pending;
        let before = pending.len();
        pending.retain(|play| play.entity != entity);
        pending.len() != before
    }

    /// Queued plays in their application order. Transfer hooks can use this to selectively
    /// carry plays when their own state decides which requests survive a reload.
    pub fn pending_animation_plays(&self) -> impl Iterator<Item = (&str, &str, PlayOptions)> {
        self.animation_cues.pending.iter().map(|play| {
            (
                play.entity.as_str(),
                play.clip.as_str(),
                PlayOptions {
                    looping: play.looping,
                    fade_seconds: play.fade_seconds,
                    speed: play.speed,
                },
            )
        })
    }

    /// Clip durations (seconds at speed 1) of an active `animation.player` entity.
    pub fn animation_clips(&self, entity: &str) -> Option<&BTreeMap<String, f32>> {
        self.animation_cues.catalog.get(entity)
    }
    /// Whether the entity's last one-shot clip has reached its end (the FSM `clip_finished`
    /// condition). Cleared when a new clip starts.
    pub fn animation_finished(&self, entity: &str) -> bool {
        self.animation_cues.finished.contains(entity)
    }
}
#[derive(Clone)]
struct Fade {
    from: Pose,
    /// Morph weights faded out of (empty without morph targets).
    from_morph: Vec<f32>,
    elapsed: f32,
    duration: f32,
}
/// An `animation.morph` override of one target: its weight and a ramp in progress
/// (from, to, elapsed, duration seconds).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ManualMorph {
    value: Option<f32>,
    ramp: Option<(f32, f32, f32, f32)>,
}
/// The last skinned vertices of a player with the pose and morph weights they came from, so
/// an extraction whose inputs did not change reuses them (paused characters, idle editor).
/// A cloned player starts empty (a copy evaluated by `prepare` must not share it); a command
/// that commits the copy hands it the cache with [`SkinCache::take_from`].
#[derive(Default)]
struct SkinCache(std::sync::Mutex<Option<SkinnedSnapshot>>);
struct SkinnedSnapshot {
    pose: Vec<Trs>,
    morph_weights: Vec<f32>,
    vertices: Arc<Vec<SkinnedVertex>>,
    scratch: skin::Scratch,
}
impl Clone for SkinCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}
impl SkinCache {
    /// Moves `old`'s snapshot here. Only for a player that replaces `old` with the same asset
    /// and skinning mode: the snapshot is keyed by pose and morph weights alone.
    fn take_from(&mut self, old: &SkinCache) {
        let taken = old.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        *self.0.get_mut().unwrap_or_else(|e| e.into_inner()) = taken;
    }
    /// The skinned vertices of `pose` / `weights`: the cached ones when both are unchanged.
    fn get(
        &self,
        asset: &Asset,
        pose: &Pose,
        mode: skin::Skinning,
        weights: &[f32],
    ) -> Result<Arc<Vec<SkinnedVertex>>> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = slot.as_ref() {
            if s.pose == pose.local && s.morph_weights == weights {
                return Ok(s.vertices.clone());
            }
        }
        match slot.as_mut() {
            Some(s) => {
                let vertices = Arc::new(skin::deform_scratch(
                    asset,
                    pose,
                    mode,
                    weights,
                    &mut s.scratch,
                )?);
                s.pose.clone_from(&pose.local);
                s.morph_weights.clear();
                s.morph_weights.extend_from_slice(weights);
                s.vertices = vertices.clone();
                Ok(vertices)
            }
            None => {
                let mut scratch = skin::Scratch::default();
                let vertices = Arc::new(skin::deform_scratch(
                    asset,
                    pose,
                    mode,
                    weights,
                    &mut scratch,
                )?);
                *slot = Some(SkinnedSnapshot {
                    pose: pose.local.clone(),
                    morph_weights: weights.to_vec(),
                    vertices: vertices.clone(),
                    scratch,
                });
                Ok(vertices)
            }
        }
    }
}
#[derive(Clone)]
struct Controller {
    config: Player,
    asset: Arc<Asset>,
    source: Arc<Asset>,
    clips: Arc<BTreeMap<String, CompiledClip>>,
    retarget: Option<Arc<Retargeter>>,
    active: Option<String>,
    time: f32,
    playing: bool,
    speed: f32,
    /// `animation.speed` ramp in progress: (from, to, elapsed, duration) seconds.
    ramp: Option<(f32, f32, f32, f32)>,
    looping: bool,
    pose: Pose,
    sampled: Pose,
    fade: Option<Fade>,
    twists: BTreeMap<String, Arc<CompiledTwist>>,
    ik: BTreeMap<String, Arc<CompiledIk>>,
    /// Weights on their way (`animation.ik` with `ramp_seconds`): (from, to, elapsed, duration).
    ik_ramps: BTreeMap<String, (f32, f32, f32, f32)>,
    overrides: BTreeMap<usize, Quat>,
    fault: Option<String>,
    ik_results: BTreeMap<String, IkResult>,
    ik_pending: Vec<(IkResult, Option<[Quat; 3]>)>,
    aim_globals: Vec<Mat4>,
    /// The next step starts a clip (markers at 0 fire), set by `play` and on build.
    marker_fresh: bool,
    /// This step's playback interval of the primary clip (prev, end; unwrapped): seconds,
    /// or normalized time of the controller state when the flag is set.
    crossing: Option<(f32, f32, bool)>,
    /// Controller only: the last step of the state a transition just left (state, prev, end),
    /// in that state's normalized time.
    exit_crossing: Option<(u16, f32, f32)>,
    /// `animation.player.on_end` (index into the system's events).
    on_end: Option<usize>,
    /// `animation.controller`: when present it chooses the clips (and `play` is refused).
    animator: Option<Animator>,
    /// Reused pose buffers (sized once): the pose being built, a blend scratch / the next
    /// `sampled`, and bone globals for validation. Evaluation itself does not allocate unless
    /// retargeting, twists or IK are configured.
    accum: Pose,
    scratch: Pose,
    globals: Vec<Mat4>,
    /// Morph weights the skinning applies (one per target of `asset`; all morph buffers are
    /// empty without targets and sized once otherwise).
    morph_weights: Vec<f32>,
    /// Clip / controller weights before `animation.morph` overrides (a fade starts from it).
    morph_sampled: Vec<f32>,
    /// Weights being built and one sample's weights (blend scratch).
    morph_accum: Vec<f32>,
    morph_scratch: Vec<f32>,
    morph_manual: Vec<ManualMorph>,
    /// Hidden primitives (`animation.player.hidden`, `animation.visibility`).
    hidden: PartMask,
    /// Controller layers: a layer's sampled pose and its first frame (reused buffers).
    layer_pose: Pose,
    layer_ref: Pose,
    /// Morph tracks of retarget-source clips naming targets the drawn asset lacks.
    unbound_morphs: usize,
    /// `animation.spring` / `animation.look_at` / IK sockets of this entity, if any.
    rig: Option<Box<rig::Rig>>,
    /// The entity's stylized mesh look (`render.toon` / `outline` / `decal`).
    style: Option<Arc<crate::mesh_style::MeshStyle>>,
    /// Skinned vertices of the last extraction (reused while pose and weights hold).
    skinned: SkinCache,
}
/// Per-entity state of an `animation.controller` (cheap to clone: `Arc`s and `Copy` state).
#[derive(Clone)]
pub(crate) struct Animator {
    pub id: Arc<str>,
    pub compiled: Arc<controller::Compiled>,
    pub state: controller::State,
    /// Local position at the previous step (parameters with `source: speed`).
    last_position: Option<[f32; 3]>,
    /// `animation.play` cues (FSM entry clips, actions) dropped because the controller owns
    /// playback; reported in metrics instead of being silently lost.
    ignored_cues: u32,
    /// Per layer: the source-skeleton bones its mask covers (empty = all).
    masks: Arc<Vec<Vec<u16>>>,
}
impl Animator {
    pub(crate) fn describe(&self) -> Value {
        let mut v = self.compiled.describe(&self.state);
        v["controller"] = json!(&*self.id);
        if self.ignored_cues > 0 {
            v["ignored_cues"] = json!(self.ignored_cues);
        }
        v
    }
}
impl Controller {
    fn new(config: Player, lib: &Library, assets: &BTreeMap<String, Arc<Asset>>) -> Result<Self> {
        let asset = assets
            .get(&config.asset)
            .context("animation asset not prepared")?
            .clone();
        let (source, retarget) = if let Some(rt) = &config.retarget {
            let source = assets
                .get(&rt.source_asset)
                .context("retarget source missing")?
                .clone();
            let compiled = Retargeter::new(
                &source.skeleton,
                &lib.profiles[&rt.source_profile],
                &asset.skeleton,
                &lib.profiles[&rt.target_profile],
                rt.require_complete,
            )?;
            (source, Some(Arc::new(compiled)))
        } else {
            (asset.clone(), None)
        };
        // Bone tracks bind to the clip's (source) skeleton, morph tracks to the drawn asset.
        // A retarget source's morph tracks animate the source mesh: they bind to the drawn
        // asset by target name, and the ones it lacks are counted (`inspect`), not applied.
        let mut clips = BTreeMap::new();
        let mut unbound_morphs = 0;
        for c in &source.clips {
            let compiled = if retarget.is_some() && !c.morphs.is_empty() {
                let mut bound = c.clone();
                bound
                    .morphs
                    .retain(|t| asset.morphs.index(&t.target).is_some());
                unbound_morphs += c.morphs.len() - bound.morphs.len();
                bound.compile_for(&source.skeleton, &asset.morphs)?
            } else {
                c.compile_for(&source.skeleton, &asset.morphs)?
            };
            ensure!(
                clips.insert(c.id.clone(), compiled).is_none(),
                "duplicate asset clip ID"
            );
        }
        for (id, c) in &lib.clips {
            if c.tracks
                .iter()
                .all(|t| source.skeleton.indices.contains_key(&t.bone))
                && c.morphs
                    .iter()
                    .all(|t| asset.morphs.index(&t.target).is_some())
            {
                ensure!(
                    clips
                        .insert(id.clone(), c.compile_for(&source.skeleton, &asset.morphs)?)
                        .is_none(),
                    "library clip shadows imported clip: {id}"
                );
            }
        }
        let mut hidden = [0; 4];
        for (i, group) in config.hidden.iter().enumerate() {
            let parts = asset.parts(group);
            ensure!(
                parts != [0; 4],
                "hidden/{i}: no primitive named {} (parts: {})",
                clipped(group, 64),
                part_names(&asset)
            );
            for (h, p) in hidden.iter_mut().zip(parts) {
                *h |= p;
            }
        }
        let mut defaults = vec![];
        asset.morphs.defaults_into(&mut defaults);
        let twists = config
            .twists
            .iter()
            .map(|(id, t)| Ok((id.clone(), Arc::new(t.compile(&asset.skeleton)?))))
            .collect::<Result<_>>()?;
        let ik = config
            .ik
            .iter()
            .map(|(id, t)| Ok((id.clone(), Arc::new(t.compile(&asset.skeleton)?))))
            .collect::<Result<_>>()?;
        let mut out = Self {
            active: config.clip.clone(),
            time: 0.,
            playing: config.playing,
            speed: config.speed,
            ramp: None,
            ik_ramps: BTreeMap::new(),
            looping: config.looping,
            pose: asset.skeleton.rest_pose(),
            sampled: asset.skeleton.rest_pose(),
            asset,
            source,
            clips: Arc::new(clips),
            retarget,
            twists,
            ik,
            overrides: BTreeMap::new(),
            fade: None,
            fault: None,
            ik_results: BTreeMap::new(),
            ik_pending: Vec::new(),
            aim_globals: Vec::new(),
            animator: None,
            marker_fresh: true,
            crossing: None,
            exit_crossing: None,
            on_end: None,
            accum: Pose { local: vec![] },
            scratch: Pose { local: vec![] },
            globals: vec![],
            morph_manual: vec![ManualMorph::default(); defaults.len()],
            morph_sampled: defaults.clone(),
            morph_accum: defaults.clone(),
            morph_scratch: defaults.clone(),
            morph_weights: defaults,
            hidden,
            layer_pose: Pose { local: vec![] },
            layer_ref: Pose { local: vec![] },
            unbound_morphs,
            rig: None,
            style: None,
            skinned: SkinCache::default(),
            config,
        };
        out.evaluate(0., ControlFlags::empty())?;
        Ok(out)
    }
    /// One `animation.morph` override.
    fn morph(&mut self, a: &MorphArgs) -> Result<()> {
        let targets = &self.asset.morphs.targets;
        let i = match (&a.target, a.index) {
            (Some(name), _) => self.asset.morphs.index(name).with_context(|| {
                format!(
                    "no morph target {name} (targets: {})",
                    targets
                        .iter()
                        .map(|t| t.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?,
            (None, Some(i)) => {
                ensure!(
                    i < targets.len(),
                    "morph target index {i} out of range ({} targets)",
                    targets.len()
                );
                i
            }
            (None, None) => anyhow::bail!("pass target or index"),
        };
        let m = &mut self.morph_manual[i];
        match a.weight {
            None => *m = ManualMorph::default(),
            Some(w) if a.ramp_seconds > 0.0 => {
                let from = self.morph_weights[i];
                *m = ManualMorph {
                    value: Some(from),
                    ramp: Some((from, w, 0.0, a.ramp_seconds)),
                };
            }
            Some(w) => {
                *m = ManualMorph {
                    value: Some(w),
                    ramp: None,
                }
            }
        }
        Ok(())
    }
    /// Advances the IK weights on their way by `dt` seconds.
    fn ramp_ik(&mut self, dt: f32) {
        let ik = &mut self.ik;
        self.ik_ramps.retain(|id, (from, to, elapsed, duration)| {
            *elapsed += dt;
            // The last step is the one that ends nearest to it, whatever the sum was rounded to.
            let over = *elapsed + dt * 0.5 >= *duration;
            let k = if over { 1.0 } else { *elapsed / *duration };
            if let Some(ik) = ik.get_mut(id) {
                // In place: nobody else holds a player's constraints while it steps.
                Arc::make_mut(ik).source.weight = (*from + (*to - *from) * k).clamp(0.0, 1.0);
            }
            !over
        });
    }
    /// Advances `animation.morph` ramps by `dt` seconds; whether any ran.
    fn ramp_morphs(&mut self, dt: f32) -> bool {
        let mut any = false;
        for m in &mut self.morph_manual {
            if let Some((from, to, elapsed, duration)) = &mut m.ramp {
                *elapsed += dt;
                let k = (*elapsed / *duration).min(1.0);
                m.value = Some(*from + (*to - *from) * k);
                if k >= 1.0 {
                    m.ramp = None;
                }
                any = true;
            }
        }
        any
    }
    /// The applied weights: overrides, else the sampled weights.
    fn compose_morphs(&mut self) {
        for ((w, m), s) in self
            .morph_weights
            .iter_mut()
            .zip(&self.morph_manual)
            .zip(&self.morph_sampled)
        {
            *w = m.value.unwrap_or(*s);
        }
    }
    /// Attaches controller `id` (clip lengths come from this player's clips).
    fn attach(&mut self, id: &str, def: &controller::ControllerDef) -> Result<()> {
        let clips = self.clips.clone();
        let compiled =
            controller::Compiled::compile(def, &|c| clips.get(c).map(|m| m.source.duration))?;
        let masks = (0..compiled.layer_count())
            .map(|i| compiled.layer_mask(i, &self.source.skeleton))
            .collect::<Result<Vec<_>>>()?;
        self.animator = Some(Animator {
            id: id.into(),
            state: compiled.start(),
            compiled: Arc::new(compiled),
            last_position: None,
            ignored_cues: 0,
            masks: Arc::new(masks),
        });
        self.evaluate(0., ControlFlags::empty())
    }
    /// The source-skeleton pose of the controller's weighted samples, into `self.accum`, then
    /// its layers (morph weights likewise into `self.morph_accum`).
    fn blend_samples(&mut self) -> Result<()> {
        let a = self.animator.as_ref().expect("animator");
        let samples = a.compiled.samples(&a.state);
        let morphing = !self.morph_accum.is_empty();
        let mut total = 0.0;
        for (n, s) in samples.as_slice().iter().enumerate() {
            let (target, weights) = if n == 0 {
                (&mut self.accum, &mut self.morph_accum)
            } else {
                (&mut self.scratch, &mut self.morph_scratch)
            };
            let clip = match a.compiled.clip(s) {
                Some(id) => Some(
                    self.clips
                        .get(id)
                        .with_context(|| format!("clip not found: {id}"))?,
                ),
                None => None,
            };
            match clip {
                Some(c) => c.sample_into(&self.source.skeleton, s.time, false, target)?,
                None => self.source.skeleton.rest_into(target),
            }
            if morphing {
                self.asset.morphs.defaults_into(weights);
                if let Some(c) = clip {
                    c.morph_weights_into(s.time, false, weights);
                }
            }
            total += s.weight;
            if n > 0 {
                let k = s.weight / total;
                self.accum.blend_toward(&self.scratch, k)?;
                for (w, x) in self.morph_accum.iter_mut().zip(&self.morph_scratch) {
                    *w += (x - *w) * k;
                }
            }
        }
        if samples.len == 0 {
            self.source.skeleton.rest_into(&mut self.accum);
            self.asset.morphs.defaults_into(&mut self.morph_accum);
        }
        for i in 0..a.compiled.layer_count() {
            let l = a.compiled.layer_sample(&a.state, i);
            if l.weight <= 0.0 {
                continue;
            }
            let clip = self
                .clips
                .get(l.clip)
                .with_context(|| format!("clip not found: {}", l.clip))?;
            let skeleton = &self.source.skeleton;
            clip.sample_into(skeleton, l.time, false, &mut self.layer_pose)?;
            if l.additive {
                clip.sample_into(skeleton, 0.0, false, &mut self.layer_ref)?;
            }
            controller::apply_layer(
                &mut self.accum,
                &self.layer_pose,
                &self.layer_ref,
                &a.masks[i],
                l.weight,
                l.additive,
            );
            if morphing {
                for (track, &t) in clip.source.morphs.iter().zip(&clip.morphs) {
                    let w = &mut self.morph_accum[t];
                    let v = track.sample(l.time);
                    if l.additive {
                        *w += (v - track.sample(0.0)) * l.weight;
                    } else {
                        *w += (v - *w) * l.weight;
                    }
                }
            }
        }
        Ok(())
    }
    fn evaluate(&mut self, dt: f32, suppressed: ControlFlags) -> Result<()> {
        self.asset.morphs.defaults_into(&mut self.morph_accum);
        if self.animator.is_some() {
            self.blend_samples()?;
        } else if let Some(id) = &self.active {
            let clip = self
                .clips
                .get(id)
                .with_context(|| format!("clip not found: {id}"))?;
            clip.sample_into(
                &self.source.skeleton,
                self.time,
                self.looping,
                &mut self.accum,
            )?;
            clip.morph_weights_into(self.time, self.looping, &mut self.morph_accum);
        } else {
            self.source.skeleton.rest_into(&mut self.accum);
        }
        if let Some(rt) = &self.retarget {
            self.accum = rt.apply(
                &self.accum,
                self.config.retarget.as_ref().unwrap().root_motion,
            )?;
        }
        if let Some(fade) = &mut self.fade {
            fade.elapsed += dt;
            let weight = (fade.elapsed / fade.duration).clamp(0., 1.);
            self.accum.blend_from(&fade.from, weight)?;
            for (w, from) in self.morph_accum.iter_mut().zip(&fade.from_morph) {
                *w = from + (*w - from) * weight;
            }
            if weight >= 1. {
                self.fade = None;
            }
        }
        // The next `sampled` (before overrides / constraints), committed with the pose.
        self.scratch.local.clone_from(&self.accum.local);
        for (&i, &rotation) in &self.overrides {
            self.accum.local[i].rotation = rotation;
        }
        for (id, twist) in &self.twists {
            if let Err(e) = twist.apply(&self.asset.skeleton, &mut self.accum) {
                return at(&format!("/twists/{id}"), Err(e));
            }
        }
        let s = &self.asset.skeleton;
        let grounding_enabled = self
            .rig
            .as_ref()
            .is_some_and(|rig| rig.grounding_enabled(suppressed));
        let target = |rig: Option<&rig::Rig>, id: &str, ik: &CompiledIk| {
            rig.and_then(|r| r.ik_target(id))
                .unwrap_or(ik.source.target)
        };
        self.ik_pending.clear();
        for (id, ik) in &self.ik {
            let before = (grounding_enabled && ik.source.aim_only && ik.source.weight > 0.0)
                .then(|| ik.rotations(&self.accum));
            let goal = target(self.rig.as_deref(), id, ik);
            let result = ik.apply_to_with_scratch(s, &mut self.accum, goal, &mut self.aim_globals);
            let result = result.or_else(|e| at(&format!("/ik/{id}"), Err(e)))?;
            self.ik_pending.push((result, before));
        }
        let mut grounded = false;
        if let Some(rig) = &mut self.rig {
            let mut claims = [false; MAX_BONES];
            grounded = rig.apply(s, &mut self.accum, &self.ik, &mut claims, suppressed)?;
            if grounded {
                // Undo the initial aim blends in reverse order only where the final
                // aim solve can leave the planted endpoints in place.
                for (ik, (result, before)) in self.ik.values().zip(&mut self.ik_pending).rev() {
                    if let Some(rotations) = *before {
                        if ik.rotates_claimed_bone(&claims) {
                            *before = None;
                            result.applied_weight = 0.0;
                        } else {
                            ik.restore_rotations(&mut self.accum, rotations);
                        }
                    }
                }
                for ((id, ik), (result, before)) in self.ik.iter().zip(&mut self.ik_pending) {
                    if before.is_some() {
                        let goal = target(Some(rig), id, ik);
                        *result = ik
                            .apply_to_with_scratch(s, &mut self.accum, goal, &mut self.aim_globals)
                            .or_else(|e| at(&format!("/ik/{id}"), Err(e)))?;
                    }
                }
            }
        }
        self.asset
            .skeleton
            .globals_into(&self.accum, &mut self.globals)?;
        if let Some(rig) = &mut self.rig {
            rig.commit();
        }
        for ((id, ik), (mut result, _)) in self.ik.iter().zip(self.ik_pending.drain(..)) {
            if grounded {
                result.residual = ik.residual(&self.globals, target(self.rig.as_deref(), id, ik));
                if result.applied_weight == 0.0 && ik.source.weight > 0.0 {
                    result.reachable = result.residual <= 1e-5;
                }
            }
            match self.ik_results.get_mut(id) {
                Some(slot) => *slot = result,
                None => {
                    self.ik_results.insert(id.clone(), result);
                }
            }
        }
        std::mem::swap(&mut self.pose, &mut self.accum);
        std::mem::swap(&mut self.sampled, &mut self.scratch);
        std::mem::swap(&mut self.morph_sampled, &mut self.morph_accum);
        self.compose_morphs();
        self.fault = None;
        Ok(())
    }
    /// The clip playing now and the seconds into it: the primary clip of the controller state
    /// when a controller drives the player, else the clip playback. `inspect`, `observe` and
    /// the gameplay bindings all report this.
    fn playhead(&self) -> (Option<&str>, f32) {
        match &self.animator {
            Some(a) => match a.compiled.primary(&a.state) {
                Some((clip, duration, _)) => (Some(clip), a.state.current.frac * duration),
                None => (None, 0.0),
            },
            None => (self.active.as_deref(), self.time),
        }
    }
    /// Every bone `animation.inspect` names resolves (the batch pre-check and the command share
    /// this resolution).
    fn check_bones(&self, bones: &[String]) -> Result<()> {
        for id in bones {
            self.asset.skeleton.bone(id)?;
        }
        Ok(())
    }
    fn inspect(&self, bones: &[String], parts: bool) -> Result<Value> {
        self.check_bones(bones)?;
        let globals = self.asset.skeleton.globals(&self.pose)?;
        let mut values = BTreeMap::new();
        for id in bones {
            let i = self.asset.skeleton.bone(id)?;
            values.insert(id.clone(),json!({"local":self.pose.local[i],"position":globals[i].w_axis.truncate(),"rotation":globals[i].to_scale_rotation_translation().1}));
        }
        let (clip, time) = self.playhead();
        let mut out = json!({"asset":self.config.asset,"clip":clip,"time":time,"playing":self.playing,"speed":self.speed,"ramp":self.ramp.map(|(_, to, elapsed, duration)| json!({"to":to,"remaining":duration - elapsed})),"looping":self.looping,"bone_count":self.pose.local.len(),"vertices":self.asset.vertices.len(),"clips":self.clips.keys().collect::<Vec<_>>(),"retargeted":self.retarget.is_some(),"ik":self.ik_results,"fault":self.fault,"bones":values});
        if let (Some(a), Some(map)) = (&self.animator, out.as_object_mut()) {
            map.insert("controller".into(), a.describe());
        }
        self.describe_extras(&mut out);
        if self.unbound_morphs > 0 {
            out["unbound_morph_tracks"] = json!(self.unbound_morphs);
        }
        if parts {
            out["parts"] = Value::Array(
                self.asset
                    .materials
                    .iter()
                    .enumerate()
                    .map(|(i, m)| json!({"id":m.id,"groups":m.groups,"visible":!part_set(&self.hidden, i)}))
                    .collect(),
            );
        }
        Ok(out)
    }
    /// `animation.inspect`: the summary with the primitive count, and the full primitive list
    /// only when asked for.
    fn inspect_command(&self, args: &InspectArgs) -> Result<Value> {
        let mut out = self.inspect(&args.bones, args.parts)?;
        out["part_count"] = json!(self.asset.materials.len());
        Ok(out)
    }
    /// Morph weights and hidden parts, only when the asset has targets / something is hidden
    /// (observations of other players, and so `state_hash`, are unchanged).
    fn describe_extras(&self, out: &mut Value) {
        if !self.morph_weights.is_empty() {
            out["morphs"] = Value::Object(
                self.asset
                    .morphs
                    .targets
                    .iter()
                    .zip(&self.morph_weights)
                    .map(|(t, w)| (t.id.clone(), json!((w * 1000.0).round() / 1000.0)))
                    .collect(),
            );
        }
        if self.hidden != [0; 4] {
            out["hidden"] = json!(self.hidden_ids());
        }
    }
    fn hidden_ids(&self) -> Vec<&str> {
        self.asset
            .materials
            .iter()
            .enumerate()
            .filter(|(i, _)| part_set(&self.hidden, *i))
            .map(|(_, m)| m.id.as_str())
            .collect()
    }
    fn play(&mut self, a: PlayArgs) -> Result<()> {
        if let Some(c) = &self.animator {
            anyhow::bail!(
                "this entity is driven by animation controller {}; set its parameters (animation.param) instead of playing clips",
                c.id
            );
        }
        ensure!(
            self.clips.contains_key(&a.clip),
            "clip not found: {}",
            a.clip
        );
        self.fade = (a.fade_seconds > 0.).then(|| Fade {
            from: self.sampled.clone(),
            from_morph: self.morph_sampled.clone(),
            elapsed: 0.,
            duration: a.fade_seconds,
        });
        self.active = Some(a.clip);
        self.marker_fresh = true;
        self.time = 0.;
        self.playing = true;
        self.speed = a.speed;
        // The new playback's speed holds; a ramp of the previous one does not continue.
        self.ramp = None;
        self.looping = a.looping;
        Ok(())
    }
}
pub struct AnimationSystem {
    players: BTreeMap<String, Controller>,
    /// `animation.library.markers` (clip -> markers), shared read-only.
    markers: BTreeMap<String, Vec<CMarker>>,
    /// `behavior.program` events the markers and `on_end` emit.
    events: Vec<EventInfo>,
    /// Marker / end events and cues fired since start.
    fired: u64,
    /// First failure to deliver an event (reported in metrics; simulation continues).
    emit_fault: Option<String>,
    /// The editor's last scrubbed pose and morph weights. A playhead that did not move reuses
    /// it, so an idle preview neither clones nor evaluates per frame.
    scrubbed: Option<Scrub>,
    /// Reused list of this step's resolved rig targets.
    rig_points: Vec<Option<Vec3>>,
    /// ..and of where the colliders of other entities are.
    rig_frames: Vec<Option<Mat4>>,
    /// `animation.choreography` stages and the running one (`animation.stage`).
    choreo: choreo::Choreo,
    /// `behavior.program` animation reads this system publishes each step.
    reads: Vec<choreo::ReadSlot>,
    /// `animation.parts` click capsules.
    parts: parts::Parts,
    attachments: attach::Attachments,
}

/// An entity posed by the editor's Animation timeline for one extraction: only the drawn
/// pose and morph weights are swapped; [`AnimationSystem::end_scrub`] puts the simulation's
/// back.
pub(crate) struct Scrub {
    entity: String,
    clip: String,
    time: f32,
    pose: Pose,
    morph_weights: Vec<f32>,
}

impl AnimationSystem {
    /// Entities driven by an animation controller, with its live state (editor overlay).
    pub(crate) fn animators(&self) -> impl Iterator<Item = (&str, &Animator)> {
        self.players
            .iter()
            .filter_map(|(id, p)| Some((id.as_str(), p.animator.as_ref()?)))
    }
    /// Poses `entity` at `seconds` of `clip` (clamped, not looping) until `end_scrub`. The
    /// simulation's controller state is untouched apart from the swapped pose; `None` when
    /// there is no such player or clip, or the pose cannot be evaluated.
    pub(crate) fn begin_scrub(&mut self, entity: &str, clip: &str, seconds: f32) -> Option<Scrub> {
        let p = self.players.get_mut(entity)?;
        let duration = p.clips.get(clip)?.source.duration;
        let time = if seconds.is_finite() {
            seconds.clamp(0.0, duration.max(0.0))
        } else {
            0.0
        };
        let (entity, clip, posed, weights) = match self.scrubbed.take() {
            Some(s) if s.entity == entity && s.clip == clip && s.time == time => {
                (s.entity, s.clip, s.pose, s.morph_weights)
            }
            _ => {
                // A new playhead: evaluate on a copy (twists / IK / overrides apply as in play).
                let mut probe = p.clone();
                probe.active = Some(clip.to_owned());
                probe.time = time;
                probe.playing = false;
                probe.looping = false;
                probe.fade = None;
                // The timeline previews the clip itself, not the controller's choice.
                probe.animator = None;
                probe.evaluate(0.0, ControlFlags::empty()).ok()?;
                (
                    entity.to_owned(),
                    clip.to_owned(),
                    probe.pose,
                    probe.morph_weights,
                )
            }
        };
        // The pose and the morph weights it was sampled with are swapped as a pair.
        let pose = std::mem::replace(&mut p.pose, posed);
        let morph_weights = std::mem::replace(&mut p.morph_weights, weights);
        Some(Scrub {
            entity,
            clip,
            time,
            pose,
            morph_weights,
        })
    }

    /// (entity, asset ID, rendered asset, clip source asset) of every player (asset reload).
    pub(crate) fn assets(&self) -> impl Iterator<Item = (&str, &str, &Arc<Asset>, &Arc<Asset>)> {
        self.players
            .iter()
            .map(|(id, p)| (id.as_str(), p.config.asset.as_str(), &p.asset, &p.source))
    }

    pub(crate) fn end_scrub(&mut self, scrub: Scrub) {
        if let Some(p) = self.players.get_mut(&scrub.entity) {
            let posed = std::mem::replace(&mut p.pose, scrub.pose);
            let weights = std::mem::replace(&mut p.morph_weights, scrub.morph_weights);
            self.scrubbed = Some(Scrub {
                pose: posed,
                morph_weights: weights,
                ..scrub
            });
        }
    }
}

/// Imported assets shared across runtime rebuilds (derived data cached outside revisions).
/// The key hashes the asset path, import options, the asset file bytes and the size and
/// modification time of every file under the asset's directory (the only files an importer
/// may read), so any input change misses. Bounded; unused entries are evicted first.
const ASSET_CACHE_ENTRIES: usize = 16;
const ASSET_CACHE_DIRECTORY_FILES: usize = 512;
static ASSET_CACHE: std::sync::Mutex<BTreeMap<u64, Arc<Asset>>> =
    std::sync::Mutex::new(BTreeMap::new());

fn asset_signature(source: &axiom_animation::authoring::Source) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let path = &source.path;
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > 134_217_728 {
        return None;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    serde_json::to_string(&source.options)
        .ok()?
        .hash(&mut hasher);
    std::fs::read(path).ok()?.hash(&mut hasher);
    let root = path.parent().unwrap_or(std::path::Path::new("."));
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
            if files.len() + pending.len() > ASSET_CACHE_DIRECTORY_FILES {
                return None;
            }
        }
    }
    files.sort();
    files.hash(&mut hasher);
    Some(hasher.finish())
}

#[cfg(test)]
thread_local! {
    /// Calls of `load_asset` on this thread (cache hits included: each one reads and hashes
    /// the model file).
    static MODEL_LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The authored `animation.controllers` definition of controller `id`.
fn authored_controller<'a>(state: &'a RuntimeState, id: &str) -> Option<&'a Value> {
    state
        .compiled
        .source
        .resources
        .get("animation.controllers")?
        .get("controllers")?
        .get(id)
}

fn load_asset(source: &axiom_animation::authoring::Source) -> Result<Arc<Asset>> {
    #[cfg(test)]
    MODEL_LOADS.with(|loads| loads.set(loads.get() + 1));
    let Some(key) = asset_signature(source) else {
        return Ok(Arc::new(axiom_animation::import::load(
            &source.path,
            &source.options,
        )?));
    };
    if let Some(asset) = ASSET_CACHE.lock().ok().and_then(|c| c.get(&key).cloned()) {
        return Ok(asset);
    }
    let asset = Arc::new(axiom_animation::import::load(
        &source.path,
        &source.options,
    )?);
    if let Ok(mut cache) = ASSET_CACHE.lock() {
        if cache.len() >= ASSET_CACHE_ENTRIES {
            cache.retain(|_, a| Arc::strong_count(a) > 1);
        }
        if cache.len() < ASSET_CACHE_ENTRIES {
            cache.insert(key, asset.clone());
        }
    }
    Ok(asset)
}
pub fn register(registry: &mut RuntimeRegistry) {
    axiom_animation::authoring::register(&mut registry.authoring);
    registry
        .authoring
        .write_validators
        .push(rig::validate_written_ground_bindings);
    choreo::register(&mut registry.authoring);
    parts::register(&mut registry.authoring);
    axiom_animation::authoring::actions_topic(&mut registry.authoring);
    registry
        .factories
        .insert("animation.evaluate".into(), |state| {
            let lib: Library = state.compiled.source.resource("animation.library")?;
            let mut assets = BTreeMap::new();
            for (id, source) in &lib.assets {
                let path = format!(
                    "/resources/animation.library/assets/{}",
                    axiom_core::local::escape(id)
                );
                assets.insert(id.clone(), at(&path, load_asset(source))?);
            }
            ensure!(
                assets.values().map(|a| a.vertices.len()).sum::<usize>() <= 1_000_000,
                "total animation vertex budget exceeded"
            );
            let controllers: controller::Controllers = state
                .compiled
                .source
                .resources
                .get("animation.controllers")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?
                .unwrap_or_default();
            let mut players = BTreeMap::new();
            for (slot, e) in state.compiled.entities.iter().enumerate() {
                if let Some(value) = e.components.get("animation.player") {
                    let config: Player = serde_json::from_value(value.clone())?;
                    let mut player = at(
                        &component_path(&e.id),
                        Controller::new(config, &lib, &assets),
                    )?;
                    if let Some(attach) = e.components.get("animation.controller") {
                        let path = controller_path(&e.id);
                        let result = serde_json::from_value::<controller::Attach>(attach.clone())
                            .map_err(anyhow::Error::from)
                            .and_then(|a| {
                                let def = controllers.controllers.get(&a.controller).with_context(
                                    || format!("animation controller {} missing", a.controller),
                                )?;
                                player.attach(&a.controller, def)
                            });
                        at(&path, result)?;
                    }
                    let model = rig::model_of(state, state.compiled.indices[&e.id]);
                    player.attach_rig(
                        &e.components,
                        &format!("/entities/@{}", axiom_core::local::escape(&e.id)),
                        model,
                    )?;
                    if player.rig.is_some() {
                        at(
                            &component_path(&e.id),
                            player.evaluate(0., ControlFlags::empty()),
                        )?;
                    }
                    player.style = crate::mesh_style::prepare(state, slot, &player.asset)?;
                    players.insert(e.id.clone(), player);
                }
            }
            state.animation_cues.catalog = players
                .iter()
                .map(|(id, player)| {
                    (
                        id.clone(),
                        player
                            .clips
                            .iter()
                            .map(|(clip, motion)| (clip.clone(), motion.source.duration))
                            .collect(),
                    )
                })
                .collect();
            state.animation_cues.bone_names = players
                .iter()
                .map(|(id, p)| {
                    (
                        id.clone(),
                        p.asset.skeleton.indices.keys().cloned().collect(),
                    )
                })
                .collect();
            let (markers, events) = compile_markers(state, &lib, &mut players)?;
            let choreo = choreo::Choreo::build(state, &players)?;
            let reads = choreo::resolve_reads(state, &players)?;
            let parts = parts::Parts::build(state, &players)?;
            let attachments = attach::Attachments::build(state, &players)?;
            attachments.publish(state);
            attachments.place(state, &players);
            let system = AnimationSystem {
                players,
                markers,
                events,
                fired: 0,
                emit_fault: None,
                scrubbed: None,
                rig_points: vec![],
                rig_frames: vec![],
                choreo,
                reads,
                parts,
                attachments,
            };
            system.check_rig_targets(state)?;
            system.publish(state);
            Ok(Box::new(system))
        });
}
impl RuntimeSystem for AnimationSystem {
    fn finish_step(&mut self, state: &mut RuntimeState) {
        for cue in std::mem::take(&mut state.animation_cues.pending) {
            if let Some(player) = self.players.get_mut(&cue.entity) {
                if let Some(a) = &mut player.animator {
                    a.ignored_cues = a.ignored_cues.saturating_add(1);
                    continue;
                }
                state.animation_cues.finished.remove(&cue.entity);
                let suppressed = state.control_suppressed(&cue.entity);
                let result = player
                    .play(cue)
                    .and_then(|_| player.evaluate(0.0, suppressed));
                if let Err(error) = result {
                    player.fault = Some(format!("{error:#}"));
                }
            }
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> Option<&mut dyn Any> {
        Some(self)
    }
    fn step(&mut self, state: &mut RuntimeState, _: &ActionMap) {
        // Before queued plays, as when the successor started at the end of the last step.
        self.advance_stage(state);
        for cue in std::mem::take(&mut state.animation_cues.pending) {
            if let Some(player) = self.players.get_mut(&cue.entity) {
                if let Some(a) = &mut player.animator {
                    a.ignored_cues = a.ignored_cues.saturating_add(1);
                    continue;
                }
                state.animation_cues.finished.remove(&cue.entity);
                if let Err(error) = player.play(cue) {
                    player.fault = Some(format!("{error:#}"));
                }
            }
        }
        self.resolve_rig_targets(state);
        for (id, p) in &mut self.players {
            let slot = state.compiled.indices[id];
            if !state.compiled.enabled[slot] {
                // Re-enabled entities start a fresh speed sample (no jump across the gap).
                if let Some(a) = &mut p.animator {
                    a.last_position = None;
                }
                continue;
            }
            // Advanced in place; a failed evaluation rolls back the (`Copy`) playback state
            // and keeps the last good pose, without cloning the player every step.
            let saved = (
                p.time,
                p.fade.as_ref().map(|f| f.elapsed),
                p.animator.as_ref().map(|a| a.state),
            );
            let saved_speed = (p.speed, p.ramp);
            if let Some((from, to, elapsed, duration)) = &mut p.ramp {
                *elapsed += FIXED_DT;
                let k = (*elapsed / *duration).min(1.0);
                p.speed = *from + (*to - *from) * k;
                if k >= 1.0 {
                    p.ramp = None;
                }
            }
            let position = state.transforms[slot].as_ref().map(|t| t.position);
            if let Some(a) = &mut p.animator {
                // Bound parameters read this step's movement (also while paused).
                let speed = match (a.last_position, position) {
                    (Some(a), Some(b)) => {
                        let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
                        (dx * dx + dz * dz).sqrt() / FIXED_DT
                    }
                    _ => 0.0,
                };
                a.last_position = position;
                for i in 0..a.compiled.params.len() {
                    if a.compiled.param_source(i) == Some(controller::ParamSource::Speed) {
                        a.state.params[i] = speed;
                    }
                }
                if p.playing {
                    let dt = FIXED_DT * p.speed.max(0.0);
                    let snapshot = a.state;
                    let before = snapshot.current;
                    a.compiled.tick(&mut a.state, dt);
                    // Marker intervals in normalized time of the state's clip; a transition
                    // first finishes the left state's last step, then starts the new one at 0.
                    let after = a.state.current;
                    let prev = if p.marker_fresh { -1e-4 } else { before.frac };
                    p.crossing = Some(if a.state.fired != snapshot.fired {
                        let left = a.compiled.advanced(&snapshot, before, dt);
                        let laps = left.loops.saturating_sub(before.loops) as f32;
                        p.exit_crossing = Some((before.state, prev, left.frac + laps));
                        (-1e-4, after.normalized(), true)
                    } else {
                        let laps = after.loops.saturating_sub(before.loops) as f32;
                        (prev, after.frac + laps, true)
                    });
                }
            } else if p.playing {
                if p.speed > 0.0 && p.active.is_some() {
                    let prev = if p.marker_fresh { -1e-4 } else { p.time };
                    p.crossing = Some((prev, p.time.max(0.0) + FIXED_DT * p.speed, false));
                } else if p.speed < 0.0 {
                    // Markers fire forward only; a reverse run is no fresh start.
                    p.marker_fresh = false;
                }
                p.time += FIXED_DT * p.speed;
                if let Some(clip) = p.active.as_ref().and_then(|id| p.clips.get(id)) {
                    let duration = clip.source.duration;
                    if p.looping && duration > 0.0 {
                        p.time = p.time.rem_euclid(duration);
                    } else {
                        p.time = p.time.clamp(0.0, duration);
                    }
                }
            }
            p.ramp_ik(FIXED_DT);
            if let Some(rig) = &mut p.rig {
                // Rig simulation advances every step, also while paused.
                rig.dt = FIXED_DT;
            }
            let evaluated = p.evaluate(
                if p.playing { FIXED_DT } else { 0. },
                state.control_suppressed_at(slot),
            );
            if let Some(rig) = &mut p.rig {
                rig.dt = 0.0;
            }
            if let Err(e) = evaluated {
                p.time = saved.0;
                (p.speed, p.ramp) = saved_speed;
                if let (Some(f), Some(elapsed)) = (&mut p.fade, saved.1) {
                    f.elapsed = elapsed;
                }
                p.crossing = None;
                p.exit_crossing = None;
                // The position read this step stays the reference for the next speed sample.
                if let (Some(a), Some(s)) = (&mut p.animator, saved.2) {
                    a.state = s;
                }
                p.fault = Some(format!("{e:#}"));
            } else if p.ramp_morphs(FIXED_DT) {
                p.compose_morphs();
            }
        }
        self.attachments.place(state, &self.players);
        let stage_done = self.stage_cycles();
        self.fire_markers(state);
        if stage_done {
            self.successor_due();
        }
        self.publish(state);
        if !state.animation_cues.socket_requests.is_empty() {
            let models = state.matrices();
            state.animation_cues.sockets.clear();
            for (entity, bones) in &state.animation_cues.socket_requests {
                if let Some(p) = self.players.get(entity) {
                    let slot = state.compiled.indices[entity];
                    if !state.compiled.enabled[slot] {
                        continue;
                    }
                    if let Ok(globals) = p.asset.skeleton.globals(&p.pose) {
                        for bone in bones {
                            if let Some(&i) = p.asset.skeleton.indices.get(bone) {
                                state.animation_cues.sockets.insert(
                                    (entity.clone(), bone.clone()),
                                    models[slot] * globals[i],
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn uses_screen_pointer(&self) -> bool {
        self.parts.any()
    }
    fn screen_pointer(&mut self, state: &mut RuntimeState, pointer: &ScreenPointer) -> Result<()> {
        self.parts_pointer(state, pointer);
        Ok(())
    }
    fn save_state(&self, state: &RuntimeState) -> Option<Result<Value>> {
        let saved = SavedAnimation {
            players: self
                .players
                .iter()
                .map(|(id, p)| (id.clone(), p.save()))
                .collect(),
            fired: self.fired,
            emit_fault: self.emit_fault.clone(),
            finished: state.animation_cues.finished.iter().cloned().collect(),
            sockets: state
                .animation_cues
                .sockets
                .iter()
                .map(|((entity, bone), matrix)| SavedSocket {
                    entity: entity.clone(),
                    bone: bone.clone(),
                    matrix: *matrix,
                })
                .collect(),
            stage: self.choreo.save(),
            picks: self.parts.save(),
            pending: state.animation_cues.pending.clone(),
            attached: self.attachments.save(),
        };
        Some(serde_json::to_value(saved).map_err(Into::into))
    }
    fn load_state(&mut self, state: &mut RuntimeState, value: &Value) -> Result<()> {
        let saved: SavedAnimation = serde_json::from_value(value.clone())?;
        ensure!(
            saved.players.keys().eq(self.players.keys()),
            "checkpoint animation players do not match the content"
        );
        let mut queued = std::collections::BTreeSet::new();
        for cue in &saved.pending {
            ensure!(
                queued.insert(&cue.entity)
                    && (0.0..=10.0).contains(&cue.fade_seconds)
                    && (-8.0..=8.0).contains(&cue.speed),
                "invalid checkpoint pending animation play for {}",
                cue.entity
            );
            ensure!(
                self.players
                    .get(&cue.entity)
                    .is_some_and(|p| p.clips.contains_key(&cue.clip)),
                "checkpoint queues clip {} on {}, which the content does not have",
                cue.clip,
                cue.entity
            );
        }
        for (id, s) in &saved.players {
            let p = self.players.get_mut(id).expect("same keys");
            at(&component_path(id), p.load(s, state.control_suppressed(id)))?;
        }
        self.fired = saved.fired;
        self.emit_fault = saved.emit_fault;
        state.animation_cues.finished = saved
            .finished
            .into_iter()
            .filter(|id| self.players.contains_key(id))
            .collect();
        for socket in saved.sockets {
            ensure!(
                socket.matrix.is_finite()
                    && state
                        .animation_cues
                        .socket_requests
                        .get(&socket.entity)
                        .is_some_and(|bones| bones.contains(&socket.bone)),
                "invalid checkpoint animation socket"
            );
            ensure!(
                state
                    .animation_cues
                    .sockets
                    .insert((socket.entity, socket.bone), socket.matrix)
                    .is_none(),
                "duplicate checkpoint animation socket"
            );
        }
        self.choreo.load(saved.stage.as_ref())?;
        self.parts.load(saved.picks.as_ref())?;
        (self.attachments).load(state, &self.players, saved.attached)?;
        self.attachments.publish(state);
        state.animation_cues.pending = saved.pending;
        self.publish(state);
        Ok(())
    }
    fn validate(&self, _: &RuntimeState) -> Result<()> {
        for p in self.players.values() {
            ensure!(p.fault.is_none(), "animation fault: {:?}", p.fault);
            p.asset.skeleton.globals(&p.pose)?;
        }
        Ok(())
    }
    fn command(
        &mut self,
        state: &mut RuntimeState,
        capability: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<Value>> {
        if capability != "animation" {
            return None;
        }
        Some((|| {
            if action == "stage" {
                return self.start_stage(state, choreo::stage_arg(args)?);
            }
            if action == "stage_speed" {
                return Ok(self.set_stage_speed(state, choreo::stage_speed_arg(args)?));
            }
            if action == "stage_stop" {
                choreo::stage_stop_args(args)?;
                return Ok(self.stop_stage());
            }
            if action == "pick" {
                return self.pick_command(state, args);
            }
            if action == "attach" {
                return self.attach_command(state, args);
            }
            if action == "inspect" {
                let entity = args
                    .get("entity")
                    .and_then(Value::as_str)
                    .context("entity required")?;
                let old = self
                    .players
                    .get(entity)
                    .with_context(|| format!("animation entity missing: {entity}"))?;
                let args: InspectArgs = serde_json::from_value(args.clone())?;
                return old.inspect_command(&args);
            }
            let (entity, mut p) = self.prepare(state, action, args)?;
            if action == "play" {
                state.animation_cues.finished.remove(&entity);
                // The command is the newest request: an older queued play must not undo it.
                state.animation_cues.pending.retain(|c| c.entity != entity);
            }
            let response = p.inspect(&[], false)?;
            // A command never changes the asset or skinning mode: the committed copy keeps
            // the skinned snapshot, reused if its pose and morph weights are unchanged.
            if let Some(old) = self.players.get(&entity) {
                p.skinned.take_from(&old.skinned);
            }
            self.players.insert(entity, p);
            self.publish(state);
            Ok(response)
        })())
    }
    fn check_command(
        &self,
        state: &RuntimeState,
        capability: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<()>> {
        if capability != "animation" {
            return None;
        }
        Some(match action {
            "stage" => choreo::stage_arg(args).and_then(|s| self.stage_plan(state, s).map(drop)),
            "stage_speed" => choreo::stage_speed_arg(args).map(drop),
            "stage_stop" => choreo::stage_stop_args(args),
            "pick" => Ok(()),
            "attach" => self.plan_attach(state, args).map(drop),
            "inspect" => args
                .get("entity")
                .and_then(Value::as_str)
                .and_then(|e| self.players.get(e))
                .context("animation entity missing")
                .and_then(|p| {
                    let a: InspectArgs = serde_json::from_value(args.clone())?;
                    p.check_bones(&a.bones)
                }),
            _ => self.prepare(state, action, args).map(drop),
        })
    }
    fn transfer(
        &mut self,
        old: &dyn RuntimeSystem,
        previous: &RuntimeState,
        next: &mut RuntimeState,
    ) -> Result<()> {
        if previous.compiled.source.id != next.compiled.source.id {
            return Ok(());
        }
        let old = old
            .as_any()
            .downcast_ref::<Self>()
            .context("animation transfer type")?;
        self.fired = old.fired;
        self.emit_fault.clone_from(&old.emit_fault);
        for (id, p) in &mut self.players {
            // The world has already transferred the live transforms, including parents.
            let mut reevaluate = p
                .rig
                .as_mut()
                .is_some_and(|rig| rig.set_model(rig::model_of(next, next.compiled.indices[id])));
            if let Some(previous) = old.players.get(id) {
                // The running clip continues only while the new revision still has it (a
                // clip started by `animation.play` may have been removed); otherwise the
                // player starts as authored.
                let active_kept = previous
                    .active
                    .as_ref()
                    .is_none_or(|c| p.clips.contains_key(c));
                if p.config.asset == previous.config.asset
                    && p.config.retarget == previous.config.retarget
                {
                    // The same playback continues only while its clip exists and the clip that
                    // would play does not change: the authored clip is unchanged, or the newly
                    // authored clip is the one already playing (started at runtime). Any other
                    // newly authored clip starts as authored (time 0, markers fresh) instead of
                    // inheriting the old clip's time.
                    if active_kept
                        && (p.config.clip == previous.config.clip
                            || p.config.clip == previous.active)
                    {
                        p.time = previous.time;
                        // Markers already passed do not fire again.
                        p.marker_fresh = previous.marker_fresh;
                        p.active = previous.active.clone();
                        // An edited `playing` applies, like `speed` and `looping`.
                        if p.config.playing == previous.config.playing {
                            p.playing = previous.playing;
                        }
                        if p.config.speed == previous.config.speed {
                            p.speed = previous.speed;
                            p.ramp = previous.ramp;
                        }
                        if p.config.looping == previous.config.looping {
                            p.looping = previous.looping;
                        }
                    }
                    // Runtime part visibility and morph overrides survive edits of the same
                    // asset; an edited `hidden` list is applied.
                    if p.asset.key == previous.asset.key {
                        p.morph_manual.clone_from(&previous.morph_manual);
                        if p.config.hidden == previous.config.hidden {
                            p.hidden = previous.hidden;
                        }
                    }
                    reevaluate = true;
                }
                if p.config.asset == previous.config.asset {
                    if let (Some(a), Some(b)) = (&mut p.rig, &previous.rig) {
                        a.carry(b);
                        reevaluate = true;
                    }
                }
                // A controller keeps its state and parameters by name across edits (live
                // graph editing in Play), as long as the entity keeps the same controller.
                if let (Some(a), Some(b)) = (&mut p.animator, &previous.animator) {
                    if a.id == b.id {
                        a.state = a.compiled.carry(&b.compiled, &b.state);
                        a.last_position = b.last_position;
                        a.ignored_cues = b.ignored_cues;
                        p.marker_fresh = previous.marker_fresh;
                        reevaluate = true;
                    }
                }
            }
            let suppressed =
                next.control_suppressed(id) & (ControlFlags::LOOK_AT | ControlFlags::GROUND_IK);
            if reevaluate || !suppressed.is_empty() {
                p.evaluate(0., suppressed)?;
            }
        }
        let (state_before, state_after) = (previous, &*next);
        self.choreo.transfer(&old.choreo, |id| {
            let (Some(p), Some(previous)) = (self.players.get(id), old.players.get(id)) else {
                return false;
            };
            p.asset.key == previous.asset.key
                && p.source.key == previous.source.key
                && p.config.retarget == previous.config.retarget
                && p.playhead() == previous.playhead()
                && p.playing == previous.playing
                && p.looping == previous.looping
                && p.speed == previous.speed
                && p.ramp == previous.ramp
                && p.animator.as_ref().map(|a| &a.id) == previous.animator.as_ref().map(|a| &a.id)
                // An edited controller graph (e.g. a motion's authored speed) can change how
                // fast the stage progresses, so a live stage speed does not carry over it.
                && p.animator.as_ref().is_none_or(|a| {
                    authored_controller(state_before, &a.id)
                        == authored_controller(state_after, &a.id)
                })
        });
        self.parts.transfer(&old.parts);
        (self.attachments).transfer(&old.attachments, next, &self.players);
        self.attachments.publish(next);
        self.attachments.place(next, &self.players);
        self.publish(next);
        Ok(())
    }
    fn extract(&self, state: &RuntimeState, frame: &mut RenderFrame) {
        let models = state.matrices();
        for (id, p) in &self.players {
            let slot = state.compiled.indices[id];
            if !state.compiled.enabled[slot] {
                continue;
            }
            let model = models[slot];
            if let Ok(vertices) =
                p.skinned
                    .get(&p.asset, &p.pose, p.config.skinning, &p.morph_weights)
            {
                frame.meshes.push(MeshFrame {
                    id: id.clone(),
                    asset: p.asset.clone(),
                    vertices,
                    model,
                    material: state.compiled.entities[slot]
                        .material
                        .as_ref()
                        .map(|m| m.id.clone()),
                    material_slots: state.compiled.entities[slot].material_slots.clone(),
                    surface: state.compiled.entities[slot].surface,
                    hidden: p.hidden,
                    style: p.style.clone(),
                    style_space: p.style.as_ref().map_or([Mat4::IDENTITY; 2], |s| {
                        crate::mesh_style::spaces(s, model, |b| {
                            crate::mesh_style::bone_global(&p.asset.skeleton, &p.pose, b)
                        })
                    }),
                    cast_shadow: true,
                    shown: true,
                    static_geometry: false,
                    pass_bounds: None,
                    lightmap: None,
                });
            }
            if p.config.debug_skeleton {
                if let Ok(g) = p.asset.skeleton.globals(&p.pose) {
                    for (i, b) in p.asset.skeleton.source.bones.iter().enumerate() {
                        if let Some(parent) = b.parent {
                            let a = model.transform_point3(g[parent].w_axis.truncate());
                            let b = model.transform_point3(g[i].w_axis.truncate());
                            let d = b - a;
                            if d.length() > 0.001 {
                                let m = Mat4::from_scale_rotation_translation(
                                    Vec3::new(0.006, d.length(), 0.006),
                                    Quat::from_rotation_arc(Vec3::Y, d.normalize()),
                                    (a + b) * 0.5,
                                );
                                frame
                                    .instances
                                    .push(Instance::new(m, [1., 0.4, 0.1], 1., false));
                            }
                        }
                    }
                }
            }
            if let Some(rig) = &p.rig {
                rig.debug_draw(&p.asset.skeleton, &p.pose, model, &mut frame.instances);
            }
        }
    }
    fn metrics(&self) -> BTreeMap<String, Value> {
        let mut out = json!({"players":self.players.iter().map(|(id,p)|{let (clip,time)=p.playhead();let mut v=json!({"clip":clip,"time":time,"playing":p.playing,"bones":p.pose.local.len(),"vertices":p.asset.vertices.len(),"retargeted":p.retarget.is_some(),"ik":p.ik_results,"fault":p.fault});if let Some(a)=&p.animator{v["controller"]=a.describe();}p.describe_extras(&mut v);
            if let Some(r)=&p.rig{v["rig"]=r.metrics();}(id.clone(),v)}).collect::<BTreeMap<_,_>>()});
        // Only when used, so worlds without markers keep their observation (and state_hash).
        if self.fired > 0 {
            out["markers_fired"] = json!(self.fired);
        }
        if let Some(f) = &self.emit_fault {
            out["emit_fault"] = json!(f);
        }
        if let Some(stage) = self.choreo.metrics(&self.players) {
            out["stage"] = stage;
        }
        if let Some(pick) = self.parts.metrics() {
            out["pick"] = pick;
        }
        if let Some(attached) = self.attachments.metrics() {
            out["attached"] = attached;
        }
        BTreeMap::from([("animation".into(), out)])
    }
}

impl AnimationSystem {
    /// `animation.ACTION args` applied to a copy of the entity's player (nothing changes
    /// here): the command commits it, `check_command` (batches) only checks it.
    fn prepare(
        &self,
        state: &RuntimeState,
        action: &str,
        args: &Value,
    ) -> Result<(String, Controller)> {
        let entity = args
            .get("entity")
            .and_then(Value::as_str)
            .context("entity required")?;
        let old = self
            .players
            .get(entity)
            .with_context(|| format!("animation entity missing: {entity}"))?;
        let mut p = old.clone();
        match action {
            "play" => p.play(serde_json::from_value(args.clone())?)?,
            "seek" => {
                let a: SeekArgs = serde_json::from_value(args.clone())?;
                if let Some(c) = &p.animator {
                    anyhow::bail!(
                        "this entity is driven by animation controller {}; seek applies to clip playback (set controller parameters with animation.param)",
                        c.id
                    );
                }
                // Stored the way a step leaves it: wrapped into a loop, clamped otherwise.
                p.time = match p.active.as_ref().and_then(|id| p.clips.get(id)) {
                    Some(clip) if p.looping && clip.source.duration > 0.0 => {
                        a.seconds.rem_euclid(clip.source.duration)
                    }
                    Some(clip) => a.seconds.clamp(0.0, clip.source.duration.max(0.0)),
                    None => a.seconds,
                };
                p.playing = !a.paused;
                p.fade = None;
                // A jump fires nothing on the way; only a seek to 0 restarts the markers.
                p.marker_fresh = a.seconds == 0.0;
            }
            "ik" => {
                let a: IkArgs = serde_json::from_value(args.clone())?;
                a.validate()?;
                let mut bound = None;
                let mut c =
                    p.ik.get(&a.id)
                        .context("IK constraint missing")?
                        .source
                        .clone();
                match (a.target, a.socket) {
                    (Some(target), None) => {
                        c.target = target;
                        c.socket = None;
                    }
                    (None, Some(socket)) => {
                        self.check_socket(state, &socket)?;
                        bound = self.socket_now(state, entity, &socket);
                        c.socket = Some(socket);
                    }
                    // Only the weight or the pole changes.
                    _ => bound = p.rig.as_ref().and_then(|rig| rig.ik_target(&a.id)),
                }
                if let Some(pole) = a.pole {
                    c.pole = pole
                }
                if let Some(weight) = a.weight {
                    p.ik_ramps.remove(&a.id);
                    if a.ramp_seconds > 0.0 {
                        let ramp = (c.weight, weight, 0.0, a.ramp_seconds);
                        p.ik_ramps.insert(a.id.clone(), ramp);
                    } else {
                        c.weight = weight
                    }
                }
                p.ik.insert(a.id.clone(), Arc::new(c.compile(&p.asset.skeleton)?));
                p.rebind_ik();
                if let Some(rig) = &mut p.rig {
                    rig.set_ik_point(&a.id, bound);
                }
            }
            "grounding" => {
                let a: GroundArgs = serde_json::from_value(args.clone())?;
                let rig = p.rig.as_mut();
                let set = rig.is_some_and(|rig| rig.set_grounding(a.enabled));
                ensure!(set, "{entity} has no working animation.ground_ik");
            }
            "morph" => {
                let a: MorphArgs = serde_json::from_value(args.clone())?;
                a.validate()?;
                p.morph(&a)?;
            }
            "visibility" => {
                let a: VisibilityArgs = serde_json::from_value(args.clone())?;
                let parts = p.asset.parts(&a.group);
                ensure!(
                    parts != [0; 4],
                    "no primitive named {} (parts: {})",
                    clipped(&a.group, 64),
                    part_names(&p.asset)
                );
                for (h, x) in p.hidden.iter_mut().zip(parts) {
                    if a.visible {
                        *h &= !x;
                    } else {
                        *h |= x;
                    }
                }
            }
            "twist" => {
                let a: TwistArgs = serde_json::from_value(args.clone())?;
                let mut c = p
                    .config
                    .twists
                    .get(&a.id)
                    .context("twist constraint missing")?
                    .clone();
                c.enabled = a.enabled;
                p.twists
                    .insert(a.id, Arc::new(c.compile(&p.asset.skeleton)?));
            }
            "bone" => {
                let a: BoneArgs = serde_json::from_value(args.clone())?;
                let i = p.asset.skeleton.bone(&a.bone)?;
                p.overrides.insert(i, a.rotation);
            }
            "speed" => {
                let a: SpeedArgs = serde_json::from_value(args.clone())?;
                if a.ramp_seconds > 0.0 {
                    p.ramp = Some((p.speed, a.speed, 0.0, a.ramp_seconds));
                } else {
                    p.speed = a.speed;
                    p.ramp = None;
                }
            }
            "param" => {
                let a: ParamArgs = serde_json::from_value(args.clone())?;
                let c = p.animator.as_mut().with_context(|| {
                    format!(
                        "{entity} has no animation.controller (parameters belong to controllers)"
                    )
                })?;
                c.compiled.set_param(&mut c.state, &a.name, a.value)?;
            }
            _ => anyhow::bail!("unknown animation action {action}"),
        }
        p.evaluate(0., state.control_suppressed(entity))?;
        Ok((entity.to_owned(), p))
    }
}

/// A compiled `animation.library.markers` entry.
#[derive(Clone)]
struct CMarker {
    at: f32,
    event: Option<usize>,
    cue: Option<String>,
}

/// A `behavior.program` event the animation system emits, with the optional text fields it
/// fills (`entity`, `clip`) when the program declares them.
struct EventInfo {
    name: String,
    entity: bool,
    clip: bool,
}

fn event_index(
    events: &mut Vec<EventInfo>,
    program: Option<&Value>,
    name: &str,
    path: &str,
) -> Result<usize> {
    if let Some(i) = events.iter().position(|e| e.name == name) {
        return Ok(i);
    }
    let fields = program
        .and_then(|p| {
            p.pointer(&format!(
                "/events/{}/fields",
                axiom_core::local::escape(name)
            ))
        })
        .and_then(Value::as_object);
    let Some(fields) = fields else {
        return Err(axiom_core::Diagnostic::error(
            "undeclared_event",
            path,
            format!("animation emits {name}, which behavior.program does not declare"),
        ));
    };
    events.push(EventInfo {
        name: name.to_owned(),
        entity: fields.contains_key("entity"),
        clip: fields.contains_key("clip"),
    });
    Ok(events.len() - 1)
}

/// Markers by clip and the events they and `animation.player.on_end` emit.
type Markers = (BTreeMap<String, Vec<CMarker>>, Vec<EventInfo>);

/// Compiles the markers; unknown events, unknown audio cues and a missing
/// `behavior.execute` / `audio.events` system are errors.
fn compile_markers(
    state: &RuntimeState,
    lib: &Library,
    players: &mut BTreeMap<String, Controller>,
) -> Result<Markers> {
    let source = &state.compiled.source;
    let program = source.resources.get("behavior.program");
    let audio: Option<axiom_core::audio::AudioLibrary> = source
        .resources
        .get("audio.library")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()?;
    let mut events = vec![];
    let mut markers = BTreeMap::new();
    let mut cues = false;
    for (clip, list) in &lib.markers {
        let path = format!(
            "/resources/animation.library/markers/{}",
            axiom_core::local::escape(clip)
        );
        let mut out = vec![];
        for m in list {
            let event = m
                .event
                .as_deref()
                .map(|e| event_index(&mut events, program, e, &path))
                .transpose()?;
            if let Some(cue) = &m.cue {
                cues = true;
                let known = audio
                    .as_ref()
                    .is_some_and(|a| a.cues.contains_key(cue) || a.clips.contains_key(cue));
                if !known {
                    return Err(axiom_core::Diagnostic::error(
                        "unknown_cue",
                        path,
                        format!("marker cue {cue} is not in audio.library"),
                    ));
                }
            }
            out.push(CMarker {
                at: m.at,
                event,
                cue: m.cue.clone(),
            });
        }
        markers.insert(clip.clone(), out);
    }
    // A marker past the end of a clip a player has would never fire.
    for (clip, list) in &markers {
        for p in players.values() {
            if let Some(c) = p.clips.get(clip) {
                let d = c.source.duration;
                if let Some(m) = list.iter().find(|m: &&CMarker| m.at > d + 1e-4) {
                    return Err(axiom_core::Diagnostic::error(
                        "marker_out_of_range",
                        format!(
                            "/resources/animation.library/markers/{}",
                            axiom_core::local::escape(clip)
                        ),
                        format!("marker at {} s is past the end of {clip} ({d} s)", m.at),
                    ));
                }
            }
        }
    }
    for (id, p) in players.iter_mut() {
        if let Some(e) = p.config.on_end.clone() {
            let path = format!("{}/on_end", component_path(id));
            p.on_end = Some(event_index(&mut events, program, &e, &path)?);
        }
    }
    ensure!(
        events.is_empty() || source.systems.iter().any(|s| s == "behavior.execute"),
        "animation marker / on_end events need the behavior.execute system"
    );
    ensure!(
        !cues || source.systems.iter().any(|s| s == "audio.events"),
        "animation marker cues need the audio.events system"
    );
    Ok((markers, events))
}

/// Calls `hit(Some(marker))` for every marker of a clip `duration` seconds long crossed
/// going from `prev` to `end` (seconds; unwrapped for loops; `prev < 0` includes time 0),
/// and `hit(None)` for every completed cycle. A loop fires each marker once per iteration
/// (at most 8 iterations per step); a one-shot stops at its end.
fn crossings(
    list: &[CMarker],
    duration: f32,
    looping: bool,
    prev: f32,
    end: f32,
    mut hit: impl FnMut(Option<&CMarker>),
) {
    if end <= prev || duration <= 0.0 || !end.is_finite() {
        return;
    }
    if !looping {
        let end = end.min(duration);
        for m in list.iter().filter(|m| prev < m.at && m.at <= end) {
            hit(Some(m));
        }
        if prev < duration && duration <= end {
            hit(None);
        }
        return;
    }
    // Cycles count from the one holding `prev`: its position in that cycle (an exact remainder)
    // plus this step's length, so a long time over a short clip neither saturates nor
    // overflows the cycle index, and `prev / duration` overflowing to infinity (an unnormalized
    // checkpoint time over a tiny clip) cannot drop the step.
    let (prev, end) = if prev > 0.0 {
        let at = prev.rem_euclid(duration);
        (at, at + (end - prev))
    } else {
        (prev, end)
    };
    if end <= prev || !end.is_finite() {
        return;
    }
    let last = ((end / duration).floor() as u32).min(8);
    for k in 0..=last {
        let base = k as f32 * duration;
        if k >= 1 && prev < base && base <= end {
            hit(None);
        }
        for m in list.iter().filter(|m| m.at <= duration) {
            let t = base + m.at;
            if prev < t && t <= end {
                hit(Some(m));
            }
        }
    }
}

impl AnimationSystem {
    /// Delivers the markers and `on_end` events this step crossed and refreshes the
    /// one-shot `finished` set (FSM `clip_finished`). No allocation unless something fires.
    fn fire_markers(&mut self, state: &mut RuntimeState) {
        let tick = state.tick;
        let Self {
            players,
            markers,
            events,
            fired,
            emit_fault,
            ..
        } = self;
        let mut out = Delivery {
            state,
            events,
            fired,
            fault: emit_fault,
            tick,
        };
        for (id, p) in players.iter_mut() {
            let crossing = p.crossing.take();
            let exit = p.exit_crossing.take();
            if crossing.is_some() {
                p.marker_fresh = false;
            }
            let primary = match &p.animator {
                Some(a) => a.compiled.primary(&a.state),
                None => p.active.as_deref().and_then(|c| {
                    let d = p.clips.get(c)?.source.duration;
                    Some((c, d, p.looping))
                }),
            };
            let finished = match &p.animator {
                Some(a) => a.compiled.finished(&a.state),
                None => primary.is_some_and(|(_, d, looping)| !looping && p.time >= d),
            };
            let finished_set = &mut out.state.animation_cues.finished;
            let listed = finished_set.contains(id);
            if finished && !listed {
                finished_set.insert(id.clone());
            } else if !finished && listed {
                finished_set.remove(id);
            }
            // The state a transition left finishes its last step first.
            if let (Some((left, prev, end)), Some(a)) = (exit, &p.animator) {
                if let Some((clip, duration, looping)) = a.compiled.primary_of(&a.state, left) {
                    let list = markers.get(clip).map_or(&[][..], Vec::as_slice);
                    out.cross(
                        id,
                        clip,
                        list,
                        (duration, looping),
                        (prev, end, true),
                        p.on_end,
                    );
                }
            }
            let (Some(crossing), Some((clip, duration, looping))) = (crossing, primary) else {
                continue;
            };
            let list = markers.get(clip).map_or(&[][..], Vec::as_slice);
            out.cross(id, clip, list, (duration, looping), crossing, p.on_end);
        }
    }
}

/// Where marker / end events of one step go.
struct Delivery<'a> {
    state: &'a mut RuntimeState,
    events: &'a [EventInfo],
    fired: &'a mut u64,
    fault: &'a mut Option<String>,
    tick: u64,
}

impl Delivery<'_> {
    /// Fires what `crossing` (prev, end, normalized?) passes in `clip`.
    fn cross(
        &mut self,
        entity: &str,
        clip: &str,
        list: &[CMarker],
        (duration, looping): (f32, bool),
        (prev, end, normalized): (f32, f32, bool),
        on_end: Option<usize>,
    ) {
        if list.is_empty() && on_end.is_none() {
            return;
        }
        let scale = if normalized { duration } else { 1.0 };
        crossings(list, duration, looping, prev * scale, end * scale, |m| {
            let (event, cue) = match m {
                Some(m) => (m.event, m.cue.as_deref()),
                None => (on_end, None),
            };
            if let Some(cue) = cue {
                self.state.audio.emit(self.tick, cue);
                *self.fired += 1;
            }
            if let Some(e) = event {
                self.emit(e, entity, clip);
            }
        });
    }

    fn emit(&mut self, event: usize, entity: &str, clip: &str) {
        let info = &self.events[event];
        let mut fields = BTreeMap::new();
        if info.entity {
            fields.insert("entity".to_owned(), Scalar::Text(entity.to_owned()));
        }
        if info.clip {
            fields.insert("clip".to_owned(), Scalar::Text(clip.to_owned()));
        }
        let result = match self.state.gameplay.as_mut() {
            Some(g) => g.command(
                &RuntimeCommand::Emit {
                    event: info.name.clone(),
                    fields,
                },
                self.tick,
            ),
            None => Err(anyhow::anyhow!("behavior.execute is not running")),
        };
        match result {
            Ok(()) => *self.fired += 1,
            Err(e) => {
                self.fault
                    .get_or_insert_with(|| format!("emit {}: {e:#}", info.name));
            }
        }
    }
}

/// Checkpoint form of one player: everything `step` / commands change at runtime. Bones and
/// controller states are saved by name, so a mismatch fails loudly instead of misbinding.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedPlayer {
    clip: Option<String>,
    time: f32,
    playing: bool,
    speed: f32,
    looping: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ramp: Option<(f32, f32, f32, f32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fade: Option<SavedFade>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    overrides: BTreeMap<String, Quat>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    ik: BTreeMap<String, axiom_animation::ik::TwoBoneIk>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    ik_ramps: BTreeMap<String, (f32, f32, f32, f32)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    twists: BTreeMap<String, bool>,
    marker_fresh: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    controller: Option<SavedController>,
    /// `animation.morph` overrides by target name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    morphs: BTreeMap<String, SavedMorph>,
    /// Hidden primitives (material IDs) when they differ from the authored `hidden`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hidden: Option<Vec<String>>,
    /// Spring / look-at / IK socket state (players with a rig only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rig: Option<rig::SavedRig>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedMorph {
    weight: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ramp: Option<(f32, f32, f32, f32)>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedPhase {
    name: String,
    loops: u32,
    frac: f32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedFade {
    from: Vec<Trs>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    from_morph: Vec<f32>,
    elapsed: f32,
    duration: f32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedLayer {
    state: String,
    loops: u32,
    frac: f32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedController {
    id: String,
    current: SavedLayer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous: Option<SavedLayer>,
    fade: f32,
    fade_duration: f32,
    params: BTreeMap<String, f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_transition: Option<u16>,
    fired: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_position: Option<[f32; 3]>,
    ignored_cues: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    layers: Vec<SavedPhase>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedSocket {
    entity: String,
    bone: String,
    matrix: Mat4,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedAnimation {
    players: BTreeMap<String, SavedPlayer>,
    #[serde(default)]
    fired: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    emit_fault: Option<String>,
    /// Entities whose one-shot clip had finished (FSM `clip_finished` reads it first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    finished: Vec<String>,
    /// Last sampled sockets, which VFX can read before the next animation step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sockets: Vec<SavedSocket>,
    /// `animation.choreography` state (worlds with stages; absent in older checkpoints).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stage: Option<choreo::SavedStage>,
    /// `animation.parts` click counters (worlds with parts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    picks: Option<parts::SavedPicks>,
    /// Plays queued by commands or other systems and not applied yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending: Vec<PlayArgs>,
    /// What each entity with `animation.attachment` hangs on.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    attached: BTreeMap<String, Option<axiom_animation::attach::Holder>>,
}

fn save_layer(c: &controller::Compiled, l: &controller::Layer) -> SavedLayer {
    SavedLayer {
        state: c.states[l.state as usize].clone(),
        loops: l.loops,
        frac: l.frac,
    }
}

fn load_layer(c: &controller::Compiled, l: &SavedLayer) -> Result<controller::Layer> {
    let state = c
        .states
        .iter()
        .position(|s| *s == l.state)
        .with_context(|| format!("checkpoint names unknown controller state {}", l.state))?;
    ensure!(
        l.frac.is_finite() && (0.0..=1.0).contains(&l.frac),
        "invalid checkpoint controller time"
    );
    Ok(controller::Layer {
        state: state as u16,
        loops: l.loops,
        frac: l.frac,
    })
}

impl Controller {
    fn save(&self) -> SavedPlayer {
        let bones = &self.asset.skeleton.source.bones;
        SavedPlayer {
            clip: self.active.clone(),
            time: self.time,
            playing: self.playing,
            speed: self.speed,
            looping: self.looping,
            ramp: self.ramp,
            fade: self.fade.as_ref().map(|f| SavedFade {
                from: f.from.local.clone(),
                from_morph: f.from_morph.clone(),
                elapsed: f.elapsed,
                duration: f.duration,
            }),
            overrides: self
                .overrides
                .iter()
                .map(|(&i, &q)| (bones[i].id.clone(), q))
                .collect(),
            ik: self
                .ik
                .iter()
                .map(|(id, c)| (id.clone(), c.source.clone()))
                .collect(),
            ik_ramps: self.ik_ramps.clone(),
            twists: self
                .twists
                .iter()
                .map(|(id, t)| (id.clone(), t.source.enabled))
                .collect(),
            marker_fresh: self.marker_fresh,
            rig: self.rig.as_ref().map(|r| r.save()),
            controller: self.animator.as_ref().map(|a| {
                let c = &a.compiled;
                SavedController {
                    id: a.id.to_string(),
                    current: save_layer(c, &a.state.current),
                    previous: a.state.previous.as_ref().map(|l| save_layer(c, l)),
                    fade: a.state.fade,
                    fade_duration: a.state.fade_duration,
                    params: c
                        .params
                        .iter()
                        .enumerate()
                        .map(|(i, n)| (n.clone(), a.state.params[i]))
                        .collect(),
                    last_transition: a.state.last_transition,
                    fired: a.state.fired,
                    last_position: a.last_position,
                    ignored_cues: a.ignored_cues,
                    layers: (0..c.layer_count())
                        .map(|i| SavedPhase {
                            name: c.layer_name(i).to_owned(),
                            loops: a.state.layers[i].loops,
                            frac: a.state.layers[i].frac,
                        })
                        .collect(),
                }
            }),
            morphs: self
                .morph_manual
                .iter()
                .zip(&self.asset.morphs.targets)
                .filter_map(|(m, t)| {
                    Some((
                        t.id.clone(),
                        SavedMorph {
                            weight: m.value?,
                            ramp: m.ramp,
                        },
                    ))
                })
                .collect(),
            hidden: (self.hidden != self.authored_hidden())
                .then(|| self.hidden_ids().into_iter().map(str::to_owned).collect()),
        }
    }

    fn load(&mut self, s: &SavedPlayer, suppressed: ControlFlags) -> Result<()> {
        let finite = |x: f32| x.is_finite();
        ensure!(
            finite(s.time) && finite(s.speed) && s.speed.abs() <= 8.0,
            "invalid checkpoint playback"
        );
        if let Some(clip) = &s.clip {
            ensure!(
                self.clips.contains_key(clip),
                "checkpoint clip {clip} not found"
            );
        }
        self.active = s.clip.clone();
        self.time = s.time;
        self.playing = s.playing;
        self.speed = s.speed;
        self.looping = s.looping;
        self.ramp = s.ramp;
        self.marker_fresh = s.marker_fresh;
        let bones = self.asset.skeleton.source.bones.len();
        self.fade = match &s.fade {
            Some(f) => {
                ensure!(
                    f.from.len() == bones
                        && finite(f.elapsed)
                        && finite(f.duration)
                        && f.duration > 0.0,
                    "invalid checkpoint fade"
                );
                for t in &f.from {
                    t.validate()?;
                }
                ensure!(
                    f.from_morph.is_empty() || f.from_morph.len() == self.morph_sampled.len(),
                    "checkpoint fade morph weights do not match the content"
                );
                ensure!(
                    f.from_morph.iter().all(|w| w.is_finite()),
                    "invalid checkpoint fade morph weight"
                );
                Some(Fade {
                    from: Pose {
                        local: f.from.clone(),
                    },
                    from_morph: if f.from_morph.is_empty() {
                        self.morph_sampled.clone()
                    } else {
                        f.from_morph.clone()
                    },
                    elapsed: f.elapsed,
                    duration: f.duration,
                })
            }
            None => None,
        };
        self.overrides.clear();
        for (bone, q) in &s.overrides {
            ensure!(
                q.is_finite() && (q.length_squared() - 1.0).abs() < 0.001,
                "invalid checkpoint bone override"
            );
            self.overrides.insert(self.asset.skeleton.bone(bone)?, *q);
        }
        ensure!(
            s.ik.keys().eq(self.ik.keys()) && s.twists.keys().eq(self.twists.keys()),
            "checkpoint IK / twist constraints do not match the content"
        );
        for (id, c) in &s.ik {
            self.ik
                .insert(id.clone(), Arc::new(c.compile(&self.asset.skeleton)?));
        }
        for (id, (from, to, elapsed, duration)) in &s.ik_ramps {
            ensure!(
                self.ik.contains_key(id)
                    && [from, to].iter().all(|w| (0.0..=1.0).contains(*w))
                    && (0.0..=60.0).contains(duration)
                    && (0.0..=*duration).contains(elapsed)
                    && *duration > 0.0,
                "invalid checkpoint IK ramp {id}"
            );
        }
        self.ik_ramps.clone_from(&s.ik_ramps);
        for (id, enabled) in &s.twists {
            let mut t = self.twists[id].source.clone();
            t.enabled = *enabled;
            self.twists
                .insert(id.clone(), Arc::new(t.compile(&self.asset.skeleton)?));
        }
        self.rebind_ik();
        rig::load_rig(self, s.rig.as_ref())?;
        match (&mut self.animator, &s.controller) {
            (None, None) => {}
            (Some(a), Some(saved)) => {
                ensure!(
                    *a.id == *saved.id,
                    "checkpoint controller {} does not match {}",
                    saved.id,
                    a.id
                );
                let c = a.compiled.clone();
                let mut state = c.start();
                state.current = load_layer(&c, &saved.current)?;
                state.previous = saved
                    .previous
                    .as_ref()
                    .map(|l| load_layer(&c, l))
                    .transpose()?;
                ensure!(
                    finite(saved.fade) && finite(saved.fade_duration),
                    "invalid checkpoint cross-fade"
                );
                state.fade = saved.fade;
                state.fade_duration = saved.fade_duration;
                ensure!(
                    saved.params.len() == c.params.len(),
                    "checkpoint controller parameters do not match the content"
                );
                for (name, v) in &saved.params {
                    let i = c
                        .param(name)
                        .with_context(|| format!("checkpoint names unknown parameter {name}"))?;
                    ensure!(v.is_finite(), "invalid checkpoint parameter {name}");
                    state.params[i] = *v;
                }
                state.last_transition = saved.last_transition;
                state.fired = saved.fired;
                ensure!(
                    saved.layers.len() == c.layer_count()
                        && saved
                            .layers
                            .iter()
                            .enumerate()
                            .all(|(i, l)| l.name == c.layer_name(i)),
                    "checkpoint controller layers do not match the content"
                );
                for (i, l) in saved.layers.iter().enumerate() {
                    ensure!(
                        l.frac.is_finite() && (0.0..=1.0).contains(&l.frac),
                        "invalid checkpoint layer time"
                    );
                    state.layers[i] = controller::Phase {
                        loops: l.loops,
                        frac: l.frac,
                    };
                }
                a.state = state;
                a.last_position = saved.last_position;
                a.ignored_cues = saved.ignored_cues;
            }
            _ => anyhow::bail!("checkpoint controller layout does not match the content"),
        }
        self.morph_manual.fill(ManualMorph::default());
        for (name, m) in &s.morphs {
            let i = self
                .asset
                .morphs
                .index(name)
                .with_context(|| format!("checkpoint names unknown morph target {name}"))?;
            ensure!(
                m.weight.is_finite()
                    && m.ramp.is_none_or(|(a, b, e, d)| {
                        [a, b, e, d].iter().all(|x| x.is_finite()) && d > 0.0
                    }),
                "invalid checkpoint morph weight {name}"
            );
            self.morph_manual[i] = ManualMorph {
                value: Some(m.weight),
                ramp: m.ramp,
            };
        }
        self.hidden = match &s.hidden {
            None => self.authored_hidden(),
            Some(ids) => {
                let mut mask = [0; 4];
                for id in ids {
                    let i = self
                        .asset
                        .materials
                        .iter()
                        .position(|m| m.id == *id)
                        .with_context(|| format!("checkpoint names unknown primitive {id}"))?;
                    mask[i / 64] |= 1 << (i % 64);
                }
                mask
            }
        };
        self.evaluate(0.0, suppressed)
    }
    /// The parts `animation.player.hidden` hides (validated when the player was built).
    fn authored_hidden(&self) -> PartMask {
        let mut mask = [0; 4];
        for g in &self.config.hidden {
            for (h, p) in mask.iter_mut().zip(self.asset.parts(g)) {
                *h |= p;
            }
        }
        mask
    }
}

/// Primitives an error message lists, and the bytes it spends on them.
const PART_NAMES_SHOWN: usize = 16;
const PART_NAMES_BYTES: usize = 1024;
/// The primitives of `asset` for error messages: material IDs with their group names, bounded
/// (the rest are counted and `animation.inspect` with `parts:true` lists all).
/// The whole list, the "+N more" hint included, stays within [`PART_NAMES_BYTES`]: entries
/// are measured before anything is formatted, and the hint's room is reserved.
fn part_names(asset: &Asset) -> String {
    use std::fmt::Write;
    const MORE: &str = " more (animation.inspect with parts:true lists all)";
    // "; +" and up to 20 digits.
    let budget = PART_NAMES_BYTES - (MORE.len() + 23);
    let mut out = String::new();
    let mut shown = 0;
    for m in &asset.materials {
        let groups = m
            .groups
            .iter()
            .fold(0usize, |n, g| n.saturating_add(g.len()).saturating_add(2));
        // `id (a, b)`: the id, " (" + ")" and the groups with ", " between them.
        let len = m.id.len().saturating_add(groups.saturating_add(1));
        let sep = if shown > 0 { 2 } else { 0 };
        if shown == PART_NAMES_SHOWN || out.len().saturating_add(sep).saturating_add(len) > budget {
            break;
        }
        if shown > 0 {
            out.push_str("; ");
        }
        out.push_str(&m.id);
        if !m.groups.is_empty() {
            out.push_str(" (");
            for (i, g) in m.groups.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(g);
            }
            out.push(')');
        }
        shown += 1;
    }
    let more = asset.materials.len() - shown;
    if more > 0 {
        if shown > 0 {
            out.push_str("; ");
        }
        let _ = write!(out, "+{more}{MORE}");
    }
    out
}

/// At most `max` bytes of `text` (cut at a character boundary, marked with "…") for echoing
/// caller input in an error.
fn clipped(text: &str, max: usize) -> std::borrow::Cow<'_, str> {
    if text.len() <= max {
        return text.into();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end]).into()
}

#[cfg(test)]
mod review_tests {
    use super::*;

    #[test]
    fn marker_crossings_after_a_far_seek_into_a_tiny_loop_do_not_overflow() {
        let list = [CMarker {
            at: 0.0,
            event: None,
            cue: None,
        }];
        // 86400 s / 10 us = 8.64e9 cycles: the absolute cycle index exceeds u32.
        let (mut ends, mut markers) = (0, 0);
        crossings(&list, 1e-5, true, 86400.0, 86400.0 + 1.0 / 60.0, |m| {
            if m.is_some() {
                markers += 1
            } else {
                ends += 1
            }
        });
        assert!(ends <= 8 && markers <= 9, "{ends} {markers}");
        assert!(ends > 0);
        // An ordinary loop is unchanged: 1 s clip, from 0.95 to 1.05 crosses the wrap once.
        let (mut ends, mut markers) = (0, 0);
        crossings(&list, 1.0, true, 0.95, 1.05, |m| {
            if m.is_some() {
                markers += 1
            } else {
                ends += 1
            }
        });
        assert_eq!((ends, markers), (1, 1));
        // Later cycles count the same as early ones.
        let (mut ends, mut markers) = (0, 0);
        crossings(&list, 1.0, true, 10.95, 11.05, |m| {
            if m.is_some() {
                markers += 1
            } else {
                ends += 1
            }
        });
        assert_eq!((ends, markers), (1, 1));
    }

    #[test]
    fn part_lists_in_errors_stay_within_their_byte_budget() {
        // Review R4 F14 (round 2): huge group names and the "+N more" hint stay inside 1 KiB,
        // and an invalid selector is echoed clipped.
        let world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/character-lab"),
            &crate::installed_registry().authoring,
        )
        .unwrap()
        .world;
        let mut r = crate::world::WorldRuntime::new(world, 1, crate::installed_registry()).unwrap();
        let system = r.system_mut::<AnimationSystem>().unwrap();
        let mut asset = (*system.players["face"].asset).clone();
        let template = asset.materials[0].clone();
        asset.materials = (0..40)
            .map(|i| {
                let mut m = template.clone();
                m.id = format!("m{i}");
                m.groups = vec!["g".repeat(300), "h".repeat(300)];
                m
            })
            .collect();
        let names = part_names(&asset);
        assert!(names.len() <= PART_NAMES_BYTES, "{}", names.len());
        assert!(names.ends_with("parts:true lists all)"), "{names}");
        // Entries that nearly fill the budget: the hint must still fit.
        for m in &mut asset.materials {
            m.groups = vec!["g".repeat(118)];
        }
        let names = part_names(&asset);
        assert!(names.len() <= PART_NAMES_BYTES, "{}", names.len());
        assert!(names.ends_with("parts:true lists all)"), "{names}");
        // Short names: 16 shown, the rest counted, still within budget.
        for m in &mut asset.materials {
            m.groups = vec!["g".repeat(30)];
        }
        let names = part_names(&asset);
        assert!(names.len() <= PART_NAMES_BYTES, "{}", names.len());
        assert!(names.contains("+24 more"), "{names}");
        // One entry larger than the whole budget.
        asset.materials.truncate(1);
        asset.materials[0].groups = vec!["g".repeat(5000)];
        let names = part_names(&asset);
        assert!(
            names.len() <= PART_NAMES_BYTES && names.starts_with("+1 more"),
            "{names}"
        );
        // An invalid selector through the command.
        // The action schema already caps the selector at 256 characters.
        let long = "x".repeat(250);
        let e = r
            .command(&RuntimeCommand::Call {
                capability: "animation".into(),
                action: "visibility".into(),
                args: json!({"entity":"face","group":long,"visible":false}),
            })
            .unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.contains("no primitive named xxx") && e.contains("x…"),
            "{e}"
        );
        assert!(e.len() <= PART_NAMES_BYTES + 256, "{}", e.len());
    }

    #[test]
    fn an_unnormalized_checkpoint_time_over_a_tiny_loop_still_fires_its_first_step() {
        // Review R4 F3 (round 2): an old checkpoint may hold time = 86400 for a 1e-35 s loop;
        // `prev / duration` is infinite there, which used to drop the whole step.
        let list = [CMarker {
            at: 0.0,
            event: None,
            cue: None,
        }];
        let (mut ends, mut markers) = (0, 0);
        crossings(&list, 1e-35, true, 86400.0, 86400.0 + 1.0 / 60.0, |m| {
            if m.is_some() {
                markers += 1
            } else {
                ends += 1
            }
        });
        assert!(ends > 0 && markers > 0, "{ends} {markers}");
        assert!(ends <= 8 && markers <= 9, "{ends} {markers}");
    }

    #[test]
    fn a_timeline_scrub_draws_the_clip_morph_weights_with_its_pose() {
        let world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/character-lab"),
            &crate::installed_registry().authoring,
        )
        .unwrap()
        .world;
        let mut r = crate::world::WorldRuntime::new(world, 1, crate::installed_registry()).unwrap();
        let system = r.system_mut::<AnimationSystem>().unwrap();
        let live = system.players["face"].morph_weights.clone();
        let duration = system.players["face"].clips["pulse"].source.duration;
        let at = duration * 0.5;
        // What the clip itself gives at the playhead.
        let mut probe = system.players["face"].clone();
        probe.time = at;
        probe.looping = false;
        probe.evaluate(0.0, ControlFlags::empty()).unwrap();
        let expected = probe.morph_weights.clone();
        assert_ne!(expected, live, "the fixture's weights move over the clip");
        let scrub = system.begin_scrub("face", "pulse", at).unwrap();
        assert_eq!(system.players["face"].morph_weights, expected);
        system.end_scrub(scrub);
        assert_eq!(system.players["face"].morph_weights, live);
        // An unmoved playhead reuses the cached pair.
        let scrub = system.begin_scrub("face", "pulse", at).unwrap();
        assert_eq!(system.players["face"].morph_weights, expected);
        system.end_scrub(scrub);
        assert_eq!(system.players["face"].morph_weights, live);
    }
}
