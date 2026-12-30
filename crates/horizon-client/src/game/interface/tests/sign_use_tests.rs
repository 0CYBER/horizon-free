//! `SignBlock.useWithoutItem`: the click it passes goes on to the item
//! (`ServerPlayerGameMode.useItemOn`'s `useWithoutItem` then `ItemStack.useOn`),
//! so an adventure player's `can_place_on` block places against the sign.
use horizon_client::{
    command::args::GameMode, containers::BlockEntity, items::ItemStack, mobs::Who, signs::SignData,
};
use horizon_core::nbt::Tag;

type Posted = (&'static str, [f64; 3], Option<Who>);

/// A server's game with nobody playing, or `None` without prepared resources.
fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> Option<crate::game::Game<'a>> {
    std::env::var_os("HORIZON_TEST_RESOURCES")?;
    let mut game = crate::game::game_tests::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.player = None;
    Some(game)
}

/// `stack` with a `can_place_on` component naming `block`.
fn held(name: &str, count: u32, block: &str) -> ItemStack {
    let mut stack = ItemStack::new(name, count);
    stack.data_mut().other.push((
        "minecraft:can_place_on".into(),
        Tag::compound([("blocks", Tag::List(vec![Tag::String(block.into())]))]),
    ));
    stack
}

/// An adventure player (`mayBuild` false) clicks the south side of the sign
/// at [2, 4, 3] with `stack` in hand, as `Minecraft.startUseItem` does; the
/// game events the click posted.
fn click_sign(game: &mut crate::game::Game<'_>, sign: SignData, stack: ItemStack) -> Vec<Posted> {
    click_sign_as(game, GameMode::Adventure, sign, stack)
}

/// [`click_sign`] by a player in `mode`.
fn click_sign_as(
    game: &mut crate::game::Game<'_>,
    mode: GameMode,
    sign: SignData,
    stack: ItemStack,
) -> Vec<Posted> {
    let registry = &game.pack.assets.registry;
    let sign_state = registry.default_state("minecraft:oak_sign").unwrap();
    game.world.set(2, 4, 3, sign_state).unwrap();
    game.world.set(2, 4, 4, game.res.facts().air).unwrap();
    game.world
        .block_entities
        .insert((2, 4, 3), BlockEntity::Sign(sign));
    game.set_mode(mode);
    *game.held_mut() = Some(stack);
    crate::game::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
    let hit = crate::game::Hit {
        pos: [2, 4, 3],
        face: [0, 0, 1],
        point: [2.5, 4.5, 3.9],
        inside: false,
    };
    game.with_player_actor(|g| g.use_hand(Some(&hit))).unwrap();
    crate::game::sculk::TEST_POSTED_EVENTS.with(|events| events.borrow_mut().take().unwrap())
}

/// `SignBlock.useWithoutItem` answers PASS for a sign with no click action to
/// run, that is not waxed and that a player who may not build aims at, so
/// ServerPlayerGameMode.useItemOn goes on to `ItemStack.useOn`: a
/// `can_place_on` block naming the sign places against it.
#[test]
fn an_adventure_click_on_a_sign_places_a_can_place_on_block() {
    let mut resources = None;
    let Some(mut game) = game(&mut resources) else {
        return;
    };
    let planks = game
        .pack
        .assets
        .registry
        .default_state("minecraft:oak_planks")
        .unwrap();

    let events = click_sign(
        &mut game,
        SignData::default(),
        held("minecraft:oak_planks", 2, "minecraft:oak_sign"),
    );
    assert_eq!(game.world.block(2, 4, 4), planks, "placed against the sign");
    assert_eq!(game.held().map(|s| s.count), Some(1), "one plank is used");
    assert_eq!(
        events,
        vec![("minecraft:block_place", [2.5, 4.5, 4.5], Some(Who::Player))]
    );

    // `can_place_on` names another block: nothing places and nothing is used.
    let events = click_sign(
        &mut game,
        SignData::default(),
        held("minecraft:oak_planks", 2, "minecraft:stone"),
    );
    assert_ne!(game.world.block(2, 4, 4), planks, "nothing places");
    assert_eq!(game.held().map(|s| s.count), Some(2), "nothing is used");
    assert!(events.is_empty(), "{events:?}");
}

/// The signs whose `useWithoutItem` consumes the click keep it, so the
/// `can_place_on` block is never placed: a waxed sign (its failed-interaction
/// sound) and a sign whose side runs a click command.
#[test]
fn a_waxed_sign_or_a_click_command_keeps_the_adventure_click() {
    let mut resources = None;
    let Some(mut game) = game(&mut resources) else {
        return;
    };
    let planks = game
        .pack
        .assets
        .registry
        .default_state("minecraft:oak_planks")
        .unwrap();
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();

    let waxed = SignData {
        waxed: true,
        ..SignData::default()
    };
    click_sign(
        &mut game,
        waxed,
        held("minecraft:oak_planks", 2, "minecraft:oak_sign"),
    );
    assert_ne!(game.world.block(2, 4, 4), planks, "a waxed sign keeps it");
    assert_eq!(game.held().map(|s| s.count), Some(2), "nothing is used");

    // A `run_command` line runs, and the click ends there.
    let mut command = SignData {
        allow_op_features: true,
        ..SignData::default()
    };
    command.front.click[0] = Some(Tag::compound([
        ("action", Tag::String("run_command".into())),
        (
            "command",
            Tag::String("setblock 5 4 3 minecraft:stone".into()),
        ),
    ]));
    let events = click_sign(
        &mut game,
        command,
        held("minecraft:oak_planks", 2, "minecraft:oak_sign"),
    );
    assert_eq!(game.world.block(5, 4, 3), stone, "the click command ran");
    assert_ne!(game.world.block(2, 4, 4), planks, "the command keeps it");
    assert_eq!(game.held().map(|s| s.count), Some(2), "nothing is used");
    assert!(
        !events.iter().any(|e| e.0 == "minecraft:block_place"),
        "{events:?}"
    );
}

/// A player who may build still gets PASS from `SignBlock.useWithoutItem`
/// when the editor would not open: the faced side has a line that is not
/// plain text (`SignText.hasEditableText`), or another player is editing the
/// sign (`otherPlayerIsEditingSign`). The held block then places against the
/// sign; a plain sign nobody edits opens the editor and keeps the click.
#[test]
fn a_sign_a_builder_cannot_edit_passes_the_click_to_the_held_block() {
    let mut resources = None;
    let Some(mut game) = game(&mut resources) else {
        return;
    };
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();

    let mut translated = SignData::default();
    translated.front.lines[0] = "Stick".into();
    translated.front.saved[0] = Some(horizon_client::signs::SavedLine {
        text: "Stick".into(),
        component: Tag::compound([("translate", Tag::String("item.minecraft.stick".into()))]),
    });
    let events = click_sign_as(
        &mut game,
        GameMode::Survival,
        translated,
        ItemStack::new("minecraft:stone", 2),
    );
    assert_eq!(game.world.block(2, 4, 4), stone, "placed against the sign");
    assert_eq!(game.held().map(|s| s.count), Some(1), "one stone is used");
    assert!(
        events.iter().any(|e| e.0 == "minecraft:block_place"),
        "{events:?}"
    );

    let edited = SignData {
        allowed_editor: Some(0x1234_5678_9abc_def0),
        ..SignData::default()
    };
    click_sign_as(
        &mut game,
        GameMode::Survival,
        edited,
        ItemStack::new("minecraft:stone", 2),
    );
    assert_eq!(
        game.world.block(2, 4, 4),
        stone,
        "placed beside another's editor"
    );
    assert_eq!(game.held().map(|s| s.count), Some(1), "one stone is used");

    // A plain sign nobody edits: the editor opens and the click ends there.
    click_sign_as(
        &mut game,
        GameMode::Survival,
        SignData::default(),
        ItemStack::new("minecraft:stone", 2),
    );
    assert_ne!(game.world.block(2, 4, 4), stone, "the editor keeps it");
    assert_eq!(game.held().map(|s| s.count), Some(2), "nothing is used");
}

/// #19359: the control socket's `signedit` reserves the sign for the
/// acting player (`SignBlock.openTextEdit`), so the close that sends the
/// text is not refused as a non-editor's update.
#[test]
fn signedit_reserves_the_editor_and_close_saves() {
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    let mut resources = None;
    let Some(mut game) = game(&mut resources) else {
        return;
    };
    let sign_state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:oak_sign")
        .unwrap();
    game.world.set(2, 4, 3, sign_state).unwrap();
    game.world
        .block_entities
        .insert((2, 4, 3), BlockEntity::Sign(SignData::default()));
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 4.0, 6.5)).unwrap());

    let (reply_tx, _reply_rx) = std::sync::mpsc::channel();
    game.render_command(&["signedit", "2", "4", "3"], &reply_tx)
        .unwrap();
    assert!(game.sign_edit.is_some(), "the editor opened");
    let reserved = matches!(
        game.world.block_entities.get(&(2, 4, 3)),
        Some(BlockEntity::Sign(sign)) if sign.allowed_editor.is_some()
    );
    assert!(reserved, "the acting player is the sign's editor");

    game.sign_input(None, Some("hello"));
    game.close_sign_editor();
    let Some(BlockEntity::Sign(sign)) = game.world.block_entities.get(&(2, 4, 3)) else {
        panic!("the sign is gone");
    };
    assert_eq!(sign.front.lines[0], "hello", "the close saved the text");
    assert!(
        sign.allowed_editor.is_none(),
        "the close released the editor"
    );
}

/// `TextFieldHelper.keyPressed` word-steps on `hasControlDownWithQuirk`
/// (Cmd on macOS, Ctrl elsewhere), so on a sign line the word modifier
/// held as a physical key with no modifier word bit word-deletes, where
/// plain `hasControlDown` would delete one character.
#[test]
fn a_word_modifier_backspace_deletes_the_word_on_a_sign() {
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    use winit::keyboard::KeyCode;
    let mut resources = None;
    let Some(mut game) = game(&mut resources) else {
        return;
    };
    let sign_state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:oak_sign")
        .unwrap();
    game.world.set(2, 4, 3, sign_state).unwrap();
    game.world
        .block_entities
        .insert((2, 4, 3), BlockEntity::Sign(SignData::default()));
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 4.0, 6.5)).unwrap());

    let (reply_tx, _reply_rx) = std::sync::mpsc::channel();
    game.render_command(&["signedit", "2", "4", "3"], &reply_tx)
        .unwrap();
    assert!(game.sign_edit.is_some(), "the editor opened");

    game.sign_input(None, Some("hello world"));
    // The quirk modifier on either platform, held physically only: Cmd
    // (Super) on macOS, Control elsewhere.
    game.physical_keys.insert(KeyCode::SuperLeft);
    game.physical_keys.insert(KeyCode::ControlLeft);
    game.sign_input(Some(KeyCode::Backspace), None);
    game.close_sign_editor();

    let Some(BlockEntity::Sign(sign)) = game.world.block_entities.get(&(2, 4, 3)) else {
        panic!("the sign is gone");
    };
    assert_eq!(
        sign.front.lines[0], "hello ",
        "the word modifier deleted one character, not the word"
    );
}
