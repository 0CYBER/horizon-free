//! `menu_button_click` routing for blockless and block-backed mod menus:
//! - Blockless menus route `clickMenuButtonClick` to `MenuPart::menu_button_click` with `entity: None`.
//! - An optional `pos` on a blockless menu never lends a block entity at that position.
//! - Block-backed menus lend their own `ModBlockEntity` and mutate it alongside `carried`.
//! - Stale cursor writebacks are rejected when the callback closes the open menu.
use crate::game::{Game, native_guest_turn_tests::with_guests};
use horizon_client::{
    containers::{BlockEntity, ModBlockEntity, ModMenuType},
    lan::menu::{Menu as Open, Slots},
};
use mod_api::{
    Hooks, MenuButtonClickEvent, MenuPart, ModEntry, Mods, Registrar, RegistrationContext,
    ServerHost,
};
use std::sync::Mutex;

const BLOCKLESS_MENU: &str = "btn:portable";
const CLOSE_MENU: &str = "btn:closer";
const MAP_MENU: &str = "btn:map";

static RECORDED: Mutex<Vec<(String, Option<[i32; 3]>, i32, bool)>> = Mutex::new(Vec::new());

struct PortableButtons;
#[mod_api::horizon_part]
impl MenuPart for PortableButtons {
    fn menu_button_click(&self, host: &mut dyn ServerHost, event: &mut MenuButtonClickEvent<'_>) {
        RECORDED.lock().unwrap().push((
            event.menu.to_owned(),
            event.context.pos,
            event.context.id,
            event.entity.is_some(),
        ));
        let id = mod_api::Identifier::parse("minecraft:diamond").unwrap();
        if let Some(key) = host.item_key(&id) {
            *event.carried = Some(mod_api::ItemStack::of(key));
        }
    }
}

struct ClosingButtons;
#[mod_api::horizon_part]
impl MenuPart for ClosingButtons {
    fn menu_button_click(&self, host: &mut dyn ServerHost, event: &mut MenuButtonClickEvent<'_>) {
        let id = mod_api::Identifier::parse("minecraft:emerald").unwrap();
        *event.carried = Some(mod_api::ItemStack::of(host.item_key(&id).unwrap()));
        host.close_menu(event.context.player);
    }
}

struct MapButton;
#[mod_api::horizon_part]
impl MenuPart for MapButton {
    fn menu_button_click(&self, host: &mut dyn ServerHost, event: &mut MenuButtonClickEvent<'_>) {
        let item = mod_api::Identifier::parse("minecraft:filled_map").unwrap();
        let mut map = mod_api::ItemStack::of(host.item_key(&item).unwrap());
        let mut patch = mod_api::Compound::new();
        patch.insert(
            "minecraft:map_id".into(),
            mod_api::Tag::Int(event.context.id / 2),
        );
        patch.insert(
            "minecraft:map_post_processing".into(),
            mod_api::Tag::String("lock".into()),
        );
        map.apply_components(&patch).unwrap();
        *event.carried = Some(map);
        if event.context.id % 2 == 1 {
            host.close_menu(event.context.player);
        }
    }
}

struct ButtonMod;
#[mod_api::__subscriptions]
impl Hooks for ButtonMod {
    fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
        registrar.menu_part(BLOCKLESS_MENU, PortableButtons);
        registrar.menu_part(CLOSE_MENU, ClosingButtons);
        registrar.menu_part(MAP_MENU, MapButton);
    }
}

fn open_blockless(game: &mut Game<'_>, menu_id: &'static str, pos: Option<(i32, i32, i32)>) {
    let kind = Box::leak(Box::new(ModMenuType {
        id: menu_id,
        slots: 2,
        data_slots: 0,
        results: vec![],
        inputs: vec![],
        crafting: None,
        links: None,
        player_equipment: false,
    }));
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.menu_generation += 1;
        g.carried = None;
        g.native_menu = vec![None; 2];
        g.menu = Some(Open {
            window: 1,
            kind: 0,
            registry_id: menu_id.into(),
            pos,
            slots: Slots::Native,
            size: 2,
            state: 0,
            sent: vec![],
            drag: None,
            sent_data: vec![],
            hidden: vec![],
            mod_type: Some(kind),
            craft: None,
            links: vec![],
            asks_still_valid: false,
            block_entity_generation: None,
        });
    });
}

#[test]
#[ignore = "daily"]
fn blockless_menu_button_routes_without_borrowing_block_entity_and_rejects_stale_cursor() {
    let mods: Mods = vec![ModEntry::new("btn", Box::new(ButtonMod))].into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            RECORDED.lock().unwrap().clear();

            // Place an unrelated mod block entity at (3, 64, 5).
            let pos = (3, 64, 5);
            let mut block = ModBlockEntity::new("btn:unrelated".into(), Default::default());
            block.data = vec![99];
            game.world
                .block_entities
                .insert(pos, BlockEntity::Mod(Box::new(block)));

            // 1. Blockless menu with no pos.
            open_blockless(game, BLOCKLESS_MENU, None);
            game.lan_station_button(12, 1, 7);
            assert_eq!(
                *RECORDED.lock().unwrap(),
                vec![(BLOCKLESS_MENU.to_owned(), None, 7, false)]
            );
            assert_eq!(
                game.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .carried
                    .as_ref()
                    .map(|s| s.item.as_ref()),
                Some("minecraft:diamond")
            );

            // 2. Blockless menu with optional pos pointing at the unrelated block entity:
            // position alone must NOT lend that block entity.
            RECORDED.lock().unwrap().clear();
            open_blockless(game, BLOCKLESS_MENU, Some(pos));
            game.lan_station_button(12, 1, 8);
            assert_eq!(
                *RECORDED.lock().unwrap(),
                vec![(BLOCKLESS_MENU.to_owned(), Some([3, 64, 5]), 8, false)]
            );
            let BlockEntity::Mod(still) = game.world.block_entities.get(&pos).unwrap() else {
                panic!("expected mod block entity");
            };
            assert_eq!(still.data, vec![99]);

            // 3. Callback closes the menu: stale cursor writeback must be rejected.
            open_blockless(game, CLOSE_MENU, None);
            game.lan_station_button(12, 1, 1);
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert!(guest.menu.is_none(), "callback must close the open menu");
            assert_eq!(
                guest.carried, None,
                "stale cursor writeback must be rejected"
            );

            let id = game.new_map_id(crate::game::maps::MapData::fresh(
                0.0,
                0.0,
                0,
                "minecraft:overworld",
            ));
            let player = game.player(12).unwrap();
            let crafted = |game: &Game<'_>| {
                game.player_stat(player, mod_api::StatType::Crafted, "minecraft:filled_map")
            };
            open_blockless(game, MAP_MENU, None);
            game.lan_station_button(12, 1, id * 2 + 1);
            assert_eq!(crafted(game), Some(0));
            assert_eq!(game.known_last_map_id(), id);
            open_blockless(game, MAP_MENU, None);
            game.lan_station_button(12, 1, id * 2);
            let held = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .carried
                .as_ref()
                .unwrap();
            assert_eq!(held.data().and_then(|d| d.map_id), Some(id + 1));
            assert_eq!(held.data().and_then(|d| d.map_post_processing), None);
            assert_eq!(game.with_map(id + 1, |m| m.locked), Some(true));
            assert_eq!(crafted(game), Some(1));
        });
    });
}
