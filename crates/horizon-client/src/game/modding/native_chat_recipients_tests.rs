//! `chat_recipient`: asked once for each placed receiver before a public line is sent, and a
//! receiver it hides is sent nothing while the others still get the line.
use super::native_entity_refs::tests::with_game;
use horizon_client::lan::hub::chat::ChatMessage;
use horizon_client::lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest};
use horizon_client::text::Text;
use horizon_protocol::packets::{configuration::ClientInformation, play};
use mod_api::{ChatRecipientEvent, Flow, Hooks, ServerHost, WhisperRecipientEvent};
use std::sync::{Arc, Mutex, atomic::AtomicI32, mpsc};

type Asked = Arc<Mutex<Vec<(u128, String, String, u128)>>>;

/// Hides every line that says "secret" from guest 13, and records what it is asked.
struct Ignorer(Asked);

#[mod_api::__subscriptions]
impl Hooks for Ignorer {
    fn chat_recipient(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut ChatRecipientEvent<'_>,
    ) -> Flow {
        self.0.lock().unwrap().push((
            event.sender,
            event.sender_name.to_owned(),
            event.message.to_owned(),
            event.recipient,
        ));
        if event.message.contains("secret") && event.recipient == 13 {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

/// Guests 12 (the sender) and 13 on a LAN host, with what each is sent.
fn two_guests(game: &mut super::Game<'_>) -> (mpsc::Receiver<Out>, mpsc::Receiver<Out>) {
    let net = NetConfig {
        listen: false,
        announce: false,
        lod_distance: 0,
        ..NetConfig::lan(0, String::new(), 3)
    };
    let config = horizon_client::lan::hub::HubConfig {
        default_game_mode: 0,
        guest_commands: true,
        force_game_mode: false,
        hardcore: false,
        view_distance: 2,
        simulation_distance: 2,
        dimension: game.dim.id().to_owned(),
        allow_flight: true,
        seed: 0,
        max_players: 3,
        integrated: true,
        levels: game.level_shapes.clone(),
        level_seeds: game.levels.runtime.seeds(),
    };
    let settings = super::lan::LanSettings {
        port: 0,
        guest_commands: true,
        force_game_mode: false,
    };
    game.lan_host(settings, net, config).unwrap();
    let mut join = |conn: u32| {
        let (tx, rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn,
                uuid: u128::from(conn),
                name: format!("guest{conn}"),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            conn as i32,
            [0.5, 64.0, 0.5],
            2,
        );
        guest.placed = true;
        guest.permission = 4;
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        rx
    };
    (join(12), join(13))
}

/// How many public chat lines (signed or disguised) a guest was sent since the last call.
fn lines(rx: &mpsc::Receiver<Out>) -> usize {
    rx.try_iter()
        .flat_map(|out| match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => Vec::new(),
        })
        .filter(|body| {
            let mut reader = horizon_protocol::buf::Reader::new(body);
            let id = reader.varint().unwrap();
            matches!(
                play::Clientbound::decode(id, reader.rest()),
                Ok(play::Clientbound::PlayerChat(_) | play::Clientbound::DisguisedChat(_))
            )
        })
        .count()
}

/// The system lines sent to a guest (a command's output among them), as plain text.
fn system_texts(rx: &mpsc::Receiver<Out>) -> Vec<String> {
    rx.try_iter()
        .flat_map(|out| match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => Vec::new(),
        })
        .filter_map(|body| {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let id = reader.varint().ok()?;
            match play::Clientbound::decode(id, reader.rest()) {
                Ok(play::Clientbound::SystemChat(chat)) => {
                    let json = horizon_client::scoreboard::tag_to_json(&chat.content);
                    Some(
                        horizon_client::component::to_text(&json, &mut |s| Text::literal(s))
                            .plain(),
                    )
                }
                _ => None,
            }
        })
        .collect()
}

fn signed(content: &str) -> ChatMessage {
    ChatMessage {
        sender: 12,
        index: 0,
        signature: None,
        content: content.to_owned(),
        timestamp: 0,
        salt: 0,
        last_seen: Vec::new(),
        unsigned_content: None,
    }
}

/// A player's line: asked once per receiver, the sender included, with the text players see; the
/// hidden receiver is sent nothing and the others still are; a line nobody hides reaches all.
#[test]
#[ignore = "daily"]
fn a_chat_line_hidden_from_one_receiver_reaches_the_others() {
    let asked = Asked::default();
    let mods = vec![mod_api::ModEntry::new(
        "ignorer",
        Box::new(Ignorer(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (sender, other) = two_guests(game);
            lines(&sender);
            lines(&other);
            let bound = play::ChatTypeBound {
                chat_type: play::ChatTypeHolder::Registry(0),
                name: horizon_client::lan::data::component_nbt(
                    &Text::literal("guest12").component(),
                ),
                target: None,
            };
            let say = |game: &mut super::Game<'_>, content: &str| {
                let line = format!("<guest12> {content}");
                game.lan_broadcast_chat(&signed(content), &bound, line, "guest12", content)
                    .unwrap();
            };
            say(game, "a secret");
            assert_eq!(lines(&sender), 1, "the sender still sees it");
            assert_eq!(lines(&other), 0, "the hidden receiver is not sent it");
            assert_eq!(
                std::mem::take(&mut *asked.lock().unwrap()),
                [
                    (12, "guest12".to_owned(), "a secret".to_owned(), 12),
                    (12, "guest12".to_owned(), "a secret".to_owned(), 13),
                ],
                "asked once per receiver, the sender included"
            );
            say(game, "hello");
            assert_eq!(lines(&sender), 1);
            assert_eq!(lines(&other), 1, "a line no mod hides reaches everyone");
        });
    });
}

/// `/say` and `/me` are public too, signed or not: the hidden receiver is not sent them either,
/// and `/msg` is not asked about at all.
#[test]
#[ignore = "daily"]
fn say_and_me_are_asked_per_receiver_and_a_whisper_is_not() {
    let asked = Asked::default();
    let mods = vec![mod_api::ModEntry::new(
        "ignorer",
        Box::new(Ignorer(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (sender, other) = two_guests(game);
            lines(&sender);
            lines(&other);
            assert!(game.guest_message_command(12, "say a secret", None));
            game.run_guest_commands();
            assert_eq!(lines(&sender), 1);
            assert_eq!(lines(&other), 0, "/say, unsigned: hidden from guest 13");
            assert!(game.guest_message_command(12, "me waves", None));
            game.run_guest_commands();
            assert_eq!(lines(&sender), 1);
            assert_eq!(lines(&other), 1, "/me: nothing hides it");
            assert_eq!(asked.lock().unwrap().len(), 4, "two lines, two receivers");
            asked.lock().unwrap().clear();
            assert!(game.guest_message_command(12, "msg guest13 a secret", None));
            game.run_guest_commands();
            assert!(asked.lock().unwrap().is_empty(), "a whisper is not public");
            assert_eq!(lines(&other), 1, "and it reaches its target");
        });
    });
}

/// `execute ... run say`, `me` and `msg` are the dispatcher's, with the source and the condition
/// `execute` set up: a failing condition says nothing, a holding one reaches the other players, a
/// `say` is still the player's public line that mods may keep from a receiver (the one who typed it
/// included, whoever `execute as` names), a `me` reaches every player as `say` does, and a `msg`
/// gives the sender the outgoing line and its target the incoming one.
#[test]
#[ignore = "daily"]
fn execute_runs_say_me_and_msg_only_when_their_condition_holds() {
    let asked = Asked::default();
    let mods = vec![mod_api::ModEntry::new(
        "ignorer",
        Box::new(Ignorer(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (sender, other) = two_guests(game);
            lines(&sender);
            lines(&other);
            // The dispatcher queues a guest's command and runs it with the guests' others: the chat
            // lines the sender and the other guest were sent.
            let run = |game: &mut super::Game<'_>, command: &str| {
                game.guest_command(12, command, None);
                game.run_guest_commands();
                (lines(&sender), lines(&other))
            };
            // A holding condition first, so the failing ones below aren't a refused command.
            assert_eq!(
                run(
                    game,
                    "execute if dimension minecraft:overworld run say shown"
                )
                .1,
                1,
                "the condition holds"
            );
            asked.lock().unwrap().clear();
            assert_eq!(
                run(
                    game,
                    "execute if entity @e[type=minecraft:pig,distance=..0] run say hidden"
                )
                .1,
                0,
                "no pig there: nothing is said"
            );
            assert_eq!(
                run(
                    game,
                    "execute if dimension minecraft:the_end run say hidden"
                )
                .1,
                0
            );
            assert!(
                asked.lock().unwrap().is_empty(),
                "nothing said, nobody asked"
            );
            assert_eq!(
                run(
                    game,
                    "execute if dimension minecraft:overworld run say a secret"
                )
                .1,
                0,
                "the mod keeps it from guest 13"
            );
            {
                let asked = asked.lock().unwrap();
                assert!(
                    asked.iter().any(|(sender, name, message, to)| (
                        *sender,
                        name.as_str(),
                        message.as_str(),
                        *to
                    ) == (
                        12, "guest12", "a secret", 13
                    )),
                    "asked about the guest's line: {asked:?}"
                );
            }
            assert_eq!(
                run(
                    game,
                    "execute if dimension minecraft:overworld run msg guest13 hello"
                ),
                (1, 1),
                "the sender's outgoing line and guest 13's incoming one"
            );
            assert_eq!(
                run(
                    game,
                    "execute if dimension minecraft:the_end run msg guest13 hidden"
                ),
                (0, 0)
            );
            assert_eq!(
                run(
                    game,
                    "execute if dimension minecraft:overworld run me waves"
                )
                .1,
                1,
                "the emote reaches guest 13"
            );
            assert_eq!(
                run(game, "execute if dimension minecraft:the_end run me waves").1,
                0
            );
            // Run as guest 13, the line is kept from guest 13 only: guest 12, who typed it, still
            // gets its copy with the command's output.
            game.guest_command(12, "execute as guest13 run say a secret", None);
            game.run_guest_commands();
            let output = system_texts(&sender);
            assert!(
                output.iter().any(|line| line.contains("a secret")),
                "guest 12's copy: {output:?}"
            );
            assert_eq!(lines(&other), 0, "kept from guest 13");
        });
    });
}

/// `/say` and `/me` from a non-player source (console, command block) ask `chat_recipient` with
/// sender `0` and skip any guest the hook hides while still delivering to the rest.
#[test]
#[ignore = "daily"]
fn non_player_say_and_me_ask_recipient_hook_with_nil_sender() {
    let asked = Asked::default();
    let mods = vec![mod_api::ModEntry::new(
        "ignorer",
        Box::new(Ignorer(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (first, second) = two_guests(game);
            lines(&first);
            lines(&second);
            game.build_registries();
            let outer = game.command_source.replace(game.server_source());
            assert!(game.as_console(|g| g.run_command("say a secret")));
            assert_eq!(lines(&first), 1, "unhidden guest still receives /say");
            assert_eq!(lines(&second), 0, "hidden guest receives nothing");
            assert_eq!(
                std::mem::take(&mut *asked.lock().unwrap()),
                [
                    (0, "Server".to_owned(), "a secret".to_owned(), 12),
                    (0, "Server".to_owned(), "a secret".to_owned(), 13),
                ],
                "non-player /say asks with nil sender 0"
            );
            assert!(game.as_console(|g| g.run_command("me a secret")));
            assert_eq!(lines(&first), 1, "unhidden guest still receives /me");
            assert_eq!(lines(&second), 0, "hidden guest receives nothing");
            assert_eq!(
                std::mem::take(&mut *asked.lock().unwrap()),
                [
                    (0, "Server".to_owned(), "a secret".to_owned(), 12),
                    (0, "Server".to_owned(), "a secret".to_owned(), 13),
                ],
                "non-player /me asks with nil sender 0"
            );
            assert!(game.as_console(|g| g.run_command("say hello")));
            assert_eq!(lines(&first), 1);
            assert_eq!(lines(&second), 1, "unhidden line reaches both guests");
            game.command_source = outer;
        });
    });
}

/// A captured announcement (a guest running a function containing `/say`) is
/// guest 13's only copy, so hiding it from 13 must suppress the capture too;
/// an unhidden line still arrives with the captured output.
#[test]
#[ignore = "daily"]
fn captured_say_hidden_from_the_acting_guest_is_not_replayed_to_them() {
    let asked = Asked::default();
    let mods = vec![mod_api::ModEntry::new(
        "ignorer",
        Box::new(Ignorer(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (first, second) = two_guests(game);
            lines(&first);
            lines(&second);
            game.build_registries();
            let outer = game.command_source.replace(game.server_source());
            game.lan_acting = Some(13);
            game.lan_acting_uuid = Some(13);
            game.chat_capture = Some(Vec::new());
            assert!(game.as_console(|g| g.run_command("say a secret")));
            assert_eq!(lines(&first), 1, "unhidden guest still receives /say");
            assert_eq!(lines(&second), 0, "hidden guest receives nothing");
            assert_eq!(
                game.chat_capture.take().unwrap().len(),
                0,
                "the captured copy is not replayed to the hidden acting guest"
            );
            game.chat_capture = Some(Vec::new());
            assert!(game.as_console(|g| g.run_command("say hello")));
            assert_eq!(lines(&first), 1);
            assert_eq!(
                lines(&second),
                0,
                "the acting guest is skipped by the broadcast"
            );
            assert_eq!(
                game.chat_capture.take().unwrap().len(),
                1,
                "an unhidden line still arrives with the captured output"
            );
            game.lan_acting = None;
            game.lan_acting_uuid = None;
            game.command_source = outer;
        });
    });
}

/// Hides whispers from sender 12 to recipient 13, and records what it is asked.
struct WhisperIgnorer(Asked);

#[mod_api::__subscriptions]
impl Hooks for WhisperIgnorer {
    fn whisper_recipient(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut WhisperRecipientEvent<'_>,
    ) -> Flow {
        self.0.lock().unwrap().push((
            event.sender,
            event.sender_name.to_owned(),
            event.message.to_owned(),
            event.recipient,
        ));
        if event.sender == 12 && event.recipient == 13 {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

/// Hides a player's whisper to themselves.
struct HideSelfWhisper(Asked);

#[mod_api::__subscriptions]
impl Hooks for HideSelfWhisper {
    fn whisper_recipient(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut WhisperRecipientEvent<'_>,
    ) -> Flow {
        self.0.lock().unwrap().push((
            event.sender,
            event.sender_name.to_owned(),
            event.message.to_owned(),
            event.recipient,
        ));
        if event.sender == event.recipient {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

/// Answers continue for every whisper, recording the ask.
struct WhisperContinue(Asked);

#[mod_api::__subscriptions]
impl Hooks for WhisperContinue {
    fn whisper_recipient(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut WhisperRecipientEvent<'_>,
    ) -> Flow {
        self.0.lock().unwrap().push((
            event.sender,
            event.sender_name.to_owned(),
            event.message.to_owned(),
            event.recipient,
        ));
        Flow::Continue
    }
}

fn join_guest(game: &mut super::Game<'_>, conn: u32) -> mpsc::Receiver<Out> {
    let (tx, rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn,
            uuid: u128::from(conn),
            name: format!("guest{conn}"),
            properties: Vec::new(),
            info: ClientInformation::new(8),
            brand: String::new(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:1".parse().unwrap(),
            expected: false,
        },
        conn as i32,
        [0.5, 64.0, 0.5],
        2,
    );
    guest.placed = true;
    guest.permission = 4;
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    rx
}

fn whisper(game: &mut super::Game<'_>, from: u32, command: &str) {
    assert!(game.guest_message_command(from, command, None));
    game.run_guest_commands();
}

/// A whisper from the ignored sender is withheld from that recipient; another sender still
/// reaches them. The ignored sender's outgoing line is still sent.
#[test]
#[ignore = "daily"]
fn an_ignored_whisper_is_withheld_and_another_sender_is_delivered() {
    let asked = Asked::default();
    let mods = vec![mod_api::ModEntry::new(
        "whisper-ignorer",
        Box::new(WhisperIgnorer(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (sender, recipient) = two_guests(game);
            let other_sender = join_guest(game, 14);
            lines(&sender);
            lines(&recipient);
            lines(&other_sender);
            whisper(game, 12, "msg guest13 a secret");
            assert_eq!(
                lines(&sender),
                1,
                "the sender's outgoing line is still sent"
            );
            assert_eq!(
                lines(&recipient),
                0,
                "the ignored sender's incoming line is withheld"
            );
            assert_eq!(
                std::mem::take(&mut *asked.lock().unwrap()),
                [(12, "guest12".to_owned(), "a secret".to_owned(), 13)],
                "asked once for the target"
            );
            whisper(game, 14, "msg guest13 hello");
            assert_eq!(lines(&other_sender), 1, "the other sender's outgoing line");
            assert_eq!(
                lines(&recipient),
                1,
                "a whisper from another sender is delivered"
            );
        });
    });
}

/// A multi-target whisper hides only the asked target; the others still get the incoming line
/// and the sender still gets one outgoing line per target.
#[test]
#[ignore = "daily"]
fn a_multi_target_whisper_hides_only_the_asked_target() {
    let asked = Asked::default();
    let mods = vec![mod_api::ModEntry::new(
        "whisper-ignorer",
        Box::new(WhisperIgnorer(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (sender, hidden) = two_guests(game);
            let other = join_guest(game, 14);
            lines(&sender);
            lines(&hidden);
            lines(&other);
            whisper(game, 12, "msg @a hello");
            assert_eq!(
                std::mem::take(&mut *asked.lock().unwrap()),
                [
                    (12, "guest12".to_owned(), "hello".to_owned(), 12),
                    (12, "guest12".to_owned(), "hello".to_owned(), 13),
                    (12, "guest12".to_owned(), "hello".to_owned(), 14),
                ],
                "each target, the sender included, is asked exactly once"
            );
            assert_eq!(
                lines(&hidden),
                0,
                "the asked target is not sent the incoming line"
            );
            assert_eq!(
                lines(&other),
                1,
                "the other target still gets the incoming line"
            );
            assert_eq!(
                lines(&sender),
                4,
                "three outgoing lines plus the allowed self-whisper incoming line"
            );
        });
    });
}

/// A console whisper is delivered without the hook being asked, even for a recipient the
/// listener would hide player whispers from.
#[test]
#[ignore = "daily"]
fn a_console_whisper_is_delivered_without_asking() {
    let asked = Asked::default();
    let mods = vec![mod_api::ModEntry::new(
        "whisper-ignorer",
        Box::new(WhisperIgnorer(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (_sender, recipient) = two_guests(game);
            lines(&recipient);
            game.build_registries();
            let outer = game.command_source.replace(game.server_source());
            assert!(game.as_console(|g| g.run_command("msg guest13 from console")));
            assert_eq!(
                lines(&recipient),
                1,
                "a console whisper is delivered even to a recipient the listener would hide"
            );
            assert!(
                asked.lock().unwrap().is_empty(),
                "console whispers are not asked"
            );
            game.command_source = outer;
        });
    });
}

/// A hidden self-whisper sends the outgoing line and no incoming copy, including through
/// captured command output.
#[test]
#[ignore = "daily"]
fn a_hidden_self_whisper_keeps_the_outgoing_line_only() {
    let asked = Asked::default();
    let mods = vec![mod_api::ModEntry::new(
        "hide-self",
        Box::new(HideSelfWhisper(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (sender, _other) = two_guests(game);
            lines(&sender);
            whisper(game, 12, "msg guest12 hello");
            assert_eq!(
                lines(&sender),
                1,
                "the outgoing line stays and the incoming copy is withheld"
            );
            assert_eq!(
                std::mem::take(&mut *asked.lock().unwrap()),
                [(12, "guest12".to_owned(), "hello".to_owned(), 12)],
                "the sender is asked as a target"
            );
            // Through the command dispatcher in the guest's own turn, not
            // the packet fast path `guest_command` takes for a plain `msg`:
            // the captured branch records the outgoing line and withholds
            // the hidden incoming copy.
            game.cmds.record_own_chat = true;
            let (ok, captured) = game
                .run_guest_command_told(crate::game::lan_actions::GuestCommand {
                    conn: 12,
                    command: "msg guest12 captured".into(),
                    permission: 4,
                    integrated: true,
                    quiet: false,
                })
                .unwrap();
            assert!(ok);
            let plains: Vec<String> = captured.iter().map(|line| line.plain()).collect();
            assert_eq!(plains.len(), 1, "only the outgoing copy: {plains:?}");
            assert!(
                plains[0].contains("captured"),
                "the outgoing captured copy stays: {plains:?}"
            );
        });
    });
}

/// Sets or clears the sender's whisper mask when asked, then answers continue.
struct MaskOnAsk(bool);

#[mod_api::__subscriptions]
impl Hooks for MaskOnAsk {
    fn whisper_recipient(
        &self,
        host: &mut dyn ServerHost,
        event: &mut WhisperRecipientEvent<'_>,
    ) -> Flow {
        if event.sender == event.recipient
            && let Some(player) = host.player(event.sender)
        {
            let kinds: &[mod_api::PlayerMessageKind] = if self.0 {
                &[mod_api::PlayerMessageKind::Whisper]
            } else {
                &[]
            };
            player.hide_messages(host, kinds);
        }
        Flow::Continue
    }
}

/// A listener that changes the sender's whisper mask and answers continue
/// governs the captured self-whisper copy too: the mask is read after the
/// hook, as hub delivery reads it, not from a pre-hook snapshot.
#[test]
#[ignore = "daily"]
fn a_mask_changed_by_the_hook_governs_the_captured_self_copy() {
    for (hide_on_ask, hidden_before, expected) in [(true, false, 1), (false, true, 2)] {
        let mods = vec![mod_api::ModEntry::new(
            "mask-on-ask",
            Box::new(MaskOnAsk(hide_on_ask)),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let (sender, _other) = two_guests(game);
                lines(&sender);
                if hidden_before {
                    let player = game.player(12).expect("guest 12 is online");
                    assert!(
                        game.player_hide_messages(player, &[mod_api::PlayerMessageKind::Whisper])
                    );
                }
                game.cmds.record_own_chat = true;
                let (ok, captured) = game
                    .run_guest_command_told(crate::game::lan_actions::GuestCommand {
                        conn: 12,
                        command: "msg guest12 captured".into(),
                        permission: 4,
                        integrated: true,
                        quiet: false,
                    })
                    .unwrap();
                assert!(ok);
                assert_eq!(
                    captured.len(),
                    expected,
                    "hide_on_ask={hide_on_ask} hidden_before={hidden_before}: {:?}",
                    captured.iter().map(|line| line.plain()).collect::<Vec<_>>()
                );
            });
        });
    }
}

/// `player_hide_messages` with Whisper still withholds when the hook answers continue, and
/// the hook still withholds when no kind list is set.
#[test]
#[ignore = "daily"]
fn hide_messages_and_whisper_recipient_each_withhold() {
    let asked = Asked::default();
    let mods = vec![mod_api::ModEntry::new(
        "whisper-continue",
        Box::new(WhisperContinue(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (sender, recipient) = two_guests(game);
            lines(&sender);
            lines(&recipient);
            let player = game.player(13).expect("guest 13 is online");
            assert!(game.player_hide_messages(player, &[mod_api::PlayerMessageKind::Whisper]));
            whisper(game, 12, "msg guest13 hello");
            assert_eq!(
                lines(&sender),
                1,
                "the sender's outgoing line is still sent"
            );
            assert_eq!(
                lines(&recipient),
                0,
                "player_hide_messages still withholds when the hook continues"
            );
            assert_eq!(asked.lock().unwrap().len(), 1, "the hook is still asked");
        });
    });

    let asked = Asked::default();
    let mods = vec![mod_api::ModEntry::new(
        "whisper-ignorer",
        Box::new(WhisperIgnorer(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (sender, recipient) = two_guests(game);
            lines(&sender);
            lines(&recipient);
            whisper(game, 12, "msg guest13 hello");
            assert_eq!(lines(&sender), 1);
            assert_eq!(
                lines(&recipient),
                0,
                "the hook withholds with no kind list set"
            );
        });
    });
}

/// With no listener, whisper delivery is unchanged and nothing is asked.
#[test]
#[ignore = "daily"]
fn with_no_whisper_listener_delivery_is_unchanged() {
    with_game(|game| {
        let (sender, recipient) = two_guests(game);
        lines(&sender);
        lines(&recipient);
        whisper(game, 12, "msg guest13 hello");
        assert_eq!(lines(&sender), 1, "the sender's outgoing line");
        assert_eq!(lines(&recipient), 1, "the incoming line is delivered");
    });
}

/// A hidden region roster target is sent no incoming line while the sender's outgoing line
/// is still sent.
#[test]
#[ignore = "daily"]
fn a_hidden_roster_whisper_sends_no_incoming_line() {
    let asked = Asked::default();
    let mods = vec![mod_api::ModEntry::new(
        "whisper-ignorer",
        Box::new(WhisperIgnorer(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (sender, _recipient) = two_guests(game);
            lines(&sender);
            let (tx, remote) = mpsc::channel();
            // A player another hub holds, under a name no local guest has, so
            // the packet path itself derives the roster target and its UUID.
            let entry = horizon_client::lan::RosterEntry {
                conn: 99,
                uuid: 13,
                name: "remote13".into(),
                entity_id: 99,
                sender: PlayerSender::new(tx, Arc::default()),
                info: play::PlayerInfo {
                    uuid: 13,
                    name: Some("remote13".into()),
                    ..Default::default()
                },
                latency: Arc::new(AtomicI32::new(0)),
                permission: 0,
                debug_subscriptions: Vec::new(),
                chat_visibility: 0,
                scoreboard: None,
                place: None,
                held_by: None,
            };
            game.lan.as_ref().unwrap().hub.lan.shared.roster_set(entry);
            whisper(game, 12, "msg remote13 hello");
            assert_eq!(
                std::mem::take(&mut *asked.lock().unwrap()),
                [(12, "guest12".to_owned(), "hello".to_owned(), 13)],
                "the roster target is asked by its roster UUID"
            );
            assert_eq!(
                lines(&sender),
                1,
                "the sender's outgoing line is still sent"
            );
            assert_eq!(
                lines(&remote),
                0,
                "the hidden roster target is sent no incoming line"
            );
        });
    });
}
