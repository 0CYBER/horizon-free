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
        r#"summon minecraft:text_display 0.5 200.0 0.5 {text:'{"text":"","extra":[{"score":{"name":"Holder","objective":"pts"}},"|",{"selector":"@e[type=minecraft:pig]"}," | ",{"nbt":"answer","storage":"test:displaytest"}]}'}"#
    ));
    let id = game
        .others
        .iter()
        .find(|o| o.kind == "minecraft:text_display")
        .expect("the summoned display")
        .id;
    let raw = game.persist.raw.get(&id).expect("the kept compound");
    let plain = |tag: &horizon_core::nbt::Tag| {
        horizon_client::scoreboard::comp_text(&horizon_client::scoreboard::tag_to_json(tag))
            .plain()
    };
    assert_eq!(plain(raw.get("text").expect("the saved text")), "5|Pig | 42");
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
        r#"summon minecraft:text_display 0.5 200.0 0.5 {text:'{"nbt":"pair[]","storage":"test:displaytest","separator":{"text":"|"}}'}"#,
        r#"summon minecraft:text_display 0.5 200.0 0.5 {text:'{"nbt":"picked","storage":"test:displaytest","interpret":true}'}"#,
        r#"summon minecraft:text_display 0.5 200.0 0.5 {text:'{"nbt":"answer","storage":"test:displaytest","extra":[{"text":"!"}]}'}"#,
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
        r#"summon minecraft:text_display 6.5 200.0 0.5 {text:'{"nbt":"styled","storage":"test:displaytest","interpret":true,"color":"blue"}'}"#,
    ] {
        assert!(game.run_command(line), "{line}");
    }
    let styled = kept_text(&game, newest_display(&game, &known));
    assert_eq!(styled.get("text").and_then(|v| v.as_str()), Some("42"), "{styled}");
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
        r#"summon minecraft:text_display 0.5 200.0 0.5 {text:'{"score":{"name":"@e[type=minecraft:pig]","objective":"pts"}}'}"#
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
    assert!(game.run_command(
        r#"summon minecraft:text_display 100.5 200.0 0.5 {text:'{"text":"plain"}'}"#
    ));
    assert!(game.run_command(
        r#"data merge entity @e[type=minecraft:text_display,sort=furthest,limit=1] {text:'{"score":{"name":"Holder","objective":"pts"}}'}"#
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
        r#"summon minecraft:text_display 8.5 200.0 0.5 {text:'{"text":"hi","separator":{"score":{"name":"@e[type=minecraft:pig]","objective":"pts"}}}'}"#,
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
        r#"data merge storage test:displaytest {answerlist:[42,{text:\"x\"}]}"#,
        r#"summon minecraft:text_display 9.5 200.0 0.5 {text:'{"nbt":"answerlist[]","storage":"test:displaytest","interpret":true}'}"#,
    ] {
        assert!(game.run_command(line), "{line}");
    }
    let dropped = kept_text(&game, newest_display(&game, &known));
    assert_eq!(
        horizon_client::scoreboard::comp_text(&dropped).plain(),
        "x",
        "{dropped}"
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
