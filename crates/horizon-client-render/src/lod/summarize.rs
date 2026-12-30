//! Chunk-to-LOD column summarization and block state classification.
use super::*;
use crate::{
    blocks::BlockFacts,
    chunk::{Chunk, Section, biome_in_sections},
};
use horizon_world::registry::BlockStateId;
use std::sync::Arc;

pub(super) const IDENTITY_256: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = i as u8;
        i += 1;
    }
    table
};

#[derive(Clone, Copy)]
pub(super) enum BoundaryLight<'a> {
    Uniform(u8),
    Slice(&'a [u8; 256]),
}

impl BoundaryLight<'_> {
    #[inline(always)]
    pub(super) fn get(self, col: usize) -> u8 {
        match self {
            Self::Uniform(v) => v,
            Self::Slice(slice) => slice[col],
        }
    }
}

pub(super) enum SectionBlocks {
    Empty,
    Uniform { state: BlockStateId, emission: u8 },
    Paletted,
    Global,
}

#[inline(always)]
pub(super) fn kind_of(kinds: &[u8], state: u32) -> u8 {
    kinds.get(state as usize).copied().unwrap_or(0)
}

#[inline(always)]
pub(super) fn resolve_kept(
    raw: u32,
    kinds: &[u8],
    water: Option<BlockStateId>,
) -> Option<(BlockStateId, u8)> {
    let mut state = BlockStateId(raw);
    let mut k = kind_of(kinds, raw);
    if k & KEPT == 0 {
        return None;
    }
    if k & WATERY != 0
        && let Some(water) = water
    {
        state = water;
        k = kinds[water.0 as usize];
    }
    Some((state, k >> 4))
}

#[inline(always)]
pub(super) fn max_light(a: u8, b: u8) -> u8 {
    (a & 0xf0).max(b & 0xf0) | (a & 0x0f).max(b & 0x0f)
}

#[inline(always)]
pub(super) fn pack_span_light(light: u8, emission: u8) -> u16 {
    u16::from(light & 0xf0) | (u16::from((light & 15).max(emission)) << 12)
}

#[inline(always)]
pub(super) fn face_light_at(
    cur_layer: &[u8; 256],
    down_layer: &[u8; 256],
    up_layer: &[u8; 256],
    x: usize,
    z: usize,
    col: usize,
) -> u8 {
    let mut light = cur_layer[col];
    light = max_light(light, down_layer[col]);
    light = max_light(light, up_layer[col]);
    if x > 0 {
        light = max_light(light, cur_layer[col - 1]);
    }
    if x < 15 {
        light = max_light(light, cur_layer[col + 1]);
    }
    if z > 0 {
        light = max_light(light, cur_layer[col - 16]);
    }
    if z < 15 {
        light = max_light(light, cur_layer[col + 16]);
    }
    light
}

#[inline]
pub(super) fn unpack_section_light<'a>(
    light: &'a crate::chunk::Light,
    buf: &'a mut [u8; 4096],
) -> &'a [u8; 4096] {
    light.copy_run(0, buf);
    buf
}

#[inline]
pub(super) fn below_boundary<'a>(
    sections: &'a [Arc<Section>],
    sy: usize,
    buf: &'a mut [u8; 256],
) -> BoundaryLight<'a> {
    if sy == 0 {
        BoundaryLight::Uniform(0)
    } else {
        match &sections[sy - 1].light {
            crate::chunk::Light::Uniform(v) => BoundaryLight::Uniform(*v),
            light => {
                light.copy_run(15 << 8, buf);
                BoundaryLight::Slice(buf)
            }
        }
    }
}

#[inline]
pub(super) fn above_boundary<'a>(
    sections: &'a [Arc<Section>],
    sy: usize,
    buf: &'a mut [u8; 256],
) -> BoundaryLight<'a> {
    if sy + 1 >= sections.len() {
        BoundaryLight::Uniform(0xF0)
    } else {
        match &sections[sy + 1].light {
            crate::chunk::Light::Uniform(v) => BoundaryLight::Uniform(*v),
            light => {
                light.copy_run(0, buf);
                BoundaryLight::Slice(buf)
            }
        }
    }
}

#[inline]
pub(super) fn below_light_slice<'a>(
    sections: &'a [Arc<Section>],
    sy: usize,
    buf: &'a mut [u8; 256],
) -> &'a [u8; 256] {
    if sy == 0 {
        buf.fill(0);
        buf
    } else {
        sections[sy - 1].light.copy_run(15 << 8, buf);
        buf
    }
}

#[inline]
pub(super) fn above_light_slice<'a>(
    sections: &'a [Arc<Section>],
    sy: usize,
    buf: &'a mut [u8; 256],
) -> &'a [u8; 256] {
    if sy + 1 >= sections.len() {
        buf.fill(0xF0);
        buf
    } else {
        sections[sy + 1].light.copy_run(0, buf);
        buf
    }
}

#[inline(always)]
pub(super) fn push_uniform_column(
    column: &mut Column,
    min: i32,
    state: BlockStateId,
    biome: u16,
    lights: [u16; 3],
) {
    let [l0, lm, l15] = lights;
    let span = |a: i32, b: i32, light: u16| Span {
        min: a as i16,
        max: b as i16,
        state,
        biome,
        light,
    };
    if l0 == lm && l15 == lm {
        column.push(span(min, min + 16, lm));
    } else {
        column.push(span(min, min + 1, l0));
        column.push(span(min + 1, min + 15, lm));
        column.push(span(min + 15, min + 16, l15));
    }
}

#[inline(always)]
pub(super) fn sweep_uniform_light(
    columns: &mut [Column; 256],
    min: i32,
    biomes: &[u32; 64],
    v: u8,
    bounds: [BoundaryLight<'_>; 2],
    mut resolve: impl FnMut(usize, usize) -> Option<(BlockStateId, u8)>,
) {
    let [below, above] = bounds;
    for dy in 0..16usize {
        let biome_y = (dy >> 2) << 4;
        let y = (min + dy as i32) as i16;
        let y_next = (min + dy as i32 + 1) as i16;
        let boundary = match dy {
            0 => below,
            15 => above,
            _ => BoundaryLight::Uniform(v),
        };
        match boundary {
            BoundaryLight::Uniform(b) => {
                let face = max_light(v, b);
                for (col, column) in columns.iter_mut().enumerate() {
                    let Some((state, emission)) = resolve(dy, col) else {
                        continue;
                    };
                    let biome = biomes[biome_y | ((col >> 6) << 2) | ((col & 15) >> 2)] as u16;
                    column.push(Span {
                        min: y,
                        max: y_next,
                        state,
                        biome,
                        light: pack_span_light(face, emission),
                    });
                }
            }
            BoundaryLight::Slice(b) => {
                for (col, column) in columns.iter_mut().enumerate() {
                    let Some((state, emission)) = resolve(dy, col) else {
                        continue;
                    };
                    let face = max_light(v, b[col]);
                    let biome = biomes[biome_y | ((col >> 6) << 2) | ((col & 15) >> 2)] as u16;
                    column.push(Span {
                        min: y,
                        max: y_next,
                        state,
                        biome,
                        light: pack_span_light(face, emission),
                    });
                }
            }
        }
    }
}

#[inline(always)]
pub(super) fn sweep_nonuniform_light(
    columns: &mut [Column; 256],
    min: i32,
    biomes: &[u32; 64],
    light_layers: &[[u8; 256]],
    bounds: [&[u8; 256]; 2],
    mut resolve: impl FnMut(usize, usize) -> Option<(BlockStateId, u8)>,
) {
    let [below, above] = bounds;
    for dy in 0..16usize {
        let cur_layer = &light_layers[dy];
        let down_layer = if dy == 0 {
            below
        } else {
            &light_layers[dy - 1]
        };
        let up_layer = if dy == 15 {
            above
        } else {
            &light_layers[dy + 1]
        };
        let biome_y = (dy >> 2) << 4;
        let y = (min + dy as i32) as i16;
        let y_next = (min + dy as i32 + 1) as i16;
        for z in 0..16usize {
            let row = z << 4;
            let biome_yz = biome_y | ((z >> 2) << 2);
            for x in 0..16usize {
                let col = row | x;
                let Some((state, emission)) = resolve(dy, col) else {
                    continue;
                };
                let face = face_light_at(cur_layer, down_layer, up_layer, x, z, col);
                columns[col].push(Span {
                    min: y,
                    max: y_next,
                    state,
                    biome: biomes[biome_yz | (x >> 2)] as u16,
                    light: pack_span_light(face, emission),
                });
            }
        }
    }
}

#[inline(never)]
pub(super) fn summarize_global_section(
    sections: &[Arc<Section>],
    min_y: i32,
    sy: usize,
    kinds: &[u8],
    water: Option<BlockStateId>,
    columns: &mut [Column; 256],
) {
    let section = &sections[sy];
    let min = min_y + sy as i32 * 16;
    let mut blocks = [0u32; 4096];
    let mut biomes = [0u32; 64];
    let mut below_buf = [0u8; 256];
    let mut above_buf = [0u8; 256];
    section.blocks.unpack(&mut blocks);
    section.quart_biomes(&mut biomes);
    let block_layers = blocks.as_chunks::<256>().0;
    if let crate::chunk::Light::Uniform(v) = section.light {
        let below = below_boundary(sections, sy, &mut below_buf);
        let above = above_boundary(sections, sy, &mut above_buf);
        sweep_uniform_light(columns, min, &biomes, v, [below, above], |dy, col| {
            resolve_kept(block_layers[dy][col], kinds, water)
        });
    } else {
        let mut light_buf = [0u8; 4096];
        let light_slice = unpack_section_light(&section.light, &mut light_buf);
        let below = below_light_slice(sections, sy, &mut below_buf);
        let above = above_light_slice(sections, sy, &mut above_buf);
        let light_layers = light_slice.as_chunks::<256>().0;
        sweep_nonuniform_light(
            columns,
            min,
            &biomes,
            light_layers,
            [below, above],
            |dy, col| resolve_kept(block_layers[dy][col], kinds, water),
        );
    }
}

/// The parts of a chunk a queued summary reads: the outer `Chunk` stays
/// uniquely owned by the chunk map while the worker holds this snapshot.
pub(super) struct ObservedChunk {
    pub(super) min_y: i32,
    pub(super) sections: Box<[Arc<Section>]>,
}

impl ObservedChunk {
    pub(super) fn from_chunk(chunk: &Chunk) -> Self {
        Self {
            min_y: chunk.min_y(),
            sections: chunk.sections.iter().cloned().collect(),
        }
    }
}

/// A column snapshot's 256 columns, summarized section by section on the
/// far-terrain worker.
pub(super) fn summarize_sections(
    min_y: i32,
    sections: &[Arc<Section>],
    kinds: &[u8],
) -> Arc<[Column; 256]> {
    let water = water_source(kinds);
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column::default());
    let mut pal_state = [BlockStateId(0); 256];
    let mut pal_kept_emission = [0u8; 256];
    let mut ids = [0u8; 4096];
    let mut biomes = [0u32; 64];
    let mut light_buf = [0u8; 4096];
    let mut below_buf = [0u8; 256];
    let mut above_buf = [0u8; 256];

    for (sy, section) in sections.iter().enumerate() {
        let min = min_y + sy as i32 * 16;
        let section_blocks = if section.blocks.bits() == 0 {
            match resolve_kept(section.blocks.get(0), kinds, water) {
                Some((state, emission)) => SectionBlocks::Uniform { state, emission },
                None => SectionBlocks::Empty,
            }
        } else if let Some(palette) = section.blocks.palette()
            && section.blocks.bits() <= 8
            && palette.len() <= 256
        {
            let mut any_kept = false;
            let mut all_same = true;
            let mut first_kept: Option<(BlockStateId, u8)> = None;
            for (i, &raw) in palette.iter().enumerate() {
                if let Some((state, emission)) = resolve_kept(raw, kinds, water) {
                    any_kept = true;
                    pal_state[i] = state;
                    pal_kept_emission[i] = (emission << 4) | KEPT;
                    match first_kept {
                        None => first_kept = Some((state, emission)),
                        Some(first) if first != (state, emission) => all_same = false,
                        _ => {}
                    }
                } else {
                    pal_kept_emission[i] = 0;
                    all_same = false;
                }
            }
            if !any_kept {
                SectionBlocks::Empty
            } else if all_same && let Some((state, emission)) = first_kept {
                SectionBlocks::Uniform { state, emission }
            } else if let Some(raw) = section.blocks.uniform() {
                match resolve_kept(raw, kinds, water) {
                    Some((state, emission)) => SectionBlocks::Uniform { state, emission },
                    None => SectionBlocks::Empty,
                }
            } else {
                SectionBlocks::Paletted
            }
        } else if let Some(raw) = section.blocks.uniform() {
            match resolve_kept(raw, kinds, water) {
                Some((state, emission)) => SectionBlocks::Uniform { state, emission },
                None => SectionBlocks::Empty,
            }
        } else {
            SectionBlocks::Global
        };

        match section_blocks {
            SectionBlocks::Empty => continue,
            SectionBlocks::Uniform { state, emission } => {
                if let crate::chunk::Light::Uniform(v) = section.light {
                    let below = below_boundary(sections, sy, &mut below_buf);
                    let above = above_boundary(sections, sy, &mut above_buf);
                    let lm = pack_span_light(v, emission);
                    if let Some(biome) = section.biomes.uniform() {
                        let biome = biome as u16;
                        match (below, above) {
                            (BoundaryLight::Uniform(b), BoundaryLight::Uniform(a)) => {
                                let l0 = pack_span_light(max_light(v, b), emission);
                                let l15 = pack_span_light(max_light(v, a), emission);
                                if l0 == lm && l15 == lm {
                                    let span = Span {
                                        min: min as i16,
                                        max: (min + 16) as i16,
                                        state,
                                        biome,
                                        light: lm,
                                    };
                                    for column in &mut columns {
                                        column.push(span);
                                    }
                                } else {
                                    for column in &mut columns {
                                        push_uniform_column(
                                            column,
                                            min,
                                            state,
                                            biome,
                                            [l0, lm, l15],
                                        );
                                    }
                                }
                            }
                            _ => {
                                for (col, column) in columns.iter_mut().enumerate() {
                                    let l0 =
                                        pack_span_light(max_light(v, below.get(col)), emission);
                                    let l15 =
                                        pack_span_light(max_light(v, above.get(col)), emission);
                                    push_uniform_column(column, min, state, biome, [l0, lm, l15]);
                                }
                            }
                        }
                    } else {
                        section.quart_biomes(&mut biomes);
                        for (col, column) in columns.iter_mut().enumerate() {
                            let l0 = pack_span_light(max_light(v, below.get(col)), emission);
                            let l15 = pack_span_light(max_light(v, above.get(col)), emission);
                            let bcol = ((col >> 6) << 2) | ((col & 15) >> 2);
                            let b = [
                                biomes[bcol] as u16,
                                biomes[16 | bcol] as u16,
                                biomes[32 | bcol] as u16,
                                biomes[48 | bcol] as u16,
                            ];
                            for (a, end, biome, light) in [
                                (0, 1, b[0], l0),
                                (1, 4, b[0], lm),
                                (4, 8, b[1], lm),
                                (8, 12, b[2], lm),
                                (12, 15, b[3], lm),
                                (15, 16, b[3], l15),
                            ] {
                                column.push(Span {
                                    min: (min + a) as i16,
                                    max: (min + end) as i16,
                                    state,
                                    biome,
                                    light,
                                });
                            }
                        }
                    }
                } else {
                    section.quart_biomes(&mut biomes);
                    let light_slice = unpack_section_light(&section.light, &mut light_buf);
                    let below = below_light_slice(sections, sy, &mut below_buf);
                    let above = above_light_slice(sections, sy, &mut above_buf);
                    let light_layers = light_slice.as_chunks::<256>().0;
                    sweep_nonuniform_light(
                        &mut columns,
                        min,
                        &biomes,
                        light_layers,
                        [below, above],
                        |_, _| Some((state, emission)),
                    );
                }
            }
            SectionBlocks::Paletted => {
                section.blocks.unpack_ids_mapped(&mut ids, &IDENTITY_256);
                section.quart_biomes(&mut biomes);
                let id_layers = ids.as_chunks::<256>().0;
                if let crate::chunk::Light::Uniform(v) = section.light {
                    let below = below_boundary(sections, sy, &mut below_buf);
                    let above = above_boundary(sections, sy, &mut above_buf);
                    sweep_uniform_light(
                        &mut columns,
                        min,
                        &biomes,
                        v,
                        [below, above],
                        |dy, col| {
                            let pid = usize::from(id_layers[dy][col]);
                            let ke = pal_kept_emission[pid];
                            if ke == 0 {
                                None
                            } else {
                                Some((pal_state[pid], ke >> 4))
                            }
                        },
                    );
                } else {
                    let light_slice = unpack_section_light(&section.light, &mut light_buf);
                    let below = below_light_slice(sections, sy, &mut below_buf);
                    let above = above_light_slice(sections, sy, &mut above_buf);
                    let light_layers = light_slice.as_chunks::<256>().0;
                    sweep_nonuniform_light(
                        &mut columns,
                        min,
                        &biomes,
                        light_layers,
                        [below, above],
                        |dy, col| {
                            let pid = usize::from(id_layers[dy][col]);
                            let ke = pal_kept_emission[pid];
                            if ke == 0 {
                                None
                            } else {
                                Some((pal_state[pid], ke >> 4))
                            }
                        },
                    );
                }
            }
            SectionBlocks::Global => {
                summarize_global_section(sections, min_y, sy, kinds, water, &mut columns);
            }
        }
    }

    let mut air_state = None;
    for (col, column) in columns.iter_mut().enumerate() {
        column.mark_snow(|y| {
            let y = (y - min_y) as usize;
            sections
                .get(y / 16)
                .is_some_and(|s| kind_of(kinds, s.blocks.get(y % 16 * 256 + col)) & 15 == SNOW)
        });
        let mut top_water = None;
        for span in column.spans.iter().rev() {
            if kind_of(kinds, span.state.0) & FLUID != 0 {
                top_water.get_or_insert((i32::from(span.max), span.state));
            } else {
                column.surface = Some(Surface {
                    height: i32::from(span.max),
                    state: span.state,
                    water: top_water,
                    biome: span.biome,
                });
                break;
            }
        }
        if column.surface.is_none()
            && let Some((height, state)) = top_water
        {
            let air = *air_state.get_or_insert_with(|| {
                BlockStateId(kinds.iter().position(|&k| k & AIR != 0).unwrap_or(0) as u32)
            });
            column.surface = Some(Surface {
                height: min_y,
                state: air,
                water: Some((height, state)),
                biome: biome_in_sections(
                    min_y,
                    sections,
                    (col & 15) as i32,
                    height - 1,
                    (col >> 4) as i32,
                ),
            });
        }
    }
    Arc::new(columns)
}

/// A chunk's 256 columns, summarized section by section on the far-terrain worker.
pub(crate) fn summarize(chunk: &Chunk, kinds: &[u8]) -> Arc<[Column; 256]> {
    summarize_sections(chunk.min_y(), &chunk.sections, kinds)
}
/// The water source state: the first plain kept fluid without light
/// (`minecraft:water` comes before lava, and its level 0 first).
pub(super) fn water_source(kinds: &[u8]) -> Option<BlockStateId> {
    kinds
        .iter()
        .position(|&kind| kind == KEPT | FLUID)
        .map(|i| BlockStateId(i as u32))
}
/// `state_kinds` bits: kept in columns, a fluid, the air state, a block
/// holding water; the light emission is in the high nibble.
pub(super) const KEPT: u8 = 1;
pub(super) const FLUID: u8 = 2;
pub(super) const AIR: u8 = 4;
/// A block holding water that draws as none (kelp, seagrass, bubble columns,
/// waterlogged blocks that aren't kept): far terrain draws water there, or
/// kelp reaching the surface leaves holes in the sea.
pub(super) const WATERY: u8 = 8;
/// A snow layer too thin to be kept ([`SNOW_ON_TOP`]): `WATERY` alone, which
/// no block holding water is.
pub(super) const SNOW: u8 = WATERY;
/// What `summarize` needs of each block state, read from the facts
/// once: matching their names for every block made observing a chunk slow.
pub(crate) fn state_kinds(facts: &BlockFacts) -> Vec<u8> {
    (0..facts.states.len())
        .map(|i| {
            let state = BlockStateId(i as u32);
            let f = facts.get(state);
            let fluid = matches!(&*f.name, "minecraft:water" | "minecraft:lava");
            // Chorus is thin and non-solid but a visible part of the far End.
            let chorus = matches!(
                &*f.name,
                "minecraft:chorus_plant" | "minecraft:chorus_flower"
            );
            let kept = !facts.is_air(state)
                && (f.solid_render
                    || f.full_collision
                    || f.name.ends_with("_leaves")
                    || chorus
                    || fluid
                    || nearly_full(&f.name));
            let watery = !kept && !facts.is_air(state) && f.fluid == crate::blocks::Fluid::Water;
            let snow = !kept && &*f.name == "minecraft:snow";
            (u8::from(kept || watery) * KEPT)
                | (u8::from(fluid || watery) * FLUID)
                | (u8::from(watery) * WATERY)
                | (u8::from(snow) * SNOW)
                | (u8::from(state == facts.air) * AIR)
                | (f.emission.min(15) << 4)
        })
        .collect()
}
/// Blocks that fill their cell but neither draw solid nor collide as a full
/// block: far terrain draws them as blocks, or patches of powder snow leave
/// holes in mountains (and paths and fields dips). Slabs use the same
/// full-cell approximation as stairs, so distant slab builds remain visible.
pub(super) fn nearly_full(name: &str) -> bool {
    matches!(
        name,
        "minecraft:powder_snow"
            | "minecraft:dirt_path"
            | "minecraft:farmland"
            | "minecraft:honey_block"
    ) || name.ends_with("_stairs")
        || name.ends_with("_slab")
        || name.contains("fence")
        || name.contains("_wall")
        || name.contains("bars")
        || name.contains("_pane")
        || name.contains("chain")
        || name.contains("ladder")
}
