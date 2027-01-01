//! A message command's text is what `MessageArgument.resolveComponent` makes of it: with
//! `COMMANDS_ENTITY_SELECTORS` (level 2 and up) its selectors become the names of the players
//! around the *sender*, and a plain player keeps them literal.
use super::*;
use horizon_client::lan::{
    Joined, NetConfig, Out, PlayerSender, SecureChat,
    guest::{Guest, InboxItem},
    hub::HubConfig,
};
use horizon_protocol::packets::{configuration::ClientInformation, play::Clientbound};
use std::sync::{Arc, atomic::AtomicI32, mpsc};

const ALICE: u32 = 2;
const BOB: u32 = 7;

/// A server with an operator at the origin and a plain player eight blocks away.
fn server<'a>(
    resources: &'a mut Option<Arc<crate::game::Resources>>,
) -> (Game<'a>, mpsc::Receiver<Out>, mpsc::Receiver<Out>) {
    server_with(resources, None)
}

/// [`server`] whose players' chat sessions are checked by `secure_chat`.
fn server_with<'a>(
    resources: &'a mut Option<Arc<crate::game::Resources>>,
    secure_chat: Option<Arc<SecureChat>>,
) -> (Game<'a>, mpsc::Receiver<Out>, mpsc::Receiver<Out>) {
    let mut game = crate::game::native_machines::tests::server_game(resources);
    game.build_registries();
    game.lan_host(
        crate::game::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            announce: false,
            secure_chat,
            ..NetConfig::loopback(0, "test-lan-chat".into(), 4)
        },
        HubConfig {
            default_game_mode: 0,
            guest_commands: true,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 4,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
    let mut receivers = Vec::new();
    for (conn, name, permission, position) in [
        (ALICE, "Alice", 2, [0.5, 100.0, 0.5]),
        (BOB, "Bob", 0, [0.5, 100.0, 8.5]),
    ] {
        let (tx, rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn,
                uuid: u128::from(conn),
                name: name.into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            (1_000 + conn) as i32,
            position,
            2,
        );
        guest.placed = true;
        guest.loaded = true;
        guest.permission = permission;
        guest.dimension = "minecraft:overworld".into();
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        receivers.push(rx);
    }
    let bob = receivers.pop().unwrap();
    let alice = receivers.pop().unwrap();
    (game, alice, bob)
}

/// `conn`'s command packet, then the commands it left for the hub.
fn run(game: &mut Game<'_>, conn: u32, command: &str) {
    game.guest_chat_command(conn, command);
    game.run_guest_commands();
    for guest in &game.lan.as_ref().expect("the hub is back").hub.guests {
        guest.sender.flush();
    }
}

/// The chat components a client was shown (an unsigned command packet's
/// chat: PlayerChatMessage.system).
fn shown_json(rx: &mpsc::Receiver<Out>) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    for sent in rx.try_iter() {
        let bodies = match sent {
            Out::Packet(p) => vec![p],
            Out::Packets(p) => p,
            Out::Disconnect(_) => continue,
        };
        for body in bodies {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let Ok(id) = reader.varint() else {
                continue;
            };
            let Ok(packet) = Clientbound::decode(id, reader.rest()) else {
                continue;
            };
            let Clientbound::DisguisedChat(p) = packet else {
                continue;
            };
            out.push(horizon_client::scoreboard::tag_to_json(&p.message));
        }
    }
    out
}

/// The chat lines a client was shown, as the plain text it reads.
fn shown(rx: &mpsc::Receiver<Out>) -> Vec<String> {
    shown_json(rx)
        .iter()
        .map(|json| horizon_client::scoreboard::comp_text(json).plain())
        .collect()
}

#[test]
#[ignore = "daily"]
fn a_message_command_resolves_selectors_only_for_a_source_that_may_use_them() {
    let mut resources = None;
    let (mut game, alice, bob) = server(&mut resources);
    // An operator's `/say`, `/me` and `/msg`: `@p` is the sender himself.
    run(&mut game, ALICE, "say nearest is @p");
    let heard = shown_json(&alice);
    assert_eq!(
        horizon_client::scoreboard::comp_text(&heard[0]).plain(),
        "nearest is Alice"
    );
    // MessageArgument.toComponent: the literal before the selector, then the
    // selector's component (not an empty literal before it).
    assert_eq!(heard[0]["text"].as_str(), Some("nearest is "));
    assert_eq!(heard[0]["extra"][0]["text"].as_str(), Some("Alice"));
    assert_eq!(shown(&bob), ["nearest is Alice"], "everyone hears it");
    run(&mut game, ALICE, "me waves at @p");
    assert_eq!(shown(&alice), ["waves at Alice"]);
    assert_eq!(shown(&bob), ["waves at Alice"]);
    run(&mut game, ALICE, "msg Bob hi @p");
    assert_eq!(shown(&alice), ["hi Alice"], "the outgoing line");
    assert_eq!(shown(&bob), ["hi Alice"], "the incoming line");
    // Every player is in reach, in join order (`EntitySelector.joinNames`).
    run(&mut game, ALICE, "say all @a");
    assert_eq!(shown(&alice), ["all Alice, Bob"]);
    // The selectors are read from where the sender stands: Bob is eight blocks
    // away, and only Alice is within four of Alice.
    run(&mut game, ALICE, "say close @a[distance=..4]");
    assert_eq!(shown(&alice), ["close Alice"]);
    // A plain player has no COMMANDS_ENTITY_SELECTORS: the text stays literal.
    run(&mut game, BOB, "me waves at @p");
    assert_eq!(shown(&alice), ["waves at @p"]);
}

/// The signed chat a client was shown, and the replies to its `/list`.
fn signed_lines(rx: &mpsc::Receiver<Out>) -> Vec<String> {
    let mut out = Vec::new();
    for sent in rx.try_iter() {
        let bodies = match sent {
            Out::Packet(p) => vec![p],
            Out::Packets(p) => p,
            Out::Disconnect(_) => continue,
        };
        for body in bodies {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let Ok(id) = reader.varint() else {
                continue;
            };
            match Clientbound::decode(id, reader.rest()) {
                Ok(Clientbound::PlayerChat(p)) if p.signature.is_some() => out.push(p.content),
                Ok(Clientbound::SystemChat(p)) => {
                    let json = horizon_client::scoreboard::tag_to_json(&p.content);
                    if json["translate"] == "commands.list.players" {
                        out.push("/list".into());
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// A signed command's arguments join the sender's chain when the game runs it, after the hub's
/// pass: the chat behind it, held with it for the services' keys, must not go first. Nor may an
/// unsigned command sent after it.
#[test]
#[ignore = "daily"]
fn chat_behind_a_signed_command_keeps_its_place_once_the_services_keys_arrive() {
    use horizon_protocol::packets::play::{self, Serverbound as S};
    use horizon_protocol::rsa::{RsaPrivateKey, SignatureHash};
    use horizon_protocol::secure_chat::{Body, Encoder};
    const SESSION: u128 = 77;

    let services = RsaPrivateKey::generate(1024).unwrap();
    let player = RsaPrivateKey::generate(2048).unwrap();
    let (answer, fetched) = mpsc::channel();
    let secure = Arc::new(SecureChat::new(false, move || {
        fetched.recv().unwrap_or_default()
    }));
    let mut resources = None;
    let (mut game, alice, bob) = server_with(&mut resources, Some(secure.clone()));
    // Or `/list` is an unknown command to a player who is no operator.
    game.set_allow_commands(true);

    let (expires_at, key) = (i64::MAX / 2, player.public_der());
    let mut owned = u128::from(BOB).to_be_bytes().to_vec();
    owned.extend(expires_at.to_be_bytes());
    owned.extend(&key);
    let session = S::ChatSessionUpdate(play::ChatSessionUpdate {
        session: SESSION,
        expires_at,
        key,
        key_signature: services.sign(SignatureHash::Sha1, &owned).unwrap(),
    });
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let last_seen = || play::LastSeenUpdate {
        offset: 0,
        acknowledged: [0; 3],
        checksum: 0,
    };
    let mut encoder = Encoder::new(u128::from(BOB), SESSION);
    let mut sign = |content: &str| {
        let body = Body {
            content,
            timestamp,
            salt: 5,
            last_seen: &[],
        };
        encoder.sign(&player, &body).unwrap().to_vec()
    };
    let mut me = |action: &str| {
        S::ChatCommandSigned(play::ChatCommandSigned {
            command: format!("me {action}"),
            timestamp,
            salt: 5,
            arguments: vec![("action".into(), sign(action))],
            last_seen: last_seen(),
        })
    };
    let waves = me("waves");
    let bows = me("bows");
    let mut say = |text: &str| {
        S::Chat(play::Chat {
            message: text.into(),
            timestamp,
            salt: 5,
            signature: Some(sign(text)),
            last_seen: last_seen(),
        })
    };
    let (hello, bye) = (say("hello"), say("bye"));
    let list = S::ChatCommand(play::ChatCommand {
        command: "list".into(),
    });

    let tick = |game: &mut Game<'_>, packets: Vec<S>| {
        game.lan.as_mut().unwrap().hub.update_guest(BOB, |g| {
            g.inbox
                .extend(packets.into_iter().map(|p| InboxItem::Packet(p, None)));
        });
        game.level_pass.packets_drained = false;
        game.tick_lan_packets();
        for guest in &game.lan.as_ref().unwrap().hub.guests {
            guest.sender.flush();
        }
    };
    // Each on its own tick, all before the keys.
    for packet in [session, waves, list, bows, hello] {
        tick(&mut game, vec![packet]);
    }
    assert!(signed_lines(&alice).is_empty());
    assert!(signed_lines(&bob).is_empty());
    answer.send(vec![services.public.clone()]).unwrap();
    assert_eq!(secure.keys().len(), 1);
    tick(&mut game, Vec::new());
    tick(&mut game, vec![bye]);
    assert_eq!(signed_lines(&alice), ["waves", "bows", "hello", "bye"]);
    assert_eq!(
        signed_lines(&bob),
        ["waves", "/list", "bows", "hello", "bye"]
    );
}
