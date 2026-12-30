//! A server mod's bulk block edit (`edit_blocks`): its palette and
//! filters compile to the command matcher, its heights read, and its runs made
//! at once through `World::edit_runs`, with what `fill ... strict` does for
//! the block entities and the watched blocks of each block changed.
use super::Game;
use horizon_client::{
    block_edit::Run,
    chunk::{Chunk, ColumnLayout},
    containers::BlockEntity,
    fast_hash::{FxHashMap, FxHashSet},
    world::World,
};
use horizon_world::{
    heightmap::HeightmapType, registry::BlockStateId, worldgen::terrain::TerrainBlockStates,
};
use mod_api::BlockEdit;
use mod_api::ColumnBlocks;
use mod_api::Heightmap;
use std::sync::Arc;

/// A change `World::edit_runs` reported: position, previous and new state.
type Tracked = ((i32, i32, i32), u32, u32);

impl Game<'_> {
    /// Make a mod's block edit; how many blocks changed, or why none did.
    /// Every palette entry, filter and run is checked before anything
    /// changes: an invalid typed state or predicate (NBT cannot be represented),
    /// a run naming a palette entry
    /// or filter past the end, or more than 65536 filters, and nothing is
    /// made.
    pub(super) fn apply_block_edit(&mut self, edit: &BlockEdit) -> Result<u64, String> {
        let super::api_values::block_edit::PreparedBlockEdit { palette, filters } =
            super::api_values::block_edit::prepare(edit)?;
        let runs = resolve_runs(edit, &palette, filters.len(), |h, x, z| {
            self.edit_height(h, x, z)
        })?;
        // (what the registry, the tags and the facts tell of a state, beside the world being changed)
        self.ensure_stateful_entity_table();
        let stateful = self.world.block_entities.stateful_entities();
        let registry = &self.pack.assets.registry;
        // (the tags as `block_matches` reads them for commands)
        let world_items = match &self.world_tables {
            Some(t) => &t.items,
            None => self.res.items(),
        };
        let tags = [&self.res.items().block_tags, &world_items.block_tags];
        let facts = self.res.facts();
        // A mod hearing `block_changed_by` hears every block the edit changes.
        let heard = super::block_change_cause::heard() && self.native_authoritative();
        let watched = std::mem::take(&mut self.world.watched);
        let kept = |s: u32| {
            let f = facts.get(BlockStateId(s));
            watched.get(s as usize).copied().unwrap_or(false)
                || f.block_entity
                || stateful.get(s as usize).copied().unwrap_or(false)
                || BlockEntity::for_block(&f.name).is_some()
        };
        let mut out = self.world.edit_runs(
            &runs,
            |f, s| {
                super::commands::block_input_matches(
                    registry,
                    tags,
                    &filters[f as usize],
                    BlockStateId(s),
                )
            },
            |s| heard || kept(s),
        );
        // Only the changes the edit tracks for itself go on to the block entities below; the
        // others were tracked for `block_changed_by` alone, which hears every change in the
        // order it was written (one position can change more than once).
        let heard_all: Vec<Tracked> = if heard {
            let all = std::mem::take(&mut out.tracked);
            out.tracked = all
                .iter()
                .copied()
                .filter(|&(_, old, new)| kept(old) || kept(new))
                .collect();
            all
        } else {
            Vec::new()
        };
        self.world.watched = watched;
        // The block entities the new blocks bring, as `native_set_block` makes them (a mod block's own
        // included), each made for the write that puts it in place. The names and the block
        // entities before the edit are read first, as the factory borrows the game mutably.
        let names: FxHashMap<u32, Arc<str>> = out
            .tracked
            .iter()
            .flat_map(|&(_, old, new)| [old, new])
            .map(|s| (s, self.res.facts().get(BlockStateId(s)).name.clone()))
            .collect();
        let fits_before: Vec<bool> = out
            .tracked
            .iter()
            .map(|&(pos, _, new)| {
                self.world
                    .block_entities
                    .get(&pos)
                    .is_some_and(|e| e.fits(&names[&new]))
            })
            .collect();
        let mut made = prepare_block_entities(
            &out.tracked,
            |s| names[&s].clone(),
            |index| fits_before[index],
            |state| self.new_block_entity_for_state(BlockStateId(state)),
        );
        // The block entity each tracked change takes away, saved as it goes: a position written
        // twice gives the instance the edit placed there, never a new one, and the factory runs
        // only for the placements.
        let mut taken = vec![None; if heard { out.tracked.len() } else { 0 }];
        let facts = self.res.facts();
        let removed = replace_block_entities(
            &mut self.world,
            &out.tracked,
            |s| facts.get(BlockStateId(s)).name.clone(),
            |index, _| made.get_mut(index).and_then(Option::take),
            |world, index, pos, entity, was| {
                if let Some(slot) = taken.get_mut(index) {
                    *slot = super::native_block_entity_refs::save_without_metadata(
                        world, pos, entity, was,
                    );
                }
            },
        );
        // What `block_changed_by` hears: every change in order, each with the block entity it
        // took away. The tracked changes are the heard ones with the others left out, in order;
        // a change is kept by its blocks alone, so two equal changes are both kept or both left
        // out, and matching in order can't hand one the other's entity.
        let heard_changes: Vec<_> = if heard {
            let mut tracked = out.tracked.iter().zip(taken).peekable();
            heard_all
                .iter()
                .map(|&change @ ((x, y, z), old, new)| {
                    let entity = tracked
                        .next_if(|(kept, _)| **kept == change)
                        .and_then(|(_, entity)| entity);
                    (x, y, z, old, new, entity)
                })
                .collect()
        } else {
            Vec::new()
        };
        for pos in removed {
            self.jukebox_removed(pos);
        }
        if !heard_changes.is_empty() {
            let cause =
                super::block_change_cause::api_cause(horizon_world::level::change_cause::current());
            self.with_level(|_, level, _| {
                for (x, y, z, old, new, entity) in heard_changes {
                    level.native_block_changed_by(
                        level.dimension,
                        horizon_core::position::BlockPos::new(x, y, z),
                        BlockStateId(old),
                        BlockStateId(new),
                        &cause,
                        entity,
                    );
                }
            });
        }
        Ok(out.changed)
    }

    /// Each column's height on `h` as `edit_height` reads it, none where its chunk is not loaded.
    pub(super) fn loaded_column_heights(
        &self,
        columns: &[(i32, i32)],
        h: Heightmap,
    ) -> Vec<Option<i32>> {
        loaded_heights(&self.world, columns, |x, z| self.edit_height(h, x, z))
    }

    pub(super) fn loaded_column_height(&self, chunk: &Chunk, h: Heightmap, x: i32, z: i32) -> i32 {
        let properties = &self.pack.assets.properties;
        loaded_chunk_height(
            chunk,
            h,
            (x, z),
            |s| self.res.facts().is_air(s),
            |t, s| t.is_opaque(properties.heightmap_state(s)),
        )
    }

    /// Each column's height on `h` (none where its chunk is not loaded) and its blocks from `below` under it to
    /// `above` - 1 over it, bottom first (air outside the column and where it is not loaded), as indices into the
    /// full states seen, with the biome's grass, foliage and water tints at the column's top (0 where it is not loaded;
    /// unblended). `Err`, reading nothing, when `below + above` is 0 or more than the level's height, or the read
    /// would be more than `MAX_READ` blocks.
    pub(super) fn read_loaded_block_columns(
        &self,
        columns: &[(i32, i32)],
        h: Heightmap,
        below: u32,
        above: u32,
    ) -> Result<ColumnBlocks, String> {
        read_size(columns.len(), below, above, self.world.layout().height())?;
        let bases = self.loaded_column_heights(columns, h);
        let (palette, blocks) = column_blocks(&self.world, columns, &bases, below, above)
            .ok_or("the read is too big")?;
        let biomes = self.res.biomes();
        let mut tints = Vec::with_capacity(columns.len() * 3);
        for (&(x, z), base) in columns.iter().zip(&bases) {
            // (the biome tints at the column's top, as the block there is tinted)
            match base.and_then(|b| {
                self.world
                    .chunks
                    .get(&(x >> 4, z >> 4))
                    .map(|c| c.biome(x, b - 1, z))
            }) {
                Some(id) => {
                    let b = biomes.get(id);
                    tints.extend([
                        biomes.grass(id, f64::from(x), f64::from(z)),
                        b.foliage,
                        b.water,
                    ]);
                }
                None => tints.extend([0, 0, 0]),
            }
        }
        Ok(ColumnBlocks {
            palette: super::api_values::block_edit::column_palette(palette)?,
            bases,
            blocks,
            tints,
        })
    }

    /// One above the highest block of column (x, z) that counts on heightmap `h`, or the bottom of the column (also
    /// where it is not loaded).
    fn edit_height(&self, h: Heightmap, x: i32, z: i32) -> i32 {
        self.edit_height_in(&self.world, h, x, z)
    }
    /// `edit_height` read in `world`, the level in place's or a parked one's.
    pub(in crate::game) fn edit_height_in(
        &self,
        world: &World,
        h: Heightmap,
        x: i32,
        z: i32,
    ) -> i32 {
        let properties = &self.pack.assets.properties;
        column_height(
            world,
            h,
            (x, z),
            |s| self.res.facts().is_air(s),
            |t, s| t.is_opaque(properties.heightmap_state(s)),
        )
    }
}

/// The most blocks one `read_columns` reads (2 MiB of indices): it runs on the
/// server tick, so a mod reads a big area in pieces.
pub(super) const MAX_READ: usize = 1 << 20;
/// The most columns one `surface_heights` reads.
pub(super) const MAX_COLUMNS: usize = 1 << 16;

/// The blocks a column read of `columns` columns, `below` + `above` each,
/// reads, or why it can't: a span of 0 or more than `height` (the level's),
/// or the whole more than `MAX_READ`.
fn read_size(columns: usize, below: u32, above: u32, height: i32) -> Result<usize, String> {
    let per = below
        .checked_add(above)
        .filter(|&per| per > 0 && i64::from(per) <= i64::from(height))
        .ok_or_else(|| format!("below + above must be 1 to {height}, the level's height"))?;
    columns
        .checked_mul(per as usize)
        .filter(|&n| n <= MAX_READ)
        .ok_or_else(|| {
            format!("the read is more than {MAX_READ} blocks: read fewer columns a call")
        })
}

/// One above the highest block of column `(x, z)` on heightmap `h`, or its build floor.
fn column_height(
    world: &World,
    h: Heightmap,
    (x, z): (i32, i32),
    air: impl Fn(BlockStateId) -> bool,
    counts: impl Fn(HeightmapType, BlockStateId) -> bool,
) -> i32 {
    world.chunks.get_chunk(x >> 4, z >> 4).map_or_else(
        || world.layout().min_y(),
        |chunk| loaded_chunk_height(chunk, h, (x, z), air, counts),
    )
}

/// The retained chunk version, shared by height queries and the bulk client surface read.
fn loaded_chunk_height(
    chunk: &Chunk,
    h: Heightmap,
    (x, z): (i32, i32),
    air: impl Fn(BlockStateId) -> bool,
    counts: impl Fn(HeightmapType, BlockStateId) -> bool,
) -> i32 {
    if h == Heightmap::WorldSurface {
        return chunk.world_surface(x, z, |s| air(BlockStateId(s)));
    }
    // (as `rain_height` reads it: both others count only blocks that block motion, so they are at or under it)
    let top = chunk.motion_blocking(x & 15, z & 15, |s| {
        counts(HeightmapType::MotionBlocking, BlockStateId(s))
    });
    let kind = match h {
        Heightmap::MotionBlockingNoLeaves => HeightmapType::MotionBlockingNoLeaves,
        Heightmap::OceanFloor => HeightmapType::OceanFloor,
        _ => return top,
    };
    let bottom = chunk.min_y();
    let mut y = top;
    while y > bottom && !counts(kind, chunk.block(x & 15, y - 1, z & 15)) {
        y -= 1;
    }
    y
}

/// The chunk of each column, looking it up only once for a run of columns in it.
pub(super) fn loaded_columns<'a>(
    world: &'a World,
    columns: &'a [(i32, i32)],
) -> impl Iterator<Item = (i32, i32, Option<&'a Chunk>)> + 'a {
    let mut last = None;
    columns.iter().map(move |&(x, z)| {
        let key = (x >> 4, z >> 4);
        let chunk = match last {
            Some((k, c)) if k == key => c,
            _ => {
                let c = world.chunks.get_chunk(key.0, key.1);
                last = Some((key, c));
                c
            }
        };
        (x, z, chunk)
    })
}

/// `height(x, z)` of each column, none where its chunk is not loaded.
fn loaded_heights(
    world: &World,
    columns: &[(i32, i32)],
    height: impl Fn(i32, i32) -> i32,
) -> Vec<Option<i32>> {
    loaded_columns(world, columns)
        .map(|(x, z, chunk)| chunk.map(|_| height(x, z)))
        .collect()
}

/// The blocks of each column from `below` under its base to `above` - 1 over
/// it, bottom first, as indices into full numeric states: air outside the
/// column's chunk's own height and where there is no base. None, reading
/// nothing, past `read_size`'s bound.
fn column_blocks(
    world: &World,
    columns: &[(i32, i32)],
    bases: &[Option<i32>],
    below: u32,
    above: u32,
) -> Option<(Vec<BlockStateId>, Vec<u16>)> {
    let total = read_size(
        columns.len(),
        below,
        above,
        ColumnLayout::HIGHEST_Y + 1 - ColumnLayout::LOWEST_Y,
    )
    .ok()?;
    let per = (below + above) as usize;
    let mut blocks = Vec::with_capacity(total);
    let mut palette: Vec<BlockStateId> = Vec::new();
    // A full state's palette index, worked out once per distinct state.
    let mut seen: FxHashMap<u32, u16> = FxHashMap::default();
    let mut index = |s: BlockStateId| -> Option<u16> {
        if let Some(&index) = seen.get(&s.0) {
            return Some(index);
        }
        let index = u16::try_from(palette.len()).ok()?;
        palette.push(s);
        seen.insert(s.0, index);
        Some(index)
    };
    for (&(x, z), base) in columns.iter().zip(bases) {
        let chunk = world.chunks.get(&(x >> 4, z >> 4));
        match (base, chunk) {
            (Some(b), Some(chunk)) => {
                let (bottom, top) = (chunk.min_y(), chunk.max_y());
                let y0 = i64::from(*b) - i64::from(below);
                for y in y0..y0 + per as i64 {
                    let s = match i32::try_from(y) {
                        Ok(y) if (bottom..top).contains(&y) => chunk.block(x & 15, y, z & 15),
                        _ => world.air,
                    };
                    blocks.push(index(s)?);
                }
            }
            _ => {
                let air = index(world.air)?;
                blocks.extend(std::iter::repeat_n(air, per));
            }
        }
    }
    Some((palette, blocks))
}

/// `edit`'s runs as `World::edit_runs` takes them: each palette entry `block`
/// as its state in `palette`, each `y` counted from `height(surface, x, z)`
/// when the run names a heightmap (read before any change, once a column).
/// Err, with nothing resolved, for a run naming a palette entry or a filter
/// past the end, or for more filters than a run can name (65536).
fn resolve_runs(
    edit: &BlockEdit,
    palette: &[u32],
    filters: usize,
    mut height: impl FnMut(Heightmap, i32, i32) -> i32,
) -> Result<Vec<Run>, String> {
    if filters > usize::from(u16::MAX) + 1 {
        return Err(format!("{filters} filters: 65536 at most"));
    }
    let mut heights: FxHashMap<(i32, i32, u8), i32> = FxHashMap::default();
    let mut runs = Vec::with_capacity(edit.runs.len());
    for (i, r) in edit.runs.iter().enumerate() {
        let Some(&state) = usize::try_from(r.block).ok().and_then(|b| palette.get(b)) else {
            return Err(format!(
                "run {i}: palette entry {} of {}",
                r.block,
                palette.len()
            ));
        };
        let only = match r.only {
            None => None,
            Some(f) if (f as usize) < filters => Some(f as u16),
            Some(f) => return Err(format!("run {i}: filter {f} of {filters}")),
        };
        if r.height == 0 {
            continue;
        }
        let base = match r.surface {
            None => i64::from(r.y),
            Some(h) => {
                let top = *heights
                    .entry((r.x, r.z, h as u8))
                    .or_insert_with(|| height(h, r.x, r.z));
                i64::from(top) + i64::from(r.y)
            }
        };
        let clamp = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        runs.push(Run {
            x: r.x,
            z: r.z,
            y0: clamp(base),
            y1: clamp(base + i64::from(r.height) - 1),
            state,
            only,
        });
    }
    Ok(runs)
}

#[allow(dead_code, reason = "native mods can declare this internal")]
fn make_block_entities<S: Eq + std::hash::Hash>(
    states: &[S],
    mut make: impl FnMut(&S) -> Option<BlockEntity>,
) -> Vec<Option<BlockEntity>> {
    let mut none: FxHashSet<&S> = FxHashSet::default();
    states
        .iter()
        .map(|n| {
            if none.contains(n) {
                return None;
            }
            let entity = make(n);
            if entity.is_none() {
                none.insert(n);
            }
            entity
        })
        .collect()
}

/// What `fill ... strict` does for the block entities and the watched blocks
/// of `tracked`'s changes: the watched writes recorded, the block entities
/// told of their new state, and where a different block replaced the block,
/// its block entity removed (as `place_state` does) and `new_entity(index, name)`'s,
/// if any, put in its place. Returns the positions whose block was replaced
/// (a jukebox there stops).
/// The block entity each of `tracked`'s changes puts in place, by its index: made in order where
/// the change needs a fresh one by the block entity at that step, as `replace_block_entities`
/// decides it (a different block, or none there that fits the new one), so each write gets the
/// one made for it; vanilla calls `EntityBlock.newBlockEntity` for each (a mod's may number its
/// instances). `fits_before(index)` tells whether the block entity at that change's position
/// before the edit fits its new block; a state whose block makes none (stone) is asked once.
fn prepare_block_entities(
    tracked: &[Tracked],
    name: impl Fn(u32) -> Arc<str>,
    fits_before: impl Fn(usize) -> bool,
    mut make: impl FnMut(u32) -> Option<BlockEntity>,
) -> Vec<Option<BlockEntity>> {
    let mut none: FxHashSet<u32> = FxHashSet::default();
    // A position's block entity after the changes so far: the change that made it, None for none.
    let mut placed: FxHashMap<(i32, i32, i32), Option<usize>> = FxHashMap::default();
    let mut made: Vec<Option<BlockEntity>> = Vec::with_capacity(tracked.len());
    for (index, &(pos, old, new)) in tracked.iter().enumerate() {
        let now = name(new);
        let fits = match placed.get(&pos) {
            Some(&Some(at)) => made[at].as_ref().is_some_and(|e| e.fits(&now)),
            Some(None) => false,
            None => fits_before(index),
        };
        let mut entity = None;
        if name(old) != now || !fits {
            if !none.contains(&new) {
                entity = make(new);
                if entity.is_none() {
                    none.insert(new);
                }
            }
            placed.insert(pos, entity.is_some().then_some(index));
        }
        made.push(entity);
    }
    made
}

/// Applies the block entity side of each tracked change in order. `taking` sees the block entity a
/// change of block takes away (`tracked` index, position, entity, the old block's name) before
/// anything touches it.
fn replace_block_entities(
    world: &mut World,
    tracked: &[Tracked],
    name: impl Fn(u32) -> Arc<str>,
    mut new_entity: impl FnMut(usize, &str) -> Option<BlockEntity>,
    mut taking: impl FnMut(&World, usize, (i32, i32, i32), &BlockEntity, &str),
) -> Vec<[i32; 3]> {
    let mut replaced = Vec::new();
    for (index, &((x, y, z), old, new)) in tracked.iter().enumerate() {
        let (was, now) = (name(old), name(new));
        if was != now
            && let Some(entity) = world.block_entities.get(&(x, y, z))
        {
            taking(world, index, (x, y, z), entity, &was);
        }
        let watches = |id: u32| world.watched.get(id as usize).copied().unwrap_or(false);
        if watches(old) || watches(new) {
            world.watched_writes.push(((x, y, z), old, new));
        }
        world.block_entities.state_changed((x, y, z), old, new);
        if was != now {
            replaced.push([x, y, z]);
        }
        // LevelChunk.setBlockState: the entity at the position keeps its
        // place only while it is valid for the block now there
        // (`BlockEntity.isValidBlockState`); a mismatched or missing one
        // makes way for the block's own.
        if was != now
            || !world
                .block_entities
                .get(&(x, y, z))
                .is_some_and(|e| e.fits(&now))
        {
            // `Level.removeBlockEntity`: what the level keeps beside the entity (its name,
            // lock, components and pending loot) goes with it, so the next one starts bare.
            if world.block_entities.remove(&(x, y, z)).is_some() {
                world.set_block_name((x, y, z), None);
                world.forget_block_entity_source((x, y, z));
            }
            world.clear_block_stack_id((x, y, z));
            if let Some(entity) = new_entity(index, &now) {
                world.block_entities.insert((x, y, z), entity);
            }
        }
    }
    replaced
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::chunk::Chunk;
    use mod_api::BlockRun;

    #[test]
    #[ignore = "daily"]
    fn typed_bulk_late_refusals_preserve_the_world_and_emit_no_changes() {
        use crate::game::api_values::TryIntoApi;
        use mod_api::{
            StateConstraint, StatePredicate, StatePredicateRecord, StatePredicateTarget,
        };
        crate::game::native_entity_refs::tests::with_game(|game| {
            // The shared fixture is unticked; expose the dedicated-server bulk surface.
            game.options.dedicated = Some(Vec::new());
            let dimension = game.dim.id().to_owned();
            game.world
                .chunks
                .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
            let registry = &game.pack.assets.registry;
            let air = registry.default_state("minecraft:air").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            let api_air = air.try_into_api().unwrap();
            let api_stone = stone.try_into_api().unwrap();
            let metadata = mod_api::__private::block_definitions().unwrap();
            let good = StatePredicate::block(metadata.as_ref(), api_air.block(), &[]).unwrap();
            let bad = StatePredicate::from(StatePredicateRecord::new(
                StatePredicateTarget::Block(api_air.block()),
                vec![StateConstraint::new("unknown", "true")],
            ));
            let mut edit = BlockEdit {
                palette: vec![api_stone],
                filters: vec![good, bad],
                runs: vec![BlockRun {
                    x: 0,
                    z: 0,
                    y: 64,
                    height: 1,
                    surface: None,
                    block: 0,
                    only: Some(0),
                }],
            };
            game.world.block_log = Some(Vec::new());
            assert_eq!(game.world.block(0, 64, 0), air);
            let refused = game.edit_blocks(&dimension, &edit);
            assert_eq!(
                game.world.block(0, 64, 0),
                air,
                "late filter refusal must preserve the world"
            );
            assert!(game.world.block_log.as_ref().unwrap().is_empty());
            assert!(refused.is_err());

            edit.filters.pop();
            edit.palette
                .push(mod_api::BlockStateRecord::new(api_stone.block(), u16::MAX).into());
            let refused = game.edit_blocks(&dimension, &edit);
            assert_eq!(
                game.world.block(0, 64, 0),
                air,
                "late palette refusal must preserve the world"
            );
            assert!(game.world.block_log.as_ref().unwrap().is_empty());
            assert!(refused.is_err());

            edit.palette.pop();
            assert_eq!(game.edit_blocks(&dimension, &edit), Ok(1));
            assert_eq!(
                game.world.block(0, 64, 0),
                stone,
                "the same valid run must actually mutate"
            );
            game.world.block_log = None;
        });
    }

    fn run(block: u32, only: Option<u32>) -> BlockRun {
        BlockRun {
            x: 1,
            z: 2,
            y: 3,
            height: 4,
            surface: None,
            block,
            only,
        }
    }
    fn edit(runs: Vec<BlockRun>) -> BlockEdit {
        BlockEdit {
            palette: vec![],
            filters: vec![],
            runs,
        }
    }

    #[test]
    fn runs_naming_entries_past_the_end_are_refused_whole() {
        let palette = [1, 0];
        let ok = resolve_runs(&edit(vec![run(1, Some(0))]), &palette, 1, |_, _, _| 0).unwrap();
        assert_eq!(
            ok,
            [Run {
                x: 1,
                z: 2,
                y0: 3,
                y1: 6,
                state: 0,
                only: Some(0),
            }]
        );
        // a bad run after a good one: nothing at all, and no height read
        let mut asked = 0;
        let mut bad = |runs| {
            resolve_runs(&edit(runs), &palette, 1, |_, _, _| {
                asked += 1;
                0
            })
        };
        assert!(bad(vec![run(0, None), run(2, None)]).is_err());
        assert!(bad(vec![run(0, None), run(u32::MAX, None)]).is_err());
        assert!(bad(vec![run(0, Some(1))]).is_err());
        assert!(bad(vec![run(0, Some(u32::MAX))]).is_err());
        assert_eq!(asked, 0);
        // more filters than a run's u16 names
        assert!(resolve_runs(&edit(vec![]), &palette, 65_537, |_, _, _| 0).is_err());
        assert!(resolve_runs(&edit(vec![]), &palette, 65_536, |_, _, _| 0).is_ok());
    }

    #[test]
    fn a_run_counts_from_its_heightmap_read_once_a_column() {
        let mut r = run(0, None);
        r.surface = Some(Heightmap::OceanFloor);
        r.y = -2;
        let mut asked = Vec::new();
        let runs = resolve_runs(&edit(vec![r, r]), &[7], 0, |h, x, z| {
            asked.push((h, x, z));
            70
        })
        .unwrap();
        assert_eq!(asked, [(Heightmap::OceanFloor, 1, 2)]);
        assert_eq!((runs[0].y0, runs[0].y1, runs[0].state), (68, 71, 7));
        assert_eq!(runs[1], runs[0]);
        // a run far past the world's height clamps rather than wraps
        let mut high = run(0, None);
        high.y = i32::MAX;
        high.height = u32::MAX;
        let runs = resolve_runs(&edit(vec![high]), &[7], 0, |_, _, _| 0).unwrap();
        assert_eq!((runs[0].y0, runs[0].y1), (i32::MAX, i32::MAX));
    }

    fn world() -> World {
        let mut w = World::new(BlockStateId(0), 0);
        w.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        w
    }
    fn names(s: u32) -> Arc<str> {
        match s {
            0 => "minecraft:air",
            1 => "minecraft:stone",
            2 => "minecraft:chest",
            // another chest state (a `facing` flip): the name is unchanged
            4 => "minecraft:chest",
            _ => "machines:press",
        }
        .into()
    }

    #[test]
    fn a_chest_replaced_by_stone_loses_its_block_entity() {
        let mut w = world();
        w.set(1, 5, 1, BlockStateId(2)).unwrap();
        let chest = BlockEntity::for_block("minecraft:chest").expect("a chest's");
        w.block_entities.insert((1, 5, 1), chest);
        let out = w.edit_runs(
            &[Run {
                x: 1,
                z: 1,
                y0: 4,
                y1: 6,
                state: 1,
                only: None,
            }],
            |_, _| true,
            |s| s == 2,
        );
        assert_eq!(out.tracked, [((1, 5, 1), 2, 1)]);
        let replaced = replace_block_entities(
            &mut w,
            &out.tracked,
            names,
            |_, name| BlockEntity::for_block(name),
            |_, _, _, _, _| {},
        );
        assert_eq!(replaced, [[1, 5, 1]]);
        assert!(w.block_entities.get(&(1, 5, 1)).is_none());
        assert_eq!(w.block(1, 5, 1).0, 1);
    }

    #[test]
    fn a_new_block_gets_the_block_entity_made_for_it() {
        let mut w = world();
        let out = w.edit_runs(
            &[Run {
                x: 3,
                z: 3,
                y0: 10,
                y1: 10,
                state: 3,
                only: None,
            }],
            |_, _| true,
            |s| s == 3,
        );
        // a mod block's, as `Game::new_block_entity` makes it
        let made = |n: &str| {
            (n == "machines:press").then(|| {
                BlockEntity::Mod(Box::new(horizon_client::containers::ModBlockEntity::new(
                    "machines:press".into(),
                    Default::default(),
                )))
            })
        };
        replace_block_entities(
            &mut w,
            &out.tracked,
            names,
            |_, name| made(name),
            |_, _, _, _, _| {},
        );
        assert!(matches!(
            w.block_entities.get(&(3, 10, 3)),
            Some(BlockEntity::Mod(e)) if e.id() == "machines:press"
        ));
    }

    /// `LevelChunk.setBlockState` keeps an entity only while
    /// `BlockEntity.isValidBlockState` holds: a stale one goes for the
    /// block's own (a sculk listener spilled under a same-name write), and
    /// a fitting one survives a same-name write (a chest's items stay).
    #[test]
    fn a_kept_block_entity_must_fit_its_block() {
        let sculk = BlockEntity::for_block("minecraft:sculk_sensor").expect("a sensor's");
        let chest = BlockEntity::for_block("minecraft:chest").expect("a chest's");
        assert!(!sculk.fits("minecraft:stone"));
        assert!(chest.fits("minecraft:chest"));
        // a 27-slot container never fits a hopper's five
        assert!(!chest.fits("minecraft:hopper"));

        let mut w = world();
        w.set(1, 5, 1, BlockStateId(2)).unwrap();
        w.block_entities.insert((1, 5, 1), sculk);
        let out = w.edit_runs(
            &[Run {
                x: 1,
                z: 1,
                y0: 5,
                y1: 5,
                state: 4,
                only: None,
            }],
            |_, _| true,
            |_| true,
        );
        assert_eq!(out.tracked, [((1, 5, 1), 2, 4)]);
        replace_block_entities(
            &mut w,
            &out.tracked,
            names,
            |_, name| BlockEntity::for_block(name),
            |_, _, _, _, _| {},
        );
        assert!(
            matches!(
                w.block_entities.get(&(1, 5, 1)),
                Some(BlockEntity::Chest(_))
            ),
            "the chest's own entity replaces the spilled sculk one"
        );

        w.set(2, 5, 1, BlockStateId(2)).unwrap();
        w.block_entities.insert((2, 5, 1), chest);
        let out = w.edit_runs(
            &[Run {
                x: 2,
                z: 1,
                y0: 5,
                y1: 5,
                state: 4,
                only: None,
            }],
            |_, _| true,
            |_| true,
        );
        assert_eq!(out.tracked, [((2, 5, 1), 2, 4)]);
        replace_block_entities(
            &mut w,
            &out.tracked,
            names,
            |_, name| BlockEntity::for_block(name),
            |_, _, _, _, _| {},
        );
        assert!(matches!(
            w.block_entities.get(&(2, 5, 1)),
            Some(BlockEntity::Chest(_))
        ));
    }

    /// air 0, stone 1, leaves 2, water 3: column (1, 1) stone to 60, water, then leaves to 64; column (2, 2)
    /// stone to 60, leaves, then water to 64; at (3, 3) stone at the top of the world.
    fn columns_world() -> World {
        let mut w = world();
        for (x, z, low, high) in [(1, 1, 3, 2), (2, 2, 2, 3)] {
            for y in -64..=64 {
                let s = match y {
                    ..=60 => 1,
                    61..=62 => low,
                    _ => high,
                };
                w.set(x, y, z, BlockStateId(s)).unwrap();
            }
        }
        w.set(3, 319, 3, BlockStateId(1)).unwrap();
        w
    }
    fn height(w: &World, h: Heightmap, x: i32, z: i32) -> i32 {
        column_height(
            w,
            h,
            (x, z),
            |s| s.0 == 0,
            |kind, s| match kind {
                HeightmapType::MotionBlockingNoLeaves => matches!(s.0, 1 | 3),
                HeightmapType::OceanFloor => matches!(s.0, 1 | 2),
                _ => s.0 != 0,
            },
        )
    }

    #[test]
    fn each_heightmap_has_its_own_height() {
        let w = columns_world();
        assert_eq!(height(&w, Heightmap::WorldSurface, 1, 1), 65);
        assert_eq!(height(&w, Heightmap::MotionBlocking, 1, 1), 65);
        assert_eq!(height(&w, Heightmap::MotionBlockingNoLeaves, 1, 1), 63);
        assert_eq!(height(&w, Heightmap::OceanFloor, 1, 1), 65);
        assert_eq!(height(&w, Heightmap::OceanFloor, 2, 2), 63);
        assert_eq!(height(&w, Heightmap::MotionBlockingNoLeaves, 2, 2), 65);
        // An empty column returns its bottom.
        assert_eq!(height(&w, Heightmap::OceanFloor, 5, 5), -64);
    }

    #[test]
    fn columns_not_loaded_have_no_height() {
        let w = columns_world();
        let heights = loaded_heights(&w, &[(1, 1), (100, 100), (2, 2), (-1, 0)], |x, z| {
            height(&w, Heightmap::OceanFloor, x, z)
        });
        assert_eq!(heights, [Some(65), None, Some(63), None]);
    }

    #[test]
    fn column_blocks_read_air_past_the_column_and_where_not_loaded() {
        let w = columns_world();
        let (palette, blocks) = column_blocks(
            &w,
            &[(1, 1), (3, 3), (100, 100)],
            &[Some(65), Some(319), None],
            2,
            3,
        )
        .unwrap();
        let read: Vec<u32> = blocks.iter().map(|&i| palette[i as usize].0).collect();
        // (`names` calls state 2 a chest: here it stands for leaves)
        let (leaves, stone, air) = (2, 1, 0);
        assert_eq!(
            read,
            [
                leaves, leaves, air, air, air, // (1, 1) from 63
                air, air, stone, air, air, // (3, 3) from 317: stone at 319, nothing over 319
                air, air, air, air, air, // not loaded
            ]
        );
        // Distinct states appear once each.
        assert_eq!(palette.len(), 3);
    }

    #[test]
    fn column_palette_preserves_distinct_property_states() {
        let mut w = world();
        w.set(1, 5, 1, BlockStateId(2)).unwrap();
        w.set(1, 6, 1, BlockStateId(4)).unwrap();
        w.set(1, 7, 1, BlockStateId(2)).unwrap();
        let (palette, blocks) = column_blocks(&w, &[(1, 1)], &[Some(5)], 0, 3).unwrap();
        assert_eq!(palette, [BlockStateId(2), BlockStateId(4)]);
        assert_eq!(blocks, [0, 1, 0]);
    }

    #[test]
    fn a_read_is_bounded() {
        assert_eq!(read_size(10, 200, 184, 384), Ok(3840));
        assert!(
            read_size(1, 200, 185, 384).is_err(),
            "more than the level's height"
        );
        assert!(read_size(1, 0, 0, 384).is_err(), "an empty span");
        assert!(read_size(1, u32::MAX, 1, 4064).is_err());
        assert!(read_size(1 << 14, 100, 0, 384).is_err(), "over MAX_READ");
        assert!(read_size(usize::MAX, 2, 0, 384).is_err());
        assert_eq!(read_size(1 << 12, 256, 0, 384), Ok(MAX_READ));
        let w = columns_world();
        assert!(column_blocks(&w, &[(1, 1)], &[Some(0)], u32::MAX, 2).is_none());
    }

    #[test]
    fn each_new_block_gets_its_own_block_entity() {
        // a mod's constructor numbering its instances; stone makes none
        let name = |s: u32| -> Arc<str> {
            match s {
                1 => "machines:press",
                2 => "minecraft:stone",
                _ => "minecraft:air",
            }
            .into()
        };
        let tracked: Vec<Tracked> = (0..4).map(|x| ((x, 0, 0), 0, 1 + x as u32 % 2)).collect();
        let mut calls = Vec::new();
        let made = prepare_block_entities(
            &tracked,
            name,
            |_| false,
            |state| {
                calls.push(state);
                (state == 1).then(|| {
                    BlockEntity::Mod(Box::new(horizon_client::containers::ModBlockEntity::new(
                        format!("press-{}", calls.len()),
                        Default::default(),
                    )))
                })
            },
        );
        let ids: Vec<Option<String>> = made
            .iter()
            .map(|e| match e {
                Some(BlockEntity::Mod(e)) => Some(e.id().to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(
            ids,
            [
                Some("press-1".to_string()),
                None,
                Some("press-3".to_string()),
                None
            ]
        );
        assert_eq!(calls, [1, 2, 1]);
    }
    #[test]
    fn null_factories_are_cached_per_state_not_per_block_name() {
        // One block can create no BE in one state and a BE in another.
        // A cached null for the first state must not suppress the second.
        let name = |s: u32| -> Arc<str> {
            if s == 0 {
                "minecraft:air"
            } else {
                "machines:heater"
            }
            .into()
        };
        let tracked: Vec<Tracked> = [7, 8, 7, 8]
            .into_iter()
            .enumerate()
            .map(|(x, state)| ((x as i32, 0, 0), 0, state))
            .collect();
        let mut calls = Vec::new();
        let made = prepare_block_entities(
            &tracked,
            name,
            |_| false,
            |state| {
                calls.push(state);
                (state == 8).then(|| {
                    BlockEntity::Mod(Box::new(horizon_client::containers::ModBlockEntity::new(
                        "machines:heater".into(),
                        Default::default(),
                    )))
                })
            },
        );
        assert_eq!(calls, [7, 8, 8]);
        assert!(made[0].is_none() && made[2].is_none());
        assert!(made[1].is_some() && made[3].is_some());
    }
}
