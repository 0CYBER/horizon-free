use super::*;
use mod_api::{
    BlockEntityPart, ClientHost, Hooks, ModEntry, Registrar, RegistrationContext, ScreenDrawV2Event,
    ScreenSlot,
};
use std::sync::Mutex;

const ICON_SPRITE: &str = "gui/sprites/container/slot/helmet";

fn batch_has_sprite_quad(
    batch: &horizon_client::hud::HudBatch,
    rect: horizon_client::hud::Rect,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) -> bool {
    // Each rect_uv emits 2 triangles (6 vertices) with matching UVs and positions.
    batch.vertices.as_chunks::<6>().0.iter().any(|tri| {
        let eps = 1e-4;
        let xs = tri
            .iter()
            .map(|v| v.pos[0])
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            });
        let ys = tri
            .iter()
            .map(|v| v.pos[1])
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            });
        let us = tri
            .iter()
            .map(|v| v.uv[0])
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            });
        let vs = tri
            .iter()
            .map(|v| v.uv[1])
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            });
        (xs.0 - x).abs() < eps
            && (xs.1 - (x + w)).abs() < eps
            && (ys.0 - y).abs() < eps
            && (ys.1 - (y + h)).abs() < eps
            && (us.0 - rect.u0).abs() < eps
            && (us.1 - rect.u1).abs() < eps
            && (vs.0 - rect.v0).abs() < eps
            && (vs.1 - rect.v1).abs() < eps
    })
}

#[test]
#[ignore = "daily"]
fn empty_slot_icon_draws_at_16x16_only_when_slot_is_empty_and_refuses_unknown_sprite() {
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        let rect = *game
            .gui
            .atlas
            .sprites
            .get(ICON_SPRITE)
            .expect("vanilla helmet empty-slot sprite in GUI atlas");

        let key = (i32::MIN, 0, 0);
        game.screen = Screen::Inventory;
        game.container = Some(key);
        let valid_screen = mod_api::Screen {
            width: 176.0,
            height: 166.0,
            slots: vec![Some(ScreenSlot {
                position: [20.0, 24.0],
                no_item_icon: Some("minecraft:container/slot/helmet".into()),
            })],
            inventory_x: 8.0,
            inventory_y: 84.0,
            own_background: true,
            ..Default::default()
        };
        let slot_icons =
            open::resolve_screen_slot_icons_in(&game.gui.atlas.sprites, "demo:menu", &valid_screen)
                .expect("known sprite resolves");
        game.mod_screen = Some(OpenNativeScreen {
            layout_revision: 1,
            key,
            window: 1,
            block_origin: None,
            block: None,
            screen: valid_screen,
            player_equipment: false,
            slot_icons,
            data: Vec::new(),
            extra: None,
        });

        // Empty slot with custom background still draws the 16x16 icon.
        let mut empty_batch = horizon_client::hud::HudBatch::scratch([640, 480]);
        game.draw_slot_item(&mut empty_batch, None, 300, &None, 60.0, 54.0);
        assert!(
            batch_has_sprite_quad(&empty_batch, rect, 60.0, 54.0, 16.0, 16.0),
            "empty slot should draw its no_item_icon at 16x16"
        );

        // Filled slot draws the item instead of the empty-slot icon.
        let stack = Some(ItemStack::new("minecraft:stone", 1));
        let mut filled_batch = horizon_client::hud::HudBatch::scratch([640, 480]);
        game.draw_slot_item(&mut filled_batch, None, 300, &stack, 60.0, 54.0);
        assert!(
            !batch_has_sprite_quad(&filled_batch, rect, 60.0, 54.0, 16.0, 16.0),
            "filled slot must not draw its no_item_icon"
        );

        // Quick-craft preview over an empty slot suppresses the empty-slot icon.
        game.carried = Some(ItemStack::new("minecraft:stone", 2));
        let mut preview_slots = HashMap::new();
        preview_slots.insert(300, Some((1, false)));
        let mut drag = crate::game::DragView {
            slots: preview_slots,
            left: Some(1),
        };
        let mut drag_batch = horizon_client::hud::HudBatch::scratch([640, 480]);
        game.draw_slot_item(&mut drag_batch, Some(&drag), 300, &None, 60.0, 54.0);
        assert!(
            !batch_has_sprite_quad(&drag_batch, rect, 60.0, 54.0, 16.0, 16.0),
            "quick-craft preview must suppress no_item_icon"
        );

        drag.slots.insert(300, Some((0, false)));
        let mut zero = horizon_client::hud::HudBatch::scratch([640, 480]);
        game.draw_slot_item(&mut zero, Some(&drag), 300, &None, 60.0, 54.0);
        assert!(batch_has_sprite_quad(&zero, rect, 60.0, 54.0, 16.0, 16.0));

        // A filled slot hidden as a single-slot drag's only slot draws
        // neither its item nor the empty-slot icon.
        drag.slots.insert(300, None);
        let mut hidden_batch = horizon_client::hud::HudBatch::scratch([640, 480]);
        game.draw_slot_item(
            &mut hidden_batch,
            Some(&drag),
            300,
            &stack,
            60.0,
            54.0,
        );
        assert!(
            !batch_has_sprite_quad(&hidden_batch, rect, 60.0, 54.0, 16.0, 16.0),
            "filled slot hidden by the drag must not draw no_item_icon"
        );

        // Unknown sprite id is refused before drawing.
        let bad_screen = mod_api::Screen {
            slots: vec![Some(ScreenSlot {
                position: [20.0, 24.0],
                no_item_icon: Some("demo:container/slot/does_not_exist".into()),
            })],
            ..Default::default()
        };
        assert!(
            open::resolve_screen_slot_icons_in(&game.gui.atlas.sprites, "demo:menu", &bad_screen)
                .is_none(),
            "unknown no_item_icon must refuse the screen"
        );
    });
}

static SEEN_POSITIONS: Mutex<Vec<(Option<[i32; 3]>, Option<String>)>> = Mutex::new(Vec::new());

struct PosBlock;
#[mod_api::horizon_part]
impl mod_api::BlockPart for PosBlock {}
#[mod_api::horizon_part]
impl BlockEntityPart for PosBlock {
    fn screen_draw_v2(&self, host: &dyn ClientHost, event: &mut ScreenDrawV2Event<'_>) {
        let block_id = event.pos.and_then(|pos| {
            let level = host.level("minecraft:overworld")?;
            let state = level.block_state(host, pos)?;
            host.block_state_string(state)
        });
        SEEN_POSITIONS.lock().unwrap().push((event.pos, block_id));
    }
}

struct PosMod;
#[mod_api::__subscriptions]
impl Hooks for PosMod {
    fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
        let kind = registrar
            .block_entity_type("pos_block")
            .blocks(&["minecraft:stone"])
            .build();
        registrar.block_entity_part(&kind, PosBlock).unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn block_screen_draw_delivers_open_block_position_and_none_for_positionless_menu() {
    SEEN_POSITIONS.lock().unwrap().clear();
    let mods: mod_api::Mods = vec![ModEntry::new("pos_mod", Box::new(PosMod))].into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            // The client host names its shown level only once logged in:
            // connect and enter the overworld as the loopback client tests do.
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "PosProbe").unwrap();
            game.enter_remote_dimension(
                &horizon_protocol::packets::play::SpawnInfo {
                    dimension_type: 0,
                    dimension: "minecraft:overworld".into(),
                    seed: 0,
                    game_type: 1,
                    previous_game_type: None,
                    debug: false,
                    flat: true,
                    last_death: None,
                    portal_cooldown: 0,
                    sea_level: 63,
                },
                false,
                horizon_client::level_loading::Reason::Other,
            );
            game.remote.as_mut().unwrap().logged_in = true;
            let pos = (4, 65, 2);
            game.world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(pos.0, pos.1, pos.2, stone).unwrap();
            game.screen = Screen::Inventory;
            game.container = Some(pos);
            game.mod_screen = Some(OpenNativeScreen {
                layout_revision: 1,
                key: pos,
                block_origin: Some(pos),
                window: 1,
                block: Some("minecraft:stone".into()),
                screen: mod_api::Screen {
                    width: 176.0,
                    height: 166.0,
                    ..Default::default()
                },
                player_equipment: false,
                slot_icons: Vec::new(),
                data: Vec::new(),
                extra: Some(horizon_protocol::menu_extra::Message {
                    window: 1,
                    pos: Some([pos.0, pos.1, pos.2]),
                    data: Vec::new(),
                }),
            });

            let mut batch = horizon_client::hud::HudBatch::scratch([640, 480]);
            assert!(game.draw_native_screen(&mut batch, 20.0, 20.0));

            // Now draw a positionless menu (`extra.pos == None`).
            game.mod_screen.as_mut().unwrap().extra = Some(horizon_protocol::menu_extra::Message {
                window: 1,
                pos: None,
                data: Vec::new(),
            });
            assert!(game.draw_native_screen(&mut batch, 20.0, 20.0));

            // A legacy connection (no menu-extra) for a block with no
            // container of its own keeps its slots under the sentinel key;
            // the stored block origin still delivers the block position.
            let sentinel = (i32::MIN, 0, 0);
            game.container = Some(sentinel);
            let shown = game.mod_screen.as_mut().unwrap();
            shown.key = sentinel;
            shown.extra = None;
            assert!(game.draw_native_screen(&mut batch, 20.0, 20.0));

            let seen = SEEN_POSITIONS.lock().unwrap().clone();
            assert_eq!(
                seen,
                vec![
                    (Some([4, 65, 2]), Some("minecraft:stone".into())),
                    (None, None),
                    (Some([4, 65, 2]), Some("minecraft:stone".into())),
                ]
            );
        });
    });
}
