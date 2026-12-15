//! Shulkers (`Shulker`): fixed to a block face, peeking out of their shell,
//! firing homing bullets at players within 20 blocks (and, on a team, at
//! monsters not on it), teleporting when their face is lost or when badly
//! hurt, and shrugging off arrows (tridents too) while closed.
use super::{
    Damage, Mob, MobEvent, MobWorld, Species, Who,
    anim::{Poses, State},
    control::LookKind,
    goals::{
        Cx, Goal, HurtByTarget, LOOK, LookAtPlayer, MOVE, NearestTarget, Prey, RandomLookAround,
        goal_clone, reduced,
    },
};
use crate::projectiles::{Projectile, ProjectileWorld, STEPS};
use horizon_core::geometry::trig::Mth;
use horizon_core::{
    geometry::{Aabb, Direction, ShapeOp, Vec3, VoxelShape},
    random::{LevelRandom, RandomSource},
};
use std::f32::consts::PI;

// Shulker state: `variant3` the attach face (3D data value), `counter` the
// raw peek (0..100), `color` the shell colour (16 none). AnimState slot 0
// the current peek amount. On the client, `scratch[0]` is
// `clientSideTeleportInterpolation` and `scratch[1..3]` is
// `clientOldAttachPosition`.
pub const PEEK: usize = 0;
pub const NO_COLOR: u8 = 16;
/// `Direction.DOWN`'s 3D data value.
const DOWN: u8 = 0;

/// `Shulker.startRiding`: a shulker that boards a vehicle puts its attach face
/// back to `DOWN`, so it rides lid up whatever block face it was stuck to.
/// The client half clears the teleport slide (`clientOldAttachPosition` and
/// `clientSideTeleportInterpolation`).
pub fn on_start_riding(m: &mut Mob) {
    if m.species() == Species::Shulker {
        m.extra.variant3 = DOWN;
        m.extra.scratch[0] = 0;
    }
}

/// `Shulker.getDefaultDimensions`: a shell attached to the block below it
/// (attach face `DOWN`, its lid opening upward) grows `1 + currentPeekAmount`
/// tall as the lid opens. Width is
/// untouched, and so is every other attach face.
pub fn peek_height_scale(m: &Mob) -> Option<f32> {
    let peek = m.anim.v[PEEK];
    (m.extra.variant3 == DOWN && peek > 0.0).then_some(1.0 + peek)
}

/// `Shulker.finalizeSpawn`: a new shulker faces yaw 0 (`setYRot(0.0F)`), its body follows (`yBodyRot`), and
/// `setOldPosAndRot` brings the previous rotations (and the head's, which a creation path drew at random) to
/// it. Only the spawn path calls it: a shulker loaded from NBT keeps its saved `Rotation`.
pub fn finalize_spawn(m: &mut Mob) {
    if m.species() == crate::mobs::Species::Shulker {
        m.yaw = 0.0;
        m.previous_yaw = 0.0;
        m.body_yaw = 0.0;
        m.previous_body_yaw = 0.0;
        m.head_yaw = 0.0;
        m.previous_head_yaw = 0.0;
        m.previous_head_pitch = m.head_pitch;
    }
}

/// `Shulker.registerGoals`, with the shell's spawn defaults. The constructor
/// never sets no-gravity (`Shulker.getDeltaMovement` is always zero, so a
/// shell does not fall without the flag): a fresh shell saves no
/// `NoGravity`, like vanilla's.
pub fn register(m: &mut Mob) {
    m.body_yaw = 0.0;
    m.previous_body_yaw = 0.0;
    if m.extra.color == 0 && m.extra.variant == 0 {
        m.extra.color = NO_COLOR;
    }
    let g = &mut m.ai.goals;
    g.add(1, LookAtPlayer::new(8.0).probability(0.02));
    g.add(4, ShulkerAttack { attack_time: 0 });
    g.add(7, Peek { time: 0 });
    g.add(8, RandomLookAround::default());
    // `ShulkerLookControl`: the head turns in the attach face's plane.
    m.ai.look.kind = LookKind::Shulker;
    // `HurtByTargetGoal(this, Shulker.class).setAlertOthers()`: damage from
    // another shulker draws no retaliation (`toIgnoreDamage`), but a hurt
    // shulker alerts every targetless shulker around.
    m.ai.targets
        .add(1, HurtByTarget::new().alert().ignoring(&[Species::Shulker]));
    // ShulkerNearestAttackGoal: the search box is only 4 deep along the
    // attach axis.
    m.ai.targets.add(
        2,
        NearestTarget::player(true).gate(peaceful_off).when(|m, w| {
            let Some(p) = w.selected_player() else {
                return false;
            };
            let d = p.position.subtract(m.position);
            let axis = match m.extra.variant3 {
                0 | 1 => d.y,
                2 | 3 => d.z,
                _ => d.x,
            };
            axis.abs() <= 4.0 + 0.5
        }),
    );
    m.ai.targets.add(3, defense_goal());
}
/// `ShulkerDefenseAttackGoal`: a shulker on a team shoots any `Enemy` not on it, even in
/// Peaceful.
fn defense_goal() -> NearestTarget {
    NearestTarget::new(Prey::Filter(|s| s.hostile), true)
        .gate(on_team)
        .search_area(defense_area)
}
/// `ShulkerDefenseAttackGoal.canUse`: only a shulker on a team defends (`getTeam() != null`).
fn on_team(m: &Mob, w: &MobWorld) -> bool {
    w.teams.of(Who::Mob(m.id)).is_some()
}
/// `ShulkerDefenseAttackGoal.getTargetSearchArea`: the shell's box grown by the follow
/// distance, but only 4 along the attach face's axis.
fn defense_area(m: &Mob, follow: f64) -> Aabb {
    let grow = match m.extra.variant3 {
        0 | 1 => Vec3::new(follow, 4.0, follow),
        2 | 3 => Vec3::new(follow, follow, 4.0),
        _ => Vec3::new(4.0, follow, follow),
    };
    m.bounds().inflate(grow)
}
fn face_step(face: u8) -> [i32; 3] {
    STEPS[face.min(5) as usize]
}
/// `Direction.getOpposite` for a 3D data value.
fn opposite(face: u8) -> u8 {
    face.min(5) ^ 1
}
fn block_pos(m: &Mob) -> [i32; 3] {
    [
        m.position.x.floor() as i32,
        m.position.y.floor() as i32,
        m.position.z.floor() as i32,
    ]
}
/// `Shulker.getProgressDeltaAabb`: the shell's box of side `size` from `pos`
/// (the bottom centre), grown `from`..`to` along `direction`.
fn progress_aabb(direction: u8, from: f64, to: f64, pos: Vec3, size: f32) -> Aabb {
    let s = face_step(direction).map(f64::from);
    let size = f64::from(size);
    let (max, min) = (from.max(to), from.min(to));
    let half = size * 0.5;
    Aabb::new(Vec3::new(-half, 0.0, -half), Vec3::new(half, size, half))
        .expand_towards(Vec3::new(
            s[0] * max * size,
            s[1] * max * size,
            s[2] * max * size,
        ))
        .contract(Vec3::new(
            -s[0] * (1.0 + min) * size,
            -s[1] * (1.0 + min) * size,
            -s[2] * (1.0 + min) * size,
        ))
        .move_by(pos)
}
/// `Shulker.makeBoundingBox`: the shell's box at `position`, as wide as the
/// shulker's scale and grown along the lid's open direction by the lid's
/// lift (`getProgressAabb` up to `getPhysicalPeek(currentPeekAmount)`). The
/// `1 + currentPeekAmount` height of [`peek_height_scale`] is only the
/// entity's dimensions (its eye height), not this box.
pub fn bounds_at(m: &Mob, position: Vec3) -> Aabb {
    let lift = f64::from(physical_peek(m.anim.v[PEEK]));
    progress_aabb(
        opposite(m.extra.variant3),
        -1.0,
        lift,
        position,
        m.model_scale(),
    )
}
/// Every box this shell or its sweeping lid can occupy: [`bounds_at`] grown
/// to a fully open lid, which contains each opening step's swept box
/// (`peek_push`'s area). The reach within which a stand that joined after
/// this shulker ticks behind it (`Game::late_armor_stand_joins`).
pub fn lid_reach(m: &Mob) -> Aabb {
    progress_aabb(
        opposite(m.extra.variant3),
        -1.0,
        1.0,
        m.position,
        m.model_scale(),
    )
}
/// Where `ShulkerBullet(level, shulker, ...)` starts: the centre of the
/// shulker's box (`getBoundingBox().getCenter()`), which `Shulker.makeBoundingBox`
/// grows toward the open side by the lid's physical peek, so an open shulker
/// on a floor fires from the top of its block, not its middle. The attack goal
/// runs before `Shulker.tick` eases the peek, so the box is the one the peek
/// built last tick, as here.
pub fn bullet_origin(m: &Mob) -> Vec3 {
    bounds_at(m, m.position).center()
}
/// Block queries shared by attachment and teleport candidates. Entity overlap
/// is checked separately, using the nearby-entity index from MobWorld.
struct BlockSpace<'w, 'r> {
    world: &'w crate::world::World,
    registry: &'r horizon_world::registry::BlockRegistry,
    facts: &'w crate::blocks::BlockFacts,
    binding: &'w horizon_world::block_collision::BlockCollisionRegistry<'r>,
    powder_walkable: bool,
}
impl<'w, 'r> BlockSpace<'w, 'r> {
    fn context(m: &Mob) -> horizon_world::collision_context::CollisionContext<'_> {
        use horizon_world::{
            collision_context::{CollisionContext, CollisionEntity, CollisionItem},
            entity_obstruction::EntityIdentity,
        };
        CollisionContext::for_entity(
            CollisionEntity {
                kind: horizon_world::collision_context::EntityContextKind::Living,
                identity: EntityIdentity(u64::from(m.id)),
                // A teleport candidate is queried before setPos changes the entity.
                y: m.position.y,
                descending: false,
                main_hand: Some(
                    m.extra
                        .main_hand_stack()
                        .map_or(CollisionItem::EMPTY, |stack| CollisionItem {
                            item: &stack.item,
                            count: stack.count.min(i32::MAX as u32) as i32,
                        }),
                ),
            },
            false,
        )
    }
    fn scene(&self, m: &Mob) -> crate::collisions::SceneCollisions<'_, 'r> {
        crate::collisions::SceneCollisions {
            world: self.world,
            binding: self.binding,
            subject: Some(crate::collisions::PowderSnowSubject {
                fall_distance: m.fall_distance,
                leather_boots: m
                    .extra
                    .slot_stack(horizon_items::equipment::FEET)
                    .is_some_and(|stack| {
                        stack.item.as_ref() == "minecraft:leather_boots" && stack.count > 0
                    }),
                walkable_type: self.powder_walkable,
                ..Default::default()
            }),
        }
    }
    fn no_collision(&self, m: &Mob, bounds: Aabb) -> bool {
        use horizon_world::{
            entity_obstruction::EntityIdentity,
            world_movement::{CollisionCheckRequest, no_world_collision},
        };
        no_world_collision(
            &mut self.scene(m),
            CollisionCheckRequest {
                entity: EntityIdentity(u64::from(m.id)),
                context: Self::context(m),
                bounds,
                candidate_budget: 1_000_000,
            },
        )
        .unwrap_or(false)
    }
    fn can_stay_at(&self, m: &Mob, p: [i32; 3], face: u8) -> bool {
        // isPositionBlocked: anything but air blocks, except a moving piston
        // being driven through the shulker's own cell.
        if !self.facts.is_air(self.world.block(p[0], p[1], p[2]))
            && (p != block_pos(m)
                || self
                    .registry
                    .state(self.world.block(p[0], p[1], p[2]))
                    .map_or("", |s| s.name.as_str())
                    != "minecraft:moving_piston")
        {
            return false;
        }
        // loadedAndEntityCanStandOnFace uses the entity-context collision shape,
        // not the block's generic support shape (notably different on soul sand).
        let s = face_step(face);
        let support_pos =
            horizon_core::position::BlockPos::new(p[0] + s[0], p[1] + s[1], p[2] + s[2]);
        let support = self
            .world
            .block(support_pos.x, support_pos.y, support_pos.z);
        let open = opposite(face);
        let Ok(shape) = self.binding.collision_shape_with_context(
            &mut self.scene(m),
            support,
            support_pos,
            &Self::context(m),
        ) else {
            return false;
        };
        // Block.isFaceFull. A full cube, what shulkers cling to almost always
        // (canStayAt runs every tick), is full on every face: skip the shape ops.
        let full = shape.is_block()
            || shape
                .face_shape(Direction::ALL[open as usize])
                .is_ok_and(|face| {
                    VoxelShape::block()
                        .join_is_not_empty(&face, ShapeOp::XOR)
                        .is_ok_and(|differs| !differs)
                });
        full && self.no_collision(m, attachment_box(p, face, m.model_scale()))
    }
}
fn block_space<'w, 'r>(m: &Mob, w: &'w MobWorld<'r>) -> BlockSpace<'w, 'r> {
    BlockSpace {
        world: w.world,
        registry: w.registry,
        facts: w.facts,
        binding: w.collision,
        powder_walkable: w
            .data
            .entity_has("minecraft:powder_snow_walkable_mobs", &m.kind.id),
    }
}
fn entities_clear(m: &Mob, w: &MobWorld, bounds: Aabb) -> bool {
    let grown = bounds.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
    !w.others_near(grown).any(|s| {
        s.id != m.id
            && s.alive
            && (s.species == Species::Shulker || (s.species == Species::HappyGhast && !s.baby))
            && s.bounds.intersects(grown)
    })
}
fn no_collision(m: &Mob, w: &MobWorld, bounds: Aabb) -> bool {
    block_space(m, w).no_collision(m, bounds) && entities_clear(m, w, bounds)
}
/// `canStayAt`'s `getProgressAabb(getScale(), ...)`: the shell of `size`
/// fully opened from face `face` of block `p`.
fn attachment_box(p: [i32; 3], face: u8, size: f32) -> Aabb {
    progress_aabb(
        opposite(face),
        -1.0,
        1.0,
        Vec3::new(
            f64::from(p[0]) + 0.5,
            f64::from(p[1]),
            f64::from(p[2]) + 0.5,
        ),
        size,
    )
    .deflate(Vec3::new(1.0e-6, 1.0e-6, 1.0e-6))
}
/// Shulker.canStayAt, including its separately indexed collidable entities.
fn can_stay_at(m: &Mob, w: &MobWorld, p: [i32; 3], face: u8) -> bool {
    block_space(m, w).can_stay_at(m, p, face)
        && entities_clear(m, w, attachment_box(p, face, m.model_scale()))
}
/// `findAttachableSurface`: the first face (down, up, north, south, west,
/// east) to cling to.
fn attachable(m: &Mob, w: &MobWorld, p: [i32; 3]) -> Option<u8> {
    (0..6).find(|&f| can_stay_at(m, w, p, f))
}
/// `BlockUtil.packDifferenceInPosition` within 8 blocks of `pos`.
fn pack_diff(pos: [i32; 3], to: [i32; 3]) -> i32 {
    ((to[0] - pos[0] + 8) & 0xFF) << 16
        | ((to[1] - pos[1] + 8) & 0xFF) << 8
        | (to[2] - pos[2] + 8) & 0xFF
}
/// `Shulker.teleportSomewhere`: up to five tries within 8 blocks; never
/// without AI.
fn teleport(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) -> bool {
    if m.no_ai || !m.alive() {
        return false;
    }
    let old = block_pos(m);
    for _ in 0..5 {
        let r = |m: &mut Mob| m.random.next_int_bound(17).unwrap_or(8) - 8;
        let t = [old[0] + r(m), old[1] + r(m), old[2] + r(m)];
        let unit = Aabb::new(
            Vec3::new(f64::from(t[0]), f64::from(t[1]), f64::from(t[2])),
            Vec3::new(
                f64::from(t[0]) + 1.0,
                f64::from(t[1]) + 1.0,
                f64::from(t[2]) + 1.0,
            ),
        );
        if t[1] <= w.world.bottom_y()
            || !w.facts.is_air(w.world.block(t[0], t[1], t[2]))
            // WorldBorder.isWithinBounds(BlockPos): the block's corner, no margin.
            || w.border
                .is_some_and(|b| !b.is_within_bounds(f64::from(t[0]), f64::from(t[2]), 0.0))
            || !no_collision(m, w, unit.deflate(Vec3::new(1.0e-6, 1.0e-6, 1.0e-6)))
        {
            continue;
        }
        let Some(face) = attachable(m, w, t) else {
            continue;
        };
        // `#minecraft:shulker_does_not_teleport_to` (bedrock) is never clung to.
        let s = face_step(face);
        if w.has_tag(
            "minecraft:shulker_does_not_teleport_to",
            w.block_name(t[0] + s[0], t[1] + s[1], t[2] + s[2]),
        ) {
            continue;
        }
        // EntityTeleportEvent.EnderEntity: the spot is where `setPos` snaps to.
        let mut t = t;
        if crate::native_client_hooks::has_mods() {
            let mut target = [
                f64::from(t[0]) + 0.5,
                f64::from(t[1]),
                f64::from(t[2]) + 0.5,
            ];
            let mut cancel = false;
            super::enderman::native_ender_entity_teleport(
                w.loop_context,
                m.id,
                &m.kind.id,
                [m.position.x, m.position.y, m.position.z],
                &mut target,
                &mut cancel,
            );
            if cancel {
                return false;
            }
            if target.iter().all(|v| v.is_finite()) {
                t = [
                    target[0].floor() as i32,
                    (target[1] + 0.5).floor() as i32,
                    target[2].floor() as i32,
                ];
            }
        }
        // unRide: whoever rides it gets off where it stands, and it gets
        // off its own vehicle (it lands at the target below).
        events.push(MobEvent::EjectPassengers {
            mob: m.id,
            from: m.position,
        });
        super::riders::stop_riding(m, None);
        m.extra.variant3 = face;
        events.extend(m.play_sound("entity.shulker.teleport", 1.0, 1.0));
        super::living::teleports::snap_to_with(
            m,
            Vec3::new(
                f64::from(t[0]) + 0.5,
                f64::from(t[1]),
                f64::from(t[2]) + 0.5,
            ),
            w.section_writer.clone(),
        );
        // `level.gameEvent(GameEvent.TELEPORT, oldPos, Context.of(this))`:
        // the BlockPos overload uses `Vec3.atCenterOf(oldPos)`, between the
        // sound and the level event.
        events.push(MobEvent::GameEvent {
            event: "minecraft:teleport",
            at: [
                f64::from(old[0]) + 0.5,
                f64::from(old[1]) + 0.5,
                f64::from(old[2]) + 0.5,
            ],
            source: m.id,
            state: horizon_world::registry::BlockStateId(0),
        });
        // Level.levelEvent(2016, oldPos, packedDiff): the teleport's
        // particles at both ends, seen by the players around.
        events.push(MobEvent::LevelEvent {
            id: 2016,
            pos: old,
            data: pack_diff(old, t),
        });
        m.needs_sync = true;
        m.extra.counter = 0;
        m.set_ai_target(w, None);
        return true;
    }
    false
}
/// `Shulker.setRawPeekAmount`: the shell opens or closes with a sound.
fn set_peek(
    m: &mut Mob,
    amount: i32,
    events: &mut Vec<MobEvent>,
    catalog: &std::sync::Arc<horizon_world::attributes::entity::Catalog>,
) {
    use horizon_world::attributes::{Modifier, Operation};
    let seed = if m.extra.live.built().is_none() {
        crate::entity_nbt::attribute_entries(m)
            .into_iter()
            .map(|(_, entry)| entry)
            .collect()
    } else {
        Vec::new()
    };
    m.extra
        .live
        .edit(
            catalog,
            &m.kind.id,
            "minecraft:armor",
            true,
            || seed,
            |value, observer| {
                value.remove("minecraft:covered", observer)?;
                if amount == 0 {
                    value.add_permanent(
                        Modifier::new("minecraft:covered", 20.0, Operation::AddValue).unwrap(),
                        observer,
                    )?;
                }
                Ok(())
            },
        )
        .expect("a shulker has an armor attribute");
    m.extra
        .live
        .keep_transient("minecraft:armor", "minecraft:covered", None);
    let sound = if amount == 0 {
        "entity.shulker.close"
    } else {
        "entity.shulker.open"
    };
    events.extend(m.play_sound(sound, 1.0, 1.0));
    // Shulker.setRawPeekAmount: CONTAINER_CLOSE as the lid shuts, CONTAINER_OPEN as it opens.
    events.push(MobEvent::GameEvent {
        event: if amount == 0 {
            "minecraft:container_close"
        } else {
            "minecraft:container_open"
        },
        at: [m.position.x, m.position.y, m.position.z],
        source: m.id,
        state: horizon_world::registry::BlockStateId(0),
    });
    // The getAttribute(ARMOR) calls make the instance (saved as an armor entry
    // even with no modifier) and swap the covered +20 modifier.
    use super::finalize::{Attr, Op};
    super::finalize::set_base(m, Attr::Armor, super::finalize::base_value(m, Attr::Armor));
    super::finalize::remove_modifier(m, Attr::Armor, "minecraft:covered");
    if amount == 0 {
        super::finalize::add_modifier(m, Attr::Armor, "minecraft:covered", 20.0, Op::AddValue);
    }
    m.extra.counter = amount;
}
/// `Shulker.updatePeekAmount`/`updatePeekAmountO`: the eased peek.
fn ease_peek(m: &mut Mob) -> (f32, f32) {
    let old = m.anim.v[PEEK];
    let target = m.extra.counter as f32 * 0.01;
    // `Mth.clamp(float, float, float)` tolerates `max < min` (a negative or
    // oversized raw `Peek`), where `f32::clamp` would panic.
    let mth_clamp = |v: f32, lo: f32, hi: f32| if v < lo { lo } else { v.min(hi) };
    let new = if old > target {
        mth_clamp(old - 0.05, target, 1.0)
    } else {
        mth_clamp(old + 0.05, 0.0, target)
    };
    m.anim.v[PEEK] = new;
    (old, new)
}
/// `Entity.load` on a live shell (`/data merge`): `readAdditionalSaveData`
/// reads only the raw `Peek`, the lid's target, so `currentPeekAmount` keeps
/// its eased value from `old` and the lid eases toward the new target. (A
/// shell loaded or summoned fresh still starts with its lid at the raw
/// `Peek` here, where vanilla's starts shut and eases open.)
pub fn keep_eased_peek(slot: &mut Mob, old: &Mob) {
    slot.anim.v[PEEK] = old.anim.v[PEEK];
    slot.anim.vo[PEEK] = old.anim.vo[PEEK];
}
/// `Shulker.tick` additions: stay still and square on its block, then
/// [`shell_tick`].
pub fn tick(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    m.velocity = Vec3::ZERO;
    // `LivingEntity.travel` still moves it by that zero motion: the move meets
    // nothing below, so `setOnGroundWithMovement` clears a loaded `OnGround`.
    m.on_ground = false;
    m.body_yaw = 0.0;
    shell_tick(m, w, events);
}
/// `Shulker.tick`'s own part, which runs with or without AI: a shell that
/// rides nothing keeps a face (or teleports), and the lid eases toward its
/// raw peek, pushing whatever it opens into.
pub fn shell_tick(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    let p = block_pos(m);
    if m.extra.mount.is_none() && !can_stay_at(m, w, p, m.extra.variant3) {
        match attachable(m, w, p) {
            Some(f) => m.extra.variant3 = f,
            None => {
                teleport(m, w, events);
            }
        }
    }
    let (old, new) = ease_peek(m);
    if new != old {
        on_peek_change(m, old, new, events);
    }
}
/// `Shulker.getPhysicalPeek`: the lid's lift for a peek amount.
fn physical_peek(amount: f32) -> f32 {
    0.5 - ((0.5 + amount) * PI).msin() * 0.5
}
/// `Shulker.onPeekAmountChange`'s push: the step out of the lid's way (the
/// lift gained, in float, times the scale) and the box the lid swept, while
/// it opens.
fn peek_push(m: &Mob, old: f32, new: f32) -> Option<([f64; 3], Aabb)> {
    let dir = opposite(m.extra.variant3);
    let s = face_step(dir);
    let size = m.model_scale();
    let (old_p, new_p) = (physical_peek(old), physical_peek(new));
    let push = (new_p - old_p) * size;
    if push <= 0.0 {
        return None;
    }
    let delta = s.map(|step| f64::from(push * step as f32));
    let area = progress_aabb(dir, f64::from(old_p), f64::from(new_p), m.position, size);
    Some((delta, area))
}
/// `Shulker.onPeekAmountChange`: an opening shell pushes out of its way
/// every entity in the box the lid swept, through [`MobEvent::LidPush`]
/// (the game's one lid push picks them and moves them).
fn on_peek_change(m: &Mob, old: f32, new: f32, events: &mut Vec<MobEvent>) {
    if let Some((delta, area)) = peek_push(m, old, new) {
        events.push(MobEvent::LidPush {
            shulker: m.id,
            area,
            delta,
        });
    }
}
/// `Shulker.tick`'s `onPeekAmountChange` on a client that is not the server,
/// after `client_tick` eased the lid: the client moves its own player, which
/// the [`MobEvent::LidPush`] reaches.
pub fn client_push(m: &Mob, events: &mut Vec<MobEvent>) {
    let (old, new) = (m.anim.vo[PEEK], m.anim.v[PEEK]);
    if new != old {
        on_peek_change(m, old, new, events);
    }
}
/// `ShulkerLookControl.getYRotD`: the look yaw in the open direction's
/// plane (`None`: the target is on the head's own axis).
pub fn look_yaw(m: &Mob, at: [f64; 3]) -> Option<f32> {
    let open = opposite(m.extra.variant3);
    // `attachFace.getRotation().transform(FORWARD)`: the model's forward
    // rotated as the renderer does (`rotations` uses the same quats).
    let forward = face_quat(m.extra.variant3) * glam::Vec3::Z;
    let s = face_step(open).map(|v| v as f32);
    let right = glam::Vec3::from_array(s).cross(forward);
    let out = glam::Vec3::new(
        (at[0] - m.position.x) as f32,
        (at[1] - m.eye_y()) as f32,
        (at[2] - m.position.z) as f32,
    );
    let (delta_right, delta_forward) = (right.dot(out), forward.dot(out));
    if delta_right.abs() <= 1.0e-5 && delta_forward.abs() <= 1.0e-5 {
        return None;
    }
    Some(horizon_core::geometry::trig::atan2_degrees(
        f64::from(-delta_right),
        f64::from(delta_forward),
    ))
}
/// `Shulker.tick` on a client that is not the server: the teleport slide
/// counts down (`setPos` armed it when the move packet arrived), the lid
/// eases to the peek it was sent, and the body stays square
/// (`ShulkerBodyRotationControl`).
pub fn client_tick(m: &mut Mob) {
    if m.extra.scratch[0] > 0 {
        m.extra.scratch[0] -= 1;
    }
    m.anim.vo = m.anim.v;
    ease_peek(m);
    m.body_yaw = 0.0;
}
/// `Shulker.setPos`'s centre snap, for a server write that is not a move
/// packet: a rider a vehicle has just let out is no longer a passenger, so
/// its dismount point lands on the block centre (x/z centred, y at the base
/// of the block row `floor(y + 0.5)` picks). A rider still aboard and every
/// other species keep the raw point.
pub fn server_dismount_pos(m: &Mob, at: Vec3) -> Vec3 {
    if m.species() == Species::Shulker && !m.extra.passenger {
        Vec3::new(at.x.floor() + 0.5, (at.y + 0.5).floor(), at.z.floor() + 0.5)
    } else {
        at
    }
}
/// `Shulker.setPos`. A shulker's interpolation handler is `NO_OP`, so a move
/// packet lands here instead of being stepped. Not a passenger: the position
/// snaps to the block centre. A block change after the first tick closes the
/// lid, and, off a vehicle and other than toward the block the current slide
/// remembers, starts the 6-tick slide from the block it was in before the
/// packet and snaps `previous` so ordinary interpolation does not also run.
pub fn client_set_pos(m: &mut Mob, x: f64, y: f64, z: f64) {
    let old = block_pos(m);
    m.position = server_dismount_pos(m, Vec3::new(x, y, z));
    // `setPos` sees `tickCount == 0` and starts nothing.
    if m.age == 0 {
        return;
    }
    let pos = block_pos(m);
    if pos == old {
        return;
    }
    m.extra.counter = 0;
    if m.extra.passenger {
        return;
    }
    let remembered = [m.extra.scratch[1], m.extra.scratch[2], m.extra.scratch[3]];
    if m.extra.scratch[0] > 0 && pos == remembered {
        return;
    }
    m.extra.scratch[1] = old[0];
    m.extra.scratch[2] = old[1];
    m.extra.scratch[3] = old[2];
    m.extra.scratch[0] = 6;
    m.previous = m.position;
}
/// `Shulker.getRenderPosition`: while the slide has ticks left, the model is
/// pulled back toward the block it left by `((ticks - partial) / 6)^2`,
/// times `getScale`. Vanilla's `null` is no offset.
pub fn render_offset(m: &Mob, alpha: f32) -> glam::DVec3 {
    let ticks = m.extra.scratch[0];
    if m.species() != Species::Shulker || ticks <= 0 {
        return glam::DVec3::ZERO;
    }
    let mut scale = (f64::from(ticks) - f64::from(alpha)) / 6.0;
    scale *= scale;
    scale *= f64::from(m.model_scale());
    let current = block_pos(m);
    let old = [m.extra.scratch[1], m.extra.scratch[2], m.extra.scratch[3]];
    glam::DVec3::new(
        -f64::from(current[0] - old[0]) * scale,
        -f64::from(current[1] - old[1]) * scale,
        -f64::from(current[2] - old[2]) * scale,
    )
}
/// `Shulker.hurtServer`: direct AbstractArrow entities, including ThrownTrident, bounce off a closed shell.
pub fn accepts(m: &Mob, source: &Damage, attack: &crate::health::Attack) -> bool {
    !(m.extra.counter == 0 && attack.direct_is_arrow(source))
}
/// `Shulker.hurtServer` after the damage: below half health, a one in four
/// chance to teleport away.
pub fn after_hurt(m: &mut Mob) {
    if m.health < m.attrs.max_health * 0.5 && m.random.next_int_bound(4).unwrap_or(1) == 0 {
        // The teleport needs the world, which `Mob::damage` has not: whoever
        // dealt the hurt runs it right after (`hurt_teleport`,
        // `run_pending_teleports`).
        m.extra.flag = true;
    }
}
/// `Shulker.hurtServer` after a shulker bullet's damage: unless the
/// low-health teleport was drawn instead (`else if`), `hitByShulkerBullet`
/// runs right after the hurt (`run_pending_teleports`). Whether the shell is
/// open is read here, at hurt time.
pub fn hit_by_bullet(m: &mut Mob) {
    if m.species() == Species::Shulker && !m.extra.flag && m.extra.counter != 0 {
        m.extra.flag2 = true;
    }
}
/// Whether a hurt left `Shulker.hurtServer` a teleport to make.
pub fn teleport_pending(m: &Mob) -> bool {
    m.species() == Species::Shulker && (m.extra.flag || m.extra.flag2)
}
/// `Shulker.hurtServer`'s low-health `teleportSomewhere()`, inside the hurt
/// `after_hurt` drew it for (a hurt within the shulker's own tick).
pub fn hurt_teleport(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if m.species() == Species::Shulker && m.extra.flag {
        m.extra.flag = false;
        teleport(m, w, events);
    }
}
/// The teleport `Shulker.hurtServer` makes inside a hurt: the low-health
/// `teleportSomewhere()` (`after_hurt`), else a bullet's
/// `hitByShulkerBullet()` (`hit_by_bullet`).
pub fn run_pending_teleports(
    m: &mut Mob,
    w: &MobWorld,
    level_random: &mut LevelRandom,
    events: &mut Vec<MobEvent>,
) {
    hurt_teleport(m, w, events);
    if m.extra.flag2 {
        m.extra.flag2 = false;
        hit_by_shulker_bullet(m, w, level_random, events);
    }
}
/// What a hurt left that no one ran right after it (a hurt the game layer
/// does not settle at once).
pub fn ai_step(
    m: &mut Mob,
    w: &MobWorld,
    level_random: &mut LevelRandom,
    events: &mut Vec<MobEvent>,
) {
    run_pending_teleports(m, w, level_random, events);
}
/// The colour byte of the baby a bullet-hit shell leaves behind
/// (`baby.setVariant(this.getVariant())` in vanilla): `getColor` reads the
/// saved byte signed — 16 and above are undyed ([`NO_COLOR`]), a negative
/// byte goes through `DyeColor.byId`'s `OutOfBoundsStrategy.ZERO` to white
/// (0), and 0..=15 is the dye itself.
fn baby_color(color: u8) -> u8 {
    let color = color as i8;
    if color < 0 {
        0
    } else if color <= 15 {
        color as u8
    } else {
        NO_COLOR
    }
}
/// `Shulker.hitByShulkerBullet` (only queued by an open shulker): it
/// teleports, and leaves a new one of its colour behind unless shulkers
/// crowd the place (one in five fewer chances for every other shulker
/// within 8 blocks).
fn hit_by_shulker_bullet(
    m: &mut Mob,
    w: &MobWorld,
    level_random: &mut LevelRandom,
    events: &mut Vec<MobEvent>,
) {
    let old_position = m.position;
    let old_box = m.bounds();
    if !teleport(m, w, events) {
        return;
    }
    let area = old_box.inflate(Vec3::new(8.0, 8.0, 8.0));
    // The shulker itself stands within reach of its old box, so it counts.
    let others = w
        .others_near(area)
        .filter(|s| {
            s.alive && s.species == Species::Shulker && s.id != m.id && s.bounds.intersects(area)
        })
        .count();
    let failure_chance = others as f32 / 5.0;
    // The level's random, not the shulker's.
    if level_random.next_float() < failure_chance {
        return;
    }
    let mut baby = Mob::new(0, m.kind.clone(), old_position, 0.0);
    baby.extra.color = baby_color(m.extra.color);
    events.push(MobEvent::Spawn(Box::new(baby)));
}
/// A ProjectileWorld over the mob world, for aiming a new bullet.
struct Probe<'a, 'w> {
    w: &'a MobWorld<'w>,
    targets: Vec<(Who, Aabb)>,
}
impl ProjectileWorld for Probe<'_, '_> {
    fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        None
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &self.targets
    }
    fn empty(&self, p: [i32; 3]) -> bool {
        self.w.facts.is_air(self.w.world.block(p[0], p[1], p[2]))
    }
    fn can_stand_on(&self, p: [i32; 3], entity_y: f64) -> bool {
        crate::collisions::projectile_can_stand_on(
            self.w.world,
            self.w.collision,
            horizon_core::position::BlockPos::new(p[0], p[1], p[2]),
            entity_y,
        )
    }
}
/// `level().getDifficulty() != Difficulty.PEACEFUL`, which the shulker's
/// attack goal and target goal check.
fn peaceful_off(_m: &Mob, w: &MobWorld) -> bool {
    w.difficulty.effective != 0.0
}
/// `ShulkerAttackGoal`: open up and fire a bullet every one to five and a
/// half seconds at a target within 20 blocks.
#[derive(Clone, Debug)]
struct ShulkerAttack {
    attack_time: i32,
}
impl Goal for ShulkerAttack {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.target_info(cx.w).is_some_and(|t| t.alive) && peaceful_off(m, cx.w)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.attack_time = 20;
        set_peek(m, 100, cx.events, cx.w.attributes);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        set_peek(m, 0, cx.events, cx.w.attributes);
    }
    /// `Shulker.ShulkerAttackGoal.tick`: the bullet starts at the centre of
    /// the shulker's box ([`bullet_origin`]).
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if !peaceful_off(m, cx.w) {
            return;
        }
        self.attack_time -= 1;
        let (Some(who), Some(t)) = (m.ai.target, m.target_info(cx.w)) else {
            return;
        };
        m.look_at_speed([t.position.x, t.eye_y, t.position.z], 180.0, 180.0);
        if t.position.distance_squared(m.position) >= 400.0 {
            m.set_ai_target(cx.w, None);
            return;
        }
        if self.attack_time > 0 {
            return;
        }
        self.attack_time = 20 + m.random.next_int_bound(10).unwrap_or(0) * 20 / 2;
        let probe = Probe {
            w: cx.w,
            targets: vec![(who, t.bounds)],
        };
        let axis = match m.extra.variant3 {
            0 | 1 => 1,
            2 | 3 => 2,
            _ => 0,
        };
        let seed = m.random.next_long() as u64 | 1;
        let bullet =
            Projectile::shulker_bullet(&probe, bullet_origin(m), Who::Mob(m.id), who, axis, seed);
        cx.events
            .push(cx.w.route_player_event(MobEvent::Projectile(bullet)));
        let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
        cx.events
            .extend(m.play_sound("entity.shulker.shoot", 2.0, pitch));
    }
}
/// `ShulkerPeekGoal`: idle peeks of one to three seconds.
#[derive(Clone, Debug)]
struct Peek {
    time: i32,
}
impl Goal for Peek {
    goal_clone!();
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.ai.target.is_none()
            && m.random.next_int_bound(reduced(40)).unwrap_or(1) == 0
            && can_stay_at(m, cx.w, block_pos(m), m.extra.variant3)
    }
    fn can_continue(&mut self, m: &mut Mob, _cx: &mut Cx) -> bool {
        m.ai.target.is_none() && self.time > 0
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.time = reduced(20 * (1 + m.random.next_int_bound(3).unwrap_or(0)));
        set_peek(m, 30, cx.events, cx.w.attributes);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        if m.ai.target.is_none() {
            set_peek(m, 0, cx.events, cx.w.attributes);
        }
    }
    fn tick(&mut self, _m: &mut Mob, _cx: &mut Cx) {
        self.time -= 1;
    }
}
/// The shell's texture: plain or dyed.
pub fn texture(m: &Mob) -> &'static str {
    const COLORS: [&str; 16] = [
        "entity/shulker/shulker_white",
        "entity/shulker/shulker_orange",
        "entity/shulker/shulker_magenta",
        "entity/shulker/shulker_light_blue",
        "entity/shulker/shulker_yellow",
        "entity/shulker/shulker_lime",
        "entity/shulker/shulker_pink",
        "entity/shulker/shulker_gray",
        "entity/shulker/shulker_light_gray",
        "entity/shulker/shulker_cyan",
        "entity/shulker/shulker_purple",
        "entity/shulker/shulker_blue",
        "entity/shulker/shulker_brown",
        "entity/shulker/shulker_green",
        "entity/shulker/shulker_red",
        "entity/shulker/shulker_black",
    ];
    // Shulker.getColor: the saved byte is signed; 16 and above are undyed, and
    // DyeColor.byId sends a negative id to white (OutOfBoundsStrategy.ZERO).
    match m.extra.color as i8 {
        16.. => "entity/shulker/shulker",
        c => COLORS[c.max(0) as usize],
    }
}
/// `attachFace.getOpposite().getRotation()` by attach face: the open
/// direction's rotation (`Direction.getRotation` of `face ^ 1`).
fn face_quat(face: u8) -> glam::Quat {
    match face.min(5) {
        // Attached below: upright.
        0 => glam::Quat::IDENTITY,
        1 => glam::Quat::from_rotation_x(PI),
        2 => glam::Quat::from_rotation_x(PI / 2.0),
        3 => glam::Quat::from_euler(glam::EulerRot::XYZ, PI / 2.0, 0.0, PI),
        4 => glam::Quat::from_euler(glam::EulerRot::XYZ, PI / 2.0, 0.0, -PI / 2.0),
        _ => glam::Quat::from_euler(glam::EulerRot::XYZ, PI / 2.0, 0.0, PI / 2.0),
    }
}
/// `ShulkerRenderer.setupRotations`: turned onto its attach face around the
/// block's centre (after a half turn of the body).
pub fn rotations(m: &Mob) -> glam::Mat4 {
    let q = face_quat(m.extra.variant3);
    glam::Mat4::from_rotation_y(PI)
        * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.5, 0.0))
        * glam::Mat4::from_quat(q)
        * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.5, 0.0))
}
/// `ShulkerModel.setupAnim`: the lid rises and twists with the peek, the
/// head turns.
pub fn anim(m: &Mob, s: &State, p: &mut Poses) {
    let peek = m.anim.lerp(PEEK, s.partial);
    let bs = (0.5 + peek) * PI;
    let q = -1.0 + bs.msin();
    let extra = if bs > PI {
        (s.age * 0.1).msin() * 0.7
    } else {
        0.0
    };
    let lid = p.get("lid");
    lid[1] = 16.0 + bs.msin() * 8.0 + extra;
    lid[4] = if peek > 0.3 {
        q * q * q * q * PI * 0.125
    } else {
        0.0
    };
    p.xrot("head", s.x_rot.to_radians());
    p.yrot("head", (s.y_rot - 180.0).to_radians());
}

#[cfg(test)]
#[path = "shulker_space_tests.rs"]
mod space_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;
    use horizon_core::nbt::Tag;
    use std::sync::Arc;

    use horizon_world::{
        attribute_map::ValueKind,
        attributes::{Modifier, Operation, entity::Catalog},
    };

    fn catalog() -> Arc<Catalog> {
        let bits = |v: f64| format!("{:016x}", v.to_bits());
        Arc::new(Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION,
            "attributes": [
                {"id":"minecraft:armor", "default":bits(0.0), "min":bits(0.0), "max":bits(30.0), "syncable":true},
                {"id":"minecraft:armor_toughness", "default":bits(0.0), "min":bits(0.0), "max":bits(20.0), "syncable":true}
            ],
            "entities": {"minecraft:shulker":{"minecraft:armor":bits(0.0), "minecraft:armor_toughness":bits(0.0)}}
        })).unwrap())
    }

    fn armor(m: &Mob, catalog: &Arc<Catalog>) -> f64 {
        m.extra
            .live
            .read(
                catalog,
                &m.kind.id,
                "minecraft:armor",
                ValueKind::Computed,
                Vec::new,
            )
            .unwrap()
    }

    fn modifiers(m: &Mob, catalog: &Arc<Catalog>) -> Vec<Modifier> {
        m.extra
            .live
            .modifiers(catalog, &m.kind.id, "minecraft:armor", Vec::new)
            .unwrap()
    }

    #[test]
    fn covered_is_a_permanent_map_modifier_only_at_the_peek_transition() {
        let catalog = catalog();
        for operation in [Operation::AddMultipliedTotal, Operation::AddMultipliedBase] {
            let mut m = shulker();
            // Construction defines raw peek 0, not a modifier.
            assert_eq!(armor(&m, &catalog), 0.0);
            assert!(modifiers(&m, &catalog).is_empty());
            m.extra
                .live
                .edit(
                    &catalog,
                    &m.kind.id,
                    "minecraft:armor",
                    true,
                    Vec::new,
                    |value, observer| {
                        value.set_base_value(5.0, observer)?;
                        value.add_permanent(
                            Modifier::new("test:scale", 0.1, operation).unwrap(),
                            observer,
                        )
                    },
                )
                .unwrap();
            let mut events = Vec::new();
            set_peek(&mut m, 30, &mut events, &catalog);
            assert_eq!(armor(&m, &catalog), 5.5);
            set_peek(&mut m, 0, &mut events, &catalog);
            // (5 + 20) * 1.1 = 27.5 for either multiplier; damage alone floors.
            assert!((armor(&m, &catalog) - 27.5).abs() < 1e-12);
            assert_eq!(super::super::armor::values(&m), (27.0, 0.0));
            let covered = modifiers(&m, &catalog)
                .into_iter()
                .find(|m| m.id() == "minecraft:covered")
                .unwrap();
            assert_eq!(covered.amount(), 20.0);
            assert_eq!(covered.operation(), Operation::AddValue);
            set_peek(&mut m, 0, &mut events, &catalog);
            assert_eq!(modifiers(&m, &catalog).len(), 2);
            let live = m.extra.live.built().unwrap();
            assert_eq!(
                live.value(live.key("minecraft:armor"), ValueKind::Base)
                    .unwrap(),
                5.0
            );
            // Raw Peek loads independently of saved covered, not through the setter.
            m.extra.counter = 30;
            let types = [(m.kind.id.clone(), m.kind.clone())].into_iter().collect();
            let tag = crate::entity_nbt::mob_to_nbt(&m, [0; 4], None, None, |_| None);
            let loaded = crate::entity_nbt::mob_from_nbt(&tag, &types, 2, None).unwrap();
            assert_eq!(loaded.extra.counter, 30);
            assert!(loaded.extra.live.built().is_none());
            super::super::armor::prepare(&loaded, &catalog);
            assert_eq!(super::super::armor::values(&loaded), (27.0, 0.0));
            assert_eq!(modifiers(&loaded, &catalog).len(), 2);
            m.extra.live.invalidate();
            assert!((armor(&m, &catalog) - 27.5).abs() < 1e-12);
            set_peek(&mut m, 100, &mut events, &catalog);
            assert_eq!(armor(&m, &catalog), 5.5);
            m.extra.live.invalidate();
            assert_eq!(modifiers(&m, &catalog).len(), 1);
            assert_eq!(armor(&m, &catalog), 5.5);
            set_peek(&mut m, 0, &mut events, &catalog);
            m.extra
                .live
                .edit(
                    &catalog,
                    &m.kind.id,
                    "minecraft:armor",
                    true,
                    Vec::new,
                    |value, observer| value.set_base_value(20.0, observer),
                )
                .unwrap();
            assert_eq!(armor(&m, &catalog), 30.0);
            assert_eq!(super::super::armor::values(&m), (30.0, 0.0));
        }
    }

    #[test]
    #[ignore = "daily"]
    fn teleport_closes_raw_peek_without_adding_covered() {
        assert!(super::super::world::with_built_test_world(
            &[],
            |world, registry| {
                for x in -2..=1 {
                    for z in -2..=1 {
                        world
                            .chunks
                            .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
                    }
                }
                let stone = registry.default_state("minecraft:stone").unwrap();
                for x in -24..=24 {
                    for z in -24..=24 {
                        world.set(x, 63, z, stone).unwrap();
                    }
                }
            },
            |world, _| {
                let mut m = shulker();
                m.position = Vec3::new(0.5, 64.0, 0.5);
                m.random = horizon_core::random::EntityRandom::own(
                    horizon_core::random::LegacyRandom::new(0),
                );
                let mut events = Vec::new();
                set_peek(&mut m, 100, &mut events, world.attributes);
                assert!(modifiers(&m, world.attributes).is_empty());
                assert!((0..100).any(|_| teleport(&mut m, world, &mut events)));
                assert_eq!(m.extra.counter, 0);
                assert!(modifiers(&m, world.attributes).is_empty());
                assert_eq!(super::super::armor::values(&m), (0.0, 0.0));
            }
        ));
    }

    #[test]
    fn loading_a_closed_peek_does_not_add_covered() {
        let m = shulker();
        let types = [(m.kind.id.clone(), m.kind)].into_iter().collect();
        let tag = Tag::compound([
            (
                "id",
                horizon_client_core::nbt_value::string("minecraft:shulker"),
            ),
            ("Pos", Tag::List(vec![Tag::Double(0); 3])),
            ("Peek", Tag::Byte(0)),
        ]);
        let loaded = crate::entity_nbt::mob_from_nbt(&tag, &types, 2, None).unwrap();
        assert_eq!(armor(&loaded, &catalog()), 0.0);
        assert!(modifiers(&loaded, &catalog()).is_empty());
    }

    /// The clone baby's colour: `baby.setVariant(this.getVariant())` — the
    /// parent's signed colour byte through `DyeColor.byId` (a negative byte
    /// takes white, `OutOfBoundsStrategy.ZERO`), undyed from 16 up.
    #[test]
    fn a_clone_baby_takes_its_parents_colour_as_vanilla_reads_it() {
        for (parent, baby) in [
            (0u8, 0u8),
            (4, 4),
            (15, 15),
            (16, 16),
            (17, 16),
            (127, 16),
            (128, 0),
            (255, 0),
        ] {
            assert_eq!(baby_color(parent), baby, "parent colour byte {parent}");
        }
    }

    /// A shell's constructor never sets no-gravity: a fresh one saves no
    /// `NoGravity`, however it was made (summoned, spawned, or cloned).
    #[test]
    fn a_fresh_shulker_saves_no_no_gravity() {
        let m = shulker();
        assert!(!m.no_gravity);
        let tag = crate::entity_nbt::mob_to_nbt(&m, [0; 4], None, None, |_| None);
        assert!(tag.get("NoGravity").is_none());
    }

    /// `AttributeMap.pack` lists the instances construction made in
    /// attribute order: the movement_speed a ticked shell made comes before
    /// the armor its peek amount made, not after it.
    #[test]
    fn saved_attributes_list_the_made_movement_speed_before_armor() {
        let mut m = shulker();
        m.age = 1;
        set_peek(&mut m, 100, &mut Vec::new(), &catalog());
        let tag = crate::entity_nbt::mob_to_nbt(&m, [0; 4], None, None, |_| None);
        let ids: Vec<String> = match tag.get("attributes") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|t| match t.get("id") {
                    Some(Tag::String(s)) => Some(String::from_utf16_lossy(&s.0)),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let movement = ids
            .iter()
            .position(|id| id == "minecraft:movement_speed")
            .expect("movement_speed saved");
        let armor = ids
            .iter()
            .position(|id| id == "minecraft:armor")
            .expect("armor saved");
        assert!(movement < armor, "{ids:?}");
    }

    #[test]
    fn opening_forgets_a_removed_transient_covered() {
        let catalog = catalog();
        for peek in [100, 0] {
            let mut m = shulker();
            let modifier = Modifier::new("minecraft:covered", 7.0, Operation::AddValue).unwrap();
            m.extra
                .live
                .edit(
                    &catalog,
                    &m.kind.id,
                    "minecraft:armor",
                    true,
                    Vec::new,
                    |value, observer| value.add_transient(modifier.clone(), observer),
                )
                .unwrap();
            m.extra
                .live
                .keep_transient("minecraft:armor", "minecraft:covered", Some(modifier));
            set_peek(&mut m, peek, &mut Vec::new(), &catalog);
            m.extra.live.invalidate();
            assert_eq!(armor(&m, &catalog), if peek == 0 { 20.0 } else { 0.0 });
        }
    }

    /// `Shulker.setPos`: a piston's push lands on the block centre, the y
    /// rounded by `floor(y + 0.5)`, not left at the pushed offset.
    #[test]
    fn a_pushed_position_snaps_to_the_block_centre() {
        let mut m = shulker();
        m.position = Vec3::new(0.5, 4.0, 0.5);
        client_set_pos(&mut m, 0.5, 3.49, 0.5);
        assert_eq!(m.position, Vec3::new(0.5, 3.0, 0.5));
        client_set_pos(&mut m, 2.9, 3.0, -0.2);
        assert_eq!(m.position, Vec3::new(2.5, 3.0, -0.5));
    }

    /// A server dismount write (`setPos` off the vehicle) centres a shulker
    /// that is no longer riding; a riding shulker and a pig keep the raw point.
    #[test]
    fn a_dismounted_shulker_is_centred_but_a_riding_one_and_a_pig_are_not() {
        let at = Vec3::new(2.9, 3.49, -0.2);
        let mut m = shulker();
        assert_eq!(server_dismount_pos(&m, at), Vec3::new(2.5, 3.0, -0.5));
        assert_eq!(
            server_dismount_pos(&m, Vec3::new(2.9, 3.5, -0.2)),
            Vec3::new(2.5, 4.0, -0.5)
        );
        m.extra.passenger = true;
        assert_eq!(server_dismount_pos(&m, at), at);
        let mut pig = shulker();
        Arc::make_mut(&mut pig.kind).species = Species::Pig;
        assert_eq!(server_dismount_pos(&pig, at), at);
    }

    /// `Mth.clamp` saturates when the target is below the floor: a negative
    /// raw `Peek` eases the lid there once and then holds, no panic.
    #[test]
    fn a_negative_peek_target_does_not_panic() {
        let mut m = shulker();
        m.extra.counter = -1;
        for _ in 0..3 {
            ease_peek(&mut m);
        }
        assert_eq!(m.anim.v[PEEK], -0.01);
    }

    /// Shulker.setRawPeekAmount: the lid opening posts CONTAINER_OPEN and shutting
    /// CONTAINER_CLOSE, for the sculk sensors and wardens nearby.
    #[test]
    fn the_lid_posts_container_open_and_close() {
        let posted = |events: &[MobEvent]| -> Vec<&'static str> {
            events
                .iter()
                .filter_map(|e| match e {
                    MobEvent::GameEvent { event, .. } => Some(*event),
                    _ => None,
                })
                .collect()
        };
        let mut m = shulker();
        let mut events = Vec::new();
        set_peek(&mut m, 30, &mut events, &catalog());
        assert_eq!(posted(&events), ["minecraft:container_open"]);
        let mut events = Vec::new();
        set_peek(&mut m, 0, &mut events, &catalog());
        assert_eq!(posted(&events), ["minecraft:container_close"]);
    }

    /// `Shulker.setDeltaMovement` is empty: a hit's knockback leaves the shell where it is.
    #[test]
    fn a_hit_does_not_move_a_shulker() {
        let mut m = shulker();
        m.on_ground = true;
        m.knockback(
            &mut crate::health::TestLevel::new(0).level(),
            0.4,
            3.0,
            -4.0,
            &Damage::of(crate::mobs::DamageKind::Thrown),
            1.0,
        );
        assert_eq!(m.velocity, Vec3::ZERO);
    }

    /// A shulker fixed to a block face.
    pub(super) fn shulker() -> Mob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:shulker".into();
        k.species = Species::Shulker;
        k.max_head_y_rot = 180.0;
        k.attributes = Arc::new(
            [
                ("minecraft:armor".into(), 0.0),
                ("minecraft:armor_toughness".into(), 0.0),
            ]
            .into_iter()
            .collect(),
        );
        // EntityTypes.SHULKER: sized(1.0F, 1.0F).eyeHeight(0.5F).
        k.width = 1.0;
        k.height = 1.0;
        k.eye_height = 0.5;
        let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
        m.extra.variant3 = 2;
        m
    }

    /// A box query over many mobs (a boat's) tests their positions against
    /// `BoxReach` first. It has to reach an open lid on every face:
    /// `makeBoundingBox` grows the shell a block out from its position,
    /// sideways or below it too.
    #[test]
    fn box_reach_reaches_an_open_lid_on_every_face() {
        for face in 0..6u8 {
            let mut m = shulker();
            m.position = Vec3::new(0.5, 4.0, 0.5);
            m.extra.variant3 = face;
            m.anim.v[PEEK] = 1.0;
            let reach = crate::mobs::BoxReach::of(std::slice::from_ref(&m));
            // A small box near the lid's far end, 1.4 out from the shell's
            // centre, where only the open lid reaches.
            let s = face_step(opposite(face)).map(f64::from);
            let tip = Vec3::new(0.5 + s[0] * 1.4, 4.5 + s[1] * 1.4, 0.5 + s[2] * 1.4);
            let area = Aabb::new(
                Vec3::new(tip.x - 0.05, tip.y - 0.05, tip.z - 0.05),
                Vec3::new(tip.x + 0.05, tip.y + 0.05, tip.z + 0.05),
            );
            assert!(
                m.bounds().intersects(area),
                "face {face}: the lid reaches {tip:?}"
            );
            assert!(
                reach.may_meet(&m, area),
                "face {face}: the reach misses the lid"
            );
        }
    }

    /// `Shulker.hurtServer` returns false for an `AbstractArrow` while
    /// `isClosed` (raw peek 0). A thrown trident is one. An open shell takes
    /// the same arrow.
    #[test]
    fn a_closed_shell_refuses_an_arrow() {
        let mut fixture = crate::health::TestLevel::new(0);
        let attack = crate::health::Attack {
            projectile: Some(2),
            projectile_is_arrow: true,
            ..Default::default()
        };
        let mut level = fixture.level().attacked_by(&attack);
        for kind in [
            super::super::DamageKind::Arrow,
            super::super::DamageKind::Trident,
        ] {
            let source = Damage::of(kind);
            let mut closed = shulker();
            closed.extra.counter = 0;
            let health = closed.health;
            assert!(
                !closed.damage_projectile(&mut level, 2.0, source, None, [0.0, 1.0], false),
                "a closed shell rejects {kind:?}"
            );
            assert_eq!(closed.health, health);
            let mut open = shulker();
            open.extra.counter = 30;
            assert!(open.damage_projectile(&mut level, 2.0, source, None, [0.0, 1.0], false));
            assert!(open.health < health);
        }
    }

    #[test]
    fn a_move_packet_starts_the_teleport_slide() {
        // Shulker.createInterpolationHandler is NO_OP, so the packet's end
        // position is setPos. The slide is armed there, from the block before
        // the packet, and client_tick only counts it down.
        let mut m = shulker();
        m.age = 10;
        m.position = Vec3::new(0.5, 0.0, 0.5);
        m.previous = m.position;
        client_set_pos(&mut m, 3.2, 1.0, 0.4);
        assert_eq!(m.position, Vec3::new(3.5, 1.0, 0.5));
        assert_eq!(m.previous, m.position);
        assert_eq!(m.extra.scratch[0], 6);
        assert_eq!(render_offset(&m, 0.0), glam::DVec3::new(-3.0, -1.0, 0.0));
        client_tick(&mut m);
        assert_eq!(m.extra.scratch[0], 5);
        // A tick with no new packet does not look at previous and re-arm.
        m.previous = Vec3::new(80.0, 0.0, 0.0);
        client_tick(&mut m);
        assert_eq!(m.extra.scratch[0], 4);
    }

    #[test]
    fn a_riding_shulker_closes_its_lid_but_does_not_slide() {
        // Shulker.setPos on a passenger: the exact position, the peek set to
        // 0 on a block change, and no clientSideTeleportInterpolation.
        let mut m = shulker();
        m.age = 10;
        m.extra.passenger = true;
        m.extra.counter = 30;
        m.position = Vec3::new(0.5, 0.0, 0.5);
        client_set_pos(&mut m, 2.25, 0.4, 0.5);
        assert_eq!(m.position, Vec3::new(2.25, 0.4, 0.5));
        assert_eq!(m.extra.counter, 0);
        assert_eq!(m.extra.scratch[0], 0);
        assert_eq!(render_offset(&m, 0.0), glam::DVec3::ZERO);
    }

    /// `ShulkerDefenseAttackGoal`: only a shulker on a team takes a monster as its target, never
    /// one on its own team (`TargetingConditions.test`: `isAlliedTo`), and only within 4 blocks
    /// along its attach axis (`getTargetSearchArea`).
    #[test]
    #[ignore = "daily"]
    fn a_shulker_on_a_team_targets_monsters_off_its_team() {
        let mut board = crate::scoreboard::Scoreboard::default();
        board.add_team("guards");
        board.add_team("raiders");
        let picks = |zombie_at: Vec3, own: Option<&str>, zombies: Option<&str>| {
            let mut zombie = Mob::new(2, kind(), zombie_at, 0.0);
            let k = Arc::make_mut(&mut zombie.kind);
            k.species = Species::Zombie;
            k.category = "monster".into();
            let seen = [zombie.seen(None, &crate::items::Items::empty())];
            let mut found = None;
            assert!(crate::mobs::world::with_test_world(&seen, |world, _| {
                let mut w = world.clone();
                let team = |name: Option<&str>| {
                    name.and_then(|n| board.teams.iter().find(|t| t.name == n))
                };
                w.teams = Arc::new(crate::mobs::Teams {
                    player: None,
                    mobs: [(1, team(own)), (2, team(zombies))]
                        .into_iter()
                        .filter_map(|(id, t)| Some((id, t?)))
                        .collect(),
                });
                let mut m = shulker();
                m.position = Vec3::new(0.5, 64.0, 0.5);
                m.attrs.follow_range = 16.0;
                let mut goal = defense_goal();
                let mut events = Vec::new();
                let mut test_level = crate::health::TestLevel::new(0);
                let mut cx = Cx {
                    w: &w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                // The goal looks one tick in five (`reducedTickDelay(10)`).
                if (0..200).any(|_| goal.can_use(&mut m, &mut cx)) {
                    goal.start(&mut m, &mut cx);
                    found = m.ai.target;
                }
            }));
            found
        };
        let beside = Vec3::new(6.5, 64.0, 0.5);
        assert_eq!(picks(beside, Some("guards"), None), Some(Who::Mob(2)));
        assert_eq!(
            picks(beside, Some("guards"), Some("raiders")),
            Some(Who::Mob(2))
        );
        assert_eq!(picks(beside, None, None), None, "no team, no defense");
        assert_eq!(
            picks(beside, Some("guards"), Some("guards")),
            None,
            "an ally"
        );
        // Attached to a north face (`variant3` 2): 4 deep along z, 16 along x and y.
        assert_eq!(picks(Vec3::new(0.5, 64.0, 7.5), Some("guards"), None), None);
        assert_eq!(
            picks(Vec3::new(0.5, 64.0, 4.5), Some("guards"), None),
            Some(Who::Mob(2))
        );
    }

    #[test]
    #[ignore = "daily"]
    fn loaded_rotation_survives_a_shulker_tick() {
        assert!(crate::mobs::world::with_test_world(&[], |world, _| {
            let mut m = shulker();
            m.yaw = 73.0;
            m.head_pitch = -24.0;
            register(&mut m);
            tick(&mut m, world, &mut Vec::new());
            assert_eq!([m.yaw, m.head_pitch], [73.0, -24.0]);
        }));
    }

    #[test]
    fn the_body_stays_square_while_the_head_turns() {
        // Shulker.recreateFromPacket sets the body rotation to 0 and
        // Shulker.ShulkerBodyRotationControl.clientTick is empty, so the
        // shulker's body never turns: it stays square to the block it is
        // fixed to and only its head turns (#1661).
        let mut m = shulker();
        m.yaw = 90.0;
        m.head_yaw = 90.0;
        // It moved, so a body that follows the mob would turn with it.
        m.previous = Vec3::new(1.0, 0.0, 0.0);
        m.body_rotation_tick();
        assert_eq!(
            m.body_yaw, 0.0,
            "the shulker's body stays square to the block"
        );
        assert_eq!(m.previous_body_yaw, 0.0);
        // A mob that moves turns its body to where it goes.
        let mut other = Mob::new(2, kind(), Vec3::ZERO, 0.0);
        other.yaw = 90.0;
        other.previous = Vec3::new(1.0, 0.0, 0.0);
        other.body_rotation_tick();
        assert_eq!(other.body_yaw, 90.0);
    }

    #[test]
    fn the_head_turns_to_its_target() {
        // ShulkerLookControl.clampHeadRotationToBody does nothing, so the
        // head is not clamped to the square body: it turns to the target.
        let mut m = shulker();
        m.ai.look.kind = LookKind::Shulker;
        for _ in 0..20 {
            // A goal keeps the look up to date every tick.
            m.ai.look.set_look_at([5.0, 0.0, 0.0], 10.0, 10.0);
            m.look_control_tick();
        }
        assert!(
            m.head_yaw.abs() > 45.0,
            "the head turns to the target, not back to the square body"
        );
        assert_eq!(m.body_yaw, 0.0);
    }

    #[test]
    fn an_open_shell_on_the_floor_stands_taller() {
        // Shulker.getDefaultDimensions: a shell on Direction.DOWN (attach
        // face 0) with currentPeekAmount p is `scale(1, 1 + p)` of its
        // 1 x 1 x 0.5 box — the width is untouched, the height and the eyes
        // grow. A client eases the peek 0.05 a tick towards the synced raw
        // peek, 100 while ShulkerAttackGoal holds the lid open.
        let mut m = shulker();
        m.extra.variant3 = DOWN;
        m.extra.counter = 100;
        for _ in 0..10 {
            client_tick(&mut m);
        }
        assert!((m.anim.v[PEEK] - 0.5).abs() < 1e-6, "{}", m.anim.v[PEEK]);
        let (w, h, e) = m.dims();
        assert!(
            (w - 1.0).abs() < 1e-9 && (h - 1.5).abs() < 1e-5 && (e - 0.75).abs() < 1e-5,
            "a half open shell is 1 x 1.5 with its eyes at 0.75: {w} x {h} x {e}"
        );
        // The culling (and the eye height) use `height`; the collision box
        // is `bounds_at` (`Shulker.makeBoundingBox`), not built from it.
        assert!((f64::from(m.height()) - 1.5).abs() < 1e-5, "{}", m.height());
    }

    #[test]
    fn only_a_shell_on_the_floor_grows() {
        // Every other attach face keeps the plain 1 x 1 x 0.5 box, however
        // far the lid opens.
        for face in [1u8, 2, 3, 4, 5] {
            let mut m = shulker();
            m.extra.variant3 = face;
            m.extra.counter = 100;
            for _ in 0..20 {
                client_tick(&mut m);
            }
            assert_eq!(m.anim.v[PEEK], 1.0);
            let (w, h, e) = m.dims();
            assert!(
                (w - 1.0).abs() < 1e-9 && (h - 1.0).abs() < 1e-9 && (e - 0.5).abs() < 1e-9,
                "a shell on face {face} stays 1 x 1: {w} x {h} x {e}"
            );
        }
        // A closed one on the floor does not grow either.
        let mut m = shulker();
        m.extra.variant3 = DOWN;
        let (_, h, _) = m.dims();
        assert!((h - 1.0).abs() < 1e-9, "{h}");
    }
}

#[cfg(test)]
mod saved_bytes_tests {
    use super::*;

    /// `Shulker.readAdditionalSaveData`: `AttachFace` is
    /// `Direction.LEGACY_ID_CODEC` (`from3DDataValue` wraps the id through
    /// `abs(id % 6)`), while `Peek` and `Color` are raw `getByteOr` bytes. The
    /// load clamped all three to their setters' ranges instead.
    #[test]
    fn a_shulker_reads_its_face_and_lid_bytes_like_vanilla() {
        use crate::entity_nbt::mob_from_nbt;
        use horizon_core::nbt::Tag;
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = std::sync::Arc::make_mut(&mut kind);
        k.id = "minecraft:shulker".into();
        k.species = Species::Shulker;
        let types = [("minecraft:shulker".into(), kind)].into();
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:shulker".into())),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(0.0f64.to_bits()),
                    Tag::Double(64.0f64.to_bits()),
                    Tag::Double(0.0f64.to_bits()),
                ]),
            ),
            ("AttachFace", Tag::Byte(7)),
            ("Peek", Tag::Byte(-1)),
            ("Color", Tag::Byte(-1)),
        ]);
        let m = mob_from_nbt(&tag, &types, 1, None).unwrap();
        assert_eq!(m.extra.variant3, 1, "abs(7 % 6) is up");
        assert_eq!(m.extra.counter, -1, "the peek byte is kept");
        assert_eq!(m.extra.color, 255, "the color byte is kept");
        assert_eq!(
            texture(&m),
            "entity/shulker/shulker_white",
            "DyeColor.byId(-1)"
        );
    }
}
