//! Regions: the parts of a level that tick on threads of their own.
//!
//! A level is cut into sections of `4×4` chunks. A section is *ticking* when a chunk in it ticks (or a player
//! stands in it) and a *view* section when it is only inside a player's view distance. Ticking sections
//! [`MERGE_RADIUS`] sections apart or closer are one region; a view section is one region with the sections it
//! touches. A region owns its sections and a ring of one section around each ticking one, so two regions' chunks
//! never meet and a region's ticks find the chunks next to theirs.
//!
//! [`Regions`] decides which region owns what when a level is first split. The rest of the module ticks them
//! (`[regions]`, off by default): a level with players in two or more separate areas is split, and each
//! region's chunks, entities, block entities and players are lent to a pooled region game (`region_pool.rs`)
//! that ticks them on a thread of its own, its players' packets included.
//!
//! A region then keeps its part of the level. Who owns each section is in a [`SectionMap`]
//! (`region_map.rs`) that every region thread reads and claims from. At the end of its own tick a region works
//! out the area its players and ticking chunks need: a region whose sections fall into separate groups splits
//! itself ([`Game::split_off_groups`], the new region takes a spare game from [`Spares`]), and a region that
//! comes within the merge radius of another is merged with it at the next tick boundary, one absorbing the other
//! ([`Game::absorb_region`]). Nothing in play brings a region home to the server's game: closing the world and the
//! exit save land every region ([`Game::land_residents`]). A region has a streamer of its own
//! ([`Streaming::fork`]) that loads, generates, lights and unloads the chunks of the sections it owns on its own
//! thread, with its jobs on the pool every streamer shares, and the server's streamer keeps to the chunks no region
//! owns ([`SetShared::server_owns`]).
//!
//! Each region ticks on its own schedule (`region_cell.rs`): its own tick count, a 50 ms budget, and a slow region
//! falls behind alone. The server's thread never waits for one: at each of its ticks it reads what the regions
//! reported (the night skip's sleep counts, `/tps`' numbers, the players they hold), leaves work for their next
//! ticks, and takes home only the games that are between two ticks. A region whose tick panics or hangs is let go
//! alone by the watchdog ([`Game::let_region_go`]).
#[path = "regions/animations.rs"]
mod animations;
#[cfg(test)]
#[path = "regions/block_contact_tests.rs"]
mod block_contact_tests;
#[cfg(test)]
#[path = "regions/commands_once_tests.rs"]
mod commands_once_tests;
#[path = "regions/handover.rs"]
mod handover;
#[cfg(test)]
#[path = "regions/idle_kick_tests.rs"]
mod idle_kick_tests;
#[path = "regions/layout.rs"]
mod layout;
#[cfg(test)]
#[path = "regions/legacy_combat_tests.rs"]
mod legacy_combat_tests;
#[path = "regions/lifecycle.rs"]
mod lifecycle;
#[cfg(test)]
#[path = "regions/ownership_tests.rs"]
mod ownership_tests;
#[path = "regions/partition.rs"]
mod partition;
#[cfg(test)]
#[path = "regions/portal_ticket_tests.rs"]
mod portal_ticket_tests;
#[path = "regions/scheduler.rs"]
mod scheduler;
#[path = "regions/settings.rs"]
mod settings;
#[path = "regions/slots.rs"]
mod slots;
#[path = "regions/spares.rs"]
mod spares;
#[cfg(test)]
#[path = "regions/tests.rs"]
pub(super) mod tests;
#[path = "regions/topology.rs"]
mod topology;
#[path = "regions/transfer.rs"]
mod transfer;
#[path = "regions/worker_tick.rs"]
mod worker_tick;

use self::layout::LAST_WRITES;
pub(super) use self::layout::{MERGE_RADIUS, Regions, SECTION_SHIFT, SPLIT_SLACK};
#[cfg(test)]
use self::partition::split_list;
pub(super) use self::partition::{Lending, RegionPart, Route};
use self::partition::{array_chunk, fx_split, is_chunk_owned_elsewhere};
pub(super) use self::scheduler::region_threads_on;
pub(super) use self::settings::region_is_spent;
#[cfg(test)]
use self::settings::{ID_BLOCK, refill_id_block};
use self::settings::{MAX_SPARES, SHRINK_SLACK};
use self::slots::MISSED_LOOKS;
pub(in crate::game) use self::slots::SetShared;
pub(super) use self::slots::{
    AwayPlayer, AwayStatus, Born, RegionLink, Report, ResidentSet, Seen, Slot,
};
pub(super) use self::spares::Spares;
pub(in crate::game) use self::spares::drain_reaper;
#[cfg(test)]
use self::spares::drop_off_thread;
use self::topology::{chunks_of, hand_portal_tickets, sync_region_forced};
#[cfg(test)]
use self::topology::{forced_footprint_dropped, paused_border_sections, take_sleep};
use self::transfer::Transfer;
use super::region_cell::{RegionCell, Watch};
use super::region_map::{Area, Claim, Kind, RegionId, Section, SectionMap};
use super::region_profile::{SplitLaps, Step};
use super::{Dim, Game, Mob, Resources};
use horizon_client::Result;
use horizon_client::join_seq::{JoinList, Joined, ResidentList};
use horizon_client::streaming::{Own, Tenure};
use horizon_client::ticket_levels::PortalTicket;
use horizon_core::fast_hash::{FxHashMap, FxHashSet};
use horizon_core::position::ChunkPos;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// A region's game moves to a thread of its own: `Game` has to be `Send` (checked when this compiles).
const _: fn() = || {
    fn send<T: Send>() {}
    send::<Game<'static>>();
};

/// What a game keeps for ticking by regions: whether it is a region's game, its handle on the resources that
/// outlives the server's borrow, the end of its block of entity ids, and the games made for regions and kept.
#[derive(Default)]
pub(super) struct RegionState {
    /// This game is a region's: it has no level, players or connections of its own, they are lent in for a tick.
    pub worker: bool,
    /// The entity passes this game takes on its region's thread: what its own save waits for
    /// (`Game::admit_entity_save` on its thread), whatever the other regions hold meanwhile.
    pub(super) pass_owner: horizon_client::join_seq::visibility::PassOwner,
    /// The saves the server asked of its regions, and a region's own part in them (region_saves.rs).
    pub(super) saves: super::region_saves::SaveRounds,
    /// The resources as a region game holds them, made once and kept for the server's life.
    static_res: Option<&'static Arc<Resources>>,
    /// The end of the block of entity ids this game hands out (a region game's, [`Game::refill_entity_ids`]).
    pub entity_id_end: u32,
    /// The server's shared counter the blocks of entity ids come from.
    pub entity_pool: Option<Arc<AtomicU32>>,
    /// Region games made and not in use: the server's thread stocks them, region threads take one to split off a
    /// region of their own.
    pub spares: Arc<Spares>,
    /// The ids of the regions made so far, shared by every region ([`RegionId`]).
    pub(super) ids: Arc<AtomicU64>,
    /// Region games being made on threads of their own (making one reads files and builds a whole game: a stall
    /// of seconds on the server's thread), taken in once made.
    factory: Vec<std::sync::mpsc::Receiver<std::result::Result<Box<Game<'static>>, String>>>,
    /// Each level's resident regions: their games keep their parts of the level and their players.
    pub resident: std::collections::HashMap<Dim, ResidentSet>,
    /// A region game's: set when the watchdog lets its region go, after which it writes nothing
    /// ([`Game::region_abandoned`]).
    pub(super) abandoned: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// How many entities the level held (here and in resident regions) when the save began, before the regions
    /// landed: [`Game::save_entities`] warns when it then writes none.
    pub(super) entities_before_save: Option<usize>,
    /// Until when regions that are let go wait for their last writes: one wait for all let go in one pass.
    last_writes_by: Option<std::time::Instant>,
    /// What native mods sent to players who are away in a region (a clientbound packet, whether it is for a
    /// Horizon client only): delivered to the region's player before its next tick.
    pub(super) away_out: Vec<(u128, horizon_protocol::packets::play::Clientbound, bool)>,
    /// Where the server thread's tick time goes while regions are resident.
    pub(super) prof: super::region_profile::TickProfile,
    /// A region game's own part: where it stands among its level's regions.
    pub(super) link: Option<RegionLink>,
    /// The sections this region game owns, as it last claimed them in the level's [`SectionMap`].
    pub(super) area: Area,
    /// What the area was worked out from last (players' places, ticking chunks), so a tick where nothing moved
    /// skips the work.
    pub(super) topology_seen: Option<u64>,
    /// The task queues and hand-offs every game of the server shares (game/runtime/region_tasks.rs).
    pub(super) tasks: Arc<super::region_tasks::Tasks>,
    /// What this game asked other regions and waits for, by the player asked about.
    pub(super) questions: HashMap<u128, super::region_tasks::Question>,
    /// The command now running may be held for an answer ([`Game::defer_command`]).
    pub(super) deferrable: bool,
    /// The command that just ran asked for an answer and is held.
    pub(super) command_deferred: bool,
    /// A player came to or left this region game during its tick (a hand-off): the server's thread is told its
    /// connections.
    pub(super) conns_dirty: bool,
    /// A region's: the chunks it keeps loaded for joins the server's game is waiting to place.
    pub(super) join_load: Vec<(i32, i32)>,
    /// The server's: chunks of waiting joins' areas that their region holds loaded and lit.
    pub(super) join_ready: FxHashSet<(i32, i32)>,
    /// The server's: chunks waiting joins need that their region could not generate.
    pub(super) join_failed: FxHashSet<(i32, i32)>,
    /// The tick a command run again first ran in, while it is.
    pub(super) deferred_since: Option<u64>,
    /// Who typed the command this game now runs for another region (game/administration/commands/
    /// region_scatter.rs): the source it takes its name, permission and position from.
    pub(super) remote_source: Option<super::commands::region_scatter::RemoteSource>,
    /// The numbers of the last commands this game ran for other regions, so one it is handed twice (a region
    /// merged into it) runs once.
    pub(super) ran_scatters: std::collections::VecDeque<u64>,
    /// What the command now running here sent to other regions, and how many answers it is owed: taken by the
    /// code that ran it (a player's command, the console), which holds the command for them.
    pub(super) scatter_rx: Vec<(
        std::sync::mpsc::Receiver<super::region_tasks::Outcome>,
        usize,
    )>,
    /// The commands that wait for every game's candidates for a selector that picks a few (`@n`, `limit=`,
    /// `sort=`), a filter the shared roster cannot check, or an `execute if` test (region_scatter.rs, `ask_picks`).
    pub(super) picks: Vec<super::commands::region_scatter::PendingPick>,
    /// The command now running here gave its work to another game whole (`route_out`): what it did here is not
    /// what it did, and the sender is told what that game answers.
    pub(super) routed_away: bool,
    /// The console's command that also ran in other regions: their channels and the console's own outcome, until
    /// the code that ran it holds the command for them ([`Game::hold_console_scatter`]).
    pub(super) console_scattered: Option<(
        Vec<(
            std::sync::mpsc::Receiver<super::region_tasks::Outcome>,
            usize,
        )>,
        super::region_tasks::Outcome,
    )>,
    /// The global tick every game of the server shares: the snapshots a region reads, the messages it sends
    /// (game/runtime/global_tick.rs).
    pub(super) global: Arc<super::global_tick::GlobalTick>,
    /// What only the global tick keeps: the censuses it was sent and the changes it applied. The server's own
    /// game holds it.
    pub(super) gstate: super::global_tick::GlobalState,
    /// This region's changes to the level that the snapshot does not hold yet, by their message number.
    pub(super) unacked: Vec<(u64, super::global_tick::Change)>,
    /// Messages this region sent that change the level.
    pub(super) change_seq: u64,
    /// The server tick of the snapshot this region read last, and the level data it took from it.
    pub(super) global_seen: Option<u64>,
    pub(super) level_seen: Option<Arc<horizon_client::save::Level>>,
    /// What vanilla's mob caps counted in this game's own chunks in its last spawning pass: spawnable chunks and
    /// mobs per category, sent to the global tick as a census.
    pub(super) last_caps: Option<(i32, [i32; 8])>,
    /// Entities crossing between this game's region and the others (game/runtime/region_entities.rs).
    pub(super) crossing: super::region_entities::Crossing,
    /// Sections this region gave up and still holds chunks of: it owns them in the map until its streamer has
    /// unloaded (and saved) them, so no other game loads a chunk and its entities while this one still holds
    /// them. Its streamer keeps none of their chunks.
    pub(super) leaving: Arc<std::sync::RwLock<FxHashSet<super::region_map::Section>>>,
    /// The scoreboard, boss bars and storage as this region read them and the changes it sent, or the global
    /// tick's record of what it took in (global_scores.rs).
    pub(super) scores: super::global_scores::RegionScores,
    /// The ops, bans and whitelist as this game last checked its players against them (region_players.rs).
    pub(super) lists_seen: u64,
    pub(super) reconciling_lists: bool,
    /// Every open dimension's world border as last synced from the server (for cross-dimension
    /// lookups on a region worker, whose `levels.parked` is empty).
    pub(super) dim_borders: FxHashMap<Dim, horizon_client::worldborder::WorldBorder>,
}
