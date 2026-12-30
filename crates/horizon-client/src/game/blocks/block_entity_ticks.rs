//! `Level.tickBlockEntities` for the block entities ticked together here
//! (hoppers, crafters, jukeboxes, beacons, creaking hearts, spawners, trial
//! spawners, vaults, beehives, furnaces and potent sulfur): only those whose state has a
//! ticker, in vanilla's list order (`horizon_client::block_entities`), in
//! chunks that tick blocks. Sculk, brewing stands and pistons tick in their
//! own passes.
use super::Game;
use crate::game::published_loops::{Attributed, LoopFlow, LoopMod};
use horizon_client::join_seq::{JoinList, ListStamp};
use horizon_client::{
    Result,
    block_entities::{Pos, Ticking},
    block_entity_anim::Ticker,
    containers::{BlockEntity, FurnaceKind, HOPPER_SLOTS},
    fast_hash::FxHashSet,
    furnace::{Cooked, FurnaceCooking},
};
use horizon_core::position::BlockPos;
use horizon_gameplay::block_entity_ticks::{block_ticking_at, ticker_name};
use horizon_world::registry::BlockStateId;

/// What `block_entities.tick` is visiting: the kinds its dispatch ticks, read once per entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TickedKind {
    /// `HopperBlockEntity` (its transfer state is `Game::hoppers[pos]`).
    Hopper,
    /// `CrafterBlockEntity`.
    Crafter,
    /// `JukeboxBlockEntity`, while it holds a record.
    Jukebox,
    /// `BeaconBlockEntity`.
    Beacon,
    /// `CreakingHeartBlockEntity`.
    CreakingHeart,
    /// `SpawnerBlockEntity`.
    Spawner,
    /// `TrialSpawnerBlockEntity`.
    TrialSpawner,
    /// `VaultBlockEntity`.
    Vault,
    /// `BeehiveBlockEntity` (beehives and bee nests).
    Beehive,
    /// `AbstractFurnaceBlockEntity` (furnaces, blast furnaces, smokers).
    Furnace,
    /// `BrewingStandBlockEntity`.
    BrewingStand,
    /// `DaylightDetectorBlockEntity`.
    DaylightDetector,
    /// `TheEndGatewayBlockEntity`.
    EndGateway,
    /// `CampfireBlockEntity`.
    Campfire,
    /// A mod's ticking block entity.
    Mod,
    /// `PotentSulfurBlockEntity`.
    PotentSulfur,
}

impl TickedKind {
    /// What `block_entities.tick` ticks `entity` as; `None` for a block entity it does not tick.
    #[inline(always)]
    fn of(entity: &BlockEntity) -> Option<Self> {
        Some(match entity {
            BlockEntity::Chest(items) if items.len() == HOPPER_SLOTS => Self::Hopper,
            BlockEntity::Crafter(_) => Self::Crafter,
            BlockEntity::Jukebox(_) => Self::Jukebox,
            BlockEntity::Beacon(_) => Self::Beacon,
            BlockEntity::CreakingHeart(_) => Self::CreakingHeart,
            BlockEntity::Spawner(_) => Self::Spawner,
            BlockEntity::TrialSpawner(_) => Self::TrialSpawner,
            BlockEntity::Vault(_) => Self::Vault,
            BlockEntity::Beehive(_) => Self::Beehive,
            BlockEntity::Furnace(_) => Self::Furnace,
            BlockEntity::Brewing(_) => Self::BrewingStand,
            BlockEntity::DaylightDetector => Self::DaylightDetector,
            BlockEntity::EndGateway(_) => Self::EndGateway,
            BlockEntity::Campfire(_) => Self::Campfire,
            BlockEntity::Mod(_) => Self::Mod,
            BlockEntity::PotentSulfur(_) => Self::PotentSulfur,
            _ => return None,
        })
    }
    /// [`Self::of`], with a mod's block entity's type: its numeric wire ID, kept on the entity
    /// since it was made (`ModBlockEntity::numeric_id`).
    #[inline(always)]
    fn with_type(entity: &BlockEntity) -> Option<(Self, Option<u32>)> {
        let kind = Self::of(entity)?;
        let mod_type = match entity {
            BlockEntity::Mod(entity) => entity.numeric_id(),
            _ => None,
        };
        Some((kind, mod_type))
    }
}

/// The block entity `block_entities.tick` is visiting, as a slot gets it: the loop's own state,
/// lent under the loop's `&mut self` for one call. Pinned to this build like a mixin's target.
#[allow(
    dead_code,
    reason = "read by `[[native.loop]]` helpers, compiled in a mod build"
)]
pub(crate) struct BlockEntityTick<'g, 'a> {
    /// The game the loop runs on: the level being ticked, `hoppers`, everything the loop has.
    pub(crate) game: &'g mut Game<'a>,
    /// The block entity's position.
    pub(crate) pos: Pos,
    /// What it is, from the block entity the dispatch is about to tick.
    pub(crate) kind: TickedKind,
    /// A mod's block entity's type, as a numeric wire ID; read through [`OwnBlockEntities`].
    mod_type: Option<u32>,
}

#[allow(
    dead_code,
    reason = "read by `[[native.loop]]` helpers, compiled in a mod build"
)]
impl BlockEntityTick<'_, '_> {
    /// The visited block entity.
    pub(crate) fn block_entity(&mut self) -> Option<&mut BlockEntity> {
        self.game.world.block_entities.get_mut(&self.pos)
    }
}

/// A mod's own block entity types, for a slot of `block_entities.tick` to pick out its mod's block
/// entities (book: Published loops). Made from the types' ids; the first [`Self::contains`]
/// resolves them once into a flag for each numeric wire ID. A mod block entity carries its own
/// type's numeric wire ID from when it was made, whatever block it stands on, so each visit after
/// that reads one flag: no string work, no hashing, no allocation. A mod with no slot never makes
/// one.
///
/// Both the flags and the entities' IDs assume the block entity type table is frozen for the
/// process (`block_entity_types::install` refuses a change; a new table needs a restart), and so are
/// the block states the types were made valid on; nothing here reads a block state.
#[allow(
    dead_code,
    reason = "read by `[[native.loop]]` helpers, compiled in a mod build"
)]
pub(crate) struct OwnBlockEntities {
    /// The types' ids, as the mod registered them (`mymod:machine`).
    ids: &'static [&'static str],
    /// By numeric wire ID, whether the type is one of `ids`; `None` until a visit finds the game's
    /// type table.
    by_numeric_id: Option<Box<[bool]>>,
}

#[allow(
    dead_code,
    reason = "read by `[[native.loop]]` helpers, compiled in a mod build"
)]
impl OwnBlockEntities {
    /// The block entity types `ids`, such as `&["mymod:machine"]`; resolved on the first visit,
    /// which logs a warning for each id the game has no block entity type of. Such an id matches
    /// nothing.
    pub(crate) const fn new(ids: &'static [&'static str]) -> Self {
        Self {
            ids,
            by_numeric_id: None,
        }
    }
    /// Whether the visited block entity is a mod's of one of these types. Before the type table is
    /// installed nothing is resolved or kept, and a later visit resolves.
    #[inline]
    pub(crate) fn contains(&mut self, tick: &BlockEntityTick<'_, '_>) -> bool {
        let Some(mod_type) = tick.mod_type else {
            return false;
        };
        if self.by_numeric_id.is_none() {
            self.by_numeric_id = Self::resolve(self.ids);
        }
        self.by_numeric_id
            .as_ref()
            .and_then(|by_numeric_id| by_numeric_id.get(mod_type as usize))
            .copied()
            .unwrap_or(false)
    }
    /// For each numeric wire ID, whether it names one of `ids`; `None` while the game has no type
    /// table, or an empty one.
    #[cold]
    fn resolve(ids: &[&str]) -> Option<Box<[bool]>> {
        let types = horizon_client::block_entity_types::current()?;
        if types.numeric_id_bound() == 0 {
            return None;
        }
        let mut by_numeric_id = vec![false; types.numeric_id_bound()];
        for id in ids {
            match types.numeric_id(id) {
                Some(numeric_id) => by_numeric_id[numeric_id as usize] = true,
                None => log::warn!(
                    "Published loop block_entities.tick: OwnBlockEntities names `{id}`, which is no \
                     registered block entity type; it matches nothing"
                ),
            }
        }
        Some(by_numeric_id.into())
    }
}

/// A `[[native.loop]]` slot of `block_entities.tick` (book: Published loops). The loop visits the
/// block entities in vanilla's order, only those in block-ticking chunks, inside the border, live and
/// not asleep, and asks each slot about each. Pinned to this build like a mixin's target: its
/// signatures and the cursor may change in any build.
///
/// The slots get the whole game, so they can change the block entities. The pass visits the list
/// it took when it started: one a slot adds joins the list for the next pass, as one placed by a
/// tick does, and one it removes (or replaces) later in the list is passed over when the loop gets
/// there, as one removed by an earlier tick is. For the visited one, see [`Self::before`].
pub(crate) trait BlockEntityTickSlot {
    /// Whether [`Self::before`] may change the visited block entity, so the loop checks it again
    /// after a [`LoopFlow::Continue`]. False only for `()`, the game's own loop, whose `before`
    /// does nothing, so it has no check; a mod's slot always has it.
    const RECHECK: bool = true;
    /// Just before the visited block entity ticks. [`LoopFlow::Skip`] leaves it out this tick;
    /// [`LoopFlow::Stop`] ends the pass (what follows the loop, such as shulker box lids, still runs).
    /// After [`LoopFlow::Continue`] from every slot the loop looks again: when the visited block
    /// entity was removed, or replaced by one of another [`TickedKind`] or a mod's of another type,
    /// it does not tick and no slot's [`Self::after`] is called for it.
    #[inline(always)]
    fn before(&mut self, tick: &mut BlockEntityTick<'_, '_>) -> LoopFlow {
        let _ = tick;
        LoopFlow::Continue
    }
    /// Just after the visited block entity ticked; not called for one a slot skipped.
    #[inline(always)]
    fn after(&mut self, tick: &mut BlockEntityTick<'_, '_>) {
        let _ = tick;
    }
}

/// No mod: the game's own loop.
impl BlockEntityTickSlot for () {
    const RECHECK: bool = false;
}

/// Two slots in order: `A` first, and `B` only while `A` answers [`LoopFlow::Continue`].
impl<A: BlockEntityTickSlot, B: BlockEntityTickSlot> BlockEntityTickSlot for (A, B) {
    const RECHECK: bool = A::RECHECK || B::RECHECK;
    #[inline(always)]
    fn before(&mut self, tick: &mut BlockEntityTick<'_, '_>) -> LoopFlow {
        match self.0.before(tick) {
            LoopFlow::Continue => self.1.before(tick),
            answer => answer,
        }
    }
    #[inline(always)]
    fn after(&mut self, tick: &mut BlockEntityTick<'_, '_>) {
        self.0.after(tick);
        self.1.after(tick);
    }
}

impl<N: LoopMod, T: BlockEntityTickSlot> BlockEntityTickSlot for Attributed<N, T> {
    #[inline(always)]
    fn before(&mut self, tick: &mut BlockEntityTick<'_, '_>) -> LoopFlow {
        self.call(|slot| slot.before(tick))
    }
    #[inline(always)]
    fn after(&mut self, tick: &mut BlockEntityTick<'_, '_>) {
        self.call(|slot| slot.after(tick));
    }
}

/// The vehicle and item lists as a pass last looked at where their entities are. A write since
/// then may have put one over a hopper, unless it went through [`write_in_place`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct PassStamps {
    pub(in crate::game) carts: ListStamp,
    pub(in crate::game) boats: ListStamp,
    pub(in crate::game) dropped: ListStamp,
}
impl PassStamps {
    pub(super) fn of(game: &Game<'_>) -> Self {
        Self {
            carts: game.carts.stamp(),
            boats: game.boats.stamp(),
            dropped: game.dropped.stamp(),
        }
    }
}
/// Writes `list` in a way that moves and adds no entity (the items one holds, a removal): `known`,
/// the stamp a block entity pass holds of it, follows. It stays behind when something else wrote
/// the list before, so the pass still looks. `write` must run no mod code.
pub(in crate::game) fn write_in_place<T, const DIRECT: bool, R>(
    list: &mut JoinList<T, DIRECT>,
    known: Option<&mut ListStamp>,
    write: impl FnOnce(&mut JoinList<T, DIRECT>) -> R,
) -> R {
    let known = known.filter(|known| **known == list.stamp());
    let result = write(list);
    if let Some(known) = known {
        *known = list.stamp();
    }
    result
}
/// A pass's working state: the item and mob caches and the spawners ticked so far.
type PassScratch = (
    Option<PassStamps>,
    Option<crate::game::machines::ItemColumns>,
    Option<crate::game::potent_sulfur::PassMobs>,
    Vec<Pos>,
    Vec<Pos>,
);
/// Puts the enclosing pass's scratch back when the pass inside it ends, however it ends:
/// a slot may catch a nested pass's panic and let the enclosing pass go on.
struct Enclosing<'g, 'a> {
    game: &'g mut Game<'a>,
    scratch: Option<PassScratch>,
}
impl Drop for Enclosing<'_, '_> {
    fn drop(&mut self) {
        // A pass that ended early left its own; a pass in progress is known by them.
        self.game.pass_stamps = None;
        self.game.item_columns = None;
        self.game.pass_mobs = None;
        if let Some(scratch) = self.scratch.take() {
            (
                self.game.pass_stamps,
                self.game.item_columns,
                self.game.pass_mobs,
                self.game.spawner_tick_positions,
                self.game.trial_spawner_tick_positions,
            ) = scratch;
        }
    }
}

impl Game<'_> {
    /// The ticking-state tables, built once (`BlockEntities::set_states` and
    /// the mod container, fluid and energy tables beside it). Promotion of
    /// pending tickers reads them, so a pass that promotes early (the
    /// geysers among the moving pistons) builds them first too.
    fn ensure_block_entity_states(&mut self) {
        if !self.world.block_entities.has_states() {
            let states = self.ticking_states();
            self.world.block_entities.set_states(states);
            let containers = self.native_containers();
            self.world.block_entities.set_mod_containers(containers);
            let fluids = self.native_fluid_tables();
            self.world.block_entities.set_mod_fluids(fluids);
            let energy = self.native_energy_tables();
            self.world.block_entities.set_mod_energy(energy);
        }
    }

    /// The geysers whose ticker pushes entities this tick
    /// (`PotentSulfurBlockEntity.LAUNCH_ENTITY_TICKER`: erupting or
    /// continuous), in ticker join order, each with when its ticker joined
    /// the list (taken when its slot was requested, carried by
    /// `awake_block_entity_tickers`). `tick_moving_pistons` runs them
    /// between the moving pistons by that number, as
    /// `Level.tickBlockEntities` runs its one list in join order: a geyser
    /// requested before a piston started pushes before it, one requested
    /// after it pushes after it.
    ///
    /// With no potent sulfur block entity there is nothing to promote or
    /// scan: the common tick pays one empty-set look. Otherwise the awake
    /// ticker list is walked once, taking each geyser's join number from
    /// the list itself: a sleeping geyser is absent from it, and
    /// `launch_geyser` would skip it asleep anyway.
    pub(super) fn geyser_launchers(&mut self) -> Vec<((Pos, u32), u64)> {
        // A native mod build may install a `[[native.loop]]` slot on
        // `block_entities.tick` that returns `LoopFlow::Skip` or `Stop` for
        // `TickedKind::PotentSulfur`; keep geyser launches inside that loop so
        // the published-loop contract is never bypassed.
        if !self.mods.native.built().is_empty() {
            return Vec::new();
        }
        let pots: FxHashSet<Pos> = self
            .world
            .block_entities
            .listed(horizon_client::block_entities::Listed::PotentSulfur)
            .map(|(p, _)| *p)
            .collect();
        if pots.is_empty() {
            return Vec::new();
        }
        self.ensure_block_entity_states();
        // Promotion is the start of `Level.tickBlockEntities`, here at the
        // start of its moving-piston part: pending slots join with the join
        // number of their request, freed ones leave.
        let awake = self.world.awake_block_entity_tickers();
        let mut launchers: Vec<((Pos, u32), u64)> = awake
            .iter()
            .copied()
            .filter(|(pos, _, _)| pots.contains(pos) && self.launches(*pos))
            .map(|(pos, slot, order)| ((pos, slot), order))
            .collect();
        launchers.sort_by_key(|&(_, joined)| joined);
        launchers
    }

    /// The push of the geyser in ticker `slot`, unless a tick before it this
    /// pass removed it (`TickingBlockEntity.isRemoved`), put it to sleep, or
    /// it stands where block entities do not tick. A push that ran is
    /// recorded, so the geyser's own block entity tick later in the pass
    /// does not launch it again. The local player's push is the client half
    /// of the same ticker: where `tick_block_entities` runs it (the client
    /// role, as in a singleplayer window simulating its world), it runs
    /// here under the same stamp, between the pistons, instead of after
    /// every piston push in `client_tick_potent_sulfur`.
    pub(super) fn launch_geyser(&mut self, slot: (Pos, u32)) {
        let pos = slot.0;
        if self.world.block_entities.is_asleep(&pos)
            || !self.world.block_entities.is_live(slot)
            || !self.block_ticking_at(pos.0, pos.2)
            || !self.border_holds(&self.alias_viewers(), pos.0, pos.2)
            || !self.launches(pos)
            || (self.native_authoritative()
                && crate::game::code_block_owners::suppressed(
                    &self.pack.assets.registry,
                    self.world.block(pos.0, pos.1, pos.2),
                ))
        {
            return;
        }
        self.geyser_early_launches
            .push((slot, self.world.game_time));
        self.launch_potent_sulfur(pos);
        if self.options.execution_role.is_client() {
            self.launch_local_player_ticker(pos);
        }
    }

    /// The published loop `block_entities.tick` (`published_loops.rs`): with no
    /// `[[native.loop]]` mod its slot is `()`, and a mod build installs its own copy of this
    /// function, with the mods' slots, through its replacement cell.
    #[horizon_mod_api_macros::horizon_loop(name = "block_entities.tick", side = "server")]
    pub(super) fn tick_block_entities(&mut self) -> Result<()> {
        self.tick_block_entities_with(&mut ())
    }
    /// `tick_block_entities` with `slot` asked before and after each block entity's tick. Generic
    /// over the slot only, so it has no replacement cell of its own: a mod build compiles it.
    ///
    /// A run from inside a pass (a slot that ticks the block entities again) is a whole pass of
    /// its own, the work after the loop included. It sets the enclosing pass's scratch (the item
    /// and mob caches, the spawners ticked so far) aside and puts it back when it ends, so the
    /// enclosing pass goes on with its own.
    pub(crate) fn tick_block_entities_with<S: BlockEntityTickSlot>(
        &mut self,
        slot: &mut S,
    ) -> Result<()> {
        // Only a pass in progress holds item columns: every pass drops them as it ends.
        let scratch = self.item_columns.is_some().then(|| {
            (
                self.pass_stamps.take(),
                self.item_columns.take(),
                self.pass_mobs.take(),
                std::mem::take(&mut self.spawner_tick_positions),
                std::mem::take(&mut self.trial_spawner_tick_positions),
            )
        });
        // The pass below is written on `this`, the game the guard lends back.
        let enclosing = Enclosing {
            game: self,
            scratch,
        };
        let this = &mut *enclosing.game;
        this.fire_pending_block_entity_loads();
        this.tick_mount_menu();
        this.tick_craft_table();
        this.tick_container_reach();
        this.load_entity_types();
        this.ensure_stateful_entity_table();
        this.ensure_block_entity_states();
        // Only lingering cooldowns are dropped; a hopper that ticks checks
        // its own block. Once a second is soon enough for the rest.
        if this.world.game_time % 20 == 0 {
            this.forget_gone_hoppers();
        }
        this.wake_hoppers_near_vehicles();
        // Items spawned in the entity pass, after the pickup's wake scan (a laid egg).
        this.wake_hoppers_near_items();
        this.pass_stamps = Some(PassStamps::of(this));
        // The game's own loop reads the pending-entity set in place; a mod's slot may change it
        // mid-pass, so it keeps the start-of-pass copy.
        let levels = this.tickets.levels();
        let snapshot = S::RECHECK.then(|| this.block_ticking_area());
        // With a chunk alias each block entity ticks at the alias its players are at: kept at its
        // stored position, a spawner or beacon beside a player at an alias looked for players at
        // the stored one and found none. Everything keyed by a block takes any alias.
        let viewers = this.alias_viewers();
        this.spawner_tick_positions.clear();
        this.trial_spawner_tick_positions.clear();
        this.item_columns = Some(Default::default());
        this.pass_mobs = Some(Default::default());
        let awake = this.world.awake_block_entity_tickers();
        let wake_epoch = this.world.block_entities.wake_epoch();
        // The post notice of each ticked block entity: with no part listening, one
        // check here and nothing per tick.
        let tick_post_hooked =
            mod_api::__private::has_part_hook(mod_api::HookId::BlockEntityTickPost);
        // On a server with no slot and no part listening, a block entity that has nothing to do
        // needs no visit of its own: a window's client half and a mod's slots get every one.
        let quick = !S::RECHECK && !tick_post_hooked && this.options.dedicated.is_some();
        let spawner_hooked = mod_api::__private::listened(mod_api::HookId::SpawnerActive);
        // Once something wakes mid-pass, the rest of the pass walks the full ticker list from
        // where it got to, skipping sleepers below: one switch, not a rebuild per wake.
        let mut all: Option<std::sync::Arc<Vec<(Pos, u32)>>> = None;
        let mut last_chunk = (i32::MIN, i32::MIN);
        let mut last_chunk_ticking = false;
        let mut idx = 0usize;
        let mut last_order: Option<u64> = None;
        loop {
            // A vehicle or an item a spawner or a mod just put or moved over a hopper later in the
            // list is seen this tick, whatever let the mod run: a slot that then skipped the block
            // entity, or a hook or part a hopper reached. What a hopper itself writes moves
            // nothing and is already known (`write_in_place`).
            let now = PassStamps::of(this);
            if let Some(known) = this.pass_stamps.replace(now)
                && known != now
            {
                if (known.carts, known.boats) != (now.carts, now.boats) {
                    this.wake_hoppers_near_vehicles();
                }
                if known.dropped != now.dropped {
                    // The columns hold only while no item moves.
                    this.item_columns = Some(Default::default());
                    this.wake_hoppers_near_items();
                }
            }
            let ticker = if let Some(all) = &all {
                let Some(&ticker) = all.get(idx) else {
                    break;
                };
                idx += 1;
                ticker
            } else {
                if let Some(prev) = last_order
                    && this.world.block_entities.wake_epoch() != wake_epoch
                {
                    all = Some(this.world.block_entities.ticker_slots());
                    idx = this.world.block_entities.ticker_index_after(prev);
                    continue;
                }
                let Some(&(pos, ticker_slot, order)) = awake.get(idx) else {
                    break;
                };
                idx += 1;
                last_order = Some(order);
                (pos, ticker_slot)
            };
            let pos = ticker.0;
            let chunk = (pos.0 >> 4, pos.2 >> 4);
            let chunk_ticking = if chunk == last_chunk {
                last_chunk_ticking
            } else {
                last_chunk = chunk;
                last_chunk_ticking = match &snapshot {
                    Some(ticking) => ticking(pos.0, pos.2),
                    None => block_ticking_at(&levels, &this.world.entities_pending, pos.0, pos.2),
                };
                last_chunk_ticking
            };
            if !chunk_ticking {
                continue;
            }
            // Ticks before this one can remove it (`TickingBlockEntity.isRemoved`).
            if this.world.block_entities.is_asleep(&pos)
                || !this.border_holds(&viewers, pos.0, pos.2)
            {
                continue;
            }
            let Some(entity) = this.world.block_entities.live_entity(ticker) else {
                continue;
            };
            let kind_name = ticker_name(entity);
            let Some((kind, mod_type)) = TickedKind::with_type(entity) else {
                // `BoundTickingBlockEntity.tick`: a block entity whose type
                // is invalid for the block state at its position is skipped
                // with one warning per ticker; a removed one (no entity
                // here) stays silent, as vanilla's `isRemoved` check does.
                if this.world.block_entities.warn_invalid_once(ticker) {
                    let state = this.world.block(pos.0, pos.1, pos.2);
                    let state_name = this
                        .pack
                        .assets
                        .registry
                        .state(state)
                        .map_or("?", |definition| &*definition.name);
                    log::warn!(
                        "Horizon: Block entity {kind_name} @ ({}, {}, {}) state {state_name} invalid for ticking:",
                        pos.0,
                        pos.1,
                        pos.2
                    );
                }
                continue;
            };
            // Nothing for it to do, by what this visit already read, and nobody to hear of it.
            let rests = quick
                && match entity {
                    BlockEntity::Vault(vault) => vault.waits(this.world.game_time),
                    BlockEntity::Beehive(hive) => hive.bees.is_empty(),
                    BlockEntity::Spawner(spawner) => {
                        !spawner_hooked && !this.spawner_near(this.in_view(&viewers, pos), spawner)
                    }
                    _ => false,
                };
            // A valid tick resets the invalid-state warning.
            this.world.block_entities.clear_invalid_warned(ticker);
            if rests {
                continue;
            }
            match slot.before(&mut BlockEntityTick {
                game: this,
                pos,
                kind,
                mod_type,
            }) {
                LoopFlow::Continue => {}
                LoopFlow::Skip => continue,
                LoopFlow::Stop => break,
            }
            // `before` had the game: the entity it was asked about may be gone, another kind or a
            // mod's of another type.
            if S::RECHECK
                && this
                    .world
                    .block_entities
                    .live_entity(ticker)
                    .and_then(TickedKind::with_type)
                    != Some((kind, mod_type))
            {
                continue;
            }
            let pos = this.in_view(&viewers, pos);
            horizon_threads::work::set_chunk(chunk.0, chunk.1);
            horizon_threads::work::set_entity(horizon_threads::work::entity_id(kind_name));
            let suppressed = !matches!(kind, TickedKind::Mod)
                && this.native_authoritative()
                && crate::game::code_block_owners::suppressed(
                    &this.pack.assets.registry,
                    this.world.block(pos.0, pos.1, pos.2),
                );
            // The post notice is about the entity that ticks: its block and handle are
            // taken before, so a tick that removes or replaces it still tells its listener
            // (the handle then reads as gone). Nothing is built without a listening block.
            let tick_post = if tick_post_hooked && !suppressed {
                let state = this.world.block(pos.0, pos.1, pos.2);
                let block = {
                    let name = this
                        .pack
                        .assets
                        .registry
                        .state(state)
                        .map(|definition| &*definition.name);
                    match name {
                        Some(name)
                            if mod_api::__private::block_entity_listens(
                                mod_api::HookId::BlockEntityTickPost,
                                name,
                            ) =>
                        {
                            Some(name.to_owned())
                        }
                        _ => None,
                    }
                };
                block.and_then(|block| {
                    let level = this.level(this.dim.id())?;
                    Some((
                        block,
                        state,
                        this.block_entity_identity(level, [pos.0, pos.1, pos.2])?,
                    ))
                })
            } else {
                None
            };
            let timer = crate::game::native_profile_session::block_entity_timer();
            match kind {
                // A mod block's template ticker (a furnace burning its fuel and input) is the
                // template's own: it waits while the block's mod is off. The slots still run.
                _ if suppressed => {}
                TickedKind::Hopper => this.tick_hopper(pos),
                TickedKind::Crafter => this.tick_crafter(pos),
                TickedKind::Jukebox => this.tick_jukebox(pos),
                TickedKind::Beacon => this.tick_beacon_at(pos),
                TickedKind::CreakingHeart => this.tick_creaking_heart(pos)?,
                TickedKind::Spawner => {
                    this.tick_spawner(pos)?;
                    this.spawner_tick_positions.push(pos);
                }
                TickedKind::TrialSpawner => {
                    this.tick_trial_spawner(pos)?;
                    this.trial_spawner_tick_positions.push(pos);
                }
                TickedKind::Vault => this.tick_vault(pos)?,
                TickedKind::Beehive => this.tick_beehive(pos),
                TickedKind::Furnace => this.tick_furnace(pos)?,
                TickedKind::BrewingStand => this.tick_brewing_stand(pos)?,
                TickedKind::DaylightDetector => this.tick_daylight_detector(pos),
                TickedKind::EndGateway => this.tick_end_gateway(pos),
                TickedKind::Campfire => this.tick_campfire(pos)?,
                TickedKind::Mod => this.tick_mod_block_entity(pos),
                TickedKind::PotentSulfur => {
                    this.tick_potent_sulfur(pos, ticker)?;
                    // A window that simulates the world itself is its own
                    // client; a server's clients tick it on their own.
                    if this.options.execution_role.is_client() {
                        this.client_tick_potent_sulfur(pos);
                    }
                }
            }
            crate::game::native_profile_session::block_entity_done(
                timer,
                || this.world.block_entities.get(&pos).map_or("", ticker_name),
                this.dim.id(),
                chunk,
            );
            if let Some((block, state, entity)) = tick_post {
                this.native_block_entity_tick_post(&block, state, entity);
            }
            slot.after(&mut BlockEntityTick {
                game: this,
                pos,
                kind,
                mod_type,
            });
        }
        horizon_threads::work::clear_work();
        // Items move between passes: the columns hold for this one only.
        this.pass_stamps = None;
        this.item_columns = None;
        this.pass_mobs = None;
        this.tick_sign_editors();
        this.update_song_volumes();
        this.scan_for_hearts();
        // The client ticks (particles, sounds, the turning mob) are for a
        // window; a dedicated or integrated server has none.
        if this.options.dedicated.is_none() {
            let spawners = std::mem::take(&mut this.spawner_tick_positions);
            this.client_tick_spawners(&spawners);
            this.spawner_tick_positions = spawners;
            let trial_spawners = std::mem::take(&mut this.trial_spawner_tick_positions);
            for key in trial_spawners.iter().copied() {
                this.client_tick_trial_spawner(key);
            }
            this.trial_spawner_tick_positions = trial_spawners;
        }
        // `ShulkerBoxBlockEntity.tick`: the lids of the boxes this level
        // animates. Their grown collision shape reaches the collision queries
        // through `World::shulkers`, and an opening lid pushes what it runs
        // into (`moveCollidedEntities`), as a moving piston does.
        let pushes = this.tick_shulkers();
        this.sync_shulkers();
        this.push_shulker_entities(pushes);
        Ok(())
    }
    /// `ShulkerBoxBlockEntity.tick` for the boxes in block-ticking chunks, in
    /// position order: the lid's new progress, and the swept box of an opening
    /// lid for `moveCollidedEntities`. A box whose block is gone is dropped.
    /// The boxes are those the level animates: a box opens (`start_open` and
    /// block event 1) before it has one, exactly as vanilla's block entity is
    /// there from the start.
    fn tick_shulkers(&mut self) -> Vec<super::piston_push::ShulkerPush> {
        let levels = self.tickets.levels();
        let mut pushes = Vec::new();
        let mut gone = Vec::new();
        let positions: Vec<[i32; 3]> = self.be_anims.shulkers.keys().copied().collect();
        let viewers = self.alias_viewers();
        for pos in positions {
            let state = self.world.block(pos[0], pos[1], pos[2]);
            let Some(Ticker::Shulker { facing }) = self.be_anims.ticker(state.0) else {
                gone.push(pos);
                continue;
            };
            if !block_ticking_at(&levels, &self.world.entities_pending, pos[0], pos[2])
                || !self.border_holds(&viewers, pos[0], pos[2])
            {
                continue;
            }
            let Some(shulker) = self.be_anims.shulkers.get_mut(&pos) else {
                continue;
            };
            let before = shulker.clone();
            let tick = shulker.tick(pos, facing);
            if let Some(hub) = self.lan.as_mut().map(|host| &mut host.hub)
                && *shulker != before
            {
                super::piston_push::note_lid(hub, pos, facing, before, shulker, tick.push);
            }
            if tick.neighbor_updates != 0 {
                // The neighbour updates need the collision shape for this tick.
                self.world.shulkers.insert(pos, shulker.clone());
                self.note_dynamic_collision_change(pos);
            }
            // `ShulkerBoxBlockEntity.doNeighborUpdates` at the start and the
            // end of an opening or closing lid: the box's collision shape
            // moved, so the neighbours' shapes and their redstone updates run.
            for _ in 0..tick.neighbor_updates {
                let state = self.world.block(pos[0], pos[1], pos[2]);
                let at = BlockPos::new(pos[0], pos[1], pos[2]);
                self.with_level(|b, level, ticks| {
                    b.shulker_neighbor_updates(level, ticks, at, state)
                });
            }
            if let Some(push) = tick.push {
                pushes.push((pos, facing, push));
            }
        }
        for pos in gone {
            self.be_anims.shulkers.remove(&pos);
        }
        pushes
    }
    /// Copies the shulker box lids into the world, where the collision queries
    /// read them (`SceneCollisions::shulker_collision_state`), as
    /// `sync_moving_pistons` does for pistons.
    pub(super) fn sync_shulkers(&mut self) {
        self.world.shulkers.clear();
        self.world
            .shulkers
            .extend(self.be_anims.shulkers.iter().map(|(p, s)| (*p, s.clone())));
    }
    /// `BlockState.getTicker` of every state, for the block entities ticked
    /// here. A creaking heart keeps its slot while uprooted (see
    /// `tick_creaking_heart`).
    pub(in crate::game) fn ticking_states(&self) -> Vec<Ticking> {
        let registry = &self.pack.assets.registry;
        (0..registry.len())
            .map(|i| {
                let state = BlockStateId(i as u32);
                let name: &str = &self.res.facts().get(state).name;
                let factory = horizon_client::block_entity_types::factory_block(name);
                match factory {
                    "minecraft:hopper"
                    | "minecraft:crafter"
                    | "minecraft:beacon"
                    | "minecraft:creaking_heart"
                    | "minecraft:spawner"
                    | "minecraft:trial_spawner"
                    | "minecraft:vault"
                    | "minecraft:beehive"
                    | "minecraft:bee_nest"
                    | "minecraft:brewing_stand"
                    | "minecraft:daylight_detector"
                    | "minecraft:end_gateway"
                    // Lit, cookTick; unlit, cooldownTick.
                    | "minecraft:campfire"
                    | "minecraft:soul_campfire" => Ticking::Yes,
                    // Every state but dry has a ticker.
                    "minecraft:potent_sulfur" => {
                        let dry = registry
                            .state(state)
                            .and_then(|s| s.properties.get("potent_sulfur_state"))
                            .is_some_and(|v| v == "dry");
                        if dry { Ticking::Idle } else { Ticking::Yes }
                    }
                    // Every state ticks: a 26.4 playlist jukebox starts an
                    // empty jukebox under a container of discs too.
                    "minecraft:jukebox" => Ticking::Yes,
                    n if FurnaceKind::from_block(n).is_some() => Ticking::Yes,
                    _ if !name.starts_with("minecraft:") && self.native_ticks(name) => Ticking::Yes,
                    _ => Ticking::No,
                }
            })
            .collect()
    }
    /// `LevelChunk.isTicking` (block coordinates): a block-ticking chunk from
    /// every player's tickets (`update_chunk_tickets`), its entities loaded
    /// (`ServerLevel.areEntitiesLoaded`).
    pub(super) fn block_ticking_area(&self) -> impl Fn(i32, i32) -> bool + use<> {
        let levels = self.tickets.levels();
        let pending = self.world.entities_pending.clone();
        move |x, z| block_ticking_at(&levels, &pending, x, z)
    }
    /// Single-position read without copying the pending-entity set.
    pub(super) fn block_ticking_at(&self, x: i32, z: i32) -> bool {
        block_ticking_at(&self.tickets.levels(), &self.world.entities_pending, x, z)
    }
    /// `DaylightDetectorBlock.tickEntity` of the detector at `pos`.
    fn tick_daylight_detector(&mut self, pos: Pos) {
        // It updates every 20 game ticks (the behaviour checks this too).
        if self.world.game_time % 20 != 0 {
            return;
        }
        let at = BlockPos::new(pos.0, pos.1, pos.2);
        self.with_level(|b, level, ticks| b.tick_daylight_detector(level, ticks, at));
        let _ = self.process_level_events();
    }
    /// `AbstractFurnaceBlockEntity.serverTick` of the furnace at `pos`, and
    /// its block's `lit` following it.
    pub(super) fn tick_furnace(&mut self, pos: Pos) -> Result<()> {
        let Some(BlockEntity::Furnace(original)) = self.world.block_entities.get(&pos) else {
            return Ok(());
        };
        if original.items[..2]
            .iter()
            .flatten()
            .any(|stack| self.quarantine_holds(stack))
        {
            return Ok(());
        }
        // What the hooks need from before the tick, without cloning stacks: the
        // fuel's id only while the furnace is out (it can light this tick), the
        // input's id (a last item is gone after it smelts), the fuel left and
        // the output count (the provenance mint counts only what this smelt added).
        let before = (
            original.cooking_timer,
            (original.lit_remaining == 0)
                .then(|| original.items[1].as_ref().map(|s| s.item.clone()))
                .flatten(),
            original.items[0].as_ref().map(|s| s.item.clone()),
            original.items[2].as_ref().map_or(0, |s| s.count),
            original.lit_remaining,
        );
        let mut drops = Vec::new();
        let (lit, burning, smelted, smelting, fueled) = {
            let needs_part = mod_api::__private::has_part_hook(mod_api::HookId::CraftingRemainder)
                && original.lit_remaining <= 1
                && original.items[1].as_ref().is_some_and(|s| {
                    mod_api::__private::item_listens(mod_api::HookId::CraftingRemainder, &s.item)
                });
            let (lit, cooked) = if needs_part {
                let mut furnace = original.clone();
                let ticked = furnace.tick_to_burn(
                    &self.loop_context,
                    world_recipes!(self),
                    world_items!(self),
                    world_providers!(self),
                    &mut drops,
                    &|s| self.crafting_remainder(s),
                );
                self.world
                    .block_entities
                    .insert(pos, BlockEntity::Furnace(furnace));
                ticked
            } else {
                let Some(BlockEntity::Furnace(furnace)) = self.world.block_entities.get_mut(&pos)
                else {
                    return Ok(());
                };
                let items = world_items!(self);
                furnace.tick_to_burn(
                    &self.loop_context,
                    world_recipes!(self),
                    items,
                    world_providers!(self),
                    &mut drops,
                    &|s| crate::crafting::CraftingRemainder::crafting_remainder(items, s),
                )
            };
            // Whether `burn` made the result: a listener that edits the output slot
            // can't fake or hide the smelt.
            let made = cooked.is_some_and(|cooked| self.make_furnace_result(pos, cooked));
            let Some(BlockEntity::Furnace(f)) = self.world.block_entities.get(&pos) else {
                // A mod's `prepare_block_craft` took the furnace away: what fell from it
                // this tick still falls.
                for stack in drops {
                    self.campfire_drop(pos, stack);
                }
                return Ok(());
            };
            let burning = before.1.filter(|_| f.lit_remaining > 0);
            let smelted = f.items[2]
                .as_ref()
                .filter(|_| made)
                .map(|after| (before.2.clone(), after.item.clone()));
            let started = before.0 == 0 && f.cooking_timer > 0;
            let smelting = started
                .then(|| f.items[0].as_ref().map(|item| item.item.clone()))
                .flatten();
            // The tick takes one off a positive `lit_remaining`; only consuming fuel
            // sets it higher (a lava bucket leaves a bucket of the same count).
            let fueled = f.lit_remaining > before.4.saturating_sub(1).max(0);
            (lit, burning, smelted, smelting, fueled)
        };
        // `AbstractFurnaceBlockEntity.serverTick`: `burn` and consuming fuel
        // set the changed flag, so a completed smelt or a refuel marks the
        // chunk and tells comparators even though the block state stays LIT.
        if smelted.is_some() || fueled {
            self.container_changed(pos);
        }
        if let Some(item) = smelting {
            self.native_furnace_start_smelt([pos.0, pos.1, pos.2], &item);
        }
        if let Some(fuel) = burning {
            self.native_furnace_burn([pos.0, pos.1, pos.2], &fuel);
        }
        if let Some((Some(item), result)) = smelted {
            self.native_furnace_smelt([pos.0, pos.1, pos.2], &item, &result);
            if let Some(mint) = super::provenance_mint::MintHost::new(self.lan.as_ref(), self.dim)
                && let Some(BlockEntity::Furnace(furnace)) = self.world.block_entities.get_mut(&pos)
                && let Some(stack) = &mut furnace.items[2]
                && stack.item == result
                && stack.count > before.3
            {
                mint.furnace_result(world_items!(self), stack, [pos.0, pos.1, pos.2], before.3);
            }
        }
        for stack in drops {
            self.campfire_drop(pos, stack);
        }
        let Some(lit) = lit else {
            if matches!(self.world.block_entities.get(&pos), Some(BlockEntity::Furnace(f)) if f.idle())
            {
                self.world.block_entities.sleep(pos);
            }
            return Ok(());
        };
        let state = self.world.block(pos.0, pos.1, pos.2);
        if let Some(mut s) = self.pack.assets.registry.state(state).cloned()
            && s.properties.contains_key("lit")
        {
            s.properties.insert("lit".into(), lit.to_string());
            if let Ok(id) = self.pack.assets.registry.resolve(&s) {
                self.level_set([pos.0, pos.1, pos.2], id)?;
            }
        }
        Ok(())
    }
    /// `AbstractFurnaceBlockEntity.burn` of the cook the furnace at `pos` finished this
    /// tick, after the mods had their say on its result (`prepare_block_craft`). With no
    /// result left, or one the output can't take, nothing is made: the input stays, as in
    /// vanilla's tick when the recipe's result is empty, and the cook starts again.
    /// Whether the result was made.
    fn make_furnace_result(&mut self, pos: Pos, cooked: Cooked) -> bool {
        let Cooked { recipe, result } = cooked;
        let recipe_result = result.clone();
        let mut result = Some(result);
        if mod_api::__private::listened(mod_api::HookId::PrepareBlockCraft) {
            let state = self.world.block(pos.0, pos.1, pos.2);
            let kind = self.res.facts().get(state).name.clone();
            self.native_prepare_block_craft(
                [pos.0, pos.1, pos.2],
                &kind,
                Some(recipe.as_str()),
                &mut result,
            );
        }
        // Only a result a mod changed is turned away for passing the stack size
        // into an empty output; the recipe's own follows vanilla `canBurn`.
        let replaced = result.as_ref().is_some_and(|r| r != &recipe_result);
        let items = world_items!(self);
        match self.world.block_entities.get_mut(&pos) {
            Some(BlockEntity::Furnace(furnace)) => furnace.burn(items, recipe, result, replaced),
            _ => false,
        }
    }
}

#[cfg(test)]
#[path = "block_entity_ticks/jukebox_stop_tests.rs"]
mod jukebox_stop_tests;

#[cfg(test)]
#[path = "block_entity_ticks/add_blocks_tests.rs"]
mod add_blocks_tests;

#[cfg(test)]
#[path = "block_entity_ticks/furnace_changed_tests.rs"]
mod furnace_changed_tests;

#[cfg(test)]
#[path = "block_entity_ticks/slot_guard_tests.rs"]
mod slot_guard_tests;

/// What a slot that changes the block entities does to the pass (`BlockEntityTickSlot`'s docs).
#[cfg(test)]
#[path = "block_entity_ticks/slot_mutation_tests.rs"]
mod slot_mutation_tests;

/// Block entities with nothing to do, against a full tick of each.
#[cfg(test)]
#[path = "block_entity_ticks/idle_ticks_tests.rs"]
mod idle_ticks_tests;

/// Slots that pick out their own mod's block entities (`OwnBlockEntities`).
#[cfg(test)]
#[path = "block_entity_ticks/own_block_entity_tests.rs"]
mod own_block_entity_tests;
