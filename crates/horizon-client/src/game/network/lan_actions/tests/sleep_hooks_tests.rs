//! Mod API tests for `sleepers_needed` and `sleep_status_announce`.

use crate::game::Game;
use crate::game::chat::OVERWORLD_CLOCK;
use crate::game::native_guest_turn_tests::with_guests;
use crate::game::native_sound_refs::tests::packets;
use horizon_client::gamerules::Value as RuleValue;
use horizon_client::lan::PlayerSender;
use horizon_client::text::Text;
use horizon_gameplay::commands::time::TimeHost;
use horizon_protocol::packets::play::Clientbound;
use mod_api::{Hooks, ModEntry, SleepStatusAnnounceEvent, SleepersNeededEvent};
use mod_platform::testing::with_mods;
use std::sync::{Arc, Mutex, atomic::AtomicUsize, mpsc};

fn set_guest_bed(game: &mut Game<'_>, conn: u32, in_bed: bool, sleep_timer: u32) {
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(conn, |g| {
            g.bed = in_bed.then_some([5, 64, 5]);
            g.sleeping = in_bed;
            g.sleep_timer = sleep_timer;
        })
        .unwrap();
}

fn attach_receivers(game: &mut Game<'_>) -> Vec<mpsc::Receiver<horizon_client::lan::Out>> {
    let mut receivers = Vec::new();
    for conn in [12, 13] {
        let (tx, rx) = mpsc::channel();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(conn, |g| {
                g.sender = PlayerSender::new(tx, Arc::new(AtomicUsize::new(0)));
            })
            .unwrap();
        receivers.push(rx);
    }
    receivers
}

fn overlay_packets(rx: &mpsc::Receiver<horizon_client::lan::Out>) -> Vec<String> {
    packets(rx)
        .into_iter()
        .filter_map(|p| match p {
            Clientbound::SystemChat(chat) if chat.overlay => Some(format!("{:?}", chat.content)),
            _ => None,
        })
        .collect()
}

/// Lowering `sleepers_needed` to 1 with 2 active players lets 1 deep sleeper
/// skip the night and turns the announcement into "Sleeping through this night".
/// Values below 1 clamp to 1 (nobody in bed never skips) and `percentage > 100`
/// neither asks the hook nor skips/announces.
#[test]
#[ignore = "daily"]
fn sleepers_needed_lowers_threshold_and_preserves_bounds() {
    type Seen = (String, i32, i64, i64);

    struct SetNeeded {
        target: i64,
        seen: Arc<Mutex<Vec<Seen>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for SetNeeded {
        fn sleepers_needed(&self, _: &dyn mod_api::Host, event: &mut SleepersNeededEvent<'_>) {
            self.seen.lock().unwrap().push((
                event.dimension.to_owned(),
                event.percentage,
                event.active,
                event.needed,
            ));
            event.needed = self.target;
        }
    }

    with_guests(|game| {
        // 2 active guests (12 and 13) in the Overworld at 100%; only guest 12 sleeps.
        set_guest_bed(game, 12, true, 100);
        set_guest_bed(game, 13, false, 0);
        assert_eq!(game.sleep_counts(), (2, 1, 1));
        assert!(!game.enough_slept(), "vanilla needs both at 100%");

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "one_sleeper",
            Box::new(SetNeeded {
                target: 1,
                seen: Arc::clone(&seen),
            }),
        )]
        .into();

        with_mods(mods, || {
            assert!(game.enough_slept(), "mod lowered needed count to 1");
            assert_eq!(
                seen.lock().unwrap().as_slice(),
                &[("minecraft:overworld".to_owned(), 100, 2, 2)]
            );

            // Announcement also uses the lowered count ("Sleeping through this night").
            game.sleep_seen = (0, 0);
            game.titles.overlay = None;
            game.announce_sleep_status();
            let expected = Text::translate("sleep.skipping_night", &[]).plain();
            assert_eq!(
                game.titles.overlay.as_ref().map(Text::plain).as_deref(),
                Some(expected.as_str())
            );

            // Tick skips nighttime to morning and wakes guest 12.
            game.set_command_clock_time(OVERWORLD_CLOCK, 13_000);
            game.tick_sleep();
            assert_eq!(game.clock_time(OVERWORLD_CLOCK), 24_000);
            let g12 = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .find(|g| g.conn == 12)
                .unwrap();
            assert_eq!(g12.bed, None, "sleeper woken after night skip");
        });

        // With nobody in bed, a mod returning 0 clamps to 1 and does not skip.
        set_guest_bed(game, 12, false, 0);
        let zero_seen = Arc::new(Mutex::new(Vec::new()));
        let zero_mods: mod_api::Mods = vec![ModEntry::new(
            "zero_sleeper",
            Box::new(SetNeeded {
                target: 0,
                seen: Arc::clone(&zero_seen),
            }),
        )]
        .into();
        with_mods(zero_mods, || {
            assert_eq!(game.sleepers_needed(2), 1);
            assert!(!game.enough_slept(), "0 sleepers must never skip");
        });

        // percentage > 100 disables both skipping and announcements without calling the hook.
        assert!(
            game.ui
                .rules
                .set("players_sleeping_percentage", RuleValue::Int(101))
        );
        set_guest_bed(game, 12, true, 100);
        let over_seen = Arc::new(Mutex::new(Vec::new()));
        let over_mods: mod_api::Mods = vec![ModEntry::new(
            "over_hundred",
            Box::new(SetNeeded {
                target: 1,
                seen: Arc::clone(&over_seen),
            }),
        )]
        .into();
        with_mods(over_mods, || {
            assert!(!game.enough_slept(), ">100% disables night skip");
            game.sleep_seen = (0, 0);
            game.titles.overlay = None;
            game.announce_sleep_status();
            assert_eq!(game.titles.overlay, None, ">100% disables announcements");
            assert!(
                over_seen.lock().unwrap().is_empty(),
                "hook is not asked when percentage > 100"
            );
        });
    });
}

/// `sleep_status_announce` can suppress the action-bar overlay for all players
/// or replace its text for both guests and the host.
#[test]
#[ignore = "daily"]
fn sleep_status_announce_can_suppress_or_replace_overlay() {
    type Seen = (String, i64, i64, i32, i64, bool);

    struct Suppress(Arc<Mutex<Vec<Seen>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Suppress {
        fn sleep_status_announce(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut SleepStatusAnnounceEvent<'_>,
        ) -> mod_api::Flow {
            self.0.lock().unwrap().push((
                event.dimension.to_owned(),
                event.sleeping,
                event.active,
                event.percentage,
                event.needed,
                event.skipping,
            ));
            mod_api::Flow::Cancel
        }
    }

    struct Replace;
    #[mod_api::__subscriptions]
    impl Hooks for Replace {
        fn sleep_status_announce(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut SleepStatusAnnounceEvent<'_>,
        ) -> mod_api::Flow {
            *event.line = mod_api::text::Text::literal("Custom nap");
            mod_api::Flow::Continue
        }
    }

    with_guests(|game| {
        let receivers = attach_receivers(game);
        set_guest_bed(game, 12, true, 0);
        set_guest_bed(game, 13, false, 0);

        // Suppressing listener blocks both host overlay and guest packets.
        let seen = Arc::new(Mutex::new(Vec::new()));
        let cancel_mods: mod_api::Mods = vec![ModEntry::new(
            "suppress",
            Box::new(Suppress(Arc::clone(&seen))),
        )]
        .into();
        with_mods(cancel_mods, || {
            game.sleep_seen = (0, 0);
            game.titles.overlay = None;
            game.announce_sleep_status();
            assert_eq!(game.titles.overlay, None);
            assert!(overlay_packets(&receivers[0]).is_empty());
            assert!(overlay_packets(&receivers[1]).is_empty());
        });
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            &[("minecraft:overworld".to_owned(), 1, 2, 100, 2, false)]
        );

        // Replacing listener delivers the custom line to both host and guests.
        let replace_mods: mod_api::Mods = vec![ModEntry::new("replace", Box::new(Replace))].into();
        with_mods(replace_mods, || {
            game.sleep_seen = (0, 0);
            game.titles.overlay = None;
            game.announce_sleep_status();
            assert_eq!(
                game.titles.overlay.as_ref().map(Text::plain).as_deref(),
                Some("Custom nap")
            );
            for rx in &receivers {
                let sent = overlay_packets(rx);
                assert_eq!(sent.len(), 1);
                assert!(sent[0].contains("Custom nap"), "got {:?}", sent[0]);
            }
        });
    });
}
