//! Block collision-change notifications and cross-mob brain event application.
use super::{
    Aim, Mob, MobEvent, MobWorld, Who, animal_brain, aquatic, mob_slot, piglin, riders,
    villager_brain,
};
use crate::health::DamageLevel;
use horizon_core::geometry::ShapeOp;

/// `ServerLevel.sendBlockUpdated`: for each write that changed a block's collision
/// shape, a mob whose path runs near it re-paths (`PathNavigation.shouldRecomputePath`).
/// The writes whose shape changed are found once per tick ([`collision_changes`]).
/// Apply them before goals run: a goal can stop the new path on this tick.
pub fn blocks_changed(m: &mut Mob, w: &MobWorld, changed: &[([i32; 3], i64)]) {
    if m.ai.nav.is_done() {
        return;
    }
    for &(at, time) in changed {
        if m.should_recompute_path(at) {
            m.recompute_path_at(w, time);
        }
    }
}
/// The writes of `writes` that changed the block's collision shape, in order:
/// `sendBlockUpdated` compares the two shapes once per write, not per mob, with
/// `Shapes.joinIsNotEmpty(old, new, BooleanOp.NOT_SAME)` — the shapes' symmetric
/// difference, so a shape change whose bounds stay the same (a stair turning
/// round) still asks for a recompute. A shape that cannot be resolved (or a
/// join that overflows) falls back to the bounds compare.
pub fn collision_changes(
    w: &MobWorld,
    writes: &[((i32, i32, i32), u32, u32, i64)],
) -> Vec<([i32; 3], i64)> {
    writes
        .iter()
        .filter_map(|&((x, y, z), old, new, time)| {
            let at = [x, y, z];
            let old_state = horizon_world::registry::BlockStateId(old);
            let new_state = horizon_world::registry::BlockStateId(new);
            let changed = match (
                w.collision_shape_of(old_state, at),
                w.collision_shape_of(new_state, at),
            ) {
                (Some(old_shape), Some(new_shape)) => old_shape
                    .join_is_not_empty(&new_shape, ShapeOp::XOR)
                    .unwrap_or_else(|_| old_shape.bounds() != new_shape.bounds()),
                _ => w.collision_bounds_of(old_state, at) != w.collision_bounds_of(new_state, at),
            };
            changed.then_some((at, time))
        })
        .collect()
}

/// Applies the brain memories a mob's tick set on other mobs (from event
/// index `from` on), at once: vanilla sets them on the other entity during
/// the tick, before the mobs after it tick.
pub fn apply_brain_events(
    mobs: &mut crate::join_seq::JoinList<Mob>,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    from: usize,
) {
    apply_brain_events_slots(mobs, level, events, from);
}
pub fn apply_brain_events_slots<L: mob_slot::MobSlots + ?Sized>(
    mobs: &mut L,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    from: usize,
) {
    let mut i = from;
    while i < events.len() {
        match events[i] {
            MobEvent::BreedTarget { mob, partner } => {
                if let Some(m) = mobs.mob_by_id_mut(mob) {
                    animal_brain::set_breed_partner(m, partner);
                }
                events.remove(i);
            }
            MobEvent::LockGaze { mob, partner } => {
                if let Some(m) = mobs.mob_by_id_mut(mob) {
                    animal_brain::lock_gaze(m, partner);
                    villager_brain::lock_gaze_half(m, Who::Mob(partner));
                }
                events.remove(i);
            }
            MobEvent::Retreat { mob, from, at } => {
                if let Some(m) = mobs.mob_by_id_mut(mob) {
                    piglin::receive_retreat(m, from, at);
                }
                events.remove(i);
            }
            MobEvent::StartRiding { rider, vehicle } => {
                i = riders::start_riding_event_slots(mobs, events, i, rider, vehicle);
            }
            MobEvent::StartFollowing { fish, leader } => {
                aquatic::start_following_slots(mobs, fish, leader);
                events.remove(i);
            }
            MobEvent::SchoolSize { leader, by } => {
                if let Some(m) = mobs.mob_by_id_mut(leader) {
                    m.extra.followers += by;
                }
                events.remove(i);
            }
            // Animal.finalizeSpawnChildFromBreeding: the partner rests and
            // forgets it at once (the game still makes the baby).
            MobEvent::Breed {
                parent, partner, ..
            } => {
                if let Some(m) = mobs.mob_by_id_mut(partner) {
                    m.extra.age = 6000;
                    m.extra.in_love = 0;
                    animal_brain::forget_breed_target(m, parent);
                }
                i += 1;
            }
            // Pufferfish.touch: the poison and playSound sit inside the
            // hurtServer branch, so only a hit that landed poisons and stings.
            // In vanilla, this runs in Pufferfish.aiStep during the fish's tick,
            // so mobs ticking later in the same level tick tick their effects.
            MobEvent::PufferfishSting {
                mob,
                target,
                amount,
                mut source,
                poison_ticks,
            } => {
                let mut sound = None;
                let mut raised = Vec::new();
                let fish = mobs.iter_mobs().find(|m| m.id == mob);
                if source.attacker_species.is_none() {
                    source.attacker_species = fish.map(Mob::species);
                }
                let held = if crate::native_client_hooks::has_mods() {
                    fish.and_then(|m| m.extra.main_hand_stack()).cloned()
                } else {
                    None
                };
                let attack = crate::health::Attack {
                    attacker: mob as i32,
                    // Pufferfish.touch uses DamageSources.sting: the fish, no projectile.
                    projectile: None,
                    direct: None,
                    held: [held, None],
                    player_uuid: None,
                    ..Default::default()
                };
                let (aim, fish_pos, fish_silent) = fish
                    .map(|m| {
                        (
                            Aim {
                                eye: [m.position.x, m.eye_y(), m.position.z],
                                look: m.look_angle(),
                                feet: [m.position.x, m.position.y, m.position.z],
                            },
                            [m.position.x, m.position.y, m.position.z],
                            m.silent,
                        )
                    })
                    .map(|(aim, pos, silent)| (Some(aim), Some(pos), silent))
                    .unwrap_or((None, None, true));
                let mut hit_level = level.reborrow().attacked_by(&attack);
                if let Some(t) = mobs.mob_by_id_mut(target)
                    && t.damage_aimed(&mut hit_level, amount, source, aim)
                {
                    t.add_effect("minecraft:poison", poison_ticks, 0);
                    raised = std::mem::take(&mut t.outbox);
                    if !fish_silent && let Some(at) = fish_pos {
                        sound = Some(MobEvent::Sound("entity.puffer_fish.sting", at, 1.0, 1.0));
                    }
                }
                events.remove(i);
                if let Some(s) = sound {
                    events.insert(i, s);
                    i += 1;
                }
                for e in raised {
                    events.insert(i, e);
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
}
