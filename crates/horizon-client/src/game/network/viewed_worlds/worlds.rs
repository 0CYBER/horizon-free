//! The worlds of the levels a client views: one `World` per level the server opened, with the
//! chunk format, shape and facts of the dimension type the server synced for it. A wrapped
//! packet changes only its own level's world; nothing here reaches the player's level, its
//! renderer, its sounds or a mod's hooks.
use super::{
    entities::ViewedEntities,
    meshing::{block_changed, column_changed},
    routing::RouteError,
};
use crate::game::remote_chunks::{ChunkFormat, section_blocks};
use horizon_client::{
    chunk::known_block_state,
    fast_hash::{FxHashMap, FxHashSet},
    streaming::ViewedMeshing,
    world::World,
};
use horizon_protocol::{
    chunk::BlockEntityInfo,
    packets::play::{self, Clientbound as C, ClockState},
};
use horizon_world::registry::BlockStateId;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// Another level's world, kept while the server sends it.
pub(in crate::game) struct ViewedWorld {
    /// This world's own id, which its meshed sections go by (`meshing`): a level opened again
    /// has another.
    pub(super) id: u64,
    /// The level's key (`minecraft:the_nether`).
    pub(in crate::game) level: String,
    /// Its key as a mod's `LevelRef` names it.
    pub(super) key: mod_api::DimensionKey,
    /// Its dimension has the Nether's cardinal light: its sections are shaded so.
    pub(in crate::game) nether_shading: bool,
    /// What its chunk packets decode with.
    format: Arc<ChunkFormat>,
    /// The world clock its day time follows: its dimension type's `default_clock`.
    default_clock: Option<i32>,
    /// That clock as the server last told it, moved on with the game time since
    /// (`ClientClockManager`).
    clock: Option<ClockState>,
    pub(in crate::game) world: World,
    pub(in crate::game) entities: ViewedEntities,
    /// The block entities of each column as its chunk packet carried them, with the data sent
    /// since: what a travel into the level loads (`switch`). Mod block entities also live in
    /// `world.block_entities` so viewed meshing snapshots them; the cache remains what travel
    /// loads. A world that was the player's keeps its own in `world.block_entities` besides.
    pub(in crate::game) block_entities: FxHashMap<(i32, i32), Vec<BlockEntityInfo>>,
    /// The most columns it holds: the cap its `open` said, at most
    /// `viewed_levels::MAX_COLUMNS`, so that a server cannot fill the client's memory through
    /// one opened level.
    pub(in crate::game) columns: u32,
}

impl ViewedWorld {
    pub(in crate::game) fn new(
        level: String,
        format: Arc<ChunkFormat>,
        default_clock: Option<i32>,
        world: World,
        columns: u32,
    ) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        Self {
            columns,
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            key: mod_api::__private::dimension_key(&level),
            level,
            nether_shading: false,
            format,
            default_clock,
            clock: None,
            world,
            entities: ViewedEntities::default(),
            block_entities: FxHashMap::default(),
        }
    }

    /// A wrapped packet of the level, as `ClientPacketListener` handles it with that level
    /// current: what the world keeps of its chunks, light, biomes, blocks, time, weather and
    /// entities. The router handles shulker events. Destruction progress and level events change nothing yet: what
    /// they show is drawn, and drawing a viewed level is gap 13. A chunk of a new column past
    /// its cap ([`Self::columns`]) is refused before it is decoded.
    pub(in crate::game) fn apply(&mut self, packet: C) -> Result<(), RouteError> {
        match packet {
            // `handleLevelChunkWithLight`: the column replaces any it held, with the light the
            // server sent.
            C::LevelChunkWithLight(p)
                if self.world.chunks.len() >= self.columns as usize
                    && !self.world.chunks.contains_key(&(p.x, p.z)) =>
            {
                return Err(RouteError::TooManyColumns(self.columns));
            }
            C::LevelChunkWithLight(p) => match self.format.column(&p) {
                Ok(chunk) => {
                    let key = (p.x, p.z);
                    self.world.chunks.insert(key, Arc::new(chunk));
                    self.unload_block_entities(key);
                    self.block_entities.insert(key, p.chunk.block_entities);
                    column_changed(&mut self.world, key);
                }
                Err(e) => log::warn!("Horizon: {} chunk {} {}: {e}", self.level, p.x, p.z),
            },
            C::ForgetLevelChunk(p) => {
                let key = (p.pos[0], p.pos[1]);
                self.world.unload_chunk(key);
                self.unload_block_entities(key);
                column_changed(&mut self.world, key);
            }
            C::LightUpdate(p) => {
                let (layers, _) = self.format.light(&p.light);
                let has_skylight = self.format.has_skylight;
                if self
                    .world
                    .chunks
                    .mutate_chunk((p.x, p.z), |chunk| {
                        horizon_client::light::update_light_layers(
                            Arc::make_mut(chunk),
                            &layers,
                            has_skylight,
                        );
                    })
                    .is_some()
                {
                    column_changed(&mut self.world, (p.x, p.z));
                }
            }
            C::ChunksBiomes(p) => {
                let format = &self.format;
                for data in &p.chunks {
                    let [x, z] = data.pos;
                    if let Some(Err(e)) = self.world.chunks.mutate_chunk((x, z), |chunk| {
                        format.replace_biomes(Arc::make_mut(chunk), data)
                    }) {
                        log::warn!("Horizon: {} biomes of chunk {x} {z}: {e}", self.level);
                    }
                    column_changed(&mut self.world, (x, z));
                }
            }
            C::BlockUpdate(p) => self.set_block(p.pos, p.state),
            C::SectionBlocksUpdate(p) => {
                for (pos, state) in section_blocks(&p) {
                    self.set_block(pos, state);
                }
            }
            // `handleSetTime` / `ClientClockManager.handleUpdates`: the clock it follows moves on
            // by the game time since the last packet at its rate, then takes what the packet
            // carries of it; its day follows that clock.
            // A time whose distance from the last, or whose clock's total, passes the range of a
            // long is refused before anything changes.
            C::SetTime(p) => {
                let delta = (p.game_time.checked_sub(self.world.game_time))
                    .ok_or(RouteError::ClockOverflow)?;
                if let Some(clock) = &mut self.clock {
                    let mut moved = clock.clone();
                    crate::game::remote::client_level_tick::advance_clock(&mut moved, delta)
                        .ok_or(RouteError::ClockOverflow)?;
                    *clock = moved;
                }
                self.world.game_time = p.game_time;
                if let Some(update) = p
                    .clocks
                    .into_iter()
                    .find(|c| Some(c.clock) == self.default_clock)
                {
                    self.clock = Some(update);
                }
                if let Some(clock) = &self.clock {
                    self.world.day_time = clock.total_ticks;
                }
            }
            C::GameEvent(p) => self.world.weather.game_event(p.event, p.param),
            other => self.entities.apply(other)?,
        }
        Ok(())
    }

    /// A server's block: a state the client lacks (a server with mods it lacks) reads as air,
    /// as in its chunks.
    fn set_block(&mut self, [x, y, z]: [i32; 3], state: i32) {
        if self.world.set_stored(x, y, z, stored_state(state)) {
            block_changed(&mut self.world, [x, y, z]);
        }
    }

    /// `LevelChunk.setBlockState` with another block at `pos`: the block entity there goes, with
    /// the data kept for it (a block's own state change keeps them).
    pub(super) fn forget_block_entity(&mut self, [x, y, z]: [i32; 3]) {
        let packed_xz = ((x & 15) << 4 | (z & 15)) as i8;
        if let Some(infos) = self.block_entities.get_mut(&(x >> 4, z >> 4)) {
            infos.retain(|info| (info.packed_xz, i32::from(info.y)) != (packed_xz, y));
        }
        self.world.shulkers.remove(&[x, y, z]);
        self.world.block_entities.remove(&(x, y, z));
    }

    /// The column `key` goes, or is sent again: so do its block entities.
    fn unload_block_entities(&mut self, key: (i32, i32)) {
        self.world
            .shulkers
            .retain(|[x, _, z], _| (*x >> 4, *z >> 4) != key);
        self.block_entities.remove(&key);
        if !self.world.block_entities.is_empty() {
            self.world.block_entities.unload_chunks(&[key]);
        }
    }

    /// A block with a block entity placed at `pos` (`LevelChunk.setBlockState`): the travel makes
    /// its block entity, with the data sent for it since, if any.
    pub(super) fn placed_block_entity(&mut self, pos: [i32; 3], block_name: &str) {
        let placed = play::BlockEntityData {
            pos,
            kind: -1,
            tag: horizon_core::nbt::Tag::End,
        };
        self.block_entity_data(placed, true, block_name, None);
    }

    /// The mod block entity at `pos` in `self.world.block_entities`, which viewed meshing
    /// snapshots: merged with `tag` when the kind resolves to the declared type on a valid block,
    /// or created empty when `create` is true and none of that type is there.
    pub(super) fn sync_mod_block_entity(
        &mut self,
        pos: [i32; 3],
        block_name: &str,
        kind_name: Option<&str>,
        tag: &horizon_core::nbt::Tag,
        create: bool,
    ) {
        let Some(declared) = horizon_client::block_entity_types::type_for(block_name) else {
            return;
        };
        // A water cauldron's holder exists only once data of its declared type arrives, as in
        // the player's level; placing the block or listing it in a chunk makes none.
        if block_name == horizon_client::block_entity_types::WATER_CAULDRON
            && kind_name != Some(declared)
        {
            return;
        }
        let merged = match (kind_name, tag) {
            (Some(kind), horizon_core::nbt::Tag::Compound(fields))
                if kind == declared
                    && horizon_client::block_entity_types::valid(block_name, kind)
                        == Some(true) =>
            {
                Some(fields)
            }
            _ => None,
        };
        let key = (pos[0], pos[1], pos[2]);
        let mut same_type = false;
        let mut changed = false;
        if let Some(horizon_client::containers::BlockEntity::Mod(entity)) =
            self.world.block_entities.get_mut(&key)
            && entity.id() == declared
        {
            same_type = true;
            if let Some(fields) = merged {
                let before = entity.revision();
                entity.merge_update_tag(fields);
                changed = entity.revision() != before;
            }
        }
        if changed {
            self.world.mark_block_dirty(pos[0], pos[1], pos[2]);
        }
        if same_type || !create {
            return;
        }
        let fields = horizon_client::containers::ModBlockEntityFields {
            nbt: merged.cloned().unwrap_or_default(),
            ..Default::default()
        };
        self.world.block_entities.insert(
            key,
            horizon_client::containers::BlockEntity::Mod(Box::new(
                horizon_client::containers::ModBlockEntity::new(declared.to_owned(), fields),
            )),
        );
        self.world.mark_block_dirty(pos[0], pos[1], pos[2]);
    }

    /// Puts a resident column's cached mod block entities into `self.world.block_entities`, as
    /// the player's level loads them from its chunk packet.
    pub(super) fn install_chunk_mod_block_entities(
        &mut self,
        column: (i32, i32),
        facts: &horizon_client::blocks::BlockFacts,
        builtin: &horizon_protocol::registry::Builtin,
    ) {
        if !self.world.chunks.contains_key(&column) {
            return;
        }
        let Some(infos) = self.block_entities.get(&column).cloned() else {
            return;
        };
        let (x, z) = column;
        for info in infos {
            let pos = [
                x * 16 + i32::from(info.packed_xz as u8 >> 4),
                i32::from(info.y),
                z * 16 + i32::from(info.packed_xz as u8 & 15),
            ];
            let state = self.world.block(pos[0], pos[1], pos[2]);
            let block_name = &facts.get(state).name;
            let kind_name = builtin
                .get("minecraft:block_entity_type")
                .and_then(|ids| ids.name(info.kind));
            self.sync_mod_block_entity(pos, block_name, kind_name, &info.tag, true);
        }
    }

    /// `handleBlockEntityData`: a block entity's data, kept for the column that holds it, when
    /// the column listed a block entity there or `entity_block`, the block there now has one (a
    /// block entity placed since). Other data is dropped, as by the vanilla client, so what a
    /// world keeps is bounded by its columns' block-entity blocks.
    pub(super) fn block_entity_data(
        &mut self,
        p: play::BlockEntityData,
        entity_block: bool,
        block_name: &str,
        kind_name: Option<&str>,
    ) {
        let [x, y, z] = p.pos;
        let Ok(y16) = i16::try_from(y) else {
            return;
        };
        let packed_xz = ((x & 15) << 4 | (z & 15)) as i8;
        let at = |info: &BlockEntityInfo| info.packed_xz == packed_xz && info.y == y16;
        let column = (x >> 4, z >> 4);
        if !self.world.chunks.contains_key(&column) {
            return;
        }
        let accepted = {
            let infos = self.block_entities.entry(column).or_default();
            let info = BlockEntityInfo {
                packed_xz,
                y: y16,
                kind: p.kind,
                tag: p.tag.clone(),
            };
            match infos.iter_mut().find(|i| at(i)) {
                Some(kept) => {
                    *kept = info;
                    true
                }
                None if entity_block => {
                    infos.push(info);
                    true
                }
                None => false,
            }
        };
        if accepted {
            self.sync_mod_block_entity(p.pos, block_name, kind_name, &p.tag, true);
        }
    }
}

/// The state a server's block update leaves: one the client lacks reads as air.
pub(super) fn stored_state(state: i32) -> BlockStateId {
    let state = state.max(0) as u32;
    BlockStateId(if known_block_state(state) { state } else { 0 })
}

/// The worlds a connection views (`Remote::viewed`), by the slot an `open` bound each level to
/// (`horizon_protocol::viewed_levels`, revision 4).
#[derive(Default)]
pub(in crate::game) struct ViewedWorlds {
    /// Each bound slot's world, with the epoch of the `open` or travel swap that bound it.
    pub(super) worlds: FxHashMap<i32, (i32, ViewedWorld)>,
    pub(in crate::game) wanted: FxHashSet<mod_api::DimensionKey>,
    pub(super) meshing: Option<ViewedMeshing>,
    /// The newest epoch an `open` or a travel swap gave on this connection. Dropping every world
    /// leaves it: the server's counter goes on.
    latest: Option<i32>,
    /// The world of the level a travel just left, with the slot of the level entered: it waits
    /// for the server's `swap` right after the Respawn, which binds it there.
    left: Option<(i32, ViewedWorld)>,
}

/// Where a `run` or `close` of a slot at an epoch goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum Binding {
    /// The slot is bound with that epoch: to its world.
    Live,
    /// An epoch no newer than the latest that the slot is not bound with: a packet of a level the
    /// slot no longer holds, dropped.
    Stale,
    /// An epoch newer than any `open` gave: a server's error.
    Unknown,
}

impl ViewedWorlds {
    /// A viewed lid stays non-sturdy through its closing animation. No local entities are pushed.
    pub(in crate::game) fn tick_shulkers(
        &mut self,
        anims: &horizon_client::block_entity_anim::BlockEntityAnims,
    ) {
        use horizon_client::block_entity_anim::{ShulkerStatus, Ticker};
        for (_, view) in self.worlds.values_mut() {
            view.entities.ticks = view.entities.ticks.saturating_add(1);
            let mut lids = std::mem::take(&mut view.world.shulkers);
            lids.retain(|&pos, lid| {
                let [x, y, z] = pos;
                let Some(Ticker::Shulker { facing }) = anims.ticker(view.world.block(x, y, z).0)
                else {
                    return false;
                };
                lid.tick(pos, facing);
                lid.status != ShulkerStatus::Closed
            });
            view.world.shulkers = lids;
        }
    }
    /// Where a `run` or `close` of `slot` at `epoch` goes.
    pub(in crate::game) fn binding(&self, slot: i32, epoch: i32) -> Binding {
        if self.latest.is_none_or(|latest| epoch > latest) {
            return Binding::Unknown;
        }
        match self.worlds.get(&slot) {
            Some((bound, _)) if *bound == epoch => Binding::Live,
            _ => Binding::Stale,
        }
    }
    /// Whether an `open` at `epoch` is newer than every epoch given before, as each must be.
    pub(in crate::game) fn is_new(&self, epoch: i32) -> bool {
        self.latest.is_none_or(|latest| epoch > latest)
    }
    /// How many levels it views.
    #[cfg(test)]
    pub(in crate::game) fn len(&self) -> usize {
        self.worlds.len()
    }
    pub(in crate::game) fn get_mut(&mut self, level: i32) -> Option<&mut ViewedWorld> {
        self.worlds.get_mut(&level).map(|(_, world)| world)
    }
    /// The key of the level named `level`, while the server keeps it open: what `host.level`
    /// hands a client mod for it.
    pub(in crate::game) fn key_of(&self, level: &str) -> Option<mod_api::DimensionKey> {
        self.worlds
            .values()
            .find(|(_, w)| w.level == level)
            .map(|(_, w)| w.key)
    }
    /// The world of the level `key` names, while the server keeps it open: what a client mod's
    /// reads through its handle read.
    pub(in crate::game) fn world_of(&self, key: mod_api::DimensionKey) -> Option<&World> {
        self.worlds
            .values()
            .find(|(_, w)| w.key == key)
            .map(|(_, w)| &w.world)
    }
    /// The slot of the level named `level`, if the client views it.
    pub(in crate::game) fn slot_of(&self, level: &str) -> Option<i32> {
        self.worlds
            .iter()
            .find(|(_, (_, w))| w.level == level)
            .map(|(&slot, _)| slot)
    }
    /// The world of `slot`, if one is bound to it.
    pub(in crate::game) fn get(&self, slot: i32) -> Option<&ViewedWorld> {
        self.worlds.get(&slot).map(|(_, world)| world)
    }
    /// Binds `slot` to `world` at `epoch`, replacing any world it held: an `open` starts afresh.
    pub(in crate::game) fn insert(&mut self, slot: i32, epoch: i32, world: ViewedWorld) {
        self.latest = Some(self.latest.map_or(epoch, |latest| latest.max(epoch)));
        if let Some((_, old)) = self.worlds.insert(slot, (epoch, world)) {
            self.forget_sections(&old);
            free(old);
        }
    }
    /// Takes `slot`'s world out, whole: a travel into it (`switch`).
    pub(in crate::game) fn take(&mut self, slot: i32) -> Option<ViewedWorld> {
        let (_, world) = self.worlds.remove(&slot)?;
        self.forget_sections(&world);
        Some(world)
    }
    /// Drops `slot`'s world (`close`), releasing the slot; false when it held none.
    pub(in crate::game) fn remove(&mut self, slot: i32) -> bool {
        let Some((_, world)) = self.worlds.remove(&slot) else {
            return false;
        };
        self.forget_sections(&world);
        free(world);
        true
    }
    /// Drops every world: a Login, a Respawn or a new configuration phase. The epochs go on.
    pub(in crate::game) fn clear(&mut self) {
        self.meshing = None;
        for (_, (_, world)) in self.worlds.drain() {
            free(world);
        }
        if let Some((_, world)) = self.left.take() {
            free(world);
        }
    }
    /// Keeps `world`, the level a travel left, until the `swap` that binds it to `slot`, the slot
    /// of the level entered.
    pub(in crate::game) fn hold_left(&mut self, slot: i32, world: ViewedWorld) {
        if let Some((_, old)) = self.left.replace((slot, world)) {
            self.forget_sections(&old);
            free(old);
        }
    }
    /// The server's `swap`: binds the level a travel left to `slot` at `epoch`. False when the
    /// client made no travel swap to `slot`, which it refuses.
    pub(in crate::game) fn bind_left(&mut self, slot: i32, epoch: i32) -> bool {
        match self.left.take() {
            Some((held, world)) if held == slot => {
                self.insert(slot, epoch, world);
                true
            }
            other => {
                self.left = other;
                false
            }
        }
    }
    fn forget_sections(&mut self, world: &ViewedWorld) {
        if let Some(meshing) = &mut self.meshing {
            meshing.forget(world.id);
        }
    }
}

/// A world given up: its columns are freed off the game thread when there are many.
fn free(mut world: ViewedWorld) {
    let chunks = std::mem::take(&mut world.world.chunks);
    let count = chunks.len();
    horizon_client::chunk::free_columns(chunks, count);
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::{
        chunk::{ChunkData, LightData, Paletted, Section, Strategy},
        packets::play,
        registry::DimensionType,
    };

    /// A column of stone at `x, 0`, unlit.
    fn column(x: i32) -> C {
        let overworld = DimensionType::vanilla("minecraft:overworld");
        let section = Section {
            non_empty: 4096,
            fluids: 0,
            states: Paletted::from_values(&[1; 4096], Strategy::Blocks, 16),
            biomes: Paletted::from_values(&[1; 64], Strategy::Biomes, 2),
        };
        C::LevelChunkWithLight(play::LevelChunkWithLight {
            x,
            z: 0,
            chunk: ChunkData {
                heightmaps: Vec::new(),
                buffer: ChunkData::from_sections(&vec![section; overworld.sections()]),
                block_entities: Vec::new(),
            },
            light: LightData {
                sky_mask: Vec::new(),
                block_mask: Vec::new(),
                empty_sky_mask: Vec::new(),
                empty_block_mask: Vec::new(),
                sky: Vec::new(),
                block: Vec::new(),
            },
        })
    }

    /// A world full at its cap, here 2048 columns, takes a column it holds again, refuses a new
    /// one, and takes it once the server forgot another.
    #[test]
    fn a_viewed_world_holds_at_most_2048_columns() {
        let overworld = DimensionType::vanilla("minecraft:overworld");
        let format = Arc::new(ChunkFormat::new(&overworld, vec![0, 7, 9], 2));
        let mut viewed = ViewedWorld::new(
            "minecraft:the_nether".into(),
            format,
            None,
            World::new(BlockStateId(0), 1),
            2048,
        );
        for x in 0..2048 {
            viewed.apply(column(x)).unwrap();
        }
        assert_eq!(viewed.world.chunks.len(), 2048);
        // A replacement is no new column.
        assert_eq!(viewed.apply(column(17)), Ok(()));
        assert_eq!(viewed.world.chunks.len(), 2048);
        assert_eq!(
            viewed.apply(column(2048)),
            Err(RouteError::TooManyColumns(2048))
        );
        assert!(!viewed.world.chunks.contains_key(&(2048, 0)));
        let forget = C::ForgetLevelChunk(play::ForgetLevelChunk { pos: [5, 0] });
        viewed.apply(forget).unwrap();
        assert_eq!(viewed.apply(column(2048)), Ok(()));
        assert!(viewed.world.chunks.contains_key(&(2048, 0)));
        assert_eq!(viewed.world.chunks.len(), 2048);
    }

    /// A time update with no clocks moves the retained clock on by the game time since the last
    /// update at its rate, as the player's own level's does: 1000 at time 100, then an empty
    /// update at time 120, is 1020. A clock at half rate carries its half tick.
    #[test]
    fn an_empty_time_update_moves_the_retained_clock_on() {
        let overworld = DimensionType::vanilla("minecraft:overworld");
        let format = Arc::new(ChunkFormat::new(&overworld, vec![0, 7, 9], 2));
        let mut viewed = ViewedWorld::new(
            "minecraft:the_end".into(),
            format,
            Some(3),
            World::new(BlockStateId(0), 1),
            2048,
        );
        let time = |game_time, clocks| C::SetTime(play::SetTime { game_time, clocks });
        let clock = |clock, total_ticks, rate| ClockState {
            clock,
            total_ticks,
            partial_tick: 0.0,
            rate,
        };
        viewed
            .apply(time(100, vec![clock(0, 7, 1.0), clock(3, 1000, 1.0)]))
            .unwrap();
        assert_eq!(viewed.world.day_time, 1000);
        viewed.apply(time(120, Vec::new())).unwrap();
        assert_eq!(viewed.world.day_time, 1020);
        assert_eq!(viewed.world.game_time, 120);
        viewed.apply(time(120, vec![clock(3, 2000, 0.5)])).unwrap();
        viewed.apply(time(123, Vec::new())).unwrap();
        assert_eq!(viewed.world.day_time, 2001);
        viewed.apply(time(124, Vec::new())).unwrap();
        assert_eq!(viewed.world.day_time, 2002);
    }

    /// A server's times that would overflow are refused with a fixed reason and change nothing:
    /// the minimum game time then the maximum, and a retained clock at the maximum moved on a
    /// tick.
    #[test]
    fn a_time_past_the_range_of_a_long_is_refused() {
        let overworld = DimensionType::vanilla("minecraft:overworld");
        let format = Arc::new(ChunkFormat::new(&overworld, vec![0, 7, 9], 2));
        let fresh = || {
            ViewedWorld::new(
                "minecraft:the_end".into(),
                format.clone(),
                Some(3),
                World::new(BlockStateId(0), 1),
                2048,
            )
        };
        let mut viewed = fresh();
        let time = |game_time, clocks| C::SetTime(play::SetTime { game_time, clocks });
        viewed.apply(time(i64::MIN, Vec::new())).unwrap();
        assert_eq!(
            viewed.apply(time(i64::MAX, Vec::new())),
            Err(RouteError::ClockOverflow)
        );
        assert_eq!(viewed.world.game_time, i64::MIN);
        assert_eq!(
            RouteError::ClockOverflow.to_string(),
            "horizon:levels: a viewed level's time past its range"
        );
        let full = ClockState {
            clock: 3,
            total_ticks: i64::MAX,
            partial_tick: 0.0,
            rate: 1.0,
        };
        let mut viewed = fresh();
        viewed.apply(time(100, vec![full])).unwrap();
        assert_eq!(viewed.world.day_time, i64::MAX);
        assert_eq!(
            viewed.apply(time(101, Vec::new())),
            Err(RouteError::ClockOverflow)
        );
        assert_eq!(
            (viewed.world.game_time, viewed.world.day_time),
            (100, i64::MAX)
        );
    }
}
