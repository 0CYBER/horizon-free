//! The passes that make a tile's terrain, finished for one level.
use crate::{
    Error,
    density::{Graph, Kind, Sampler, Writer},
    rules::Rules,
    world::{Climate, Palette, World},
};
use horizon_core::{
    density::{
        Beardifier, BinaryOp, SamplerShape, UnaryOp,
        graph::{UpscaleAxis, UpscaleMode},
    },
    geometry::trig::sine_table,
    noise::SimplexNoise,
    random::LegacyRandom,
};
use horizon_gpu_compute::{
    Groups, Memory, Program, Step,
    spirv::{Module, Value},
};
use horizon_world::{
    registry::BlockStateId,
    worldgen::{
        aquifer::AquiferField,
        generator::gpu::{Biomes, Level, Parts},
        material_condition::MaterialRule,
        router::RouterField,
    },
};
use std::{collections::HashMap, sync::Arc};

/// Chunks along X and Z in a tile.
pub const SIZE: [i32; 2] = [16, 16];
/// The tile made first where no tile is near, so that the chunks around a player who just arrived don't
/// wait for a whole one. Every buffer of [`SIZE`] holds it, and every shader takes its size from `world`.
pub const SMALL: [i32; 2] = [8, 8];
/// Bytes of structure pieces a tile may hold (32 each).
pub const PIECES: u64 = 2 << 20;
/// The depth intervals of the climate boxes that `names.glsl` has room for.
const DEPTHS: usize = 4;
/// The highest block of an ore vein plus one, in the Overworld.
const VEIN_TOP: i32 = 51;
/// The block rows a chunk has in the shaders' buffers, however many the level's noise fills.
const ROWS: u32 = 384;
/// `code.glsl`'s codes of what fills the room up to the sea level.
const IS_AIR: u32 = 1;
const IS_WATER: u32 = 2;
const IS_LAVA: u32 = 3;

macro_rules! shaders {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_bytes!(concat!("../shaders/spv/", $name, ".spv")).as_slice())),*]
    };
}
const SHADERS: [(&str, &[u8]); 20] = shaders![
    "args",
    "axes",
    "biomes",
    "blocks",
    "cells",
    "climate",
    "columns",
    "ellipsoids",
    "fiddles",
    "flatten",
    "info",
    "lattice",
    "near",
    "noises",
    "origins",
    "pack",
    "surface",
    "tops",
    "tunnels",
    "walk",
];
/// Every buffer by its binding.
const BIND: [&str; 38] = [
    "rows",
    "permutations",
    "origins",
    "axes",
    "columns",
    "lattice",
    "heads",
    "spline_nodes",
    "spline_points",
    "world",
    "surface",
    "cells",
    "info",
    "mask",
    "codes",
    "leaves",
    "biomes",
    "fiddles",
    "tops",
    "result",
    "updates",
    "heights",
    "beards",
    "pieces",
    "beard_kernel",
    "sine",
    "tunnels",
    "ellipsoids",
    "counts",
    "path",
    "widths",
    "checks",
    "climates",
    "packed",
    "sections",
    "near_axes",
    "flat_heights",
    "column_noises",
];

/// The two ore veins of the rules, in their order, and where they stand in `vein`'s answers.
struct Vein<'a> {
    blocks: [BlockStateId; 3],
    chance: f32,
    samplers: [&'a Sampler; 3],
}
/// Collects the veins that every block is asked about: the rules before the first other rule that has an
/// answer are not enough to look at, so a vein under a condition is refused.
fn veins<'a>(rule: &'a MaterialRule, out: &mut Vec<Vein<'a>>, always: bool) -> Result<(), Error> {
    match rule {
        MaterialRule::Reference(rule) => veins(rule, out, always)?,
        MaterialRule::Sequence(rules) => {
            for rule in rules {
                veins(rule, out, always)?;
            }
        }
        MaterialRule::Condition { then_run, .. } => veins(then_run, out, false)?,
        MaterialRule::OreVein {
            ore,
            raw_ore,
            filler,
            raw_ore_chance,
            density,
            richness,
            filler_gap,
            positive_y,
            ..
        } => {
            if !always || positive_y[1] >= VEIN_TOP {
                return Err("an ore vein that is not the Overworld's".into());
            }
            out.push(Vein {
                blocks: [*ore, *raw_ore, *filler],
                chance: *raw_ore_chance,
                samplers: [density, richness, filler_gap],
            });
        }
        MaterialRule::Block(_) | MaterialRule::Bandlands => {}
    }
    Ok(())
}

struct Modules(HashMap<&'static str, Module>);
impl Modules {
    fn set(&mut self, name: &str, value: Value) -> Result<(), Error> {
        for module in self.0.values_mut() {
            module.set(name, value)?;
        }
        Ok(())
    }
    /// Writes a list in every shader that has it.
    fn table(&mut self, name: &str, entries: &[Vec<Value>]) -> Result<(), Error> {
        for module in self.0.values_mut().filter(|m| m.has(name)) {
            module.table(name, entries)?;
        }
        Ok(())
    }
    fn get(&mut self, name: &str) -> &mut Module {
        self.0.get_mut(name).expect("a shader of this list")
    }
    /// Writes a function of the position alone.
    fn density<'a>(
        &mut self,
        shader: &str,
        name: &str,
        graph: &mut Graph<'a>,
        kind: Kind,
        sampler: &'a Sampler,
    ) -> Result<(), Error> {
        self.get(shader)
            .define(name, |body, p| -> Result<_, Error> {
                let mut writer = Writer::new(graph, kind, body, p[0], p.get(1).copied())?;
                if shader == "blocks" {
                    writer = writer.near();
                }
                if name == "final_density" {
                    writer = writer.beard();
                }
                Ok(Some(writer.value(body, sampler)?))
            })
    }
}

/// What a tile is made with.
pub struct Terrain {
    pub program: Program,
    /// The passes of a [`SMALL`] tile.
    pub small: Vec<Step>,
    pub world: World,
    pub palette: Arc<[BlockStateId]>,
    pub level: Level,
}

/// The program for the level, or why its terrain can't be the GPU's.
pub fn terrain(parts: &Parts<'_>) -> Result<Terrain, Error> {
    let mut graph = Graph::default();
    let mut palette = Palette::new(parts)?;
    let mut modules = Modules(HashMap::new());
    for (name, spirv) in SHADERS {
        modules.0.insert(name, Module::new(spirv)?);
    }
    let router = |field| parts.router.get(field);

    let level = parts.level;
    // The climate's columns come first (`C_OFFSET` and so on).
    let depth = graph.shape(router(RouterField::Depth))?;
    let (gradient, offset) = match *depth {
        SamplerShape::Binary {
            operation: BinaryOp::Add,
            left,
            right,
        } => (Some(left), right),
        SamplerShape::Constant(0.0) => (None, router(RouterField::Depth)),
        _ => return Err("the biomes' depth is not a gradient and an offset".into()),
    };
    let climate = [
        offset,
        router(RouterField::Temperature),
        router(RouterField::Vegetation),
        router(RouterField::Continents),
        router(RouterField::Erosion),
        router(RouterField::Ridges),
    ];
    // A column has one value of each, asked at Y 0: the CPU asks at every height. The End's biomes
    // only read the erosion.
    let read: &[_] = match parts.biomes {
        Biomes::End(_) => &[router(RouterField::Erosion)],
        Biomes::Climate(_) => &climate,
    };
    for &sampler in read {
        if !graph.independent_of_y(sampler)? {
            return Err("the biomes' climate changes with height".into());
        }
    }
    for sampler in climate {
        graph.own_column(sampler)?;
    }
    match gradient {
        Some(gradient) => {
            modules.density("biomes", "depth_gradient", &mut graph, Kind::Step, gradient)?;
        }
        None => modules
            .get("biomes")
            .define("depth_gradient", |body, _| -> Result<_, Error> {
                Ok(Some(body.float(0.0)))
            })?,
    }

    // Every block: this finds what is interpolated. The density's own corners come before the veins'.
    let density = router(RouterField::FinalDensity);
    modules.density("blocks", "final_density", &mut graph, Kind::Blocks, density)?;
    let density_lattices = graph.lattices.len();
    let mut found = Vec::new();
    veins(parts.rule, &mut found, true)?;
    let stone = palette.number(parts.default_block);
    let mut vein_blocks = vec![stone];
    if !found.is_empty() {
        let [first, second] = &found[..] else {
            return Err("there are not two ore veins".into());
        };
        if (1..3).any(|k| !Arc::ptr_eq(first.samplers[k], second.samplers[k])) {
            return Err("the ore veins differ in more than their density".into());
        }
        // The rules know a vein by its ore.
        if first.blocks[0] == second.blocks[0] {
            return Err("both ore veins have the same ore".into());
        }
        for (name, sampler) in [
            ("vein_density_0", first.samplers[0]),
            ("vein_density_1", second.samplers[0]),
            ("vein_richness", first.samplers[1]),
            ("vein_gap", first.samplers[2]),
        ] {
            modules.density("blocks", name, &mut graph, Kind::Blocks, sampler)?;
        }
        modules.set("VEIN_CHANCE_0", Value::Float(first.chance))?;
        modules.set("VEIN_CHANCE_1", Value::Float(second.chance))?;
        for vein in [first, second] {
            vein_blocks.extend(vein.blocks.map(|block| palette.number(block)));
        }
    }
    let vein_top = if found.is_empty() {
        level.min_y - 64
    } else {
        VEIN_TOP
    };
    if let Some(barrier) = parts.aquifer(AquiferField::Barrier) {
        modules.density("blocks", "barrier", &mut graph, Kind::Point, barrier)?;
    }

    // The corners. Their noises have to have the first rows: only those have their axes worked out.
    if graph.row_count() != 0 {
        return Err("a noise of a block that is not in `near_axes`".into());
    }
    modules
        .get("lattice")
        .define("lattice_at", |body, arguments| -> Result<_, Error> {
            let [p, column, at, points] = arguments[..] else {
                return Err("lattice_at".into());
            };
            let lattices = graph.lattices.clone();
            let (own, veins) = lattices.split_at(density_lattices);
            let place = [p, column, at, points];
            corners(&mut graph, body, place, 0, own)?;
            let low = body.call("under_vein_top", &[p])?;
            body.when(low, |body| {
                corners(&mut graph, body, place, density_lattices, veins)
            })?;
            Ok(None)
        })?;
    let table_rows = graph.row_count();

    let aquifers = parts.aquifer(AquiferField::Barrier).is_some();
    // `cells.comp` and `blocks.comp` draw these from Xoroshiro only.
    if level.legacy && (aquifers || !found.is_empty()) {
        return Err("aquifers or ore veins with the legacy random".into());
    }
    let surface_level = if aquifers {
        surface(&mut modules, &mut graph, parts)?;
        aquifer(&mut modules, &mut graph, parts)?;
        None
    } else {
        // Without aquifers only the surface rules read it.
        let level = graph.unwrapped(router(RouterField::ChunkSurfaceLevel))?;
        let SamplerShape::Constant(value) = *graph.shape(level)? else {
            return Err("a surface that is searched for without aquifers".into());
        };
        Some(value.floor() as i32)
    };

    let mut rules = Rules::new(&mut graph, parts, &mut palette, vein_blocks)?;
    rules.write(modules.get("walk"))?;
    let (column_noises, vein_blocks) = (rules.columns, rules.veins);
    let one = |v: u32| vec![Value::Uint(v)];
    modules.table(
        "vein_blocks",
        &vein_blocks.into_iter().map(one).collect::<Vec<_>>(),
    )?;
    let rows = column_noises
        .iter()
        .map(|(_, rows, _)| rows.map(Value::Uint).to_vec());
    modules.table("noise_rows", &rows.collect::<Vec<_>>())?;
    let scales = column_noises
        .iter()
        .map(|(.., scale)| vec![Value::Double(*scale)]);
    modules.table("noise_scale", &scales.collect::<Vec<_>>())?;

    let near_rows = graph.near_rows()?;
    let mut rows: Vec<_> = near_rows.iter().copied().map(one).collect();
    let mut scales: Vec<_> = (graph.near.iter())
        .map(|near| near.scale.map(Value::Double).to_vec())
        .collect();
    if rows.is_empty() {
        // Nothing reads them, but a list has an entry.
        rows.push(one(0));
        scales.push([0.0; 3].map(Value::Double).to_vec());
    }
    modules.table("near_row", &rows)?;
    modules.table("near_scale", &scales)?;

    let mut climate = Climate::new(parts)?;
    if climate.depths.len() > DEPTHS {
        return Err("the biomes have other depths".into());
    }
    // Intervals without a box are never the nearest.
    climate.depths.resize(DEPTHS, [0; 2]);
    let end = *climate.starts.last().expect("the first one's start");
    climate.starts.resize(DEPTHS + 1, end);
    modules.table(
        "depth_start",
        &climate.starts.iter().copied().map(one).collect::<Vec<_>>(),
    )?;
    let boxes = climate
        .depths
        .iter()
        .map(|depth| depth.map(Value::Int).to_vec());
    modules.table("depth_box", &boxes.collect::<Vec<_>>())?;

    // Nothing adds a column from here on.
    modules
        .get("columns")
        .define("columns_at", |body, arguments| -> Result<_, Error> {
            let keys = graph.columns.clone();
            let mut writer = Writer::new(&mut graph, Kind::Columns, body, arguments[0], None)?;
            for (k, value) in writer.values(body, &keys)?.into_iter().enumerate() {
                let k = body.uint(k as u32);
                body.call("set_column", &[arguments[1], k, value])?;
            }
            Ok(None)
        })?;

    // The frozen oceans' noises don't depend on the seed.
    let frozen = graph.tables.len() as u32;
    let mut random = LegacyRandom::new(3456);
    let mut simplex: Vec<_> = (0..3)
        .map(|_| SimplexNoise::with_skipped_offsets(&mut random, true))
        .collect();
    simplex.push(SimplexNoise::with_skipped_offsets(
        &mut LegacyRandom::new(2345),
        true,
    ));
    let tables = simplex
        .iter()
        .map(|s| (*s.table().offsets(), *s.table().permutations()));
    graph.tables.extend(tables);

    for (name, biome) in [
        ("ERODED_BADLANDS", "minecraft:eroded_badlands"),
        ("FROZEN_OCEAN", "minecraft:frozen_ocean"),
        ("DEEP_FROZEN_OCEAN", "minecraft:deep_frozen_ocean"),
    ] {
        let id = parts
            .data
            .biome_id(biome)
            .ok_or_else(|| format!("no {biome}"))?;
        modules.set(&format!("B_{name}"), Value::Uint(id.0))?;
        if name != "ERODED_BADLANDS" {
            let melts = parts.melts(id).ok_or("a frozen ocean of another kind")?;
            modules.set(&format!("MELTS_{name}"), Value::Bool(melts))?;
        }
    }
    let room = Room::new();
    let near = graph.near.len() as u32;
    let world = World::new(parts, &mut palette, SIZE)?;
    let [caves, canyons] = world.carvers;
    let cell = graph.cell.ok_or("a density that is not interpolated")?;
    let [cell_xz, cell_y] = [cell[0], cell[1]];
    let fluid = if parts.default_fluid
        == parts
            .data
            .registry()
            .default_state("minecraft:air")
            .ok_or("no air")?
    {
        IS_AIR
    } else if parts.default_fluid
        == parts
            .data
            .registry()
            .default_state("minecraft:water")
            .ok_or("no water")?
    {
        IS_WATER
    } else {
        IS_LAVA
    };
    let end = match parts.biomes {
        Biomes::End(ids) => Some(ids),
        Biomes::Climate(_) => None,
    };
    for (name, value) in [
        ("MIN_Y", level.min_y),
        ("SEA_LEVEL", level.sea_level),
        ("CELL_XZ", cell_xz),
        ("CELL_Y", cell_y),
        ("VEIN_TOP", vein_top),
        ("SURFACE_LEVEL", surface_level.unwrap_or(0)),
    ] {
        modules.set(name, Value::Int(value))?;
    }
    for (name, value) in [
        ("AQUIFERS", aquifers),
        ("LEGACY", level.legacy),
        ("END_BIOMES", end.is_some()),
    ] {
        modules.set(name, Value::Bool(value))?;
    }
    for (i, id) in end.into_iter().flatten().enumerate() {
        // The shaders keep a biome in a byte.
        modules.set(
            &format!("B_END_{i}"),
            Value::Uint(u8::try_from(id.0)?.into()),
        )?;
    }
    for (name, value) in [
        ("NOISE_HEIGHT", level.noise_height as u32),
        ("QUARTS", level.height as u32 / 4),
        ("FLUID", fluid),
        ("CAVES", caves),
        ("CANYONS", canyons),
        ("COLUMNS", graph.columns.len() as u32),
        ("LATTICES", graph.lattices.len() as u32),
        ("COLUMN_NOISES", column_noises.len() as u32),
        ("NEAR_COUNT", near),
        ("TABLE_FROZEN", frozen),
        ("MAX_ELLIPSOIDS", room.ellipsoids),
        ("MAX_TUNNELS", room.tunnels),
        ("MAX_CANYONS", room.canyons),
        ("MAX_PACKED", room.packed),
    ] {
        modules.set(name, Value::Uint(value))?;
    }
    let words = |values: &[f32]| values.iter().flat_map(|v| v.to_le_bytes()).collect();
    let [rows, permutations, spline_nodes, spline_points] = graph.buffers();
    let mut buffers = vec![
        ("rows", Memory::Table(rows)),
        ("permutations", Memory::Table(permutations)),
        ("spline_nodes", Memory::Table(spline_nodes)),
        ("spline_points", Memory::Table(spline_points)),
        ("leaves", Memory::Table(climate.leaves)),
        ("beard_kernel", Memory::Table(words(Beardifier::kernel()))),
        ("sine", Memory::Table(words(sine_table()))),
        ("world", Memory::Input(world.size())),
        ("origins", Memory::Input(16)),
        ("beards", Memory::Input(48 * CHUNKS)),
        ("pieces", Memory::Input(PIECES)),
    ];
    let points = [
        (16 * SIZE[0] / cell_xz) as u32 + 1,
        (level.noise_height / cell_y) as u32 + 1,
        (16 * SIZE[1] / cell_xz) as u32 + 1,
    ];
    let counts = Counts {
        points,
        cell: [cell_xz as u32, cell_y as u32],
        noise_height: level.noise_height as u32,
        sections: level.height as u32 / 16,
        aquifers,
        carvers: caves + canyons > 0,
        climate: end.is_none(),
        rows: table_rows,
        columns: graph.columns.len() as u32,
        lattices: graph.lattices.len() as u32,
        column_noises: column_noises.len() as u32,
        near,
    };
    buffers.extend(memory(&counts, &room));
    let shaders = (SHADERS.into_iter()).map(|(name, _)| (name, modules.0[name].finish()));
    Ok(Terrain {
        small: steps(&counts, SMALL),
        program: Program {
            shaders: shaders.collect(),
            buffers,
            bind: BIND.to_vec(),
            steps: steps(&counts, SIZE),
            seeded: vec!["rows", "permutations"],
            data: graph
                .settings()
                .into_iter()
                .chain(world.settings())
                .collect(),
            frames: 1,
        },
        world,
        palette: palette.blocks(),
        level,
    })
}

/// Writes the values of `samplers` at a corner to their places, from `first` on.
fn corners<'a>(
    graph: &mut Graph<'a>,
    body: &mut horizon_gpu_compute::spirv::Body<'_>,
    [p, column, at, points]: [u32; 4],
    first: usize,
    samplers: &[&'a Sampler],
) -> Result<(), Error> {
    let mut writer = Writer::new(graph, Kind::Lattice, body, p, Some(column))?;
    let values = writer.all(body, samplers)?;
    for (k, value) in values.into_iter().enumerate() {
        let k = body.uint((first + k) as u32);
        body.call("set_lattice", &[k, at, points, value])?;
    }
    Ok(())
}

/// Whether an upscale of what has no height is `walk.comp`'s, between the chunks' corners.
fn bilinear(axes: [UpscaleAxis; 3]) -> bool {
    axes.map(|axis| axis.cell_size) == [16, 1, 16]
        && [axes[0], axes[2]].iter().all(|axis| axis.mode == UpscaleMode::InterpolateLinear)
        // Its weights add up to 1 only nearly.
        && axes[1].mode != UpscaleMode::BSplineCubic
}

/// The highest block of the ground, which the aquifers and the surface rules search for in the same way.
fn surface<'a>(
    modules: &mut Modules,
    graph: &mut Graph<'a>,
    parts: &Parts<'a>,
) -> Result<(), Error> {
    let other = "the surface is not searched for as in the Overworld";
    let search = graph.unwrapped(parts.aquifer(AquiferField::SurfaceLevel).ok_or(other)?)?;
    let shape = graph.shape(search)?;
    let SamplerShape::Surface {
        density,
        upper,
        lower: -64,
        height: 8,
    } = *shape
    else {
        return Err(other.into());
    };
    let level = graph.unwrapped(parts.router.get(RouterField::ChunkSurfaceLevel))?;
    let input = match *graph.shape(level)? {
        SamplerShape::Interpolated {
            input,
            cell_size: [16, 1, 16],
        } => input,
        SamplerShape::Upscale { input, axes } if bilinear(axes) => input,
        _ => return Err(other.into()),
    };
    if !Arc::ptr_eq(graph.unwrapped(input)?, search) {
        return Err(other.into());
    }
    let upper = graph.column(upper)?;
    modules.density("surface", "surface_density", graph, Kind::Step, density)?;
    modules
        .get("surface")
        .define("surface_upper", |body, column| -> Result<_, Error> {
            let k = body.uint(upper);
            Ok(Some(body.call("column_value", &[column[0], k])?))
        })
}

fn aquifer<'a>(
    modules: &mut Modules,
    graph: &mut Graph<'a>,
    parts: &Parts<'a>,
) -> Result<(), Error> {
    let other = "the aquifers are not the Overworld's";
    let field = |field| parts.aquifer(field).ok_or(other);
    let SamplerShape::Binary {
        operation: BinaryOp::Minimum { .. },
        left: exclusion_a,
        right,
    } = *graph.shape(field(AquiferField::Exclusion)?)?
    else {
        return Err(other.into());
    };
    let SamplerShape::Unary {
        operation: UnaryOp::Maximum(0.0),
        input: exclusion_b,
    } = *graph.shape(right)?
    else {
        return Err(other.into());
    };
    for (name, sampler) in [
        ("exclusion_a", exclusion_a),
        ("exclusion_b", exclusion_b),
        ("floodedness", field(AquiferField::Floodedness)?),
        ("spread", field(AquiferField::Spread)?),
        ("lava", field(AquiferField::Lava)?),
    ] {
        modules.density("cells", name, graph, Kind::Point, sampler)?;
    }
    Ok(())
}

const CHUNKS: u64 = (SIZE[0] * SIZE[1]) as u64;
/// Room in the lists: a wide margin over what a tile holds, and `overflow` tells if it isn't enough.
struct Room {
    ellipsoids: u32,
    tunnels: u32,
    canyons: u32,
    packed: u32,
}
impl Room {
    fn new() -> Self {
        let chunks = CHUNKS as u32;
        Self {
            ellipsoids: (chunks * 700).max(60_000),
            tunnels: (chunks * 6).max(4_000) + 3_000,
            canyons: chunks / 4 + 200,
            packed: (chunks * 14_000).max(400_000),
        }
    }
}
struct Counts {
    /// The density's corners in a tile, and the blocks between them across and up.
    points: [u32; 3],
    cell: [u32; 2],
    noise_height: u32,
    /// The level's sections.
    sections: u32,
    aquifers: bool,
    carvers: bool,
    climate: bool,
    rows: u32,
    columns: u32,
    lattices: u32,
    column_noises: u32,
    near: u32,
}
/// Quart columns: with the climate's border, with the biomes' and with the zoom's.
const fn quarts([x, z]: [i32; 2], border: u32) -> u32 {
    (4 * x as u32 + border) * (4 * z as u32 + border)
}
const fn cells([x, z]: [i32; 2]) -> u32 {
    35 * (x as u32 + 2) * (z as u32 + 2)
}
/// Rows of a tile's near lattice, of `near` of them a side.
const fn near_points(near: u32, [x, z]: [i32; 2]) -> u32 {
    near * (16 * (x + z) as u32 + 384)
}

/// What comes back, and the buffer it comes back in.
const COPIED: [(&str, &str); 6] = [
    ("counts", "host_counts"),
    ("info", "host_info"),
    ("sections", "host_sections"),
    ("flat_heights", "host_flat_heights"),
    ("biomes", "host_biomes"),
    ("packed", "host_packed"),
];
/// The word of `counts` that counts the words of `packed`.
const PACKED_WORDS: usize = 12;

fn memory(counts: &Counts, room: &Room) -> Vec<(&'static str, Memory)> {
    let chunks = CHUNKS;
    let points: u64 = counts.points.iter().map(|v| u64::from(*v)).product();
    let near = u64::from(near_points(counts.near, SIZE).max(1));
    let words = [
        (
            "axes",
            // A density without noise has no rows, and a buffer has a size.
            u64::from(3 * counts.rows.max(1) * counts.points.iter().sum::<u32>()),
        ),
        ("columns", u64::from(counts.columns * quarts(SIZE, 24))),
        ("lattice", u64::from(counts.lattices) * points),
        ("heads", chunks),
        ("surface", u64::from(quarts(SIZE, 24))),
        ("cells", u64::from(cells(SIZE))),
        ("info", 2 * chunks),
        ("mask", 3072 * chunks),
        ("codes", 24576 * chunks),
        ("biomes", 24 * u64::from(quarts(SIZE, 2))),
        ("fiddles", 98 * u64::from(quarts(SIZE, 2))),
        ("tops", 13 * 256 * chunks),
        ("result", 24576 * chunks),
        ("updates", 3072 * chunks),
        ("heights", 1536 * chunks),
        ("tunnels", 26 * u64::from(room.tunnels)),
        ("ellipsoids", 24 * u64::from(room.ellipsoids)),
        ("counts", 13),
        ("path", 6 * 112 * u64::from(room.tunnels)),
        ("widths", 384 * u64::from(room.canyons)),
        ("checks", 4 * u64::from(room.tunnels)),
        (
            "climates",
            (6 + 3 * DEPTHS as u64) * u64::from(quarts(SIZE, 8)),
        ),
        ("packed", u64::from(room.packed)),
        ("sections", 96 * chunks),
        ("near_axes", 3 * near),
        ("flat_heights", 256 * chunks),
        (
            "column_noises",
            256 * u64::from(counts.column_noises) * chunks,
        ),
    ];
    let size = |name| {
        let found = words.iter().find(|(n, _)| *n == name);
        4 * found.expect("a buffer of this list").1
    };
    let copied = COPIED.map(|(from, to)| (to, Memory::Output(size(from))));
    let own = words.map(|(name, words)| (name, Memory::Gpu(4 * words)));
    own.into_iter().chain(copied).collect()
}

/// The passes in their order. None may hold the GPU for long, not even an idle one whose clocks are a
/// twelfth of the full ones: big ones are cut into parts.
fn steps(counts: &Counts, size: [i32; 2]) -> Vec<Step> {
    let chunks = (size[0] * size[1]) as u32;
    let [bordered, climates, biomes] = [24, 8, 2].map(|border| quarts(size, border));
    let near = near_points(counts.near, size);
    let [across, up] = counts.cell;
    let points = [
        16 * size[0] as u32 / across + 1,
        counts.points[1],
        16 * size[1] as u32 / across + 1,
    ];
    let mut out = Vec::new();
    let run = |shader, first: u32, groups| {
        let [x, y, z] = points;
        Step::Run {
            shader,
            push: vec![
                x,
                y,
                z,
                1,
                across,
                up,
                across,
                counts.rows,
                first,
                size[1] as u32,
            ],
            groups,
        }
    };
    // One invocation an item, at most `step` items at once.
    let each = |out: &mut Vec<Step>, shader, items: u32, step: u32, local: u32| {
        for first in (0..items).step_by((step as usize).max(1)) {
            let groups = step.min(items - first).div_ceil(local);
            out.push(run(shader, first, Groups::Direct([groups, 1, 1])));
        }
    };
    out.extend(["counts", "mask", "heads"].map(|name| Step::Fill(name, 0)));
    if counts.noise_height < ROWS {
        // The blocks above what the noise fills are air; no pass writes their codes.
        out.push(Step::Fill("codes", u32::from_ne_bytes([IS_AIR as u8; 4])));
    }
    let coordinates: u32 = points.iter().sum();
    out.push(run(
        "axes",
        0,
        Groups::Direct([coordinates.div_ceil(64), counts.rows, 1]),
    ));
    each(&mut out, "columns", bordered, 1 << 15, 64);
    each(&mut out, "surface", bordered, bordered, 64);
    if counts.aquifers {
        each(&mut out, "cells", cells(size), 1 << 17, 64);
    }
    each(&mut out, "info", chunks, chunks, 64);
    each(&mut out, "near", near, near, 64);
    each(&mut out, "lattice", points.iter().product(), 1 << 19, 64);
    if counts.carvers {
        let origins = (size[0] + 16) as u32 * (size[1] + 16) as u32;
        each(&mut out, "origins", origins, origins, 64);
        // The tunnels, and then those they split into.
        for round in 0..2 {
            out.push(run("args", round, Groups::Direct([1; 3])));
            out.push(run("tunnels", 0, Groups::Indirect("counts", 0)));
        }
        each(&mut out, "ellipsoids", chunks, 256, 1);
    }
    for first in (0..chunks).step_by(128) {
        // A workgroup is 4x8x4 blocks.
        let groups = [16 * counts.noise_height / 8, (chunks - first).min(128), 1];
        out.push(run("blocks", first, Groups::Direct(groups)));
    }
    each(&mut out, "tops", chunks * 256, 1 << 18, 64);
    if counts.climate {
        each(&mut out, "climate", climates, 1 << 15, 64);
    }
    each(&mut out, "biomes", biomes, 1 << 18, 64);
    each(&mut out, "fiddles", biomes * 98, 1 << 22, 64);
    each(&mut out, "noises", chunks, 512, 1);
    each(&mut out, "walk", chunks * 256, 1 << 15, 64);
    each(&mut out, "flatten", chunks * 256, 1 << 18, 64);
    for first in (0..chunks).step_by(1024) {
        let groups = [counts.sections, (chunks - first).min(1024), 1];
        out.push(run("pack", first, Groups::Direct(groups)));
    }
    let [copied @ .., (packed, host_packed)] = COPIED;
    out.extend(copied.map(|(from, to)| Step::Copy(from, to)));
    out.push(Step::CopyCounted {
        from: packed,
        to: host_packed,
        counts: "host_counts",
        word: PACKED_WORDS,
        unit: 4,
    });
    out
}

#[cfg(test)]
mod tests {
    use crate::density::{Graph, Kind, Sampler};
    use horizon_core::{
        density::{
            GradientSampler, SliceAxes, SliceSampler, TilingMode,
            graph::{UpscaleAxis, UpscaleMode},
        },
        geometry::Axis,
    };
    use horizon_world::{
        level::data::load_registry,
        worldgen::{
            generator::{GeneratorData, OverworldGenerator},
            overrides::WorldgenOverrides,
        },
    };
    use serde_json::Value;

    /// An interpolated Y gradient as the density, under a plain surface rule, has no noise rows.
    #[test]
    fn no_buffer_is_empty_without_noise_rows() {
        let counts = super::Counts {
            points: [65, 49, 65],
            cell: [4, 8],
            noise_height: 384,
            sections: 24,
            aquifers: false,
            carvers: false,
            climate: true,
            rows: 0,
            columns: 6,
            lattices: 1,
            column_noises: 9,
            near: 0,
        };
        for (name, memory) in super::memory(&counts, &super::Room::new()) {
            let (super::Memory::Gpu(size) | super::Memory::Output(size)) = memory else {
                panic!("{name} is not the program's own");
            };
            assert!(size > 0, "{name}");
        }
    }

    fn gradient(axis: Axis) -> Sampler {
        let sampler = GradientSampler::compile(axis, TilingMode::ClampToEdge, 0, 64, 1.0, -1.0);
        std::sync::Arc::new(sampler)
    }

    /// `surface.comp` passes a height, and 0 for X and Z.
    #[test]
    fn a_surface_search_may_only_read_the_height() {
        let (spirv_name, spirv) = (super::SHADERS.iter())
            .find(|(name, _)| *name == "surface")
            .unwrap();
        let density = |axis| {
            let module = super::Module::new(spirv).unwrap();
            let mut modules = super::Modules([(*spirv_name, module)].into());
            let sampler = gradient(axis);
            let mut graph = Graph::default();
            (modules.density(
                "surface",
                "surface_density",
                &mut graph,
                Kind::Step,
                &sampler,
            ))
            .map_err(|why| why.to_string())
        };
        assert_eq!(density(Axis::Y), Ok(()));
        let refused = Err("a surface search that reads X or Z".to_owned());
        assert_eq!(density(Axis::X), refused);
        assert_eq!(density(Axis::Z), refused);
    }

    /// A slice at one X or Z is another function than what is in it.
    #[test]
    fn only_a_slice_at_a_height_is_looked_through() {
        let input = gradient(Axis::X);
        let sliced = |axes| -> Sampler {
            let input = input.clone();
            std::sync::Arc::new(SliceSampler { input, axes })
        };
        let (at_y, at_x) = (sliced(SliceAxes::Y(0)), sliced(SliceAxes::X(0)));
        let mut graph = Graph::default();
        let inside = graph.unwrapped(&at_y).unwrap();
        assert!(std::sync::Arc::ptr_eq(inside, &input));
        let inside = graph.unwrapped(&at_x).unwrap();
        assert!(std::sync::Arc::ptr_eq(inside, &at_x));
    }

    /// `walk.comp` mixes the chunks' corners linearly.
    #[test]
    fn only_a_linear_upscale_is_the_walk_s() {
        let axes = |x, y| {
            [(16, x), (1, y), (16, UpscaleMode::InterpolateLinear)]
                .map(|(cell_size, mode)| UpscaleAxis { cell_size, mode })
        };
        let linear = UpscaleMode::InterpolateLinear;
        assert!(super::bilinear(axes(linear, UpscaleMode::NearestNeighbor)));
        assert!(!super::bilinear(axes(UpscaleMode::NearestNeighbor, linear)));
        assert!(!super::bilinear(axes(UpscaleMode::BSplineCubic, linear)));
    }

    /// Shaders proven with one pack's numbers must not count as proven with another's.
    #[test]
    #[ignore = "daily"]
    fn a_data_pack_that_changes_one_number_has_to_prove_its_terrain_anew() {
        let root = std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES");
        let root = std::path::PathBuf::from(root);
        let dir = root.join("worldgen");
        let registry = Box::leak(Box::new(load_registry(&root).unwrap()));
        let load = |change: Option<(&str, &str, &str, Value)>| {
            let mut packs = WorldgenOverrides::default();
            if let Some((bundle, id, field, number)) = change {
                let text = std::fs::read_to_string(dir.join(bundle).with_extension("json"));
                let all: Value = serde_json::from_str(&text.unwrap()).unwrap();
                let mut entry = match &all[id] {
                    Value::String(json) => serde_json::from_str(json).unwrap(),
                    entry => entry.clone(),
                };
                assert_ne!(entry[field], number);
                assert!(entry[field].is_number(), "{bundle} {id} {field}");
                entry[field] = number;
                packs.set(bundle, id, entry.to_string());
            }
            GeneratorData::load_with(&dir, registry, &packs).unwrap()
        };
        let fingerprint = |data, seed| {
            let generator = OverworldGenerator::new(data, seed).unwrap();
            let terrain = super::terrain(&generator.gpu_parts().unwrap()).unwrap();
            terrain.program.fingerprint()
        };
        let data = load(None);
        let vanilla = fingerprint(data.clone(), 1);
        assert_eq!(vanilla, fingerprint(data, 2), "a new world's seed");
        for (bundle, id, field, number) in [
            (
                "noises",
                "minecraft:cave_cheese",
                "base_amplitude",
                0.8.into(),
            ),
            ("noises", "minecraft:surface", "base_amplitude", 0.8.into()),
            ("carvers", "minecraft:cave", "probability", 0.2.into()),
        ] {
            let packed = fingerprint(load(Some((bundle, id, field, number))), 1);
            assert_ne!(vanilla, packed, "{bundle} {id} {field}");
        }
    }

    /// The shaders draw aquifers and ore veins from Xoroshiro, which a legacy level doesn't use.
    #[test]
    #[ignore = "daily"]
    fn a_legacy_level_with_aquifers_or_ore_veins_is_the_cpu_s() {
        let root = std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES");
        let root = std::path::PathBuf::from(root);
        let registry = Box::leak(Box::new(load_registry(&root).unwrap()));
        let entry = |bundle: &str, id: &str| -> Value {
            let file = root.join("worldgen").join(bundle).with_extension("json");
            let all: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
            match &all[id] {
                Value::String(json) => serde_json::from_str(json).unwrap(),
                entry => entry.clone(),
            }
        };
        let nether = |bundle: &str, json: Value| {
            let mut packs = WorldgenOverrides::default();
            packs.set(bundle, "minecraft:nether", json.to_string());
            let data = GeneratorData::load_with(&root.join("worldgen"), registry, &packs).unwrap();
            let dimension = "minecraft:the_nether";
            let generator =
                OverworldGenerator::for_dimension(data, 1, "minecraft:normal", dimension).unwrap();
            super::terrain(&generator.gpu_parts().unwrap())
                .map(drop)
                .map_err(|why| why.to_string())
        };
        let refused = Err("aquifers or ore veins with the legacy random".to_owned());
        let mut settings = entry("settings", "minecraft:nether");
        let overworld = entry("settings", "minecraft:overworld");
        settings["aquifers"] = overworld["aquifers"].clone();
        let surface = &overworld["noise_router"]["chunk_surface_level"];
        settings["noise_router"]["chunk_surface_level"] = surface.clone();
        assert_eq!(nether("settings", settings), refused, "aquifers");
        let mut rules = entry("rules", "minecraft:nether");
        let sequence = rules["sequence"].as_array_mut().unwrap();
        for vein in ["copper", "iron"] {
            let vein = format!("minecraft:overworld/{vein}_ore_vein");
            sequence.insert(0, vein.into());
        }
        assert_eq!(nether("rules", rules), refused, "ore veins");
    }

    /// The biomes' columns are asked at one height, so a climate that changes with it is the CPU's.
    #[test]
    #[ignore = "daily"]
    fn a_climate_that_changes_with_height_is_the_cpu_s() {
        let root = std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES");
        let root = std::path::PathBuf::from(root);
        let registry = Box::leak(Box::new(load_registry(&root).unwrap()));
        let terrain = |packs: &WorldgenOverrides, dimension: &str| {
            let data = GeneratorData::load_with(&root.join("worldgen"), registry, packs).unwrap();
            let generator =
                OverworldGenerator::for_dimension(data, 1, "minecraft:normal", dimension).unwrap();
            super::terrain(&generator.gpu_parts().unwrap())
                .map(drop)
                .map_err(|why| why.to_string())
        };
        let mut packs = WorldgenOverrides::default();
        for dimension in ["overworld", "the_nether", "the_end"] {
            let dimension = format!("minecraft:{dimension}");
            assert_eq!(terrain(&packs, &dimension), Ok(()), "{dimension}");
        }
        let text = std::fs::read_to_string(root.join("worldgen/densities.json")).unwrap();
        let all: Value = serde_json::from_str(&text).unwrap();
        let mut temperature = match &all["minecraft:overworld/temperature"] {
            Value::String(json) => serde_json::from_str(json).unwrap(),
            entry => entry.clone(),
        };
        temperature["y_scale"] = 0.25.into();
        packs.set(
            "densities",
            "minecraft:overworld/temperature",
            temperature.to_string(),
        );
        assert_eq!(
            terrain(&packs, "minecraft:overworld"),
            Err("the biomes' climate changes with height".to_owned())
        );
    }
}
