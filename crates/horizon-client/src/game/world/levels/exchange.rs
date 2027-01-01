//! A loaded-region exchange runs on the one server thread between simulation
//! passes. Both plans borrow their stores read-only. Only after the last check
//! do we take ownership of the payloads. No callback, I/O, chunk request or
//! level switch can invalidate a precondition during that final move.

#[path = "exchange/blocks.rs"]
mod blocks;
#[path = "exchange/entities.rs"]
mod entities;
#[path = "exchange/ticks.rs"]
mod ticks;

use super::{Dim, Game, ItemEntity, Mob, SaveDir, Ticks, World, boats, persist};
use crate::game::machines;
use horizon_client::{
    chunk::EntityRead,
    join_seq::{JoinList, visibility},
};
use horizon_core::{
    fast_hash::{FxHashMap, FxHashSet},
    geometry::{Aabb, Vec3},
    position::{BlockPos, ChunkPos},
    ticks::TickArea,
};
use mod_api::{LevelRef, RegionExchangeError as Error, TransactionLifecycle};
use std::collections::HashMap;

type Pos = (i32, i32, i32);
type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy)]
struct Region {
    dim: Dim,
    area: TickArea,
}

impl Region {
    fn new(dim: Dim, origin: [i32; 3], size: [i32; 3]) -> Result<Self> {
        if size.iter().any(|&s| s <= 0) {
            return Err(Error::InvalidBounds);
        }
        let mut volume = 1u32;
        let mut last = origin;
        for i in 0..3 {
            volume = volume
                .checked_mul(size[i] as u32)
                .filter(|&n| n <= 32_768)
                .ok_or(Error::BudgetExceeded)?;
            last[i] = origin[i]
                .checked_add(size[i] - 1)
                .ok_or(Error::InvalidBounds)?;
        }
        if [0, 2]
            .into_iter()
            .any(|i| origin[i] < -30_000_000 || last[i] >= 30_000_000)
        {
            return Err(Error::InvalidBounds);
        }
        let min = BlockPos::new(origin[0], origin[1], origin[2]);
        let max = BlockPos::new(last[0], last[1], last[2]);
        let (lo, hi) = (min.chunk(), max.chunk());
        if (hi.x - lo.x + 1) * (hi.z - lo.z + 1) > 64 {
            return Err(Error::BudgetExceeded);
        }
        Ok(Self {
            dim,
            area: TickArea::new(min, max),
        })
    }

    fn columns(self) -> impl Iterator<Item = (i32, i32)> {
        let (a, b) = (self.area.min.chunk(), self.area.max.chunk());
        (a.x..=b.x).flat_map(move |x| (a.z..=b.z).map(move |z| (x, z)))
    }

    fn cells(self) -> impl Iterator<Item = Pos> {
        let (a, b) = (self.area.min, self.area.max);
        (a.y..=b.y)
            .flat_map(move |y| (a.z..=b.z).flat_map(move |z| (a.x..=b.x).map(move |x| (x, y, z))))
    }

    fn contains(self, (x, y, z): Pos) -> bool {
        self.area.contains(BlockPos::new(x, y, z))
    }

    fn bounds(self) -> Aabb {
        let (lo, hi) = (self.area.min, self.area.max);
        Aabb::new(
            Vec3::new(lo.x as f64, lo.y as f64, lo.z as f64),
            Vec3::new(hi.x as f64 + 1., hi.y as f64 + 1., hi.z as f64 + 1.),
        )
    }

    fn offset_to(self, other: Self) -> BlockPos {
        let (a, b) = (self.area.min, other.area.min);
        BlockPos::new(b.x - a.x, b.y - a.y, b.z - a.z)
    }
}

/// Access exactly the same fields of the level in place and the parked ones.
struct Read<'a> {
    region: Region,
    world: &'a World,
    ticks: &'a Ticks,
    save: &'a SaveDir,
    memory: &'a persist::EntityMemory,
    openers: &'a HashMap<Pos, i32>,
}

struct Write<'a> {
    world: &'a mut World,
    ticks: &'a mut Ticks,
    hoppers: &'a mut FxHashMap<Pos, machines::HopperState>,
    anims: &'a mut horizon_client::block_entity_anim::BlockEntityAnims,
    memory: &'a mut persist::EntityMemory,
    mobs: &'a mut JoinList<Mob>,
    items: &'a mut JoinList<ItemEntity>,
    boats: &'a mut JoinList<boats::Boat, false>,
    portals: &'a mut HashMap<u32, horizon_client::nether_portal::PortalState>,
    mob_players: Option<&'a mut FxHashMap<u32, u32>>,
}

struct Plan {
    region: Region,
    blocks: blocks::Blocks,
    pending: ticks::Pending,
    occupants: entities::Occupants,
}

impl Game<'_> {
    fn exchange_gate(&self) -> Result<()> {
        if !self.is_logical_server() || !self.native_lifecycle.at_exchange_boundary() {
            return Err(Error::Unavailable);
        }
        if self.transaction_lifecycle() != TransactionLifecycle::None
            || !visibility::passes_settled()
            || self.regions_active()
            || self.lan_acting.is_some()
            || self.block_entity_tick_items.is_some()
            || self.block_entity_tick_key.is_some()
            || !self.held_out.is_empty()
            || !self.server_trips.is_empty()
            || !self.level_teleports.is_empty()
            || self.pending_save.is_some()
            || self.autosaving
        {
            return Err(Error::Busy);
        }
        Ok(())
    }

    fn read_region(&self, level: LevelRef, origin: [i32; 3], size: [i32; 3]) -> Result<Read<'_>> {
        if mod_api::__private::dimension_id(level.dimension()).is_none()
            || !self.level_handle_current(level)
        {
            return Err(Error::Stale);
        }
        let dim = if level.dimension() == self.dim.key() {
            self.dim
        } else {
            *self
                .levels
                .parked
                .keys()
                .find(|dim| dim.key() == level.dimension())
                .ok_or(Error::Stale)?
        };
        let region = Region::new(dim, origin, size)?;
        macro_rules! read {
            ($level:ident) => {
                Read {
                    region,
                    world: &$level.world,
                    ticks: &$level.block_ticks,
                    save: &$level.save,
                    memory: &$level.persist,
                    openers: &$level.block_activity.lid_openers,
                }
            };
        }
        let view = if dim == self.dim {
            read!(self)
        } else {
            let parked = &self.levels.parked[&dim];
            if parked.closing {
                return Err(Error::Busy);
            }
            read!(parked)
        };
        let world = view.world;
        if !world.shape.contains_y(region.area.min.y) || !world.shape.contains_y(region.area.max.y)
        {
            return Err(Error::InvalidBounds);
        }
        if world.chunks.alias().is_some() || view.ticks.alias().is_some() {
            return Err(Error::Unsupported);
        }
        if self.portals.exchange_pending()
            || self.levels.runtime.changing(dim.id())
            || view.memory.save_index.is_some()
            || view.ticks.is_handling_tick()
            || world.block_entities.defers_retirement()
            || world.carrier_fences.is_broken()
        {
            return Err(Error::Busy);
        }
        // PendingEntity can also come from a command or a portal, without
        // a corresponding entry in the streamer's entities_pending set.
        if world.loaded_entities.len() > 4096 {
            return Err(Error::BudgetExceeded);
        }
        let (lo, hi) = (region.area.min.chunk(), region.area.max.chunk());
        if world
            .loaded_entities
            .iter()
            .any(|&((x, z), _)| (lo.x..=hi.x).contains(&x) && (lo.z..=hi.z).contains(&z))
        {
            return Err(Error::NotLoaded);
        }
        for key in region.columns() {
            let chunk = world.chunks.get(&key).ok_or(Error::NotLoaded)?;
            if chunk.section_index(region.area.min.y).is_none()
                || chunk.section_index(region.area.max.y).is_none()
                || world.chunks.is_transferred(&key)
                || !chunk.lit
                || chunk.entity_read != EntityRead::Ready
                || world.entities_pending.contains(&key)
                || !chunk.entities.is_empty()
                || !chunk.block_entities.is_empty()
                || !chunk.block_names.is_empty()
                || !chunk.postprocess.is_empty()
                || view
                    .memory
                    .unknown
                    .get(&key)
                    .is_some_and(|tags| !tags.is_empty())
            {
                return Err(Error::NotLoaded);
            }
        }
        Ok(view)
    }

    fn write_region(&mut self, dim: Dim) -> Write<'_> {
        macro_rules! write {
            ($level:ident, $portals:expr, $players:expr, $anims:expr) => {
                Write {
                    world: &mut $level.world,
                    ticks: &mut $level.block_ticks,
                    hoppers: &mut $level.block_activity.hoppers,
                    memory: &mut $level.persist,
                    mobs: &mut $level.mobs,
                    items: &mut $level.dropped,
                    boats: &mut $level.boats,
                    portals: $portals,
                    anims: $anims,
                    mob_players: $players,
                }
            };
        }
        if dim == self.dim {
            write!(
                self,
                &mut self.portals.level.entities,
                self.lan.as_mut().map(|h| &mut h.mob_players),
                &mut self.be_anims
            )
        } else {
            let p = self.levels.parked_mut(dim).expect("preflighted open level");
            write!(
                p,
                &mut p.portals.entities,
                Some(&mut p.mob_players),
                &mut p.anims
            )
        }
    }

    pub(in crate::game) fn level_region_occupied(
        &self,
        level: LevelRef,
        origin: [i32; 3],
        size: [i32; 3],
    ) -> Result<bool> {
        self.exchange_gate()?;
        let view = self.read_region(level, origin, size)?;
        Ok(self.region_occupants(&view)?.present())
    }

    fn plan_region(&self, view: &Read<'_>) -> Result<Plan> {
        let region = view.region;
        if self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.provenance_on())
        {
            return Err(Error::Unsupported);
        }
        if !self.automatic_saves_enabled()
            || !self.region_write_allowed()
            || self.levels.save_pending(region.dim)
            // Include failed or pending entity edits, POI, and storage
            // errors as well as terrain. An idle writer alone is insufficient.
            || !view.save.settled()
        {
            return Err(Error::Busy);
        }
        let occupants = self.region_occupants(view)?;
        occupants.can_leave(view)?;
        // A travel veto callback can itself edit a level or dismount a
        // passenger, so it cannot be consulted inside this atomic move.
        if occupants.present() && self.native_hears_travel() {
            return Err(Error::Unsupported);
        }
        let pending = ticks::Pending::prepare(view)?;
        let blocks = blocks::Blocks::prepare(self, view)?;
        Ok(Plan {
            region,
            blocks,
            pending,
            occupants,
        })
    }

    pub(in crate::game) fn level_exchange_region(
        &mut self,
        level: LevelRef,
        origin: [i32; 3],
        other: LevelRef,
        destination: [i32; 3],
        size: [i32; 3],
    ) -> Result<()> {
        self.exchange_gate()?;
        let here = self.read_region(level, origin, size)?;
        let there = self.read_region(other, destination, size)?;
        if here.region.dim == there.region.dim {
            return Err(Error::SameLevel);
        }
        let a = self.plan_region(&here)?;
        let b = self.plan_region(&there)?;
        a.occupants.can_arrive(self, &there, &b.occupants)?;
        b.occupants.can_arrive(self, &here, &a.occupants)?;

        // The exclusive borrow keeps all checked columns, rows, generations
        // and queues in place. Unlink both sides before installing either,
        // including same-kind ticks and identical container block states.
        let _held = visibility::PassLease::enter();
        let a = a.take(self);
        let b = b.take(self);
        let (from, to) = (a.region, b.region);
        a.install(self, to, level.epoch());
        b.install(self, from, level.epoch());
        Ok(())
    }
}

struct Payload {
    region: Region,
    blocks: blocks::Blocks,
    pending: ticks::Pending,
    travellers: entities::Travellers,
}

impl Plan {
    fn take(mut self, game: &mut Game<'_>) -> Payload {
        let mut store = game.write_region(self.region.dim);
        self.blocks.take(&mut store);
        self.pending.take(store.ticks, self.region);
        let travellers = self.occupants.take(&mut store);
        Payload {
            region: self.region,
            blocks: self.blocks,
            pending: self.pending,
            travellers,
        }
    }
}

impl Payload {
    fn install(self, game: &mut Game<'_>, to: Region, epoch: mod_api::WorldEpoch) {
        let offset = self.region.offset_to(to);
        let mut store = game.write_region(to.dim);
        self.blocks.install(&mut store, to, offset);
        self.pending.install(store.ticks, offset);
        // Tick-only and same-state edits need a save too. A parked level
        // can drain before it ever runs its next ordinary simulation pass.
        for key in to.columns() {
            store.world.mark_dirty(key);
            if store.world.block_log.is_some() {
                store.world.bulk_log.insert(key);
            }
        }
        self.travellers.install(game, to.dim, epoch, offset);
    }
}

#[cfg(test)]
#[path = "exchange/tests.rs"]
mod tests;
