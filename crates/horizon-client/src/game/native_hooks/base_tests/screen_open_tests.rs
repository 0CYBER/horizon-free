use super::*;
use horizon_client::title::Mode;
use horizon_protocol::packets::play::{self, Clientbound as C, Serverbound as S};
use mod_api::{
    ClientHost, Flow, Hooks, InteractionKeyMappingTriggeredEvent, KeyMappingPreEvent, ModEntry,
    ScreenClosingEvent, ScreenOpeningEvent,
};
use mod_api::{ScreenInitPostEvent, ScreenTarget};
use mod_platform::testing::with_mods;
use std::sync::{Arc, Mutex};

/// A mod that hears `screen_opening` and passes.
struct Passer;
#[mod_api::__subscriptions]
impl Hooks for Passer {
    fn screen_opening(
        &self,
        _host: &dyn ClientHost,
        _event: &mut ScreenOpeningEvent<'_>,
    ) -> Option<ScreenOpening> {
        None
    }
}
/// A mod with no screen hook.
struct Idle;
#[mod_api::__subscriptions]
impl Hooks for Idle {}

/// The creative screen keeps its two tab rows clear: one strip above the window
/// and one below it, each as wide as the window and a tab row deep (vanilla's
/// `CreativeModeInventoryScreen` tab buttons, 28 px outside the 195x136 window).
#[test]
#[ignore = "daily"]
fn the_creative_screen_excludes_its_two_tab_rows() {
    with_mods(Vec::new().into(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.screen = Screen::Creative;
            let batch = HudBatch::scratch([854, 480]);
            let image = game.container_image(&batch);
            let (x, y) = (image.left as f32, image.top as f32);
            let areas = game.screen_own_exclusion(&batch);
            assert_eq!(areas[0], [x, y - 28.0, 195.0, 28.0]);
            assert_eq!(areas[1], [x, y + 136.0, 195.0, 28.0]);
        });
    });
}

struct KeyProbe(Arc<Mutex<Vec<String>>>);
#[mod_api::__subscriptions]
impl Hooks for KeyProbe {
    fn interaction_key_mapping_triggered(
        &self,
        _host: &mut dyn ClientHost,
        event: &mut InteractionKeyMappingTriggeredEvent,
    ) -> Flow {
        self.0
            .lock()
            .unwrap()
            .push(format!("{:?}:{:?}", event.key, event.attempt));
        match event.key {
            InteractionKey::Attack => {
                event.swing_hand = false;
                Flow::Cancel
            }
            InteractionKey::Use => Flow::Cancel,
            _ => Flow::Continue,
        }
    }
}

/// Each key reaches a listener as its own kind; a cancelled attack that clears
/// `swing_hand` reports no swing, a cancelled use keeps its swing, and an
/// uncancelled pick goes on.
#[test]
#[ignore = "daily"]
fn an_interaction_key_reaches_a_mod_as_its_kind_and_can_be_cancelled() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new("keys", Box::new(KeyProbe(log.clone())))].into();
    with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let hand = Hand::Main;
            assert_eq!(
                game.native_interaction(InteractionKey::Attack, hand, InteractionAttempt::Held)
                    .canceled_swing(),
                Some(false)
            );
            assert_eq!(
                game.native_interaction(InteractionKey::Use, hand, InteractionAttempt::Press)
                    .canceled_swing(),
                Some(true)
            );
            assert_eq!(
                game.native_interaction(InteractionKey::PickBlock, hand, InteractionAttempt::Press)
                    .canceled_swing(),
                None
            );
        });
    });
    assert_eq!(take(&log), ["Attack:Held", "Use:Press", "PickBlock:Press"]);
}

struct MappingProbe(Arc<Mutex<Vec<String>>>);
#[mod_api::__subscriptions]
impl Hooks for MappingProbe {
    fn key_mapping_pre(&self, _host: &mut dyn ClientHost, event: &mut KeyMappingPreEvent) -> Flow {
        self.0
            .lock()
            .unwrap()
            .push(format!("{}:{}", event.mapping, event.pressed));
        Flow::Cancel
    }
}

/// Cancels the second press it hears and no other: an allowed down, then a cancelled repeat.
struct CancelSecondPress(Arc<Mutex<usize>>);
#[mod_api::__subscriptions]
impl Hooks for CancelSecondPress {
    fn key_mapping_pre(&self, _host: &mut dyn ClientHost, event: &mut KeyMappingPreEvent) -> Flow {
        let mut heard = self.0.lock().unwrap();
        if event.pressed {
            *heard += 1;
            if *heard == 2 {
                return Flow::Cancel;
            }
        }
        Flow::Continue
    }
}

/// A cancelled repeat keeps the hold an accepted press made, while a cancelled first press
/// is never held, nor are its repeats.
#[test]
#[ignore = "daily"]
fn a_cancelled_repeat_keeps_the_hold_and_a_cancelled_first_press_is_never_held() {
    use winit::keyboard::KeyCode;
    let heard = Arc::new(Mutex::new(0));
    let mods = vec![ModEntry::new(
        "second",
        Box::new(CancelSecondPress(heard.clone())),
    )]
    .into();
    with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.title = None;
            game.screen = Screen::Playing;
            let space = KeyCode::Space;
            // The first down is allowed and held; its repeat is cancelled but the hold stays.
            game.physical_keys.insert(space);
            assert!(!game.key_press_canceled(space, true, false));
            game.physical_keys.insert(space);
            assert!(game.key_press_canceled(space, true, true));
            assert!(game.physical_keys.contains(&space));
            assert!(!game.rejected_keys.contains(&space));
        });
    });
    let mods = vec![ModEntry::new(
        "mapping",
        Box::new(MappingProbe(Arc::new(Mutex::new(Vec::new())))),
    )]
    .into();
    with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.title = None;
            game.screen = Screen::Playing;
            let space = KeyCode::Space;
            // A cancelled first press is not held, and neither is its repeat.
            game.physical_keys.insert(space);
            assert!(game.key_press_canceled(space, true, false));
            assert!(!game.physical_keys.contains(&space));
            game.physical_keys.insert(space);
            assert!(game.key_press_canceled(space, true, true));
            assert!(!game.physical_keys.contains(&space));
            // Its release clears the rejection.
            assert!(!game.key_press_canceled(space, false, false));
            assert!(!game.rejected_keys.contains(&space));
        });
    });
}

/// A cancelled press of a mapping is dropped while playing, and only then asked; the
/// release of the same key is asked too but never canceled, so nothing stays held.
#[test]
#[ignore = "daily"]
fn a_cancelled_mapping_press_is_dropped_and_its_release_is_not() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new(
        "mapping",
        Box::new(MappingProbe(log.clone())),
    )]
    .into();
    with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.title = None;
            game.screen = Screen::Playing;
            assert!(game.key_mapping_canceled(Some("key.keyboard.space"), true));
            assert!(!game.key_mapping_canceled(Some("key.keyboard.space"), false));
            game.screen = Screen::Inventory;
            assert!(!game.key_mapping_canceled(Some("key.keyboard.space"), true));
        });
    });
    assert_eq!(take(&log), ["key.jump:true", "key.jump:false"]);
}

struct Probe {
    log: Arc<Mutex<Vec<String>>>,
    answer: Arc<Mutex<Option<ScreenOpening>>>,
}
#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn screen_opening(
        &self,
        _host: &dyn ClientHost,
        event: &mut ScreenOpeningEvent<'_>,
    ) -> Option<ScreenOpening> {
        self.log
            .lock()
            .unwrap()
            .push(format!("opening {}->{}", event.current.id, event.new.id));
        self.answer.lock().unwrap().clone()
    }
    fn screen_closing(&self, _host: &dyn ClientHost, event: &mut ScreenClosingEvent<'_>) {
        self.log
            .lock()
            .unwrap()
            .push(format!("closing {}", event.screen.id));
    }
}

/// Runs `test` on a client game with one probe mod; the probe's log and answer.
fn run(
    test: impl FnOnce(&mut Game<'_>, &Arc<Mutex<Vec<String>>>, &Arc<Mutex<Option<ScreenOpening>>>),
) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let answer = Arc::new(Mutex::new(None));
    let mods = vec![
        ModEntry::new("passer", Box::new(Passer)),
        ModEntry::new(
            "screens",
            Box::new(Probe {
                log: log.clone(),
                answer: answer.clone(),
            }),
        ),
    ]
    .into();
    with_game_of(mods, |game| test(game, &log, &answer));
}
/// A client game with a player, under `mods`.
fn with_game_of(mods: Arc<[ModEntry]>, test: impl FnOnce(&mut Game<'_>)) {
    with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.execution_role = ExecutionRole::Client;
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            test(game);
        });
    });
}

/// Opening mod settings requires the calling mod, a non-empty settings table,
/// the world or Options, and leaves only the mod's page; closing returns to
/// the world.
#[test]
#[ignore = "daily"]
fn open_mod_settings_opens_only_the_calling_mods_page_and_returns_to_the_world() {
    use horizon_client::mod_list::{Installed, NativePage, NativeSetting, NativeSettingValue};
    use horizon_client::options_ui::{Event, Page};
    use mod_api::content::crash::{ModCall, enter_native_mod};

    with_game_of(Vec::new().into(), |game| {
        let row = |id: &str, settings: bool| Installed {
            id: id.into(),
            title: id.into(),
            description: String::new(),
            problem: None,
            dev: false,
            native: Some(NativePage {
                settings: settings
                    .then(|| NativeSetting {
                        key: "enabled".into(),
                        label: "Enabled".into(),
                        tooltip: None,
                        value: NativeSettingValue::Toggle(true),
                        category: None,
                        show_when: None,
                    })
                    .into_iter()
                    .collect(),
                ..Default::default()
            }),
        };
        game.settings.mods.installed.push(row("demo", true));
        game.settings.mods.installed.push(row("empty", false));

        let other = enter_native_mod(ModCall {
            id: "other",
            hook: "client_tick_post",
            part: None,
        });
        assert!(!game.open_mod_settings("demo"));
        assert_eq!(game.screen, Screen::Playing);
        drop(other);
        assert!(!game.open_mod_settings("empty"));
        assert_eq!(game.screen, Screen::Playing);

        game.set_screen(Screen::Paused);
        assert!(!game.open_mod_settings("demo"));
        assert_eq!(game.screen, Screen::Paused);
        game.set_screen(Screen::Playing);

        let demo = enter_native_mod(ModCall {
            id: "demo",
            hook: "client_tick_post",
            part: None,
        });
        assert!(game.open_mod_settings("demo"));
        assert_eq!(game.screen, Screen::Options);
        assert_eq!(game.ui.options.page(), Page::NativeMod(0));
        let events = game.ui.options.back(&mut game.settings);
        assert!(events.contains(&Event::Close));
        game.handle_option_events(events).unwrap();
        assert_eq!(game.screen, Screen::Playing);
        drop(demo);

        game.set_screen(Screen::Options);
        game.ui.options.show(Page::Main);
        game.panel.recipes_settings_return = Some(Screen::Mod);
        assert!(game.open_mod_settings("demo"));
        assert_eq!(game.screen, Screen::Options);
        assert_eq!(game.ui.options.page(), Page::NativeMod(0));
        assert_eq!(game.panel.recipes_settings_return, Some(Screen::Playing));
        let events = game.ui.options.back(&mut game.settings);
        assert!(events.contains(&Event::Close));
        game.handle_option_events(events).unwrap();
        assert_eq!(game.screen, Screen::Playing);
    });
}

/// Only a mod that listens to `screen_opening` or `screen_closing` makes a screen
/// change a hook call; a mod with neither leaves it a plain assignment, and a mod
/// screen's entry still releases the keys.
#[test]
#[ignore = "daily"]
fn a_mod_with_no_screen_hook_leaves_set_screen_plain() {
    with_game_of(vec![ModEntry::new("idle", Box::new(Idle))].into(), |game| {
        game.keys.insert(KeyCode::KeyW);
        game.set_screen(Screen::Mod);
        assert_eq!(game.screen, Screen::Mod);
        assert!(game.keys.is_empty());
    });
}
fn take(log: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    std::mem::take(&mut *log.lock().unwrap())
}

/// Opening fires once, before the change, and the old screen's closing
/// follows it (`ScreenEvent.Opening`, then `.Closing`): none for the null
/// screen the game plays on, one for each screen it leaves.
#[test]
#[ignore = "daily"]
fn a_new_screen_fires_opening_then_closing_of_the_old_one() {
    run(|game, log, _| {
        game.set_screen(Screen::Inventory);
        assert_eq!(game.screen, Screen::Inventory);
        assert_eq!(take(log), ["opening playing->inventory"]);
        game.set_screen(Screen::Playing);
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(
            take(log),
            ["opening inventory->playing", "closing inventory"]
        );
    });
}

/// Horizon's own screens and a container that shrank close through the hooks too, once each.
#[test]
#[ignore = "daily"]
fn horizon_screens_and_a_shrunken_container_fire_closing() {
    run(|game, log, answer| {
        let wheel = &crate::game::cosmetics::emote_wheel::WHEEL;
        game.open_hud_editor(false);
        take(log);
        game.close_hud_editor();
        game.observe_screen();
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(
            take(log),
            ["opening hud_editor->playing", "closing hud_editor"]
        );

        game.set_screen(Screen::Options);
        take(log);
        game.open_hud_editor(true);
        assert_eq!(
            take(log),
            ["opening options->hud_editor", "closing options"]
        );
        game.close_hud_editor();
        assert_eq!(game.screen, Screen::Options);
        assert_eq!(
            take(log),
            ["opening hud_editor->options", "closing hud_editor"]
        );
        game.set_screen(Screen::Playing);

        game.open_overlay_screen(wheel);
        let id = Screen::Overlay("emote_wheel").id();
        take(log);
        *answer.lock().unwrap() = Some(ScreenOpening::Cancel);
        game.close_overlay();
        assert_eq!(game.screen, Screen::Overlay("emote_wheel"));
        *answer.lock().unwrap() = None;
        take(log);
        game.close_overlay();
        game.observe_screen();
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(
            take(log),
            [format!("opening {id}->playing"), format!("closing {id}")]
        );

        game.set_screen(Screen::Inventory);
        take(log);
        let key = (3, 64, 2);
        game.container = Some(key);
        game.open_container_slots = Some((key, 54));
        game.tick_container_reach();
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(
            take(log),
            ["opening inventory->playing", "closing inventory"]
        );
    });
}

#[test]
#[ignore = "daily"]
fn cancelling_opening_keeps_the_current_screen() {
    run(|game, log, answer| {
        game.set_screen(Screen::Paused);
        take(log);
        *answer.lock().unwrap() = Some(ScreenOpening::Cancel);
        game.set_screen(Screen::Options);
        assert_eq!(game.screen, Screen::Paused);
        assert_eq!(take(log), ["opening paused->options"]);
    });
}

#[test]
#[ignore = "daily"]
fn replacing_opening_opens_the_mods_screen_instead() {
    run(|game, log, answer| {
        game.set_screen(Screen::Paused);
        take(log);
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.set_screen(Screen::Options);
        assert_eq!(game.screen, Screen::Mod);
        // The second mod answered: the screen is its own, not the passer's.
        assert_eq!(game.mod_screen(), Some("screens"));
        assert_eq!(
            game.replaced_screen(),
            Some(mod_api::ScreenIdentity {
                id: "options".into(),
                menu: None,
            })
        );
        // One Opening, for the screen asked for: the replacement does not fire it again.
        assert_eq!(take(log), ["opening paused->options", "closing paused"]);
        *answer.lock().unwrap() = None;
        game.close_mod_screen();
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(game.mod_screen(), None);
        assert_eq!(take(log), ["opening mod->playing", "closing mod"]);
    });
}

/// A replacement records the stock screen it covers, inherits that screen's
/// pause policy, and clears the record when the mod screen closes or a stock
/// screen replaces it.
#[test]
#[ignore = "daily"]
fn replaced_screen_records_the_stock_screen_and_inherits_its_pause() {
    use mod_api::ScreenIdentity;
    run(|game, _log, answer| {
        game.title = None;
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.set_screen(Screen::Paused);
        assert_eq!(game.screen, Screen::Mod);
        assert_eq!(
            game.replaced_screen(),
            Some(ScreenIdentity {
                id: "paused".into(),
                menu: None,
            })
        );
        assert!(game.pauses_game());
        *answer.lock().unwrap() = None;
        game.close_mod_screen();
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(game.replaced_screen(), None);

        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.set_screen(Screen::Inventory);
        assert_eq!(game.screen, Screen::Mod);
        assert_eq!(
            game.replaced_screen(),
            Some(ScreenIdentity {
                id: "inventory".into(),
                menu: None,
            })
        );
        assert!(!game.pauses_game());

        *answer.lock().unwrap() = None;
        game.set_screen(Screen::Options);
        assert_eq!(game.screen, Screen::Options);
        assert_eq!(game.replaced_screen(), None);

        // A mod screen opened over the world that another mod wins records
        // no stock identity.
        game.set_screen(Screen::Playing);
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        assert!(!game.open_mod_screen("other"));
        assert_eq!(game.screen, Screen::Mod);
        assert_eq!(game.mod_screen(), Some("screens"));
        assert_eq!(game.replaced_screen(), None);
        *answer.lock().unwrap() = None;
    });
}

#[test]
#[ignore = "daily"]
fn closing_a_replacement_returns_or_clears_the_carried_stack_as_stock() {
    run(|game, _log, answer| {
        game.title = None;
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.set_screen(Screen::Inventory);
        assert_eq!(game.screen, Screen::Mod);
        game.carried = Some(ItemStack::new("minecraft:stone", 4));
        game.craft_grid[0] = Some(ItemStack::new("minecraft:dirt", 2));
        *answer.lock().unwrap() = None;
        game.close_mod_screen();
        assert_eq!(game.screen, Screen::Playing);
        assert!(game.carried.is_none());
        let stone: u32 = game
            .inventory
            .iter()
            .flatten()
            .filter(|stack| &*stack.item == "minecraft:stone")
            .map(|stack| stack.count)
            .sum();
        assert_eq!(stone, 4);
        let dirt: u32 = game
            .inventory
            .iter()
            .flatten()
            .filter(|stack| &*stack.item == "minecraft:dirt")
            .map(|stack| stack.count)
            .sum();
        assert_eq!(dirt, 2);
        assert_eq!(game.replaced_screen(), None);

        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.set_screen(Screen::Creative);
        assert_eq!(game.screen, Screen::Mod);
        game.carried = Some(ItemStack::new("minecraft:stone", 3));
        *answer.lock().unwrap() = Some(ScreenOpening::Cancel);
        game.close_mod_screen();
        assert_eq!(game.screen, Screen::Mod);
        assert_eq!(game.carried.as_ref().map(|stack| stack.count), Some(3));
        *answer.lock().unwrap() = None;
        game.close_mod_screen();
        assert_eq!(game.screen, Screen::Playing);
        assert!(game.carried.is_none());
        let stone: u32 = game
            .inventory
            .iter()
            .flatten()
            .filter(|stack| &*stack.item == "minecraft:stone")
            .map(|stack| stack.count)
            .sum();
        assert_eq!(stone, 4);
    });
}

#[test]
#[ignore = "daily"]
fn a_replacement_excludes_no_stock_areas() {
    run(|game, _log, answer| {
        let batch = HudBatch::scratch([854, 480]);
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.set_screen(Screen::Inventory);
        assert_eq!(game.screen, Screen::Mod);
        assert!(game.screen_own_exclusion(&batch).is_empty());
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.set_screen(Screen::Creative);
        assert_eq!(game.screen, Screen::Mod);
        assert!(game.screen_own_exclusion(&batch).is_empty());
    });
}

/// Turning the replacement option off keeps the stock screen requested.
#[test]
#[ignore = "daily"]
fn disabling_mod_screen_replacement_falls_back_to_the_stock_screen() {
    run(|game, _log, answer| {
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.settings.file.set(
            "horizonAllowModScreenReplacement",
            horizon_client::options_file::V::Bool(false),
        );
        game.set_screen(Screen::Options);
        assert_eq!(game.screen, Screen::Options);
        assert_eq!(game.mod_screen(), None);
        assert_eq!(game.replaced_screen(), None);
    });
}

/// A title mode is coverable: the mod screen records the covered mode's id,
/// the title stays in that mode underneath, and closing returns to the stock
/// mode even while the answer still says `ModScreen`.
#[test]
#[ignore = "daily"]
fn title_main_page_replacement_records_title_and_close_returns_to_stock() {
    run(|game, _log, answer| {
        let saves = std::env::temp_dir().join("horizon-title-gate-test-no-saves");
        game.title = Some(game.new_title(saves));
        game.settle_title_mode();
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.title.as_mut().unwrap().set_mode(Mode::Select {
            worlds: Vec::new(),
            selected: None,
        });
        game.settle_title_mode();
        assert_eq!(game.screen, Screen::Mod);
        assert_eq!(game.mod_screen(), Some("screens"));
        assert_eq!(
            game.replaced_screen(),
            Some(mod_api::ScreenIdentity {
                id: "title".into(),
                menu: None,
            })
        );
        assert!(matches!(game.title.as_ref().unwrap().mode, Mode::Main));
        // The answer still says `ModScreen`: closing must not cover again.
        game.close_mod_screen();
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(game.mod_screen(), None);
        assert_eq!(game.replaced_screen(), None);
        assert!(matches!(game.title.as_ref().unwrap().mode, Mode::Main));
    });
}

/// Protected title modes are never covered: onboarding falls back to the
/// screen asked for and preempts an up replacement.
#[test]
#[ignore = "daily"]
fn protected_title_modes_fall_back_and_preempt_the_replacement() {
    run(|game, _log, answer| {
        let saves = std::env::temp_dir().join("horizon-title-gate-test-no-saves");
        game.title = Some(game.new_title(saves));
        game.settle_title_mode();
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.title.as_mut().unwrap().set_mode(Mode::Select {
            worlds: Vec::new(),
            selected: None,
        });
        game.settle_title_mode();
        assert_eq!(game.screen, Screen::Mod);
        game.title
            .as_mut()
            .unwrap()
            .set_mode(Mode::Onboarding(horizon_client::title::Onboarding::new()));
        game.settle_title_mode();
        assert!(matches!(
            game.title.as_ref().unwrap().mode,
            Mode::Onboarding(_)
        ));
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(game.mod_screen(), None);
        assert_eq!(game.replaced_screen(), None);
    });
}

/// The replacement option also governs covering a title mode.
#[test]
#[ignore = "daily"]
fn disabling_replacement_also_governs_the_title_main_page() {
    run(|game, _log, answer| {
        let saves = std::env::temp_dir().join("horizon-title-gate-test-no-saves");
        game.title = Some(game.new_title(saves));
        game.settle_title_mode();
        game.settings.file.set(
            "horizonAllowModScreenReplacement",
            horizon_client::options_file::V::Bool(false),
        );
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.title.as_mut().unwrap().set_mode(Mode::Select {
            worlds: Vec::new(),
            selected: None,
        });
        game.settle_title_mode();
        assert_eq!(game.screen, Screen::Playing);
        assert!(matches!(
            game.title.as_ref().unwrap().mode,
            Mode::Select { .. }
        ));
        game.title.as_mut().unwrap().set_mode(Mode::Main);
        game.settle_title_mode();
        assert_eq!(game.screen, Screen::Playing);
        assert!(matches!(game.title.as_ref().unwrap().mode, Mode::Main));
        assert_eq!(game.mod_screen(), None);
        assert_eq!(game.replaced_screen(), None);
    });
}

/// Showing the title with a `ModScreen` answer opens the replacement, and
/// hiding it takes the replacement down with the title.
#[test]
#[ignore = "daily"]
fn showing_the_title_can_open_the_replacement() {
    run(|game, log, answer| {
        let saves = std::env::temp_dir().join("horizon-title-gate-test-no-saves");
        game.title = None;
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.show_title(game.new_title(saves));
        assert_eq!(game.screen, Screen::Mod);
        assert_eq!(
            game.replaced_screen(),
            Some(mod_api::ScreenIdentity {
                id: "title".into(),
                menu: None,
            })
        );
        *answer.lock().unwrap() = None;
        take(log);
        game.hide_title();
        // The replacement is the screen closing, so it reports as `mod`,
        // not as the stock `title` underneath it.
        assert_eq!(take(log), ["opening mod->playing", "closing mod"]);
        assert!(game.title.is_none());
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(game.mod_screen(), None);
        assert_eq!(game.replaced_screen(), None);

        // The option governs showing too, and a protected mode shows stock.
        let saves = std::env::temp_dir().join("horizon-title-gate-test-no-saves");
        game.settings.file.set(
            "horizonAllowModScreenReplacement",
            horizon_client::options_file::V::Bool(false),
        );
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.show_title(game.new_title(saves.clone()));
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(game.mod_screen(), None);
        game.settings.file.set(
            "horizonAllowModScreenReplacement",
            horizon_client::options_file::V::Bool(true),
        );
        game.title = None;
        let mut title = game.new_title(saves);
        title.mode =
            horizon_client::title::Mode::Onboarding(horizon_client::title::Onboarding::new());
        game.show_title(title);
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(game.mod_screen(), None);
        assert_eq!(game.replaced_screen(), None);
    });
}

#[test]
#[ignore = "daily"]
fn the_same_screen_again_fires_nothing() {
    run(|game, log, _| {
        game.set_screen(Screen::Playing);
        assert!(take(log).is_empty());
        game.set_screen(Screen::Inventory);
        take(log);
        game.set_screen(Screen::Inventory);
        assert!(take(log).is_empty());
    });
}

fn observed(id: &'static str, overlay: bool) -> Option<ObservedScreen> {
    Some(ObservedScreen {
        id,
        overlay,
        menu: None,
        title: None,
        rect: [0.0; 4],
        slots: 0,
        mouse: [0.0; 2],
        partial_tick: 0.0,
    })
}

/// An overlay (here a sign editor) is announced as a screen is: Opening
/// when it shows, Opening back to `playing` and Closing when it goes. A
/// `Screen` the observer sees change was announced by `set_screen`, so it
/// is not announced twice.
#[test]
#[ignore = "daily"]
fn an_overlay_fires_opening_then_closing_through_the_observer() {
    run(|game, log, _| {
        game.observe_change(observed("sign_editor", true));
        assert_eq!(take(log), ["opening playing->sign_editor"]);
        game.observe_change(observed("sign_editor", true));
        assert!(take(log).is_empty());
        game.observe_change(None);
        assert_eq!(
            take(log),
            ["opening sign_editor->playing", "closing sign_editor"]
        );
        game.observe_change(observed("inventory", false));
        game.observe_change(None);
        assert!(take(log).is_empty());
        game.observe_change(observed("inventory", false));
        game.observe_change(observed("sign_editor", true));
        assert_eq!(take(log), ["opening playing->sign_editor"]);
    });
}

/// An overlay opens through `open_screen_overlay`: Opening fires before it is
/// set, once, and the frame's observer does not announce it again.
#[test]
#[ignore = "daily"]
fn an_overlay_fires_opening_before_it_opens() {
    run(|game, log, _| {
        game.open_sign_editor((0, 64, 0), true);
        assert!(game.sign_edit.is_some());
        assert_eq!(take(log), ["opening playing->sign_editor"]);
        game.observe_screen();
        assert!(take(log).is_empty());
    });
}

/// A title screen asked for through `Title::set_mode` opens once the game
/// fired `screen_opening` (then `screen_closing` for the one it leaves),
/// and `Cancel` keeps the title screen shown.
#[test]
#[ignore = "daily"]
fn a_title_screen_opens_through_screen_opening() {
    run(|game, log, answer| {
        // No saves: Singleplayer opens Create New World.
        let saves = std::env::temp_dir().join("horizon-title-gate-test-no-saves");
        game.title = Some(game.new_title(saves));
        game.settle_title_mode();
        assert!(game.title.as_ref().unwrap().gated);
        *answer.lock().unwrap() = Some(ScreenOpening::Cancel);
        game.title.as_mut().unwrap().enter_singleplayer();
        assert!(matches!(game.title.as_ref().unwrap().mode, Mode::Main));
        game.settle_title_mode();
        assert!(matches!(game.title.as_ref().unwrap().mode, Mode::Main));
        assert_eq!(take(log), ["opening title->world_create"]);
        *answer.lock().unwrap() = None;
        game.title.as_mut().unwrap().enter_singleplayer();
        game.settle_title_mode();
        assert!(matches!(
            game.title.as_ref().unwrap().mode,
            Mode::Create { .. }
        ));
        assert_eq!(take(log), ["opening title->world_create", "closing title"]);
        game.settle_title_mode();
        assert!(take(log).is_empty());
    });
}

/// The title appearing (a world closed) and going (a world opened) fires
/// `screen_opening`, then `screen_closing` for what it leaves, before the
/// change, so the frame's observer has nothing left to announce. With no
/// world, `Cancel` doesn't keep the title shut.
#[test]
#[ignore = "daily"]
fn the_title_appears_and_goes_through_screen_opening() {
    run(|game, log, answer| {
        let saves = std::env::temp_dir().join("horizon-title-gate-test-no-saves");
        game.title = None;
        *answer.lock().unwrap() = Some(ScreenOpening::Cancel);
        game.show_title(game.new_title(saves));
        assert!(game.title.is_some());
        assert_eq!(take(log), ["opening playing->title"]);
        game.observe_screen();
        assert!(take(log).is_empty());
        *answer.lock().unwrap() = None;
        game.hide_title();
        assert!(game.title.is_none());
        assert_eq!(take(log), ["opening title->playing", "closing title"]);
        game.observe_screen();
        assert!(take(log).is_empty());
    });
}

/// `screen_init_post` follows an overlay that opened, after its Opening.
#[test]
#[ignore = "daily"]
fn an_overlay_fires_init_post_after_it_opens() {
    /// Hears Opening and Init.Post, in one log.
    struct Ordered(Arc<Mutex<Vec<String>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Ordered {
        fn screen_opening(
            &self,
            _host: &dyn ClientHost,
            event: &mut ScreenOpeningEvent<'_>,
        ) -> Option<ScreenOpening> {
            self.0
                .lock()
                .unwrap()
                .push(format!("opening {}", event.new.id));
            None
        }
        fn screen_init_post(&self, _host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            self.0
                .lock()
                .unwrap()
                .push(format!("init {}", event.screen.id));
        }
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new("ordered", Box::new(Ordered(log.clone())))].into();
    with_game_of(mods, |game| {
        game.open_sign_editor((0, 64, 0), true);
        assert_eq!(take(&log), ["opening sign_editor", "init sign_editor"]);
    });
}

/// `screen_init_pre` fires after Opening and before `screen_init_post`.
#[test]
#[ignore = "daily"]
fn an_overlay_fires_init_pre_before_init_post() {
    use mod_api::ScreenInitPreEvent;
    /// Hears Opening, Init.Pre and Init.Post, in one log.
    struct Ordered(Arc<Mutex<Vec<String>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Ordered {
        fn screen_opening(
            &self,
            _host: &dyn ClientHost,
            event: &mut ScreenOpeningEvent<'_>,
        ) -> Option<ScreenOpening> {
            self.0
                .lock()
                .unwrap()
                .push(format!("opening {}", event.new.id));
            None
        }
        fn screen_init_pre(&self, _host: &dyn ClientHost, event: &mut ScreenInitPreEvent<'_>) {
            self.0
                .lock()
                .unwrap()
                .push(format!("pre {}", event.screen.id));
        }
        fn screen_init_post(&self, _host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            self.0
                .lock()
                .unwrap()
                .push(format!("post {}", event.screen.id));
        }
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new("ordered", Box::new(Ordered(log.clone())))].into();
    with_game_of(mods, |game| {
        game.open_sign_editor((0, 64, 0), true);
        assert_eq!(
            take(&log),
            ["opening sign_editor", "pre sign_editor", "post sign_editor"]
        );
    });
}

/// The read and the hook see the same live screen, including overlays.
#[test]
#[ignore = "daily"]
fn client_gui_state_matches_screen_init_hook() {
    // Winit permits only one event loop per process, even after it is dropped.
    if crate::game::native_entity_refs::tests::run_fresh_cases(
        "game::native_hooks::base::screen_open_tests::client_gui_state_matches_screen_init_hook",
        "HORIZON_SCREEN_STATE_CHILD",
        &["window"],
    ) {
        return;
    }
    struct Observe(Arc<Mutex<Vec<(String, Option<String>)>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Observe {
        fn screen_opening(
            &self,
            _host: &dyn ClientHost,
            _event: &mut ScreenOpeningEvent<'_>,
        ) -> Option<ScreenOpening> {
            None
        }
        fn screen_init_post(&self, host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            self.0.lock().unwrap().push((
                event.screen.id.to_owned(),
                host.observed_screen_id().map(|id| id.id),
            ));
        }
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new("observe", Box::new(Observe(seen.clone())))].into();
    with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.focused = false;
            assert!(!mod_api::prelude::ScreensClientHost::window_focused(game));
            game.focused = true;
            assert!(mod_api::prelude::ScreensClientHost::window_focused(game));
            game.title = None;
            game.screen = Screen::Playing;
            assert!(mod_api::prelude::ScreensClientHost::observed_screen_id(game).is_none());
            game.screen = Screen::Inventory;
            assert!(mod_api::prelude::ScreensClientHost::observed_screen_id(game).is_none());
            let mut builder = winit::event_loop::EventLoop::builder();
            #[cfg(target_os = "linux")]
            {
                use winit::platform::x11::EventLoopBuilderExtX11;
                builder.with_x11().with_any_thread(true);
            }
            let event_loop = builder.build().unwrap();
            #[allow(deprecated)]
            let window = Arc::new(
                event_loop
                    .create_window(
                        winit::window::Window::default_attributes()
                            .with_visible(false)
                            .with_inner_size(winit::dpi::PhysicalSize::new(320, 240)),
                    )
                    .unwrap(),
            );
            game.options.offscreen = true;
            game.renderer = Some(game.new_renderer(window).unwrap());
            game.screen = Screen::Playing;
            assert!(mod_api::prelude::ScreensClientHost::observed_screen_id(game).is_none());
            game.set_screen(Screen::Inventory);
            game.observe_screen();
            assert_eq!(
                mod_api::prelude::ScreensClientHost::observed_screen_id(game)
                    .unwrap()
                    .id,
                "inventory"
            );
            game.open_screen_overlay("link_prompt", |game| {
                game.link_prompt = Some("https://example.com".into());
            });
            assert_eq!(
                mod_api::prelude::ScreensClientHost::observed_screen_id(game)
                    .unwrap()
                    .id,
                "link_prompt"
            );
            let seen = seen.lock().unwrap();
            assert!(
                seen.iter()
                    .any(|(event, read)| event == "inventory"
                        && read.as_deref() == Some("inventory"))
            );
            assert!(
                seen.iter().any(|(event, read)| event == "link_prompt"
                    && read.as_deref() == Some("link_prompt"))
            );
        });
    });
}

/// `Cancel` keeps an overlay shut, as it keeps a `Screen` shut.
#[test]
#[ignore = "daily"]
fn cancelling_opening_keeps_an_overlay_shut() {
    run(|game, log, answer| {
        *answer.lock().unwrap() = Some(ScreenOpening::Cancel);
        game.open_sign_editor((0, 64, 0), true);
        assert!(game.sign_edit.is_none());
        assert_eq!(take(log), ["opening playing->sign_editor"]);
        let opened = game.open_screen_overlay("link_prompt", |game| {
            game.link_prompt = Some("https://example.com".into())
        });
        assert!(!opened);
        assert!(game.link_prompt.is_none());
        assert_eq!(take(log), ["opening playing->link_prompt"]);
    });
}

/// `ModScreen` opens the answering mod's screen in place of the overlay.
#[test]
#[ignore = "daily"]
fn replacing_opening_of_an_overlay_opens_the_mods_screen() {
    run(|game, log, answer| {
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.open_book(crate::game::books::BookScreen::View {
            pages: Vec::new(),
            page: 0,
            lectern: None,
        });
        assert!(game.book.is_none());
        assert_eq!(game.screen, Screen::Mod);
        assert_eq!(game.mod_screen(), Some("screens"));
        assert_eq!(take(log), ["opening playing->book_view"]);
    });
}

#[test]
#[ignore = "daily"]
fn no_mods_is_a_plain_assignment() {
    with_mods(Vec::new().into(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.execution_role = ExecutionRole::Client;
            game.set_screen(Screen::Inventory);
            assert_eq!(game.screen, Screen::Inventory);
        });
    });
}

/// `ScreenOpening::Vanilla(ScreenTarget)` opens another vanilla screen without
/// re-firing `screen_opening`, fires `screen_init_post` once for the opened
/// screen (including over an overlay), refuses pointer capture while open, and
/// falls back to the requested screen when the target cannot open in context.
#[test]
#[ignore = "daily"]
fn vanilla_target_switches_to_another_vanilla_screen_and_keeps_pointer_free() {
    use mod_api::ScreenInitPostV2Event;
    struct VanillaProbe {
        probe: Probe,
    }
    #[mod_api::__subscriptions]
    impl Hooks for VanillaProbe {
        fn screen_opening(
            &self,
            host: &dyn ClientHost,
            event: &mut ScreenOpeningEvent<'_>,
        ) -> Option<ScreenOpening> {
            self.probe.screen_opening(host, event)
        }
        fn screen_closing(&self, host: &dyn ClientHost, event: &mut ScreenClosingEvent<'_>) {
            self.probe.screen_closing(host, event);
        }
        fn screen_init_post(&self, _host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            self.probe
                .log
                .lock()
                .unwrap()
                .push(format!("init {}", event.screen.id));
        }
        fn screen_init_post_v2(
            &self,
            _host: &dyn ClientHost,
            event: &mut ScreenInitPostV2Event<'_>,
        ) {
            self.probe
                .log
                .lock()
                .unwrap()
                .push(format!("init_v2 {}", event.screen.id));
            if event.screen.id == "paused" {
                event.children.retain(|c| c.id != "options");
            }
        }
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    let answer = Arc::new(Mutex::new(None));
    let mods = vec![ModEntry::new(
        "vanilla_probe",
        Box::new(VanillaProbe {
            probe: Probe {
                log: log.clone(),
                answer: answer.clone(),
            },
        }),
    )]
    .into();
    with_game_of(mods, |game| {
        // Playing would grab: the Inventory refusal below is the screen's guard,
        // not this windowless fixture's lack of a window.
        assert!(!game.capture_would_be_refused());
        // Resume (Paused -> Playing) replaced by Vanilla(Inventory): opens Inventory
        // and refuses pointer capture.
        game.set_screen(Screen::Paused);
        take(&log);
        *answer.lock().unwrap() = Some(ScreenOpening::Vanilla(ScreenTarget::Inventory));
        game.set_screen(Screen::Playing);
        assert_eq!(game.screen, Screen::Inventory);
        assert!(game.capture_would_be_refused());
        assert!(!game.captured);
        assert_eq!(
            take(&log),
            [
                "opening paused->playing",
                "closing paused",
                "init inventory",
                "init_v2 inventory",
            ]
        );

        // An overlay replaced by Vanilla(Pause) opens Pause and fires Init.Post (V1 + V2) once,
        // applying V2 removals for Pause.
        *answer.lock().unwrap() = None;
        game.set_screen(Screen::Playing);
        take(&log);
        *answer.lock().unwrap() = Some(ScreenOpening::Vanilla(ScreenTarget::Pause));
        game.open_sign_editor((0, 64, 0), true);
        assert!(game.sign_edit.is_none());
        assert_eq!(game.screen, Screen::Paused);
        assert!(game.screen_state.removed_children.contains("options"));
        assert_eq!(
            take(&log),
            [
                "opening playing->sign_editor",
                "init paused",
                "init_v2 paused",
            ]
        );

        // A replacement opened from pause must return there on Escape and clear prior removals.
        *answer.lock().unwrap() = Some(ScreenOpening::Vanilla(ScreenTarget::Advancements));
        game.set_screen(Screen::Options);
        assert_eq!(game.screen, Screen::Advancements);
        assert!(game.screen_state.removed_children.is_empty());
        *answer.lock().unwrap() = None;
        game.close_advancements();
        assert_eq!(game.screen, Screen::Paused);
        take(&log);

        // A title-only target in a world cannot open: falls back to the screen asked for.
        *answer.lock().unwrap() = Some(ScreenOpening::Vanilla(ScreenTarget::Multiplayer));
        game.set_screen(Screen::Options);
        assert_eq!(game.screen, Screen::Options);
        assert_eq!(take(&log), ["opening paused->options", "closing paused"]);

        // An existing editor still owns input. Don't report a replacement
        // behind it as visible when another overlay is requested.
        *answer.lock().unwrap() = None;
        game.set_screen(Screen::Playing);
        game.open_sign_editor((0, 64, 0), true);
        take(&log);
        *answer.lock().unwrap() = Some(ScreenOpening::Vanilla(ScreenTarget::Pause));
        game.settings.chat_links = true;
        game.settings.chat_links_prompt = true;
        game.click_url("https://example.com".into());
        assert_eq!(game.link_prompt.as_deref(), Some("https://example.com"));
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(
            take(&log),
            [
                "opening playing->link_prompt",
                "init link_prompt",
                "init_v2 link_prompt",
            ]
        );
    });
}

/// A book still owning input refuses a `Vanilla(Pause)` answer to a chat
/// link's prompt: the prompt opens over the book instead of Pause opening
/// silently behind it.
#[test]
#[ignore = "daily"]
fn a_chat_link_over_a_book_opens_its_prompt_not_vanilla_pause() {
    run(|game, log, answer| {
        game.open_book(crate::game::books::BookScreen::View {
            pages: Vec::new(),
            page: 0,
            lectern: None,
        });
        assert!(game.book.is_some());
        take(log);
        *answer.lock().unwrap() = Some(ScreenOpening::Vanilla(ScreenTarget::Pause));
        game.settings.chat_links = true;
        game.settings.chat_links_prompt = true;
        game.click_url("https://example.com".into());
        assert_eq!(game.link_prompt.as_deref(), Some("https://example.com"));
        assert!(game.book.is_some());
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(take(log), ["opening playing->link_prompt"]);
    });
}

/// Opening Options over a rendered title fires the title's closing once, in
/// `set_screen`; the frame observer does not announce it again.
#[test]
#[ignore = "daily"]
fn opening_options_over_the_title_does_not_close_it_twice() {
    run(|game, log, _| {
        let saves = std::env::temp_dir().join("horizon-title-options-close-test");
        game.title = Some(game.new_title(saves));
        game.observe_change(observed("title", true));
        assert_eq!(take(log), ["opening playing->title"]);
        game.set_screen(Screen::Options);
        assert_eq!(game.screen, Screen::Options);
        assert_eq!(take(log), ["opening title->options", "closing title"]);
        game.observe_change(observed("options", false));
        assert!(take(log).is_empty());
    });
}

/// Leaving the death screen to the title can be redirected to the multiplayer
/// server list via `ScreenOpening::Vanilla(ScreenTarget::Multiplayer)`.
#[test]
#[ignore = "daily"]
fn death_screen_to_title_replaced_by_vanilla_multiplayer() {
    use horizon_client::multiplayer;
    struct Redirect(Arc<Mutex<Vec<String>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Redirect {
        fn screen_opening(
            &self,
            _host: &dyn ClientHost,
            event: &mut ScreenOpeningEvent<'_>,
        ) -> Option<ScreenOpening> {
            self.0
                .lock()
                .unwrap()
                .push(format!("opening {}->{}", event.current.id, event.new.id));
            (event.current.id == "dead" && event.new.id == "title")
                .then_some(ScreenOpening::Vanilla(ScreenTarget::Multiplayer))
        }
        fn screen_init_post(&self, _host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            self.0
                .lock()
                .unwrap()
                .push(format!("init {}", event.screen.id));
        }
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new("redirect", Box::new(Redirect(log.clone())))].into();
    with_game_of(mods, |game| {
        let saves = std::env::temp_dir().join("horizon-death-to-multiplayer-test");
        game.title = None;
        game.screen = Screen::Dead;
        game.show_title(game.new_title(saves));
        assert_eq!(game.screen, Screen::Playing);
        assert!(matches!(
            game.title.as_ref().map(|t| &t.mode),
            Some(Mode::Multiplayer(multiplayer::Screen::List { .. }))
        ));
        assert_eq!(take(&log), ["opening dead->title", "init multiplayer"]);
    });
}

/// `ScreenOpening::ModScreen` opens a mod's screen over the title with no world
/// loaded; Escape and controller Back close it back to the title mode once.
#[test]
#[ignore = "daily"]
fn mod_screen_opens_over_title_and_closes_back_to_title_mode() {
    run(|game, log, answer| {
        let saves = std::env::temp_dir().join("horizon-mod-over-title-test");
        game.player = None;
        game.title = Some(game.new_title(saves));
        game.settle_title_mode();
        take(log);

        // Replacing a title mode transition with ModScreen opens Screen::Mod over title.
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.title.as_mut().unwrap().enter_singleplayer();
        game.settle_title_mode();
        assert_eq!(game.screen, Screen::Mod);
        assert_eq!(game.mod_screen(), Some("screens"));
        assert!(!game.title_input_active());
        assert!(matches!(game.title.as_ref().unwrap().mode, Mode::Main));
        assert_eq!(take(log), ["opening title->world_create", "closing title"]);

        // Escape asks screen_opening once (`mod -> title`) and returns to the title.
        *answer.lock().unwrap() = None;
        game.key_pressed(KeyCode::Escape, KeyCode::Escape).unwrap();
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(game.mod_screen(), None);
        assert!(game.title_input_active());
        assert_eq!(take(log), ["opening mod->title", "closing mod"]);

        // Re-open over title and close via controller Back (`pad_back`).
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        game.title.as_mut().unwrap().enter_singleplayer();
        game.settle_title_mode();
        assert_eq!(game.screen, Screen::Mod);
        take(log);
        *answer.lock().unwrap() = None;
        game.pad_back().unwrap();
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(game.mod_screen(), None);
        assert!(game.title_input_active());
        assert_eq!(take(log), ["opening mod->title", "closing mod"]);
    });
}

/// A title button can ask its mod to open on the next client tick, receive
/// input, and close. A second mod cannot close it by passing the owner's id.
#[test]
#[ignore = "daily"]
fn a_title_mod_owns_its_screen_across_client_ticks() {
    use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
    use crate::game::native_hooks::particle_count_tests::frame_scene;
    use mod_api::{ClientTickPreEvent, ScreenKeyPressedPreEvent};

    let name = "game::native_hooks::base::screen_open_tests::a_title_mod_owns_its_screen_across_client_ticks";
    if run_fresh_cases(name, "HORIZON_TITLE_MOD_SCREEN_CHILD", &["title"]) {
        return;
    }
    struct Owner;
    #[mod_api::__subscriptions]
    impl Hooks for Owner {
        fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
            if host.mod_screen().is_none() {
                host.mod_screen_open("owner");
            } else {
                host.mod_screen_close("owner");
            }
        }

        fn screen_key_pressed_pre(
            &self,
            host: &dyn ClientHost,
            event: &mut ScreenKeyPressedPreEvent<'_>,
        ) -> Flow {
            if event.screen.id == "mod" && host.mod_screen() == Some("owner") {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }
    struct Other;
    #[mod_api::__subscriptions]
    impl Hooks for Other {
        fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
            host.mod_screen_close("owner");
        }
    }
    with_client_game(|game| {
        let _event_loop = frame_scene(game);
        game.player = None;
        game.title = Some(game.new_title(game.save.root.clone()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![
            ModEntry::new("owner", Box::new(Owner)),
            ModEntry::new("other", Box::new(Other)),
            ModEntry::new(
                "screens",
                Box::new(Probe {
                    log: log.clone(),
                    answer: Arc::new(Mutex::new(None)),
                }),
            ),
        ];
        with_mods(mods.into(), || {
            game.observe_screen();
            take(&log);
            game.native_client_tick_pre();
            game.observe_screen();
            assert_eq!(game.mod_screen(), Some("owner"));
            assert!(game.screen_key_pressed(KeyCode::Enter, false));
            assert_eq!(take(&log), ["opening title->mod", "closing title"]);
            game.native_client_tick_pre();
            game.observe_screen();
            assert!(game.title_input_active());
            assert_eq!(game.mod_screen(), None);
            assert_eq!(take(&log), ["opening mod->title", "closing mod"]);
        });
    });
}

fn drain_sent(
    reader: &mut horizon_protocol::connection::ConnReader,
) -> Vec<horizon_protocol::packets::play::Serverbound> {
    reader
        .set_read_timeout(Some(std::time::Duration::from_millis(200)))
        .unwrap();
    let mut packets = Vec::new();
    while let Ok((id, body)) = reader.recv() {
        packets.extend(S::decode(id, &body).ok());
    }
    packets
}

fn connect_logged_in(game: &mut Game<'_>) -> horizon_protocol::connection::ConnReader {
    let (mut reader, _writer) = crate::game::remote::tests::connect_menu_test(game);
    game.handle_packet(C::Login(play::Login {
        player_id: 7,
        hardcore: false,
        levels: vec!["minecraft:overworld".into()],
        max_players: 20,
        chunk_radius: 8,
        simulation_distance: 8,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn: play::SpawnInfo {
            dimension_type: 0,
            dimension: "minecraft:overworld".into(),
            game_type: 0,
            previous_game_type: None,
            flat: false,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 63,
        },
        online_mode: false,
        enforces_secure_chat: false,
    }))
    .unwrap();
    game.handle_packet(C::PlayerPosition(play::PlayerPosition {
        teleport: 1,
        position: [0.5, 65.0, 0.5],
        delta: [0.0; 3],
        yaw: 0.0,
        pitch: 0.0,
        relatives: 0,
    }))
    .unwrap();
    // The world is in: the loading screen, which no mod screen opens over, is gone.
    game.remote.as_mut().unwrap().level_load.finish();
    drain_sent(&mut reader);
    reader
}

fn menu_type_id(game: &Game<'_>, name: &str) -> i32 {
    game.remote
        .as_ref()
        .unwrap()
        .builtin
        .get("minecraft:menu")
        .unwrap()
        .id(name)
        .unwrap()
}

fn open_remote_menu(game: &mut Game<'_>, container: i32, menu_name: &str, title: &str) {
    let menu = menu_type_id(game, menu_name);
    game.handle_packet(C::OpenScreen(play::OpenScreen {
        container,
        menu,
        title: horizon_core::nbt::Tag::String(title.into()),
    }))
    .unwrap();
}

/// Opening a mod sub-screen over an open server menu keeps the menu alive with
/// its window, generation, slots and carried stack untouched, sends no
/// container-close packet, and returns to the same container screen on Escape
/// or `mod_screen_close`.
#[test]
#[ignore = "daily"]
fn a_mod_screen_over_a_menu_keeps_it_and_escape_returns_to_its_screen() {
    run(|game, log, _| {
        let mut reader = connect_logged_in(game);
        game.title = None;

        // Refused in the world, over the player's own inventory, over creative,
        // and over a plain mod screen.
        assert!(!game.open_mod_screen_over_menu("sub"));
        game.set_screen(Screen::Inventory);
        assert!(!game.open_mod_screen_over_menu("sub"));
        game.set_screen(Screen::Creative);
        assert!(!game.open_mod_screen_over_menu("sub"));
        game.set_screen(Screen::Playing);
        game.native_mod_screen = Some("world_mod".into());
        game.set_screen(Screen::Mod);
        assert!(!game.open_mod_screen_over_menu("sub"));
        game.close_mod_screen();

        // Open a chest menu (window 7) with an item in slot 0 and a carried stack.
        open_remote_menu(game, 7, "minecraft:generic_9x3", "Chest");
        assert_eq!(game.screen, Screen::Inventory);
        let menu_key = game.open_menu_key().expect("chest server menu is open");
        let container_key = game.container.expect("chest container key");
        if let Some(horizon_client::containers::BlockEntity::Chest(slots)) =
            game.world.block_entities.get_mut(&container_key)
        {
            slots[0] = Some(ItemStack::new("minecraft:emerald", 5));
        }
        game.carried = Some(ItemStack::new("minecraft:diamond", 3));
        drain_sent(&mut reader);
        take(log);

        // Public guard refuses with no renderer.
        assert!(!game.mod_screen_open_over_menu("sub"));
        assert_eq!(game.screen, Screen::Inventory);

        // Refused under a prompt overlay.
        game.link_prompt = Some("https://example.com".into());
        assert!(!game.open_mod_screen_over_menu("sub"));
        game.link_prompt = None;
        assert!(take(log).is_empty());

        // Open the sub-screen over the chest: covered, not closed (no closing hook).
        assert!(game.open_mod_screen_over_menu("sub"));
        assert_eq!(game.screen, Screen::Mod);
        assert_eq!(game.mod_screen(), Some("sub"));
        assert_eq!(game.mod_screen_menu(), Some(menu_key));
        assert_eq!(
            game.replaced_screen(),
            Some(mod_api::ScreenIdentity {
                id: "inventory".into(),
                menu: Some("minecraft:generic_9x3".into()),
            })
        );
        let covered = game
            .screen_menu()
            .expect("covered container menu stays addressable");
        assert_eq!(
            covered.kind(game),
            Some(Some("minecraft:generic_9x3".into()))
        );
        assert_eq!(take(log), ["opening inventory->mod"]);
        assert_eq!(game.screen_change_view(Screen::Mod).slots, 0);
        assert_eq!(game.screen_view_at(Screen::Mod, [0.0; 4]).slots, 0);
        assert_eq!(game.screen_hovered_item(), None);
        assert_eq!(game.screen_pos(), None);
        assert!(
            !drain_sent(&mut reader)
                .iter()
                .any(|p| matches!(p, S::ContainerClose(_))),
            "opening over a menu must not close it"
        );

        // Same mod again is a no-op returning true.
        assert!(game.open_mod_screen_over_menu("sub"));
        assert!(take(log).is_empty());

        // One level: another mod replaces the sub-screen and fires closing for the old one.
        assert!(game.open_mod_screen_over_menu("other"));
        assert_eq!(game.mod_screen(), Some("other"));
        assert_eq!(game.mod_screen_menu(), Some(menu_key));
        assert_eq!(take(log), ["opening mod->mod", "closing mod"]);

        // Escape (`close_screen`) returns to the chest without sending ContainerClose.
        assert!(game.close_screen());
        assert_eq!(game.screen, Screen::Inventory);
        assert_eq!(game.mod_screen(), None);
        assert_eq!(game.mod_screen_menu(), None);
        assert_eq!(take(log), ["opening mod->inventory", "closing mod"]);
        assert_eq!(game.open_menu_key(), Some(menu_key));
        assert_eq!(
            game.carried.as_ref().map(|s| (&*s.item, s.count)),
            Some(("minecraft:diamond", 3))
        );
        match game.world.block_entities.get(&container_key) {
            Some(horizon_client::containers::BlockEntity::Chest(slots)) => {
                assert_eq!(
                    slots[0].as_ref().map(|s| (&*s.item, s.count)),
                    Some(("minecraft:emerald", 5))
                );
            }
            other => panic!("expected chest contents preserved, got {other:?}"),
        }
        assert!(
            !drain_sent(&mut reader)
                .iter()
                .any(|p| matches!(p, S::ContainerClose(_))),
            "returning to the menu must not close it"
        );

        // `mod_screen_close` returns the same way.
        assert!(game.open_mod_screen_over_menu("sub"));
        take(log);
        game.mod_screen_close("sub");
        assert_eq!(game.screen, Screen::Inventory);
        assert_eq!(game.open_menu_key(), Some(menu_key));
        assert_eq!(take(log), ["opening mod->inventory", "closing mod"]);
        assert!(
            !drain_sent(&mut reader)
                .iter()
                .any(|p| matches!(p, S::ContainerClose(_)))
        );

        // Escape on the chest itself still closes the menu and sends ContainerClose(7).
        assert!(game.close_screen());
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(game.open_menu_key(), None);
        let close = drain_sent(&mut reader).into_iter().find_map(|p| match p {
            S::ContainerClose(c) => Some(c.container),
            _ => None,
        });
        assert_eq!(close, Some(7));
    });
}

/// A server container close, a replacement server menu, or death ends a mod
/// sub-screen open over a menu and clears the saved menu marker.
#[test]
#[ignore = "daily"]
fn the_menu_closing_or_replacing_ends_a_mod_screen_over_it() {
    run(|game, _log, _| {
        let mut reader = connect_logged_in(game);
        game.title = None;

        // 1. Server container close takes down the sub-screen to the world with nothing sent.
        open_remote_menu(game, 7, "minecraft:generic_9x3", "Chest");
        assert!(game.open_mod_screen_over_menu("sub"));
        drain_sent(&mut reader);
        game.handle_packet(C::ContainerClose(play::ContainerClose { container: 7 }))
            .unwrap();
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(game.mod_screen(), None);
        assert_eq!(game.native_mod_screen_menu, None);
        assert!(
            !drain_sent(&mut reader)
                .iter()
                .any(|p| matches!(p, S::ContainerClose(_))),
            "server close must not echo ContainerClose"
        );

        // 2. Server opening another menu replaces the sub-screen with the new container screen.
        open_remote_menu(game, 8, "minecraft:generic_9x3", "Chest");
        assert!(game.open_mod_screen_over_menu("sub"));
        open_remote_menu(game, 9, "minecraft:furnace", "Furnace");
        assert_eq!(game.screen, Screen::Inventory);
        assert_eq!(game.mod_screen(), None);
        assert_eq!(game.native_mod_screen_menu, None);
        assert_eq!(game.remote_menu(), (9, "minecraft:furnace".to_owned()));

        // 3. Death replaces the sub-screen with the death screen and closes the menu.
        assert!(game.open_mod_screen_over_menu("sub"));
        drain_sent(&mut reader);
        game.handle_packet(C::SetHealth(play::SetHealth {
            health: 0.0,
            food: 0,
            saturation: 0.0,
        }))
        .unwrap();
        assert_eq!(game.screen, Screen::Dead);
        assert_eq!(game.mod_screen(), None);
        assert_eq!(game.native_mod_screen_menu, None);
        assert_eq!(game.open_menu_key(), None);
        let close = drain_sent(&mut reader).into_iter().find_map(|p| match p {
            S::ContainerClose(c) => Some(c.container),
            _ => None,
        });
        assert_eq!(close, Some(9));
    });
}

/// `screen_opening` controls opening over a menu: `Cancel` leaves the menu
/// screen untouched, and `ModScreen` opens the answering mod's screen over the
/// menu instead.
#[test]
#[ignore = "daily"]
fn screen_opening_answer_decides_what_opens_over_a_menu() {
    run(|game, log, answer| {
        let mut reader = connect_logged_in(game);
        game.title = None;
        open_remote_menu(game, 7, "minecraft:generic_9x3", "Chest");
        let menu_key = game.open_menu_key().unwrap();
        drain_sent(&mut reader);
        take(log);

        // Cancel leaves the container screen untouched.
        *answer.lock().unwrap() = Some(ScreenOpening::Cancel);
        assert!(!game.open_mod_screen_over_menu("sub"));
        assert_eq!(game.screen, Screen::Inventory);
        assert_eq!(game.mod_screen(), None);
        assert_eq!(game.native_mod_screen_menu, None);
        assert_eq!(game.open_menu_key(), Some(menu_key));
        assert_eq!(take(log), ["opening inventory->mod"]);

        // ModScreen opens the answering mod ("screens") over the menu instead.
        *answer.lock().unwrap() = Some(ScreenOpening::ModScreen);
        assert!(!game.open_mod_screen_over_menu("sub"));
        assert_eq!(game.screen, Screen::Mod);
        assert_eq!(game.mod_screen(), Some("screens"));
        assert_eq!(game.mod_screen_menu(), Some(menu_key));
        assert_eq!(
            game.replaced_screen(),
            Some(mod_api::ScreenIdentity {
                id: "inventory".into(),
                menu: Some("minecraft:generic_9x3".into()),
            })
        );
        assert!(game.screen_menu().is_some());
        assert_eq!(take(log), ["opening inventory->mod"]);
        assert!(
            !drain_sent(&mut reader)
                .iter()
                .any(|p| matches!(p, S::ContainerClose(_)))
        );

        // A vetoed transition still retires the covered menu's authority when
        // the server closes the menu.
        *answer.lock().unwrap() = Some(ScreenOpening::Cancel);
        game.handle_packet(C::ContainerClose(play::ContainerClose { container: 7 }))
            .unwrap();
        assert_eq!(game.screen, Screen::Mod);
        assert_eq!(game.replaced_screen(), None);
        assert_eq!(game.screen_menu(), None);
        *answer.lock().unwrap() = None;
    });
}

/// Title-screen `screen_init_post` receives the title's own built controls in
/// `TitleScreen.init` registration order, and removing a control keeps it
/// undrawn and unclickable until the screen re-initializes. Pause-screen
/// `screen_init_post` follows the same contract.
#[test]
#[ignore = "daily"]
fn title_and_pause_init_post_list_and_remove_own_controls() {
    use mod_api::{ScreenChild, ScreenInitPostV2Event};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct ScreenChildrenMod {
        seen: Arc<Mutex<Vec<(String, Vec<ScreenChild>)>>>,
        remove_controls: Arc<AtomicBool>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for ScreenChildrenMod {
        fn screen_opening(
            &self,
            _host: &dyn ClientHost,
            _event: &mut ScreenOpeningEvent<'_>,
        ) -> Option<ScreenOpening> {
            None
        }
        fn screen_init_post_v2(
            &self,
            _host: &dyn ClientHost,
            event: &mut ScreenInitPostV2Event<'_>,
        ) {
            self.seen
                .lock()
                .unwrap()
                .push((event.screen.id.to_owned(), event.children.clone()));
            if self.remove_controls.load(Ordering::Relaxed) {
                event.children.retain(|c| {
                    c.id != "options"
                        && c.id != "report-bugs"
                        && c.id != horizon_client::title::Title::NOTICE_CHILD_ID
                });
            }
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let remove = Arc::new(AtomicBool::new(true));
    let mods = vec![ModEntry::new(
        "screen-children",
        Box::new(ScreenChildrenMod {
            seen: seen.clone(),
            remove_controls: remove.clone(),
        }),
    )]
    .into();
    with_game_of(mods, |game| {
        let dir = tempfile::tempdir().unwrap();
        let title = horizon_client::title::Title::new(dir.path().to_path_buf(), dir.path(), "");
        game.show_title(title);

        let probe = HudBatch::scratch([640, 480]);
        let (w, h) = (probe.width, probe.height);
        let title_view = ScreenView::from(mod_api::__private::built::ScreenView {
            id: "title",
            menu: None,
            title: None,
            rect: [0.0, 0.0, w, h],
            slots: 0,
            mouse: [0.0, 0.0],
            partial_tick: 0.0,
        });
        seen.lock().unwrap().clear();
        game.run_screen_init_post(&title_view);

        let recorded = seen.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "title");
        let children = &recorded[0].1;
        let ids: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
        let labels: Vec<&str> = children.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            ids,
            [
                "singleplayer",
                "multiplayer",
                "minecraft-realms",
                "friends",
                "language",
                "accessibility-settings",
                "options",
                "quit-game",
                "not-affiliated-with-mojang-or-microsoft",
            ]
        );
        assert_eq!(
            labels,
            [
                "menu.singleplayer",
                "menu.multiplayer",
                "menu.online",
                "gui.friends.open",
                "options.language",
                "options.accessibility",
                "menu.options",
                "menu.quit",
                "horizon.title.not_affiliated",
            ]
        );

        let options_bounds = children.iter().find(|c| c.id == "options").unwrap().bounds;
        let quit_bounds = children
            .iter()
            .find(|c| c.id == "quit-game")
            .unwrap()
            .bounds;
        let notice_bounds = children
            .iter()
            .find(|c| c.id == horizon_client::title::Title::NOTICE_CHILD_ID)
            .unwrap()
            .bounds;

        let draw_title_widgets = |game: &mut Game<'_>| {
            let saved = horizon_client::widgets::take();
            let mut batch = HudBatch::scratch([640, 480]);
            game.title.as_mut().unwrap().draw(
                &game.gui.atlas,
                &mut batch,
                (0.0, 0.0),
                false,
                &mut |_, _| {},
            );
            horizon_client::widgets::end_frame(1);
            let drawn = horizon_client::widgets::last();
            horizon_client::widgets::put(saved);
            drawn
        };

        // With Options... and the bottom notice removed, neither is drawn nor
        // clickable, while Quit Game still is.
        let before = draw_title_widgets(game);
        assert!(!before.iter().any(|w| w.id == Some("options")));
        assert!(
            !before
                .iter()
                .any(|w| w.id == Some(horizon_client::title::Title::NOTICE_CHILD_ID))
        );
        assert!(before.iter().any(|w| w.id == Some("quit-game")));

        let center = |r: [f32; 4]| (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
        let (ox, oy) = center(options_bounds);
        let (qx, qy) = center(quit_bounds);
        let (nx, ny) = center(notice_bounds);
        let title = game.title.as_mut().unwrap();
        assert!(matches!(
            title.click(ox, oy, (w, h)).0,
            horizon_client::title::Action::None
        ));
        assert!(matches!(
            title.click(nx, ny, (w, h)).0,
            horizon_client::title::Action::None
        ));
        assert!(matches!(
            title.click(qx, qy, (w, h)).0,
            horizon_client::title::Action::Quit
        ));

        // After re-init without removals, both controls reappear, draw, and click again.
        remove.store(false, Ordering::Relaxed);
        seen.lock().unwrap().clear();
        game.run_screen_init_post(&title_view);
        assert_eq!(seen.lock().unwrap()[0].1.len(), 9);

        let after = draw_title_widgets(game);
        assert!(after.iter().any(|w| w.id == Some("options")));
        assert!(
            after
                .iter()
                .any(|w| w.id == Some(horizon_client::title::Title::NOTICE_CHILD_ID))
        );
        let title = game.title.as_mut().unwrap();
        assert!(matches!(
            title.click(ox, oy, (w, h)).0,
            horizon_client::title::Action::Options
        ));
        assert!(matches!(
            title.click(nx, ny, (w, h)).0,
            horizon_client::title::Action::Credits
        ));

        // Mirror the same contract on the pause screen.
        game.hide_title();
        game.set_screen(Screen::Paused);
        remove.store(true, Ordering::Relaxed);
        let pause_view = ScreenView::from(mod_api::__private::built::ScreenView {
            id: "paused",
            menu: None,
            title: None,
            rect: [0.0, 0.0, 640.0, 480.0],
            slots: 0,
            mouse: [0.0, 0.0],
            partial_tick: 0.0,
        });
        seen.lock().unwrap().clear();
        game.run_screen_init_post(&pause_view);
        let pause_children = seen.lock().unwrap()[0].1.clone();
        assert_eq!(pause_children[0].id, "back-to-game");
        // 26.4 puts the friends and other players icons first.
        assert_eq!(
            pause_children[3..7]
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["friends", "player-reporting", "report-bugs", "feedback"]
        );
        assert!(pause_children.iter().any(|c| c.id == "options"));
        assert!(game.screen_state.removed_children.contains("options"));

        assert!(game.screen_state.removed_children.contains("report-bugs"));
        game.pause_focus = Some(1);
        game.pause_key(winit::keyboard::KeyCode::Enter).unwrap();
        assert_eq!(game.screen, Screen::Paused);
        game.pause_focus = Some(12);
        game.pause_key(winit::keyboard::KeyCode::Space).unwrap();
        assert!(game.link_prompt.is_none());

        // Re-init without removals clears pause removals too.
        remove.store(false, Ordering::Relaxed);
        game.run_screen_init_post(&pause_view);
        assert!(game.screen_state.removed_children.is_empty());
    });
}

/// A mod adds a widget in `screen_widgets`; the game routes a left click on it
/// only to that mod's `screen_widget_click`, with the widget's id and owner.
#[test]
#[ignore = "daily"]
fn screen_widgets_route_clicks_to_their_owner() {
    use mod_api::{ScreenWidget, ScreenWidgetClickEvent, ScreenWidgetsEvent};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct WidgetMod {
        moved: Arc<AtomicBool>,
        clicks: Arc<AtomicUsize>,
        seen: Arc<Mutex<Vec<(String, String, String)>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for WidgetMod {
        fn screen_widgets(&self, _: &dyn ClientHost, event: &mut ScreenWidgetsEvent<'_>) {
            if event.screen.id == "multiplayer" {
                let x = if self.moved.load(Ordering::Relaxed) {
                    210.0
                } else {
                    10.0
                };
                let widget = ScreenWidget::button(
                    "auth",
                    mod_api::Text::literal("Sign in"),
                    [x, 10.0, 50.0, 20.0],
                );
                event.widgets.push(widget);
            }
        }
        fn screen_widget_click(
            &self,
            _: &dyn ClientHost,
            event: &mut ScreenWidgetClickEvent<'_>,
        ) -> Option<bool> {
            self.clicks.fetch_add(1, Ordering::Relaxed);
            self.seen.lock().unwrap().push((
                event.screen.id.to_owned(),
                event.owner.to_owned(),
                event.id.to_owned(),
            ));
            Some(true)
        }
    }

    let (alpha_clicks, beta_clicks) =
        (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let moved = Arc::new(AtomicBool::new(false));
    let mods = vec![
        ModEntry::new(
            "alpha",
            Box::new(WidgetMod {
                moved: moved.clone(),
                clicks: alpha_clicks.clone(),
                seen: seen.clone(),
            }),
        ),
        ModEntry::new(
            "beta",
            Box::new(WidgetMod {
                moved: moved.clone(),
                clicks: beta_clicks.clone(),
                seen: seen.clone(),
            }),
        ),
    ]
    .into();
    with_game_of(mods, |game| {
        let at = |x, y| {
            ScreenView::from(mod_api::__private::built::ScreenView {
                id: "multiplayer",
                menu: None,
                title: None,
                rect: [0.0, 0.0, 640.0, 480.0],
                slots: 0,
                mouse: [x, y],
                partial_tick: 0.0,
            })
        };
        let mut draw = crate::game::HudBatch::scratch([640, 480]);
        assert!(!game.click_screen_widget(&at(20.0, 15.0), 0));
        game.draw_screen_widgets(&mut draw, &at(20.0, 15.0));
        moved.store(true, Ordering::Relaxed);
        assert!(
            !game.click_screen_widget(&at(220.0, 15.0), 0),
            "not drawn there yet"
        );
        assert!(game.click_screen_widget(&at(20.0, 15.0), 0));
        assert_eq!(alpha_clicks.load(Ordering::Relaxed), 0);
        assert_eq!(beta_clicks.load(Ordering::Relaxed), 1);
        assert_eq!(
            seen.lock().unwrap().clone(),
            [(
                "multiplayer".to_owned(),
                "beta".to_owned(),
                "auth".to_owned()
            )]
        );
        assert!(!game.click_screen_widget(&at(100.0, 100.0), 0));
        assert!(!game.click_screen_widget(&at(20.0, 15.0), 1));
        assert_eq!(alpha_clicks.load(Ordering::Relaxed), 0);
        // Another screen gets no widgets from these mods.
        let other = ScreenView::from(mod_api::__private::built::ScreenView {
            id: "title",
            menu: None,
            title: None,
            rect: [0.0, 0.0, 640.0, 480.0],
            slots: 0,
            mouse: [20.0, 15.0],
            partial_tick: 0.0,
        });
        assert!(!game.click_screen_widget(&other, 0));
        game.screen_state.build.reopened();
        assert!(!game.click_screen_widget(&at(20.0, 15.0), 0));
        game.draw_screen_widgets(&mut draw, &at(220.0, 15.0));
        assert!(!game.click_screen_widget(&at(20.0, 15.0), 0));
        assert!(game.click_screen_widget(&at(220.0, 15.0), 0));
        assert_eq!(beta_clicks.load(Ordering::Relaxed), 2);
        assert_eq!(alpha_clicks.load(Ordering::Relaxed), 0);
    });
}

#[path = "screen_controls_tests.rs"]
mod controls;
