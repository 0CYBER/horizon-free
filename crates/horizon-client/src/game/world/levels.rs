//! A server's levels, one per dimension (`MinecraftServer.levels`).
//!
//! The game's tick code reads one level: the one in place, held in `Game`'s
//! own fields (the world, its streaming and save, block ticks, entities).
//! A server (the dedicated server and single player's server thread) keeps
//! the other dimensions' levels here and ticks each one with players or forced
//! chunks by swapping it into place (`enter_level`), the way `as_guest` swaps a player
//! in, so the tick code runs unchanged, one level at a time.
//!
//! Shared by every level, as vanilla's derived levels share the
//! Overworld's level data: the game time, the day time and the weather, the
//! game rules, the scoreboard, the maps and the entities waiting to arrive
//! through a portal.

#[path = "levels/exchange.rs"]
mod exchange;

use super::commands::Target;
use super::entity_residency::{define_resident_access, resident_owners};
use super::{
    Dim, ExperienceOrb, FallingBlock, Game, ItemEntity, Mob, boats, commands,
    creaking::CreakingState, dragon, fireworks, lightning, machines, minecarts,
    ominous_item_spawner, persist, raids::Raiding, sculk::SculkState, tnt, trident,
};
use horizon_client::join_seq::{
    Joined,
    residency::{
        Journal, Kind, Owner,
        table::{EntityLookup, Location, SourceEntity},
    },
};
use horizon_client::spans::time as span;
use horizon_client::{
    Result, block_entity_anim::BlockEntityAnims, random_tick_sections::RandomTickSections,
    save::SaveDir, streaming::Streaming, tick_chunk_membership::TickChunkMembership,
    ticket_levels::ChunkTickets, vanillagen::VanillaTerrain, world::World,
};
use horizon_core::geometry::Aabb;
use horizon_world::level::{LevelEvent, Ticks};
use mod_api::DimensionKey;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

/// A borrowed counting view: no resident-table scans and no allocation for gauges.
pub(super) struct EntityCountView<'a> {
    pub(super) fixed: [(&'static str, usize); 19],
    pub(super) mobs: &'a [Mob],
    pub(super) projectiles: &'a [horizon_client::projectiles::Projectile],
    pub(super) general: &'a super::general::GeneralRows,
    pub(super) others: &'a [commands::OtherEntity],
}
impl EntityCountView<'_> {
    pub(super) fn total(&self) -> usize {
        self.fixed.iter().map(|(_, n)| n).sum::<usize>()
            + self.projectiles.len()
            + self.mobs.len()
            + self.general.len()
            + self.others.len()
    }
    pub(super) fn registry_counts(&self) -> Vec<(String, u32)> {
        let mut counts = std::collections::BTreeMap::<&str, u32>::new();
        for &(id, n) in &self.fixed {
            if n > 0 {
                *counts.entry(id).or_default() += n as u32;
            }
        }
        for projectile in self.projectiles {
            *counts.entry(projectile.kind.id()).or_default() += 1;
        }
        for mob in self.mobs.iter().filter(|mob| !mob.removed) {
            *counts.entry(&mob.kind.id).or_default() += 1;
        }
        let catalog = super::general::general_type_catalog();
        for row in self.general.iter() {
            *counts.entry(catalog.key(row.type_slot)).or_default() += 1;
        }
        for row in self.others {
            *counts.entry(&row.kind).or_default() += 1;
        }
        counts
            .into_iter()
            .map(|(id, n)| (id.to_owned(), n))
            .collect()
    }
}

// Both Game and Parked own these typed families. Keep their instrumentation in one list.
macro_rules! entity_count_view {
    ($level:expr, $projectiles:expr, $general:expr, $knots:expr) => {
        crate::game::levels::EntityCountView {
            fixed: [
                ("minecraft:item", $level.dropped.len()),
                ("minecraft:experience_orb", $level.orbs.len()),
                ("minecraft:minecart", $level.carts.len()),
                ("minecraft:boat", $level.boats.len()),
                ("minecraft:falling_block", $level.falling.len()),
                ("minecraft:painting", $level.paintings.len()),
                ("minecraft:item_frame", $level.item_frames.len()),
                ("minecraft:armor_stand", $level.armor_stands.len()),
                ("minecraft:trident", $level.tridents.len()),
                ("minecraft:firework_rocket", $level.rockets.len()),
                ("minecraft:tnt", $level.tnts.len()),
                ("minecraft:end_crystal", $level.crystals.len()),
                ("minecraft:leash_knot", $knots.len()),
                (
                    "minecraft:ominous_item_spawner",
                    $level.ominous_spawners.len(),
                ),
                ("minecraft:cushion", $level.cushions.len()),
                ("minecraft:area_effect_cloud", $level.breath_clouds.len()),
                ("minecraft:lightning_bolt", $level.bolts.len()),
                ("minecraft:evoker_fangs", $level.fangs.perf_count()),
                // Multipart hitboxes are not independently admitted world entities.
                ("minecraft:ender_dragon", $level.dragon.iter().count()),
            ],
            mobs: &$level.mobs,
            projectiles: $projectiles,
            general: $general,
            others: &$level.others,
        }
    };
}
pub(super) use entity_count_view;

/// Server passes an unused extra level stays open before its save and close.
/// A built-in level loses its chunks, not the level itself.
const IDLE_TICKS: u32 = 300;
/// Ticks between an autosave that failed and its next try.
pub(in crate::game) const AUTOSAVE_RETRY_TICKS: u32 = 20;

/// Gives back the room a level's entity lists kept from a crowd, in place (`Game`) or parked.
macro_rules! trim_entity_lists {
    ($level:ident, $($projectiles:ident).+, $($knots:ident).+, $($general:ident).+) => {{
        $level.mobs.trim();
        $level.dropped.trim();
        $level.orbs.trim();
        $level.armor_stands.trim();
        $level.item_frames.trim();
        $level.paintings.trim();
        $level.boats.trim();
        $level.carts.trim();
        $level.others.trim();
        $level.tnts.trim();
        $level.cushions.trim();
        $level.falling.trim();
        $level.rockets.trim();
        $level.tridents.trim();
        $level.ominous_spawners.trim();
        $level.breath_clouds.trim();
        $level.crystals.trim();
        $level.fangs.list.trim();
        $level.$($projectiles).+.trim();
        $level.$($knots).+.trim();
        $level.$($general).+.rows.trim();
    }};
}
pub(super) use trim_entity_lists;

/// A level that is not in place: every per-level field of `Game`.
pub(super) struct Parked {
    pub(super) world: World,
    pub(super) streaming: Streaming,
    locator: Option<Arc<VanillaTerrain>>,
    save: Arc<SaveDir>,
    pub(super) block_ticks: Ticks,
    tick_chunks: TickChunkMembership,
    tickets: ChunkTickets,
    /// The warm tier's sweep over this level's columns (`Game::tier_terrain`): its queue, cold
    /// ages and packed set are this level's coordinates, so they park with it.
    terrain_tiers: horizon_client::terrain_tiers::TerrainTiers,
    random_tick_sections: RandomTickSections,
    postprocess_ready: horizon_client::postprocess_ready::PostprocessReady,
    level_events: Vec<LevelEvent>,
    /// Entity portal processes and cooldowns belong to this level's entities.
    pub(super) portal_states: HashMap<u32, horizon_client::nether_portal::PortalState>,
    /// End gateway travellers and the chunks their exits keep loaded belong to
    /// this level's entities too (`Game::swap_level`).
    end_gateways: HashMap<u32, horizon_client::end_gateway::Traveller>,
    end_arrivals: Vec<super::end::GatewayArrival>,
    end_areas: Vec<(i32, i32)>,
    end_tickets: Vec<((i32, i32), u32)>,
    /// Which of this level's chunks may hold a portal (`Game::find_portals`), kept per level:
    /// one cache asked by two levels in turn read every palette of both again each tick.
    pub(super) portal_sections: horizon_client::portal_sections::PortalSections,
    /// `Portals::travel_sections` of this level.
    pub(super) travel_sections: horizon_client::portal_sections::PortalSections,
    falling: horizon_client::join_seq::JoinList<Box<FallingBlock>, false>,
    paintings: horizon_client::join_seq::JoinList<horizon_client::entities::Painting>,
    item_frames: horizon_client::join_seq::JoinList<horizon_client::entities::ItemFrame>,
    armor_stands: horizon_client::join_seq::JoinList<horizon_client::entities::ArmorStand>,
    cushions: horizon_client::join_seq::JoinList<horizon_client::entities::Cushion>,
    others: horizon_client::join_seq::ResidentList<commands::OtherEntity>,
    fangs: super::fangs::FangState,
    pub(super) boats: horizon_client::join_seq::JoinList<boats::Boat, false>,
    pub(super) carts: horizon_client::join_seq::JoinList<minecarts::Minecart, false>,
    jukebox_sounds: HashMap<(i32, i32, i32), super::jukebox::PlayingSong>,
    bolts: Vec<lightning::Bolt>,
    crystals: horizon_client::join_seq::JoinList<dragon::Crystal>,
    dragon: super::native_entity_refs::dragon_parts_table::DragonSet,
    breath_clouds: horizon_client::join_seq::ResidentList<dragon::Breath>,
    tridents: horizon_client::join_seq::JoinList<trident::ThrownTrident>,
    rockets: horizon_client::join_seq::JoinList<fireworks::Rocket>,
    ominous_spawners:
        horizon_client::join_seq::ResidentList<ominous_item_spawner::OminousItemSpawner>,
    tnts: horizon_client::join_seq::JoinList<tnt::PrimedTnt>,
    /// Its orbs', TNT's and falling blocks' place in the tick order beyond
    /// their joins (`ordered_tick::TickRestarts`).
    tick_restarts: super::ordered_tick::TickRestarts,
    general: super::general::GeneralStore,
    hoppers: horizon_client::fast_hash::FxHashMap<(i32, i32, i32), machines::HopperState>,
    pub(super) mobs: horizon_client::join_seq::JoinList<Mob>,
    /// The entity ids of the level's fence knots (`knot_ids`).
    knot_ids: HashMap<[i32; 3], u32>,
    knots: horizon_client::join_seq::JoinList<super::leads::Knot>,
    projectiles: horizon_client::join_seq::JoinList<horizon_client::projectiles::Projectile, false>,
    dropped: horizon_client::join_seq::JoinList<ItemEntity>,
    orbs: horizon_client::join_seq::JoinList<ExperienceOrb>,
    orb_grid: crate::game::item_entities::OrbGrid,
    persist: persist::EntityMemory,
    lectern_pulses: Vec<((i32, i32, i32), i32)>,
    lid_openers: HashMap<(i32, i32, i32), i32>,
    lan_events: Vec<super::QueuedLevelEvent>,
    lan_block_events: Vec<([i32; 3], i32, i32, u32)>,
    lan_entity_events: Vec<super::QueuedEntityEvent>,
    lan_critical_hits: Vec<(Option<u32>, i32, bool)>,
    /// The hub's tracked entities of this level (`LanHost::states`), as its last tick described
    /// them: what its players' moves are checked against before this tick describes them again.
    lan_states: horizon_client::lan::entity::States,
    /// The player each of this level's mobs is bound to (`LanHost::mob_players`).
    mob_players: horizon_client::fast_hash::FxHashMap<u32, u32>,
    /// Only the per-level parts of these are used (`swap_level`).
    anims: BlockEntityAnims,
    pub(super) raiding: Raiding,
    sculk: SculkState,
    creaking: CreakingState,
    /// Natural spawning's candidate cache: each level keeps its own players' squares.
    spawn_scratch: super::natural_spawning::SpawnScratch,
    /// Server ticks since a player was last in the level.
    idle: u32,
    /// Its save is queued, and its `SaveDir` is held until the level leaves memory: dropping
    /// that folder joins the writer thread (`close_idle_levels`).
    closing: bool,
    /// The level's own world border (`ServerLevel.getWorldBorder`), and what its players were
    /// last told of it (`LanHost::border_sent`).
    pub(super) border: horizon_client::worldborder::WorldBorder,
    border_sent: Option<horizon_client::lan::border::Sent>,
    /// The level's own `SleepStatus` counts at its last announcement (`Game::sleep_seen`).
    sleep_seen: (i64, i64),
}

impl Parked {
    /// [`Game::trim_room`] for a level that is not in place.
    pub(super) fn trim_room(&mut self) {
        let level = self;
        trim_entity_lists!(level, projectiles, knots, general);
        level.block_ticks.trim();
        level.world.block_entities.trim();
        level.random_tick_sections.trim();
        level.portal_sections.trim();
        level.travel_sections.trim();
    }
    resident_owners!(
        define_resident_access,
        self,
        projectiles,
        knots,
        general.rows
    );

    pub(super) fn resident_chunk_ticket_sources(
        &self,
        chunk: (i32, i32),
    ) -> Option<(&ChunkTickets, &Streaming)> {
        self.world
            .chunks
            .contains_key(&chunk)
            .then_some((&self.tickets, &self.streaming))
    }

    /// A write reached this level: it is not on its way out, and the idle count starts again
    /// (`close_idle_levels`). What the write left must not be dropped with a close already
    /// queued, and a level a mod keeps writing to is not closed every tick.
    fn not_closing(&mut self) {
        self.closing = false;
        self.idle = 0;
    }
}

impl Game<'_> {
    /// `EntityGetter.isUnobstructed`: non-player bodies in either the active or a parked
    /// level. A discard hides the body before its list is swept, including in a transaction.
    pub(super) fn level_building_blocker_boxes(
        &self,
        dim: Dim,
    ) -> Option<impl Iterator<Item = Aabb> + '_> {
        macro_rules! lists {
            ($level:ident) => {
                (
                    &$level.carts,
                    &$level.mobs,
                    &$level.armor_stands,
                    &$level.boats,
                    &$level.crystals,
                    &$level.tnts,
                    &$level.falling,
                )
            };
        }
        let (carts, mobs, stands, boats, crystals, tnts, falling) = if dim == self.dim {
            lists!(self)
        } else {
            let parked = self.levels.parked.get(&dim)?;
            lists!(parked)
        };
        let visible = move |target| self.resident_source_target_visible(dim.key(), target);
        Some(
            carts
                .iter()
                .filter(move |c| visible(Target::Cart(c.id)))
                .map(minecarts::Minecart::bounds)
                .chain(mobs.iter().filter(|m| !m.removed).map(Mob::bounds))
                .chain(
                    stands
                        .iter()
                        .filter(move |s| !s.marker && visible(Target::Stand(s.id)))
                        .map(|s| s.bounds()),
                )
                .chain(
                    boats
                        .iter()
                        .filter(move |b| visible(Target::Boat(b.id)))
                        .map(boats::Boat::bounds),
                )
                .chain(
                    crystals
                        .iter()
                        .filter(move |c| visible(Target::Crystal(c.id)))
                        .map(dragon::Crystal::bounds),
                )
                .chain(
                    tnts.iter()
                        .filter(move |t| visible(Target::Tnt(t.id)))
                        .map(tnt::PrimedTnt::bounds),
                )
                .chain(
                    falling
                        .iter()
                        .filter(move |f| visible(Target::Falling(f.id)))
                        .map(|f| horizon_client::falling_block::bounds(f.position)),
                ),
        )
    }

    /// Resolve through the exact owner, never by trying dimension swaps.
    pub(super) fn locate_server_resident_owner(
        &self,
        at: Location,
    ) -> Option<SourceEntity<(Target, bool)>> {
        if matches!(
            at.owner.kind,
            horizon_client::join_seq::residency::Kind::Player
                | horizon_client::join_seq::residency::Kind::Hook
        ) {
            return self.locate_specialized_resident_owner(at);
        }
        if at.owner.dimension == self.dim.key() {
            // An open transaction's removal reads as gone already.
            return self.locate_resident_owner(at).map(|mut source| {
                source.value.1 &= !self.removal_pending(&source.value.0);
                source
            });
        }
        let dim = match at.owner.dimension {
            DimensionKey::OVERWORLD => Dim::Overworld,
            DimensionKey::NETHER => Dim::Nether,
            DimensionKey::END => Dim::End,
            key => Dim::Extra(key),
        };
        // The transactions stay with the game when a level is parked: its pending removals too.
        self.levels
            .parked
            .get(&dim)?
            .locate_resident_owner(at)
            .map(|mut source| {
                source.value.1 &= !self.removal_pending_in(dim, &source.value.0);
                source
            })
    }

    /// Whether `target` counts as removed in the level in place: a mod removed it, or an open
    /// transaction did and its root commit has not run the removal yet.
    pub(in crate::game) fn target_removed(&self, target: &Target) -> bool {
        // The selector's candidate walk asks this of every entity in the
        // level; with nothing removed or removing, every answer is false
        // and no set is hashed.
        if self.persist.removals.is_empty()
            && self.persist.destroying_vehicles.is_empty()
            && self.no_removal_pending()
        {
            return false;
        }
        self.persist.removals.contains(target)
            || self.persist.destroying_vehicles.contains(target)
            || self.removal_pending(target)
    }

    pub(in crate::game) fn resident_source_target_visible(
        &self,
        dimension: DimensionKey,
        target: Target,
    ) -> bool {
        let player = match target {
            Target::Guest(conn) => Some(conn),
            Target::Player => self.lan_acting,
            _ => None,
        };
        if player
            .and_then(|conn| self.command_guest(conn))
            .is_some_and(|guest| !guest.body_present())
        {
            return false;
        }
        if dimension == self.dim.key() {
            return !self.target_removed(&target);
        }
        let dim = match dimension {
            DimensionKey::OVERWORLD => Dim::Overworld,
            DimensionKey::NETHER => Dim::Nether,
            DimensionKey::END => Dim::End,
            key => Dim::Extra(key),
        };
        self.levels.parked.get(&dim).is_none_or(|parked| {
            !parked.persist.removals.contains(&target)
                && !parked.persist.destroying_vehicles.contains(&target)
                && !self.removal_pending_in(dim, &target)
        })
    }

    /// Visit exactly the actual physical lifetime slot. Resolution releases the
    /// table and its journal before lending storage; no lift, swap or replacement
    /// occurs, including when the visitor unwinds. Logical visibility is a caller
    /// policy, just as for the underlying owner resolver. The visitor must not
    /// call entity lookup or recursively enter this seam.
    pub(super) fn with_resident_slot<R>(
        &mut self,
        dimension: &mod_api::DimensionKey,
        id: std::num::NonZeroU32,
        visit: impl FnOnce(&mut horizon_mod_runtime::attachments::AttachmentLifetime) -> R,
    ) -> super::entity_residency::SlotAccess<R> {
        use super::entity_residency::SlotAccess;
        let resolved = {
            self.resident_entities
                .table
                .borrow_mut()
                .entity_lookup(dimension, id.get(), |at| {
                    self.locate_server_resident_owner(at)
                })
        };
        let location = match resolved {
            EntityLookup::Found { location, .. } => location,
            EntityLookup::Taken => return SlotAccess::Taken,
            EntityLookup::Missing => return SlotAccess::Missing,
        };
        debug_assert!(self.resident_entities.table.try_borrow_mut().is_ok());
        if matches!(
            location.owner.kind,
            horizon_client::join_seq::residency::Kind::Player
                | horizon_client::join_seq::residency::Kind::Hook
        ) {
            if *dimension != self.dim.key() {
                let dim = match *dimension {
                    DimensionKey::OVERWORLD => Dim::Overworld,
                    DimensionKey::NETHER => Dim::Nether,
                    DimensionKey::END => Dim::End,
                    key => Dim::Extra(key),
                };
                if !self.levels.parked.contains_key(&dim) {
                    return SlotAccess::Missing;
                }
            }
            return self.with_specialized_resident_slot(location, visit);
        }
        if *dimension == self.dim.key() {
            self.with_resident_owner_slot(location, visit)
        } else {
            let dim = match *dimension {
                mod_api::DimensionKey::OVERWORLD => Dim::Overworld,
                mod_api::DimensionKey::NETHER => Dim::Nether,
                mod_api::DimensionKey::END => Dim::End,
                key => Dim::Extra(key),
            };
            self.levels
                .parked
                .get_mut(&dim)
                .map_or(SlotAccess::Missing, |parked| {
                    parked.with_resident_owner_slot(location, visit)
                })
        }
    }

    pub(in crate::game) fn server_resident_entity(&self, id: u32) -> EntityLookup<Target> {
        let found = self
            .resident_entities
            .table
            .borrow_mut()
            .server_entity_lookup(id, |at| self.locate_server_resident_owner(at));
        match found {
            EntityLookup::Found {
                location,
                value: (value, true),
            } => EntityLookup::Found { location, value },
            EntityLookup::Found {
                value: (_, false), ..
            }
            | EntityLookup::Missing => EntityLookup::Missing,
            EntityLookup::Taken => EntityLookup::Taken,
        }
    }
    /// Find the canonical level without swapping or probing physical families.
    pub(super) fn resident_target_dimension(&self, target: Target) -> Option<Dim> {
        let id = self.resident_target_id(target)?;
        let found = match self.server_resident_entity(id) {
            EntityLookup::Found { location, value }
                if value == target
                    || matches!(
                        (value, target),
                        (Target::Player, Target::Guest(_)) | (Target::Guest(_), Target::Player)
                    ) =>
            {
                location
            }
            _ => return None,
        };
        Some(match found.owner.dimension {
            DimensionKey::OVERWORLD => Dim::Overworld,
            DimensionKey::NETHER => Dim::Nether,
            DimensionKey::END => Dim::End,
            key => Dim::Extra(key),
        })
    }

    /// A new epoch invalidates every old producer before rebinding retained levels.
    pub(super) fn reset_entity_residency(&mut self) {
        let table = self.resident_entities.table.get_mut();
        table.reset();
        let journal = table.producer();
        self.bind_resident_owners(&journal, self.dim.key(), self.is_logical_server());
        self.bind_specialized_resident_owners(&journal);
        for (dim, parked) in &mut self.levels.parked {
            parked.bind_resident_owners(&journal, dim.key(), true);
        }
    }

    /// Entity IDs in parked dimensions that may still be referenced by cross-dimension
    /// maps on `Game` (`died`, `love_cause`, `last_hurt_by_player`, `stand_states`).
    pub(super) fn parked_live_entity_ids(&self) -> HashSet<u32> {
        use super::entity::Entity;
        let mut alive = HashSet::new();
        for parked in self.levels.parked.values() {
            alive.extend(parked.mobs.iter().filter(|m| !m.removed).map(|m| m.id));
            alive.extend(
                parked
                    .armor_stands
                    .iter()
                    .filter(|a| !a.is_removed())
                    .map(|a| a.id),
            );
            alive.extend(parked.dragon.iter().map(|d| d.id));
            alive.extend(parked.persist.off_level.keys().copied());
        }
        alive
    }
}

/// Which passes of the server tick the level in place runs: the first
/// reads the network (`Hub::poll`), the last ends the tick for every player
/// (`Hub::end_tick`). A tick with one level is both. `running` is the
/// tick rate manager's answer for this server tick, asked once before the
/// levels (`MinecraftServer.tickServer`); `None` outside `tick_server`.
#[derive(Clone, Copy)]
pub(super) struct Pass {
    pub first: bool,
    pub last: bool,
    pub running: Option<bool>,
    /// Set once this level's player packets were handled before block ticks.
    pub packets_drained: bool,
}

impl Default for Pass {
    fn default() -> Self {
        Self {
            first: true,
            last: true,
            running: None,
            packets_drained: false,
        }
    }
}

/// How long a server tick took and what it spent the time in.
pub(super) struct TickTiming {
    pub wall_ms: f32,
    pub cpu_ms: Option<f32>,
    /// Spans recorded inside the tick only, in observation order.
    pub raw: Vec<horizon_client::spans::Span>,
}

/// The levels not in place, by dimension.
#[derive(Default)]
pub(super) struct Levels {
    pub(super) parked: HashMap<Dim, Parked>,
    /// The levels whose open the mods heard (`native_level_load`), each to
    /// be told closed once.
    heard_open: Vec<Dim>,
    /// `max-chained-neighbor-updates` of a dedicated server, for the levels it opens;
    /// `None` is the default every other server runs with.
    max_chained_neighbor_updates: Option<i32>,
    /// The dedicated server's `max-world-size` (`DedicatedServer.getAbsoluteMaxWorldSize`); none
    /// for the integrated server, whose borders keep the default. Kept by `clear`: it is the
    /// server's setting, not the world's.
    absolute_max_size: Option<i32>,
    /// Optional dedicated-server salt mixed into placed-feature decoration seeding (`0` = vanilla).
    /// Kept by `clear`: it is the server's setting, not the world's.
    feature_seed_salt: i64,
    /// Optional server salt for frontier-safe structure placement (`horizon-structure-seed-salt`).
    structure_seed_salt: i64,
    /// The levels a mod asked to have saved (`level_request_save`), each once, saved at the start
    /// of the next server tick.
    requested_saves: Vec<Dim>,
    /// The mod ticket records `open_saved_portal_levels` read for the level it is opening, which
    /// takes them instead of reading the file again.
    startup_mod_tickets: Option<(Dim, Vec<horizon_core::nbt::Tag>)>,
    /// The saves of the vanilla levels a reset dropped that were still in use then (`SaveDir::closed`): a reset
    /// that was refused for them is refused again until they are closed.
    pub(super) closing: Vec<(Dim, std::sync::Weak<()>)>,
    /// The levels mods opened while the server runs, and the requests waiting to be applied.
    pub(super) runtime: super::runtime_levels::RuntimeTable,
}

impl Levels {
    /// Sets the neighbour update chain limit of the levels made from now on.
    pub(super) fn set_max_chained_neighbor_updates(&mut self, max: i32) {
        self.max_chained_neighbor_updates = Some(max);
    }

    /// Set `horizon-structure-seed-salt` for levels opened by this server.
    pub(super) fn set_structure_seed_salt(&mut self, salt: i64) {
        self.structure_seed_salt = salt;
    }

    pub(super) fn structure_seed_salt(&self) -> i64 {
        self.structure_seed_salt
    }

    /// Set `max-world-size`, before the levels' borders are loaded.
    pub(super) fn set_absolute_max_size(&mut self, limit: i32) {
        self.absolute_max_size = Some(limit);
    }

    /// Set `horizon-feature-seed-salt`, before the levels' generators are created.
    pub(super) fn set_feature_seed_salt(&mut self, salt: i64) {
        self.feature_seed_salt = salt;
    }

    /// Active placed-feature decoration seed salt (`0` = vanilla).
    pub(super) fn feature_seed_salt(&self) -> i64 {
        self.feature_seed_salt
    }

    /// `MinecraftServer.createLevels`: each level's border, once its saved settings are read,
    /// gets `setAbsoluteMaxSize(getAbsoluteMaxWorldSize())`. Its size is kept; its bounds are
    /// clamped to the limit.
    pub(super) fn limit_border(
        &self,
        mut border: horizon_client::worldborder::WorldBorder,
    ) -> horizon_client::worldborder::WorldBorder {
        if let Some(limit) = self.absolute_max_size {
            border.set_absolute_max_size(limit);
        }
        border
    }

    /// The block ticks of a new level, with the server's neighbour update chain limit.
    pub(super) fn new_ticks(&self, random_tick_seed: i32) -> Ticks {
        let mut ticks = Ticks::new(random_tick_seed);
        if let Some(max) = self.max_chained_neighbor_updates {
            ticks.set_max_chained_neighbor_updates(max);
        }
        ticks
    }

    /// Queue `dim` to be saved at the start of the next server tick; a level already queued is
    /// not queued twice.
    pub(in crate::game) fn request_save(&mut self, dim: Dim) {
        if !self.requested_saves.contains(&dim) {
            self.requested_saves.push(dim);
        }
    }

    /// Whether a save of `dim` is still waiting for a tick that admits
    /// saves (the arismoko/horizon#2488 gate holds it back).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(in crate::game) fn save_pending(&self, dim: Dim) -> bool {
        self.requested_saves.contains(&dim)
    }

    /// Drop a save of `dim` still waiting for a tick: its level is gone.
    pub(super) fn cancel_requested_save(&mut self, dim: Dim) {
        self.requested_saves.retain(|saved| *saved != dim);
    }

    /// Every stand of every parked level forgets its rest key (see `Game::forget_stand_rests`).
    pub(in crate::game) fn forget_stand_rests(&mut self) {
        for level in self.parked.values_mut() {
            level.armor_stands.for_each_quiet(|s| s.rest = None);
        }
    }

    /// Clears far-LOD decoded chunk and region-header caches in every parked level.
    pub(super) fn clear_lod_caches(&self) {
        for level in self.parked.values() {
            level.save.clear_lod_caches();
        }
    }

    /// Evicts expired far-LOD decoded chunks in every parked level.
    pub(super) fn prune_expired_lod_decoded(&self) {
        for level in self.parked.values() {
            level.save.prune_expired_lod_decoded();
        }
    }

    /// Clear every parked level and dimensions recorded as heard open.
    pub(super) fn clear(&mut self) {
        self.parked.clear();
        self.heard_open.clear();
        self.requested_saves.clear();
        self.runtime.clear();
    }

    /// A parked level, without opening or loading it.
    pub(super) fn parked_world(&self, dim: Dim) -> Option<&World> {
        self.parked.get(&dim).map(|level| &level.world)
    }

    /// The world of the level not in place whose dimension is `dimension`
    /// (`minecraft:the_nether`), found without collecting the parked levels.
    pub(super) fn parked_world_of(&self, dimension: &str) -> Option<&World> {
        self.parked
            .iter()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| &level.world)
    }

    /// The mobs of the level not in place whose dimension is `dimension`.
    pub(in crate::game) fn parked_mobs_of(&self, dimension: &str) -> Option<&[Mob]> {
        self.parked
            .iter()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| &level.mobs[..])
    }

    /// The world of the level not in place whose dimension is `dimension`, to
    /// change. A change reaching a level whose close is queued cancels that close: otherwise it
    /// would be dropped with the level (`close_idle_levels`).
    pub(super) fn parked_world_mut_of(&mut self, dimension: &str) -> Option<&mut World> {
        self.parked
            .iter_mut()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| {
                level.not_closing();
                &mut level.world
            })
    }

    /// The save folder of the level not in place whose dimension is `dimension`.
    pub(super) fn parked_save_of(&self, dimension: &str) -> Option<&Arc<SaveDir>> {
        self.parked_of(dimension).map(|level| &level.save)
    }

    /// The streaming of the level not in place whose dimension is `dimension`.
    pub(super) fn parked_streaming_of(&self, dimension: &str) -> Option<&Streaming> {
        self.parked
            .iter()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| &level.streaming)
    }

    /// A parked level's existing generator query worker, without switching levels.
    pub(super) fn parked_locator_of(&self, dimension: &str) -> Option<Arc<VanillaTerrain>> {
        self.parked_of(dimension)?.locator.clone()
    }

    /// The streaming of the level not in place whose dimension is `dimension`, to change: a
    /// ticket it holds cancels a queued close, as a world change does (`close_idle_levels`).
    pub(super) fn parked_streaming_of_mut(&mut self, dimension: &str) -> Option<&mut Streaming> {
        self.parked
            .iter_mut()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| {
                level.not_closing();
                &mut level.streaming
            })
    }

    /// `ServerLevel.setChunkForced`: force a column in an already open level without changing the acting
    /// player's level; the same queue and load barrier serve the active level.
    pub(super) fn force_parked_chunk(
        &mut self,
        dimension: &str,
        x: i32,
        z: i32,
        forced: bool,
    ) -> Option<bool> {
        let level = self.parked_mut_of(dimension)?;
        Some(
            level
                .streaming
                .set_forced_loaded(&mut level.world, x, z, forced),
        )
    }

    pub(super) fn parked_anims(&self, dim: Dim) -> Option<&BlockEntityAnims> {
        self.parked.get(&dim).map(|level| &level.anims)
    }

    /// The worlds of the levels not in place.
    /// A parked level's world border.
    pub(super) fn parked_border(
        &self,
        dim: Dim,
    ) -> Option<&horizon_client::worldborder::WorldBorder> {
        self.parked.get(&dim).map(|level| &level.border)
    }

    pub(super) fn install_profession_save_snapshots(
        &self,
        table: Arc<horizon_client::mobs::villager::ResolvedProfessions>,
    ) {
        for level in self.parked.values() {
            level.save.install_profession_snapshot(table.clone());
        }
    }

    pub(super) fn install_mob_map_snapshots(
        &self,
        snapshot: &Arc<horizon_client::neoforge_mob_maps::NeoForgeMobMaps>,
        registries: Option<&Arc<horizon_client::mobs::finalize::SpawnRegistries>>,
    ) {
        for level in self.parked.values() {
            if let Some(terrain) = &level.locator {
                terrain.set_mob_maps(snapshot);
                if let Some(registries) = registries {
                    terrain.set_spawn_registries(registries);
                }
            }
        }
    }

    pub(super) fn parked_worlds(&self) -> impl Iterator<Item = &World> {
        self.parked.values().map(|level| &level.world)
    }

    /// The streamers of the levels not in place.
    pub(super) fn parked_streamings(
        &self,
    ) -> impl Iterator<Item = &horizon_client::streaming::Streaming> {
        self.parked.values().map(|level| &level.streaming)
    }

    /// Abort every parked level's generation, as a crash stop does for the
    /// level in place (`Streaming::abort_generation_for_a_crash`).
    pub(super) fn abort_parked_generation_for_a_crash(&mut self) {
        for level in self.parked.values_mut() {
            level.streaming.abort_generation_for_a_crash();
        }
    }

    /// The level not in place, in `dim`; a change through it cancels a queued close
    /// (`close_idle_levels`).
    pub(super) fn parked_mut(&mut self, dim: Dim) -> Option<&mut Parked> {
        let level = self.parked.get_mut(&dim)?;
        level.not_closing();
        Some(level)
    }

    /// A parked level's world border, mutable. Cancels a queued close like
    /// `parked_mut` does.
    pub(super) fn parked_border_mut(
        &mut self,
        dim: Dim,
    ) -> Option<&mut horizon_client::worldborder::WorldBorder> {
        let level = self.parked.get_mut(&dim)?;
        level.not_closing();
        Some(&mut level.border)
    }

    /// A parked level by its exact dimension identity, without swapping it in.
    pub(super) fn parked_of(&self, dimension: &str) -> Option<&Parked> {
        self.parked
            .iter()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| level)
    }
    pub(super) fn parked_mut_of(&mut self, dimension: &str) -> Option<&mut Parked> {
        self.parked
            .iter_mut()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| {
                level.not_closing();
                level
            })
    }

    /// Whether a parked level's general rows hold any of these UUIDs (arismoko/horizon#792's
    /// dimension-transfer check: a destination may not already hold a row
    /// of the travelling tree's UUIDs).
    pub(in crate::game) fn parked_general_holds_any_uuid(
        &self,
        dim: Dim,
        uuids: &std::collections::HashSet<[i32; 4]>,
    ) -> bool {
        self.parked.get(&dim).is_some_and(|parked| {
            parked
                .general
                .rows
                .iter()
                .any(|row| uuids.contains(&row.uuid))
        })
    }

    /// The entities of a parked level, counted as `Game::entity_count` counts the one in place.
    pub(super) fn parked_entity_count(&self, dim: Dim) -> Option<usize> {
        let l = self.parked.get(&dim)?;
        Some(
            l.mobs.iter().filter(|m| !m.removed).count()
                + l.dropped.len()
                + l.orbs.len()
                + l.projectiles.len()
                + l.carts.len()
                + l.boats.len()
                + l.falling.len()
                + l.paintings.len()
                + l.item_frames.len()
                + l.armor_stands.len()
                + l.cushions.len()
                + l.tridents.len()
                + l.rockets.len()
                + l.tnts.len()
                + l.crystals.len()
                + l.breath_clouds.len()
                + l.ominous_spawners.len()
                + l.others.len()
                + l.bolts.len()
                + l.fangs.list.len()
                + l.dragon.iter().count()
                + l.knots.len(),
        )
    }

    /// The mobs of a parked level.
    pub(super) fn parked_mobs(&self, dim: Dim) -> Option<&[Mob]> {
        self.parked.get(&dim).map(|level| &*level.mobs)
    }

    pub(super) fn parked_perf_views(
        &self,
    ) -> impl Iterator<Item = (Dim, &World, EntityCountView<'_>)> {
        self.parked.iter().map(|(&dim, level)| {
            (
                dim,
                &level.world,
                entity_count_view!(level, &level.projectiles, &level.general.rows, &level.knots),
            )
        })
    }

    /// A parked level's loose entities, for `horizon-report`: items, experience orbs,
    /// projectiles, minecarts and boats.
    pub(super) fn parked_entity_counts(&self, dim: Dim) -> Option<[usize; 5]> {
        self.parked.get(&dim).map(|l| {
            [
                l.dropped.len(),
                l.orbs.len(),
                l.projectiles.len(),
                l.carts.len(),
                l.boats.len(),
            ]
        })
    }

    /// The scheduled block and fluid tick counts of every parked level, for
    /// the server watchdog's level stats (`ServerLevel.getWatchdogStats`).
    pub(super) fn parked_tick_counts(&self) -> Vec<(Dim, usize, usize)> {
        self.parked
            .iter()
            .map(|(&dim, level)| {
                (
                    dim,
                    level.block_ticks.blocks.count(),
                    level.block_ticks.fluids.count(),
                )
            })
            .collect()
    }

    /// The forced chunks of every level not in place, released.
    #[allow(dead_code)]
    pub(super) fn release_parked_forced_chunks(&mut self) {
        for level in self.parked.values_mut() {
            level.streaming.clear_forced();
        }
    }

    /// The levels that are not in place, by dimension.
    pub(super) fn parked_dims(&self) -> Vec<Dim> {
        self.parked.keys().copied().collect()
    }
}

impl Game<'_> {
    /// `dim`'s world border (`ServerLevel.getWorldBorder`): the active level, a parked level, or
    /// the border synced into a region worker from the server.
    pub(super) fn border_of(&self, dim: Dim) -> &horizon_client::worldborder::WorldBorder {
        if dim == self.dim {
            &self.border
        } else {
            self.levels
                .parked_border(dim)
                .or_else(|| self.regions.dim_borders.get(&dim))
                .unwrap_or(&self.border)
        }
    }

    /// A new level for `dim`, opened from the save (`MinecraftServer.createLevels`).
    pub(super) fn open_level(&self, dim: Dim) -> Result<Parked> {
        // A level a mod opened has the seed and generator it asked for.
        let (generate, seed) = match self.runtime_terrain(dim) {
            Some((generate, seed)) => (Some(generate), seed),
            None => (None, self.level.seed),
        };
        let alias = horizon_core::chunk_alias::LevelAlias::new(
            super::chunk_alias::level_chunk_alias_for(dim.id(), seed),
        );
        let biomes = Arc::clone(self.world_biomes.as_ref().unwrap_or(self.res.biomes()));
        let (streaming, save, locator, generator_type) = super::world_loading::make_streaming(
            &self.res,
            &self.pack,
            &self.options,
            &self.settings,
            &self.world_root,
            dim,
            self.level_shapes.get(dim.id()),
            horizon_world::worldgen::decoration::DecorationSeeds::salted(
                seed,
                self.levels.feature_seed_salt(),
            ),
            self.levels.structure_seed_salt(),
            &self.level.enabled_features,
            biomes,
            super::world_loading::LevelSource::Additional(generate.as_ref()),
            Some(&self.save),
            &alias,
            self.level.world_gen_settings.as_ref(),
            (self.levels.startup_mod_tickets.as_ref())
                .filter(|(level, _)| *level == dim)
                .map(|(_, records)| records.as_slice()),
        )?;
        save.install_profession_snapshot(self.stations().professions.clone());
        self.share_emergency(&streaming);
        if let Some(terrain) = &locator {
            terrain.set_mob_maps(self.mob_map_snapshot());
            if let Some(registries) = self.spawn_registry_snapshot() {
                terrain.set_spawn_registries(registries);
            }
        }
        let mut world = Game::world_for_mods(self.res.facts().air, seed);
        world.attachments = save.load_attachments();
        world.shape = self.level_shapes.get(dim.id());
        world.set_alias(alias);
        world.generator_type = Some(generator_type);
        world.fast_lava = self.dimension_type_of(dim).fast_lava;
        world.infiniburn = Some(self.resolve_level_infiniburn(self.dimension_type_of(dim)));
        world.golem_heads = Some(self.resolve_golem_heads());
        let tickets = ChunkTickets::with_saved_portal(save.load_portal_tickets())
            .with_travel_only_tickets(self.exploits.disable_vanilla_chunk_loaders);
        // The level's alias reaches its ticks at once, before a level-load handler schedules any.
        let mut block_ticks = self.levels.new_ticks(seed as i32);
        block_ticks.set_alias(world.chunks.alias().clone());
        Ok(Parked {
            world,
            streaming,
            locator,
            save,
            block_ticks,
            tick_chunks: Default::default(),
            tickets,
            terrain_tiers: Default::default(),
            random_tick_sections: Default::default(),
            postprocess_ready: Default::default(),
            level_events: Vec::new(),
            portal_states: HashMap::new(),
            end_gateways: HashMap::new(),
            end_arrivals: Vec::new(),
            end_areas: Vec::new(),
            end_tickets: Vec::new(),
            portal_sections: Default::default(),
            travel_sections: Default::default(),
            falling: Default::default(),
            paintings: Default::default(),
            item_frames: Default::default(),
            armor_stands: Default::default(),
            cushions: Default::default(),
            others: Default::default(),
            fangs: Default::default(),
            boats: Default::default(),
            carts: Default::default(),
            jukebox_sounds: HashMap::new(),
            bolts: Vec::new(),
            crystals: Default::default(),
            dragon: Default::default(),
            breath_clouds: Default::default(),
            tridents: Default::default(),
            rockets: Default::default(),
            ominous_spawners: Default::default(),
            tnts: Default::default(),
            tick_restarts: Default::default(),
            general: Default::default(),
            hoppers: Default::default(),
            mobs: Default::default(),
            knot_ids: HashMap::new(),
            knots: Default::default(),
            projectiles: Default::default(),
            dropped: Default::default(),
            orbs: Default::default(),
            orb_grid: Default::default(),
            persist: Default::default(),
            lectern_pulses: Vec::new(),
            lid_openers: HashMap::new(),
            lan_events: Vec::new(),
            lan_block_events: Vec::new(),
            lan_entity_events: Vec::new(),
            lan_critical_hits: Vec::new(),
            lan_states: Default::default(),
            mob_players: Default::default(),
            anims: Default::default(),
            raiding: Default::default(),
            sculk: Default::default(),
            creaking: Default::default(),
            spawn_scratch: Default::default(),
            idle: 0,
            closing: false,
            border: self.load_border(dim),
            border_sent: None,
            sleep_seen: (0, 0),
        })
    }

    /// `MinecraftServer.prepareLevels` activates every level's saved tickets:
    /// a level holding saved `PORTAL` tickets, `/forceload` chunks or
    /// registered native-mod chunk tickets opens with the world so its
    /// `level_load` and `validate_tickets` hooks fire, `prepare_levels` loads
    /// the surviving chunks, and the level ticks while they hold it
    /// (`shouldKeepDimensionActive`).
    pub(super) fn open_saved_portal_levels(&mut self) -> Result<()> {
        if self.options.execution_role.is_client() {
            return Ok(());
        }
        let back = self.dim;
        for dim in Dim::all() {
            if dim == back || self.levels.parked.contains_key(&dim) {
                continue;
            }
            let save = SaveDir::new(
                horizon_client::save::dimension_dir(&self.world_root, dim.id()),
                self.level_shapes.get(dim.id()),
            );
            let (active, records) =
                save.startup_mod_tickets(|id| mod_api::TicketController::from_id(id).is_some());
            let portal = !save.load_portal_tickets().is_empty();
            if !active && !portal && save.load_forced_chunks().is_empty() {
                continue;
            }
            self.levels.startup_mod_tickets = records.map(|records| (dim, records));
            let opened = self.enter_level(dim);
            self.levels.startup_mod_tickets = None;
            // Opening can fail only before the swap. A built-in level with portal
            // tickets must open; any other is left on disk for a later retry
            // without blocking healthy levels.
            if let Err(error) = opened {
                if portal && matches!(dim, Dim::Overworld | Dim::Nether | Dim::End) {
                    return Err(error);
                }
                log::error!("could not open {} for saved tickets: {error}", dim.id());
                continue;
            }
            self.enter_level(back)?;
        }
        Ok(())
    }

    /// `MinecraftServer.prepareLevels`: before the first tick, the chunks the
    /// open levels' restored tickets hold (forced chunks, `PORTAL` tickets, a
    /// native mod's) are loaded (`ChunkLoadCounter`). The first tick then finds
    /// them ticking and unpacks their saved block and fluid ticks at the game
    /// time they were saved at (`startTickingChunk`), not at whichever tick
    /// they finish streaming in.
    ///
    /// Every open level with saved tickets submits its work up front and is
    /// pumped concurrently on the shared worker pool (matching vanilla's
    /// single `ChunkLoadCounter` across `this.levels.values()`), with its
    /// player-view radius temporarily disabled (`-1`) so startup never generates
    /// an unrequested `render_distance` circle around `(0, 0)`.
    pub(super) fn prepare_levels(&mut self) -> Result<()> {
        if self.options.execution_role.is_client() {
            return Ok(());
        }
        struct Pending {
            dim: Dim,
            portal: Vec<((i32, i32), i32)>,
            saved_radius: i32,
        }
        let deadline = Instant::now() + Duration::from_secs(600);
        let back = self.dim;
        let mut dims = vec![back];
        for dim in [Dim::Overworld, Dim::Nether, Dim::End] {
            if dim != back && self.levels.parked.contains_key(&dim) {
                dims.push(dim);
            }
        }
        let mut extra_dims: Vec<Dim> = self
            .levels
            .parked
            .keys()
            .copied()
            .filter(|dim| !dims.contains(dim))
            .collect();
        extra_dims.sort_by_key(|dim| dim.id());
        dims.extend(extra_dims);

        let mut crashed = false;
        let mut pending = Vec::new();
        for dim in dims {
            self.enter_level(dim)?;
            let portal = self.portal_ticket_areas();
            if self.streaming.forced.is_empty() && portal.is_empty() {
                self.update_chunk_tickets();
                continue;
            }
            // A `PORTAL` ticket's chunks are streamed as an area of their own (the
            // network tick does it, which hasn't run yet), whose chunks out to its
            // radius can become ticking chunks: those are waited for.
            for area in &portal {
                if !self.streaming.extra.contains(area) {
                    self.streaming.extra.push(*area);
                }
            }
            let saved_radius = self.streaming.radius;
            self.streaming.radius = -1;
            self.update_chunk_tickets();
            if self.ticket_chunks_ready(&portal) {
                self.streaming.radius = saved_radius;
                continue;
            }
            if self.stopped_by_a_crash() {
                log::warn!("Horizon: a worker panicked while the world was loading");
                self.streaming.radius = saved_radius;
                crashed = true;
                break;
            }
            self.update_world();
            pending.push(Pending {
                dim,
                portal,
                saved_radius,
            });
        }

        while !crashed && !pending.is_empty() {
            if self.stopped_by_a_crash() {
                log::warn!("Horizon: a worker panicked while the world was loading");
                break;
            }
            if Instant::now() >= deadline {
                log::warn!("Horizon: the chunks of the saved tickets did not load");
                break;
            }
            if pending.len() == 1 {
                let dim = pending[0].dim;
                self.enter_level(dim)?;
                self.streaming.wait(Duration::from_millis(5));
                self.update_world();
                self.update_chunk_tickets();
                if self.ticket_chunks_ready(&pending[0].portal) {
                    self.streaming.radius = pending[0].saved_radius;
                    pending.clear();
                }
                continue;
            }
            if !pending.iter().any(|level| self.level_has_done(level.dim)) {
                if !pending.iter().any(|level| level.dim == self.dim) {
                    self.enter_level(pending[0].dim)?;
                }
                self.streaming.wait(Duration::from_millis(1));
            }
            let any_done = pending.iter().any(|level| self.level_has_done(level.dim));
            let mut still_pending = Vec::with_capacity(pending.len());
            for level in pending {
                if any_done && !self.level_has_done(level.dim) {
                    still_pending.push(level);
                    continue;
                }
                self.enter_level(level.dim)?;
                self.update_world();
                self.update_chunk_tickets();
                if self.ticket_chunks_ready(&level.portal) {
                    self.streaming.radius = level.saved_radius;
                } else {
                    still_pending.push(level);
                }
            }
            pending = still_pending;
        }

        for level in pending {
            self.enter_level(level.dim)?;
            self.streaming.radius = level.saved_radius;
        }
        if self.dim != back {
            self.enter_level(back)?;
        }
        Ok(())
    }

    fn level_has_done(&self, dim: Dim) -> bool {
        if dim == self.dim {
            self.streaming.has_done()
        } else {
            self.levels
                .parked
                .get(&dim)
                .is_some_and(|parked| parked.streaming.has_done())
        }
    }

    /// Whether every chunk the level's saved tickets make block ticking is a
    /// ticking chunk (lit, with its neighbours loaded).
    fn ticket_chunks_ready(&self, portal: &[((i32, i32), i32)]) -> bool {
        // A capped portal no longer contributes any ticking chunks below.
        // Wait for its own FULL destination before announcing server readiness.
        if self.exploits.disable_vanilla_chunk_loaders
            && self.tickets.timed_tickets().any(|ticket| {
                ticket.level < i32::from(horizon_client::ticket_levels::FULL)
                    && !self.world.chunks.get(&ticket.chunk).is_some_and(|c| c.lit)
            })
        {
            return false;
        }
        // Forced chunks are checked two chunks out (their ticket block ticks one).
        let levels = self.tickets.levels();
        self.streaming
            .forced
            .iter()
            .map(|&c| (c, 2))
            .chain(portal.iter().copied())
            .all(|((cx, cz), reach)| {
                (cz - reach..=cz + reach).all(|z| {
                    (cx - reach..=cx + reach).all(|x| {
                        !levels.loaded_ticking(x, z) || super::ticking_chunk(&self.world, x, z)
                    })
                })
            })
    }

    /// Exchange the level in place with `p`.
    fn swap_level(&mut self, p: &mut Parked) {
        use std::mem::swap;
        swap(&mut self.world, &mut p.world);
        // The carrier first-use gate belongs to the world, not the
        // level: a level swap keeps it.
        self.world.carrier_data_existed_at_open = p.world.carrier_data_existed_at_open;
        swap(&mut self.streaming, &mut p.streaming);
        let mut locator = self.end.locator();
        swap(&mut locator, &mut p.locator);
        self.end.set_locator(locator);
        self.share_spawn_conditions();
        swap(&mut self.save, &mut p.save);
        swap(&mut self.block_ticks, &mut p.block_ticks);
        swap(&mut self.tick_chunks, &mut p.tick_chunks);
        swap(&mut self.tickets, &mut p.tickets);
        swap(&mut self.terrain_tiers, &mut p.terrain_tiers);
        swap(&mut self.random_tick_sections, &mut p.random_tick_sections);
        swap(&mut self.postprocess_ready, &mut p.postprocess_ready);
        swap(&mut self.level_events, &mut p.level_events);
        swap(&mut self.portals.entities, &mut p.portal_states);
        swap(&mut self.end.gateways, &mut p.end_gateways);
        swap(&mut self.end.arrivals, &mut p.end_arrivals);
        swap(&mut self.end.areas, &mut p.end_areas);
        swap(&mut self.end.tickets, &mut p.end_tickets);
        swap(&mut self.portals.sections, &mut p.portal_sections);
        swap(&mut self.portals.travel_sections, &mut p.travel_sections);
        swap(&mut self.falling, &mut p.falling);
        swap(&mut self.paintings, &mut p.paintings);
        swap(&mut self.item_frames, &mut p.item_frames);
        swap(&mut self.armor_stands, &mut p.armor_stands);
        swap(&mut self.cushions, &mut p.cushions);
        swap(&mut self.others, &mut p.others);
        swap(&mut self.fangs, &mut p.fangs);
        swap(&mut self.boats, &mut p.boats);
        swap(&mut self.carts, &mut p.carts);
        swap(&mut self.jukebox_sounds, &mut p.jukebox_sounds);
        swap(&mut self.bolts, &mut p.bolts);
        swap(&mut self.crystals, &mut p.crystals);
        swap(&mut self.dragon, &mut p.dragon);
        swap(&mut self.breath_clouds, &mut p.breath_clouds);
        swap(&mut self.tridents, &mut p.tridents);
        swap(&mut self.rockets, &mut p.rockets);
        swap(&mut self.ominous_spawners, &mut p.ominous_spawners);
        swap(&mut self.tnts, &mut p.tnts);
        swap(&mut self.ordered.restarts, &mut p.tick_restarts);
        swap(&mut self.hoppers, &mut p.hoppers);
        swap(&mut self.mobs, &mut p.mobs);
        swap(&mut self.knot_ids, &mut p.knot_ids);
        swap(&mut self.resident_entities.knots, &mut p.knots);
        swap(&mut self.resident_entities.general, &mut p.general);
        swap(&mut self.creatures.projectiles, &mut p.projectiles);
        swap(&mut self.dropped, &mut p.dropped);
        swap(&mut self.orbs, &mut p.orbs);
        swap(&mut self.orb_grid, &mut p.orb_grid);
        swap(&mut self.persist, &mut p.persist);
        swap(&mut self.lectern_pulses, &mut p.lectern_pulses);
        swap(&mut self.lid_openers, &mut p.lid_openers);
        swap(&mut self.lan_events, &mut p.lan_events);
        swap(&mut self.lan_block_events, &mut p.lan_block_events);
        swap(&mut self.lan_entity_events, &mut p.lan_entity_events);
        swap(&mut self.lan_critical_hits, &mut p.lan_critical_hits);
        let (a, b) = (&mut self.be_anims, &mut p.anims);
        swap(&mut a.chests, &mut b.chests);
        swap(&mut a.books, &mut b.books);
        swap(&mut a.shulkers, &mut b.shulkers);
        swap(&mut a.bells, &mut b.bells);
        swap(&mut a.conduits, &mut b.conduits);
        swap(&mut a.skulls, &mut b.skulls);
        swap(&mut a.pots, &mut b.pots);
        swap(&mut a.gateways, &mut b.gateways);
        swap(&mut a.gateway_servers, &mut b.gateway_servers);
        swap(&mut a.conduit_servers, &mut b.conduit_servers);
        self.raiding.swap_level(&mut p.raiding);
        self.sculk.swap_level(&mut p.sculk);
        self.creaking.swap_level(&mut p.creaking);
        swap(&mut self.spawn_scratch, &mut p.spawn_scratch);
        swap(&mut self.border, &mut p.border);
        swap(&mut self.sleep_seen, &mut p.sleep_seen);
        // What only the client draws starts over.
        self.clear_client_particles();
        self.native_camera_frame = None;
    }

    /// Put `target`'s level in place, opening it first if it is not loaded.
    /// The level that was in place is kept with the others; the shared
    /// clock and weather go with the swap.
    pub(super) fn enter_level(&mut self, target: Dim) -> Result<()> {
        // A client holds no levels.
        if self.options.execution_role.is_client() {
            return Ok(());
        }
        if target != self.dim {
            let (mut p, opened) = match self.levels.parked.remove(&target) {
                // A level in use is not on its way out: a close it had started is abandoned,
                // and only the writes it queued before still land.
                Some(mut p) => {
                    p.closing = false;
                    (p, false)
                }
                None => (self.open_level(target)?, true),
            };
            p.world.game_time = self.world.game_time;
            // The level's day time is its default clock's; a level without one follows the
            // Overworld's.
            let clock = self.level_clock_name(target);
            p.world.day_time = self.switch_clock(&clock);
            // Keep the early refresh for level-open hooks. A parked level needs only
            // the refresh after the swap below.
            if opened {
                self.sync_hub_clocks();
            }
            p.world.end_clock = self.world.end_clock;
            p.world.weather = self.world.weather;
            // The game rules and the difficulty are the server's, not a
            // level's: natural regeneration holds in every dimension.
            p.world.health_rules = self.world.health_rules;
            // The sculk tables' watched blocks are built once per game.
            p.world.watched = std::mem::take(&mut self.world.watched);
            self.swap_level(&mut p);
            // The tracked entities go with their level: a level's moves, read before its tick
            // describes its entities again, would otherwise meet the last level's (the anticheat
            // missed the boat under a player while anyone was in another dimension).
            let states = self.lan.as_mut().map(|h| &mut h.states);
            if let Some(states) = states {
                std::mem::swap(states, &mut p.lan_states);
            }
            if let Some(h) = self.lan.as_mut() {
                std::mem::swap(&mut h.border_sent, &mut p.border_sent);
                // A level's mob pass forgets the players of mobs it does not have.
                std::mem::swap(&mut h.mob_players, &mut p.mob_players);
            }
            p.idle = 0;
            let left = std::mem::replace(&mut self.dim, target);
            self.levels.parked.insert(left, p);
            // Switch the hub's active dimension before `apply_settings()` so
            // `dedicated_streaming_radius()` checks guests in `target`, not `left`.
            if let Some(h) = self.lan.as_mut() {
                h.hub.set_dimension(target.id());
            }
            if opened {
                // The new streaming's radius and meshing options.
                self.apply_settings();
                // ServerLevel's constructor reads the level's raids.
                self.read_raids();
                self.native_level_opened(target);
            }
        } else if let Some(h) = self.lan.as_mut() {
            h.hub.set_dimension(target.id());
            // The level entered brings its own chunk alias to entity tracking.
            h.hub.level_alias = self.world.chunks.alias().clone();
        }
        let level = self.level(target.id());
        if let Some(h) = self.lan.as_mut()
            && let Some(level) = level
        {
            h.hub.encoder.mod_level = level;
        }
        self.sync_hub_clocks();
        Ok(())
    }

    /// Follow the direct mount of a travelling player through complete source objects.
    /// A later player in the same travelling stack finds no source root: the first
    /// arrival already moved it, keeping every id that the guests' mounts name.
    pub(super) fn parked_vehicle_root(&self, from: Dim, mut id: u32) -> Option<u32> {
        let p = self.levels.parked.get(&from)?;
        for _ in 0..=p.mobs.len() + p.persist.off_level.len() + 1 {
            let mob = p
                .mobs
                .iter()
                .find(|m| m.id == id)
                .or_else(|| {
                    p.persist
                        .off_level
                        .get(&id)
                        .and_then(persist::OffLevel::as_mob)
                })
                .filter(|m| !m.removed);
            if let Some(parent) = mob.and_then(|m| m.extra.mount) {
                id = parent;
                continue;
            }
            let present = mob.is_some()
                || p.boats.iter().any(|b| b.id == id)
                || p.carts.iter().any(|c| c.id == id);
            let removed = p.persist.removals.iter().chain(p.persist.destroying_vehicles.iter()).any(|target| matches!(
                target, commands::Target::Mob(n) | commands::Target::Boat(n) | commands::Target::Cart(n) if *n == id
            ));
            return (present && !removed).then_some(id);
        }
        None
    }

    /// Move the source tree's object memory and take its Mob descendants in
    /// canonical postorder. The caller owns the extracted root and admits it last.
    /// Transfer removal preserves lifetimes; residency is decided in the destination.
    pub(super) fn move_entity_memory(&mut self, from: Dim, root: u32) -> Vec<Mob> {
        let Some(p) = self.levels.parked.get_mut(&from) else {
            return Vec::new();
        };
        let mut edges: Vec<_> = p
            .mobs
            .iter()
            .chain(
                p.persist
                    .off_level
                    .values()
                    .filter_map(persist::OffLevel::as_mob),
            )
            .filter(|mob| !mob.removed)
            .map(|mob| (mob.extra.mount, mob.extra.vehicle_order, mob.id))
            .collect();
        edges.sort_by_key(|&(_, order, id)| (order, id));
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for (parent, _, id) in edges {
            if let Some(parent) = parent {
                children.entry(parent).or_default().push(id);
            }
        }
        let mut pending = vec![(root, false)];
        let mut seen = std::collections::HashSet::new();
        let mut ordered = Vec::new();
        while let Some((id, done)) = pending.pop() {
            if done {
                ordered.push(id);
            } else if seen.insert(id) {
                pending.push((id, true));
                if let Some(riders) = children.get(&id) {
                    pending.extend(riders.iter().rev().map(|&rider| (rider, false)));
                }
            }
        }
        let mut moved = Vec::new();
        for id in ordered {
            p.persist.move_object_to(id, &mut self.persist);
            if let Some(conn) = p.mob_players.remove(&id)
                && let Some(host) = self.lan.as_mut()
            {
                host.mob_players.insert(id, conn);
            }
            if id == root {
                continue;
            }
            if let Some(state) = p.portal_states.remove(&id) {
                self.portals.entities.insert(id, state);
            }
            let mob = if let Some(index) = p.mobs.iter().position(|m| m.id == id) {
                Some(p.mobs.remove_for_transfer(index))
            } else {
                // Boats and carts are only roots, which the caller takes.
                match p.persist.off_level.remove(&id) {
                    Some(persist::OffLevel::Mob(mob)) => Some(mob),
                    _ => None,
                }
            };
            if let Some(mut mob) = mob {
                mob.join = horizon_client::join_seq::JoinSeq::UNJOINED;
                moved.push(mob);
            }
        }
        moved
    }

    /// An already-owned body changes level, never construction identity.
    /// `PersistentEntitySectionManager.addEntityUuid` decides its residency:
    /// a body whose UUID an earlier arrival took is retained off-level.
    pub(super) fn admit_transferred_object(&mut self, mut object: persist::OffLevel) {
        let id = match &mut object {
            persist::OffLevel::Mob(mob) => {
                self.rebind_transferred_entity(mob.id, mob);
                mob.id
            }
            persist::OffLevel::Boat(boat) => {
                self.rebind_transferred_entity(boat.id, boat);
                boat.id
            }
            persist::OffLevel::Cart(cart) => {
                self.rebind_transferred_entity(cart.id, cart);
                cart.id
            }
        };
        self.journal_arrival(id);
        if self.uuid_admission_refused(self.persist.uuids.get(&id).copied()) {
            self.persist.off_level.insert(id, object);
            return;
        }
        match object {
            persist::OffLevel::Mob(mob) => self.mobs.push(mob),
            persist::OffLevel::Boat(boat) => self.boats.push(boat),
            persist::OffLevel::Cart(cart) => self.carts.push(cart),
        }
    }

    /// Far terrain for a client in `dim`: the level in place may be another
    /// one, the server ticking its levels in turn.
    pub(super) fn lod_source_in(
        &self,
        dim: Dim,
    ) -> Option<Arc<dyn horizon_client::streaming::LodSource>> {
        if dim == self.dim {
            return Some(self.streaming.lod_source());
        }
        let parked = self.levels.parked.get(&dim)?;
        Some(parked.streaming.lod_source())
    }

    /// The save of `dim`'s level, open in place or parked.
    pub(super) fn save_in(&self, dim: Dim) -> Option<Arc<SaveDir>> {
        if dim == self.dim {
            return Some(self.save.clone());
        }
        Some(self.levels.parked.get(&dim)?.save.clone())
    }

    /// Put `dim`'s level in place for a command whose source is there
    /// (`execute in`, `execute at` a player in another level), opening it if
    /// nobody is in it; returns the level to put back afterwards. Only a
    /// server holds other levels.
    pub(super) fn enter_command_level(&mut self, dim: Dim) -> Option<Dim> {
        if self.options.execution_role.is_client() || dim == self.dim {
            return None;
        }
        // A region's game holds its part of one level: a command that names another level (`execute in`) runs
        // here and sends its players there as a hand-off (`teleport_across`).
        if self.regions.link.is_some() || self.regions.worker {
            return None;
        }
        let back = self.dim;
        match self.enter_level(dim) {
            Ok(()) => Some(back),
            Err(e) => {
                log::error!("could not open {}: {e}", dim.id());
                None
            }
        }
    }

    /// One server tick (`MinecraftServer.tickServer`): each level with
    /// players or forced chunks in turn (`tickChildren`), its chunks streamed
    /// and loaded and its world ticked. The first pass reads the network and runs the
    /// tick's shared parts (the clock, the weather, functions, the autosave);
    /// the next ones only their level. While `paused`, the connections and
    /// chunk streaming still run. The native server tick hook brackets it
    /// (`ServerTickStart` before the first level, `ServerTickEnd` after the last).
    pub(super) fn tick_server(&mut self, paused: bool) -> Result<()> {
        self.with_residency_tick(|game| game.tick_server_body(paused))
    }

    /// `tick`, one level's entities and blocks, with what mods' blocks hear of the entities on them
    /// (`Block.stepOn`, `fallOn`, a minecart's pass): told as it happens on a `server`, and the writes they ask
    /// for made once `tick` is done. The server's own levels and every region's tick run in it.
    pub(super) fn with_block_contacts<R>(
        &mut self,
        server: bool,
        tick: impl FnOnce(&mut Self) -> R,
    ) -> R {
        // A tick that panicked on this thread (a region's, on a worker that goes on) leaves its contacts behind.
        horizon_client::block_contact::truncate_pending(0);
        let level = server.then_some(self.dim.id());
        let result = horizon_client::block_contact::in_level(level, || tick(self));
        // A region let go during its tick writes no more.
        if self.region_abandoned() {
            horizon_client::block_contact::truncate_pending(0);
        }
        self.drain_entity_inside();
        result
    }

    fn tick_server_body(&mut self, paused: bool) -> Result<()> {
        self.begin_game_tick();
        // `tickRateManager.tick()` once per server tick, before any level
        // (each `ServerLevel.tick` only reads `runsNormally`), and the native
        // `ServerTickStart` before that level work (NeoForge's
        // `ServerTickEvent.Pre`). A paused pass and a held server tick nothing.
        let running = if !paused && !self.agent.hold_server {
            self.clock.check_sprint_completion();
            if let Some(report) = self.clock.take_sprint_report() {
                // ServerTickRateManager.finishTickSprint: the server's sendSuccess.
                self.console_broadcast = Some(true);
                self.sprint_report(&report);
                self.console_broadcast = None;
                self.send_admin_feedback(None);
                self.admin_feedback.clear();
                // Then onTickRateChanged, its mods outside the server's broadcast.
                self.on_tick_rate_changed();
            }
            Some(self.clock.tick_world_runs())
        } else {
            None
        };
        let server = self.is_logical_server();
        if server && running.is_some() {
            self.regions.prof.begin();
        }
        if server {
            self.run_requested_saves();
        }
        // What the regions asked of the server thread's own game, and the players they handed off for it.
        if server && running.is_some() {
            self.run_server_tasks();
            self.deliver_server_handoffs();
        }
        // A config edited while the server is paused (empty) still reloads.
        // The parts outside every level get spans of their own, so that a slow
        // tick's line and `horizon-report` say when a mod's tick hook took it.
        if server {
            let _span = horizon_client::spans::guard("mod_configs_poll");
            self.native_configs_poll();
        }
        if let Some(running) = running
            && server
        {
            let _span = horizon_client::spans::guard("mods_server_tick_start");
            self.native_lifecycle_server_tick_start(running);
        }
        let observe_level = running.is_some() && server;
        // Entering another level swaps the level state, not the local player or its seat.
        #[cfg(feature = "state-digest")]
        let local_dim = self.dim;
        let dims = self.levels_to_tick();
        let order = dims.clone();
        let n = dims.len();
        let all: Vec<Dim> = Dim::all().into_iter().collect();
        let mut turns = 0;
        let mut result = Ok(());
        for (k, dim) in dims.into_iter().enumerate() {
            // Each level's share of the tick (the first one also reads the network and runs the
            // tick's shared parts): `horizon-report`'s `level_*` spans.
            horizon_threads::work::set_dim(match dim {
                Dim::Overworld => 1,
                Dim::Nether => 2,
                Dim::End => 3,
                Dim::Extra(_) => 0,
            });
            let _level_span = horizon_client::spans::guard(match dim {
                Dim::Overworld => "level_overworld",
                Dim::Nether => "level_the_nether",
                Dim::End => "level_the_end",
                Dim::Extra(_) => "level_extra",
            });
            let entering = Instant::now();
            if let Err(e) = self.enter_level(dim) {
                result = Err(e);
                break;
            }
            if let Some(turn) = all.iter().position(|&d| d == dim) {
                self.players_left_levels(&all[turns..turn]);
                turns = turn + 1;
            }
            #[cfg(feature = "state-digest")]
            self.begin_state_dispatch(server);
            self.level_pass = Pass {
                first: k == 0,
                last: k + 1 == n,
                running,
                packets_drained: false,
            };
            if observe_level {
                // The native mods' tasks for the entities and chunks of this level that the server's game holds.
                self.run_native_placed_tasks();
            }
            if observe_level && let Some(level) = self.level(dim.id()) {
                self.native_level_tick_pre(level);
            }
            horizon_client::spans::time("dedicated_streaming", || {
                self.update_dedicated_streaming();
            });
            if running == Some(true) {
                self.streaming.purge_unknown_tickets();
            }
            horizon_client::spans::time("update_world", || self.update_world());
            if running == Some(false) {
                // ServerChunkCache clears its lookup cache even when ticket expiry is frozen.
                self.streaming.clear_full_column_cache();
            }
            self.regions
                .prof
                .add(super::region_profile::Step::Stream, entering);
            if dim == Dim::Overworld
                && self.world_spawn_pending
                && let Err(e) = self.find_pending_world_spawn()
            {
                result = Err(e);
                break;
            }
            let tick_span = horizon_client::spans::guard("level_tick");
            result = self.with_block_contacts(server, |game| {
                if paused {
                    game.tick_lan(true);
                    Ok(())
                } else if k == 0 {
                    game.tick()
                } else {
                    let running = running.unwrap_or_else(|| game.clock.world_runs());
                    // ClientLevel.tick: the sky flash fades in a frozen level too.
                    game.tick_weather_effects();
                    game.tick_world(running)
                }
            });
            drop(tick_span);
            if result.is_err() {
                break;
            }
            if observe_level && let Some(level) = self.level(dim.id()) {
                self.native_level_tick_post(level);
            }
            #[cfg(feature = "state-digest")]
            self.state_digest_tick(dim, running, local_dim);
            horizon_client::spans::time("server_debug", || self.publish_server_debug(dim));
            // An entity that crossed into a level that already ticked this
            // server tick is in it when the tick ends (`addDuringTeleport`).
            if running == Some(true) {
                let _span = horizon_client::spans::guard("late_portal_arrivals");
                let mut moved = false;
                for &earlier in &order[..k] {
                    if !self.arrival_chunks(earlier).is_empty() && self.enter_level(earlier).is_ok()
                    {
                        self.land_portal_arrivals();
                        moved = true;
                    }
                }
                if moved && k + 1 < n {
                    self.enter_level(dim)?;
                }
            }
        }
        // The levels left out still tick their border, as every `ServerLevel.tick` does. Before
        // the view passes, which leave the last viewed level in place: every level left out is
        // parked here, and a viewed one is sent its border as it now is.
        if result.is_ok() && running == Some(true) {
            for (dim, parked) in &mut self.levels.parked {
                if !order.contains(dim) {
                    parked.streaming.purge_unknown_tickets();
                }
            }
            let _span = horizon_client::spans::guard("idle_borders");
            result = self.tick_idle_borders(&order);
        }
        self.players_left_levels(&all[turns..]);
        // Finish unloading even if the empty server paused before the workers finished.
        if result.is_ok() {
            result = self.drain_idle_levels(&order);
        }
        // Loaded views and temporary spawn holds stream without ticking the level.
        if result.is_ok() {
            result = self.run_view_passes(&order, running == Some(true));
        }
        if let Some(&first) = order.first()
            && self.dim != first
        {
            let _ = self.enter_level(first);
        }
        self.level_pass = Pass::default();
        if result.is_err() {
            self.native_lifecycle.cancel_server_tick();
        }
        result?;
        // The levels mods asked to open or close: now that no level is in the middle of a tick.
        self.apply_runtime_levels();
        let closed = {
            let _span = horizon_client::spans::guard("close_idle_levels");
            self.close_idle_levels()
        };
        if let Err(error) = closed
            && !error.is::<horizon_client::save::StorageFailed>()
        {
            self.native_lifecycle.cancel_server_tick();
            return Err(error);
        }
        // `ServerTickEnd`: an errored tick or an idle-close failure (at
        // the `?` above) never reaches this site.
        {
            let _span = horizon_client::spans::guard("mods_server_tick_end");
            self.native_lifecycle_server_tick_end(paused);
        }
        self.regions.prof.end();
        Ok(())
    }

    /// `tick_server` as a server thread runs it, timed whenever spans are on.
    pub(super) fn tick_server_timed(&mut self, paused: bool) -> Result<()> {
        self.tick_server_spans(paused, |_| {})
    }

    /// `tick_server_timed`, handing the tick's timing to `record` while spans are on.
    pub(super) fn tick_server_spans(
        &mut self,
        paused: bool,
        record: impl FnOnce(TickTiming),
    ) -> Result<()> {
        let started = Instant::now();
        // The game carried on past any turn a caught panic interrupted before this tick.
        self.lan_interrupted_turns.clear();
        horizon_threads::work::tick_start();
        let result = self.tick_server_recorded(paused, record);
        horizon_threads::work::tick_end(started.elapsed().as_nanos() as u64);
        result
    }

    fn tick_server_recorded(
        &mut self,
        paused: bool,
        record: impl FnOnce(TickTiming),
    ) -> Result<()> {
        if self.options.spikes.is_none() && !horizon_client::spans::recording_here() {
            let result = self.tick_server(paused);
            // An event trace alone still empties the mod timings' pool on its beat.
            super::native_profile_session::tick_end(&[]);
            return result;
        }
        // Discard between-tick work (such as the chunk pump) before timing this tick.
        horizon_client::spans::take_raw();
        let (started, cpu) = (Instant::now(), horizon_client::spans::thread_cpu());
        let result = self.tick_server(paused);
        let wall = started.elapsed().as_secs_f32() * 1000.0;
        let cpu = horizon_client::spans::thread_cpu()
            .zip(cpu)
            .map(|(end, start)| (end - start).as_secs_f32() * 1000.0);
        // Taken every tick: nothing else takes this thread's spans.
        let raw = horizon_client::spans::take_raw();
        // A profiler session sums them, and empties the mod timings' pool when it is due.
        super::native_profile_session::tick_end(&raw);
        // The spans go to the slow ring; whose packets or events took the tick stays in the owner's log.
        let notes = horizon_client::spans::take_notes();
        if let Some(threshold) = self.options.spikes
            && wall > threshold
            && !notes.is_empty()
        {
            log::info!(
                "Horizon: {wall:.1} ms tick was busy with: {}",
                slowest_steps(&notes)
            );
        }
        record(TickTiming {
            wall_ms: wall,
            cpu_ms: cpu,
            raw,
        });
        result
    }

    /// What `Game::tick` runs for a server's first level.
    ///
    /// Only a logical server reaches this: its players are guests, swapped in for
    /// their turns (`as_guest`), and the window's player is a client of it. A
    /// connected client's copies of these shared parts (the clock's client
    /// face, the weather levels, its time) move on the remote path instead.
    pub(super) fn tick_first_level(&mut self) -> Result<()> {
        let began = Instant::now();
        self.ticks += 1;
        self.repro_tick();
        // `/tick freeze` stops the world but not the player.
        let running = match self.level_pass.running {
            Some(running) => running,
            None => self.clock.world_runs(),
        };
        span("mods_inventory_ticks", || self.native_inventory_ticks());
        if running {
            // `MinecraftServer.tickChildren`: `commandFunctions` runs before
            // any level ticks, so a tick function reads the game time and the
            // day clock from before this tick. Vanilla's SavedData is loaded
            // long before this point; the lazy scoreboard/storage read has to
            // be done by then too, or a load tag writes over what it restores.
            self.load_scoreboard();
            // Tick, load and scheduled functions run here, on the server thread's game, with no region
            // brought home: a line that works on the targets its selectors find is also sent to the regions
            // that hold them (docs/hosting.md, "Commands across regions").
            span("tick_functions", || self.tick_functions());
            self.world.game_time += 1;
            // `ClientLevel.tickTime` then `removeBlockBreakingProgress`, same tick.
            self.expire_client_cracks();
            if self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::ADVANCE_WEATHER)
            {
                self.world.weather.tick_timers(&mut self.world.random);
            }
            self.world.weather.tick_levels();
        } else if self.clock.still() {
            // Under `HORIZON_STILL` a frozen world's rain and thunder sit at their levels, as a
            // shader pack's smoothed values do, so `/weather rain` shows full rain without
            // stepping the world (and its mobs) through the fade.
            self.world.weather.settle_levels();
        }
        // ClientLevel.tick: the sky flash fades in a frozen level too.
        self.tick_weather_effects();
        let _ = span("player_autosaves", || self.finish_player_autosaves(false));
        if self.finish_arrivals_save() {
            self.save_portal_arrivals(false);
        }
        // MinecraftServer.tickServer's countdown, then autoSave: three
        // hundred seconds of ticks at the rate the server runs at now.
        self.ticks_until_autosave -= 1;
        self.autosaving = self.ticks_until_autosave <= 0;
        if let Some(serving) = &self.serving {
            serving.set_saving(self.autosaving);
        }
        if self.autosaving {
            // `MinecraftServer.tickServer` runs `autoSave` without letting what it throws end the server: a save
            // that fails is logged and tried again shortly, so a world never goes unsaved for good. A latched
            // storage failure skips the save entirely (the failure is already reported where it latched); the
            // next autosave still runs at the usual interval.
            match span("autosave", || self.save_game_if_storage_healthy(false)) {
                Ok(_) => {
                    self.ticks_until_autosave = self.next_autosave_interval();
                    self.autosave_failures = 0;
                }
                Err(e) => {
                    self.autosave_failures += 1;
                    // The first failure and then one a minute: a cause that lasts doesn't fill the log.
                    if self.autosave_failures == 1
                        || self
                            .autosave_failures
                            .is_multiple_of(60 * 20 / AUTOSAVE_RETRY_TICKS)
                    {
                        log::error!(
                            "the autosave failed ({} in a row), tried again in {AUTOSAVE_RETRY_TICKS} ticks: {e}",
                            self.autosave_failures
                        );
                    }
                    self.ticks_until_autosave = AUTOSAVE_RETRY_TICKS as i64;
                }
            }
            if let Some(serving) = &self.serving {
                serving.set_saving(false);
            }
        }
        if running {
            self.advance_clock();
            // `ServerLevel.tickTime`, once the clock has moved on.
            span("scheduled_functions", || self.run_scheduled_functions());
        }
        self.tick_totem();
        self.update_totem_ready();
        span("tick_command_extras", || self.tick_command_extras());
        self.regions
            .prof
            .add(super::region_profile::Step::Prelude, began);
        self.tick_world(running)
    }

    /// The end of `MinecraftServer.runServer`'s loop for a server thread:
    /// the next tick starts one tick length after this one, or straight away
    /// while the sprint runs (`checkShouldSprintThisTick`). A server more
    /// than two seconds behind skips the ticks it missed: that returns how far
    /// behind it was, for the overload warning.
    pub(super) fn wait_for_next_server_tick(
        &mut self,
        next: &mut Instant,
        paused: bool,
    ) -> Option<Duration> {
        if self.is_dedicated_server() {
            horizon_threads::jobs::pool().lend_core(self.nobody_plays_yet());
        }
        let now = Instant::now();
        if !paused && self.clock.sprinting() {
            *next = now;
            return None;
        }
        *next += self.clock.tick_duration();
        if *next > now {
            // The chunks loading (the players', force-loaded ones, a
            // `/pregen` task) keep the workers fed until the next tick.
            self.pump_chunks(*next, paused);
            let now = Instant::now();
            if *next > now {
                std::thread::sleep(*next - now);
            }
        } else if now - *next > Duration::from_secs(2) {
            let behind = now - *next;
            *next = now;
            return Some(behind);
        }
        None
    }

    /// The levels this server tick runs, in `MinecraftServer.levels` order
    /// (the Overworld, the Nether, the End): every level with a player in
    /// it, forced chunks or a `/pregen` task, or the Overworld while idle.
    pub(super) fn levels_to_tick(&self) -> Vec<Dim> {
        let mut dims: Vec<Dim> = Dim::all()
            .into_iter()
            .filter(|&dim| self.needs_level_tick(dim))
            .collect();
        if dims.is_empty() {
            dims.push(Dim::Overworld);
        }
        dims
    }

    /// A single level can acquire a ticket while other levels run. Recheck
    /// just that one without rebuilding the whole tick list before a drain.
    fn needs_level_tick(&self, dim: Dim) -> bool {
        let guests = self
            .lan
            .as_ref()
            .map_or(&[][..], |h| h.hub.guests.as_slice());
        // `/forceload`ed chunks, or a native mod's tickets.
        let forced = if dim == self.dim {
            !self.streaming.forced.is_empty()
        } else {
            self.levels
                .parked
                .get(&dim)
                .is_some_and(|p| !p.streaming.forced.is_empty())
        };
        guests.iter().any(|g| g.dimension == dim.id() && g.participates_in_player_simulation())
            || self.lan.as_ref().is_some_and(|host| {
                host.fake_chunk_loaders(dim.id(), self.spectators_generate_chunks())
                    .next()
                    .is_some()
            })
            || self.level_has_residents(dim)
            // A viewer count not yet told to 0 (`tick_mod_container_viewers`).
            || self.mod_container_viewers.keys().any(|(k, _)| *k == dim.id())
            || self.player_bed_levels().any(|b| b == dim)
            || forced
            // A game test runs in its own level, players or not.
            || self.game_tests.has_tests_in(dim)
            || self.pregen_level() == Some(dim)
            // A pending portal arrival keeps its destination level running so it can land.
            || !self.arrival_chunks(dim).is_empty()
            // A portal or ender pearl ticket keeps its dimension active
            // (`TicketType.shouldKeepDimensionActive`).
            || self.timed_tickets_hold(dim)
            // So does a viewed `Ticking` area (arismoko/horizon#3716), for its chunks only.
            || self.viewed_level(dim) == Some(true)
            // A reset's spawn search runs in the Overworld's turn, whoever else is playing.
            || (self.world_spawn_pending && dim == Dim::Overworld)
            // A new player's waiting spawn search runs there too, until it places them.
            || (!self.pending_spawns.is_empty() && dim == Dim::Overworld)
    }

    /// `ServerLevel.tick`'s `getWorldBorder().tick()` for the parked levels this server tick
    /// leaves out (`levels_to_tick`): `MinecraftServer.tickChildren` ticks every level, players
    /// or not, so a border set to move keeps moving with nobody in its level. Nobody watches
    /// such a level (a player in it has it ticked), so what its players were told is brought
    /// up to date without a packet; whoever enters gets the whole border
    /// (`PlayerList.sendLevelInfo`). A change that ends here fires the finish hook with its
    /// level in place, as it does from the level's own tick (`tick_worldborder`).
    fn tick_idle_borders(&mut self, ticked: &[Dim]) -> Result<()> {
        let mut finished = Vec::new();
        for (dim, p) in &mut self.levels.parked {
            // A static border's tick changes nothing (`StaticBorderExtent.update`).
            if ticked.contains(dim) || p.border.remaining_ticks() <= 0 {
                continue;
            }
            p.border.tick();
            if let Some(sent) = p.border_sent.as_mut() {
                *sent = horizon_client::lan::border::Sent::of(&p.border);
            }
            if p.border.remaining_ticks() == 0 {
                finished.push(*dim);
            }
        }
        if finished.is_empty() || !self.is_logical_server() {
            return Ok(());
        }
        let back = self.dim;
        for dim in finished {
            self.enter_level(dim)?;
            self.native_world_border_bounds_change_finish();
        }
        self.enter_level(back)
    }

    /// Portal and ender pearl tickets keep their level ticking. A pearl's
    /// gateway exit ticket runs down separately in `keep_gateway_destinations`,
    /// even if the pearl itself is gone.
    pub(super) fn timed_tickets_hold(&self, dim: Dim) -> bool {
        if dim == self.dim {
            self.tickets.keeps_dimension_active() || !self.end.tickets.is_empty()
        } else {
            self.levels
                .parked
                .get(&dim)
                .is_some_and(|p| p.tickets.keeps_dimension_active() || !p.end_tickets.is_empty())
        }
    }

    /// `PrepareSpawnTask.Ready.keepAlive` at the final placement. A held proxy login gets
    /// its ticket only when the transfer commits, at the position it imported.
    pub(in crate::game) fn keep_player_spawn_loaded(&mut self, conn: u32) {
        let rule = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPECTATORS_GENERATE_CHUNKS);
        let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return;
        };
        if !g.placed || !super::game_mode::loads_chunks(rule, g.spectator()) {
            return;
        }
        let dim = Dim::from_name(g.dimension);
        if dim == self.dim {
            self.tickets.add_player_spawn(g.chunk());
        } else if let Some(level) = self.levels.parked.get_mut(&dim) {
            level.tickets.add_player_spawn(g.chunk());
        }
    }

    pub(super) fn player_spawn_ticket_holds(&self, dim: Dim) -> bool {
        if dim == self.dim {
            !self.tickets.player_spawn_tickets().is_empty()
        } else {
            self.levels
                .parked
                .get(&dim)
                .is_some_and(|p| !p.tickets.player_spawn_tickets().is_empty())
        }
    }

    /// The parked levels that hold a projectile `of` matches.
    pub(super) fn parked_levels_with_projectile(
        &self,
        of: impl Fn(&horizon_client::projectiles::Projectile) -> bool,
    ) -> Vec<Dim> {
        let mut dims: Vec<Dim> = self
            .levels
            .parked
            .iter()
            .filter(|(_, p)| p.projectiles.iter().any(&of))
            .map(|(d, _)| *d)
            .collect();
        dims.sort_by_key(|d| d.id());
        dims
    }

    /// The areas the level in place's portal and ender pearl tickets keep streamed: around each
    /// exit its block-ticking chunks and their neighbours, the ring vanilla
    /// keeps `FULL` (level 33), so the outer block-ticking ring is a ticking
    /// chunk too; and at least the chunks its expiry waits for
    /// (`portal_ticket_can_expire`).
    pub(super) fn portal_ticket_areas(&self) -> Vec<((i32, i32), i32)> {
        let block_ticking = i32::from(horizon_client::ticket_levels::BLOCK_TICKING);
        self.tickets
            .timed_tickets()
            .map(|t| (t.chunk, (block_ticking - t.level).max(1)))
            .collect()
    }

    /// The areas the level in place's `PLAYER_SPAWN` tickets keep loaded: the 7x7 around
    /// the chunk (level 30), as `portal_ticket_areas` reaches for a `PORTAL` ticket's.
    pub(super) fn spawn_ticket_areas(&self) -> Vec<((i32, i32), i32)> {
        let block_ticking = i32::from(horizon_client::ticket_levels::BLOCK_TICKING);
        self.tickets
            .player_spawn_tickets()
            .iter()
            .map(|t| (t.chunk, (block_ticking - t.level).max(1)))
            .collect()
    }

    /// The players of the levels left out of the tick, counted when the levels' turn would be, as
    /// `ServerLevel.tick` does with nobody there too. Mostly they are gone, and whoever comes back
    /// joins, and does not jump there from where they left; but a level before it may just have
    /// sent some back, who can leave again before it is ticked.
    fn players_left_levels(&mut self, left_out: &[Dim]) {
        let rule = self.spectators_generate_chunks();
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        for &dim in left_out {
            if let Some(parked) = self.levels.parked.get_mut(&dim) {
                let here = host.loading_players(dim.id(), rule);
                parked.streaming.count_moves(here, |_| true);
            }
        }
    }

    /// `ServerLevel.tick` runs its chunk source even past the 300 empty ticks.
    /// No tick or view pass will do that for these levels. Recheck for a new
    /// arrival, ticket or view acquired during the tick before dropping a view.
    /// Like `run_view_passes`, leave the caller to restore the first level.
    fn drain_idle_levels(&mut self, ticked: &[Dim]) -> Result<()> {
        for dim in [Dim::Overworld, Dim::Nether, Dim::End] {
            if ticked.contains(&dim)
                || !self
                    .levels
                    .parked
                    .get(&dim)
                    .is_some_and(|p| p.streaming.has_parked_work(&p.world))
                || self.level_in_use(dim)
                // A fake that still loads chunks is covered by level_in_use.
                // Keeping its handle after it opts out must let its old view drain.
                || self.level_has_players_where(dim, |g| !g.is_fake())
            {
                continue;
            }
            // `ChunkMap.tick` skips processUnloads under /save-off. Keep the
            // work, including late generation and dirty entities, for /save-on.
            if !self.automatic_saves_enabled() {
                break;
            }
            self.enter_level(dim)?;
            // Not even the integrated server's spawn view belongs here. Keep
            // the level's own gateway areas, not the previous players' squares.
            self.streaming.radius = -1;
            self.streaming.extra.clear();
            self.streaming
                .extra
                .extend(self.end.areas.iter().map(|&chunk| (chunk, 1)));
            self.streaming.hold_unknown_tickets();
            self.drain_parked_chunks();
        }
        Ok(())
    }

    /// Count parked extra levels' empty ticks, and save and close unused ones.
    ///
    /// A close takes two ticks. The first queues the level's save and does not wait for the
    /// disk (`save_level_queued`): waiting for it here made every idle close a p99 spike in
    /// the tick (`SaveDir::flush`). The level leaves memory on a later tick, once
    /// `SaveDir::writes_finished` says the writer has done everything that save queued.
    pub(super) fn close_idle_levels(&mut self) -> Result<()> {
        if self.save.storage_failure().is_some()
            || !self
                .levels
                .parked
                .keys()
                .any(|d| matches!(d, Dim::Extra(_)))
        {
            return Ok(());
        }
        let mut occupied = self.levels_to_tick();
        // A level a viewed area names, ticked or not, or one a client still holds chunks of.
        occupied.extend(Dim::all().into_iter().filter(|d| self.needs_view_pass(*d)));
        // A vehicle waiting there for its rider's arrival in another level.
        let waiting: Vec<Dim> = self
            .levels
            .parked
            .keys()
            .copied()
            .filter(|d| matches!(d, Dim::Extra(_)) && self.vehicle_waits_in(*d))
            .collect();
        // A level at its idle limit, and one whose queued save may be on disk.
        let (mut to_save, mut to_finish) = (Vec::new(), Vec::new());
        for (dim, p) in &mut self.levels.parked {
            if !matches!(dim, Dim::Extra(_)) {
                continue;
            }
            // A level whose border is moving stays open, so that its border keeps ticking
            // (`tick_idle_borders`): vanilla never closes a level, and a closed one's border
            // would stand still until it opened again.
            if occupied.contains(dim)
                || waiting.contains(dim)
                || p.border.remaining_ticks() > 0
                || p.streaming.has_unknown_tickets()
            {
                p.not_closing();
                continue;
            }
            if p.closing {
                to_finish.push(*dim);
                continue;
            }
            p.idle += 1;
            if p.idle >= IDLE_TICKS {
                to_save.push(*dim);
            }
        }
        for dim in to_save {
            self.begin_closing_parked_level(dim)?;
        }
        for dim in to_finish {
            self.finish_closing_parked_level(dim)?;
        }
        Ok(())
    }

    /// The first half of a close: queue the level's save without waiting for the disk, and mark
    /// the level `closing`. It stays parked, with its `SaveDir`, until the second half.
    fn begin_closing_parked_level(&mut self, dim: Dim) -> Result<()> {
        let back = self.dim;
        self.enter_level(dim)?;
        // Vanilla saves the level's chunks before their unload hooks, and before the entities
        // `save_entities` brings back hear their load.
        self.native_chunks_loaded();
        let saved = self.save_level_queued();
        // Whatever the save did, the level in place is the one before.
        self.enter_level(back)?;
        let save_incomplete = match saved {
            Err(error)
                if error.is::<super::persist::TicketSaveError>()
                    || error.is::<super::persist::AttachmentSaveError>() =>
            {
                log::error!("{error}; the level stays open and its next close tries again");
                true
            }
            saved => {
                saved?;
                false
            }
        };
        if let Some(p) = self.levels.parked.get_mut(&dim) {
            if save_incomplete {
                p.not_closing();
            } else {
                p.closing = true;
            }
        }
        Ok(())
    }

    /// The second half of a close: the pass that finds the level's queued save done ends the
    /// close and its chunks and entities leave memory. A level that came back into use keeps
    /// open, and the writes it queued land on their own; so does a level whose close a write
    /// cancelled after the pass listed it.
    fn finish_closing_parked_level(&mut self, dim: Dim) -> Result<()> {
        let written = match self.levels.parked.get(&dim) {
            None => return Ok(()),
            Some(p) => p.save.writes_finished().and_then(|finished| {
                if finished {
                    p.save.ensure_durable()?;
                }
                Ok(finished)
            }),
        };
        match written {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(why) => {
                // Not saved, as a save that fails: the level stays parked. The error stays on
                // its folder, so it is not asked for again on every tick.
                if let Some(p) = self.levels.parked.get_mut(&dim) {
                    p.not_closing();
                }
                if !why.is::<horizon_client::save::StorageFailed>() {
                    log::warn!("Horizon: closing {} was not saved: {why}", dim.id());
                }
                return Err(why);
            }
        }
        // Back in use while its save was queued: a ticket or a viewed area came with it, or a
        // vehicle waits there. It stays open, and the writes it queued land on their own.
        if self.level_in_use(dim) {
            if let Some(p) = self.levels.parked.get_mut(&dim) {
                p.not_closing();
            }
            return Ok(());
        }
        // The pass listed this level for the drop on its `closing` flag, but the two happen
        // apart in the pass: another level's save hooks run between them
        // (`begin_closing_parked_level`), and a write they make through a parked accessor
        // cancels this close. What such a write left must not go with the save already on
        // disk: the level stays parked, and is saved again on its next close.
        if !self.levels.parked.get(&dim).is_some_and(|p| p.closing) {
            return Ok(());
        }
        let back = self.dim;
        self.drop_parked_level(dim, back)
    }

    /// Whether `dim`'s level is in use now: ticked, named by a viewed area, or holding a vehicle
    /// that waits for its rider (`close_idle_levels`). A level in use is not closed.
    fn level_in_use(&self, dim: Dim) -> bool {
        self.needs_level_tick(dim) || self.needs_view_pass(dim) || self.vehicle_waits_in(dim)
    }

    /// Take `dim` out of memory and put `back` in place: the tail of a close, once the level's
    /// save is queued or on disk. The mods hear its chunks unload, then the level.
    fn drop_parked_level(&mut self, dim: Dim, back: Dim) -> Result<()> {
        self.enter_level(dim)?;
        // A chunk that loaded while the level was parked hears its load here, before its unload.
        self.native_chunks_loaded();
        let chunks: Vec<_> = self.world.chunks.values().cloned().collect();
        self.native_chunks_unloaded(&chunks);
        let census = self
            .collect_chunk_provenance(chunks.iter().map(|c| (c.x, c.z)))
            .map(|mut census| {
                self.empty_stand_ins(&mut census);
                let keys = chunks.iter().map(|c| (c.x, c.z)).collect();
                census.extend(self.collect_entity_provenance(&keys).into_iter().flatten());
                census
            });
        // Its entities' attachments are saved with them; they leave memory too.
        for id in self.persist.uuids.keys() {
            self.entity_attachments.remove(id);
        }
        self.enter_level(back)?;
        self.levels.parked.remove(&dim);
        if let Some(census) = census {
            self.publish_provenance_census(horizon_core::provenance::Pass::Unload, &census);
        }
        self.native_level_closed(dim);
        Ok(())
    }

    /// Save the parked level `dim` and drop it: the mods hear its chunks and the level unload. A
    /// level a mod opened at run time stays known, and opens again when entered, as any other.
    pub(super) fn close_parked_level(&mut self, dim: Dim) -> Result<()> {
        // A level whose close is waiting for its queued save is saved again here: whatever
        // reached it since that save (a mod's raid, a forced chunk) must not go with the level.
        // Entering it clears `closing`, so the close this finishes is the save made below.
        let back = self.dim;
        self.enter_level(dim)?;
        // Vanilla saves the level's chunks before their unload hooks.
        self.native_chunks_loaded();
        if let Err(why) = self.save_level_pass_inner(true, true, true, true, true) {
            // Not saved: the level stays parked, and the level in place is the one before.
            self.enter_level(back)?;
            return Err(why);
        }
        self.drop_parked_level(dim, back)
    }

    /// A server's world opened: level.dat is read and no chunk is loaded. The
    /// mods hear its saved mod list's differences (NeoForge's
    /// `ModMismatchEvent`), then the level it opens in.
    pub(super) fn native_world_opened(&mut self, dim: Dim) {
        self.native_level_opened(dim);
    }

    /// The mods hear `dim`'s level open (`LevelEvent.Load`), on a server.
    pub(super) fn native_level_opened(&mut self, dim: Dim) {
        if self.remote.is_some()
            || self.options.execution_role.is_client()
            || self.levels.heard_open.contains(&dim)
        {
            return;
        }
        let journal = self.resident_entities.table.borrow().producer();
        if dim == self.dim {
            self.bind_resident_owners(&journal, dim.key(), true);
        } else if let Some(parked) = self.levels.parked.get_mut(&dim) {
            parked.bind_resident_owners(&journal, dim.key(), true);
        }
        self.bind_dimension_attachments(dim);
        self.levels.heard_open.push(dim);
        self.native_level_load(dim.id());
        self.validate_mod_chunk_tickets(dim);
    }

    /// The mods hear `dim`'s level close (`LevelEvent.Unload`), once for
    /// each open they heard.
    pub(super) fn native_level_closed(&mut self, dim: Dim) {
        self.remove_level_fake_players(dim.id());
        if let Some(i) = self.levels.heard_open.iter().position(|d| *d == dim) {
            self.levels.heard_open.remove(i);
            self.native_level_unload(dim.id());
        }
        if dim == self.dim {
            self.world.water_tickets.clear();
        } else if let Some(world) = self.levels.parked_world_mut_of(dim.id()) {
            world.water_tickets.clear();
        }
        self.attachment_indexes.remove(&dim);
        self.passages.retire_level(dim.key());
    }

    /// Every level still open closes with the server, however it ends
    /// (`MinecraftServer.stopServer`'s `level.close()` loop), in vanilla's
    /// order of its levels: the Overworld, the Nether, the End.
    pub(super) fn native_levels_closing(&mut self) {
        for dim in Dim::all() {
            self.native_level_closed(dim);
        }
    }

    /// The save folder of every open level.
    pub(in crate::game) fn level_saves(&self) -> impl Iterator<Item = &SaveDir> {
        let parked = self.levels.parked.values().map(|level| &*level.save);
        parked.chain([&*self.save])
    }

    /// Save the levels mods asked for since the last tick, each as an autosave does but with its
    /// chunks on disk when it ends: `level_save` fires for each that was written, and one that
    /// could not be is logged. A level not open any more is opened to be saved, like a parked one.
    /// The level in place is put back.
    pub(super) fn run_requested_saves(&mut self) {
        if Self::admit_entity_save().is_err() {
            return;
        }
        let requested = std::mem::take(&mut self.levels.requested_saves);
        if requested.is_empty() || self.remote.is_some() {
            return;
        }
        let back = self.dim;
        for dim in requested {
            if let Err(e) = self.enter_level(dim).and_then(|()| self.save_level(true)) {
                log::error!("saving {} on a mod's request failed: {e}", dim.id());
            }
        }
        if let Err(e) = self.enter_level(back) {
            log::error!(
                "returning to {} after a requested save failed: {e}",
                back.id()
            );
        }
    }

    /// Save every parked level (`MinecraftServer.saveAllChunks`); the level
    /// in place is the caller's to save.
    #[allow(dead_code)]
    pub(super) fn save_parked_levels(
        &mut self,
        wait: bool,
        publish_provenance: bool,
        notify_regions: bool,
    ) -> Result<()> {
        self.save_parked_levels_inner(wait, publish_provenance, notify_regions, false)
    }

    pub(super) fn save_parked_levels_inner(
        &mut self,
        wait: bool,
        publish_provenance: bool,
        notify_regions: bool,
        terminal_shutdown: bool,
    ) -> Result<()> {
        if self.levels.parked.is_empty() {
            return Ok(());
        }
        let back = self.dim;
        let dims: Vec<Dim> = self.levels.parked.keys().copied().collect();
        let mut limbo_error = None;
        for dim in dims {
            // A level whose close is queued is saved here like any other, and the close goes
            // with `enter_level`: this path cannot tell whether the level came back into use
            // (a ticket from another level's save hook, a viewed area), so the drop stays with
            // `close_idle_levels`, which checks. It re-saves and re-closes at its next pass.
            self.enter_level(dim)?;
            if let Err(error) = self.save_level_pass_inner(
                wait,
                wait,
                publish_provenance,
                notify_regions,
                terminal_shutdown,
            ) {
                if super::persist::is_partial_save(error.as_ref()) {
                    log::warn!(
                        "regions: parked level {} was saved in part: {error}",
                        dim.id()
                    );
                    if limbo_error.is_none() {
                        limbo_error = Some(error);
                    }
                    continue;
                }
                if error.is::<horizon_client::save::StorageFailed>() {
                    self.enter_level(back)?;
                }
                return Err(error);
            }
        }
        self.enter_level(back)?;
        if let Some(error) = limbo_error {
            return Err(error);
        }
        Ok(())
    }
}

/// The steps a slow tick noted as its slowest (`spans::note`), whose packets or which player's event.
fn slowest_steps(notes: &[(f32, String)]) -> String {
    let list: Vec<String> = notes
        .iter()
        .map(|(ms, what)| format!("{what} {ms:.1}"))
        .collect();
    list.join(", ")
}

impl Game<'_> {
    /// Rebind an already-bound transferred entity's attachment map into `dim`'s
    /// attachment index on this game, retiring its previous registration.
    pub(super) fn rebind_transferred_entity_in(
        &mut self,
        dim: Dim,
        epoch: mod_api::WorldEpoch,
        id: u32,
        entity: &mut impl horizon_mod_runtime::attachments::HasAttachmentLifetime,
    ) {
        let slot = entity.attachment_lifetime();
        if !slot.is_bound() {
            return;
        }
        let Some(map) = self.entity_attachments.get_mut(&id) else {
            return;
        };
        slot.bind(
            map,
            self.attachment_indexes.entry(dim).or_default(),
            mod_api::AttachmentHolder::Entity(mod_api::EntityRef::new(epoch, id)),
        );
    }

    /// Rebind only an already-owning transfer, before installing it in this level.
    /// Memory still belongs to the parked source until the caller moves it.
    pub(super) fn rebind_transferred_entity(
        &mut self,
        id: u32,
        entity: &mut impl horizon_mod_runtime::attachments::HasAttachmentLifetime,
    ) {
        let Some(level) = self.level(self.dim.id()) else {
            return;
        };
        self.rebind_transferred_entity_in(self.dim, level.epoch(), id, entity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::{
        chunk::Chunk,
        save::{LevelShape, dimension_dir},
    };

    #[test]
    fn levels_clear_empties_parked_and_heard_open() {
        let mut levels = Levels::default();
        levels.heard_open.push(Dim::Nether);
        assert!(!levels.heard_open.is_empty());
        levels.clear();
        assert!(levels.heard_open.is_empty());
        assert!(levels.parked.is_empty());
    }

    #[test]
    #[ignore = "daily"]
    fn prune_entity_memory_preserves_parked_dimension_state_and_prunes_dead_ids() {
        use crate::game::combat::PlayerCredit;
        use crate::game::native_guest_turn_tests::with_guests;
        use horizon_core::geometry::Vec3;

        let dir = tempfile::tempdir().unwrap();
        with_guests(|game| {
            game.world_root = dir.path().to_path_buf();
            game.enter_level(Dim::Nether).unwrap();
            let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            let parked_live_id = 7001;
            let dead_id = 7002;
            game.mobs
                .push(Mob::new(parked_live_id, cow, Vec3::ZERO, 0.0));
            game.died.insert(parked_live_id);
            game.love_cause.insert(parked_live_id, None);
            game.last_hurt_by_player
                .insert(parked_live_id, PlayerCredit(1));
            game.died.insert(dead_id);
            game.love_cause.insert(dead_id, None);
            game.last_hurt_by_player.insert(dead_id, PlayerCredit(2));

            // Park the Nether and run entity-memory pruning in the Overworld.
            game.enter_level(Dim::Overworld).unwrap();
            assert!(game.levels.parked.contains_key(&Dim::Nether));
            game.prune_entity_memory();

            assert!(
                game.died.contains(&parked_live_id),
                "died must keep live entities in parked dimensions"
            );
            assert!(
                game.love_cause.contains_key(&parked_live_id),
                "love_cause must keep live entities in parked dimensions"
            );
            assert!(
                game.last_hurt_by_player.contains_key(&parked_live_id),
                "last_hurt_by_player must keep live entities in parked dimensions"
            );
            assert!(
                !game.died.contains(&dead_id),
                "died must prune dead/absent entity IDs"
            );
            assert!(
                !game.love_cause.contains_key(&dead_id),
                "love_cause must prune dead/absent entity IDs"
            );
            assert!(
                !game.last_hurt_by_player.contains_key(&dead_id),
                "last_hurt_by_player must prune dead/absent entity IDs"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_parked_dimension_close_seals_block_and_entity_holders() {
        if isolated_level_case() {
            return;
        }
        use crate::game::native_guest_turn_tests::with_guests;
        use horizon_client::{containers::BlockEntity, items::ItemStack};
        use horizon_core::provenance::{
            AlertKind, Census, Held, Loaded, Location, Origin, Pass, Place, StackId,
        };

        let dir = tempfile::tempdir().unwrap();
        with_guests(|game| {
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\nlog=''",
                dir.path(),
            ) else {
                panic!("ledger did not open");
            };
            game.world_root = dir.path().to_path_buf();
            game.save.set_provenance(true);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            let ids: Vec<_> = sink.reserve(2).map(StackId::from_raw).collect();
            let extra = idle_level(game, "idle:provenance");
            game.enter_level(extra).unwrap();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let chest_state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            game.world.set(2, 64, 2, chest_state).unwrap();
            let mut chest = BlockEntity::for_block("minecraft:chest").unwrap();
            let stack = |id| {
                let mut item = ItemStack::new("minecraft:diamond_sword", 1);
                item.stack_id = id;
                item
            };
            chest.slots_mut()[0] = Some(stack(ids[0]));
            game.world.block_entities.insert((2, 64, 2), chest);
            game.dropped.push(ItemEntity::new(
                71,
                stack(ids[1]),
                horizon_core::geometry::Vec3::new(4.5, 64.0, 4.5),
                horizon_core::geometry::Vec3::ZERO,
                0.0,
            ));
            game.enter_level(Dim::Overworld).unwrap();
            game.close_parked_level(extra).unwrap();
            assert!(!game.levels.parked.contains_key(&extra));
            unload_extra(game, extra);
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:?}");

            let held: Vec<_> = ids
                .iter()
                .enumerate()
                .map(|(slot, &id)| Held {
                    at: Location::PlayerSlot {
                        player: 12,
                        slot: slot as u16,
                    },
                    id,
                    item: "minecraft:diamond_sword".into(),
                    count: 1,
                    max: 1,
                    origin: Origin::Kept,
                })
                .collect();
            sink.census(&Census {
                tick: 1,
                pass: Pass::Load,
                place: Place::Player(12),
                held: &held,
            });
            sink.alerts(&mut alerts);
            assert_eq!(alerts.len(), 2, "{alerts:?}");
            assert!(
                ids.iter().all(|id| alerts.iter().any(|a| {
                    matches!(a.kind, AlertKind::LocationCollision) && a.id.same_id(*id)
                })),
                "{alerts:?}"
            );
        });
    }

    /// A game on the prepared resources in `HORIZON_TEST_RESOURCES`, with no
    /// world opened and commands allowed.
    fn prepared_game<'a>(
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    ) -> Game<'a> {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut game = crate::game::game_tests::tests::loaded_game(
            resources,
            root.clone(),
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.set_allow_commands(true);
        game
    }

    /// A client with no connection simulates nothing: its tick runs the
    /// window lead only, so the world's time and entities stand still. The
    /// authoritative ticks are a logical server's alone (`tick_server`).
    #[test]
    #[ignore = "daily"]
    fn a_disconnected_clients_tick_runs_no_world() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.world.game_time = 41;
            game.spawn_primed_tnt(
                horizon_core::position::BlockPos::new(0, 64, 0),
                false,
                None,
                None,
            );
            let fuse = game.tnts[0].fuse;
            game.tick().unwrap();
            assert_eq!(game.world.game_time, 41);
            assert_eq!(game.tnts[0].fuse, fuse);
        });
    }

    /// `WorldBorderCommand.setSize` from `/worldborder add` with a time: the
    /// new change lasts the ticks still running plus the argument
    /// (`getLerpTime() + time`), where `/worldborder set` replaces it.
    #[test]
    #[ignore = "daily"]
    fn worldborder_add_extends_a_change_in_flight() {
        let mut resources = None;
        let mut game = prepared_game(&mut resources);
        assert!(game.run_command("worldborder set 100 1000"));
        assert_eq!(game.border.remaining_ticks(), 1000);
        // Part way through the change, where the size is between its ends.
        for _ in 0..100 {
            game.border.tick();
        }
        assert_eq!(game.border.remaining_ticks(), 900);
        let from = game.border.size();
        assert!(from < 59_999_968.0 && from > 100.0);
        // The new change starts from that size and lasts the ticks still
        // running plus the argument, not just the argument.
        assert!(game.run_command("worldborder add -50 5s"));
        assert_eq!(game.border.target_size(), from - 50.0);
        assert_eq!(game.border.remaining_ticks(), 1000);
        // `set` starts over from the size the border has now.
        assert!(game.run_command("worldborder set 200 40"));
        assert_eq!(game.border.target_size(), 200.0);
        assert_eq!(game.border.remaining_ticks(), 40);
    }

    /// `MinecraftServer.createLevels`: `max-world-size` clamps the bounds of a border read from
    /// the save, whatever its size, and keeps its size. Without a limit (the integrated server)
    /// the border is as it was read.
    #[test]
    fn max_world_size_clamps_the_bounds_of_a_loaded_border() {
        use horizon_client::worldborder::WorldBorder;
        let mut levels = Levels::default();
        let wide = |size: f64, center: [f64; 2]| {
            let mut border = WorldBorder::default();
            border.set_center(center);
            border.set_size(size);
            WorldBorder::unpack(&border.pack())
        };
        let saved = wide(5000.0, [0.0, 0.0]);
        let unlimited = levels.limit_border(saved.clone());
        assert_eq!(unlimited, saved);
        assert_eq!(unlimited.bounds(), [-2500.0, -2500.0, 2500.0, 2500.0]);

        levels.set_absolute_max_size(1000);
        let limited = levels.limit_border(saved);
        assert_eq!(limited.absolute_max_size(), 1000);
        assert_eq!(limited.size(), 5000.0);
        assert_eq!(limited.bounds(), [-1000.0, -1000.0, 1000.0, 1000.0]);
        assert!(limited.contains(999.0, -999.0));
        assert!(!limited.contains(1000.0, 0.0));
        // The default border (a new level's) is as wide as the world: the limit is its edge.
        let default = levels.limit_border(WorldBorder::default());
        assert_eq!(default.bounds(), [-1000.0, -1000.0, 1000.0, 1000.0]);
        // Each side is clamped alone: centre 900, size 400 reaches 700..1100 in x and -200..200 in z.
        let off_centre = levels.limit_border(wide(400.0, [900.0, 0.0]));
        assert_eq!(off_centre.bounds(), [700.0, -200.0, 1000.0, 200.0]);
        // Clearing the levels (a world loads) keeps the server's setting.
        levels.clear();
        assert_eq!(
            levels
                .limit_border(WorldBorder::default())
                .absolute_max_size(),
            1000
        );
    }

    /// `max-world-size`, set before `load_world` as the dedicated start does: the border in place
    /// and the parked ones are limited, and the limit alone writes no `world_border.dat` (vanilla
    /// does not save it), while a changed border still does.
    #[test]
    #[ignore = "daily"]
    fn max_world_size_limits_every_levels_border_and_is_not_saved() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home =
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("h4-02");
        let world = home.join("saves/h4-02");
        // A new world each run: a border saved by the last one would already be in the End.
        let _ = std::fs::remove_dir_all(&home);
        let saved = |dim: Dim| {
            horizon_client::save::dimension_dir(&world, dim.id())
                .join("data/minecraft/world_border.dat")
                .exists()
        };
        {
            let mut resources = None;
            let mut game = open_game_limited(&mut resources, &root, &home, &world, Some(1000));
            game.tick_world(true).unwrap();
            // A level is made when a command first runs in it; only the End's border changes.
            assert!(game.run_command("execute in minecraft:the_nether run worldborder get"));
            assert!(game.run_command("execute in minecraft:the_end run worldborder set 100"));
            assert_eq!(game.dim, Dim::Overworld);
            let limits = (
                game.border.absolute_max_size(),
                game.levels
                    .parked_border(Dim::Nether)
                    .map(|b| b.absolute_max_size()),
                game.levels
                    .parked_border(Dim::End)
                    .map(|b| b.absolute_max_size()),
            );
            assert_eq!(limits, (1000, Some(1000), Some(1000)));
            assert_eq!(game.border.bounds(), [-1000.0, -1000.0, 1000.0, 1000.0]);
            game.save_game().unwrap();
        }
        assert_eq!(
            (saved(Dim::Overworld), saved(Dim::Nether), saved(Dim::End)),
            (false, false, true)
        );
    }

    /// `ServerLevel.getWorldBorder`: `/worldborder` in one level leaves the others' alone.
    #[test]
    #[ignore = "daily"]
    fn each_level_keeps_its_own_world_border() {
        let mut resources = None;
        let mut game = prepared_game(&mut resources);
        assert!(game.run_command("worldborder set 1000"));
        assert!(game.run_command("execute in minecraft:the_nether run worldborder set 100"));
        assert_eq!(game.dim, Dim::Overworld);
        assert_eq!(game.border.size(), 1000.0);
        let nether = game.levels.parked_border(Dim::Nether).unwrap();
        assert_eq!(nether.size(), 100.0);
    }

    /// `MinecraftServer.tickChildren` ticks every level, and `ServerLevel.tick` its border
    /// first: a border moving in an extra level while the player is in the Overworld reaches its
    /// size in the change's time, and its level is not closed for idling while it moves.
    #[test]
    #[ignore = "daily"]
    fn a_border_keeps_moving_in_a_level_nobody_is_in() {
        if isolated_level_case() {
            return;
        }
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home =
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("h20686");
        let world = home.join("saves/h20686");
        let _ = std::fs::remove_dir_all(&home);
        let mut resources = None;
        let mut game = open_game(&mut resources, &root, &home, &world);
        let extra = idle_level(&mut game, "idle:border");
        // One second: 20 server ticks.
        assert!(game.run_command("execute in idle:border run worldborder set 100 1s"));
        assert_eq!(game.dim, Dim::Overworld);
        assert_eq!(game.levels_to_tick(), [Dim::Overworld]);
        // The extra level is one tick short of its idle limit.
        game.levels.parked_mut(extra).unwrap().idle = IDLE_TICKS - 1;
        for tick in 1..=20 {
            game.tick_server(false).unwrap();
            let level = game
                .levels
                .parked
                .get(&extra)
                .unwrap_or_else(|| panic!("the extra level closed at tick {tick}"));
            assert!(
                tick == 20 || !level.closing,
                "the extra level began closing at tick {tick}, its border still moving"
            );
        }
        let level = game.levels.parked_border(extra).unwrap();
        assert_eq!((level.size(), level.remaining_ticks()), (100.0, 0));
        unload_extra(&mut game, extra);
    }

    /// `Game::find_portals` asks every tick whether a palette of the level's chunks may hold a
    /// portal (`PortalSections::any`). A level keeps its answers while another level ticks: its
    /// unchanged chunks' palettes are not read again, though the other level has chunks at the
    /// same x and z (a server ticks the Overworld and the Nether one after the other).
    #[test]
    #[ignore = "daily"]
    fn a_level_keeps_its_portal_palettes_while_another_ticks() {
        let mut resources = None;
        let mut game = prepared_game(&mut resources);
        let columns = |game: &mut Game| {
            for x in 0..4 {
                for z in 0..4 {
                    let chunk = horizon_client::chunk::Chunk::empty(x, z);
                    game.world.chunks.insert((x, z), Arc::new(chunk));
                }
            }
        };
        // Asked as `level_may_hold_portal` asks, counting the palette entries read.
        let reads = |game: &mut Game| {
            let mut reads = 0;
            game.portals.sections.any(&game.world.chunks, |_| {
                reads += 1;
                false
            });
            reads
        };
        columns(&mut game);
        assert!(reads(&mut game) > 0, "the first ask reads the palettes");
        game.enter_level(Dim::Nether).unwrap();
        columns(&mut game);
        reads(&mut game);
        game.enter_level(Dim::Overworld).unwrap();
        assert_eq!(
            reads(&mut game),
            0,
            "the Overworld's palettes were read again"
        );
    }

    /// A reload changes the tags and block data a resting stand's phases read, which its key
    /// does not cover: the stands of the levels not in place forget the key too.
    #[test]
    #[ignore = "daily"]
    fn a_reload_clears_the_rest_keys_of_stands_in_a_parked_level() {
        use horizon_client::entities::{ArmorStand, StandRestKey};
        let mut resources = None;
        let mut game = prepared_game(&mut resources);
        game.enter_level(Dim::Nether).unwrap();
        let mut stand = ArmorStand::new(1, horizon_core::geometry::Vec3::ZERO, 0.0);
        stand.rest = Some(StandRestKey {
            position: [0; 3],
            velocity: [0; 3],
            on_ground: true,
            fire_ticks: 0,
            health: 0,
            fall_distance: 0,
            gravity: 0,
            support: stand.support,
            flags: [false; 7],
            blocks: game.world.region_stamp([0; 3], [1; 3]).unwrap(),
            border: [0; 4],
        });
        game.armor_stands.push(stand);
        game.enter_level(Dim::Overworld).unwrap();
        let rest = |game: &Game| {
            game.levels.parked[&Dim::Nether]
                .armor_stands
                .iter()
                .map(|s| s.rest.is_some())
                .collect::<Vec<_>>()
        };
        assert_eq!(rest(&game), [true]);
        game.forget_stand_rests();
        assert_eq!(rest(&game), [false]);
    }

    /// Opening a world replaces the process-wide `Dim::all()` extras. Run each
    /// fixture with its own table so a concurrent world load cannot remove its
    /// level between the idle save and the first tick back.
    fn isolated_level_case() -> bool {
        crate::game::native_entity_refs::tests::run_fresh_cases(
            std::thread::current().name().unwrap(),
            "HORIZON_IDLE_LEVEL_CHILD",
            &["alone"],
        )
    }

    /// An extra level that can idle-close and whose generator also works after a reopen.
    fn idle_level(game: &mut Game<'_>, id: &str) -> Dim {
        let flat =
            mod_api::RuntimeLevel::new("minecraft:overworld", mod_api::RuntimeGenerator::Flat, 1);
        game.levels.runtime.queue_open("idle", id, flat).unwrap();
        game.apply_runtime_levels();
        Dim::extra(id).expect("extra level opened")
    }

    fn unload_extra(game: &mut Game<'_>, dim: Dim) {
        game.levels.runtime.queue_unload(dim.id()).unwrap();
        game.apply_runtime_levels();
        assert!(!game.runtime_level_is_open(dim.id()));
    }

    /// A guest leaves the Nether with work in flight. Its columns and proto
    /// chunks go away during pause, not the level or its mod state. Returning
    /// loads the saved edit and the only level closes are the final ones.
    #[test]
    #[ignore = "daily"]
    fn parked_built_ins_drain_during_pause_and_reopen_no_levels() {
        if isolated_level_case() {
            return;
        }
        use crate::game::view_pass::tests::host_a_viewer;
        use mod_api::{Hooks, LevelLoadEvent, LevelUnloadEvent, ModEntry, ServerHost};
        use std::sync::Mutex;

        struct Log(Arc<Mutex<Vec<(bool, String)>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Log {
            fn level_load(&self, _: &mut dyn ServerHost, event: &mut LevelLoadEvent<'_>) {
                self.0
                    .lock()
                    .unwrap()
                    .push((true, event.dimension.to_owned()));
            }
            fn level_unload(&self, _: &mut dyn ServerHost, event: &mut LevelUnloadEvent<'_>) {
                self.0
                    .lock()
                    .unwrap()
                    .push((false, event.dimension.to_owned()));
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("visit", Box::new(Log(events.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            let home = tempfile::tempdir().unwrap();
            let root =
                std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
            let mut resources = None;
            let mut game = open_game(
                &mut resources,
                &root,
                home.path(),
                &home.path().join("world"),
            );
            game.settings.render_distance = 2;
            let _rx = host_a_viewer(&mut game);
            let move_guest = |game: &mut Game<'_>, dim: Dim| {
                game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                    guest.dimension = dim.id().into();
                });
            };
            let visit = |game: &mut Game<'_>| {
                move_guest(game, Dim::Nether);
                let deadline = Instant::now() + Duration::from_secs(60);
                loop {
                    game.tick_server(false).unwrap();
                    assert_eq!(game.dim, Dim::Nether);
                    if game.streaming.is_lit(0, 0) {
                        break;
                    }
                    assert!(Instant::now() < deadline, "Nether did not stream");
                    game.streaming.wait(Duration::from_millis(5));
                }
            };
            visit(&mut game);
            let gold = game
                .pack
                .assets
                .registry
                .default_state("minecraft:gold_block")
                .unwrap();
            game.world.set(1, 70, 2, gold).unwrap();
            game.enter_level(Dim::End).unwrap();
            game.enter_level(Dim::Overworld).unwrap();
            move_guest(&mut game, Dim::Overworld);
            let before = game.world.game_time;
            for _ in 0..=300 {
                game.tick_server(true).unwrap();
            }
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                let nether = game.levels.parked.get_mut(&Dim::Nether).unwrap();
                if !nether.streaming.has_parked_work(&nether.world) {
                    break;
                }
                assert!(Instant::now() < deadline, "parked work did not drain");
                nether.streaming.wait(Duration::from_millis(5));
                game.tick_server(true).unwrap();
            }
            assert_eq!(game.world.game_time, before);
            let opened =
                [Dim::Overworld, Dim::Nether, Dim::End].map(|dim| (true, dim.id().to_owned()));
            assert_eq!(*events.lock().unwrap(), opened);
            for dim in [Dim::Nether, Dim::End] {
                let parked = &game.levels.parked[&dim];
                assert!(!parked.closing);
                assert!(parked.world.chunks.is_empty());
                let memory = parked.streaming.proto_census();
                assert_eq!((memory.protos, memory.light_views), (0, 0));
            }
            visit(&mut game);
            assert_eq!(game.world.block(1, 70, 2), gold);
            assert_eq!(*events.lock().unwrap(), opened);
            game.finish_server_save(false).unwrap();
            let closed =
                [Dim::Overworld, Dim::Nether, Dim::End].map(|dim| (false, dim.id().to_owned()));
            assert_eq!(*events.lock().unwrap(), [opened, closed].concat());
        });
    }

    /// `ChunkMap.tick` skips processUnloads with noSave: no save and no lost
    /// edits, even if the empty level stays parked beyond the old idle limit.
    #[test]
    #[ignore = "daily"]
    fn parked_built_ins_wait_for_save_on_before_unloading() {
        if isolated_level_case() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut resources = None;
        let (mut game, _alice, _bob) =
            commands::server_with_two_operators(dir.path(), &mut resources);
        game.settings.render_distance = 2;
        let lists = game.server_lists.clone().unwrap();
        assert!(crate::game::dedicated::set_auto_save(&lists, false));
        game.enter_level(Dim::Nether).unwrap();
        let key = (0, 0);
        let chunk = horizon_client::chunk::Chunk::with_layout(0, 0, game.world.shape.column());
        game.world.chunks.insert(key, Arc::new(chunk));
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(1, 70, 2, stone).unwrap();
        let save = game.save.clone();
        let _ = save
            .tables
            .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&game.pack.assets)));
        game.enter_level(Dim::Overworld).unwrap();
        for _ in 0..=300 {
            game.tick_server(true).unwrap();
        }
        save.flush().unwrap();
        assert!(save.raw_chunk(0, 0).is_none());
        assert_eq!(
            game.levels.parked[&Dim::Nether].world.block(1, 70, 2),
            stone
        );
        assert!(crate::game::dedicated::set_auto_save(&lists, true));
        for _ in 0..10 {
            game.tick_server(true).unwrap();
        }
        assert!(game.levels.parked[&Dim::Nether].world.chunks.is_empty());
        save.flush().unwrap();
        assert_eq!(
            load_saved_chunk(&game, &save, key).unwrap().block(1, 70, 2),
            stone
        );
    }

    #[test]
    #[ignore = "daily"]
    fn opting_out_releases_a_parked_farm_without_discarding_the_fake() {
        if isolated_level_case() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut resources = None;
        let (mut game, _alice, _bob) =
            commands::server_with_two_operators(dir.path(), &mut resources);
        game.enter_level(Dim::Nether).unwrap();
        let level = game.level(Dim::Nether.id()).unwrap();
        let bot = game.fake_player(level, 901, "farm").unwrap();
        let mut flags = mod_api::FakePlayerPresence::default();
        flags.chunk_tickets = true;
        let chunk = horizon_client::chunk::Chunk::with_layout(0, 0, game.world.shape.column());
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        game.player_set_fake_presence(bot, flags).unwrap();
        game.enter_level(Dim::Overworld).unwrap();
        assert!(game.levels_to_tick().contains(&Dim::Nether));
        assert_eq!(
            game.player_set_fake_presence(bot, Default::default()),
            Err(mod_api::ActionRefused::Stale)
        );
        game.enter_level(Dim::Nether).unwrap();
        assert_eq!(
            game.player_set_fake_presence(bot, Default::default()),
            Ok(flags)
        );
        game.enter_level(Dim::Overworld).unwrap();
        assert!(!game.levels_to_tick().contains(&Dim::Nether));
        for _ in 0..10 {
            game.tick_server(true).unwrap();
        }
        assert!(game.levels.parked[&Dim::Nether].world.chunks.is_empty());
        game.enter_level(Dim::Nether).unwrap();
        assert_eq!(game.fake_player(level, 901, "farm"), Some(bot));
    }

    #[test]
    #[ignore = "daily"]
    fn parked_built_ins_release_a_pregen_cancelled_in_another_level() {
        if isolated_level_case() {
            return;
        }
        use horizon_client::command::vanilla;
        let dir = tempfile::tempdir().unwrap();
        let mut resources = None;
        let (mut game, _alice, _bob) =
            commands::server_with_two_operators(dir.path(), &mut resources);
        vanilla::set_horizon_commands(true);
        let _ = horizon_pregen_runner::register();
        game.ui.dispatcher = crate::game::chat::SessionDispatcher(Arc::new(
            vanilla::session_dispatcher(&game.level.rule_registry, &game.level.enabled_features),
        ));
        game.enter_level(Dim::Nether).unwrap();
        let chunk = horizon_client::chunk::Chunk::with_layout(0, 0, game.world.shape.column());
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        assert!(game.run_command("pregen start 16 square 0 0"));
        game.tick_pregen();
        game.enter_level(Dim::Overworld).unwrap();
        assert!(game.levels_to_tick().contains(&Dim::Nether));
        assert!(game.run_command("pregen cancel"));
        for _ in 0..10 {
            game.tick_server(true).unwrap();
        }
        let parked = &game.levels.parked[&Dim::Nether];
        assert!(parked.world.chunks.is_empty());
        assert!(!parked.streaming.has_parked_work(&parked.world));
    }

    #[test]
    #[ignore = "daily"]
    fn parked_built_ins_expire_gateway_tickets_only_on_running_ticks() {
        if isolated_level_case() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut resources = None;
        let (mut game, _alice, _bob) =
            commands::server_with_two_operators(dir.path(), &mut resources);
        game.enter_level(Dim::End).unwrap();
        let key = (0, 0);
        game.end.tickets.push((key, 2));
        game.keep_gateway_destinations();
        game.enter_level(Dim::Overworld).unwrap();
        game.tick_server(true).unwrap();
        assert_eq!(game.levels.parked[&Dim::End].end_tickets, [(key, 1)]);
        assert_eq!(game.levels.parked[&Dim::End].end_areas, [key]);
        game.tick_server(false).unwrap();
        let parked = &game.levels.parked[&Dim::End];
        assert!(parked.end_tickets.is_empty());
        assert!(parked.end_areas.is_empty());
        assert!(!game.levels_to_tick().contains(&Dim::End));
    }

    /// `PrepareSpawnTask.Ready.keepAlive`'s ticket outlives the player's stay in the level: the
    /// 7x7 around its chunk stays streamed without ticking the level until
    /// it is gone (`TicketType.PLAYER_SPAWN`, 20 counted ticks).
    #[test]
    #[ignore = "daily"]
    fn a_player_spawn_ticket_streams_its_level_without_ticking_it() {
        if isolated_level_case() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut resources = None;
        let (mut game, _alice, _bob) =
            commands::server_with_two_operators(dir.path(), &mut resources);
        game.enter_level(Dim::Nether).unwrap();
        assert!(game.spawn_ticket_areas().is_empty());
        game.enter_level(Dim::Overworld).unwrap();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(1, |g| {
                g.dimension = Dim::Nether.id().into();
                g.placed = false;
            })
            .unwrap();
        game.keep_player_spawn_loaded(1);
        assert!(!game.player_spawn_ticket_holds(Dim::Nether));

        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(1, |g| g.placed = true)
            .unwrap();
        game.keep_player_spawn_loaded(1);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(1, |g| g.dimension = Dim::Overworld.id().into())
            .unwrap();
        assert!(game.needs_view_pass(Dim::Nether));
        assert!(!game.levels_to_tick().contains(&Dim::Nether));
        game.run_view_passes(&[Dim::Overworld], false).unwrap();
        assert_eq!(game.dim, Dim::Nether);
        assert_eq!(game.spawn_ticket_areas(), [((0, 0), 2)]);
        assert_eq!(game.tickets.loading_level(0, 0), 30);
        for _ in 0..20 {
            game.tickets.tick_portal(|_| true);
        }
        game.enter_level(Dim::Overworld).unwrap();
        assert!(game.needs_view_pass(Dim::Nether));
        assert!(!game.levels_to_tick().contains(&Dim::Nether));
        game.enter_level(Dim::Nether).unwrap();
        game.tickets.tick_portal(|_| true);
        assert!(game.spawn_ticket_areas().is_empty());
        game.enter_level(Dim::Overworld).unwrap();
        assert!(!game.levels_to_tick().contains(&Dim::Nether));
        assert!(!game.needs_view_pass(Dim::Nether));
    }

    /// A `PLAYER_SPAWN` ticket whose chunks cannot generate still counts its 20 ticks down, and
    /// lets its level go.
    #[test]
    #[ignore = "daily"]
    fn a_player_spawn_ticket_ends_when_its_chunks_fail_to_generate() {
        use horizon_client::streaming::{ChunkGenerator, Proto};

        struct Fails;
        impl ChunkGenerator for Fails {
            type Worker = ();
            fn worker(&self) {}
            fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
                Box::new(())
            }
            fn generated(&self, _: &Proto) -> bool {
                false
            }
            fn finish(&self, _: Proto) -> Chunk {
                unreachable!("no column was generated")
            }
        }

        if isolated_level_case() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut resources = None;
        let (mut game, _alice, _bob) =
            commands::server_with_two_operators(dir.path(), &mut resources);
        game.enter_level(Dim::Nether).unwrap();
        game.streaming = Streaming::new(std::sync::Arc::new(Fails), game.worker_context(), 1);
        game.tickets.add_player_spawn((100, 100));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut passes = 0;
        while game.needs_view_pass(Dim::Nether) {
            assert!(
                std::time::Instant::now() < deadline,
                "the ticket never ended"
            );
            game.run_view_passes(&[Dim::Overworld], true).unwrap();
            game.streaming.wait(std::time::Duration::from_millis(1));
            passes += 1;
        }
        assert!(passes > 20, "ended after {passes} passes");
        assert!(!game.world.chunks.contains_key(&(100, 100)));
    }

    #[test]
    #[ignore = "daily"]
    fn parked_built_ins_keep_dirty_chunks_when_the_save_is_refused() {
        if isolated_level_case() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut resources = None;
        let (mut game, _alice, _bob) =
            commands::server_with_two_operators(dir.path(), &mut resources);
        game.enter_level(Dim::Nether).unwrap();
        let key = (0, 0);
        for x in 0..=1 {
            let chunk = horizon_client::chunk::Chunk::with_layout(x, 0, game.world.shape.column());
            game.world.chunks.insert((x, 0), Arc::new(chunk));
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(1, 70, 2, stone).unwrap();
        let save = game.save.clone();
        let _ = save
            .tables
            .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&game.pack.assets)));

        // Fill the pack portion in one pass, then exhaust the last placeholder.
        let full = {
            let names: Vec<_> = (0..u16::MAX).map(|i| format!("test:b{i}")).collect();
            game.res.biomes().with_packs(
                names
                    .iter()
                    .map(|name| (name.as_str(), &serde_json::Value::Null)),
            )
        };
        full.saved_id("gone:last");
        full.saved_id("gone:overflow");
        assert!(full.ensure_saveable().is_err());
        let valid = game.world_biomes.replace(Arc::new(full));
        assert!(game.save_level(false).is_err());
        assert!(game.world.modified.contains(&key));

        game.enter_level(Dim::Overworld).unwrap();
        for _ in 0..10 {
            game.tick_server(true).unwrap();
        }
        let parked = &game.levels.parked[&Dim::Nether];
        assert_eq!(parked.world.block(1, 70, 2), stone);
        assert!(parked.world.modified.contains(&key));
        assert!(!parked.world.chunks.contains_key(&(1, 0)), "clean column");
        assert!(save.raw_chunk(0, 0).is_none());

        // The table itself is permanently exhausted. Supply the original
        // healthy table to exercise the retry, this time in the active pass.
        game.world_biomes = valid;
        game.enter_level(Dim::Nether).unwrap();
        for _ in 0..10 {
            game.update_world();
        }
        assert!(!game.world.chunks.contains_key(&key));
        assert!(!game.world.modified.contains(&key));
        save.flush().unwrap();
        assert_eq!(
            load_saved_chunk(&game, &save, key).unwrap().block(1, 70, 2),
            stone
        );
    }

    fn open_idle_world<'a>(
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
        name: &str,
        id: &str,
    ) -> (Game<'a>, std::path::PathBuf, Dim) {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join(name);
        // A new world each run: nothing is in its region files yet.
        let _ = std::fs::remove_dir_all(&home);
        let world = home.join(format!("saves/{name}"));
        let mut game = open_game(resources, &root, &home, &world);
        let extra = idle_level(&mut game, id);
        (game, world, extra)
    }

    // Queue the stone chunk's save and keep the replacement block for the later write.
    fn queue_stone_save(game: &mut Game<'_>, extra: Dim) -> horizon_world::registry::BlockStateId {
        game.enter_level(extra).unwrap();
        let _ = game
            .save
            .tables
            .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&game.pack.assets)));
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let gold = game
            .pack
            .assets
            .registry
            .default_state("minecraft:gold_block")
            .unwrap();
        let mut chunk = Chunk::with_layout(0, 0, game.world.shape.column());
        chunk.set(1, 70, 2, stone.0);
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        game.world.mark_dirty((0, 0));
        game.enter_level(Dim::Overworld).unwrap();
        game.levels.parked_mut(extra).unwrap().idle = IDLE_TICKS - 1;
        game.close_idle_levels().unwrap();
        assert!(
            game.levels.parked[&extra].closing,
            "the level is not on its way out"
        );
        gold
    }

    fn write_parked_chunk(
        game: &mut Game<'_>,
        extra: Dim,
        gold: horizon_world::registry::BlockStateId,
    ) {
        let changed = game
            .levels
            .parked_world_mut_of(extra.id())
            .expect("the parked level");
        let layout = changed.shape.column();
        let mut chunk = Chunk::with_layout(0, 0, layout);
        chunk.set(1, 70, 2, gold.0);
        changed.chunks.insert((0, 0), Arc::new(chunk));
        changed.mark_dirty((0, 0));
    }

    /// An idle close takes two passes: the one that reaches the idle limit only queues the
    /// level's save and does not wait for the disk, and the level leaves memory once that save
    /// is on it.
    #[test]
    #[ignore = "daily"]
    fn an_idle_close_keeps_the_level_until_its_save_is_on_disk() {
        if isolated_level_case() {
            return;
        }
        let mut resources = None;
        let (mut game, world, extra) =
            open_idle_world(&mut resources, "idle-level-close", "idle:close");
        // A chunk of the extra level that only this level holds, and that nothing has written.
        game.enter_level(extra).unwrap();
        // The tables a save writes the heightmaps and block ticks with: nothing has decoded a
        // chunk of this level yet, so the save would write the chunk without them and the read
        // below would not find the block it holds.
        let _ = game
            .save
            .tables
            .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&game.pack.assets)));
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let mut chunk = Chunk::with_layout(0, 0, game.world.shape.column());
        chunk.set(1, 70, 2, stone.0);
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        game.world.mark_dirty((0, 0));
        game.enter_level(Dim::Overworld).unwrap();
        // Nobody is in it, and its idle count is one pass short of the limit.
        game.levels.parked_mut(extra).unwrap().idle = IDLE_TICKS - 1;
        game.close_idle_levels().unwrap();
        let parked = game
            .levels
            .parked
            .get(&extra)
            .expect("the level left memory on the pass that reached its idle limit");
        assert!(parked.closing, "the level is not on its way out");
        assert!(
            parked.world.chunks.contains_key(&(0, 0)),
            "the level's chunk left memory before its save"
        );
        // With its save on disk, the next pass ends the close.
        game.levels.parked[&extra].save.flush().unwrap();
        game.close_idle_levels().unwrap();
        assert!(
            !game.levels.parked.contains_key(&extra),
            "the level whose save was on disk stayed in memory"
        );
        let save = SaveDir::new(dimension_dir(&world, extra.id()), LevelShape::OVERWORLD);
        let read_back = save
            .load(0, 0, game.pack.assets.registry, world_biomes!(game))
            .expect("the closed level's chunk is not in the region file");
        assert_eq!(
            read_back.block(1, 70, 2),
            stone,
            "the chunk on disk is not the one the level held"
        );
        unload_extra(&mut game, extra);
    }

    /// A ticket file that can't be written keeps its idle level open and the server running.
    #[test]
    #[ignore = "daily"]
    fn an_idle_level_whose_tickets_cannot_be_saved_stays_open() {
        if isolated_level_case() {
            return;
        }
        let mut resources = None;
        let (mut game, world, extra) =
            open_idle_world(&mut resources, "idle-level-tickets", "idle:tickets");
        // A folder in the file's place can be neither read nor set aside.
        let file = horizon_client::save::dimension_dir(&world, extra.id())
            .join("data/horizon/mod_chunk_tickets.dat");
        std::fs::create_dir_all(&file).unwrap();
        game.levels.parked_mut(extra).unwrap().idle = IDLE_TICKS - 1;
        game.close_idle_levels().unwrap();
        let parked = &game.levels.parked[&extra];
        assert!(!parked.closing && parked.idle == 0);
        // Once the file can be written, the level closes.
        std::fs::remove_dir(&file).unwrap();
        game.levels.parked_mut(extra).unwrap().idle = IDLE_TICKS - 1;
        game.close_idle_levels().unwrap();
        assert!(game.levels.parked[&extra].closing);
        unload_extra(&mut game, extra);
    }

    /// A level whose close is queued is saved and closed in two passes, and something can still
    /// reach it in between: a mod's raid, a forced chunk, another level's save hook. Such a
    /// write cancels the close, so the level is not dropped with the save of the first pass, and
    /// the write is saved when the level is saved again.
    #[test]
    #[ignore = "daily"]
    fn a_write_while_an_idle_close_waits_keeps_the_level_for_its_save() {
        if isolated_level_case() {
            return;
        }
        let mut resources = None;
        let (mut game, world, extra) =
            open_idle_world(&mut resources, "idle-close-write", "idle:write");
        let gold = queue_stone_save(&mut game, extra);
        // What a mod's handle does: a change through the level's world, without entering it.
        write_parked_chunk(&mut game, extra, gold);
        assert!(
            !game.levels.parked[&extra].closing,
            "a write did not cancel the queued close"
        );
        // The pass that finds the first save done must not drop the level it was changed in.
        game.levels.parked[&extra].save.flush().unwrap();
        game.close_idle_levels().unwrap();
        assert!(
            game.levels.parked.contains_key(&extra),
            "the level was dropped with a write of its own unsaved"
        );
        // Saved again, and closed with it: the write is in the region file.
        game.close_parked_level(extra).unwrap();
        let save = SaveDir::new(dimension_dir(&world, extra.id()), LevelShape::OVERWORLD);
        let read_back = save
            .load(0, 0, game.pack.assets.registry, world_biomes!(game))
            .expect("the closed level's chunk is not in the region file");
        assert_eq!(
            read_back.block(1, 70, 2),
            gold,
            "the write that cancelled the close was not saved"
        );
        unload_extra(&mut game, extra);
    }

    #[test]
    #[ignore = "daily"]
    fn rejected_terrain_keeps_the_level_parked_until_repaired() {
        use horizon_core::nbt::Tag;
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join("rejected-close");
        let world = home.join("saves/rejected-close");
        let mut resources = None;
        let mut game = open_game(&mut resources, &root, &home, &world);
        game.enter_level(Dim::Nether).unwrap();
        let registry = game.pack.assets.registry;
        let gold = registry.default_state("minecraft:gold_block").unwrap();
        for x in [0, 1] {
            let mut chunk = Chunk::with_layout(x, 0, game.world.shape.column());
            chunk.set(1, 70, 2, gold.0);
            if x == 1 {
                Arc::make_mut(chunk.saved.get_or_insert_default())
                    .root
                    .insert("example:bad".into(), Tag::End);
            }
            game.world.chunks.insert((x, 0), Arc::new(chunk));
            game.world.mark_dirty((x, 0));
        }
        game.enter_level(Dim::Overworld).unwrap();
        game.begin_closing_parked_level(Dim::Nether).unwrap();
        game.levels.parked[&Dim::Nether].save.flush().unwrap();
        let error = game.finish_closing_parked_level(Dim::Nether).unwrap_err();
        assert!(error.to_string().contains("region record 1,0"), "{error}");
        assert!(!game.levels.parked[&Dim::Nether].closing);
        let error = game.close_parked_level(Dim::Nether).unwrap_err();
        assert!(error.to_string().contains("region record 1,0"), "{error}");
        assert_eq!(game.dim, Dim::Overworld);
        let parked = game.levels.parked_world_mut_of(Dim::Nether.id()).unwrap();
        assert!(parked.modified.iter().any(|key| *key == (1, 0)));
        assert!(!parked.modified.iter().any(|key| *key == (0, 0)));
        Arc::make_mut(parked.chunks.get_mut(&(1, 0)).unwrap()).saved = None;
        game.close_parked_level(Dim::Nether).unwrap();
        assert!(!game.levels.parked.contains_key(&Dim::Nether));
        let save = SaveDir::new(
            horizon_client::save::dimension_dir(&world, Dim::Nether.id()),
            horizon_client::save::LevelShape::NETHER,
        );
        for x in [0, 1] {
            let chunk = save.load(x, 0, registry, world_biomes!(game)).unwrap();
            assert_eq!(chunk.block(1, 70, 2), gold);
        }
    }

    /// The same write can arrive inside the closing pass itself: the pass lists the levels to
    /// drop before it saves the others (`close_idle_levels`), and a save hook of one of those
    /// others can still write to a listed level through a parked accessor. The finish the pass
    /// then runs for the level must see the cancelled close and leave the level parked, and
    /// the write goes with the level's next save, not with the one already on disk.
    #[test]
    #[ignore = "daily"]
    fn a_write_after_a_close_is_listed_keeps_the_level() {
        if isolated_level_case() {
            return;
        }
        let mut resources = None;
        let (mut game, world, extra) =
            open_idle_world(&mut resources, "idle-close-listed", "idle:listed");
        let gold = queue_stone_save(&mut game, extra);
        game.levels.parked[&extra].save.flush().unwrap();
        // The pass has the level in its drop list now, and another level's save hook writes to
        // it through its parked world before the pass reaches the drop.
        write_parked_chunk(&mut game, extra, gold);
        assert!(
            !game.levels.parked[&extra].closing,
            "a write did not cancel the queued close"
        );
        // What the pass does with its listing, made by hand: the finish must not drop the
        // level whose close the write cancelled.
        game.finish_closing_parked_level(extra).unwrap();
        assert!(
            game.levels.parked.contains_key(&extra),
            "the level was dropped with a write of its own unsaved"
        );
        // Closed for good, the write is in the region file.
        game.close_parked_level(extra).unwrap();
        let save = SaveDir::new(dimension_dir(&world, extra.id()), LevelShape::OVERWORLD);
        let read_back = save
            .load(0, 0, game.pack.assets.registry, world_biomes!(game))
            .expect("the closed level's chunk is not in the region file");
        assert_eq!(
            read_back.block(1, 70, 2),
            gold,
            "the write that cancelled the close was not saved"
        );
        unload_extra(&mut game, extra);
    }

    /// The same, for a ticket rather than a chunk: a level a ticket came to is in use, and the
    /// pass that would drop it after its queued save must leave it open.
    #[test]
    #[ignore = "daily"]
    fn a_ticket_while_an_idle_close_waits_keeps_the_level() {
        if isolated_level_case() {
            return;
        }
        let mut resources = None;
        let (mut game, _world, extra) =
            open_idle_world(&mut resources, "idle-close-ticket", "idle:ticket");
        game.enter_level(extra).unwrap();
        game.enter_level(Dim::Overworld).unwrap();
        game.levels.parked_mut(extra).unwrap().idle = IDLE_TICKS - 1;
        game.close_idle_levels().unwrap();
        assert!(
            game.levels.parked[&extra].closing,
            "the level is not on its way out"
        );
        // A forced chunk, as another level's save hook leaves one (the ticket alone: the load is
        // left to the streaming that owns it).
        assert!(
            game.levels
                .parked_streaming_of_mut(extra.id())
                .expect("the parked level's streaming")
                .set_forced(0, 0, true),
            "the level's chunk is not forced"
        );
        game.levels.parked[&extra].save.flush().unwrap();
        game.close_idle_levels().unwrap();
        assert!(
            game.levels.parked.contains_key(&extra),
            "the level holding a ticket was dropped"
        );
        assert!(
            !game.levels.parked[&extra].closing,
            "the close is still queued for a level in use"
        );
        unload_extra(&mut game, extra);
    }

    struct LogCapture;
    static LOGGED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    impl log::Log for LogCapture {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, record: &log::Record) {
            LOGGED.lock().unwrap().push(record.args().to_string());
        }
        fn flush(&self) {}
    }

    /// 300 slow ticks in ten seconds log no Horizon slow-tick line, and the ring holds the last 256.
    #[test]
    #[ignore = "daily"]
    fn slow_ticks_enter_the_ring_and_not_the_log() {
        use crate::game::{Audio, Options, Progress, Settings, load_resources};
        use horizon_client::server_perf::{ServerPerf, TickDetail, WorldCounts};
        log::set_logger(&LogCapture).expect("no other logger in this test run");
        log::set_max_level(log::LevelFilter::Info);
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        options.spikes = Some(0.0);
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.build_registries();
        let mut perf = ServerPerf::new(0.0, 0.0);
        for i in 0..300 {
            let mut detail = None;
            let started = Instant::now();
            game.tick_server_spans(false, |timing| {
                detail = Some(TickDetail {
                    cpu_ms: timing.cpu_ms,
                    spans: timing.raw,
                });
            })
            .unwrap();
            let wall_ms = started.elapsed().as_secs_f32() * 1000.0;
            perf.tick(
                f64::from(i) / 30.0,
                wall_ms,
                detail,
                WorldCounts::default,
                Vec::new,
            );
        }
        let kept: Vec<u64> = perf.slow_records().map(|r| r.counter).collect();
        assert_eq!(kept, (45..=300).collect::<Vec<u64>>());
        let logged = LOGGED.lock().unwrap();
        assert!(
            logged.iter().all(|line| !line.contains("slow tick")),
            "{logged:?}"
        );
    }

    /// A game on a scratch world folder, the way `dedicated.rs` opens one
    /// (`load_world` with an absolute folder).
    fn open_game<'a>(
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
        root: &std::path::Path,
        home: &std::path::Path,
        world: &std::path::Path,
    ) -> Game<'a> {
        open_game_limited(resources, root, home, world, None)
    }

    /// Nobody enters the Nether after restart. Its chunk must already be
    /// resident when the server delivers the first level tick to the mod.
    #[test]
    #[ignore = "daily"]
    fn saved_tickets_tick_the_nether_after_restart() {
        use mod_api::{
            Hooks, HostSide, LevelLoadEvent, LevelTickPostEvent, ModEntry, Registrar, ServerHost,
        };
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        const CASE: &str = "HORIZON_TICKET_RESTART";
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            std::thread::current().name().unwrap(),
            CASE,
            &["forceload", "controller"],
        ) {
            return;
        }
        struct Probe {
            hold_once: AtomicBool,
            ticks: Arc<AtomicUsize>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for Probe {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                r.register_ticket_controller("anchor", false);
            }
            fn level_load(&self, host: &mut dyn ServerHost, event: &mut LevelLoadEvent<'_>) {
                if event.dimension == Dim::Nether.id()
                    && self.hold_once.swap(false, Ordering::SeqCst)
                {
                    let level = host.level(event.dimension).unwrap();
                    let chunk = level.chunk_ref(host, [0, 0]).unwrap();
                    let controller = mod_api::TicketController::from_id("probe:anchor").unwrap();
                    assert!(chunk.set_mod_forced(
                        host,
                        controller,
                        mod_api::TicketOwner::Block([8, 64, 8]),
                        true,
                        false,
                    ));
                }
            }
            fn level_tick_post(&self, host: HostSide, event: &mut LevelTickPostEvent) {
                if let HostSide::Server(host) = host
                    && event.level.dimension_id() == Dim::Nether.id()
                    && host.chunk(event.level, [0, 0]).is_some()
                {
                    self.ticks.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
        let case = std::env::var(CASE).unwrap();
        let ticks = Arc::new(AtomicUsize::new(0));
        let probe = Probe {
            hold_once: AtomicBool::new(case == "controller"),
            ticks: ticks.clone(),
        };
        let mods = vec![ModEntry::new("probe", Box::new(probe))].into();
        mod_platform::testing::with_mods(mods, || {
            let home = tempfile::tempdir().unwrap();
            let world = home.path().join("world");
            let root =
                std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
            {
                let mut resources = None;
                let mut game = open_game(&mut resources, &root, home.path(), &world);
                game.native_lifecycle
                    .begin_open(mod_api::Authority::IntegratedServer);
                game.tick_world(true).unwrap();
                if case == "controller" {
                    game.enter_level(Dim::Nether).unwrap();
                    assert!(game.streaming.mod_tickets().holds((0, 0)));
                    game.enter_level(Dim::Overworld).unwrap();
                } else {
                    assert!(
                        game.run_command("execute in minecraft:the_nether run forceload add 8 8")
                    );
                }
                game.save_game().unwrap();
            }
            let mut resources = None;
            let mut game = open_game(&mut resources, &root, home.path(), &world);
            game.native_lifecycle
                .begin_open(mod_api::Authority::IntegratedServer);
            assert_eq!(game.dim, Dim::Overworld);
            let nether = &game.levels.parked[&Dim::Nether];
            assert_eq!(
                nether.streaming.commanded().contains(&(0, 0)),
                case == "forceload"
            );
            assert_eq!(
                nether.streaming.mod_tickets().holds((0, 0)),
                case == "controller"
            );
            game.prepare_levels().unwrap();
            ticks.store(0, Ordering::SeqCst);
            for _ in 0..3 {
                game.tick_server(false).unwrap();
            }
            let count = ticks.load(Ordering::SeqCst);
            eprintln!(
                "{case}: restarted in Overworld, Nether (0,0) loaded on {count}/3 server ticks"
            );
            assert_eq!(count, 3);
        });
    }

    /// `open_game` with the dedicated server's `max-world-size` set before the world loads.
    fn open_game_limited<'a>(
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
        root: &std::path::Path,
        home: &std::path::Path,
        world: &std::path::Path,
        max_world_size: Option<i32>,
    ) -> Game<'a> {
        use crate::game::{Audio, Options, Progress, Settings, load_resources};
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
            Vec::new(),
            None,
            root,
            &settings,
            Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        // The game keeps a reference to its resources for the whole test.
        let resources = resources.insert(loaded.resources);
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.to_path_buf();
        options.game_dir = Some(home.to_path_buf());
        // A fixed name: no generated horizon-player.txt in the working directory.
        options.player_name = Some("H260".into());
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.to_path_buf(),
            )),
            None,
        )
        .unwrap();
        game.build_registries();
        game.set_allow_commands(true);
        if let Some(limit) = max_world_size {
            game.levels.set_absolute_max_size(limit);
        }
        let folder = world.to_string_lossy().into_owned();
        game.load_world(
            crate::game::world_loading::WorldRequest::new(
                &folder,
                Some("h260"),
                Some(260),
                true,
                None,
                std::sync::Arc::new(crate::game::api_values::game_rule_registry()),
            )
            .unwrap(),
        )
        .unwrap();
        game
    }

    /// `RedstoneTorchBlock`'s `lit` at `p` in `world`.
    fn torch_lit(game: &Game<'_>, world: &World, p: [i32; 3]) -> bool {
        let behaviours = game.res.behaviours();
        behaviours
            .table
            .bool(world.block(p[0], p[1], p[2]), behaviours.props.lit)
    }

    /// `LevelChunkTicks.schedule` for the tick that turns the torch at `p` off,
    /// due at `trigger_tick` (`RedstoneTorchBlock`'s own is two ticks off, so
    /// the deadline is given before the torch is placed: a block keeps the
    /// first tick it holds).
    fn schedule_torch_tick(
        game: &mut Game<'_>,
        p: [i32; 3],
        trigger_tick: i64,
    ) -> horizon_core::ticks::ScheduleResult {
        use horizon_core::{position::BlockPos, ticks::TickPriority};
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:redstone_torch")
            .expect("a redstone torch");
        let block = game.res.behaviours().block(state);
        let now = game.world.game_time;
        game.block_ticks.schedule_block(
            now,
            BlockPos::new(p[0], p[1], p[2]),
            block,
            (trigger_tick - now) as i32,
            TickPriority::Normal,
        )
    }

    #[test]
    #[ignore = "daily"]
    fn vanished_staff_stream_both_centers_without_running_the_world() {
        use horizon_client::{lan::guest::SPECTATOR, ticket_levels::FULL};
        use mod_api::{PermissionNode, PermissionValueType};

        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.settings.render_distance = 2;
            game.settings.simulation_distance = 2;
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(13, |g| g.placed = false).unwrap();
            hub.update_guest(12, |g| {
                g.game_mode = 0;
                g.view_center = Some((50, 0));
            })
            .unwrap();
            let node = PermissionNode::new("staff-tools.vanish.see", PermissionValueType::Boolean);
            hub.set_node_hidden(12, Some(node));
            game.load_ticking_neighbourhood(0, 0);
            let torch = [8, 64, 8];
            let registry = game.pack.assets.registry;
            for (y, name) in [
                (63, "minecraft:redstone_block"),
                (64, "minecraft:redstone_torch"),
            ] {
                game.world
                    .set(8, y, 8, registry.default_state(name).unwrap())
                    .unwrap();
            }
            game.world
                .chunks
                .mutate_chunk((0, 0), |chunk| Arc::make_mut(chunk).lit = true)
                .unwrap();
            let due = game.world.game_time;
            schedule_torch_tick(game, torch, due);
            game.update_chunk_tickets();
            game.tick_scheduled().unwrap();
            assert!(torch_lit(game, &game.world, torch));
            assert_eq!(queued_deadline(game, (0, 0), torch), Some(due));
            for x in [0, 50] {
                assert_eq!(game.tickets.loading_level(x, 0), FULL);
                assert!(!game.tickets.levels().block_ticking(x, 0));
                assert!(!game.tickets.levels().random_ticking(x, 0));
                assert!(!game.entity_ticking_area()(x * 16, 0));
            }

            // An active player overlapping the observer releases the due tick immediately.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| g.placed = true)
                .unwrap();
            game.update_chunk_tickets();
            game.tick_scheduled().unwrap();
            assert!(!torch_lit(game, &game.world, torch));
            assert!(game.tickets.levels().entity_ticking(0, 0));
            assert!(!game.tickets.levels().entity_ticking(50, 0));

            // Moving away still streams the new view with normal spectator generation disabled.
            assert!(
                game.ui
                    .rules
                    .set_string("spectators_generate_chunks", "false")
            );
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(13, |g| g.game_mode = SPECTATOR).unwrap();
            hub.update_guest(12, |g| {
                g.game_mode = SPECTATOR;
                g.accept_move([-160.0, 64.0, 5.0]);
            })
            .unwrap();
            game.update_chunk_tickets();
            game.lan_update_streaming();
            assert!(game.streaming.extra.contains(&((-10, 0), 3)));
            assert!(game.streaming.extra.contains(&((50, 0), 3)));
            assert!(!game.streaming.extra.contains(&((0, 0), 3)));
            assert_eq!(game.tickets.loading_level(-10, 0), FULL);
            assert!(!game.tickets.levels().entity_ticking(-10, 0));
            assert!(!game.tickets.levels().block_ticking(0, 0));

            game.streaming.set_forced(-10, 0, true);
            game.tickets.add_portal((50, 0));
            game.update_chunk_tickets();
            assert!(game.tickets.levels().entity_ticking(-10, 0));
            assert!(game.tickets.levels().entity_ticking(50, 0));
        });
    }

    /// The game time the block tick at `p` in chunk `key` waits for.
    fn queued_deadline(game: &Game<'_>, key: (i32, i32), p: [i32; 3]) -> Option<i64> {
        let at = horizon_core::position::BlockPos::new(p[0], p[1], p[2]);
        game.block_ticks
            .blocks
            .chunk(horizon_core::position::ChunkPos::new(key.0, key.1))
            .and_then(|ticks| {
                ticks
                    .queued()
                    .iter()
                    .find(|t| t.pos == at)
                    .map(|t| t.trigger_tick)
            })
    }

    /// A chunk as the level's own folder holds it, read the way its workers read one (the tables
    /// that name `block_ticks` go in first, as `save::Persistent::load` does).
    fn load_saved_chunk(
        game: &Game<'_>,
        save: &horizon_client::save::SaveDir,
        key: (i32, i32),
    ) -> Option<horizon_client::chunk::Chunk> {
        let _ = save
            .tables
            .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&game.pack.assets)));
        save.load(key.0, key.1, game.pack.assets.registry, world_biomes!(game))
    }

    /// The block ticks a saved chunk holds, with the delays it was written with.
    fn saved_block_ticks(
        game: &Game<'_>,
        save: &horizon_client::save::SaveDir,
        key: (i32, i32),
    ) -> Vec<(horizon_core::position::BlockPos, i32)> {
        load_saved_chunk(game, save, key)
            .and_then(|chunk| {
                chunk
                    .saved
                    .as_deref()
                    .map(|saved| saved.block_ticks.iter().map(|t| (t.pos, t.delay)).collect())
            })
            .unwrap_or_default()
    }

    /// A level closed for being idle (300 ticks of `close_idle_levels`) comes
    /// back with the scheduled block ticks its chunks were saved with, each at
    /// its own deadline: the tick already due when the level was saved runs on
    /// the first tick after the reopen, and the one still ahead runs at its own
    /// game time, not one shifted by the ticks the level spent closed.
    ///
    /// The chunk saves a tick as `triggerTick - gameTime`
    /// (`LevelChunk.getTicksForSerialization`) and `startTickingChunk` unpacks
    /// it at `gameTime + delay`, so the clock the level comes back at is what
    /// the deadlines are read against - every level shares the server's
    /// (`enter_level`).
    #[test]
    #[ignore = "daily"]
    fn a_closed_idle_levels_scheduled_ticks_come_back_at_their_deadlines() {
        if isolated_level_case() {
            return;
        }
        use horizon_core::{position::ChunkPos, ticks::ScheduleResult};
        // Two standing torches on the power that turns them off: one tick is
        // already past when the level is saved, one is 400 ticks out.
        const DUE: [i32; 3] = [2, 64, 2];
        const AHEAD: [i32; 3] = [6, 64, 6];
        const TORCHES: [[i32; 3]; 2] = [DUE, AHEAD];
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home =
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("h18238");
        let world = home.join("saves/h18238");
        // A new world each run: the last run's levels are long closed.
        let _ = std::fs::remove_dir_all(&home);
        let mut resources = None;
        let mut game = open_game(&mut resources, &root, &home, &world);
        let extra = idle_level(&mut game, "idle:ticks");
        game.enter_level(extra).unwrap();
        // The tables a save writes `block_ticks` and the heightmaps with are the
        // streaming's: its chunk source (`save::Persistent::load`) installs them
        // on the first saved chunk it decodes, which the hand-made chunk below
        // stands in for.
        let _ = game
            .save
            .tables
            .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&game.pack.assets)));
        // Its chunk (0, 0), made resident by hand as the streaming does, with
        // the tick container the scheduler needs before it takes a tick.
        let key = (0, 0);
        let mut chunk = horizon_client::chunk::Chunk::empty(key.0, key.1);
        chunk.lit = true;
        game.world.chunks.insert(key, Arc::new(chunk));
        let _ = game
            .block_ticks
            .add_empty_chunk(ChunkPos::new(key.0, key.1));
        for torch in TORCHES {
            // A redstone block under a standing torch is the signal that makes
            // its tick turn it off.
            assert!(game.run_command(&format!(
                "setblock {} {} {} minecraft:redstone_block",
                torch[0],
                torch[1] - 1,
                torch[2]
            )));
        }
        // The deadlines go in first: placing a lit torch on a signal schedules
        // the torch's own tick two ticks out, and a block keeps the first tick
        // it is given.
        let due = game.world.game_time + 40;
        let ahead = due + 360;
        assert_eq!(
            schedule_torch_tick(&mut game, DUE, due),
            ScheduleResult::Added
        );
        assert_eq!(
            schedule_torch_tick(&mut game, AHEAD, ahead),
            ScheduleResult::Added
        );
        for torch in TORCHES {
            assert!(game.run_command(&format!(
                "setblock {} {} {} minecraft:redstone_torch",
                torch[0], torch[1], torch[2]
            )));
            assert!(torch_lit(&game, &game.world, torch), "lit when placed");
        }
        assert_eq!(
            queued_deadline(&game, key, DUE),
            Some(due),
            "the torch kept the deadline it was given"
        );
        assert_eq!(queued_deadline(&game, key, AHEAD), Some(ahead));
        // The save writes a chunk it was told changed: these are unsaved.
        assert!(game.world.modified.contains(&key), "the chunk is unsaved");
        // Back in the Overworld: the extra level is parked with both ticks.
        let left = game.world.game_time;
        game.enter_level(Dim::Overworld).unwrap();
        // `close_idle_levels` closes a level left alone for 300 ticks
        // (`IDLE_TICKS`): the count is written out here, as the expectation it
        // is for the test. The chunk's ticket from the last `setblock` holds the
        // level for one tick before the count starts.
        const LEFT_ALONE: i64 = 1 + 300;
        for tick in 0..LEFT_ALONE {
            game.tick_server(false).unwrap();
            if tick == LEFT_ALONE / 2 {
                let parked = game
                    .levels
                    .parked
                    .get(&extra)
                    .expect("parked until it is idle");
                assert!(
                    torch_lit(&game, &parked.world, DUE),
                    "a parked level is not ticked: the due tick waits"
                );
            }
        }
        let closed_at = game.world.game_time;
        assert_eq!(closed_at, left + LEFT_ALONE, "one pass per tick");
        let closing = &game.levels.parked[&extra];
        assert!(closing.closing, "the 300th idle pass queues the save");
        closing.save.flush().unwrap();
        game.close_idle_levels().unwrap();
        assert!(
            !game.levels.parked.contains_key(&extra),
            "closed for being idle"
        );
        // What the close wrote, read from the level's own folder before the
        // level is opened again: the levels' deadlines are these.
        let extra_save = horizon_client::save::SaveDir::new(
            horizon_client::save::dimension_dir(&game.world_root, extra.id()),
            game.level_shapes.get(extra.id()),
        );
        let written = saved_block_ticks(&game, &extra_save, key);
        // The reopen: the level is built again from its save, and its chunk is
        // read back the way the level's workers read one.
        game.enter_level(extra).unwrap();
        let reopened_at = game.world.game_time;
        let mut chunk = load_saved_chunk(&game, &game.save, key).expect("the closed level's chunk");
        let saved = saved_block_ticks(&game, &game.save, key);
        let delay_of = |p: [i32; 3]| {
            let at = horizon_core::position::BlockPos::new(p[0], p[1], p[2]);
            saved.iter().find(|(pos, _)| *pos == at).map(|(_, d)| *d)
        };
        assert!(
            delay_of(DUE).is_some() && delay_of(AHEAD).is_some(),
            "the closed level kept both ticks: written {written:?}, read back {saved:?}, \
             closed at {closed_at}, reopened at {reopened_at}"
        );
        // Resident again, with the neighbours a ticking chunk needs, and the
        // ticket that makes the level tick it.
        chunk.lit = true;
        for dx in -1..=1 {
            for dz in -1..=1 {
                if (dx, dz) != (0, 0) {
                    let at = (key.0 + dx, key.1 + dz);
                    game.world.chunks.insert(
                        at,
                        Arc::new(horizon_client::chunk::Chunk::empty(at.0, at.1)),
                    );
                }
            }
        }
        game.world.chunks.insert(key, Arc::new(chunk));
        assert!(
            game.streaming.set_forced(key.0, key.1, true),
            "the level's chunk loads again"
        );
        // The first tick back: the due tick's deadline is behind the clock the
        // level came back at, so it runs here and not on a later tick.
        game.tick_server(false).unwrap();
        assert_eq!(game.dim, extra, "the reopened level has the only ticket");
        assert!(
            !torch_lit(&game, &game.world, DUE),
            "the due tick ran on the first tick back: clock {}, its deadline {due}, closed at \
             {closed_at}, reopened at {reopened_at}, written {written:?}, read back {saved:?}",
            game.world.game_time
        );
        assert!(
            torch_lit(&game, &game.world, AHEAD),
            "the tick ahead waits for its own game time: clock {}, its deadline {ahead}, closed \
             at {closed_at}, reopened at {reopened_at}, written {written:?}, read back {saved:?}",
            game.world.game_time
        );
        // It runs at the game time it was due at, however many ticks the level
        // spent closed.
        while game.world.game_time < ahead {
            game.tick_server(false).unwrap();
            if game.world.game_time < ahead {
                assert!(
                    torch_lit(&game, &game.world, AHEAD),
                    "not before its deadline: {} < {ahead}, reopened at {reopened_at}, written \
                     {written:?}, read back {saved:?}",
                    game.world.game_time
                );
            }
        }
        assert_eq!(game.world.game_time, ahead, "the deadline's own game time");
        assert!(
            !torch_lit(&game, &game.world, AHEAD),
            "the tick ahead ran at its deadline: written {written:?}, read back {saved:?}"
        );
        unload_extra(&mut game, extra);
    }

    fn copy_old_world(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().flatten() {
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_old_world(&entry.path(), &target);
            } else if entry.file_name() != "session.lock" {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// Expected values from the official 26.3 dedicated server restarted on the
    /// same world: each level's `world_border` SavedData is read when the level
    /// is made, so the Overworld's saved border is in place for the first
    /// command, and a first `/worldborder set` is not overwritten later.
    #[test]
    #[ignore = "daily"]
    fn a_reopened_world_has_each_levels_saved_border_from_the_start() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("h260");
        let world = home.join("saves/h260");
        // A new world each run: a border saved by the last one would already be 50.
        let _ = std::fs::remove_dir_all(&home);
        {
            let mut resources = None;
            let mut game = open_game(&mut resources, &root, &home, &world);
            // A server ticks before it saves.
            game.tick_world(true).unwrap();
            assert!(game.run_command("worldborder set 50"));
            assert!(game.run_command("execute in minecraft:the_nether run worldborder set 100"));
            game.save_game().unwrap();
        }
        let mut resources = None;
        let mut game = open_game(&mut resources, &root, &home, &world);
        let mut failures = Vec::new();
        if game.border.size() != 50.0 {
            failures.push(format!("in place after the open: {}", game.border.size()));
        }
        assert!(game.run_command("worldborder set 70"));
        game.tick_world(true).unwrap();
        assert!(game.run_command("execute in minecraft:the_nether run worldborder get"));
        assert!(game.run_command("execute in minecraft:the_end run worldborder get"));
        assert_eq!(game.dim, Dim::Overworld);
        let sizes = (
            game.border.size(),
            game.levels.parked_border(Dim::Nether).map(|b| b.size()),
            game.levels.parked_border(Dim::End).map(|b| b.size()),
        );
        if sizes != (70.0, Some(100.0), Some(59_999_968.0)) {
            failures.push(format!("after the first set and a tick: {sizes:?}"));
        }
        assert!(failures.is_empty(), "reopened borders: {failures:#?}");
    }

    /// Added controls (H260, after the baseline): a new world, and a read and a
    /// set before the first tick that survive a tick, a save and another reopen.
    #[test]
    #[ignore = "daily"]
    fn reopened_borders_keep_through_a_tick_and_a_save_and_a_new_world_has_defaults() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join("h260-controls");
        // A new world each run, as the first open expects.
        let _ = std::fs::remove_dir_all(&home);
        let world = home.join("saves/h260");
        let sizes = |game: &mut Game<'_>| {
            assert!(game.run_command("execute in minecraft:overworld run worldborder get"));
            assert!(game.run_command("execute in minecraft:the_nether run worldborder get"));
            assert!(game.run_command("execute in minecraft:the_end run worldborder get"));
            let parked = |d| game.levels.parked_border(d).map(|b| b.size());
            let size = |d: Dim| {
                if game.dim == d {
                    Some(game.border.size())
                } else {
                    parked(d)
                }
            };
            (size(Dim::Overworld), size(Dim::Nether), size(Dim::End))
        };
        const DEFAULT: f64 = 59_999_968.0;
        let mut failures = Vec::new();
        {
            let mut resources = None;
            let mut game = open_game(&mut resources, &root, &home, &world);
            // A new world: every level at the default.
            if game.border.size() != DEFAULT {
                failures.push(format!("new world in place: {}", game.border.size()));
            }
            game.tick_world(true).unwrap();
            let got = sizes(&mut game);
            if got != (Some(DEFAULT), Some(DEFAULT), Some(DEFAULT)) {
                failures.push(format!("new world: {got:?}"));
            }
            assert!(game.run_command("worldborder set 50"));
            assert!(game.run_command("execute in minecraft:the_nether run worldborder set 100"));
            game.save_game().unwrap();
        }
        {
            let mut resources = None;
            let mut game = open_game(&mut resources, &root, &home, &world);
            // Before the first tick: the read, then the set.
            if game.border.size() != 50.0 {
                failures.push(format!("first read before a tick: {}", game.border.size()));
            }
            assert!(game.run_command("worldborder set 70"));
            if game.border.size() != 70.0 {
                failures.push(format!("first set before a tick: {}", game.border.size()));
            }
            game.tick_world(true).unwrap();
            let got = sizes(&mut game);
            if got != (Some(70.0), Some(100.0), Some(DEFAULT)) {
                failures.push(format!("after a tick: {got:?}"));
            }
            game.save_game().unwrap();
        }
        {
            let mut resources = None;
            let mut game = open_game(&mut resources, &root, &home, &world);
            let got = sizes(&mut game);
            if got != (Some(70.0), Some(100.0), Some(DEFAULT)) {
                failures.push(format!("after the save and another reopen: {got:?}"));
            }
            // Back to the default (#20634): the Overworld's saved file is rewritten with it.
            assert!(game.run_command("worldborder set 59999968"));
            game.tick_world(true).unwrap();
            game.save_game().unwrap();
        }
        {
            let mut resources = None;
            let mut game = open_game(&mut resources, &root, &home, &world);
            let got = sizes(&mut game);
            if got != (Some(DEFAULT), Some(100.0), Some(DEFAULT)) {
                failures.push(format!(
                    "after a reset to the default and a reopen: {got:?}"
                ));
            }
        }
        assert!(failures.is_empty(), "reopened borders: {failures:#?}");
    }

    fn generate_neighbour(game: &mut Game<'_>) {
        // The world's level.dat has cheats off: the open read it after open_game's setting.
        game.set_allow_commands(true);
        assert!(game.run_command("forceload add 208 0 239 15"));
        // As the dedicated server's loop: a tick, then the chunk streaming.
        for _ in 0..2000 {
            game.tick_world(true).unwrap();
            game.update_world();
            std::thread::sleep(std::time::Duration::from_millis(10));
            if game.run_command_quietly("execute if loaded 215 64 8") {
                return;
            }
        }
        panic!("the new chunk (13, 0) was not generated");
    }

    /// `ImposterProtoChunk(…, false)`: a new chunk's features read a full
    /// neighbour but their ordinary `setBlockState` writes do not change it,
    /// while `BulkSectionAccess` (ores) writes its sections. Expected values
    /// from the official 26.3 server on the constructed 1.20.4 world
    /// (`H077_OLD_WORLD`: full old chunks, their partial ring removed), where
    /// chunks 13..14 at z 0 generate next to the full chunk (12, -1).
    #[test]
    #[ignore = "needs HORIZON_TEST_RESOURCES, a scratch HORIZON_HOME and the constructed H077_OLD_WORLD"]
    fn features_write_a_full_neighbour_only_through_its_sections() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("h078");
        let world = home.join("saves/h078");
        let source = std::path::PathBuf::from(std::env::var_os("H077_OLD_WORLD").unwrap());
        copy_old_world(&source, &world);
        let mut resources = None;
        let mut game = open_game(&mut resources, &root, &home, &world);
        generate_neighbour(&mut game);
        game.save_game().unwrap();
        let mut failures = Vec::new();
        for (p, want) in [
            // A spruce tree and a mushroom of the new chunks: ordinary writes.
            ([207, 68, -10], "minecraft:air"),
            ([207, 69, -6], "minecraft:air"),
            ([202, 69, -5], "minecraft:air"),
            // A gold ore blob: section writes.
            ([207, -32, -12], "minecraft:deepslate_gold_ore"),
        ] {
            let got = game.block_name(p);
            if &*got != want {
                failures.push(format!("{p:?}: {got}, expected {want}"));
            }
        }
        assert!(
            failures.is_empty(),
            "the full chunk (12, -1): {failures:#?}"
        );
    }

    /// `BlendingData.pack` of an old chunk whose border columns a new chunk's
    /// generation calculated (`getOrUpdateBlendingData`), as the official 26.3
    /// server saves it: a constructed 1.20.4 world (full old chunks, their
    /// partial ring removed, `H077_OLD_WORLD`) where chunk (13, 0) is new.
    #[test]
    #[ignore = "needs HORIZON_TEST_RESOURCES, a scratch HORIZON_HOME and the constructed H077_OLD_WORLD"]
    fn an_old_chunk_saves_the_heights_its_new_neighbour_calculated() {
        use horizon_core::nbt::Tag;
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("h077");
        let world = home.join("saves/h077");
        let source = std::path::PathBuf::from(std::env::var_os("H077_OLD_WORLD").unwrap());
        copy_old_world(&source, &world);
        {
            let mut resources = None;
            let mut game = open_game(&mut resources, &root, &home, &world);
            generate_neighbour(&mut game);
            game.save_game().unwrap();
        }
        let save = horizon_client::save::SaveDir::new(
            horizon_client::save::dimension_dir(&world, "minecraft:overworld"),
            horizon_client::chunk::LevelShape::OVERWORLD,
        );
        let blending = |x, z| {
            save.raw_chunk(x, z)
                .and_then(|r| r.tag.get("blending_data").cloned())
        };
        let heights = |tag: &Tag| match tag.get("heights") {
            Some(Tag::List(list)) => Some(
                list.iter()
                    .map(|v| match v {
                        Tag::Float(bits) => *bits,
                        other => panic!("height {other:?}"),
                    })
                    .collect::<Vec<u32>>(),
            ),
            _ => None,
        };
        let sections = |tag: &Tag| {
            (
                tag.get("min_section").cloned(),
                tag.get("max_section").cloned(),
            )
        };
        let mut failures = Vec::new();
        let mut want = vec![f32::MAX.to_bits(); 12];
        want.extend([70.0f32, 70.0, 69.0, 68.0].map(f32::to_bits));
        match blending(12, 0) {
            Some(tag) => {
                if heights(&tag) != Some(want.clone()) {
                    failures.push(format!("(12, 0) heights {:?}", heights(&tag)));
                }
                if sections(&tag) != (Some(Tag::Int(-4)), Some(Tag::Int(20))) {
                    failures.push(format!("(12, 0) sections {:?}", sections(&tag)));
                }
            }
            None => failures.push("(12, 0) has no blending_data".into()),
        }
        // No calculation reached these: the compound stays, without heights.
        for (x, z) in [(11, 0), (0, 0)] {
            match blending(x, z) {
                Some(tag) => {
                    if heights(&tag).is_some()
                        || sections(&tag) != (Some(Tag::Int(-4)), Some(Tag::Int(20)))
                    {
                        failures.push(format!("({x}, {z}) {tag:?}"));
                    }
                }
                None => failures.push(format!("({x}, {z}) has no blending_data")),
            }
        }
        assert!(failures.is_empty(), "saved blending data: {failures:#?}");
    }

    /// Added control (H077, after the baseline): the exact cache state the save
    /// reads. After the generation of (13, 0), the Overworld folder's lookup
    /// holds the calculated data of the edge chunk (12, 0), with the official
    /// server's heights; an old neighbour without new sides holds no height,
    /// and a far chunk no entry.
    #[test]
    #[ignore = "needs HORIZON_TEST_RESOURCES, a scratch HORIZON_HOME and the constructed H077_OLD_WORLD"]
    fn the_overworld_cache_holds_the_edge_chunks_calculated_heights() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home =
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("h077-cache");
        let world = home.join("saves/h077");
        let source = std::path::PathBuf::from(std::env::var_os("H077_OLD_WORLD").unwrap());
        copy_old_world(&source, &world);
        let mut resources = None;
        let mut game = open_game(&mut resources, &root, &home, &world);
        generate_neighbour(&mut game);
        assert_eq!(game.dim, Dim::Overworld);
        let mut want = vec![f32::MAX.to_bits(); 12];
        want.extend([70.0f32, 70.0, 69.0, 68.0].map(f32::to_bits));
        let edge = game
            .save
            .calculated_blending(12, 0)
            .expect("(12, 0) was calculated");
        let (min, max, heights) = edge.pack();
        assert_eq!((min, max), (-4, 20));
        assert_eq!(heights.map(|h| h.map(f32::to_bits).to_vec()), Some(want));
        // (11, 0) borders no new chunk: the generation's calculation adds no height
        // to it (it may have an entry), so it packs without heights, as vanilla's.
        let inner = game.save.calculated_blending(11, 0);
        assert!(
            inner.as_ref().is_none_or(|data| data.pack().2.is_none()),
            "{inner:?}"
        );
        // (0, 0) is far from the new chunks: nothing calculated it.
        assert!(game.save.calculated_blending(0, 0).is_none());
    }
}

#[cfg(test)]
mod request_save_tests {
    use super::{Dim, Levels};

    #[test]
    #[ignore = "daily"]
    fn requested_save_waits_without_consuming_the_queue_while_lifted() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.levels.request_save(Dim::Overworld);
            let pass = game.dropped.lift();
            game.run_requested_saves();
            assert_eq!(game.levels.requested_saves, [Dim::Overworld]);
            drop(pass);
            game.run_requested_saves();
            assert!(game.levels.requested_saves.is_empty());
        });
    }

    /// A level asked for twice is queued once, and clearing the levels drops the queue.
    #[test]
    fn a_level_asked_for_twice_is_saved_once() {
        let mut levels = Levels::default();
        levels.request_save(Dim::Nether);
        levels.request_save(Dim::Nether);
        levels.request_save(Dim::End);
        assert_eq!(levels.requested_saves, [Dim::Nether, Dim::End]);
        levels.clear();
        assert!(levels.requested_saves.is_empty());
    }
}
