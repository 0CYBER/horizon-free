// Per-section biome tint cache, colormap blending, and mod tint layer resolution.

const UNSET: u32 = u32::MAX;
const NO_BIOME: u16 = u16::MAX;
/// The `ColorResolver`s `ClientLevel` caches block tints for: vanilla's four and the mods' own
/// (`register_color_resolvers`), by registration index.
#[derive(Clone, Copy, Debug)]
enum Resolver {
    Grass,
    Foliage,
    Dry,
    Water,
    Mod(u32),
}
/// One mod resolver's caches in a [`Layer`], as `cells` and `colors` hold vanilla's.
struct ModCells {
    cells: Vec<u32>,
    colors: Box<[u32; 256]>,
    ready: bool,
}
impl Default for ModCells {
    fn default() -> Self {
        Self {
            cells: Vec::new(),
            colors: Box::new([UNSET; 256]),
            ready: true,
        }
    }
}
/// Biome tints of one block layer: the zoomed biome of every block of the
/// layer plus the blend radius around it, and the blended colours per column.
struct Layer {
    zoomed: Vec<u16>,
    /// Each resolver's colour of every cell of `zoomed`, filled on first use:
    /// a cell is in the blend square of up to `(2r+1)^2` columns.
    cells: [Vec<u32>; 4],
    /// `BiomeZoom::corner_jitter` of the quart cells `zoomed` reaches, by
    /// their offset from the first: each is shared by up to 16 cells of the layer.
    jitter: Vec<Option<[[f64; 3]; 8]>>,
    colors: [[u32; 256]; 4],
    /// The mods' resolvers' caches, by registration index, made when one is first asked.
    mods: Vec<ModCells>,
    /// Bit `i` (0..4) is set once vanilla resolver `i` has been cleared for the
    /// current section on this layer.
    vanilla_ready: u8,
}
impl Layer {
    /// The `cells` and `colors` caches of `resolver`. Takes the fields it lends, so `get` keeps
    /// the zoomed biomes and jitter while it holds them.
    fn caches<'l>(
        cells: &'l mut [Vec<u32>; 4],
        colors: &'l mut [[u32; 256]; 4],
        mods: &'l mut Vec<ModCells>,
        vanilla_ready: &mut u8,
        resolver: Resolver,
    ) -> (&'l mut Vec<u32>, &'l mut [u32; 256]) {
        let vanilla = match resolver {
            Resolver::Grass => 0,
            Resolver::Foliage => 1,
            Resolver::Dry => 2,
            Resolver::Water => 3,
            Resolver::Mod(index) => {
                let index = index as usize;
                if mods.len() <= index {
                    mods.resize_with(index + 1, ModCells::default);
                }
                let caches = &mut mods[index];
                if !caches.ready {
                    caches.ready = true;
                    caches.cells.clear();
                    caches.colors.fill(UNSET);
                }
                return (&mut caches.cells, &mut caches.colors);
            }
        };
        let bit = 1u8 << vanilla;
        if *vanilla_ready & bit == 0 {
            *vanilla_ready |= bit;
            cells[vanilla].clear();
            colors[vanilla].fill(UNSET);
        }
        (&mut cells[vanilla], &mut colors[vanilla])
    }
}
/// Reusable heap buffers for [`Tints`], kept in [`MeshScratch`] so `mesh_reusing`
/// does not allocate or reinitialize per-layer tint caches on every section.
#[derive(Default)]
struct TintScratch {
    layers: [Option<Box<Layer>>; 16],
    asked_colors: Vec<(i32, u32)>,
    sampled: crate::fast_hash::FxHashMap<(u16, [i32; 3]), Option<u32>>,
    cells: crate::fast_hash::FxHashMap<(u16, [i32; 3]), Option<u32>>,
}

/// A blend square can reach columns with different section palettes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BiomeSampling {
    Quart,
    Block,
    Mixed,
}
impl BiomeSampling {
    fn for_section(region: &[[Option<&Chunk>; 3]; 3], y: i32) -> Self {
        let mut block = false;
        let mut quart = false;
        for column in region.iter().flatten().flatten() {
            if column.block_biomes_at_y(y) {
                block = true;
            } else {
                quart = true;
            }
        }
        match (block, quart) {
            (true, true) => Self::Mixed,
            (true, false) => Self::Block,
            (false, _) => Self::Quart,
        }
    }
}

impl<'a> Tints<'a> {
    fn new(
        region: &'a [[Option<&'a Chunk>; 3]; 3],
        biomes: &'a Biomes,
        zoom: BiomeZoom,
        radius: i32,
        origin: [i32; 3],
        model_data: &'a ModelData,
    ) -> Self {
        let sampling = BiomeSampling::for_section(region, origin[2]);
        Self {
            region,
            biomes,
            model_data,
            zoom,
            blocks: sampling == BiomeSampling::Block,
            mixed: sampling == BiomeSampling::Mixed,
            radius: radius.clamp(0, 7),
            plains: biomes.id("minecraft:plains"),
            origin,
            layers: Default::default(),
            layer_ready: 0,
            uniform: None,
            asked: None,
            asked_colors: Vec::new(),
            colormaps: &[],
            water_colormap: None,
            sampled: Default::default(),
            cells: Default::default(),
        }
    }
    /// Constructs a [`Tints`] reusing `scratch`'s heap buffers without allocating.
    /// Call [`Self::return_to`] when done to hand the buffers back to `scratch`.
    fn take_from(
        scratch: &mut TintScratch,
        region: &'a [[Option<&'a Chunk>; 3]; 3],
        biomes: &'a Biomes,
        zoom: BiomeZoom,
        radius: i32,
        origin: [i32; 3],
        model_data: &'a ModelData,
    ) -> Self {
        let mut asked_colors = std::mem::take(&mut scratch.asked_colors);
        asked_colors.clear();
        let mut sampled = std::mem::take(&mut scratch.sampled);
        if !sampled.is_empty() {
            sampled.clear();
        }
        let mut cells = std::mem::take(&mut scratch.cells);
        if !cells.is_empty() {
            cells.clear();
        }
        let sampling = BiomeSampling::for_section(region, origin[2]);
        Self {
            region,
            biomes,
            model_data,
            zoom,
            blocks: sampling == BiomeSampling::Block,
            mixed: sampling == BiomeSampling::Mixed,
            radius: radius.clamp(0, 7),
            plains: biomes.id("minecraft:plains"),
            origin,
            layers: std::mem::take(&mut scratch.layers),
            layer_ready: 0,
            uniform: None,
            asked: None,
            asked_colors,
            colormaps: &[],
            water_colormap: None,
            sampled,
            cells,
        }
    }
    fn sampling(&self) -> BiomeSampling {
        if self.mixed {
            BiomeSampling::Mixed
        } else if self.blocks {
            BiomeSampling::Block
        } else {
            BiomeSampling::Quart
        }
    }
    /// Moves this [`Tints`]'s heap buffers back into `scratch` for the next section.
    fn return_to(self, scratch: &mut TintScratch) {
        scratch.layers = self.layers;
        scratch.asked_colors = self.asked_colors;
        scratch.sampled = self.sampled;
        scratch.cells = self.cells;
    }
    /// With the packs' colormaps of `tables`.
    fn with_colormaps(mut self, tables: &'a MeshTables) -> Self {
        self.colormaps = &tables.colormaps;
        self.water_colormap = tables.water_colormap;
        self
    }
    /// Colormap `index`'s colour at block `(x, y, z)` (section-local), `None` where its pixel
    /// is transparent.
    fn colormap(&mut self, index: u16, x: i32, y: i32, z: i32) -> Option<u32> {
        let biome_blend = self.colormaps.get(usize::from(index))?.biome_blend;
        let column = self.colormaps[usize::from(index)].column;
        // A colormap that ignores the height, over one biome: one colour per column.
        let y = if column && self.uniform_biome().is_some() {
            0
        } else {
            y
        };
        if let Some(&known) = self.sampled.get(&(index, [x, y, z])) {
            return known;
        }
        // ClientLevel.calculateBlockTint: the mean of the (2r+1)^2 colours around the block, each
        // channel summed and divided. A transparent pixel in the square leaves the block's own.
        let r = if biome_blend { self.radius } else { 0 };
        let mut sum = [0u32; 3];
        let mut blended = true;
        'square: for dz in -r..=r {
            for dx in -r..=r {
                let Some(c) = self.colormap_cell(index, [x + dx, y, z + dz]) else {
                    blended = false;
                    break 'square;
                };
                sum = [
                    sum[0] + (c >> 16 & 255),
                    sum[1] + (c >> 8 & 255),
                    sum[2] + (c & 255),
                ];
            }
        }
        let colour = if blended {
            let n = ((2 * r + 1) * (2 * r + 1)) as u32;
            Some((sum[0] / n) << 16 | (sum[1] / n) << 8 | (sum[2] / n))
        } else {
            self.colormap_cell(index, [x, y, z])
        };
        self.sampled.insert((index, [x, y, z]), colour);
        colour
    }
    /// Colormap `index`'s own colour at block `at` (section-local, x and z may reach into the
    /// neighbours), before any blend.
    fn colormap_cell(&mut self, index: u16, at: [i32; 3]) -> Option<u32> {
        if let Some(&known) = self.cells.get(&(index, at)) {
            return known;
        }
        // One biome over the section and its blend margin: no zoom per block.
        let id = match self.uniform_biome() {
            Some(biome) => biome,
            None => Self::biome_id(
                &self.zoom,
                self.sampling(),
                self.region,
                self.plains,
                self.origin,
                at,
            ),
        };
        let [cx, cz, base_y] = self.origin;
        let block = [cx * 16 + at[0], base_y + at[1], cz * 16 + at[2]];
        let mut host = crate::environment::BlockHost::new(block, self.biomes.get(id));
        let colour = self.colormaps[usize::from(index)]
            .sample(&mut host)
            .map(|c| c & 0xFF_FFFF);
        self.cells.insert((index, at), colour);
        colour
    }
    /// The water's tint at block `(x, y, z)`: the packs' water colormap, else the biome's.
    fn water(&mut self, x: i32, y: i32, z: i32) -> u32 {
        if let Some(index) = self.water_colormap
            && let Some(colour) = self.colormap(index, x, y, z)
        {
            return colour;
        }
        self.get(Resolver::Water, x, y, z)
    }
    /// The biome of block `(x, y, z)` (section-local x/z, y in 0..16), as `BiomeManager.getBiome`
    /// picks it.
    fn biome(&self, x: i32, y: i32, z: i32) -> &'a str {
        let id = Self::biome_id(
            &self.zoom,
            self.sampling(),
            self.region,
            self.plains,
            self.origin,
            [x, y, z],
        );
        &self.biomes.get(id).name
    }
    /// `BiomeManager.getBiome` over the loaded chunks (plains where there is none), for block
    /// `(x, y, z)` of the section at `origin`. Takes the fields it reads, so `get` can call it
    /// while it holds a layer.
    fn biome_id(
        zoom: &BiomeZoom,
        sampling: BiomeSampling,
        region: &[[Option<&Chunk>; 3]; 3],
        plains: u16,
        [cx, cz, base_y]: [i32; 3],
        [x, y, z]: [i32; 3],
    ) -> u16 {
        let block = [cx * 16 + x, base_y + y, cz * 16 + z];
        if let Some(biome) = Self::block_biome(sampling, region, plains, [cx, cz], block) {
            return biome;
        }
        let q = zoom.quart_at_block(BlockPos::new(block[0], block[1], block[2]));
        Self::quart_biome(region, plains, [cx, cz], q)
    }
    /// The biome of block `b` when the sampled section stores one per block.
    /// Legacy sections use the quart lookup instead.
    fn block_biome(
        sampling: BiomeSampling,
        region: &[[Option<&Chunk>; 3]; 3],
        plains: u16,
        [cx, cz]: [i32; 2],
        b: [i32; 3],
    ) -> Option<u16> {
        if sampling == BiomeSampling::Quart {
            return None;
        }
        let (rx, rz) = ((b[0] >> 4) - cx + 1, (b[2] >> 4) - cz + 1);
        let column = region
            .get(rz as usize)
            .and_then(|row| row.get(rx as usize))
            .copied()
            .flatten();
        match column {
            Some(c) if sampling == BiomeSampling::Block || c.block_biomes_at_y(b[1]) => {
                Some(c.biome(b[0], b[1], b[2]))
            }
            _ if sampling == BiomeSampling::Block => Some(plains),
            _ => None,
        }
    }
    /// The biome of quart cell `q` in the loaded chunks around chunk `(cx, cz)`, plains where
    /// there is none.
    fn quart_biome(
        region: &[[Option<&Chunk>; 3]; 3],
        plains: u16,
        [cx, cz]: [i32; 2],
        q: [i32; 3],
    ) -> u16 {
        let (rx, rz) = ((q[0] >> 2) - cx + 1, (q[2] >> 2) - cz + 1);
        if (0..3).contains(&rx) && (0..3).contains(&rz) {
            region[rz as usize][rx as usize].map_or(plains, |c| {
                c.biome((q[0] & 3) * 4, q[1] * 4, (q[2] & 3) * 4)
            })
        } else {
            plains
        }
    }
    /// The biome every block of the section's blend squares zooms to, when they
    /// all do: `quart_at_block` picks one of the eight quart cells at its base
    /// cell plus 0 or 1 on each axis, so if every such cell the section reaches
    /// holds one biome, every zoomed cell is that biome.
    fn uniform_biome(&mut self) -> Option<u16> {
        if let Some(uniform) = self.uniform {
            return uniform;
        }
        if self.mixed {
            self.uniform = Some(None);
            return None;
        }
        if self.blocks {
            // Every column's section at this height holding one biome, the same (a missing
            // column counts as plains): the blend squares reach no other.
            let base_y = self.origin[2];
            let mut seen = None;
            let uniform = self.region.iter().flatten().all(|c| {
                let biome = match c {
                    None => Some(u32::from(self.plains)),
                    Some(c) => c.section_at(base_y).ok().and_then(|s| s.biomes.uniform()),
                };
                biome.is_some_and(|id| *seen.get_or_insert(id) == id)
            });
            let uniform = seen.filter(|_| uniform).map(|b| b as u16);
            self.uniform = Some(uniform);
            return uniform;
        }
        let (r, [cx, cz, base_y]) = (self.radius, self.origin);
        // The base cells of blocks lo..=hi, and the cell past the last.
        let span = |lo: i32, hi: i32| (lo.wrapping_sub(2) >> 2)..=(hi.wrapping_sub(2) >> 2) + 1;
        let (xs, ys, zs) = (
            span(cx * 16 - r, cx * 16 + 15 + r),
            span(base_y, base_y + 15),
            span(cz * 16 - r, cz * 16 + 15 + r),
        );
        let first = Self::quart_biome(
            self.region,
            self.plains,
            [cx, cz],
            [*xs.start(), *ys.start(), *zs.start()],
        );
        let uniform = ys
            .flat_map(|y| zs.clone().map(move |z| (y, z)))
            .flat_map(|(y, z)| xs.clone().map(move |x| [x, y, z]))
            .all(|q| Self::quart_biome(self.region, self.plains, [cx, cz], q) == first)
            .then_some(first);
        self.uniform = Some(uniform);
        uniform
    }
    /// The blended tint of block `(x, y, z)` (section-local x/z, y in 0..16).
    fn get(&mut self, resolver: Resolver, x: i32, y: i32, z: i32) -> u32 {
        if let Resolver::Mod(index) = resolver
            && !mod_tint::resolver_exists(index)
        {
            return 0xFF_FFFF;
        }
        // One biome over every blend square: the mean of (2r+1)^2 equal
        // colours is that colour, unless it varies by position (swamp grass).
        if let Some(biome) = self.uniform_biome() {
            let info = self.biomes.get(biome);
            match resolver {
                Resolver::Grass if !matches!(info.modifier, GrassModifier::Swamp) => {
                    return self.biomes.grass(biome, 0.0, 0.0) & 0xFF_FFFF;
                }
                // Grass by position and a mod's colours may vary within the biome.
                Resolver::Grass | Resolver::Mod(_) => {}
                Resolver::Foliage => return info.foliage & 0xFF_FFFF,
                Resolver::Dry => return info.dry_foliage & 0xFF_FFFF,
                Resolver::Water => return info.water & 0xFF_FFFF,
            }
        }
        let sampling = self.sampling();
        let r = self.radius;
        let dim = (16 + 2 * r) as usize;
        let yi = y as usize;
        let layer_bit = 1u16 << yi;
        let layer = if self.layer_ready & layer_bit == 0 {
            self.layer_ready |= layer_bit;
            match &mut self.layers[yi] {
                Some(layer) => {
                    layer.zoomed.clear();
                    layer.zoomed.resize(dim * dim, NO_BIOME);
                    layer.jitter.clear();
                    layer.vanilla_ready = 0;
                    for m in &mut layer.mods {
                        m.ready = false;
                    }
                    &mut **layer
                }
                slot @ None => &mut **slot.insert(Box::new(Layer {
                    zoomed: vec![NO_BIOME; dim * dim],
                    cells: Default::default(),
                    jitter: Vec::new(),
                    colors: [[UNSET; 256]; 4],
                    mods: Vec::new(),
                    vanilla_ready: 0x0F,
                })),
            }
        } else {
            self.layers[yi].as_deref_mut().expect("layer marked ready")
        };
        let (cells, colors) = Layer::caches(
            &mut layer.cells,
            &mut layer.colors,
            &mut layer.mods,
            &mut layer.vanilla_ready,
            resolver,
        );
        let slot = (z * 16 + x) as usize;
        let cached = colors[slot];
        if cached != UNSET {
            return cached;
        }
        let [cx, cz, base_y] = self.origin;
        let (bx, by, bz) = (cx * 16, base_y + y, cz * 16);
        let first_x = (bx - r).wrapping_sub(2) >> 2;
        let first_z = (bz - r).wrapping_sub(2) >> 2;
        let span = dim / 4 + 2;
        let (mut red, mut green, mut blue) = (0u32, 0u32, 0u32);
        let was_empty = cells.is_empty();
        if was_empty {
            cells.resize(dim * dim, UNSET);
        }
        let mut cell_color = |cell: usize, wx: i32, wz: i32| {
            let mut biome = layer.zoomed[cell];
            if biome == NO_BIOME
                && let Some(id) =
                    Self::block_biome(sampling, self.region, self.plains, [cx, cz], [wx, by, wz])
            {
                biome = id;
                layer.zoomed[cell] = biome;
            }
            if biome == NO_BIOME {
                // BiomeManager.getBiome over the loaded chunks (plains
                // where there is none): `quart_at_block`, its cell's
                // corner jitter mixed once per layer.
                let block = BlockPos::new(wx, by, wz);
                let base = [block.x, block.y, block.z].map(|v| v.wrapping_sub(2) >> 2);
                let at = (base[2] - first_z) as usize * span + (base[0] - first_x) as usize;
                if layer.jitter.is_empty() {
                    layer.jitter.resize(span * span, None);
                }
                let jitter = layer.jitter[at].get_or_insert_with(|| self.zoom.corner_jitter(base));
                let corner = BiomeZoom::select_corner(block, jitter);
                let q = [
                    base[0].wrapping_add((corner >> 2 & 1) as i32),
                    base[1].wrapping_add((corner >> 1 & 1) as i32),
                    base[2].wrapping_add((corner & 1) as i32),
                ];
                biome = Self::quart_biome(self.region, self.plains, [cx, cz], q);
                layer.zoomed[cell] = biome;
            }
            match resolver {
                Resolver::Grass => self.biomes.grass(biome, f64::from(wx), f64::from(wz)),
                Resolver::Foliage => self.biomes.get(biome).foliage,
                Resolver::Dry => self.biomes.get(biome).dry_foliage,
                Resolver::Water => self.biomes.get(biome).water,
                Resolver::Mod(index) => {
                    mod_tint::resolve(index, self.biomes.get(biome), f64::from(wx), f64::from(wz))
                }
            }
        };
        if r > 0 && r <= 7 && !was_empty && !matches!(resolver, Resolver::Mod(_)) {
            let diam = (2 * r + 1) as usize;
            let n = (diam * diam) as u32;
            let mut horiz = [[0u32; 3]; 30 * 16];
            for rz in 0..dim {
                let row = rz * dim;
                let wz = bz + rz as i32 - r;
                for rx in 0..dim {
                    let cell = row + rx;
                    if cells[cell] == UNSET {
                        let wx = bx + rx as i32 - r;
                        cells[cell] = cell_color(cell, wx, wz);
                    }
                }
                let mut sum = [0u32; 3];
                for dx in 0..diam {
                    let c = cells[row + dx];
                    sum[0] += c >> 16 & 255;
                    sum[1] += c >> 8 & 255;
                    sum[2] += c & 255;
                }
                horiz[rz * 16] = sum;
                for x_col in 1..16 {
                    let drop = cells[row + x_col - 1];
                    let add = cells[row + x_col + diam - 1];
                    sum[0] = sum[0] + (add >> 16 & 255) - (drop >> 16 & 255);
                    sum[1] = sum[1] + (add >> 8 & 255) - (drop >> 8 & 255);
                    sum[2] = sum[2] + (add & 255) - (drop & 255);
                    horiz[rz * 16 + x_col] = sum;
                }
            }
            for x_col in 0..16 {
                let mut sum = [0u32; 3];
                for dz in 0..diam {
                    let h = horiz[dz * 16 + x_col];
                    sum[0] += h[0];
                    sum[1] += h[1];
                    sum[2] += h[2];
                }
                colors[x_col] = (sum[0] / n) << 16 | (sum[1] / n) << 8 | (sum[2] / n);
                for z_row in 1..16 {
                    let drop = horiz[(z_row - 1) * 16 + x_col];
                    let add = horiz[(z_row + diam - 1) * 16 + x_col];
                    sum[0] = sum[0] + add[0] - drop[0];
                    sum[1] = sum[1] + add[1] - drop[1];
                    sum[2] = sum[2] + add[2] - drop[2];
                    colors[z_row * 16 + x_col] =
                        (sum[0] / n) << 16 | (sum[1] / n) << 8 | (sum[2] / n);
                }
            }
            return colors[slot];
        }
        for dz in -r..=r {
            let row = ((z + dz + r) as usize) * dim;
            let wz = bz + z + dz;
            for dx in -r..=r {
                let cell = row + (x + dx + r) as usize;
                let known = cells[cell];
                if known != UNSET {
                    red += known >> 16 & 255;
                    green += known >> 8 & 255;
                    blue += known & 255;
                    continue;
                }
                let wx = bx + x + dx;
                let c = cell_color(cell, wx, wz);
                cells[cell] = c;
                red += c >> 16 & 255;
                green += c >> 8 & 255;
                blue += c & 255;
            }
        }
        let n = ((2 * r + 1) * (2 * r + 1)) as u32;
        let color = (red / n) << 16 | (green / n) << 8 | (blue / n);
        colors[slot] = color;
        color
    }
}
