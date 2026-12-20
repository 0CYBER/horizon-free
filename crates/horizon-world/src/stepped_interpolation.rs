//! How a client moves a living entity along the
//! positions its server sends (vanilla `SteppedInterpolationHandler`, which
//! `LivingEntity.createInterpolationHandler` gives every living entity on a
//! client): each position is a step the entity walks to in the type's update
//! interval (3 ticks for most mobs), one after the other, sped up while
//! steps pile up. A punched mob's first move, sent at once (`needsSync`),
//! thus takes three ticks to show, and the rest follow it.

use std::collections::VecDeque;

/// A position and rotation (`PositionAndRotation`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PosRot {
    pub position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
}

impl PosRot {
    /// `PositionAndRotation.is`: the same rotation and `Vec3.equals`
    /// position (`Double.compare`, so -0.0 is not 0.0).
    fn is(&self, position: [f64; 3], yaw: f32, pitch: f32) -> bool {
        self.yaw == yaw && self.pitch == pitch && same_position(self.position, position)
    }
}

/// `Vec3.equals`.
fn same_position(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).all(|i| a[i].to_bits() == b[i].to_bits())
}

/// `PositionPath`: where a move packet puts an entity, either straight
/// there or through the positions the server stepped it through, each
/// with the ticks it took.
#[derive(Clone, Debug, PartialEq)]
pub enum Path {
    Linear([f64; 3]),
    Stepped(Vec<([f64; 3], i32)>, bool),
}

impl Path {
    pub fn end(&self) -> [f64; 3] {
        match self {
            Path::Linear(p) => *p,
            Path::Stepped(steps, _) => steps.last().map_or([0.0; 3], |s| s.0),
        }
    }
}

/// What the client does with the entity when a packet arrives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Start {
    /// Moves on to it over the coming ticks.
    Interpolating,
    /// Already headed there: nothing changes.
    Unchanged,
    /// Is put there at once (`snapTo`): types with no update interval.
    Snap(PosRot),
}

/// `SteppedInterpolationHandler` and its `InterpolationData`.
#[derive(Clone, Debug)]
pub struct SteppedInterpolation {
    /// `AbstractInterpolationHandler.interpolationSteps`: the type's
    /// `updateInterval`.
    steps: i32,
    /// The data's own position and rotation: where the last packet said.
    target: PosRot,
    /// `currentStepPosRot`: the point reached after the last advance.
    last: PosRot,
    remaining: VecDeque<(PosRot, f32)>,
    total_weight: f32,
    remaining_ticks: f32,
}

/// `Mth.wrapDegrees(float)`.
fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// `Mth.lerp(float, float, float)`.
fn lerp(a: f32, from: f32, to: f32) -> f32 {
    from + a * (to - from)
}

/// `Mth.rotLerp`.
fn rot_lerp(a: f32, from: f32, to: f32) -> f32 {
    from + a * wrap_degrees(to - from)
}

impl SteppedInterpolation {
    /// The handler of an entity type whose update interval is `steps` ticks.
    pub fn new(steps: i32) -> Self {
        Self {
            steps,
            target: PosRot::default(),
            last: PosRot::default(),
            remaining: VecDeque::new(),
            total_weight: 0.0,
            remaining_ticks: 0.0,
        }
    }
    /// `hasActiveInterpolation`.
    pub fn active(&self) -> bool {
        self.remaining_ticks > 0.0
    }
    /// Where the entity is headed: the last packet's position and rotation
    /// while interpolating (`AbstractInterpolationHandler.interpolateTo`'s
    /// `current`), else where it is.
    pub fn heading(&self, entity: PosRot) -> PosRot {
        if self.active() { self.target } else { entity }
    }
    /// `AbstractInterpolationHandler.interpolateTo(path, yRot, xRot,
    /// hasRotation)` for an entity at `entity`: a packet without a position
    /// (`path` None) keeps the one it is headed for, one without a rotation
    /// the rotation.
    pub fn interpolate_to(
        &mut self,
        entity: PosRot,
        path: Option<Path>,
        rotation: Option<(f32, f32)>,
    ) -> Start {
        let current = self.heading(entity);
        let path = path.unwrap_or(Path::Linear(current.position));
        let (yaw, pitch) = rotation.unwrap_or((current.yaw, current.pitch));
        let end = path.end();
        if self.steps == 0 {
            self.cancel();
            return Start::Snap(PosRot {
                position: end,
                yaw,
                pitch,
            });
        }
        if self.active() && self.target.is(end, yaw, pitch) {
            return Start::Unchanged;
        }
        // SteppedInterpolationHandler.startInterpolating.
        if matches!(path, Path::Stepped(_, true)) {
            self.cancel();
        }
        if !self.active() {
            self.last = entity;
        }
        if same_position(end, self.target.position) {
            self.add_step(
                PosRot {
                    position: end,
                    yaw,
                    pitch,
                },
                self.steps,
            );
        } else {
            self.add_steps(&path, yaw, pitch);
        }
        self.target = PosRot {
            position: end,
            yaw,
            pitch,
        };
        self.remaining_ticks = self.steps as f32;
        Start::Interpolating
    }
    /// `cancel` (`InterpolationData.reset`).
    pub fn cancel(&mut self) {
        self.remaining.clear();
        self.remaining_ticks = 0.0;
        self.total_weight = 0.0;
    }
    /// `SteppedInterpolationHandler.InterpolationData.addDelta` and `addRotation`:
    /// keep the entire path relative to the motion of the client-driven entity.
    pub fn shift(&mut self, delta: PosRot) {
        let shift = |at: &mut PosRot| {
            for (p, d) in at.position.iter_mut().zip(delta.position) {
                *p += d;
            }
            at.yaw += delta.yaw;
            at.pitch += delta.pitch;
        };
        shift(&mut self.target);
        shift(&mut self.last);
        for (at, _) in &mut self.remaining {
            shift(at);
        }
    }
    /// `AbstractInterpolationHandler.interpolate`, once a client tick: where
    /// the entity is put, or None when there is nothing to walk.
    pub fn interpolate(&mut self) -> Option<PosRot> {
        if !self.active() {
            self.cancel();
            return None;
        }
        self.advance(1.0);
        Some(self.last)
    }
    /// `InterpolationData.addStep`.
    fn add_step(&mut self, step: PosRot, ticks: i32) {
        self.remaining.push_back((step, ticks as f32));
        self.total_weight += ticks as f32;
    }
    /// `InterpolationData.addSteps`: a stepped path's steps take their own
    /// ticks, turning by the share of the path each one ends.
    fn add_steps(&mut self, path: &Path, yaw: f32, pitch: f32) {
        match path {
            Path::Linear(p) => self.add_step(
                PosRot {
                    position: *p,
                    yaw,
                    pitch,
                },
                self.steps,
            ),
            Path::Stepped(steps, _) => {
                if yaw == self.target.yaw && pitch == self.target.pitch {
                    for (p, ticks) in steps {
                        self.add_step(
                            PosRot {
                                position: *p,
                                yaw,
                                pitch,
                            },
                            *ticks,
                        );
                    }
                    return;
                }
                let total: i64 = steps.iter().map(|s| i64::from(s.1)).sum();
                let mut offset = 0_i64;
                let (from_yaw, from_pitch) = (self.target.yaw, self.target.pitch);
                for (p, ticks) in steps {
                    offset += i64::from(*ticks);
                    let a = if total == 0 {
                        1.0
                    } else {
                        offset as f32 / total as f32
                    };
                    let step = PosRot {
                        position: *p,
                        yaw: rot_lerp(a, from_yaw, yaw),
                        pitch: lerp(a, from_pitch, pitch),
                    };
                    self.add_step(step, *ticks);
                }
            }
        }
    }
    /// Each packet gives the entire queued path another update interval.
    /// Advance by this tick's share of its remaining weight.
    fn advance(&mut self, ticks: f32) {
        let mut moved = ticks * self.total_weight / self.remaining_ticks;
        self.total_weight -= moved;
        self.remaining_ticks -= ticks;
        while let Some((step, weight)) = self.remaining.front_mut() {
            if moved < *weight {
                let a = moved / *weight;
                if a > 0.0 {
                    let (from, to) = (self.last.position, step.position);
                    self.last = PosRot {
                        position: [0, 1, 2].map(|i| from[i] + (to[i] - from[i]) * f64::from(a)),
                        yaw: rot_lerp(a, self.last.yaw, step.yaw),
                        pitch: lerp(a, self.last.pitch, step.pitch),
                    };
                }
                *weight -= moved;
                return;
            }
            moved -= *weight;
            self.last = *step;
            self.remaining.pop_front();
        }
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64) -> PosRot {
        PosRot {
            position: [x, 0.0, 0.0],
            yaw: 0.0,
            pitch: 0.0,
        }
    }

    #[test]
    fn a_position_takes_the_update_interval_to_reach() {
        let mut h = SteppedInterpolation::new(3);
        let mut entity = at(0.0);
        h.interpolate_to(entity, Some(Path::Linear([0.3, 0.0, 0.0])), None);
        let mut seen = Vec::new();
        while let Some(p) = h.interpolate() {
            entity = p;
            seen.push((p.position[0] * 1000.0).round() / 1000.0);
        }
        assert_eq!(seen, [0.1, 0.2, 0.3]);
        assert!(!h.active());
        assert_eq!(entity.position[0], 0.3);
    }

    #[test]
    fn steps_that_pile_up_are_walked_faster() {
        let mut h = SteppedInterpolation::new(3);
        let mut entity = at(0.0);
        let mut ticks = 0;
        for k in 1..=4 {
            h.interpolate_to(entity, Some(Path::Linear([f64::from(k), 0.0, 0.0])), None);
            if let Some(p) = h.interpolate() {
                entity = p;
            }
            ticks += 1;
        }
        while let Some(p) = h.interpolate() {
            entity = p;
            ticks += 1;
        }
        // Four packets a tick apart: 12 ticks of steps, walked in fewer.
        assert!(ticks < 12, "{ticks}");
        assert_eq!(entity.position[0], 4.0);
    }

    #[test]
    fn no_update_interval_snaps() {
        let mut h = SteppedInterpolation::new(0);
        let start = h.interpolate_to(
            at(0.0),
            Some(Path::Linear([2.0, 0.0, 0.0])),
            Some((90.0, 0.0)),
        );
        assert_eq!(
            start,
            Start::Snap(PosRot {
                position: [2.0, 0.0, 0.0],
                yaw: 90.0,
                pitch: 0.0
            })
        );
    }

    #[test]
    fn zero_tick_stepped_path_with_rotation_does_not_produce_nan() {
        let mut h = SteppedInterpolation::new(3);
        h.interpolate_to(
            at(0.0),
            Some(Path::Stepped(vec![([1.0, 0.0, 0.0], 0)], false)),
            Some((90.0, 15.0)),
        );
        let p = h.interpolate().unwrap();
        assert!(!p.yaw.is_nan() && !p.pitch.is_nan());
    }

    #[test]
    fn large_stepped_tick_counts_do_not_overflow() {
        let mut h = SteppedInterpolation::new(3);
        h.interpolate_to(
            at(0.0),
            Some(Path::Stepped(
                vec![([1.0, 0.0, 0.0], i32::MAX), ([2.0, 0.0, 0.0], i32::MAX)],
                false,
            )),
            Some((90.0, 0.0)),
        );
        let p = h.interpolate().unwrap();
        assert!(!p.yaw.is_nan() && !p.pitch.is_nan());
    }
}
