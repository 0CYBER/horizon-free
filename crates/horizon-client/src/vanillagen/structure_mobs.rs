//! `Mob.finalizeSpawn(level, level.getCurrentDifficultyAt(pos), STRUCTURE, null)`
//! of the mobs structures place (StructureTemplate.placeEntities with
//! finalizeEntities, ocean ruin drowned, mansion illagers, witch huts,
//! monuments), run as decoration places them, with the WorldGenRegion's random.
use crate::{
    enchant::Enchantments,
    entity_nbt,
    items::Items,
    mobs::{
        Mob, MobType, MobTypes,
        finalize::{self, Ctx, FinalizeLevel, Group, SpawnRegistries},
        spawn_rules::Reason,
        spawning::LocalDifficulty,
    },
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::{LegacyRandom, RandomSource, XoroshiroRandom},
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicI64, AtomicU8, Ordering},
    },
};
use {
    horizon_core::nbt::{Compound, Tag},
    horizon_world::{
        item_defaults::{ItemData, ItemDefaults},
        worldgen::{generator::StructureMobs, structure::legacy::PieceRandom},
    },
};

struct Data {
    types: HashMap<String, Arc<MobType>>,
    biome_tags: HashMap<String, HashSet<String>>,
    registries: SpawnRegistries,
    enchantments: Enchantments,
    items: Items,
    camel_husk: (f32, f32),
}
fn load(root: &std::path::Path, defaults: &ItemDefaults) -> Option<Data> {
    let types = MobTypes::load(root).ok()?.types;
    let camel = types.get("minecraft:camel_husk")?;
    let camel_husk = (camel.width as f32, camel.height as f32);
    Some(Data {
        types: types.into_iter().map(|(k, t)| (k, Arc::new(t))).collect(),
        biome_tags: crate::items::load_tags(
            root,
            "worldgen/biome",
            &horizon_world::loot::PackOverlay::NONE,
        )
        .unwrap_or_default(),
        registries: SpawnRegistries::load(root),
        enchantments: Enchantments::load(root, defaults).ok()?,
        items: Items::tags_only(root, &horizon_world::loot::PackOverlay::NONE, defaults).ok()?,
        camel_husk,
    })
}
/// Fills `cell` with `load()` on a thread of its own, unless something fills it
/// first. A `get_or_init` while it loads waits for it instead of loading again.
fn fill_behind<T: Send + Sync + 'static>(
    cell: &Arc<OnceLock<T>>,
    name: &str,
    load: impl FnOnce() -> T + Send + 'static,
) -> Option<std::thread::JoinHandle<()>> {
    let cell = Arc::downgrade(cell);
    let spawned = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            // The world closed before the thread ran: nothing to load for.
            if let Some(cell) = cell.upgrade() {
                cell.get_or_init(load);
            }
        });
    match spawned {
        Ok(handle) => Some(handle),
        Err(e) => {
            log::warn!("Horizon: {name} not loaded ahead ({e}): loaded when first needed");
            None
        }
    }
}

/// What a finalizer reads [`Data`] into, shared with the thread `load_behind` starts.
type DataCell = Arc<OnceLock<Option<Data>>>;

/// The cell for a finalizer of `root` and `item_data`: the one a live finalizer of the same
/// root and item defaults holds, else a new one. `load` takes no dimension, so the overworld
/// and the Nether of one world read the same files: one read serves both instead of a copy
/// each (#19996). The cell goes with the world's last finalizer.
fn shared_cell(root: &Path, item_data: &Arc<ItemData>) -> DataCell {
    static CELLS: Mutex<Vec<(PathBuf, Weak<ItemData>, Weak<OnceLock<Option<Data>>>)>> =
        Mutex::new(Vec::new());
    let mut cells = CELLS.lock().unwrap_or_else(PoisonError::into_inner);
    cells.retain(|(_, _, cell)| cell.strong_count() > 0);
    let live = cells.iter().find_map(|(path, data, cell)| {
        // A held `Weak` keeps its allocation, so no other `ItemData` can take its address.
        (path == root && std::ptr::eq(data.as_ptr(), Arc::as_ptr(item_data)))
            .then(|| cell.upgrade())
            .flatten()
    });
    live.unwrap_or_else(|| {
        let cell = Arc::new(OnceLock::new());
        cells.push((
            root.to_owned(),
            Arc::downgrade(item_data),
            Arc::downgrade(&cell),
        ));
        cell
    })
}

pub struct StructureMobFinalizer {
    root: PathBuf,
    item_data: Arc<ItemData>,
    dimension: String,
    /// Shared with the thread `load_behind` starts and the world's other finalizers.
    data: DataCell,
    /// The level's difficulty (0 peaceful to 3 hard) and overworld clock.
    difficulty: AtomicU8,
    day_time: AtomicI64,
    mob_maps: std::sync::RwLock<Arc<crate::neoforge_mob_maps::NeoForgeMobMaps>>,
    /// The world's variant registries, with its packs' entries
    /// ([`StructureMobFinalizer::set_spawn_registries`]); the resource root's
    /// (`Data.registries`) until the world gives them.
    spawn_registries: std::sync::RwLock<Option<Arc<SpawnRegistries>>>,
}
impl StructureMobFinalizer {
    pub fn new(root: PathBuf, dimension: &str, item_data: Arc<ItemData>) -> Self {
        Self {
            data: shared_cell(&root, &item_data),
            root,
            item_data,
            dimension: dimension.to_owned(),
            difficulty: AtomicU8::new(2),
            day_time: AtomicI64::new(0),
            mob_maps: std::sync::RwLock::new(Arc::clone(
                crate::neoforge_mob_maps::NeoForgeMobMaps::vanilla(),
            )),
            spawn_registries: std::sync::RwLock::new(None),
        }
    }
    pub fn set_mob_maps(&self, snapshot: &Arc<crate::neoforge_mob_maps::NeoForgeMobMaps>) {
        *self.mob_maps.write().unwrap() = Arc::clone(snapshot);
    }
    /// The world's variant registries (`RegistryDataLoader` over its packs), which
    /// the structures' mobs pick their variants from.
    pub fn set_spawn_registries(&self, registries: &Arc<SpawnRegistries>) {
        *self.spawn_registries.write().unwrap() = Some(Arc::clone(registries));
    }
    pub fn set_conditions(&self, difficulty: u8, day_time: i64) {
        self.difficulty.store(difficulty, Ordering::Relaxed);
        self.day_time.store(day_time, Ordering::Relaxed);
    }
}

struct Level<'a> {
    data: &'a Data,
    mob_maps: &'a crate::neoforge_mob_maps::NeoForgeMobMaps,
    registries: &'a SpawnRegistries,
    biome: &'a str,
    structures: &'a [String],
    difficulty: u8,
    day_time: i64,
    /// The level's dimension type: the moon the level's attributes give it.
    dimension: &'a horizon_world::dimension_type::DimensionFacts,
    next_id: u32,
}
impl FinalizeLevel for Level<'_> {
    fn mob_maps(&self) -> &crate::neoforge_mob_maps::NeoForgeMobMaps {
        self.mob_maps
    }
    fn biome(&self, _: [i32; 3]) -> String {
        self.biome.to_owned()
    }
    fn biome_tag(&self, tag: &str, _: [i32; 3]) -> bool {
        // The world's packs' tags when it gave them (`set_spawn_registries`).
        // Tag keys are namespace-qualified, as in the live game's
        // `FinalizeGame::biome_tag`: an unqualified `#tag` in a pack's
        // spawn_conditions resolves the same way here.
        let tag = crate::mobs::pack_variants::qualified(tag);
        self.registries
            .biome_tags()
            .unwrap_or(&self.data.biome_tags)
            .get(&tag)
            .is_some_and(|b| b.contains(self.biome))
    }
    fn structures_with_piece_at(&self, _: [i32; 3]) -> Vec<String> {
        self.structures.to_vec()
    }
    fn moon_phase(&self, _: [i32; 3]) -> usize {
        self.dimension.moon_phase(self.day_time)
    }
    fn spawning_monsters(&self) -> bool {
        self.difficulty != 0
    }
    // No block collision: only a husk's camel asks, and no structure places husks.
    fn no_collision(&self, _: Aabb) -> bool {
        true
    }
    // WorldGenRegion holds no entities.
    fn free_chicken(&self, _: Aabb) -> Option<u32> {
        None
    }
    fn ride_chicken(&mut self, _: u32, _: u32) {}
    fn game_time(&self) -> i64 {
        self.day_time
    }
    fn halloween(&self) -> bool {
        finalize::is_halloween()
    }
    fn create(&mut self, kind: &str, _: Reason) -> Option<Mob> {
        if self.difficulty == 0 && !finalize::allowed_in_peaceful(kind) {
            return None;
        }
        let t = self.data.types.get(kind)?.clone();
        self.next_id += 1;
        Some(Mob::new(self.next_id, t, Vec3::ZERO, 0.0))
    }
    fn spawn_data(&self) -> finalize::SpawnData<'_> {
        finalize::SpawnData {
            registries: self.registries,
            enchantments: &self.data.enchantments,
            items: &self.data.items,
            camel_husk_size: self.data.camel_husk,
        }
    }
}

fn run<R: RandomSource>(
    level: &mut Level<'_>,
    random: &mut R,
    difficulty: LocalDifficulty,
    m: &mut Mob,
    reason: Reason,
    group: &mut Option<Group>,
) -> Vec<Mob> {
    let mut cx = Ctx {
        level,
        random,
        difficulty,
        created: Vec::new(),
        jockey_rider: None,
    };
    *group = cx.finalize(m, reason, group.take());
    if let Some(rider) = cx.jockey_rider {
        debug_assert_eq!(rider.id, m.id);
        *m = rider;
    }
    cx.created
}

/// The saved compound of mob `i` with the mobs riding it under `Passengers`.
fn tree(mobs: &[(Mob, Option<Tag>)], i: usize, dimension: &str) -> Compound {
    let (m, raw) = &mobs[i];
    // No block registry here: a carried block stays as the template had it.
    let saved = entity_nbt::mob_to_nbt(m, [0; 4], raw.as_ref(), None, |_| None);
    let Tag::Compound(mut c) = saved else {
        return Compound::new();
    };
    c.remove(&"UUID".into());
    // Keys in vanilla's templates that no entity reads: the chunk keeps the
    // entity as its save writes it (ProtoChunk.addEntity), without them.
    for key in [
        "CatType",
        "OwnerUUID",
        "Riches",
        "Willing",
        "food_level",
        "lastRestock",
    ] {
        c.remove(&key.into());
    }
    crate::mobs::brain::put_brain(&mut c, m, dimension);
    let riders: Vec<Tag> = (0..mobs.len())
        .filter(|&j| mobs[j].0.extra.mount == Some(m.id))
        .map(|j| Tag::Compound(tree(mobs, j, dimension)))
        .collect();
    if !riders.is_empty() {
        c.insert("Passengers".into(), Tag::List(riders));
    }
    c
}

impl StructureMobs for StructureMobFinalizer {
    fn finalize(
        &self,
        nbt: &mut Compound,
        biome: &str,
        structures: &[String],
        random: &mut dyn PieceRandom,
    ) -> bool {
        let Some(data) = self.data() else {
            return false;
        };
        let mut raw = Tag::Compound(nbt.clone());
        if let Tag::Compound(c) = &mut raw {
            c.remove(&"horizon:finalize".into());
        }
        let Some(m) = entity_nbt::mob_from_nbt(&raw, &data.types, 1, None) else {
            // Not a mob: vanilla finalizes only Mob instances.
            return true;
        };
        let reason = Reason::Structure;
        match self.finish(
            data,
            m,
            Some(raw),
            biome,
            structures,
            random,
            reason,
            &mut None,
        ) {
            Some(saved) => {
                *nbt = saved;
                true
            }
            None => false,
        }
    }
}

impl StructureMobFinalizer {
    fn data(&self) -> Option<&Data> {
        self.data
            .get_or_init(|| {
                let data = load(&self.root, self.item_data.defaults());
                if data.is_none() {
                    log::error!("Horizon: no mob data, structure mobs are finalized when loaded");
                }
                data
            })
            .as_ref()
    }
    pub fn load_behind(&self) {
        let root = self.root.clone();
        let item_data = self.item_data.clone();
        let _ = fill_behind(&self.data, "Structure mobs", move || {
            load(&root, item_data.defaults())
        });
    }
    /// A mob chunk generation spawns (`spawnOriginalMobs`): a new one of
    /// `kind` finalized as a structure mob is, as the chunk saves it; `group`
    /// carries a pack's group data from one member to the next.
    pub fn spawn_generated(
        &self,
        kind: &str,
        position: Vec3,
        yaw: f32,
        biome: &str,
        random: &mut dyn PieceRandom,
        group: &mut Option<Group>,
    ) -> Option<Compound> {
        let data = self.data()?;
        let m = Mob::new(1, data.types.get(kind)?.clone(), position, yaw);
        let reason = Reason::ChunkGeneration;
        self.finish(data, m, None, biome, &[], random, reason, group)
    }
    #[allow(clippy::too_many_arguments)]
    fn finish(
        &self,
        data: &Data,
        mut m: Mob,
        raw: Option<Tag>,
        biome: &str,
        structures: &[String],
        random: &mut dyn PieceRandom,
        reason: Reason,
        group: &mut Option<Group>,
    ) -> Option<Compound> {
        let base = self.difficulty.load(Ordering::Relaxed);
        let day_time = self.day_time.load(Ordering::Relaxed);
        // Release the publication lock before any finalize body runs.
        let mob_maps = Arc::clone(&self.mob_maps.read().unwrap());
        let world_registries = self.spawn_registries.read().unwrap().clone();
        let dimension = horizon_world::dimension_type::DimensionFacts::of_level(
            horizon_core::LevelKey::parse(&self.dimension)
                .unwrap_or(horizon_core::LevelKey::OVERWORLD),
        );
        let mut level = Level {
            data,
            mob_maps: &mob_maps,
            registries: world_registries.as_deref().unwrap_or(&data.registries),
            biome,
            structures,
            difficulty: base,
            day_time,
            dimension,
            next_id: 1,
        };
        let moon = dimension.moon_brightness(day_time);
        // WorldGenRegion.getCurrentDifficultyAt: no inhabited time.
        let difficulty = LocalDifficulty::new(base, day_time, 0, moon);
        let any = random.as_any();
        let created = if let Some(r) = any.downcast_mut::<LegacyRandom>() {
            run(&mut level, r, difficulty, &mut m, reason, group)
        } else if let Some(r) = any.downcast_mut::<XoroshiroRandom>() {
            run(&mut level, r, difficulty, &mut m, reason, group)
        } else {
            log::error!("Horizon: unknown region random, structure mobs are finalized when loaded");
            return None;
        };
        let mut mobs = vec![(m, raw)];
        mobs.extend(created.into_iter().map(|c| (c, None)));
        let root = mobs
            .iter()
            .position(|(m, _)| m.extra.mount.is_none())
            .unwrap_or(0);
        Some(tree(&mobs, root, &self.dimension))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_world::native_load_context::DataLoadOrigin;

    /// The dimensions of one world read their data once (#19996); another load's item
    /// defaults read their own, and the read goes when the world's finalizers do.
    #[test]
    fn a_worlds_dimensions_share_one_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("items.json"), "{}").unwrap();
        let root = dir.path().to_owned();
        let load = || crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad);
        let item_data = load().unwrap();
        let overworld =
            StructureMobFinalizer::new(root.clone(), "minecraft:overworld", item_data.clone());
        let nether = StructureMobFinalizer::new(root.clone(), "minecraft:the_nether", item_data);
        assert!(Arc::ptr_eq(&overworld.data, &nether.data));
        let other =
            StructureMobFinalizer::new(root.clone(), "minecraft:overworld", load().unwrap());
        assert!(!Arc::ptr_eq(&overworld.data, &other.data));
        let read = Arc::downgrade(&overworld.data);
        drop((overworld, nether));
        assert!(read.upgrade().is_none());
    }

    #[test]
    #[ignore = "daily"]
    fn structure_maps_reload_without_cross_world_bleed() {
        use crate::neoforge_mob_maps::NeoForgeMobMaps;
        use std::collections::BTreeMap;
        let root = PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("explicit fixture resources"),
        );
        let item_data =
            crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad).unwrap();
        let first =
            StructureMobFinalizer::new(root.clone(), "minecraft:overworld", item_data.clone());
        let mut second = StructureMobFinalizer::new(root, "minecraft:overworld", item_data);
        // Resource decoding can be shared; the two worlds' published snapshots cannot.
        second.data = first.data.clone();
        let mut desert = NeoForgeMobMaps::default();
        use crate::mobs::villager_types::VillagerType;
        desert.set_villager_types(BTreeMap::from([(
            "minecraft:plains".into(),
            VillagerType::Vanilla(1),
        )]));
        let desert = Arc::new(desert);
        let mut snow = NeoForgeMobMaps::default();
        snow.set_villager_types(BTreeMap::from([(
            "minecraft:plains".into(),
            VillagerType::Vanilla(4),
        )]));
        let snow = Arc::new(snow);
        let mut removed = NeoForgeMobMaps::default();
        removed.set_villager_types(BTreeMap::new());
        let removed = Arc::new(removed);
        first.set_mob_maps(&desert);
        second.set_mob_maps(&snow);
        for (world, snapshot, expected) in [
            (&first, None, "minecraft:desert"),
            (&second, None, "minecraft:snow"),
            (&first, Some(&removed), "minecraft:plains"),
            (&second, None, "minecraft:snow"),
            (&first, Some(&desert), "minecraft:desert"),
        ] {
            if let Some(snapshot) = snapshot {
                world.set_mob_maps(snapshot);
            }
            let Tag::Compound(mut nbt) = Tag::compound([
                ("id", Tag::String("minecraft:villager".into())),
                (
                    "Pos",
                    Tag::List(vec![
                        Tag::Double(0.0f64.to_bits()),
                        Tag::Double(64.0f64.to_bits()),
                        Tag::Double(0.0f64.to_bits()),
                    ]),
                ),
            ]) else {
                unreachable!()
            };
            assert!(world.finalize(
                &mut nbt,
                "minecraft:plains",
                &[],
                &mut LegacyRandom::new(12345)
            ));
            let result = Tag::Compound(nbt);
            assert!(
                matches!(result.get("VillagerData").and_then(|value| value.get("type")), Some(Tag::String(value)) if value.to_string_lossy() == expected),
                "{result:?}"
            );
        }
    }

    #[test]
    fn structure_zombie_preserves_unknown_profession() {
        let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES").map(PathBuf::from) else {
            return;
        };
        let item_data =
            crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad).unwrap();
        let hook = StructureMobFinalizer::new(root, "minecraft:overworld", item_data);
        let mut nbt = match Tag::compound([
            ("id", Tag::String("minecraft:zombie_villager".into())),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(0.0_f64.to_bits()),
                    Tag::Double(64.0_f64.to_bits()),
                    Tag::Double(0.0_f64.to_bits()),
                ]),
            ),
            (
                "VillagerData",
                Tag::compound([
                    ("type", Tag::String("minecraft:plains".into())),
                    ("profession", Tag::String("example:engineer".into())),
                    ("level", Tag::Int(1)),
                ]),
            ),
        ]) {
            Tag::Compound(c) => c,
            _ => unreachable!(),
        };
        assert!(hook.finalize(
            &mut nbt,
            "minecraft:plains",
            &[],
            &mut LegacyRandom::new(12345)
        ));
        let result = Tag::Compound(nbt);
        assert!(
            matches!(result.get("VillagerData").and_then(|v| v.get("profession")), Some(Tag::String(s)) if s.to_string_lossy() == "example:engineer")
        );
    }

    /// The bastion's crossbow piglin keeps its crossbow (STRUCTURE skips
    /// createSpawnWeapon) and saves what Piglin.addAdditionalSaveData writes.
    #[test]
    fn bastion_crossbow_piglin_finalizes_as_structure() {
        let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES").map(PathBuf::from) else {
            return;
        };
        let file = root.join("worldgen/structure/minecraft/bastion/mobs/crossbow_piglin.nbt");
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(
            &mut flate2::read::GzDecoder::new(std::fs::File::open(file).unwrap()),
            &mut bytes,
        )
        .unwrap();
        let limits = horizon_core::nbt::Limits::templates();
        let template = horizon_core::nbt::read_named(&bytes, limits).unwrap().0.tag;
        let Some(Tag::List(entities)) = template.get("entities") else {
            panic!("no entities");
        };
        let Some(Tag::Compound(mut nbt)) = entities[0].get("nbt").cloned() else {
            panic!("no nbt");
        };
        nbt.remove(&"UUID".into());
        let item_data =
            crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad).unwrap();
        let hook = StructureMobFinalizer::new(root, "minecraft:the_nether", item_data);
        let mut random = LegacyRandom::new(12345);
        hook.finalize(&mut nbt, "minecraft:nether_wastes", &[], &mut random);
        let keys: Vec<String> = {
            let mut k: Vec<String> = nbt.keys().map(|k| k.to_string_lossy()).collect();
            k.sort();
            k
        };
        assert_eq!(
            keys,
            [
                "AbsorptionAmount",
                "Air",
                "Brain",
                "CanPickUpLoot",
                "CannotHunt",
                "DeathTime",
                "FallFlying",
                "Fire",
                "Health",
                "HurtTime",
                "Inventory",
                "Invulnerable",
                "IsBaby",
                "IsImmuneToZombification",
                "LeftHanded",
                "Motion",
                "OnGround",
                "PersistenceRequired",
                "PortalCooldown",
                "Pos",
                "Rotation",
                "TimeInOverworld",
                "attributes",
                "current_impulse_context_reset_grace_time",
                "equipment",
                "fall_distance",
                "id",
            ]
        );
        let tag = Tag::Compound(nbt);
        let held = tag.get("equipment").and_then(|e| e.get("mainhand"));
        assert!(
            matches!(held.and_then(|h| h.get("id")), Some(Tag::String(s)) if s.to_string_lossy() == "minecraft:crossbow")
        );
        let hunted = tag
            .get("Brain")
            .and_then(|b| b.get("memories"))
            .and_then(|m| m.get("minecraft:hunted_recently"));
        assert!(matches!(
            hunted.and_then(|h| h.get("ttl")),
            Some(Tag::Long(600..=2400))
        ));
        let Some(Tag::List(attributes)) = tag.get("attributes") else {
            panic!("no attributes");
        };
        assert!(attributes.iter().any(|a| {
            matches!(a.get("id"), Some(Tag::String(s)) if s.to_string_lossy() == "minecraft:follow_range")
                && matches!(a.get("modifiers"), Some(Tag::List(m)) if m.len() == 1)
        }));
    }

    fn id(t: Option<&Tag>) -> String {
        match t.and_then(|t| t.get("id")) {
            Some(Tag::String(s)) => s.to_string_lossy().trim_start_matches("minecraft:").into(),
            _ => "-".into(),
        }
    }
    /// `Mob.finalizeSpawn`'s follow range bonus in the saved attributes.
    fn spawn_bonus(mob: &Tag) -> Option<f64> {
        let named = |t: &Tag, want: &str| matches!(t.get("id"), Some(Tag::String(s)) if s.to_string_lossy() == want);
        let Some(Tag::List(attrs)) = mob.get("attributes") else {
            return None;
        };
        let range = attrs.iter().find(|a| named(a, "minecraft:follow_range"))?;
        let Some(Tag::List(modifiers)) = range.get("modifiers") else {
            return None;
        };
        let bonus = modifiers
            .iter()
            .find(|m| named(m, "minecraft:random_spawn_bonus"))?;
        match bonus.get("amount") {
            Some(Tag::Double(v)) => Some(f64::from_bits(*v)),
            Some(Tag::Float(v)) => Some(f32::from_bits(*v) as f64),
            _ => None,
        }
    }
    /// What a vanilla world saves of a structure mob that finalizeSpawn decides.
    fn describe(mob: &Tag) -> String {
        let eq = mob.get("equipment");
        let gear: Vec<String> = ["mainhand", "head", "chest", "legs", "feet"]
            .iter()
            .map(|slot| id(eq.and_then(|e| e.get(slot))))
            .collect();
        let ttl = match mob
            .get("Brain")
            .and_then(|b| b.get("memories"))
            .and_then(|m| m.get("minecraft:hunted_recently"))
            .and_then(|h| h.get("ttl"))
        {
            Some(Tag::Long(t)) => t.to_string(),
            _ => "-".into(),
        };
        let bonus = spawn_bonus(mob).unwrap_or(f64::NAN);
        let flag = |k: &str| matches!(mob.get(k), Some(Tag::Byte(1)));
        let riders = match mob.get("Passengers") {
            Some(Tag::List(p)) => format!(
                " [{}]",
                p.iter().map(describe).collect::<Vec<_>>().join("; ")
            ),
            _ => String::new(),
        };
        format!(
            "{} {} ttl={ttl} bonus={bonus:.6} left={} baby={}{riders}",
            id(Some(mob)),
            gear.join(","),
            flag("LeftHanded"),
            flag("IsBaby") || matches!(mob.get("Age"), Some(Tag::Int(a)) if *a < 0),
        )
    }
    /// The described entities of chunk (x, z) after decorating the 3x3 around it.
    fn chunk_mobs(
        root: &std::path::Path,
        seed: i64,
        dimension: &str,
        x: i32,
        z: i32,
    ) -> Vec<String> {
        use crate::streaming::{ChunkGenerator, Proto};
        let assets = crate::assets::Assets::load(root).unwrap();
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )
        .unwrap();
        let item_data =
            crate::test_resources::item_data(root, DataLoadOrigin::ServerDataLoad).unwrap();
        let terrain_resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let terrain =
            super::super::VanillaTerrain::for_dimension(terrain_resources, seed, dimension)
                .unwrap();
        let mut worker = terrain.worker();
        let mut region: [Proto; 9] = std::array::from_fn(|i| {
            terrain.proto(&mut worker, x + i as i32 % 3 - 1, z + i as i32 / 3 - 1)
        });
        terrain.decorate(&mut worker, &mut region);
        let center = std::mem::replace(&mut region[4], Box::new(()));
        let mut got: Vec<String> = terrain
            .finish(center)
            .entities
            .iter()
            .map(describe)
            .collect();
        got.sort();
        got
    }
    /// Seed 12345's bastion at chunk (-21, 8): the mobs of chunk (-23, 8) as two
    /// vanilla 26.3 runs saved them (weapons and armour, hunting memory, follow
    /// range bonus, handedness), from the region random of that chunk. The
    /// memories are as placed: vanilla saved them 13 brain ticks later.
    #[test]
    fn bastion_chunk_mobs_match_vanilla() {
        let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES").map(PathBuf::from) else {
            return;
        };
        let got = chunk_mobs(&root, 12345, "minecraft:the_nether", -23, 8);
        let mut expected = [
            "piglin golden_sword,-,golden_chestplate,-,- ttl=1760 bonus=0.013784",
            "piglin crossbow,-,-,-,- ttl=806 bonus=-0.011458",
            "piglin golden_sword,-,-,-,- ttl=1315 bonus=-0.084585",
            "piglin golden_sword,-,-,-,- ttl=1489 bonus=-0.038292",
            "piglin_brute golden_axe,-,-,-,- ttl=- bonus=-0.020574",
            "piglin crossbow,-,-,-,- ttl=1620 bonus=-0.079135",
            "hoglin -,-,-,-,- ttl=- bonus=-0.012052",
            "piglin golden_sword,-,-,-,- ttl=783 bonus=-0.077071",
            "piglin crossbow,-,-,golden_leggings,- ttl=1431 bonus=0.007058",
        ]
        .map(|e| format!("{e} left=false baby=false"));
        expected.sort();
        assert_eq!(got, expected);
    }

    /// Seed 12345's ocean ruin at (53, 39, 424): Drowned.finalizeSpawn mounts the
    /// trident drowned on a zombie nautilus, as vanilla saved chunk (3, 26).
    #[test]
    fn ocean_ruin_drowned_match_vanilla() {
        let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES").map(PathBuf::from) else {
            return;
        };
        let got = chunk_mobs(&root, 12345, "minecraft:overworld", 3, 26);
        let d = |gear: &str, bonus: &str| {
            format!("drowned {gear},-,-,-,- ttl=- bonus={bonus} left=false baby=false")
        };
        let mut expected = vec![
            d("-", "0.001996"),
            format!(
                "zombie_nautilus -,-,-,-,- ttl=- bonus=-0.044983 left=false baby=false [{}]",
                d("trident", "-0.045604")
            ),
            d("fishing_rod", "-0.059079"),
            d("-", "0.021658"),
        ];
        expected.sort();
        assert_eq!(got, expected);
    }

    /// A caller that needs the data while the thread reads it waits for that
    /// read, and it is read once.
    #[test]
    fn fill_behind_is_awaited_not_repeated() {
        use std::sync::{atomic::AtomicUsize, mpsc};
        use std::time::Duration;
        let cell = Arc::new(OnceLock::new());
        let loads = Arc::new(AtomicUsize::new(0));
        let (started_tx, started) = mpsc::channel();
        let (open, gate) = mpsc::channel::<()>();
        let handle = {
            let loads = loads.clone();
            fill_behind(&cell, "fill test", move || {
                started_tx.send(()).unwrap();
                gate.recv().unwrap();
                loads.fetch_add(1, Ordering::SeqCst);
                7u32
            })
            .unwrap()
        };
        started.recv().unwrap();
        let (done_tx, done) = mpsc::channel();
        let waiter = {
            let (cell, loads) = (cell.clone(), loads.clone());
            std::thread::spawn(move || {
                let got = *cell.get_or_init(|| {
                    loads.fetch_add(1, Ordering::SeqCst);
                    0
                });
                done_tx.send(got).unwrap();
            })
        };
        // The read isn't finished: the caller is still waiting.
        assert!(done.recv_timeout(Duration::from_millis(50)).is_err());
        open.send(()).unwrap();
        assert_eq!(done.recv_timeout(Duration::from_secs(10)), Ok(7));
        handle.join().unwrap();
        waiter.join().unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    /// A read that fails leaves the same answer as a failed read on the tick:
    /// no data, kept, and not read again.
    #[test]
    fn fill_behind_keeps_a_failed_read() {
        let cell: Arc<OnceLock<Option<u32>>> = Arc::new(OnceLock::new());
        fill_behind(&cell, "fill test", || None)
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(cell.get(), Some(&None));
        assert_eq!(*cell.get_or_init(|| Some(1)), None);
    }

    /// Without resources the finalizer has no data, read ahead or not.
    #[test]
    fn load_behind_without_resources_has_no_data() {
        let dir = std::env::temp_dir().join("horizon-structure-mobs-none");
        // The item data is a separate load from the (absent) structure resources.
        let items = std::env::temp_dir().join("horizon-structure-mobs-items");
        std::fs::create_dir_all(&items).unwrap();
        std::fs::write(items.join("items.json"), "{}").unwrap();
        let item_data = crate::test_resources::item_data(
            &items,
            horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
        )
        .unwrap();
        let finalizer = StructureMobFinalizer::new(dir, "minecraft:overworld", item_data);
        finalizer.load_behind();
        // The thread has to fill the cell on its own, before anyone asks.
        for _ in 0..1000 {
            if finalizer.data.get().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(finalizer.data.get().is_some(), "the thread filled nothing");
        assert!(finalizer.data().is_none());
    }
}
