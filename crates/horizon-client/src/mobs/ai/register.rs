//! Species family classification, goal registration, brain target helpers, and move-control hooks.
use crate::mobs::{Mob, MobEvent, MobWorld, Species, Who, aquatic, farm, hostile, undead};

/// The module implementing a species' behaviour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Farm,
    Undead,
    Hostile,
    Aquatic,
    Generic,
    /// No goals at all (Giant).
    Inert,
    Witch,
    Enderman,
    Tame,
    /// Blazes and ghasts.
    Nether,
    Golem,
    Illager,
    /// Piglins, brutes, hoglins and zoglins.
    Piglin,
    Equine,
    Phantom,
    /// Slimes and magma cubes.
    Cube,
    Guardian,
    Shulker,
    Vex,
    Ravager,
    Wither,
    Allay,
    Villager,
    Trader,
    Breeze,
    Sniffer,
    HappyGhast,
    Warden,
    Creaking,
    /// Nautili and zombie nautili.
    Nautilus,
    Strider,
    Bat,
    Bee,
    Panda,
    PolarBear,
}
pub fn family(s: Species) -> Family {
    use Species as S;
    match s {
        S::Pig | S::Cow | S::Mooshroom | S::Sheep | S::Chicken => Family::Farm,
        S::Zombie
        | S::Husk
        | S::Drowned
        | S::Frostbite
        | S::ZombieVillager
        | S::Skeleton
        | S::Stray
        | S::Bogged
        | S::Parched
        | S::WitherSkeleton
        | S::ZombifiedPiglin => Family::Undead,
        S::Creeper | S::Spider | S::CaveSpider | S::Silverfish | S::Endermite => Family::Hostile,
        S::Squid
        | S::GlowSquid
        | S::Cod
        | S::Tadpole
        | S::Salmon
        | S::TropicalFish
        | S::Pufferfish
        | S::Dolphin
        | S::Axolotl => Family::Aquatic,
        S::Giant => Family::Inert,
        S::Witch => Family::Witch,
        S::Wolf | S::Cat => Family::Tame,
        S::Blaze | S::Ghast => Family::Nether,
        S::IronGolem | S::SnowGolem | S::CopperGolem => Family::Golem,
        S::Pillager | S::Vindicator | S::Evoker | S::Illusioner => Family::Illager,
        S::Vex => Family::Vex,
        S::Ravager => Family::Ravager,
        S::Wither => Family::Wither,
        S::Allay => Family::Allay,
        S::Creaking => Family::Creaking,
        S::Villager => Family::Villager,
        S::WanderingTrader => Family::Trader,
        S::Breeze => Family::Breeze,
        S::Sniffer => Family::Sniffer,
        S::HappyGhast => Family::HappyGhast,
        S::Piglin | S::PiglinBrute | S::Hoglin | S::Zoglin => Family::Piglin,
        S::Horse
        | S::Donkey
        | S::Mule
        | S::SkeletonHorse
        | S::ZombieHorse
        | S::Camel
        | S::CamelHusk
        | S::Llama
        | S::TraderLlama => Family::Equine,
        S::Nautilus | S::ZombieNautilus => Family::Nautilus,
        S::Phantom => Family::Phantom,
        S::Enderman => Family::Enderman,
        S::Slime | S::MagmaCube | S::SulfurCube => Family::Cube,
        S::Guardian | S::ElderGuardian => Family::Guardian,
        S::Warden => Family::Warden,
        S::Shulker => Family::Shulker,
        S::Strider => Family::Strider,
        S::Bat => Family::Bat,
        S::Bee => Family::Bee,
        S::Panda => Family::Panda,
        S::PolarBear => Family::PolarBear,
        _ => Family::Generic,
    }
}
/// The `setPathfindingMalus` calls of the vanilla constructors, base classes
/// first: the species' own register may still change them.
fn constructor_maluses(m: &mut Mob) {
    use crate::mobs::path::PathType as P;
    use Species as S;
    let s = m.species();
    // `Animal()`: no walking through fire, and a wide berth around it.
    let animal = matches!(
        s,
        S::Armadillo
            | S::Axolotl
            | S::Bee
            | S::Camel
            | S::CamelHusk
            | S::Cat
            | S::Chicken
            | S::Cow
            | S::Donkey
            | S::Fox
            | S::Frog
            | S::Goat
            | S::HappyGhast
            | S::Hoglin
            | S::Horse
            | S::Llama
            | S::Mule
            | S::Mooshroom
            | S::Nautilus
            | S::Ocelot
            | S::Panda
            | S::Parrot
            | S::Pig
            | S::PolarBear
            | S::Rabbit
            | S::Sheep
            | S::SkeletonHorse
            | S::Sniffer
            | S::Strider
            | S::TraderLlama
            | S::Turtle
            | S::Wolf
            | S::ZombieHorse
            | S::ZombieNautilus
    );
    // `AbstractVillager()`, `AbstractPiglin()` and `CopperGolem()` say the same.
    if animal
        || matches!(
            s,
            S::Villager | S::WanderingTrader | S::Piglin | S::PiglinBrute | S::CopperGolem
        )
    {
        m.set_malus(P::FireInNeighbor, 16.0);
        m.set_malus(P::Fire, -1.0);
    }
    match s {
        S::Fox => {
            m.set_malus(P::DamagingInNeighbor, 0.0);
            m.set_malus(P::Damaging, 0.0);
        }
        S::Parrot => {
            m.set_malus(P::FireInNeighbor, -1.0);
            m.set_malus(P::Fire, -1.0);
            m.set_malus(P::Cocoa, -1.0);
        }
        S::Frog => {
            m.set_malus(P::Water, 4.0);
            m.set_malus(P::Trapdoor, -1.0);
        }
        S::Goat | S::Wolf => {
            m.set_malus(P::PowderSnow, -1.0);
            m.set_malus(P::OnTopOfPowderSnow, -1.0);
        }
        S::CopperGolem => m.set_malus(P::DamagingInNeighbor, 16.0),
        S::Blaze => {
            m.set_malus(P::Water, -1.0);
            m.set_malus(P::Lava, 8.0);
            m.set_malus(P::FireInNeighbor, 0.0);
            m.set_malus(P::Fire, 0.0);
        }
        S::ZombifiedPiglin | S::WitherSkeleton => m.set_malus(P::Lava, 8.0),
        _ => {}
    }
}
/// Brain-backed vanilla `getTarget` overrides. Piglins and hoglins use
/// Horizon's `ai.target` as the stand-in for their brain memory.
pub fn brain_target(mob: &Mob) -> Option<Option<Who>> {
    Some(match mob.species() {
        Species::Warden => crate::mobs::warden::brain_target(mob),
        Species::Breeze | Species::Creaking => crate::mobs::monster_brain::attack_target(mob),
        Species::Axolotl => mob
            .extra
            .animal_brain
            .as_ref()
            .and_then(|b| b.mem.attack_target.value()),
        Species::Frog => crate::mobs::frog::attack_target(mob),
        Species::Piglin | Species::PiglinBrute | Species::Hoglin | Species::Zoglin => mob.ai.target,
        _ => return None,
    })
}

/// Whether `Brain.setMemory(ATTACK_TARGET, ...)` reaches what the mob's
/// brain acts on (arismoko/horizon#934): every species [`brain_target`] reads but the frog,
/// whose target belongs to its running tongue attack.
pub fn writes_brain_target(mob: &Mob) -> bool {
    match mob.species() {
        Species::Frog => false,
        Species::Axolotl => mob.extra.animal_brain.is_some(),
        _ => brain_target(mob).is_some(),
    }
}

/// `Brain.setMemory(ATTACK_TARGET, target)` / `eraseMemory` (arismoko/horizon#934): the
/// memory each brain keeps it in, non-expiring, with `ai.target` mirrored
/// where the brain mirrors it. No species setter side effects. False when
/// [`writes_brain_target`] is false.
pub fn set_brain_target(mob: &mut Mob, target: Option<Who>) -> bool {
    if !writes_brain_target(mob) {
        return false;
    }
    match mob.species() {
        Species::Warden => crate::mobs::warden_brain::mem(mob)
            .attack_target
            .set_opt(target),
        Species::Breeze | Species::Creaking => {
            crate::mobs::monster_brain::set_attack_target(mob, target);
        }
        Species::Axolotl => {
            crate::mobs::animal_brain::mem(mob)
                .attack_target
                .set_opt(target);
            mob.ai.target = target;
        }
        // The piglin, piglin brute, hoglin and zoglin brains keep it in the
        // mob's own target slot (what `brain_target` reads).
        _ => mob.ai.target = target,
    }
    true
}

pub fn register(m: &mut Mob) {
    // Room for a species' goals and targets in one allocation each, instead
    // of the doubling growth of the pushes below.
    m.ai.goals.reserve(16);
    m.ai.targets.reserve(4);
    constructor_maluses(m);
    // Raider subclasses call super.registerGoals() first.
    crate::mobs::raider::register(m);
    match family(m.species()) {
        Family::Farm => farm::register(m),
        Family::Undead => undead::register(m),
        Family::Hostile => hostile::register(m),
        Family::Aquatic => aquatic::register(m),
        // Turtle.registerGoals has its own list, none of the generic goals.
        Family::Generic if m.species() == Species::Turtle => crate::mobs::turtle::register(m),
        Family::Generic if m.species() == Species::Armadillo => crate::mobs::armadillo::register(m),
        Family::Generic if m.species() == Species::Frog => crate::mobs::frog::register(m),
        Family::Generic if m.species() == Species::Fox => crate::mobs::fox::register(m),
        Family::Generic if m.species() == Species::Parrot => crate::mobs::parrot::register(m),
        Family::Generic if m.species() == Species::Rabbit => crate::mobs::rabbit::register(m),
        Family::Generic if m.species() == Species::Ocelot => crate::mobs::tame::register_ocelot(m),
        Family::Generic => {
            generic(m);
            if m.species() == Species::Frog {
                // `Frog()`: SmoothSwimmingMoveControl(85, 10, 0.02, 0.1, true).
                // The speed attribute is 1.0, so the controller's scaling is
                // what keeps a frog at a walking pace on land.
                m.ai.mov.kind = crate::mobs::control::MoveKind::SmoothSwimming {
                    max_turn_x: 85.0,
                    max_turn_y: 10.0,
                    in_water: 0.02,
                    outside: 0.1,
                    gravity: true,
                };
            }
            if m.species() == Species::Goat {
                crate::mobs::goat::register(m);
            }
        }
        Family::Inert => {}
        Family::Witch => crate::mobs::witch::register(m),
        Family::Tame if m.species() == Species::Cat => crate::mobs::tame::register_cat(m),
        Family::Tame => crate::mobs::tame::register(m),
        Family::Nether if m.species() == Species::Ghast => crate::mobs::nether::register_ghast(m),
        Family::Nether => crate::mobs::nether::register_blaze(m),
        Family::Golem if m.species() == Species::IronGolem => crate::mobs::golem::register_iron(m),
        Family::Golem if m.species() == Species::CopperGolem => {
            crate::mobs::copper_golem::register(m)
        }
        Family::Golem => crate::mobs::golem::register_snow(m),
        Family::Illager if m.species() == Species::Pillager => {
            crate::mobs::illager::register_pillager(m)
        }
        Family::Illager if m.species() == Species::Evoker => {
            crate::mobs::illager::register_evoker(m)
        }
        Family::Illager if m.species() == Species::Illusioner => {
            crate::mobs::illusioner::register(m)
        }
        Family::Illager => crate::mobs::illager::register_vindicator(m),
        Family::Equine => crate::mobs::equine::register(m),
        Family::Phantom => crate::mobs::phantom::register(m),
        Family::Piglin => match m.species() {
            Species::Piglin => crate::mobs::piglin::register_piglin(m),
            Species::PiglinBrute => crate::mobs::piglin::register_brute(m),
            Species::Hoglin => crate::mobs::piglin::register_hoglin(m),
            _ => crate::mobs::piglin::register_zoglin(m),
        },
        Family::Enderman => crate::mobs::enderman::register(m),
        Family::Cube => crate::mobs::cube::register(m),
        Family::Guardian => crate::mobs::guardian::register(m),
        Family::Shulker => crate::mobs::shulker::register(m),
        Family::Vex => crate::mobs::vex::register(m),
        Family::Ravager => crate::mobs::ravager::register(m),
        Family::Wither => crate::mobs::wither::register(m),
        Family::Allay => crate::mobs::allay::register(m),
        Family::Villager => crate::mobs::villager::register(m),
        Family::Trader => crate::mobs::trader::register(m),
        Family::Breeze => crate::mobs::breeze::register(m),
        Family::Sniffer => crate::mobs::sniffer::register(m),
        Family::HappyGhast => crate::mobs::happy_ghast::register(m),
        Family::Warden => crate::mobs::warden::register(m),
        Family::Creaking => crate::mobs::creaking::register(m),
        Family::Nautilus => crate::mobs::nautilus::register(m),
        Family::Strider => crate::mobs::strider::register(m),
        Family::Bat => crate::mobs::bat::register(m),
        Family::Bee => crate::mobs::bee::register(m),
        Family::Panda => crate::mobs::panda::register(m),
        Family::PolarBear => crate::mobs::polar_bear::register(m),
    }
    // FloatGoal's constructor lets the navigation float, as do the
    // constructors of these brain-driven and flying mobs. A floater rises
    // 0.04 a tick in Mob.jumpInLiquid, the others 0.3 (the bounce of #542).
    if m.ai.goals.has("Float")
        || matches!(
            m.species(),
            Species::Allay
                | Species::Armadillo
                | Species::Camel
                | Species::Goat
                | Species::Parrot
                | Species::Wither
        )
    {
        m.ai.nav.can_float = true;
    }
}
/// Mob.tick additions that run before the entity tick (cube/creeper fuses, puffing).
pub(super) fn pre_tick(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if m.species() == Species::SulfurCube {
        // SulfurCube.tick calls tickFuse before super.tick, outside serverAiStep.
        crate::mobs::sulfur_cube::tick_fuse(m, events);
    }
    if m.species() == Species::Wither && m.alive() {
        crate::mobs::wither::steer(m);
    }
    if m.species() == Species::Breeze {
        crate::mobs::breeze::tick(m, w, events);
    }
    match family(m.species()) {
        Family::Hostile => {
            if m.species() == Species::Creeper {
                hostile::creeper_tick(m, events)
            }
        }
        Family::Aquatic => aquatic::tick(m, events),
        _ => {}
    }
}
/// Move controls implemented by the species (MoveKind::Custom).
pub fn custom_move_control(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if m.species() == Species::Drowned {
        return undead::drowned_move_control(m, w);
    }
    if m.species() == Species::Ghast {
        return crate::mobs::nether::ghast_move_control(m, w);
    }
    if m.species() == Species::HappyGhast {
        return crate::mobs::happy_ghast::move_control(m, w);
    }
    if m.species() == Species::Phantom {
        return crate::mobs::phantom::move_control(m);
    }
    if family(m.species()) == Family::Guardian {
        return crate::mobs::guardian::move_control(m);
    }
    if m.species() == Species::Vex {
        return crate::mobs::vex::move_control(m);
    }
    match family(m.species()) {
        Family::Aquatic => aquatic::fish_move_control(m),
        Family::Cube => crate::mobs::cube::move_control(m, events),
        _ => {}
    }
}
/// A fallback for species without bespoke goals yet: animals stroll and
/// panic, monsters hunt the player in melee.
fn generic(m: &mut Mob) {
    use crate::mobs::goals::*;
    let hostile = m.hostile();
    let g = &mut m.ai.goals;
    if hostile {
        g.add(1, Float);
        g.add(2, MeleeAttack::new(1.0, false));
        g.add(5, Stroll::avoiding_water(0.8));
        g.add(6, LookAtPlayer::new(8.0));
        g.add(6, RandomLookAround::default());
        m.ai.targets.add(1, HurtByTarget::new());
        m.ai.targets.add(2, NearestTarget::player(true));
    } else {
        if m.kind.species == Species::Goat {
            // GoatAi's idle and core behaviours (the ram and long jump
            // activities are not here): panic 2.0, AnimalMakeLove, tempting
            // with goat_food and baby follow at 1.25, then stroll.
            g.add(0, Float);
            g.add(1, AnimalPanic::new(2.0));
            g.add(2, Breed::new(1.0));
            g.add(3, Tempt::new(1.25, m.kind.food.clone(), false));
            g.add(4, FollowParent::new(1.25));
            // `SetWalkTargetFromLookTarget.create(1.0, 3)` shares the idle
            // movement RunOne with the stroll; ahead of it here.
            g.add(
                5,
                crate::mobs::goat::WalkToLookTarget { target_block: None },
            );
            g.add(5, Stroll::avoiding_water(1.0));
            g.add(6, LookAtPlayer::new(6.0));
            // No RandomLookAround: GoatAi's idle list has none (its only
            // look is the sometimes-look at a player, above).
            return;
        }
        g.add(0, Float);
        g.add(1, Panic::new(1.25));
        g.add(5, Stroll::avoiding_water(1.0));
        g.add(6, LookAtPlayer::new(6.0));
        g.add(7, RandomLookAround::default());
    }
}
/// Subclasses of `net.minecraft.world.entity.monster.Monster`.
pub fn is_monster(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Zombie
            | S::Husk
            | S::Drowned
            | S::Frostbite
            | S::ZombieVillager
            | S::ZombifiedPiglin
            | S::Giant
            | S::Skeleton
            | S::Stray
            | S::Bogged
            | S::Parched
            | S::WitherSkeleton
            | S::Creeper
            | S::Spider
            | S::CaveSpider
            | S::Enderman
            | S::Endermite
            | S::Silverfish
            | S::Witch
            | S::Pillager
            | S::Vindicator
            | S::Evoker
            | S::Illusioner
            | S::Ravager
            | S::Vex
            | S::Piglin
            | S::PiglinBrute
            | S::Zoglin
            | S::Blaze
            | S::Guardian
            | S::ElderGuardian
            | S::Breeze
            | S::Creaking
            | S::Warden
            | S::Wither
    )
}
/// `Entity.getSoundSource` for mobs: `Monster`'s own override is hostile, and
/// so are a few mobs that are not `Monster`s (`Hoglin`, `Ghast`, `Phantom`,
/// `Shulker` and the slimes). A killer bunny is hostile too; `Mob::sound_source`
/// adds it from the variant.
pub fn hostile_species(s: Species) -> bool {
    is_monster(s)
        || matches!(
            s,
            Species::Hoglin
                | Species::Ghast
                | Species::Phantom
                | Species::Shulker
                | Species::Slime
                | Species::MagmaCube
        )
}
/// One full entity tick. Returns false when the mob is gone.
/// `Mob.getTarget` / `Mob.setTarget` (`asValidTarget`): a player in creative
/// or spectator mode or in Peaceful is never a mob's target, however the target was set (an
/// alert from another mob included). A `NeutralMob` angry at that player stops
/// being angry (`NeutralMob.updatePersistentAnger`). The phantom is exempt
/// from the creative clause alone: its targeting (`TargetingConditions.DEFAULT`
/// via `canAttack`) has no creative term, so a creative player whose
/// invulnerable ability is off stays its target (the sweep goal keeps its own
/// creative check in `canContinueToUse`).
pub(in crate::mobs) fn drop_invalid_player_target(m: &mut Mob, w: &MobWorld) {
    // A group alert can assign a target with no target goal running to
    // release it. Leave persistent anger and kill credit to their own timers.
    if m.ai.target == Some(Who::Player) && w.selected_player().is_none_or(|p| !p.alive) {
        m.set_ai_target(w, None);
        return;
    }
    let phantom = m.species() == Species::Phantom;
    if m.ai.target == Some(Who::Player)
        && w.selected_player().is_some_and(|p| {
            p.spectator || p.hidden || w.difficulty.base == 0 || (p.creative && !phantom)
        })
    {
        m.set_ai_target(w, None);
        if matches!(m.species(), Species::ZombifiedPiglin | Species::IronGolem) {
            crate::mobs::neutral_anger::stop(m);
            m.ai.forget_hurt_by(m.ai.last_hurt_by_time);
        }
    }
}
