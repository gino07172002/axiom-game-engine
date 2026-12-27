//! Analytic two-bone IK in normalized model coordinates. Pole controls the bend plane.
use crate::*;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TwoBoneIk {
    pub root: String,
    pub middle: String,
    pub end: String,
    pub target: Vec3,
    pub pole: Vec3,
    #[serde(default = "one")]
    pub weight: f32,
    #[serde(default)]
    pub end_rotation: Option<Quat>,
    /// When set, `target` follows this socket (resolved by the runtime each step from the
    /// end of the previous step's poses); `target` is the fallback until it resolves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<Socket>,
    /// Straighten both segments toward the goal, keeping their lengths.
    #[serde(default, skip_serializing_if = "is_false")]
    pub aim_only: bool,
}
fn is_false(value: &bool) -> bool {
    !value
}
/// A point on another entity: its origin, or one of its bones when it has an
/// `animation.player`, plus `offset` in that bone's (or entity's) local space.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Socket {
    pub entity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bone: Option<String>,
    #[serde(default)]
    pub offset: Vec3,
}
impl Socket {
    pub fn validate(&self) -> Result<()> {
        axiom_core::valid_id(&self.entity)?;
        ensure!(
            self.bone
                .as_ref()
                .is_none_or(|b| !b.is_empty() && b.len() <= 256)
                && self.offset.is_finite(),
            "invalid socket bone / offset"
        );
        Ok(())
    }
}
fn one() -> f32 {
    1.
}
#[derive(Clone, Debug, Serialize)]
pub struct IkResult {
    pub reachable: bool,
    pub residual: f32,
    pub applied_weight: f32,
}
#[derive(Clone)]
pub struct CompiledIk {
    pub source: TwoBoneIk,
    root: usize,
    middle: usize,
    end: usize,
}
impl TwoBoneIk {
    pub fn compile(&self, s: &CompiledSkeleton) -> Result<CompiledIk> {
        ensure!(
            self.target.is_finite()
                && self.pole.is_finite()
                && self.weight.is_finite()
                && (0.0..=1.0).contains(&self.weight)
                && self
                    .end_rotation
                    .is_none_or(|q| q.is_finite() && (q.length_squared() - 1.).abs() < 0.001),
            "invalid IK settings"
        );
        if let Some(socket) = &self.socket {
            socket.validate()?;
        }
        let root = s.bone(&self.root)?;
        let middle = s.bone(&self.middle)?;
        let end = s.bone(&self.end)?;
        ensure!(
            root != middle
                && middle != end
                && humanoid::ancestor(s, root, middle)
                && humanoid::ancestor(s, middle, end),
            "invalid IK chain hierarchy"
        );
        let a = s.rest_global[root].w_axis.truncate();
        let b = s.rest_global[middle].w_axis.truncate();
        let c = s.rest_global[end].w_axis.truncate();
        ensure!(
            a.distance(b) > 1e-5 && b.distance(c) > 1e-5,
            "zero-length IK chain"
        );
        Ok(CompiledIk {
            source: self.clone(),
            root,
            middle,
            end,
        })
    }
}
impl CompiledIk {
    /// Mark the bones driven by an active constraint, including intermediate links.
    pub fn mark_claims(&self, s: &CompiledSkeleton, claims: &mut [bool; MAX_BONES]) {
        if self.source.weight > 0.0 {
            mark_chain(s, self.root, self.end, claims);
            if self.source.end_rotation.is_some() {
                claims[self.end] = true;
            }
        }
    }

    /// Whether solving this constraint would rotate a protected bone.
    pub fn rotates_claimed_bone(&self, claims: &[bool; MAX_BONES]) -> bool {
        claims[self.root]
            || claims[self.middle]
            || (self.source.end_rotation.is_some() && claims[self.end])
    }

    pub fn residual(&self, globals: &[Mat4], goal: Vec3) -> f32 {
        globals[self.end].w_axis.truncate().distance(goal)
    }

    /// Local rotations that are blended by this constraint.
    pub fn rotations(&self, pose: &Pose) -> [Quat; 3] {
        [self.root, self.middle, self.end].map(|bone| pose.local[bone].rotation)
    }

    /// Recover the blend starting point for a second solve after grounding.
    pub fn restore_rotations(&self, pose: &mut Pose, rotations: [Quat; 3]) {
        pose.local[self.root].rotation = rotations[0];
        pose.local[self.middle].rotation = rotations[1];
        if self.source.end_rotation.is_some() {
            pose.local[self.end].rotation = rotations[2];
        }
    }

    pub fn apply(&self, s: &CompiledSkeleton, pose: &mut Pose) -> Result<IkResult> {
        self.apply_to(s, pose, self.source.target)
    }
    /// [`Self::apply`] toward `goal` (model space) instead of the authored one.
    pub fn apply_to(&self, s: &CompiledSkeleton, pose: &mut Pose, goal: Vec3) -> Result<IkResult> {
        self.apply_to_with_scratch(s, pose, goal, &mut Vec::new())
    }

    /// Reuses the global matrix buffer for aim-only solves.
    pub fn apply_to_with_scratch(
        &self,
        s: &CompiledSkeleton,
        pose: &mut Pose,
        goal: Vec3,
        globals: &mut Vec<Mat4>,
    ) -> Result<IkResult> {
        ensure!(goal.is_finite(), "non-finite IK target");
        if self.source.aim_only {
            s.globals_into(pose, globals)?;
            let before = self.rotations(pose);
            let result = self.aim(s, pose, goal, before, globals);
            if result.is_err() {
                self.restore_rotations(pose, before);
            }
            return result;
        }
        let mut work = pose.clone();
        let g = s.globals(&work)?;
        let a = g[self.root].w_axis.truncate();
        let b = g[self.middle].w_axis.truncate();
        let c = g[self.end].w_axis.truncate();
        let l1 = a.distance(b);
        let l2 = b.distance(c);
        ensure!(l1 > 1e-6 && l2 > 1e-6, "collapsed IK chain");
        let offset = goal - a;
        let distance = offset.length();
        let direction = if distance > 1e-6 {
            offset / distance
        } else {
            (c - a).try_normalize().unwrap_or(Vec3::Y)
        };
        let min = (l1 - l2).abs() + 1e-5;
        let max = (l1 + l2 - 1e-5).max(min);
        let d = distance.clamp(min, max);
        let reachable = (min..=max + 1e-5).contains(&distance);
        if self.source.weight == 0.0 {
            return Ok(IkResult {
                reachable,
                residual: c.distance(goal),
                applied_weight: 0.0,
            });
        }
        validate_scales(&g, [self.root, self.middle, self.end])?;
        let middle = bent_middle(a, l1, l2, d, direction, self.source.pole - a);
        let target = a + direction * d;
        work.local[self.root].rotation = aim_bone(s, &g, self.root, b - a, middle - a);
        let g = s.globals(&work)?;
        let b = g[self.middle].w_axis.truncate();
        let c = g[self.end].w_axis.truncate();
        work.local[self.middle].rotation = aim_bone(s, &g, self.middle, c - b, target - b);
        if let Some(end) = self.source.end_rotation {
            let g = s.globals(&work)?;
            let p = s.source.bones[self.end]
                .parent
                .map_or(Quat::IDENTITY, |p| g[p].to_scale_rotation_translation().1);
            work.local[self.end].rotation = (p.inverse() * end).normalize();
        }
        let blended = Pose::blend(pose, &work, self.source.weight)?;
        let end = s.globals(&blended)?[self.end].w_axis.truncate();
        *pose = blended;
        Ok(IkResult {
            reachable,
            residual: end.distance(goal),
            applied_weight: self.source.weight,
        })
    }

    fn aim(
        &self,
        s: &CompiledSkeleton,
        pose: &mut Pose,
        goal: Vec3,
        before: [Quat; 3],
        globals: &mut Vec<Mat4>,
    ) -> Result<IkResult> {
        let [a, b, c] = [self.root, self.middle, self.end].map(|i| globals[i].w_axis.truncate());
        let first = b - a;
        let first_length = first.length();
        let second_length = b.distance(c);
        let length = first_length + second_length;
        ensure!(
            length.is_finite() && first_length > 1e-6 && second_length > 1e-6,
            "collapsed or non-finite IK chain"
        );
        let offset = goal - a;
        let distance = offset.length();
        let weight = self.source.weight;
        let reachable = (distance - length).abs() <= 1e-5;
        if weight > 0.0 {
            validate_scales(globals, [self.root, self.middle, self.end])?;
            let direction = offset
                .try_normalize()
                .or_else(|| (c - a).try_normalize())
                .unwrap_or_else(|| first.normalize());
            pose.local[self.root].rotation = aim_bone(s, globals, self.root, first, direction);
            s.globals_into(pose, globals)?;
            let second =
                globals[self.end].w_axis.truncate() - globals[self.middle].w_axis.truncate();
            pose.local[self.middle].rotation = aim_bone(s, globals, self.middle, second, direction);
            if let Some(end) = self.source.end_rotation {
                s.globals_into(pose, globals)?;
                let parent = s.source.bones[self.end].parent.map_or(Quat::IDENTITY, |p| {
                    globals[p].to_scale_rotation_translation().1
                });
                pose.local[self.end].rotation = (parent.inverse() * end).normalize();
            }
            if weight < 1.0 {
                for (bone, original) in [self.root, self.middle].into_iter().zip(before) {
                    let solved = &mut pose.local[bone].rotation;
                    *solved = original.slerp(*solved, weight).normalize();
                }
                if self.source.end_rotation.is_some() {
                    let solved = &mut pose.local[self.end].rotation;
                    *solved = before[2].slerp(*solved, weight).normalize();
                }
            }
            s.globals_into(pose, globals)?;
        }
        Ok(IkResult {
            reachable,
            residual: globals[self.end].w_axis.truncate().distance(goal),
            applied_weight: weight,
        })
    }
}

pub(crate) fn mark_chain(
    s: &CompiledSkeleton,
    root: usize,
    end: usize,
    claims: &mut [bool; MAX_BONES],
) {
    // Compiled chains have already checked that root is an ancestor of end.
    let mut bone = end;
    while let Some(parent) = s.source.bones[bone].parent {
        claims[parent] = true;
        if parent == root {
            break;
        }
        bone = parent;
    }
}

pub(crate) fn validate_scales(globals: &[Mat4], bones: [usize; 3]) -> Result<()> {
    for i in bones {
        let scale = globals[i].to_scale_rotation_translation().0;
        ensure!(
            scale.min_element() > 0.0 && scale.max_element() - scale.min_element() < 1e-4,
            "IK requires positive uniform bone scale; bake rig scale before solving"
        );
    }
    Ok(())
}

pub(crate) fn bent_middle(a: Vec3, l1: f32, l2: f32, d: f32, direction: Vec3, pole: Vec3) -> Vec3 {
    let bend = (pole - direction * pole.dot(direction))
        .try_normalize()
        .unwrap_or_else(|| {
            let axis = if direction.x.abs() < 0.7 {
                Vec3::X
            } else {
                Vec3::Y
            };
            (axis - direction * axis.dot(direction)).normalize()
        });
    let along = (l1 * l1 - l2 * l2 + d * d) / (2. * d);
    let height = (l1 * l1 - along * along).max(0.).sqrt();
    a + direction * along + bend * height
}

pub(crate) fn aim_bone(
    s: &CompiledSkeleton,
    globals: &[Mat4],
    i: usize,
    from: Vec3,
    to: Vec3,
) -> Quat {
    let delta = Quat::from_rotation_arc(from.normalize(), to.normalize());
    let parent = s.source.bones[i].parent.map_or(Quat::IDENTITY, |p| {
        globals[p].to_scale_rotation_translation().1
    });
    (parent.inverse() * delta * globals[i].to_scale_rotation_translation().1).normalize()
}
