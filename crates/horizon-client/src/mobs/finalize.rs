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

// ---- attributes -----------------------------------------------------------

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
/// The attribute `/attribute` names (`follow_range`, not
/// `minecraft:follow_range`) when gameplay reads it from this store. Armor
/// has its own map (`armor_attributes`).
pub fn command_attr(short: &str) -> Option<Attr> {
    Attr::ALL
        .into_iter()
        .find(|a| *a != Attr::Armor && a.name() == short)
}
/// The type's default value of an attribute, if the mob has it.
pub fn default_value(m: &Mob, a: Attr) -> Option<f64> {
    m.kind.attributes.get(a.id()).copied()
}
pub fn base_value(m: &Mob, a: Attr) -> f64 {
    base_value_with(m, a, || default_value(m, a))
}
/// [`base_value`] with the type's default given (`default_value`), for a
/// caller that already looked it up for the mob's type.
pub fn base_value_with(m: &Mob, a: Attr, default: impl FnOnce() -> Option<f64>) -> f64 {
    m.extra
        .attributes
        .as_ref()
        .and_then(|s| s.bases.iter().find(|(x, _)| *x == a).map(|(_, v)| *v))
        .or_else(default)
        .unwrap_or(match a {
            Attr::BurningTime => 1.0,
            // The registry's default, as the type's `flying_speed` falls back to.
            Attr::FlyingSpeed => 0.4,
            _ => 0.0,
        })
}
/// The attribute instances the mob's own construction and load leave in its
/// `AttributeMap`, which `AttributeMap.pack` saves although the loaded tag held
/// none: `AttributeMap.getInstance` makes one for any `getAttribute`, a read or
/// a `setBaseValue`. What `set_base` recorded (finalizeSpawn, a size, a baby
/// growing up) is saved apart; these are the rest:
/// - `movement_speed`: Zombie and Piglin.setBaby (the load calls it even for an
///   adult), `Enderman.setTarget` (the load ends in `readPersistentAngerSaveData`,
///   which calls it), and the first tick of any mob (`LivingEntity.removeFrost`).
/// - `attack_damage`: `Rabbit.setVariant`, and a baby Goat or Hoglin, whose load's
///   `setAge` crosses the baby boundary (`ageBoundaryReached`).
pub fn made_at_load(m: &Mob) -> Vec<Attr> {
    let s = m.species();
    let mut made = Vec::new();
    if super::doors::is_zombie(s) || matches!(s, Species::Piglin | Species::Enderman) || m.age > 0 {
        made.push(Attr::MovementSpeed);
    }
    if s == Species::Rabbit || (matches!(s, Species::Goat | Species::Hoglin) && m.is_baby()) {
        made.push(Attr::AttackDamage);
    }
    made
}
/// The base of an instance `made_at_load` lists, as `AttributeMap.pack` writes it.
pub fn made_base(m: &Mob, a: Attr) -> f64 {
    match (m.species(), a) {
        (s @ (Species::Goat | Species::Hoglin), Attr::AttackDamage) => {
            base_value_with(m, a, || age_attack_damage(s, m.is_baby()))
        }
        _ => base_value(m, a),
    }
}
/// `Goat` and `Hoglin.ageBoundaryReached`: the attack damage of a baby or an adult.
fn age_attack_damage(s: Species, baby: bool) -> Option<f64> {
    match s {
        Species::Goat => Some(if baby { 1.0 } else { 2.0 }),
        Species::Hoglin => Some(if baby { 0.5 } else { 6.0 }),
        _ => None,
    }
}
/// The transient modifiers of the mob's state (`SPEED_MODIFIER_BABY`).
pub fn transient(m: &Mob, a: Attr) -> Option<(f64, Op)> {
    if a != Attr::MovementSpeed
        || !m.is_baby()
        || m.extra
            .attributes
            .as_ref()
            .is_some_and(|s| s.baby_speed_removed)
    {
        return None;
    }
    match m.species() {
        Species::Zombie
        | Species::Husk
        | Species::Drowned
        | Species::Frostbite
        | Species::ZombieVillager
        | Species::ZombifiedPiglin => Some((0.5, Op::AddMultipliedBase)),
        Species::Piglin => Some((f64::from(0.2f32), Op::AddMultipliedBase)),
        _ => None,
    }
}
fn op_from_name(op: &str) -> Option<Op> {
    match op {
        "add_value" => Some(Op::AddValue),
        "add_multiplied_base" => Some(Op::AddMultipliedBase),
        "add_multiplied_total" => Some(Op::AddMultipliedTotal),
        _ => None,
    }
}
/// The modifiers one status effect puts on the attributes this store models
/// (`MobEffect.AttributeTemplate.create`): its amount times the amplifier plus one.
fn effect_modifiers(
    effect: &str,
    amplifier: i32,
) -> impl Iterator<Item = (Attr, &'static str, f64, Op)> {
    let level = f64::from(amplifier + 1);
    crate::effects::effect_modifiers(effect).filter_map(move |(attribute, id, amount, op)| {
        let attr = Attr::ALL.into_iter().find(|a| a.id() == attribute)?;
        Some((attr, id, amount * level, op_from_name(op)?))
    })
}
/// `AttributeMap.getInstance` is not null: the type's supplier has the attribute.
/// `LivingEntity.createLivingAttributes` and `Mob.createMobAttributes` give every mob
/// the others. A sulfur cube's armor is in its own map, not in this store.
pub fn takes_effect_modifier(m: &Mob, a: Attr) -> bool {
    match a {
        Attr::AttackDamage | Attr::FlyingSpeed | Attr::SpawnReinforcements => {
            default_value(m, a).is_some()
        }
        Attr::Armor => m.species() != Species::SulfurCube,
        _ => true,
    }
}
/// `MobEffect.addAttributeModifiers`, for `LivingEntity.onEffectAdded` and
/// `onEffectUpdated`: the effect's modifiers become permanent ones of the mob, which
/// `/attribute` finds and a save keeps. An effect loaded from `active_effects` does not
/// come here: its modifiers are in the saved `attributes`, or nowhere.
pub fn add_effect_modifiers(m: &mut Mob, effect: &str, amplifier: i32) {
    if effect == "minecraft:absorption" {
        super::armor::absorption::set_modifier(m, Some(amplifier));
    }
    for (a, id, amount, op) in effect_modifiers(effect, amplifier) {
        if !takes_effect_modifier(m, a) {
            continue;
        }
        let s = m.extra.attributes.get_or_insert_default();
        s.modifiers.retain(|x| x.attr != a || x.id != id);
        s.transient.retain(|x| x.attr != a || x.id != id);
        s.replace_operation(a, id, op);
        s.modifiers.push(Modifier {
            attr: a,
            id: id.into(),
            amount,
            op,
        });
        effect_modifier_written(m, a, id, Some((amount, op)));
    }
}
/// Whether the mob stores a modifier of `effect`.
pub fn has_effect_modifier(m: &Mob, effect: &str) -> bool {
    if effect == "minecraft:absorption" {
        return super::armor::absorption::has_modifier(m);
    }
    effect_modifiers(effect, 0).any(|(a, id, _, _)| has_modifier(m, a, id))
}
/// `MobEffect.removeAttributeModifiers`, for `LivingEntity.onEffectsRemoved`. The
/// attribute's instance stays, as `AttributeMap.getInstance` made it.
pub fn remove_effect_modifiers(m: &mut Mob, effect: &str) {
    if effect == "minecraft:absorption" {
        super::armor::absorption::set_modifier(m, None);
    }
    for (a, id, _, _) in effect_modifiers(effect, 0) {
        if !takes_effect_modifier(m, a) {
            continue;
        }
        if let Some(s) = m.extra.attributes.as_mut() {
            s.modifiers.retain(|x| x.attr != a || x.id != id);
            s.transient.retain(|x| x.attr != a || x.id != id);
        }
        effect_modifier_written(m, a, id, None);
    }
}
/// Records the instance an effect made and takes the write to the live map in place:
/// `invalidate` would drop the gear's modifiers until the next equipment pass.
fn effect_modifier_written(m: &mut Mob, a: Attr, id: &str, modifier: Option<(f64, Op)>) {
    let s = m.extra.attributes.get_or_insert_default();
    if !s.made.contains(&a) {
        s.made.push(a);
    }
    m.extra.live.keep_transient(a.id(), id, None);
    let modifier = modifier.and_then(|(amount, op)| {
        horizon_world::attributes::Modifier::new(id, amount, operation(op)).ok()
    });
    m.extra.live.set_permanent(a.id(), id, modifier);
    refresh(m, a);
}
fn operation(op: Op) -> horizon_world::attributes::Operation {
    use horizon_world::attributes::Operation;
    match op {
        Op::AddValue => Operation::AddValue,
        Op::AddMultipliedBase => Operation::AddMultipliedBase,
        Op::AddMultipliedTotal => Operation::AddMultipliedTotal,
    }
}
/// Speed's and Slowness's `add_multiplied_total` modifiers, stored under their own ids.
fn is_effect_speed(x: &Modifier) -> bool {
    x.attr == Attr::MovementSpeed
        && x.op == Op::AddMultipliedTotal
        && matches!(
            &*x.id,
            "minecraft:effect.speed" | "minecraft:effect.slowness"
        )
}
/// The factor of the stored Speed and Slowness modifiers, which `attrs.speed` leaves out:
/// [`Mob::movement_speed`] applies it after the amounts it adds to the base (Soul Speed, a
/// drinking witch), in `AttributeInstance.calculateValue`'s order.
pub fn effect_speed_factor(m: &Mob) -> f64 {
    m.extra.attributes.as_deref().map_or(1.0, |s| {
        s.modifiers
            .iter()
            .chain(&s.transient)
            .chain(s.previous_operations.as_deref().unwrap_or_default())
            .filter(|x| is_effect_speed(x))
            .fold(1.0, |v, x| v * (1.0 + x.amount))
            .max(0.0)
    })
}
/// `AttributeInstance.getValue`: the base, then the modifiers by operation.
pub fn value(m: &Mob, a: Attr) -> f64 {
    compute(m, a, true, &[])
}
/// `value` with more modifiers, such as the ones worn equipment grants.
pub fn value_with(m: &Mob, a: Attr, extra: &[(f64, Op)]) -> f64 {
    compute(m, a, true, extra)
}
/// The modifiers the mob's equipment puts in its attribute map for
/// `attribute` (`LivingEntity.collectEquipmentChanges`): for every
/// `EquipmentSlot` with an unbroken stack, `ItemStack.forEachModifier` (the
/// stack's `attribute_modifiers`, then its enchantments' `attributes` effects),
/// each by `removeModifier(id)` then `addTransientModifier`, so a later one
/// with the same id replaces the earlier.
pub fn equipment_modifiers(
    m: &Mob,
    attribute: &str,
    items: &Items,
    enchantments: &Enchantments,
) -> Vec<(String, f64, Op)> {
    let mut out: Vec<(String, f64, Op)> = Vec::new();
    for slot in EquipmentSlot::ALL {
        let Some(stack) =
            equipment_stack(m, slot).filter(|s| s.count > 0 && &*s.item != "minecraft:air")
        else {
            continue;
        };
        // `ItemStack.isBroken`: damageable and its damage at the maximum.
        let max_damage = items.stack_max_damage(&stack);
        if max_damage > 0 && stack.damage >= max_damage {
            continue;
        }
        let own = crate::item_attributes::attribute_modifiers(&stack, items)
            .iter()
            .filter(|row| {
                let named = NamedSlotGroup::new(row.slot.clone(), row.coverage.clone()).ok();
                equip::group_matches(&row.slot, slot, named.as_ref())
            })
            .map(|row| {
                (
                    row.attribute.clone(),
                    row.id.clone(),
                    row.amount,
                    row.operation.clone(),
                )
            })
            .collect::<Vec<_>>();
        // `EnchantmentHelper.forEachModifier`: `matchingSlot`, one modifier
        // per slot, its id suffixed with the slot (`idForSlot`).
        let enchanted = enchantments
            .modifier_rows(&stack)
            .into_iter()
            .filter(|row| {
                let named = NamedSlotGroup::new(row.slot.clone(), row.coverage.clone()).ok();
                equip::group_matches(&row.slot, slot, named.as_ref())
            })
            .map(|row| {
                (
                    row.attribute,
                    format!("{}/{}", row.id, slot_name(slot)),
                    row.amount,
                    row.operation,
                )
            });
        for (kind, id, amount, operation) in own.into_iter().chain(enchanted) {
            if kind != attribute {
                continue;
            }
            let op = match operation.as_str() {
                "add_multiplied_base" => Op::AddMultipliedBase,
                "add_multiplied_total" => Op::AddMultipliedTotal,
                _ => Op::AddValue,
            };
            out.retain(|(held, _, _)| *held != id);
            out.push((id, amount, op));
        }
    }
    out
}
/// `EquipmentSlot.getSerializedName`.
fn slot_name(slot: EquipmentSlot) -> &'static str {
    match slot {
        EquipmentSlot::MainHand => "mainhand",
        EquipmentSlot::OffHand => "offhand",
        EquipmentSlot::Feet => "feet",
        EquipmentSlot::Legs => "legs",
        EquipmentSlot::Chest => "chest",
        EquipmentSlot::Head => "head",
        EquipmentSlot::Body => "body",
        EquipmentSlot::Saddle => "saddle",
    }
}
/// [`value`] of the map with the gear's modifiers in it
/// (`equipment_modifiers`): one with the id of a stored modifier replaces it.
pub fn value_with_gear(m: &Mob, a: Attr, gear: &[(String, f64, Op)]) -> f64 {
    let extra: Vec<(f64, Op)> = gear.iter().map(|(_, amount, op)| (*amount, *op)).collect();
    compute_replacing(m, a, true, &extra, gear)
}
fn compute(m: &Mob, a: Attr, with_transient: bool, extra: &[(f64, Op)]) -> f64 {
    compute_replacing(m, a, with_transient, extra, &[])
}
/// [`compute`] without the stored modifiers whose id one in `replaced` has.
fn compute_replacing(
    m: &Mob,
    a: Attr,
    with_transient: bool,
    extra: &[(f64, Op)],
    replaced: &[(String, f64, Op)],
) -> f64 {
    let result = compute_unbounded(m, a, with_transient, extra, replaced);
    m.kind.attribute_bounds.sanitize(a, result)
}
/// `AttributeInstance.calculateValue` before `Attribute.sanitizeValue`.
fn compute_unbounded(
    m: &Mob,
    a: Attr,
    with_transient: bool,
    extra: &[(f64, Op)],
    replaced: &[(String, f64, Op)],
) -> f64 {
    let mut base = base_value(m, a);
    let empty = Vec::new();
    let mods = m.extra.attributes.as_ref().map_or(&empty, |s| &s.modifiers);
    let mut ops: Vec<(f64, Op)> = mods
        .iter()
        .filter(|x| x.attr == a && !replaced.iter().any(|(id, _, _)| *id == x.id))
        .filter(|x| with_transient || !is_effect_speed(x))
        .map(|x| (x.amount, x.op))
        .collect();
    if let Some(s) = m.extra.attributes.as_deref() {
        if let Some(old) = &s.previous_operations {
            ops.extend(
                old.iter()
                    .filter(|x| x.attr == a && (with_transient || !is_effect_speed(x)))
                    .filter(|x| {
                        !replaced
                            .iter()
                            .any(|(id, _, op)| *id == x.id && *op == x.op)
                    })
                    .map(|x| (x.amount, x.op)),
            );
        }
        ops.extend(
            s.transient
                .iter()
                .filter(|x| x.attr == a)
                .filter(|x| with_transient || !is_effect_speed(x))
                .map(|x| (x.amount, x.op)),
        );
    }
    if with_transient {
        ops.extend(transient(m, a));
    }
    ops.extend(extra.iter().copied());
    for (amount, op) in &ops {
        if *op == Op::AddValue {
            base += amount;
        }
    }
    let mut result = base;
    for (amount, op) in &ops {
        if *op == Op::AddMultipliedBase {
            result += base * amount;
        }
    }
    for (amount, op) in &ops {
        if *op == Op::AddMultipliedTotal {
            result *= 1.0 + amount;
        }
    }
    result
}
/// Copies the attribute values into the fields the game reads.
fn refresh(m: &mut Mob, a: Attr) {
    match a {
        Attr::MaxHealth => {
            m.attrs.max_health = value(m, a) as f32;
            // `AttributeInstance.setDirty`: the tick's `refreshDirtyAttributes`
            // checks Health against the new maximum.
            if let Some(s) = m.extra.attributes.as_mut() {
                s.max_health_dirty = true;
            }
        }
        // Without the baby modifier (`speed_bonus`) and Speed and Slowness
        // ([`effect_speed_factor`]): the speed getter of `Mob` applies them, then the bounds.
        Attr::MovementSpeed => m.attrs.speed = compute_unbounded(m, a, false, &[], &[]),
        Attr::FollowRange => {
            m.attrs.follow_range = value(m, a);
            m.update_max_visited_nodes();
        }
        Attr::AttackDamage => m.attrs.attack_damage = value(m, a) as f32,
        Attr::KnockbackResistance => m.attrs.knockback_resistance = value(m, a),
        Attr::SpawnReinforcements => m.attrs.spawn_reinforcements = value(m, a),
        Attr::JumpStrength => m.attrs.jump_strength = value(m, a),
        Attr::Armor | Attr::BurningTime | Attr::FlyingSpeed => {}
    }
}
/// `AttributeInstance.setBaseValue`.
pub fn set_base(m: &mut Mob, a: Attr, v: f64) {
    let s = m.extra.attributes.get_or_insert_default();
    match s.bases.iter_mut().find(|(x, _)| *x == a) {
        Some(b) => b.1 = v,
        None => s.bases.push((a, v)),
    }
    m.extra.live.invalidate();
    refresh(m, a);
}
/// Drops a stored base, so the type's default answers again and no base is
/// saved: what a load's last entry for the attribute is the default.
pub fn clear_base(m: &mut Mob, a: Attr) {
    if let Some(s) = m.extra.attributes.as_mut() {
        s.bases.retain(|(x, _)| *x != a);
    }
    m.extra.live.invalidate();
    refresh(m, a);
}
pub fn has_modifier(m: &Mob, a: Attr, id: &str) -> bool {
    m.extra
        .attributes
        .as_ref()
        .is_some_and(|s| s.modifiers.iter().any(|x| x.attr == a && x.id == id))
}
/// The amount of a permanent modifier, if the mob has it.
pub fn modifier_amount(m: &Mob, a: Attr, id: &str) -> Option<f64> {
    m.extra
        .attributes
        .as_ref()
        .and_then(|s| s.modifiers.iter().find(|x| x.attr == a && x.id == id))
        .map(|x| x.amount)
}
/// `addOrReplacePermanentModifier`.
pub fn add_modifier(
    m: &mut Mob,
    a: Attr,
    id: impl Into<std::borrow::Cow<'static, str>>,
    amount: f64,
    op: Op,
) {
    let id = id.into();
    let s = m.extra.attributes.get_or_insert_default();
    s.replace_operation(a, &id, op);
    let new = Modifier {
        attr: a,
        id: id.clone(),
        amount,
        op,
    };
    match s.modifiers.iter_mut().find(|x| x.attr == a && x.id == id) {
        Some(x) => *x = new,
        None => s.modifiers.push(new),
    }
    m.extra.live.invalidate();
    refresh(m, a);
}
/// Whether a mod's transient modifier with id `id` is on `a`.
pub fn has_transient_modifier(m: &Mob, a: Attr, id: &str) -> bool {
    m.extra
        .attributes
        .as_ref()
        .is_some_and(|s| s.transient.iter().any(|x| x.attr == a && x.id == id))
}
/// `addOrUpdateTransientModifier` for a mod: the modifier counts in the value
/// and is synced, but is not saved.
pub fn add_transient_modifier(m: &mut Mob, a: Attr, id: &str, amount: f64, op: Op) {
    let s = m.extra.attributes.get_or_insert_default();
    s.replace_operation(a, id, op);
    s.transient.retain(|x| x.attr != a || x.id != id);
    s.transient.push(Modifier {
        attr: a,
        id: id.to_owned().into(),
        amount,
        op,
    });
    // The live map is built from the saved record, so it keeps the modifier
    // itself for the next build.
    let modifier = horizon_world::attributes::Modifier::new(id, amount, operation(op)).ok();
    m.extra.live.keep_transient(a.id(), id, modifier);
    m.extra.live.invalidate();
    refresh(m, a);
}
/// `AttributeInstance.removeModifier`: the permanent modifier or a mod's
/// transient one with that id.
pub fn remove_modifier(m: &mut Mob, a: Attr, id: &str) {
    if let Some(s) = m.extra.attributes.as_mut() {
        s.modifiers.retain(|x| x.attr != a || x.id != id);
        s.transient.retain(|x| x.attr != a || x.id != id);
    }
    m.extra.live.keep_transient(a.id(), id, None);
    m.extra.live.invalidate();
    refresh(m, a);
}
/// `Mob.finalizeSpawn`, which every mob's own `finalizeSpawn` reaches
/// through `super`: the `random_spawn_bonus` follow range modifier (once)
/// and `setLeftHanded(nextFloat() < 0.05F)`.
pub fn mob_spawn(m: &mut Mob, random: &mut impl RandomSource) {
    if !has_modifier(m, Attr::FollowRange, "minecraft:random_spawn_bonus") {
        let bonus = random.triangle(0.0, 0.114_850_000_000_000_01);
        add_modifier(
            m,
            Attr::FollowRange,
            "minecraft:random_spawn_bonus",
            bonus,
            Op::AddMultipliedBase,
        );
    }
    m.extra.left_handed = random.next_float() < 0.05;
}
/// `Zombie.handleAttributes`, from the zombie's own random.
pub fn zombie_attributes(m: &mut Mob, special: f32, reason: Reason) {
    let r = &mut m.random;
    let reinforcements = if m.kind.species == Species::ZombifiedPiglin {
        0.0
    } else {
        r.next_double() * f64::from(0.1f32)
    };
    let knockback = r.next_double() * f64::from(0.05f32);
    let follow = r.next_double() * 1.5 * f64::from(special);
    let leader = r.next_float() < special * 0.05;
    let leader_rolls = leader.then(|| (r.next_double() * 0.25 + 0.5, r.next_double() * 3.0 + 1.0));
    set_base(m, Attr::SpawnReinforcements, reinforcements);
    add_modifier(
        m,
        Attr::KnockbackResistance,
        "minecraft:random_spawn_bonus",
        knockback,
        Op::AddValue,
    );
    if follow > 1.0 {
        add_modifier(
            m,
            Attr::FollowRange,
            "minecraft:zombie_random_spawn_bonus",
            follow,
            Op::AddMultipliedTotal,
        );
    }
    if let Some((reinforce, health)) = leader_rolls {
        add_modifier(
            m,
            Attr::SpawnReinforcements,
            "minecraft:leader_zombie_bonus",
            reinforce,
            Op::AddValue,
        );
        add_modifier(
            m,
            Attr::MaxHealth,
            "minecraft:leader_zombie_bonus",
            health,
            Op::AddMultipliedTotal,
        );
        if !matches!(
            reason,
            Reason::Conversion | Reason::Load | Reason::DimensionTravel
        ) {
            m.health = max_health(m);
        }
        super::doors::set_can_break_doors(m, true);
    }
}
pub fn max_health(m: &Mob) -> f32 {
    value(m, Attr::MaxHealth) as f32
}
/// The max health `LivingEntity.readAdditionalSaveData` clamps the saved
/// Health to: the attribute as the save left it, a Health Boost's stored
/// modifier included. The cached maximum counts too, for the mobs that write
/// theirs outside the attribute model.
pub fn loaded_max_health(m: &Mob) -> f32 {
    (compute(m, Attr::MaxHealth, false, &[]) as f32).max(m.attrs.max_health)
}
/// `LivingEntity.onAttributeUpdated(MAX_HEALTH)` after a Health Boost
/// change: the cached maximum follows the attribute model again, and Health
/// above it is lowered (nothing is healed). Wolves use the type's default
/// unless a saved base or `tame::set_tame` stored one; neither refreshing an
/// effect nor the tame flag may replace that base (#16719).
pub fn health_boost_changed(m: &mut Mob) {
    refresh(m, Attr::MaxHealth);
    clamp_health(m);
}
/// `LivingEntity.onAttributeUpdated(MAX_HEALTH)`: a lowered maximum lowers
/// Health (nothing is healed).
fn clamp_health(m: &mut Mob) {
    if m.health > m.attrs.max_health {
        m.health = m.attrs.max_health;
    }
}
/// `AttributeInstance.setDirty` of `MAX_ABSORPTION`: the tick's
/// `refreshDirtyAttributes` writes the clamped absorption amount.
pub fn mark_max_absorption_dirty(m: &mut Mob) {
    m.extra
        .attributes
        .get_or_insert_default()
        .max_absorption_dirty = true;
}
/// `LivingEntity.refreshDirtyAttributes`, near the end of `LivingEntity.tick`:
/// a maximum health changed since the last tick (`/attribute`, a modifier)
/// lowers Health to it, and a maximum absorption changed since the last
/// tick lowers the absorption amount to it
/// (`LivingEntity.onAttributeUpdated` for both).
pub fn refresh_dirty_attributes(m: &mut Mob) {
    if let Some(s) = m.extra.attributes.as_mut()
        && std::mem::take(&mut s.max_health_dirty)
    {
        clamp_health(m);
    }
    // LivingEntity collects worn modifiers before clamping absorption.
    // Mobs with gear finish the clamp in the server equipment pass.
    if m.extra.equipment.is_empty() && !m.extra.live.has_worn() {
        refresh_dirty_absorption(m);
    }
}

pub fn refresh_dirty_absorption(m: &mut Mob) {
    if let Some(s) = m.extra.attributes.as_mut()
        && std::mem::take(&mut s.max_absorption_dirty)
    {
        let maximum = super::armor::max_absorption(m);
        if m.absorption > maximum {
            m.absorption = maximum;
        }
    }
}

// ---- species facts --------------------------------------------------------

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
fn zombie(s: Species) -> bool {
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
fn skeleton(s: Species) -> bool {
    matches!(
        s,
        Species::Skeleton
            | Species::Stray
            | Species::Bogged
            | Species::Parched
            | Species::WitherSkeleton
    )
}
fn raider(s: Species) -> bool {
    super::raider::is_raider(s)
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
        super::sniffer::BABY_START_AGE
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
fn age_boundary_reached(m: &mut Mob, w: Option<&MobWorld<'_>>) {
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
        Species::HappyGhast => super::happy_ghast::ensure_setup(m, w),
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
        super::rabbit::set_variant(child, variant);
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

// ---- equipment ------------------------------------------------------------

/// `EquipmentSlot` names (the `drops::SLOTS` order).
pub const SLOT_NAMES: [&str; 8] = super::drops::SLOTS;
pub use horizon_items::equipment::{CHEST, FEET, HEAD, LEGS, MAINHAND, OFFHAND};
const SADDLE: usize = horizon_items::equipment::SADDLE;
/// The `gear` slot of an `EquipmentSlot`.
pub fn gear_slot(slot: usize) -> usize {
    match slot {
        MAINHAND => gear::MAIN,
        OFFHAND => gear::OFF,
        FEET => gear::FEET,
        LEGS => gear::LEGS,
        CHEST => gear::CHEST,
        _ => gear::HEAD,
    }
}
pub fn item(m: &Mob, slot: usize) -> Option<Arc<str>> {
    match slot {
        MAINHAND..=HEAD | SADDLE => m.extra.slot_stack(slot).map(|s| s.item.clone()),
        _ => None,
    }
}
/// The whole stack a mob keeps in `slot` (damage, name, components, count,
/// enchantments and trim), when it kept more than the item id.
pub fn stored_stack(m: &Mob, slot: usize) -> Option<crate::items::ItemStack> {
    if slot > HEAD {
        return None;
    }
    let mut stack = m.extra.slot_stack(slot)?.clone();
    if stack.damage == 0 && stack.count <= 1 && stack.extra.is_none() {
        return None;
    }
    let index = gear_slot(slot);
    if let Some(g) = gear::gear(m) {
        if !g.slots[index].is_empty() {
            stack.data_mut().enchantments = g.slots[index].clone();
        }
        if g.trims[index].is_some() {
            stack.data_mut().trim = g.trims[index].clone();
        }
    }
    Some(stack)
}
/// What a mob has in `slot` as a stack: the one it kept, else one item with
/// its enchantments.
pub fn item_stack(m: &Mob, slot: usize) -> Option<crate::items::ItemStack> {
    stored_stack(m, slot).or_else(|| {
        let mut stack = crate::items::ItemStack::new(&item(m, slot)?, 1);
        stack.stack_id = m.extra.slot_stack(slot)?.stack_id;
        stack.set_crafting_enchantments(slot_enchantments(m, slot));
        if let Some(trim) = gear::gear(m).and_then(|g| g.trims[gear_slot(slot)].clone()) {
            stack.data_mut().trim = Some(trim);
        }
        Some(stack)
    })
}
/// The worn stacks `collectEquipmentChanges` compares, when the gear store
/// adds to them: a hand or armour slot whose enchantments or trim live only
/// there (a loot table's `equip_stack` keeps a plain item in `equipment`)
/// reads as [`item_stack`] gives it. None when no slot needs it: `equipment`
/// is what the mob wears.
pub fn worn_equipment(m: &Mob) -> Option<horizon_items::equipment::Equipment> {
    let g = gear::gear(m)?;
    let overlaid =
        |slot: usize| !g.slots[gear_slot(slot)].is_empty() || g.trims[gear_slot(slot)].is_some();
    if !(MAINHAND..=HEAD).any(overlaid) {
        return None;
    }
    let mut equipment = m.extra.equipment.clone();
    for slot in (MAINHAND..=HEAD).filter(|&slot| overlaid(slot)) {
        equipment.set(slot, item_stack(m, slot));
    }
    Some(equipment)
}
/// `LivingEntity.getItemBySlot` from the stacks a mob keeps: the hands and
/// armour from `item_stack` (`EquipmentSlot` ordinals match these slots), the
/// body and saddle from their own fields.
pub fn equipment_stack(
    m: &Mob,
    slot: horizon_core::equipment_slot::EquipmentSlot,
) -> Option<crate::items::ItemStack> {
    use horizon_core::equipment_slot::EquipmentSlot as S;
    match slot {
        S::Body | S::Saddle => m.item_by_slot(slot),
        _ => item_stack(m, slot as usize),
    }
}
/// `setItemSlot` with the whole `stack`: its enchantments, trim, damage, name
/// and count stay with the mob.
pub fn set_item_stack(m: &mut Mob, slot: usize, stack: crate::items::ItemStack) {
    set_item(m, slot, &stack.item);
    set_slot_enchantments(m, slot, stack.enchantments().to_vec());
    if slot <= HEAD {
        gear::set_trim(
            m,
            gear_slot(slot),
            stack.data().and_then(|d| d.trim.clone()),
        );
    }
    if slot <= HEAD {
        m.extra.set_slot_stack(slot, Some(stack));
    }
}
/// `ItemStack.setDamageValue` on what `m` has in `slot` (one of the hands or
/// the armour): its enchantments and trim stay.
pub fn set_slot_damage(m: &mut Mob, slot: usize, damage: u32) {
    let Some(id) = item(m, slot).filter(|_| slot <= HEAD) else {
        return;
    };
    let kept = m.extra.slot_stack(slot).cloned();
    let mut stack = kept
        .filter(|s| s.item == id)
        .unwrap_or_else(|| crate::items::ItemStack::new(&id, 1));
    stack.damage = damage;
    m.extra.set_slot_stack(slot, Some(stack));
}
/// `setItemSlot` with a fresh stack (enchantments cleared).
pub fn set_item(m: &mut Mob, slot: usize, id: &str) {
    match slot {
        MAINHAND..=HEAD => m.extra.set_slot_id(slot, Some(Arc::from(id))),
        SADDLE => {
            m.extra.set_saddled(true);
            return;
        }
        _ => return,
    }
    gear::set(m, gear_slot(slot), Vec::new());
}
/// The enchantments on what `m` has in `slot`.
pub fn slot_enchantments(m: &Mob, slot: usize) -> gear::Levels {
    gear::gear(m).map_or_else(Vec::new, |g| g.slots[gear_slot(slot)].clone())
}
/// Replace the enchantments of what `m` has in `slot` (after `set_item`).
pub fn set_slot_enchantments(m: &mut Mob, slot: usize, levels: gear::Levels) {
    gear::set(m, gear_slot(slot), levels);
}
/// `EquipmentUser.equip` for one rolled stack: `setItemSlot` puts the item in
/// `slot` with its own enchantments and trim (set_components), then the
/// slot's drop chance is stored when the table names one.
pub fn equip_stack(
    m: &mut Mob,
    slot: usize,
    stack: &horizon_world::loot::LootStack,
    drop_chance: Option<f32>,
) {
    set_item(m, slot, &stack.item);
    if slot <= HEAD {
        let levels = stack
            .enchantments
            .iter()
            .map(|(id, level)| (Arc::from(id.as_str()), (*level).max(0) as u32))
            .collect();
        gear::set(m, gear_slot(slot), levels);
        let trim = stack
            .components
            .iter()
            .rev()
            .find(|(id, _)| id == "minecraft:trim")
            .and_then(|(_, v)| v.as_ref().and_then(crate::item_data::trim::from_nbt));
        gear::set_trim(m, gear_slot(slot), trim);
    }
    if let Some(chance) = drop_chance {
        set_drop_chance(m, slot, chance);
    }
}
/// `Mob.setDropChance`. The first chance a mob stores keeps what `drops::drop_chance` answered
/// for the items it already wears (a saddle or body armour put on by `Equippable`, a captain's
/// banner), so storing one slot's chance never turns another slot's guaranteed drop into the
/// default.
pub fn set_drop_chance(m: &mut Mob, slot: usize, chance: f32) {
    if m.extra.drop_chances.is_none() {
        let mut seeded = [super::drops::DEFAULT_DROP_CHANCE; 8];
        for (i, name) in super::drops::SLOTS.iter().enumerate() {
            if m.extra.slot_stack(i).is_some() {
                seeded[i] = super::drops::drop_chance(m, name);
            }
        }
        m.extra.drop_chances = Some(Box::new(seeded));
    }
    if let Some(c) = m.extra.drop_chances.as_mut() {
        c[slot] = chance;
    }
}
/// `Mob.setGuaranteedDrop` after a player's `Equippable.equipOnTarget` (a saddle, harness or
/// body armour), `AbstractHorse.equipBodyArmor` (`setItemSlotAndDropWhenKilled`) or
/// `Mob.createEquipmentSlotContainer` (a mount's menu). The chance is stored, so the save has
/// it in `drop_chances` for vanilla to read.
pub fn guarantee_equipped_drop(m: &mut Mob, slot: usize) {
    set_drop_chance(m, slot, 2.0);
}
/// The drop chance stored for a slot (`DropChances.byEquipment`).
pub fn stored_drop_chance(m: &Mob, slot: usize) -> f32 {
    m.extra
        .drop_chances
        .as_ref()
        .map_or(super::drops::DEFAULT_DROP_CHANCE, |c| c[slot])
}

/// `SpecialDates.isHalloween`: October 31.
pub fn halloween_date(month: u32, day: u32) -> bool {
    (month, day) == (10, 31)
}

/// `SpecialDates.isHalloween` from the local calendar.
pub fn is_halloween() -> bool {
    use chrono::Datelike;
    let today = chrono::Local::now();
    halloween_date(today.month(), today.day())
}

/// `Zombie` / `AbstractSkeleton` halloween pumpkin: 25% of empty heads, 10%
/// of those a jack o'lantern, drop chance 0.
pub fn halloween_head(m: &mut Mob, random: &mut impl RandomSource, halloween: bool) {
    if !(zombie(m.species()) || skeleton(m.species())) {
        return;
    }
    if m.extra.head_id().is_none() && halloween && random.next_float() < 0.25 {
        let head = if random.next_float() < 0.1 {
            "minecraft:jack_o_lantern"
        } else {
            "minecraft:carved_pumpkin"
        };
        set_item(m, HEAD, head);
        set_drop_chance(m, HEAD, 0.0);
    }
}

impl<L: FinalizeLevel + ?Sized, R: RandomSource> Ctx<'_, L, R> {
    fn float(&mut self) -> f32 {
        self.random.next_float()
    }
    fn int(&mut self, bound: i32) -> i32 {
        self.random.next_int_bound(bound).unwrap_or(0)
    }
    fn special(&self) -> f32 {
        self.difficulty.special()
    }
    /// `UniformInt.sample`.
    fn uniform(&mut self, min: i32, max: i32) -> i32 {
        self.random
            .next_int_between_inclusive(min, max)
            .unwrap_or(min)
    }

    // ---- Mob ----------------------------------------------------------

    /// `Mob.finalizeSpawn`: the follow range spawn bonus and left-handedness.
    fn mob(&mut self, m: &mut Mob, g: Option<Group>) -> Option<Group> {
        mob_spawn(m, self.random);
        g
    }
    /// `AgeableMob.finalizeSpawn`.
    fn ageable(&mut self, m: &mut Mob, g: Option<Group>) -> Option<Group> {
        let mut g = g.unwrap_or(Group::Ageable(Ageable::babies(true)));
        if let Some(a) = g.ageable() {
            let (should, size, chance) = (a.should_spawn_baby, a.size, a.baby_chance);
            if should && size > 0 && self.float() <= chance {
                let start = baby_start_age(m.species());
                set_age(m, start, None);
            }
            if let Some(a) = g.ageable() {
                a.size += 1;
            }
        }
        self.mob(m, Some(g))
    }
    /// `Mob.populateDefaultEquipmentSlots`: a set of armour from the head
    /// down, of one material.
    fn armor(&mut self, m: &mut Mob) {
        if self.float() >= 0.15 * self.special() {
            return;
        }
        let mut kind = self.int(3);
        for _ in 1..=3 {
            if self.float() < 0.1087 {
                kind += 1;
            }
        }
        let partial = if self.difficulty.hard { 0.1 } else { 0.25 };
        // One material's set, head to feet (`EQUIPMENT_POPULATION_ORDER`):
        // the ids the rolls name, spelled once instead of formatted per roll.
        const ARMOR: [[&str; 4]; 6] = [
            [
                "minecraft:leather_helmet",
                "minecraft:leather_chestplate",
                "minecraft:leather_leggings",
                "minecraft:leather_boots",
            ],
            [
                "minecraft:copper_helmet",
                "minecraft:copper_chestplate",
                "minecraft:copper_leggings",
                "minecraft:copper_boots",
            ],
            [
                "minecraft:golden_helmet",
                "minecraft:golden_chestplate",
                "minecraft:golden_leggings",
                "minecraft:golden_boots",
            ],
            [
                "minecraft:chainmail_helmet",
                "minecraft:chainmail_chestplate",
                "minecraft:chainmail_leggings",
                "minecraft:chainmail_boots",
            ],
            [
                "minecraft:iron_helmet",
                "minecraft:iron_chestplate",
                "minecraft:iron_leggings",
                "minecraft:iron_boots",
            ],
            [
                "minecraft:diamond_helmet",
                "minecraft:diamond_chestplate",
                "minecraft:diamond_leggings",
                "minecraft:diamond_boots",
            ],
        ];
        let mut first = true;
        for (i, slot) in [HEAD, CHEST, LEGS, FEET].into_iter().enumerate() {
            if !first && self.float() < partial {
                break;
            }
            first = false;
            if item(m, slot).is_none()
                && let Some(piece) = ARMOR.get(kind as usize).map(|row| row[i])
            {
                set_item(m, slot, piece);
            }
        }
    }
    /// `populateDefaultEquipmentSlots` of each class.
    fn populate(&mut self, m: &mut Mob) {
        use Species as S;
        match m.species() {
            S::Zombie | S::Husk | S::ZombieVillager => {
                self.armor(m);
                let chance = if self.difficulty.hard { 0.05 } else { 0.01 };
                if self.float() < chance {
                    let weapon = match self.int(6) {
                        0 => "minecraft:iron_sword",
                        1 => "minecraft:iron_spear",
                        _ => "minecraft:iron_shovel",
                    };
                    set_item(m, MAINHAND, weapon);
                }
            }
            S::Frostbite => {
                // `Frostbite.populateDefaultEquipmentSlots`: no armour or melee
                // weapon, one in four with the ice ball it throws.
                if self.float() > 0.75 {
                    set_item(m, MAINHAND, "minecraft:ice_ball");
                }
            }
            S::Drowned => {
                if f64::from(self.float()) > 0.9 {
                    let weapon = if self.int(16) < 10 {
                        "minecraft:trident"
                    } else {
                        "minecraft:fishing_rod"
                    };
                    set_item(m, MAINHAND, weapon);
                }
            }
            S::ZombifiedPiglin => {
                let weapon = if self.int(20) == 0 {
                    "minecraft:golden_spear"
                } else {
                    "minecraft:golden_sword"
                };
                set_item(m, MAINHAND, weapon);
            }
            S::WitherSkeleton => set_item(m, MAINHAND, "minecraft:stone_sword"),
            s if skeleton(s) => {
                self.armor(m);
                set_item(m, MAINHAND, "minecraft:bow");
            }
            S::Pillager => set_item(m, MAINHAND, "minecraft:crossbow"),
            S::Vindicator => {
                if super::raider::state(m).is_none_or(|s| s.raid_id.is_none()) {
                    set_item(m, MAINHAND, "minecraft:iron_axe");
                }
            }
            S::Piglin => {
                if !m.is_baby() {
                    for (slot, piece) in [
                        (HEAD, "minecraft:golden_helmet"),
                        (CHEST, "minecraft:golden_chestplate"),
                        (LEGS, "minecraft:golden_leggings"),
                        (FEET, "minecraft:golden_boots"),
                    ] {
                        if self.float() < 0.1 {
                            set_item(m, slot, piece);
                        }
                    }
                }
            }
            S::PiglinBrute => set_item(m, MAINHAND, "minecraft:golden_axe"),
            S::Vex => {
                set_item(m, MAINHAND, "minecraft:iron_sword");
                set_drop_chance(m, MAINHAND, 0.0);
            }
            S::Fox => {
                if self.float() < 0.2 {
                    let odds = self.float();
                    let held = if odds < 0.05 {
                        "minecraft:emerald"
                    } else if odds < 0.2 {
                        "minecraft:egg"
                    } else if odds < 0.4 {
                        if self.random.next_boolean() {
                            "minecraft:rabbit_foot"
                        } else {
                            "minecraft:rabbit_hide"
                        }
                    } else if odds < 0.6 {
                        "minecraft:wheat"
                    } else if odds < 0.8 {
                        "minecraft:leather"
                    } else {
                        "minecraft:feather"
                    };
                    set_item(m, MAINHAND, held);
                }
            }
            _ => self.armor(m),
        }
    }
    /// `Mob.populateDefaultEquipmentEnchantments`: the weapon one time in
    /// four and each piece of armour one time in two, scaled by the local
    /// difficulty, through the `mob_spawn_equipment` provider.
    fn enchant(&mut self, m: &mut Mob) {
        if m.species() == Species::WitherSkeleton {
            return;
        }
        self.enchant_slot(m, MAINHAND, 0.25);
        // Pillager.enchantSpawnedWeapon: one crossbow in 300 through the
        // `pillager_spawn_crossbow` provider.
        if m.species() == Species::Pillager
            && self.int(300) == 0
            && item(m, MAINHAND).as_deref() == Some("minecraft:crossbow")
        {
            let d = self.level.spawn_data();
            let stack = item_stack(m, MAINHAND)
                .unwrap_or_else(|| crate::items::ItemStack::new("minecraft:crossbow", 1));
            let picked = d.enchantments.enchant_from_provider(
                d.items,
                "minecraft:pillager_spawn_crossbow",
                self.random,
                &stack,
                self.special(),
            );
            for (enchantment, level) in picked {
                gear::upgrade(m, gear::MAIN, &enchantment, level);
            }
        }
        // EquipmentSlot.VALUES order: feet, legs, chest, head.
        for slot in [FEET, LEGS, CHEST, HEAD] {
            self.enchant_slot(m, slot, 0.5);
        }
    }
    fn enchant_slot(&mut self, m: &mut Mob, slot: usize, chance: f32) {
        let Some(id) = item(m, slot) else { return };
        if self.float() >= chance * self.special() {
            return;
        }
        self.enchant_by_cost(m, slot, &id);
    }
    /// `EnchantmentHelper.enchantItemFromProvider` with the
    /// `mob_spawn_equipment` provider (`EnchantmentsByCostWithDifficulty`:
    /// cost 5 to 5 + 17 x the special multiplier, `#on_mob_spawn_equipment`,
    /// as the loaded provider file resolves them).
    fn enchant_by_cost(&mut self, m: &mut Mob, slot: usize, id: &str) {
        let d = self.level.spawn_data();
        let picked = d.enchantments.enchant_from_provider(
            d.items,
            "minecraft:mob_spawn_equipment",
            self.random,
            &item_stack(m, slot).unwrap_or_else(|| crate::items::ItemStack::new(id, 1)),
            self.special(),
        );
        for (enchantment, level) in picked {
            gear::upgrade(m, gear_slot(slot), &enchantment, level);
        }
    }
    fn halloween(&mut self, m: &mut Mob) {
        halloween_head(m, self.random, self.level.halloween());
    }

    // ---- jockeys ------------------------------------------------------

    fn create(&mut self, kind: &str, reason: Reason, at: &Mob) -> Option<Mob> {
        let mut j = self.level.create(kind, reason)?;
        // snapTo(x, y, z, yRot, 0).
        j.position = at.position;
        j.previous = at.position;
        j.yaw = at.yaw;
        j.previous_yaw = at.yaw;
        j.body_yaw = at.yaw;
        j.head_yaw = at.yaw;
        j.head_pitch = 0.0;
        Some(j)
    }
    /// The finalizeSpawn event for a rider one of the classes above created:
    /// `false` drops it, otherwise it is finalized unless the level said the
    /// listener already did (`Mob.finalizeSpawn` fires for riders too).
    fn rider_kept(&mut self, j: &mut Mob, reason: Reason, group: Option<Group>) -> bool {
        match self.level.spawn_event(j, reason) {
            SpawnEvent::Cancelled => false,
            SpawnEvent::Skip => true,
            SpawnEvent::Finalize => {
                self.finalize(j, reason, group);
                true
            }
        }
    }
    /// `startRiding`: the rider leaves the vehicle it was on.
    fn ride(&mut self, rider: &mut Mob, vehicle: &mut Mob) {
        if let Some(old) = rider.extra.mount
            && let Some(v) = self.created.iter_mut().find(|c| c.id == old)
            && v.extra.rider == Some(rider.id)
        {
            v.extra.rider = None;
        }
        rider.extra.mount = Some(vehicle.id);
        rider.extra.passenger = true;
        if vehicle.extra.rider.is_none() {
            vehicle.extra.rider = Some(rider.id);
        }
    }

    // ---- the classes --------------------------------------------------

    fn zombie(&mut self, m: &mut Mob, g: Option<Group>, reason: Reason) -> Option<Group> {
        let mut g = self.mob(m, g);
        let special = self.special();
        if reason != Reason::Conversion {
            m.extra.pick_up_loot = self.float() < 0.55 * special;
        }
        if g.is_none() {
            g = Some(Group::Zombie {
                baby: self.float() < 0.05,
                jockey: true,
                husk: None,
            });
        }
        if let Some(Group::Zombie { baby, jockey, .. }) = g {
            if baby {
                set_baby(m, true);
                if jockey {
                    if f64::from(self.float()) < 0.05 {
                        let search = m
                            .bounds()
                            .inflate(horizon_core::geometry::Vec3::new(5.0, 3.0, 5.0));
                        if let Some(chicken) = self.level.free_chicken(search) {
                            self.level.ride_chicken(chicken, m.id);
                            m.extra.mount = Some(chicken);
                            m.extra.passenger = true;
                        }
                    } else if f64::from(self.float()) < 0.05
                        && let Some(mut chicken) =
                            self.create("minecraft:chicken", Reason::Jockey, m)
                        && self.rider_kept(&mut chicken, Reason::Jockey, None)
                    {
                        chicken.extra.jockey = true;
                        self.ride(m, &mut chicken);
                        self.jockey_rider = Some(m.clone());
                        self.created.push(chicken);
                    }
                }
            }
            let can_break_doors = self.float() < special * 0.1;
            super::doors::set_can_break_doors(m, can_break_doors);
            if reason != Reason::Conversion {
                self.populate(m);
                self.enchant(m);
            }
        }
        self.halloween(m);
        zombie_attributes(m, special, reason);
        g
    }
    fn husk(&mut self, m: &mut Mob, g: Option<Group>, reason: Reason) -> Option<Group> {
        let mut g = self.zombie(m, g, reason);
        if reason != Reason::Conversion {
            m.extra.pick_up_loot = self.float() < 0.55 * self.special();
        }
        if let Some(Group::Zombie { baby, jockey, .. }) = g {
            g = Some(Group::Zombie {
                baby,
                jockey,
                husk: Some(reason != Reason::Natural),
            });
        }
        if let Some(Group::Zombie {
            husk: Some(tried @ false),
            ..
        }) = &mut g
        {
            let (bx, by, bz) = (
                m.position.x.floor(),
                m.position.y.floor(),
                m.position.z.floor(),
            );
            let (w, h) = self.level.spawn_data().camel_husk_size;
            let half = w / 2.0;
            let bounds = Aabb::new(
                horizon_core::geometry::Vec3::new(
                    bx + 0.5 - f64::from(half),
                    by,
                    bz + 0.5 - f64::from(half),
                ),
                horizon_core::geometry::Vec3::new(
                    bx + 0.5 + f64::from(half),
                    by + f64::from(h),
                    bz + 0.5 + f64::from(half),
                ),
            );
            if self.level.no_collision(bounds) {
                *tried = true;
                if self.float() < 0.1 {
                    set_item(m, MAINHAND, "minecraft:iron_spear");
                    if let Some(mut camel) =
                        self.level.create("minecraft:camel_husk", Reason::Natural)
                    {
                        // setPos: the husk's position, the camel's own rotation.
                        camel.position = m.position;
                        camel.previous = m.position;
                        if self.rider_kept(&mut camel, reason, None) {
                            self.ride(m, &mut camel);
                            if let Some(mut parched) =
                                self.create("minecraft:parched", Reason::Natural, m)
                                && self.rider_kept(&mut parched, reason, None)
                            {
                                self.ride(&mut parched, &mut camel);
                                self.created.push(camel);
                                self.created.push(parched);
                            } else {
                                self.created.push(camel);
                            }
                        }
                    }
                }
            }
        }
        g
    }
    fn drowned(&mut self, m: &mut Mob, g: Option<Group>, reason: Reason) -> Option<Group> {
        let g = self.zombie(m, g, reason);
        if m.extra.off_hand_id().is_none() && self.float() < 0.03 {
            set_item(m, OFFHAND, "minecraft:nautilus_shell");
            set_drop_chance(m, OFFHAND, 2.0);
        }
        let at = block(m);
        if matches!(reason, Reason::Natural | Reason::Structure)
            && m.extra.main_hand_id() == Some("minecraft:trident")
            && self.float() < 0.5
            && !m.is_baby()
            && !self
                .level
                .biome_tag("minecraft:more_frequent_drowned_spawns", at)
            && let Some(mut nautilus) = self.create("minecraft:zombie_nautilus", Reason::Jockey, m)
            && self.rider_kept(&mut nautilus, reason, None)
        {
            if reason == Reason::Structure {
                nautilus.persistent = true;
            }
            self.ride(m, &mut nautilus);
            self.created.push(nautilus);
        }
        g
    }
    fn skeleton(&mut self, m: &mut Mob, g: Option<Group>) -> Option<Group> {
        let g = self.mob(m, g);
        self.populate(m);
        self.enchant(m);
        m.extra.pick_up_loot = self.float() < 0.55 * self.special();
        self.halloween(m);
        if m.species() == Species::WitherSkeleton {
            set_base(m, Attr::AttackDamage, 4.0);
        }
        g
    }
    fn spider(&mut self, m: &mut Mob, g: Option<Group>, reason: Reason) -> Option<Group> {
        let mut g = self.mob(m, g);
        if self.int(100) == 0
            && let Some(mut skeleton) = self.create("minecraft:skeleton", Reason::Jockey, m)
            && self.rider_kept(&mut skeleton, reason, None)
        {
            self.ride(&mut skeleton, m);
            self.created.push(skeleton);
        }
        if g.is_none() {
            let mut effect = None;
            if self.difficulty.hard && self.float() < 0.1 * self.special() {
                effect = Some(super::spawning::spider_random_effect(self.random));
            }
            g = Some(Group::Spider(effect));
        }
        if let Some(Group::Spider(Some(effect))) = g {
            m.add_effect(effect, -1, 0);
        }
        g
    }
    /// `Raider` then `PatrollingMonster.finalizeSpawn`.
    fn raider(&mut self, m: &mut Mob, g: Option<Group>, reason: Reason) -> Option<Group> {
        let witch = m.species() == Species::Witch;
        super::raider::state_mut(m).can_join_raid = !witch || reason != Reason::Natural;
        if !matches!(reason, Reason::Patrol | Reason::Event | Reason::Structure)
            && self.float() < 0.06
            && super::raider::can_be_leader(m.species())
        {
            super::raider::state_mut(m).patrol_leader = true;
        }
        // PatrollingMonster.finalizeSpawn: the leader wears
        // `Raid.getOminousBannerInstance`, the patterned stack clients draw.
        if super::raider::state(m).is_some_and(|s| s.patrol_leader) {
            set_item(m, HEAD, super::raider::BANNER);
            super::raider::wear_banner(m);
        }
        if reason == Reason::Patrol {
            super::raider::state_mut(m).patrolling = true;
        }
        self.mob(m, g)
    }
    fn piglin(&mut self, m: &mut Mob, g: Option<Group>, reason: Reason) -> Option<Group> {
        if reason != Reason::Structure {
            if self.float() < 0.2 {
                set_baby(m, true);
            } else if !m.is_baby() {
                // createSpawnWeapon, from the piglin's own random.
                let r = &mut m.random;
                let weapon = if f64::from(r.next_float()) < 0.5 {
                    "minecraft:crossbow"
                } else if r.next_int_bound(10).unwrap_or(1) == 0 {
                    "minecraft:golden_spear"
                } else {
                    "minecraft:golden_sword"
                };
                set_item(m, MAINHAND, weapon);
            }
        }
        // PiglinAi.initMemories: HUNTED_RECENTLY for 30 to 120 seconds.
        let hunt = i64::from(self.uniform(600, 2400));
        m.extra.piglin.hunt_wait = Some(hunt);
        set_memory(m, "hunted_recently", 1, hunt);
        self.populate(m);
        self.enchant(m);
        self.mob(m, g)
    }
    fn strider(&mut self, m: &mut Mob, g: Option<Group>) -> Option<Group> {
        if m.is_baby() {
            return self.ageable(m, g);
        }
        let mut g = g;
        if self.int(30) == 0 && self.level.spawning_monsters() {
            if let Some(mut jockey) = self.create("minecraft:zombified_piglin", Reason::Jockey, m) {
                let baby = self.float() < 0.05;
                if !self.rider_kept(
                    &mut jockey,
                    Reason::Jockey,
                    Some(Group::Zombie {
                        baby,
                        jockey: false,
                        husk: None,
                    }),
                ) {
                    return self.ageable(m, Some(Group::Ageable(Ageable::chance(0.0))));
                }
                g = Some(self.strider_jockey(m, &mut jockey));
                set_item(&mut jockey, MAINHAND, "minecraft:warped_fungus_on_a_stick");
                set_item(m, SADDLE, "minecraft:saddle");
                set_drop_chance(m, SADDLE, 2.0);
                self.created.push(jockey);
            }
        } else if self.int(10) == 0 {
            if let Some(mut jockey) = self.create("minecraft:strider", Reason::Jockey, m) {
                set_age(&mut jockey, -24000, None);
                if !self.rider_kept(&mut jockey, Reason::Jockey, None) {
                    return self.ageable(m, Some(Group::Ageable(Ageable::chance(0.0))));
                }
                g = Some(self.strider_jockey(m, &mut jockey));
                self.created.push(jockey);
            }
        } else {
            g = Some(Group::Ageable(Ageable::chance(0.5)));
        }
        self.ageable(m, g)
    }
    /// `Strider.spawnJockey`.
    fn strider_jockey(&mut self, m: &mut Mob, jockey: &mut Mob) -> Group {
        jockey.position = m.position;
        jockey.yaw = m.yaw;
        self.ride(jockey, m);
        Group::Ageable(Ageable::chance(0.0))
    }
    /// `AbstractHorse.finalizeSpawn` with each `randomizeAttributes`.
    fn horse(&mut self, m: &mut Mob, g: Option<Group>) -> Option<Group> {
        let g = g.or(Some(Group::Ageable(Ageable::chance(0.2))));
        use Species as S;
        match m.species() {
            S::Horse => {
                let health = self.horse_health();
                set_base(m, Attr::MaxHealth, f64::from(health));
                let speed = self.horse_speed();
                set_base(m, Attr::MovementSpeed, speed);
                let jump = self.horse_jump();
                set_base(m, Attr::JumpStrength, jump);
            }
            S::Donkey | S::Mule | S::Llama | S::TraderLlama => {
                let health = self.horse_health();
                set_base(m, Attr::MaxHealth, f64::from(health));
            }
            S::SkeletonHorse => {
                let jump = self.horse_jump();
                set_base(m, Attr::JumpStrength, jump);
            }
            S::ZombieHorse => {
                let d = 0.066_666_666_666_666_67;
                let jump = 0.5
                    + self.random.next_double() * d
                    + self.random.next_double() * d
                    + self.random.next_double() * d;
                set_base(m, Attr::JumpStrength, jump);
                let speed = (9.0
                    + self.random.next_double()
                    + self.random.next_double()
                    + self.random.next_double())
                    / f64::from(42.16f32);
                set_base(m, Attr::MovementSpeed, speed);
            }
            _ => {}
        }
        self.ageable(m, g)
    }
    fn horse_health(&mut self) -> f32 {
        15.0 + self.int(8) as f32 + self.int(9) as f32
    }
    fn horse_speed(&mut self) -> f64 {
        (f64::from(0.45f32)
            + self.random.next_double() * 0.3
            + self.random.next_double() * 0.3
            + self.random.next_double() * 0.3)
            * 0.25
    }
    fn horse_jump(&mut self) -> f64 {
        f64::from(0.4f32)
            + self.random.next_double() * 0.2
            + self.random.next_double() * 0.2
            + self.random.next_double() * 0.2
    }
    fn villager_type(&mut self, m: &mut Mob) {
        if !super::villager::ext(m).is_some_and(|e| e.data_finalized) {
            let at = block(m);
            self.level
                .mob_maps()
                .villager_type(&self.level.biome(at))
                .apply(m);
            super::villager::ext_mut(m).data_finalized = true;
        }
    }
    /// `VariantUtils.selectVariantToSpawn` into `variant`, by registry name.
    fn variant(&mut self, m: &mut Mob, registry: fn(&SpawnRegistries) -> &VariantRegistry) {
        let r = registry(self.level.spawn_data().registries);
        let at = block(m);
        if let Some(i) = r.select(&*self.level, at, self.random) {
            m.extra.variant = variant_index(m.species(), &r.names[i]);
        }
    }
    fn sound(&mut self, m: &mut Mob, registry: fn(&SpawnRegistries) -> &VariantRegistry) {
        let r = registry(self.level.spawn_data().registries);
        let i = r.random(self.random);
        let name = r.names.get(i).map_or("", String::as_str);
        m.extra.sound_variant = Some(sound_index(m.species(), name).unwrap_or(0));
    }

    /// `finalizeSpawn` of the mob's class.
    pub fn finalize(&mut self, m: &mut Mob, reason: Reason, g: Option<Group>) -> Option<Group> {
        use Species as S;
        let s = m.species();
        match s {
            S::Pig | S::Cow | S::Chicken => {
                let (v, sound): (
                    fn(&SpawnRegistries) -> &VariantRegistry,
                    fn(&SpawnRegistries) -> &VariantRegistry,
                ) = match s {
                    S::Pig => (|r| &r.pig, |r| &r.pig_sound),
                    S::Cow => (|r| &r.cow, |r| &r.cow_sound),
                    _ => (|r| &r.chicken, |r| &r.chicken_sound),
                };
                self.variant(m, v);
                self.sound(m, sound);
                self.ageable(m, g)
            }
            S::Cat => {
                let g = self.ageable(m, g);
                self.variant(m, |r| &r.cat);
                self.sound(m, |r| &r.cat_sound);
                g
            }
            S::Wolf => {
                let g = match g {
                    Some(Group::Wolf(a, v)) => {
                        m.extra.variant = v;
                        Some(Group::Wolf(a, v))
                    }
                    other => {
                        let r = &self.level.spawn_data().registries.wolf;
                        let at = block(m);
                        match r.select(&*self.level, at, self.random) {
                            Some(i) => {
                                let v = variant_index(s, &r.names[i]);
                                m.extra.variant = v;
                                Some(Group::Wolf(Ageable::babies(false), v))
                            }
                            None => other,
                        }
                    }
                };
                self.sound(m, |r| &r.wolf_sound);
                self.ageable(m, g)
            }
            S::Frog => {
                self.variant(m, |r| &r.frog);
                let jump = self.uniform(100, 140);
                set_memory(m, "long_jump_cooling_down", i64::from(jump), i64::MAX);
                self.ageable(m, g)
            }
            S::ZombieNautilus => {
                self.variant(m, |r| &r.zombie_nautilus);
                let cooldown = self.uniform(2400, 3600);
                set_memory(m, "attack_target_cooldown", i64::from(cooldown), i64::MAX);
                m.extra.counter = cooldown;
                self.ageable(m, g)
            }
            S::Nautilus => {
                let cooldown = self.uniform(2400, 3600);
                set_memory(m, "attack_target_cooldown", i64::from(cooldown), i64::MAX);
                m.extra.counter = cooldown;
                self.ageable(m, g)
            }
            S::Sheep => {
                let climate = if self
                    .level
                    .biome_tag("minecraft:spawns_warm_variant_farm_animals", block(m))
                {
                    Climate::Warm
                } else if self
                    .level
                    .biome_tag("minecraft:spawns_cold_variant_farm_animals", block(m))
                {
                    Climate::Cold
                } else {
                    Climate::Temperate
                };
                m.extra.color = super::farm::sheep_color(climate, self.random);
                self.ageable(m, g)
            }
            S::Rabbit => {
                let at = block(m);
                let mut variant = super::rabbit::random_variant(
                    self.level.biome_tag("minecraft:spawns_white_rabbits", at),
                    self.level.biome_tag("minecraft:spawns_gold_rabbits", at),
                    self.random,
                );
                let g = match g {
                    Some(Group::Rabbit(a, v)) => {
                        variant = v;
                        Group::Rabbit(a, v)
                    }
                    _ => Group::Rabbit(Ageable::chance(1.0), variant),
                };
                super::rabbit::set_variant(m, variant);
                self.ageable(m, Some(g))
            }
            S::Horse => {
                let (g, variant) = match g {
                    Some(Group::Horse(a, v)) => (Group::Horse(a, v), v),
                    _ => {
                        let v = self.int(7) as u8;
                        (Group::Horse(Ageable::babies(true), v), v)
                    }
                };
                let markings = self.int(5) as u8;
                m.extra.variant = variant;
                m.extra.variant2 = markings;
                self.horse(m, Some(g))
            }
            S::Llama | S::TraderLlama => {
                let mut g = g;
                if s == S::TraderLlama {
                    if reason == Reason::Event {
                        set_age(m, 0, None);
                    }
                    if g.is_none() {
                        g = Some(Group::Ageable(Ageable::babies(false)));
                    }
                }
                let max = if self.float() < 0.04 { 5 } else { 3 };
                m.extra.variant2 = (1 + self.int(max)) as u8;
                let g = match g {
                    Some(Group::Llama(a, v)) => {
                        m.extra.variant = v;
                        Group::Llama(a, v)
                    }
                    _ => {
                        let v = self.int(4) as u8;
                        m.extra.variant = v;
                        Group::Llama(Ageable::babies(true), v)
                    }
                };
                self.horse(m, Some(g))
            }
            S::Donkey | S::Mule | S::SkeletonHorse => self.horse(m, g),
            S::ZombieHorse => {
                if reason == Reason::Natural
                    && let Some(mut zombie) = self.create("minecraft:zombie", Reason::Jockey, m)
                    && self.rider_kept(&mut zombie, reason, None)
                {
                    set_item(&mut zombie, MAINHAND, "minecraft:iron_spear");
                    self.ride(&mut zombie, m);
                    self.created.push(zombie);
                }
                self.horse(m, g)
            }
            S::Camel | S::CamelHusk => {
                let now = self.level.game_time();
                m.extra.pose_change_tick = (now - 52 - 1).max(0);
                super::camel::reset_pose_to_full_stand(m);
                self.horse(m, g)
            }
            S::Goat => {
                goat_init_memories(m, self.random);
                m.extra.screaming = self.random.next_double() < 0.02;
                age_boundary_reached(m, None);
                if !m.is_baby() && self.float() < 0.1 {
                    let left = self.random.next_boolean();
                    m.extra.lost_horns[usize::from(!left)] = true;
                }
                self.ageable(m, g)
            }
            S::Panda => {
                let main = panda_gene(self.int(16));
                let hidden = panda_gene(self.int(16));
                m.extra.variant = main;
                m.extra.variant2 = hidden;
                super::panda::set_attributes(m);
                self.ageable(m, g.or(Some(Group::Ageable(Ageable::chance(0.2)))))
            }
            S::PolarBear | S::Ocelot => {
                self.ageable(m, g.or(Some(Group::Ageable(Ageable::chance(1.0)))))
            }
            S::Fox => {
                let at = block(m);
                let mut variant = u8::from(self.level.biome_tag("minecraft:spawns_snow_foxes", at));
                let mut baby = false;
                let g = match g {
                    Some(Group::Fox(a, v)) => {
                        variant = v;
                        baby = a.size >= 2;
                        Group::Fox(a, v)
                    }
                    _ => Group::Fox(Ageable::babies(false), variant),
                };
                m.extra.variant = variant;
                if baby {
                    set_age(m, -24000, None);
                }
                self.populate(m);
                self.ageable(m, Some(g))
            }
            S::Parrot => {
                m.extra.variant = self.int(5) as u8;
                self.ageable(m, g.or(Some(Group::Ageable(Ageable::babies(false)))))
            }
            S::Axolotl => {
                if reason == Reason::Bucket {
                    return g;
                }
                let mut baby = false;
                let g = match g {
                    Some(Group::Axolotl(a, types)) => {
                        baby = a.size >= 2;
                        Group::Axolotl(a, types)
                    }
                    _ => {
                        let a = self.int(4) as u8;
                        let b = self.int(4) as u8;
                        Group::Axolotl(Ageable::babies(false), [a, b])
                    }
                };
                if let Group::Axolotl(_, types) = g {
                    m.extra.variant = types[self.int(2) as usize];
                }
                if baby {
                    set_age(m, -24000, None);
                }
                self.ageable(m, Some(g))
            }
            S::Squid | S::GlowSquid => {
                self.ageable(m, g.or(Some(Group::Ageable(Ageable::chance(0.05)))))
            }
            S::Dolphin => {
                m.air = 4800;
                m.head_pitch = 0.0;
                self.ageable(m, g.or(Some(Group::Ageable(Ageable::chance(0.1)))))
            }
            S::Turtle => {
                m.extra.home = Some(block(m));
                self.ageable(m, g)
            }
            S::Villager | S::WanderingTrader => {
                if s == S::Villager {
                    if reason == Reason::Breeding {
                        m.extra.profession = Default::default();
                    }
                    self.villager_type(m);
                }
                self.ageable(m, g.or(Some(Group::Ageable(Ageable::babies(false)))))
            }
            S::Hoglin => {
                if m.kind.always_baby || self.float() < 0.2 {
                    set_baby(m, true);
                }
                self.ageable(m, g)
            }
            S::Zoglin => {
                if m.kind.always_baby || self.float() < 0.2 {
                    set_baby(m, true);
                }
                self.mob(m, g)
            }
            S::Strider => self.strider(m, g),
            S::Slime | S::MagmaCube | S::SulfurCube => {
                let g = if s == S::SulfurCube {
                    g
                } else {
                    g.or(Some(Group::Ageable(Ageable::babies(false))))
                };
                let g = self.ageable(m, g);
                if s == S::SulfurCube {
                    let size = if m.is_baby() { 1 } else { 2 };
                    sulfur_size(m, size);
                } else {
                    let mut scale = self.int(3);
                    if scale < 2 && self.float() < 0.5 * self.special() {
                        scale += 1;
                    }
                    cube_size(m, 1 << scale);
                }
                g
            }
            S::Cod | S::Salmon | S::TropicalFish => {
                if s == S::Salmon {
                    // A weighted list (small 30, medium 50, large 15) on the
                    // salmon's own random.
                    let r = m.random.next_int_bound(95).unwrap_or(0);
                    m.extra.variant = if r < 30 {
                        0
                    } else if r < 80 {
                        1
                    } else {
                        2
                    };
                }
                let given = g;
                self.mob(m, None);
                let g = match given {
                    None => Group::School(m.id, None),
                    Some(Group::School(leader, v)) => {
                        m.extra.leader = Some(leader);
                        Group::School(leader, v)
                    }
                    Some(other) => other,
                };
                if s != S::TropicalFish {
                    return Some(g);
                }
                let (g, (p, b, c)) = match g {
                    Group::School(leader, Some(v)) => (Group::School(leader, Some(v)), v),
                    other => {
                        if f64::from(self.float()) < 0.9 {
                            let v = super::aquatic::COMMON_TROPICAL[self.int(22) as usize];
                            (Group::School(m.id, Some(v)), v)
                        } else {
                            m.extra.lone = true;
                            let p = self.int(12) as u8;
                            let b = self.int(16) as u8;
                            let c = self.int(16) as u8;
                            (other, (p, b, c))
                        }
                    }
                };
                m.extra.variant = p;
                m.extra.variant2 = b;
                m.extra.variant3 = c;
                Some(g)
            }
            // RangedZombie inherits Zombie.finalizeSpawn; its own
            // populateDefaultEquipmentSlots gives the ice ball.
            S::Zombie | S::ZombifiedPiglin | S::Frostbite => self.zombie(m, g, reason),
            S::ZombieVillager => {
                // `ZombieVillager.finalizeSpawn` chooses the villager type and
                // nothing else: the profession came from the constructor.
                self.villager_type(m);
                // The profession is drawn at construction, not finalizeSpawn.
                self.zombie(m, g, reason)
            }
            S::Husk => self.husk(m, g, reason),
            S::Drowned => self.drowned(m, g, reason),
            s if skeleton(s) => self.skeleton(m, g),
            S::Spider => self.spider(m, g, reason),
            // CaveSpider.finalizeSpawn returns at once.
            S::CaveSpider => g,
            S::Pillager => {
                self.populate(m);
                self.enchant(m);
                self.raider(m, g, reason)
            }
            S::Vindicator => {
                let g = self.raider(m, g, reason);
                self.populate(m);
                self.enchant(m);
                g
            }
            S::Illusioner => {
                set_item(m, MAINHAND, "minecraft:bow");
                self.raider(m, g, reason)
            }
            s if raider(s) => self.raider(m, g, reason),
            S::Piglin => self.piglin(m, g, reason),
            S::PiglinBrute => {
                let home = block(m);
                m.extra.home = Some(home);
                set_memory(m, "home", 0, i64::MAX);
                self.populate(m);
                self.mob(m, g)
            }
            S::Vex => {
                self.populate(m);
                self.enchant(m);
                self.mob(m, g)
            }
            S::Warden => {
                super::warden::finalize(m, reason == Reason::Triggered, &mut Vec::new());
                set_memory(m, "dig_cooldown", 0, 1200);
                if reason == Reason::Triggered {
                    set_memory(m, "is_emerging", 0, super::warden::EMERGE_DURATION);
                }
                self.mob(m, g)
            }
            S::Phantom => {
                let at = block(m);
                m.extra.home = Some([at[0], at[1] + 5, at[2]]);
                m.extra.size = 0;
                self.mob(m, g)
            }
            S::Shulker => {
                m.yaw = 0.0;
                m.head_yaw = 0.0;
                m.previous_yaw = 0.0;
                m.previous_head_yaw = 0.0;
                self.mob(m, g)
            }
            _ if ageable(s) => self.ageable(m, g),
            _ => self.mob(m, g),
        }
    }
}

/// `Mob.finalizeSpawn` of a fresh mob. Returns the group data for the next
/// mob of the pack.
pub fn finalize<L: FinalizeLevel + ?Sized, R: RandomSource>(
    cx: &mut Ctx<'_, L, R>,
    m: &mut Mob,
    reason: Reason,
    g: Option<Group>,
) -> Option<Group> {
    cx.finalize(m, reason, g)
}

fn block(m: &Mob) -> [i32; 3] {
    m.position.components().map(horizon_core::jmath::floor_i32)
}
/// A brain memory finalizeSpawn sets: value and ticks until it expires.
fn set_memory(m: &mut Mob, name: &'static str, value: i64, ttl: i64) {
    match m.extra.memories.iter_mut().find(|x| x.0 == name) {
        Some(x) => *x = (name, value, ttl),
        None => m.extra.memories.push((name, value, ttl)),
    }
}
/// `GoatAi.initMemories`: a long jump cooldown (600 to 1200 ticks) and a ram
/// cooldown (600 to 6000), drawn from `random`.
pub fn goat_init_memories(m: &mut Mob, random: &mut impl RandomSource) {
    let jump = random.next_int_between_inclusive(600, 1200).unwrap_or(600);
    set_memory(m, "long_jump_cooling_down", i64::from(jump), i64::MAX);
    let ram = random.next_int_between_inclusive(600, 6000).unwrap_or(600);
    set_memory(m, "ram_cooldown_ticks", i64::from(ram), i64::MAX);
}
/// `Panda.Gene.getRandom` (enum order: normal, lazy, worried, playful,
/// brown, weak, aggressive).
pub fn panda_gene(roll: i32) -> u8 {
    match roll {
        0 => 1,
        1 => 2,
        2 => 3,
        4 => 6,
        r if r < 9 => 5,
        r if r < 11 => 4,
        _ => 0,
    }
}
/// `Panda.Gene.getVariantFromGenes`: a recessive gene shows when both match.
pub fn panda_variant(main: u8, hidden: u8) -> u8 {
    let recessive = matches!(main, 4 | 5);
    if recessive && main != hidden { 0 } else { main }
}
/// `AbstractCubeMob.setSize(size, true)` for slimes and magma cubes.
/// `SulfurCube.setSize(size, true)`.
fn sulfur_size(m: &mut Mob, size: i32) {
    super::sulfur_cube::set_size(m, size, true);
}
fn cube_size(m: &mut Mob, size: i32) {
    super::cube::set_size(m, size);
}
/// `Parrot.Variant`'s names, in id order.
const PARROT_VARIANTS: [&str; 5] = ["red_blue", "blue", "green", "yellow_blue", "gray"];
/// `Rabbit.Variant`'s names for ids 0 to 5; `evil` is id 99.
const RABBIT_VARIANTS: [&str; 6] = ["brown", "white", "black", "white_splotched", "gold", "salt"];
/// `Fox.Variant`'s names, in id order.
const FOX_VARIANTS: [&str; 2] = ["red", "snow"];
/// The variant registry a species' `variant` indexes (the seven that call
/// `VariantUtils.selectVariantToSpawn`), and how many entries the game's own has:
/// an entry a pack or a mod adds takes an index after those.
fn variant_registry(s: Species) -> Option<(&'static str, usize)> {
    Some(match s {
        Species::Pig => ("pig_variant", 3),
        Species::Cow => ("cow_variant", 3),
        Species::Chicken => ("chicken_variant", 3),
        Species::Frog => ("frog_variant", 3),
        Species::Cat => ("cat_variant", super::tame::CAT_VARIANTS.len()),
        Species::Wolf => ("wolf_variant", super::tame::WOLF_VARIANTS.len()),
        Species::ZombieNautilus => ("zombie_nautilus_variant", super::nautilus::VARIANTS.len()),
        _ => return None,
    })
}
/// The sound variant registry a species' `sound_variant` indexes.
fn sound_registry(s: Species) -> Option<&'static str> {
    Some(match s {
        Species::Pig => "pig_sound_variant",
        Species::Cow => "cow_sound_variant",
        Species::Chicken => "chicken_sound_variant",
        Species::Cat => "cat_sound_variant",
        Species::Wolf => "wolf_sound_variant",
        _ => return None,
    })
}
/// Gives the entry `id` of the variant registry `dir` the index its mobs keep,
/// when it is none of the game's own entries (`pack_variants::add`). Whether the
/// entry has an index: false when its registry has no room left.
fn add_variant_entry(dir: &'static str, id: &str) -> bool {
    let name = super::pack_variants::short(id);
    const SPECIES: [Species; 7] = [
        Species::Pig,
        Species::Cow,
        Species::Chicken,
        Species::Frog,
        Species::Cat,
        Species::Wolf,
        Species::ZombieNautilus,
    ];
    for s in SPECIES {
        if let Some((registry, builtin)) = variant_registry(s).filter(|(r, _)| *r == dir) {
            return builtin_variant_index(s, name).is_some()
                || super::pack_variants::add(
                    registry,
                    id,
                    |n| builtin_variant_index(s, n).is_some(),
                    256 - builtin,
                )
                .is_some();
        }
        if sound_registry(s) == Some(dir) {
            let builtin = sound_variants(s);
            return builtin.contains(&name)
                || super::pack_variants::add(
                    dir,
                    id,
                    |n| builtin.contains(&n),
                    256 - builtin.len(),
                )
                .is_some();
        }
    }
    true
}
/// [`variant_index`] of an entry a server's registry names: one the game does
/// not know yet (a pack's, sent with the registries) takes an index first.
pub fn add_variant(s: Species, name: &str) -> u8 {
    if let Some((registry, _)) = variant_registry(s) {
        add_variant_entry(registry, name);
    }
    variant_index(s, name)
}
/// [`sound_index`] of an entry a registry names, as [`add_variant`]: one the
/// game does not know yet takes an index first.
pub fn add_sound_index(s: Species, name: &str) -> Option<u8> {
    if let Some(registry) = sound_registry(s) {
        add_variant_entry(registry, name);
    }
    sound_index(s, name)
}
/// The index the game keeps for a variant registry entry: 0 (the default) for
/// a name the registry doesn't have.
pub fn variant_index(s: Species, name: &str) -> u8 {
    find_variant_index(s, name).unwrap_or(0)
}
/// [`find_variant_index`] of a name a save holds (`VariantUtils.readVariant`):
/// an entry a pack or a mod added counts only when the open world's registry
/// has it, though another world of this process gave it an index.
pub fn world_variant_index(s: Species, name: &str) -> Option<u8> {
    let i = find_variant_index(s, name)?;
    let (registry, builtin) = variant_registry(s)?;
    ((i as usize) < builtin || super::pack_variants::world_has(registry, name)).then_some(i)
}
/// [`sound_index`] of a name a save holds, as [`world_variant_index`].
pub fn world_sound_index(s: Species, name: &str) -> Option<u8> {
    let i = sound_index(s, name)?;
    ((i as usize) < sound_variants(s).len()
        || super::pack_variants::world_has(sound_registry(s)?, name))
    .then_some(i)
}
/// [`variant_index`], None for a name the registry doesn't have.
pub fn find_variant_index(s: Species, name: &str) -> Option<u8> {
    let name = super::pack_variants::short(name);
    if let Some(i) = builtin_variant_index(s, name) {
        return Some(i as u8);
    }
    let (registry, builtin) = variant_registry(s)?;
    super::pack_variants::added_index(registry, name).map(|i| (builtin + i) as u8)
}
/// The game's own index of a variant (`name` without the `minecraft:` namespace).
fn builtin_variant_index(s: Species, name: &str) -> Option<usize> {
    match s {
        Species::Cat => super::tame::CAT_VARIANTS.iter().position(|v| *v == name),
        Species::Wolf => super::tame::WOLF_VARIANTS.iter().position(|v| v.0 == name),
        // Rabbit.Variant and Parrot.Variant, in their registry order.
        Species::Rabbit => match name {
            "brown" => Some(0),
            "white" => Some(1),
            "black" => Some(2),
            "white_splotched" => Some(3),
            "gold" => Some(4),
            "salt" => Some(5),
            "evil" => Some(99),
            _ => None,
        },
        Species::Parrot => PARROT_VARIANTS.iter().position(|v| *v == name),
        Species::ZombieNautilus => super::nautilus::VARIANTS.iter().position(|v| *v == name),
        // MushroomCow.Variant: red is the codec's default, brown the other.
        Species::Mooshroom => ["red", "brown"].iter().position(|v| *v == name),
        // Fox.Variant, read from a `minecraft:fox/variant` component; the save
        // keeps the same two names under `Type`.
        Species::Fox => FOX_VARIANTS.iter().position(|v| *v == name),
        // Axolotl.Variant and Salmon.Variant, read from their components.
        Species::Axolotl => crate::entity_nbt::AXOLOTL_VARIANTS
            .iter()
            .position(|v| *v == name),
        // Salmon.Variant.DEFAULT is medium.
        Species::Salmon => crate::entity_nbt::SALMON_SIZES
            .iter()
            .position(|v| *v == name)
            .or(Some(1)),
        // Horse.Variant and Llama.Variant, the coat colours their
        // `.../variant` components carry; a trader llama inherits the llama's.
        Species::Horse => super::equine::VARIANT_NAMES.iter().position(|v| *v == name),
        Species::Llama | Species::TraderLlama => {
            super::llama::VARIANTS.iter().position(|v| *v == name)
        }
        _ => ["temperate", "warm", "cold"]
            .iter()
            .position(|v| *v == name),
    }
}
/// The variant data component a mob reports (`Entity.get`, e.g.
/// `Wolf.get(DataComponents.WOLF_VARIANT)`): component id and registry entry.
pub fn variant_component(m: &Mob) -> Option<(&'static str, String)> {
    species_variant_component(m.species(), m.extra.variant)
}
/// [`variant_component`] of a species with the game's variant index: the
/// registry variants, and the enum ones `Parrot.get`, `Rabbit.get`, `Fox.get`,
/// `Axolotl.get` and `Salmon.get` answer.
pub fn species_variant_component(s: Species, variant: u8) -> Option<(&'static str, String)> {
    let component = match s {
        Species::Wolf => "minecraft:wolf/variant",
        Species::Cat => "minecraft:cat/variant",
        Species::Frog => "minecraft:frog/variant",
        Species::Parrot => "minecraft:parrot/variant",
        Species::Rabbit => "minecraft:rabbit/variant",
        Species::Fox => "minecraft:fox/variant",
        Species::Axolotl => "minecraft:axolotl/variant",
        Species::Salmon => "minecraft:salmon/size",
        Species::Pig => "minecraft:pig/variant",
        Species::Cow => "minecraft:cow/variant",
        Species::Mooshroom => "minecraft:mooshroom/variant",
        Species::Chicken => "minecraft:chicken/variant",
        Species::ZombieNautilus => "minecraft:zombie_nautilus/variant",
        Species::Horse => "minecraft:horse/variant",
        Species::Llama | Species::TraderLlama => "minecraft:llama/variant",
        _ => return None,
    };
    Some((
        component,
        super::pack_variants::qualified(variant_name(s, variant)),
    ))
}
/// Whether the mob's save keeps its variant under `variant` — the registry
/// id `VariantUtils.writeVariant` stores — rather than under its own key (a
/// fox's and a mooshroom's `Type`) or a packed int (a horse's and a llama's
/// `Variant`). Only these seven classes call `writeVariant`, so reporting the
/// component does not mean the save carries the name.
pub fn saves_variant_name(s: Species) -> bool {
    matches!(
        s,
        Species::Wolf
            | Species::Cat
            | Species::Frog
            | Species::Pig
            | Species::Cow
            | Species::Chicken
            | Species::ZombieNautilus
    )
}
/// The `*_sound_variant` registry of a species, in registry order.
pub fn sound_variants(s: Species) -> &'static [&'static str] {
    match s {
        Species::Pig => &["big", "classic", "mini"],
        Species::Cow => &["classic", "moody"],
        Species::Chicken => &["classic", "picky"],
        Species::Cat => &["classic", "royal"],
        Species::Wolf => &["angry", "big", "classic", "cute", "grumpy", "puglin", "sad"],
        _ => &[],
    }
}
/// The index the game keeps for a sound variant: the place in the game's own
/// [`sound_variants`], or after them for an entry a pack or a mod added.
pub fn sound_index(s: Species, name: &str) -> Option<u8> {
    let name = super::pack_variants::short(name);
    let builtin = sound_variants(s);
    if let Some(i) = builtin.iter().position(|v| *v == name) {
        return Some(i as u8);
    }
    let i = super::pack_variants::added_index(sound_registry(s)?, name)?;
    Some((builtin.len() + i) as u8)
}
/// `Registry.getRandom` of the open world's sound variant registry of a species
/// (`WolfSoundVariants.pickRandomSoundVariant`): one draw over all its entries,
/// as the game's index. The game's own entries before a world installs its own.
/// A completed draw whose entry has no index (the registry filled past what a
/// byte holds) is drawn as the species' default, as `pack_variants::add`
/// promises: the draw happened, so the answer is Some, never a second draw.
pub fn random_sound_variant(s: Species, random: &mut impl RandomSource) -> Option<u8> {
    let names = sound_registry(s).and_then(super::pack_variants::sound_names);
    let count = names.as_ref().map_or(sound_variants(s).len(), Vec::len);
    let i = random.next_int_bound(count as i32).ok()? as usize;
    match names {
        Some(names) => Some(picked_sound_index(s, &names[i])),
        None => Some(i as u8),
    }
}
/// The index of a completed sound-variant selection: its entry's, or the
/// species' `classic` (index 0 where a species has none) when the entry's
/// index is unrepresentable.
fn picked_sound_index(s: Species, name: &str) -> u8 {
    sound_index(s, name).unwrap_or_else(|| {
        sound_variants(s)
            .iter()
            .position(|v| *v == "classic")
            .map_or(0, |i| i as u8)
    })
}
/// The sound variant entry at the game's index (without `minecraft:`).
pub fn sound_name(s: Species, index: u8) -> Option<&'static str> {
    let builtin = sound_variants(s);
    match builtin.get(index as usize) {
        Some(name) => Some(name),
        None => {
            super::pack_variants::added_name(sound_registry(s)?, index as usize - builtin.len())
        }
    }
}
/// A sound of the mob's `*_sound_variant` set (`Pig.getSoundSet`,
/// `Wolf.getSoundSet`, `Cat.getSoundSet`, ...): `kind` is the sound's key
/// (`ambient`, `hurt`, `step`, `growl`, `purreow`...). Babies use the species'
/// baby set (cows have none); an adult's set is `entity.<species>.*` for
/// `classic` and `entity.<species>_<variant>.*` otherwise, except the
/// footsteps that every variant shares (not the cow's). None for a species
/// without sound variants.
pub fn variant_sound(m: &Mob, kind: &str) -> Option<&'static str> {
    use std::{collections::HashMap, sync::Mutex};
    let species = m.species();
    let name = match species {
        Species::Pig => "pig",
        Species::Cow => "cow",
        Species::Chicken => "chicken",
        Species::Wolf => "wolf",
        Species::Cat => "cat",
        _ => return None,
    };
    let variant = m
        .extra
        .sound_variant
        .and_then(|i| sound_name(species, i))
        .unwrap_or("classic");
    // A sound set a pack or a mod defines (`*SoundVariant`'s sound events).
    let packed = sound_registry(species)
        .and_then(|r| super::pack_variants::sound(r, variant, kind, m.is_baby()));
    let id = if let Some(id) = packed {
        id
    } else if m.is_baby() && species != Species::Cow {
        format!("entity.baby_{name}.{kind}")
    } else if variant == "classic" || (kind == "step" && species != Species::Cow) {
        format!("entity.{name}.{kind}")
    } else {
        format!("entity.{name}_{variant}.{kind}")
    };
    // A handful of ids in all: keep each one as a `&'static str`.
    static IDS: Mutex<Option<HashMap<String, &'static str>>> = Mutex::new(None);
    let mut ids = IDS.lock().ok()?;
    let ids = ids.get_or_insert_default();
    Some(
        *ids.entry(id)
            .or_insert_with_key(|k| Box::leak(k.clone().into_boxed_str())),
    )
}
/// The look its variant registry entry gives `m` (`PigRenderer.extractRenderState`
/// reads `entity.getVariant().value()`): the textures and model the server's
/// registry names for it, None before a server sent the registry or for a
/// species without one.
pub fn variant_look(m: &Mob) -> Option<super::pack_variants::VariantLook> {
    use super::pack_variants::VariantLook;
    type Cache = (u64, Vec<(Species, u8, Option<VariantLook>)>);
    // Drawing asks for every visible mob each frame, and the registries
    // change only when a server sends them: the answers per species and
    // index, kept until `pack_variants::generation` moves.
    thread_local! {
        static CACHE: std::cell::RefCell<Cache> = const { std::cell::RefCell::new((u64::MAX, Vec::new())) };
    }
    const KEPT: usize = 64;
    let species = m.species();
    variant_registry(species)?;
    let generation = super::pack_variants::generation();
    let key = (species, m.extra.variant);
    if let Some(found) = CACHE.with_borrow(|(at, kept)| {
        (*at == generation)
            .then(|| kept.iter().find(|e| (e.0, e.1) == key).map(|e| e.2))
            .flatten()
    }) {
        return found;
    }
    let look = uncached_variant_look(m);
    CACHE.with_borrow_mut(|(at, kept)| {
        if *at != generation {
            *at = generation;
            kept.clear();
        }
        if kept.len() < KEPT {
            kept.push((key.0, key.1, look));
        }
    });
    look
}
fn uncached_variant_look(m: &Mob) -> Option<super::pack_variants::VariantLook> {
    let (registry, builtin) = variant_registry(m.species())?;
    let i = m.extra.variant as usize;
    // Only an index the registry actually has (a builtin or an added entry)
    // resolves to a name; an out-of-range index names no entry, so it draws
    // with the fallback tables' clamp instead of the default entry's look.
    let name = if i < builtin {
        variant_name(m.species(), m.extra.variant)
    } else {
        super::pack_variants::added_name(registry, i - builtin)?
    };
    super::pack_variants::look(registry, name)
}
/// The registry name of the game's variant index.
pub fn variant_name(s: Species, index: u8) -> &'static str {
    let i = index as usize;
    // An entry a pack or a mod added: its name, with its namespace outside `minecraft`.
    if let Some((registry, builtin)) = variant_registry(s)
        && let Some(name) = i
            .checked_sub(builtin)
            .and_then(|i| super::pack_variants::added_name(registry, i))
    {
        return name;
    }
    match s {
        Species::Cat => super::tame::CAT_VARIANTS.get(i).copied().unwrap_or("black"),
        Species::Wolf => super::tame::WOLF_VARIANTS.get(i).map_or("pale", |v| v.0),
        Species::ZombieNautilus => super::nautilus::VARIANTS
            .get(i)
            .copied()
            .unwrap_or("temperate"),
        Species::Mooshroom => ["red", "brown"].get(i).copied().unwrap_or("red"),
        Species::Parrot => PARROT_VARIANTS.get(i).copied().unwrap_or("red_blue"),
        Species::Rabbit if index == 99 => "evil",
        Species::Rabbit => RABBIT_VARIANTS.get(i).copied().unwrap_or("brown"),
        Species::Fox => FOX_VARIANTS.get(i).copied().unwrap_or("red"),
        Species::Axolotl => crate::entity_nbt::AXOLOTL_VARIANTS
            .get(i)
            .copied()
            .unwrap_or("lucy"),
        Species::Salmon => crate::entity_nbt::SALMON_SIZES
            .get(i)
            .copied()
            .unwrap_or("medium"),
        Species::Horse => super::equine::VARIANT_NAMES
            .get(i)
            .copied()
            .unwrap_or("white"),
        Species::Llama | Species::TraderLlama => {
            super::llama::VARIANTS.get(i).copied().unwrap_or("creamy")
        }
        _ => ["temperate", "warm", "cold"]
            .get(i)
            .copied()
            .unwrap_or("temperate"),
    }
}
/// `VillagerType.BY_BIOME` (index into `render::VILLAGER_TYPES`: plains,
/// desert, jungle, savanna, snow, swamp, taiga); other biomes are plains.
pub const BIOME_VILLAGER_TYPES: &[(&str, u8)] = &[
    ("badlands", 1),
    ("desert", 1),
    ("eroded_badlands", 1),
    ("wooded_badlands", 1),
    ("bamboo_jungle", 2),
    ("jungle", 2),
    ("sparse_jungle", 2),
    ("savanna_plateau", 3),
    ("savanna", 3),
    ("windswept_savanna", 3),
    ("deep_frozen_ocean", 4),
    ("frozen_ocean", 4),
    ("frozen_river", 4),
    ("ice_spikes", 4),
    ("snowy_beach", 4),
    ("snowy_taiga", 4),
    ("snowy_plains", 4),
    ("grove", 4),
    ("snowy_slopes", 4),
    ("frozen_peaks", 4),
    ("jagged_peaks", 4),
    ("swamp", 5),
    ("mangrove_swamp", 5),
    ("old_growth_spruce_taiga", 6),
    ("old_growth_pine_taiga", 6),
    ("windswept_gravelly_hills", 6),
    ("windswept_hills", 6),
    ("taiga", 6),
    ("windswept_forest", 6),
];
/// `VillagerType.byBiome` over vanilla's table.
pub fn villager_type(biome: &str) -> u8 {
    let biome = biome.strip_prefix("minecraft:").unwrap_or(biome);
    BIOME_VILLAGER_TYPES
        .iter()
        .find(|(b, _)| *b == biome)
        .map_or(0, |(_, t)| *t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peaceful_type_check_rejects_frostbite_but_not_passive_mobs() {
        assert!(!allowed_in_peaceful("minecraft:frostbite"));
        assert!(!allowed_in_peaceful("frostbite"));
        assert!(allowed_in_peaceful("minecraft:pig"));
        assert!(allowed_in_peaceful("chicken"));
    }

    /// A mod's replacement of a game sound file in the resource root is the
    /// winning file, so its sounds are the entry's; the game's own files
    /// still give the sounds their names derive.
    #[test]
    fn a_root_replacement_of_a_game_sound_file_supplies_its_sounds() {
        let root =
            std::env::temp_dir().join(format!("horizon-sound-variant-root-{}", std::process::id()));
        let cow = root.join("data/minecraft/cow_sound_variant");
        let pig = root.join("data/minecraft/pig_sound_variant");
        std::fs::create_dir_all(&cow).unwrap();
        std::fs::create_dir_all(&pig).unwrap();
        std::fs::write(
            cow.join("classic.json"),
            r#"{"ambient_sound": "test:moo", "death_sound": "test:moo_death"}"#,
        )
        .unwrap();
        std::fs::write(
            pig.join("classic.json"),
            r#"{"adult_sounds": {"ambient_sound": "minecraft:entity.pig.ambient"},
                "baby_sounds": {"ambient_sound": "minecraft:entity.baby_pig.ambient"}}"#,
        )
        .unwrap();
        let registries = SpawnRegistries::load(&root);
        std::fs::remove_dir_all(&root).ok();
        let set = |dir: &'static str, name: &str, kind: &str, baby: bool| {
            registries
                .sound_sets
                .iter()
                .find(|(d, _)| *d == dir)
                .and_then(|(_, sounds)| sounds.sets.get(name))
                .and_then(|sounds| sounds.sound(kind, baby))
                .map(str::to_owned)
        };
        assert_eq!(
            set("cow_sound_variant", "classic", "ambient", false).as_deref(),
            Some("test:moo")
        );
        assert_eq!(
            set("pig_sound_variant", "classic", "ambient", false).as_deref(),
            Some("entity.pig.ambient")
        );
        assert_eq!(
            set("pig_sound_variant", "classic", "ambient", true).as_deref(),
            Some("entity.baby_pig.ambient")
        );
    }

    /// A reload keeps the variant entries but rebuilds the biome tags: the
    /// refreshed membership is what conditions then read.
    #[test]
    fn refreshed_biome_tags_replace_the_loaded_ones() {
        use std::collections::{HashMap, HashSet};
        let root = std::env::temp_dir().join(format!(
            "horizon-biome-tags-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let tags = |members: &[&str]| -> HashMap<String, HashSet<String>> {
            HashMap::from([(
                "mypack:test".to_owned(),
                members.iter().map(|m| (*m).to_owned()).collect(),
            )])
        };
        let registries = SpawnRegistries::load_with(
            &root,
            &horizon_world::loot::PackOverlay::NONE,
            &HashMap::new(),
            &tags(&["minecraft:plains"]),
        );
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(
            registries.biome_has("mypack:test", "minecraft:plains"),
            Some(true)
        );
        registries.refresh_biome_tags(&tags(&["minecraft:desert"]));
        assert_eq!(
            registries.biome_has("mypack:test", "minecraft:plains"),
            Some(false)
        );
        assert_eq!(
            registries.biome_has("mypack:test", "minecraft:desert"),
            Some(true)
        );
        assert_eq!(
            registries.biome_has("mypack:other", "minecraft:desert"),
            None
        );
    }

    /// A completed sound-variant draw keeps its voice: an entry with no
    /// representable index draws as the species' default, not as a deferred
    /// selection a caller would draw again.
    #[test]
    fn picked_sound_index_falls_back_to_classic() {
        assert_eq!(picked_sound_index(Species::Wolf, "classic"), 2);
        assert_eq!(picked_sound_index(Species::Wolf, "mypack:never_added"), 2);
        assert_eq!(picked_sound_index(Species::Pig, "mypack:never_added"), 1);
    }

    #[test]
    fn wolves_refresh_health_boost_with_default_and_stored_bases() {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:wolf".into();
        kind.species = Species::Wolf;
        kind.max_health = 8.0;
        kind.attributes = Arc::new(
            [(Attr::MaxHealth.id().to_owned(), 8.0)]
                .into_iter()
                .collect(),
        );
        let kind = Arc::new(kind);
        // A fresh wild wolf, an owner-only load, a wild load's stored 8,
        // a newly tamed wolf's 40, and a saved custom tame maximum.
        for (tame, stored, base) in [
            (false, None, 8.0),
            (true, None, 8.0),
            (false, Some(8.0), 8.0),
            (true, Some(40.0), 40.0),
            (true, Some(80.0), 80.0),
        ] {
            let mut m = Mob::new(
                1,
                Arc::clone(&kind),
                horizon_core::geometry::Vec3::ZERO,
                0.0,
            );
            m.extra.tame = tame;
            if let Some(base) = stored {
                set_base(&mut m, Attr::MaxHealth, base);
            }
            m.health = 4.0;
            m.add_effect("minecraft:health_boost", 600, 1);
            assert_eq!(m.attrs.max_health, base as f32 + 8.0);
            assert_eq!(m.health, 4.0, "adding Health Boost must not heal");
            assert_eq!(base_value(&m, Attr::MaxHealth), base);
            m.health = m.attrs.max_health;
            assert!(m.retain_effects(|e| e.id != "minecraft:health_boost"));
            assert_eq!(m.attrs.max_health, base as f32);
            assert_eq!(
                m.health, base as f32,
                "removal clamps to the unboosted maximum"
            );
            assert_eq!(base_value(&m, Attr::MaxHealth), base);
            assert_eq!(
                m.extra
                    .attributes
                    .as_ref()
                    .and_then(|s| s.bases.first().map(|(_, v)| *v)),
                stored,
                "effect changes must not synthesize or overwrite a saved base"
            );
        }
    }

    /// A mob's own attribute record sanitizes with the definitions of the
    /// catalog its type loaded with, not with copies of vanilla's bounds:
    /// 26.3's catalog keeps `max_health` at 1..1024 and `knockback_resistance`
    /// at -2..1, and a catalog with wider bounds keeps more.
    #[test]
    fn a_mobs_attributes_take_the_bounds_of_the_types_catalog() {
        use horizon_world::attributes::entity::Catalog;
        let bits = |v: f64| format!("{:016x}", v.to_bits());
        let catalog = |max_health: f64| {
            Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [
                    {"id": "minecraft:max_health", "default": bits(20.0), "min": bits(1.0), "max": bits(max_health), "syncable": true},
                    {"id": "minecraft:knockback_resistance", "default": bits(0.0), "min": bits(-2.0), "max": bits(1.0), "syncable": true},
                ],
                "entities": {},
            }))
            .unwrap()
        };
        let mob = |catalog: &Catalog| {
            let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
            kind.attribute_bounds = AttrBounds::of(catalog);
            let mut m = Mob::new(1, Arc::new(kind), horizon_core::geometry::Vec3::ZERO, 0.0);
            set_base(&mut m, Attr::MaxHealth, 5000.0);
            set_base(&mut m, Attr::KnockbackResistance, -1.5);
            m
        };
        let vanilla = mob(&catalog(1024.0));
        assert_eq!(value(&vanilla, Attr::MaxHealth), 1024.0);
        assert_eq!(vanilla.attrs.max_health, 1024.0);
        assert_eq!(value(&vanilla, Attr::KnockbackResistance), -1.5);
        let mut nan = mob(&catalog(1024.0));
        set_base(&mut nan, Attr::MaxHealth, f64::NAN);
        assert_eq!(value(&nan, Attr::MaxHealth), 1.0, "NaN is the minimum");
        let wide = mob(&catalog(1e6));
        assert_eq!(value(&wide, Attr::MaxHealth), 5000.0);
        assert_eq!(wide.attrs.max_health, 5000.0);
    }

    /// Vanilla 26.4.1 reads 1024 for both (`effect_over_the_maximum` and
    /// `effect_under_a_total_over_the_maximum` of tools/test_mob_attribute_nbt_parity.py).
    #[test]
    fn a_mobs_speed_is_bounded_after_every_multiplier() {
        let bits = |v: f64| format!("{:016x}", v.to_bits());
        let catalog = horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION,
            "attributes": [
                {"id": "minecraft:movement_speed", "default": bits(0.7), "min": bits(0.0), "max": bits(1024.0), "syncable": true},
            ],
            "entities": {},
        }))
        .unwrap();
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.attribute_bounds = AttrBounds::of(&catalog);
        let mut m = Mob::new(1, Arc::new(kind), horizon_core::geometry::Vec3::ZERO, 0.0);
        set_base(&mut m, Attr::MovementSpeed, 1024.0);
        m.add_effect("minecraft:speed", 600, 1);
        assert_eq!(m.movement_speed(), 1024.0);
        m.retain_effects(|_| false);
        add_modifier(
            &mut m,
            Attr::MovementSpeed,
            "test:total",
            1.0,
            Op::AddMultipliedTotal,
        );
        m.add_effect("minecraft:slowness", 600, 0);
        assert_eq!(value(&m, Attr::MovementSpeed), 1024.0);
        assert_eq!(m.movement_speed(), 1024.0);
    }

    #[test]
    fn panda_genes_follow_the_vanilla_table() {
        assert_eq!(panda_gene(0), 1);
        assert_eq!(panda_gene(3), 5);
        assert_eq!(panda_gene(4), 6);
        assert_eq!(panda_gene(9), 4);
        assert_eq!(panda_gene(15), 0);
        assert_eq!(panda_variant(4, 0), 0);
        assert_eq!(panda_variant(4, 4), 4);
        assert_eq!(panda_variant(6, 0), 6);
    }
    /// `MushroomCow.get(DataComponentGetter)`: a mooshroom reports its colour
    /// as the variant component, and the name maps back to the index.
    #[test]
    fn a_mooshroom_reports_its_variant_component() {
        for (index, name) in [(0, "minecraft:red"), (1, "minecraft:brown")] {
            assert_eq!(
                species_variant_component(Species::Mooshroom, index),
                Some(("minecraft:mooshroom/variant", name.to_owned()))
            );
            assert_eq!(variant_index(Species::Mooshroom, name), index);
            assert_eq!(
                format!("minecraft:{}", variant_name(Species::Mooshroom, index)),
                name
            );
        }
        // Variant.DEFAULT is red: an unknown name, or an index past brown.
        assert_eq!(variant_index(Species::Mooshroom, "minecraft:temperate"), 0);
        assert_eq!(variant_name(Species::Mooshroom, 2), "red");
    }
    /// `Parrot.get`, `Rabbit.get`, `Fox.get`, `Axolotl.get` and `Salmon.get`:
    /// the enum variant each reports as its component, by the id the game
    /// keeps, with the names of the 26.3 enums (a rabbit's `evil` is id 99).
    #[test]
    fn parrots_rabbits_foxes_axolotls_and_salmon_report_their_variant_component() {
        let cases: [(Species, &str, &[(u8, &str)]); 5] = [
            (
                Species::Parrot,
                "minecraft:parrot/variant",
                &[
                    (0, "red_blue"),
                    (1, "blue"),
                    (2, "green"),
                    (3, "yellow_blue"),
                    (4, "gray"),
                ],
            ),
            (
                Species::Rabbit,
                "minecraft:rabbit/variant",
                &[
                    (0, "brown"),
                    (1, "white"),
                    (2, "black"),
                    (3, "white_splotched"),
                    (4, "gold"),
                    (5, "salt"),
                    (99, "evil"),
                ],
            ),
            (
                Species::Fox,
                "minecraft:fox/variant",
                &[(0, "red"), (1, "snow")],
            ),
            (
                Species::Axolotl,
                "minecraft:axolotl/variant",
                &[
                    (0, "lucy"),
                    (1, "wild"),
                    (2, "gold"),
                    (3, "cyan"),
                    (4, "blue"),
                ],
            ),
            (
                Species::Salmon,
                "minecraft:salmon/size",
                &[(0, "small"), (1, "medium"), (2, "large")],
            ),
        ];
        for (species, component, variants) in cases {
            for &(index, name) in variants {
                let name = format!("minecraft:{name}");
                assert_eq!(
                    species_variant_component(species, index),
                    Some((component, name.clone())),
                    "{species:?} {index}"
                );
                assert_eq!(variant_index(species, &name), index, "{name}");
            }
        }
        // Salmon.Variant.DEFAULT: an unknown size is medium.
        assert_eq!(variant_index(Species::Salmon, "minecraft:huge"), 1);
    }
    /// `Horse.get(DataComponents.HORSE_VARIANT)` and
    /// `Llama.get(DataComponents.LLAMA_VARIANT)`: the coat colour a horse or a
    /// llama reports, and the names a `.../variant` component carries.
    #[test]
    fn a_horse_and_a_llama_report_their_variant_component() {
        for (species, component, names) in [
            (
                Species::Horse,
                "minecraft:horse/variant",
                &crate::mobs::equine::VARIANT_NAMES[..],
            ),
            (
                Species::Llama,
                "minecraft:llama/variant",
                &crate::mobs::llama::VARIANTS[..],
            ),
            (
                Species::TraderLlama,
                "minecraft:llama/variant",
                &crate::mobs::llama::VARIANTS[..],
            ),
        ] {
            for (index, name) in names.iter().enumerate() {
                let index = index as u8;
                let name = format!("minecraft:{name}");
                assert_eq!(
                    species_variant_component(species, index),
                    Some((component, name.clone())),
                    "{species:?} {index}"
                );
                assert_eq!(variant_index(species, &name), index, "{name}");
                assert_eq!(format!("minecraft:{}", variant_name(species, index)), name);
            }
        }
        // Horse.Variant.WHITE and Llama.Variant.CREAMY are the defaults.
        assert_eq!(variant_index(Species::Horse, "minecraft:temperate"), 0);
        assert_eq!(variant_index(Species::Llama, "minecraft:temperate"), 0);
        assert_eq!(variant_name(Species::Horse, 7), "white");
        assert_eq!(variant_name(Species::TraderLlama, 4), "creamy");
        assert_eq!(variant_name(Species::Cat, 20), "black");
        // Only `VariantUtils.writeVariant` species save the name; a horse and
        // a llama save a packed `Variant` int, a fox and a mooshroom `Type`.
        for species in [Species::Wolf, Species::Cat, Species::Chicken, Species::Pig] {
            assert!(saves_variant_name(species), "{species:?}");
        }
        for species in [
            Species::Horse,
            Species::Llama,
            Species::TraderLlama,
            Species::Fox,
            Species::Mooshroom,
        ] {
            assert!(!saves_variant_name(species), "{species:?}");
        }
    }
    /// #2269: the offspring of a spawn egg used on a mob is a baby of that
    /// kind (`SpawnEggItem.spawnOffspringFromSpawnEgg`), and only the mob's
    /// own kind takes the egg.
    #[test]
    fn a_spawn_egg_offspring_is_a_baby() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("items.json").exists() {
            return;
        }
        let data = crate::mobs::MobTypes::load(&root).unwrap();
        let kind = std::sync::Arc::new(data.types.get("minecraft:cow").unwrap().clone());
        let mut child = crate::mobs::Mob::new(
            2,
            kind,
            horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
            0.0,
        );
        assert!(!child.is_baby());
        spawn_egg_offspring(&mut child, Species::Cow, 3, 0, None);
        // The offspring is a baby of the mob's kind.
        assert!(child.is_baby());
        // It keeps the parent's variant.
        assert_eq!(child.extra.variant, 3);
        // The egg is for the mob's own kind.
        let stack = |item: &str| crate::items::ItemStack::new(item, 1);
        assert!(spawn_egg_is_for(
            &stack("minecraft:cow_spawn_egg"),
            "minecraft:cow"
        ));
        assert!(!spawn_egg_is_for(
            &stack("minecraft:pig_spawn_egg"),
            "minecraft:cow"
        ));
        assert!(!spawn_egg_is_for(
            &stack("minecraft:stick"),
            "minecraft:cow"
        ));
    }
    /// `SpawnEggItem.spawnOffspringFromSpawnEgg` breeds the parent with
    /// itself (`Villager.getBreedOffspring`): a custom villager type rides
    /// the variant index into the egg's offspring and back out of its save;
    /// a built-in parent's offspring stays built-in.
    #[test]
    fn an_egg_offspring_inherits_a_custom_villager_type() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("items.json").exists() {
            return;
        }
        let data = crate::mobs::MobTypes::load(&root).unwrap();
        let kind = std::sync::Arc::new(data.types.get("minecraft:villager").unwrap().clone());
        let offspring = |custom: Option<Arc<str>>| {
            let mut child = crate::mobs::Mob::new(
                2,
                kind.clone(),
                horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
                0.0,
            );
            spawn_egg_offspring(&mut child, Species::Villager, 0, 0, custom);
            child
        };
        let types: std::collections::HashMap<String, std::sync::Arc<crate::mobs::MobType>> = data
            .types
            .iter()
            .map(|(name, kind)| (name.clone(), std::sync::Arc::new(kind.clone())))
            .collect();
        let round_trip = |child: &crate::mobs::Mob| {
            let saved = crate::entity_nbt::mob_to_nbt(child, [0; 4], None, None, |_| None);
            let reloaded = crate::entity_nbt::mob_from_nbt(&saved, &types, 3, None).unwrap();
            (saved, reloaded.extra.villager_type.clone())
        };

        let custom_type = |tag: &horizon_core::nbt::Tag| {
            tag.get("VillagerData")
                .and_then(|data| data.get("type"))
                .cloned()
        };
        let child = offspring(Some("example:mars".into()));
        assert_eq!(child.extra.villager_type.as_deref(), Some("example:mars"));
        let (saved, reloaded) = round_trip(&child);
        assert_eq!(reloaded.as_deref(), Some("example:mars"));
        assert_eq!(
            custom_type(&saved),
            Some(horizon_core::nbt::Tag::String("example:mars".into()))
        );

        let child = offspring(None);
        assert_eq!(child.extra.villager_type, None);
        let (saved, reloaded) = round_trip(&child);
        assert_eq!(reloaded, None);
        assert_eq!(
            custom_type(&saved),
            Some(horizon_core::nbt::Tag::String("minecraft:plains".into()))
        );

        // A zombie villager's egg offspring is fresh-created in vanilla
        // (no `AgeableMob.getBreedOffspring`): the parent's custom id is
        // not copied, whatever the variant slot does.
        let zombie_kind =
            std::sync::Arc::new(data.types.get("minecraft:zombie_villager").unwrap().clone());
        let mut zombie_child = crate::mobs::Mob::new(
            4,
            zombie_kind,
            horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
            0.0,
        );
        spawn_egg_offspring(
            &mut zombie_child,
            Species::ZombieVillager,
            0,
            0,
            Some("example:mars".into()),
        );
        assert_eq!(zombie_child.extra.villager_type, None);
    }
    /// #7877: `/attribute <mob> <attr> modifier add` hands `add_modifier` an
    /// id typed at run time; it lands in the value, reads back, and goes.
    #[test]
    fn a_command_modifier_with_a_runtime_id_changes_the_value() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("items.json").exists() {
            return;
        }
        let data = crate::mobs::MobTypes::load(&root).unwrap();
        let kind = std::sync::Arc::new(data.types.get("minecraft:zombie").unwrap().clone());
        let mut m = crate::mobs::Mob::new(
            2,
            kind,
            horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
            0.0,
        );
        set_base(&mut m, Attr::AttackDamage, 4.0);
        let id = String::from("test:typed");
        add_modifier(&mut m, Attr::AttackDamage, id.clone(), 3.0, Op::AddValue);
        assert!(has_modifier(&m, Attr::AttackDamage, &id));
        assert_eq!(modifier_amount(&m, Attr::AttackDamage, &id), Some(3.0));
        assert_eq!(m.attrs.attack_damage, 7.0);
        assert_eq!(value(&m, Attr::AttackDamage), 7.0);
        remove_modifier(&mut m, Attr::AttackDamage, &id);
        assert!(!has_modifier(&m, Attr::AttackDamage, &id));
        assert_eq!(m.attrs.attack_damage, 4.0);
    }
    /// #7877: every attribute `/attribute` can name on a mob is edited in the
    /// store the mob reads: base, modifier and removal reach the cached field
    /// gameplay uses, for each attribute the mob types hold.
    #[test]
    fn every_command_attribute_reaches_the_store_the_mob_reads() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("items.json").exists() {
            return;
        }
        let data = crate::mobs::MobTypes::load(&root).unwrap();
        let mut covered = 0;
        for a in Attr::ALL {
            let short = a.name();
            assert_eq!(command_attr(short), (a != Attr::Armor).then_some(a));
            if a == Attr::Armor {
                continue;
            }
            // Any type holding the attribute, in a stable order.
            let mut names: Vec<_> = data.types.keys().collect();
            names.sort();
            let Some(kind) = names
                .into_iter()
                .map(|n| &data.types[n])
                .find(|k| k.attributes.contains_key(a.id()))
            else {
                continue;
            };
            let mut m = crate::mobs::Mob::new(
                2,
                std::sync::Arc::new(kind.clone()),
                horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
                0.0,
            );
            let cached = |m: &crate::mobs::Mob| match a {
                Attr::MaxHealth => Some(f64::from(m.attrs.max_health)),
                Attr::MovementSpeed => Some(m.attrs.speed),
                Attr::FollowRange => Some(m.attrs.follow_range),
                Attr::AttackDamage => Some(f64::from(m.attrs.attack_damage)),
                Attr::KnockbackResistance => Some(m.attrs.knockback_resistance),
                Attr::SpawnReinforcements => Some(m.attrs.spawn_reinforcements),
                Attr::JumpStrength => Some(m.attrs.jump_strength),
                _ => None,
            };
            // Max health clamps below 1.
            let base = if a == Attr::MaxHealth { 2.0 } else { 0.5 };
            set_base(&mut m, a, base);
            assert_eq!(base_value(&m, a), base, "{short} base");
            add_modifier(&mut m, a, format!("test:{short}"), 0.25, Op::AddValue);
            assert_eq!(modifier_amount(&m, a, &format!("test:{short}")), Some(0.25));
            assert_eq!(value(&m, a), base + 0.25, "{short} value");
            if let Some(c) = cached(&m) {
                assert_eq!(c, base + 0.25, "{short} cached field");
            }
            remove_modifier(&mut m, a, &format!("test:{short}"));
            assert!(!has_modifier(&m, a, &format!("test:{short}")));
            if let Some(c) = cached(&m) {
                assert_eq!(c, base, "{short} cached field after removal");
            }
            covered += 1;
        }
        assert!(covered >= 7, "only {covered} attributes had a mob type");
    }
    /// #7877: `/attribute <mob> movement_speed|attack_damage base set` goes
    /// through `AttributeInstance.setBaseValue`, so the value survives the
    /// next refresh (an effect's modifier) instead of snapping back.
    #[test]
    fn a_set_base_survives_a_later_modifier_refresh() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("items.json").exists() {
            return;
        }
        let data = crate::mobs::MobTypes::load(&root).unwrap();
        let kind = std::sync::Arc::new(data.types.get("minecraft:zombie").unwrap().clone());
        let mut m = crate::mobs::Mob::new(
            2,
            kind,
            horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
            0.0,
        );
        set_base(&mut m, Attr::MovementSpeed, 0.5);
        set_base(&mut m, Attr::AttackDamage, 7.0);
        // Refresh through another attribute's change and a modifier.
        set_base(&mut m, Attr::MaxHealth, 30.0);
        add_modifier(
            &mut m,
            Attr::MovementSpeed,
            "test:x",
            0.5,
            Op::AddMultipliedTotal,
        );
        assert_eq!(base_value(&m, Attr::MovementSpeed), 0.5);
        assert_eq!(m.attrs.speed, 0.75);
        remove_modifier(&mut m, Attr::MovementSpeed, "test:x");
        assert_eq!(m.attrs.speed, 0.5);
        assert_eq!(base_value(&m, Attr::AttackDamage), 7.0);
        assert_eq!(m.attrs.attack_damage, 7.0);
    }
    /// #3887: Weakness and Slowness (and Health Boost) carry attribute
    /// modifiers in vanilla (`MobEffects`), and every effect's amount is
    /// scaled by the amplifier plus one (`MobEffect.addAttributeModifier`);
    /// before this only strength and speed were mapped.
    #[test]
    fn weakness_slowness_and_health_boost_carry_attribute_modifiers() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let effect_modifier = |effect: &str, amplifier: i32, attr: Attr| {
            effect_modifiers(effect, amplifier)
                .find(|(a, ..)| *a == attr)
                .map(|(_, _, amount, op)| (amount, op))
        };
        let modifier = |effect: &str, amplifier: i32, attr: Attr| {
            effect_modifier(effect, amplifier, attr).expect("the effect should carry a modifier")
        };
        // MobEffects.WEAKNESS: attack damage -4 per level, ADD_VALUE.
        let (amount, op) = modifier("minecraft:weakness", 0, Attr::AttackDamage);
        assert!(close(amount, -4.0));
        assert_eq!(op, Op::AddValue);
        let (amount, _) = modifier("weakness", 1, Attr::AttackDamage);
        assert!(close(amount, -8.0));
        // MobEffects.SLOWNESS: movement speed -0.15F per level, ADD_MULTIPLIED_TOTAL.
        let (amount, op) = modifier("minecraft:slowness", 0, Attr::MovementSpeed);
        assert!(close(amount, f64::from(-0.15f32)));
        assert_eq!(op, Op::AddMultipliedTotal);
        let (amount, _) = modifier("slowness", 1, Attr::MovementSpeed);
        assert!(close(amount, f64::from(-0.15f32) * 2.0));
        // MobEffects.HEALTH_BOOST: max health +4 per level, ADD_VALUE.
        let (amount, op) = modifier("minecraft:health_boost", 0, Attr::MaxHealth);
        assert!(close(amount, 4.0));
        assert_eq!(op, Op::AddValue);
        // The effects that already worked keep their vanilla amounts.
        let (amount, _) = modifier("strength", 0, Attr::AttackDamage);
        assert!(close(amount, 3.0));
        let (amount, _) = modifier("speed", 0, Attr::MovementSpeed);
        assert!(close(amount, f64::from(0.2f32)));
        // An effect does not touch attributes it does not modify.
        assert!(effect_modifier("weakness", 0, Attr::MovementSpeed).is_none());
        assert!(effect_modifier("poison", 0, Attr::AttackDamage).is_none());
    }
    /// A content-mod effect declaring a movement-speed modifier scales a mob's
    /// and a player's speed by `amount * (amplifier + 1)` while active, and
    /// removes it on expiry.
    #[test]
    fn mod_effect_attribute_modifiers_scale_mob_and_player_speed_until_expiry() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        crate::entity_nbt::sheep_nbt_tests::register_test_mod_effects();
        let bind_id = crate::brewing::effect("testfx:slow_bind").unwrap().id;

        // Mob attribute path (`finalize::value`).
        let kind = crate::mobs::sensor_scan_tests::kind();
        let mut mob = crate::mobs::Mob::new(
            1,
            kind,
            horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
            0.0,
        );
        set_base(&mut mob, Attr::MovementSpeed, 0.5);
        assert!(close(value(&mob, Attr::MovementSpeed), 0.5));

        mob.add_effect(bind_id, 20, 0);
        assert!(close(value(&mob, Attr::MovementSpeed), 0.5 * (1.0 - 0.2)));

        mob.add_effect(bind_id, 20, 1);
        assert!(close(value(&mob, Attr::MovementSpeed), 0.5 * (1.0 - 0.4)));

        mob.retain_effects(|_| false);
        assert!(close(value(&mob, Attr::MovementSpeed), 0.5));

        // Player attribute path (`PlayerEffects::modifiers` + `living_attributes::set_modifier`).
        let bits = |v: f64| format!("{:016x}", v.to_bits());
        let catalog = std::sync::Arc::new(
            horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [
                    { "id": "minecraft:movement_speed", "default": bits(0.7), "min": bits(0.0), "max": bits(1024.0), "syncable": true }
                ],
                "entities": {
                    "minecraft:player": { "minecraft:movement_speed": bits(0.1) }
                }
            }))
            .unwrap(),
        );
        let mut map = crate::living_attributes::new_live(&catalog, "minecraft:player").unwrap();
        let mut fx = crate::effects::PlayerEffects::default();
        let mut applied: Vec<(&'static str, &'static str, f64, &'static str)> = Vec::new();
        let sync_player = |fx: &crate::effects::PlayerEffects,
                           applied: &mut Vec<(&'static str, &'static str, f64, &'static str)>,
                           map: &mut crate::living_attributes::Live| {
            if !fx.modifiers_match(applied) {
                let next = fx.modifiers();
                for (attr, id, _, op) in applied.iter() {
                    crate::living_attributes::set_modifier(map, attr, id, 0.0, op, false).unwrap();
                }
                for (attr, id, amount, op) in &next {
                    crate::living_attributes::set_modifier(map, attr, id, *amount, op, true)
                        .unwrap();
                }
                *applied = next;
            }
        };
        let speed = |map: &crate::living_attributes::Live| {
            map.value_of(
                "minecraft:movement_speed",
                horizon_world::attribute_map::ValueKind::Computed,
            )
            .unwrap()
        };

        assert!(close(speed(&map), 0.1));
        fx.add(crate::effects::EffectInstance::new(bind_id, 2, 0));
        sync_player(&fx, &mut applied, &mut map);
        assert!(close(speed(&map), 0.1 * (1.0 - 0.2)));

        fx.add(crate::effects::EffectInstance::new(bind_id, 1, 1));
        sync_player(&fx, &mut applied, &mut map);
        assert!(close(speed(&map), 0.1 * (1.0 - 0.4)));

        // After 1 tick, level II expires and falls back to hidden level I (1 tick left).
        fx.tick();
        sync_player(&fx, &mut applied, &mut map);
        assert!(close(speed(&map), 0.1 * (1.0 - 0.2)));

        // After 1 more tick, the effect expires completely and speed returns to base.
        fx.tick();
        sync_player(&fx, &mut applied, &mut map);
        assert!(close(speed(&map), 0.1));
    }
    #[test]
    fn villager_types_by_biome() {
        assert_eq!(villager_type("minecraft:badlands"), 1);
        assert_eq!(villager_type("minecraft:grove"), 4);
        assert_eq!(villager_type("minecraft:plains"), 0);
    }
    /// A worn piece that wears (Thorns' `ChangeItemDamage`) keeps its
    /// enchantments and trim, and the next wear adds to the last.
    #[test]
    fn a_worn_piece_keeps_its_enchantments_and_trim_as_it_wears() {
        let kind = crate::mobs::sensor_scan_tests::kind();
        let mut m = crate::mobs::Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
        set_item(&mut m, CHEST, "minecraft:iron_chestplate");
        set_slot_enchantments(&mut m, CHEST, vec![(Arc::from("minecraft:thorns"), 3)]);
        let trim: gear::Trim = ("minecraft:gold".into(), "minecraft:coast".into());
        gear::set_trim(&mut m, gear::CHEST, Some(trim.clone()));
        set_slot_damage(&mut m, CHEST, 2);
        set_slot_damage(&mut m, CHEST, 5);
        let worn = item_stack(&m, CHEST).unwrap();
        assert_eq!(worn.damage, 5);
        assert_eq!(worn.enchantment_level("minecraft:thorns"), 3);
        assert_eq!(worn.data().and_then(|d| d.trim.clone()), Some(trim));
    }
    #[test]
    fn october_31_is_halloween() {
        assert!(halloween_date(10, 31));
        assert!(!halloween_date(10, 30));
        assert!(!halloween_date(11, 1));
        assert!(!halloween_date(1, 1));
    }
}

#[cfg(test)]
#[path = "finalize_load_tests.rs"]
mod load_tests;
