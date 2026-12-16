//! Facts the mob AI and renderer read from vanilla code, exported by
//! `VanillaMobDataExporter` into `mob-data.json`: per-state pathfinding types
//! (`WalkNodeEvaluator.getPathTypeFromState` with vanilla's tags bound),
//! pathfindability, spawn-surface predicates, collision tops, each entity
//! type's spawn placement and the client's keyframe animation definitions.
use super::keyframes::Animation;
use super::path::PathType;
use crate::blocks::{BlockFacts, Fluid, StateFacts};
use horizon_assets::resource_source::ResourceRoot;
use horizon_world::registry::BlockStateId;
pub use mod_api::entity::mobs::PathComputationType;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::atomic::{AtomicU8, Ordering},
};

const LAND: u16 = 1;
const WATER: u16 = 2;
const AIR: u16 = 4;
/// Set in a state's override byte once a mod part answered `isPathfindable` for it.
const OVERRIDDEN: u8 = 0x80;
/// Precomputed static adjacent-hazard bits stored in [`ResolvedState::adjacent`].
pub(super) const ADJ_SWEET_BERRY_BUSH: u8 = 1 << 0;
pub(super) const ADJ_ALWAYS_BURNING: u8 = 1 << 1;
pub(super) const ADJ_VANILLA_FIRE: u8 = 1 << 2;
pub(super) const ADJ_WATER_FLUID: u8 = 1 << 3;
/// `isValidSpawn` for a typical monster (zombie).
pub const VALID_SPAWN: u16 = 8;
/// `isValidSpawn` for ocelots/parrots (leaves allowed).
pub const VALID_SPAWN_LEAVES: u16 = 16;
/// `isValidSpawn` for polar bears (ice allowed).
pub const VALID_SPAWN_ICE: u16 = 32;
pub const REDSTONE_CONDUCTOR: u16 = 64;
/// `NaturalSpawner.isValidEmptySpawnBlock` for a zombie.
pub const VALID_EMPTY_SPAWN: u16 = 128;
pub const STURDY_TOP: u16 = 256;
/// BlockState.isSolid
pub const SOLID: u16 = 512;
pub const SOLID_RENDER: u16 = 1024;
/// `BlockState.isSignalSource`.
pub const SIGNAL_SOURCE: u16 = 2048;

/// The path flag bit of `kind`.
fn path_bit(kind: PathComputationType) -> u16 {
    match kind {
        PathComputationType::Land => LAND,
        PathComputationType::Water => WATER,
        PathComputationType::Air => AIR,
    }
}

/// Vanilla's state-based burning-block predicate, shared by spawn safety and
/// the default block adjacent-path answer.
pub(super) fn vanilla_burning_block(block: &str, emits_light: bool, in_fire_tag: bool) -> bool {
    in_fire_tag
        || matches!(
            block,
            "minecraft:lava" | "minecraft:magma_block" | "minecraft:lava_cauldron"
        )
        || matches!(block, "minecraft:campfire" | "minecraft:soul_campfire") && emits_light
}

/// `WalkNodeEvaluator.checkNeighbourBlocks`: the type a neighbour of type `t` gives a node.
pub(super) fn vanilla_adjacent(t: PathType) -> Option<PathType> {
    match t {
        PathType::Damaging => Some(PathType::DamagingInNeighbor),
        PathType::Fire | PathType::Lava => Some(PathType::FireInNeighbor),
        PathType::Water => Some(PathType::WaterBorder),
        PathType::DamageCautious => Some(PathType::DamageCautious),
        _ => None,
    }
}

/// Precomputed `ADJ_*` bits from a state's static [`StateFacts`] for
/// `WalkNodeEvaluator.checkNeighbourBlocks`.
pub(super) fn adjacent_flags_for_facts(facts: &StateFacts) -> u8 {
    let mut flags = 0u8;
    let name = &*facts.name;
    if name == "minecraft:sweet_berry_bush" {
        flags |= ADJ_SWEET_BERRY_BUSH;
    } else if vanilla_burning_block(name, facts.emission > 0, false) {
        flags |= ADJ_ALWAYS_BURNING;
    } else if matches!(name, "minecraft:fire" | "minecraft:soul_fire") {
        flags |= ADJ_VANILLA_FIRE;
    }
    if matches!(facts.fluid, Fluid::Water | Fluid::Modded) {
        flags |= ADJ_WATER_FLUID;
    }
    flags
}

#[derive(Clone, Copy, Debug)]
pub struct StateData {
    pub path: PathType,
    pub flags: u16,
    /// Collision shape top (0 when the shape is empty).
    pub top: f32,
}
impl StateData {
    /// `getPathTypeFromState` once the state's `isPathfindable(LAND)` answer is `land`. The
    /// export holds vanilla's type for the block's own answer, and only the last steps read it
    /// (`Blocked`, else `Water` for a water state, else `Open`), after air and every type a
    /// block has of its own; `air` and `water` say what the state is.
    fn path_with_land(self, land: bool, air: bool, water: bool) -> PathType {
        let own_type = matches!(
            self.path,
            PathType::Blocked | PathType::Water | PathType::Open
        );
        if land == (self.flags & LAND != 0) || air || !own_type {
            self.path
        } else if !land {
            PathType::Blocked
        } else if water {
            PathType::Water
        } else {
            PathType::Open
        }
    }
}
/// One state's answers once its mod parts were asked (see [`MobData::resolve_parts`]). Atomics,
/// so a `/reload` replaces them while the shared [`MobData`] is read.
#[derive(Debug)]
pub struct ResolvedState {
    /// [`OVERRIDDEN`] plus one bit per [`PathComputationType`] once a part answered
    /// `isPathfindable`; zero while the block answers.
    pathfindable: AtomicU8,
    /// `getPathTypeFromState`, as `PathType as u8`.
    path: AtomicU8,
    /// Precomputed `ADJ_*` adjacent-hazard bits from [`StateFacts`].
    adjacent: AtomicU8,
}
impl ResolvedState {
    /// The answers of a state no part was asked about: the export's plus its
    /// precomputed static adjacent-hazard bits.
    fn exported(data: &StateData, facts: &StateFacts) -> Self {
        Self {
            pathfindable: AtomicU8::new(0),
            path: AtomicU8::new(data.path as u8),
            adjacent: AtomicU8::new(adjacent_flags_for_facts(facts)),
        }
    }
    #[inline]
    pub(super) fn path_type(&self) -> PathType {
        PathType::ALL[usize::from(self.path.load(Ordering::Relaxed))]
    }
    #[inline]
    pub(super) fn adjacent_flags(&self) -> u8 {
        self.adjacent.load(Ordering::Relaxed)
    }
}
/// What [`MobData::resolve_parts`] asks of each state's mod parts, in vanilla's order. A
/// question is `None` when no part answers it, and every state keeps the block's answer.
#[derive(Default)]
pub struct PartAnswers<'a> {
    /// `isPathfindable`, by state id: the [`Self::pathfindable_bit`] of each
    /// [`PathComputationType`] the state's parts answered true, given the block's own answer
    /// ([`MobData::block_pathfindable`]). One entry per state of [`MobData::states`].
    pub pathfindable: Option<&'a [u8]>,
}
impl PartAnswers<'_> {
    /// The bit `kind` sets in a [`Self::pathfindable`] entry.
    pub fn pathfindable_bit(kind: PathComputationType) -> u8 {
        path_bit(kind) as u8
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    OnGround,
    InWater,
    InLava,
    NoRestrictions,
}
pub struct MobData {
    pub states: Vec<StateData>,
    /// What the mods' block parts made of each state, by state (see [`MobData::resolve_parts`]).
    /// Empty until parts first resolve: every state then answers as the export says.
    pub resolved: std::sync::OnceLock<Vec<ResolvedState>>,
    pub placements: HashMap<String, Placement>,
    /// Each entity type's `SpawnPlacements.getHeightmapType`.
    pub heightmaps: HashMap<String, String>,
    pub animations: HashMap<String, Animation>,
    /// Replaced when the resource packs change (the rest of `MobData` never is).
    pub villager_hats: std::sync::RwLock<super::villager_hats::VillagerHats>,
    /// The packs' custom entity models (OptiFine CEM); replaced when the resource packs change.
    pub cem: std::sync::RwLock<std::sync::Arc<super::cem::CemModels>>,
    /// The packs' random entity textures, replaced with them too.
    pub random_textures: std::sync::RwLock<horizon_optifine::random_textures::RandomTextures>,
    /// The packs' emissive overlays of entity textures, replaced with them too.
    pub emissive: std::sync::RwLock<std::sync::Arc<horizon_optifine::emissive::Emissive>>,
    /// ETF's blinking textures, replaced with the packs too.
    pub blinks: std::sync::RwLock<horizon_optifine::blink::Blinks>,
    /// Biome tags (spawns_warm_variant_farm_animals, is_ocean...) by tag id.
    pub biome_tags: HashMap<String, std::collections::HashSet<String>>,
    /// Entity type tags (`data/*/tags/entity_type`).
    pub entity_tags: HashMap<String, std::collections::HashSet<String>>,
    /// The villager POI type of every block state (`PoiTypes.forState`),
    /// worked out the first time a villager looks for one.
    pub pois: std::sync::OnceLock<Vec<Option<horizon_world::poi::PoiType>>>,
    /// [`MobData::placement`] of each species' entity type (by `Species as
    /// usize`), worked out the first time a spawn asks.
    pub species_placements: std::sync::OnceLock<Vec<Placement>>,
    /// The spawn rules mods declared (`RegisterSpawnPlacementsEvent`), by
    /// entity type id: resolved once at load by [`MobData::register_mod_spawn`],
    /// empty with no mod. Their placement type and heightmap sit in
    /// [`MobData::placements`] and [`MobData::heightmaps`] as vanilla's do.
    pub mod_spawns: HashMap<String, mod_api::SpawnPlacementRule>,
}
impl MobData {
    pub fn load(root: &ResourceRoot, facts: &BlockFacts) -> Self {
        let source = root.source();
        let root = root.prepared();
        let parsed: Option<Value> = fs::read(root.join("mob-data.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        let mut data = match parsed {
            Some(v)
                if v["states"]
                    .as_array()
                    .is_some_and(|a| a.len() == facts.states.len()) =>
            {
                Self::from_json(&v)
            }
            _ => Self::fallback(facts),
        };
        data.biome_tags = crate::items::load_tags(
            root,
            "worldgen/biome",
            &horizon_world::loot::PackOverlay::NONE,
        )
        .unwrap_or_default();
        data.entity_tags =
            crate::items::load_tags(root, "entity_type", &horizon_world::loot::PackOverlay::NONE)
                .unwrap_or_default();
        data.villager_hats =
            std::sync::RwLock::new(super::villager_hats::VillagerHats::load(source));
        let random = horizon_optifine::random_textures::RandomTextures::scan(source);
        let blinks = horizon_optifine::blink::Blinks::scan(source, &random);
        let mut emissive = horizon_optifine::emissive::Emissive::scan(source, &random);
        emissive.pair_beside(source, blinks.files());
        data.emissive = std::sync::RwLock::new(std::sync::Arc::new(emissive));
        data.blinks = std::sync::RwLock::new(blinks);
        data.random_textures = std::sync::RwLock::new(random);
        data
    }
    /// Only the keyframe animation definitions of `mob-data.json`.
    pub fn load_animations(root: &Path) -> HashMap<String, Animation> {
        fs::read(root.join("mob-data.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .map(|v| Self::from_json(&v).animations)
            .unwrap_or_default()
    }
    fn resolved_state(&self, state: BlockStateId) -> Option<&ResolvedState> {
        self.resolved
            .get()
            .and_then(|table| table.get(state.0 as usize))
    }
    /// The per-state resolved table, initialized lazily on first adjacency lookup
    /// or on [`Self::resolve_parts`].
    pub(super) fn resolved_states(&self, facts: &BlockFacts) -> &[ResolvedState] {
        self.resolved.get_or_init(|| {
            self.states
                .iter()
                .enumerate()
                .map(|(i, data)| ResolvedState::exported(data, facts.get(BlockStateId(i as u32))))
                .collect()
        })
    }
    /// `BlockState.isPathfindable(type)` using an already-fetched resolved table.
    #[inline]
    pub(super) fn pathfindable_in(
        &self,
        resolved: &[ResolvedState],
        state: BlockStateId,
        kind: PathComputationType,
    ) -> bool {
        let given = resolved
            .get(state.0 as usize)
            .map_or(0, |slot| slot.pathfindable.load(Ordering::Relaxed));
        if given & OVERRIDDEN != 0 {
            u16::from(given) & path_bit(kind) != 0
        } else {
            self.state(state).flags & path_bit(kind) != 0
        }
    }
    /// `BlockState.isPathfindable(type)`: the block's own answer, or the one a mod part gave.
    pub fn pathfindable(&self, state: BlockStateId, kind: PathComputationType) -> bool {
        let given = self
            .resolved_state(state)
            .map_or(0, |slot| slot.pathfindable.load(Ordering::Relaxed));
        if given & OVERRIDDEN != 0 {
            u16::from(given) & path_bit(kind) != 0
        } else {
            self.state(state).flags & path_bit(kind) != 0
        }
    }
    /// The block's own `isPathfindable(kind)`, the export's, whatever a mod part answered.
    pub fn block_pathfindable(&self, state: BlockStateId, kind: PathComputationType) -> bool {
        self.state(state).flags & path_bit(kind) != 0
    }
    /// Vanilla static classification after state-only `isPathfindable` resolution.
    /// Positional path-type overrides are applied by `MobWorld`, never stored here.
    pub fn path_type(&self, state: BlockStateId) -> PathType {
        self.resolved_state(state)
            .map_or_else(|| self.state(state).path, ResolvedState::path_type)
    }
    /// Keep each state's mod-part answers, asked once by the game's per-state resolver: they
    /// depend on the state alone, so path finding and spawning read them with nothing
    /// dispatched. Called when parts install, at world load and on every `/reload`; a question
    /// with no answer in `answers` gives every state its block's answer again. `facts` says
    /// which states are air and which hold water.
    pub fn resolve_parts(&self, facts: &BlockFacts, answers: &PartAnswers<'_>) {
        let table = self.resolved_states(facts);
        for ((i, data), slot) in self.states.iter().enumerate().zip(table) {
            let state = BlockStateId(i as u32);
            let given = answers
                .pathfindable
                .map_or(0, |answers| OVERRIDDEN | answers[i]);
            let land = if given & OVERRIDDEN != 0 {
                u16::from(given) & LAND != 0
            } else {
                data.flags & LAND != 0
            };
            let f = facts.get(state);
            let water = f.fluid == Fluid::Water;
            let path = data.path_with_land(land, facts.is_air(state), water);
            slot.pathfindable.store(given, Ordering::Relaxed);
            slot.path.store(path as u8, Ordering::Relaxed);
            slot.adjacent
                .store(adjacent_flags_for_facts(f), Ordering::Relaxed);
        }
    }
    pub fn entity_has(&self, tag: &str, entity: &str) -> bool {
        self.entity_tags
            .get(tag)
            .is_some_and(|s| s.contains(entity))
    }
    pub fn biome_has(&self, tag: &str, biome: &str) -> bool {
        self.biome_tags.get(tag).is_some_and(|s| s.contains(biome))
    }
    fn from_json(v: &Value) -> Self {
        let states = v["states"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| StateData {
                path: PathType::from_name(s[0].as_str().unwrap_or("BLOCKED")),
                flags: s[1].as_u64().unwrap_or(0) as u16,
                top: s[2].as_f64().unwrap_or(0.0) as f32,
            })
            .collect();
        let placements = v["placements"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, p)| {
                let placement = match p["placement"].as_str() {
                    Some("on_ground") => Placement::OnGround,
                    Some("in_water") => Placement::InWater,
                    Some("in_lava") => Placement::InLava,
                    _ => Placement::NoRestrictions,
                };
                (k.clone(), placement)
            })
            .collect();
        let heightmaps = v["placements"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, p)| Some((k.clone(), p["heightmap"].as_str()?.to_owned())))
            .collect();
        let animations = v["animations"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, a)| (k.clone(), Animation::parse(a)))
            .collect();
        Self {
            resolved: Default::default(),
            states,
            placements,
            heightmaps,
            animations,
            villager_hats: Default::default(),
            cem: Default::default(),
            random_textures: Default::default(),
            emissive: Default::default(),
            blinks: Default::default(),
            biome_tags: HashMap::new(),
            entity_tags: HashMap::new(),
            pois: Default::default(),
            species_placements: Default::default(),
            mod_spawns: Default::default(),
        }
    }
    /// Without the export, approximate path types from the gameplay facts.
    pub fn fallback(facts: &BlockFacts) -> Self {
        let states = facts
            .states
            .iter()
            .map(|f| {
                let name = &*f.name;
                let path = if matches!(
                    name,
                    "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
                ) {
                    PathType::Open
                } else if f.fluid == Fluid::Lava && !f.waterlogged {
                    PathType::Lava
                } else if name.ends_with("fence") || name.ends_with("_wall") {
                    PathType::Fence
                } else if name.ends_with("leaves") {
                    PathType::Leaves
                } else if name == "minecraft:fire" || name == "minecraft:magma_block" {
                    PathType::Fire
                } else if f.full_collision {
                    PathType::Blocked
                } else if f.fluid == Fluid::Water {
                    PathType::Water
                } else {
                    PathType::Open
                };
                let mut flags = 0;
                if !f.full_collision {
                    flags |= LAND | AIR;
                    // The flag is the zombie's `isValidEmptySpawnBlock`
                    // answer, so every vanilla conjunct must hold here or
                    // `is_valid_empty_spawn`'s fast path would admit a cell
                    // vanilla rejects when the export is missing: a signal
                    // source, a burning or otherwise dangerous block, a
                    // `PREVENT_MOB_SPAWNING_INSIDE` rail, or a non-empty
                    // fluid. A zombie is neither fire-immune nor tagged
                    // immune to any of these, so burning and the
                    // other-dangerous blocks all reject.
                    let burning = vanilla_burning_block(
                        name,
                        f.emission > 0,
                        matches!(name, "minecraft:fire" | "minecraft:soul_fire"),
                    );
                    let dangerous = burning
                        || matches!(
                            name,
                            "minecraft:wither_rose"
                                | "minecraft:sweet_berry_bush"
                                | "minecraft:cactus"
                                | "minecraft:powder_snow"
                        );
                    // The vanilla classes whose `isSignalSource` answers
                    // true (superclasses included, so their subclasses
                    // inherit it).
                    let signal = [
                        "BasePressurePlateBlock",
                        "ButtonBlock",
                        "DaylightDetectorBlock",
                        "DetectorRailBlock",
                        "DiodeBlock",
                        "JukeboxBlock",
                        "LecternBlock",
                        "LeverBlock",
                        "LightningRodBlock",
                        "ObserverBlock",
                        "PoweredBlock",
                        "RedstoneTorchBlock",
                        "RedstoneWireBlock",
                        "SculkSensorBlock",
                        "TargetBlock",
                        "TrappedChestBlock",
                        "TripWireHookBlock",
                    ]
                    .iter()
                    .any(|c| f.has_class(c));
                    // The vanilla `prevent_mob_spawning_inside` tag is `#rails`.
                    let prevent = matches!(
                        name,
                        "minecraft:rail"
                            | "minecraft:powered_rail"
                            | "minecraft:detector_rail"
                            | "minecraft:activator_rail"
                    );
                    if f.fluid == Fluid::None && !dangerous && !signal && !prevent {
                        flags |= VALID_EMPTY_SPAWN;
                    }
                    // The exported signal-source bit (#21848) is what the
                    // empty-spawn slow path refuses on, so the fallback must
                    // carry it too, not just withhold `VALID_EMPTY_SPAWN`.
                    if signal {
                        flags |= SIGNAL_SOURCE;
                    }
                }
                if f.fluid == Fluid::Water {
                    flags |= WATER;
                }
                if f.full_collision {
                    flags |=
                        VALID_SPAWN | VALID_SPAWN_ICE | REDSTONE_CONDUCTOR | STURDY_TOP | SOLID;
                }
                StateData {
                    path,
                    flags,
                    top: if f.full_collision { 1.0 } else { 0.0 },
                }
            })
            .collect();
        Self {
            resolved: Default::default(),
            states,
            placements: HashMap::new(),
            heightmaps: HashMap::new(),
            animations: HashMap::new(),
            villager_hats: Default::default(),
            cem: Default::default(),
            random_textures: Default::default(),
            emissive: Default::default(),
            blinks: Default::default(),
            biome_tags: HashMap::new(),
            entity_tags: HashMap::new(),
            pois: Default::default(),
            species_placements: Default::default(),
            mod_spawns: Default::default(),
        }
    }
    pub fn state(&self, id: BlockStateId) -> StateData {
        self.states
            .get(id.0 as usize)
            .copied()
            .unwrap_or(StateData {
                path: PathType::Blocked,
                flags: 0,
                top: 1.0,
            })
    }
    /// `SpawnPlacements.getHeightmapType` (MOTION_BLOCKING_NO_LEAVES unless registered).
    pub fn heightmap(&self, entity: &str) -> &str {
        self.heightmaps
            .get(entity)
            .map_or("MOTION_BLOCKING_NO_LEAVES", String::as_str)
    }
    pub fn placement(&self, entity: &str) -> Placement {
        self.placements
            .get(entity)
            .copied()
            .unwrap_or(Placement::OnGround)
    }
    /// `SpawnPlacements.isSpawnPositionOk`'s placement type for `entity`, a type
    /// of species `s`: a mod type's declared one, else the species'.
    pub fn entity_placement(&self, entity: &str, s: super::Species) -> Placement {
        if self.mod_spawns.contains_key(entity) {
            self.placement(entity)
        } else {
            self.species_placement(s)
        }
    }
    /// Take a mod's spawn rule for its entity type `id` (`SpawnPlacements.register`).
    pub fn register_mod_spawn(&mut self, id: &str, rule: &mod_api::SpawnPlacementRule) {
        use mod_api::Heightmap as H;
        use mod_api::SpawnPlacementType as T;
        let placement = match rule.placement {
            T::OnGround => Placement::OnGround,
            T::InWater => Placement::InWater,
            T::InLava => Placement::InLava,
            _ => Placement::NoRestrictions,
        };
        let heightmap = match rule.heightmap {
            H::WorldSurface => "WORLD_SURFACE",
            H::MotionBlocking => "MOTION_BLOCKING",
            H::OceanFloor => "OCEAN_FLOOR",
            _ => "MOTION_BLOCKING_NO_LEAVES",
        };
        self.placements.insert(id.to_owned(), placement);
        self.heightmaps.insert(id.to_owned(), heightmap.to_owned());
        self.mod_spawns.insert(id.to_owned(), rule.clone());
    }
    /// [`MobData::placement`] of the species' entity type, without building
    /// its id: natural spawning asks it for every position it tries.
    pub fn species_placement(&self, s: super::Species) -> Placement {
        let table = self.species_placements.get_or_init(|| {
            let defs = super::species::ALL;
            let len = defs
                .iter()
                .map(|d| d.species as usize + 1)
                .max()
                .unwrap_or(0);
            let mut table = vec![Placement::OnGround; len];
            // `species::def` takes a species' first definition: so does this.
            for d in defs.iter().rev() {
                table[d.species as usize] = self.placement(&format!("minecraft:{}", d.name));
            }
            table
        });
        table.get(s as usize).copied().unwrap_or_else(|| {
            self.placement(&format!("minecraft:{}", super::species::def(s).name))
        })
    }
}

#[cfg(test)]
#[path = "path_type_tests.rs"]
mod path_type_tests;

#[cfg(test)]
mod adjacent_flags_tests {
    use super::*;
    use crate::blocks::{RenderShape, Sounds};
    use std::sync::Arc;

    fn make_fact(name: &str, full: bool, emission: u8, fluid: Fluid) -> StateFacts {
        let sound: Arc<str> = Arc::from("");
        StateFacts {
            name: Arc::from(name),
            emission,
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
            fluid,
            fluid_level: u8::from(fluid != Fluid::None),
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

    #[test]
    fn adjacent_flags_match_vanilla_predicates_and_survive_resolve_parts() {
        let mut facts = BlockFacts {
            states: vec![
                make_fact("minecraft:air", false, 0, Fluid::None),
                make_fact("minecraft:stone", true, 0, Fluid::None),
                make_fact("minecraft:sweet_berry_bush", false, 0, Fluid::None),
                make_fact("minecraft:lava", false, 15, Fluid::Lava),
                make_fact("minecraft:magma_block", true, 3, Fluid::None),
                make_fact("minecraft:lava_cauldron", true, 15, Fluid::None),
                make_fact("minecraft:campfire", false, 15, Fluid::None),
                make_fact("minecraft:campfire", false, 0, Fluid::Water),
                make_fact("minecraft:soul_campfire", false, 10, Fluid::None),
                make_fact("minecraft:soul_campfire", false, 0, Fluid::None),
                make_fact("minecraft:fire", false, 15, Fluid::None),
                make_fact("minecraft:soul_fire", false, 10, Fluid::None),
                make_fact("minecraft:water", false, 0, Fluid::Water),
                make_fact("mod:custom_fluid", false, 0, Fluid::Modded),
                make_fact("minecraft:redstone_torch", false, 7, Fluid::None),
                make_fact("minecraft:rail", false, 0, Fluid::None),
            ],
            air: BlockStateId(0),
            woods: Default::default(),
            sign_texts: Default::default(),
            experience: Default::default(),
        };
        let expected_flags = [
            0,
            0,
            ADJ_SWEET_BERRY_BUSH,
            ADJ_ALWAYS_BURNING,
            ADJ_ALWAYS_BURNING,
            ADJ_ALWAYS_BURNING,
            ADJ_ALWAYS_BURNING,
            ADJ_WATER_FLUID,
            ADJ_ALWAYS_BURNING,
            0,
            ADJ_VANILLA_FIRE,
            ADJ_VANILLA_FIRE,
            ADJ_WATER_FLUID,
            ADJ_WATER_FLUID,
            0,
            0,
        ];
        // The redstone torch fact carries its vanilla class chain, as the
        // loader's facts do; the fallback reads signal sources from it.
        facts.states[14].classes = ["RedstoneTorchBlock", "BaseTorchBlock", "Block"]
            .iter()
            .map(|c| Arc::from(*c))
            .collect();
        let data = MobData::fallback(&facts);
        // The fallback's empty-spawn bit is the zombie's
        // `isValidEmptySpawnBlock` answer: set only where every conjunct
        // holds (air 0, unlit soul campfire 9); clear for a full block
        // (stone 1), every fluid state (lava 3, waterlogged campfire 7,
        // water 12, modded fluid 13), a burning block (lit campfire 6, lit
        // soul campfire 8, fire 10, soul fire 11), a dangerous block
        // (sweet berry bush 2), a signal source (redstone torch 14) and a
        // `PREVENT_MOB_SPAWNING_INSIDE` rail (15).
        for (i, want) in [
            (0, true),
            (1, false),
            (2, false),
            (3, false),
            (6, false),
            (7, false),
            (8, false),
            (9, true),
            (10, false),
            (11, false),
            (12, false),
            (13, false),
            (14, false),
            (15, false),
        ] {
            assert_eq!(
                data.states[i].flags & VALID_EMPTY_SPAWN != 0,
                want,
                "fallback empty-spawn bit for state index {i}"
            );
        }
        // The redstone torch (14) carries the exported signal-source bit the
        // slow path refuses on; plain air (0) does not.
        assert_ne!(
            data.states[14].flags & SIGNAL_SOURCE,
            0,
            "fallback signal-source bit for the redstone torch"
        );
        assert_eq!(
            data.states[0].flags & SIGNAL_SOURCE,
            0,
            "fallback signal-source bit for air"
        );
        let table = data.resolved_states(&facts);
        assert_eq!(table.len(), expected_flags.len());
        for (i, &want) in expected_flags.iter().enumerate() {
            assert_eq!(table[i].adjacent_flags(), want, "state index {i}");
        }
        // Lazy initialization must preserve exported path_type and pathfindable.
        assert_eq!(data.path_type(BlockStateId(1)), PathType::Blocked);
        assert!(!data.pathfindable(BlockStateId(1), PathComputationType::Land));
        // Overriding stone to land-pathfindable updates path & pathfindable while keeping adjacent flags.
        let mut overrides = vec![0u8; facts.states.len()];
        overrides[1] = PartAnswers::pathfindable_bit(PathComputationType::Land);
        data.resolve_parts(
            &facts,
            &PartAnswers {
                pathfindable: Some(&overrides),
            },
        );
        assert_eq!(data.path_type(BlockStateId(1)), PathType::Open);
        assert!(data.pathfindable_in(table, BlockStateId(1), PathComputationType::Land));
        for (i, &want) in expected_flags.iter().enumerate() {
            assert_eq!(table[i].adjacent_flags(), want, "after resolve_parts {i}");
        }
        // Clearing overrides restores stone to Blocked and preserves adjacent flags.
        data.resolve_parts(&facts, &PartAnswers::default());
        assert_eq!(data.path_type(BlockStateId(1)), PathType::Blocked);
        assert!(!data.pathfindable_in(table, BlockStateId(1), PathComputationType::Land));
        // Out-of-bounds state id falls back cleanly without panicking.
        assert!(!data.pathfindable_in(table, BlockStateId(9999), PathComputationType::Land));
        assert_eq!(adjacent_flags_for_facts(facts.get(BlockStateId(9999))), 0);
    }
}
