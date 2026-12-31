//! `Mob.finalizeSpawn` and its overrides, for every spawn path (natural
//! spawning, chunk generation, spawners, trial spawners, spawn eggs,
//! commands, structures, patrols, raids, jockeys, conversions...).
//!
//! Every draw vanilla takes from `level.getRandom()` comes from the random
//! the caller passes (the level's random for a running level, the region's
//! for chunk generation); the few that come from the entity's own random
//! (`Zombie.handleAttributes`, `Piglin.createSpawnWeapon`, salmon sizes) come
//! from `Mob::random`. The order of the draws follows vanilla's class chain:
//! each species runs its own part before or after its superclass as vanilla
//! does. Jockeys a mob brings (`EntityType.create` inside finalizeSpawn) are
//! made through [`FinalizeLevel::create`], finalized with the same random and
//! returned in [`Ctx::created`].
//!
//! Variant state kept in [`super::Extra`]: `variant` is the registry or enum
//! index of the species' variant (cat, wolf, frog, farm animals by climate,
//! zombie nautilus, horse, llama, fox, rabbit, parrot, axolotl, salmon,
//! tropical fish pattern, panda main gene, villager type), `variant2` the
//! second part (horse markings, llama strength, panda hidden gene, tropical
//! fish base colour), `variant3` the tropical fish pattern colour, and
//! `sound_variant` the index in the species' sound variant registry.
use super::{
    Mob, MobWorld, Species, equip, farm::Climate, gear, spawn_rules::Reason,
    spawning::LocalDifficulty,
};
use crate::{enchant::Enchantments, items::Items};
use horizon_core::equipment_slot::EquipmentSlot;
use horizon_core::{geometry::Aabb, random::RandomSource};
use mod_api::NamedSlotGroup;
use serde_json::Value;
use std::{path::Path, sync::Arc};

mod attribute_load;
pub(crate) use attribute_load::{apply_modifier, refresh_resident_modifiers, resume_attributes};

mod attributes;
mod equipment;
mod lifecycle;
mod species;
mod variants;

#[cfg(test)]
use attributes::effect_modifiers;
pub use attributes::{
    add_effect_modifiers, add_modifier, add_transient_modifier, base_value, base_value_with,
    clear_base, command_attr, default_value, effect_speed_factor, equipment_modifiers,
    has_effect_modifier, has_modifier, has_transient_modifier, health_boost_changed,
    loaded_max_health, made_at_load, made_base, mark_max_absorption_dirty, max_health, mob_spawn,
    modifier_amount, refresh_dirty_absorption, refresh_dirty_attributes, remove_effect_modifiers,
    remove_modifier, set_base, takes_effect_modifier, transient, value, value_with,
    value_with_gear, zombie_attributes,
};
use attributes::{age_attack_damage, operation, refresh};
use equipment::SADDLE;
pub use equipment::{
    CHEST, FEET, HEAD, LEGS, MAINHAND, OFFHAND, SLOT_NAMES, equip_stack, equipment_stack,
    gear_slot, guarantee_equipped_drop, halloween_date, halloween_head, is_halloween, item,
    item_stack, set_drop_chance, set_item, set_item_stack, set_slot_damage, set_slot_enchantments,
    slot_enchantments, stored_drop_chance, stored_stack, worn_equipment,
};
pub use lifecycle::{
    NON_AGEABLE_BABY, ageable, allowed_in_peaceful, baby_start_age, goat_spawn, set_age, set_baby,
    spawn_egg_is_for, spawn_egg_offspring, zombie_egg_pick_up_loot,
};
use lifecycle::{age_boundary_reached, raider, skeleton, zombie};
pub use species::{finalize, goat_init_memories, panda_gene, panda_variant};
use species::{set_memory, sulfur_size};
use variants::add_variant_entry;
#[cfg(test)]
use variants::picked_sound_index;
pub use variants::{
    BIOME_VILLAGER_TYPES, add_sound_index, add_variant, find_variant_index, random_sound_variant,
    saves_variant_name, sound_index, sound_name, sound_variants, species_variant_component,
    variant_component, variant_index, variant_look, variant_name, variant_sound, villager_type,
    world_sound_index, world_variant_index,
};

/// What a level's finalizeSpawn event decided for a mob another mob's
/// finalizeSpawn created: the rider is dropped, added without its own rolls,
/// or finalized. Vanilla fires the event for every `finalizeSpawn` call,
/// riders included.
#[derive(Debug, PartialEq)]
pub enum SpawnEvent {
    Cancelled,
    Skip,
    Finalize,
}

/// The level as finalizeSpawn reads it.
pub trait FinalizeLevel {
    /// The owning world's immutable builtin generation (vanilla for bare fixtures).
    fn mob_maps(&self) -> &crate::neoforge_mob_maps::NeoForgeMobMaps {
        crate::neoforge_mob_maps::NeoForgeMobMaps::vanilla()
    }
    /// The biome id at a block.
    fn biome(&self, pos: [i32; 3]) -> String;
    /// The biome at a block is in a biome tag (`minecraft:...`).
    fn biome_tag(&self, tag: &str, pos: [i32; 3]) -> bool;
    /// The structures with a piece at a block.
    fn structures_with_piece_at(&self, pos: [i32; 3]) -> Vec<String>;
    /// `EnvironmentAttributes.MOON_PHASE` at a block (0 full moon to 7).
    fn moon_phase(&self, pos: [i32; 3]) -> usize;
    /// `ServerLevel.isSpawningMonsters`.
    fn spawning_monsters(&self) -> bool;
    /// `CollisionGetter.noCollision(AABB)`.
    fn no_collision(&self, bounds: Aabb) -> bool;
    /// The first chicken (in entity order) whose box meets `bounds` and
    /// that is not being ridden (`Zombie.finalizeSpawn`'s chicken jockeys).
    fn free_chicken(&self, bounds: Aabb) -> Option<u32>;
    /// A chicken found by `free_chicken` carries the zombie `rider`
    /// (`setChickenJockey(true)` and `startRiding`).
    fn ride_chicken(&mut self, chicken: u32, rider: u32);
    /// `getGameTime`.
    fn game_time(&self) -> i64;
    /// `SpecialDates.isHalloween`.
    fn halloween(&self) -> bool;
    /// `EntityType.create(level, reason)`: a new mob of a type (an id and an
    /// own random from the caller), or None where it cannot exist (monsters
    /// in peaceful).
    fn create(&mut self, kind: &str, reason: Reason) -> Option<Mob>;
    /// Fires the level's finalizeSpawn event for a mob another mob's
    /// finalizeSpawn creates (`ZombieHorse`'s zombie, a chicken jockey).
    /// The default finalizes: a level without the event keeps vanilla's flow.
    fn spawn_event(&mut self, _: &mut Mob, _: Reason) -> SpawnEvent {
        SpawnEvent::Finalize
    }
    /// What finalizeSpawn needs besides the level: the variant registries,
    /// enchantments and items the level owns.
    fn spawn_data(&self) -> SpawnData<'_>;
}

/// `AgeableMob.AgeableMobGroupData`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ageable {
    pub size: i32,
    pub should_spawn_baby: bool,
    pub baby_chance: f32,
}
impl Ageable {
    pub fn new(should_spawn_baby: bool, baby_chance: f32) -> Self {
        Self {
            size: 0,
            should_spawn_baby,
            baby_chance,
        }
    }
    /// `AgeableMobGroupData(boolean)`.
    pub fn babies(should_spawn_baby: bool) -> Self {
        Self::new(should_spawn_baby, 0.05)
    }
    /// `AgeableMobGroupData(float)`.
    pub fn chance(baby_chance: f32) -> Self {
        Self::new(true, baby_chance)
    }
}
/// `SpawnGroupData`: what the mobs of a pack share.
#[derive(Clone, Debug, PartialEq)]
pub enum Group {
    Ageable(Ageable),
    /// `Zombie.ZombieGroupData`, and `Husk.HuskGroupData` with `tried_camel`.
    Zombie {
        baby: bool,
        jockey: bool,
        husk: Option<bool>,
    },
    /// `Spider.SpiderEffectsGroupData`.
    Spider(Option<&'static str>),
    Horse(Ageable, u8),
    Llama(Ageable, u8),
    Fox(Ageable, u8),
    Rabbit(Ageable, u8),
    Axolotl(Ageable, [u8; 2]),
    Wolf(Ageable, u8),
    /// `AbstractSchoolingFish.SchoolSpawnGroupData` (the leader's id), and
    /// `TropicalFishGroupData` with its variant.
    School(u32, Option<(u8, u8, u8)>),
}
impl Group {
    fn ageable(&mut self) -> Option<&mut Ageable> {
        match self {
            Self::Ageable(a)
            | Self::Horse(a, _)
            | Self::Llama(a, _)
            | Self::Fox(a, _)
            | Self::Rabbit(a, _)
            | Self::Axolotl(a, _)
            | Self::Wolf(a, _) => Some(a),
            _ => None,
        }
    }
}

/// A variant registry entry's spawn conditions (`SpawnPrioritySelectors`).
#[derive(Clone, Debug)]
enum Condition {
    Biome(Vec<String>),
    Structure(Vec<String>),
    Moon(Option<f64>, Option<f64>),
}
#[derive(Clone, Debug)]
pub struct VariantRegistry {
    /// Entry names in registry order (sorted by id).
    pub names: Vec<String>,
    selectors: Vec<(usize, Option<Condition>, i32)>,
}
impl VariantRegistry {
    /// One registry's entries (`pack_variants::entries`: id and file, in
    /// registration order) with their `spawn_conditions`.
    fn from_entries(
        entries: &[(String, Value)],
        structure_tags: &dyn Fn(&str) -> Vec<String>,
    ) -> Self {
        let names = entries
            .iter()
            .map(|(id, _)| super::pack_variants::short(id).to_owned())
            .collect();
        let mut selectors = Vec::new();
        for (i, (_, v)) in entries.iter().enumerate() {
            for s in v["spawn_conditions"].as_array().into_iter().flatten() {
                let priority = s["priority"].as_i64().unwrap_or(0) as i32;
                let c = &s["condition"];
                let list = |v: &Value| -> Vec<String> {
                    match v {
                        Value::String(s) => vec![s.clone()],
                        Value::Array(a) => a
                            .iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect(),
                        _ => Vec::new(),
                    }
                };
                let condition = match c["type"].as_str() {
                    Some("minecraft:biome") => Some(Condition::Biome(list(&c["biomes"]))),
                    Some("minecraft:structure") => Some(Condition::Structure(
                        list(&c["structures"])
                            .into_iter()
                            .flat_map(|s| match s.strip_prefix('#') {
                                Some(tag) => structure_tags(tag),
                                None => vec![s],
                            })
                            .collect(),
                    )),
                    Some("minecraft:moon_brightness") => {
                        let r = &c["range"];
                        Some(match r.as_f64() {
                            Some(x) => Condition::Moon(Some(x), Some(x)),
                            None => Condition::Moon(r["min"].as_f64(), r["max"].as_f64()),
                        })
                    }
                    _ => None,
                };
                selectors.push((i, condition, priority));
            }
        }
        // Highest priority first, once at load: `select` reads them in this
        // order for every spawn instead of sorting on every call.
        selectors.sort_by_key(|s| std::cmp::Reverse(s.2));
        Self { names, selectors }
    }
    pub fn index(&self, name: &str) -> Option<usize> {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        self.names.iter().position(|n| n == name)
    }
    /// `VariantUtils.selectVariantToSpawn`: the entries of the highest
    /// priority whose condition holds, one of them at random.
    pub fn select<L: FinalizeLevel + ?Sized>(
        &self,
        level: &L,
        pos: [i32; 3],
        random: &mut impl RandomSource,
    ) -> Option<usize> {
        // The selectors are stored highest priority first (see `load`), so
        // the entries at the highest priority whose condition holds collect
        // in the same order this always picked from. A registry's list is a
        // handful long, so the picks stay in a stack buffer unless a data
        // pack's list outgrows it.
        let mut highest = i32::MIN;
        let mut buf = [0usize; 16];
        let mut spill: Vec<usize> = Vec::new();
        let mut len = 0usize;
        for (entry, condition, priority) in &self.selectors {
            if *priority < highest {
                continue;
            }
            let ok = match condition {
                None => true,
                Some(Condition::Biome(list)) => list.iter().any(|b| match b.strip_prefix('#') {
                    Some(tag) => level.biome_tag(tag, pos),
                    None => level.biome(pos) == *b,
                }),
                Some(Condition::Structure(list)) => {
                    let here = level.structures_with_piece_at(pos);
                    here.iter().any(|s| list.contains(s))
                }
                Some(Condition::Moon(min, max)) => {
                    let b = f64::from(super::spawning::MOON_BRIGHTNESS[level.moon_phase(pos) & 7]);
                    min.is_none_or(|m| b >= m) && max.is_none_or(|m| b <= m)
                }
            };
            if ok {
                highest = *priority;
                if len < buf.len() && spill.is_empty() {
                    buf[len] = *entry;
                } else {
                    if spill.is_empty() {
                        spill.extend_from_slice(&buf[..len]);
                    }
                    spill.push(*entry);
                }
                len += 1;
            }
        }
        if len == 0 {
            return None;
        }
        let pick = random.next_int_bound(len as i32).unwrap_or(0) as usize;
        Some(if spill.is_empty() {
            buf[pick]
        } else {
            spill[pick]
        })
    }
    /// `Registry.getRandom`: any entry.
    pub fn random(&self, random: &mut impl RandomSource) -> usize {
        if self.names.is_empty() {
            return 0;
        }
        random.next_int_bound(self.names.len() as i32).unwrap_or(0) as usize
    }
}

/// The registries finalizeSpawn reads.
pub struct SpawnRegistries {
    pub pig: VariantRegistry,
    pub cow: VariantRegistry,
    pub chicken: VariantRegistry,
    pub cat: VariantRegistry,
    pub wolf: VariantRegistry,
    pub frog: VariantRegistry,
    pub zombie_nautilus: VariantRegistry,
    pub pig_sound: VariantRegistry,
    pub cow_sound: VariantRegistry,
    pub chicken_sound: VariantRegistry,
    pub cat_sound: VariantRegistry,
    pub wolf_sound: VariantRegistry,
    /// The sound variant registries with the sound sets packs and mods give
    /// ([`SpawnRegistries::install_sounds`]).
    sound_sets: Vec<(&'static str, super::pack_variants::SoundRegistry)>,
    /// Each registry's entry names, which a saved name must be among
    /// ([`SpawnRegistries::install_sounds`]).
    world_names: Vec<(&'static str, std::collections::HashSet<String>)>,
    /// The world's `worldgen/biome` tags with its packs' over the game's own
    /// (`TagLoader.loadTagsForExistingRegistries`), by tag id: a variant's
    /// `#tag` biome condition reads these, as the server's tags read. The
    /// variant entries themselves freeze when the server starts, but a
    /// `/reload` rebuilds the tags, so they sit behind a lock the reload
    /// refreshes ([`SpawnRegistries::refresh_biome_tags`]); every holder of
    /// this `Arc` (the game's finalizers, the structures') sees the refresh.
    biome_tags:
        std::sync::RwLock<std::collections::HashMap<String, std::collections::HashSet<String>>>,
}
impl SpawnRegistries {
    /// The variant registries of a resources directory alone (every namespace
    /// of `data/<ns>/<registry>/`), as a world without data packs has them.
    pub fn load(root: &Path) -> Self {
        let tags = crate::items::load_tags(
            root,
            "worldgen/structure",
            &horizon_world::loot::PackOverlay::NONE,
        )
        .unwrap_or_default();
        let biome_tags = crate::items::load_tags(
            root,
            "worldgen/biome",
            &horizon_world::loot::PackOverlay::NONE,
        )
        .unwrap_or_default();
        Self::load_with(
            root,
            &horizon_world::loot::PackOverlay::NONE,
            &tags,
            &biome_tags,
        )
    }
    /// `RegistryDataLoader.WORLDGEN_REGISTRIES`' variant registries of a world:
    /// the resource root's entries with the world's packs' over them (a pack's
    /// entry is added, and the same id in a higher pack replaces the game's).
    /// `structure_tags` are the world's structure tags, which a `structure`
    /// spawn condition's `#tag` names, and `biome_tags` its biome tags, which
    /// a `biome` condition's `#tag` names ([`SpawnRegistries::biome_has`]).
    /// Each entry beyond the game's own gets the index its mobs keep
    /// (`pack_variants::add`).
    pub fn load_with(
        root: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        structure_tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
        biome_tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
    ) -> Self {
        let structure_tag = |tag: &str| -> Vec<String> {
            let id = super::pack_variants::qualified(tag);
            let mut members: Vec<String> = structure_tags
                .get(&id)
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            members.sort();
            members
        };
        let mut sound_sets = Vec::new();
        let mut world_names: Vec<(&'static str, std::collections::HashSet<String>)> = Vec::new();
        let mut r = |dir: &'static str| {
            let entries = super::pack_variants::entries(root, dir, overlay);
            world_names.push((
                dir,
                entries
                    .iter()
                    .map(|(id, _)| super::pack_variants::short(id).to_owned())
                    .collect(),
            ));
            let mut sounds = std::collections::HashMap::new();
            for (id, value) in &entries {
                add_variant_entry(dir, id);
                // Every winning entry file's sounds, the game's own included:
                // a mod may replace a game file in the resource root, and the
                // game's files name the sounds derived from the entry's name.
                if dir.ends_with("_sound_variant") {
                    sounds.insert(
                        super::pack_variants::short(id).to_owned(),
                        super::pack_variants::SoundSet::from_json(value),
                    );
                }
            }
            if dir.ends_with("_sound_variant") {
                let names = entries
                    .iter()
                    .map(|(id, _)| super::pack_variants::short(id).to_owned())
                    .collect();
                sound_sets.push((
                    dir,
                    super::pack_variants::SoundRegistry {
                        names,
                        sets: sounds,
                    },
                ));
            }
            VariantRegistry::from_entries(&entries, &structure_tag)
        };
        Self {
            pig: r("pig_variant"),
            cow: r("cow_variant"),
            chicken: r("chicken_variant"),
            cat: r("cat_variant"),
            wolf: r("wolf_variant"),
            frog: r("frog_variant"),
            zombie_nautilus: r("zombie_nautilus_variant"),
            pig_sound: r("pig_sound_variant"),
            cow_sound: r("cow_sound_variant"),
            chicken_sound: r("chicken_sound_variant"),
            cat_sound: r("cat_sound_variant"),
            wolf_sound: r("wolf_sound_variant"),
            sound_sets,
            world_names,
            biome_tags: std::sync::RwLock::new(biome_tags.clone()),
        }
    }
    /// Makes this world's sound variants the ones mobs play and breed: the
    /// sound sets a pack or a mod gave (`variant_sound`) and the registries'
    /// entries ([`random_sound_variant`]). Also makes its entry names the ones a
    /// save may name ([`world_variant_index`]). The open world's server calls it.
    pub fn install_sounds(&self) {
        for (dir, sounds) in &self.sound_sets {
            super::pack_variants::install_sound_registry(dir, sounds.clone());
        }
        for (dir, names) in &self.world_names {
            super::pack_variants::install_world_names(dir, names.clone());
        }
    }
    /// Whether `biome` is in the world's `worldgen/biome` tag `tag` (a
    /// condition's `#tag`, with or without its namespace): Some when the
    /// world's tags define the tag, None when they don't, so a caller with
    /// its own tag table keeps the fall-back.
    pub fn biome_has(&self, tag: &str, biome: &str) -> Option<bool> {
        self.biome_tags
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&super::pack_variants::qualified(tag))
            .map(|members| members.contains(biome))
    }
    /// Replaces the biome tags with a reload's (`/reload` keeps the variant
    /// entries but rebuilds `WorldTables.pack_tags`): spawn finalization then
    /// reads the packs' current membership, structure finalizers included,
    /// since they hold this same registries value.
    pub fn refresh_biome_tags(
        &self,
        biome_tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
    ) {
        *self
            .biome_tags
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = biome_tags.clone();
    }
}

/// What finalizeSpawn needs besides the level: registries, enchantments.
pub struct SpawnData<'a> {
    pub registries: &'a SpawnRegistries,
    pub enchantments: &'a Enchantments,
    pub items: &'a Items,
    /// `EntityTypes.CAMEL_HUSK` dimensions (width, height).
    pub camel_husk_size: (f32, f32),
}

/// A finalizeSpawn call and the entities it made.
pub struct Ctx<'a, L: FinalizeLevel + ?Sized, R: RandomSource> {
    pub level: &'a mut L,
    pub random: &'a mut R,
    pub difficulty: LocalDifficulty,
    /// Jockeys and mounts made along the way, finalized, with their riding
    /// links set (`Extra::mount` / `Extra::rider`).
    pub created: Vec<Mob>,
    /// The rider as it was when its new chicken was added to the level, before
    /// its equipment and attributes: what a generated chunk keeps of it
    /// (`ProtoChunk.addEntity` saves the chicken with its passenger then).
    pub jockey_rider: Option<Mob>,
}

#[cfg(test)]
#[path = "finalize_load_tests.rs"]
mod load_tests;
/// The attributes finalizeSpawn changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attr {
    MaxHealth,
    MovementSpeed,
    FollowRange,
    AttackDamage,
    KnockbackResistance,
    SpawnReinforcements,
    JumpStrength,
    Armor,
    BurningTime,
    /// `Attributes.FLYING_SPEED`: what `FlyingMoveControl` flies at.
    FlyingSpeed,
}
impl Attr {
    pub const ALL: [Self; 10] = [
        Self::MaxHealth,
        Self::MovementSpeed,
        Self::FollowRange,
        Self::AttackDamage,
        Self::KnockbackResistance,
        Self::SpawnReinforcements,
        Self::JumpStrength,
        Self::Armor,
        Self::BurningTime,
        Self::FlyingSpeed,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::MaxHealth => "max_health",
            Self::MovementSpeed => "movement_speed",
            Self::FollowRange => "follow_range",
            Self::AttackDamage => "attack_damage",
            Self::KnockbackResistance => "knockback_resistance",
            Self::SpawnReinforcements => "spawn_reinforcements",
            Self::JumpStrength => "jump_strength",
            Self::Armor => "armor",
            Self::BurningTime => "burning_time",
            Self::FlyingSpeed => "flying_speed",
        }
    }
    /// The attribute's registry id (`minecraft:` and its name), without
    /// building it: mob ticks and entity tracking ask for every mob.
    pub fn id(self) -> &'static str {
        match self {
            Self::MaxHealth => "minecraft:max_health",
            Self::MovementSpeed => "minecraft:movement_speed",
            Self::FollowRange => "minecraft:follow_range",
            Self::AttackDamage => "minecraft:attack_damage",
            Self::KnockbackResistance => "minecraft:knockback_resistance",
            Self::SpawnReinforcements => "minecraft:spawn_reinforcements",
            Self::JumpStrength => "minecraft:jump_strength",
            Self::Armor => "minecraft:armor",
            Self::BurningTime => "minecraft:burning_time",
            Self::FlyingSpeed => "minecraft:flying_speed",
        }
    }
}
/// The definition of each [`Attr`] and of `max_absorption`
/// (`RangedAttribute`'s default and bounds), read once from the attribute
/// catalog when the mob types load: what a mob's own attribute record
/// sanitizes its values with, as `AttributeInstance` does. A type built
/// without a catalog (a test fixture, the player's render type) has none,
/// and its values are not clamped.
#[derive(Clone, Copy, Debug, Default)]
pub struct AttrBounds {
    attrs: [Option<horizon_world::attributes::Definition>; Attr::ALL.len()],
    /// `Attributes.MAX_ABSORPTION`'s, for a mob with no attribute map yet.
    max_absorption: Option<horizon_world::attributes::Definition>,
}
impl AttrBounds {
    /// Each attribute's definition in `catalog`.
    pub fn of(catalog: &horizon_world::attributes::entity::Catalog) -> Self {
        Self {
            attrs: Attr::ALL.map(|a| catalog.definition(a.id())),
            max_absorption: catalog.definition("minecraft:max_absorption"),
        }
    }
    /// `RangedAttribute.sanitizeValue` of `a`: NaN to the minimum, then into
    /// the bounds.
    pub fn sanitize(&self, a: Attr, value: f64) -> f64 {
        sanitize(self.attrs[a as usize], value)
    }
    /// The saved base `base` of the attribute `id` as a load takes it
    /// ([`crate::living_attributes::loaded_base`]): clamped into an [`Attr`]'s
    /// bounds when a mod that widened them is gone.
    pub fn loaded_base(&self, id: &str, base: f64) -> f64 {
        Attr::ALL
            .into_iter()
            .find(|a| a.id() == id)
            .and_then(|a| self.attrs[a as usize])
            .map_or(base, |definition| {
                crate::living_attributes::loaded_base(id, definition, base)
            })
    }
    /// `RangedAttribute.sanitizeValue` of `max_absorption`.
    pub fn sanitize_max_absorption(&self, value: f64) -> f64 {
        sanitize(self.max_absorption, value)
    }
}
fn sanitize(definition: Option<horizon_world::attributes::Definition>, value: f64) -> f64 {
    definition.map_or(value, |definition| definition.sanitize(value))
}
/// `AttributeModifier.Operation`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    AddValue,
    AddMultipliedBase,
    AddMultipliedTotal,
}
/// A permanent attribute modifier (`AttributeModifier`).
#[derive(Clone, Debug, PartialEq)]
pub struct Modifier {
    pub attr: Attr,
    pub id: std::borrow::Cow<'static, str>,
    pub amount: f64,
    pub op: Op,
}
/// Attribute base values that differ from the type's and the permanent
/// modifiers finalizeSpawn added, in the order vanilla adds them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attributes {
    pub bases: Vec<(Attr, f64)>,
    pub modifiers: Vec<Modifier>,
    /// The instances an effect's modifiers made (`AttributeMap.getInstance`):
    /// saved with their base after the effect ends.
    pub made: Vec<Attr>,
    /// The transient modifiers mods added: in the value and synced, never
    /// saved.
    pub transient: Vec<Modifier>,
    /// Operation entries left by a live `AttributeInstance.apply`. They affect
    /// the value, but neither lookup by id nor the next save includes them.
    pub previous_operations: Option<Box<[Modifier]>>,
    /// `NAME_TAG_DISTANCE` from a server attribute update: the client reads
    /// it for nameplates and a save never writes it.
    pub name_tag_distance: Option<f64>,
    /// `BELOW_NAME_DISTANCE` from a server attribute update.
    pub below_name_distance: Option<f64>,
    /// Synced `GRAVITY` for client-side travel of a mount. Never saved.
    pub remote_gravity: Option<f64>,
    /// The transient minecraft:baby speed modifier was taken away
    /// (`/attribute ... modifier remove`) until the next setBaby. Not
    /// saved: a load runs setBaby again.
    pub baby_speed_removed: bool,
    /// The maximum health changed since the mob's last tick
    /// (`AttributeMap.getAttributesToUpdate`). Not saved.
    pub max_health_dirty: bool,
    /// The maximum absorption changed since the mob's last tick
    /// (`AttributeMap.getAttributesToUpdate`): a `/attribute` or mod write
    /// to `max_absorption`, which lives in the mob's armor map, not here.
    /// Not saved.
    pub max_absorption_dirty: bool,
}

#[cfg(test)]
mod tests;
