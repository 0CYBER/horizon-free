//! #20506 remainder: a guest that kills itself with `/kill` dies inside
//! the command, as vanilla's `kill` does, so the death message reaches
//! the guest before the command's feedback — not on its next tick.

use crate::game::native_entity_refs::tests::with_game;
use crate::game::native_item_places::tests::open_to_lan;
use crate::game::lan_actions::GuestCommand;
use horizon_client::lan::{Joined, Out, PlayerSender, guest::Guest};
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::configuration::ClientInformation;
use horizon_protocol::packets::play::Clientbound as C;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

fn bodies(rx: &mpsc::Receiver<Out>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for packet in rx.try_iter() {
        match packet {
            Out::Packet(body) => out.push(body),
            Out::Packets(packets) => out.extend(packets),
            Out::Disconnect(_) => panic!("unexpected disconnect"),
        }
    }
    out
}

fn decode(body: &[u8]) -> Option<C> {
    let mut reader = horizon_protocol::buf::Reader::new(body);
    let id = reader.varint().ok()?;
    C::decode(id, reader.rest()).ok()
}

fn translate_of(tag: &horizon_core::nbt::Tag) -> Option<String> {
    horizon_core::json_nbt::tag_to_json(tag)
        .ok()?
        .get("translate")?
        .as_str()
        .map(str::to_owned)
}

#[test]
#[ignore = "daily"]
fn a_guests_self_kill_applies_its_death_before_the_kill_feedback() {
    with_game(|game| {
        open_to_lan(game);
        let (tx, rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn: 1,
                uuid: 123,
                name: "Victim".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            20,
            [0.5, 70.0, 0.5],
            8,
        );
        guest.placed = true;
        guest.loaded = true;
        guest.motion = Some(Box::new(
            PlayerMotion::new(game.motion, Vec3::new(0.5, 70.0, 0.5)).unwrap(),
        ));
        game.build_registries();
        game.set_allow_commands(true);
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        let (ok, _lines) = game
            .run_guest_command_told(GuestCommand {
                conn: 1,
                command: "kill @s".into(),
                permission: 4,
                integrated: false,
                quiet: false,
            })
            .expect("the guest is present");
        assert!(ok);
        assert!(
            game.lan.as_ref().unwrap().hub.guests[0].dead,
            "the death applied inside the command"
        );
        let mut death_at = None;
        let mut feedback_at = None;
        for (i, body) in bodies(&rx).iter().enumerate() {
            match decode(body) {
                Some(C::PlayerCombatKill(p))
                    if translate_of(&p.message).as_deref() == Some("death.attack.genericKill") =>
                {
                    death_at.get_or_insert(i);
                }
                Some(C::SystemChat(p))
                    if translate_of(&p.content).as_deref()
                        == Some("commands.kill.success.single") =>
                {
                    feedback_at.get_or_insert(i);
                }
                _ => {}
            }
        }
        let death_at = death_at.expect("the guest got its death message");
        let feedback_at = feedback_at.expect("the guest got the kill feedback");
        assert!(death_at < feedback_at, "death before feedback");
    });
}
