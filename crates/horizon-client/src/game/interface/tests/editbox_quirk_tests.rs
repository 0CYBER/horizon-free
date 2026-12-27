//! The creative search and in-game title dispatchers feed their `EditBox`
//! fields the platform edit modifier
//! (`InputWithModifiers.hasControlDownWithQuirk`: Cmd on macOS, Ctrl
//! elsewhere), as `EditBox.keyPressed` reads it.
use horizon_core::nbt::Tag;
use winit::keyboard::KeyCode;

pub(super) fn test_game(
    resources: &mut Option<std::sync::Arc<crate::game::Resources>>,
) -> Option<crate::game::Game<'_>> {
    std::env::var_os("HORIZON_TEST_RESOURCES")?;
    Some(crate::game::game_tests::tests::server_game(resources))
}

/// A server's game with nobody playing, or `None` without prepared resources.
fn search_game(
    resources: &mut Option<std::sync::Arc<crate::game::Resources>>,
) -> Option<crate::game::Game<'_>> {
    std::env::var_os("HORIZON_TEST_RESOURCES")?;
    let mut game = crate::game::game_tests::tests::server_game(resources);
    game.build_registries();
    game.player = None;
    Some(game)
}

/// The edit modifier held as a physical key only, with no modifiers word
/// bit: Cmd (Super) on macOS, Control elsewhere — only that one, so the
/// test fails if the platform choice is inverted. Plain `hasControlDown`
/// reads false here (the modifiers word is empty);
/// `hasControlDownWithQuirk` reads true.
pub(super) fn hold_edit_modifier(game: &mut crate::game::Game<'_>) {
    game.modifiers = winit::keyboard::ModifiersState::empty();
    if cfg!(target_os = "macos") {
        game.physical_keys.insert(KeyCode::SuperLeft);
    } else {
        game.physical_keys.insert(KeyCode::ControlLeft);
    }
}

/// The non-platform modifier held alone: the quirk mask excludes it, so
/// Backspace deletes one character, not the word.
fn hold_other_modifier(game: &mut crate::game::Game<'_>) {
    game.modifiers = winit::keyboard::ModifiersState::empty();
    if cfg!(target_os = "macos") {
        game.physical_keys.insert(KeyCode::ControlLeft);
    } else {
        game.physical_keys.insert(KeyCode::SuperLeft);
    }
}

/// `CreativeModeInventoryScreen`'s search box is an `EditBox`: a physically
/// held edit modifier word-deletes, where plain Ctrl would delete one
/// character.
#[test]
fn a_word_modifier_backspace_deletes_the_word_on_the_creative_search() {
    let mut resources = None;
    let Some(mut game) = search_game(&mut resources) else {
        return;
    };
    let tab = game
        .creative_screen
        .search_tab()
        .expect("the creative tabs have a search tab");
    game.creative_screen.select(tab);
    game.creative_screen.search.set_value("hello world");
    hold_other_modifier(&mut game);
    assert!(game.creative_search_key(KeyCode::Backspace));
    assert_eq!(
        game.creative_screen.search.value, "hello worl",
        "the non-platform modifier word-deleted; the quirk mask excludes it"
    );
    game.creative_screen.search.set_value("hello world");
    game.physical_keys.clear();
    hold_edit_modifier(&mut game);
    assert!(game.creative_search_key(KeyCode::Backspace));
    assert_eq!(game.creative_screen.search.value, "hello ");
}

/// The title screens' fields are `EditBox`es: the in-game title dispatch
/// (after a disconnect back to the title) word-deletes with a physically
/// held edit modifier, where plain Ctrl would delete one character.
#[test]
fn a_word_modifier_backspace_deletes_the_word_on_the_game_title_search() {
    let mut resources = None;
    let Some(mut game) = search_game(&mut resources) else {
        return;
    };
    let root =
        std::env::temp_dir().join(format!("horizon-editbox-quirk-game-{}", std::process::id()));
    let saves = root.join("saves");
    std::fs::create_dir_all(saves.join("World")).unwrap();
    crate::save::write_dat(
        &saves.join("World").join("level.dat"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("LevelName", Tag::String("World".into())),
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                ("GameType", Tag::Int(1)),
                ("allowCommands", Tag::Byte(1)),
                (
                    "WorldGenSettings",
                    Tag::compound([("seed", Tag::Long(123456))]),
                ),
                (
                    "Version",
                    Tag::compound([("Name", Tag::String("26.3".into()))]),
                ),
                ("UnmodeledData", Tag::Long(987654321)),
            ]),
        )]),
    )
    .unwrap();
    let mut title = horizon_client::title::Title::new(saves, &root, "");
    title.enter_singleplayer();
    title.click(240.0, 30.0, (480.0, 262.0));
    title.type_text("hello world");
    game.title = Some(title);
    hold_edit_modifier(&mut game);
    game.title_caret_key(KeyCode::Backspace);
    assert_eq!(
        game.title.as_ref().unwrap().search_text(),
        "hello ",
        "the word modifier deleted one character, not the word"
    );
    let _ = std::fs::remove_dir_all(&root);
}
