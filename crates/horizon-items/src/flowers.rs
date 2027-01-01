//! The suspicious stew effect of each flower block: `FlowerBlock`'s
//! `suspiciousStewEffects`, built by `FlowerBlock.makeEffectList` as
//! `Entry(effect, Mth.floor(seconds * 20))`. The effect belongs to the block,
//! not to the item's components (`SuspiciousEffectHolder.tryGet`), so a brown
//! mooshroom fed a flower stores the same entry a crafted stew carries.
//!
//! In `Blocks`'s constructor order. `wither_rose` is a `WitherRoseBlock` and
//! the eyeblossoms take their values from `EyeblossomBlock.Type`; all three
//! reach `FlowerBlock`'s constructor, so all are suspicious effect holders.
use crate::items::{ItemStack, MOD_ITEM_BLOCKS};
use std::{collections::HashMap, fs, path::Path, sync::Arc};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Prepared-overlay table mapping mod block ids to their declared
/// `suspicious_stew_effects` (`[(effect_id, duration_ticks), ...]`).
pub const MOD_BLOCK_STEW_EFFECTS: &str = "horizon-mod-block-stew-effects.json";

/// Ordered list of `(effect_id, duration_ticks)` supplied by a suspicious effect holder.
pub type StewEffectList = Arc<[(Arc<str>, i32)]>;

pub const FLOWER_STEW_EFFECTS: [(&str, &str, i32); 17] = [
    ("minecraft:dandelion", "minecraft:saturation", 7),
    ("minecraft:golden_dandelion", "minecraft:saturation", 7),
    ("minecraft:torchflower", "minecraft:night_vision", 100),
    ("minecraft:poppy", "minecraft:night_vision", 100),
    ("minecraft:blue_orchid", "minecraft:saturation", 7),
    ("minecraft:allium", "minecraft:fire_resistance", 60),
    ("minecraft:azure_bluet", "minecraft:blindness", 220),
    ("minecraft:red_tulip", "minecraft:weakness", 140),
    ("minecraft:orange_tulip", "minecraft:weakness", 140),
    ("minecraft:white_tulip", "minecraft:weakness", 140),
    ("minecraft:pink_tulip", "minecraft:weakness", 140),
    ("minecraft:oxeye_daisy", "minecraft:regeneration", 140),
    ("minecraft:cornflower", "minecraft:jump_boost", 100),
    ("minecraft:wither_rose", "minecraft:wither", 140),
    ("minecraft:lily_of_the_valley", "minecraft:poison", 220),
    ("minecraft:open_eyeblossom", "minecraft:blindness", 220),
    ("minecraft:closed_eyeblossom", "minecraft:nausea", 140),
];

/// `SuspiciousEffectHolder.tryGet(item)` for a flower's item: its one entry,
/// as (effect id, ticks).
pub fn stew_effect(item: &str) -> Option<(&'static str, i32)> {
    FLOWER_STEW_EFFECTS
        .iter()
        .find(|(flower, _, _)| *flower == item)
        .map(|&(_, effect, ticks)| (effect, ticks))
}

/// Resolved `SuspiciousEffectHolder.tryGet(item)` lookup for vanilla flowers
/// and mod blocks alike, built once from the prepared resource root.
#[derive(Clone, Debug, Default)]
pub struct SuspiciousStewHolders {
    by_item: HashMap<Arc<str>, StewEffectList>,
}

impl SuspiciousStewHolders {
    /// Vanilla's built-in flower holders only (used when no prepared root is loaded).
    pub fn vanilla() -> Self {
        let by_item = FLOWER_STEW_EFFECTS
            .iter()
            .map(|&(flower, effect, ticks)| {
                let list: StewEffectList = Arc::from([(Arc::from(effect), ticks)]);
                (Arc::from(flower), list)
            })
            .collect();
        Self { by_item }
    }

    /// Resolve item -> block -> suspicious stew effects once from `root`:
    /// seeded with vanilla flowers and overlaid with mod block declarations.
    pub fn load(root: &Path) -> Result<Self> {
        Self::load_with_bindings(root, None)
    }

    pub(crate) fn load_with_bindings(
        root: &Path,
        bindings: Option<&HashMap<String, String>>,
    ) -> Result<Self> {
        let mut block_effects: HashMap<String, StewEffectList> = FLOWER_STEW_EFFECTS
            .iter()
            .map(|&(flower, effect, ticks)| {
                (flower.to_owned(), Arc::from([(Arc::from(effect), ticks)]))
            })
            .collect();

        let mod_path = root.join(MOD_BLOCK_STEW_EFFECTS);
        match fs::read(&mod_path) {
            Ok(bytes) => {
                let declared: HashMap<String, Vec<(String, i32)>> = serde_json::from_slice(&bytes)
                    .map_err(|e| format!("{}: {e}", mod_path.display()))?;
                for (block, entries) in declared {
                    if !entries.is_empty() {
                        let list: StewEffectList = entries
                            .into_iter()
                            .map(|(effect, ticks)| (Arc::from(effect), ticks))
                            .collect::<Vec<_>>()
                            .into();
                        block_effects.insert(block, list);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", mod_path.display()).into()),
        }

        let (mut item_to_block, has_behaviours) = match bindings {
            Some(bindings) => (bindings.clone(), true),
            None => load_item_block_bindings(root)?,
        };
        apply_mod_bindings(root, &mut item_to_block, has_behaviours)?;
        let mut by_item = HashMap::new();
        for (item, block) in item_to_block {
            if let Some(effects) = block_effects.get(&block)
                && !effects.is_empty()
            {
                by_item.insert(Arc::from(item), Arc::clone(effects));
            }
        }
        Ok(Self { by_item })
    }

    /// `SuspiciousEffectHolder.tryGet(item)`: the ordered effect list supplied
    /// by `item`'s bound block, or `None` when the item has no stew effects.
    pub fn get(&self, item: &str) -> Option<&[(Arc<str>, i32)]> {
        self.by_item.get(item).map(Arc::as_ref)
    }

    /// `CreativeModeTabs.generateSuspiciousStews`: visit `item_order` in item
    /// registration order and emit one count-1 `minecraft:suspicious_stew` stack
    /// per distinct ordered effect list.
    pub fn creative_stacks<'a>(
        &self,
        item_order: impl IntoIterator<Item = &'a str>,
    ) -> Vec<ItemStack> {
        let mut seen: Vec<StewEffectList> = Vec::new();
        let mut stacks = Vec::new();
        for item in item_order {
            let Some(effects) = self.by_item.get(item) else {
                continue;
            };
            if effects.is_empty()
                || seen
                    .iter()
                    .any(|existing| existing.as_ref() == effects.as_ref())
            {
                continue;
            }
            seen.push(Arc::clone(effects));
            let mut stack = ItemStack::new("minecraft:suspicious_stew", 1);
            stack.data_mut().stew_effects = effects.to_vec();
            stacks.push(stack);
        }
        stacks
    }
}

/// Read only compiled bindings. Mod overrides and flower fallbacks apply separately.
pub(crate) fn load_item_block_bindings(root: &Path) -> Result<(HashMap<String, String>, bool)> {
    #[derive(Default, serde::Deserialize)]
    struct Bindings {
        #[serde(default)]
        items: HashMap<String, Binding>,
    }
    #[derive(serde::Deserialize)]
    struct Binding {
        #[serde(default)]
        class: Vec<String>,
        #[serde(default)]
        fields: Fields,
    }
    #[derive(Default, serde::Deserialize)]
    struct Fields {
        block: Option<String>,
    }

    let mut item_to_block = HashMap::new();
    let behaviours_path = root.join("block-behaviours.json");
    let has_behaviours = match fs::read(&behaviours_path) {
        Ok(bytes) => {
            let bindings: Bindings = serde_json::from_slice(&bytes)
                .map_err(|e| format!("{}: {e}", behaviours_path.display()))?;
            for (item, binding) in bindings.items {
                if binding.class.iter().any(|c| c == "BlockItem")
                    && let Some(block) = binding.fields.block
                {
                    item_to_block.insert(item, block);
                }
            }
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(format!("{}: {e}", behaviours_path.display()).into()),
    };

    Ok((item_to_block, has_behaviours))
}

fn apply_mod_bindings(
    root: &Path,
    item_to_block: &mut HashMap<String, String>,
    has_behaviours: bool,
) -> Result<()> {
    let mod_blocks_path = root.join(MOD_ITEM_BLOCKS);
    match fs::read(&mod_blocks_path) {
        Ok(bytes) => {
            let mappings: HashMap<String, String> = serde_json::from_slice(&bytes)
                .map_err(|e| format!("{}: {e}", mod_blocks_path.display()))?;
            item_to_block.extend(mappings);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", mod_blocks_path.display()).into()),
    }

    if !has_behaviours {
        for &(flower, _, _) in &FLOWER_STEW_EFFECTS {
            item_to_block
                .entry(flower.to_owned())
                .or_insert_with(|| flower.to_owned());
        }
    }
    Ok(())
}

/// Item ids in item registration (`protocol_id`) order from `registries.json`,
/// falling back to `command-registries.json` when `registries.json` is absent.
pub fn load_item_registry_order(root: &Path) -> Option<Vec<Arc<str>>> {
    if let Ok(bytes) = fs::read(root.join("registries.json"))
        && let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(entries) = doc
            .get("minecraft:item")
            .and_then(|r| r.get("entries"))
            .and_then(serde_json::Value::as_object)
    {
        let mut pairs: Vec<(u64, &str)> = entries
            .iter()
            .filter_map(|(id, entry)| {
                let pid = entry.get("protocol_id")?.as_u64()?;
                Some((pid, id.as_str()))
            })
            .collect();
        if !pairs.is_empty() {
            pairs.sort_by_key(|&(pid, _)| pid);
            return Some(pairs.into_iter().map(|(_, id)| Arc::from(id)).collect());
        }
    }
    if let Ok(bytes) = fs::read(root.join("command-registries.json"))
        && let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(items) = doc.get("items").and_then(serde_json::Value::as_array)
    {
        let list: Vec<Arc<str>> = items
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(Arc::from)
            .collect();
        if !list.is_empty() {
            return Some(list);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_flower_maps_to_its_blocks_stew_effect() {
        // Read off `Blocks`'s constructor sites: 15 effect-bearing factories
        // (14 `FlowerBlock` sites plus `WitherRoseBlock`), then the two
        // eyeblossoms' `EyeblossomBlock.Type` values.
        let expected = [
            ("minecraft:dandelion", "minecraft:saturation", 7),
            ("minecraft:golden_dandelion", "minecraft:saturation", 7),
            ("minecraft:torchflower", "minecraft:night_vision", 100),
            ("minecraft:poppy", "minecraft:night_vision", 100),
            ("minecraft:blue_orchid", "minecraft:saturation", 7),
            ("minecraft:allium", "minecraft:fire_resistance", 60),
            ("minecraft:azure_bluet", "minecraft:blindness", 220),
            ("minecraft:red_tulip", "minecraft:weakness", 140),
            ("minecraft:orange_tulip", "minecraft:weakness", 140),
            ("minecraft:white_tulip", "minecraft:weakness", 140),
            ("minecraft:pink_tulip", "minecraft:weakness", 140),
            ("minecraft:oxeye_daisy", "minecraft:regeneration", 140),
            ("minecraft:cornflower", "minecraft:jump_boost", 100),
            ("minecraft:wither_rose", "minecraft:wither", 140),
            ("minecraft:lily_of_the_valley", "minecraft:poison", 220),
            ("minecraft:open_eyeblossom", "minecraft:blindness", 220),
            ("minecraft:closed_eyeblossom", "minecraft:nausea", 140),
        ];
        assert_eq!(FLOWER_STEW_EFFECTS, expected);
        for (flower, effect, ticks) in expected {
            assert_eq!(stew_effect(flower), Some((effect, ticks)), "{flower}");
        }
        assert_eq!(stew_effect("minecraft:mushroom_stew"), None);
    }

    #[test]
    fn holders_resolve_vanilla_and_mod_blocks_with_dedup_and_order() {
        let scratch =
            std::env::temp_dir().join(format!("horizon-stew-holders-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        fs::create_dir_all(&scratch).unwrap();

        fs::write(
            scratch.join("block-behaviours.json"),
            serde_json::json!({
                "items": {
                    "minecraft:dandelion": { "class": ["BlockItem", "Item"], "fields": { "block": "minecraft:dandelion" } },
                    "minecraft:poppy": { "class": ["BlockItem", "Item"], "fields": { "block": "minecraft:poppy" } },
                    "mod:first": { "class": ["BlockItem", "Item"], "fields": { "block": "mod:first" } },
                    "mod:dup": { "class": ["BlockItem", "Item"], "fields": { "block": "mod:dup" } },
                    "mod:reversed": { "class": ["BlockItem", "Item"], "fields": { "block": "mod:reversed" } },
                }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            scratch.join(MOD_ITEM_BLOCKS),
            serde_json::json!({
                "mod:bound_item": "mod:bound_block"
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            scratch.join(MOD_BLOCK_STEW_EFFECTS),
            serde_json::json!({
                "mod:first": [["minecraft:glowing", 160], ["minecraft:speed", 80]],
                "mod:dup": [["minecraft:glowing", 160], ["minecraft:speed", 80]],
                "mod:reversed": [["minecraft:speed", 80], ["minecraft:glowing", 160]],
                "mod:itemless": [["minecraft:levitation", 40]],
                "mod:bound_block": [["minecraft:luck", 200]],
            })
            .to_string(),
        )
        .unwrap();

        let holders = SuspiciousStewHolders::load(&scratch).unwrap();
        assert_eq!(
            holders.get("minecraft:dandelion"),
            Some([(Arc::from("minecraft:saturation"), 7)].as_slice())
        );
        assert_eq!(
            holders.get("mod:first"),
            Some(
                [
                    (Arc::from("minecraft:glowing"), 160),
                    (Arc::from("minecraft:speed"), 80),
                ]
                .as_slice()
            )
        );
        assert_eq!(holders.get("mod:itemless"), None);
        assert_eq!(
            holders.get("mod:bound_item"),
            Some([(Arc::from("minecraft:luck"), 200)].as_slice())
        );

        let stacks = holders.creative_stacks([
            "minecraft:dandelion",
            "minecraft:poppy",
            "mod:first",
            "mod:dup",
            "mod:reversed",
            "mod:bound_item",
        ]);
        let lists: Vec<Vec<(&str, i32)>> = stacks
            .iter()
            .map(|s| {
                assert_eq!(&*s.item, "minecraft:suspicious_stew");
                assert_eq!(s.count, 1);
                s.extra
                    .as_ref()
                    .unwrap()
                    .stew_effects
                    .iter()
                    .map(|(id, d)| (&**id, *d))
                    .collect()
            })
            .collect();
        assert_eq!(
            lists,
            vec![
                vec![("minecraft:saturation", 7)],
                vec![("minecraft:night_vision", 100)],
                vec![("minecraft:glowing", 160), ("minecraft:speed", 80)],
                vec![("minecraft:speed", 80), ("minecraft:glowing", 160)],
                vec![("minecraft:luck", 200)],
            ]
        );
        let _ = fs::remove_dir_all(&scratch);
    }
}
