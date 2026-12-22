//! Fixed-size category-indexed natural mob spawn tables for biomes.
use mod_api::world::biome::SpawnEntry;

/// Number of standard `MobCategory` variants in enum order
/// (`monster`, `creature`, `ambient`, `axolotls`, `underground_water_creature`,
/// `water_creature`, `water_ambient`, `misc`).
pub const SPAWN_CATEGORY_COUNT: usize = 8;

/// Category names in `MobCategory` enum order.
pub const SPAWN_CATEGORY_NAMES: [&str; SPAWN_CATEGORY_COUNT] = [
    "monster",
    "creature",
    "ambient",
    "axolotls",
    "underground_water_creature",
    "water_creature",
    "water_ambient",
    "misc",
];

/// Maps a standard `MobCategory` name to its fixed table index.
#[inline]
pub fn spawn_category_index(name: &str) -> Option<usize> {
    match name {
        "monster" => Some(0),
        "creature" => Some(1),
        "ambient" => Some(2),
        "axolotls" => Some(3),
        "underground_water_creature" => Some(4),
        "water_creature" => Some(5),
        "water_ambient" => Some(6),
        "misc" => Some(7),
        _ => None,
    }
}

/// A category's weighted spawn list with pre-summed total weight.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnList {
    entries: Vec<SpawnEntry>,
    total_weight: i64,
}
impl SpawnList {
    pub fn new(entries: Vec<SpawnEntry>) -> Self {
        let total_weight = entries.iter().map(|e| i64::from(e.weight)).sum();
        Self {
            entries,
            total_weight,
        }
    }
    #[inline]
    pub fn as_slice(&self) -> &[SpawnEntry] {
        &self.entries
    }
    #[inline]
    pub fn total_weight(&self) -> i64 {
        self.total_weight
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Fixed-size category-indexed natural mob spawn table for a biome.
#[derive(Clone, Debug, Default)]
pub struct BiomeSpawns {
    lists: [SpawnList; SPAWN_CATEGORY_COUNT],
    /// Bitmask of standard categories explicitly present in the biome JSON.
    present: u8,
    /// Non-standard category keys, if any (empty for vanilla biomes).
    extra: Vec<(String, SpawnList)>,
}
impl BiomeSpawns {
    pub fn insert(&mut self, category: String, entries: Vec<SpawnEntry>) {
        let list = SpawnList::new(entries);
        if let Some(idx) = spawn_category_index(&category) {
            self.lists[idx] = list;
            self.present |= 1u8 << idx;
        } else if let Some((_, existing)) = self.extra.iter_mut().find(|(k, _)| *k == category) {
            *existing = list;
        } else {
            self.extra.push((category, list));
        }
    }
    /// O(1) lookup by `MobCategory` index (`0..SPAWN_CATEGORY_COUNT`).
    #[inline]
    pub fn by_index(&self, index: usize) -> &SpawnList {
        &self.lists[index]
    }
    /// Lookup by category name, returning `None` if the category was absent.
    #[inline]
    pub fn get(&self, category: &str) -> Option<&SpawnList> {
        if let Some(idx) = spawn_category_index(category) {
            (self.present & (1u8 << idx) != 0).then_some(&self.lists[idx])
        } else {
            self.extra
                .iter()
                .find(|(k, _)| k == category)
                .map(|(_, list)| list)
        }
    }
    /// Iterates every category explicitly present in the biome definition.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[SpawnEntry])> {
        let standard = (0..SPAWN_CATEGORY_COUNT)
            .filter(|&i| self.present & (1u8 << i) != 0)
            .map(|i| (SPAWN_CATEGORY_NAMES[i], self.lists[i].as_slice()));
        let extra = self.extra.iter().map(|(k, v)| (k.as_str(), v.as_slice()));
        standard.chain(extra)
    }
}
