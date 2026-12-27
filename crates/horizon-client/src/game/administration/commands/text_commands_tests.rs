//! `TitleCommand.showTitle` resolves the component for each target
//! (`ResolutionContext.withEntityOverride`), and `SelectorContents.resolve`
//! joins the matched entities with the object's own `separator`, else
//! `ComponentUtils.DEFAULT_SEPARATOR` (", " in gray).
use super::Game;
use crate::game::chat::PLAYER_NAME;
use horizon_client::text::{GRAY, Text};
use horizon_protocol::packets::play::Clientbound;

/// A server's game with the local player standing at the origin.
fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let mut game = crate::game::native_machines::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(0.5, 200.0, 0.5),
        )
        .unwrap(),
    );
    game
}

/// The actionbar and chat texts sent to a guest, as plain text.
fn guest_texts(
    receiver: &std::sync::mpsc::Receiver<horizon_client::lan::Out>,
) -> (Vec<String>, Vec<String>) {
    let plain = |tag: &horizon_core::nbt::Tag| {
        let json = horizon_client::scoreboard::tag_to_json(tag);
        horizon_client::component::to_text(&json, &mut |s| Text::literal(s)).plain()
    };
    let (mut actionbars, mut chats) = (Vec::new(), Vec::new());
    for sent in receiver.try_iter() {
        let bodies = match sent {
            horizon_client::lan::Out::Packet(p) => vec![p],
            horizon_client::lan::Out::Packets(p) => p,
            horizon_client::lan::Out::Disconnect(_) => continue,
        };
        for body in bodies {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let Ok(id) = reader.varint() else { continue };
            match Clientbound::decode(id, reader.rest()) {
                Ok(Clientbound::SetActionBarText(p)) => actionbars.push(plain(&p.text)),
                Ok(Clientbound::SystemChat(p)) => chats.push(plain(&p.content)),
                _ => {}
            }
        }
    }
    (actionbars, chats)
}

#[test]
#[ignore = "daily"]
fn a_selector_joins_with_its_own_separator_and_a_gray_comma_space_by_default() {
    let mut resources = None;
    let mut game = game(&mut resources);
    for x in [0.5, 2.5, 4.5] {
        assert!(
            game.run_command(&format!("summon minecraft:pig {x} 200.0 0.5 {{NoAI:1b}}")),
            "summon at {x}"
        );
    }
    assert!(game.run_command(
        r#"title @s actionbar {"text":"","extra":[{"selector":"@e[type=minecraft:pig]","separator":" | "}]}"#
    ));
    let overlay = game.titles.overlay.clone().expect("the actionbar");
    assert_eq!(overlay.plain(), "Pig | Pig | Pig");
    assert!(
        overlay.spans.iter().any(|s| s.text == " | "),
        "{:?}",
        overlay.spans
    );
    // ComponentUtils.DEFAULT_SEPARATOR.
    assert!(game.run_command(r#"title @s actionbar {"selector":"@e[type=minecraft:pig]"}"#));
    let overlay = game.titles.overlay.clone().expect("the actionbar");
    assert_eq!(overlay.plain(), "Pig, Pig, Pig");
    let separator = overlay
        .spans
        .iter()
        .find(|s| s.text == ", ")
        .expect("a separator span");
    assert_eq!(separator.style.color, Some(GRAY));
    // ComponentSerialization's FuzzyCodec: a `text` beside a `selector` is the
    // component's contents, the selector is ignored.
    assert!(
        game.run_command(r#"title @s actionbar {"text":"x","selector":"@e[type=minecraft:pig]"}"#)
    );
    assert_eq!(
        game.titles.overlay.as_ref().map(Text::plain).as_deref(),
        Some("x")
    );
    // ComponentSerialization.bootstrap puts `score` before `selector`.
    for line in [
        "scoreboard objectives add pts dummy",
        "scoreboard players set Holder pts 5",
        r#"title @s actionbar {"score":{"name":"Holder","objective":"pts"},"selector":"@e[type=minecraft:pig]"}"#,
    ] {
        assert!(game.run_command(line), "{line}");
    }
    assert_eq!(
        game.titles.overlay.as_ref().map(Text::plain).as_deref(),
        Some("5")
    );
    // ComponentSerialization.StrictEither: with a `type`, only the typed
    // codec decodes, so a typed `score` beside a `text` is the score, and a
    // typed `text` beside a `score` is the text.
    assert!(game.run_command(
        r#"title @s actionbar {"type":"score","text":"x","score":{"name":"Holder","objective":"pts"}}"#
    ));
    assert_eq!(
        game.titles.overlay.as_ref().map(Text::plain).as_deref(),
        Some("5")
    );
    assert!(game.run_command(
        r#"title @s actionbar {"type":"text","text":"x","score":{"name":"Holder","objective":"pts"}}"#
    ));
    assert_eq!(
        game.titles.overlay.as_ref().map(Text::plain).as_deref(),
        Some("x")
    );
}

/// `TextDisplay.readAdditionalSaveData`: a text display loaded (here by
/// summon, which loads its compound the same way) resolves its saved text
/// once against itself, so the kept compound — and the synched data built
/// from it — carry the score, the pig's name and the storage value as text.
/// An `nbt` part joins several matches with its own `separator`, resolves a
/// selector inside an interpreted value, and keeps the siblings in its
/// `extra` behind the resolved contents.
#[test]
#[ignore = "daily"]
fn a_loaded_text_display_resolves_its_saved_text_once() {
    let mut resources = None;
    let mut game = game(&mut resources);
    for line in [
        "scoreboard objectives add pts dummy",
        "scoreboard players set Holder pts 5",
        "data merge storage test:displaytest {answer:42}",
        "summon minecraft:pig 0.5 200.0 0.5 {NoAI:1b}",
    ] {
        assert!(game.run_command(line), "{line}");
    }
    assert!(game.run_command(
        r#"summon minecraft:text_display 0.5 200.0 0.5 {text:{"text":"","extra":[{"score":{"name":"Holder","objective":"pts"}},"|",{"selector":"@e[type=minecraft:pig]"}," | ",{"nbt":"answer","storage":"test:displaytest"}]}}"#
    ));
    let id = game
        .others
        .iter()
        .find(|o| o.kind == "minecraft:text_display")
        .expect("the summoned display")
        .id;
    let raw = game.persist.raw.get(&id).expect("the kept compound");
    let plain = |tag: &horizon_core::nbt::Tag| {
        horizon_client::scoreboard::comp_text(&horizon_client::scoreboard::tag_to_json(tag)).plain()
    };
    assert_eq!(
        plain(raw.get("text").expect("the saved text")),
        "5|Pig | 42"
    );
    let sent = horizon_client::text_display::text_display_data(raw, false)
        .into_iter()
        .find(|e| e.0 == 23)
        .map(|e| e.2)
        .expect("the text entry");
    match sent {
        horizon_protocol::entity_data::Value::Text(tag) => {
            assert_eq!(plain(&tag), "5|Pig | 42")
        }
        other => panic!("text entry is not a component: {other:?}"),
    }
    // More loaded displays, each resolved the same way: the kept compound
    // is checked by its plain text.
    let loaded = |game: &Game| {
        game.others
            .iter()
            .filter(|o| o.kind == "minecraft:text_display")
            .filter_map(|o| game.persist.raw.get(&o.id))
            .filter_map(|raw| raw.get("text"))
            .map(&plain)
            .collect::<Vec<_>>()
    };
    for line in [
        "data merge storage test:displaytest {pair:[1,2],picked:{selector:\"@e[type=minecraft:pig]\"}}",
        r#"summon minecraft:text_display 0.5 200.0 0.5 {text:{"nbt":"pair[]","storage":"test:displaytest","separator":{"text":"|"}}}"#,
        r#"summon minecraft:text_display 0.5 200.0 0.5 {text:{"nbt":"picked","storage":"test:displaytest","interpret":true}}"#,
        r#"summon minecraft:text_display 0.5 200.0 0.5 {text:{"nbt":"answer","storage":"test:displaytest","extra":[{"text":"!"}]}}"#,
    ] {
        assert!(game.run_command(line), "{line}");
    }
    let texts = loaded(&game);
    for want in ["1|2", "Pig", "42!"] {
        assert!(texts.iter().any(|t| t == want), "{want} in {texts:?}");
    }
    // The pictured display is the newest text display summoned after `known`.
    let newest_display = |game: &Game, known: &[u32]| {
        game.others
            .iter()
            .filter(|o| o.kind == "minecraft:text_display" && !known.contains(&o.id))
            .map(|o| o.id)
            .next()
            .expect("the newest display")
    };
    let known_ids = |game: &Game| game.others.iter().map(|o| o.id).collect::<Vec<_>>();
    let kept_text = |game: &Game, id: u32| {
        horizon_client::scoreboard::tag_to_json(
            game.persist
                .raw
                .get(&id)
                .expect("the kept compound")
                .get("text")
                .expect("the saved text"),
        )
    };
    // The original object's style wins over the resolved piece's own
    // (`withStyle` is `original.applyTo(resolved)`): a blue interpreted
    // part over a red stored component keeps the text, in blue.
    let known = known_ids(&game);
    for line in [
        r#"data merge storage test:displaytest {styled:{text:"42",color:"red"}}"#,
        r#"summon minecraft:text_display 6.5 200.0 0.5 {text:{"nbt":"styled","storage":"test:displaytest","interpret":true,"color":"blue"}}"#,
    ] {
        assert!(game.run_command(line), "{line}");
    }
    let styled = kept_text(&game, newest_display(&game, &known));
    assert_eq!(
        styled.get("text").and_then(|v| v.as_str()),
        Some("42"),
        "{styled}"
    );
    assert_eq!(
        styled.get("color").and_then(|v| v.as_str()),
        Some("blue"),
        "{styled}"
    );
    // A score name matching several entities fails the whole resolution:
    // `TextDisplay.readAdditionalSaveData` catches it and leaves the text
    // at its empty default, with no unresolved score left in the compound.
    let known = known_ids(&game);
    assert!(game.run_command(
        r#"summon minecraft:text_display 0.5 200.0 0.5 {text:{"score":{"name":"@e[type=minecraft:pig]","objective":"pts"}}}"#
    ));
    let failed = kept_text(&game, newest_display(&game, &known));
    assert_eq!(
        horizon_client::scoreboard::comp_text(&failed).plain(),
        "",
        "{failed}"
    );
    assert_eq!(failed.get("score"), None, "{failed}");
    // `/data merge entity` loads through `Entity.load` too, so the merged
    // display's new text resolves against itself like a loaded one's.
    assert!(
        game.run_command(
            r#"summon minecraft:text_display 100.5 200.0 0.5 {text:{"text":"plain"}}"#
        )
    );
    assert!(game.run_command(
        r#"data merge entity @e[type=minecraft:text_display,sort=furthest,limit=1] {text:{"score":{"name":"Holder","objective":"pts"}}}"#
    ));
    let merged = game
        .others
        .iter()
        .find(|o| o.kind == "minecraft:text_display" && o.position.x == 100.5)
        .expect("the merged display");
    let merged_text = game
        .persist
        .raw
        .get(&merged.id)
        .expect("the kept compound")
        .get("text")
        .expect("the saved text");
    assert_eq!(plain(merged_text), "5");
    // A stray `separator` beside `text` contents is no field of the decoded
    // component: it never resolves, so its multi-match score (two pigs now)
    // cannot fail the load.
    let known = known_ids(&game);
    for line in [
        "summon minecraft:pig 8.5 200.0 0.5 {NoAI:1b}",
        r#"summon minecraft:text_display 8.5 200.0 0.5 {text:{"text":"hi","separator":{"score":{"name":"@e[type=minecraft:pig]","objective":"pts"}}}}"#,
    ] {
        assert!(game.run_command(line), "{line}");
    }
    let stray = kept_text(&game, newest_display(&game, &known));
    assert_eq!(
        horizon_client::scoreboard::comp_text(&stray).plain(),
        "hi",
        "{stray}"
    );
    // An interpreted NBT element that does not decode as a component (the
    // 42) is dropped, separator-less, like a failed parse element.
    let known = known_ids(&game);
    for line in [
        r#"data merge storage test:displaytest {answerlist:[42,{text:"x"}]}"#,
        r#"summon minecraft:text_display 9.5 200.0 0.5 {text:{"nbt":"answerlist[]","storage":"test:displaytest","interpret":true}}"#,
    ] {
        assert!(game.run_command(line), "{line}");
    }
    let dropped = kept_text(&game, newest_display(&game, &known));
    assert_eq!(
        horizon_client::scoreboard::comp_text(&dropped).plain(),
        "x",
        "{dropped}"
    );
    // A plain string is literal text, even one that looks like a component
    // (`ComponentSerialization`'s string branch): nothing in it resolves.
    let known = known_ids(&game);
    let literal = r#"{"score":{"name":"Holder","objective":"pts"}}"#;
    assert!(game.run_command(&format!(
        "summon minecraft:text_display 10.5 200.0 0.5 {{text:'{literal}'}}"
    )));
    assert_eq!(
        kept_text(&game, newest_display(&game, &known)),
        serde_json::json!(literal)
    );
}

#[test]
#[ignore = "daily"]
fn a_title_score_wildcard_is_the_target_it_is_sent_to() {
    use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{Arc, atomic::AtomicI32, mpsc};
    let mut resources = None;
    let mut game = game(&mut resources);
    game.lan_host(
        crate::game::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            announce: false,
            ..NetConfig::loopback(0, "title-score".into(), 2)
        },
        HubConfig {
            default_game_mode: 0,
            guest_commands: true,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: crate::game::Dim::Overworld.id().into(),
            allow_flight: false,
            seed: 0,
            max_players: 2,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
    let (tx, rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: 2,
            uuid: 114,
            name: "TitleGuest".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        1002,
        [2.5, 200.0, 0.5],
        2,
    );
    guest.placed = true;
    guest.loaded = true;
    guest.permission = 2;
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    for line in [
        "scoreboard objectives add pts dummy",
        &format!("scoreboard players set {PLAYER_NAME} pts 3"),
        "scoreboard players set TitleGuest pts 7",
    ] {
        assert!(game.run_command(line), "{line}");
    }
    let score = r#"{"text":"","extra":[{"score":{"name":"*","objective":"pts"}}]}"#;
    assert!(game.run_command(&format!("title @a actionbar {score}")));
    assert!(game.run_command(&format!("tellraw @a {score}")));
    for g in &game.lan.as_ref().unwrap().hub.guests {
        g.sender.flush();
    }
    assert_eq!(
        game.titles.overlay.as_ref().map(Text::plain).as_deref(),
        Some("3"),
        "the local player's own score"
    );
    let (actionbars, chats) = guest_texts(&rx);
    assert_eq!(actionbars, vec!["7".to_owned()]);
    assert_eq!(chats, vec!["7".to_owned()]);
}

/// `BossBarCommands`, `TeamCommand` and `ScoreboardCommand` read their names
/// with `ComponentArgument.getResolvedComponent`, so a stored name holds what
/// `/tellraw` shows for the same component.
#[test]
#[ignore = "daily"]
fn stored_names_resolve_their_nbt_score_and_selector_parts() {
    use horizon_client::scoreboard::comp_text;
    let mut resources = None;
    let mut game = game(&mut resources);
    for line in [
        "scoreboard objectives add pts dummy",
        "scoreboard players set @s pts 5",
        "data merge storage test:names {n:\"Boss\"}",
        "summon minecraft:pig 2.5 200.0 0.5 {NoAI:1b}",
        "execute as @e[type=minecraft:pig] run scoreboard players set @s pts 7",
        r#"bossbar add test:nbt {"nbt":"n","storage":"test:names"}"#,
        r#"bossbar add test:score {"score":{"name":"@s","objective":"pts"}}"#,
        r#"team add red {"nbt":"n","storage":"test:names","plain":true}"#,
        r#"team modify red prefix {"score":{"name":"@s","objective":"pts"}}"#,
        r#"execute as @e[type=minecraft:pig] run team modify red suffix {"score":{"name":"*","objective":"pts"}}"#,
        r#"scoreboard objectives modify pts displayname {"nbt":"n","storage":"test:names"}"#,
        "summon minecraft:pig 4.5 200.0 0.5 {NoAI:1b}",
        r#"bossbar add test:pigs {"selector":"@e[type=minecraft:pig]","separator":" | "}"#,
    ] {
        assert!(game.run_command(line), "{line}");
    }
    let bar = |game: &Game, id: &str| {
        let bar = game.bosses.bars.get(id);
        bar.map(|b| comp_text(&b.name).plain())
    };
    assert_eq!(bar(&game, "test:nbt").as_deref(), Some("\"Boss\""));
    assert_eq!(bar(&game, "test:score").as_deref(), Some("5"));
    assert_eq!(bar(&game, "test:pigs").as_deref(), Some("Pig | Pig"));
    let team = game.score.board.team("red").expect("the team");
    assert_eq!(comp_text(&team.display_name).plain(), "\"Boss\"");
    assert_eq!(comp_text(&team.prefix).plain(), "5");
    // `ResolutionContext.Builder.withSource`: `*` is the source's entity.
    assert_eq!(comp_text(&team.suffix).plain(), "7");
    let objective = game.score.board.objective("pts").expect("the objective");
    assert_eq!(comp_text(&objective.display_name).plain(), "\"Boss\"");
    // ScoreContents.findTargetName throws for several entities, so the
    // command fails and stores nothing.
    assert!(!game.run_command(
        r#"bossbar add test:many {"score":{"name":"@e[type=minecraft:pig]","objective":"pts"}}"#
    ));
    assert_eq!(bar(&game, "test:many"), None);
}

/// `BlockDataSource.getData` reads the block at `Coordinates.getBlockPos` of
/// the command source: absolute, relative to its position, or local to its
/// rotation.
#[test]
#[ignore = "daily"]
fn an_nbt_block_position_is_relative_to_the_command_source() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.block_ticks
        .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    for line in [
        "forceload add 0 0",
        r#"setblock 0 199 0 chest{Items:[{Slot:0b,id:"minecraft:stone",count:1}]}"#,
    ] {
        assert!(game.run_command(line), "{line}");
    }
    let stone = "\"minecraft:stone\"";
    for (execute, block, want) in [
        ("", "0 199 0", stone),
        ("", "~ ~-1 ~", stone),
        ("", "~ ~ ~", ""),
        ("execute positioned 5 199 5 run ", "~-5 ~ ~-5", stone),
        (
            "execute positioned 0.5 199.5 -2.5 rotated 0 0 run ",
            "^ ^ ^3",
            stone,
        ),
    ] {
        let line = format!(
            r#"{execute}title @s actionbar {{"nbt":"Items[0].id","block":"{block}","plain":true}}"#
        );
        assert!(game.run_command(&line), "{line}");
        let shown = game.titles.overlay.as_ref().map(Text::plain);
        assert_eq!(shown.as_deref(), Some(want), "{line}");
    }
}

/// `SignBlockEntity.loadAdditional`: a sign with `allow_op_features` resolves its
/// lines each time a server level loads it (`resolveLines`): by `/setblock`,
/// `/data merge`, `/clone` or a placed template. Any other sign keeps them.
#[test]
#[ignore = "daily"]
fn an_op_sign_resolves_its_lines_as_it_loads() {
    let mut resources = None;
    let mut game = game(&mut resources);
    for line in [
        "scoreboard objectives add pts dummy",
        "scoreboard players set Holder pts 5",
        "summon minecraft:pig 0.5 200.0 0.5 {NoAI:1b}",
    ] {
        assert!(game.run_command(line), "{line}");
    }
    let lines = |game: &Game, x: i32| {
        let Some(horizon_client::chunk::block_entity::BlockEntity::Sign(sign)) =
            game.world.block_entities.get(&(x, 200, 3))
        else {
            panic!("no sign at {x}");
        };
        (
            sign.front.lines.clone(),
            sign.front.message(2),
            sign.back.lines[0].clone(),
        )
    };
    // A selector that doesn't parse stays the component it was.
    let broken = horizon_client::command::snbt::parse_fully(r#"{selector:"@e[type="}"#).unwrap();
    let keeps_broken = |game: &Game, x: i32| match game.world.block_entities.get(&(x, 200, 3)) {
        Some(horizon_client::chunk::block_entity::BlockEntity::Sign(sign)) => {
            sign.front.message(3) == broken
        }
        _ => false,
    };
    let text = r#"front_text:{messages:[{selector:"@e[type=pig]"},{score:{name:"Holder",objective:"pts"},color:"red"},"plain",{selector:"@e[type="}]},back_text:{messages:[{score:{name:"Holder",objective:"pts"}},"","",""]}"#;
    assert!(game.run_command(&format!(
        "setblock 1 200 3 minecraft:oak_sign{{allow_op_features:1b,{text}}}"
    )));
    let (front, third, back) = lines(&game, 1);
    assert_eq!(front[..3], ["Pig", "5", "plain"]);
    assert_eq!(third, horizon_core::nbt::Tag::String("plain".into()));
    assert_eq!(back, "5");
    assert!(keeps_broken(&game, 1));

    // Without `allow_op_features` the lines stay as they are.
    assert!(game.run_command(&format!("setblock 2 200 3 minecraft:oak_sign{{{text}}}")));
    let (front, _, back) = lines(&game, 2);
    assert_ne!(front[0], "Pig");
    assert_ne!(front[1], "5");
    assert_ne!(back, "5");

    // `/data merge` loads the whole sign again: that turns them into text.
    assert!(game.run_command("data merge block 2 200 3 {allow_op_features:1b}"));
    let (front, _, back) = lines(&game, 2);
    assert_eq!(front[..2], ["Pig", "5"]);
    assert_eq!(back, "5");
    assert!(keeps_broken(&game, 2));

    // A placed template's sign, too, and its lines can read the sign itself.
    let text = text.replace(r#","","",""]}"#, r#",{nbt:"id",block:"~ ~ ~"},"",""]}"#);
    assert!(game.run_command("setblock 3 200 3 minecraft:oak_sign"));
    let tag = horizon_client::command::snbt::parse_fully(&format!(
        "{{id:\"minecraft:sign\",allow_op_features:1b,{text}}}"
    ))
    .expect("the sign's data");
    let horizon_core::nbt::Tag::Compound(tag) = tag else {
        panic!("not a compound");
    };
    game.with_level(|_, level, _| {
        horizon_world::level::LevelAccess::load_block_entity(
            level,
            horizon_core::position::BlockPos::new(3, 200, 3),
            tag,
        );
    });
    game.process_level_events().unwrap();
    assert_eq!(lines(&game, 3).0[..2], ["Pig", "5"]);
    assert!(keeps_broken(&game, 3));
    let Some(horizon_client::chunk::block_entity::BlockEntity::Sign(sign)) =
        game.world.block_entities.get(&(3, 200, 3))
    else {
        panic!("no sign at 3");
    };
    assert!(sign.back.lines[1].contains("minecraft:sign"));
}
