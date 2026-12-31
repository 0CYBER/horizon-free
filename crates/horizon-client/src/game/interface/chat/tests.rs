use super::*;

/// `Minecraft.computeChatAbilities`: a profile without `CHAT_ALLOWED`
/// (landed through the fetched account status) takes the chat and
/// player messages on a multiplayer server — commands and system
/// messages stay — and does not apply in a single-player world. The
/// account status and the social flags are process-wide, so the test
/// runs alone in its process.
#[test]
#[ignore = "daily"]
fn a_profile_without_chat_is_restricted_only_on_a_multiplayer_server() {
    crate::game::in_own_process(
        "game::chat::tests::a_profile_without_chat_is_restricted_only_on_a_multiplayer_server",
        a_profile_without_chat_is_restricted_only_on_a_multiplayer_server_isolated,
    );
}

fn a_profile_without_chat_is_restricted_only_on_a_multiplayer_server_isolated() {
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        let was_allowed = horizon_client::social::chat_allowed();
        horizon_client::social::set_chat_allowed(true);
        crate::title::set_account_status_for_test(horizon_client::ban_notice::AccountStatus {
            properties: horizon_client::ban_notice::UserProperties {
                chat_allowed: false,
                ..Default::default()
            },
            ..Default::default()
        });
        crate::title::apply_fetched_account_properties();
        crate::title::clear_account_status_for_test();
        assert!(
            !horizon_client::social::chat_allowed(),
            "the fetched status landed the profile flag"
        );
        // No server: the profile restriction does not apply.
        assert!(
            game.chat_abilities().allows("hi"),
            "single player: chat open"
        );
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "ProfileChat").unwrap();
        let abilities = game.chat_abilities();
        assert!(!abilities.send_messages, "the profile takes the chat");
        assert!(!abilities.receive_player_messages);
        assert!(abilities.send_commands, "commands stay");
        assert!(abilities.receive_system_messages, "system messages stay");
        horizon_client::social::set_chat_allowed(true);
        let abilities = game.chat_abilities();
        assert!(abilities.send_messages && abilities.receive_player_messages);
        // The widget caches the abilities from the connect: the flag
        // changing mid-session reaches its receiving filter only on a
        // refresh, which the account-fetch polls now make.
        game.refresh_chat_abilities();
        assert!(
            game.ui.chat.shows(ChatSource::Player),
            "the refresh shows player messages again"
        );
        horizon_client::social::set_chat_allowed(false);
        game.refresh_chat_abilities();
        assert!(
            !game.ui.chat.shows(ChatSource::Player),
            "the refresh hides them when the profile flag lands"
        );
        assert!(
            game.ui.chat.shows(ChatSource::Server),
            "system messages stay"
        );
        horizon_client::social::set_chat_allowed(was_allowed);
    });
}

#[test]
fn a_typed_profiler_is_the_clients_unless_the_server_owns_the_name() {
    let vanilla = horizon_client::command::vanilla::game_dispatcher();
    let ours = vanilla.with_profiler();
    assert_eq!(
        super::horizon_profiler_args("/profiler share", Some(&ours)),
        Some(" share")
    );
    assert_eq!(super::horizon_profiler_args("/profiler", None), Some(""));
    assert_eq!(
        super::horizon_profiler_args("/profilers", Some(&ours)),
        None
    );
    let mut server = vanilla.clone();
    let node = server.literal(0, "profiler");
    server.executes(node, "server:profiler");
    let theirs = server.with_profiler();
    assert_eq!(
        super::horizon_profiler_args("/profiler share", Some(&theirs)),
        None
    );
}

/// A mod's text reaches the chat box as typing would leave it: emoji and
/// accents stay, control characters, DEL and the section sign go.
#[test]
fn canceled_screenshot_keeps_a_custom_line_or_the_default_reason() {
    let custom = Text::literal("kept");
    assert_eq!(screenshot_cancel_line(Some(custom.clone())), Some(custom));
    assert_eq!(
        screenshot_cancel_line(None),
        Some(Text::translate(
            "screenshot.failure",
            &[Text::translate("horizon.screenshot.canceled", &[])]
        ))
    );
}

/// A cancel with an empty literal message posts no line: the mod took the pixels for itself.
#[test]
fn canceled_screenshot_with_an_empty_message_posts_no_line() {
    assert_eq!(screenshot_cancel_line(Some(Text::literal(""))), None);
    assert!(screenshot_cancel_line(Some(Text::literal(" "))).is_some());
    // A translation that renders to nothing is still a message the mod asked for.
    let blank = Text::translate_with_fallback("u4.no_such_key", "", &[]);
    assert!(blank.plain().is_empty());
    assert!(screenshot_cancel_line(Some(blank)).is_some());
}

/// An F2 shot with an HDR copy links both files; one without links the SDR file alone,
/// in vanilla's line.
#[test]
fn a_screenshot_line_links_the_hdr_copy_only_when_one_was_written() {
    let sdr = std::path::Path::new("screenshots/shot.png");
    let hdr = std::path::Path::new("screenshots/shot-hdr.png");
    let link = |name: &str, file: &str| {
        Text::styled(
            name.to_owned(),
            Style {
                underlined: Some(true),
                click: Some(ClickEvent::OpenFile(file.into())),
                ..Style::default()
            },
        )
    };
    let plain = screenshot_saved_line(sdr, None);
    assert_eq!(
        plain,
        Text::translate(
            "screenshot.success",
            &[link("shot.png", "screenshots/shot.png")]
        )
    );
    let both = screenshot_saved_line(sdr, Some(hdr));
    assert_eq!(
        both,
        Text::translate(
            "horizon.screenshot.success_hdr",
            &[
                link("shot.png", "screenshots/shot.png"),
                link("shot-hdr.png", "screenshots/shot-hdr.png")
            ]
        )
    );
    use horizon_client::lang;
    let mut en_us = std::collections::HashMap::new();
    lang::read_lang_file(
        include_bytes!("../../../../assets/horizon/lang/en_us.json"),
        &mut en_us,
    );
    // A text renders its translation when it is made.
    let (shown, missing) = lang::scoped(lang::Language::of("en_us", en_us), || {
        screenshot_saved_line(sdr, Some(hdr)).plain()
    });
    assert_eq!(shown, "Saved screenshot as shot.png and shot-hdr.png");
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
#[ignore = "daily"]
fn native_persistent_components_are_available_to_give() {
    horizon_protocol::item::custom::install(1000, vec!["example:marker".into()]).unwrap();
    super::super::native_entity_refs::tests::with_game(|game| {
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::ZERO,
            )
            .unwrap(),
        );
        game.build_registries();
        game.build_registries();
        game.ui.registries.permission = 4;
        assert_eq!(
            game.ui
                .registries
                .persistent_components
                .iter()
                .filter(|id| *id == "example:marker")
                .count(),
            1
        );
        let mut suggestions =
            horizon_command::SuggestionsBuilder::new("minecraft:apple[example:", 0);
        horizon_command::item::suggest_stack(&mut suggestions, &game.ui.registries);
        assert!(
            suggestions
                .out
                .iter()
                .any(|entry| entry.text == "example:marker=")
        );
        assert!(game.run_command("give @s minecraft:apple[example:marker={probe:1}]"));
        let item = game
            .inventory
            .iter()
            .flatten()
            .find(|item| &*item.item == "minecraft:apple")
            .unwrap();
        assert_eq!(
            item.data().and_then(|data| data.other("example:marker")),
            Some(&horizon_core::nbt::Tag::compound([(
                "probe",
                horizon_core::nbt::Tag::Int(1)
            )]))
        );
        assert!(!game.run_command("give @s minecraft:apple[minecraft:creative_slot_lock={}]"));
    });
}

/// `ChatScreen.shouldDiscardDraft`.
#[test]
fn draft_discard_follows_the_exit_reason() {
    assert!(!should_discard_draft(ChatExit::Interrupted, false));
    assert!(!should_discard_draft(ChatExit::Interrupted, true));
    assert!(should_discard_draft(ChatExit::Intentional, false));
    assert!(!should_discard_draft(ChatExit::Intentional, true));
    assert!(should_discard_draft(ChatExit::Done, true));
}

/// `Screenshot.getFile` picks the first free name of the second; an F2
/// screenshot still being written on its thread has no file yet, so a
/// second press in the same second takes the next name, not the same one.
#[test]
fn a_screenshot_being_written_keeps_its_name() {
    let dir = std::env::temp_dir().join(format!("horizon-shots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let first = screenshot_name(&dir, &[]);
    let second = screenshot_name(&dir, &[dir.join(&first)]);
    assert_ne!(first, second);
    // Unless the clock turned to the next second in between.
    let same_second = second.starts_with(first.trim_end_matches(".png"));
    assert!(
        !same_second || second == first.replace(".png", "_2.png"),
        "{second}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn resource_ids_are_listed_once_per_root() {
    let root = std::env::temp_dir().join(format!("horizon-ids-{}", std::process::id()));
    let recipe = root.join("data/minecraft/recipe");
    std::fs::create_dir_all(recipe.join("sub")).unwrap();
    std::fs::write(recipe.join("b.json"), "{}").unwrap();
    std::fs::write(recipe.join("sub/a.json"), "{}").unwrap();
    std::fs::write(recipe.join("notes.txt"), "").unwrap();
    let first = resource_ids(&root);
    assert_eq!(first.recipes, ["minecraft:b", "minecraft:sub/a"]);
    std::fs::write(recipe.join("c.json"), "{}").unwrap();
    assert!(Arc::ptr_eq(&first, &resource_ids(&root)));
    let _ = std::fs::remove_dir_all(&root);
}

/// A content mod's recipes are suggested with vanilla's, so `/recipe`
/// offers the ids the recipe index knows.
#[test]
fn recipes_of_every_namespace_are_listed() {
    let root = std::env::temp_dir().join(format!("horizon-recipe-ids-{}", std::process::id()));
    for dir in ["data/minecraft/recipe", "data/mymod/recipe/press"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("data/minecraft/recipe/stick.json"), "{}").unwrap();
    std::fs::write(root.join("data/mymod/recipe/press/iron.json"), "{}").unwrap();
    assert_eq!(
        resource_ids(&root).recipes,
        ["minecraft:stick", "mymod:press/iron"]
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Only the overworld clock's timelines count; a marker is a bare tick
/// count (hidden from commands) or an object that may show itself.
#[test]
fn overworld_timelines_and_markers() {
    let root = std::env::temp_dir().join(format!("horizon-timelines-{}", std::process::id()));
    let dir = root.join("data/minecraft/timeline");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("day.json"),
        r#"{"clock":"minecraft:overworld","period_ticks":24000,
            "time_markers":{"minecraft:noon":6000,
            "minecraft:night":{"ticks":13000,"show_in_commands":true}}}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("other.json"),
        r#"{"clock":"minecraft:the_end","time_markers":{"minecraft:x":1}}"#,
    )
    .unwrap();
    std::fs::write(dir.join("broken.json"), "{").unwrap();
    let (timelines, markers) = overworld_timelines(&root);
    assert_eq!(timelines, [("minecraft:day".to_owned(), Some(24000))]);
    let mut markers: Vec<_> = markers
        .iter()
        .map(|(name, m)| (name.as_str(), m.ticks, m.period, m.show))
        .collect();
    markers.sort();
    assert_eq!(
        markers,
        [
            ("minecraft:night", 13000, Some(24000), true),
            ("minecraft:noon", 6000, Some(24000), false),
        ]
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The export is read once per folder; a folder without one stays without.
#[test]
fn command_exports_are_read_once_per_folder() {
    let dir = std::env::temp_dir().join(format!("horizon-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("command-registries.json"), r#"{"effects":["a"]}"#).unwrap();
    let first = command_export(&dir, true).unwrap();
    assert_eq!(first.effects, ["a"]);
    std::fs::write(dir.join("command-registries.json"), "{}").unwrap();
    assert!(Arc::ptr_eq(&first, &command_export(&dir, true).unwrap()));
    assert!(command_export(&dir.join("missing"), true).is_none());
    // A dedicated server's read is not kept.
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(
        other.join("command-registries.json"),
        r#"{"effects":["b"]}"#,
    )
    .unwrap();
    let once = command_export(&other, false).unwrap();
    assert_eq!(once.effects, ["b"]);
    assert!(!Arc::ptr_eq(&once, &command_export(&other, false).unwrap()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A client command's usage becomes real nodes in the chat tree: its
/// argument is parsed (a wrong shape is red, as a vanilla command's would
/// be) and a run goes to `native_command` with the line as typed.
#[test]
fn a_client_commands_usage_is_parsed_by_the_chat_tree() {
    let reg = Registries::default();
    let vanilla = horizon_client::command::vanilla::game_dispatcher();
    let commands = [mod_api::Command::new("xmode <mode:word>")];
    let arguments = super::super::native_server::command_arguments();
    let (tree, _, problems) = super::super::native_server::command_tree(
        &commands,
        |name| vanilla.find(name).is_some(),
        &arguments,
    );
    assert!(problems.is_empty(), "{problems:?}");
    let mut chat = vanilla.clone();
    super::super::native_server::register_dispatcher(
        &mut chat,
        &tree,
        horizon_client::command::MOD_COMMAND,
        &arguments,
    );
    let parse = chat.parse("xmode fast", &reg);
    assert_eq!(
        parse.executable().unwrap().1,
        horizon_client::command::MOD_COMMAND
    );
    assert!(
        chat.parse("xmode", &reg).executable().is_err(),
        "needs its mode"
    );
    assert!(
        chat.parse("xmode fast extra", &reg).executable().is_err(),
        "one word, not two"
    );
    // A name the game has is not taken over.
    let (_, _, problems) = super::super::native_server::command_tree(
        &[mod_api::Command::new("help <x:word>")],
        |name| vanilla.find(name).is_some(),
        &arguments,
    );
    assert_eq!(problems.len(), 1);
}

#[test]
fn client_command_levels_withhold_above_permission_and_allow_at_or_below() {
    let vanilla = horizon_client::command::vanilla::game_dispatcher();
    let commands = [
        mod_api::Command::op("cop", 2),
        mod_api::Command::new("cmix public"),
        mod_api::Command::op("cmix admin", 2),
    ];
    let arguments = super::super::native_server::command_arguments();
    let (tree, _, problems) = super::super::native_server::command_tree(
        &commands,
        |name| vanilla.find(name).is_some(),
        &arguments,
    );
    assert!(problems.is_empty(), "{problems:?}");
    let mut chat = vanilla.clone();
    super::super::native_server::register_dispatcher(
        &mut chat,
        &tree,
        horizon_client::command::MOD_COMMAND,
        &arguments,
    );

    let suggestions = |input: &str, permission: u8| {
        let reg = Registries {
            permission,
            ..Default::default()
        };
        let parse = chat.parse(input, &reg);
        chat.client_suggestions(&parse, input.len(), &reg)
            .1
            .into_iter()
            .map(|s| s.text)
            .collect::<Vec<_>>()
    };

    // Below level 2: `cop` and `cmix admin` neither complete nor parse as executable,
    // while `cmix public` does.
    let reg0 = Registries {
        permission: 0,
        ..Default::default()
    };
    assert!(!suggestions("co", 0).contains(&"cop".to_owned()));
    assert!(chat.parse("cop", &reg0).executable().is_err());
    assert_eq!(suggestions("cmix ", 0), vec!["public"]);
    assert!(chat.parse("cmix admin", &reg0).executable().is_err());
    assert_eq!(
        chat.parse("cmix public", &reg0).executable().unwrap().1,
        horizon_client::command::MOD_COMMAND
    );

    // At level 2 (and above): `cop` and `cmix admin` both complete and parse as executable.
    for permission in [2u8, 4] {
        let reg = Registries {
            permission,
            ..Default::default()
        };
        assert!(suggestions("co", permission).contains(&"cop".to_owned()));
        assert_eq!(
            chat.parse("cop", &reg).executable().unwrap().1,
            horizon_client::command::MOD_COMMAND
        );
        assert_eq!(suggestions("cmix ", permission), vec!["admin", "public"]);
        assert_eq!(
            chat.parse("cmix admin", &reg).executable().unwrap().1,
            horizon_client::command::MOD_COMMAND
        );
    }

    // Execution withholding check mirrors completion: withheld below level, allowed at/above.
    let mut reg = Registries {
        permission: 0,
        ..Default::default()
    };
    assert!(super::super::native_hooks::client_command_withheld_in(
        &chat, &mut reg, "cop"
    ));
    assert!(super::super::native_hooks::client_command_withheld_in(
        &chat,
        &mut reg,
        "cmix admin"
    ));
    assert!(!super::super::native_hooks::client_command_withheld_in(
        &chat,
        &mut reg,
        "cmix public"
    ));
    assert!(!super::super::native_hooks::client_command_withheld_in(
        &chat,
        &mut reg,
        "unregistered_cmd"
    ));
    reg.permission = 2;
    assert!(!super::super::native_hooks::client_command_withheld_in(
        &chat, &mut reg, "cop"
    ));
    assert!(!super::super::native_hooks::client_command_withheld_in(
        &chat,
        &mut reg,
        "cmix admin"
    ));
}

#[test]
fn a_mod_cannot_restrict_the_built_in_studio_root() {
    let vanilla = horizon_client::command::vanilla::game_dispatcher();
    let commands = [
        mod_api::Command::op("studio secret", 2),
        mod_api::Command::op("cop", 2),
    ];
    let arguments = super::super::native_server::command_arguments();
    let (tree, _, problems) = super::super::native_server::command_tree(
        &commands,
        |name| client_root_reserved(vanilla, name),
        &arguments,
    );
    assert_eq!(problems.len(), 1, "{problems:?}");
    let mut chat = vanilla.clone();
    super::super::native_server::register_dispatcher(
        &mut chat,
        &tree,
        horizon_client::command::MOD_COMMAND,
        &arguments,
    );
    let chat = with_studio_commands(&chat);
    let reg0 = Registries {
        permission: 0,
        ..Default::default()
    };
    // The built-in `studio` still completes and runs at level 0: the levelled mod
    // usage under its root was left out instead of restricting it.
    let parse = chat.parse("stu", &reg0);
    assert!(
        chat.client_suggestions(&parse, 3, &reg0)
            .1
            .iter()
            .any(|s| s.text == "studio")
    );
    assert_eq!(
        chat.parse("studio record", &reg0).executable().unwrap().1,
        horizon_client::command::MOD_COMMAND
    );
    // A non-colliding levelled root keeps its level.
    assert!(chat.parse("cop", &reg0).executable().is_err());
}

#[test]
#[ignore = "daily"]
fn studio_is_in_the_client_chat_tree_without_a_mod_registering_it() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let tree = game.chat_tree_for(None);
        let reg = Registries::default();
        assert!(tree.find("studio").is_some());
        assert_eq!(
            tree.parse("studio start", &reg).executable().unwrap().1,
            horizon_client::command::MOD_COMMAND
        );
        let parse = tree.parse("stu", &reg);
        let offered = tree.client_suggestions(&parse, 3, &reg).1;
        assert!(offered.iter().any(|s| s.text == "studio"));
    });
}

/// A native mod's command is in the tree the chat box uses (arismoko/horizon#456): known
/// rather than red, and offered as it types. With no mod claiming one the
/// tree is the game's own, as it was before the mods were asked.
#[test]
fn native_mod_commands_join_the_chat_tree() {
    let reg = Registries::default();
    let vanilla = horizon_client::command::vanilla::game_dispatcher();
    let plain = with_native_commands(vanilla, &[]);
    assert_eq!(plain.nodes.len(), vanilla.nodes.len());
    assert!(plain.find("flyspeed").is_none());
    let tree = with_native_commands(vanilla, &["flyspeed"]);
    assert!(tree.find("flyspeed").is_some());
    // The rest of the line goes to the mod, as `native_command` gets it.
    let parse = tree.parse("flyspeed 4", &reg);
    assert_eq!(
        parse.executable().unwrap().1,
        horizon_client::command::MOD_COMMAND
    );
    let parse = tree.parse("fly", &reg);
    let offered: Vec<String> = tree
        .client_suggestions(&parse, 3, &reg)
        .1
        .into_iter()
        .map(|s| s.text)
        .collect();
    assert!(offered.contains(&"flyspeed".to_owned()), "{offered:?}");
    // A name the game has keeps that command: the chat still knows it.
    let shared = with_native_commands(vanilla, &["help"]);
    assert!(shared.find("help").is_some());
    assert_eq!(
        shared.parse("help", &reg).executable().map(|e| e.1),
        vanilla.parse("help", &reg).executable().map(|e| e.1)
    );
    assert_eq!(shared.nodes.len(), vanilla.nodes.len());
}

#[test]
fn studio_command_tree_suggests_subcommands_and_arguments() {
    let reg = Registries::default();
    let base = horizon_client::command::vanilla::game_dispatcher();
    let tree = with_studio_commands(base);
    let suggestions = |input: &str| {
        let parse = tree.parse(input, &reg);
        tree.client_suggestions(&parse, input.len(), &reg)
            .1
            .into_iter()
            .map(|suggestion| suggestion.text)
            .collect::<Vec<_>>()
    };

    assert_eq!(suggestions("studio "), ["record", "replay"]);
    assert_eq!(suggestions("studio record "), ["start", "status", "stop"]);
    assert_eq!(
        suggestions("studio replay "),
        [
            "close", "open", "pause", "resume", "seek", "speed", "status"
        ]
    );
    assert_eq!(
        tree.parse("studio replay open some-recording.mcpr", &reg)
            .executable()
            .unwrap()
            .1,
        MOD_COMMAND
    );
}

/// When `entity_types` is empty (no `entity-types.json`), fallback includes
/// standard mobs, non-mob entities, and `wind_charge` / `breeze_wind_charge`.
#[test]
fn summonable_entities_empty_fallback_includes_mobs_and_non_mobs() {
    let mobs = ["cow", "zombie", "skeleton"];
    let summonable = summonable_entities(&[], mobs);
    assert!(summonable.contains(&"minecraft:cow".to_string()));
    assert!(summonable.contains(&"minecraft:zombie".to_string()));
    assert!(summonable.contains(&"minecraft:skeleton".to_string()));
    assert!(summonable.contains(&"minecraft:item".to_string()));
    assert!(summonable.contains(&"minecraft:arrow".to_string()));
    assert!(summonable.contains(&"minecraft:lightning_bolt".to_string()));
    assert!(summonable.contains(&"minecraft:minecart".to_string()));
    assert!(summonable.contains(&"minecraft:wind_charge".to_string()));
    assert!(summonable.contains(&"minecraft:breeze_wind_charge".to_string()));
}

/// Non-summonables `minecraft:player` and `minecraft:fishing_bobber` are
/// never included in `reg.summonable`.
#[test]
fn summonable_entities_never_includes_player_or_fishing_bobber() {
    let all_types = vec![
        "minecraft:cow".to_string(),
        "minecraft:player".to_string(),
        "minecraft:fishing_bobber".to_string(),
        "minecraft:wind_charge".to_string(),
    ];
    let summonable = summonable_entities(&all_types, &[] as &[&str]);
    assert!(!summonable.contains(&"minecraft:player".to_string()));
    assert!(!summonable.contains(&"minecraft:fishing_bobber".to_string()));
    assert!(summonable.contains(&"minecraft:cow".to_string()));
    assert!(summonable.contains(&"minecraft:wind_charge".to_string()));

    let fallback = summonable_entities(&[], ["player", "fishing_bobber", "zombie"]);
    assert!(!fallback.contains(&"minecraft:player".to_string()));
    assert!(!fallback.contains(&"minecraft:fishing_bobber".to_string()));
    assert!(fallback.contains(&"minecraft:zombie".to_string()));
}

/// `minecraft:wind_charge` and `minecraft:breeze_wind_charge` are in
/// `reg.summonable`, and `/summon wind` or `/summon minecraft:wind_charg`
/// suggest them via `Suggests::SummonableEntities` / `resource_matches`.
#[test]
fn summonable_entities_suggests_wind_charge_variants() {
    let all_types = vec![
        "minecraft:wind_charge".to_string(),
        "minecraft:breeze_wind_charge".to_string(),
        "minecraft:zombie".to_string(),
    ];
    let summonable = summonable_entities(&all_types, &[] as &[&str]);
    assert!(summonable.contains(&"minecraft:wind_charge".to_string()));
    assert!(summonable.contains(&"minecraft:breeze_wind_charge".to_string()));

    assert!(horizon_client::command::args::resource_matches(
        "wind",
        "minecraft:wind_charge"
    ));
    assert!(horizon_client::command::args::resource_matches(
        "wind",
        "minecraft:breeze_wind_charge"
    ));
    assert!(horizon_client::command::args::resource_matches(
        "minecraft:wind_charg",
        "minecraft:wind_charge"
    ));
    assert!(!horizon_client::command::args::resource_matches(
        "minecraft:wind_charg",
        "minecraft:breeze_wind_charge"
    ));

    let reg = Registries {
        permission: 2,
        summonable,
        ..Default::default()
    };
    let vanilla = horizon_client::command::vanilla::game_dispatcher();

    let parse = vanilla.parse("summon wind", &reg);
    let (_range, suggestions) = vanilla.client_suggestions(&parse, "summon wind".len(), &reg);
    let texts: Vec<String> = suggestions.into_iter().map(|s| s.text).collect();
    assert!(texts.contains(&"minecraft:wind_charge".to_string()));
    assert!(texts.contains(&"minecraft:breeze_wind_charge".to_string()));

    let parse = vanilla.parse("summon minecraft:wind_charg", &reg);
    let (_range, suggestions) =
        vanilla.client_suggestions(&parse, "summon minecraft:wind_charg".len(), &reg);
    let texts: Vec<String> = suggestions.into_iter().map(|s| s.text).collect();
    assert_eq!(texts, vec!["minecraft:wind_charge".to_string()]);
}

/// `Registries::fill_from_export` and `fill_from_exported` populate
/// `self.summonable` and `self.entity_types` when present in export JSON,
/// and sort/dedup properly.
#[test]
fn export_propagation_populates_and_dedups_summonable_and_entity_types() {
    let export_json = serde_json::json!({
        "summonable": [
            "minecraft:zombie",
            "minecraft:arrow",
            "minecraft:zombie",
            "minecraft:wind_charge"
        ],
        "entity_types": [
            "minecraft:zombie",
            "minecraft:player",
            "minecraft:arrow",
            "minecraft:zombie"
        ]
    });
    let mut reg = Registries::default();
    reg.fill_from_export(&export_json);
    assert_eq!(
        reg.summonable,
        vec![
            "minecraft:arrow".to_string(),
            "minecraft:wind_charge".to_string(),
            "minecraft:zombie".to_string(),
        ]
    );
    assert_eq!(
        reg.entity_types,
        vec![
            "minecraft:arrow".to_string(),
            "minecraft:player".to_string(),
            "minecraft:zombie".to_string(),
        ]
    );

    let mut dest = Registries::default();
    dest.fill_from_exported(&reg);
    assert_eq!(dest.summonable, reg.summonable);
    assert_eq!(dest.entity_types, reg.entity_types);

    let mut prefilled = Registries {
        summonable: vec!["minecraft:pig".to_string()],
        entity_types: vec!["minecraft:pig".to_string()],
        ..Default::default()
    };
    prefilled.fill_from_exported(&reg);
    assert_eq!(prefilled.summonable, vec!["minecraft:pig".to_string()]);
    assert_eq!(prefilled.entity_types, vec!["minecraft:pig".to_string()]);
}

/// The sleeper's chat: Leave Bed is a button target for the pad and the
/// keyboard, right above the chat box, and the D-pad steps between the
/// two.
#[test]
fn leave_bed_is_a_focus_target_above_the_chat_box() {
    use super::super::key_focus;
    use horizon_client::{
        font::Font,
        gamepad::{Button, focus_step_strict},
        widgets::Kind,
    };
    use std::collections::HashMap;
    // The missing-glyph metrics measure without game assets.
    let font = Font::load(
        &horizon_assets::resource_source::ResourceSource::default(),
        &HashMap::new(),
        &[],
        (1, 1),
        (0, 0),
        horizon_client::hud::Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 1,
            h: 1,
        },
    );
    let m = Measure(&font);
    let registries = Registries::default();
    let c = Commands {
        dispatcher: horizon_client::command::vanilla::game_dispatcher(),
        registries: &registries,
    };
    let (width, height) = (427.0, 240.0);
    let mut screen = ChatScreen::new(
        &m,
        &c,
        "",
        false,
        0,
        width as i32,
        height as i32,
        ChatAbilities::new(ChatVisibility::Full),
    );
    screen.draw(&m, (0, 0), 0, 0);
    let (x, y, w, h) = Game::leave_bed_button(width, height);
    Game::leave_bed_draws(&m, (0, 0), (x, y, w, h));
    horizon_client::widgets::end_frame(u64::MAX);

    let targets = key_focus::drawn_targets();
    let bed = targets
        .iter()
        .copied()
        .find(|t| t.rect == [x as f32, y as f32, w as f32, h as f32])
        .expect("Leave Bed is a focus target");
    assert_eq!(bed.kind, Kind::Button);
    assert!(key_focus::keyboard_targets(targets.clone(), false, true).contains(&bed));
    let field = targets
        .iter()
        .copied()
        .find(|t| t.kind == Kind::Field)
        .expect("the chat box is a focus target");
    let rects: Vec<_> = targets.iter().map(|t| t.rect).collect();
    let step = |from: [f32; 4], button| focus_step_strict(from, button, &rects).map(|i| targets[i]);
    assert_eq!(step(field.rect, Button::DPadUp), Some(bed));
    assert_eq!(step(bed.rect, Button::DPadDown), Some(field));
}
