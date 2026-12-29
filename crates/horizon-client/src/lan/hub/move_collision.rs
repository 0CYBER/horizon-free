//! The collision part of `ServerGamePacketListenerImpl.handlePlayerPositionChange`, through the
//! guest's collision exclusions (arismoko/horizon#3717): a mod's boxes in which the level's blocks don't stop the
//! player are the same boxes its client moves it through.
use super::{BlockCollisionRegistry, Guest, Hub, TickCtx, World};
use crate::collisions::{EntityCollisions, SceneCollisions};
use crate::lan::{pullback::Cause, solids};
use horizon_core::geometry::{Aabb, Axis, COLLISION_EPSILON, ShapeOp, Vec3, VoxelShape};
use horizon_world::{
    block_collision_scan::{BlockCollisionScan, BlockCollisionWorld},
    collision_context::{CollisionContext, EntityContextKind},
    collision_exclusions::Excluding,
    entity_obstruction::EntityIdentity,
    world_movement::{
        CollisionCheckRequest, EntityMovementWorld, MovementRequest, no_world_collision,
        resolve_world_movement,
    },
};
use std::io;

pub(super) struct MoveCheck {
    pub(super) wrongly: bool,
    pub(super) refusal: Option<Cause>,
    pub(super) stands: bool,
    pub(super) vertical_collision: Option<(bool, bool)>,
}

impl Guest {
    pub fn sees_icicles_as_dripstone(&self) -> bool {
        self.sender
            .client_release()
            .is_some_and(|version| version.at_most(horizon_protocol::adapter::ServerVersion::V26_3))
    }

    /// Capture the client's shape choice before the replay borrows the guest.
    pub fn replay_motion<F>(
        &self,
        mut run: F,
    ) -> impl FnMut(&mut crate::motion::PlayerMotion, crate::sprint::Keys, bool) -> crate::Result<()>
    + use<F>
    where
        F: FnMut(&mut crate::motion::PlayerMotion, crate::sprint::Keys, bool) -> crate::Result<()>,
    {
        let dripstone = self.sees_icicles_as_dripstone();
        move |body, keys, sprinting| {
            horizon_world::dynamic_support::with_icicle_as_dripstone(dripstone, || {
                run(body, keys, sprinting)
            })
        }
    }

    pub fn safe_setback(
        &self,
        world: &World,
        collision: &BlockCollisionRegistry<'_>,
        border: &horizon_core::geometry::border::BorderGeometry,
        at: [f64; 3],
    ) -> [f64; 3] {
        self.with_client_collisions(|| {
            crate::lan::prediction::setback::safe_setback_position(
                world,
                collision,
                Some(border),
                self.dimensions(),
                &self.collision_exclusions,
                at,
            )
        })
    }

    pub(crate) fn with_client_collisions<T>(&self, run: impl FnOnce() -> T) -> T {
        horizon_world::dynamic_support::with_icicle_as_dripstone(
            self.sees_icicles_as_dripstone(),
            run,
        )
    }
}

impl Hub {
    /// The collision part of handlePlayerPositionChange: whether the move
    /// counts as moved wrongly (logged), and what refused it, if anything (the
    /// player is sent back where they were), and whether it came down onto something.
    #[cfg(test)]
    pub(super) fn collide(
        &self,
        i: usize,
        to: [f64; 3],
        ctx: &TickCtx,
    ) -> (bool, Option<Cause>, bool) {
        let check = self.collide_move(i, to, ctx);
        (check.wrongly, check.refusal, check.stands)
    }

    pub(super) fn collide_move(&self, i: usize, to: [f64; 3], ctx: &TickCtx) -> MoveCheck {
        let mut check = self.guests[i].with_client_collisions(|| self.collide_shapes(i, to, ctx));
        let g = &self.guests[i];
        if check.refusal.is_none()
            && !g.spectator()
            && !g.sleeping
            && ctx
                .collision
                .is_some_and(|binding| enters_a_base(g, to, ctx.world, binding))
        {
            check.refusal = Some(Cause::Block);
        }
        check
    }

    fn collide_shapes(&self, i: usize, to: [f64; 3], ctx: &TickCtx) -> MoveCheck {
        let g = &self.guests[i];
        // noPhysics (spectators) and sleepers move freely.
        let Some(binding) = ctx.collision else {
            return MoveCheck {
                wrongly: false,
                refusal: None,
                stands: false,
                vertical_collision: None,
            };
        };
        if g.spectator() || g.sleeping {
            return MoveCheck {
                wrongly: false,
                refusal: None,
                stands: false,
                vertical_collision: g.spectator().then_some((false, false)),
            };
        }
        // Entity.collide: the level's blocks, the entities that `canBeCollidedWith` the
        // player and the world border's walls (`CollisionGetter.borderCollision`, at the
        // player's x and z before the move).
        let entities = self
            .solids
            .for_player(&self.entity_colliders, g.entity_id as u32);
        let scene = EntityCollisions {
            blocks: SceneCollisions {
                world: ctx.world,
                binding,
                subject: None,
            },
            entities: &entities,
            border: Some((ctx.border.geometry(), [g.position[0], g.position[2]])),
        };
        // A Player-cause move through the move gate (arismoko/horizon#2414); the gate records the movement
        // unchanged and its delta is what the collision resolves.
        let requested = Vec3::new(
            to[0] - g.position[0],
            to[1] - g.position[1],
            to[2] - g.position[2],
        );
        let gate = crate::move_gate::armed(
            &self.loop_context,
            g.entity_id as u32,
            "minecraft:player",
            horizon_world::entity_move::MoverType::Player,
            requested,
        );
        let movement = gate.delta();
        // A listener's decision that is not the request (arismoko/horizon#2414, ruling 5): the
        // flag comes from the gate, not from comparing deltas here — a walk's
        // step is below «moved wrongly»'s threshold, and its cancel must
        // correct the guest all the same.
        let overridden = gate.overridden();
        // `player_move_check`: a mod may let a move the checks below refuse stand.
        // Not asked for the single-player owner, as the speed check never is.
        let owner = self.singleplayer_owner == Some(g.uuid);
        let allow = |reason| {
            !owner
                && crate::move_gate::move_check_allowed(&self.loop_context, g.uuid, &g.name, reason)
        };
        let check = check_scene_move(g, to, requested, movement, overridden, &allow, &[], scene);
        let refused = matches!(
            check.refusal,
            Some(Cause::Entity | Cause::Block | Cause::MovedWrongly)
        );
        if overridden || !refused {
            return check;
        }
        // The client moved against its own copies of the entities, which may be elsewhere
        // than the server's: a boat's top a 1/4096 step lower or a boat still settling sent a
        // player landing on it back into the air, again and again. What refuses it must stand
        // in the way of every copy the client could have.
        let reach = body(g, g.position)
            .union_bounds(body(g, to))
            .inflate(Vec3::new(0.6, 0.6, 0.6));
        // Its own shulker boxes' lids are behind the server's as well: what only the server's fills
        // is no wall, as long as nothing else is there.
        let heard = self.entities_heard(i);
        let lids: Vec<Aabb> = self
            .lids
            .near(&g.dimension, g.position)
            .unsure(heard.saturating_sub(crate::lan::lids::EARLY))
            .filter(|&([x, y, z], part)| {
                part.intersects(reach) && self.encoder.is_air(ctx.world.block(x, y, z).0)
            })
            .map(|(_, part)| part)
            .collect();
        let boats =
            check.refusal != Some(Cause::Block) && entities.iter().any(|b| b.intersects(reach));
        if lids.is_empty() && !boats {
            return check;
        }
        let certain = self.solids.certain(
            &g.dimension,
            &self.entity_colliders,
            heard,
            &reach,
            g.entity_id as u32,
        );
        let scene = EntityCollisions {
            blocks: SceneCollisions {
                world: ctx.world,
                binding,
                subject: None,
            },
            entities: &certain,
            border: Some((ctx.border.geometry(), [g.position[0], g.position[2]])),
        };
        let own = check_scene_move(g, to, requested, movement, false, &|_| false, &lids, scene);
        if own.refusal.is_none() { own } else { check }
    }

    /// The server tick guest `i`'s copies of the entities may still be from
    /// ([`solids::heard_since`]).
    pub(in crate::lan) fn entities_heard(&self, i: usize) -> u64 {
        let g = &self.guests[i];
        solids::heard_since(
            self.ticks,
            g.record.as_deref().and_then(|record| record.seen()),
            g.latency.load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    pub(in crate::lan) fn mod_box_supports(&self, g: &Guest, at: [f64; 3]) -> bool {
        !self.solids.mod_roots.is_empty()
            && self.solids.mod_support(
                &self.entity_colliders,
                g.entity_id as u32,
                at,
                g.dimensions().width,
            )
    }

    /// Whether guest `i`'s box at `at` rests on something: the same collision as a move's,
    /// exclusions included, cuts a little fall from there short. Unlike [`Self::collide`]'s
    /// `stands`, it doesn't need the move to have come down onto it: a client sends a landing
    /// already clipped to the floor.
    pub(super) fn supported(&self, i: usize, at: [f64; 3], ctx: &TickCtx) -> bool {
        let g = &self.guests[i];
        let Some(binding) = ctx.collision else {
            return false;
        };
        if self.mod_box_supports(g, at) {
            return true;
        }
        let mut scene = SceneCollisions {
            world: ctx.world,
            binding,
            subject: None,
        };
        g.with_client_collisions(|| {
            if g.collision_exclusions.is_empty() {
                return rests(g, at, &mut scene);
            }
            let boxes = g.collision_exclusions.boxes();
            rests(
                g,
                at,
                &mut Excluding {
                    world: &mut scene,
                    boxes,
                },
            )
        })
    }

    /// A relative teleport by `delta` to `to`, keeping the player's rotation and motion
    /// (`Relative.ALL`: X, Y, Z, Y_ROT, X_ROT, DELTA_X, DELTA_Y, DELTA_Z, ROTATE_DELTA).
    /// Used by `EntityRef::displace` so the client adds `delta` to its own position without
    /// snapping back over recent client-side movement or losing its look or velocity.
    pub fn displace_guest(&mut self, i: usize, to: [f64; 3], delta: [f64; 3]) {
        use horizon_protocol::packets::play::relative::{
            DELTA_X, DELTA_Y, DELTA_Z, ROTATE_DELTA, X, X_ROT, Y, Y_ROT, Z,
        };
        self.reset_flying_ticks(i);
        let relatives = X | Y | Z | Y_ROT | X_ROT | DELTA_X | DELTA_Y | DELTA_Z | ROTATE_DELTA;
        self.teleport_offset(i, Some(to), relatives, delta);
    }

    /// `ServerGamePacketListenerImpl.teleport`: store the absolute destination
    /// for confirmation, but send `offset` on relative position axes.
    pub(super) fn teleport_offset(
        &mut self,
        i: usize,
        position: Option<[f64; 3]>,
        relatives: i32,
        offset: [f64; 3],
    ) {
        use horizon_protocol::packets::play::{self, Clientbound as C};
        let ticks = self.ticks;
        self.guests.update(i, |g| {
            g.teleport_tick = ticks;
            g.moves_before_teleport = g.moves.len();
            g.held_ticket_chunk = Some(g.ticket_chunk()); // teleport has no move
            g.pending_move = None;
            g.movement_boundary = None;
            g.clear_player_displacements();
            if let Some(p) = position {
                g.position = p;
                (g.previous_position, g.first_good) = (p, p); // connection.resetPosition
            }
            g.last_reported = (g.position, [g.yaw, g.pitch]);
            // A launch's path starts where its release found the player: after a teleport the
            // hub has none to follow (the replay judges what is left of the spin).
            g.riptide_launch = None;
            // The client is still to hear the Respawn that ends its credits: only the
            // position sent with that one counts (`PlayerList.respawn`).
            if g.credits_pending {
                return;
            }
            g.teleport_counter = g.teleport_counter.wrapping_add(1) & 0x7FFF_FFFF;
            let id = g.teleport_counter;
            g.awaiting_teleport = Some((id, g.position));
            g.teleport_barrier_ping = None;
            use play::relative::{DELTA_X, DELTA_Y, DELTA_Z};
            g.awaiting_keeps_motion = relatives & (DELTA_X | DELTA_Y | DELTA_Z) != 0;
            let turn = relatives & (play::relative::Y_ROT | play::relative::X_ROT) != 0;
            let at =
                std::array::from_fn(|k| [g.position[k], offset[k]][(relatives >> k & 1) as usize]);
            g.send(&C::PlayerPosition(play::PlayerPosition {
                teleport: id,
                position: at,
                delta: [0.0; 3],
                yaw: if turn { 0.0 } else { g.yaw },
                pitch: if turn { 0.0 } else { g.pitch },
                relatives,
            }));
        });
    }

    /// A mod displaced the player while their already-validated walking report
    /// was in the move hook. Validate its translated remainder in the new scene
    /// without firing that hook or the movement gate a second time.
    pub fn recheck_displaced_report(
        &mut self,
        conn: u32,
        world: &World,
        binding: &BlockCollisionRegistry<'_>,
        border: &horizon_core::geometry::border::BorderGeometry,
    ) {
        let Some(i) = self.guests.connection_index(conn) else {
            return;
        };
        let g = &self.guests[i];
        let Some(pending) = g.pending_move.as_ref() else {
            return;
        };
        let to = pending.report.to;
        let [x, y, z] = g.position;
        let requested = Vec3::new(to[0] - x, to[1] - y, to[2] - z);
        if g.spectator() {
            return;
        }
        let entities = self
            .solids
            .for_player(&self.entity_colliders, g.entity_id as u32);
        let scene = EntityCollisions {
            blocks: SceneCollisions {
                world,
                binding,
                subject: None,
            },
            entities: &entities,
            border: Some((border, [x, z])),
        };
        let check = g.with_client_collisions(|| {
            let mut check =
                check_scene_move(g, to, requested, requested, false, &|_| false, &[], scene);
            if check.refusal.is_none() && enters_a_base(g, to, world, binding) {
                check.refusal = Some(Cause::Block);
            }
            check
        });
        self.guests.update(i, |g| {
            if let Some(pending) = g.pending_move.as_mut() {
                if check.refusal.is_some() {
                    // Keep any look change. Walking cannot be written through
                    // a block just because it was valid before the displacement.
                    pending.report.to = g.position;
                    g.last_reported.0 = g.position;
                    pending.report.flags = (pending.report.flags & !3)
                        | u8::from(g.on_ground)
                        | (u8::from(g.horizontal_collision) << 1);
                    pending.report.stands = g.rests_on_ground;
                    pending.report.vertical_collision = None;
                    pending.report.floating = false;
                    pending.report.on_ground = g.on_ground;
                    pending.report.glide_support = g.rests_on_ground;
                } else {
                    pending.report.stands = check.stands;
                    pending.report.vertical_collision = check.vertical_collision;
                    pending.report.floating &= !check.stands;
                }
            }
        });
    }
}

fn check_scene_move(
    g: &Guest,
    to: [f64; 3],
    requested: Vec3,
    movement: Vec3,
    overridden: bool,
    allow: &dyn Fn(mod_api::MoveFail) -> bool,
    spared: &[Aabb],
    mut scene: impl BlockCollisionWorld<Error = io::Error> + EntityMovementWorld<Error = io::Error>,
) -> MoveCheck {
    let boxes = g.collision_exclusions.boxes();
    if boxes.is_empty() && spared.is_empty() {
        return check_move(g, to, requested, movement, overridden, allow, &mut scene);
    }
    check_move(
        g,
        to,
        requested,
        movement,
        overridden,
        allow,
        &mut Excluding {
            world: &mut scene,
            boxes: &[boxes, spared].concat(),
        },
    )
}

/// Guest `g`'s box in its pose at `at`.
fn body(g: &Guest, at: [f64; 3]) -> Aabb {
    let d = g.dimensions();
    let half = f64::from(d.width) / 2.0;
    Aabb::new(
        Vec3::new(at[0] - half, at[1], at[2] - half),
        Vec3::new(at[0] + half, at[1] + f64::from(d.height), at[2] + half),
    )
}

/// Whether guest `g` goes to `to` into or through a shulker box whose lid it is in: the box always
/// blocks, whatever its lid does.
fn enters_a_base(
    g: &Guest,
    to: [f64; 3],
    world: &World,
    binding: &BlockCollisionRegistry<'_>,
) -> bool {
    if world.shulkers.is_empty() {
        return false;
    }
    let (old, new) = (body(g, g.position), body(g, to));
    // A lid reaches half a block out of its cell.
    let from = old.min_position();
    let upto = old.max_position();
    let cells = |lo: f64, hi: f64| (lo - 1.0).floor() as i32..=(hi + 1.0).floor() as i32;
    cells(from.x, upto.x)
        .flat_map(|x| cells(from.y, upto.y).map(move |y| (x, y)))
        .flat_map(|(x, y)| cells(from.z, upto.z).map(move |z| [x, y, z]))
        .filter(|p| world.shulkers.contains_key(p))
        .any(|p @ [x, y, z]| {
            let mut scene = SceneCollisions {
                world,
                binding,
                subject: None,
            };
            let corner = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
            let base = Aabb::unit_cube(corner);
            let whole = binding
                .collision_shape(&mut scene, world.block(x, y, z), p)
                .ok()
                .and_then(|shape| shape.bounds())
                .map(|b| b.move_by(corner));
            whole.is_some_and(|b| b.union_bounds(base) == b && b.intersects(old))
                && !g
                    .collision_exclusions
                    .boxes()
                    .iter()
                    .any(|b| b.intersects(base))
                && enters(base, old, new)
        })
}

/// How deep a body may be in a box and still stand at its face.
const TOUCH: f64 = 1.0e-5;

/// Whether the way from `old` to `new` goes into or through `base`. A body no deeper in it than
/// [`TOUCH`] stands at its face; one deeper was there before.
fn enters(base: Aabb, mut old: Aabb, new: Aabb) -> bool {
    let edge = Vec3::new(TOUCH, TOUCH, TOUCH);
    if base.intersects(old.deflate(edge)) {
        return false;
    }
    if base.intersects(old) {
        // The shortest way out.
        let ways = Axis::ALL.into_iter().flat_map(|axis| {
            [
                (axis, base.min(axis) - old.max(axis)),
                (axis, base.max(axis) - old.min(axis)),
            ]
        });
        if let Some((axis, out)) = ways.min_by(|a, b| a.1.abs().total_cmp(&b.1.abs())) {
            old = old.move_by(along(axis, out));
        }
    }
    base.intersects(new.deflate(edge)) || stopped_by(base, old, new)
}

fn along(axis: Axis, v: f64) -> Vec3 {
    match axis {
        Axis::X => Vec3::new(v, 0.0, 0.0),
        Axis::Y => Vec3::new(0.0, v, 0.0),
        Axis::Z => Vec3::new(0.0, 0.0, v),
    }
}

/// Whether `base` alone stops the way from `old` to `new` well short of its end, whichever of the
/// two level axes goes first (`Entity.collide`: up and down, then the longer one).
fn stopped_by(base: Aabb, old: Aabb, new: Aabb) -> bool {
    let way = new.min_position().subtract(old.min_position());
    let shape = VoxelShape::block().moved(base.min_position());
    [[Axis::X, Axis::Z], [Axis::Z, Axis::X]]
        .into_iter()
        .all(|[a, b]| {
            let mut at = old;
            let mut done = Vec3::ZERO;
            for axis in [Axis::Y, a, b] {
                let asked = match axis {
                    Axis::X => way.x,
                    Axis::Y => way.y,
                    Axis::Z => way.z,
                };
                let step = along(axis, shape.collide(axis, at, asked));
                at = at.move_by(step);
                done = done.add_vector(step);
            }
            let short = way.subtract(done);
            short.x * short.x + short.z * short.z > 0.0625 || short.y.abs() > 0.5
        })
}

/// [`Hub::supported`] against `world`'s blocks.
fn rests<W>(g: &Guest, at: [f64; 3], world: &mut W) -> bool
where
    W: BlockCollisionWorld<Error = io::Error> + EntityMovementWorld<Error = io::Error>,
{
    let d = g.dimensions();
    let half = f64::from(d.width) / 2.0;
    let bounds = Aabb::new(
        Vec3::new(at[0] - half, at[1], at[2] - half),
        Vec3::new(at[0] + half, at[1] + f64::from(d.height), at[2] + half),
    );
    let fall = Vec3::new(0.0, -1.0e-5, 0.0);
    resolve_world_movement(
        world,
        MovementRequest {
            entity: EntityIdentity(0),
            context: CollisionContext::position(at[1])
                .with_descending(g.sneaking)
                .with_entity_kind(EntityContextKind::Player),
            bounds,
            movement: fall,
            max_step: 0.0,
            on_ground: false,
            candidate_budget: 1_000_000,
        },
    )
    .is_ok_and(|done| done.y > fall.y)
}

/// [`Hub::collide`] against `world`'s blocks, entity boxes and border.
fn check_move<W>(
    g: &Guest,
    to: [f64; 3],
    requested: Vec3,
    movement: Vec3,
    overridden: bool,
    allow: &dyn Fn(mod_api::MoveFail) -> bool,
    world: &mut W,
) -> MoveCheck
where
    W: BlockCollisionWorld<Error = io::Error> + EntityMovementWorld<Error = io::Error>,
{
    // getBoundingBox: the box of the body's pose (swimming and crawling
    // are 0.6 tall), so a swimmer under a ceiling isn't sent back.
    let d = g.dimensions();
    let (half, height) = (f64::from(d.width) / 2.0, f64::from(d.height));
    let at = |p: [f64; 3]| {
        Aabb::new(
            Vec3::new(p[0] - half, p[1], p[2] - half),
            Vec3::new(p[0] + half, p[1] + height, p[2] + half),
        )
    };
    let (old, new) = (at(g.position), at(to));
    // player.move, then how far from the target it ended (vanilla drops
    // the vertical part: `yDist > -0.5 || yDist < 0.5` always holds).
    // The mover's own sneaking, as CollisionContext.of(player): a sneaking
    // player descends through scaffolding. Its class picks the shapes declared
    // for players, as the client's own prediction does.
    let context = CollisionContext::position(g.position[1])
        .with_descending(g.sneaking)
        .with_entity_kind(EntityContextKind::Player);
    let done = resolve_world_movement(
        world,
        MovementRequest {
            entity: EntityIdentity(0),
            context,
            bounds: old,
            movement,
            max_step: 0.6,
            on_ground: g.on_ground,
            candidate_budget: 1_000_000,
        },
    )
    .ok();
    // The gate decides what actually moves: the requested delta, a listener's
    // replacement, or nothing (a cancel). «Moved wrongly» still measures the
    // **requested** move against what happened, as vanilla measures the
    // packet's target - a cancelled move that went nowhere is the full
    // discrepancy. A decision that is not the request fails whatever the
    // distance (arismoko/horizon#2414, ruling 5): a cancel or a replacement always sends the
    // guest a correction, so a walk's small step cannot slip under the
    // threshold and keep going. Vanilla's exemptions - a creative guest, and
    // the unobstructed-start check below - belong to the distance test alone
    // (review round 1): an overridden move is refused for a creative guest
    // and from an obstructed start too.
    let moved_wrongly = g.checks_wrong_moves()
        && done.is_some_and(|done| {
            let (dx, dz) = (requested.x - done.x, requested.z - done.z);
            dx * dx + dz * dz > 0.0625
        })
        // `player_move_check`: a mod may let it stand (the move gate's own decision, `overridden`,
        // is not asked about).
        && (overridden || !allow(mod_api::MoveFail::Wrongly));
    let fail = overridden || moved_wrongly;
    // Entity.move: verticalCollisionBelow, the player "stands on something".
    let stands = done.is_some_and(|done| movement.y < 0.0 && done.y != movement.y);
    let vertical_collision = done.and_then(|done| {
        (movement.y.abs() > 0.0).then(|| {
            let vertical = done.y != movement.y;
            (vertical, vertical && movement.y < 0.0)
        })
    });
    let result = |refusal| MoveCheck {
        wrongly: fail,
        refusal,
        stands,
        vertical_collision,
    };
    if fail {
        let unobstructed = no_world_collision(
            world,
            CollisionCheckRequest {
                entity: EntityIdentity(0),
                context: CollisionContext::position(old.min_position().y)
                    .with_entity_kind(EntityContextKind::Player),
                bounds: old,
                candidate_budget: 1_000_000,
            },
        );
        // An overridden decision is refused from wherever it starts: the
        // unobstructed-old-box exemption is the distance test's, like
        // creative above (review round 1).
        if overridden || unobstructed.unwrap_or(true) {
            let cause = if overridden {
                Cause::Gate
            } else {
                Cause::MovedWrongly
            };
            return result(Some(cause));
        }
    }
    // `ServerGamePacketListenerImpl.isEntityCollidingWithAnythingNew`: an entity or a block
    // the old box did not already touch (`CollisionGetter.getPreMoveCollisions`: the entity
    // collisions, then the blocks; the border is not among them).
    let shrink = f64::from(1.0E-5_f32);
    let shrink = Vec3::new(shrink, shrink, shrink);
    let old_box = old.deflate(shrink);
    // Building the old box's shape up front (horizon#17406) cost every move, including one
    // that meets no entity or block and never reads it. Its failure keeps the early return
    // it always had — before either query below — via a check that builds nothing
    // (`from_box_would_err`); the shape itself is built on the first shape actually tested.
    if from_box_would_err(old_box) {
        return result(None);
    }
    let mut old_shape: Option<VoxelShape> = None;
    let Ok(entities) = world.entity_collisions(EntityIdentity(0), new.deflate(shrink)) else {
        return result(None);
    };
    for shape in entities {
        let Some(old_shape) = old_shape_cached(&mut old_shape, old_box) else {
            return result(None);
        };
        if !shape
            .join_is_not_empty(old_shape, ShapeOp::AND)
            .unwrap_or(true)
        {
            return result(Some(Cause::Entity));
        }
    }
    let Ok(scan) = BlockCollisionScan::new(world, context, new.deflate(shrink), false, 1 << 20)
    else {
        return result(None);
    };
    for hit in scan {
        let Ok(hit) = hit else { break };
        let Some(old_shape) = old_shape_cached(&mut old_shape, old_box) else {
            return result(None);
        };
        if !hit
            .shape
            .join_is_not_empty(old_shape, ShapeOp::AND)
            .unwrap_or(true)
        {
            // `player_move_check`: a mod may let the player into the block.
            if !overridden && allow(mod_api::MoveFail::ClippedIntoBlock) {
                break;
            }
            return result(Some(Cause::Block));
        }
    }
    result(None)
}

impl Hub {
    /// Counts and logs that guest `i` is sent back to `from` after claiming `to` (horizon-rust/horizon#16273):
    /// which check did it, how long after the guest joined, was placed, entered the level and was last teleported,
    /// and whether the server's level holds the chunks of both spots and the client was sent the claim's. The
    /// first pull-back of each cause is logged, then the 2nd, 4th, 8th. Reports only: the caller sends the guest
    /// back.
    pub(super) fn note_pullback(
        &mut self,
        i: usize,
        cause: Cause,
        from: [f64; 3],
        to: [f64; 3],
        ctx: &TickCtx,
    ) {
        if !crate::lan::guest::trace_movement() {
            return;
        }
        let ticks = self.ticks;
        let chunk = |p: [f64; 3]| ((p[0].floor() as i32) >> 4, (p[2].floor() as i32) >> 4);
        let held = |p: [f64; 3]| ctx.world.chunks.contains_key(&chunk(p));
        let line = self.guests.update_nameless(i, |g| {
            let count = g.pullbacks.note(cause)?;
            Some(format!(
                "[pullback] {}: {} (#{count} of this cause, {} in all), back to ({:.2}, {:.2}, {:.2}) from a claim of \
                 ({:.2}, {:.2}, {:.2}); {} ticks since joining, {} since placed, {} since entering the level, \
                 {} since the last teleport{}; client loaded {}, loading {}; chunk held by the level: spot {}, \
                 claim {}; chunk sent to the client: claim {}; in {}",
                g.name,
                cause.name(),
                g.pullbacks.total(),
                from[0],
                from[1],
                from[2],
                to[0],
                to[1],
                to[2],
                ticks.saturating_sub(g.joined_tick),
                ticks.saturating_sub(g.placed_at),
                ticks.saturating_sub(g.level_entered),
                ticks.saturating_sub(g.teleport_tick),
                if g.awaiting_teleport.is_some() {
                    " (one awaits its answer)"
                } else {
                    ""
                },
                g.client_loaded(),
                g.loading,
                held(from),
                held(to),
                g.sent_chunks.contains(&chunk(to)),
                g.dimension,
            ))
        });
        if let Some(line) = line {
            log::info!("{line}");
        }
    }
}

/// Whether `VoxelShape::from_box(b)` would fail, without building the shape: it refuses a
/// NaN coordinate outright, and otherwise — a thin axis (size below `COLLISION_EPSILON`; a
/// degenerate finite box included) already returned the empty shape — an
/// axis with `min >= max` on its single-box path. Past those checks every axis's size is at
/// least the epsilon or NaN, and a NaN size without NaN coordinates is `min == max == ±∞`,
/// whose `find_bits` is `None` (a finite `min >= max` would be thin). The remaining
/// quantized path cannot fail (sizes at most 8, occupancy built to match), so this is the
/// whole error condition. The test below pins it case by case against `from_box` itself.
fn from_box_would_err(b: Aabb) -> bool {
    if b.has_nan() {
        return true;
    }
    if Axis::ALL
        .into_iter()
        .any(|axis| b.max(axis) - b.min(axis) < COLLISION_EPSILON)
    {
        return false;
    }
    Axis::ALL
        .into_iter()
        .any(|axis| (b.max(axis) - b.min(axis)).is_nan())
}

/// The old box's shape, built on first use and reused for the rest of the move; `None` when
/// `from_box` refuses the box (unreachable after `from_box_would_err`, kept so this stays
/// the same failure `check_move` has always returned).
fn old_shape_cached(cache: &mut Option<VoxelShape>, old_box: Aabb) -> Option<&VoxelShape> {
    if cache.is_none() {
        *cache = VoxelShape::from_box(old_box).ok();
    }
    cache.as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client flush against a box, near and far out, slides along it, presses on it and leaves:
    /// its moves are its own collision's, from the position it sends. None of them enters the box;
    /// one from a little inside the face to the box's other side does.
    #[test]
    fn a_body_at_the_face_of_a_box_moves_freely_and_never_through() {
        let half = f64::from(0.6_f32) / 2.0;
        let body = |p: Vec3| {
            Aabb::new(
                Vec3::new(p.x - half, p.y, p.z - half),
                Vec3::new(p.x + half, p.y + f64::from(1.8_f32), p.z + half),
            )
        };
        for far in [0.0, 24.0, 2_000_000.0, 29_000_000.0, -29_000_000.0] {
            let corner = Vec3::new(far, 64.0, -far);
            let base = Aabb::unit_cube(corner);
            let shape = VoxelShape::block().moved(corner);
            for axis in Axis::ALL {
                for side in [-1.0, 1.0] {
                    let mut p = corner.add_vector(Vec3::new(0.37, -0.4, 0.61));
                    // Two blocks off, then up against the face as the client's collision ends it.
                    p = p.add_vector(along(axis, side * 3.0));
                    let press = |p: Vec3, way: Vec3| {
                        let mut at = body(p);
                        for a in [Axis::Y, Axis::X, Axis::Z] {
                            let asked = match a {
                                Axis::X => way.x,
                                Axis::Y => way.y,
                                Axis::Z => way.z,
                            };
                            at = at.move_by(along(a, shape.collide(a, at, asked)));
                        }
                        let (lo, hi) = (at.min_position(), at.max_position());
                        Vec3::new((lo.x + hi.x) / 2.0, lo.y, (lo.z + hi.z) / 2.0)
                    };
                    p = press(p, along(axis, -side * 4.0));
                    for i in 0..200 {
                        let turn = f64::from(i) * 0.7;
                        let mut way = Vec3::new(0.05 * turn.sin(), 0.04 * turn.cos(), 0.0);
                        way.z = 0.05 * (turn * 1.3).cos();
                        way = way.add_vector(along(axis, -side * 0.3));
                        let to = press(p, way);
                        assert!(
                            !enters(base, body(p), body(to)),
                            "{far} {axis:?} {side} {i}"
                        );
                        p = to;
                    }
                    let away = p.add_vector(along(axis, side * 0.4));
                    assert!(
                        !enters(base, body(p), body(away)),
                        "{far} {axis:?} {side}: away"
                    );
                    let sunk = p.add_vector(along(axis, -side * 5.0e-6));
                    let past = p.add_vector(along(axis, -side * 4.0));
                    for from in [p, sunk] {
                        assert!(
                            enters(base, body(from), body(past)),
                            "{far} {axis:?} {side}"
                        );
                    }
                }
            }
        }
    }

    /// `from_box_would_err` is `from_box`'s error condition (`check_move`'s early return
    /// must stay ahead of its queries), pinned against `from_box` on the boxes that
    /// separate its branches: NaN (refused even beside a thin axis), a `±∞`-equal axis
    /// (refused unless another axis is thin, which returns the empty shape first), and
    /// degenerate finite boxes (empty, not refused; `Aabb::new` swaps inverted corners,
    /// so an inverted spelling arrives as an ordinary box).
    #[test]
    fn from_box_would_err_matches_from_box() {
        let inf = f64::INFINITY;
        let cases: [(Aabb, bool); 13] = [
            // A guest's box in world coordinates, and boxes on the quantized path.
            (
                Aabb::new(Vec3::new(0.2, 64.0, 0.2), Vec3::new(0.8, 65.8, 0.8)),
                false,
            ),
            (Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0)), false),
            (Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0)), false),
            (
                Aabb::new(Vec3::new(f64::NAN, 0.0, 0.0), Vec3::new(1.0, 1.0, 1.0)),
                true,
            ),
            (Aabb::new(Vec3::ZERO, Vec3::new(1.0, f64::NAN, 1.0)), true),
            (
                Aabb::new(Vec3::new(inf, 0.0, 0.0), Vec3::new(inf, 1.0, 1.0)),
                true,
            ),
            (
                Aabb::new(Vec3::new(-inf, 0.0, 0.0), Vec3::new(-inf, 1.0, 1.0)),
                true,
            ),
            // The thin axis wins over the `∞`-equal one: `from_box` returns empty first.
            (
                Aabb::new(Vec3::new(inf, 0.0, 0.0), Vec3::new(inf, 1.0e-8, 1.0)),
                false,
            ),
            // Inverted corners: `Aabb::new` swaps them into an ordinary box.
            (
                Aabb::new(Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 1.0)),
                false,
            ),
            // Degenerate: a zero-size axis is thin.
            (
                Aabb::new(Vec3::new(0.5, 0.0, 0.0), Vec3::new(0.5, 1.0, 1.0)),
                false,
            ),
            (
                Aabb::new(Vec3::new(-inf, -inf, -inf), Vec3::new(inf, inf, inf)),
                false,
            ),
            // `min` at `+∞` over a finite `max`: the size is `-∞`, thin.
            (
                Aabb::new(Vec3::new(inf, 0.0, 0.0), Vec3::new(0.0, 1.0, 1.0)),
                false,
            ),
            // NaN is refused before the thin axis is looked at.
            (
                Aabb::new(Vec3::new(f64::NAN, 0.0, 0.0), Vec3::new(1.0, 1.0e-8, 1.0)),
                true,
            ),
        ];
        for (i, (b, fails)) in cases.into_iter().enumerate() {
            assert_eq!(from_box_would_err(b), fails, "case {i}");
            assert_eq!(VoxelShape::from_box(b).is_err(), fails, "case {i}");
        }
    }

    /// The shape is built once per move and reused: a rebuild would carry a fresh
    /// single-box identity. A refused box caches nothing, and a degenerate zero-width
    /// box is the empty shape, not a refusal.
    #[test]
    fn old_shape_is_built_once_and_reused() {
        let shrink = Vec3::new(1.0e-5, 1.0e-5, 1.0e-5);
        let old_box =
            Aabb::new(Vec3::new(0.2, 64.0, 0.2), Vec3::new(0.8, 65.8, 0.8)).deflate(shrink);
        let mut cache = None;
        let first = old_shape_cached(&mut cache, old_box).unwrap().clone();
        assert!(!first.is_empty());
        let again = old_shape_cached(&mut cache, old_box).unwrap();
        assert!(again.same_identity(&first));

        let nan_box = Aabb::new(Vec3::new(f64::NAN, 64.0, 0.2), Vec3::new(0.8, 65.8, 0.8));
        let mut cache = None;
        assert!(old_shape_cached(&mut cache, nan_box).is_none());
        assert!(cache.is_none());

        let degenerate_box = Aabb::new(Vec3::new(0.5, 64.0, 0.2), Vec3::new(0.5, 65.8, 0.8));
        let mut cache = None;
        assert!(
            old_shape_cached(&mut cache, degenerate_box)
                .unwrap()
                .is_empty()
        );
    }
}
