//! #20803: each level has its own `SleepStatus` (`ServerLevel.sleepStatus`), over
//! `ServerLevel.players` only.

use crate::game::native_guest_turn_tests::with_guests;
use crate::game::native_sound_refs::tests::packets;
use horizon_client::lan::PlayerSender;
use horizon_protocol::packets::play::Clientbound;
use std::sync::{Arc, atomic::AtomicUsize, mpsc};

/// A guest's overlay (action bar) messages since the last call.
fn overlays(rx: &mpsc::Receiver<horizon_client::lan::Out>) -> usize {
    packets(rx)
        .into_iter()
        .filter(|p| matches!(p, Clientbound::SystemChat(chat) if chat.overlay))
        .count()
}

/// A player in the Overworld sleeps while another is in the Nether, in bed
/// too: the Overworld counts only its own player, so its night is skipped,
/// only its player is told, and only its player is woken.
#[test]
#[ignore = "daily"]
fn a_player_in_another_level_neither_counts_hears_nor_wakes() {
    with_guests(|game| {
        let mut receivers = Vec::new();
        for conn in [12, 13] {
            let (tx, rx) = mpsc::channel();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(conn, |g| {
                    g.sender = PlayerSender::new(tx, Arc::new(AtomicUsize::new(0)));
                    g.dimension = if conn == 12 {
                        "minecraft:overworld"
                    } else {
                        "minecraft:the_nether"
                    }
                    .to_owned();
                    g.bed = Some([5, 64, 5]);
                    g.sleeping = true;
                    g.sleep_timer = 100;
                })
                .unwrap();
            receivers.push(rx);
        }
        assert_eq!(game.dim.id(), "minecraft:overworld");

        // SleepStatus.update over the Overworld's players: one active, asleep 100 ticks.
        assert_eq!(game.sleep_counts(), (1, 1, 1));
        assert!(game.enough_slept());

        // announceSleepStatus: to this level's players only.
        game.announce_sleep_status();
        assert_eq!(overlays(&receivers[0]), 1, "the Overworld's sleeper");
        assert_eq!(overlays(&receivers[1]), 0, "the player in the Nether");

        // wakeUpAllPlayers: this level's players only.
        game.wake_guests();
        let guests = &game.lan.as_ref().unwrap().hub.guests;
        let bed = |uuid: u128| guests.iter().find(|g| g.uuid == uuid).unwrap().bed;
        assert_eq!(bed(12), None, "woken in the Overworld");
        assert_eq!(bed(13), Some([5, 64, 5]), "still asleep in the Nether");
    });
}

/// A fake player's UUID may name a record in another level too: the wake
/// finds the level's own sleeper again by connection, not that record.
#[test]
#[ignore = "daily"]
fn a_record_sharing_the_uuid_in_another_level_is_not_woken_instead() {
    with_guests(|game| {
        for conn in [12, 13] {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(conn, |g| {
                    // The Nether's record comes first in the list.
                    g.dimension = if conn == 12 {
                        "minecraft:the_nether"
                    } else {
                        "minecraft:overworld"
                    }
                    .to_owned();
                    g.uuid = 12;
                    g.bed = Some([5, 64, 5]);
                    g.sleeping = true;
                    g.sleep_timer = 100;
                })
                .unwrap();
        }
        assert_eq!(game.dim.id(), "minecraft:overworld");

        game.wake_guests();
        let guests = &game.lan.as_ref().unwrap().hub.guests;
        let bed = |conn: u32| guests.iter().find(|g| g.conn == conn).unwrap().bed;
        assert_eq!(bed(13), None, "woken in the Overworld");
        assert_eq!(bed(12), Some([5, 64, 5]), "still asleep in the Nether");
    });
}
