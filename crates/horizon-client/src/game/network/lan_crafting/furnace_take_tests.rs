//! `FurnaceResultSlot.checkTakeAchievements` on the server path: a single-player window's
//! clicks are a guest's, so what a take awards lands on the server's copy of the player.

use super::*;
use horizon_client::{
    containers::{Furnace, FurnaceKind},
    lan::menu::Menu as HubMenu,
};

const FURNACE: (i32, i32, i32) = (4, 70, 4);
const WINDOW: i32 = 5;
const RECIPE: &str = "minecraft:iron_ingot_from_smelting_raw_iron";

/// Taking two smelted iron ingots counts them as Times Crafted (`ItemStack.onCraftedBy`) and
/// teaches the recipe that made them (`awardUsedRecipesAndPopExperience` -> `awardRecipes`).
#[test]
#[ignore = "daily"]
fn a_guest_furnace_take_counts_the_item_crafted_and_learns_the_recipe() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let _rx = crate::game::lan::world_spawn_sync_tests::host_for(&mut game);
    game.world.block_entities.insert(
        FURNACE,
        BlockEntity::Furnace(Furnace {
            kind: FurnaceKind::Furnace,
            items: [None, None, Some(ItemStack::new("minecraft:iron_ingot", 2))],
            lit_remaining: 0,
            lit_total: 0,
            cooking_timer: 0,
            cooking_total: 200,
            speed: 1.0,
            recipes_used: [(RECIPE.to_owned(), 2)].into_iter().collect(),
        }),
    );
    let host = game.lan.as_mut().expect("a LAN host");
    let kind = host
        .hub
        .registry_id("minecraft:menu", "minecraft:furnace")
        .expect("the furnace menu");
    let conn = host.hub.guests[0].conn;
    host.hub.guests.update(0, |guest| {
        guest.menu = Some(HubMenu {
            window: WINDOW,
            kind,
            registry_id: "minecraft:furnace".into(),
            pos: Some(FURNACE),
            slots: Slots::Block(FURNACE),
            size: 3,
            state: 0,
            sent: vec![None; 39],
            drag: None,
            sent_data: Vec::new(),
            hidden: Vec::new(),
            mod_type: None,
            craft: None,
            links: Vec::new(),
            asks_still_valid: false,
            block_entity_generation: None,
        });
    });
    assert!(
        !host.hub.guests[0].recipe_book.knows(RECIPE),
        "a new player does not know the recipe yet"
    );
    assert!(game.lan_machine_click(
        conn,
        &play::ContainerClick {
            container: WINDOW,
            state: 0,
            slot: 2,
            button: 0,
            input: 0,
            changed: vec![],
            carried: None,
        },
    ));
    let host = game.lan.as_ref().expect("the host back");
    assert_eq!(
        host.play
            .get(&conn)
            .expect("the guest")
            .stats
            .get("crafted", "minecraft:iron_ingot"),
        2,
        "the taken ingots count as crafted"
    );
    assert!(
        host.hub.guests[0].recipe_book.knows(RECIPE),
        "the take teaches the recipe that smelted them"
    );
    assert!(
        matches!(
            game.world.block_entities.get(&FURNACE),
            Some(BlockEntity::Furnace(f)) if f.recipes_used.is_empty()
        ),
        "the furnace forgets what it paid for"
    );
}
