//! A mod presses the vanilla gameplay mappings (`set_mapping_down`, `click_mapping`) on a server's
//! client: the client tick's key step acts on them with its checks and sends the packets the
//! player's own keys send.
use super::super::super::Screen;
use super::*;
use mod_api::prelude::ClientInputClientHost;
use mod_api::{ClientHost, InteractionKeyMappingTriggeredEvent, MappingError};

#[path = "input_burst_tests.rs"]
mod input_burst_tests;

/// The packets the client sends, and the hands the interaction hook hears.
struct Heard {
    packets: Arc<Mutex<Vec<String>>>,
    triggered: Arc<Mutex<Vec<Hand>>>,
    click_in_callback: Arc<std::sync::atomic::AtomicBool>,
}
#[mod_api::__subscriptions]
impl Hooks for Heard {
    fn client_packet_send(
        &self,
        _: &dyn ClientHost,
        e: &mut mod_api::ClientPacketSendEvent<'_>,
    ) -> Flow {
        self.packets.lock().unwrap().push(e.packet.id.to_string());
        Flow::Continue
    }
    fn interaction_key_mapping_triggered(
        &self,
        host: &mut dyn ClientHost,
        e: &mut InteractionKeyMappingTriggeredEvent,
    ) -> Flow {
        self.triggered.lock().unwrap().push(e.hand);
        if self
            .click_in_callback
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            host.click_mapping("key.attack").unwrap();
        }
        Flow::Continue
    }
}

/// A survival player on a server's client, playing with nothing open, the tick's first packets
/// (the held slot) sent: `test` gets the game, the packets sent since and the hands triggered.
fn with_pressing_game(test: impl FnOnce(&mut Game<'_>, &Mutex<Vec<String>>, &Mutex<Vec<Hand>>)) {
    with_callback_game(false, test);
}
fn with_callback_game(
    click: bool,
    test: impl FnOnce(&mut Game<'_>, &Mutex<Vec<String>>, &Mutex<Vec<Hand>>),
) {
    let packets = Arc::new(Mutex::new(Vec::new()));
    let triggered = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "presses",
        Box::new(Heard {
            packets: packets.clone(),
            triggered: triggered.clone(),
            click_in_callback: Arc::new(std::sync::atomic::AtomicBool::new(click)),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_interaction_game(true, |game| {
            let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
            game.set_mode_id(0);
            game.title = None;
            game.screen = Screen::Playing;
            game.remote.as_mut().unwrap().loaded_sent = true;
            game.remote_handle_input();
            packets.lock().unwrap().clear();
            test(game, &packets, &triggered);
        })
    });
}

/// What was sent since the last call.
fn sent(packets: &Mutex<Vec<String>>) -> Vec<String> {
    std::mem::take(&mut *packets.lock().unwrap())
}

fn stone_under_the_crosshair(game: &mut Game<'_>) {
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    game.world.set(0, 64, 0, stone).unwrap();
    game.forced_hit = Some(hit());
}

/// Holding use with a bow drawn starts one use and repeats nothing while the bow is in use;
/// letting go releases it, as letting go of the key does.
#[test]
#[ignore = "daily"]
fn holding_use_draws_a_bow_once_and_letting_go_releases_it() {
    with_pressing_game(|game, packets, triggered| {
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:bow", 1));
        game.inventory[9] = Some(ItemStack::new("minecraft:arrow", 64));
        let sequence = game.remote.as_ref().unwrap().sequence;
        assert_eq!(game.set_mapping_down("key.use", true), Ok(()));
        assert!(game.right);
        assert_eq!(
            sent(packets),
            Vec::<String>::new(),
            "nothing before the tick"
        );
        game.remote_handle_input();
        assert_eq!(sent(packets), ["minecraft:use_item"]);
        assert_eq!(game.remote.as_ref().unwrap().sequence - sequence, 1);
        assert!(game.using.is_some());
        assert_eq!(*triggered.lock().unwrap(), [Hand::Main]);
        for _ in 0..5 {
            game.use_delay = 0;
            game.remote_handle_input();
        }
        assert_eq!(
            sent(packets),
            Vec::<String>::new(),
            "no repeat while drawing"
        );
        assert_eq!(game.set_mapping_down("key.use", false), Ok(()));
        assert!(!game.right);
        game.remote_handle_input();
        assert_eq!(sent(packets), ["minecraft:player_action"]);
        assert!(game.using.is_none());
        assert_eq!(*triggered.lock().unwrap(), [Hand::Main]);
    });
}

/// A click on a block in reach starts the break with a prediction sequence, then the punch; with
/// the key not held, the same tick's `continueAttack(false)` stops it, as a tap between two ticks
/// does. Held, the break goes on, punching each tick, and the release stops it.
#[test]
#[ignore = "daily"]
fn clicking_attack_on_a_block_starts_the_break_and_punches() {
    with_pressing_game(|game, packets, triggered| {
        stone_under_the_crosshair(game);
        let sequence = game.remote.as_ref().unwrap().sequence;
        assert_eq!(game.click_mapping("key.attack"), Ok(()));
        game.remote_handle_input();
        assert_eq!(
            sent(packets),
            [
                "minecraft:player_action",
                "minecraft:punch",
                "minecraft:player_action"
            ]
        );
        assert_eq!(game.remote.as_ref().unwrap().sequence - sequence, 1);
        assert_eq!(*triggered.lock().unwrap(), [Hand::Main]);

        let sequence = game.remote.as_ref().unwrap().sequence;
        assert_eq!(game.set_mapping_down("key.attack", true), Ok(()));
        assert_eq!(game.click_mapping("key.attack"), Ok(()));
        game.remote_handle_input();
        // The same tick's `continueAttack(true)` digs on and punches again, as a held press does.
        assert_eq!(
            sent(packets),
            [
                "minecraft:player_action",
                "minecraft:punch",
                "minecraft:punch"
            ]
        );
        assert_eq!(game.remote.as_ref().unwrap().sequence - sequence, 1);
        game.remote_handle_input();
        assert_eq!(sent(packets), ["minecraft:punch"], "the held key digs on");
        assert_eq!(game.set_mapping_down("key.attack", false), Ok(()));
        game.remote_handle_input();
        assert_eq!(sent(packets), ["minecraft:player_action"]);
    });
}

/// A click on nothing punches and sets the miss cooldown (not in creative); a second click inside
/// it does nothing.
#[test]
#[ignore = "daily"]
fn clicking_attack_on_nothing_punches_and_waits_out_the_miss_cooldown() {
    with_pressing_game(|game, packets, _| {
        game.forced_hit = None;
        assert_eq!(game.set_mapping_down("key.attack", true), Ok(()));
        assert_eq!(game.click_mapping("key.attack"), Ok(()));
        game.remote_handle_input();
        assert_eq!(sent(packets), ["minecraft:punch"]);
        // 10, less the tick's own count down after `handleKeybinds`.
        assert_eq!(game.hand_input.clicks.miss_time, 9);
        assert_eq!(game.click_mapping("key.attack"), Ok(()));
        game.remote_handle_input();
        assert_eq!(sent(packets), Vec::<String>::new(), "inside the cooldown");
        assert_eq!(game.hand_input.clicks.miss_time, 8);

        game.hand_input.clicks.miss_time = 0;
        game.set_mode_id(1);
        assert_eq!(game.click_mapping("key.attack"), Ok(()));
        game.remote_handle_input();
        assert_eq!(sent(packets), ["minecraft:punch"]);
        assert_eq!(
            game.hand_input.clicks.miss_time, 0,
            "no cooldown in creative"
        );
    });
}

/// Behind a screen a click is dropped and a press holds nothing, and a click queued before the
/// screen opened is not acted on.
#[test]
#[ignore = "daily"]
fn a_screen_drops_the_clicks_and_holds_nothing() {
    with_pressing_game(|game, packets, triggered| {
        stone_under_the_crosshair(game);
        game.screen = Screen::Inventory;
        assert_eq!(game.click_mapping("key.attack"), Ok(()));
        assert_eq!(game.set_mapping_down("key.attack", true), Ok(()));
        assert!(!game.left);
        game.remote_handle_input();
        game.screen = Screen::Playing;
        game.remote_handle_input();
        assert_eq!(sent(packets), Vec::<String>::new());

        assert_eq!(game.click_mapping("key.attack"), Ok(()));
        game.screen = Screen::Inventory;
        game.remote_handle_input();
        game.screen = Screen::Playing;
        game.remote_handle_input();
        assert_eq!(sent(packets), Vec::<String>::new());
        assert_eq!(*triggered.lock().unwrap(), Vec::<Hand>::new());
    });
}

/// On a server's client the screen-open tick keeps `missTime` at 10000
/// (`Minecraft.tick`: `gui.screen() != null`), so a screen-close grab's
/// first attack does nothing until the button is released and
/// `continueAttack` clears it.
#[test]
#[ignore = "daily"]
fn a_screen_close_grab_on_a_remote_client_blocks_the_first_attack() {
    with_pressing_game(|game, packets, _| {
        game.forced_hit = None;
        game.screen = Screen::Paused;
        game.remote_handle_input();
        assert_eq!(game.hand_input.clicks.miss_time, 10000);
        // The screen closes and grabs the mouse, as `Gui.setScreen(null)` does.
        game.screen = Screen::Playing;
        game.capture(true);
        assert_eq!(game.set_mapping_down("key.attack", true), Ok(()));
        assert_eq!(game.click_mapping("key.attack"), Ok(()));
        game.remote_handle_input();
        assert_eq!(sent(packets), Vec::<String>::new(), "startAttack blocked");
        assert!(game.hand_input.clicks.miss_time > 0);
        assert_eq!(game.set_mapping_down("key.attack", false), Ok(()));
        game.remote_handle_input();
        assert_eq!(game.hand_input.clicks.miss_time, 0, "cleared on release");
    });
}

#[test]
#[ignore = "daily"]
fn queued_drop_uses_the_last_source_and_highest_physical_slot() {
    use winit::keyboard::KeyCode;
    with_pressing_game(|game, packets, _| {
        game.inventory[6] = Some(ItemStack::new("minecraft:stone", 1));
        game.key_pressed(KeyCode::Digit7, KeyCode::Digit7).unwrap();
        assert_eq!(game.click_mapping("key.hotbar.2"), Ok(()));
        game.key_pressed(KeyCode::Digit3, KeyCode::Digit3).unwrap();
        game.key_pressed(KeyCode::KeyQ, KeyCode::KeyQ).unwrap();
        game.remote_handle_input();
        assert_eq!(game.selected, 6);
        assert!(game.inventory[6].is_none());
        assert!(
            sent(packets)
                .iter()
                .any(|id| id == "minecraft:player_action")
        );
    });
}

/// A hotbar click selects its slot on the next tick, through the host as a mod calls it; the names
/// are refused as the contract lists, and nothing is pressed with no player in a world.
#[test]
#[ignore = "daily"]
fn the_host_presses_by_name_and_refuses_the_others() {
    with_pressing_game(|game, packets, _| {
        assert_eq!(
            ClientInputClientHost::click_mapping(game, "key.hotbar.3"),
            Ok(())
        );
        game.remote_handle_input();
        assert_eq!(game.selected, 2);
        assert_eq!(sent(packets), Vec::<String>::new());
        // `MultiPlayerGameMode.tick` tells the server first thing in the next tick.
        game.remote_handle_input();
        assert_eq!(sent(packets), ["minecraft:set_carried_item"]);
        // A mod's clicks keep their order (the last one wins), where the keyboard's go 0..9.
        for key in ["key.hotbar.7", "key.hotbar.2"] {
            assert_eq!(ClientInputClientHost::click_mapping(game, key), Ok(()));
        }
        game.remote_handle_input();
        assert_eq!(game.selected, 1);
        assert_eq!(
            ClientInputClientHost::click_mapping(game, "key.screenshot"),
            Err(MappingError::NotGameplay {
                key: "key.screenshot".into()
            })
        );
        assert_eq!(
            ClientInputClientHost::set_mapping_down(game, "nope", true),
            Err(MappingError::Unknown { key: "nope".into() })
        );
        game.player = None;
        assert_eq!(
            ClientInputClientHost::set_mapping_down(game, "key.forward", true),
            Err(MappingError::NoWorld)
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_callback_click_survives_until_the_next_tick() {
    with_callback_game(true, |game, _, triggered| {
        stone_under_the_crosshair(game);
        game.click_mapping("key.attack").unwrap();
        game.remote_handle_input();
        assert_eq!(triggered.lock().unwrap().len(), 1);
        // The callback's second click is not processed recursively in this tick.
        game.remote_handle_input();
        assert_eq!(triggered.lock().unwrap().len(), 2);
        game.remote_handle_input();
        assert_eq!(triggered.lock().unwrap().len(), 2);
    });
}

/// #18734: a debug modifier held on a mouse button whose release the screen
/// takes is let go as the screen opens (`Gui.setScreen` -> `KeyMapping.releaseAll`).
#[test]
#[ignore = "daily"]
fn opening_a_screen_lets_go_of_the_debug_modifier() {
    with_pressing_game(|game, _, _| {
        game.settings.keys.set("key.debug.modifier", "key.mouse.4");
        game.debug_keys
            .mouse_button(&game.settings.keys, "key.mouse.4", true);
        assert!(game.debug_keys.modifier_down);
        game.was_playing = true;
        game.screen = Screen::Inventory;
        game.build_screen();
        game.track_toggle_screens();
        assert!(!game.debug_keys.modifier_down);
    });
}

#[test]
#[ignore = "daily"]
fn opening_a_screen_releases_mod_holds() {
    with_pressing_game(|game, _, _| {
        game.set_mapping_down("key.forward", true).unwrap();
        game.set_mapping_down("key.attack", true).unwrap();
        assert!(game.left);
        game.was_playing = true;
        game.screen = Screen::Inventory;
        game.build_screen();
        game.track_toggle_screens();
        assert!(!game.left);
        assert!(!game.keys.held_by(
            &winit::keyboard::KeyCode::KeyW,
            horizon_client::held::Source::Mod
        ));
    });
}

/// `Gui.handleKeybinds` opens the chat screen from key.chat (T) and key.command (`/`) only: no
/// vanilla `KeyMapping` defaults to Enter, and a key with no mapping reaches the client unchanged,
/// so Enter in play must leave the world as it is (#20879).
#[test]
#[ignore = "daily"]
fn enter_opens_no_chat_where_t_opens_the_message_chat() {
    with_pressing_game(|game, _packets, _triggered| {
        game.key_pressed(
            winit::keyboard::KeyCode::Enter,
            winit::keyboard::KeyCode::Enter,
        )
        .unwrap();
        assert_eq!(game.screen, Screen::Playing, "Enter opened a screen");
        assert!(game.ui.chat_screen.is_none(), "Enter opened the chat");
        game.key_pressed(
            winit::keyboard::KeyCode::KeyT,
            winit::keyboard::KeyCode::KeyT,
        )
        .unwrap();
        assert_eq!(game.screen, Screen::Chat, "T opens the message chat");
        let chat = game.ui.chat_screen.as_ref().unwrap();
        assert_eq!(chat.input.value, "", "T opens an empty message");
    });
}
