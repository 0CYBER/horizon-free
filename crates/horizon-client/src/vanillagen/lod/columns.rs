//! A decorated chunk's columns as far terrain draws them.
use super::*;

/// What far terrain draws of a block state.
#[derive(Clone, Copy)]
struct Drawn {
    state: BlockStateId,
    fluid: bool,
    lava: bool,
}

/// [`Drawn`] by block state, `None` for what far terrain leaves out: worked out once per level,
/// where a chunk has a hundred thousand blocks to ask it of.
pub(super) struct DrawnStates(Box<[Option<Drawn>]>);

impl DrawnStates {
    pub(super) fn new(data: &GeneratorData) -> Self {
        let registry = data.registry();
        let states = data.block_states();
        let water = registry.default_state("minecraft:water");
        let drawn = |id: u32| {
            let mut state = BlockStateId(id);
            let properties = states.get(state);
            let mut name = registry.state(state).map_or("", |s| s.name.as_str());
            if properties.is_air()
                || (!properties.blocks_motion_in_heightmap()
                    && !properties.has_fluid()
                    && !matches!(name, "minecraft:chorus_plant" | "minecraft:chorus_flower"))
            {
                return None;
            }
            // Kelp and seagrass hold water: far off they are the water around
            // them, as saved chunks' far columns have them. As spans of their
            // own they hid the seabed with no top face of theirs, a hole
            // where the sky showed through (white dots across the sea).
            if !properties.blocks_motion_in_heightmap()
                && properties.has_fluid()
                && !matches!(name, "minecraft:water" | "minecraft:lava")
                && let Some(water) = water
            {
                state = water;
                name = "minecraft:water";
            }
            Some(Drawn {
                state,
                fluid: matches!(name, "minecraft:water" | "minecraft:lava"),
                lava: name == "minecraft:lava",
            })
        };
        Self((0..registry.len() as u32).map(drawn).collect())
    }
    fn get(&self, state: u32) -> Option<Drawn> {
        self.0.get(state as usize).copied().flatten()
    }
}

pub(super) fn columns(
    chunk: &ProtoChunk,
    drawn: &DrawnStates,
    biome_map: &[u16],
    dimension: &str,
) -> Arc<[Column; 256]> {
    let registry = chunk.data().registry();
    // The level's range, all of it inside its column; the column's bottom
    // stands for "no surface".
    let (min, height) = (chunk.terrain.min_y(), chunk.terrain.height());
    let max = min + height;
    let bottom = crate::chunk::ColumnLayout::of_level(min, height).min_y();
    // shortcut: no propagated far block light, use the normal lighting
    // engine if accurate distant block-light propagation is required.
    // Skylight is `shade_sky`'s, once the column is complete.
    let sky = if dimension == "minecraft:the_nether" {
        0
    } else {
        240
    };
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column::default());
    let mut section = [0; 4096];
    for index in chunk.terrain.filled_sections() {
        let base = min + index as i32 * 16;
        chunk.terrain.section_states(base, &mut section);
        for (at, column) in columns.iter_mut().enumerate() {
            let (x, z) = ((at & 15) as i32, (at >> 4) as i32);
            let state = |dy: usize| section[(dy << 8) | at];
            let mut from = 0;
            while from < 16 {
                let block = state(from);
                // One block's run, within a quart: the biome is the same in it too.
                let end = (from | 3) + 1;
                let to = (from + 1..end).find(|&y| state(y) != block).unwrap_or(end);
                if let Some(drawn) = drawn.get(block) {
                    let (low, high) = (base + from as i32, base + to as i32);
                    let biome = biome_map
                        .get(chunk.biome_id_at(x, low, z).0 as usize)
                        .copied()
                        .unwrap_or(0);
                    push_run(column, drawn, [low, high], biome, sky, bottom);
                }
                from = to;
            }
        }
    }
    for (at, column) in columns.iter_mut().enumerate() {
        let (x, z) = ((at & 15) as i32, (at >> 4) as i32);
        if dimension != "minecraft:the_nether" {
            shade_sky(column, chunk.data().block_states(), Dampening::PerLevel);
        }
        column.mark_snow(|y| {
            y < max
                && (registry.state(chunk.block(x, y, z)))
                    .is_some_and(|block| block.name == "minecraft:snow")
        });
    }
    Arc::new(columns)
}

/// Adds the blocks from `low` up to `high` of one state and biome to `column`.
fn push_run(
    column: &mut Column,
    Drawn { state, fluid, lava }: Drawn,
    [low, high]: [i32; 2],
    biome: u16,
    sky: u16,
    bottom: i32,
) {
    column.push(Span {
        min: low as i16,
        max: high as i16,
        state,
        biome,
        light: sky | if lava { 15 << 12 } else { 0 },
    });
    if fluid {
        let surface = column.surface.get_or_insert(Surface {
            height: bottom,
            state: BlockStateId(0),
            water: None,
            biome,
        });
        surface.water = Some((high, state));
    } else {
        column.surface = Some(Surface {
            height: high,
            state,
            water: None,
            biome,
        });
    }
}
