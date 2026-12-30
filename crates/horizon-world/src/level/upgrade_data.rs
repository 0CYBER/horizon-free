//! `UpgradeData`: what a chunk from an old world still owes the first time it
//! is live with its neighbours. The datafixer keeps it as the chunk's
//! `UpgradeData` tag: the blocks whose shapes depend on their neighbours
//! (`Indices`), the borders that need them (`Sides`) and the ticks a neighbour
//! chunk had saved for them.
use super::{
    Behaviours, LevelAccess, Sim, Ticks, flags,
    query::{axis_of, clockwise},
    update::rel,
};
use crate::{
    datafix::dynamic::{Number, as_number},
    fluid::FluidKind,
    registry::BlockStateId,
};
use horizon_core::{
    geometry::{Axis, Direction},
    nbt::Tag,
    position::BlockPos,
    ticks::TickPriority,
};

/// `CompositeDirection.Direction8`, as the steps in x and z, in `Sides` bit order.
const SIDES: [(i32, i32); 8] = [
    (0, -1),
    (1, -1),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
];

/// A `SavedTick` of `neighbor_block_ticks` or `neighbor_fluid_ticks`.
#[derive(Debug, PartialEq, Eq)]
struct SavedTick {
    kind: String,
    pos: [i32; 3],
    delay: i32,
    priority: i32,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct UpgradeData {
    sides: u8,
    /// Per section from the bottom of the level: its packed `y << 8 | z << 4 | x`.
    indices: Vec<(usize, Vec<i32>)>,
    block_ticks: Vec<SavedTick>,
    fluid_ticks: Vec<SavedTick>,
}

/// `Codec.INT`: any number, cut toward zero.
fn int(tag: Option<&Tag>) -> Option<i32> {
    as_number(tag?).map(Number::int_value)
}

/// `CompoundTag.getIntOr(name, 0)`: any number, rounded down.
fn floored(tag: Option<&Tag>) -> i32 {
    match tag.and_then(as_number) {
        Some(Number::Float(v)) => v.floor() as i32,
        Some(Number::Double(v)) => v.floor() as i32,
        number => number.map_or(0, Number::int_value),
    }
}

fn saved_ticks(tag: Option<&Tag>) -> Vec<SavedTick> {
    let Some(Tag::List(list)) = tag else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|tick| {
            let Tag::String(kind) = tick.get("i")? else {
                return None;
            };
            Some(SavedTick {
                kind: kind.to_string_lossy(),
                pos: [
                    int(tick.get("x"))?,
                    int(tick.get("y"))?,
                    int(tick.get("z"))?,
                ],
                delay: int(tick.get("t"))?,
                priority: int(tick.get("p"))?,
            })
        })
        .collect()
}

impl UpgradeData {
    /// `UpgradeData(CompoundTag, LevelHeightAccessor)`.
    pub fn from_nbt(tag: &Tag) -> Self {
        let mut indices = Vec::new();
        if let Some(Tag::Compound(sections)) = tag.get("Indices") {
            for (key, value) in sections {
                let key = key.to_string_lossy();
                // Vanilla looks up `String.valueOf(section)`: "01" and "+1" are none.
                if let (Ok(section), Tag::IntArray(values)) = (key.parse::<usize>(), value)
                    && section.to_string() == key
                {
                    indices.push((section, values.clone()));
                }
            }
        }
        indices.sort_unstable();
        Self {
            sides: floored(tag.get("Sides")) as u8,
            indices,
            block_ticks: saved_ticks(tag.get("neighbor_block_ticks")),
            fluid_ticks: saved_ticks(tag.get("neighbor_fluid_ticks")),
        }
    }
}

impl Behaviours {
    /// `UpgradeData.upgrade` of chunk `(cx, cz)`, whose 3x3 columns are loaded.
    /// Returns the chest halves `ChestBlockEntity.swapContents` is to swap.
    pub fn upgrade_chunk<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        (cx, cz): (i32, i32),
        data: &UpgradeData,
    ) -> Vec<(BlockPos, BlockPos)> {
        let mut sim = self.sim(level, ticks);
        let mut swaps = Vec::new();
        sim.upgrade_inside((cx, cz), data, &mut swaps);
        for (bit, &step) in SIDES.iter().enumerate() {
            if data.sides & (1 << bit) != 0 {
                sim.upgrade_side((cx, cz), step, &mut swaps);
            }
        }
        sim.schedule_neighbor_ticks(data);
        swaps
    }
}

impl<L: LevelAccess + ?Sized> Sim<'_, L> {
    fn upgrade_inside(
        &mut self,
        (cx, cz): (i32, i32),
        data: &UpgradeData,
        swaps: &mut Vec<(BlockPos, BlockPos)>,
    ) {
        for (section, indices) in &data.indices {
            // Vanilla reads only the level's own sections.
            let Some(bottom) = i32::try_from(*section)
                .ok()
                .and_then(|section| section.checked_mul(16)?.checked_add(self.level.min_y()))
                .filter(|&bottom| bottom < self.level.max_y())
            else {
                continue;
            };
            for &at in indices {
                let pos = BlockPos::new(
                    cx * 16 + (at & 15),
                    bottom + (at >> 8 & 15),
                    cz * 16 + (at >> 4 & 15),
                );
                self.upgrade_block(pos, swaps);
            }
        }
    }

    /// `UpgradeData.upgradeSides`: an edge's border column without its corners,
    /// or a corner's one column, over the level's height.
    fn upgrade_side(
        &mut self,
        (cx, cz): (i32, i32),
        (dx, dz): (i32, i32),
        swaps: &mut Vec<(BlockPos, BlockPos)>,
    ) {
        let range = |step: i32, other: i32| match step {
            -1 => (0, 0),
            1 => (15, 15),
            _ if other != 0 => (1, 14),
            _ => unreachable!("a side steps somewhere"),
        };
        let (min_x, max_x) = range(dx, dz);
        let (min_z, max_z) = range(dz, dx);
        for z in min_z..=max_z {
            for y in self.level.min_y()..self.level.max_y() {
                for x in min_x..=max_x {
                    self.upgrade_block(BlockPos::new(cx * 16 + x, y, cz * 16 + z), swaps);
                }
            }
        }
    }

    /// `UpgradeData.updateState` over `Direction.values()`, then `Block.updateOrDestroy`.
    fn upgrade_block(&mut self, pos: BlockPos, swaps: &mut Vec<(BlockPos, BlockPos)>) {
        let old = self.state(pos);
        // Air's shape never changes, and an old chunk is mostly air.
        if self.b.is_air(old) {
            return;
        }
        let mut new = old;
        for direction in Direction::ALL {
            new = self.upgrade_shape(new, direction, pos, rel(pos, direction), swaps);
        }
        self.update_or_destroy(
            old,
            new,
            pos,
            flags::UPDATE_CLIENTS | flags::UPDATE_KNOWN_SHAPE,
            flags::UPDATE_LIMIT,
        );
    }

    /// `UpgradeData.BlockFixers`. `LEAVES` needs no fixer of its own:
    /// `LeavesBlock.updateShape` only schedules a tick and answers the same
    /// state, so its distance queue stays empty.
    fn upgrade_shape(
        &mut self,
        state: BlockStateId,
        direction: Direction,
        pos: BlockPos,
        neighbor_pos: BlockPos,
        swaps: &mut Vec<(BlockPos, BlockPos)>,
    ) -> BlockStateId {
        let neighbor = self.state(neighbor_pos);
        let table = &self.b.table;
        let name = table.name(state);
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        if keeps_its_state(name) {
            return state;
        }
        match name {
            "chest" | "trapped_chest" => {
                self.pair_chest(state, direction, pos, neighbor_pos, neighbor, swaps)
            }
            "melon_stem" | "pumpkin_stem" => {
                let fruit = name.trim_end_matches("_stem");
                let (age, facing) = (self.b.props.age, self.b.props.facing);
                // Vanilla's facing is horizontal: a fruit above or below is none.
                if table.int(state, age) != 7
                    || axis_of(direction) == Axis::Y
                    || table.name(neighbor).strip_prefix("minecraft:") != Some(fruit)
                {
                    return state;
                }
                table
                    .block_by_name(&format!("minecraft:attached_{name}"))
                    .map_or(state, |attached| {
                        table.set_dir(table.default_state(attached), facing, direction)
                    })
            }
            _ => self.update_shape(state, pos, direction, neighbor_pos, neighbor),
        }
    }

    /// `UpgradeData.BlockFixers.CHEST`.
    fn pair_chest(
        &mut self,
        state: BlockStateId,
        direction: Direction,
        pos: BlockPos,
        neighbor_pos: BlockPos,
        neighbor: BlockStateId,
        swaps: &mut Vec<(BlockPos, BlockPos)>,
    ) -> BlockStateId {
        let table = &self.b.table;
        let kind = self.b.props.kind;
        if table.block(neighbor) != table.block(state)
            || axis_of(direction) == Axis::Y
            || table.text(state, kind) != "single"
            || table.text(neighbor, kind) != "single"
        {
            return state;
        }
        let faces = self.b.facing(state);
        if axis_of(direction) == axis_of(faces) || self.b.facing(neighbor) != faces {
            return state;
        }
        let (mine, theirs) = if direction == clockwise(faces) {
            ("left", "right")
        } else {
            ("right", "left")
        };
        let paired = table.set_text(state, kind, mine);
        let other = table.set_text(neighbor, kind, theirs);
        self.set_block(
            neighbor_pos,
            other,
            flags::UPDATE_CLIENTS | flags::UPDATE_KNOWN_SHAPE,
        );
        if matches!(faces, Direction::North | Direction::East) {
            swaps.push((pos, neighbor_pos));
        }
        paired
    }

    /// The ticks a neighbour chunk had saved for blocks of this one's
    /// neighbours: `Level.scheduleTick`, air or an empty fluid standing for
    /// whatever is there.
    fn schedule_neighbor_ticks(&mut self, data: &UpgradeData) {
        let time = self.level.game_time();
        for tick in &data.block_ticks {
            let pos = BlockPos::new(tick.pos[0], tick.pos[1], tick.pos[2]);
            let block = match self.b.table.block_by_name(&tick.kind) {
                Some(block) if block != self.b.named.air => block,
                _ => self.b.table.block(self.state(pos)),
            };
            let priority = TickPriority::by_value(tick.priority);
            self.ticks
                .schedule_block(time, pos, block, tick.delay, priority);
        }
        for tick in &data.fluid_ticks {
            let pos = BlockPos::new(tick.pos[0], tick.pos[1], tick.pos[2]);
            let fluid = match FluidKind::from_name(&tick.kind) {
                Some(fluid) if fluid != FluidKind::Empty => fluid,
                _ => self.b.fluid_kind(self.state(pos)),
            };
            if fluid == FluidKind::Empty {
                continue;
            }
            let priority = TickPriority::by_value(tick.priority);
            self.ticks
                .schedule_fluid_priority(time, pos, fluid, tick.delay, priority);
        }
    }
}

/// `UpgradeData.BlockFixers.BLACKLIST`.
fn keeps_its_state(name: &str) -> bool {
    matches!(
        name,
        "observer"
            | "nether_portal"
            | "anvil"
            | "chipped_anvil"
            | "damaged_anvil"
            | "dragon_egg"
            | "gravel"
            | "sand"
            | "red_sand"
    ) || name.ends_with("_concrete_powder")
        || matches!(
            name.strip_suffix("_sign"),
            Some(rest) if BLACKLISTED_SIGNS.contains(&rest)
        )
}

/// Vanilla's list names cherry's standing sign only.
const BLACKLISTED_SIGNS: [&str; 33] = [
    "oak",
    "spruce",
    "birch",
    "acacia",
    "cherry",
    "jungle",
    "dark_oak",
    "pale_oak",
    "poplar",
    "oak_wall",
    "spruce_wall",
    "birch_wall",
    "acacia_wall",
    "jungle_wall",
    "dark_oak_wall",
    "pale_oak_wall",
    "poplar_wall",
    "oak_hanging",
    "spruce_hanging",
    "birch_hanging",
    "acacia_hanging",
    "jungle_hanging",
    "dark_oak_hanging",
    "pale_oak_hanging",
    "poplar_hanging",
    "oak_wall_hanging",
    "spruce_wall_hanging",
    "birch_wall_hanging",
    "acacia_wall_hanging",
    "jungle_wall_hanging",
    "dark_oak_wall_hanging",
    "pale_oak_wall_hanging",
    "poplar_wall_hanging",
];

#[cfg(test)]
mod tests;
