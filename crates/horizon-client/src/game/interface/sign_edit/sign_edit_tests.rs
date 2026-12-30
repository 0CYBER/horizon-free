//! `SignBlockEntity.playerWhoMayEdit`: a sign belongs to one editor at a
//! time, refuses applicators (dyes, ink sacs, honeycomb) while somebody edits
//! it, and opens its editor only on plain text
//! (`SignText.hasEditableText`). See `SignBlock.openTextEdit`,
//! `SignBlock.otherPlayerIsEditingSign`, `SignBlockEntity.tick` and
//! `SignBlockEntity.updateSignText`.
use super::*;
use crate::game::lan::LanHost;
use horizon_client::{
    chunk::Chunk,
    items::ItemStack,
    lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig},
    signs::SignData,
};
use horizon_core::position::ChunkPos;
use horizon_protocol::packets::{configuration::ClientInformation, play::Clientbound};
use std::sync::{Arc, atomic::AtomicI32, mpsc};

const A: u32 = 2;
const B: u32 = 3;
const A_UUID: u128 = 0x5100_0000_0000_000a;
const B_UUID: u128 = 0x5100_0000_0000_000b;
/// The sign both players are next to; both stand on its front.
const SIGN: [i32; 3] = [4, 100, 4];

/// Two players on one world and what each player's client was sent.
struct Edits<'a> {
    game: Game<'a>,
    inbox: Vec<(u32, mpsc::Receiver<Out>)>,
    sequence: i32,
}

impl<'a> Edits<'a> {
    /// A fresh world: the blocks `setup` names, two players beside `SIGN`
    /// (A at x+2.5, B at x-1.5, one block south).
    fn new(
        setup: &[&str],
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    ) -> Self {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES")
                .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
        );
        let mut game = crate::game::game_tests::tests::loaded_game(
            resources,
            root.clone(),
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        for command in setup {
            assert!(game.run_command(command), "{command}");
        }
        game.lan_host(
            crate::game::lan::LanSettings {
                port: 0,
                guest_commands: false,
                force_game_mode: false,
            },
            NetConfig::loopback(0, "sign-edit-test".into(), 4),
            HubConfig {
                default_game_mode: 0,
                guest_commands: false,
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
        let mut inbox = Vec::new();
        for (conn, uuid, name, at) in [
            (A, A_UUID, "EditA", [6.5, 100.0, 4.5]),
            (B, B_UUID, "EditB", [2.5, 100.0, 4.5]),
        ] {
            let (tx, rx) = mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn,
                    uuid,
                    name: name.into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(12),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                conn as i32,
                at,
                2,
            );
            guest.placed = true;
            guest.loaded = true;
            guest.dimension = "minecraft:overworld".into();
            game.lan.as_mut().unwrap().hub.guests.push(guest);
            inbox.push((conn, rx));
        }
        Self {
            game,
            inbox,
            sequence: 0,
        }
    }
    fn host(&mut self) -> &mut LanHost {
        self.game
            .lan
            .as_mut()
            .expect("the game hosts the test world")
    }
    /// Runs `packet` as if `conn`'s client had sent it.
    fn packet(&mut self, conn: u32, packet: S) {
        self.game.lan_guest_packet(conn, packet);
    }
    /// `Level.tickBlockEntities`.
    fn tick(&mut self) {
        self.game.tick_block_entities().unwrap();
    }
    /// `PlayerList.remove` for `conn`.
    fn leave(&mut self, conn: u32) {
        self.host().hub.guests.retain(|g| g.conn != conn);
    }
    /// `ServerGamePacketListenerImpl.handleUseItemOn` from `conn` on the top
    /// face of `pos`.
    fn click(&mut self, conn: u32, pos: [i32; 3]) {
        self.sequence += 1;
        let sequence = self.sequence;
        self.packet(
            conn,
            S::UseItemOn(play::UseItemOn {
                hand: 0,
                pos,
                face: 1,
                cursor: [0.5, 1.0, 0.5],
                inside: false,
                world_border: false,
                sequence,
            }),
        );
    }
    /// `ServerGamePacketListenerImpl.handleSignUpdate` from `conn`.
    fn write(&mut self, conn: u32, pos: [i32; 3], lines: [&str; 4]) {
        self.packet(
            conn,
            S::SignUpdate(play::SignUpdate {
                pos,
                lines: lines.map(String::from),
                front: true,
            }),
        );
    }
    fn sign(&self, pos: [i32; 3]) -> &SignData {
        match self
            .game
            .world
            .block_entities
            .get(&(pos[0], pos[1], pos[2]))
        {
            Some(BlockEntity::Sign(sign)) => sign,
            other => panic!("no sign at {pos:?}: {other:?}"),
        }
    }
    /// Puts `stack` in `conn`'s main hand and selects it.
    fn hold(&mut self, conn: u32, stack: ItemStack) {
        self.host()
            .hub
            .guests
            .update_connection(conn, |guest| {
                guest.inventory[0] = Some(stack);
                guest.selected = 0;
            })
            .unwrap();
    }
    /// The count of the stack `conn` holds.
    fn held(&mut self, conn: u32) -> u32 {
        let guest = self
            .host()
            .hub
            .guests
            .iter()
            .find(|g| g.conn == conn)
            .unwrap();
        guest.inventory[guest.selected]
            .as_ref()
            .map_or(0, |s| s.count)
    }
    /// Moves `conn`'s body to `at`.
    fn move_to(&mut self, conn: u32, at: [f64; 3]) {
        self.host()
            .hub
            .guests
            .update_connection(conn, |guest| {
                guest.position = at;
                guest.previous_position = at;
            })
            .unwrap();
    }
    /// Whether `conn`'s client was sent an `OpenSignEditor` since the last
    /// call.
    fn opened(&mut self, conn: u32) -> bool {
        let (_, rx) = self.inbox.iter().find(|(c, _)| *c == conn).unwrap();
        let mut opened = false;
        for out in rx.try_iter() {
            let bodies = match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => panic!("a player was disconnected"),
            };
            for body in bodies {
                let mut r = horizon_protocol::buf::Reader::new(&body);
                let id = r.varint().unwrap();
                if let Ok(Clientbound::OpenSignEditor(_)) = Clientbound::decode(id, r.rest()) {
                    opened = true;
                }
            }
        }
        opened
    }
}

fn oak_sign() -> &'static str {
    "setblock 4 100 4 oak_sign"
}

/// `SignBlockEntity.updateSignText` writes only for the sign's own editor,
/// and `SignBlock.openTextEdit` refuses the click of everyone else.
#[test]
#[ignore = "daily"]
fn one_sign_belongs_to_one_editor() {
    let mut resources = None;
    let mut w = Edits::new(&[oak_sign()], &mut resources);
    w.click(A, SIGN);
    assert!(w.opened(A), "A's click opened no editor");
    // B's click does nothing at all, as in vanilla.
    w.click(B, SIGN);
    assert!(!w.opened(B), "B opened an editor on the sign A edits");
    // B's write is dropped: the sign has one editor, and it is A.
    w.write(B, SIGN, ["B was here", "", "", ""]);
    assert_eq!(
        w.sign(SIGN).front.lines,
        ["", "", "", ""],
        "B's text went on the sign A edits"
    );
    // A's write lands, and the sign is nobody's again.
    w.write(A, SIGN, ["A was here", "", "", ""]);
    assert_eq!(w.sign(SIGN).front.lines[0], "A was here", "A's text");
    // Now B may open it.
    w.click(B, SIGN);
    assert!(w.opened(B), "the released sign stayed A's");
}

/// `SignBlockEntity.tick`: the holder is dropped once they are out of the
/// block interaction range plus four blocks, or gone from the world
/// (`playerIsTooFarAwayToEdit`, `Level.getPlayerByUUID`).
#[test]
#[ignore = "daily"]
fn a_sign_lets_its_editor_go_when_they_walk_away_or_leave() {
    let mut resources = None;
    let mut w = Edits::new(&[oak_sign()], &mut resources);
    w.click(A, SIGN);
    assert!(w.opened(A));
    // A standing there keeps the sign, tick after tick.
    w.tick();
    w.tick();
    w.click(B, SIGN);
    assert!(!w.opened(B), "the tick gave a present editor's sign away");
    // Twelve blocks away is past the block interaction range plus four.
    w.move_to(A, [16.5, 100.0, 4.5]);
    w.tick();
    w.click(B, SIGN);
    assert!(w.opened(B), "the sign stayed A's after A walked away");
    // B's write releases it; A comes back and opens it, then leaves.
    w.write(B, SIGN, ["B was here", "", "", ""]);
    w.move_to(A, [6.5, 100.0, 4.5]);
    w.click(A, SIGN);
    assert!(w.opened(A), "A could not open the released sign");
    w.leave(A);
    w.tick();
    w.click(B, SIGN);
    assert!(w.opened(B), "the sign stayed A's after A left the world");
}

/// With a chunk alias the sign is stored once, and its editor stands at any alias of the place:
/// they keep the sign there, and lose it past the same distance.
#[test]
#[ignore = "daily"]
fn a_sign_keeps_its_editor_at_another_alias() {
    let mut resources = None;
    let mut w = Edits::new(&[oak_sign()], &mut resources);
    w.click(A, SIGN);
    assert!(w.opened(A));
    crate::game::block_entity_anims::repeat_every_4_chunks(&mut w.game.world);
    let key = (SIGN[0], SIGN[1], SIGN[2]);
    w.move_to(A, [64.0 + 6.5, 100.0, 4.5]);
    w.game.tick_sign_editors();
    assert_eq!(w.game.world.block_entities.sign_editor(&key), Some(A_UUID));
    w.move_to(A, [64.0 + 16.5, 100.0, 4.5]);
    w.game.tick_sign_editors();
    assert_eq!(w.game.world.block_entities.sign_editor(&key), None);
}

/// `SignBlock.useItemOn`: `otherPlayerIsEditingSign` refuses a dye while
/// somebody edits the sign, so nothing is coloured and no dye is used up.
#[test]
#[ignore = "daily"]
fn a_dye_is_refused_while_another_player_edits_the_sign() {
    let mut resources = None;
    let mut w = Edits::new(
        &["setblock 4 100 4 oak_sign{front_text:{messages:[\"hello\",\"\",\"\",\"\"]}}"],
        &mut resources,
    );
    w.click(A, SIGN);
    assert!(w.opened(A));
    w.hold(B, ItemStack::new("minecraft:red_dye", 4));
    w.click(B, SIGN);
    assert_eq!(
        w.sign(SIGN).front.color,
        15,
        "the dye coloured a sign someone edits"
    );
    assert_eq!(w.held(B), 4, "the refused dye was used up");
    assert!(!w.opened(B), "the dye click opened an editor");
    // A's write releases the sign; the same click now dyes it red.
    w.write(A, SIGN, ["hello", "", "", ""]);
    w.click(B, SIGN);
    assert_eq!(w.sign(SIGN).front.color, 14, "red");
    assert_eq!(w.held(B), 3, "the applied dye was not used up");
}

/// `SignBlock.useWithoutItem`: `SignText.hasEditableText` refuses the editor
/// on a side holding anything but plain text, while a style or an empty line
/// does not count.
#[test]
#[ignore = "daily"]
fn the_editor_opens_only_on_plain_text() {
    // The first line of the side (`ComponentSerialization.CODEC` in NBT: a
    // string is a literal, a compound carries the contents), and whether
    // vanilla opens the editor on it.
    let cases = [
        (r#""""#, true),
        (r#"{text:"Stick",color:"red"}"#, true),
        (r#"{translate:"item.minecraft.stick"}"#, false),
        (r#"{score:{name:"Stick",objective:"signs"}}"#, false),
    ];
    let setup: Vec<String> = cases
        .iter()
        .enumerate()
        .map(|(i, (line, _))| {
            format!(
                "setblock {} 100 4 oak_sign{{front_text:{{messages:[{line},\"\",\"\",\"\"]}}}}",
                2 + i * 2
            )
        })
        .collect();
    let setup: Vec<&str> = setup.iter().map(String::as_str).collect();
    let mut resources = None;
    let mut w = Edits::new(&setup, &mut resources);
    for (i, (line, editable)) in cases.iter().enumerate() {
        let pos = [2 + (i as i32) * 2, 100, 4];
        w.click(A, pos);
        assert_eq!(w.opened(A), *editable, "case {line}: the editor");
    }
}

/// `SignBlock.setPlacedBy`: a sign placed with text that is not plain text
/// keeps it and opens no editor.
#[test]
#[ignore = "daily"]
fn a_placed_sign_with_a_translated_line_opens_no_editor() {
    let mut resources = None;
    let mut w = Edits::new(
        &["setblock 4 99 4 stone", "setblock 6 99 4 stone"],
        &mut resources,
    );
    // The sign item's text (`DataComponents.SIGN_TEXT_FRONT`, which
    // `SignBlockEntity.applyImplicitComponents` puts on the placed sign).
    let mut stack = ItemStack::new("minecraft:oak_sign", 1);
    let front = horizon_client::command::snbt::parse_fully(
        r#"{messages:[{translate:"item.minecraft.stick"},"","",""]}"#,
    )
    .unwrap();
    stack
        .data_mut()
        .set_other("minecraft:sign_text_front", Some(front));
    w.hold(A, stack);
    w.click(A, [4, 99, 4]);
    assert_eq!(w.sign(SIGN).front.lines[0], "Stick", "the sign was placed");
    assert!(!w.opened(A), "an editor opened on a translated line");
    // A plain sign item places a sign the editor opens on.
    w.hold(A, ItemStack::new("minecraft:oak_sign", 1));
    w.click(A, [6, 99, 4]);
    let plain = [6, 100, 4];
    assert_eq!(
        w.sign(plain).front.lines,
        ["", "", "", ""],
        "the plain sign"
    );
    assert!(w.opened(A), "a plain placed sign opened no editor");
}

/// With a chunk alias the editor's screen stays open for a player at another alias of the sign,
/// and closes past the same distance.
#[test]
#[ignore = "daily"]
fn the_sign_editor_stays_open_at_another_alias() {
    let mut resources = None;
    let mut w = Edits::new(&[oak_sign()], &mut resources);
    crate::game::block_entity_anims::repeat_every_4_chunks(&mut w.game.world);
    let at = |x: f64| horizon_core::geometry::Vec3::new(x, 100.0, 4.5);
    let player = horizon_client::motion::PlayerMotion::new(w.game.motion, at(64.0 + 6.5));
    w.game.player = Some(player.unwrap());
    w.game.open_sign_editor((SIGN[0], SIGN[1], SIGN[2]), true);
    w.game.tick_sign_editor();
    assert!(w.game.sign_edit.is_some(), "the editor closed at once");
    w.game.player.as_mut().unwrap().position = at(64.0 + 16.5);
    w.game.tick_sign_editor();
    assert!(w.game.sign_edit.is_none(), "the editor stayed open");
}

/// The control tool's `close` on the sign editor closes the editor, which keeps the typed line,
/// rather than closing a container and leaving the editor open (#19359).
#[test]
#[ignore = "daily"]
fn the_control_close_closes_the_sign_editor() {
    let mut resources = None;
    let mut w = Edits::new(&[oak_sign()], &mut resources);
    let pos = (SIGN[0], SIGN[1], SIGN[2]);
    w.game.open_sign_editor(pos, true);
    w.game.sign_input(None, Some("abc"));
    w.game.station_command(&["close"]).expect("close runs");
    assert!(
        w.game.sign_edit.is_none(),
        "close left the sign editor open"
    );
    assert_eq!(
        w.sign(SIGN).front.lines[0],
        "abc",
        "the typed line was lost"
    );
}

#[test]
#[ignore = "daily"]
fn a_refused_sign_edit_grants_no_write_and_leaves_the_sign_free_for_staff() {
    use mod_api::{Authority, Flow, Hooks, ModEntry, PlayerOpenSignPreEvent, ServerHost};

    struct Town;
    #[mod_api::__subscriptions]
    impl Hooks for Town {
        fn player_open_sign_pre(
            &self,
            host: &mut dyn ServerHost,
            event: &mut PlayerOpenSignPreEvent,
        ) -> Flow {
            if !event.placed
                && host.player(A_UUID) == Some(event.player)
                && event.sign.position(host) == Some(SIGN)
            {
                return Flow::Cancel;
            }
            Flow::Continue
        }
    }

    let town = ModEntry::new("town", Box::new(Town));
    mod_platform::testing::with_mods(vec![town].into(), || {
        let mut resources = None;
        let mut w = Edits::new(&[oak_sign()], &mut resources);
        w.game
            .native_lifecycle
            .begin_open(Authority::IntegratedServer);
        w.click(A, SIGN);
        assert!(!w.opened(A));
        w.write(A, SIGN, ["visitor", "", "", ""]);
        assert_eq!(w.sign(SIGN).front.lines[0], "");

        w.click(B, SIGN);
        assert!(w.opened(B));
        w.write(B, SIGN, ["staff", "", "", ""]);
        assert_eq!(w.sign(SIGN).front.lines[0], "staff");
    });
}

#[test]
#[ignore = "daily"]
fn refusing_the_placement_editor_keeps_the_sign_and_allows_a_later_edit() {
    use mod_api::{Authority, Flow, Hooks, ModEntry, PlayerOpenSignPreEvent, ServerHost};

    struct BlankSigns;
    #[mod_api::__subscriptions]
    impl Hooks for BlankSigns {
        fn player_open_sign_pre(
            &self,
            _host: &mut dyn ServerHost,
            event: &mut PlayerOpenSignPreEvent,
        ) -> Flow {
            if event.placed && event.front {
                return Flow::Cancel;
            }
            Flow::Continue
        }
    }

    let policy = ModEntry::new("blank_signs", Box::new(BlankSigns));
    mod_platform::testing::with_mods(vec![policy].into(), || {
        let mut resources = None;
        let mut w = Edits::new(&["setblock 4 99 4 stone"], &mut resources);
        w.game
            .native_lifecycle
            .begin_open(Authority::IntegratedServer);
        w.hold(A, ItemStack::new("minecraft:oak_sign", 1));
        w.click(A, [4, 99, 4]);
        assert_eq!(w.held(A), 0);
        assert!(!w.opened(A));
        w.write(A, SIGN, ["early", "", "", ""]);
        assert_eq!(w.sign(SIGN).front.lines[0], "");

        w.click(A, SIGN);
        assert!(w.opened(A));
        w.write(A, SIGN, ["later", "", "", ""]);
        assert_eq!(w.sign(SIGN).front.lines[0], "later");
    });
}
