//! Client-authoritative vehicles still interpolate teleports and finish any
//! interpolation started before the player took control.
use super::*;
use crate::game::boats::Boat;
use horizon_client::collisions::SceneCollisions;

fn pose(position: Vec3, yaw: f32, pitch: f32) -> PosRot {
    PosRot {
        position: position.components(),
        yaw,
        pitch,
    }
}

fn point(at: PosRot) -> Vec3 {
    let [x, y, z] = at.position;
    Vec3::new(x, y, z)
}

/// `PositionMoveRotation.calculateAbsolute` for both the target and the old pose.
fn absolute(from: PosRot, p: &play::TeleportEntity) -> PosRot {
    use play::relative::{X, X_ROT, Y, Y_ROT, Z};
    let relative = |flag| p.relatives & flag != 0;
    PosRot {
        position: [0, 1, 2].map(|i| {
            let base = if relative([X, Y, Z][i]) {
                from.position[i]
            } else {
                0.0
            };
            base + p.position[i]
        }),
        yaw: (if relative(Y_ROT) { from.yaw } else { 0.0 }) + p.yaw,
        pitch: position_packet_pitch(from.pitch, p.pitch, relative(X_ROT)),
    }
}

impl Remote {
    /// `ClientLevel.addEntity` replaces the entity, not just its position.
    /// No step or travel delta belongs to a later occupant of this ID.
    pub(in crate::game) fn forget_interpolation(&mut self, id: i32) {
        self.stepped.remove(&id);
        self.lerps.remove(&id);
        if self.vehicle_step.is_some_and(|(vehicle, _)| vehicle == id) {
            self.vehicle_step = None;
        }
    }

    /// [`Self::forget_interpolation`] for every entity `keep` rejects, in one pass.
    pub(in crate::game) fn retain_interpolation(&mut self, keep: impl Fn(i32) -> bool) {
        self.stepped.retain(|&id, _| keep(id));
        self.lerps.retain(|&id, _| keep(id));
        if self.vehicle_step.is_some_and(|(vehicle, _)| !keep(vehicle)) {
            self.vehicle_step = None;
        }
    }

    /// `Entity.getClientPositionAndRotation`: use the active handler's target.
    fn vehicle_heading(&self, id: i32, at: PosRot) -> PosRot {
        if let Some(h) = self.stepped.get(&id) {
            h.heading(at)
        } else if let Some(l) = self.lerps.get(&id).filter(|l| l.steps > 0) {
            let (yaw, pitch) = l.rotation.unwrap_or((at.yaw, at.pitch));
            PosRot {
                position: l.target,
                yaw,
                pitch,
            }
        } else {
            at
        }
    }
}

impl Game<'_> {
    /// `ServerboundMoveVehiclePacket.fromEntity`: the destination until the last step.
    pub(in crate::game) fn vehicle_move(&self, id: u32, mut packet: S) -> S {
        if let (Some(r), S::MoveVehicle(p)) = (&self.remote, &mut packet) {
            let at = PosRot {
                position: p.position,
                yaw: p.yaw,
                pitch: p.pitch,
            };
            let to = r.vehicle_heading(id as i32, at);
            (p.position, p.yaw, p.pitch) = (to.position, to.yaw, to.pitch);
        }
        packet
    }

    /// `ClientPacketListener.handleMoveVehicle`: only a correction away from
    /// the current target cancels interpolation. A matching one is just echoed.
    pub(in crate::game) fn correct_vehicle(&mut self, id: u32, at: Vec3, to: Vec3) -> bool {
        let id = id as i32;
        let current = self
            .remote
            .as_ref()
            .map_or(at, |r| point(r.vehicle_heading(id, pose(at, 0.0, 0.0))));
        if !crate::game::remote_vehicles::snap_needed(current, to) {
            return false;
        }
        if let Some(r) = self.remote.as_mut() {
            if let Some(h) = r.stepped.get_mut(&id) {
                h.cancel();
            }
            r.lerps.remove(&id);
            r.vehicle_step = None;
        }
        true
    }

    /// `ClientPacketListener.setValuesFromPositionPacket`: true for a snap,
    /// when the caller must immediately seat the rider and answer. A snap
    /// does not cancel an in-flight interpolation; the reply keeps its target.
    pub(in crate::game) fn teleport_driven_vehicle(
        &mut self,
        p: &play::TeleportEntity,
        boat: Option<usize>,
    ) -> bool {
        use play::relative::{X, Y, Z};
        let id = p.id as u32;
        let at = if let Some(i) = boat {
            let b = &self.boats[i];
            pose(b.position, b.yaw, b.pitch)
        } else {
            let m = self.mob_index.get(&self.mobs, id).unwrap();
            pose(m.position, m.yaw, m.head_pitch)
        };
        let r = self.remote.as_mut().unwrap();
        let from = r.vehicle_heading(p.id, at);
        let to = absolute(from, p);
        let ticking = self
            .world
            .loaded(at.position[0].floor() as i32, at.position[2].floor() as i32);
        let interpolate = (ticking || p.relatives & (X | Y | Z) != 0)
            && point(from).distance_squared(point(to)) <= 4096.0;
        // Entity.getKnownMovement on a controlled vehicle follows its player.
        let motion = horizon_client::player_sync::relative_velocity(
            self.player.as_ref().map_or(Vec3::ZERO, |pl| pl.velocity),
            (from.yaw, from.pitch),
            (to.yaw, to.pitch),
            p.relatives,
            p.delta,
        );
        if let Some(t) = r.entities.get_mut(&p.id) {
            t.position = to.position;
        }
        if let Some(i) = boat {
            self.boats.update(i, |b| {
                b.velocity = motion;
                b.on_ground = p.on_ground;
                if interpolate {
                    if from != to || !r.lerps.contains_key(&p.id) {
                        r.lerps.insert(
                            p.id,
                            Lerp {
                                target: to.position,
                                rotation: Some((to.yaw, to.pitch)),
                                steps: 3,
                            },
                        );
                        r.vehicle_step = Some((p.id, at));
                    }
                } else {
                    let old = absolute(pose(b.previous, b.previous_yaw, b.pitch), p);
                    b.position = point(to);
                    b.previous = point(old);
                    (b.yaw, b.previous_yaw, b.pitch) = (to.yaw, old.yaw, to.pitch);
                }
            });
        } else {
            let m = self.mob_index.get_mut(&mut self.mobs, id).unwrap();
            m.velocity = motion;
            m.on_ground = p.on_ground;
            if interpolate {
                let pace = interpolation_pace(r.session.server_version());
                let h = r.stepped.entry(p.id).or_insert_with(|| {
                    SteppedInterpolation::paced(
                        horizon_client::lan::tracking::settings(&m.kind.id).1 as i32,
                        pace,
                    )
                });
                match h.interpolate_to(
                    at,
                    Some(Path::Linear(to.position)),
                    Some((to.yaw, to.pitch)),
                ) {
                    Start::Interpolating => r.vehicle_step = Some((p.id, at)),
                    Start::Unchanged => {}
                    Start::Snap(at) => place_interpolated(m, at),
                }
            } else {
                let old = absolute(pose(m.previous, m.previous_yaw, m.previous_head_pitch), p);
                m.position = point(to);
                m.previous = point(old);
                (m.yaw, m.previous_yaw) = (to.yaw, old.yaw);
                (m.head_pitch, m.previous_head_pitch) = (to.pitch, old.pitch);
            }
        }
        !interpolate
    }

    /// `AbstractInterpolationHandler.adjustInterpolationTargetFromDeltas`:
    /// carry the path by the motion since the last interpolation, not by the
    /// interpolation itself. Steering still turns a blocked destination.
    pub(in crate::game) fn adjust_vehicle_target(&mut self) {
        let Some((id, last)) = self.remote.as_mut().and_then(|r| r.vehicle_step.take()) else {
            return;
        };
        let (at, bounds, boat) = if let Some(b) = self.boats.iter().find(|b| b.id == id as u32) {
            (pose(b.position, b.yaw, b.pitch), b.bounds(), true)
        } else if let Some(m) = self.mob_index.get(&self.mobs, id as u32) {
            (pose(m.position, m.yaw, m.head_pitch), m.bounds(), false)
        } else {
            return;
        };
        let target = self.remote.as_ref().unwrap().vehicle_heading(id, at);
        let movement = point(at).subtract(point(last));
        let mut delta = pose(Vec3::ZERO, at.yaw - last.yaw, at.pitch - last.pitch);
        if movement.length_squared() > f64::from(1.0e-5_f32) {
            let area = bounds.move_by(point(target).subtract(point(last)));
            let mut scene = SceneCollisions {
                world: &self.world,
                binding: self.collision,
                subject: None,
            };
            if scene.unobstructed(area).unwrap_or(false)
                && if boat {
                    self.boat_obstacles(id as u32, area).is_empty()
                } else {
                    !self
                        .item_entity_collisions()
                        .iter()
                        .any(|b| b.intersects(area))
                }
            {
                delta.position = movement.components();
            }
        }
        let r = self.remote.as_mut().unwrap();
        if let Some(h) = r.stepped.get_mut(&id) {
            h.shift(delta);
        } else if let Some(l) = r.lerps.get_mut(&id) {
            for (p, d) in l.target.iter_mut().zip(delta.position) {
                *p += d;
            }
            if let Some((yaw, pitch)) = &mut l.rotation {
                *yaw += delta.yaw;
                *pitch += delta.pitch;
            }
        }
    }

    /// `Entity.commonTick`: interpolate before travelRidden. The caller
    /// restores the pre-step pose for frame interpolation after the mob tick.
    pub(in crate::game) fn step_driven_mount(&mut self, i: usize) -> Option<PosRot> {
        let relative_tick_speed = self.clock.relative_tick_speed();
        let r = self.remote.as_mut()?;
        let m = &mut self.mobs[i];
        let id = m.id as i32;
        let h = r.stepped.get_mut(&id)?;
        let at = h.interpolate(relative_tick_speed)?;
        let old = pose(m.position, m.yaw, m.head_pitch);
        place_interpolated(m, at);
        if h.active() {
            r.vehicle_step = Some((id, pose(m.position, m.yaw, m.head_pitch)));
        }
        Some(old)
    }

    /// `LinearInterpolationHandler.doInterpolate` before floatBoat and controlBoat.
    pub(in crate::game) fn step_driven_boat(&mut self, b: &mut Boat) {
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        let id = b.id as i32;
        let Some(l) = r.lerps.get_mut(&id) else {
            return;
        };
        let alpha = 1.0 / f64::from(l.steps);
        let [x, y, z] = l.target;
        b.position = b.position.lerp(Vec3::new(x, y, z), alpha);
        if let Some((yaw, pitch)) = l.rotation {
            b.yaw = (f64::from(b.yaw) + alpha * f64::from(wrap_degrees(yaw - b.yaw))) as f32;
            b.pitch = (f64::from(b.pitch) + alpha * f64::from(pitch - b.pitch)) as f32;
        }
        l.steps -= 1;
        if l.steps == 0 {
            r.lerps.remove(&id);
        } else {
            r.vehicle_step = Some((id, pose(b.position, b.yaw, b.pitch)));
        }
    }
}
