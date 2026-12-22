use super::*;
static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
struct Worn;
#[mod_api::horizon_part]
impl mod_api::ItemPart for Worn {
    fn crafting_remainder(
        &self,
        _: &dyn mod_api::Host,
        event: &mut mod_api::CraftingRemainderEvent<'_>,
    ) {
        CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *event.remainder = if event.stack.damage() == 0 {
            let mut stack = event.stack.clone();
            stack.set_count(65).unwrap();
            Some(stack)
        } else if event.stack.damage() >= 4 {
            None
        } else {
            let mut stack = event.stack.clone();
            stack.set_count(1).unwrap();
            stack.set_damage(event.stack.damage() + 1);
            Some(stack)
        };
    }
}
struct Empty;
#[mod_api::horizon_part]
impl mod_api::ItemPart for Empty {
    fn crafting_remainder(
        &self,
        _: &dyn mod_api::Host,
        event: &mut mod_api::CraftingRemainderEvent<'_>,
    ) {
        CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *event.remainder = None;
    }
}
struct DefaultPart;
#[mod_api::horizon_part]
impl mod_api::ItemPart for DefaultPart {
    fn inventory_tick(
        &self,
        _: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::InventoryTickEvent<'_>,
    ) {
    }
}
struct RemainderMod;
#[mod_api::__subscriptions]
impl mod_api::Hooks for RemainderMod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let tool = r.item_key("minecraft:wooden_hoe");
        r.item_part(tool, Worn);
        let milk = r.item_key("minecraft:milk_bucket");
        r.item_part(milk, DefaultPart);
        let water = r.item_key("minecraft:water_bucket");
        r.item_part(water, Empty);
    }
}
#[test]
#[ignore = "daily"]
fn crafting_remainder_without_parts_matches_data() {
    let mods: mod_api::Mods = Vec::new().into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            assert!(!mod_api::__private::has_part_hook(
                mod_api::HookId::CraftingRemainder
            ));
            let grid = [
                Some(ItemStack::new("minecraft:milk_bucket", 1)),
                None,
                Some(ItemStack::new("minecraft:stone", 1)),
                None,
            ];
            let remaining =
                game.recipes()
                    .remainders(&game.loop_context, "missing", &grid, 2, &|s| {
                        game.crafting_remainder(s)
                    });
            assert_eq!(
                remaining,
                vec![
                    Some(ItemStack::new("minecraft:bucket", 1)),
                    None,
                    None,
                    None
                ]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn crafting_remainder_part_override_and_default() {
    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("remainder", Box::new(RemainderMod))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            super::super::native_entity_refs::tests::resolve_parts(game).unwrap();
            let mut tool = ItemStack {
                damage: 2,
                ..ItemStack::new("minecraft:wooden_hoe", 1)
            };
            tool.data_mut()
                .set_other("minecraft:max_damage", Some(horizon_core::nbt::Tag::Int(5)));
            tool = game.crafting_remainder(&tool).unwrap();
            assert_eq!((tool.damage, tool.count), (3, 1));
            tool = game.crafting_remainder(&tool).unwrap();
            assert_eq!((tool.damage, tool.count), (4, 1));
            assert!(game.crafting_remainder(&tool).is_none());
            let calls = CALLS.load(std::sync::atomic::Ordering::Relaxed);
            for id in ["minecraft:milk_bucket", "minecraft:lava_bucket"] {
                let remainder = game.crafting_remainder(&ItemStack::new(id, 1)).unwrap();
                assert_eq!((&*remainder.item, remainder.count), ("minecraft:bucket", 1));
            }
            assert_eq!(
                CALLS.load(std::sync::atomic::Ordering::Relaxed),
                calls,
                "items without this subscription call no Part"
            );
            let water = ItemStack::new("minecraft:water_bucket", 1);
            assert!(
                game.crafting_remainder(&water).is_none(),
                "None suppresses the data remainder"
            );
            let bucket = game.item_crafting_remainder(&water).unwrap();
            assert_eq!((&*bucket.item, bucket.count), ("minecraft:bucket", 1));
            assert!(game.item_crafting_remainder(&tool).is_none());
            assert!(
                game.crafting_remainder(&ItemStack::new("minecraft:wooden_hoe", 1))
                    .is_none(),
                "oversized Part output is refused"
            );
            use crate::furnace::FurnaceCooking;
            let fuel = ItemStack {
                damage: 2,
                ..ItemStack::new("minecraft:wooden_hoe", 1)
            };
            let mut furnace = crate::containers::Furnace {
                kind: crate::containers::FurnaceKind::Furnace,
                items: [
                    Some(ItemStack::new("minecraft:iron_ore", 1)),
                    Some(fuel.clone()),
                    None,
                ],
                lit_remaining: 0,
                lit_total: 0,
                cooking_timer: 0,
                cooking_total: 0,
                speed: 1.0,
                recipes_used: Default::default(),
            };
            let mut drops = Vec::new();
            furnace.tick(
                &game.loop_context,
                game.recipes(),
                game.items(),
                game.active_providers(),
                &mut drops,
                &|s| game.crafting_remainder(s),
            );
            let grid = [Some(fuel), None, None, None];
            let crafted =
                game.recipes()
                    .remainders(&game.loop_context, "missing", &grid, 2, &|s| {
                        game.crafting_remainder(s)
                    });
            assert_eq!(furnace.items[1], crafted[0]);
            assert_eq!(
                furnace.items[1].as_ref().map(|s| (s.damage, s.count)),
                Some((3, 1))
            );
            let role = game.options.execution_role;
            game.options.execution_role =
                crate::game::execution_role::ExecutionRole::DedicatedServer;
            let remainder = game.crafting_remainder(grid[0].as_ref().unwrap()).unwrap();
            assert_eq!((remainder.damage, remainder.count), (3, 1));
            game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
            let calls = CALLS.load(std::sync::atomic::Ordering::Relaxed);
            assert!(game.crafting_remainder(grid[0].as_ref().unwrap()).is_none());
            assert_eq!(CALLS.load(std::sync::atomic::Ordering::Relaxed), calls);
            game.options.execution_role = role;
        })
    });
}
