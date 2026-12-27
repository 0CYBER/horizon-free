//! NeoForge's built-in block data maps (`NeoForgeDataMaps`): `neoforge:flammable`,
//! `neoforge:oxidizables` and `neoforge:waxables`, as the open world's data packs
//! give them, with the inverse maps `DataMapHooks` builds for scraping and
//! unwaxing. Installed on [`Behaviours`] for the open world, as its live
//! features are; without files nothing is installed and every reader takes
//! vanilla's own answer.
use super::Behaviours;
use crate::registry::BlockStateId;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// The three maps by block id (`minecraft:stone`), values decoded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockMaps {
    flammable: HashMap<String, (i32, i32)>,
    oxidizes_to: HashMap<String, String>,
    scrapes_to: HashMap<String, String>,
    waxes_to: HashMap<String, String>,
    unwaxes_to: HashMap<String, String>,
    /// The axe's scrape steps: inverse entries only from oxidizables whose
    /// `generate_block_transform` is absent or true.
    axe_scrapes_to: HashMap<String, String>,
    /// The axe's wax-off steps: inverse entries only from waxables whose
    /// `generate_block_transform` is absent or true.
    axe_unwaxes_to: HashMap<String, String>,
}

/// `minecraft:` for an id written without a namespace.
fn full(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// Record that `from` comes back to `to` in an inverse map, keeping the lowest
/// `rank` where several blocks share `from`.
fn inverse(map: &mut HashMap<String, String>, from: String, to: &str, rank: &impl Fn(&str) -> u32) {
    match map.get(&from) {
        Some(kept) if (rank(kept), kept.as_str()) <= (rank(to), to) => {}
        _ => {
            map.insert(from, to.to_owned());
        }
    }
}

/// The loops of a map from each block to one other, each listed once in walk
/// order, sorted for a stable error.
fn cycles(map: &HashMap<String, String>) -> Vec<Vec<String>> {
    let mut starts: Vec<&String> = map.keys().collect();
    starts.sort();
    let mut done = std::collections::HashSet::new();
    let mut found = Vec::new();
    for start in starts {
        let mut path: Vec<&String> = Vec::new();
        let mut at = start;
        while !done.contains(at) {
            if let Some(i) = path.iter().position(|p| *p == at) {
                found.push(path[i..].iter().map(|p| (*p).clone()).collect());
                break;
            }
            path.push(at);
            match map.get(at) {
                Some(next) => at = next,
                None => break,
            }
        }
        done.extend(path);
    }
    found
}

/// NeoForge's `generate_block_transform`: absent or true generates the axe's
/// transform, false skips only that generation while the inverse maps still
/// fill for the entry. Present and not a boolean: none, so the caller skips
/// the whole entry.
fn generate_block_transform(value: &Value) -> Option<bool> {
    match value.get("generate_block_transform") {
        None => Some(true),
        Some(flag) => flag.as_bool(),
    }
}

impl BlockMaps {
    /// The maps from their merged values (block id to the value a file gave
    /// it). A value of another shape is skipped with a warning, as a codec
    /// error leaves the entry out. The inverse maps are derived here, never
    /// declared: they always fill for every entry, and where several blocks
    /// share a next stage or a waxed twin, the one with the lowest `rank`
    /// (its block registry id) is the one scraping or unwaxing gives back, a
    /// Horizon choice where NeoForge keeps whichever its map iteration met
    /// last. `generate_block_transform` false on an oxidizable or waxable
    /// records the forward step and the full inverse maps, but skips
    /// generating that entry's axe transform, so the axe has no mapped scrape
    /// or wax-off from it; lightning still steps the oxidation chain back, another
    /// entry sharing the target may still generate a step, and the axe's own
    /// transform table can still apply. A present non-boolean is skipped with
    /// a warning naming map and block. An oxidation chain that loops (a block
    /// its own next stage included) is refused with an error naming the map
    /// and the blocks: its scraping steps are left out, so no walk back can
    /// hang.
    pub fn from_values<'a>(
        flammable: impl IntoIterator<Item = (&'a str, &'a Value)>,
        oxidizables: impl IntoIterator<Item = (&'a str, &'a Value)>,
        waxables: impl IntoIterator<Item = (&'a str, &'a Value)>,
        rank: impl Fn(&str) -> u32,
    ) -> Self {
        let mut maps = Self::default();
        let int = |v: &Value| v.as_i64().and_then(|n| i32::try_from(n).ok());
        for (block, value) in flammable {
            match (int(&value["ignite_odds"]), int(&value["burn_odds"])) {
                (Some(ignite), Some(burn)) => {
                    maps.flammable.insert(block.to_owned(), (ignite, burn));
                }
                _ => log::warn!("Horizon: neoforge:flammable {block}: not a Flammable, skipped"),
            }
        }
        for (block, value) in oxidizables {
            match (
                value["next_oxidation_stage"].as_str(),
                generate_block_transform(value),
            ) {
                (Some(next), Some(generate)) => {
                    let next = full(next);
                    inverse(&mut maps.scrapes_to, next.clone(), block, &rank);
                    if generate {
                        inverse(&mut maps.axe_scrapes_to, next.clone(), block, &rank);
                    }
                    maps.oxidizes_to.insert(block.to_owned(), next);
                }
                _ => {
                    log::warn!("Horizon: neoforge:oxidizables {block}: not an Oxidizable, skipped")
                }
            }
        }
        for (block, value) in waxables {
            match (value["waxed"].as_str(), generate_block_transform(value)) {
                (Some(waxed), Some(generate)) => {
                    let waxed = full(waxed);
                    inverse(&mut maps.unwaxes_to, waxed.clone(), block, &rank);
                    if generate {
                        inverse(&mut maps.axe_unwaxes_to, waxed.clone(), block, &rank);
                    }
                    maps.waxes_to.insert(block.to_owned(), waxed);
                }
                _ => log::warn!("Horizon: neoforge:waxables {block}: not a Waxable, skipped"),
            }
        }
        for cycle in cycles(&maps.scrapes_to) {
            log::error!(
                "Horizon: neoforge:oxidizables: the oxidation chain loops through {}; scraping is left out for those blocks",
                cycle.join(" -> ")
            );
            for block in &cycle {
                maps.scrapes_to.remove(block);
                maps.axe_scrapes_to.remove(block);
            }
        }
        maps
    }
    /// Whether no map gives any block a value.
    pub fn is_empty(&self) -> bool {
        self.flammable.is_empty() && self.oxidizes_to.is_empty() && self.waxes_to.is_empty()
    }
    /// `neoforge:flammable`: the block's ignite and burn odds.
    pub fn flammable(&self, block: &str) -> Option<(i32, i32)> {
        self.flammable.get(block).copied()
    }
    /// `DataMapHooks.getNextOxidizedStage`: the block one oxidation step on.
    pub fn next_oxidation(&self, block: &str) -> Option<&str> {
        self.oxidizes_to.get(block).map(String::as_str)
    }
    /// `DataMapHooks.getPreviousOxidizedStage` over the full inverse of
    /// `neoforge:oxidizables`: the block one step back (scraping), including
    /// steps whose entry said `generate_block_transform` false.
    pub fn previous_oxidation(&self, block: &str) -> Option<&str> {
        self.scrapes_to.get(block).map(String::as_str)
    }
    /// The axe's scrape step: the block one oxidation step back, only from
    /// oxidizables whose `generate_block_transform` is absent or true.
    pub fn axe_previous_oxidation(&self, block: &str) -> Option<&str> {
        self.axe_scrapes_to.get(block).map(String::as_str)
    }
    /// `DataMapHooks.getBlockWaxed`: the block's waxed twin.
    pub fn waxed(&self, block: &str) -> Option<&str> {
        self.waxes_to.get(block).map(String::as_str)
    }
    /// `DataMapHooks.getBlockUnwaxed` over the full inverse of
    /// `neoforge:waxables`: the block a waxed one unwaxes to, including steps
    /// whose entry said `generate_block_transform` false.
    pub fn unwaxed(&self, block: &str) -> Option<&str> {
        self.unwaxes_to.get(block).map(String::as_str)
    }
    /// The axe's wax-off step: the block a waxed one unwaxes to, only from
    /// waxables whose `generate_block_transform` is absent or true.
    pub fn axe_unwaxed(&self, block: &str) -> Option<&str> {
        self.axe_unwaxes_to.get(block).map(String::as_str)
    }
    /// Whether `block` is a waxed twin named by `neoforge:waxables`, including
    /// a twin whose entry said `generate_block_transform` false.
    fn is_waxed(&self, block: &str) -> bool {
        self.unwaxes_to.contains_key(block)
    }
}

/// The open world's maps on [`Behaviours`]: replaced whole by each data load.
#[derive(Default)]
pub(super) struct Slot(RwLock<Option<Arc<BlockMaps>>>);

impl Behaviours {
    /// Install the open world's NeoForge block maps, replacing the last
    /// load's; `None` where its packs give none.
    pub fn set_block_maps(&self, maps: Option<Arc<BlockMaps>>) {
        *self
            .block_maps
            .0
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = maps;
    }
    /// The installed maps. Take them once per operation and reuse them.
    pub fn block_maps(&self) -> Option<Arc<BlockMaps>> {
        self.block_maps
            .0
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
    /// `read` over the installed maps without taking a reference count: the
    /// per-block readers' path, one uncontended lock read when none are installed.
    pub(crate) fn read_block_maps<R>(
        &self,
        read: impl FnOnce(&BlockMaps) -> Option<R>,
    ) -> Option<R> {
        self.block_maps
            .0
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_deref()
            .and_then(read)
    }
    /// `HoneycombItem.getWaxed` through `DataMapHooks.getBlockWaxed`: the
    /// `neoforge:waxables` twin of `state`'s block, its properties kept; none
    /// where the installed maps give the block none.
    pub fn mapped_waxed(&self, state: BlockStateId) -> Option<BlockStateId> {
        self.mapped(state, BlockMaps::waxed)
    }
    /// The axe's scrape through `DataMapHooks.getPreviousOxidizedStage`: the
    /// stage before `state`'s block, its properties kept. The axe only gets a
    /// step where `generate_block_transform` is absent or true.
    pub fn mapped_scraped(&self, state: BlockStateId) -> Option<BlockStateId> {
        self.mapped(state, BlockMaps::axe_previous_oxidation)
    }
    /// The axe's wax-off through `DataMapHooks.getBlockUnwaxed`: the block the
    /// derived `neoforge:waxables` inverse unwaxes `state`'s block to, its
    /// properties kept. The axe only gets a step where
    /// `generate_block_transform` is absent or true.
    pub fn mapped_unwaxed(&self, state: BlockStateId) -> Option<BlockStateId> {
        self.mapped(state, BlockMaps::axe_unwaxed)
    }
    fn mapped(
        &self,
        state: BlockStateId,
        to: impl for<'m> Fn(&'m BlockMaps, &str) -> Option<&'m str>,
    ) -> Option<BlockStateId> {
        self.read_block_maps(|maps| {
            let block = self
                .table
                .block_by_name(to(maps, self.table.name(state))?)?;
            Some(self.table.with_properties_of(block, state))
        })
    }
    /// Whether `state` is a waxed block: vanilla's `waxed_` blocks, and every
    /// block the installed `neoforge:waxables` map waxes to, including a twin
    /// whose entry said `generate_block_transform` false (the twin is still
    /// named by the waxables map, so it still counts).
    pub fn is_waxed(&self, state: BlockStateId) -> bool {
        let name = self.table.name(state);
        name.starts_with("minecraft:waxed_")
            || self
                .read_block_maps(|maps| maps.is_waxed(name).then_some(()))
                .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_decode_and_the_inverse_maps_follow() {
        let flammable = json!({"ignite_odds": 5, "burn_odds": 20});
        let bad = json!({"ignite_odds": 5});
        let oxidizes = json!({"next_oxidation_stage": "test:tin_dull"});
        let waxes = json!({"waxed": "test:waxed_tin"});
        let maps = BlockMaps::from_values(
            [("minecraft:stone", &flammable), ("minecraft:dirt", &bad)],
            [("test:tin", &oxidizes)],
            [("test:tin", &waxes)],
            |_| 0,
        );
        assert_eq!(maps.flammable("minecraft:stone"), Some((5, 20)));
        assert_eq!(maps.flammable("minecraft:dirt"), None);
        assert_eq!(maps.next_oxidation("test:tin"), Some("test:tin_dull"));
        assert_eq!(maps.previous_oxidation("test:tin_dull"), Some("test:tin"));
        assert_eq!(maps.waxed("test:tin"), Some("test:waxed_tin"));
        assert_eq!(maps.unwaxed("test:waxed_tin"), Some("test:tin"));
        assert!(!maps.is_empty() && BlockMaps::default().is_empty());
    }

    #[test]
    fn a_shared_stage_scrapes_back_to_the_lowest_registry_id() {
        let to_dull = json!({"next_oxidation_stage": "test:dull"});
        let to_waxed = json!({"waxed": "test:waxed"});
        let rank = |block: &str| match block {
            "test:tin" => 7,
            "test:zinc" => 3,
            _ => 100,
        };
        // Whichever order the files list them, zinc (id 3) wins over tin (id 7).
        for (first, second) in [("test:tin", "test:zinc"), ("test:zinc", "test:tin")] {
            let maps = BlockMaps::from_values(
                [],
                [(first, &to_dull), (second, &to_dull)],
                [(first, &to_waxed), (second, &to_waxed)],
                rank,
            );
            assert_eq!(maps.previous_oxidation("test:dull"), Some("test:zinc"));
            assert_eq!(maps.unwaxed("test:waxed"), Some("test:zinc"));
            assert_eq!(maps.next_oxidation("test:tin"), Some("test:dull"));
        }
    }

    #[test]
    fn a_looping_oxidation_chain_loses_its_scraping_steps_at_load() {
        let next = |to: &str| json!({ "next_oxidation_stage": to });
        let (b, c, a, s) = (
            next("test:b"),
            next("test:c"),
            next("test:a"),
            next("test:self"),
        );
        // test:a -> b -> c -> a loops, test:self is its own next stage, test:d -> a does not.
        let maps = BlockMaps::from_values(
            [],
            [
                ("test:a", &b),
                ("test:b", &c),
                ("test:c", &a),
                ("test:self", &s),
                ("test:d", &a),
            ],
            [],
            |_| 0,
        );
        for block in ["test:a", "test:b", "test:c", "test:self"] {
            assert_eq!(maps.previous_oxidation(block), None, "{block}");
            assert_eq!(maps.axe_previous_oxidation(block), None, "{block}");
        }
        // Oxidizing still moves one step, so the loop only alternates.
        assert_eq!(maps.next_oxidation("test:c"), Some("test:a"));
        assert_eq!(maps.next_oxidation("test:self"), Some("test:self"));
        let (a, b) = ("test:a".to_owned(), "test:b".to_owned());
        let loops = cycles(&HashMap::from([(a.clone(), b.clone()), (b, a)]));
        assert_eq!(loops, [["test:a", "test:b"]]);
    }

    #[test]
    fn an_oxidizable_without_a_generated_transform_still_fills_the_inverse() {
        let one_way = json!({
            "next_oxidation_stage": "test:tin_dull",
            "generate_block_transform": false
        });
        let maps = BlockMaps::from_values([], [("test:tin", &one_way)], [], |_| 0);
        assert_eq!(maps.next_oxidation("test:tin"), Some("test:tin_dull"));
        assert_eq!(maps.previous_oxidation("test:tin_dull"), Some("test:tin"));
        assert_eq!(maps.axe_previous_oxidation("test:tin_dull"), None);

        let two_way = json!({"next_oxidation_stage": "test:tin_dull"});
        let maps = BlockMaps::from_values([], [("test:tin", &two_way)], [], |_| 0);
        assert_eq!(maps.next_oxidation("test:tin"), Some("test:tin_dull"));
        assert_eq!(maps.previous_oxidation("test:tin_dull"), Some("test:tin"));
        assert_eq!(
            maps.axe_previous_oxidation("test:tin_dull"),
            Some("test:tin")
        );
    }

    #[test]
    fn a_waxable_without_a_generated_transform_still_counts_as_waxed() {
        let one_way = json!({
            "waxed": "test:waxed_tin",
            "generate_block_transform": false
        });
        let maps = BlockMaps::from_values([], [], [("test:tin", &one_way)], |_| 0);
        assert_eq!(maps.waxed("test:tin"), Some("test:waxed_tin"));
        assert_eq!(maps.unwaxed("test:waxed_tin"), Some("test:tin"));
        assert_eq!(maps.axe_unwaxed("test:waxed_tin"), None);
        assert!(maps.is_waxed("test:waxed_tin"));
    }

    #[test]
    fn a_non_boolean_generate_block_transform_skips_the_entry() {
        let bad_oxidizable = json!({
            "next_oxidation_stage": "test:tin_dull",
            "generate_block_transform": "false"
        });
        let good_oxidizable = json!({"next_oxidation_stage": "test:zinc_dull"});
        let bad_waxable = json!({
            "waxed": "test:waxed_tin",
            "generate_block_transform": 0
        });
        let good_waxable = json!({"waxed": "test:waxed_zinc"});
        let maps = BlockMaps::from_values(
            [],
            [
                ("test:tin", &bad_oxidizable),
                ("test:zinc", &good_oxidizable),
            ],
            [("test:tin", &bad_waxable), ("test:zinc", &good_waxable)],
            |_| 0,
        );
        assert_eq!(maps.next_oxidation("test:tin"), None);
        assert_eq!(maps.previous_oxidation("test:tin_dull"), None);
        assert_eq!(maps.next_oxidation("test:zinc"), Some("test:zinc_dull"));
        assert_eq!(maps.previous_oxidation("test:zinc_dull"), Some("test:zinc"));
        assert_eq!(maps.waxed("test:tin"), None);
        assert_eq!(maps.unwaxed("test:waxed_tin"), None);
        assert!(!maps.is_waxed("test:waxed_tin"));
        assert_eq!(maps.waxed("test:zinc"), Some("test:waxed_zinc"));
        assert_eq!(maps.unwaxed("test:waxed_zinc"), Some("test:zinc"));
        assert!(maps.is_waxed("test:waxed_zinc"));
    }

    #[test]
    fn a_shared_stage_scrapes_back_only_to_a_generating_block() {
        let silent = json!({"next_oxidation_stage": "test:dull"});
        let one_way = json!({
            "next_oxidation_stage": "test:dull",
            "generate_block_transform": false
        });
        let waxes = json!({"waxed": "test:smooth"});
        let waxes_one_way = json!({
            "waxed": "test:smooth",
            "generate_block_transform": false
        });
        let rank = |block: &str| match block {
            "test:tin" => 7,
            "test:zinc" => 3,
            _ => 100,
        };
        // Zinc has the lower registry id and says false: the full inverse
        // still picks zinc, and the axe picks tin (absent field).
        let maps = BlockMaps::from_values(
            [],
            [("test:zinc", &one_way), ("test:tin", &silent)],
            [("test:zinc", &waxes_one_way), ("test:tin", &waxes)],
            rank,
        );
        assert_eq!(maps.previous_oxidation("test:dull"), Some("test:zinc"));
        assert_eq!(maps.axe_previous_oxidation("test:dull"), Some("test:tin"));
        assert_eq!(maps.next_oxidation("test:zinc"), Some("test:dull"));
        assert_eq!(maps.next_oxidation("test:tin"), Some("test:dull"));
        assert_eq!(maps.unwaxed("test:smooth"), Some("test:zinc"));
        assert_eq!(maps.axe_unwaxed("test:smooth"), Some("test:tin"));

        let maps = BlockMaps::from_values(
            [],
            [("test:zinc", &one_way), ("test:tin", &one_way)],
            [("test:zinc", &waxes_one_way), ("test:tin", &waxes_one_way)],
            rank,
        );
        assert_eq!(maps.previous_oxidation("test:dull"), Some("test:zinc"));
        assert_eq!(maps.axe_previous_oxidation("test:dull"), None);
        assert_eq!(maps.next_oxidation("test:zinc"), Some("test:dull"));
        assert_eq!(maps.next_oxidation("test:tin"), Some("test:dull"));
        assert_eq!(maps.unwaxed("test:smooth"), Some("test:zinc"));
        assert_eq!(maps.axe_unwaxed("test:smooth"), None);
    }
}
