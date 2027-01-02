use super::{args::*, vanilla, *};

#[test]
fn tag_remove_local_completion_does_not_wait_for_server() {
    let mut tree = vanilla::game_dispatcher().clone();
    let input = "tag @s remove ";
    let registries = reg();
    let parse = tree.parse(input, &registries);
    let (_, suggestions, ask) = tree.client_suggestions_asking(&parse, input.len(), &registries);
    assert!(!ask);
    assert!(suggestions.is_empty());
    let (parent, _, _) = parse.context.suggestion_context(input.len());
    assert!(
        tree.smart_usage(parent, registries.permission)
            .iter()
            .any(|(_, usage)| usage == "<name>")
    );

    let name = tree.nodes[parent].children[0];
    tree.nodes[name].suggests = Some(Suggests::AskServer);
    let parse = tree.parse(input, &registries);
    assert!(
        tree.client_suggestions_asking(&parse, input.len(), &registries)
            .2
    );
}

fn reg() -> Registries {
    let mut r = Registries {
        permission: 4,
        ..Registries::default()
    };
    r.items = vec![
        "minecraft:diamond".into(),
        "minecraft:diamond_sword".into(),
        "minecraft:stone".into(),
    ];
    r.blocks.insert("minecraft:stone".into(), vec![]);
    r.blocks.insert(
        "minecraft:oak_stairs".into(),
        vec![
            ("facing".into(), vec!["north".into(), "south".into()]),
            ("half".into(), vec!["top".into(), "bottom".into()]),
        ],
    );
    r.summonable = vec!["minecraft:pig".into(), "minecraft:zombie".into()];
    r.entity_types = vec![
        "minecraft:pig".into(),
        "minecraft:player".into(),
        "minecraft:zombie".into(),
    ];
    r.players = vec!["Player".into()];
    r.dimensions = vec!["minecraft:overworld".into()];
    r.time_markers = vec!["minecraft:day".into(), "minecraft:noon".into()];
    // The registry elements the commands below name (vanilla checks them while parsing).
    let mut registry = |name: &str, ids: &[&str]| {
        r.by_registry.insert(
            name.into(),
            RegistryIds {
                ids: ids.iter().map(|s| (*s).to_owned()).collect(),
                tags: Vec::new(),
            },
        );
    };
    registry(
        "minecraft:worldgen/biome",
        &["minecraft:desert", "minecraft:plains"],
    );
    registry(
        "minecraft:damage_type",
        &["minecraft:fall", "minecraft:magic"],
    );
    registry(
        "minecraft:attribute",
        &["minecraft:max_health", "minecraft:scale"],
    );
    registry("minecraft:item_modifier", &["a:b"]);
    registry("minecraft:predicate", &["a:b"]);
    registry(
        "minecraft:loot_table",
        &[
            "minecraft:chests/simple_dungeon",
            "minecraft:chests/x",
            "minecraft:gameplay/fishing",
        ],
    );
    registry(
        "minecraft:entity_type",
        &["minecraft:pig", "minecraft:player", "minecraft:zombie"],
    );
    registry(
        "minecraft:item",
        &[
            "minecraft:diamond",
            "minecraft:diamond_sword",
            "minecraft:stone",
        ],
    );
    registry("minecraft:recipe", &["minecraft:stick"]);
    registry("minecraft:advancement", &["minecraft:story/root"]);
    registry(
        "minecraft:worldgen/structure",
        &["minecraft:village_plains"],
    );
    r
}
fn run_on(tree: &Dispatcher, input: &str) -> CmdResult<(String, Vec<String>)> {
    let reg = reg();
    let parse = tree.parse(input, &reg);
    let (ctx, id) = parse.executable()?;
    Ok((
        id.to_owned(),
        ctx.args.iter().map(|a| a.name.clone()).collect(),
    ))
}

fn run(input: &str) -> CmdResult<(String, Vec<String>)> {
    run_on(vanilla::dispatcher(), input)
}

fn suggest_on(d: &Dispatcher, reg: &Registries, input: &str) -> Vec<String> {
    let parse = d.parse(input, reg);
    d.suggestions(&parse, input.len(), reg)
        .1
        .into_iter()
        .map(|s| s.text)
        .collect()
}

fn suggestions(input: &str) -> Vec<String> {
    suggest_on(vanilla::dispatcher(), &reg(), input)
}

#[test]
fn execution_requirement_keeps_public_children_reachable() {
    let mut dispatcher = Dispatcher::new();
    let root = dispatcher.literal(0, "foo");
    dispatcher.executes(root, "admin");
    dispatcher.requires_execution(root, 4);
    let child = dispatcher.literal(root, "bar");
    dispatcher.executes(child, "public");
    let registries = Registries::default();
    let denied = dispatcher.parse("foo", &registries);
    assert!(!denied.is_valid());
    assert!(denied.executable().is_err());
    assert_eq!(
        dispatcher
            .parse("foo bar", &registries)
            .executable()
            .unwrap()
            .1,
        "public"
    );
    let operator = Registries {
        permission: 4,
        ..registries
    };
    assert_eq!(
        dispatcher.parse("foo", &operator).executable().unwrap().1,
        "admin"
    );
    dispatcher.requires(root, 4);
    assert!(
        dispatcher
            .parse("foo bar", &Registries::default())
            .executable()
            .is_err()
    );
}

#[test]
fn authorized_argument_alternatives_win_only_complete_ties() {
    for reverse in [false, true] {
        let mut dispatcher = Dispatcher::new();
        let root = dispatcher.literal(0, "foo");
        let first_word = reverse.then(|| dispatcher.argument(root, "b", ArgType::Word));
        let integer = dispatcher.argument(root, "a", integer(i32::MIN));
        dispatcher.executes(integer, "admin");
        dispatcher.requires_execution(integer, 4);
        let bar = dispatcher.literal(integer, "bar");
        dispatcher.executes(bar, "child");
        let word = first_word.unwrap_or_else(|| dispatcher.argument(root, "b", ArgType::Word));
        dispatcher.executes(word, "public");
        for permission in 0..=4 {
            let registries = Registries {
                permission,
                ..Registries::default()
            };
            let parsed = dispatcher.parse("foo 7", &registries);
            let (context, command) = parsed.executable().unwrap();
            let admin = permission == 4 && !reverse;
            assert_eq!(command, if admin { "admin" } else { "public" });
            assert_eq!(context.get("a").is_some(), admin);
            assert_eq!(
                dispatcher
                    .parse("foo 7 bar", &registries)
                    .executable()
                    .unwrap()
                    .1,
                "child"
            );
            assert!(dispatcher.parse("foo", &registries).executable().is_err());
        }
        let registries = Registries::default();
        // A nonmatching literal is not tried; use failing argument parsers to
        // exercise error ordering independently of the complete-tie case.
        let tail = dispatcher.argument(integer, "tail", ArgType::Bool);
        dispatcher.executes(tail, "integer_child");
        let unread = dispatcher.parse("foo 7 nope", &registries);
        assert!(unread.can_read());
        assert!(unread.errors.is_empty());
        assert!(
            unread.context.get("b").is_some(),
            "the error-free peer wins"
        );
        let tail = dispatcher.argument(word, "tail", ArgType::Bool);
        dispatcher.executes(tail, "word_child");
        let failed = dispatcher.parse("foo 7 nope", &registries);
        assert!(failed.can_read() && !failed.errors.is_empty());
        assert_eq!(
            failed.context.get("b").is_some(),
            reverse,
            "invalid ties stay stable"
        );
        let literal = dispatcher.literal(root, "7");
        dispatcher.executes(literal, "literal");
        assert_eq!(
            dispatcher
                .parse("foo 7", &registries)
                .executable()
                .unwrap()
                .1,
            "literal"
        );
    }
    let mut dispatcher = Dispatcher::new();
    let root = dispatcher.literal(0, "foo");
    let integer = dispatcher.argument(root, "a", integer(i32::MIN));
    dispatcher.executes(integer, "admin");
    dispatcher.requires_execution(integer, 4);
    let bar = dispatcher.literal(integer, "bar");
    dispatcher.executes(bar, "public");
    assert!(
        dispatcher
            .parse("foo 7", &Registries::default())
            .executable()
            .is_err(),
        "no authorized alternative must still refuse"
    );
}

#[test]
fn reader_matches_brigadier() {
    let mut r = Reader::new("12 -3.5 abc \"q\\\"x\" true");
    assert_eq!(r.read_int().unwrap(), 12);
    r.skip();
    assert_eq!(r.read_double().unwrap(), -3.5);
    r.skip();
    assert_eq!(r.read_unquoted_string(), "abc");
    r.skip();
    assert_eq!(r.read_string().unwrap(), "q\"x");
    r.skip();
    assert!(r.read_boolean().unwrap());
    let e = Reader::new("1.5").read_int().unwrap_err();
    assert_eq!(e.message.plain(), "parsing.int.invalid");
    assert_eq!(e.context().unwrap(), "<--[HERE]");
}

/// Brigadier reports an error's position, and cuts its ten-character context, in Java `String`
/// indices (UTF-16 units), not UTF-8 bytes; a character outside the BMP is two units.
#[test]
fn error_position_and_context_count_utf16_units() {
    let error_at = |input: &'static str| {
        let mut r = Reader::new(input);
        r.cursor = input.find("1.5").unwrap();
        r.read_int().unwrap_err()
    };
    // Eleven two-byte characters and a space before the number: 12 units, 23 bytes.
    let e = error_at("ééééééééééé 1.5");
    assert_eq!(e.java_cursor(), 12);
    assert_eq!(e.context().unwrap(), "...ééééééééé <--[HERE]");
    // 'é' (1 unit), '😀' (2 units, 4 bytes), then 9 units: the window of ten
    // starts inside the emoji's surrogate pair, so the half character is left out.
    let e = error_at("é😀 abcdefg 1.5");
    assert_eq!(e.java_cursor(), 12);
    assert_eq!(e.context().unwrap(), "... abcdefg <--[HERE]");
    // Exactly ten units before the cursor: no ellipsis, nothing cut.
    let e = error_at("😀😀abcdef1.5");
    assert_eq!(e.java_cursor(), 10);
    assert_eq!(e.context().unwrap(), "😀😀abcdef<--[HERE]");
}

#[test]
fn resource_selector_wildcards_preserve_unicode_and_backtracking() {
    let cases = [
        ("minecraft:stone", "minecraft:*", true),
        ("minecraft:stone", "minecraft:s?one", true),
        ("minecraft:stone", "minecraft:s?on", false),
        ("éclair", "?clair", true),
        ("éclair", "??clair", false),
        ("abc", "a**c", true),
        ("abc", "*b*", true),
        ("", "*", true),
        ("", "?", false),
    ];
    for (text, pattern, expected) in cases {
        assert_eq!(
            wildcard_match(text, pattern),
            expected,
            "{text:?} vs {pattern:?}"
        );
    }
}

#[test]
fn resource_selector_scans_normalized_ids() {
    let ids = [
        "minecraft:stone".to_owned(),
        "minecraft:oak_stairs".to_owned(),
        "example:stone".to_owned(),
        "minecraft:éclair".to_owned(),
    ];
    assert_eq!(
        select_resources(&ids, "stone")
            .into_iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["minecraft:stone"]
    );
    assert_eq!(
        select_resources(&ids, "minecraft:*stairs")
            .into_iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["minecraft:oak_stairs"]
    );
    assert_eq!(
        select_resources(&ids, "minecraft:?clair")
            .into_iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["minecraft:éclair"]
    );
}

#[test]
fn modprofile_session_command_requires_admin_permission() {
    let rules = horizon_client_core::gamerules::RuleRegistry::vanilla();
    let session = vanilla::session_dispatcher(&rules, &[]);
    assert!(vanilla::dispatcher().find("modprofile").is_none());
    for permission in 0..=4 {
        let mut registry = reg();
        registry.permission = permission;
        for (action, expected) in [
            ("start", "modprofile.start"),
            ("stop", "modprofile.stop"),
            ("report", "modprofile.report"),
        ] {
            let line = format!("modprofile {action}");
            let parse = session.parse(&line, &registry);
            if permission < 3 {
                assert!(parse.executable().is_err());
            } else {
                assert_eq!(parse.executable().unwrap().1, expected);
            }
        }
    }
}
#[test]
fn session_dispatchers_respect_feature_flags() {
    let first = horizon_client_core::gamerules::RuleRegistry::vanilla();
    let second = horizon_client_core::gamerules::RuleRegistry::vanilla();
    let plain = vanilla::session_dispatcher(&first, &[]);
    let enabled = vanilla::session_dispatcher(
        &second,
        &[horizon_client_core::gamerules::MINECART_IMPROVEMENTS.to_owned()],
    );
    let registries = reg();
    assert!(
        plain
            .parse("gamerule max_minecart_speed 8", &registries)
            .executable()
            .is_err()
    );
    assert!(
        enabled
            .parse("gamerule max_minecart_speed 8", &registries)
            .executable()
            .is_ok()
    );
}

#[test]
fn parses_vanilla_commands() {
    assert_eq!(run("gamemode creative").unwrap().0, "gamemode");
    assert_eq!(
        run("gamemode creative @s").unwrap().1,
        ["gamemode", "target"]
    );
    assert_eq!(
        run("give @s minecraft:diamond 64").unwrap().1,
        ["targets", "item", "count"]
    );
    assert_eq!(run("tp 1 2 3").unwrap().0, "teleport.location");
    assert_eq!(run("tp Player").unwrap().0, "teleport.destination");
    assert_eq!(run("tp @s ~ ~10 ~").unwrap().0, "teleport.targets.location");
    assert_eq!(
        run("teleport @e[type=pig,limit=2] ^ ^ ^5 90 0").unwrap().0,
        "teleport.targets.location"
    );
    assert_eq!(run("time set 1000").unwrap().0, "time.set");
    assert_eq!(run("time set 1d").unwrap().0, "time.set");
    assert_eq!(run("time set day").unwrap().0, "time.set.marker");
    assert_eq!(run("time query gametime").unwrap().0, "time.query.gametime");
    assert_eq!(run("weather rain 10s").unwrap().0, "weather");
    assert_eq!(run("xp add @s 5 levels").unwrap().0, "experience");
    assert_eq!(run("gamerule keep_inventory true").unwrap().0, "gamerule");
    assert_eq!(
        run("gamerule minecraft:random_tick_speed 10").unwrap().0,
        "gamerule"
    );
    assert_eq!(run("fill ~ ~ ~ ~1 ~1 ~1 stone hollow").unwrap().0, "fill");
    assert_eq!(
        run("fill 0 0 0 1 1 1 minecraft:oak_stairs[facing=north] replace stone")
            .unwrap()
            .0,
        "fill"
    );
    assert_eq!(
        run("clone 0 0 0 1 1 1 5 5 5 masked move").unwrap().0,
        "clone"
    );
    assert_eq!(
        run("setblock ~ ~1 ~ oak_stairs[half=top] keep").unwrap().0,
        "setblock"
    );
    assert_eq!(run("summon zombie ~ ~ ~ {NoAI:1b}").unwrap().0, "summon");
    assert_eq!(run("difficulty hard").unwrap().0, "difficulty");
    assert_eq!(run("say hello @p").unwrap().0, "say");
    let reg = reg();
    let parse =
        vanilla::dispatcher().parse("clone 0 0 0 1 1 1 5 5 5 strict filtered stone force", &reg);
    let (ctx, _) = parse.executable().unwrap();
    assert!(ctx.has("strict") && ctx.has("filtered") && ctx.has("force") && !ctx.has("move"));
}
#[test]
fn gamemode_parses_the_shared_game_type() {
    use horizon_core::game_mode::GameMode;

    let dispatcher = vanilla::dispatcher();
    let registry = reg();
    for (name, expected) in [
        ("survival", GameMode::Survival),
        ("creative", GameMode::Creative),
        ("adventure", GameMode::Adventure),
        ("spectator", GameMode::Spectator),
    ] {
        let parse = dispatcher.parse(&format!("gamemode {name}"), &registry);
        let (ctx, _) = parse.executable().unwrap();
        assert_eq!(ctx.get("gamemode"), Some(&Arg::GameMode(expected)));
    }
    for name in ["Creative", "1", "unknown"] {
        let parse = dispatcher.parse(&format!("gamemode {name}"), &registry);
        assert_eq!(
            parse.executable().unwrap_err().message.plain(),
            "argument.gamemode.invalid"
        );
    }
}

#[test]
fn vanilla_error_messages() {
    let e = run("foo").unwrap_err();
    assert_eq!(e.message.plain(), "command.unknown.command");
    assert_eq!(e.cursor, 0);
    let e = run("gamemode").unwrap_err();
    assert_eq!(e.message.plain(), "command.unknown.command");
    let e = run("gamemode creatve").unwrap_err();
    assert_eq!(e.message.plain(), "argument.gamemode.invalid");
    // GameModeArgument reports the error after the word.
    assert_eq!(e.cursor, 16);
    let e = run("give @s minecraft:dirt").unwrap_err();
    assert_eq!(e.message.plain(), "argument.item.id.invalid");
    let e = run("give @s diamond 0").unwrap_err();
    assert_eq!(e.message.plain(), "argument.integer.low");
    let e = run("gamemode creative @e").unwrap_err();
    assert_eq!(e.message.plain(), "argument.player.entities");
    let e = run("setblock 1 2").unwrap_err();
    assert_eq!(e.message.plain(), "argument.pos3d.incomplete");
    let e = run("setblock 1 2 3 oak_stairs[facing=up]").unwrap_err();
    assert_eq!(e.message.plain(), "argument.block.property.invalid");
}
#[test]
fn commands_need_allow_commands() {
    // IntegratedServer.getProfilePermissions: the owner of a world without
    // Allow Commands is at LevelBasedPermissionSet.ALL.
    let reg = Registries {
        permission: 0,
        ..reg()
    };
    let d = vanilla::game_dispatcher();
    let e = d.parse("gamemode creative", &reg).executable().unwrap_err();
    assert_eq!(e.message.plain(), "command.unknown.command");
    assert!(d.parse("me waves", &reg).executable().is_ok());
    let parse = d.parse("", &reg);
    // Brigadier itself lists every literal; the chat's (client tree) only
    // the ones the player may use.
    assert!(
        d.suggestions(&parse, 0, &reg)
            .1
            .iter()
            .any(|s| s.text == "gamemode")
    );
    let root: Vec<String> = d
        .client_suggestions(&parse, 0, &reg)
        .1
        .into_iter()
        .map(|s| s.text)
        .collect();
    // Commands.java with CommandSelection.INTEGRATED: seed and version need no
    // level (a dedicated server's tree: a_dedicated_server_keeps_seed_and_version_for_game_masters).
    assert_eq!(
        root,
        [
            "help", "list", "me", "msg", "random", "seed", "teammsg", "tell", "tm", "trigger",
            "version", "w"
        ]
    );
}
#[test]
fn suggestions_like_vanilla() {
    let root = suggestions("");
    assert!(root.contains(&"gamemode".to_owned()) && root.contains(&"tp".to_owned()));
    assert_eq!(suggestions("game"), ["gamemode", "gamerule"]);
    assert_eq!(
        suggestions("gamemode "),
        ["adventure", "creative", "spectator", "survival"]
    );
    assert_eq!(suggestions("gamemode c"), ["creative"]);
    assert_eq!(
        suggestions("give @s dia"),
        ["minecraft:diamond", "minecraft:diamond_sword"]
    );
    // Underscore-separated parts match too (SharedSuggestionProvider.matchesSubStr).
    assert_eq!(suggestions("give @s sword"), ["minecraft:diamond_sword"]);
    assert_eq!(suggestions("kill @"), ["@a", "@e", "@n", "@p", "@r", "@s"]);
    assert_eq!(suggestions("kill @e"), ["["]);
    assert_eq!(suggestions("kill @e[ty"), ["type="]);
    assert!(suggestions("kill @e[type=").contains(&"minecraft:zombie".to_owned()));
    assert_eq!(suggestions("kill @e[type=pig"), [",", "]"]);
    assert_eq!(suggestions("setblock 0 0 0 oak_stairs[fa"), ["facing="]);
    // BlockStateParser suggests every value of the property, unfiltered.
    assert_eq!(
        suggestions("setblock 0 0 0 oak_stairs[facing=n"),
        ["north", "south"]
    );
    assert_eq!(
        suggestions("tp "),
        [
            "@a", "@e", "@n", "@p", "@r", "@s", "Player", "~", "~ ~", "~ ~ ~"
        ]
    );
    assert_eq!(suggestions("time set 5"), ["d", "s", "t"]);
    assert!(suggestions("time set ").contains(&"minecraft:day".to_owned()));
}
/// ClientSuggestionProvider: block and column positions offer the targeted
/// block (`getRelevantCoordinates`), `Vec3` and `Vec2` the exact hit point
/// with two decimals (`getAbsoluteCoordinates`); with no block hit, `~`.
#[test]
fn coordinates_suggest_the_crosshair_block_or_hit_point() {
    let d = vanilla::dispatcher();
    let suggest = |reg: &Registries, input: &str| suggest_on(d, reg, input);
    let mut hit = reg();
    hit.target_block = Some([-29, 73, 8]);
    hit.target_point = Some(["-28.77".into(), "73.28".into(), "8.00".into()]);
    assert_eq!(suggest(&hit, "setblock "), ["-29", "-29 73", "-29 73 8"]);
    assert_eq!(
        suggest(&hit, "summon minecraft:pig "),
        ["-28.77", "-28.77 73.28", "-28.77 73.28 8.00"]
    );
    assert_eq!(
        suggest(&hit, "summon minecraft:pig -28.77 "),
        ["-28.77 73.28", "-28.77 73.28 8.00"]
    );
    // Vec2Argument: x and z.
    assert_eq!(
        suggest(&hit, "worldborder center "),
        ["-28.77", "-28.77 8.00"]
    );
    // An entity in front of the block (or no hit): the defaults.
    let none = reg();
    assert_eq!(suggest(&none, "setblock "), ["~", "~ ~", "~ ~ ~"]);
    assert_eq!(
        suggest(&none, "summon minecraft:pig "),
        ["~", "~ ~", "~ ~ ~"]
    );
}
#[test]
fn entity_arguments_suggest_the_selected_entity() {
    // EntityArgument.listSuggestions: getSelectedEntities (the crosshair
    // entity's UUID) joins the player names unless the argument takes
    // players only; GameProfileArgument and ScoreHolderArgument never ask.
    let uuid = "0b9c6a7e-3d1f-4a2b-9c8d-7e6f5a4b3c2d";
    let mut reg = reg();
    reg.selected_entities = vec![uuid.into()];
    let d = vanilla::dispatcher();
    let suggest = |input: &str| suggest_on(d, &reg, input);
    assert_eq!(
        suggest("tp "),
        [
            "0b9c6a7e-3d1f-4a2b-9c8d-7e6f5a4b3c2d",
            "@a",
            "@e",
            "@n",
            "@p",
            "@r",
            "@s",
            "Player",
            "~",
            "~ ~",
            "~ ~ ~"
        ]
    );
    assert!(suggest("kill ").contains(&uuid.to_owned()));
    assert_eq!(suggest("kill 0b9"), [uuid]);
    for players_only in ["gamemode creative ", "op ", "scoreboard players set "] {
        assert!(
            !suggest(players_only).contains(&uuid.to_owned()),
            "{players_only}"
        );
    }
}
#[test]
fn whitespace_is_what_java_character_is_whitespace_says() {
    let java: Vec<u32> = [
        0x09..=0x0D,
        0x1C..=0x20,
        0x1680..=0x1680,
        0x2000..=0x2006,
        0x2008..=0x200A,
        0x2028..=0x2029,
        0x205F..=0x205F,
        0x3000..=0x3000,
    ]
    .into_iter()
    .flatten()
    .collect();
    let ours: Vec<u32> = (0..=0x10FFFF)
        .filter_map(char::from_u32)
        .filter(|c| Reader::is_java_whitespace(*c))
        .map(u32::from)
        .collect();
    assert_eq!(ours, java);

    let mut r = Reader::new("\u{1F}\u{3000} x");
    r.skip_whitespace();
    assert_eq!(r.peek(), 'x');
    for nbsp in ["\u{A0}", "\u{2007}", "\u{202F}", "\u{85}"] {
        let text = format!("{nbsp}x");
        let mut r = Reader::new(&text);
        r.skip_whitespace();
        assert_eq!(r.remaining(), text, "{:?} is not whitespace", nbsp);
    }

    let reg = reg();
    let parse = |text: &str| selector::parse(&mut Reader::new(text), &reg, true).is_ok();
    assert!(parse("@e[ type=minecraft:pig]"));
    assert!(parse("@e[\u{1F}type=minecraft:pig]"));
    assert!(!parse("@e[\u{A0}type=minecraft:pig]"));
}
/// Reading past the end returns '\0' (where Java's reader would throw), and
/// the cursor it leaves behind is still a position the rest of the reader can
/// use: `remaining` and `read_token` see the empty rest instead of panicking.
#[test]
fn reading_past_the_end_leaves_the_reader_at_the_end() {
    let mut r = Reader::new("ab");
    assert_eq!([r.read(), r.read(), r.read()], ['a', 'b', '\0']);
    assert!(!r.can_read());
    assert_eq!(r.remaining(), "");
    assert_eq!(r.read_token(), "");
    assert_eq!(r.peek(), '\0');

    let mut r = Reader::new("a");
    r.skip();
    r.skip();
    assert_eq!(r.remaining(), "");
}
#[test]
fn a_registered_token_reads_as_a_whole_word_before_the_vanilla_letter() {
    let mut reg = reg();
    reg.selector_tokens
        .push(horizon_client_core::registries::SelectorToken {
            name: "allies".into(),
            tooltip: "test.selector.allies".into(),
            players_only: true,
            limit: usize::MAX,
            sort: "nearest",
        });
    let mut r = Reader::new("@allies[limit=1]");
    let s = selector::parse(&mut r, &reg, true).unwrap();
    assert_eq!(s.token.as_deref(), Some("allies"));
    assert_eq!((s.limit, s.sort), (1, Sort::Nearest));
    assert!(!s.include_entities);
    let s = selector::parse(&mut Reader::new("@a"), &reg, true).unwrap();
    assert_eq!((s.kind, s.token), ('a', None));
    let error = selector::parse(&mut Reader::new("@zz"), &reg, true).unwrap_err();
    assert_eq!(error.key, "argument.entity.selector.unknown");
}
#[test]
fn a_uuid_selects_by_entity_uuid() {
    // EntitySelectorParser.parseNameOrUUID: a UUID sets entityUUID and
    // includesEntities, never playerName (which findEntities checks first).
    let reg = reg();
    let mut r = Reader::new("2de5a9ad-2740-4058-835e-cf255e0d7798");
    let s = selector::parse(&mut r, &reg, true).unwrap();
    assert_eq!(s.uuid, Some(0x2de5a9ad_2740_4058_835e_cf255e0d7798));
    assert!(s.include_entities && s.player_name.is_none());
    let mut r = Reader::new("Steve");
    let s = selector::parse(&mut r, &reg, true).unwrap();
    assert_eq!((s.uuid, s.player_name.as_deref()), (None, Some("Steve")));
}
#[test]
fn smart_usage_matches_brigadier() {
    let d = vanilla::dispatcher();
    let usage = |name: &str| {
        d.smart_usage(0, 4)
            .into_iter()
            .find(|(n, _)| d.nodes[*n].name() == name)
            .unwrap()
            .1
    };
    assert_eq!(usage("gamemode"), "gamemode <gamemode> [<target>]");
    assert_eq!(usage("give"), "give <targets> <item> [<count>]");
    assert_eq!(usage("kill"), "kill [<targets>]");
    assert_eq!(usage("weather"), "weather (clear|rain|thunder)");
    assert_eq!(usage("tp"), "tp -> teleport");
    assert_eq!(
        usage("difficulty"),
        "difficulty [peaceful|easy|normal|hard]"
    );
}
#[test]
fn local_coordinates_follow_view() {
    // Facing south (yaw 0) moves +Z.
    let p = Coordinates::Local([0.0, 0.0, 2.0]).position([0.0, 64.0, 0.0], [0.0, 0.0]);
    assert!((p[2] - 2.0).abs() < 1e-6 && p[0].abs() < 1e-6);
    // ^1 (left) while facing south is +X.
    let p = Coordinates::Local([1.0, 0.0, 0.0]).position([0.0, 64.0, 0.0], [0.0, 0.0]);
    assert!((p[0] - 1.0).abs() < 1e-6, "{p:?}");
    let w = Coordinates::World([
        Coord {
            relative: true,
            value: 1.0,
        },
        Coord {
            relative: false,
            value: 5.0,
        },
        Coord {
            relative: true,
            value: 0.0,
        },
    ]);
    assert_eq!(w.position([10.0, 64.0, 3.0], [0.0, 0.0]), [11.0, 5.0, 3.0]);
    // `Coordinates.parseXZ` (26.4): '^' pairs are local XZ, turned by yaw alone.
    assert_eq!(run("forceload add ^ ^").unwrap().0, "forceload.add");
    let p = Coordinates::LocalXZ([0.0, 2.0]).position([0.0, 64.0, 0.0], [0.0, 45.0]);
    assert!((p[2] - 2.0).abs() < 1e-6 && p[1] == 64.0, "{p:?}");
}

#[test]
fn data_and_tag_commands_parse() {
    let (id, args) = run("data get entity @s Pos 2.5").unwrap();
    assert_eq!(id, "data.get");
    assert_eq!(args, ["target", "path", "scale"]);
    assert_eq!(run("data get block ~ ~ ~ Items[0]").unwrap().0, "data.get");
    assert_eq!(
        run("item modify entity @s weapon.mainhand a:b").unwrap().0,
        "item.modify"
    );
    assert_eq!(
        run("item modify block 1 2 3 container.0 a:b").unwrap().0,
        "item.modify"
    );
    assert_eq!(run("data get storage my:store").unwrap().0, "data.get");
    assert_eq!(run("data merge storage a:b {x:1}").unwrap().0, "data.merge");
    assert_eq!(
        run("data remove entity @s foo.bar[1]").unwrap().0,
        "data.remove"
    );
    let (id, args) = run("data modify storage a:b x.y insert 2 from entity @s Pos[0]").unwrap();
    assert_eq!(id, "data.modify");
    assert_eq!(
        args,
        ["target", "targetPath", "index", "source", "sourcePath"]
    );
    assert_eq!(
        run("data modify block 1 2 3 Text1 set string storage a:b x 1 3")
            .unwrap()
            .0,
        "data.modify"
    );
    assert_eq!(
        run("data modify storage a:b l append value [1,2]")
            .unwrap()
            .0,
        "data.modify"
    );
    assert!(run("data modify storage a:b l explode value 1").is_err());
    assert!(run("data get storage a:b {broken").is_err());
    assert!(run("data merge storage a:b 5").is_err());
    assert_eq!(run("tag @e[tag=!x] add foo").unwrap().0, "tag.add");
    assert_eq!(run("tag @s list").unwrap().0, "tag.list");
    // Selector options added for scoreboards and NBT.
    assert!(run("kill @e[scores={a=1..},team=red,nbt={x:1b},tag=t]").is_ok());
    assert!(run("kill @e[scores={a=1..]").is_err());
}

#[test]
fn smoke_commands_parse() {
    for line in [
        "tag @s list",
        "random value 1..6",
        "team list",
        "data get storage a:b",
        "scoreboard objectives list",
        "function test:a",
        "execute store result score #r t run function test:a",
        "schedule function test:a 20t",
        "datapack list",
        "bossbar list",
        "item replace entity @s hotbar.0 with minecraft:stone 3",
    ] {
        assert!(run(line).is_ok(), "{line}: {:?}", run(line).err());
    }
}

#[test]
fn execute_tree_covers_vanilla_forms() {
    for line in [
        "execute as @a at @s run say hi",
        "execute store result score @s x run data get entity @s Health",
        "execute store success bossbar minecraft:b value run say hi",
        "execute store result storage a:b out int 1.5 run time query gametime",
        "execute store result entity @s Air short 1 run say hi",
        "execute if score @s a = @s b run say hi",
        "execute unless score @s a matches ..5 run say hi",
        "execute if block ~ ~ ~ minecraft:stone",
        "execute if blocks 0 0 0 1 1 1 5 5 5 masked run say hi",
        "execute if biome ~ ~ ~ minecraft:plains",
        "execute if loaded ~ ~ ~",
        "execute if dimension minecraft:overworld",
        "execute if data entity @s Inventory[0]",
        "execute unless data storage a:b x run say hi",
        "execute if predicate a:b",
        "execute if function a:b run say hi",
        "execute if items entity @s hotbar.* minecraft:stone",
        "execute if slots block 0 0 0 container.*",
        "execute positioned over world_surface run say hi",
        "execute summon minecraft:pig run say hi",
        "execute on vehicle run say hi",
        "execute on passengers as @s run say hi",
        "execute rotated as @s facing entity @s eyes align xyz anchored feet in minecraft:overworld run say hi",
    ] {
        assert!(run(line).is_ok(), "{line}: {:?}", run(line).err());
    }
    assert!(run("execute positioned over nothing run say hi").is_err());
    assert!(run("execute on nobody run say hi").is_err());
    assert!(run("execute store result score @s").is_err());
}

#[test]
fn function_and_misc_trees() {
    assert_eq!(run("function a:b").unwrap().0, "function");
    assert_eq!(run("function #a:tag {x:1}").unwrap().0, "function");
    assert_eq!(
        run("function a:b with storage c:d path.x").unwrap().0,
        "function"
    );
    assert_eq!(run("return 5").unwrap().0, "return.value");
    assert_eq!(run("return fail").unwrap().0, "return.fail");
    assert_eq!(run("return run say hi").unwrap().0, "say");
    assert_eq!(
        run("schedule function a:b 5s append").unwrap().0,
        "schedule.function"
    );
    assert_eq!(run("schedule clear a:b").unwrap().0, "schedule.clear");
    assert_eq!(run("random roll 1..20").unwrap().0, "random.roll");
    assert_eq!(
        run("random reset * 5 true false").unwrap().0,
        "random.reset"
    );
    assert_eq!(run("teammsg hi there").unwrap().0, "teammsg");
    assert_eq!(run("tm hi").unwrap().0, "teammsg");
    assert_eq!(
        run("bossbar set a:b color pink").unwrap().0,
        "bossbar.set.color"
    );
    assert_eq!(
        run("bossbar set a:b players @a").unwrap().0,
        "bossbar.set.players"
    );
    assert_eq!(run("bossbar get a:b max").unwrap().0, "bossbar.get");
    assert_eq!(
        run("item fill block 1 2 3 container.* with minecraft:stone 5")
            .unwrap()
            .0,
        "item"
    );
    assert_eq!(
        run("item replace entity @s armor.head from block 0 0 0 container.3")
            .unwrap()
            .0,
        "item"
    );
    assert_eq!(run("tick rate 40").unwrap().0, "tick.rate");
    assert_eq!(run("tick step 1s").unwrap().0, "tick.step");
    assert_eq!(run("reload").unwrap().0, "reload");
    assert_eq!(
        run("datapack enable \"file/x\" after \"file/y\"")
            .unwrap()
            .0,
        "datapack.enable"
    );
    assert!(run("bossbar set a:b value -1").is_err());
    assert!(run("item replace entity @s nowhere.0 with minecraft:stone").is_err());
}

#[test]
fn world_command_trees() {
    for (line, id) in [
        ("recipe give @s *", "recipe.give"),
        ("recipe take @a minecraft:stick", "recipe.take"),
        ("damage @e[limit=1] 5", "damage"),
        (
            "damage @s 3.5 minecraft:magic by @e[limit=1] from @s",
            "damage",
        ),
        ("damage @s 3 minecraft:fall at ~ ~ ~", "damage"),
        ("rotate @s 90 0", "rotate"),
        ("rotate @s facing entity @e[limit=1] eyes", "rotate"),
        ("rotate @s facing 0 64 0", "rotate"),
        ("swing", "swing"),
        ("swing @e offhand whack 10", "swing"),
        (
            "serverpack push \"https://example.test/pack.zip\"",
            "serverpack.push",
        ),
        (
            "serverpack push \"https://example.test/pack.zip\" 00112233-4455-6677-8899-aabbccddeeff",
            "serverpack.push",
        ),
        (
            "serverpack push \"https://example.test/pack.zip\" 00112233-4455-6677-8899-aabbccddeeff abc123",
            "serverpack.push",
        ),
        (
            "serverpack pop 00112233-4455-6677-8899-aabbccddeeff",
            "serverpack.pop",
        ),
        ("spawn_armor_trims *_lag_my_game", "spawn_armor_trims.all"),
        (
            "spawn_armor_trims minecraft:coast",
            "spawn_armor_trims.pattern",
        ),
        ("playsound minecraft:entity.cow.ambient", "playsound"),
        (
            "playsound minecraft:block.stone.break block @s ~ ~ ~ 1 1 0.5",
            "playsound",
        ),
        ("stopsound @s", "stopsound"),
        ("stopsound @s * minecraft:ambient.cave", "stopsound"),
        ("stopsound @s music minecraft:music.game", "stopsound"),
        ("particle minecraft:smoke", "particle"),
        (
            "particle minecraft:dust{color:[1.0,0.0,0.0],scale:2.0} ~ ~ ~ 0.1 0.1 0.1 0 10 force @a",
            "particle",
        ),
        (
            "particle minecraft:block{block_state:\"minecraft:stone\"} ~ ~ ~",
            "particle",
        ),
        ("attribute @s minecraft:max_health get 2", "attribute.get"),
        (
            "attribute @s minecraft:max_health base set 40",
            "attribute.base.set",
        ),
        (
            "attribute @s minecraft:scale modifier add a:b 1.5 add_multiplied_base",
            "attribute.modifier.add",
        ),
        (
            "attribute @s minecraft:scale modifier remove a:b",
            "attribute.modifier.remove",
        ),
        (
            "attribute @s minecraft:scale modifier value get a:b 2",
            "attribute.modifier.get",
        ),
        ("ride @s mount @e[limit=1]", "ride.mount"),
        ("ride @s dismount", "ride.dismount"),
        ("spreadplayers 0 0 5 20 false @a", "spreadplayers"),
        ("spreadplayers ~ ~ 5 20 under 100 true @e", "spreadplayers"),
        ("forceload add 0 0 100 100", "forceload.add"),
        ("forceload remove all", "forceload.remove.all"),
        ("forceload query", "forceload.query"),
        ("forceload query ~ ~", "forceload.query"),
        (
            "fillbiome 0 0 0 10 10 10 minecraft:plains replace minecraft:desert",
            "fillbiome",
        ),
        ("worldborder set 100 5s", "worldborder.set"),
        ("worldborder add -10", "worldborder.add"),
        ("worldborder center 5 5", "worldborder.center"),
        ("worldborder damage amount 1", "worldborder.damage.amount"),
        ("worldborder warning time 10s", "worldborder.warning.time"),
        ("worldborder get", "worldborder.get"),
        (
            "loot give @s loot minecraft:chests/simple_dungeon",
            "loot.loot",
        ),
        ("loot spawn ~ ~ ~ kill @e[limit=1]", "loot.kill"),
        ("loot insert 0 0 0 mine 1 2 3 mainhand", "loot.mine"),
        (
            "loot replace entity @s hotbar.0 3 fish minecraft:gameplay/fishing 0 0 0",
            "loot.fish",
        ),
        (
            "loot replace block 1 2 3 container.5 loot minecraft:chests/x",
            "loot.loot",
        ),
    ] {
        assert_eq!(
            run(line).unwrap_or_else(|e| panic!("{line}: {e:?}")).0,
            id,
            "{line}"
        );
    }
    assert!(run("playsound minecraft:x invalid_source").is_err());
    assert!(run("particle minecraft:not_a_particle").is_err());
    assert!(run("damage @s -1").is_err());
    assert!(run("spreadplayers 0 0 5 0 false @a").is_err());
    assert!(run("worldborder warning distance -1").is_err());
}

#[test]
fn place_template_tree() {
    for line in [
        "place template minecraft:igloo/top",
        "place template minecraft:igloo/top ~ ~ ~",
        "place template minecraft:igloo/top 1 2 3 clockwise_90 left_right 0.5 12 strict",
    ] {
        assert_eq!(
            run(line).unwrap_or_else(|e| panic!("{line}: {e:?}")).0,
            "place"
        );
    }
    assert!(run("place template minecraft:x ~ ~ ~ sideways").is_err());
    assert!(run("place template minecraft:x ~ ~ ~ none none 2").is_err());
}
#[test]
fn mod_commands_join_the_tree_for_every_player() {
    let reg = Registries {
        permission: 0,
        ..reg()
    };
    let d = vanilla::game_dispatcher().with_mod_commands(["where"]);
    for line in ["where", "where north 12"] {
        let parse = d.parse(line, &reg);
        assert_eq!(parse.executable().unwrap().1, MOD_COMMAND, "{line}");
    }
    let parse = d.parse("w", &reg);
    let names: Vec<String> = d
        .client_suggestions(&parse, 1, &reg)
        .1
        .into_iter()
        .map(|s| s.text)
        .collect();
    assert!(names.contains(&"where".to_owned()), "{names:?}");
    // The game's own tree is left as it was.
    assert!(vanilla::game_dispatcher().find("where").is_none());
}

#[test]
fn horizon_commands_are_off_unless_the_server_turns_them_on() {
    // By default the game runs vanilla's tree: /help lists no /pregen.
    assert!(vanilla::game_dispatcher().find("pregen").is_none());
    for dev in [false, true] {
        let vanilla_tree = vanilla::game_tree(dev, false, false);
        assert!(vanilla_tree.find("pregen").is_none());
        let d = vanilla::game_tree(dev, true, false);
        let parse = d.parse("pregen start 100 circle", &reg());
        assert_eq!(parse.executable().unwrap().1, "pregen.start");
        // Vanilla's commands are the same with or without it.
        assert_eq!(
            d.nodes[0].children.len(),
            vanilla_tree.nodes[0].children.len() + 1
        );
    }
}
/// `run` on a dedicated server's tree.
fn run_dedicated(input: &str) -> CmdResult<(String, Vec<String>)> {
    run_on(vanilla::game_tree(true, false, true), input)
}
#[test]
fn profile_commands_parse_like_vanilla() {
    // OpCommand, DeOpCommands, BanPlayerCommands, PardonCommand and
    // WhitelistCommand: GameProfileArgument targets, admins only.
    let run = run_dedicated;
    assert_eq!(run("op Steve").unwrap().0, "op");
    assert_eq!(run("deop @a").unwrap().0, "deop");
    assert_eq!(run("pardon Steve").unwrap().0, "pardon");
    assert_eq!(run("ban Steve").unwrap().0, "ban");
    assert_eq!(
        run("ban Steve griefing the farm").unwrap().1,
        ["targets", "reason"]
    );
    for word in ["on", "off", "list", "reload"] {
        assert_eq!(
            run(&format!("whitelist {word}")).unwrap().0,
            format!("whitelist.{word}")
        );
    }
    assert_eq!(run("whitelist add Steve").unwrap().0, "whitelist.add");
    assert_eq!(run("whitelist remove @p").unwrap().0, "whitelist.remove");
    // GameProfileArgument: entity selectors are refused.
    assert_eq!(
        run("op @e").unwrap_err().message.plain(),
        "argument.player.entities"
    );
    assert!(run("whitelist add").is_err());
    let reg = Registries {
        permission: 2,
        ..reg()
    };
    let d = vanilla::game_tree(false, false, true);
    for line in ["op Steve", "ban Steve", "whitelist on"] {
        let e = d.parse(line, &reg).executable().unwrap_err();
        assert_eq!(e.message.plain(), "command.unknown.command", "{line}");
    }
}
#[test]
fn the_dedicated_commands_complete_from_the_servers_lists() {
    // OpCommand, DeOpCommands, PardonCommand, PardonIpCommand and WhitelistCommand: the server answers from
    // its own lists (vanilla's `.suggests(...)`, javap on the pinned 26.3 classes), not from the registries'
    // default of the one local player.
    let reg = Registries {
        permission: 4,
        players: vec!["Alex".into(), "Steve".into(), "Zed".into()],
        ops: vec!["steve".into()],
        banned_players: vec!["Griefer".into()],
        banned_ips: vec!["203.0.113.9".into()],
        whitelisted: vec!["Alex".into(), "Old".into()],
        ..reg()
    };
    let d = vanilla::game_tree(false, false, true);
    let suggest = |input: &str| suggest_on(d, &reg, input);
    // Only the online players who are not operators (the match ignores case).
    assert_eq!(suggest("op "), ["Alex", "Zed"]);
    assert_eq!(suggest("op z"), ["Zed"]);
    assert_eq!(suggest("deop "), ["steve"]);
    assert_eq!(suggest("pardon "), ["Griefer"]);
    assert_eq!(suggest("pardon-ip "), ["203.0.113.9"]);
    // Add offers the online players who are not whitelisted; remove offers the list, online or not.
    assert_eq!(suggest("whitelist add "), ["Steve", "Zed"]);
    assert_eq!(suggest("whitelist remove "), ["Alex", "Old"]);
    // Nothing else changed: ban still completes by the argument type, with the selectors.
    assert!(suggest("ban ").contains(&"@a".to_owned()));
}
#[test]
fn restart_is_only_on_a_supervised_dedicated_server_and_asks_for_stop_permission() {
    // A vanilla-like server's tree stays vanilla: /restart needs the supervisor.
    for dev in [false, true] {
        for horizon in [false, true] {
            assert!(
                vanilla::game_tree_with(dev, horizon, true, false)
                    .find("restart")
                    .is_none()
            );
            // An integrated server never has it, supervised or not.
            assert!(
                vanilla::game_tree_with(dev, horizon, false, true)
                    .find("restart")
                    .is_none()
            );
            let registry = horizon_client_core::gamerules::RuleRegistry::vanilla();
            let d = vanilla::session_tree(&registry, &[], dev, horizon, true, true);
            assert!(
                vanilla::session_tree(&registry, &[], dev, horizon, true, false)
                    .find("restart")
                    .is_none()
            );
            assert!(
                vanilla::session_tree(&registry, &[], dev, horizon, false, true)
                    .find("restart")
                    .is_none()
            );
            let restart = d
                .find("restart")
                .expect("supervised dedicated tree has /restart");
            let stop = d.find("stop").unwrap();
            assert_eq!(d.nodes[restart].permission, d.nodes[stop].permission);
            assert_eq!(
                d.parse("restart", &reg()).executable().unwrap().1,
                "restart"
            );
            assert_eq!(
                d.parse("restart to fix mob targeting", &reg())
                    .executable()
                    .unwrap()
                    .1,
                "restart"
            );
        }
    }
}
#[test]
fn only_a_dedicated_server_has_the_dedicated_commands() {
    // Commands.CommandSelection: an integrated server (single player, a LAN
    // world) registers no /op, /ban, /ban-ip, /banlist, /pardon, /pardon-ip,
    // /perf, /deop, /setidletimeout, /transfer, /whitelist, /save-all, /save-off, /save-on or /stop,
    // so /help and Tab don't offer them.
    let dedicated = [
        "ban",
        "ban-ip",
        "banlist",
        "deop",
        "op",
        "pardon",
        "pardon-ip",
        "perf",
        "save-all",
        "save-off",
        "save-on",
        "setidletimeout",
        "stop",
        "transfer",
        "whitelist",
    ];
    for dev in [false, true] {
        for horizon in [false, true] {
            let integrated = vanilla::game_tree(dev, horizon, false);
            let server = vanilla::game_tree(dev, horizon, true);
            for name in dedicated {
                assert!(integrated.find(name).is_none(), "{name}");
                assert!(server.find(name).is_some(), "{name}");
            }
            // includeIntegrated: /publish and /unpublish are the integrated
            // server's alone.
            for name in ["publish", "unpublish"] {
                assert!(integrated.find(name).is_some(), "{name}");
                assert!(server.find(name).is_none(), "{name}");
            }
            // Horizon's own `/tps` and `/mspt` are every dedicated server's, with or without Horizon's commands, never the integrated server's.
            for name in ["tps", "mspt"] {
                assert!(integrated.find(name).is_none(), "{name}");
                assert!(server.find(name).is_some(), "{name}");
            }
            assert_eq!(
                server.nodes[0].children.len(),
                integrated.nodes[0].children.len() + dedicated.len() - 2 + 2
            );
        }
    }
    assert!(vanilla::game_dispatcher().find("ban").is_none());
    assert!(vanilla::release_dispatcher().find("ban").is_none());
}
#[test]
fn a_dedicated_servers_admins_send_players_to_another_server() {
    // TransferCommand.register: LEVEL_ADMINS, `<hostname> [<port> [<players>]]`
    // with Brigadier's integer argument bounded to 1..=65535 for the port.
    let server = vanilla::game_tree(false, false, true);
    assert!(
        vanilla::game_tree(false, false, false)
            .find("transfer")
            .is_none()
    );
    let at = |level: u8| Registries {
        permission: level,
        ..reg()
    };
    for line in [
        "transfer example.net",
        "transfer example.net 25566",
        "transfer example.net 25566 Alex",
    ] {
        assert_eq!(
            server.parse(line, &at(3)).executable().unwrap().1,
            "transfer",
            "{line}"
        );
    }
    // The hostname is required.
    let e = server.parse("transfer", &at(3)).executable().unwrap_err();
    assert_eq!(e.message.plain(), "command.unknown.command");
    // Below LEVEL_ADMINS the node is not there at all.
    for level in [0, 1, 2] {
        let e = server
            .parse("transfer example.net", &at(level))
            .executable()
            .unwrap_err();
        assert_eq!(
            e.message.plain(),
            "command.unknown.command",
            "level {level}"
        );
    }
    // Brigadier's integer argument bounded to 1..=65535: port 0 is low, 65536 big.
    let e = server
        .parse("transfer example.net 0", &at(3))
        .executable()
        .unwrap_err();
    assert_eq!(e.message.plain(), "argument.integer.low");
    let e = server
        .parse("transfer example.net 65536", &at(3))
        .executable()
        .unwrap_err();
    assert_eq!(e.message.plain(), "argument.integer.big");
}
#[test]
fn perf_is_dedicated_only_and_needs_owners() {
    // PerfCommand.register: LEVEL_OWNERS on the literal, `start` and
    // `stop` argument-free, both registered only for a dedicated server.
    let server = vanilla::game_tree(false, false, true);
    let at = |level: u8| Registries {
        permission: level,
        ..reg()
    };
    for (line, id) in [("perf start", "perf.start"), ("perf stop", "perf.stop")] {
        assert_eq!(
            server.parse(line, &at(4)).executable().unwrap().1,
            id,
            "{line}"
        );
        // Below LEVEL_OWNERS the node is not there at all.
        for level in [0, 2, 3] {
            let e = server.parse(line, &at(level)).executable().unwrap_err();
            assert_eq!(
                e.message.plain(),
                "command.unknown.command",
                "{line} at level {level}"
            );
        }
    }
    assert!(server.parse("perf", &at(4)).executable().is_err());
    assert!(server.parse("perf start now", &at(4)).executable().is_err());
}
/// The root literals a player at `level` is offered (the chat's, client tree).
fn root_commands(d: &Dispatcher, level: u8) -> Vec<String> {
    let reg = Registries {
        permission: level,
        ..reg()
    };
    let parse = d.parse("", &reg);
    d.client_suggestions(&parse, 0, &reg)
        .1
        .into_iter()
        .map(|s| s.text)
        .collect()
}
#[test]
fn a_dedicated_server_keeps_seed_and_version_for_game_masters() {
    // Commands.java: SeedCommand.register(dispatcher, selection != INTEGRATED)
    // and VersionCommand likewise; `checkPermissions` makes them require
    // LEVEL_GAMEMASTERS instead of LEVEL_ALL. A dedicated server's player
    // without op gets neither (a seed cracker's input on an SMP).
    for dev in [false, true] {
        for horizon in [false, true] {
            let integrated = vanilla::game_tree(dev, horizon, false);
            let server = vanilla::game_tree(dev, horizon, true);
            let open = root_commands(integrated, 0);
            assert!(open.contains(&"seed".to_owned()), "{open:?}");
            assert!(open.contains(&"version".to_owned()), "{open:?}");
            assert_eq!(
                root_commands(server, 0),
                [
                    "help", "list", "me", "msg", "random", "teammsg", "tell", "tm", "trigger", "w"
                ]
            );
            let gm = root_commands(server, 2);
            assert!(gm.contains(&"seed".to_owned()), "{gm:?}");
            assert!(gm.contains(&"version".to_owned()), "{gm:?}");
            for line in ["seed", "version"] {
                let player = Registries {
                    permission: 0,
                    ..reg()
                };
                // Brigadier: a node the source can't use is no node at all.
                let e = server.parse(line, &player).executable().unwrap_err();
                assert_eq!(e.message.plain(), "command.unknown.command", "{line}");
                assert_eq!(e.input.as_deref(), Some(line), "{line}");
                assert!(integrated.parse(line, &player).executable().is_ok());
                let op = Registries {
                    permission: 2,
                    ..reg()
                };
                assert_eq!(server.parse(line, &op).executable().unwrap().1, line);
            }
        }
    }
}
#[test]
fn a_dedicated_servers_admins_set_the_idle_timeout() {
    // SetPlayerIdleTimeoutCommand.register: LEVEL_ADMINS, and
    // Brigadier's integer argument bounded to 0 — zero turns the timeout off, and a
    // negative count of minutes is out of range.
    let server = vanilla::game_tree(false, false, true);
    let integrated = vanilla::game_tree(false, false, false);
    assert!(integrated.find("setidletimeout").is_none());
    let at = |level: u8| Registries {
        permission: level,
        ..reg()
    };
    // Below LEVEL_ADMINS the node is not there at all.
    for level in [0, 1, 2] {
        let e = server
            .parse("setidletimeout 5", &at(level))
            .executable()
            .unwrap_err();
        assert_eq!(
            e.message.plain(),
            "command.unknown.command",
            "level {level}"
        );
    }
    // The minutes are required: an incomplete command.
    let e = server
        .parse("setidletimeout", &at(3))
        .executable()
        .unwrap_err();
    assert_eq!(e.message.plain(), "command.unknown.command");
    for line in ["setidletimeout 0", "setidletimeout 5"] {
        assert_eq!(
            server.parse(line, &at(3)).executable().unwrap().1,
            "setidletimeout"
        );
    }
    // Brigadier's integer argument bounded to 0: argument.integer.low for -1 below 0.
    let e = server
        .parse("setidletimeout -1", &at(3))
        .executable()
        .unwrap_err();
    assert_eq!(e.message.plain(), "argument.integer.low");
    // Past i32 the number itself is unreadable.
    let e = server
        .parse("setidletimeout 2147483648", &at(3))
        .executable()
        .unwrap_err();
    assert_eq!(e.message.plain(), "parsing.int.invalid");
}

#[test]
fn time_argument_rounds_like_math_round_double() {
    let ticks = |input: &str| {
        let reg = reg();
        let parse = vanilla::dispatcher().parse(input, &reg);
        let (ctx, _) = parse.executable().unwrap();
        match ctx.args.iter().find(|a| a.name == "time").unwrap().value {
            Arg::Int(t) => t,
            ref other => panic!("{other:?}"),
        }
    };
    // 26.4 reads a double and rounds with Math.round(double): 0.49999997 + 0.5 stays below 1.
    assert_eq!(ticks("time set 0.49999997t"), 0);
    assert_eq!(ticks("time set 0.5t"), 1);
    assert_eq!(ticks("time add -2.5t"), -2);
}

#[test]
fn time_argument_errors_are_the_double_ones() {
    // No number at all: Brigadier's readDouble, not readFloat.
    let e = vanilla::dispatcher()
        .parse("weather clear abc", &reg())
        .executable()
        .unwrap_err();
    assert_eq!(e.message.plain(), "parsing.double.expected");
    // The tick count is a long: 2147483648 is past the i32 bound, not clamped to it.
    let e = vanilla::dispatcher()
        .parse("weather clear 2147483648", &reg())
        .executable()
        .unwrap_err();
    assert_eq!(e.message.plain(), "argument.time.tick_count_too_high");
}

#[test]
fn recipe_advancement_and_structure_arguments_check_the_registry_at_parse() {
    // 26.4 removed resource_key and resource_or_tag_key: these arguments are
    // ResourceArgument / ResourceOrTagArgument, so an unknown id (or tag, for
    // locate structure) fails while parsing, not when the command runs.
    for (line, key) in [
        (
            "recipe give @s minecraft:nope",
            "argument.resource.not_found",
        ),
        (
            "advancement grant @s only minecraft:nope",
            "argument.resource.not_found",
        ),
        (
            "locate structure minecraft:nope",
            "argument.resource.not_found",
        ),
        (
            "locate structure #minecraft:nope",
            "argument.resource_tag.not_found",
        ),
    ] {
        let e = vanilla::dispatcher()
            .parse(line, &reg())
            .executable()
            .unwrap_err();
        assert_eq!(e.message.plain(), key, "{line}");
    }
    assert_eq!(
        run("locate structure minecraft:village_plains").unwrap().0,
        "locate.structure"
    );
    assert_eq!(
        run("advancement grant @s only minecraft:story/root")
            .unwrap()
            .0,
        "advancement"
    );
}

#[test]
fn a_dedicated_servers_owners_can_stop_and_save_it() {
    // StopCommand, SaveAllCommand, SaveOffCommand and SaveOnCommand:
    // Commands.hasPermission(LEVEL_OWNERS), an admin (3) gets none of them.
    let server = vanilla::game_tree(false, false, true);
    let at = |permission| Registries {
        permission,
        ..reg()
    };
    for (line, id) in [
        ("stop", "stop"),
        ("save-all", "save-all"),
        ("save-all flush", "save-all"),
        ("save-off", "save-off"),
        ("save-on", "save-on"),
    ] {
        assert_eq!(
            server.parse(line, &at(4)).executable().unwrap().1,
            id,
            "{line}"
        );
        assert!(server.parse(line, &at(3)).executable().is_err(), "{line}");
    }
}

#[test]
fn local_coordinate_missing_after_space_expects_a_coordinate() {
    // LocalCoordinates.readDouble: nothing left to read is ERROR_EXPECTED_DOUBLE,
    // with the cursor where it stopped; only a non-'^' character is "mixed".
    let reg = reg();
    let parse = |text: &str| {
        let mut r = Reader::new(text);
        let e = ArgType::Vec3 { center: true }
            .parse(&mut r, &reg)
            .map(|_| ())
            .unwrap_err();
        (e.key, e.cursor)
    };
    assert_eq!(parse("^1 "), ("argument.pos.missing.double".into(), 3));
    assert_eq!(parse("^1 ^2 "), ("argument.pos.missing.double".into(), 6));
    assert_eq!(parse("^1 ~"), ("argument.pos.mixed".into(), 0));
}

/// `execute … run` redirects back to the root, so a crafted deeply nested chain
/// recurses `parse_nodes` once per level. It must be rejected by the depth guard,
/// never overflow the parsing thread's stack (a stack overflow would abort this
/// test binary rather than let it pass).
#[test]
fn deeply_nested_execute_run_is_rejected_not_overflowed() {
    let mut deep = String::from("say hi");
    for _ in 0..400 {
        deep = format!("execute if entity @s run {deep}");
    }
    assert!(run(&deep).is_err());
}

/// The guard is high enough that real command chains still parse.
#[test]
fn shallow_execute_run_still_parses() {
    assert!(run("execute if entity @s run say hi").is_ok());
    assert!(run("execute as @a at @s run tp @s 0 0 0").is_ok());
    // A data pack's "all of these nearby" check chains dozens of conditions.
    let chain = "if entity @s ".repeat(45);
    assert!(run(&format!("execute {chain}run say hi")).is_ok());
}

#[test]
fn h149_cardinal_local_positions_use_exact_table_values() {
    let mut failures = Vec::new();
    let got = Coordinates::Local([0.75, 0.5, 1.25])
        .position([8.5, 202.25, 8.5], [0.0f32, 0.0f32])
        .map(f64::to_bits);
    let want = [
        0x4022800000000000u64,
        0x4069580000000000u64,
        0x4023800000000000u64,
    ];
    if got != want {
        failures.push(("south", got, want));
    }
    let got = Coordinates::Local([0.75, 0.5, 1.25])
        .position([8.5, 202.25, 8.5], [90.0f32, 0.0f32])
        .map(f64::to_bits);
    let want = [
        0x401d000000000000u64,
        0x4069580000000000u64,
        0x4022800000000000u64,
    ];
    if got != want {
        failures.push(("west", got, want));
    }
    let got = Coordinates::Local([0.75, 0.5, 1.25])
        .position([8.5, 202.25, 8.5], [180.0f32, 0.0f32])
        .map(f64::to_bits);
    let want = [
        0x401f000000000000u64,
        0x4069580000000000u64,
        0x401d000000000000u64,
    ];
    if got != want {
        failures.push(("north", got, want));
    }
    let got = Coordinates::Local([0.75, 0.5, 1.25])
        .position([8.5, 202.25, 8.5], [270.0f32, 0.0f32])
        .map(f64::to_bits);
    let want = [
        0x4023800000000000u64,
        0x4069580000000000u64,
        0x401f000000000000u64,
    ];
    if got != want {
        failures.push(("east", got, want));
    }
    assert!(
        failures.is_empty(),
        "exact cardinal local-coordinate bit mismatches: {failures:#?}"
    );
}

#[test]
fn h149_oblique_local_offsets_are_grouped_before_the_origin() {
    let world = Coordinates::World([
        Coord {
            relative: true,
            value: 0.75,
        },
        Coord {
            relative: true,
            value: 0.5,
        },
        Coord {
            relative: true,
            value: 1.25,
        },
    ]);
    assert_eq!(
        world
            .position([8.5, 202.25, 8.5], [37.5, -22.25])
            .map(f64::to_bits),
        [9.25f64, 202.75, 9.75].map(f64::to_bits),
        "unchanged world/relative control before local failures"
    );
    let mut failures = Vec::new();
    let got = Coordinates::Local([0.1, 0.1, 0.1])
        .position([8.5, 202.25, 8.5], [37.5f32, -22.25f32])
        .map(f64::to_bits);
    // 26.4's `Mth` rounds to the nearest sine-table entry; bits computed on
    // the 26.4 client jar with vanilla's angles and grouping.
    let want = [
        0x40211791fae2d883u64,
        0x40694c2c5eea1f71u64,
        0x40213562eb1740c6u64,
    ];
    if got != want {
        failures.push(("oblique", got, want));
    }
    let got = Coordinates::Local([0.1, 0.1, 0.1])
        .position([8.5, 202.25, 8.5], [123.75f32, 47.125f32])
        .map(f64::to_bits);
    let want = [
        0x4020a764335037f9u64,
        0x406947d506629374u64,
        0x4021025f108a2dfbu64,
    ];
    if got != want {
        failures.push(("positioned_oblique", got, want));
    }
    assert!(
        failures.is_empty(),
        "exact oblique local-coordinate bit mismatches: {failures:#?}"
    );
}

#[test]
fn a_custom_argument_parses_completes_and_keeps_its_id() {
    let argument = ArgType::Custom(CustomArgument::new(
        "example:machine",
        CustomArgumentKind::Word,
        |input| {
            if input == "press" {
                Ok(input.to_owned())
            } else {
                Err(Text::literal(format!("unknown machine `{input}`")))
            }
        },
        |_, prefix| {
            ["press", "furnace"]
                .into_iter()
                .filter(|machine| machine.starts_with(prefix))
                .map(|text| CustomSuggestion {
                    text: text.to_owned(),
                    tooltip: None,
                    replace_start: None,
                })
                .collect()
        },
    ));
    let mut dispatcher = Dispatcher::new();
    let command = dispatcher.literal(0, "machine");
    let use_node = dispatcher.literal(command, "use");
    let machine = dispatcher.argument(use_node, "machine", argument);
    dispatcher.executes(machine, "test");

    let registries = reg();
    let parsed = dispatcher.parse("machine use press", &registries);
    let (context, _) = parsed.executable().unwrap();
    assert_eq!(
        context.get("machine"),
        Some(&Arg::Custom {
            kind: "example:machine".into(),
            value: "press".into(),
        })
    );
    let error = dispatcher
        .parse("machine use banana", &registries)
        .executable()
        .unwrap_err();
    assert_eq!(error.message, Text::literal("unknown machine `banana`"));

    let typed = "machine use pr";
    let (_, suggestions) = dispatcher.suggestions(
        &dispatcher.parse(typed, &registries),
        typed.len(),
        &registries,
    );
    assert_eq!(
        suggestions
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["press"]
    );
}

#[test]
fn a_greedy_custom_argument_takes_the_rest_of_the_line() {
    let argument = ArgType::Custom(CustomArgument::new(
        "example:note",
        CustomArgumentKind::Greedy,
        |input| Ok(input.trim().to_owned()),
        |_, _| Vec::new(),
    ));
    let mut dispatcher = Dispatcher::new();
    let note = dispatcher.literal(0, "note");
    let set = dispatcher.literal(note, "set");
    let text = dispatcher.argument(set, "text", argument);
    dispatcher.executes(text, "test");

    let registries = reg();
    let parsed = dispatcher.parse("note set hello there", &registries);
    let (context, _) = parsed.executable().unwrap();
    assert_eq!(
        context.get("text"),
        Some(&Arg::Custom {
            kind: "example:note".into(),
            value: "hello there".into(),
        })
    );
}

fn execute_with_count(dispatcher: &mut Dispatcher, parent: usize, name: &str, min: i32) {
    let count = dispatcher.argument(parent, name, ArgType::Integer { min, max: i32::MAX });
    dispatcher.executes(count, "test");
}

#[test]
fn a_token_custom_argument_takes_one_space_free_token_and_the_arguments_after_it_still_parse() {
    let argument = ArgType::Custom(CustomArgument::new(
        "example:account",
        CustomArgumentKind::Token,
        |input| Ok(input.to_owned()),
        |_, _| Vec::new(),
    ));
    let mut dispatcher = Dispatcher::new();
    let eco = dispatcher.literal(0, "eco");
    let give = dispatcher.literal(eco, "give");
    let who = dispatcher.argument(give, "who", argument);
    execute_with_count(&mut dispatcher, who, "amount", 0);

    let registries = reg();
    for (line, token) in [
        ("eco give * 5", "*"),
        ("eco give ** 5", "**"),
        ("eco give mod:acct/1 5", "mod:acct/1"),
    ] {
        let parsed = dispatcher.parse(line, &registries);
        let (context, _) = parsed.executable().unwrap_or_else(|_| panic!("{line}"));
        assert_eq!(
            context.get("who"),
            Some(&Arg::Custom {
                kind: "example:account".into(),
                value: token.into(),
            }),
            "{line}"
        );
        assert_eq!(context.get("amount"), Some(&Arg::Int(5)), "{line}");
    }
}

#[test]
fn a_quotable_custom_argument_reads_a_word_or_a_quoted_phrase_before_the_next_argument() {
    let argument = ArgType::Custom(CustomArgument::new(
        "example:quest",
        CustomArgumentKind::Quotable,
        |input| Ok(input.to_owned()),
        |_, _| Vec::new(),
    ));
    let mut dispatcher = Dispatcher::new();
    let quests = dispatcher.literal(0, "quests");
    let open = dispatcher.literal(quests, "open");
    let object = dispatcher.argument(open, "object", argument);
    execute_with_count(&mut dispatcher, object, "count", 0);

    let registries = reg();
    for (line, expected) in [
        ("quests open 0A1B2C 7", "0A1B2C"),
        ("quests open a_b-c.d+1 7", "a_b-c.d+1"),
        (r##"quests open "#chapter_one" 7"##, "#chapter_one"),
        (r#"quests open "Some Title" 7"#, "Some Title"),
        (r#"quests open 'say "hi"' 7"#, r#"say "hi""#),
        (r#"quests open "it's" 7"#, "it's"),
        (r#"quests open "a \"b\" \\ c" 7"#, r#"a "b" \ c"#),
        (r#"quests open 'it\'s' 7"#, "it's"),
        (r#"quests open "" 7"#, ""),
        ("quests open '' 7", ""),
        (r#"quests open "Глава один" 7"#, "Глава один"),
    ] {
        let parsed = dispatcher.parse(line, &registries);
        let (context, _) = parsed
            .executable()
            .unwrap_or_else(|e| panic!("{line}: {e:?}"));
        assert_eq!(
            context.get("object"),
            Some(&Arg::Custom {
                kind: "example:quest".into(),
                value: expected.into(),
            }),
            "{line}"
        );
        assert_eq!(context.get("count"), Some(&Arg::Int(7)), "{line}");
    }
}

#[test]
fn a_quotable_custom_argument_refuses_a_bad_quote_with_brigadiers_cursor_errors() {
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let called = calls.clone();
    let argument = ArgType::Custom(CustomArgument::new(
        "example:quest",
        CustomArgumentKind::Quotable,
        move |input| {
            called.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(input.to_owned())
        },
        |_, _| Vec::new(),
    ));
    let mut dispatcher = Dispatcher::new();
    let quests = dispatcher.literal(0, "quests");
    let object = dispatcher.argument(quests, "object", argument);
    execute_with_count(&mut dispatcher, object, "count", 0);

    let registries = reg();
    let unclosed = dispatcher
        .parse(r#"quests "unclosed"#, &registries)
        .executable()
        .unwrap_err();
    assert_eq!(
        unclosed.message.translation_key(),
        Some("parsing.quote.expected.end")
    );
    assert_eq!(unclosed.cursor, r#"quests "unclosed"#.len());

    for bad in [r#"quests "\q" 1"#, r#"quests '\"' 1"#, r#"quests "\'" 1"#] {
        let err = dispatcher.parse(bad, &registries).executable().unwrap_err();
        assert_eq!(
            err.message.translation_key(),
            Some("parsing.quote.escape"),
            "{bad}"
        );
    }
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "mod parser must not run when quote lexing fails"
    );

    assert!(
        dispatcher
            .parse(r#"quests "a"b 1"#, &registries)
            .executable()
            .is_err()
    );
}

#[test]
fn a_quotable_custom_completion_replaces_the_partly_quoted_prefix() {
    let argument = ArgType::Custom(CustomArgument::new(
        "example:quest",
        CustomArgumentKind::Quotable,
        |input| Ok(input.to_owned()),
        |_, prefix| {
            let typed = prefix.trim_start_matches(['"', '\'']);
            if "Getting Started".starts_with(typed) {
                vec![CustomSuggestion {
                    text: "\"Getting Started\"".into(),
                    tooltip: None,
                    replace_start: None,
                }]
            } else {
                Vec::new()
            }
        },
    ));
    let mut dispatcher = Dispatcher::new();
    let quests = dispatcher.literal(0, "quests");
    let open = dispatcher.literal(quests, "open");
    let object = dispatcher.argument(open, "object", argument);
    dispatcher.executes(object, "test");

    let registries = reg();
    let typed = r#"quests open "Getting St"#;
    let parse = dispatcher.parse(typed, &registries);
    let (range, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
    assert_eq!(range, (12, typed.len()));
    assert_eq!(suggestions.len(), 1);
    let completed = suggestions[0].apply(typed);
    assert_eq!(completed, r#"quests open "Getting Started""#);
    let parsed = dispatcher.parse(&completed, &registries);
    let (context, _) = parsed.executable().unwrap();
    assert_eq!(
        context.get("object"),
        Some(&Arg::Custom {
            kind: "example:quest".into(),
            value: "Getting Started".into(),
        })
    );
    // A missing token is not a command.
    assert!(
        dispatcher
            .parse("eco give ", &registries)
            .executable()
            .is_err()
    );
}

#[test]
fn an_id_custom_argument_reads_vanilla_identifier_preserves_spelling_and_suggests() {
    let parse_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let argument_parse_calls = parse_calls.clone();
    let argument = ArgType::Custom(CustomArgument::new(
        "tconstruct:modifier",
        CustomArgumentKind::Id,
        move |input| {
            argument_parse_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match input {
                "tconstruct:haste" | "haste" | ":haste" | "a:b:c" => Ok(format!("parsed:{input}")),
                _ => Err(Text::literal(format!("unknown modifier: {input}"))),
            }
        },
        |_, prefix| {
            ["tconstruct:haste", "tconstruct:luck"]
                .into_iter()
                .filter(|id| id.starts_with(prefix))
                .map(|id| CustomSuggestion {
                    text: id.to_owned(),
                    tooltip: None,
                    replace_start: None,
                })
                .collect()
        },
    ));
    let mut dispatcher = Dispatcher::new();
    let root = dispatcher.literal(0, "modifier");
    let id = dispatcher.argument(root, "modifier", argument);
    execute_with_count(&mut dispatcher, id, "level", 1);

    let registries = reg();
    // Original spelling is passed to mod code (no default `minecraft:` added before `parse`)
    // and following arguments still parse.
    for (line, expected) in [
        ("modifier tconstruct:haste 2", "parsed:tconstruct:haste"),
        ("modifier haste 2", "parsed:haste"),
        ("modifier :haste 2", "parsed::haste"),
    ] {
        let parsed = dispatcher.parse(line, &registries);
        let (context, _) = parsed
            .executable()
            .unwrap_or_else(|e| panic!("{line}: {e:?}"));
        assert_eq!(
            context.get("modifier"),
            Some(&Arg::Custom {
                kind: "tconstruct:modifier".into(),
                value: expected.into(),
            }),
            "{line}"
        );
        assert_eq!(context.get("level"), Some(&Arg::Int(2)), "{line}");
    }

    // Stops at the first invalid character (`!`), so the trailing `!` fails parsing.
    assert!(
        dispatcher
            .parse("modifier tconstruct:haste!2", &registries)
            .executable()
            .is_err()
    );

    // Invalid vanilla identifier syntax fails with `argument.id.invalid` at the argument start,
    // before the mod's parser runs: the callback would accept `a:b:c`, so only identifier
    // validation can refuse it here.
    let calls_before = parse_calls.load(std::sync::atomic::Ordering::SeqCst);
    let invalid = dispatcher
        .parse("modifier a:b:c 2", &registries)
        .executable()
        .unwrap_err();
    assert_eq!(invalid.message.plain(), "argument.id.invalid");
    assert_eq!(invalid.cursor, "modifier ".len());
    assert_eq!(
        parse_calls.load(std::sync::atomic::Ordering::SeqCst),
        calls_before,
        "the mod parser must not run for an invalid identifier"
    );

    // Mod refusal resets the cursor to the start of the argument.
    let refused = dispatcher
        .parse("modifier tconstruct:unknown 2", &registries)
        .executable()
        .unwrap_err();
    assert_eq!(refused.cursor, "modifier ".len());
    assert_eq!(
        refused.message.plain(),
        "unknown modifier: tconstruct:unknown"
    );

    // Suggestions still reach the custom provider.
    let typed = "modifier tconstruct:h";
    let parse = dispatcher.parse(typed, &registries);
    let (range, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
    assert_eq!(range, ("modifier ".len(), typed.len()));
    assert_eq!(
        suggestions
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["tconstruct:haste"]
    );
}

#[test]
fn read_token_stops_at_a_space_and_is_empty_at_one() {
    let mut reader = Reader::new("a*:/b rest");
    assert_eq!(reader.read_token(), "a*:/b");
    assert_eq!(reader.cursor, 5);
    assert_eq!(reader.read_token(), "");
    assert_eq!(reader.cursor, 5);
}

#[test]
fn an_empty_ask_server_result_keeps_the_request_but_has_no_replacement_range() {
    let mut dispatcher = Dispatcher::new();
    let probe = dispatcher.literal(0, "probe");
    let value = dispatcher.argument(probe, "value", ArgType::Identifier);
    dispatcher.suggests(value, Suggests::AskServer);
    let registries = reg();
    let typed = "probe 😀";
    let parse = dispatcher.parse(typed, &registries);
    let (range, list, ask) = dispatcher.client_suggestions_asking(&parse, typed.len(), &registries);
    assert!(ask, "the client asks the server for this node");
    assert!(list.is_empty(), "the identifier itself suggests nothing");
    assert_eq!(range, (0, 0));
    let (range, list) = dispatcher.suggestions(&parse, typed.len(), &registries);
    assert!(list.is_empty());
    assert_eq!(range, (0, 0));
}

#[test]
fn an_expanded_suggestion_past_the_packet_text_limit_is_left_out() {
    // Two completions that each fit the packet's 32767 UTF-16 units on their own: one replaces
    // the whole 32002-character text, the other only its last character. Padding the second with
    // the prefix it starts after expands to 64768 characters, so the packet cannot carry it; it
    // is left out and the first one stays.
    let input = "a".repeat(32002);
    let whole = || Suggestion {
        range: (0, input.len()),
        text: "short".into(),
        tooltip: None,
        int_value: None,
    };
    let from_last = |len: usize| Suggestion {
        range: (input.len() - 1, input.len()),
        text: "b".repeat(len),
        tooltip: None,
        int_value: None,
    };
    let (range, merged) = merge_suggestions(&input, vec![whole(), from_last(32767)]);
    assert_eq!(range, (0, input.len()));
    assert_eq!(
        merged.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
        ["short"]
    );
    // The kept one applies to the whole text, so the chat can still offer it.
    assert_eq!(merged[0].apply(&input), "short");
    // The limit counts the expanded text: the 32001 characters in front of the last one plus
    // its own 766 is exactly 32767 and stays, one character more does not.
    let (_, merged) = merge_suggestions(&input, vec![whole(), from_last(766)]);
    assert_eq!(merged.len(), 2);
    assert!(
        merged
            .iter()
            .any(|s| s.text.encode_utf16().count() == 32767),
        "a completion expanded to exactly the limit stays"
    );
    let (_, merged) = merge_suggestions(&input, vec![whole(), from_last(767)]);
    assert_eq!(merged.len(), 1, "32768 characters cannot cross the wire");
}

#[test]
fn a_custom_suggestion_replaces_only_the_token_it_names() {
    let argument = ArgType::Custom(CustomArgument::new(
        "example:pattern",
        CustomArgumentKind::Greedy,
        |input| Ok(input.to_owned()),
        |_, prefix| {
            let start = prefix.rfind(' ').map_or(0, |space| space + 1);
            let mut out: Vec<CustomSuggestion> = ["stone", "dirt"]
                .into_iter()
                .filter(|block| block.starts_with(&prefix[start..]))
                .map(|block| CustomSuggestion {
                    text: block.to_owned(),
                    tooltip: None,
                    replace_start: Some(start),
                })
                .collect();
            // A suggestion past the typed text is left out, never applied.
            out.push(CustomSuggestion {
                text: "nowhere".to_owned(),
                tooltip: None,
                replace_start: Some(prefix.len() + 1),
            });
            out
        },
    ));
    let mut dispatcher = Dispatcher::new();
    let replace = dispatcher.literal(0, "replace");
    let pattern = dispatcher.argument(replace, "pattern", argument);
    dispatcher.executes(pattern, "test");

    let registries = reg();
    let typed = "replace stone st";
    let parse = dispatcher.parse(typed, &registries);
    let (range, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
    assert_eq!(range, (14, typed.len()), "the range covers the typed token");
    assert_eq!(
        suggestions
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["stone"]
    );
    assert_eq!(suggestions[0].apply(typed), "replace stone stone");
}

#[test]
fn a_split_character_completion_does_not_displace_a_valid_neighbor() {
    let argument = ArgType::Custom(CustomArgument::new(
        "example:unicode",
        CustomArgumentKind::Greedy,
        |input| Ok(input.to_owned()),
        |_, _| {
            vec![
                CustomSuggestion {
                    text: "emerald".into(),
                    tooltip: None,
                    replace_start: Some(0),
                },
                CustomSuggestion {
                    text: "broken".into(),
                    tooltip: None,
                    replace_start: Some(1),
                },
            ]
        },
    ));
    let mut dispatcher = Dispatcher::new();
    let probe = dispatcher.literal(0, "probe");
    let value = dispatcher.argument(probe, "value", argument);
    dispatcher.executes(value, "test");
    let registries = reg();
    let typed = "probe é";
    let (range, suggestions) = dispatcher.suggestions(
        &dispatcher.parse(typed, &registries),
        typed.len(),
        &registries,
    );
    assert_eq!(range, (6, 8));
    assert_eq!(
        suggestions
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["emerald"]
    );
    assert_eq!(suggestions[0].apply(typed), "probe emerald");
}

#[test]
fn a_free_identifier_keeps_vanillas_empty_paths_and_rejects_invalid_namespaces() {
    let mut dispatcher = Dispatcher::new();
    let probe = dispatcher.literal(0, "probe");
    let value = dispatcher.argument(probe, "value", ArgType::Identifier);
    dispatcher.executes(value, "test");
    let registries = reg();
    for (raw, expected) in [
        ("//path", "minecraft://path"),
        (":", "minecraft:"),
        ("namespace:", "namespace:"),
        ("namespace:lower/path", "namespace:lower/path"),
    ] {
        let typed = format!("probe {raw}");
        let parsed = dispatcher.parse(&typed, &registries);
        let (context, _) = parsed.executable().unwrap();
        assert_eq!(
            context.get("value"),
            Some(&Arg::Str(expected.into())),
            "{raw}"
        );
    }
    for raw in ["name/space:path", "namespace:Upper"] {
        let typed = format!("probe {raw}");
        assert!(
            dispatcher.parse(&typed, &registries).executable().is_err(),
            "{raw}"
        );
    }
}

#[test]
fn a_loot_table_argument_without_a_namespace_is_a_minecraft_one() {
    let reg = reg();
    for ty in [
        ArgType::ResourceOrId("minecraft:loot_table"),
        ArgType::ServerLootTable,
    ] {
        for (line, value) in [
            ("chests/x", "minecraft:chests/x"),
            (":chests/x", "minecraft:chests/x"),
            ("minecraft:chests/x", "minecraft:chests/x"),
            ("{pools:[]}", "{pools:[]}"),
        ] {
            let parsed = ty.parse(&mut Reader::new(line), &reg);
            assert_eq!(parsed.unwrap(), Arg::Resource(value.into()), "{line}");
        }
    }
}

/// A loot table entry's `#tag` value is read with `Identifier.read` on the
/// substring (`TagKey.hashedCodec`): an invalid name fails the holder-set
/// either (a list or one inline table second), and a readable name the
/// registry does not hold as a loot-table tag fails as missing, measured
/// on vanilla 26.3 by tools/test_inline_loot_reference_parity.py.
#[test]
fn a_loot_table_tag_name_is_read_as_an_identifier() {
    let decode = |registries: &Registries, value: &str| {
        let text = format!(
            "{{pools:[{{rolls:1,entries:[{{type:\"minecraft:loot_table\",value:\"{value}\"}}]}}]}}"
        );
        let tag = crate::snbt::parse_fully(&text).unwrap();
        crate::codec::decode("minecraft:loot_table", &tag, registries)
    };
    let registries = reg();
    assert_eq!(
        decode(&registries, "#bad id!").unwrap_err(),
        "Failed to parse either. First: Not a valid resource location: bad id! \
         Non [a-z0-9/._-] character in path of location: minecraft:bad id!; \
         Second: Failed to parse either. First: Not a list: \"#bad id!\"; \
         Second: Not a map: \"#bad id!\""
    );
    assert_eq!(
        decode(&registries, "#..:x").unwrap_err(),
        "Failed to parse either. First: Not a valid resource location: ..:x \
         Non [a-z0-9_.-] character in namespace of identifier: ..:x; \
         Second: Failed to parse either. First: Not a list: \"#..:x\"; \
         Second: Not a map: \"#..:x\""
    );
    for (value, id) in [
        ("#", "minecraft:"),
        ("#:planks", "minecraft:planks"),
        ("#planks", "minecraft:planks"),
        ("#minecraft:", "minecraft:"),
        ("#a:b/c", "a:b/c"),
        ("#..", "minecraft:.."),
    ] {
        assert_eq!(
            decode(&registries, value).unwrap_err(),
            format!("Missing tag: '{id}' in 'minecraft:loot_table'"),
            "{value}"
        );
    }
    let mut tagged = reg();
    tagged
        .by_registry
        .entry("minecraft:loot_table".into())
        .or_default()
        .tags = vec![
        "minecraft:".into(),
        "minecraft:planks".into(),
        "a:b/c".into(),
        "minecraft:..".into(),
    ];
    for value in ["#", "#:planks", "#planks", "#minecraft:", "#a:b/c", "#.."] {
        assert!(decode(&tagged, value).is_ok(), "{value}");
    }
}

#[test]
fn profiler_commands_parse_and_complete_for_a_player_without_operator_permission() {
    let reg = Registries {
        permission: 0,
        ..reg()
    };
    let tree = vanilla::game_dispatcher().with_profiler();
    for line in [
        "profiler start",
        "profiler start client",
        "profiler start gpu",
        "profiler start client gpu_detail",
        "profiler stop server",
        "profiler status",
        "profiler share",
        "profiler share profile-20251107-143844Z",
        "profiler open",
        "profiler open profile-20251107-143844Z",
        "profiler mark slow frame",
    ] {
        assert_eq!(
            tree.parse(line, &reg).executable().unwrap().1,
            PROFILER_COMMAND,
            "{line}"
        );
    }
    let input = "profiler start ";
    let parse = tree.parse(input, &reg);
    let sides: Vec<_> = tree
        .client_suggestions(&parse, input.len(), &reg)
        .1
        .into_iter()
        .map(|s| s.text)
        .collect();
    assert_eq!(sides, ["client", "detailed", "gpu", "gpu_detail", "server"]);
    for line in [
        "profiler start --gpu",
        "profiler stop gpu",
        "profiler start gpu client",
        "profiler start detailed 0",
        "profiler start detailed 61",
        "profiler compare server",
    ] {
        assert!(tree.parse(line, &reg).executable().is_err(), "{line}");
    }
    assert!(vanilla::game_dispatcher().find("profiler").is_none());
    assert!(tree.has_horizon_profiler());
}

#[test]
fn a_servers_own_profiler_keeps_its_node_and_is_not_horizons() {
    let mut server = vanilla::game_dispatcher().clone();
    let node = server.literal(0, "profiler");
    server.executes(node, "server:profiler");
    let open = server.literal(node, "open");
    server.executes(open, "server:profiler");
    let tree = server.with_profiler();
    assert!(!tree.has_horizon_profiler());
    let input = "profiler ";
    let parse = tree.parse(input, &reg());
    let offered: Vec<_> = tree
        .client_suggestions(&parse, input.len(), &reg())
        .1
        .into_iter()
        .map(|s| s.text)
        .collect();
    assert_eq!(offered, ["open"]);
    assert!(!vanilla::game_dispatcher().has_horizon_profiler());
}

/// `warp` (runs), `warp set <amount>` (runs) and `pay <target>` (runs), all open to everyone.
fn paths_tree() -> Dispatcher {
    let mut d = Dispatcher::new();
    let warp = d.literal(0, "warp");
    d.executes(warp, "warp");
    let set = d.literal(warp, "set");
    let amount = d.argument(set, "amount", ArgType::Word);
    d.executes(amount, "warp_set");
    let pay = d.literal(0, "pay");
    let target = d.argument(pay, "target", ArgType::Word);
    d.executes(target, "pay");
    d
}

fn offered_at(tree: &Dispatcher, input: &str) -> Vec<String> {
    let reg = reg();
    let parse = tree.parse(input, &reg);
    tree.client_suggestions(&parse, input.len(), &reg)
        .1
        .into_iter()
        .map(|s| s.text)
        .collect()
}

fn child_named(tree: &Dispatcher, parent: usize, name: &str) -> usize {
    *tree.nodes[parent]
        .children
        .iter()
        .find(|&&child| tree.nodes[child].name() == name)
        .unwrap()
}

fn words(path: &[&str]) -> Vec<String> {
    path.iter().map(|word| (*word).to_owned()).collect()
}

#[test]
fn a_refused_path_is_not_suggested_and_a_branch_left_empty_goes_with_it() {
    let tree = paths_tree();
    assert_eq!(offered_at(&tree, ""), ["pay", "warp"]);
    // `pay <target>` is refused: the literal has nothing left below it, so it is not offered.
    let pruned = tree.without_paths(&[words(&["pay", "target"])]);
    assert_eq!(offered_at(&pruned, ""), ["warp"]);
    // The shared tree is not changed.
    assert_eq!(offered_at(&tree, ""), ["pay", "warp"]);
}

#[test]
fn a_refused_end_of_a_prefix_keeps_the_arguments_below_it_and_a_shared_prefix_stays() {
    let tree = paths_tree();
    // `warp set <amount>` is refused: `set` has nothing below it, `warp` still runs.
    let pruned = tree.without_paths(&[words(&["warp", "set", "amount"])]);
    assert_eq!(offered_at(&pruned, "warp "), Vec::<String>::new());
    let warp = child_named(&pruned, 0, "warp");
    assert!(pruned.nodes[warp].command.is_some());
    // `warp` itself is refused: it stops running but `set <amount>` is still reached through it.
    let pruned = tree.without_paths(&[words(&["warp"])]);
    let warp = child_named(&pruned, 0, "warp");
    assert!(pruned.nodes[warp].command.is_none());
    assert_eq!(offered_at(&pruned, "warp "), ["set"]);
}

#[test]
fn a_missing_path_changes_no_suggestion() {
    let tree = paths_tree();
    let pruned = tree.without_paths(&[words(&["nothing"]), words(&["warp", "nothing"])]);
    assert_eq!(offered_at(&pruned, ""), ["pay", "warp"]);
    assert_eq!(offered_at(&pruned, "warp "), ["set"]);
}
