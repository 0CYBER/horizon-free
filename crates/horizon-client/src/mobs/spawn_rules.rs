//! `SpawnPlacements`: each entity type's placement type
//! (`SpawnPlacementTypes.isSpawnPositionOk`) and spawn predicate
//! (`checkSpawnRules`), read through [`SpawnLevel`] so the game's world and a
//! differential test world answer the same questions. Random draws follow
//! vanilla's order.
use super::{Species, data};
use crate::blocks::{BlockFacts, Fluid};
use horizon_core::random::{RandomSource, slime_chunk_random};
use horizon_world::{dimension_type::DimensionFacts, registry::BlockStateId};

/// `EntitySpawnReason`: the mod API's own enum.
pub use mod_api::SpawnReason as Reason;
/// `EntitySpawnReason.isSpawner`.
pub fn is_spawner(reason: Reason) -> bool {
    matches!(reason, Reason::Spawner | Reason::TrialSpawner)
}
/// `EntitySpawnReason.ignoresLightRequirements`.
pub fn ignores_light(reason: Reason) -> bool {
    reason == Reason::TrialSpawner
}
/// What spawn checks read from a level.
pub trait SpawnLevel {
    /// `WorldBorder.isWithinBounds(BlockPos)`. Unbounded test levels allow all positions.
    fn within_world_border(&self, _x: i32, _z: i32) -> bool {
        true
    }

    fn state(&self, x: i32, y: i32, z: i32) -> BlockStateId;
    fn facts(&self) -> &BlockFacts;
    fn mob_data(&self) -> &data::MobData;
    fn block_tag(&self, tag: &str, block: &str) -> bool;
    fn biome_tag(&self, tag: &str, x: i32, y: i32, z: i32) -> bool;
    /// `getBrightness(LightLayer.SKY / BLOCK)`.
    fn sky_light(&self, x: i32, y: i32, z: i32) -> i32;
    fn block_light(&self, x: i32, y: i32, z: i32) -> i32;
    fn sky_darken(&self) -> i32;
    fn thundering(&self) -> bool;
    fn sea_level(&self) -> i32;
    /// `getHeight(WORLD_SURFACE, x, z)`: above the highest non-air block.
    fn world_surface(&self, x: i32, z: i32) -> i32;
    fn peaceful(&self) -> bool;
    /// `EntityType.isAllowedInPeaceful` for `entity` (of species `s`).
    fn allowed_in_peaceful(&self, _entity: &str, s: Species) -> bool {
        allowed_in_peaceful(s)
    }
    fn dimension_type(&self) -> &DimensionFacts;
    /// The `gameplay/surface_slime_spawn_chance` environment attribute.
    fn surface_slime_chance(&self, x: i32, y: i32, z: i32) -> f32;
    fn world_seed(&self) -> i64;
    /// `getNearestPlayer(x, y, z, distance, true) != null`: a survival or
    /// adventure player that close.
    fn player_near(&self, x: f64, y: f64, z: f64, distance: f64) -> bool;
    /// `MobSpawnEvent.SpawnPlacementCheck`: what the check answers once
    /// `vanilla`, the type's own predicate, has run. Only the game's level
    /// tells mods.
    fn placement_check(
        &self,
        _entity: &str,
        _reason: Reason,
        _at: [i32; 3],
        vanilla: bool,
    ) -> bool {
        vanilla
    }
}

fn name<L: SpawnLevel>(l: &L, x: i32, y: i32, z: i32) -> &str {
    &l.facts().get(l.state(x, y, z)).name
}
fn fluid<L: SpawnLevel>(l: &L, x: i32, y: i32, z: i32) -> Fluid {
    l.facts().get(l.state(x, y, z)).fluid
}
fn flags<L: SpawnLevel>(l: &L, x: i32, y: i32, z: i32) -> u16 {
    l.mob_data().state(l.state(x, y, z)).flags
}
fn tag<L: SpawnLevel>(l: &L, tag: &str, x: i32, y: i32, z: i32) -> bool {
    l.block_tag(tag, name(l, x, y, z))
}
/// `getRawBrightness(pos, darkening)`.
fn raw_brightness<L: SpawnLevel>(l: &L, x: i32, y: i32, z: i32, darkening: i32) -> i32 {
    l.block_light(x, y, z).max(l.sky_light(x, y, z) - darkening)
}
fn can_see_sky<L: SpawnLevel>(l: &L, x: i32, y: i32, z: i32) -> bool {
    l.sky_light(x, y, z) >= 15
}
/// `LevelReader.canSeeSkyFromBelowWater`.
fn can_see_sky_from_below_water<L: SpawnLevel>(l: &L, x: i32, y: i32, z: i32) -> bool {
    sky_from_below_water(
        l.sea_level(),
        y,
        |yy| can_see_sky(l, x, yy, z),
        |yy| lets_the_sky_through(l.facts(), l.state(x, yy, z)),
    )
}
/// `LevelReader.canSeeSkyFromBelowWater` at height `y` of one column: `sees_sky(y)` is
/// `canSeeSky` at a height of the column and `clear(y)` whether its block there lets the scan
/// down from sea level pass ([`lets_the_sky_through`]).
pub fn sky_from_below_water(
    sea: i32,
    y: i32,
    sees_sky: impl Fn(i32) -> bool,
    clear: impl Fn(i32) -> bool,
) -> bool {
    if y >= sea {
        return sees_sky(y);
    }
    sees_sky(sea) && ((y + 1)..sea).all(clear)
}
/// Whether `canSeeSkyFromBelowWater`'s scan passes `state`: it dampens no light or is
/// `liquid()`. `BlockState.liquid()` is water, lava and the bubble column. Kelp, seagrass and
/// waterlogged blocks hold water and still stop the scan.
pub fn lets_the_sky_through(facts: &BlockFacts, state: BlockStateId) -> bool {
    let f = facts.get(state);
    f.dampening == 0 || liquid_block(&f.name)
}
/// `BlockState.liquid()`: the three blocks whose property is set.
pub fn liquid_block(name: &str) -> bool {
    matches!(
        name,
        "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column"
    )
}

/// `EntityType.fireImmune`.
pub fn fire_immune(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Blaze
            | S::Ghast
            | S::MagmaCube
            | S::Shulker
            | S::Strider
            | S::Vex
            | S::Warden
            | S::Wither
            | S::WitherSkeleton
            | S::Zoglin
            | S::ZombifiedPiglin
    )
}
/// `EntityType.isAllowedInPeaceful`.
pub fn allowed_in_peaceful(s: Species) -> bool {
    use Species as S;
    !matches!(
        s,
        S::Blaze
            | S::Bogged
            | S::Breeze
            | S::CaveSpider
            | S::Creaking
            | S::Creeper
            | S::Drowned
            | S::ElderGuardian
            | S::Frostbite
            | S::Enderman
            | S::Endermite
            | S::Evoker
            | S::Ghast
            | S::Giant
            | S::Guardian
            | S::Hoglin
            | S::Husk
            | S::Illusioner
            | S::MagmaCube
            | S::Parched
            | S::Phantom
            | S::PiglinBrute
            | S::Pillager
            | S::Ravager
            | S::Silverfish
            | S::Skeleton
            | S::Slime
            | S::Spider
            | S::Stray
            | S::Vex
            | S::Vindicator
            | S::Warden
            | S::Witch
            | S::Wither
            | S::WitherSkeleton
            | S::Zoglin
            | S::Zombie
            | S::ZombieVillager
            | S::ZombifiedPiglin
    )
}
/// The block tag an entity type is `immuneTo`.
fn immune_tag(s: Species) -> Option<&'static str> {
    use Species as S;
    match s {
        S::Fox => Some("minecraft:fox_immune_to"),
        S::PolarBear => Some("minecraft:polar_bear_immune_to"),
        S::SnowGolem => Some("minecraft:snow_golem_immune_to"),
        S::Stray => Some("minecraft:stray_immune_to"),
        S::Wither => Some("minecraft:wither_immune_to"),
        S::WitherSkeleton => Some("minecraft:wither_skeleton_immune_to"),
        _ => None,
    }
}
/// The species of a vanilla entity type id (`minecraft:zombie`), or `None` for an id that has
/// no spawn species.
pub fn species_of_vanilla_id(id: &str) -> Option<Species> {
    static BY_ID: std::sync::LazyLock<std::collections::HashMap<&'static str, Species>> =
        std::sync::LazyLock::new(|| {
            super::species::ALL
                .iter()
                .map(|d| (d.name, d.species))
                .collect()
        });
    BY_ID.get(id.strip_prefix("minecraft:")?).copied()
}
/// `BlockState.isValidSpawn(level, pos, type)` for a block state alone (from its name and
/// exported spawn flags).
pub fn spawn_state_valid(s: Species, block_name: &str, state_flags: u16) -> bool {
    if block_name == "minecraft:magma_block" {
        return fire_immune(s);
    }
    let bit = match s {
        Species::Ocelot | Species::Parrot => data::VALID_SPAWN_LEAVES,
        Species::PolarBear => data::VALID_SPAWN_ICE,
        _ => data::VALID_SPAWN,
    };
    state_flags & bit != 0
}
/// `BlockState.isValidSpawn` for a state id, reading its block name and spawn flags from the
/// tables.
pub fn is_valid_spawn_on(
    s: Species,
    facts: &BlockFacts,
    mob_data: &data::MobData,
    state: BlockStateId,
) -> bool {
    spawn_state_valid(s, &facts.get(state).name, mob_data.state(state).flags)
}
/// `BlockState.isValidSpawn(level, pos, type)` for the block at a position.
pub fn is_valid_spawn<L: SpawnLevel>(s: Species, l: &L, x: i32, y: i32, z: i32) -> bool {
    is_valid_spawn_state(s, l, l.state(x, y, z))
}
/// [`is_valid_spawn`] of a block state already read: its name and its flags
/// come from the same state, read once.
fn is_valid_spawn_state<L: SpawnLevel>(s: Species, l: &L, state: BlockStateId) -> bool {
    if &*l.facts().get(state).name == "minecraft:magma_block" {
        return fire_immune(s);
    }
    let bit = match s {
        Species::Ocelot | Species::Parrot => data::VALID_SPAWN_LEAVES,
        Species::PolarBear => data::VALID_SPAWN_ICE,
        _ => data::VALID_SPAWN,
    };
    l.mob_data().state(state).flags & bit != 0
}
/// `NaturalSpawner.isValidEmptySpawnBlock` for an entity type.
pub fn is_valid_empty_spawn<L: SpawnLevel>(s: Species, l: &L, x: i32, y: i32, z: i32) -> bool {
    is_valid_empty_spawn_state(s, l, l.state(x, y, z))
}
/// [`is_valid_empty_spawn`] of a block state already read.
fn is_valid_empty_spawn_state<L: SpawnLevel>(s: Species, l: &L, state: BlockStateId) -> bool {
    // The exported flag is the zombie's answer; only blocks a zombie finds
    // dangerous can answer differently for another type.
    let state_flags = l.mob_data().state(state).flags;
    if state_flags & data::VALID_EMPTY_SPAWN != 0 {
        return true;
    }
    let f = l.facts().get(state);
    let block = &*f.name;
    let burning =
        data::vanilla_burning_block(block, f.emission > 0, l.block_tag("minecraft:fire", block));
    let other = matches!(
        block,
        "minecraft:wither_rose"
            | "minecraft:sweet_berry_bush"
            | "minecraft:cactus"
            | "minecraft:powder_snow"
    );
    if !burning && !other {
        return false;
    }
    let immune = immune_tag(s).is_some_and(|t| l.block_tag(t, block));
    let dangerous = !immune && (burning && !fire_immune(s) || other);
    !dangerous
        && !f.full_collision
        && state_flags & data::SIGNAL_SOURCE == 0
        && f.fluid == Fluid::None
        && !l.block_tag("minecraft:prevent_mob_spawning_inside", block)
}
/// `SpawnPlacements.isSpawnPositionOk` for the entity type `entity`, of species `s`.
pub fn is_spawn_position_ok<L: SpawnLevel>(
    entity: &str,
    s: Species,
    l: &L,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    let placement = l.mob_data().entity_placement(entity, s);
    if placement != data::Placement::NoRestrictions && !l.within_world_border(x, z) {
        return false;
    }
    match placement {
        data::Placement::OnGround => {
            is_valid_spawn(s, l, x, y - 1, z)
                && is_valid_empty_spawn(s, l, x, y, z)
                && is_valid_empty_spawn(s, l, x, y + 1, z)
        }
        data::Placement::InWater => {
            fluid(l, x, y, z) == Fluid::Water
                && flags(l, x, y + 1, z) & data::REDSTONE_CONDUCTOR == 0
        }
        data::Placement::InLava => fluid(l, x, y, z) == Fluid::Lava,
        data::Placement::NoRestrictions => true,
    }
}
/// `Monster.isDarkEnoughToSpawn`.
pub fn is_dark_enough<L: SpawnLevel>(
    l: &L,
    random: &mut impl RandomSource,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    // Sky and block light are each read once: the sky read serves the roll
    // and the brightness below, the block read the limit check and the
    // brightness; the reads are pure, so the draws keep vanilla's order.
    let sky = l.sky_light(x, y, z);
    if sky > random.next_int_bound(32).unwrap_or(0) {
        return false;
    }
    let block = l.block_light(x, y, z);
    let dim = l.dimension_type();
    let limit = dim.monster_spawn_block_light_limit;
    if limit < 15 && block > limit {
        return false;
    }
    let darken = if l.thundering() { 10 } else { l.sky_darken() };
    let brightness = block.max(sky - darken);
    brightness <= dim.monster_spawn_light_level.sample(random).unwrap_or(0)
}
/// `Animal.isBrightEnoughToSpawn`.
fn bright<L: SpawnLevel>(l: &L, x: i32, y: i32, z: i32) -> bool {
    raw_brightness(l, x, y, z, 0) > 8
}
/// `Mob.checkMobSpawnRules`.
fn mob_rules<L: SpawnLevel>(s: Species, l: &L, reason: Reason, x: i32, y: i32, z: i32) -> bool {
    is_spawner(reason) || is_valid_spawn(s, l, x, y - 1, z)
}
/// `Monster.checkMonsterSpawnRules`.
fn monster_rules<L: SpawnLevel>(
    s: Species,
    l: &L,
    reason: Reason,
    random: &mut impl RandomSource,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    (ignores_light(reason) || is_dark_enough(l, random, x, y, z))
        && mob_rules(s, l, reason, x, y, z)
}
/// `Animal.checkAnimalSpawnRules` with the given spawnable-on tag.
fn animal_rules<L: SpawnLevel>(l: &L, reason: Reason, on: &str, x: i32, y: i32, z: i32) -> bool {
    let bright = ignores_light(reason) || bright(l, x, y, z);
    tag(l, on, x, y - 1, z) && bright
}
/// `WaterAnimal.checkSurfaceWaterAnimalSpawnRules`.
fn surface_water<L: SpawnLevel>(l: &L, x: i32, y: i32, z: i32) -> bool {
    let sea = l.sea_level();
    y >= sea - 13
        && y <= sea
        && fluid(l, x, y - 1, z) == Fluid::Water
        && name(l, x, y + 1, z) == "minecraft:water"
}

/// `SpawnPlacements.checkSpawnRules` for the entity type `entity` (a species
/// can stand for several types), then `MobSpawnEvent.SpawnPlacementCheck`
/// through [`SpawnLevel::placement_check`].
pub fn check_spawn_rules<L: SpawnLevel>(
    entity: &str,
    s: Species,
    l: &L,
    reason: Reason,
    random: &mut impl RandomSource,
    at: [i32; 3],
) -> bool {
    if l.peaceful() && !l.allowed_in_peaceful(entity, s) {
        return false;
    }
    let [x, y, z] = at;
    let vanilla = match l.mob_data().mod_spawns.get(entity) {
        Some(rule) => mod_predicate(rule, l, reason, random, x, y, z),
        None => placement_predicate(s, l, reason, random, x, y, z),
    };
    l.placement_check(entity, reason, at, vanilla)
}
/// A mod type's spawn predicate (`SpawnPlacements.Data.predicate`): the ground
/// tag, the biome tag, then the light, which draws last as vanilla's do.
fn mod_predicate<L: SpawnLevel>(
    rule: &mod_api::SpawnPlacementRule,
    l: &L,
    reason: Reason,
    random: &mut impl RandomSource,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    use mod_api::SpawnLight as Light;
    rule.spawnable_on
        .as_deref()
        .is_none_or(|on| tag(l, on, x, y - 1, z))
        && rule
            .biome_tag
            .as_deref()
            .is_none_or(|biome| l.biome_tag(biome, x, y, z))
        && match rule.light {
            Light::Dark => ignores_light(reason) || is_dark_enough(l, random, x, y, z),
            Light::Bright => ignores_light(reason) || bright(l, x, y, z),
            _ => true,
        }
}
/// The type's spawn predicate (`SpawnPlacements.Data.predicate`).
fn placement_predicate<L: SpawnLevel>(
    s: Species,
    l: &L,
    reason: Reason,
    random: &mut impl RandomSource,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    use Species as S;
    match s {
        S::Axolotl => tag(l, "minecraft:axolotls_spawnable_on", x, y - 1, z),
        S::Cod | S::Pufferfish | S::Salmon | S::Dolphin | S::Squid => surface_water(l, x, y, z),
        S::Drowned => {
            if fluid(l, x, y - 1, z) != Fluid::Water && !is_spawner(reason) {
                return false;
            }
            let frequent = l.biome_tag("minecraft:more_frequent_drowned_spawns", x, y, z);
            let can_spawn = !l.peaceful()
                && (ignores_light(reason) || is_dark_enough(l, random, x, y, z))
                && (is_spawner(reason) || fluid(l, x, y, z) == Fluid::Water);
            if !can_spawn || !is_spawner(reason) && reason != Reason::Reinforcement {
                if frequent {
                    random.next_int_bound(15).unwrap_or(1) == 0 && can_spawn
                } else {
                    random.next_int_bound(40).unwrap_or(1) == 0
                        && y < l.sea_level() - 5
                        && can_spawn
                }
            } else {
                true
            }
        }
        S::Guardian | S::ElderGuardian => {
            (random.next_int_bound(20).unwrap_or(1) == 0
                || !can_see_sky_from_below_water(l, x, y, z))
                && !l.peaceful()
                && (is_spawner(reason) || fluid(l, x, y, z) == Fluid::Water)
                && fluid(l, x, y - 1, z) == Fluid::Water
        }
        S::TropicalFish => {
            // Below and above read once: reaching the height test, both
            // surface-water conjuncts on them already hold.
            if fluid(l, x, y - 1, z) != Fluid::Water || name(l, x, y + 1, z) != "minecraft:water" {
                return false;
            }
            l.biome_tag(
                "minecraft:allows_tropical_fish_spawns_at_any_height",
                x,
                y,
                z,
            ) || (y >= l.sea_level() - 13 && y <= l.sea_level())
        }
        S::Armadillo => {
            tag(l, "minecraft:armadillo_spawnable_on", x, y - 1, z) && bright(l, x, y, z)
        }
        S::Bat => {
            if y >= l.world_surface(x, z) || random.next_boolean() {
                return false;
            }
            if raw_brightness(l, x, y, z, l.sky_darken()) > random.next_int_bound(4).unwrap_or(0) {
                return false;
            }
            // The block below read once for its tag and its spawn validity
            // (`mob_rules`' check, with the spawner shortcut kept).
            let below = l.state(x, y - 1, z);
            l.block_tag("minecraft:bats_spawnable_on", &l.facts().get(below).name)
                && (is_spawner(reason) || is_valid_spawn_state(s, l, below))
        }
        S::Blaze | S::Breeze | S::Zoglin => mob_rules(s, l, reason, x, y, z),
        S::Camel => tag(l, "minecraft:camels_spawnable_on", x, y - 1, z) && bright(l, x, y, z),
        S::CamelHusk | S::Husk | S::Parched => {
            monster_rules(s, l, reason, random, x, y, z)
                && (is_spawner(reason) || can_see_sky(l, x, y, z))
        }
        S::Chicken
        | S::Cow
        | S::Donkey
        | S::HappyGhast
        | S::Horse
        | S::Llama
        | S::Mule
        | S::Pig
        | S::Sheep
        | S::Cat
        | S::Panda
        | S::TraderLlama => animal_rules(l, reason, "minecraft:animals_spawnable_on", x, y, z),
        S::Endermite | S::Silverfish => {
            if !mob_rules(s, l, reason, x, y, z) {
                return false;
            }
            is_spawner(reason)
                || !l.player_near(
                    f64::from(x) + 0.5,
                    f64::from(y) + 0.5,
                    f64::from(z) + 0.5,
                    5.0,
                )
        }
        S::IronGolem
        | S::SnowGolem
        | S::Villager
        | S::Phantom
        | S::Shulker
        | S::WanderingTrader => mob_rules(s, l, reason, x, y, z),
        S::Frog => tag(l, "minecraft:frogs_spawnable_on", x, y - 1, z) && bright(l, x, y, z),
        S::Ghast => {
            !l.peaceful()
                && random.next_int_bound(20).unwrap_or(1) == 0
                && mob_rules(s, l, reason, x, y, z)
        }
        S::GlowSquid => {
            y <= l.sea_level() - 33
                && raw_brightness(l, x, y, z, 0) == 0
                && name(l, x, y, z) == "minecraft:water"
        }
        S::Goat => tag(l, "minecraft:goats_spawnable_on", x, y - 1, z) && bright(l, x, y, z),
        S::MagmaCube => !l.peaceful(),
        S::SulfurCube => true,
        S::Mooshroom => {
            tag(l, "minecraft:mooshrooms_spawnable_on", x, y - 1, z) && bright(l, x, y, z)
        }
        S::Nautilus => {
            let sea = l.sea_level();
            y >= sea - 25
                && y <= sea - 5
                && fluid(l, x, y - 1, z) == Fluid::Water
                && name(l, x, y + 1, z) == "minecraft:water"
        }
        S::Ocelot => random.next_int_bound(3).unwrap_or(0) != 0,
        S::Parrot => tag(l, "minecraft:parrots_spawnable_on", x, y - 1, z) && bright(l, x, y, z),
        S::Hoglin | S::Piglin => name(l, x, y - 1, z) != "minecraft:nether_wart_block",
        S::Pillager => l.block_light(x, y, z) <= 8 && mob_rules(s, l, reason, x, y, z),
        S::PolarBear => {
            if l.biome_tag("minecraft:polar_bears_spawn_on_alternate_blocks", x, y, z) {
                bright(l, x, y, z)
                    && tag(
                        l,
                        "minecraft:polar_bears_spawnable_on_alternate",
                        x,
                        y - 1,
                        z,
                    )
            } else {
                animal_rules(l, reason, "minecraft:animals_spawnable_on", x, y, z)
            }
        }
        S::Rabbit => tag(l, "minecraft:rabbits_spawnable_on", x, y - 1, z) && bright(l, x, y, z),
        S::SkeletonHorse => {
            if is_spawner(reason) {
                ignores_light(reason) || bright(l, x, y, z)
            } else {
                animal_rules(l, reason, "minecraft:animals_spawnable_on", x, y, z)
            }
        }
        S::Slime => slime_rules(s, l, reason, random, x, y, z),
        S::Stray | S::Frostbite => {
            // Monster.checkColdVariantSpawnRules: no sky test in the biomes
            // tagged `spawns_cold_variants_underground`; otherwise the powder
            // snow a surface mob may stand under must still see the sky.
            let spawn = monster_rules(s, l, reason, random, x, y, z);
            if l.biome_tag("minecraft:spawns_cold_variants_underground", x, y, z) {
                spawn
            } else {
                let mut sky = y + 1;
                while name(l, x, sky, z) == "minecraft:powder_snow" {
                    sky += 1;
                }
                spawn && (is_spawner(reason) || can_see_sky(l, x, sky - 1, z))
            }
        }
        S::Strider => {
            // Each cell read once: the climb stops at the first non-lava
            // cell, whose state is the air test's.
            let mut up = y + 1;
            loop {
                let state = l.state(x, up, z);
                if l.facts().get(state).fluid != Fluid::Lava {
                    return l.facts().is_air(state);
                }
                up += 1;
            }
        }
        S::Turtle => {
            y < l.sea_level() + 4 && tag(l, "minecraft:sand", x, y - 1, z) && bright(l, x, y, z)
        }
        S::Wolf => tag(l, "minecraft:wolves_spawnable_on", x, y - 1, z) && bright(l, x, y, z),
        S::ZombifiedPiglin => {
            !l.peaceful() && name(l, x, y - 1, z) != "minecraft:nether_wart_block"
        }
        S::Fox => tag(l, "minecraft:foxes_spawnable_on", x, y - 1, z) && bright(l, x, y, z),
        S::Bogged
        | S::CaveSpider
        | S::Creeper
        | S::Enderman
        | S::Giant
        | S::Skeleton
        | S::Spider
        | S::Witch
        | S::Wither
        | S::WitherSkeleton
        | S::Creaking
        | S::Zombie
        | S::ZombieHorse
        | S::ZombieVillager
        | S::Evoker
        | S::Illusioner
        | S::Ravager
        | S::Vex
        | S::Vindicator
        | S::Warden => monster_rules(s, l, reason, random, x, y, z),
        // Types without a SpawnPlacements registration.
        _ => true,
    }
}
/// `Slime.checkSlimeSpawnRules`.
fn slime_rules<L: SpawnLevel>(
    s: Species,
    l: &L,
    reason: Reason,
    random: &mut impl RandomSource,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    if l.peaceful() {
        return false;
    }
    if is_spawner(reason) {
        return mob_rules(s, l, reason, x, y, z);
    }
    if l.biome_tag("minecraft:allows_surface_slime_spawns", x, y, z) && y > 50 && y < 70 {
        let chance = l.surface_slime_chance(x, y, z);
        if random.next_float() < chance
            && raw_brightness(l, x, y, z, l.sky_darken()) <= random.next_int_bound(8).unwrap_or(0)
        {
            return mob_rules(s, l, reason, x, y, z);
        }
    }
    let slime_chunk = slime_chunk_random(x >> 4, z >> 4, l.world_seed(), 987_234_911)
        .next_int_bound(10)
        .unwrap_or(1)
        == 0;
    if random.next_int_bound(10).unwrap_or(1) == 0 && slime_chunk && y < 40 {
        return mob_rules(s, l, reason, x, y, z);
    }
    false
}

impl SpawnLevel for super::MobWorld<'_> {
    fn within_world_border(&self, x: i32, z: i32) -> bool {
        self.border
            .is_none_or(|border| border.is_within_bounds(f64::from(x), f64::from(z), 0.0))
    }
    fn state(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        self.world.block(x, y, z)
    }
    fn facts(&self) -> &BlockFacts {
        self.facts
    }
    fn mob_data(&self) -> &data::MobData {
        self.data
    }
    fn block_tag(&self, tag: &str, block: &str) -> bool {
        self.has_tag(tag, block)
    }
    fn biome_tag(&self, tag: &str, x: i32, y: i32, z: i32) -> bool {
        let Some(biome) = self.world.noise_biome(x, y, z) else {
            return false;
        };
        let biome = &self.biomes.get(biome).name;
        self.data
            .biome_tags
            .get(tag.trim_start_matches('#'))
            .is_some_and(|members| members.contains(biome))
    }
    fn sky_light(&self, x: i32, y: i32, z: i32) -> i32 {
        // Level.getBrightness(SKY): a dimension type without sky light has no sky
        // engine (its dummy listener reads 0); the End has one and reads its chunks.
        if !self.dimension_type.height.has_skylight {
            return 0;
        }
        i32::from(self.world.light(x, y, z) >> 4)
    }
    fn block_light(&self, x: i32, y: i32, z: i32) -> i32 {
        i32::from(self.world.light(x, y, z) & 15)
    }
    fn sky_darken(&self) -> i32 {
        super::MobWorld::sky_darken(self)
    }
    fn thundering(&self) -> bool {
        self.thundering
    }
    fn sea_level(&self) -> i32 {
        self.sea_level
    }
    fn world_surface(&self, x: i32, z: i32) -> i32 {
        self.world.world_surface(x, z, |id| self.facts.is_air(id))
    }
    fn peaceful(&self) -> bool {
        self.difficulty.effective == 0.0
    }
    fn dimension_type(&self) -> &DimensionFacts {
        self.dimension_type
    }
    fn surface_slime_chance(&self, _: i32, _: i32, _: i32) -> f32 {
        // `gameplay/surface_slime_spawn_chance`: the `minecraft:moon` timeline's
        // `MAXIMUM` track, `0.5 * brightness` over a default of 0.0, so 0.0 where
        // the dimension has no moon (the Nether and the End).
        if !self.dimension_type.has_timeline("minecraft:moon") {
            return 0.0;
        }
        0.5 * self.dimension_type.moon_brightness(self.day_time)
    }
    fn world_seed(&self) -> i64 {
        self.world_seed
    }
    fn player_near(&self, x: f64, y: f64, z: f64, distance: f64) -> bool {
        self.selected_player().is_some_and(|p| {
            let d = (p.position.x - x).powi(2)
                + (p.position.y - y).powi(2)
                + (p.position.z - z).powi(2);
            p.alive && !p.creative && !p.spectator && d < distance * distance
        })
    }
}

#[cfg(test)]
mod underwater_sky_tests {
    use super::*;
    use crate::mobs::world::with_built_test_world;
    use horizon_core::random::LegacyRandom;
    use horizon_world::{block_state_properties::BlockProperties, chunk::BlockState};

    fn with_props(
        registry: &horizon_world::registry::BlockRegistry,
        name: &str,
        props: &[(&str, &str)],
    ) -> horizon_world::registry::BlockStateId {
        let mut properties = BlockProperties::new();
        for (key, value) in props {
            properties.insert((*key).to_owned(), (*value).to_owned());
        }
        registry
            .resolve(&BlockState {
                name: format!("minecraft:{name}"),
                properties,
            })
            .unwrap()
    }

    /// `Guardian.checkGuardianSpawnRules`: below sea level the 1-in-20 roll is
    /// skipped when `canSeeSkyFromBelowWater` is false. Kelp (dampening 1, not
    /// `liquid()`) makes it false. A bubble column is `liquid()`, so the scan
    /// continues and the roll is still required.
    #[test]
    #[ignore = "daily"]
    fn kelp_hides_the_sky_from_a_guardian_and_a_bubble_column_does_not() {
        let ran = with_built_test_world(
            &[],
            |world, registry| {
                world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                );
                let water = registry.default_state("minecraft:water").unwrap();
                let kelp = with_props(registry, "kelp", &[("age", "0")]);
                let column = with_props(registry, "bubble_column", &[("drag", "true")]);
                for x in [0, 1] {
                    world.set(x, 49, 0, water).unwrap();
                    world.set(x, 50, 0, water).unwrap();
                }
                world.set(0, 55, 0, kelp).unwrap();
                world.set(1, 55, 0, column).unwrap();
            },
            |w, _| {
                // Sea level in this world is 63, so y=55 sits in the scan.
                assert_eq!(w.sea_level(), 63);
                let mut probe = LegacyRandom::new(1);
                assert_ne!(
                    probe.next_int_bound(20).unwrap(),
                    0,
                    "seed 1 must miss the 1-in-20"
                );
                let mut random = LegacyRandom::new(1);
                assert!(
                    check_spawn_rules(
                        "minecraft:guardian",
                        Species::Guardian,
                        w,
                        Reason::Natural,
                        &mut random,
                        [0, 50, 0]
                    ),
                    "kelp between the guardian and the sea hides the sky"
                );
                let mut random = LegacyRandom::new(1);
                assert!(
                    !check_spawn_rules(
                        "minecraft:guardian",
                        Species::Guardian,
                        w,
                        Reason::Natural,
                        &mut random,
                        [1, 50, 0]
                    ),
                    "a bubble column is liquid(), so the sky still shows"
                );
            },
        );
        // Without the vanilla data under .local/horizon-client the world
        // cannot be built: the test has nothing to check.
        assert!(ran, "vanilla data is missing");
    }
}

#[cfg(test)]
mod light_draw_tests {
    use super::*;
    use crate::mobs::{MobWorld, world::with_built_test_world};
    use horizon_core::random::LegacyRandom;

    /// `Monster.isDarkEnoughToSpawn`: the sky roll draws one bound-32 int, then the
    /// dimension type's light level draws as its provider does (uniform 0..=7 one
    /// bound-8 int, a constant none).
    #[test]
    #[ignore = "daily"]
    fn dark_enough_draws_follow_the_dimension_type_provider() {
        assert!(
            with_built_test_world(
                &[],
                |world, _| {
                    world.chunks.insert(
                        (0, 0),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                    );
                },
                |w, _| {
                    for (type_id, draws) in [
                        ("minecraft:overworld", &[32, 8][..]),
                        ("minecraft:the_nether", &[32][..]),
                        ("minecraft:the_end", &[32][..]),
                    ] {
                        let level = MobWorld {
                            dimension_type: DimensionFacts::vanilla(type_id).unwrap(),
                            ..w.clone()
                        };
                        let mut random = LegacyRandom::new(42);
                        let dark = is_dark_enough(&level, &mut random, 0, 70, 0);
                        let mut expected = LegacyRandom::new(42);
                        let rolls: Vec<i32> = draws
                            .iter()
                            .map(|bound| expected.next_int_bound(*bound).unwrap())
                            .collect();
                        assert_eq!(random.next_int(), expected.next_int(), "{type_id}");
                        let light = level
                            .block_light(0, 70, 0)
                            .max(level.sky_light(0, 70, 0) - level.sky_darken());
                        let test = rolls.get(1).copied().unwrap_or(match type_id {
                            "minecraft:the_nether" => 7,
                            _ => 15,
                        });
                        assert_eq!(
                            dark,
                            rolls[0] >= level.sky_light(0, 70, 0) && light <= test,
                            "{type_id}"
                        );
                    }
                },
            ),
            "vanilla data is missing"
        );
    }

    /// `Level.getBrightness(LightLayer.SKY)`: the End has sky light, so open End
    /// ground reads 15 and fails `isDarkEnoughToSpawn`'s first roll 15 times in
    /// 32; the Nether has no sky engine and reads 0 (#20750).
    #[test]
    #[ignore = "daily"]
    fn end_reads_its_sky_light_and_the_nether_reads_none() {
        assert!(
            with_built_test_world(
                &[],
                |world, _| {
                    world.chunks.insert(
                        (0, 0),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                    );
                },
                |w, _| {
                    let level = |type_id| MobWorld {
                        dimension_type: DimensionFacts::vanilla(type_id).unwrap(),
                        ..w.clone()
                    };
                    let end = level("minecraft:the_end");
                    assert_eq!(end.sky_light(0, 70, 0), 15);
                    assert_eq!(level("minecraft:the_nether").sky_light(0, 70, 0), 0);
                    // Open ground, no block light: only the sky roll decides. Seeds
                    // in a row start alike, so they come from one stream.
                    let mut seeds = LegacyRandom::new(1);
                    let passed = (0..64)
                        .map(|_| seeds.next_long())
                        .filter(|&seed| {
                            let roll = LegacyRandom::new(seed).next_int_bound(32).unwrap();
                            let dark = is_dark_enough(&end, &mut LegacyRandom::new(seed), 0, 70, 0);
                            assert_eq!(dark, roll >= 15, "seed {seed}");
                            dark
                        })
                        .count();
                    assert!(passed < 64, "some rolls fail under the End sky");
                },
            ),
            "vanilla data is missing"
        );
    }
}

/// A mod type's spawn rule (`RegisterSpawnPlacementsEvent`) answers the
/// type's placement and spawn predicate in place of its template species'.
#[cfg(test)]
mod mod_spawn_rule_tests {
    use super::*;
    use crate::blocks::{RenderShape, Sounds, StateFacts};
    use horizon_core::random::LegacyRandom;
    use mod_api::{SpawnLight, SpawnPlacementRule, SpawnPlacementType};
    use std::{cell::RefCell, sync::Arc};

    const AIR: BlockStateId = BlockStateId(0);
    const GRASS: BlockStateId = BlockStateId(1);
    const STONE: BlockStateId = BlockStateId(2);
    const TORCH: BlockStateId = BlockStateId(3);

    fn state(name: &str, full: bool) -> StateFacts {
        let sound: Arc<str> = Arc::from("");
        StateFacts {
            name: Arc::from(name),
            emission: 0,
            dynamic_light: false,
            dampening: 0,
            skylight_down: true,
            shape_occlusion: false,
            can_occlude: full,
            solid_render: full,
            hardness: 1.0,
            requires_tool: false,
            replaceable: !full,
            random_ticks: false,
            block_entity: false,
            render_shape: RenderShape::Model,
            destroy_overlay: true,
            spawn_terrain_particles: true,
            full_collision: full,
            friction: 0.6,
            explosion_resistance: 1.0,
            item: Arc::from(name),
            pick_item: Arc::from(name),
            sounds: Sounds {
                volume: 1.0,
                pitch: 1.0,
                break_sound: sound.clone(),
                step: sound.clone(),
                place: sound.clone(),
                hit: sound.clone(),
                fall: sound,
            },
            fluid: Fluid::None,
            fluid_level: 0,
            fluid_falling: false,
            waterlogged: false,
            random_offset: false,
            outline_offset: false,
            legacy_solid: full,
            sturdy_full: 0,
            classes: Arc::from([]),
            outline: Arc::from([]),
            outline_edges: Arc::from([]),
            map_color: 0,
        }
    }

    /// A flat world: grass at y 0, stone at x 5 up to y 1, air above. Light,
    /// the biome and the answer the hook gives are the test's to set.
    struct Flat {
        facts: BlockFacts,
        data: data::MobData,
        sky: i32,
        block: i32,
        /// The biome tags the spot's biome is in.
        biome_tags: Vec<&'static str>,
        /// What the hook is told the rule answered, and what it answers.
        heard: RefCell<Vec<bool>>,
        hook: Option<bool>,
        peaceful: bool,
        peaceful_overrides: std::collections::HashMap<String, bool>,
    }
    impl Flat {
        fn new(rules: &[(&str, SpawnPlacementRule)]) -> Self {
            let facts = BlockFacts {
                states: vec![
                    state("minecraft:air", false),
                    state("minecraft:grass_block", true),
                    state("minecraft:stone", true),
                    state("minecraft:redstone_torch", false),
                ]
                .into(),
                contacts: Default::default(),
                air: AIR,
                woods: Default::default(),
                sign_texts: Default::default(),
                experience: Default::default(),
            };
            let mut data = data::MobData::fallback(&facts);
            for (id, rule) in rules {
                data.register_mod_spawn(id, rule);
            }
            Self {
                facts,
                data,
                sky: 15,
                block: 0,
                biome_tags: vec!["test:haunted"],
                heard: RefCell::default(),
                hook: None,
                peaceful: false,
                peaceful_overrides: Default::default(),
            }
        }
        /// `SpawnPlacements.checkSpawnRules` for a type of the zombie species.
        fn check(&self, entity: &str, reason: Reason, at: [i32; 3]) -> bool {
            check_spawn_rules(
                entity,
                Species::Zombie,
                self,
                reason,
                &mut LegacyRandom::new(7),
                at,
            )
        }
    }
    impl SpawnLevel for Flat {
        fn state(&self, x: i32, y: i32, _: i32) -> BlockStateId {
            match (x, y) {
                (9, _) => TORCH,
                (5, ..=1) => STONE,
                (_, 0) => GRASS,
                _ => AIR,
            }
        }
        fn facts(&self) -> &BlockFacts {
            &self.facts
        }
        fn mob_data(&self) -> &data::MobData {
            &self.data
        }
        fn block_tag(&self, tag: &str, block: &str) -> bool {
            (tag == "test:ghoul_ground" && block == "minecraft:grass_block")
                // The torch is in the fire tag so a fire-immune species reaches
                // the slow path's last checks (see the signal-source test).
                || (tag == "minecraft:fire" && block == "minecraft:redstone_torch")
        }
        fn biome_tag(&self, tag: &str, _: i32, _: i32, _: i32) -> bool {
            self.biome_tags.contains(&tag)
        }
        fn sky_light(&self, _: i32, _: i32, _: i32) -> i32 {
            self.sky
        }
        fn block_light(&self, _: i32, _: i32, _: i32) -> i32 {
            self.block
        }
        fn sky_darken(&self) -> i32 {
            0
        }
        fn thundering(&self) -> bool {
            false
        }
        fn sea_level(&self) -> i32 {
            63
        }
        fn world_surface(&self, _: i32, _: i32) -> i32 {
            1
        }
        fn peaceful(&self) -> bool {
            self.peaceful
        }
        fn allowed_in_peaceful(&self, entity: &str, s: Species) -> bool {
            self.peaceful_overrides
                .get(entity)
                .copied()
                .unwrap_or_else(|| allowed_in_peaceful(s))
        }
        fn dimension_type(&self) -> &DimensionFacts {
            DimensionFacts::vanilla("minecraft:overworld").unwrap()
        }
        fn surface_slime_chance(&self, _: i32, _: i32, _: i32) -> f32 {
            0.0
        }
        fn world_seed(&self) -> i64 {
            0
        }
        fn player_near(&self, _: f64, _: f64, _: f64, _: f64) -> bool {
            false
        }
        fn placement_check(&self, _: &str, _: Reason, _: [i32; 3], vanilla: bool) -> bool {
            self.heard.borrow_mut().push(vanilla);
            self.hook.unwrap_or(vanilla)
        }
    }

    fn rule(light: SpawnLight) -> SpawnPlacementRule {
        SpawnPlacementRule {
            placement: SpawnPlacementType::OnGround,
            heightmap: mod_api::Heightmap::OceanFloor,
            spawnable_on: Some("test:ghoul_ground".to_owned()),
            light,
            biome_tag: Some("test:haunted".to_owned()),
        }
    }

    /// Ground, biome and light each refuse on their own, and the rule's
    /// light replaces the template's: a zombie needs the dark, the ghoul
    /// that declared `Bright` spawns in daylight on the same spot.
    #[test]
    fn the_rule_checks_ground_biome_and_light_in_place_of_the_templates_predicate() {
        let mut level = Flat::new(&[("ruby:ghoul", rule(SpawnLight::Bright))]);
        let on_grass = [0, 1, 0];
        assert!(level.check("ruby:ghoul", Reason::Natural, on_grass));
        assert!(
            !level.check("minecraft:zombie", Reason::Natural, on_grass),
            "the vanilla zombie still needs the dark"
        );
        // The block below, stone, is not in the ground tag.
        assert!(!level.check("ruby:ghoul", Reason::Natural, [5, 2, 0]));
        // The biome is not in the tag.
        level.biome_tags.clear();
        assert!(!level.check("ruby:ghoul", Reason::Natural, on_grass));
        level.biome_tags.push("test:haunted");
        // Light 8 is not above 8; a trial spawner ignores light.
        level.sky = 8;
        assert!(!level.check("ruby:ghoul", Reason::Natural, on_grass));
        assert!(level.check("ruby:ghoul", Reason::TrialSpawner, on_grass));
        level.sky = 9;
        assert!(level.check("ruby:ghoul", Reason::Natural, on_grass));
    }

    #[test]
    fn a_dark_rule_needs_the_dark_a_monster_needs() {
        let mut level = Flat::new(&[("ruby:ghoul", rule(SpawnLight::Dark))]);
        let on_grass = [0, 1, 0];
        level.sky = 0;
        assert!(level.check("ruby:ghoul", Reason::Natural, on_grass));
        level.block = 15;
        assert!(!level.check("ruby:ghoul", Reason::Natural, on_grass));
        level.sky = 15;
        level.block = 0;
        assert!(!level.check("ruby:ghoul", Reason::Natural, on_grass));
    }

    /// `mob_spawn_placement_check` still runs after the rule and is told its
    /// answer as `default_result`; it may overturn it either way.
    #[test]
    fn the_per_check_hook_hears_the_rules_answer() {
        let mut level = Flat::new(&[("ruby:ghoul", rule(SpawnLight::Bright))]);
        level.hook = Some(true);
        assert!(level.check("ruby:ghoul", Reason::Natural, [5, 2, 0]));
        level.hook = Some(false);
        assert!(!level.check("ruby:ghoul", Reason::Natural, [0, 1, 0]));
        assert_eq!(*level.heard.borrow(), [false, true]);
    }

    #[test]
    fn a_declared_placement_type_and_heightmap_replace_the_species_ones() {
        let anywhere = SpawnPlacementRule {
            placement: SpawnPlacementType::NoRestrictions,
            spawnable_on: None,
            biome_tag: None,
            ..rule(SpawnLight::Any)
        };
        let level = Flat::new(&[("ruby:floater", anywhere)]);
        // Mid-air with nothing below: no restrictions allows it, a zombie's
        // `ON_GROUND` does not, and the same type on grass is fine.
        assert!(is_spawn_position_ok(
            "ruby:floater",
            Species::Zombie,
            &level,
            3,
            10,
            0
        ));
        assert!(!is_spawn_position_ok(
            "ruby:undeclared",
            Species::Zombie,
            &level,
            3,
            10,
            0
        ));
        assert!(is_spawn_position_ok(
            "ruby:undeclared",
            Species::Zombie,
            &level,
            0,
            1,
            0
        ));
        assert_eq!(level.data.heightmap("ruby:floater"), "OCEAN_FLOOR");
        assert_eq!(
            level.data.heightmap("ruby:undeclared"),
            "MOTION_BLOCKING_NO_LEAVES"
        );
    }

    #[test]
    fn spawn_state_valid_handles_leaves_ice_magma_and_species_lookup() {
        assert!(spawn_state_valid(
            Species::Zombie,
            "minecraft:stone",
            data::VALID_SPAWN
        ));
        assert!(!spawn_state_valid(
            Species::Zombie,
            "minecraft:stone_slab",
            0
        ));
        // Leaves admit ocelots and parrots, not zombies.
        assert!(spawn_state_valid(
            Species::Ocelot,
            "minecraft:oak_leaves",
            data::VALID_SPAWN_LEAVES
        ));
        assert!(spawn_state_valid(
            Species::Parrot,
            "minecraft:oak_leaves",
            data::VALID_SPAWN_LEAVES
        ));
        assert!(!spawn_state_valid(
            Species::Zombie,
            "minecraft:oak_leaves",
            data::VALID_SPAWN_LEAVES
        ));
        // Ice admits polar bears, not zombies.
        assert!(spawn_state_valid(
            Species::PolarBear,
            "minecraft:ice",
            data::VALID_SPAWN_ICE
        ));
        assert!(!spawn_state_valid(
            Species::Zombie,
            "minecraft:ice",
            data::VALID_SPAWN_ICE
        ));
        // Magma blocks admit only fire-immune species.
        assert!(spawn_state_valid(
            Species::Blaze,
            "minecraft:magma_block",
            data::VALID_SPAWN
        ));
        assert!(!spawn_state_valid(
            Species::Zombie,
            "minecraft:magma_block",
            data::VALID_SPAWN
        ));
        // Species lookup resolves vanilla mob ids and rejects non-mob ids.
        assert_eq!(
            species_of_vanilla_id("minecraft:zombie"),
            Some(Species::Zombie)
        );
        assert_eq!(
            species_of_vanilla_id("minecraft:polar_bear"),
            Some(Species::PolarBear)
        );
        assert_eq!(species_of_vanilla_id("minecraft:arrow"), None);
        assert_eq!(species_of_vanilla_id("zombie"), None);
    }

    /// `NaturalSpawner.isValidEmptySpawnBlock` also rejects a signal source.
    /// The torch cell carries the export's encoding (the signal bit set, the
    /// zombie's empty-spawn bit clear) and, in this fixture, the fire tag, so
    /// the slow path reaches its last checks for a fire-immune blaze: only
    /// the signal-source conjunct refuses it. Plain air is accepted.
    #[test]
    fn a_lit_torch_cell_is_not_an_empty_spawn_but_air_is() {
        let mut level = Flat::new(&[]);
        let torch = &mut level.data.states[TORCH.0 as usize];
        torch.flags = (torch.flags & !data::VALID_EMPTY_SPAWN) | data::SIGNAL_SOURCE;
        assert!(!is_valid_empty_spawn(Species::Blaze, &level, 9, 2, 0));
        assert!(is_valid_empty_spawn(Species::Blaze, &level, 0, 2, 0));
    }

    #[test]
    fn allowed_in_peaceful_overrides_species_and_short_circuits_placement_predicate() {
        let mut level = Flat::new(&[
            ("ruby:friendly_zombie", rule(SpawnLight::Bright)),
            ("ruby:evil_pig", rule(SpawnLight::Bright)),
        ]);
        level.peaceful = true;
        level
            .peaceful_overrides
            .insert("ruby:friendly_zombie".into(), true);
        level
            .peaceful_overrides
            .insert("ruby:evil_pig".into(), false);
        // Hostile template overridden to allowed_in_peaceful: true passes in Peaceful.
        assert!(check_spawn_rules(
            "ruby:friendly_zombie",
            Species::Zombie,
            &level,
            Reason::Natural,
            &mut LegacyRandom::new(7),
            [0, 1, 0],
        ));
        assert_eq!(level.heard.borrow().len(), 1);
        // Peaceful template overridden to allowed_in_peaceful: false is refused before
        // running its placement predicate or invoking the placement check hook.
        assert!(!check_spawn_rules(
            "ruby:evil_pig",
            Species::Pig,
            &level,
            Reason::Natural,
            &mut LegacyRandom::new(7),
            [0, 1, 0],
        ));
        assert_eq!(
            level.heard.borrow().len(),
            1,
            "disallowed type must not evaluate placement hook"
        );
    }

    #[test]
    fn cold_variants_skip_sky_check_in_underground_tag() {
        let mut level = Flat::new(&[]);
        level.sky = 0;
        let on_grass = [0, 1, 0];
        for (entity, species) in [
            ("minecraft:stray", Species::Stray),
            ("minecraft:frostbite", Species::Frostbite),
        ] {
            level.biome_tags = vec!["minecraft:spawns_cold_variants_underground"];
            assert!(
                check_spawn_rules(
                    entity,
                    species,
                    &level,
                    Reason::Natural,
                    &mut LegacyRandom::new(7),
                    on_grass,
                ),
                "{entity} should spawn with sky=0 in #spawns_cold_variants_underground"
            );
            level.biome_tags.clear();
            assert!(
                !check_spawn_rules(
                    entity,
                    species,
                    &level,
                    Reason::Natural,
                    &mut LegacyRandom::new(7),
                    on_grass,
                ),
                "{entity} should require sky outside #spawns_cold_variants_underground"
            );
        }
    }
}
