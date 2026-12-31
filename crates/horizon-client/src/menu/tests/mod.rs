use super::*;
use crate::crafting::{Ingredient, Recipe, Template};
use horizon_world::loot::PackOverlay;
use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs};

pub(crate) fn stack(item: &str, count: u32) -> Option<ItemStack> {
    Some(ItemStack::new_arc(
        format!("minecraft:{item}").into(),
        count,
    ))
}

/// An item tab's ItemPickerMenu: the 45 display slots show `shown`.
fn with_picker(shown: &str, test: impl FnOnce(&Env, &mut Menu)) {
    with_bare_menu(Kind::ItemPicker, |env, menu| {
        assert_eq!(menu.slot_count(), 54);
        for i in 0..45 {
            menu.set_slot(env, i, stack(shown, 1));
        }
        test(env, menu);
    });
}

/// A menu reads a stack's own `MAX_STACK_SIZE`: a removed component is
/// vanilla's default of one, so two cannot merge into one slot.
#[test]
fn a_removed_max_stack_size_leaves_one_per_slot() {
    with_bare_menu(Kind::Inventory, |env, menu| {
        let removed = || {
            Some(horizon_core::nbt::Tag::compound(Vec::<(
                &str,
                horizon_core::nbt::Tag,
            )>::new()))
        };
        let mut stone = stack("stone", 1).unwrap();
        stone
            .data_mut()
            .set_other("!minecraft:max_stack_size", removed());
        menu.set_slot(env, 9, Some(stone.clone()));
        menu.carried = Some(stone);
        menu.click(env, 9, 0, Input::Pickup).unwrap();
        // Vanilla leaves both stacks at one; the item's default of 64 no
        // longer lets the click merge them.
        assert_eq!(menu.slot(9).map(|s| s.count), Some(1));
        assert_eq!(menu.carried.as_ref().map(|s| s.count), Some(1));
    });
}

/// The game's prepared data: `HORIZON_TEST_RESOURCES`, else
/// `.local/horizon-client` in the checkout.
pub(crate) fn resource_root() -> std::path::PathBuf {
    std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        })
}

/// The game's prepared data, panicking naming `required` when it is absent.
pub(crate) fn mandatory_resource_root(required: &str) -> std::path::PathBuf {
    let root = resource_root();
    let missing = root.join(required);
    assert!(
        missing.exists(),
        "prepared test resources missing: {} (set HORIZON_TEST_RESOURCES or \
         prepare the client resources in this checkout)",
        missing.display()
    );
    root
}

struct MenuData {
    items: Items,
    recipes: Recipes,
    brewing: Brewing,
    banners: Banners,
    station_recipes: crate::stations::StationRecipes,
    enchantments: crate::enchant::Enchantments,
    names: crate::creative::Names,
}

impl MenuData {
    fn new(items: Items, recipes: Recipes, brewing: Brewing) -> Self {
        Self {
            items,
            recipes,
            brewing,
            banners: Banners::default(),
            station_recipes: Default::default(),
            enchantments: Default::default(),
            names: Default::default(),
        }
    }

    fn with_recipes(items: Items, recipes: Recipes) -> Self {
        let brewing = Brewing::load(std::path::Path::new(""), &items, &PackOverlay::NONE);
        Self::new(items, recipes, brewing)
    }

    fn temporary(root: &std::path::Path) -> Self {
        std::fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
        let mut items = Items::for_tests(Default::default());
        // Shulker boxes as a load marks them: no container item takes one.
        for id in ["minecraft:shulker_box", "minecraft:red_shulker_box"] {
            std::sync::Arc::make_mut(&mut items.items).insert(
                id.into(),
                crate::items::ItemInfo {
                    max_stack: 1,
                    places_shulker_box: true,
                    ..Default::default()
                },
            );
        }
        let recipes = Recipes::load(
            root,
            &items,
            &PackOverlay::NONE,
            &crate::test_resources::server_load(),
        )
        .unwrap();
        let brewing = Brewing::load(root, &items, &PackOverlay::NONE);
        let _ = std::fs::remove_dir_all(root);
        Self::new(items, recipes, brewing)
    }

    fn env<'a>(&'a self, loop_context: &'a LoopContext) -> Env<'a> {
        Env {
            crafting_remainder: None,
            player: None,
            player_entity_id: None,
            loop_context,
            items: &self.items,
            recipes: &self.recipes,
            brewing: &self.brewing,
            banners: &self.banners,
            station_recipes: &self.station_recipes,
            stonecutting: None,
            enchantments: &self.enchantments,
            names: &self.names,
            trade: None,
            maps: None,
            limited_crafting: false,
            can_equip: None,
            known_recipes: None,
            slot_rules: None,
            item_names: None,
        }
    }
}

/// A menu over a bare test environment with no vanilla data.
pub(crate) fn with_bare_menu(kind: Kind, test: impl FnOnce(&Env, &mut Menu)) {
    bare_env(|env| {
        let mut menu = Menu::new(kind);
        menu.creative = true;
        test(env, &mut menu);
    });
}

/// A menu over the game's prepared data (`mandatory_resource_root`).
pub(crate) fn with_menu(kind: Kind, test: impl FnOnce(&Env, &mut Menu)) {
    let root = mandatory_resource_root("items.json");
    let defaults = horizon_world::item_defaults::read(&root).unwrap_or_else(|e| {
        panic!(
            "prepared item defaults missing at {}: {e}",
            root.join("items.json").display()
        )
    });
    let items = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
    let recipes = Recipes::load(
        &root,
        &items,
        &PackOverlay::NONE,
        &crate::test_resources::server_load(),
    )
    .unwrap();
    let brewing = Brewing::load(&root, &items, &PackOverlay::NONE);
    let banners = Banners::load(&root, &defaults);
    let station_recipes = crate::stations::StationRecipes::load(
        &root,
        &items,
        &PackOverlay::NONE,
        &crate::test_resources::server_load(),
    );
    let data = MenuData {
        items,
        recipes,
        brewing,
        banners,
        station_recipes,
        enchantments: Default::default(),
        names: Default::default(),
    };
    let loop_context = crate::test_resources::loop_context(LoopSide::Server);
    let env = data.env(&loop_context);
    let mut menu = Menu::new(kind);
    menu.creative = true;
    test(&env, &mut menu);
}

#[path = "remainder_tests.rs"]
mod remainder;

/// A test `Env` with no vanilla data: the anvil's and grindstone's own
/// results don't matter where the mods answer.
pub(crate) fn bare_env(test: impl FnOnce(&Env)) {
    bare_env_in(&crate::test_resources::loop_context(LoopSide::Server), test)
}

pub(super) fn bare_env_in(loop_context: &LoopContext, test: impl FnOnce(&Env)) {
    static RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let run = RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("horizon-bare-{}-{run}", std::process::id()));
    let data = MenuData::temporary(&root);
    let rules = ContextRules(loop_context);
    test(&Env {
        player: Some(7),
        player_entity_id: Some(41),
        slot_rules: Some(&rules),
        ..data.env(loop_context)
    });
}

/// The `menu_slot_rules` answers a mod menu `test:rules` gives in the tests: slot 0 takes
/// a stack on a server only, and holds what the `rules_mod` setting says (7 without it).
struct ContextRules<'a>(&'a LoopContext);
impl SlotRules for ContextRules<'_> {
    fn listens(&self, menu: &str) -> bool {
        matches!(menu, "test:rules" | "test:context")
    }
    fn rule(
        &self,
        menu: &str,
        slot: usize,
        _: &ItemStack,
        context: SlotContext<'_>,
        may_place: &mut bool,
        max_stack: &mut u32,
    ) {
        // `test:context` slot 1 takes a stack only for player 7 at its block, beside an
        // empty slot 0.
        if menu == "test:context" && slot == 1 {
            *may_place = context.player == Some(7)
                && context.pos == Some([4, 5, 6])
                && context.slots.len() == 2
                && context.slots[0].is_none();
        }
        if menu == "test:rules" && slot == 0 {
            *may_place = self.0.side() == LoopSide::Server;
            *max_stack = self
                .0
                .setting("rules_mod", "stack")
                .map_or(7, |value| value.parse().unwrap());
        }
    }
}

mod crafted_stat_tests;
mod crafting_take_tests;
mod hook_result_tests;
mod mod_grid_tests;
mod recipe_grid_fit_tests;
mod recipe_hint_tests;
mod stonecutter_server_tests;

#[path = "../dfa_tests.rs"]
mod dfa;

include!("core_tests.rs");
include!("station_tests.rs");
include!("mod_menu_tests.rs");
