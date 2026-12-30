//! Resident client chunk storage. Sections are reference-counted so worker
//! threads can mesh and light immutable snapshots while the game thread edits
//! (copy-on-write through `Arc::make_mut`).
use horizon_client_core::block_entity_nbt::WAITING_LOOT;
use horizon_core::nbt::{Compound, Tag};
use horizon_core::paletted::{Kind, PalettedContainer, Strategy};
use horizon_simd::prefetch::prefetch_read;
use horizon_world::registry::BlockStateId;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI16, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

pub mod block_entity;
mod light_rows;
pub use light_rows::NibbleRows;

/// The vanilla Overworld's column, which every dimension's chunks hold for
/// now (`LevelShape::column`).
pub const MIN_Y: i32 = -64;
pub const HEIGHT: i32 = 384;
pub const SECTIONS: usize = (HEIGHT / 16) as usize;

/// A level's build range, skylight and ceiling, from its dimension type
/// (`min_y`, `height`, `logical_height`, `has_skylight`, `has_ceiling`), as
/// `LevelHeightAccessor` and `SerializableChunkData.write` read them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelShape {
    pub sky_light: bool,
    /// `DimensionType.hasCeiling`: weather, spawning and maps read it.
    pub has_ceiling: bool,
    pub min_y: i32,
    pub height: i32,
    /// `DimensionType.logicalHeight`: how high portals and chorus fruit reach.
    pub logical_height: i32,
}
impl LevelShape {
    pub const OVERWORLD: Self = Self {
        sky_light: true,
        has_ceiling: false,
        min_y: MIN_Y,
        height: HEIGHT,
        logical_height: HEIGHT,
    };
    pub const NETHER: Self = Self {
        sky_light: false,
        has_ceiling: true,
        min_y: 0,
        height: 256,
        logical_height: 128,
    };
    pub const END: Self = Self {
        sky_light: true,
        has_ceiling: false,
        min_y: 0,
        height: 256,
        logical_height: 256,
    };
    /// A dimension type's shape, checked as its codec checks it.
    pub fn new(
        min_y: i32,
        height: i32,
        logical_height: i32,
        sky_light: bool,
        has_ceiling: bool,
    ) -> Result<Self, String> {
        ColumnLayout::new(min_y, height)?;
        if !(0..=height).contains(&logical_height) {
            return Err(format!(
                "logical_height {logical_height} is outside 0..={height}"
            ));
        }
        Ok(Self {
            sky_light,
            has_ceiling,
            min_y,
            height,
            logical_height,
        })
    }
    pub fn with_ceiling(mut self, has_ceiling: bool) -> Self {
        self.has_ceiling = has_ceiling;
        self
    }
    /// One above the highest block (`getMaxY() + 1`).
    pub fn max_y(self) -> i32 {
        self.min_y + self.height
    }
    /// Whether a block Y is inside the dimension's build height.
    pub fn contains_y(self, y: i32) -> bool {
        (self.min_y..self.max_y()).contains(&y)
    }
    pub fn min_section(self) -> i32 {
        self.min_y >> 4
    }
    pub fn section_count(self) -> usize {
        (self.height >> 4) as usize
    }
    /// Whether section `y` (a section coordinate) is inside the level.
    pub fn has_section(self, y: i32) -> bool {
        (self.min_section()..self.min_section() + self.section_count() as i32).contains(&y)
    }
    /// The sections a chunk of this level holds: the level's, widened to the
    /// vanilla Overworld's `-64..320` so that vanilla's Nether and End keep
    /// the 24 sections they have always had.
    pub fn column(self) -> ColumnLayout {
        ColumnLayout::of_level(self.min_y, self.height)
    }
}

/// A snapshot of a world's level shapes. Clones share the extra levels, so a reader can
/// keep its snapshot when the server opens or closes another level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LevelShapes {
    pub overworld: LevelShape,
    pub nether: LevelShape,
    pub end: LevelShape,
    extra: Option<Arc<[ExtraLevel]>>,
}
/// A level past vanilla's three.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtraLevel {
    pub id: &'static str,
    /// The dimension type its level stem names.
    pub dimension_type: &'static str,
    pub shape: LevelShape,
}

/// Reopening a runtime level often restores the preceding layout. Keep the 64 most
/// recently published layouts, in order from oldest to newest. Only writers consult
/// this cache; eviction drops its reference without disturbing any readers.
#[derive(Default)]
struct RecentLayouts(VecDeque<Arc<[ExtraLevel]>>);

impl RecentLayouts {
    /// Compare the two parts in place so adding or removing a level needs no scratch
    /// table. Order matters: clients can refer to levels by their index at login.
    fn intern(&mut self, before: &[ExtraLevel], after: &[ExtraLevel]) -> Arc<[ExtraLevel]> {
        let len = before.len() + after.len();
        let table = if let Some(index) = self.0.iter().rposition(|table| {
            table.len() == len && table.starts_with(before) && table.ends_with(after)
        }) {
            self.0.remove(index).unwrap()
        } else {
            if self.0.len() == 64 {
                self.0.pop_front();
            }
            before.iter().chain(after).copied().collect()
        };
        self.0.push_back(Arc::clone(&table));
        table
    }
}

fn shared_extras(before: &[ExtraLevel], after: &[ExtraLevel]) -> Option<Arc<[ExtraLevel]>> {
    if before.is_empty() && after.is_empty() {
        return None;
    }
    static RECENT: Mutex<RecentLayouts> = Mutex::new(RecentLayouts(VecDeque::new()));
    let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    Some(recent.intern(before, after))
}

impl LevelShapes {
    pub const VANILLA: Self = Self {
        overworld: LevelShape::OVERWORLD,
        nether: LevelShape::NETHER,
        end: LevelShape::END,
        extra: None,
    };
    /// Levels past vanilla's three, in the order sent at login.
    pub fn extra(&self) -> &[ExtraLevel] {
        self.extra.as_deref().unwrap_or_default()
    }
    /// Install a world's data pack and mod levels.
    pub fn set_extra(&mut self, levels: &[ExtraLevel]) {
        self.extra = shared_extras(levels, &[]);
    }
    /// Append a newly opened runtime level.
    pub fn push_extra(&mut self, level: ExtraLevel) {
        self.extra = shared_extras(self.extra(), &[level]);
    }
    /// Forget a runtime level, preserving the order of the remaining levels.
    pub fn remove_extra(&mut self, id: &str) {
        let levels = self.extra();
        if let Some(index) = levels.iter().position(|level| level.id == id) {
            self.extra = shared_extras(&levels[..index], &levels[index + 1..]);
        }
    }
    /// The shape of the level `id` (`minecraft:overworld`,
    /// `minecraft:the_nether`, `minecraft:the_end`); others get the
    /// Overworld's.
    pub fn get(&self, id: &str) -> LevelShape {
        match id {
            "minecraft:the_nether" => self.nether,
            "minecraft:the_end" => self.end,
            _ => self
                .extra()
                .iter()
                .find(|level| level.id == id)
                .map_or(self.overworld, |level| level.shape),
        }
    }
    /// Whether the world has the level `id`.
    pub fn has(&self, id: &str) -> bool {
        matches!(
            id,
            "minecraft:overworld" | "minecraft:the_nether" | "minecraft:the_end"
        ) || self.extra().iter().any(|level| level.id == id)
    }
    /// The dimension type of the level `id`: a vanilla level's is its own name, unless its stem
    /// names another.
    pub fn dimension_type<'a>(&self, id: &'a str) -> &'a str {
        self.dimension_type_over(id, |level| {
            horizon_world::dimension_type::DimensionFacts::of_level(level)
                .id
                .as_str()
        })
    }
    fn dimension_type_over<'a>(
        &self,
        id: &'a str,
        built_in: impl FnOnce(horizon_core::LevelKey) -> &'static str,
    ) -> &'a str {
        match id {
            "minecraft:overworld" | "minecraft:the_nether" | "minecraft:the_end" => {
                match horizon_core::LevelKey::parse(id) {
                    Ok(level) => built_in(level),
                    Err(_) => id,
                }
            }
            _ => self
                .extra()
                .iter()
                .find(|level| level.id == id)
                .map_or(id, |level| level.dimension_type),
        }
    }
    pub fn get_mut(&mut self, id: &str) -> &mut LevelShape {
        match id {
            "minecraft:the_nether" => &mut self.nether,
            "minecraft:the_end" => &mut self.end,
            _ => &mut self.overworld,
        }
    }
}
impl Default for LevelShapes {
    fn default() -> Self {
        Self::VANILLA
    }
}

/// The span of block Y a chunk holds: from `min_y`, `sections` sections up
/// (`LevelShape::column`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColumnLayout {
    min_y: i32,
    sections: usize,
}
impl ColumnLayout {
    pub const VANILLA: Self = Self {
        min_y: MIN_Y,
        sections: SECTIONS,
    };
    /// The column of a level from `min_y`, `height` high
    /// (`LevelShape::column`).
    pub fn of_level(min_y: i32, height: i32) -> Self {
        let low = min_y.min(MIN_Y);
        let high = (min_y + height).max(MIN_Y + HEIGHT);
        Self {
            min_y: low,
            sections: ((high - low) / 16) as usize,
        }
    }
    /// `DimensionType.MIN_Y`, `MAX_Y`: 12 bits of `BlockPos` Y, less 32.
    pub const LOWEST_Y: i32 = -2032;
    pub const HIGHEST_Y: i32 = 2031;
    /// A dimension type's `min_y` and `height`, as its codec accepts them:
    /// multiples of 16, at least 16 high, within `LOWEST_Y..=HIGHEST_Y`.
    pub fn new(min_y: i32, height: i32) -> Result<Self, String> {
        if min_y % 16 != 0 || height % 16 != 0 {
            return Err(format!(
                "min_y {min_y} and height {height} must be multiples of 16"
            ));
        }
        if height < 16 {
            return Err(format!("height {height} is below 16"));
        }
        if min_y < Self::LOWEST_Y
            || i64::from(min_y) + i64::from(height) > i64::from(Self::HIGHEST_Y) + 1
        {
            return Err(format!(
                "min_y {min_y} with height {height} leaves {}..={}",
                Self::LOWEST_Y,
                Self::HIGHEST_Y
            ));
        }
        Ok(Self {
            min_y,
            sections: (height / 16) as usize,
        })
    }
    #[inline(always)]
    pub fn min_y(self) -> i32 {
        self.min_y
    }
    /// One above the highest block.
    #[inline(always)]
    pub fn max_y(self) -> i32 {
        self.min_y + self.height()
    }
    #[inline(always)]
    pub fn height(self) -> i32 {
        self.sections as i32 * 16
    }
    #[inline(always)]
    pub fn sections(self) -> usize {
        self.sections
    }
    /// The index of the section holding block `y`, if the column holds it.
    #[inline(always)]
    pub fn section_index(self, y: i32) -> Option<usize> {
        let s = (y.wrapping_sub(self.min_y) as u32 >> 4) as usize;
        (s < self.sections).then_some(s)
    }
    /// The minimum block Y of section `index`.
    #[inline(always)]
    pub fn section_y(self, index: usize) -> i32 {
        self.min_y + index as i32 * 16
    }
}
/// `true` for each section of `layout`: what callers that keep no
/// per-section record (of fluids, say) pass as "every section may have it".
pub fn every_section(layout: ColumnLayout) -> &'static [bool] {
    static ALL: [bool; crate::section_mask::SectionMask::CAPACITY] =
        [true; crate::section_mask::SectionMask::CAPACITY];
    &ALL[..layout.sections()]
}
impl Default for ColumnLayout {
    fn default() -> Self {
        Self::VANILLA
    }
}

/// Biomes are 4x4x4 containers with 16-bit IDs, including saved placeholders: a biome per
/// quart cell, which `BiomeManager.getBiome`'s zoom reads (single player, servers through 26.3).
pub const BIOME_STRATEGY: Strategy = Strategy::biomes(16);
/// A 26.4 server's biomes: a biome per block, zoomed by the server, read as they are.
pub const BLOCK_BIOME_STRATEGY: Strategy = Strategy::block_biomes(16);

/// Bits of the block states' global palette: 16 for vanilla's 35,723 states
/// (what vanilla servers and clients send), more when content mods add states
/// past 65,536 (docs/modpacks.md). Set once, before the first chunk.
static BLOCK_BITS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(16);
/// States in the registry, set with [`BLOCK_BITS`].
static BLOCK_STATES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
/// Incremented in [`set_block_states`] whenever the block-state palette
/// configuration changes and the shared uniform section pool is cleared.
static SHARED_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Global palette bit width for block states.
#[inline(always)]
pub fn block_state_bits() -> u8 {
    BLOCK_BITS.load(Ordering::Acquire)
}

/// Generation counter incremented whenever [`set_block_states`] updates the
/// block-state palette configuration and clears the shared uniform section pool.
#[inline(always)]
pub fn shared_generation() -> u64 {
    SHARED_GENERATION.load(Ordering::Acquire)
}

/// Block states are `PalettedContainer`s over the registry: vanilla's 16-bit
/// global palette, wider with enough content mods.
#[inline(always)]
pub fn block_strategy() -> Strategy {
    Strategy::blocks(block_state_bits())
}

/// Whether the registry has this state. Every id is known until the registry is loaded.
#[inline(always)]
pub fn known_block_state(id: u32) -> bool {
    id < BLOCK_STATES.load(Ordering::Acquire)
}

/// A server's block container in our palette width. Ids past our registry (a
/// server or host with mods we lack) read as air: every per-state table is
/// indexed by them, and a palette's unused entries are scanned too.
pub fn known_blocks_only(blocks: PalettedContainer) -> PalettedContainer {
    let ours = block_strategy();
    let limit = BLOCK_STATES.load(Ordering::Acquire);
    let max_valid = u64::from(limit).min(1u64 << ours.global_bits.min(32));
    let unknown = |id: u32| u64::from(id) >= max_valid;
    if blocks.bits() == 0 {
        let v = blocks.get(0);
        if !unknown(v) && blocks.strategy().global_bits == ours.global_bits {
            return blocks;
        }
        return PalettedContainer::new(ours, if unknown(v) { 0 } else { v });
    }
    // A container at another width is rebuilt below whatever it holds, so
    // scanning it for unknown ids first would only be thrown away.
    if blocks.strategy().global_bits == ours.global_bits {
        let any_unknown = if blocks.is_global() {
            global_any_at_least(&blocks, max_valid)
        } else {
            blocks.maybe_has(unknown)
        };
        if !any_unknown {
            return blocks;
        }
    }
    let mut values = [0u32; 4096];
    blocks.unpack(&mut values);
    for value in &mut values {
        if unknown(*value) {
            *value = 0;
        }
    }
    PalettedContainer::from_values(ours, &values)
}

/// Whether any entry of a global-palette container is `limit` or more, one
/// word at a time: adding `2^bits - limit` to every field carries out of a
/// field exactly when the field reaches `limit`, as the check in
/// `PalettedContainer::from_wire` tests a list palette. Padding fields past
/// the last entry are not read.
fn global_any_at_least(blocks: &PalettedContainer, limit: u64) -> bool {
    let bits = usize::from(blocks.bits());
    let entries = blocks.strategy().entries();
    if entries == 0 || bits == 0 {
        return false;
    }
    if limit == 0 {
        return true;
    }
    if limit >= (1u64 << bits) {
        return false;
    }
    let (_, _, words) = blocks.to_wire();
    let per = 64 / bits;
    let ones = (0..per).fold(0u64, |a, f| a | 1 << (f * bits));
    let bias = ones.wrapping_mul((1u64 << bits) - limit);
    let top = ones << (bits - 1);
    let carry_out = |word: u64, add: u64| {
        let sum = word.wrapping_add(add);
        (word & add) | ((word | add) & !sum)
    };
    let full = entries / per;
    if words[..full.min(words.len())]
        .iter()
        .any(|&w| carry_out(w, bias) & top != 0)
    {
        return true;
    }
    let rest = entries - full * per;
    rest > 0
        && words.get(full).is_some_and(|&word| {
            let used = (1u64 << (rest * bits)) - 1;
            carry_out(word, bias & used) & top & used != 0
        })
}

/// Frees `columns` (`count` of them) on the persistent background freeing
/// worker when there are many: a teleport, dimension change, or high render
/// distance border crossing drops dozens to thousands of columns at once, and
/// freeing their sections took the frame 15-20 ms. A few are freed inline here.
pub fn free_columns<T: Send + 'static>(columns: T, count: usize) {
    if count < 64 {
        return;
    }
    crate::background_free::defer(columns);
}

/// Sizes the block states' global palette for a registry of `states`.
pub fn set_block_states(states: usize) {
    let bits = horizon_core::paletted::ceil_log2(states).max(16);
    let mut shared = SHARED
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    BLOCK_BITS.store(bits, Ordering::Release);
    BLOCK_STATES.store(u32::try_from(states).unwrap_or(u32::MAX), Ordering::Release);
    SHARED_GENERATION.fetch_add(1, Ordering::AcqRel);
    *shared = None;
}

/// Clears the shared uniform section table so closed worlds do not pin sections at the
/// title screen, and advances [`SHARED_GENERATION`] so in-flight decodes cannot re-insert
/// stale entries (#19332).
pub fn clear_shared_uniform() {
    let mut shared = SHARED
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    SHARED_GENERATION.fetch_add(1, Ordering::AcqRel);
    *shared = None;
}

/// Drops uniform sections only referenced by the shared table (`strong_count == 1`) and
/// shrinks the table when its capacity is far above its live count (#19332).
pub fn prune_shared_uniform() {
    let mut shared = SHARED
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(map) = shared.as_mut() else {
        return;
    };
    map.retain(|_, section| Arc::strong_count(section) > 1);
    if map.capacity() > map.len().saturating_mul(2).max(64) {
        map.shrink_to_fit();
    }
}

/// One allocation per kind of uniform section (a single block, a single
/// biome, one light value, the block palette's global bit width and whether
/// biomes are per block, as 26.4 servers send them), shared
/// by every column that has it. A tall column is mostly such sections: air
/// with full sky light above the terrain. Edits copy them (`Arc::make_mut`).
type UniformKey = (u32, u32, u8, u8, bool);
type SharedSections = crate::fast_hash::FxHashMap<UniformKey, Arc<Section>>;
static SHARED: std::sync::RwLock<Option<SharedSections>> = std::sync::RwLock::new(None);

#[inline]
fn uniform_key(s: &Section) -> Option<UniformKey> {
    let Light::Uniform(light) = s.light else {
        return None;
    };
    if s.blocks.bits() != 0 || s.biomes.bits() != 0 {
        return None;
    }
    Some((
        s.blocks.uniform()?,
        s.biomes.uniform()?,
        light,
        s.blocks.strategy().global_bits,
        s.biomes.strategy().kind == Kind::BlockBiomes,
    ))
}

/// The shared all-air, biome-0, full-sky-light section.
fn shared_empty_section() -> Arc<Section> {
    if let Ok(shared) = SHARED.read() {
        let key = (0, 0, 0xF0, block_state_bits(), false);
        if let Some(one) = shared.as_ref().and_then(|map| map.get(&key)) {
            return Arc::clone(one);
        }
    }
    let Ok(mut shared) = SHARED.write() else {
        return Arc::new(Section::default());
    };
    let key = (0, 0, 0xF0, block_state_bits(), false);
    let map = shared.get_or_insert_default();
    Arc::clone(map.entry(key).or_default())
}

fn insert_shared_uniform(sections: &mut [Arc<Section>], expected_generation: Option<u64>) {
    let Ok(mut shared) = SHARED.write() else {
        return;
    };
    if let Some(expected) = expected_generation
        && SHARED_GENERATION.load(Ordering::Acquire) != expected
    {
        return;
    }
    let current_bits = block_state_bits();
    if !sections
        .iter()
        .any(|s| uniform_key(s).is_some_and(|k| k.3 == current_bits))
    {
        return;
    }
    let shared = shared.get_or_insert_default();
    for section in sections {
        let Some(k) = uniform_key(section) else {
            continue;
        };
        if k.3 != current_bits {
            continue;
        }
        let one = shared.entry(k).or_insert_with(|| Arc::clone(section));
        if !Arc::ptr_eq(one, section) {
            *section = Arc::clone(one);
        }
    }
}

/// Replaces the uniform sections of `sections` with the shared ones.
pub fn share_uniform(sections: &mut [Arc<Section>]) {
    let current_bits = block_state_bits();
    if !sections
        .iter()
        .any(|s| uniform_key(s).is_some_and(|k| k.3 == current_bits))
    {
        return;
    }
    if let Ok(shared) = SHARED.read() {
        let current_bits = block_state_bits();
        let map = shared.as_ref();
        let mut need_write = false;
        for section in sections.iter_mut() {
            let Some(k) = uniform_key(section) else {
                continue;
            };
            if k.3 != current_bits {
                continue;
            }
            if let Some(one) = map.and_then(|m| m.get(&k)) {
                if !Arc::ptr_eq(one, section) {
                    *section = Arc::clone(one);
                }
            } else {
                need_write = true;
            }
        }
        if !need_write {
            return;
        }
    }
    insert_shared_uniform(sections, None);
}
/// Packed light per block: sky light in the high nibble, block light in the
/// low one. A section keeps only the kind of light that varies in it
/// (`Light::packed`): most sections have no block light and only sky light
/// that changes, or the reverse below ground. A kind that varies is kept as
/// a palette of rows ([`NibbleRows`]): a fifth of a `DataLayer` on average,
/// read without decompressing.
#[derive(Clone, Hash)]
pub enum Light {
    Uniform(u8),
    /// Sky light per block, and one block light.
    Sky(NibbleRows, u8),
    /// Block light per block, and one sky light.
    Block(NibbleRows, u8),
    /// Both kinds per block (a twentieth of the sections with light per block).
    Full(Box<FullLight>),
}
/// Both kinds of light of a section, per block.
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub struct FullLight {
    pub sky: NibbleRows,
    pub block: NibbleRows,
}
impl Light {
    #[inline(always)]
    pub fn get(&self, i: usize) -> u8 {
        match self {
            Self::Uniform(v) => *v,
            Self::Sky(rows, block) => rows.get(i) << 4 | block,
            Self::Block(rows, sky) => sky << 4 | rows.get(i),
            Self::Full(full) => full.sky.get(i) << 4 | full.block.get(i),
        }
    }
    /// The smallest form of packed light per block.
    pub fn packed(light: Box<[u8; 4096]>) -> Self {
        Self::from_slice(&light)
    }
    /// The smallest form of packed light per block.
    pub fn from_slice(light: &[u8; 4096]) -> Self {
        match Self::classify(light) {
            (false, false, first) => Self::Uniform(first),
            (true, false, first) => Self::Sky(NibbleRows::from_high(light), first & 15),
            (false, true, first) => Self::Block(NibbleRows::from_low(light), first >> 4),
            (true, true, _) => Self::full(light),
        }
    }
    /// Both kinds kept per block, whether or not they vary (tests and fixtures that need the form).
    pub fn full(light: &[u8; 4096]) -> Self {
        let (sky, block) = NibbleRows::from_high_and_low(light);
        Self::Full(Box::new(FullLight { sky, block }))
    }
    fn classify(light: &[u8; 4096]) -> (bool, bool, u8) {
        let first = light[0];
        let pattern = u64::from_ne_bytes([first; 8]);
        let mut diff = 0u64;
        let (words, _) = light.as_chunks::<8>();
        for line in words.as_chunks::<8>().0 {
            let mut d = 0u64;
            for w in line {
                d |= u64::from_ne_bytes(*w) ^ pattern;
            }
            diff |= d;
            if (diff & 0xF0F0_F0F0_F0F0_F0F0) != 0 && (diff & 0x0F0F_0F0F_0F0F_0F0F) != 0 {
                return (true, true, first);
            }
        }
        (
            (diff & 0xF0F0_F0F0_F0F0_F0F0) != 0,
            (diff & 0x0F0F_0F0F_0F0F_0F0F) != 0,
            first,
        )
    }
    /// The packed light of blocks `at..at + out.len()`, into `out`.
    #[inline]
    pub fn copy_run(&self, at: usize, out: &mut [u8]) {
        match self {
            Self::Uniform(v) => out.fill(*v),
            Self::Sky(rows, block) => rows.copy_run(at, out, 4, *block, false),
            Self::Block(rows, sky) => rows.copy_run(at, out, 0, *sky << 4, false),
            Self::Full(full) => NibbleRows::copy_both_runs(&full.sky, &full.block, at, out),
        }
    }
    /// [`Self::copy_run`] of `W` blocks at the start of `rows` rows of 16 (16 at most): the run
    /// at `at + 16 * k` goes to `out[stride * k..][..W]`. What the light is kept as is matched
    /// once for all of them.
    #[inline]
    pub(crate) fn copy_rows<const W: usize>(
        &self,
        at: usize,
        rows: usize,
        out: &mut [u8],
        stride: usize,
    ) {
        let start = at >> 4;
        let every = |v: u8| [u64::from(v & 15) * 0x1111_1111_1111_1111; 16];
        let (sky, block) = match self {
            Self::Uniform(v) => {
                for row in out.chunks_mut(stride).take(rows) {
                    row[..W].fill(*v);
                }
                return;
            }
            Self::Sky(sky, block) => (sky.sixteen_rows(start, rows), every(*block)),
            Self::Block(block, sky) => (every(*sky), block.sixteen_rows(start, rows)),
            Self::Full(full) => (
                full.sky.sixteen_rows(start, rows),
                full.block.sixteen_rows(start, rows),
            ),
        };
        let shift = (at & 15) * 4;
        let rows = out.chunks_mut(stride).take(rows);
        for (row, (sky, block)) in rows.zip(sky.into_iter().zip(block)) {
            let row = &mut row[..W];
            if let Ok(row) = <&mut [u8; 16]>::try_from(&mut *row) {
                use horizon_simd::swar::Swar4x16;
                Swar4x16::merge_into_16(Swar4x16::from_raw(sky), Swar4x16::from_raw(block), row);
            } else {
                let (sky, block) = (sky >> shift, block >> shift);
                for (k, cell) in row.iter_mut().enumerate() {
                    *cell = ((sky >> (4 * k)) as u8 & 15) << 4 | (block >> (4 * k)) as u8 & 15;
                }
            }
        }
    }
    /// The packed light of every block, in index order.
    pub fn to_array(&self) -> Box<[u8; 4096]> {
        match self {
            Self::Uniform(v) => Box::new([*v; 4096]),
            _ => {
                let mut out = Box::new([0u8; 4096]);
                self.copy_run(0, &mut out[..]);
                out
            }
        }
    }
    /// One kind of light as `DataLayer` bytes into `out` (2,048 bytes, zero allocation).
    pub fn write_layer(&self, sky: bool, out: &mut [u8; 2048]) {
        let rows = match (self, sky) {
            (Self::Sky(rows, _), true) | (Self::Block(rows, _), false) => rows,
            (Self::Full(full), true) => &full.sky,
            (Self::Full(full), false) => &full.block,
            (Self::Uniform(v), _) => {
                let v = if sky { v >> 4 } else { v & 15 };
                out.fill(v | (v << 4));
                return;
            }
            (Self::Sky(_, v), false) | (Self::Block(_, v), true) => {
                out.fill(v | (v << 4));
                return;
            }
        };
        rows.write_layer(out);
    }
    /// One kind of light as `DataLayer` bytes appended to `out` (2,048 of them).
    pub fn extend_layer(&self, sky: bool, out: &mut Vec<u8>) {
        let start = out.len();
        out.resize(start + 2048, 0);
        let dst: &mut [u8; 2048] = (&mut out[start..]).try_into().expect("resized by 2048");
        self.write_layer(sky, dst);
    }
    /// Whether any block's packed light has a bit of `mask` set.
    pub fn any(&self, mask: u8) -> bool {
        match self {
            Self::Uniform(v) => v & mask != 0,
            Self::Sky(rows, block) => {
                block & mask != 0 || (mask & 0xF0 != 0 && rows.any_not(mask >> 4, 0))
            }
            Self::Block(rows, sky) => {
                (sky << 4) & mask != 0 || (mask & 15 != 0 && rows.any_not(mask & 15, 0))
            }
            Self::Full(full) => {
                (mask & 0xF0 != 0 && full.sky.any_not(mask >> 4, 0))
                    || (mask & 15 != 0 && full.block.any_not(mask & 15, 0))
            }
        }
    }
    /// Whether any block's packed light differs from `v` in the bits of `mask`.
    pub fn any_not(&self, mask: u8, v: u8) -> bool {
        match self {
            Self::Uniform(u) => (u ^ v) & mask != 0,
            Self::Sky(rows, block) => {
                (*block ^ v) & (mask & 0x0F) != 0
                    || (mask & 0xF0 != 0 && rows.any_not(mask >> 4, v >> 4))
            }
            Self::Block(rows, sky) => {
                ((*sky << 4) ^ v) & (mask & 0xF0) != 0
                    || (mask & 0x0F != 0 && rows.any_not(mask & 0x0F, v & 0x0F))
            }
            Self::Full(full) => {
                (mask & 0xF0 != 0 && full.sky.any_not(mask >> 4, v >> 4))
                    || (mask & 0x0F != 0 && full.block.any_not(mask & 0x0F, v & 0x0F))
            }
        }
    }
    /// Heap bytes it holds.
    pub fn heap_bytes(&self) -> usize {
        match self {
            Self::Uniform(_) => 0,
            Self::Sky(rows, _) | Self::Block(rows, _) => rows.heap_bytes(),
            Self::Full(full) => {
                std::mem::size_of::<FullLight>() + full.sky.heap_bytes() + full.block.heap_bytes()
            }
        }
    }
    /// What a `DataLayer` per varying kind would hold: the form this replaced
    /// (`horizon-ctl memory`'s light savings).
    pub fn layer_bytes(&self) -> usize {
        match self {
            Self::Uniform(_) => 0,
            Self::Sky(..) | Self::Block(..) => 2048,
            Self::Full(_) => 4096,
        }
    }
    /// Whether every block's light is the same as in `other`.
    pub fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            // The forms are canonical: equal storage is equal light.
            (Self::Uniform(a), Self::Uniform(b)) => a == b,
            (Self::Full(a), Self::Full(b)) => a == b,
            (Self::Sky(a, x), Self::Sky(b, y)) | (Self::Block(a, x), Self::Block(b, y)) => {
                x == y && a == b
            }
            (Self::Uniform(v), other) | (other, Self::Uniform(v)) => !other.any_not(0xFF, *v),
            (Self::Sky(_, block), Self::Block(_, sky))
            | (Self::Block(_, sky), Self::Sky(_, block)) => {
                let v = sky << 4 | block;
                !self.any_not(0xFF, v) && !other.any_not(0xFF, v)
            }
            _ => self.to_array() == other.to_array(),
        }
    }
}
/// Most writes a packet map keeps unread before giving up its packet heights:
/// an unread column at a farm or clock surface would otherwise log without
/// bound, and every snapshot clone would copy the whole log.
const MAX_PENDING_WRITES: usize = 4096;

/// One of a chunk's heightmaps (`Chunk::surface`): the heights, built whole on the first read,
/// and the columns a write may have moved since, each found again on its next read. Reads share
/// the chunk (helper threads read the world): a stale column is found the same by any of them.
///
/// A map installed from a chunk packet (`Heightmap.setRawData`) keeps the packet's heights
/// instead of the sections': found again whole would lose them, so its writes are applied by
/// `Heightmap.update` on the next read.
#[derive(Default)]
struct Heights {
    heights: OnceLock<Box<[AtomicI16; 256]>>,
    stale: [AtomicU64; 4],
    /// The height all 256 columns hold, as `UNIFORM | height as u16`, or 0: not known to be
    /// one height. It answers a read from the chunk record alone, where reading `heights` for
    /// a random column is a cache miss (every natural spawn attempt's). Set only along with
    /// `heights`, and dropped by any write that can move a column.
    uniform: AtomicU32,
    /// The heights came from a chunk packet rather than the sections.
    packet: bool,
    /// The packet log overflowed and was dropped (`write`): stale columns derive
    /// from the sections above `dimension_min_y` instead of replaying the packet
    /// heights, so memory and cloning stay bounded however long a column is unread.
    packet_dropped: bool,
    /// The dimension minimum Y a packet map's heights are offset from: its clearing-write
    /// rescan stops there and falls back to it, even where this column's storage pads
    /// below the dimension (a Nether/End packet map at 0 in a `-64` column), matching
    /// vanilla, whose chunk minimum Y is the dimension's.
    dimension_min_y: i32,
    /// Writes to a packet map since its last read, in order (column, y, new state). Only a
    /// write at or above its column's height minus one can move the height, so deeper writes
    /// are not kept; a write clearing the top rescans below itself in the sections then
    /// current, as `Heightmap.update` does. Capped at [`MAX_PENDING_WRITES`]: past it the
    /// log is dropped and the map derives from the sections (`packet_dropped`).
    pending: Mutex<Vec<(u16, i32, u32)>>,
}
impl Heights {
    /// `Heightmap.update`: a write two or more below column `i`'s height can't move it; any
    /// other marks the column (and, for a packet map, is kept for the next read).
    fn write(&mut self, i: usize, y: i32, state: u32) {
        let Some(heights) = self.heights.get_mut() else {
            return;
        };
        if y < i32::from(*heights[i].get_mut()) - 1 {
            return;
        }
        *self.stale[i >> 6].get_mut() |= 1 << (i & 63);
        *self.uniform.get_mut() = 0;
        if self.packet {
            let overflow = {
                let pending = self.pending_mut();
                if pending.len() >= MAX_PENDING_WRITES {
                    true
                } else {
                    pending.push((i as u16, y, state));
                    false
                }
            };
            if overflow {
                // An unread column (a clock or farm at a chunk's surface) must not
                // log without bound, nor clone that whole log into every snapshot:
                // drop the packet heights. Every logged column is already stale, so
                // its next read re-derives it from the sections. Releases the log.
                *self.pending_mut() = Vec::new();
                self.packet = false;
                self.packet_dropped = true;
            }
        }
    }
    /// `ChunkAccess.setHeightmap` with the packet's heights: they stand until a write moves
    /// them by `Heightmap.update`.
    fn install(&mut self, heights: [i16; 256], dimension_min_y: i32) {
        self.heights = OnceLock::new();
        *self.uniform.get_mut() = uniform_height(heights.iter().copied());
        let _ = self.heights.set(Box::new(heights.map(AtomicI16::new)));
        for stale in &mut self.stale {
            *stale.get_mut() = 0;
        }
        self.packet = true;
        self.packet_dropped = false;
        self.dimension_min_y = dimension_min_y;
        self.pending_mut().clear();
    }
    fn pending_mut(&mut self) -> &mut Vec<(u16, i32, u32)> {
        self.pending.get_mut().unwrap_or_else(|e| e.into_inner())
    }
    fn pending_lock(&self) -> MutexGuard<'_, Vec<(u16, i32, u32)>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }
}
impl Clone for Heights {
    fn clone(&self) -> Self {
        let mut copy = Self {
            packet: self.packet,
            packet_dropped: self.packet_dropped,
            dimension_min_y: self.dimension_min_y,
            ..Self::default()
        };
        // A reader can refresh a height and then clear its stale bit while we clone. Copy the
        // bits first: a stale snapshot will rescan; a clean one acquires the refreshed height.
        // Copying heights first could keep an old height with a newly cleared bit. A packet
        // map's writes are applied under its lock together with the height store, so copy
        // heights and writes under the same lock: a snapshot never reapplies a write a reader
        // has already applied, nor loses one it has not.
        let pending = self.packet.then(|| self.pending_lock());
        for (to, from) in copy.stale.iter().zip(&self.stale) {
            to.store(from.load(Ordering::Acquire), Ordering::Relaxed);
        }
        if let Some(heights) = self.heights.get() {
            let _ = copy.heights.set(Box::new(std::array::from_fn(|i| {
                AtomicI16::new(heights[i].load(Ordering::Relaxed))
            })));
            // Only along with the heights: a copy without them would take writes without
            // dropping it (another reader may be building them now).
            copy.uniform = AtomicU32::new(self.uniform.load(Ordering::Relaxed));
        }
        if let Some(pending) = pending {
            *copy.pending_mut() = pending.clone();
        }
        copy
    }
}
/// Marks [`Heights::uniform`] as holding a height.
const UNIFORM: u32 = 1 << 16;
/// [`Heights::uniform`] for a map of these heights.
fn uniform_height(mut heights: impl Iterator<Item = i16>) -> u32 {
    let first = heights.next().unwrap_or_default();
    if heights.all(|h| h == first) {
        UNIFORM | u32::from(first as u16)
    } else {
        0
    }
}
#[inline(always)]
fn column(x: i32, z: i32) -> usize {
    ((z & 15) << 4 | (x & 15)) as usize
}
#[inline(always)]
pub fn index(x: i32, y: i32, z: i32) -> usize {
    ((y & 15) << 8 | (z & 15) << 4 | (x & 15)) as usize
}
#[derive(Clone)]
pub struct Section {
    pub blocks: PalettedContainer,
    /// Biome table index per 4x4x4 cell, `(y << 2 | z) << 2 | x`.
    pub biomes: PalettedContainer,
    pub light: Light,
}
impl Default for Section {
    fn default() -> Self {
        Self {
            blocks: PalettedContainer::new(block_strategy(), 0),
            biomes: PalettedContainer::new(BIOME_STRATEGY, 0),
            light: Light::Uniform(0xF0),
        }
    }
}
impl Section {
    /// Index in the resident biome palette for a section-local block index.
    pub fn biome_at_block(&self, index: usize) -> u32 {
        let index = if self.biomes.strategy().entries() == 64 {
            (index >> 6 & 48) | (index >> 4 & 12) | (index >> 2 & 3)
        } else {
            index
        };
        self.biomes.get(index)
    }

    /// A biome per quart cell (y, then z, then x): the stored cells, or for a section holding a biome
    /// per block, the biome of each cell's block `4 * q + 2` on every axis, where 26.4's zoom
    /// keeps the cell's own biome.
    pub fn quart_biomes(&self, out: &mut [u32; 64]) {
        if self.biomes.strategy().entries() == 64 {
            self.biomes.unpack(out);
            return;
        }
        if let Some(v) = self.biomes.uniform() {
            out.fill(v);
            return;
        }
        for (q, cell) in out.iter_mut().enumerate() {
            let (x, z, y) = (q & 3, q >> 2 & 3, q >> 4);
            *cell = self
                .biomes
                .get((4 * y + 2) << 8 | (4 * z + 2) << 4 | (4 * x + 2));
        }
    }
    #[inline(always)]
    pub fn get(&self, i: usize) -> u32 {
        self.blocks.get(i)
    }
    #[inline]
    pub fn set(&mut self, i: usize, v: u32) -> u32 {
        self.blocks.set(i, v)
    }
    /// All 4,096 block states in index order.
    #[inline]
    pub fn unpack(&self, out: &mut [u32; 4096]) {
        self.blocks.unpack(out);
    }
    /// The block states of a whole section at once.
    pub fn from_blocks(values: &[u32; 4096]) -> PalettedContainer {
        PalettedContainer::from_values(block_strategy(), values)
    }
    #[inline(always)]
    pub fn light(&self, i: usize) -> u8 {
        self.light.get(i)
    }
    #[inline]
    pub fn is_uniform(&self, v: u32) -> bool {
        self.blocks.is_uniform(v)
    }
    /// Whether every block, biome and light value is the same as `other`'s.
    pub fn same_as(&self, other: &Self) -> bool {
        self.blocks == other.blocks
            && self.biomes == other.biomes
            && self.light.same_as(&other.light)
    }
    /// Heap bytes held by the block, biome and light storage (benchmark accounting).
    pub fn heap_bytes(&self) -> usize {
        self.blocks.heap_bytes() + self.biomes.heap_bytes() + self.light.heap_bytes()
    }
    /// Collapse storage that became uniform, and drop palette entries no
    /// block uses any more.
    pub fn compact(&mut self) {
        for container in [&mut self.blocks, &mut self.biomes] {
            if container.bits() != 0
                && let Some(v) = container.uniform()
            {
                *container = PalettedContainer::new(container.strategy(), v);
            }
        }
        // Only the kind of light that varies is kept.
        if let Light::Full(full) = &self.light
            && (full.sky.uniform().is_some() || full.block.uniform().is_some())
        {
            self.light = Light::from_slice(&self.light.to_array());
        }
    }
}
/// The heap bytes of a set of columns by what holds them (`Chunk::census`,
/// `horizon-ctl memory`).
#[derive(Clone, Copy, Debug, Default)]
pub struct ColumnCensus {
    pub columns: usize,
    /// Section slots of every column, shared ones included.
    pub sections: usize,
    /// Distinct section allocations.
    pub unique_sections: usize,
    /// Distinct sections of a single block state (no data array).
    pub uniform_block_sections: usize,
    /// Distinct sections with light per block (not one value).
    pub light_arrays: usize,
    pub block_bytes: usize,
    pub biome_bytes: usize,
    pub light_bytes: usize,
    /// What the light arrays would hold as `DataLayer`s, the form before rows (`Light::layer_bytes`).
    pub light_layer_bytes: usize,
    /// Distinct sections whose block words are packed (the warm tier, `terrain_tiers`).
    pub packed_block_sections: usize,
    pub heightmap_bytes: usize,
    /// The section records themselves (`Arc<Section>`).
    pub section_record_bytes: usize,
    /// The column records and their lists of sections.
    pub column_bytes: usize,
}
impl ColumnCensus {
    pub fn total_bytes(&self) -> usize {
        self.block_bytes
            + self.biome_bytes
            + self.light_bytes
            + self.heightmap_bytes
            + self.section_record_bytes
            + self.column_bytes
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EntityRead {
    Ready,
    Unreadable,
    Damaged,
}

/// The steps of [`Chunk::prefetch_blocks`], in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockPrefetch {
    /// The chunk's own fields.
    Record,
    /// The section list and the surface heights.
    Lists,
    /// The block storage of the sections up to the surface.
    Sections,
    /// Those sections' palettes.
    Palettes,
}

#[derive(Clone)]
pub struct Chunk {
    pub x: i32,
    pub z: i32,
    /// The minimum block Y of `sections[0]` (the layout's when it was made).
    min_y: i32,
    pub sections: Vec<Arc<Section>>,
    /// `Heightmap.Types.WORLD_SURFACE` per column (`z << 4 | x`): one above
    /// the highest non-air block, or the column's minimum Y. Built on the first read; a
    /// `set` that can move a column's surface marks that column, found again on its next read.
    /// A packet's map (see [`Self::install_packet_heightmaps`]) stands instead until a write
    /// moves it by `Heightmap.update`.
    surface: Heights,
    /// `Heightmap.Types.MOTION_BLOCKING` per column, kept like `surface`.
    motion_blocking: Heights,
    pub lit: bool,
    /// Light read from a save with `isLightOn`: no light job is needed.
    pub light_loaded: bool,
    /// Newly generated (not loaded from a save): eligible for generation-time spawns.
    pub fresh: bool,
    /// A generated chunk that gets no original mobs: one still upgrading
    /// (`ChunkStatusTasks.generateSpawn`). It is new, and saved, all the same.
    pub no_original_mobs: bool,
    /// Finished from a proto chunk just now, in any kind of world, not read
    /// from a save (`ChunkEvent.Load`'s `isNewChunk`).
    pub generated: bool,
    /// Of a generated chunk, how many of `entities` its generation placed: they come first, then
    /// the ones the save held for it.
    pub generated_entities: usize,
    /// Generated because the saved chunk did not read, though it may be whole: not saved over it.
    pub stand_in: bool,
    /// Block entities read from a save, moved into the world on arrival.
    pub block_entities: Vec<((i32, i32, i32), block_entity::BlockEntity)>,
    /// On a save snapshot, the store revision each of `block_entities` had
    /// when it was copied, by index ([`Self::block_entity_revision`]).
    block_entity_revisions: Vec<((i32, i32, i32), Option<u64>)>,
    /// `CustomName` of the container block entities (shown as the screen title).
    pub block_names: Vec<((i32, i32, i32), Tag)>,
    /// Generation postprocessing marks (ProtoChunk.postProcessing) as world
    /// positions, applied once by LevelChunk.postProcessGeneration.
    pub postprocess: Vec<[i32; 3]>,
    /// Saved data Horizon keeps but does not simulate (save.rs).
    pub saved: Option<Arc<ChunkExtras>>,
    /// Validated container limits, rebuilt on chunk admission and extras writes.
    pub container_stack_limits: std::collections::HashMap<(i32, i32, i32), u32>,
    /// The entity record read with this column. A speculative read belongs
    /// only to its result until the streamer accepts it.
    pub entity_read: EntityRead,
    entity_data: horizon_client_core::entity_data::EntityData,
    /// Entities read from a save (vanilla entity NBT), spawned on arrival.
    pub entities: Vec<horizon_core::nbt::Tag>,
    /// Structure starts reaching into this chunk (`structures.References`):
    /// structure id and the start's chunk.
    pub structure_refs: Vec<(Arc<str>, (i32, i32))>,
    /// The starts generation made in this chunk (`structures.starts`), saved
    /// with the state their placement has reached by then.
    pub structure_starts: Vec<Arc<horizon_world::worldgen::structure::start::StructureStart>>,
    /// What the cells of `dynamic_light` blocks emit where a part answered `light_emission`
    /// (`IBlockExtension.getLightEmission`), by [`Self::dynamic_cell`]: the light engine seeds them
    /// from here, and a cell without an entry emits its state's own light. Asked on the thread that
    /// owns the level, dropped with the chunk, never saved.
    pub dynamic_emission: crate::fast_hash::FxHashMap<u32, u8>,
    /// The chunk came in holding a `dynamic_light` state and its cells are not asked yet: no light
    /// job reads it until they are (`streaming::light_region_ready`).
    pub dynamic_pending: bool,
}
impl Chunk {
    pub fn set_entity_data(&mut self, data: horizon_client_core::entity_data::EntityData) {
        self.entity_data = data;
    }
    pub fn take_entity_data(&mut self) -> horizon_client_core::entity_data::EntityData {
        std::mem::take(&mut self.entity_data)
    }
    /// Sets the block entities of a save snapshot with the store revision of
    /// each (`BlockEntities::revision`), in the same order. A revision says
    /// the copy is the one the store had then; `None` says nothing. Take
    /// revisions only from `BlockEntities::revision`, a process-wide counter
    /// that never repeats, not hand-made values: saves cache tags by them.
    pub fn set_revised_block_entities(
        &mut self,
        entities: Vec<((i32, i32, i32), block_entity::BlockEntity)>,
        revisions: impl IntoIterator<Item = Option<u64>>,
    ) {
        self.block_entity_revisions = entities
            .iter()
            .zip(revisions)
            .map(|((pos, _), revision)| (*pos, revision))
            .collect();
        self.block_entities = entities;
    }
    /// The store revision of `block_entities[index]` as it was copied, if it
    /// is still the entry at that index. An entry replaced in the list since
    /// has none; one changed in place keeps it, so a snapshot is not changed
    /// after it is made.
    pub fn block_entity_revision(&self, index: usize) -> Option<u64> {
        let (pos, _) = self.block_entities.get(index)?;
        if self.block_entity_revisions.len() != self.block_entities.len() {
            return None;
        }
        let (at, revision) = self.block_entity_revisions[index];
        revision.filter(|_| at == *pos)
    }
    /// An all-air chunk in the current `layout`.
    pub fn empty(x: i32, z: i32) -> Self {
        Self::with_layout(x, z, ColumnLayout::VANILLA)
    }
    pub fn with_layout(x: i32, z: i32, layout: ColumnLayout) -> Self {
        let empty = shared_empty_section();
        Self::new_with_sections(x, z, layout, vec![empty; layout.sections()])
    }
    /// Builds a chunk directly from owned sections, resolving uniform sections
    /// from the shared pool without allocating throwaway `Arc<Section>`s.
    pub fn from_sections(
        x: i32,
        z: i32,
        layout: ColumnLayout,
        sections: &mut Vec<Section>,
    ) -> Self {
        Self::from_sections_with_generation(x, z, layout, sections, shared_generation())
    }

    /// Like [`Self::from_sections`], but skips the shared pool if
    /// [`set_block_states`] has incremented [`shared_generation`] since
    /// `generation` was captured (e.g. before a background decode started).
    pub fn from_sections_with_generation(
        x: i32,
        z: i32,
        layout: ColumnLayout,
        sections: &mut Vec<Section>,
        generation: u64,
    ) -> Self {
        debug_assert_eq!(sections.len(), layout.sections());
        let mut out = Vec::with_capacity(sections.len());
        let mut had_miss = false;
        let current_bits = block_state_bits();
        let can_share = SHARED_GENERATION.load(Ordering::Acquire) == generation
            && sections
                .iter()
                .any(|s| uniform_key(s).is_some_and(|k| k.3 == current_bits));
        if can_share
            && let Ok(shared) = SHARED.read()
            && SHARED_GENERATION.load(Ordering::Acquire) == generation
        {
            let current_bits = block_state_bits();
            let map = shared.as_ref();
            for section in sections.drain(..) {
                if let Some(k) = uniform_key(&section)
                    && k.3 == current_bits
                {
                    if let Some(one) = map.and_then(|m| m.get(&k)) {
                        out.push(Arc::clone(one));
                    } else {
                        out.push(Arc::new(section));
                        had_miss = true;
                    }
                } else {
                    out.push(Arc::new(section));
                }
            }
        } else {
            out.extend(sections.drain(..).map(Arc::new));
        }
        if had_miss {
            insert_shared_uniform(&mut out, Some(generation));
        }
        Self::new_with_sections(x, z, layout, out)
    }
    fn new_with_sections(
        x: i32,
        z: i32,
        layout: ColumnLayout,
        sections: Vec<Arc<Section>>,
    ) -> Self {
        Self {
            x,
            z,
            min_y: layout.min_y(),
            sections,
            surface: Heights::default(),
            motion_blocking: Heights::default(),
            lit: false,
            light_loaded: false,
            fresh: false,
            no_original_mobs: false,
            generated: false,
            generated_entities: 0,
            stand_in: false,
            entity_read: EntityRead::Ready,
            entity_data: Default::default(),
            block_entities: Vec::new(),
            block_entity_revisions: Vec::new(),
            block_names: Vec::new(),
            structure_refs: Vec::new(),
            structure_starts: Vec::new(),
            postprocess: Vec::new(),
            saved: None,
            container_stack_limits: Default::default(),
            entities: Vec::new(),
            dynamic_emission: Default::default(),
            dynamic_pending: false,
        }
    }
    /// The [`Self::dynamic_emission`] key of the cell at `y` (chunk-local `x`, `z`):
    /// `section << 12 | y << 8 | z << 4 | x`; `None` outside the column.
    pub fn dynamic_cell(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        Some((self.section_index(y)? as u32) << 12 | index(x, y, z) as u32)
    }
    /// The original `structures.starts`, including starts with unknown pieces.
    pub fn saved_structure_starts(&self) -> Option<&horizon_core::nbt::Compound> {
        let structures = self.saved.as_ref()?.root.get(&"structures".into())?;
        match structures.get("starts")? {
            horizon_core::nbt::Tag::Compound(starts) => Some(starts),
            _ => None,
        }
    }
    /// The minimum block Y of the column.
    #[inline(always)]
    pub fn min_y(&self) -> i32 {
        self.min_y
    }
    /// The column the chunk holds.
    #[inline(always)]
    pub fn layout(&self) -> ColumnLayout {
        ColumnLayout {
            min_y: self.min_y,
            sections: self.sections.len(),
        }
    }
    /// One above the column's highest block.
    #[inline(always)]
    pub fn max_y(&self) -> i32 {
        self.min_y + self.sections.len() as i32 * 16
    }
    /// The index of the section holding block `y`, if the column holds it.
    #[inline(always)]
    pub fn section_index(&self, y: i32) -> Option<usize> {
        let s = (y.wrapping_sub(self.min_y) as u32 >> 4) as usize;
        (s < self.sections.len()).then_some(s)
    }
    #[inline(always)]
    pub fn get(&self, x: i32, y: i32, z: i32) -> u32 {
        let s = (y.wrapping_sub(self.min_y) as u32 >> 4) as usize;
        match self.sections.get(s) {
            Some(section) => section.get(index(x, y, z)),
            None => 0,
        }
    }
    /// Starts loading what a block read at a random height below the surface goes through. Each
    /// stage reads what the one before it loads, so call them in order, some work apart.
    #[inline]
    pub fn prefetch_blocks(&self, stage: BlockPrefetch) {
        match stage {
            BlockPrefetch::Record => {
                prefetch_read(&self.min_y);
                prefetch_read(&self.sections);
                prefetch_read(&self.surface);
            }
            BlockPrefetch::Lists => {
                prefetch_read(self.sections.as_slice());
                if self.surface.uniform.load(Ordering::Relaxed) == 0
                    && let Some(heights) = self.surface.heights.get()
                {
                    prefetch_read(&**heights);
                }
            }
            BlockPrefetch::Sections => {
                for section in self.sections_below_surface() {
                    prefetch_read(&section.blocks);
                }
            }
            BlockPrefetch::Palettes => {
                for section in self.sections_below_surface() {
                    section.blocks.prefetch_palette();
                }
            }
        }
    }
    /// The sections up to about the surface: one column's height stands for the chunk's, and
    /// a map not built yet for none. Only a guess at what to prefetch.
    fn sections_below_surface(&self) -> &[Arc<Section>] {
        let uniform = self.surface.uniform.load(Ordering::Relaxed);
        let top = if uniform != 0 {
            i32::from(uniform as u16 as i16)
        } else if let Some(heights) = self.surface.heights.get() {
            i32::from(heights[0].load(Ordering::Relaxed))
        } else {
            return &[];
        };
        let count = (top.saturating_sub(self.min_y).max(0) >> 4) as usize + 1;
        &self.sections[..count.min(self.sections.len())]
    }
    /// The block storage of the section holding `y`, with its section number.
    #[inline]
    pub fn section_blocks(&self, y: i32) -> Option<(usize, &PalettedContainer)> {
        let s = (y.wrapping_sub(self.min_y) as u32 >> 4) as usize;
        self.sections.get(s).map(|section| (s, &section.blocks))
    }
    #[inline(always)]
    pub fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        BlockStateId(self.get(x, y, z))
    }
    /// The blocks that `matches`, section by section from the bottom, each section's in y, z, x
    /// order. A section whose palette holds none is skipped.
    pub fn blocks_where(
        &self,
        matches: impl Fn(BlockStateId) -> bool,
    ) -> Vec<horizon_core::position::BlockPos> {
        let mut out = Vec::new();
        let (base_x, base_z) = (self.x * 16, self.z * 16);
        let mut values = [0u32; 4096];
        for (s, section) in self.sections.iter().enumerate() {
            if !section.blocks.maybe_has(|v| matches(BlockStateId(v))) {
                continue;
            }
            let base_y = self.min_y + 16 * s as i32;
            if section.blocks.bits() == 0 {
                for i in 0..4096i32 {
                    out.push(horizon_core::position::BlockPos::new(
                        base_x + (i & 15),
                        base_y + (i >> 8),
                        base_z + ((i >> 4) & 15),
                    ));
                }
                continue;
            }
            section.unpack(&mut values);
            for (i, &state) in values.iter().enumerate() {
                if matches(BlockStateId(state)) {
                    out.push(horizon_core::position::BlockPos::new(
                        base_x + (i & 15) as i32,
                        base_y + (i >> 8) as i32,
                        base_z + ((i >> 4) & 15) as i32,
                    ));
                }
            }
        }
        out
    }
    /// The highest y where `matches`, scanning down. Sections holding only
    /// `skip` are passed over whole: `matches` must be false for it.
    pub fn highest(&self, skip: u32, mut matches: impl FnMut(i32) -> bool) -> Option<i32> {
        self.sections
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, section)| !section.is_uniform(skip))
            .find_map(|(s, _)| {
                let base = self.min_y + s as i32 * 16;
                (base..base + 16).rev().find(|&y| matches(y))
            })
    }
    pub fn set(&mut self, x: i32, y: i32, z: i32, v: u32) -> u32 {
        let Some(s) = self.section_index(y) else {
            return v;
        };
        let i = index(x, y, z);
        let previous = if let Some(section) = Arc::get_mut(&mut self.sections[s]) {
            section.set(i, v)
        } else if self.sections[s].get(i) == v {
            return v;
        } else {
            Arc::make_mut(&mut self.sections[s]).set(i, v)
        };
        // `Heightmap.update`: a write two or more below a map's height can't
        // move it. Any other change rebuilds that map on the next read.
        if previous != v {
            // A part's answer was for the state the cell held.
            if !self.dynamic_emission.is_empty() {
                self.dynamic_emission.remove(&((s as u32) << 12 | i as u32));
            }
            let col = column(x, z);
            self.surface.write(col, y, v);
            self.motion_blocking.write(col, y, v);
        }
        previous
    }
    /// Section `s`'s block states replaced whole (a bulk edit): its storage
    /// compacted, and the heightmaps built again on their next read.
    pub fn replace_blocks(&mut self, s: usize, values: &[u32; 4096]) {
        // The parts' answers of the cells whose state changes go with it.
        let old = &self.sections[s];
        self.dynamic_emission.retain(|&cell, _| {
            let i = (cell & 4095) as usize;
            cell >> 12 != s as u32 || old.get(i) == values[i]
        });
        let section = Arc::make_mut(&mut self.sections[s]);
        section.blocks = Section::from_blocks(values);
        section.compact();
        self.surface = Heights::default();
        self.motion_blocking = Heights::default();
    }
    /// `LevelChunk.replaceWithPacketData`'s heightmaps (`ChunkAccess.setHeightmap`): the
    /// packet's `WORLD_SURFACE` and `MOTION_BLOCKING` heights (absolute Ys, `z << 4 | x`)
    /// replace this column's maps, standing until a `set` moves them by `Heightmap.update`.
    /// `dimension_min_y` is the dimension's minimum Y (the packet heights' offset, not
    /// this column's storage minimum, which may pad below it). A map the packet did not
    /// send keeps deriving from the sections.
    pub fn install_packet_heightmaps(
        &mut self,
        surface: Option<[i16; 256]>,
        motion_blocking: Option<[i16; 256]>,
        dimension_min_y: i32,
    ) {
        if let Some(heights) = surface {
            self.surface.install(heights, dimension_min_y);
        }
        if let Some(heights) = motion_blocking {
            self.motion_blocking.install(heights, dimension_min_y);
        }
    }
    /// `getHeight(Heightmap.Types.WORLD_SURFACE, x, z)` (`x`, `z` within the
    /// chunk): one above the highest block that isn't `air`, or the column's
    /// minimum Y.
    /// Sections must change only through `set` once this has been read.
    pub fn world_surface(&self, x: i32, z: i32, air: impl Fn(u32) -> bool) -> i32 {
        self.height(&self.surface, x, z, |v| !air(v))
    }
    /// `getHeight(Heightmap.Types.MOTION_BLOCKING, x, z)` (`x`, `z` within
    /// the chunk): one above the highest state where `blocks` (a motion
    /// blocking block or a fluid), or the column's minimum Y. Kept as
    /// `world_surface` is.
    pub fn motion_blocking(&self, x: i32, z: i32, blocks: impl Fn(u32) -> bool) -> i32 {
        self.height(&self.motion_blocking, x, z, blocks)
    }
    /// One column's height in `map`: the whole map built on its first read, a column a write
    /// marked found again down that column alone.
    #[inline]
    fn height(&self, map: &Heights, x: i32, z: i32, counts: impl Fn(u32) -> bool) -> i32 {
        let uniform = map.uniform.load(Ordering::Relaxed);
        if uniform != 0 {
            return i32::from(uniform as u16 as i16);
        }
        self.column_of(map, column(x, z), counts)
    }
    /// [`Self::height`] of column `i` from `map`'s heights.
    fn column_of(&self, map: &Heights, i: usize, counts: impl Fn(u32) -> bool) -> i32 {
        let heights = map.heights.get_or_init(|| {
            let heights = self.prime(&counts);
            let uniform = uniform_height(heights.iter().map(|h| h.load(Ordering::Relaxed)));
            map.uniform.store(uniform, Ordering::Relaxed);
            heights
        });
        let (word, bit) = (i >> 6, 1u64 << (i & 63));
        if map.stale[word].load(Ordering::Acquire) & bit != 0 {
            if map.packet {
                return self.packet_height(map, heights, i, word, bit, &counts);
            }
            // A dropped packet map re-derives above its dimension's minimum Y,
            // not this column's: a padded Nether/End column still stops at 0.
            let floor = if map.packet_dropped {
                map.dimension_min_y
            } else {
                self.min_y
            };
            let height = self.column_height(i, &counts, floor);
            heights[i].store(height, Ordering::Relaxed);
            map.stale[word].fetch_and(!bit, Ordering::Release);
            return i32::from(height);
        }
        i32::from(heights[i].load(Ordering::Relaxed))
    }
    /// A packet map's height after the writes since its last read, each applied by
    /// `Heightmap.update` in order. The writes are taken and the height stored under the
    /// pending lock, which a cloning snapshot takes too, so a concurrent read applies them
    /// once and a snapshot holds either both or neither.
    fn packet_height(
        &self,
        map: &Heights,
        heights: &[AtomicI16; 256],
        i: usize,
        word: usize,
        bit: u64,
        counts: &impl Fn(u32) -> bool,
    ) -> i32 {
        let mut pending = map.pending_lock();
        let mut mine = Vec::new();
        let mut rest = Vec::with_capacity(pending.len());
        for write in pending.drain(..) {
            if write.0 as usize == i {
                mine.push(write);
            } else {
                rest.push(write);
            }
        }
        *pending = rest;
        if mine.is_empty() {
            map.stale[word].fetch_and(!bit, Ordering::Release);
            return i32::from(heights[i].load(Ordering::Relaxed));
        }
        let mut height = i32::from(heights[i].load(Ordering::Relaxed));
        for (_, y, state) in mine {
            height = self.packet_height_update(i, height, y, state, counts, map.dimension_min_y);
        }
        heights[i].store(height as i16, Ordering::Relaxed);
        map.stale[word].fetch_and(!bit, Ordering::Release);
        height
    }
    /// `Heightmap.update(localX, localY, localZ, state)` applied to `height` (the map's
    /// first available Y in column `i`): a counting write at or above it raises it to one
    /// above the write; a non-counting write at the top block lowers it to the highest
    /// counting block below; anything else leaves it.
    fn packet_height_update(
        &self,
        i: usize,
        height: i32,
        y: i32,
        state: u32,
        counts: &impl Fn(u32) -> bool,
        floor: i32,
    ) -> i32 {
        if y <= height - 2 {
            return height;
        }
        if counts(state) {
            return if y >= height { y + 1 } else { height };
        }
        if y == height - 1 {
            return self.column_height_below(i, y, counts, floor);
        }
        height
    }
    /// [`Self::prime`] for column `i` alone, above `floor`.
    fn column_height(&self, i: usize, counts: impl Fn(u32) -> bool, floor: i32) -> i16 {
        self.column_height_below(i, self.max_y(), &counts, floor) as i16
    }
    /// One above the highest counting block in column `i` at or above `floor` and below
    /// `below`, or `floor` itself: a derived map's floor is this column's minimum Y, a
    /// packet map's its dimension's (see [`Heights::dimension_min_y`]).
    fn column_height_below(
        &self,
        i: usize,
        below: i32,
        counts: &impl Fn(u32) -> bool,
        floor: i32,
    ) -> i32 {
        for (s, section) in self.sections.iter().enumerate().rev() {
            let base = self.min_y + s as i32 * 16;
            if base >= below {
                continue;
            }
            if section.blocks.uniform().is_some_and(|v| !counts(v)) {
                continue;
            }
            let lo = (floor - base).max(0);
            let top = (below - 1 - base).min(15);
            if let Some(dy) = (lo..=top)
                .rev()
                .find(|&dy| counts(section.blocks.get((dy as usize) << 8 | i)))
            {
                return base + dy + 1;
            }
        }
        floor
    }
    /// `Heightmap.primeHeightmaps`: each section from the top, skipping
    /// those of one state that doesn't count, until every column is found.
    fn prime(&self, counts: impl Fn(u32) -> bool) -> Box<[AtomicI16; 256]> {
        let mut surface = [self.min_y as i16; 256];
        let mut found = [false; 256];
        let mut left = 256usize;
        let mut values = [0u32; 4096];
        for (s, section) in self.sections.iter().enumerate().rev() {
            if left == 0 {
                break;
            }
            let base = self.min_y + s as i32 * 16;
            if section.blocks.bits() == 0 {
                if counts(section.blocks.get(0)) {
                    let top = (base + 16) as i16;
                    for i in 0..256 {
                        if !found[i] {
                            surface[i] = top;
                        }
                    }
                    break;
                }
                continue;
            }
            if section.blocks.uniform().is_some_and(|v| !counts(v)) {
                continue;
            }
            section.unpack(&mut values);
            for dy in (0..16).rev() {
                if left == 0 {
                    break;
                }
                let row = &values[dy << 8..(dy << 8) + 256];
                let h = (base + dy as i32 + 1) as i16;
                for i in 0..256 {
                    if !found[i] && counts(row[i]) {
                        surface[i] = h;
                        found[i] = true;
                        left -= 1;
                    }
                }
            }
        }
        Box::new(surface.map(AtomicI16::new))
    }
    #[inline(always)]
    pub fn light(&self, x: i32, y: i32, z: i32) -> u8 {
        match self.section_at(y) {
            Ok(section) => section.light(index(x, y, z)),
            Err(light) => light,
        }
    }
    /// The section holding block height `y`, or the light of the air outside the
    /// column's sections there: none below them, full sky above.
    #[inline(always)]
    pub fn section_at(&self, y: i32) -> Result<&Section, u8> {
        let s = (y.wrapping_sub(self.min_y) as u32 >> 4) as usize;
        if let Some(section) = self.sections.get(s) {
            Ok(section)
        } else if y < self.min_y {
            Err(0)
        } else {
            Err(0xF0)
        }
    }
    /// Heap bytes held by the sections (benchmark accounting).
    pub fn heap_bytes(&self) -> usize {
        self.sections.iter().map(|s| s.heap_bytes()).sum::<usize>()
    }
    /// Adds this column's heap bytes to `census` by what holds them. A
    /// section shared with another column (`share_uniform`, or a copy not yet
    /// written to) counts once: `seen` holds the sections counted so far.
    pub fn census(&self, census: &mut ColumnCensus, seen: &mut crate::fast_hash::FxHashSet<usize>) {
        census.columns += 1;
        census.sections += self.sections.len();
        census.column_bytes += std::mem::size_of::<Self>()
            + self.sections.capacity() * std::mem::size_of::<Arc<Section>>();
        census.heightmap_bytes += [&self.surface, &self.motion_blocking]
            .iter()
            .filter(|map| map.heights.get().is_some())
            .count()
            * std::mem::size_of::<[i16; 256]>();
        for section in &self.sections {
            if !seen.insert(Arc::as_ptr(section) as usize) {
                continue;
            }
            census.unique_sections += 1;
            // The `Arc`'s two counts and the section record.
            census.section_record_bytes +=
                2 * std::mem::size_of::<usize>() + std::mem::size_of::<Section>();
            if section.blocks.bits() == 0 {
                census.uniform_block_sections += 1;
            }
            census.block_bytes += section.blocks.heap_bytes();
            census.biome_bytes += section.biomes.heap_bytes();
            if section.light.heap_bytes() != 0 {
                census.light_arrays += 1;
                census.light_bytes += section.light.heap_bytes();
                census.light_layer_bytes += section.light.layer_bytes();
            }
            if section.blocks.is_compressed() {
                census.packed_block_sections += 1;
            }
        }
    }
    /// Biome table index at a block position, y clamped to the column: the block's own biome where
    /// the column holds one per block (26.4's `ChunkAccess.getBiome`, a 26.4 server's), else its quart
    /// cell's (`ChunkAccess.getNoiseBiome` through 26.3, which `BiomeManager`'s zoom reads).
    #[inline(always)]
    pub fn biome(&self, x: i32, y: i32, z: i32) -> u16 {
        biome_in_sections(self.min_y, &self.sections, x, y, z)
    }
    /// The one biome of the section [`Self::biome`] reads at `y`, when its
    /// palette says it holds just one; and that section's index.
    #[inline]
    pub fn section_single_biome(&self, y: i32) -> (usize, Option<u16>) {
        let y = (y - self.min_y).clamp(0, self.sections.len() as i32 * 16 - 1);
        let section = (y >> 4) as usize;
        let single = self.sections[section].biomes.single_value();
        (section, single.map(|biome| biome as u16))
    }
    /// If every Y quart corner that `BiomeZoom::quart_at_block` can choose for block `y`
    /// (after `qy << 2` is clamped to `min_y..=max_y`) lands in section(s) of this chunk
    /// that share a single uniform biome, returns that biome id without mixing.
    ///
    /// Callers must already know that the X and Z Voronoi corners stay inside this chunk
    /// (`BiomeZoom::stays_in_column`).
    #[inline]
    pub fn uniform_zoomed_biome_y(&self, y: i32, min_y: i32, max_y: i32) -> Option<u16> {
        let n = self.sections.len();
        if n == 0 {
            return None;
        }
        let max_rel = (n as i32) * 16 - 1;
        let qy0 = y.wrapping_sub(2) >> 2;
        let qy1 = qy0.wrapping_add(1);
        let y0 = (qy0 << 2).clamp(min_y, max_y);
        let y1 = (qy1 << 2).clamp(min_y, max_y);
        let s0 = (y0.wrapping_sub(self.min_y).clamp(0, max_rel) >> 4) as usize;
        let b0 = self.sections[s0].biomes.single_value()?;
        let s1 = (y1.wrapping_sub(self.min_y).clamp(0, max_rel) >> 4) as usize;
        if s0 != s1 && self.sections[s1].biomes.single_value() != Some(b0) {
            return None;
        }
        Some(b0 as u16)
    }
    /// Whether the column holds a biome per block (from a 26.4 server) rather than per quart cell:
    /// its biomes are read as they are, with no zoom.
    pub fn block_biomes(&self) -> bool {
        self.block_biomes_at_y(self.min_y)
    }
    /// Whether the section sampled at `y` stores a biome per block.
    pub fn block_biomes_at_y(&self, y: i32) -> bool {
        let index = (y.saturating_sub(self.min_y).max(0) >> 4) as usize;
        self.sections
            .get(index)
            .or_else(|| self.sections.last())
            .is_some_and(|s| s.biomes.strategy().kind == horizon_core::paletted::Kind::BlockBiomes)
    }
    /// Sets one block's biome. Expand an older quart palette before the first block edit.
    pub fn set_biome_block(&mut self, x: i32, y: i32, z: i32, biome: u16) {
        let y = y - self.min_y;
        let section = Arc::make_mut(&mut self.sections[(y >> 4) as usize]);
        if section.biomes.strategy().kind != horizon_core::paletted::Kind::BlockBiomes {
            let values: [u32; 4096] = std::array::from_fn(|i| section.biome_at_block(i));
            section.biomes = PalettedContainer::from_values(BLOCK_BIOME_STRATEGY, &values);
        }
        let index = (y & 15) << 8 | (z & 15) << 4 | (x & 15);
        section.biomes.set(index as usize, u32::from(biome));
    }
    /// Sets the biome of one quart cell (`qy` counts from the column's bottom).
    /// A column holding a biome per block takes it in each of the cell's 64 blocks.
    pub fn set_biome_cell(&mut self, qx: i32, qy: i32, qz: i32, biome: u16) {
        let section = Arc::make_mut(&mut self.sections[(qy >> 2) as usize]);
        if section.biomes.strategy().kind == horizon_core::paletted::Kind::BlockBiomes {
            for at in biome_cell_blocks(qx, qy, qz) {
                section.biomes.set(at, u32::from(biome));
            }
            return;
        }
        section.biomes.set(
            ((qy & 3) << 4 | (qz & 3) << 2 | (qx & 3)) as usize,
            u32::from(biome),
        );
    }
    /// What [`Self::set_biome_cell`] would overwrite, for [`Self::restore_biome_cell`].
    pub fn biome_cell(&self, qx: i32, qy: i32, qz: i32) -> BiomeCell {
        let biomes = &self.sections[(qy >> 2) as usize].biomes;
        if biomes.strategy().kind == horizon_core::paletted::Kind::BlockBiomes {
            let blocks = biome_cell_blocks(qx, qy, qz).map(|at| biomes.get(at) as u16);
            if blocks.iter().any(|biome| *biome != blocks[0]) {
                return BiomeCell::Mixed(Box::new(blocks));
            }
            return BiomeCell::Uniform(blocks[0]);
        }
        let at = (qy & 3) << 4 | (qz & 3) << 2 | (qx & 3);
        BiomeCell::Uniform(biomes.get(at as usize) as u16)
    }
    /// Puts back what [`Self::biome_cell`] read. The section keeps its resolution.
    pub fn restore_biome_cell(&mut self, qx: i32, qy: i32, qz: i32, cell: &BiomeCell) {
        match cell {
            BiomeCell::Uniform(biome) => self.set_biome_cell(qx, qy, qz, *biome),
            BiomeCell::Mixed(blocks) => {
                let section = Arc::make_mut(&mut self.sections[(qy >> 2) as usize]);
                debug_assert!(
                    section.biomes.strategy().kind == horizon_core::paletted::Kind::BlockBiomes
                );
                for (at, biome) in biome_cell_blocks(qx, qy, qz).into_iter().zip(blocks.iter()) {
                    section.biomes.set(at, u32::from(*biome));
                }
            }
        }
    }
}

/// The biomes one quart cell held ([`Chunk::biome_cell`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BiomeCell {
    /// One biome in the whole cell.
    Uniform(u16),
    /// A biome per block, in the order of `biome_cell_blocks`.
    Mixed(Box<[u16; 64]>),
}

/// Where a quart cell's 64 blocks are in a section that holds a biome per block.
fn biome_cell_blocks(qx: i32, qy: i32, qz: i32) -> [usize; 64] {
    let [x, y, z] = [qx & 3, qy & 3, qz & 3].map(|q| q as usize * 4);
    std::array::from_fn(|i| (y + (i >> 4)) << 8 | (z + (i >> 2 & 3)) << 4 | (x + (i & 3)))
}

/// [`Chunk::biome`] over a detached column snapshot.
#[inline(always)]
pub(crate) fn biome_in_sections(
    min_y: i32,
    sections: &[Arc<Section>],
    x: i32,
    y: i32,
    z: i32,
) -> u16 {
    let y = (y - min_y).clamp(0, sections.len() as i32 * 16 - 1);
    let biomes = &sections[(y >> 4) as usize].biomes;
    let index = if biomes.strategy().kind == horizon_core::paletted::Kind::BlockBiomes {
        (y & 15) << 8 | (z & 15) << 4 | (x & 15)
    } else {
        ((y & 15) >> 2) << 4 | ((z & 15) >> 2) << 2 | (x & 15) >> 2
    };
    biomes.get(index as usize) as u16
}

/// A proto chunk saved before it became final. Decoration writes into a
/// chunk's neighbours, and decorated chunks wait for theirs, so the chunks
/// past the finished ones hold writes that generating them again would lose
/// (whole structure pieces, trees, ores). Vanilla saves its proto chunks too.
pub struct SavedProto {
    /// Blocks, scheduled ticks (in `saved`) and post-processing marks.
    pub column: Chunk,
    /// Decorated itself (`features`), not only written to by its neighbours
    /// (`terrain`).
    pub decorated: bool,
    /// Block entity data in placement order, with `x`, `y` and `z`.
    pub block_entities: Vec<Tag>,
    /// Entities placed by structures, with absolute `Pos`.
    pub entities: Vec<Tag>,
    /// Quart noise biomes retained while a proto chunk is below `features`.
    pub noise_biomes: Option<Vec<PalettedContainer>>,
    /// Below-zero retrogen metadata retained while the saved chunk resumes.
    pub retrogen: Option<horizon_world::retrogen::BelowZeroRetrogen>,
    /// Saved before the retrogen ran its terrain step, so nothing below y 0 is generated yet.
    pub terrain_pending: bool,
    /// The registry the saved block entities' items are decoded against once the chunk
    /// finishes. Until then they stay as saved, as in vanilla's proto chunk.
    pub item_registry: Option<std::sync::Arc<horizon_client_core::registries::Registries>>,
}

/// Original metadata for a container whose loot has not been accessed.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingContainerLoot {
    pub table: Tag,
    pub seed: Option<Tag>,
}
impl PendingContainerLoot {
    /// Keep the original tags, including an absent or explicitly zero seed.
    pub fn from_tag(tag: &Tag) -> Option<Self> {
        Self::read(tag).or_else(|| Self::read(tag.get(WAITING_LOOT)?))
    }
    /// Whether `tag` has a table and so no items to read (`tryLoadLootTable`).
    pub fn hides_items(tag: &Tag) -> bool {
        Self::read(tag).is_some()
    }
    fn read(tag: &Tag) -> Option<Self> {
        let table = tag.get("LootTable")?;
        let Tag::String(id) = table else { return None };
        horizon_client_core::identifier::normalize_id(&id.to_string_lossy())?;
        Some(Self {
            table: table.clone(),
            seed: tag.get("LootTableSeed").cloned(),
        })
    }
    pub fn table_id(&self) -> String {
        let Tag::String(id) = &self.table else {
            unreachable!("validated loot table")
        };
        horizon_client_core::identifier::normalize_id(&id.to_string_lossy())
            .expect("validated loot table")
    }
    /// The seed as `getLongOr` reads it: `DoubleTag.longValue` floors, the others narrow.
    pub fn seed_value(&self) -> Option<i64> {
        match &self.seed {
            Some(Tag::Double(bits)) => Some(f64::from_bits(*bits).floor() as i64),
            seed => horizon_client_core::nbt_value::number(seed.as_ref()),
        }
    }
    /// Overlay pending metadata without manufacturing an Items list. The table is written as the
    /// identifier it reads as (`RandomizableContainer.trySaveLootTable`,
    /// `ContainerEntity.addChestVehicleSaveData`): an empty string is `minecraft:`.
    /// Both write the seed only when it is not 0.
    pub fn write_tags(&self, map: &mut Compound) {
        map.insert(
            "LootTable".into(),
            Tag::String(self.table_id().as_str().into()),
        );
        map.remove(&"LootTableSeed".into());
        if let Some(seed) = self.seed.as_ref().filter(|_| self.seed_value() != Some(0)) {
            map.insert("LootTableSeed".into(), seed.clone());
        }
        map.remove(&"Items".into());
    }
    /// The metadata of a container that got items while its table was missing. Both stay: the
    /// roll fills the free slots once the table is back.
    pub fn write_beside_items(&self, map: &mut Compound) {
        let mut own = Compound::new();
        self.write_tags(&mut own);
        map.insert(WAITING_LOOT.into(), Tag::Compound(own));
    }
    /// Takes the metadata out of a container's saved tag, in either form.
    pub fn clear_tags(map: &mut Compound) {
        for key in ["LootTable", "LootTableSeed", WAITING_LOOT] {
            map.remove(&key.into());
        }
    }
}

/// Save data loaded with a chunk that Horizon keeps but does not simulate.
#[derive(Clone, Debug, Default)]
pub struct ChunkExtras {
    /// Server-owned mod data attached to this chunk.
    pub attachments: horizon_mod_runtime::attachments::Attachments,
    /// Attachment maps of the chunk's block entities, on a save snapshot.
    pub block_entity_attachments: Vec<(
        (i32, i32, i32),
        horizon_mod_runtime::attachments::Attachments,
    )>,
    /// Chunk root keys written back as loaded (structures, PostProcessing,
    /// InhabitedTime, blending data, ...).
    pub root: Compound,
    /// Block entities Horizon does not model.
    pub block_entities: Vec<Tag>,
    /// The NBT of the modelled block entities as loaded, to restore the fields and
    /// detail Horizon does not model when it saves them (`block_entity_nbt::overlay`).
    pub block_entity_sources: Vec<((i32, i32, i32), Tag)>,
    pub block_stack_ids: Vec<((i32, i32, i32), horizon_core::provenance::StackId)>,
    /// Every saved block entity's position in the order of the save's list,
    /// the order `SerializableChunkData` puts them in the chunk's maps.
    pub block_entity_order: Vec<(i32, i32, i32)>,
    /// Scheduled ticks (`block_ticks`/`fluid_ticks`): delays relative to the
    /// save time. Registered with the level's tick scheduler on arrival and
    /// replaced with the scheduler's pending ticks when saving.
    pub block_ticks: Vec<horizon_core::ticks::SavedTick>,
    pub fluid_ticks: Vec<horizon_core::ticks::SavedTick>,
    /// Game time written as `LastUpdate`.
    pub last_update: i64,
    /// Unopened tables, owned only here and indexed by absolute block position.
    pub pending_loot: crate::fast_hash::FxHashMap<(i32, i32, i32), PendingContainerLoot>,
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_built_in_level_goes_by_the_type_its_stem_names() {
        let levels = super::LevelShapes::VANILLA;
        let named = |id| levels.dimension_type_over(id, |_| "test:high");
        assert_eq!(named("minecraft:overworld"), "test:high");
        assert_eq!(named("test:pocket"), "test:pocket", "only built-in levels");
        assert_eq!(
            levels.dimension_type("minecraft:the_end"),
            "minecraft:the_end"
        );
    }

    #[test]
    fn a_worlds_extra_levels_keep_their_shape_and_type() {
        let shape = super::LevelShape::new(-128, 448, 448, true, false).unwrap();
        let mut levels = super::LevelShapes::VANILLA;
        levels.set_extra(&[super::ExtraLevel {
            id: "test:pocket",
            dimension_type: "test:small",
            shape,
        }]);
        assert_eq!(levels.get("test:pocket"), shape);
        assert_eq!(levels.dimension_type("test:pocket"), "test:small");
        assert_eq!(
            levels.dimension_type("minecraft:the_end"),
            "minecraft:the_end"
        );
        assert!(levels.has("test:pocket"));
        assert!(levels.has("minecraft:the_nether"));
        assert!(!levels.has("test:gone"));
        assert_eq!(levels.get("test:gone"), super::LevelShape::OVERWORLD);
    }

    use super::*;

    fn pocket(logical_height: i32) -> ExtraLevel {
        ExtraLevel {
            id: "test:pocket",
            dimension_type: "test:small",
            shape: LevelShape {
                logical_height,
                ..LevelShape::END
            },
        }
    }

    #[test]
    fn closing_a_middle_level_keeps_login_order_and_the_previous_snapshot() {
        let start = pocket(100);
        let b = ExtraLevel {
            id: "test:b",
            ..start
        };
        let a = ExtraLevel {
            id: "test:a",
            ..start
        };
        let mut world = LevelShapes::VANILLA;
        world.set_extra(&[start, b]);
        world.push_extra(a);
        let login = world.clone();
        world.remove_extra("test:b");
        assert_eq!(world.extra(), &[start, a]);
        assert_eq!(login.extra(), &[start, b, a]);
    }

    #[test]
    fn recent_layouts_reuse_the_same_ordered_contents() {
        let mut cache = RecentLayouts::default();
        let a = pocket(100);
        let b = ExtraLevel { id: "test:b", ..a };
        let original = cache.intern(&[a, b], &[]);
        for changed in [
            [b, a],
            [pocket(101), b],
            [
                ExtraLevel {
                    dimension_type: "test:other",
                    ..a
                },
                b,
            ],
        ] {
            let other = cache.intern(&changed, &[]);
            assert_eq!(&*other, &changed);
        }
        let reopened = cache.intern(&[a], &[b]);
        assert!(Arc::ptr_eq(&original, &reopened));
    }

    #[test]
    fn recent_layouts_evict_the_least_recently_used_after_64() {
        let mut cache = RecentLayouts::default();
        let first = cache.intern(&[pocket(0)], &[]);
        let second = Arc::downgrade(&cache.intern(&[pocket(1)], &[]));
        for n in 2..64 {
            cache.intern(&[pocket(n)], &[]);
        }
        assert!(second.upgrade().is_some());
        assert!(Arc::ptr_eq(&first, &cache.intern(&[pocket(0)], &[])));
        cache.intern(&[pocket(64)], &[]);
        assert!(second.upgrade().is_none());
        assert!(Arc::ptr_eq(&first, &cache.intern(&[pocket(0)], &[])));
        for n in 65..200 {
            cache.intern(&[pocket(n)], &[]);
        }
        assert_eq!(cache.0.len(), 64);
    }

    #[test]
    fn an_evicted_layout_lives_until_its_last_reader_drops() {
        let mut cache = RecentLayouts::default();
        let mut world = LevelShapes {
            extra: Some(cache.intern(&[pocket(42)], &[])),
            ..LevelShapes::VANILLA
        };
        let weak = Arc::downgrade(world.extra.as_ref().unwrap());
        let reader = world.clone();
        world.remove_extra("test:pocket");
        assert_eq!(world, LevelShapes::VANILLA);
        for n in 100..164 {
            cache.intern(&[pocket(n)], &[]);
        }
        assert!(weak.upgrade().is_some());
        assert_eq!(reader.get("test:pocket").logical_height, 42);
        assert_eq!(reader.dimension_type("test:pocket"), "test:small");
        drop(reader);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn the_global_unknown_scan_matches_reading_every_entry() {
        let mut state = 0x853c_49e6_748f_ea9bu64;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            state >> 11
        };
        for bits in [13u8, 15, 16, 17, 20] {
            let strategy = Strategy::blocks(bits);
            let words: Vec<u64> = (0..horizon_core::paletted::storage_len(bits, 4096))
                .map(|_| next())
                .collect();
            let container =
                PalettedContainer::from_wire(strategy, bits, Vec::new(), words).unwrap();
            for limit in [0u64, 1, 1000, 35_723, 65_536, u64::from(u32::MAX)] {
                let want = container.has(|id| u64::from(id) >= limit);
                assert_eq!(
                    global_any_at_least(&container, limit),
                    want,
                    "bits {bits} limit {limit}"
                );
            }
        }
    }
    #[test]
    fn the_global_unknown_scan_reaches_the_last_entry() {
        // Every entry known (1), with `bad_at` entries at `limit` and the
        // padding fields of the last word at the width's maximum: only the
        // entries may trip the scan, and the very last entry must be reached
        // (at 16 bits it ends a full word, at 17/20 it is the tail field).
        let set_field = |words: &mut [u64], bits: u8, i: usize, v: u64| {
            let per = 64 / usize::from(bits);
            let shift = (i % per) * usize::from(bits);
            let mask = ((1u64 << bits) - 1) << shift;
            words[i / per] = (words[i / per] & !mask) | ((v << shift) & mask);
        };
        for bits in [16u8, 17, 20] {
            let limit = if bits == 16 { 60_000u64 } else { 100_000 };
            let per = 64 / usize::from(bits);
            let total_fields = horizon_core::paletted::storage_len(bits, 4096) * per;
            for bad_at in [0usize, 4094, 4095] {
                let mut words = vec![0u64; horizon_core::paletted::storage_len(bits, 4096)];
                for i in 0..4096 {
                    set_field(&mut words, bits, i, 1);
                }
                for i in 4096..total_fields {
                    set_field(&mut words, bits, i, (1u64 << bits) - 1);
                }
                set_field(&mut words, bits, bad_at, limit);
                let container =
                    PalettedContainer::from_wire(Strategy::blocks(bits), bits, Vec::new(), words)
                        .unwrap();
                assert!(
                    global_any_at_least(&container, limit),
                    "bits {bits} bad entry {bad_at}"
                );
            }
            // No bad entry: the padding alone must not trip the scan.
            let mut words = vec![0u64; horizon_core::paletted::storage_len(bits, 4096)];
            for i in 0..4096 {
                set_field(&mut words, bits, i, 1);
            }
            for i in 4096..total_fields {
                set_field(&mut words, bits, i, (1u64 << bits) - 1);
            }
            let container =
                PalettedContainer::from_wire(Strategy::blocks(bits), bits, Vec::new(), words)
                    .unwrap();
            assert!(
                !global_any_at_least(&container, limit),
                "bits {bits} padding only"
            );
        }
    }
    #[test]
    fn extreme_y_queries_are_air_and_writes_leave_the_column_unchanged() {
        for layout in [ColumnLayout::VANILLA, ColumnLayout::new(0, 256).unwrap()] {
            let mut chunk = Chunk::with_layout(0, 0, layout);
            chunk.set(0, layout.min_y(), 0, 7);
            for y in [i32::MIN, i32::MIN + 63, -2_146_769_275, i32::MAX] {
                assert_eq!(layout.section_index(y), None);
                assert_eq!(chunk.section_index(y), None);
                assert_eq!(chunk.get(0, y, 0), 0);
                assert_eq!(
                    chunk.light(0, y, 0),
                    if y < layout.min_y() { 0 } else { 0xf0 }
                );
                chunk.set(0, y, 0, 9);
            }
            assert_eq!(chunk.get(0, layout.min_y(), 0), 7);
        }
    }
    #[test]
    fn each_light_form_keeps_every_value_and_run() {
        // Sky varies alone, block varies alone, both, neither.
        let cases: [(fn(usize) -> u8, &str); 4] = [
            (|i| ((i % 16) as u8) << 4 | 3, "sky"),
            (|i| 0xA0 | (i / 256) as u8, "block"),
            (|i| (i % 251) as u8, "full"),
            (|_| 0x7C, "uniform"),
        ];
        for (value, name) in cases {
            let light = Light::packed(Box::new(std::array::from_fn(value)));
            let form = match light {
                Light::Sky(..) => "sky",
                Light::Block(..) => "block",
                Light::Full(_) => "full",
                Light::Uniform(_) => "uniform",
            };
            assert_eq!(form, name);
            for at in [0, 17, 1000, 4078] {
                let mut run = [0u8; 18];
                light.copy_run(at, &mut run);
                let expected: Vec<u8> = (at..at + 18).map(value).collect();
                assert_eq!(run.as_slice(), expected, "{name} at {at}");
                assert_eq!(light.get(at + 5), value(at + 5), "{name}");
            }
            // Runs at the start of rows, the cells between them left alone.
            for (at, rows) in [
                (0, 16),
                (256, 16),
                (3840, 16),
                (14, 16),
                (4078, 1),
                (3102, 2),
            ] {
                let mut wide = [0xEE; 16 * 20];
                let mut narrow = wide;
                light.copy_rows::<16>(at & !15, rows, &mut wide, 20);
                light.copy_rows::<2>(at, rows, &mut narrow, 20);
                for (i, (&wide, &narrow)) in wide.iter().zip(&narrow).enumerate() {
                    let (row, x) = (i / 20, i % 20);
                    let expected = |start: usize, width: usize| match row < rows && x < width {
                        true => value(start + row * 16 + x),
                        false => 0xEE,
                    };
                    assert_eq!(wide, expected(at & !15, 16), "{name} row {row} of {at}");
                    assert_eq!(narrow, expected(at, 2), "{name} row {row} of {at}");
                }
            }
        }
    }
    #[test]
    fn highest_skips_only_sections_that_cannot_match() {
        let (air, cave_air, stone) = (0, 7, 1);
        let mut chunk = Chunk::empty(0, 0);
        // Stone low down, cave air (uniform in its section) above it, and a
        // section of air with one stone block higher up.
        for y in MIN_Y..MIN_Y + 40 {
            chunk.set(3, y, 4, stone);
        }
        for i in 0..4096 {
            Arc::make_mut(&mut chunk.sections[5]).set(i, cave_air);
        }
        chunk.set(3, 150, 4, stone);
        let full = |c: &Chunk, matches: &dyn Fn(u32) -> bool| {
            (MIN_Y..MIN_Y + HEIGHT)
                .rev()
                .find(|&y| matches(c.get(3, y, 4)))
        };
        for matches in [
            &(|v: u32| v != air) as &dyn Fn(u32) -> bool,
            &|v: u32| v == stone,
            &|v: u32| v == cave_air,
        ] {
            let fast = chunk.highest(air, |y| matches(chunk.get(3, y, 4)));
            assert_eq!(fast, full(&chunk, matches));
        }
        assert_eq!(
            chunk.highest(air, |y| chunk.get(3, y, 4) == stone),
            Some(150)
        );
        assert_eq!(Chunk::empty(0, 0).highest(air, |_| unreachable!()), None);
    }
    /// A map of one height answers without its columns; writes must still show.
    #[test]
    fn one_height_maps_follow_writes() {
        let air = |v: u32| v == 0;
        let surface = |c: &Chunk| (c.world_surface(3, 5, air), c.world_surface(4, 5, air));
        let mut chunk = Chunk::empty(0, 0);
        assert_eq!(surface(&chunk), (MIN_Y, MIN_Y));
        chunk.set(3, 10, 5, 1);
        assert_eq!(surface(&chunk), (11, MIN_Y));
        chunk.set(3, 10, 5, 0);
        assert_eq!(surface(&chunk), (MIN_Y, MIN_Y));

        chunk.install_packet_heightmaps(Some([20; 256]), None, MIN_Y);
        let snapshot = chunk.clone();
        chunk.set(3, 30, 5, 1);
        assert_eq!(surface(&chunk), (31, 20));
        assert_eq!(surface(&snapshot), (20, 20));
    }
    /// The kept WORLD_SURFACE heights match a scan of every column after
    /// each of a few thousand writes (air, cave air, stone, whole sections).
    #[test]
    #[ignore = "daily"]
    fn world_surface_follows_writes() {
        let (air, cave_air, stone) = (0, 7, 1);
        let is_air = |v: u32| v == air || v == cave_air;
        let scan = |c: &Chunk, x: i32, z: i32| {
            (MIN_Y..MIN_Y + HEIGHT)
                .rev()
                .find(|&y| !is_air(c.get(x, y, z)))
                .map_or(MIN_Y, |y| y + 1)
        };
        let mut chunk = Chunk::empty(0, 0);
        assert_eq!(chunk.world_surface(5, 5, is_air), MIN_Y);
        for y in MIN_Y..MIN_Y + 70 {
            for i in 0..256 {
                chunk.set(i & 15, y, i >> 4, stone);
            }
        }
        for i in 0..4096 {
            Arc::make_mut(&mut chunk.sections[8]).set(i, cave_air);
        }
        let mut random = horizon_core::random::LegacyRandom::new(9);
        use horizon_core::random::RandomSource;
        for step in 0..4000 {
            let x = random.next_int_bound(16).unwrap();
            let z = random.next_int_bound(16).unwrap();
            let y = MIN_Y + 40 + random.next_int_bound(120).unwrap();
            let v = [air, cave_air, stone][random.next_int_bound(3).unwrap() as usize];
            chunk.set(x, y, z, v);
            if step % 7 == 0 {
                for i in 0..256 {
                    assert_eq!(
                        chunk.world_surface(i & 15, i >> 4, is_air),
                        scan(&chunk, i & 15, i >> 4)
                    );
                }
            }
        }
        // Out-of-range writes and unchanged states keep the map.
        let before = chunk.world_surface(3, 3, is_air);
        chunk.set(3, MIN_Y + HEIGHT, 3, stone);
        chunk.set(3, before - 1, 3, chunk.get(3, before - 1, 3));
        assert!(chunk.surface.heights.get().is_some());
        assert_eq!(chunk.world_surface(3, 3, |_| unreachable!()), before);
    }
    /// A write two below a column's height can't move it, so the next read asks about no block;
    /// a write at or above it (placing on top, clearing the top block) is found again on the next
    /// read by looking down that column alone, and the other columns keep their heights.
    #[test]
    fn a_write_finds_its_own_column_again() {
        // Each column holds its own state (16 + i), so a read that looks at another column's
        // blocks shows up as a state that isn't air or this column's.
        let state = |i: usize| 16 + i as u32;
        let mut chunk = Chunk::empty(0, 0);
        for i in 0..256 {
            for y in MIN_Y..MIN_Y + 20 + (i as i32 % 7) {
                chunk.set(i as i32 & 15, y, i as i32 >> 4, state(i));
            }
        }
        let seen = std::cell::RefCell::new(Vec::new());
        let surface = |c: &Chunk, i: usize| {
            c.world_surface(i as i32 & 15, i as i32 >> 4, |v| {
                seen.borrow_mut().push(v);
                v == 0
            })
        };
        let heights: Vec<i32> = (0..256).map(|i| surface(&chunk, i)).collect();
        assert_eq!(heights[0], MIN_Y + 20);
        assert_eq!(heights[6], MIN_Y + 26);
        seen.borrow_mut().clear();

        let (column, x, z) = (0x35, 5, 3);
        let top = heights[column];
        // Two below the height: the column keeps its map entry.
        chunk.set(x, top - 2, z, 0);
        assert_eq!(surface(&chunk, column), top);
        assert!(seen.borrow().is_empty());
        chunk.set(x, top - 2, z, state(column));

        // At the height: placed on top, found again down this column only.
        chunk.set(x, top, z, state(column));
        assert_eq!(surface(&chunk, column), top + 1);
        assert!(!seen.borrow().is_empty());
        assert!(seen.borrow().iter().all(|&v| v == 0 || v == state(column)));
        seen.borrow_mut().clear();
        assert_eq!(surface(&chunk, column), top + 1);
        for i in (0..256).filter(|&i| i != column) {
            assert_eq!(surface(&chunk, i), heights[i]);
        }
        assert!(
            seen.borrow().is_empty(),
            "a read found again an untouched column"
        );

        // One below the height: the top block cleared, the height drops by one.
        chunk.set(x, top, z, 0);
        assert_eq!(surface(&chunk, column), top);
        assert!(seen.borrow().iter().all(|&v| v == 0 || v == state(column)));
    }
    /// A packet's heightmaps stand over the sections' own heights
    /// (`Heightmap.setRawData`), and a write moves them by `Heightmap.update`: below them
    /// nothing moves, a counting block above raises them to one above it, and clearing the
    /// top block drops them to the highest counting block below.
    #[test]
    fn packet_heightmaps_stand_and_follow_writes() {
        let mut chunk = Chunk::empty(0, 0);
        // The sections' own surface at (3, 3) is 11, far from the packet's 50 / 40 below.
        chunk.set(3, 10, 3, 1);
        chunk.install_packet_heightmaps(Some([50; 256]), Some([40; 256]), MIN_Y);
        assert_eq!(chunk.world_surface(3, 3, |v| v == 0), 50);
        assert_eq!(chunk.motion_blocking(3, 3, |v| v != 0), 40);
        assert_eq!(chunk.world_surface(0, 0, |v| v == 0), 50);

        // Two or more below both heights: neither moves, though the sections gain a block.
        chunk.set(3, 30, 3, 1);
        assert_eq!(chunk.world_surface(3, 3, |v| v == 0), 50);
        assert_eq!(chunk.motion_blocking(3, 3, |v| v != 0), 40);

        // Above both: both rise to one above the write.
        chunk.set(3, 60, 3, 1);
        assert_eq!(chunk.world_surface(3, 3, |v| v == 0), 61);
        assert_eq!(chunk.motion_blocking(3, 3, |v| v != 0), 61);

        // The top block cleared: both fall to the block at 30.
        chunk.set(3, 60, 3, 0);
        assert_eq!(chunk.world_surface(3, 3, |v| v == 0), 31);
        assert_eq!(chunk.motion_blocking(3, 3, |v| v != 0), 31);

        // Placed and cleared again with no read between: the pair still lands on 31.
        chunk.set(3, 70, 3, 1);
        chunk.set(3, 70, 3, 0);
        assert_eq!(chunk.world_surface(3, 3, |v| v == 0), 31);
        assert_eq!(chunk.motion_blocking(3, 3, |v| v != 0), 31);
    }
    /// A Nether/End packet map (dimension minimum Y 0) on a column whose storage pads
    /// down to -64: clearing the block at Y 0 drops the height back to the dimension
    /// minimum, not to a padded block below it or the storage minimum.
    #[test]
    fn packet_heightmaps_stop_at_the_dimension_minimum() {
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(3, -10, 3, 1);
        chunk.install_packet_heightmaps(Some([0; 256]), Some([0; 256]), 0);
        assert_eq!(chunk.world_surface(3, 3, |v| v == 0), 0);
        assert_eq!(chunk.motion_blocking(3, 3, |v| v != 0), 0);
        chunk.set(3, 0, 3, 1);
        assert_eq!(chunk.world_surface(3, 3, |v| v == 0), 1);
        assert_eq!(chunk.motion_blocking(3, 3, |v| v != 0), 1);
        chunk.set(3, 0, 3, 0);
        assert_eq!(chunk.world_surface(3, 3, |v| v == 0), 0);
        assert_eq!(chunk.motion_blocking(3, 3, |v| v != 0), 0);
    }
    /// Thousands of unread surface edits on a packet-backed chunk (a clock at the
    /// surface of a chunk nobody reads) must not grow an unbounded log: past the
    /// cap the map drops its packet heights, the log is released, and the next
    /// read derives the exact height from the sections, still stopping at the
    /// dimension minimum on a padded column.
    #[test]
    fn packet_heightmaps_drop_their_log_past_the_cap() {
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(3, 10, 3, 1);
        chunk.install_packet_heightmaps(Some([11; 256]), Some([11; 256]), MIN_Y);
        // Below the cap the packets still replay exactly: placed on top and
        // cleared again unread, the pair lands back on the block at 10.
        chunk.set(3, 11, 3, 1);
        chunk.set(3, 11, 3, 0);
        assert_eq!(chunk.world_surface(3, 3, |v| v == 0), 11);
        assert_eq!(chunk.motion_blocking(3, 3, |v| v != 0), 11);
        // Unread toggling of the surface block: the log stays capped, and past
        // it the map drops out of packet mode with the log released.
        for _ in 0..1000 {
            chunk.set(3, 11, 3, 1);
            chunk.set(3, 11, 3, 0);
        }
        assert!(
            chunk.surface.pending_lock().len() <= MAX_PENDING_WRITES,
            "unread surface writes grew the pending log past its cap"
        );
        for _ in 1000..3000 {
            chunk.set(3, 11, 3, 1);
            chunk.set(3, 11, 3, 0);
        }
        assert!(chunk.surface.packet_dropped && !chunk.surface.packet);
        assert!(chunk.surface.pending_lock().is_empty());
        // The exact height survives the drop: one above the block at 10, as an
        // independent scan of the sections finds, in a snapshot clone too.
        let scan = (MIN_Y..MIN_Y + HEIGHT)
            .rev()
            .find(|&y| chunk.get(3, y, 3) != 0)
            .map_or(MIN_Y, |y| y + 1);
        assert_eq!(scan, 11);
        assert_eq!(chunk.world_surface(3, 3, |v| v == 0), scan);
        assert_eq!(chunk.motion_blocking(3, 3, |v| v != 0), scan);
        let snapshot = chunk.clone();
        assert_eq!(snapshot.world_surface(3, 3, |v| v == 0), scan);

        // The dimension floor survives the drop too: a padded Nether-style map
        // (dimension minimum 0 in a `-64` column) flooded at Y 0 reads back 0,
        // never the padded block below it or the storage minimum.
        let mut padded = Chunk::empty(0, 0);
        padded.set(3, -10, 3, 1);
        padded.install_packet_heightmaps(Some([0; 256]), Some([0; 256]), 0);
        assert_eq!(padded.world_surface(3, 3, |v| v == 0), 0);
        for _ in 0..3000 {
            padded.set(3, 0, 3, 1);
            padded.set(3, 0, 3, 0);
        }
        assert!(padded.surface.packet_dropped && !padded.surface.packet);
        assert_eq!(padded.world_surface(3, 3, |v| v == 0), 0);
        assert_eq!(padded.motion_blocking(3, 3, |v| v != 0), 0);
    }
    /// Chunk snapshots can be cloned while helper threads refresh a stale height. No snapshot
    /// may retain the old height with its stale bit cleared, for either map.
    #[test]
    #[ignore = "daily"]
    fn cloning_during_a_height_refresh_keeps_the_new_height() {
        for _ in 0..4096 {
            let mut chunk = Chunk::empty(0, 0);
            chunk.set(0, MIN_Y + 4, 0, 1);
            assert_eq!(chunk.world_surface(0, 0, |v| v == 0), MIN_Y + 5);
            assert_eq!(chunk.motion_blocking(0, 0, |v| v != 0), MIN_Y + 5);
            chunk.set(0, MIN_Y + 5, 0, 1);
            let ready = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    ready.wait();
                    assert_eq!(chunk.world_surface(0, 0, |v| v == 0), MIN_Y + 6);
                    assert_eq!(chunk.motion_blocking(0, 0, |v| v != 0), MIN_Y + 6);
                });
                ready.wait();
                for _ in 0..4 {
                    let snapshot = chunk.clone();
                    assert_eq!(snapshot.world_surface(0, 0, |v| v == 0), MIN_Y + 6);
                    assert_eq!(snapshot.motion_blocking(0, 0, |v| v != 0), MIN_Y + 6);
                }
            });
        }
    }
    /// MOTION_BLOCKING ignores states that don't count (air, grass) and
    /// follows writes as the surface map does, both maps kept at once.
    #[test]
    #[ignore = "daily"]
    fn motion_blocking_follows_writes() {
        let (air, grass, water, stone) = (0, 3, 5, 1);
        let blocks = |v: u32| v == water || v == stone;
        let scan = |c: &Chunk, x: i32, z: i32| {
            (MIN_Y..MIN_Y + HEIGHT)
                .rev()
                .find(|&y| blocks(c.get(x, y, z)))
                .map_or(MIN_Y, |y| y + 1)
        };
        let mut chunk = Chunk::empty(0, 0);
        assert_eq!(chunk.motion_blocking(5, 5, blocks), MIN_Y);
        for y in MIN_Y..MIN_Y + 70 {
            for i in 0..256 {
                chunk.set(i & 15, y, i >> 4, stone);
            }
        }
        for i in 0..4096 {
            Arc::make_mut(&mut chunk.sections[8]).set(i, grass);
        }
        let mut random = horizon_core::random::LegacyRandom::new(11);
        use horizon_core::random::RandomSource;
        for step in 0..4000 {
            let x = random.next_int_bound(16).unwrap();
            let z = random.next_int_bound(16).unwrap();
            let y = MIN_Y + 40 + random.next_int_bound(120).unwrap();
            let v = [air, grass, water, stone][random.next_int_bound(4).unwrap() as usize];
            chunk.set(x, y, z, v);
            if step % 7 == 0 {
                for i in 0..256 {
                    assert_eq!(
                        chunk.motion_blocking(i & 15, i >> 4, blocks),
                        scan(&chunk, i & 15, i >> 4)
                    );
                    chunk.world_surface(i & 15, i >> 4, |v| v == air);
                }
            }
        }
    }

    #[test]
    fn shapes_follow_the_dimension_type_codec() {
        assert_eq!(ColumnLayout::new(-64, 384), Ok(ColumnLayout::VANILLA));
        assert_eq!(ColumnLayout::default(), ColumnLayout::VANILLA);
        // To The Max's Overworld: the highest top vanilla allows.
        let tall = ColumnLayout::new(-64, 2096).unwrap();
        assert_eq!((tall.sections(), tall.max_y()), (131, 2032));
        assert!(ColumnLayout::new(-2032, 4064).is_ok());
        for (min_y, height) in [(-64, 2112), (-2048, 64), (-60, 384), (0, 250), (0, 0)] {
            assert!(
                ColumnLayout::new(min_y, height).is_err(),
                "{min_y} {height}"
            );
        }
        assert_eq!(tall.section_index(-65), None);
        assert_eq!(tall.section_index(-64), Some(0));
        assert_eq!(tall.section_index(2031), Some(130));
        assert_eq!(tall.section_index(2032), None);
        assert_eq!(tall.section_y(130), 2016);
        assert_eq!(
            LevelShape::new(-64, 384, 384, true, false),
            Ok(LevelShape::OVERWORLD)
        );
        assert_eq!(
            LevelShape::new(0, 256, 128, false, true),
            Ok(LevelShape::NETHER)
        );
        assert!(LevelShape::new(0, 256, 257, true, false).is_err());
        assert!(LevelShape::new(-60, 384, 384, true, false).is_err());
    }

    #[test]
    fn vanilla_levels_keep_the_overworld_column() {
        for shape in [LevelShape::OVERWORLD, LevelShape::NETHER, LevelShape::END] {
            assert_eq!(shape.column(), ColumnLayout::VANILLA, "{shape:?}");
        }
        let tall = LevelShape::new(-64, 2096, 2096, true, false).unwrap();
        assert_eq!(tall.column(), ColumnLayout::new(-64, 2096).unwrap());
        let deep = LevelShape::new(-512, 256, 256, false, true).unwrap();
        assert_eq!(deep.column(), ColumnLayout::new(-512, 832).unwrap());
        assert!(LevelShape::NETHER.has_section(15) && !LevelShape::NETHER.has_section(16));
        assert!(!LevelShape::NETHER.has_section(-1));
    }

    #[test]
    fn a_tall_column_stores_its_whole_height() {
        let layout = ColumnLayout::new(-64, 2096).unwrap();
        let mut chunk = Chunk::with_layout(0, 0, layout);
        assert_eq!(
            (chunk.min_y(), chunk.max_y(), chunk.sections.len()),
            (-64, 2032, 131)
        );
        let stone = 1;
        assert_eq!(chunk.set(5, 2031, 6, stone), 0);
        assert_eq!(chunk.set(5, 2032, 6, stone), stone, "above the column");
        assert_eq!(chunk.get(5, 2031, 6), stone);
        assert_eq!(chunk.get(5, 2032, 6), 0);
        assert_eq!(chunk.world_surface(5, 6, |v| v == 0), 2032);
        assert_eq!(chunk.world_surface(0, 0, |v| v == 0), -64);
        assert_eq!(chunk.highest(0, |y| y < 1000), None);
        chunk.set(5, 999, 6, stone);
        assert_eq!(chunk.highest(0, |y| y < 1000), Some(999));
        assert_eq!(chunk.light(0, 2100, 0), 0xF0);
        assert_eq!(chunk.light(0, -65, 0), 0);
        chunk.set_biome_cell(0, 130 * 4 + 3, 0, 9);
        assert_eq!(chunk.biome(0, 5000, 0), 9);
    }

    #[test]
    fn editing_one_block_preserves_neighbouring_legacy_biomes() {
        let mut chunk = Chunk::with_layout(-1, 0, ColumnLayout::new(-16, 32).unwrap());
        chunk.set_biome_cell(3, 4, 0, 7);

        chunk.set_biome_block(-3, 1, 2, 9);

        assert_eq!(chunk.biome(-3, 1, 2), 9);
        assert_eq!(chunk.biome(-2, 1, 2), 7);
        assert_eq!(chunk.biome(-5, 1, 2), 0);
        assert_eq!(chunk.biome(-3, -1, 2), 0);
    }

    #[test]
    fn restoring_a_quart_cell_keeps_the_section_at_quart_resolution() {
        let mut chunk = Chunk::with_layout(0, 0, ColumnLayout::new(-16, 32).unwrap());
        chunk.set_biome_cell(1, 5, 2, 7);
        let kept = chunk.biome_cell(1, 5, 2);

        chunk.set_biome_cell(1, 5, 2, 9);
        chunk.restore_biome_cell(1, 5, 2, &kept);

        assert_eq!(chunk.biome(4, 4, 8), 7);
        assert!(!chunk.block_biomes_at_y(4));
    }

    #[cfg(test)]
    static SHARED_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn shared_uniform_sections_reject_stale_palette_width_and_generation() {
        let _guard = SHARED_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let layout = ColumnLayout::new(0, 32).unwrap();
        let current_bits = block_state_bits();
        let stale_bits = current_bits + 1;
        let stale_block = 0x7FFF_1111;
        let stale_section = Section {
            blocks: PalettedContainer::new(Strategy::blocks(stale_bits), stale_block),
            biomes: PalettedContainer::new(BIOME_STRATEGY, 3),
            light: Light::Uniform(0xF0),
        };
        let current_section = Section {
            blocks: PalettedContainer::new(Strategy::blocks(current_bits), stale_block),
            biomes: PalettedContainer::new(BIOME_STRATEGY, 3),
            light: Light::Uniform(0xF0),
        };
        assert_eq!(
            uniform_key(&stale_section),
            Some((stale_block, 3, 0xF0, stale_bits, false))
        );
        assert_eq!(
            uniform_key(&current_section),
            Some((stale_block, 3, 0xF0, current_bits, false))
        );

        // Stale palette width must never enter SHARED via share_uniform or from_sections.
        let mut single = [Arc::new(stale_section.clone())];
        share_uniform(&mut single);
        let mut stale_vec = vec![stale_section.clone(); layout.sections()];
        let stale_chunk = Chunk::from_sections(0, 0, layout, &mut stale_vec);
        assert!(stale_vec.is_empty());
        assert_eq!(
            stale_chunk.sections[0].blocks.strategy().global_bits,
            stale_bits
        );
        if let Ok(shared) = SHARED.read()
            && let Some(map) = shared.as_ref()
        {
            assert!(!map.contains_key(&(stale_block, 3, 0xF0, stale_bits, false)));
        }

        // Current-width sections share with each other and never adopt the stale-width section.
        let mut current_a = vec![current_section.clone(); layout.sections()];
        let chunk_a = Chunk::from_sections(1, 0, layout, &mut current_a);
        let mut current_b = vec![current_section; layout.sections()];
        let chunk_b = Chunk::from_sections(2, 0, layout, &mut current_b);
        assert_eq!(
            chunk_a.sections[0].blocks.strategy().global_bits,
            current_bits
        );
        assert!(!Arc::ptr_eq(&chunk_a.sections[0], &stale_chunk.sections[0]));
        assert!(Arc::ptr_eq(&chunk_a.sections[0], &chunk_b.sections[0]));

        // A decode started under an older generation must not insert into SHARED even if its
        // palette width happens to match the current width.
        let gen_block = 0x7FFF_2222;
        let gen_section = Section {
            blocks: PalettedContainer::new(block_strategy(), gen_block),
            biomes: PalettedContainer::new(BIOME_STRATEGY, 5),
            light: Light::Uniform(0xA0),
        };
        let current_gen = shared_generation();
        let stale_gen = current_gen.wrapping_sub(1);
        let mut stale_gen_vec = vec![gen_section.clone(); layout.sections()];
        let stale_gen_chunk =
            Chunk::from_sections_with_generation(3, 0, layout, &mut stale_gen_vec, stale_gen);
        assert!(stale_gen_vec.is_empty());
        if let Ok(shared) = SHARED.read()
            && let Some(map) = shared.as_ref()
        {
            assert!(!map.contains_key(&(gen_block, 5, 0xA0, current_bits, false)));
        }
        let mut fresh_a = vec![gen_section.clone(); layout.sections()];
        let fresh_chunk_a =
            Chunk::from_sections_with_generation(4, 0, layout, &mut fresh_a, current_gen);
        let mut fresh_b = vec![gen_section; layout.sections()];
        let fresh_chunk_b =
            Chunk::from_sections_with_generation(5, 0, layout, &mut fresh_b, current_gen);
        assert!(!Arc::ptr_eq(
            &fresh_chunk_a.sections[0],
            &stale_gen_chunk.sections[0]
        ));
        assert!(Arc::ptr_eq(
            &fresh_chunk_a.sections[0],
            &fresh_chunk_b.sections[0]
        ));
    }

    #[test]
    fn prune_and_clear_shared_uniform_manage_entries_and_generation() {
        let _guard = SHARED_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        clear_shared_uniform();
        let current_bits = block_state_bits();
        let live_key = (0x7FFF_3001, 2, 0xF0, current_bits, false);
        let live_section = Section {
            blocks: PalettedContainer::new(block_strategy(), live_key.0),
            biomes: PalettedContainer::new(BIOME_STRATEGY, live_key.1),
            light: Light::Uniform(live_key.2),
        };
        let mut live_holder = [Arc::new(live_section)];
        share_uniform(&mut live_holder);

        // Insert many short-lived uniform sections so capacity grows well above 64, then drop them.
        for offset in 0..200u32 {
            let dead_block = 0x7FFF_4000 + offset;
            let dead_section = Section {
                blocks: PalettedContainer::new(block_strategy(), dead_block),
                biomes: PalettedContainer::new(BIOME_STRATEGY, 1),
                light: Light::Uniform(0xF0),
            };
            let mut single = [Arc::new(dead_section)];
            share_uniform(&mut single);
        }
        let capacity_before = SHARED
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .expect("SHARED populated")
            .capacity();
        assert!(capacity_before >= 201);

        prune_shared_uniform();
        {
            let guard = SHARED
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let map = guard.as_ref().expect("SHARED remains initialized");
            assert!(map.contains_key(&live_key));
            assert!(Arc::ptr_eq(&map[&live_key], &live_holder[0]));
            for offset in 0..200u32 {
                assert!(
                    !map.contains_key(&(0x7FFF_4000 + offset, 1, 0xF0, current_bits, false)),
                    "dead uniform section {offset} should have been pruned"
                );
            }
            assert!(
                map.capacity() < capacity_before,
                "expected shrink: {} -> {}",
                capacity_before,
                map.capacity()
            );
        }

        let gen_before = shared_generation();
        clear_shared_uniform();
        assert!(shared_generation() > gen_before);
        let cleared = SHARED
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            cleared
                .as_ref()
                .is_none_or(|map| !map.contains_key(&live_key))
        );
    }

    #[test]
    fn uniform_zoomed_biome_y_matches_full_zoom_across_sections() {
        use horizon_core::{biome::BiomeZoom, position::BlockPos};

        // Test both Overworld (-64..=319) and Nether (0..=255 in a -64..320 column).
        let mut chunk = Chunk::empty(-3, 2);
        // Make each section hold a distinct uniform biome, except section 6 (mixed)
        // and sections 8..=9 (same uniform biome 42 to exercise cross-section fast path).
        for (i, sec) in chunk.sections.iter_mut().enumerate() {
            let s = Arc::make_mut(sec);
            let biome = if i == 8 || i == 9 { 42 } else { i as u32 + 1 };
            s.biomes = PalettedContainer::new(Strategy::biomes(64), biome);
        }
        Arc::make_mut(&mut chunk.sections[6]).biomes.set(0, 99);

        let zoom = BiomeZoom::new(0x5eed_1234_i64);
        for &(min_y, max_y) in &[(-64, 319), (0, 255)] {
            for lx in 2..=13 {
                for lz in 2..=13 {
                    let x = chunk.x * 16 + lx;
                    let z = chunk.z * 16 + lz;
                    for y in (min_y - 4)..=(max_y + 4) {
                        let block = BlockPos::new(x, y, z);
                        assert!(BiomeZoom::stays_in_column(block));
                        let [qx, qy, qz] = zoom.quart_at_block(block);
                        let expected = chunk.biome(qx << 2, (qy << 2).clamp(min_y, max_y), qz << 2);
                        if let Some(fast) = chunk.uniform_zoomed_biome_y(y, min_y, max_y) {
                            assert_eq!(
                                fast, expected,
                                "mismatch at ({x},{y},{z}) range {min_y}..={max_y}"
                            );
                        }
                    }
                }
            }
            // Cross-section seam between sections 8 and 9 (both biome 42) must hit fast path.
            let seam_y = chunk.min_y() + 9 * 16;
            for y in (seam_y - 2)..=(seam_y + 2) {
                assert_eq!(chunk.uniform_zoomed_biome_y(y, min_y, max_y), Some(42));
            }
            // Mixed section 6 must return None inside section 6.
            let mixed_y = chunk.min_y() + 6 * 16 + 8;
            assert_eq!(chunk.uniform_zoomed_biome_y(mixed_y, min_y, max_y), None);
            // Extreme y values must stay bit-exact with wrapped qy << 2 clamping.
            let x = chunk.x * 16 + 8;
            let z = chunk.z * 16 + 8;
            for y in [i32::MIN, i32::MIN + 1, i32::MAX - 1, i32::MAX] {
                let [qx, qy, qz] = zoom.quart_at_block(BlockPos::new(x, y, z));
                let expected = chunk.biome(qx << 2, (qy << 2).clamp(min_y, max_y), qz << 2);
                if let Some(fast) = chunk.uniform_zoomed_biome_y(y, min_y, max_y) {
                    assert_eq!(fast, expected, "extreme y={y} range {min_y}..={max_y}");
                }
            }
        }
        // Single-entry Palette::List (from_wire) must hit single_value(); multi-entry must not.
        let one_list =
            PalettedContainer::from_wire(Strategy::biomes(64), 1, vec![19], vec![0]).unwrap();
        assert_eq!(one_list.bits(), 1);
        assert_eq!(one_list.single_value(), Some(19));
        let two_list =
            PalettedContainer::from_wire(Strategy::biomes(64), 1, vec![19, 20], vec![0]).unwrap();
        assert_eq!(two_list.single_value(), None);
    }
}
