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
    creaking::CreakingState, dragon, fireworks, lightning, minecarts, ominous_item_spawner,
    persist, raids::Raiding, sculk::SculkState, tnt, trident,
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
    pub(super) portals: super::nether_portal::LevelPortals,
    gateways: super::end::GatewayTravel,
    /// `TickScratch::sensing_sections`, `TickScratch::dripleaf_sections` and
    /// `End::gateway_sections` of this level.
    sensing_sections: horizon_client::portal_sections::PortalSections,
    dripleaf_sections: horizon_client::portal_sections::PortalSections,
    gateway_sections: horizon_client::portal_sections::PortalSections,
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
    block_activity: super::BlockActivity,
    pub(super) mobs: horizon_client::join_seq::JoinList<Mob>,
    /// The entity ids of the level's fence knots (`knot_ids`).
    knot_ids: HashMap<[i32; 3], u32>,
    knots: horizon_client::join_seq::JoinList<super::leads::Knot>,
    projectiles: horizon_client::join_seq::JoinList<horizon_client::projectiles::Projectile, false>,
    dropped: horizon_client::join_seq::JoinList<ItemEntity>,
    orbs: horizon_client::join_seq::JoinList<ExperienceOrb>,
    orb_grid: crate::game::item_entities::OrbGrid,
    persist: persist::EntityMemory,
    outbox: super::LevelOutbox,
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
    /// The section answers of a parked level are stale after a resource reload.
    pub(super) fn invalidate_sections(&mut self) {
        self.portals.invalidate_sections();
        self.sensing_sections.clear();
        self.dripleaf_sections.clear();
        self.gateway_sections.clear();
    }
    /// [`Game::trim_room`] for a level that is not in place.
    pub(super) fn trim_room(&mut self) {
        let level = self;
        trim_entity_lists!(level, projectiles, knots, general);
        level.block_ticks.trim();
        level.world.block_entities.trim();
        level.random_tick_sections.trim();
        level.portals.trim();
        level.sensing_sections.trim();
        level.dripleaf_sections.trim();
        level.gateway_sections.trim();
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

include!("levels/residency.rs");
include!("levels/parked_access.rs");
include!("levels/lifecycle.rs");
include!("levels/ticking.rs");
include!("levels/idle_close.rs");

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::{
        chunk::Chunk,
        save::{LevelShape, dimension_dir},
    };

    include!("levels/tests_state.rs");
    include!("levels/tests_idle.rs");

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
