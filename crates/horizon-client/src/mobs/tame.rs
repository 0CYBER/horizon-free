//! Tamable animals (`TamableAnimal`): wolves with their variants, taming,
//! sitting, following and defending the owner, begging, anger and shaking
//! off water (`Wolf`, `WolfModel`).
use super::{
    HurtWho, Mob, MobEvent, MobWorld, PlayerView, Species, Who,
    anim::{Poses, State},
    goals::{
        Breed, Cx, Float, Goal, HurtByTarget, JUMP, LOOK, LeapAtTarget, LookAtPlayer, MOVE,
        MeleeAttack, NearestTarget, Panic, Prey, RandomLookAround, Stroll, TARGET, goal_clone,
        reduced,
    },
};
use horizon_core::geometry::trig::Mth;
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::RandomSource,
};
use std::f32::consts::PI;

/// Wolf variants: registry name and texture file (`WolfVariants`).
pub const WOLF_VARIANTS: [(&str, &str); 9] = [
    ("pale", "wolf"),
    ("spotted", "wolf_spotted"),
    ("snowy", "wolf_snowy"),
    ("black", "wolf_black"),
    ("ashen", "wolf_ashen"),
    ("rusty", "wolf_rusty"),
    ("woods", "wolf_woods"),
    ("chestnut", "wolf_chestnut"),
    ("striped", "wolf_striped"),
];
/// The wolf variant a biome spawns (its high-priority `BiomeCheck`).
pub fn wolf_variant_for(biome: &str, has_tag: &dyn Fn(&str) -> bool) -> u8 {
    if has_tag("minecraft:is_savanna") {
        1
    } else if biome == "minecraft:grove" {
        2
    } else if biome == "minecraft:old_growth_pine_taiga" {
        3
    } else if biome == "minecraft:snowy_taiga" {
        4
    } else if has_tag("minecraft:is_jungle") {
        5
    } else if biome == "minecraft:forest" {
        6
    } else if biome == "minecraft:old_growth_spruce_taiga" {
        7
    } else if has_tag("minecraft:is_badlands") {
        8
    } else {
        0
    }
}
/// The default collar: red.
pub const RED: u8 = 14;

// AnimState slots: begging interest and the shake animation.
pub const INTEREST: usize = 0;
pub const SHAKE: usize = 1;

pub fn register(m: &mut Mob) {
    m.extra.color = RED;
    let food = m.kind.food.clone();
    let g = &mut m.ai.goals;
    g.add(1, Float);
    // `TamableAnimalPanicGoal(this, 1.5, PANIC_ENVIRONMENTAL_CAUSES)`.
    let mut panic = Panic::new(1.5);
    panic.environmental = true;
    g.add(1, TamePanic(panic));
    g.add(2, SitWhenOrdered);
    g.add(3, AvoidLlamas::new());
    g.add(4, LeapAtTarget::new(0.4));
    g.add(5, MeleeAttack::new(1.0, true));
    g.add(6, FollowOwner::new(1.0, 10.0, 2.0));
    g.add(7, Breed::new(1.0));
    g.add(8, Stroll::avoiding_water(1.0));
    g.add(
        9,
        Beg {
            food,
            ticks: 0,
            player: None,
        },
    );
    g.add(10, LookAtPlayer::new(8.0));
    g.add(10, RandomLookAround::default());
    m.ai.targets.add(1, OwnerHurtBy::default());
    m.ai.targets.add(2, OwnerHurt::default());
    m.ai.targets.add(3, HurtByTarget::new().alert());
    m.ai.targets
        .add(4, NearestTarget::player(true).when(angry_at_player));
    m.ai.targets.add(
        5,
        NonTameTarget::new(NearestTarget::new(Prey::Filter(wolf_prey), false)),
    );
    m.ai.targets.add(
        6,
        NonTameTarget::new(NearestTarget::new(Prey::Filter(baby_turtle_on_land), false)),
    );
    m.ai.targets.add(
        7,
        NearestTarget::species(
            &[
                Species::Skeleton,
                Species::Stray,
                Species::Bogged,
                Species::Parched,
                Species::WitherSkeleton,
            ],
            false,
        ),
    );
}
/// `Parrot.registerGoals`: a tamed parrot sits when told to and follows its
/// owner from five blocks away; it wanders to trees (`ParrotWanderGoal`) and
/// lands on its owner's shoulder.
pub fn register_parrot(m: &mut Mob) {
    let g = &mut m.ai.goals;
    g.add(0, TamePanic(Panic::new(1.25)));
    g.add(0, Float);
    g.add(1, LookAtPlayer::new(8.0));
    g.add(2, SitWhenOrdered);
    g.add(2, FollowOwner::new(1.0, 5.0, 1.0));
    g.add(2, Stroll::parrot(1.0));
    g.add(3, LandOnOwnersShoulder);
    g.add(3, super::goals::FollowMob::new(1.0, 3.0, 7.0));
}

/// Whether the mob is angry at the player (`neutral_anger::angry_at_player`)
/// under the world's `universal_anger` rule. Creative and spectator players are
/// dropped first (`isValidPlayerTarget`), by the goal's `can_target_player`.
pub(super) fn angry_at_player(m: &Mob, w: &MobWorld) -> bool {
    super::neutral_anger::angry_at_player(m, w.universal_anger)
}
/// `Wolf.isAngry`.
pub fn angry(m: &Mob) -> bool {
    m.extra.anger > 0
}
/// `TamableAnimal.applyTamingSideEffects` for wolves: 40 health when tame.
pub fn set_tame(m: &mut Mob, tame: bool) {
    use super::finalize::{Attr, set_base};
    m.extra.tame = tame;
    if tame {
        m.health = 40.0;
    }
    // `setBaseValue`: it makes the attribute's instance, which the save then
    // writes, and replaces a base kept from the load or `/attribute`.
    if m.species() == Species::Wolf {
        set_base(m, Attr::MaxHealth, if tame { 40.0 } else { 8.0 });
    } else {
        m.attrs.max_health = if tame { 40.0 } else { 8.0 };
    }
}
/// `TamableAnimal.getOwner`: the player the saved owner UUID names, among
/// every player this tick sees — a nearer bystander does not hide the
/// owner. Without a tick selection (the ordinary one-player view) it is
/// the selected player when the saved UUID names them.
fn owner_view<'a>(m: &Mob, w: &'a MobWorld) -> Option<&'a PlayerView> {
    if !m.extra.tame {
        return None;
    }
    let owner = m.extra.owner?;
    if let Some(selection) = w.player_selection
        && let Some(p) = selection
            .players()
            .iter()
            .find(|p| owned_by(Some(owner), p.view.uuid))
    {
        return Some(&p.view);
    }
    w.selected_player()
        .filter(|p| owned_by(Some(owner), p.uuid))
}
/// The owner's position, eye height and spectator flag when tame.
fn owner(m: &Mob, w: &MobWorld) -> Option<(Vec3, f64, bool)> {
    let p = owner_view(m, w).filter(|p| !p.hidden)?;
    Some((p.position, p.eye[1], p.spectator))
}
/// Whether the player the mob sees is the one saved as its owner (with
/// guests on, that player is whoever stands nearest).
fn is_owner(m: &Mob, w: &MobWorld) -> bool {
    w.selected_player()
        .is_some_and(|p| owned_by(m.extra.owner, p.uuid))
}
/// Whether `uuid` is the saved owner. A host with no UUID yet owns what it
/// tamed under the placeholder `[0, 0, 0, 1]`.
pub fn owned_by(owner: Option<[i32; 4]>, uuid: [i32; 4]) -> bool {
    owner.is_some_and(|o| o == uuid || (o == [0, 0, 0, 1] && uuid == [0; 4]))
}
/// `TamableAnimal.unableToMoveToOwner`: ordered to sit, riding something
/// (`isPassenger`), on a lead or holding one's data until it is found after
/// loading (`mayBeLeashed`), or an owner who is a spectator.
fn unable_to_move_to_owner(m: &Mob, w: &MobWorld) -> bool {
    movement_blocked(m) || owner_view(m, w).is_some_and(|p| p.spectator)
}
fn movement_blocked(m: &Mob) -> bool {
    m.extra.sitting
        || m.extra.passenger
        || m.extra.leash.is_some()
        || m.extra.leash_pending.is_some()
}
/// `TamableAnimal.tryToTeleportToOwner`: ten tries around the owner.
fn teleport_to_owner(m: &mut Mob, w: &MobWorld) {
    let Some((at, _, _)) = owner(m, w) else {
        return;
    };
    let pet = PetTeleport::new(m);
    if let Some(to) = pet.landing(w, at, teleport_offsets(m)) {
        super::living::teleports::snap_to_with(m, to, w.section_writer.clone());
        m.nav_stop();
    }
}

/// Pets with a FollowOwnerGoal that can follow a player outside their local view.
pub fn mobile_pet_owner(m: &Mob) -> Option<[i32; 4]> {
    if !m.extra.tame
        || m.removed
        || !m.alive()
        || m.no_ai
        || movement_blocked(m)
        || m.extra.mount.is_some()
        || !matches!(m.species(), Species::Wolf | Species::Cat | Species::Parrot)
    {
        return None;
    }
    m.extra.owner
}

/// Draw lazily for a local owner. Across regions the pet sends the ten attempts
/// together so only the owner's thread needs to read the destination blocks.
pub fn teleport_offsets(m: &mut Mob) -> impl Iterator<Item = [i32; 3]> + '_ {
    (0..10).filter_map(move |_| {
        let xd = m.random.next_int_bound(7).unwrap_or(0) - 3;
        let zd = m.random.next_int_bound(7).unwrap_or(0) - 3;
        if xd.abs() < 2 && zd.abs() < 2 {
            return None;
        }
        let yd = m.random.next_int_bound(3).unwrap_or(0) - 1;
        Some([xd, yd, zd])
    })
}

/// The part of a pet needed to check a landing in the owner's world.
pub struct PetTeleport {
    half: f64,
    height: f64,
    flies: bool,
}

impl PetTeleport {
    pub fn new(m: &Mob) -> Self {
        Self {
            half: f64::from(m.width()) / 2.0,
            height: f64::from(m.height()),
            flies: m.species() == Species::Parrot,
        }
    }

    pub fn landing(
        &self,
        w: &MobWorld,
        at: Vec3,
        offsets: impl IntoIterator<Item = [i32; 3]>,
    ) -> Option<Vec3> {
        let base = [
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        ];
        offsets.into_iter().find_map(|[xd, yd, zd]| {
            let p = [base[0] + xd, base[1] + yd, base[2] + zd];
            self.can_teleport_to(w, p).then(|| {
                Vec3::new(
                    f64::from(p[0]) + 0.5,
                    f64::from(p[1]),
                    f64::from(p[2]) + 0.5,
                )
            })
        })
    }

    /// `TamableAnimal.canTeleportTo`: walkable, not on leaves unless flying, no collision.
    fn can_teleport_to(&self, w: &MobWorld, p: [i32; 3]) -> bool {
        let below = w.facts.get(w.world.block(p[0], p[1] - 1, p[2]));
        if !below.full_collision || (!self.flies && below.has_class("LeavesBlock")) {
            return false;
        }
        let here = w.facts.get(w.world.block(p[0], p[1], p[2]));
        if here.fluid != crate::blocks::Fluid::None {
            return false;
        }
        let half = self.half;
        let (x, y, z) = (
            f64::from(p[0]) + 0.5,
            f64::from(p[1]),
            f64::from(p[2]) + 0.5,
        );
        w.no_collision(Aabb::new(
            Vec3::new(x - half, y, z - half),
            Vec3::new(x + half, y + self.height, z + half),
        ))
    }
}
fn owner_distance_sqr(m: &Mob, w: &MobWorld) -> Option<f64> {
    owner(m, w).map(|(at, _, _)| m.distance_sqr(at))
}
/// `getOwner() == null || owner.level() != level()`: no saved owner, or one
/// who is offline, in another level or dead (`tickDeath` removes the body).
/// An owner the tick has no view of can still be here, loading in or held by
/// another region.
fn owner_away(m: &Mob, w: &MobWorld) -> bool {
    match owner_view(m, w) {
        Some(p) => !p.alive,
        None => !m.extra.owner.is_some_and(|owner| {
            w.who_lookup
                .is_some_and(|lookup| lookup.player_in_level(owner))
        }),
    }
}

include!("tame/goals.rs");
include!("tame/wolf.rs");
include!("tame/feline.rs");

#[cfg(test)]
#[path = "tame/leaves_tests.rs"]
mod leaves_tests;

#[cfg(test)]
#[path = "tame/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tame/universal_anger_tests.rs"]
mod universal_anger_tests;

#[cfg(test)]
#[path = "tame/cat_tempt_tests.rs"]
mod cat_tempt_tests;

#[cfg(test)]
#[path = "tame/tamable_panic_tests.rs"]
mod tamable_panic_tests;

#[cfg(test)]
#[path = "tame/non_tame_tests.rs"]
mod non_tame_tests;

#[cfg(test)]
#[path = "pet_owner_away_tests.rs"]
mod pet_owner_away_tests;

#[cfg(test)]
#[path = "pet_pose_tests.rs"]
mod pet_pose_tests;

#[cfg(test)]
#[path = "tame/goal_timing_tests.rs"]
mod goal_timing_tests;

#[cfg(test)]
#[path = "tame/texture_table_tests.rs"]
mod texture_table_tests;

#[cfg(test)]
#[path = "wolf_skeleton_target_tests.rs"]
mod wolf_skeleton_target_tests;

#[cfg(test)]
#[path = "wolf_whine_tests.rs"]
mod wolf_whine_tests;

#[cfg(test)]
#[path = "tame/owner_hurt_player_tests.rs"]
mod owner_hurt_player_tests;

#[cfg(test)]
#[path = "tame/silent_sound_tests.rs"]
mod silent_sound_tests;
