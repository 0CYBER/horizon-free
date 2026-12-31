//! The level loading screen is a screen of its own (#32107).
//!
//! Vanilla 26.4.1: while a world's terrain comes in, `Gui.screen` is the
//! `LevelLoadingScreen`, so `KeyboardHandler.keyPress` gives a key to that
//! screen and clicks no `KeyMapping`, its `shouldCloseOnEsc` is false, and
//! `MouseHandler.onScroll` leaves the hotbar alone. Horizon draws the screen
//! over `Screen::Playing`. Prepared resources only.
use super::{
    Audio, Game, Options, Progress, Screen, Settings, execution_role::ExecutionRole, load_resources,
};
use horizon_client::debug_keys::KeyAction;
use horizon_client::level_loading::Reason;
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::Vec3;
use winit::keyboard::KeyCode;

/// A server's client with its player in, the level loading screen still up.
fn with_loading_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = ExecutionRole::Client;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    let (client, _server) = horizon_protocol::connection::Pipe::pair();
    game.connect_local(client, "LoadingKeysTest").unwrap();
    let remote = game.remote.as_mut().unwrap();
    remote.level_load.start_client_load(0, Reason::Other);
    game.title = None;
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 100.0, 0.5)).unwrap());
    game.screen = Screen::Playing;
    assert!(game.remote_loading(), "the loading screen is up");
    test(&mut game);
}

#[test]
#[ignore = "daily"]
fn keys_open_nothing_behind_the_level_loading_screen() {
    with_loading_game(|game| {
        for key in [
            KeyCode::KeyE,
            KeyCode::KeyT,
            KeyCode::Slash,
            KeyCode::KeyL,
            KeyCode::Escape,
            KeyCode::Digit5,
        ] {
            game.key_pressed(key, key).unwrap();
            assert!(game.screen == Screen::Playing, "{key:?} opened a screen");
        }
        assert_eq!(game.selected, 0, "a number key picked a slot");
        game.debug_key(KeyCode::F3, KeyAction::Press);
        game.debug_key(KeyCode::Escape, KeyAction::Press);
        game.debug_key(KeyCode::F3, KeyAction::Release);
        assert!(game.screen == Screen::Playing, "F3+Escape paused");

        game.remote.as_mut().unwrap().level_load.finish();
        game.key_pressed(KeyCode::KeyE, KeyCode::KeyE).unwrap();
        assert!(game.screen == Screen::Inventory, "E opens it in play");
    });
}

#[test]
#[ignore = "daily"]
fn the_wheel_leaves_the_hotbar_behind_the_level_loading_screen() {
    with_loading_game(|game| {
        assert!(!game.hotbar_takes_wheel());
        game.hotbar_step(true);
        assert_eq!(game.selected, 0);

        game.remote.as_mut().unwrap().level_load.finish();
        game.hotbar_step(true);
        assert_eq!(game.selected, 1);
    });
}
