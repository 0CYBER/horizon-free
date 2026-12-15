//! Stack-component dye lookup (`ItemStack.get(DataComponents.DYE)`) and
//! two-dye recipe mixing (`DyeColor.findColorMixInRecipes`).
use super::{Crafter, Recipes};
use crate::items::{ItemStack, Items};
use horizon_world::native_load_context::LoopContext;
use std::sync::Arc;

/// `DyedItemColor.applyDyes` over dye indexes.
pub fn apply_dyes(current: Option<i32>, dyes: &[usize]) -> i32 {
    let (mut r, mut g, mut b, mut intensity, mut n) = (0i32, 0i32, 0i32, 0i32, 0i32);
    let mut add = |rgb: u32| {
        let (red, green, blue) = (
            (rgb >> 16 & 255) as i32,
            (rgb >> 8 & 255) as i32,
            (rgb & 255) as i32,
        );
        intensity += red.max(green.max(blue));
        r += red;
        g += green;
        b += blue;
        n += 1;
    };
    if let Some(c) = current {
        add(c as u32);
    }
    for d in dyes {
        add(crate::block_entity_render::DYES[*d].1);
    }
    let (red, green, blue) = (r / n, g / n, b / n);
    let average = intensity as f32 / n as f32;
    let result = red.max(green.max(blue)) as f32;
    let scale = |c: i32| (c as f32 * average / result) as i32;
    scale(red) << 16 | scale(green) << 8 | scale(blue)
}

/// Group registered item ids by their default `minecraft:dye` colour, in item
/// registry order (falling back to sorted item ids when `registry_order` is empty).
pub(super) fn build_dye_items(items: &Items) -> [Vec<Arc<str>>; 16] {
    let mut dye_items: [Vec<Arc<str>>; 16] = Default::default();
    let fallback_order: Vec<Arc<str>> =
        if items.registry_order.is_empty() && !items.items.is_empty() {
            let mut keys: Vec<Arc<str>> = items.items.keys().cloned().collect();
            keys.sort();
            keys
        } else {
            Vec::new()
        };
    let registry_ids = if items.registry_order.is_empty() {
        &fallback_order
    } else {
        &items.registry_order
    };
    for id in registry_ids {
        if let Some(dye_name) = items.items.get(id).and_then(|info| info.dye.as_deref())
            && let Some(idx) = crate::mobs::render::DYE_NAMES
                .iter()
                .position(|&name| name == dye_name)
        {
            dye_items[idx].push(Arc::clone(id));
        }
    }
    dye_items
}

impl Recipes {
    /// Effective `minecraft:dye` colour id of `stack` (`ItemStack.get(DataComponents.DYE)`):
    /// a `!minecraft:dye` removal clears it, a `minecraft:dye` patch overrides the item's
    /// default dye component, and otherwise the item's default dye component applies.
    pub fn dye_color(&self, stack: &ItemStack) -> Option<u8> {
        let default = self
            .items
            .get(&stack.item)
            .and_then(|info| info.dye.as_deref());
        crate::mobs::sheep_dye::dye_color(stack, default)
    }

    /// `DyeColor.findColorMixInRecipes` (vanilla 26.3): candidates are
    /// `componentLookup().findAll(DataComponents.DYE, colour)` for each colour
    /// (either collection empty -> `null`), tried as a 2x1 `CraftingInput` with
    /// the first colour's items in the outer loop and the second colour's in the
    /// inner loop. The first assembled result whose `get(DataComponents.DYE)` is
    /// non-null wins; a matched recipe whose result has no dye component is
    /// skipped for the next pair. Candidate items here are the items whose
    /// default `minecraft:dye` component matches, in item registry order.
    pub fn dye_color_mix(&self, context: &LoopContext, a: u8, b: u8) -> Option<u8> {
        let dye1_items = &self.dye_items[usize::from(a) & 15];
        if dye1_items.is_empty() {
            return None;
        }
        let dye2_items = &self.dye_items[usize::from(b) & 15];
        if dye2_items.is_empty() {
            return None;
        }
        for dye1 in dye1_items {
            for dye2 in dye2_items {
                let grid = [Some(ItemStack::new(dye1, 1)), Some(ItemStack::new(dye2, 1))];
                let Some((_, result)) =
                    self.find_with_dimensions(context, Crafter::NOBODY, &grid, 2, 2, 1, &|_| None)
                else {
                    continue;
                };
                if let Some(color) = self.dye_color(&result) {
                    return Some(color);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::Tag;
    use horizon_world::loot::PackOverlay;
    use std::collections::HashMap;

    #[test]
    fn dyes_mix_by_their_component() {
        let load = horizon_world::native_load_context::LoadContext::new(
            horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
            Arc::new(horizon_world::native_load_context::LoadInputs::new(
                Default::default(),
                Default::default(),
            )),
            [],
        );
        let lc = load.loop_context(horizon_world::native_load_context::LoopSide::Server, []);

        let mut item_map: HashMap<Arc<str>, crate::items::ItemInfo> = HashMap::new();
        let mut register = |id: &str, dye: Option<&str>| {
            let key: Arc<str> = Arc::from(id);
            item_map.insert(
                Arc::clone(&key),
                crate::items::ItemInfo {
                    id: key,
                    max_stack: 64,
                    dye: dye.map(str::to_owned),
                    ..Default::default()
                },
            );
        };
        register("mod:crimson_first", Some("red"));
        register("mod:crimson_second", Some("red"));
        register("mod:amber_first", Some("yellow"));
        register("mod:amber_second", Some("yellow"));
        register("mod:tangerine_pigment", Some("orange"));
        register("mod:plain_token", None);
        register("minecraft:orange_dye", Some("orange"));

        let mut items = Items::for_tests(HashMap::new());
        items.items = Arc::new(item_map);
        items.registry_order = vec![
            Arc::from("mod:crimson_first"),
            Arc::from("mod:crimson_second"),
            Arc::from("mod:amber_first"),
            Arc::from("mod:amber_second"),
            Arc::from("mod:tangerine_pigment"),
            Arc::from("mod:plain_token"),
            Arc::from("minecraft:orange_dye"),
        ];

        // Pairs are tried in registry order with the first colour in the outer loop:
        // 1. (crimson_first, amber_first) -> orange_dye with `!minecraft:dye` removed (skipped)
        // 2. (crimson_first, amber_second) -> tangerine_pigment (custom item with `dye = orange`)
        // 3. (crimson_second, amber_first) -> plain_token with `minecraft:dye = purple` patch
        let sources = vec![
            (
                "mod:stripped_result".to_owned(),
                serde_json::json!({
                    "type": "minecraft:crafting_shapeless",
                    "ingredients": ["mod:crimson_first", "mod:amber_first"],
                    "result": {
                        "id": "minecraft:orange_dye",
                        "components": { "!minecraft:dye": {} }
                    }
                }),
            ),
            (
                "mod:custom_mix".to_owned(),
                serde_json::json!({
                    "type": "minecraft:crafting_shapeless",
                    "ingredients": ["mod:crimson_first", "mod:amber_second"],
                    "result": { "id": "mod:tangerine_pigment" }
                }),
            ),
            (
                "mod:patched_mix".to_owned(),
                serde_json::json!({
                    "type": "minecraft:crafting_shapeless",
                    "ingredients": ["mod:crimson_second", "mod:amber_first"],
                    "result": {
                        "id": "mod:plain_token",
                        "components": { "minecraft:dye": "purple" }
                    }
                }),
            ),
        ];
        let recipes = Recipes::from_sources(
            &std::env::temp_dir(),
            &items,
            &PackOverlay::NONE,
            sources,
            &load,
        )
        .unwrap();

        let red = 14;
        let yellow = 4;
        let orange = 1;
        let purple = 10;
        // Vanilla loop nesting (see `dye_color_mix`): outer loop is `a` (red):
        // (crimson_first, amber_first) has dye removed, so (crimson_first,
        // amber_second) wins before (crimson_second, amber_first).
        assert_eq!(recipes.dye_color_mix(&lc, red, yellow), Some(orange));
        // Outer loop is `a` (yellow): (amber_first, crimson_first) has dye removed, so
        // (amber_first, crimson_second) wins with the result's patched `minecraft:dye` component.
        assert_eq!(recipes.dye_color_mix(&lc, yellow, red), Some(purple));
    }

    #[test]
    fn dye_recipe_reads_stack_dye_component() {
        let load = horizon_world::native_load_context::LoadContext::new(
            horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
            Arc::new(horizon_world::native_load_context::LoadInputs::new(
                Default::default(),
                Default::default(),
            )),
            [],
        );
        let lc = load.loop_context(horizon_world::native_load_context::LoopSide::Server, []);

        let mut item_map: HashMap<Arc<str>, crate::items::ItemInfo> = HashMap::new();
        item_map.insert(
            Arc::from("minecraft:red_dye"),
            crate::items::ItemInfo {
                id: Arc::from("minecraft:red_dye"),
                max_stack: 64,
                dye: Some("red".to_owned()),
                ..Default::default()
            },
        );
        item_map.insert(
            Arc::from("minecraft:stone"),
            crate::items::ItemInfo {
                id: Arc::from("minecraft:stone"),
                max_stack: 64,
                ..Default::default()
            },
        );
        item_map.insert(
            Arc::from("minecraft:leather_helmet"),
            crate::items::ItemInfo {
                id: Arc::from("minecraft:leather_helmet"),
                max_stack: 1,
                ..Default::default()
            },
        );

        let mut items = Items::for_tests(HashMap::new());
        items.items = Arc::new(item_map);
        let sources = vec![(
            "minecraft:armor_dye".to_owned(),
            serde_json::json!({
                "type": "minecraft:crafting_dye",
                "target": "minecraft:leather_helmet",
                "dye": ["minecraft:red_dye", "minecraft:stone"],
                "result": { "id": "minecraft:leather_helmet" }
            }),
        )];
        let recipes = Recipes::from_sources(
            &std::env::temp_dir(),
            &items,
            &PackOverlay::NONE,
            sources,
            &load,
        )
        .unwrap();

        let helmet = ItemStack::new("minecraft:leather_helmet", 1);

        // Plain stone has no dye component -> does not match.
        let plain_stone = ItemStack::new("minecraft:stone", 1);
        assert!(
            recipes
                .craft(
                    &lc,
                    &[Some(helmet.clone()), Some(plain_stone), None, None],
                    2
                )
                .is_none()
        );

        // Custom stack carrying `minecraft:dye = red` -> matches and dyes red.
        let mut red_stone = ItemStack::new("minecraft:stone", 1);
        red_stone
            .data_mut()
            .set_other("minecraft:dye", Some(Tag::String("red".into())));
        let dyed_red = recipes
            .craft(&lc, &[Some(helmet.clone()), Some(red_stone), None, None], 2)
            .expect("custom stack with minecraft:dye component should dye armor");
        // Independent vanilla `DyeColor` texture diffuse colours: red, blue.
        assert_eq!(dyed_red.data().and_then(|d| d.dyed_color), Some(0xB02E26));

        // Dye item with `minecraft:dye` overridden to blue -> dyes blue, not red.
        let mut blue_override = ItemStack::new("minecraft:red_dye", 1);
        blue_override
            .data_mut()
            .set_other("minecraft:dye", Some(Tag::String("blue".into())));
        let dyed_blue = recipes
            .craft(
                &lc,
                &[Some(helmet.clone()), Some(blue_override), None, None],
                2,
            )
            .expect("overridden dye component should dye armor");
        assert_eq!(dyed_blue.data().and_then(|d| d.dyed_color), Some(0x3C44AA));

        // Dye item with `!minecraft:dye` removed -> does not match.
        let mut stripped_dye = ItemStack::new("minecraft:red_dye", 1);
        stripped_dye
            .data_mut()
            .set_other("!minecraft:dye", Some(Tag::Compound(Default::default())));
        assert!(
            recipes
                .craft(&lc, &[Some(helmet), Some(stripped_dye), None, None], 2)
                .is_none()
        );
    }
}
