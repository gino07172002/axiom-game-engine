//! Pelvis grounding and analytic limb planting on a horizontal plane.
use super::{finite_in, RigScratch};
use crate::{ik, *};
use std::collections::BTreeMap;

pub const MAX_GROUND_CONTACTS: usize = 16;
pub const MAX_GROUND_CHAINS: usize = 8;

pub const GROUND_IK: &str = "animation.ground_ik";

/// One sphere contact checked for whole-body pelvis grounding (`bone` world Y - `radius`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct GroundContact {
    pub bone: String,
    /// Surface thickness below the bone joint (meters, 0..1).
    pub radius: f32,
}
impl Default for GroundContact {
    fn default() -> Self {
        Self {
            bone: String::new(),
            radius: 0.04,
        }
    }
}

/// One two-bone limb chain planted near the floor while its middle joint is high enough.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct GroundChain {
    pub root: String,
    pub middle: String,
    pub end: String,
    /// Height of `end` bone joint above the floor contact surface when planted (meters).
    pub foot_height: f32,
    /// Pole offset in `hips`-rotated model space controlling the bend plane (e.g. `[0, 0, 1]` for knees forward).
    pub pole_offset: Vec3,
    /// Engage IK when `end` is within `snap_above` meters above `floor_y + foot_height`.
    pub snap_above: f32,
    /// Minimum height of `middle` joint above `floor_y` required to engage IK (skips kneeling/lying limbs).
    pub min_middle_y: f32,
    pub weight: f32,
    pub prevent_penetration: bool,
    pub enabled: bool,
}
impl Default for GroundChain {
    fn default() -> Self {
        Self {
            root: String::new(),
            middle: String::new(),
            end: String::new(),
            foot_height: 0.08,
            pole_offset: Vec3::new(0.0, 0.0, 1.0),
            snap_above: 0.14,
            min_middle_y: 0.22,
            weight: 1.0,
            prevent_penetration: true,
            enabled: true,
        }
    }
}

/// `animation.ground_ik` component: whole-body pelvis grounding + analytic two-bone foot/limb ground IK.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct GroundIkSet {
    pub hips: String,
    /// World-vertical offset in meters from the entity's world origin to the floor.
    pub floor_y: f32,
    pub contacts: Vec<GroundContact>,
    pub chains: BTreeMap<String, GroundChain>,
    pub max_pelvis_shift: f32,
    pub max_float_snap: f32,
    pub smoothing: f32,
    pub enabled: bool,
}
impl Default for GroundIkSet {
    fn default() -> Self {
        Self {
            hips: "hips".into(),
            floor_y: 0.0,
            contacts: vec![],
            chains: BTreeMap::new(),
            max_pelvis_shift: 0.35,
            max_float_snap: 0.45,
            smoothing: 0.03,
            enabled: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GroundIkState {
    pub pelvis_shift: f32,
    pub min_clearance: f32,
    active: u8,
}

impl GroundIkState {
    pub fn active_chains(&self) -> u32 {
        self.active.count_ones()
    }

    pub fn affected_pose(&self) -> bool {
        self.pelvis_shift != 0.0 || self.active != 0
    }
}

struct CompiledContact {
    bone: usize,
    radius: f32,
}

struct CompiledChain {
    root: usize,
    middle: usize,
    end: usize,
    foot_height: f32,
    pole_offset: Vec3,
    snap_above: f32,
    min_middle_y: f32,
    weight: f32,
    prevent_penetration: bool,
    enabled: bool,
}

pub struct CompiledGroundIk {
    hips: usize,
    floor_y: f32,
    contacts: Vec<CompiledContact>,
    chains: Vec<CompiledChain>,
    max_pelvis_shift: f32,
    max_float_snap: f32,
    smoothing: f32,
    enabled: bool,
}

impl GroundIkSet {
    pub fn validate(&self) -> Result<()> {
        ensure!(!self.hips.is_empty(), "ground_ik: hips bone required");
        ensure!(
            self.floor_y.is_finite()
                && finite_in(self.max_pelvis_shift, 0.0, 2.0)
                && finite_in(self.max_float_snap, 0.0, 4.0)
                && finite_in(self.smoothing, 0.0, 2.0),
            "ground_ik: invalid floor_y / shift / smoothing"
        );
        ensure!(
            self.contacts.len() <= MAX_GROUND_CONTACTS,
            "ground_ik: at most {MAX_GROUND_CONTACTS} contacts"
        );
        for c in &self.contacts {
            ensure!(
                !c.bone.is_empty() && finite_in(c.radius, 0.0, 1.0),
                "ground_ik: contact bone required and radius 0..1"
            );
        }
        ensure!(
            self.chains.len() <= MAX_GROUND_CHAINS,
            "ground_ik: at most {MAX_GROUND_CHAINS} chains"
        );
        for (id, c) in &self.chains {
            axiom_core::valid_id(id)?;
            ensure!(
                !c.root.is_empty()
                    && !c.middle.is_empty()
                    && !c.end.is_empty()
                    && finite_in(c.foot_height, 0.0, 1.0)
                    && c.pole_offset.try_normalize().is_some()
                    && finite_in(c.snap_above, 0.0, 1.0)
                    && finite_in(c.min_middle_y, -1.0, 2.0)
                    && finite_in(c.weight, 0.0, 1.0),
                "ground_ik chain {id}: invalid parameters"
            );
        }
        Ok(())
    }

    pub fn compile(&self, s: &CompiledSkeleton) -> Result<CompiledGroundIk> {
        self.validate()?;
        let hips = s.bone(&self.hips).context("ground_ik hips")?;
        let mut contacts = Vec::with_capacity(self.contacts.len());
        for c in &self.contacts {
            let bone = s
                .bone(&c.bone)
                .with_context(|| format!("ground_ik contact {}", c.bone))?;
            contacts.push(CompiledContact {
                bone,
                radius: c.radius,
            });
        }
        let hips_rest_rot = s.rest_global[hips].to_scale_rotation_translation().1;
        let mut chains = Vec::with_capacity(self.chains.len());
        for (id, c) in &self.chains {
            let root = s
                .bone(&c.root)
                .with_context(|| format!("ground_ik chain {id}"))?;
            let middle = s
                .bone(&c.middle)
                .with_context(|| format!("ground_ik chain {id}"))?;
            let end = s
                .bone(&c.end)
                .with_context(|| format!("ground_ik chain {id}"))?;
            ensure!(
                root != middle
                    && middle != end
                    && humanoid::ancestor(s, root, middle)
                    && humanoid::ancestor(s, middle, end),
                "ground_ik chain {id}: invalid bone hierarchy"
            );
            let [a, b, c_rest] = [root, middle, end].map(|i| s.rest_global[i].w_axis.truncate());
            ensure!(
                finite_in(a.distance(b), 1e-5, f32::MAX)
                    && finite_in(b.distance(c_rest), 1e-5, f32::MAX),
                "ground_ik chain {id}: invalid bone lengths"
            );
            if self.enabled && c.enabled && c.weight > 0.0 {
                ik::validate_scales(&s.rest_global, [root, middle, end])
                    .with_context(|| format!("ground_ik chain {id}"))?;
            }
            chains.push(CompiledChain {
                root,
                middle,
                end,
                foot_height: c.foot_height,
                pole_offset: hips_rest_rot.inverse() * c.pole_offset,
                snap_above: c.snap_above,
                min_middle_y: c.min_middle_y,
                weight: c.weight,
                prevent_penetration: c.prevent_penetration,
                enabled: c.enabled,
            });
        }
        Ok(CompiledGroundIk {
            hips,
            floor_y: self.floor_y,
            contacts,
            chains,
            max_pelvis_shift: self.max_pelvis_shift,
            max_float_snap: self.max_float_snap,
            smoothing: self.smoothing,
            enabled: self.enabled,
        })
    }
}

impl CompiledGroundIk {
    /// Rotations that could move an endpoint planted this evaluation. The end joint
    /// itself can rotate, as can bones in branches that don't lead to the endpoint.
    pub fn mark_claims(
        &self,
        s: &CompiledSkeleton,
        state: GroundIkState,
        claims: &mut [bool; MAX_BONES],
    ) {
        for (i, chain) in self.chains.iter().enumerate() {
            if state.active & (1 << i) != 0 {
                chain.mark_claims(s, claims);
            }
        }
    }

    /// Ground the pose and compute the next state. A zero-time re-evaluation reapplies
    /// the saved offset when smoothing is enabled. All distances are in world meters.
    pub fn apply(
        &self,
        s: &CompiledSkeleton,
        pose: &mut Pose,
        model: Mat4,
        dt: f32,
        previous_shift: f32,
        scratch: &mut RigScratch,
    ) -> Result<GroundIkState> {
        if !self.enabled {
            return Ok(GroundIkState::default());
        }
        let floor_y = self.floor_y + model.w_axis.y;
        let inv_model = model.inverse();
        ensure!(
            floor_y.is_finite() && inv_model.is_finite(),
            "ground_ik requires a finite floor and invertible entity transform"
        );
        let globals = &mut scratch.globals;
        s.globals_into(pose, globals)?;
        let min_clearance = self
            .contacts
            .iter()
            .map(|c| (model * globals[c.bone]).w_axis.y - c.radius - floor_y)
            .filter(|c| c.is_finite())
            .reduce(f32::min);
        let target_shift = min_clearance
            .filter(|&clearance| clearance <= self.max_float_snap)
            .map_or(0.0, |clearance| {
                (-clearance).clamp(-self.max_pelvis_shift, self.max_pelvis_shift)
            });
        let pelvis_shift = if self.smoothing > 0.0 {
            let k = -(-dt / self.smoothing).exp_m1();
            (previous_shift + (target_shift - previous_shift) * k)
                .clamp(-self.max_pelvis_shift, self.max_pelvis_shift)
        } else {
            target_shift
        };
        if pelvis_shift != 0.0 {
            let parent_world = s.source.bones[self.hips]
                .parent
                .map_or(model, |p| model * globals[p]);
            let offset = parent_world
                .inverse()
                .transform_vector3(Vec3::Y * pelvis_shift);
            ensure!(offset.is_finite(), "ground_ik hips parent is singular");
            pose.local[self.hips].translation += offset;
            if !self.chains.is_empty() {
                s.globals_into(pose, globals)?;
            }
        }

        let mut state = GroundIkState {
            pelvis_shift,
            min_clearance: min_clearance.unwrap_or(0.0),
            active: 0,
        };
        let mut claims = [false; MAX_BONES];
        for (i, chain) in self.chains.iter().enumerate() {
            if !claims[chain.root]
                && !claims[chain.middle]
                && chain.plant(s, pose, model, inv_model, floor_y, self.hips, globals)?
            {
                state.active |= 1 << i;
                chain.mark_claims(s, &mut claims);
            }
        }
        Ok(state)
    }
}

impl CompiledChain {
    fn mark_claims(&self, s: &CompiledSkeleton, claims: &mut [bool; MAX_BONES]) {
        let mut bone = self.end;
        while let Some(parent) = s.source.bones[bone].parent {
            claims[parent] = true;
            bone = parent;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn plant(
        &self,
        s: &CompiledSkeleton,
        pose: &mut Pose,
        model: Mat4,
        inv_model: Mat4,
        floor_y: f32,
        hips: usize,
        globals: &mut Vec<Mat4>,
    ) -> Result<bool> {
        if !self.enabled || self.weight <= 0.0 {
            return Ok(false);
        }
        let [a, b, c] = [self.root, self.middle, self.end].map(|i| globals[i].w_axis.truncate());
        let end_world = model.transform_point3(c);
        let target_y = floor_y + self.foot_height;
        let above = end_world.y - target_y;
        let middle_y = model.transform_point3(b).y;
        if !above.is_finite()
            || !middle_y.is_finite()
            || middle_y < floor_y + self.min_middle_y
            || above > self.snap_above
            || (above < 0.0 && !self.prevent_penetration)
        {
            return Ok(false);
        }
        // Fade during the outer 35% of the engagement band.
        let t = ((above / self.snap_above.max(1e-4) - 0.65) / 0.35).clamp(0.0, 1.0);
        let weight = self.weight * (1.0 - t * t * (3.0 - 2.0 * t));
        if weight <= 1e-4 {
            return Ok(false);
        }
        let l1 = a.distance(b);
        let l2 = b.distance(c);
        if !finite_in(l1, 1e-5, f32::MAX) || !finite_in(l2, 1e-5, f32::MAX) {
            return Ok(false);
        }
        ik::validate_scales(globals, [self.root, self.middle, self.end])?;
        let goal = inv_model.transform_point3(Vec3::new(end_world.x, target_y, end_world.z));
        let offset = goal - a;
        let distance = offset.length();
        if !distance.is_finite() {
            return Ok(false);
        }
        let direction = offset
            .try_normalize()
            .or_else(|| (c - a).try_normalize())
            .unwrap_or(Vec3::Y);
        let min = (l1 - l2).abs() + 1e-5;
        let d = distance.clamp(min, (l1 + l2 - 1e-5).max(min));
        let hips_rotation = globals[hips].to_scale_rotation_translation().1;
        let pole = b - a + hips_rotation * self.pole_offset;
        let middle = ik::bent_middle(a, l1, l2, d, direction, pole);

        let root = pose.local[self.root].rotation;
        let middle_rotation = pose.local[self.middle].rotation;
        let solved_root = ik::aim_bone(s, globals, self.root, b - a, middle - a);
        pose.local[self.root].rotation = solved_root;
        s.globals_into(pose, globals)?;
        let b = globals[self.middle].w_axis.truncate();
        let c = globals[self.end].w_axis.truncate();
        let solved_middle = ik::aim_bone(s, globals, self.middle, c - b, a + direction * d - b);
        pose.local[self.root].rotation = root.slerp(solved_root, weight).normalize();
        pose.local[self.middle].rotation = middle_rotation.slerp(solved_middle, weight).normalize();
        s.globals_into(pose, globals)?;
        Ok(true)
    }
}
