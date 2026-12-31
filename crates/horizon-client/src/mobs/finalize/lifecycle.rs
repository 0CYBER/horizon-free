//! Species lifecycle facts, age/baby transitions, peaceful filtering, and spawn-egg offspring.
use super::*;

/// `AgeableMob` subclasses.
pub fn ageable(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Pig
            | S::Cow
            | S::Mooshroom
            | S::Sheep
            | S::Chicken
            | S::Rabbit
            | S::Horse
            | S::Donkey
            | S::Mule
            | S::Llama
            | S::TraderLlama
            | S::Goat
            | S::Panda
            | S::PolarBear
            | S::Fox
            | S::Wolf
            | S::Cat
            | S::Ocelot
            | S::Parrot
            | S::Bee
            | S::Turtle
            | S::Armadillo
            | S::Frog
            | S::Axolotl
            | S::Squid
            | S::GlowSquid
            | S::Dolphin
            | S::Villager
            | S::WanderingTrader
            | S::Slime
            | S::MagmaCube
            | S::SulfurCube
            | S::Hoglin
            | S::Strider
            | S::Camel
            | S::CamelHusk
            | S::Sniffer
            | S::HappyGhast
            | S::Nautilus
            | S::ZombieNautilus
            | S::ZombieHorse
            | S::SkeletonHorse
    )
}
pub(super) fn zombie(s: Species) -> bool {
    matches!(
        s,
        Species::Zombie
            | Species::Husk
            | Species::Drowned
            | Species::Frostbite
            | Species::ZombieVillager
            | Species::ZombifiedPiglin
    )
}
pub(super) fn skeleton(s: Species) -> bool {
    matches!(
        s,
        Species::Skeleton
            | Species::Stray
            | Species::Bogged
            | Species::Parched
            | Species::WitherSkeleton
    )
}
pub(super) fn raider(s: Species) -> bool {
    super::super::raider::is_raider(s)
}
/// `EntityType.isAllowedInPeaceful`: the types built with `notInPeaceful`.
pub fn allowed_in_peaceful(kind: &str) -> bool {
    !matches!(
        kind.strip_prefix("minecraft:").unwrap_or(kind),
        "blaze"
            | "bogged"
            | "breeze"
            | "cave_spider"
            | "creaking"
            | "creeper"
            | "drowned"
            | "elder_guardian"
            | "enderman"
            | "endermite"
            | "evoker"
            | "frostbite"
            | "ghast"
            | "giant"
            | "guardian"
            | "hoglin"
            | "husk"
            | "illusioner"
            | "magma_cube"
            | "parched"
            | "phantom"
            | "piglin_brute"
            | "pillager"
            | "ravager"
            | "silverfish"
            | "skeleton"
            | "slime"
            | "spider"
            | "stray"
            | "vex"
            | "vindicator"
            | "warden"
            | "witch"
            | "wither"
            | "wither_skeleton"
            | "zoglin"
            | "zombie"
            | "zombie_villager"
            | "zombified_piglin"
    )
}
/// `AgeableMob.getBabyStartAge` (a sniffer's is -48000).
pub fn baby_start_age(s: Species) -> i32 {
    if s == Species::Sniffer {
        super::super::sniffer::BABY_START_AGE
    } else {
        -24000
    }
}
/// The age a non-ageable baby (zombies, piglins, zoglins) keeps.
pub const NON_AGEABLE_BABY: i32 = i32::MIN / 2;

/// `AgeableMob.setAge`, with each class's `ageBoundaryReached`. `w` is the
/// ticking world where the age crosses; the spawn and load paths pass none,
/// and no happy ghast grows up there (a hatch is the baby setup, a spawn was
/// never a ghastling), so the ghastling's brain stop needs no deferral.
pub fn set_age(m: &mut Mob, age: i32, w: Option<&MobWorld<'_>>) {
    let old = m.extra.age;
    m.extra.age = age;
    if (old < 0) != (age < 0) {
        age_boundary_reached(m, w);
    }
}
pub(super) fn age_boundary_reached(m: &mut Mob, w: Option<&MobWorld<'_>>) {
    let baby = m.is_baby();
    match m.species() {
        Species::Goat | Species::Hoglin => {
            if let Some(damage) = age_attack_damage(m.species(), baby) {
                set_base(m, Attr::AttackDamage, damage);
            }
        }
        Species::SulfurCube if !baby => sulfur_size(m, 2),
        // HappyGhast.ageBoundaryReached: adultGhastSetup or babyGhastSetup,
        // then Animal's no-op. A hatched ghastling needs it before it is in
        // the level (DriedGhastBlock.spawnGhastling sets the baby age before
        // addFreshEntity), or its first tick flies the adult goals.
        Species::HappyGhast => super::super::happy_ghast::ensure_setup(m, w),
        _ => {}
    }
}
/// `Goat.finalizeSpawn` on a natural spawn (the spawn path in spawning.rs): the ram
/// cooldowns (`GoatAi.initMemories`), screaming 2 percent of the time and a
/// horn lost 10 percent of the time, adults only.
pub fn goat_spawn(m: &mut Mob, r: &mut impl RandomSource) {
    let jump = r.next_int_between_inclusive(600, 1200).unwrap_or(600);
    set_memory(m, "long_jump_cooling_down", i64::from(jump), i64::MAX);
    let ram = r.next_int_between_inclusive(600, 6000).unwrap_or(600);
    set_memory(m, "ram_cooldown_ticks", i64::from(ram), i64::MAX);
    m.extra.screaming = r.next_double() < 0.02;
    age_boundary_reached(m, None);
    if !m.is_baby() && r.next_float() < 0.1 {
        let left = r.next_boolean();
        m.extra.lost_horns[usize::from(!left)] = true;
    }
}
/// `SpawnEggItem.spawnsEntity`: the egg's type (`getType`, its
/// `entity_data` id) is the mob's own kind, so it is used on it
/// (`Mob.checkAndHandleImportantInteractions`).
pub fn spawn_egg_is_for(egg: &crate::items::ItemStack, kind: &str) -> bool {
    crate::block_entity_item::spawn_egg_type(egg).as_deref() == Some(kind)
}

/// `SpawnEggItem.spawnOffspringFromSpawnEgg`: the offspring of a spawn egg
/// used on a mob of the same kind is a baby of that kind: it starts with
/// the age of a baby and takes the variant and colour it is given (the
/// parent's, but a mooshroom's colour rolled by `MushroomCow.getOffspringVariant`).
/// A villager's custom `VillagerData.type` travels with its variant index,
/// as in `Villager.getBreedOffspring` (the egg's mate is the parent).
pub fn spawn_egg_offspring(
    child: &mut Mob,
    species: Species,
    variant: u8,
    color: u8,
    villager_type: Option<Arc<str>>,
) {
    set_baby(child, true);
    if species == Species::Rabbit {
        super::super::rabbit::set_variant(child, variant);
    } else {
        child.extra.variant = variant;
    }
    // Only a villager breeds its type into the egg's offspring
    // (`Villager.getBreedOffspring`): a zombie villager is no `AgeableMob`,
    // so its egg offspring is fresh-created (`initializeZombieVillagerData`)
    // and never takes the parent's custom type.
    if species == Species::Villager {
        child.extra.villager_type = villager_type;
    }
    if species == Species::Sheep {
        child.extra.color = color;
    }
    // `SulfurCube.getBreedOffspring`: `setSize(1, true)`.
    if species == Species::SulfurCube {
        sulfur_size(child, 1);
    }
}
/// `Zombie.onOffspringSpawnedFromEgg`: a baby from a zombie's own egg rolls
/// `CanPickUpLoot` from the parent's random against the difficulty at it.
pub fn zombie_egg_pick_up_loot(child: &mut Mob, special: f32, random: &mut impl RandomSource) {
    if zombie(child.species()) {
        child.extra.pick_up_loot = random.next_float() < 0.55 * special;
    }
}
/// `setBaby`: AgeableMob through its age, zombies, piglins and zoglins.
pub fn set_baby(m: &mut Mob, baby: bool) {
    let s = m.species();
    if ageable(s) {
        set_age(m, if baby { baby_start_age(s) } else { 0 }, None);
        return;
    }
    match s {
        _ if zombie(s) || s == Species::Piglin => {
            m.extra.age = if baby { NON_AGEABLE_BABY } else { 0 };
            // Zombie/Piglin.setBaby: removeModifier(minecraft:baby), then the
            // transient one again for a baby.
            if let Some(a) = m.extra.attributes.as_mut() {
                a.baby_speed_removed = false;
            }
            if has_modifier(m, Attr::MovementSpeed, "minecraft:baby") {
                remove_modifier(m, Attr::MovementSpeed, "minecraft:baby");
            }
        }
        Species::Zoglin => {
            m.extra.age = if baby { NON_AGEABLE_BABY } else { 0 };
            if baby {
                set_base(m, Attr::AttackDamage, 0.5);
            }
        }
        _ => {}
    }
}
