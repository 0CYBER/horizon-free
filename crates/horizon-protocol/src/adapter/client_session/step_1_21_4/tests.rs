//! Each change is written here and read back with `translate`'s 1.21.4 reader: the round trip.
use super::*;
use crate::adapter::{ServerVersion, session::Session};

/// An empty compound: a text component (network NBT, no root name) with no text.
const EMPTY_TEXT: [u8; 2] = [0x0a, 0x00];

fn read_back_clientbound(id: i32, down: &[u8]) -> Vec<u8> {
    let session = Session::new(ServerVersion::V1_21_4);
    translate::client_layout_v1_21_4::clientbound(&session, State::Play, id, down)
        .unwrap()
        .unwrap()
}

/// The knockback of an explosion is three doubles (Vec3.STREAM_CODEC, as the centre is) in every release from
/// 1.21.2 on (checked in the 1.21.2, 1.21.4, 1.21.5 and 1.21.8 client jars): nothing changes at 1.21.5.
#[test]
fn an_explosion_passes_unchanged_to_1_21_4() {
    let mut w = Writer::new();
    w.f64(1.5);
    w.f64(-2.0);
    w.f64(3.25);
    w.bool(true);
    w.f64(0.5);
    w.f64(1.0);
    w.f64(-0.25);
    w.varint(7);
    w.bytes(&[9, 9]);
    let id = packet_ids::play::clientbound::EXPLODE;
    assert_eq!(clientbound(State::Play, id, &w.data).unwrap(), None);
}

#[test]
fn a_player_chat_has_no_global_index_in_1_21_4() {
    let older: [u8; 3] = [1, 2, 3];
    let id = packet_ids::play::clientbound::PLAYER_CHAT;
    let up = read_back_clientbound(id, &older);
    assert_eq!(up, vec![0u8, 1, 2, 3]);
    let pinned: [u8; 4] = [5, 1, 2, 3];
    let down = clientbound(State::Play, id, &pinned).unwrap().unwrap();
    assert_eq!(down, vec![1u8, 2, 3]);
}

#[test]
fn a_team_names_its_visibility_and_collision_and_reads_back() {
    let id = packet_ids::play::clientbound::SET_PLAYER_TEAM;
    let mut w = Writer::new();
    w.string("red");
    w.u8(0); // create
    w.bytes(&EMPTY_TEXT);
    w.u8(1);
    w.string("hideForOwnTeam");
    w.string("pushOwnTeam");
    w.varint(4);
    w.bytes(&EMPTY_TEXT);
    w.bytes(&EMPTY_TEXT);
    w.varint(1);
    w.string("Steve");
    let older = w.data;
    let up = read_back_clientbound(id, &older);
    let mut r = Reader::new(&up);
    assert_eq!(r.string(32767).unwrap(), "red");
    assert_eq!(r.u8().unwrap(), 0);
    r.nbt().unwrap();
    assert_eq!(r.u8().unwrap(), 1);
    assert_eq!(r.varint().unwrap(), 3); // hideForOwnTeam
    assert_eq!(r.varint().unwrap(), 3); // pushOwnTeam
    assert_eq!(clientbound(State::Play, id, &up).unwrap().unwrap(), older);
}

#[test]
fn a_team_removal_is_only_its_name_and_method() {
    let id = packet_ids::play::clientbound::SET_PLAYER_TEAM;
    let mut w = Writer::new();
    w.string("red");
    w.u8(1);
    let older = w.data;
    let up = read_back_clientbound(id, &older);
    assert_eq!(clientbound(State::Play, id, &up).unwrap().unwrap(), older);
}

#[test]
fn an_advancement_update_loses_its_show_flag() {
    let id = packet_ids::play::clientbound::UPDATE_ADVANCEMENTS;
    let mut w = Writer::new();
    w.bool(false); // reset
    w.varint(0);
    w.varint(0);
    let older = w.data;
    let up = read_back_clientbound(id, &older);
    assert_eq!(up.last(), Some(&0));
    assert_eq!(clientbound(State::Play, id, &up).unwrap().unwrap(), older);
}

#[test]
fn a_chat_message_has_no_checksum_in_1_21_4() {
    let id = packet_ids::play::serverbound::CHAT;
    let mut w = Writer::new();
    w.string("hi");
    w.i64(1);
    w.i64(2);
    w.bool(false);
    w.varint(0);
    w.bytes(&[0, 0, 0]);
    let older = w.data;
    let Out::Rewritten(pinned) = serverbound(State::Play, id, &older, None).unwrap() else {
        panic!("a chat is rewritten");
    };
    assert_eq!(pinned.last(), Some(&0));
    assert_eq!(
        translate::client_layout_v1_21_4::without_checksum(&pinned),
        older
    );
}

/// A level chunk in 1.21.5's layout: two heightmaps, then a single-valued section, an indirect one (4 bits
/// over a block palette) with direct biomes (6 bits).
fn chunk_1_21_5() -> Vec<u8> {
    let mut sections = Writer::new();
    sections.i16(5);
    sections.u8(0);
    sections.varint(1);
    sections.u8(0);
    sections.varint(2);
    sections.i16(4096);
    sections.u8(4);
    sections.varint(2);
    sections.varint(7);
    sections.varint(9);
    for _ in 0..storage_len(4, 4096) {
        sections.i64(0x1234);
    }
    sections.u8(6);
    for _ in 0..storage_len(6, 64) {
        sections.i64(3);
    }
    let mut w = Writer::new();
    w.i32(3);
    w.i32(-7);
    w.varint(2);
    w.varint(1);
    w.long_array(&[1, 2]);
    w.varint(4);
    w.long_array(&[3]);
    w.byte_array(&sections.data);
    // No block entities, then the light data (opaque here).
    w.varint(0);
    w.bytes(&[9, 9]);
    w.data
}

#[test]
fn a_level_chunk_round_trips_through_1_21_4s_layout() {
    let id = packet_ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;
    let newer = chunk_1_21_5();
    let older = clientbound(State::Play, id, &newer).unwrap().unwrap();
    assert_ne!(older, newer);
    assert_eq!(
        translate::client_layout_v1_21_4::chunk_up(&older).unwrap(),
        newer
    );
}

fn string(s: &str) -> Tag {
    Tag::String(horizon_core::nbt::JavaString::from(s))
}

/// A sign's update tag in 1.21.5's form (NBT components) and the same sign as 1.21.4's `SignText` reads it:
/// every line a JSON string. The expected strings are written out by hand.
fn signs() -> (Tag, Tag) {
    let side = |lines: Vec<Tag>| {
        Tag::compound([
            ("messages", Tag::List(lines)),
            ("color", string("black")),
            ("has_glowing_text", Tag::Byte(0)),
        ])
    };
    let new = Tag::compound([
        (
            "front_text",
            side(vec![
                string(""),
                string("Hello World"),
                string("say \"hi\""),
                string(""),
            ]),
        ),
        (
            "back_text",
            side(vec![
                // A list mixing plain and styled lines wraps each element.
                Tag::compound([("", string("Plain"))]),
                Tag::compound([
                    ("text", string("Hi")),
                    ("bold", Tag::Byte(1)),
                    ("italic", Tag::Byte(0)),
                    ("color", string("red")),
                ]),
                Tag::compound([("", string(""))]),
                Tag::compound([("", string("\u{e9}"))]),
            ]),
        ),
        ("CustomName", string("Chest")),
        ("is_waxed", Tag::Byte(1)),
    ]);
    let old = Tag::compound([
        (
            "front_text",
            side(vec![
                string("\"\""),
                string("\"Hello World\""),
                string("\"say \\\"hi\\\"\""),
                string("\"\""),
            ]),
        ),
        (
            "back_text",
            side(vec![
                string("\"Plain\""),
                string("{\"bold\":true,\"color\":\"red\",\"italic\":false,\"text\":\"Hi\"}"),
                string("\"\""),
                string("\"\u{e9}\""),
            ]),
        ),
        ("CustomName", string("\"Chest\"")),
        ("is_waxed", Tag::Byte(1)),
    ]);
    (new, old)
}

#[test]
fn a_signs_lines_are_json_strings_in_block_entity_data() {
    let (new, old) = signs();
    let mut w = Writer::new();
    w.i64(crate::buf::pack_block_pos([4, 70, -9]));
    w.varint(7);
    w.nbt(&new);
    let id = packet_ids::play::clientbound::BLOCK_ENTITY_DATA;
    let down = clientbound(State::Play, id, &w.data).unwrap().unwrap();
    let mut r = Reader::new(&down);
    assert_eq!(r.i64().unwrap(), crate::buf::pack_block_pos([4, 70, -9]));
    assert_eq!(r.varint().unwrap(), 7);
    assert_eq!(r.nbt().unwrap(), old);
    assert_eq!(r.remaining(), 0);
}

/// The sign conversion is its own mirror: a pinned sign written down (JSON-string
/// lines) and brought back up for each 1.20.6-1.21.4 keeps its meaning.
#[test]
fn a_sign_round_trips_down_and_back_up() {
    let (new, _old) = signs();
    let mut w = Writer::new();
    w.i64(crate::buf::pack_block_pos([4, 70, -9]));
    w.varint(7);
    w.nbt(&new);
    let id = packet_ids::play::clientbound::BLOCK_ENTITY_DATA;
    let down = clientbound(State::Play, id, &w.data).unwrap().unwrap();
    for version in [
        ServerVersion::V1_20_6,
        ServerVersion::V1_21_1,
        ServerVersion::V1_21_3,
        ServerVersion::V1_21_4,
    ] {
        let session = crate::adapter::session::Session::new(version);
        let (_, body) = translate::clientbound(&session, State::Play, id, &down)
            .unwrap()
            .unwrap();
        let Ok(play::Clientbound::BlockEntityData(b)) =
            play::Clientbound::decode(id, &body.unwrap())
        else {
            panic!("block entity data {version:?}");
        };
        let Tag::List(lines) = b.tag.get("back_text").unwrap().get("messages").unwrap() else {
            panic!("messages {version:?}");
        };
        let styled = lines[1].clone();
        assert_eq!(
            styled.get("text"),
            Some(&string("Hi")),
            "{version:?}: {styled:?}"
        );
        assert!(
            matches!(styled.get("bold"), Some(Tag::Byte(1))),
            "{version:?}: {styled:?}"
        );
        assert_eq!(
            styled.get("color"),
            Some(&string("red")),
            "{version:?}: {styled:?}"
        );
    }
}

#[test]
fn a_signs_lines_are_json_strings_in_a_level_chunk() {
    let (new, old) = signs();
    let tail = |tag: &Tag| {
        let mut w = Writer::new();
        w.varint(1);
        w.i8(0x25);
        w.i16(70);
        w.varint(7);
        w.nbt(tag);
        // The light data (opaque here).
        w.bytes(&[9, 9]);
        w.data
    };
    let full = chunk_1_21_5();
    let head = &full[..full.len() - 3];
    let id = packet_ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;
    let down = clientbound(State::Play, id, &[head, &tail(&new)].concat())
        .unwrap()
        .unwrap();
    // The 1.21.4 column has the same entries up to the block entities as the one without any.
    let plain = clientbound(State::Play, id, &full).unwrap().unwrap();
    let sections = plain.len() - 3;
    assert_eq!(&down[..sections], &plain[..sections]);
    assert_eq!(&down[sections..], &tail(&old)[..]);
}

fn click_new() -> Tag {
    Tag::compound([
        ("text", string("link")),
        (
            "click_event",
            Tag::compound([
                ("action", string("open_url")),
                ("url", string("https://example.com")),
            ]),
        ),
        (
            "hover_event",
            Tag::compound([("action", string("show_text")), ("value", string("tip"))]),
        ),
    ])
}

fn click_old() -> Tag {
    Tag::compound([
        ("text", string("link")),
        (
            "clickEvent",
            Tag::compound([
                ("action", string("open_url")),
                ("value", string("https://example.com")),
            ]),
        ),
        (
            "hoverEvent",
            Tag::compound([("action", string("show_text")), ("contents", string("tip"))]),
        ),
    ])
}

#[test]
fn a_system_chat_keeps_the_old_event_spelling() {
    let id = packet_ids::play::clientbound::SYSTEM_CHAT;
    let mut w = Writer::new();
    w.nbt(&click_new());
    w.bool(false);
    let down = clientbound(State::Play, id, &w.data).unwrap().unwrap();
    let mut r = Reader::new(&down);
    assert_eq!(r.nbt().unwrap(), click_old());
    assert!(!r.bool().unwrap());
    assert_eq!(r.remaining(), 0);
}

#[test]
fn a_tab_list_and_a_disguised_chat_keep_the_old_event_spelling() {
    let tab = packet_ids::play::clientbound::TAB_LIST;
    let mut w = Writer::new();
    w.nbt(&click_new());
    w.nbt(&string("plain"));
    let down = clientbound(State::Play, tab, &w.data).unwrap().unwrap();
    let mut r = Reader::new(&down);
    assert_eq!(r.nbt().unwrap(), click_old());
    assert_eq!(r.nbt().unwrap(), string("plain"));
    let chat = play::Clientbound::DisguisedChat(play::DisguisedChat {
        message: click_new(),
        chat_type: play::ChatTypeBound {
            chat_type: play::ChatTypeHolder::Registry(1),
            name: click_new(),
            target: Some(click_new()),
        },
    });
    let encoded = chat.encode();
    let mut r = Reader::new(&encoded);
    let id = r.varint().unwrap();
    let down = clientbound(State::Play, id, r.rest()).unwrap().unwrap();
    match play::Clientbound::decode(id, &down).unwrap() {
        play::Clientbound::DisguisedChat(c) => {
            assert_eq!(c.message, click_old());
            assert_eq!(c.chat_type.name, click_old());
            assert_eq!(c.chat_type.target, Some(click_old()));
        }
        _ => panic!("disguised chat"),
    }
}

#[test]
fn a_player_chat_loses_its_global_index_and_keeps_the_old_event_spelling() {
    let chat = |global_index, unsigned: Tag| {
        play::Clientbound::PlayerChat(play::PlayerChat {
            global_index,
            sender: 7,
            index: 3,
            signature: None,
            content: "hi".into(),
            timestamp: 100,
            salt: 9,
            last_seen: Vec::new(),
            unsigned_content: Some(unsigned),
            filter: (0, Vec::new()),
            chat_type: play::ChatTypeBound {
                chat_type: play::ChatTypeHolder::Registry(1),
                name: click_new(),
                target: None,
            },
        })
        .encode()
    };
    let encoded = chat(5, click_new());
    let mut r = Reader::new(&encoded);
    let id = r.varint().unwrap();
    let down = clientbound(State::Play, id, r.rest()).unwrap().unwrap();
    // 1.21.4's packet is 1.21.5's without the index: put a 0 index back to read it.
    let mut w = Writer::new();
    w.varint(0);
    w.bytes(&down);
    let Ok(play::Clientbound::PlayerChat(c)) = play::Clientbound::decode(id, &w.data) else {
        panic!("player chat");
    };
    assert_eq!((c.sender, c.index, c.content.as_str()), (7, 3, "hi"));
    assert_eq!(c.unsigned_content, Some(click_old()));
    assert_eq!(c.chat_type.name, click_old());
}

#[test]
fn a_boss_bar_name_and_a_configuration_disconnect_take_the_old_event_spelling() {
    let boss = play::Clientbound::BossEvent(play::BossEvent {
        id: 7,
        action: play::BossAction::UpdateName { name: click_new() },
    })
    .encode();
    let mut r = Reader::new(&boss);
    let id = r.varint().unwrap();
    let down = clientbound(State::Play, id, r.rest()).unwrap().unwrap();
    let Ok(play::Clientbound::BossEvent(b)) = play::Clientbound::decode(id, &down) else {
        panic!("boss event");
    };
    assert_eq!(b.action, play::BossAction::UpdateName { name: click_old() });

    let disconnect = configuration::Clientbound::Disconnect(configuration::Disconnect {
        reason: click_new(),
    })
    .encode();
    let mut r = Reader::new(&disconnect);
    let id = r.varint().unwrap();
    let down = clientbound(State::Configuration, id, r.rest())
        .unwrap()
        .unwrap();
    let Ok(configuration::Clientbound::Disconnect(d)) =
        configuration::Clientbound::decode(id, &down)
    else {
        panic!("configuration disconnect");
    };
    assert_eq!(d.reason, click_old());
}

#[test]
fn a_resource_pack_prompt_in_play_takes_the_old_event_spelling() {
    let push = play::Clientbound::ResourcePackPush(configuration::ResourcePackPush {
        id: 9,
        url: "https://example.com/pack.zip".into(),
        hash: "abc".into(),
        required: true,
        prompt: Some(click_new()),
    })
    .encode();
    let mut r = Reader::new(&push);
    let id = r.varint().unwrap();
    let down = clientbound(State::Play, id, r.rest()).unwrap().unwrap();
    let Ok(play::Clientbound::ResourcePackPush(p)) = play::Clientbound::decode(id, &down) else {
        panic!("resource pack push");
    };
    assert_eq!(p.prompt, Some(click_old()));
    assert!(p.required);
}

#[test]
fn an_inline_chat_type_style_takes_the_old_event_spelling() {
    let decoration = |key: &str| play::ChatTypeDecoration {
        translation_key: key.into(),
        parameters: Vec::new(),
        style: click_new(),
    };
    let packet = play::Clientbound::DisguisedChat(play::DisguisedChat {
        message: click_new(),
        chat_type: play::ChatTypeBound {
            chat_type: play::ChatTypeHolder::Direct(play::InlineChatType {
                chat: decoration("chat.type.text"),
                narration: decoration("chat.type.narration"),
            }),
            name: click_new(),
            target: None,
        },
    })
    .encode();
    let mut r = Reader::new(&packet);
    let id = r.varint().unwrap();
    let down = clientbound(State::Play, id, r.rest()).unwrap().unwrap();
    let Ok(play::Clientbound::DisguisedChat(c)) = play::Clientbound::decode(id, &down) else {
        panic!("disguised chat");
    };
    assert_eq!(c.message, click_old());
    assert_eq!(c.chat_type.name, click_old());
    let play::ChatTypeHolder::Direct(inline) = &c.chat_type.chat_type else {
        panic!("inline holder");
    };
    assert_eq!(inline.chat.style, click_old());
    assert_eq!(inline.narration.style, click_old());
}

#[test]
fn a_command_suggestion_tooltip_takes_the_old_event_spelling() {
    let id = packet_ids::play::clientbound::COMMAND_SUGGESTIONS;
    let mut pinned = Writer::new();
    pinned.varint(7); // transaction id
    pinned.varint(5); // range start
    pinned.varint(3); // range length
    pinned.varint(2);
    pinned.string("heal");
    pinned.bool(true);
    pinned.nbt(&click_new());
    pinned.string("help");
    pinned.bool(false);
    let down = clientbound(State::Play, id, &pinned.data).unwrap().unwrap();
    let mut r = Reader::new(&down);
    assert_eq!(r.varint().unwrap(), 7);
    assert_eq!(r.varint().unwrap(), 5);
    assert_eq!(r.varint().unwrap(), 3);
    assert_eq!(r.varint().unwrap(), 2);
    assert_eq!(r.string(32767).unwrap(), "heal");
    assert!(r.bool().unwrap());
    assert_eq!(r.nbt().unwrap(), click_old());
    assert_eq!(r.string(32767).unwrap(), "help");
    assert!(!r.bool().unwrap());
    assert_eq!(r.remaining(), 0, "entries end the packet");
}

#[test]
fn a_map_decoration_name_takes_the_old_event_spelling() {
    let packet = play::Clientbound::MapItemData(play::MapItemData {
        map_id: 3,
        scale: 1,
        locked: false,
        decorations: Some(vec![
            play::MapDecoration {
                kind: 1,
                x: 1,
                y: 2,
                rot: 3,
                name: Some(click_new()),
            },
            play::MapDecoration {
                kind: 2,
                x: 0,
                y: 0,
                rot: 0,
                name: None,
            },
        ]),
        patch: None,
    })
    .encode();
    let mut r = Reader::new(&packet);
    let id = r.varint().unwrap();
    let down = clientbound(State::Play, id, r.rest()).unwrap().unwrap();
    let Ok(play::Clientbound::MapItemData(d)) = play::Clientbound::decode(id, &down) else {
        panic!("map item data");
    };
    assert_eq!(d.map_id, 3);
    let decorations = d.decorations.unwrap();
    assert_eq!(decorations[0].name, Some(click_old()));
    assert_eq!(decorations[0].kind, 1);
    assert!(decorations[1].name.is_none());
}

#[test]
fn a_server_links_custom_label_takes_the_old_event_spelling() {
    let links = configuration::ServerLinks {
        links: vec![
            configuration::ServerLink {
                kind: configuration::ServerLinkKind::Known(1),
                link: "https://example.com/known".into(),
            },
            configuration::ServerLink {
                kind: configuration::ServerLinkKind::Custom(click_new()),
                link: "https://example.com/custom".into(),
            },
        ],
    };
    // Play.
    let packet = play::Clientbound::ServerLinks(links.clone()).encode();
    let mut r = Reader::new(&packet);
    let id = r.varint().unwrap();
    let down = clientbound(State::Play, id, r.rest()).unwrap().unwrap();
    let Ok(play::Clientbound::ServerLinks(p)) = play::Clientbound::decode(id, &down) else {
        panic!("server links");
    };
    assert_eq!(p.links[0].kind, configuration::ServerLinkKind::Known(1));
    assert_eq!(
        p.links[1].kind,
        configuration::ServerLinkKind::Custom(click_old())
    );
    // Configuration.
    let packet = configuration::Clientbound::ServerLinks(links).encode();
    let mut r = Reader::new(&packet);
    let id = r.varint().unwrap();
    let down = clientbound(State::Configuration, id, r.rest())
        .unwrap()
        .unwrap();
    let Ok(configuration::Clientbound::ServerLinks(p)) =
        configuration::Clientbound::decode(id, &down)
    else {
        panic!("server links");
    };
    assert_eq!(
        p.links[1].kind,
        configuration::ServerLinkKind::Custom(click_old())
    );
}

#[test]
fn a_tag_query_answer_takes_the_old_text_form() {
    let packet = play::Clientbound::TagQuery(play::TagQuery {
        transaction: 7,
        tag: Tag::compound([(
            "front_text",
            Tag::compound([("messages", Tag::List(vec![click_new()]))]),
        )]),
    })
    .encode();
    let mut r = Reader::new(&packet);
    let id = r.varint().unwrap();
    let down = clientbound(State::Play, id, r.rest()).unwrap().unwrap();
    let Ok(play::Clientbound::TagQuery(q)) = play::Clientbound::decode(id, &down) else {
        panic!("tag query");
    };
    assert_eq!(q.transaction, 7);
    let line = q.tag.get("front_text").unwrap().get("messages").unwrap();
    let Tag::List(lines) = line else {
        panic!("messages")
    };
    let Tag::String(json) = &lines[0] else {
        panic!("a JSON string line: {:?}", lines[0]);
    };
    assert!(json.to_string_lossy().contains("clickEvent"), "{json:?}");
}

/// A CustomName whose JSON form would pass the NBT string limit leaves the whole
/// tag_query reply untouched instead of replacing the tag with `End`.
#[test]
fn an_oversized_tag_query_custom_name_leaves_the_reply_untouched() {
    // {"CustomName":{"text":"<40000 quotes>"}} by hand: writing it through
    // `Writer::nbt` would already refuse the string.
    let mut payload = Writer::new();
    payload.varint(7);
    payload.u8(10);
    payload.u8(10);
    payload.u16(10);
    payload.bytes(b"CustomName");
    payload.u8(8);
    payload.u16(4);
    payload.bytes(b"text");
    payload.u16(40000);
    payload.bytes(&vec![b'"'; 40000]);
    payload.u8(0);
    payload.u8(0);
    let id = packet_ids::play::clientbound::TAG_QUERY;
    // The input really is the oversized reply (not a decode failure):
    let decoded = play::TagQuery::read(&mut Reader::new(&payload.data)).unwrap();
    let Tag::String(text) = decoded.tag.get("CustomName").unwrap().get("text").unwrap() else {
        panic!("decoded CustomName text");
    };
    assert_eq!(text.to_string_lossy().len(), 40000);
    assert_eq!(
        clientbound(State::Play, id, &payload.data).unwrap(),
        None,
        "the reply passes as it was"
    );
}

#[test]
fn a_server_data_motd_takes_the_old_event_spelling() {
    let packet = play::Clientbound::ServerData(play::ServerData {
        motd: click_new(),
        icon: Some(vec![1, 2, 3, 4]),
    })
    .encode();
    let mut r = Reader::new(&packet);
    let id = r.varint().unwrap();
    let down = clientbound(State::Play, id, r.rest()).unwrap().unwrap();
    let Ok(play::Clientbound::ServerData(d)) = play::Clientbound::decode(id, &down) else {
        panic!("server data");
    };
    assert_eq!(d.motd, click_old());
    assert_eq!(d.icon.as_deref(), Some(&[1, 2, 3, 4][..]));
}

#[test]
fn a_signs_styled_line_has_the_old_event_spelling() {
    let mut tag = Tag::compound([(
        "front_text",
        Tag::compound([("messages", Tag::List(vec![click_new()]))]),
    )]);
    text::block_entity_text_down(&mut tag);
    let line = tag.get("front_text").unwrap().get("messages").unwrap();
    assert_eq!(
        line,
        &Tag::List(vec![string(
            "{\"clickEvent\":{\"action\":\"open_url\",\"value\":\"https://example.com\"},\"hoverEvent\":{\"action\":\"show_text\",\"contents\":\"tip\"},\"text\":\"link\"}"
        )])
    );
}

#[test]
fn block_entity_text_that_is_not_a_sign_is_left_alone() {
    let mut tag = Tag::compound([
        ("Items", Tag::List(Vec::new())),
        ("id", string("minecraft:chest")),
    ]);
    let before = tag.clone();
    text::block_entity_text_down(&mut tag);
    assert_eq!(tag, before);
    let mut end = Tag::End;
    text::block_entity_text_down(&mut end);
    assert_eq!(end, Tag::End);
}

#[test]
fn a_1_21_4_heightmap_is_named_and_its_type_is_dropped_when_unknown() {
    let mut w = Writer::new();
    w.i32(0);
    w.i32(0);
    let mut map = std::collections::BTreeMap::new();
    map.insert(
        horizon_core::nbt::JavaString::from("WORLD_SURFACE"),
        horizon_core::nbt::Tag::LongArray(vec![5]),
    );
    map.insert(
        horizon_core::nbt::JavaString::from("WORLD_SURFACE_WG"),
        horizon_core::nbt::Tag::LongArray(vec![6]),
    );
    w.nbt(&horizon_core::nbt::Tag::Compound(map));
    w.byte_array(&[]);
    let up = translate::client_layout_v1_21_4::chunk_up(&w.data).unwrap();
    let mut r = Reader::new(&up);
    assert_eq!((r.i32().unwrap(), r.i32().unwrap()), (0, 0));
    assert_eq!(r.varint().unwrap(), 1);
    assert_eq!(r.varint().unwrap(), 1); // WORLD_SURFACE
    assert_eq!(r.long_array().unwrap(), vec![5]);
}

#[test]
fn chunk_biomes_round_trip_through_1_21_4s_layout() {
    let id = packet_ids::play::clientbound::CHUNKS_BIOMES;
    let mut biomes = Writer::new();
    biomes.u8(0);
    biomes.varint(2);
    biomes.u8(6);
    for _ in 0..storage_len(6, 64) {
        biomes.i64(3);
    }
    let mut w = Writer::new();
    w.varint(1);
    w.i64(-4_294_967_292); // the column (4, -1): x in the low 32 bits, z in the high 32
    w.byte_array(&biomes.data);
    let newer = w.data;
    let older = clientbound(State::Play, id, &newer).unwrap().unwrap();
    assert_ne!(older, newer);
    assert_eq!(
        translate::client_layout_v1_21_4::chunks_biomes_up(&older).unwrap(),
        newer
    );
}

/// 1.21.4 reads a VarInt count, then per column a long (the ChunkPos) and a byte array with the biome containers.
/// One column at (4, -1), one section of the single biome 2 (bits 0, no data array in 1.21.5): the 1.21.4 container
/// gets its data array's length, 0, after the biome.
#[test]
fn chunk_biomes_is_a_list_for_1_21_4() {
    let mut biomes = Writer::new();
    biomes.u8(0);
    biomes.varint(2);
    let mut w = Writer::new();
    w.varint(1);
    w.i64(-4_294_967_292);
    w.byte_array(&biomes.data);
    let older = clientbound(
        State::Play,
        packet_ids::play::clientbound::CHUNKS_BIOMES,
        &w.data,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        older,
        vec![
            0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x04, 0x03, 0x00, 0x02, 0x00
        ]
    );
}

/// Entity data of `kind` taken through translate's way up, then this step's way back.
fn up_then_down(
    kind: i32,
    older: Vec<(u8, i32, Value)>,
) -> (Vec<(u8, i32, Value)>, Vec<(u8, i32, Value)>) {
    let mut d = play::SetEntityData {
        id: 1,
        values: older,
    };
    translate::client_layout_v1_21_4::remap_entity_data(kind, &mut d, true);
    let newer = d.values.clone();
    entity_data(Some(kind), &mut d, None);
    (newer, d.values)
}

#[test]
fn a_dolphin_loses_its_treasure_position_and_keeps_the_rest() {
    let older = vec![
        (17, serializer::BLOCK_POS, Value::Pos([1, 2, 3])),
        (18, serializer::BOOLEAN, Value::Bool(true)),
        (19, serializer::INT, Value::Int(5)),
    ];
    let (newer, back) = up_then_down(translate::client_layout_v1_21_4::DOLPHIN, older);
    assert_eq!(
        newer,
        vec![
            (17, serializer::BOOLEAN, Value::Bool(true)),
            (18, serializer::INT, Value::Int(5)),
        ]
    );
    assert_eq!(
        back,
        vec![
            (18, serializer::BOOLEAN, Value::Bool(true)),
            (19, serializer::INT, Value::Int(5)),
        ]
    );
}

#[test]
fn a_turtle_keeps_its_eggs_and_loses_its_positions() {
    let older = vec![
        (17, serializer::BLOCK_POS, Value::Pos([1, 2, 3])),
        (18, serializer::BOOLEAN, Value::Bool(true)),
        (19, serializer::BOOLEAN, Value::Bool(false)),
        (20, serializer::BLOCK_POS, Value::Pos([4, 5, 6])),
        (21, serializer::BOOLEAN, Value::Bool(true)),
        (22, serializer::BOOLEAN, Value::Bool(true)),
    ];
    let (newer, back) = up_then_down(translate::client_layout_v1_21_4::TURTLE, older);
    assert_eq!(
        newer,
        vec![
            (17, serializer::BOOLEAN, Value::Bool(true)),
            (18, serializer::BOOLEAN, Value::Bool(false)),
        ]
    );
    assert_eq!(
        back,
        vec![
            (18, serializer::BOOLEAN, Value::Bool(true)),
            (19, serializer::BOOLEAN, Value::Bool(false)),
        ]
    );
}

#[test]
fn a_strider_loses_its_saddle() {
    let older = vec![
        (17, serializer::INT, Value::Int(3)),
        (18, serializer::BOOLEAN, Value::Bool(true)),
        (19, serializer::BOOLEAN, Value::Bool(true)),
    ];
    let (newer, back) = up_then_down(translate::client_layout_v1_21_4::STRIDER, older);
    let kept = vec![
        (17, serializer::INT, Value::Int(3)),
        (18, serializer::BOOLEAN, Value::Bool(true)),
    ];
    assert_eq!(newer, kept);
    assert_eq!(back, kept);
}

#[test]
fn a_pig_loses_its_saddle_and_gains_a_variant_it_is_not_sent() {
    let older = vec![
        (17, serializer::BOOLEAN, Value::Bool(true)),
        (18, serializer::INT, Value::Int(7)),
    ];
    let (newer, back) = up_then_down(translate::client_layout_v1_21_4::PIG, older);
    assert_eq!(newer, vec![(17, serializer::INT, Value::Int(7))]);
    assert_eq!(back, vec![(18, serializer::INT, Value::Int(7))]);
}

#[test]
fn a_saddle_slot_is_the_boolean_a_pig_or_strider_reads_up_to_1_21_4() {
    let ids = ServerVersion::V1_21_4.ids().unwrap();
    let equipment = |slots: Vec<(u8, Option<Stack>)>| {
        let mut w = Writer::new();
        play::SetEquipment::write(&play::SetEquipment { id: 42, slots }, &mut w);
        w.data
    };
    // Entity 42 (VarInt 0x2A), the pig's boolean 17 (serializer 8) set to true, then the end of the list (0xFF).
    let saddled = equipment(vec![(SADDLE_SLOT, Some(Stack::new(1, 1)))]);
    assert_eq!(
        saddle_data(ids, Some(translate::client_layout_v1_21_4::PIG), &saddled),
        Some(vec![0x2a, 0x11, 0x08, 0x01, 0xff])
    );
    // A strider's boolean is 19; an empty saddle slot sets it to false.
    let empty = equipment(vec![(SADDLE_SLOT, None)]);
    assert_eq!(
        saddle_data(ids, Some(translate::client_layout_v1_21_4::STRIDER), &empty),
        Some(vec![0x2a, 0x13, 0x08, 0x00, 0xff])
    );
    // No saddle slot in the packet, or an entity without that boolean: nothing is sent.
    let helmet = equipment(vec![(0, Some(Stack::new(1, 1)))]);
    assert_eq!(
        saddle_data(ids, Some(translate::client_layout_v1_21_4::PIG), &helmet),
        None
    );
    assert_eq!(saddle_data(ids, None, &empty), None);
}

#[test]
fn a_horses_saddle_is_a_bit_of_its_flags_up_to_1_21_4() {
    let ids = ServerVersion::V1_21_4.ids().unwrap();
    let equipment = |slots: Vec<(u8, Option<Stack>)>| {
        let mut w = Writer::new();
        play::SetEquipment::write(&play::SetEquipment { id: 42, slots }, &mut w);
        w.data
    };
    assert!(is_saddled_by_flags(Some(
        crate::adapter::pinned_ids::entity_type::HORSE
    )));
    assert!(!is_saddled_by_flags(Some(
        crate::adapter::pinned_ids::entity_type::PIG
    )));
    assert!(!is_saddled_by_flags(None));
    let saddled = equipment(vec![(SADDLE_SLOT, Some(Stack::new(1, 1)))]);
    assert_eq!(saddle_slot(&saddled), Some((42, true)));
    assert_eq!(
        saddle_slot(&equipment(vec![(SADDLE_SLOT, None)])),
        Some((42, false))
    );
    assert_eq!(
        saddle_slot(&equipment(vec![(0, Some(Stack::new(1, 1)))])),
        None
    );
    // Entity 42, index 17 (0x11), serializer 0 (byte), the tamed and saddled bits, then the end of the list.
    assert_eq!(
        horse_flags_data(ids, 42, 2 | HORSE_SADDLED_BIT),
        vec![0x2a, 0x11, 0x00, 0x06, 0xff]
    );
}

#[test]
fn a_mooshroom_s_type_is_a_string_then_a_varint() {
    let older = vec![(17, serializer::STRING, Value::String("brown".into()))];
    let (newer, back) = up_then_down(translate::client_layout_v1_21_4::MOOSHROOM, older.clone());
    assert_eq!(newer, vec![(17, serializer::INT, Value::Int(1))]);
    assert_eq!(back, older);
}

#[test]
fn a_minecart_s_block_moves_to_11_and_12_and_its_shaking_goes() {
    let older = vec![
        (8, serializer::INT, Value::Int(5)),
        (9, serializer::INT, Value::Int(2)),
        (10, serializer::BOOLEAN, Value::Bool(true)),
    ];
    let (newer, back) = up_then_down(translate::client_layout_v1_21_4::MINECARTS[0], older);
    assert_eq!(
        newer,
        vec![
            (11, serializer::OPTIONAL_BLOCK_STATE, Value::Id(5)),
            (12, serializer::INT, Value::Int(2)),
        ]
    );
    assert_eq!(
        back,
        vec![
            (8, serializer::INT, Value::Int(5)),
            (10, serializer::BOOLEAN, Value::Bool(true)),
            (9, serializer::INT, Value::Int(2)),
        ]
    );
}

#[test]
fn a_hidden_minecart_block_is_not_sent() {
    let older = vec![
        (8, serializer::INT, Value::Int(5)),
        (9, serializer::INT, Value::Int(2)),
        (10, serializer::BOOLEAN, Value::Bool(false)),
    ];
    let (newer, back) = up_then_down(translate::client_layout_v1_21_4::MINECARTS[1], older);
    assert_eq!(newer, vec![(12, serializer::INT, Value::Int(2))]);
    assert_eq!(back, vec![(9, serializer::INT, Value::Int(2))]);
}

#[test]
fn an_experience_orb_s_value_is_dropped_going_down() {
    let mut d = play::SetEntityData {
        id: 1,
        values: vec![(8, serializer::INT, Value::Int(4))],
    };
    entity_data(
        Some(translate::client_layout_v1_21_4::EXPERIENCE_ORB),
        &mut d,
        None,
    );
    assert!(d.values.is_empty());
}

#[test]
fn a_piglin_gains_an_immunity_first_and_loses_it_again() {
    let older = vec![
        (16, serializer::BOOLEAN, Value::Bool(true)),
        (17, serializer::BOOLEAN, Value::Bool(false)),
        (18, serializer::BOOLEAN, Value::Bool(true)),
    ];
    let (newer, back) = up_then_down(translate::client_layout_v1_21_4::PIGLIN, older.clone());
    assert_eq!(
        newer,
        vec![
            (17, serializer::BOOLEAN, Value::Bool(true)),
            (18, serializer::BOOLEAN, Value::Bool(false)),
            (19, serializer::BOOLEAN, Value::Bool(true)),
        ]
    );
    assert_eq!(back, older);
}

#[test]
fn the_variants_1_21_5_added_are_dropped_going_down() {
    let mut chicken = play::SetEntityData {
        id: 1,
        values: vec![(17, serializer::CHICKEN_VARIANT, Value::Id(3))],
    };
    entity_data(
        Some(translate::client_layout_v1_21_4::CHICKEN),
        &mut chicken,
        None,
    );
    assert!(chicken.values.is_empty());
    let mut wolf = play::SetEntityData {
        id: 1,
        values: vec![
            (22, serializer::WOLF_VARIANT, Value::Id(1)),
            (23, serializer::WOLF_SOUND_VARIANT, Value::Id(2)),
        ],
    };
    entity_data(
        Some(translate::client_layout_v1_21_4::WOLF),
        &mut wolf,
        None,
    );
    assert_eq!(
        wolf.values,
        vec![(22, serializer::WOLF_VARIANT, Value::Id(1))]
    );
}

#[test]
fn a_kind_of_no_change_passes_and_an_unknown_one_is_left_alone() {
    let values = vec![
        (0, serializer::BYTE, Value::Byte(1)),
        (9, serializer::FLOAT, Value::Float(2.0)),
    ];
    let mut d = play::SetEntityData {
        id: 1,
        values: values.clone(),
    };
    entity_data(Some(1), &mut d, None);
    assert_eq!(d.values, values);
    let mut unknown = play::SetEntityData {
        id: 1,
        values: values.clone(),
    };
    entity_data(None, &mut unknown, None);
    assert_eq!(unknown.values, values);
}

fn empty_click(changed: i32) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(1); // window
    w.varint(2); // state
    w.i16(36);
    w.i8(0);
    w.varint(0); // mode
    w.varint(changed);
    for _ in 0..changed {
        w.i16(36);
        w.varint(0); // empty
    }
    w.varint(0); // carried: empty
    w.data
}

#[test]
fn a_container_click_of_empty_slots_is_hashed_and_back() {
    let id = packet_ids::play::serverbound::CONTAINER_CLICK;
    let ids = ServerVersion::V1_21_4.ids().unwrap();
    let older = empty_click(1);
    let Out::Rewritten(pinned) = serverbound(State::Play, id, &older, Some(ids)).unwrap() else {
        panic!("a container click is rewritten");
    };
    let back = translate::client_layout_v1_21_4::container_click(&pinned).unwrap();
    assert_eq!(back, older);
}

#[test]
fn a_container_click_with_more_than_128_changed_slots_is_refused() {
    let id = packet_ids::play::serverbound::CONTAINER_CLICK;
    let ids = ServerVersion::V1_21_4.ids().unwrap();
    assert!(serverbound(State::Play, id, &empty_click(129), Some(ids)).is_err());
}
