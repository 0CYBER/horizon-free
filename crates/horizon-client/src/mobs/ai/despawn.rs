//! Mob despawn distance checks and persistence rules (`Mob.checkDespawn`).
use crate::mobs::{Mob, MobWorld, Species};
use horizon_core::{geometry::Vec3, random::RandomSource};

/// `Entity.checkDespawn` alone, for a mob outside the entity-ticking
/// chunks. Returns false when the mob is gone. `nearest_player` and `peaceful`
/// are the mob's own, so the caller builds it no view; `w` gives only the
/// chunk loaders.
pub fn despawn_check(
    m: &mut Mob,
    w: &MobWorld,
    nearest_player: Option<Vec3>,
    peaceful: bool,
) -> bool {
    if m.removed {
        return false;
    }
    if !check_despawn(m, w, nearest_player, peaceful) {
        m.removed = true;
        return false;
    }
    true
}
/// `Mob.requiresCustomPersistence` and its overrides: a passenger or a leashed
/// mob, a raider in a raid, an enderman carrying a block, a tame nautilus, a
/// sulfur cube holding a block or let out of a bucket, a fish or axolotl let
/// out of a bucket and every tadpole (`AbstractFish`/`Axolotl`: `fromBucket()`).
/// The spawn caps do not count these mobs either (`NaturalSpawner.createState`).
pub fn requires_custom_persistence(m: &Mob) -> bool {
    crate::mobs::riders::keeps_alive(m)
        || crate::mobs::aquatic::from_bucket(m)
        || m.extra.leash.is_some()
        || crate::mobs::raider::state(m).is_some_and(|s| s.raid_id.is_some())
        || m.species() == Species::Enderman && m.extra.carried.is_some()
        || crate::mobs::nautilus::is_nautilus(m.species()) && m.extra.tame
        || m.species() == Species::SulfurCube
            && (crate::mobs::sulfur_cube::has_body(m) || m.extra.scratch[3] != 0)
}
/// Mob.checkDespawn, before the tick. Returns false when the mob is discarded.
pub(super) fn check_despawn(
    m: &mut Mob,
    w: &MobWorld,
    nearest_player: Option<Vec3>,
    peaceful: bool,
) -> bool {
    let mut distance = nearest_player.map(|p| m.distance_sqr(p));
    if let Some(fake) = w.fake_despawn_distance_sqr {
        distance = Some(distance.map_or(fake, |d| d.min(fake)));
    }
    // A loader block counts as a player for how far a monster is: for the idle roll as for the
    // hard distance. AI still sees only real players.
    if m.kind.category == "monster"
        && let Some(loader) = w.loader_distance_sqr(m.position)
    {
        distance = Some(distance.map_or(loader, |d| d.min(loader)));
    }
    check_despawn_distance(m, peaceful, distance)
}
#[cfg(test)]
pub(in crate::mobs) fn check_despawn_at(
    m: &mut Mob,
    peaceful: bool,
    nearest_player: Option<Vec3>,
) -> bool {
    check_despawn_distance(m, peaceful, nearest_player.map(|p| m.distance_sqr(p)))
}

fn check_despawn_distance(m: &mut Mob, peaceful: bool, distance: Option<f64>) -> bool {
    // A mannequin is a LivingEntity, which never despawns.
    if m.species() == Species::Mannequin {
        return true;
    }
    // `MobDespawnEvent` runs first; non-`Default` skips vanilla checks and `nextInt(800)`.
    match std::mem::take(&mut m.despawn) {
        mod_api::Despawn::Allow => return false,
        mod_api::Despawn::Deny => return true,
        _ => {}
    }
    // Mob.checkDespawn discards disallowed types even when persistent or NoAI.
    if peaceful && !m.kind.allowed_in_peaceful() {
        return false;
    }
    let Some(d) = distance else {
        return true;
    };
    let persistent = m.persistent || requires_custom_persistence(m);
    // removeWhenFarAway: animals, villagers, golems, patrols and raiders,
    // zombie villagers being cured and ridden mobs stay, bar the two felines.
    let feline_goes = feline_removed_when_far(m.species(), m.extra.tame || m.extra.trusting, m.age);
    let removable = !(never_removed_when_far(m.species())
        || crate::mobs::aquatic::named_keeps_it(m)
        || m.kind.category == "creature" && m.kind.flags.animal && !m.extra.jockey && !feline_goes
        || crate::mobs::raider::keeps_alive(m, d)
        || crate::mobs::zombie_villager::keeps_alive(m)
        || crate::mobs::riders::keeps_alive(m));
    // MobCategory.getDespawnDistance / getNoDespawnDistance (with optional server.toml [entities] overrides)
    let water_ambient = m.kind.category == "water_ambient";
    let despawn = f64::from(crate::mobs::spawn_tuning::despawn_hard_distance(
        water_ambient,
    ));
    if !persistent && d > despawn * despawn && removable {
        return false;
    }
    let soft = f64::from(crate::mobs::spawn_tuning::despawn_soft_distance(
        water_ambient,
    ));
    let soft_sqr = soft * soft;
    if !persistent
        && m.ai.no_action_time > 600
        && m.random.next_int_bound(800).unwrap_or(1) == 0
        && d > soft_sqr
        && removable
    {
        return false;
    }
    if d < soft_sqr {
        m.ai.no_action_time = 0;
    }
    true
}
/// `Cat.removeWhenFarAway` and `Ocelot.removeWhenFarAway`: an untamed cat or an
/// untrusting ocelot is removed once it is older than 2400 ticks. That is
/// `Entity.tickCount`, not `AgeableMob.age`, which only counts a baby up to
/// adulthood. `Animal.removeWhenFarAway` keeps every other animal.
pub(super) fn feline_removed_when_far(s: Species, tamed: bool, ticks: u32) -> bool {
    matches!(s, Species::Cat | Species::Ocelot) && !tamed && ticks > 2400
}
/// The types whose `removeWhenFarAway` is always false (`Villager`,
/// `WanderingTrader`, `AbstractGolem`: iron, snow and copper golems and
/// shulkers; `Allay`, `Warden`), and the wither, whose `checkDespawn` never
/// removes it for distance.
pub(super) fn never_removed_when_far(s: Species) -> bool {
    matches!(
        s,
        Species::Villager
            | Species::WanderingTrader
            | Species::IronGolem
            | Species::SnowGolem
            | Species::CopperGolem
            | Species::Shulker
            | Species::Allay
            | Species::Warden
            | Species::Wither
    )
}
