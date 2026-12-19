//! Planned restarts. Every resident region shares the same countdown and reconnect grants.
use super::{data::component_nbt, guest::Guest, hub::Hub};
use crate::{lang, text::Text};
use horizon_protocol::packets::play::{self, Clientbound as C};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

const WARNINGS: [u64; 8] = [60, 30, 10, 5, 4, 3, 2, 1];
const RETURN_WINDOW: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(super) struct Restart {
    marker: PathBuf,
    countdown: Option<Countdown>,
    returning: HashMap<u128, Option<Arc<Grace>>>,
    accept_until: Option<Instant>,
}

struct Countdown {
    deadline: Instant,
    next: usize,
    reason: String,
}

#[derive(Debug)]
pub(super) struct Grace {
    idle_until: Instant,
    acted: OnceLock<Instant>,
}

impl Grace {
    fn active(&self, now: Instant) -> bool {
        now < self.acted.get().copied().unwrap_or(self.idle_until)
    }
}

impl Guest {
    /// Damage alone sees the grace period. Loading state, abilities and inputs stay real.
    pub fn restart_protected(&self) -> bool {
        self.restart_grace
            .as_ref()
            .is_some_and(|grace| grace.active(Instant::now()))
    }

    pub(super) fn restart_action(&self, now: Instant) {
        if let Some(grace) = &self.restart_grace
            && now < grace.idle_until
        {
            // A second packet, another region or another login cannot restart this clock.
            grace
                .acted
                .get_or_init(|| (now + Duration::from_secs(1)).min(grace.idle_until));
        }
    }
}

impl Restart {
    fn load(&mut self, world: &Path) -> io::Result<()> {
        self.marker = world.join("horizon-restart-players");
        let file = match std::fs::File::open(&self.marker) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let age = file
            .metadata()?
            .modified()?
            .elapsed()
            .unwrap_or(Duration::MAX);
        let players = io::read_to_string(file)?;
        // Consume once, even when the previous boot failed or the marker has expired.
        std::fs::remove_file(&self.marker)?;
        if age <= Duration::from_secs(180) {
            self.returning = players
                .lines()
                .filter_map(|s| Some((s.parse().ok()?, None)))
                .collect();
        }
        Ok(())
    }

    pub(super) fn grant(&mut self, uuid: u128, now: Instant) -> Option<Arc<Grace>> {
        let slot = self.returning.get_mut(&uuid)?;
        if slot.is_none() && now >= self.accept_until? {
            return None;
        }
        let grant = slot.get_or_insert_with(|| {
            Arc::new(Grace {
                idle_until: now + IDLE,
                acted: OnceLock::new(),
            })
        });
        grant.active(now).then(|| grant.clone())
    }
}

impl Hub {
    pub fn load_restart_players(&self, world: &Path) -> io::Result<()> {
        self.lan.shared.restart.lock().unwrap().load(world)
    }

    pub fn start_restart_window(&self) {
        self.lan.shared.restart.lock().unwrap().accept_until = Some(Instant::now() + RETURN_WINDOW);
    }

    pub fn cancel_restart(&self) {
        self.lan.shared.restart.lock().unwrap().countdown = None;
    }

    pub fn schedule_restart(&self, reason: &str) -> Text {
        let mut state = self.lan.shared.restart.lock().unwrap();
        if state.countdown.is_some() {
            return Text::translate_with_fallback(
                "horizon.commands.restart.pending",
                &lang::get("horizon.commands.restart.pending"),
                &[],
            );
        }
        state.countdown = Some(Countdown {
            deadline: Instant::now() + Duration::from_secs(60),
            next: 0,
            reason: reason.split_whitespace().collect::<Vec<_>>().join(" "),
        });
        Text::translate_with_fallback(
            "horizon.commands.restart.scheduled",
            &lang::get("horizon.commands.restart.scheduled"),
            &[],
        )
    }

    /// The dedicated tick loop is the sole consumer, including while paused or empty.
    pub fn restart_due(&self, now: Instant) -> io::Result<bool> {
        let mut state = self.lan.shared.restart.lock().unwrap();
        let Some(countdown) = &mut state.countdown else {
            return Ok(false);
        };
        if now >= countdown.deadline {
            let path = state.marker.clone();
            drop(state);
            let mut players = String::new();
            for entry in self.lan.shared.roster_others(|_| false) {
                use std::fmt::Write;
                writeln!(players, "{}", entry.uuid).unwrap();
            }
            let result = horizon_server_files::private_file::write_private(&path, players);
            self.cancel_restart();
            result?;
            return Ok(true);
        }
        // Skip stale warnings after a stalled tick instead of playing several at once.
        let left = countdown.deadline.duration_since(now);
        let mut notice = None;
        while let Some(&seconds) = WARNINGS.get(countdown.next) {
            if left > Duration::from_secs(seconds) {
                break;
            }
            countdown.next += 1;
            notice = Some(seconds);
        }
        if let Some(seconds) = notice {
            let reason = std::mem::take(&mut countdown.reason);
            drop(state);
            let remaining = left.as_secs() + u64::from(left.subsec_nanos() != 0);
            self.restart_notice(remaining, &reason, seconds >= 10);
        }
        Ok(false)
    }

    fn restart_notice(&self, seconds: u64, reason: &str, chat: bool) {
        let line = match seconds {
            60 if !reason.is_empty() => lang::tr("horizon.commands.restart.reason", &[&reason]),
            60 => lang::get("horizon.commands.restart.scheduled"),
            1 => lang::get("horizon.commands.restart.last"),
            _ => lang::tr("horizon.commands.restart.seconds", &[&seconds]),
        };
        log::info!("{line}");
        let text = Text::colored(line, if seconds <= 10 { 0xff5555 } else { 0xffcc55 }).bold();
        let content = component_nbt(&text.component());
        if chat {
            self.system_message(content.clone());
            self.broadcast_tab(&C::SetActionBarText(play::Text { text: content }));
            return;
        }
        self.broadcast_tab(&C::SetTitlesAnimation(play::TitlesAnimation {
            fade_in: 0,
            stay: 18,
            fade_out: 2,
        }));
        self.broadcast_tab(&C::SetTitleText(play::Text { text: content }));
        for entry in self.lan.shared.roster_others(|_| false) {
            entry.sender.send(
                C::SoundEntity(play::SoundEntity {
                    sound: (-1, Some(("minecraft:block.note_block.pling".into(), None))),
                    source: 0,
                    id: entry.entity_id as i32,
                    volume: 0.6,
                    pitch: if seconds == 1 { 1.5 } else { 1.0 },
                    seed: self.next_sound_seed(),
                })
                .encode(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::{Out, hub::tests::hub_with_a_guest};

    #[test]
    fn countdown_survives_duplicate_requests_and_reaches_regional_players() {
        lang::scoped(lang::Language::load(&[], "en_us"), check_countdown);
    }

    fn check_countdown() {
        let world = tempfile::tempdir().unwrap();
        let (mut hub, rx) = hub_with_a_guest();
        hub.publish_roster();
        hub.guests.remove(0);
        hub.load_restart_players(world.path()).unwrap();
        let _ = hub.schedule_restart("to fix mob targeting");
        let start = Instant::now();
        for second in 0..60 {
            if second == 42 {
                let _ = hub.schedule_restart("");
            }
            assert!(
                !hub.restart_due(start + Duration::from_secs(second))
                    .unwrap()
            );
            let mut notices = Vec::new();
            for out in rx.try_iter() {
                let Out::Packet(body) = out else { continue };
                let mut reader = horizon_protocol::buf::Reader::new(&body);
                let id = reader.varint().unwrap();
                match C::decode(id, reader.rest()).unwrap() {
                    C::SystemChat(_) => {
                        let reason = b"to fix mob targeting";
                        assert_eq!(
                            body.windows(reason.len()).any(|s| s == reason),
                            second == 0,
                            "{:?}",
                            String::from_utf8_lossy(&body)
                        );
                        notices.push("chat");
                    }
                    C::SetActionBarText(_) => notices.push("bar"),
                    C::SetTitleText(_) => notices.push("title"),
                    C::SoundEntity(_) => notices.push("sound"),
                    _ => {}
                }
            }
            match second {
                0 | 30 | 50 => assert_eq!(notices, ["chat", "bar"]),
                55..=59 => assert_eq!(notices, ["title", "sound"]),
                _ => assert!(notices.is_empty()),
            }
        }
        let end = start + Duration::from_secs(60);
        assert!(hub.restart_due(end).unwrap());
        assert!(!hub.restart_due(end).unwrap());
        let mut next = Restart::default();
        next.load(world.path()).unwrap();
        next.accept_until = Some(end + RETURN_WINDOW);
        assert!(next.grant(1, end).is_some());
        assert!(next.grant(2, end).is_none());
        let mut later = Restart::default();
        later.load(world.path()).unwrap();
        later.accept_until = Some(end + RETURN_WINDOW);
        assert!(later.grant(1, end).is_none());
    }

    #[test]
    fn delayed_poll_keeps_the_deadline_and_skips_stale_warnings() {
        lang::scoped(lang::Language::load(&[], "en_us"), || {
            let world = tempfile::tempdir().unwrap();
            let (hub, rx) = hub_with_a_guest();
            hub.load_restart_players(world.path()).unwrap();
            let _ = hub.schedule_restart("");
            let start = Instant::now();
            assert!(!hub.restart_due(start + Duration::from_secs(52)).unwrap());
            let expected = b"Restart in 8 seconds";
            assert!(rx.try_iter().any(|out| matches!(out, Out::Packet(body) if body.windows(expected.len()).any(|s| s == expected))));
            assert!(hub.restart_due(start + Duration::from_secs(60)).unwrap());
        });
    }

    #[test]
    fn late_return_keeps_the_same_deadline_after_admissions_close() {
        let (mut hub, _rx) = hub_with_a_guest();
        let end = Instant::now() + RETURN_WINDOW;
        let mut state = Restart {
            returning: HashMap::from([(1, None)]),
            accept_until: Some(end),
            ..Default::default()
        };
        let joined = end - Duration::from_secs(1);
        hub.guests
            .update(0, |g| g.restart_grace = state.grant(g.uuid, joined));
        assert!(state.grant(1, end).is_some());
        hub.guests[0].restart_action(joined + Duration::from_millis(14500));
        assert!(state.grant(1, joined + Duration::from_secs(15)).is_none());
    }

    #[test]
    fn first_action_keeps_one_second_and_reconnecting_cannot_renew_it() {
        let (mut hub, _rx) = hub_with_a_guest();
        let now = Instant::now();
        let mut state = Restart {
            returning: HashMap::from([(1, None), (2, None), (3, None)]),
            accept_until: Some(now + Duration::from_secs(60)),
            ..Default::default()
        };
        hub.guests
            .update(0, |g| g.restart_grace = state.grant(g.uuid, now));
        let guest = &hub.guests[0];
        let first = now + Duration::from_secs(4);
        guest.restart_action(first);
        guest.restart_action(first + Duration::from_millis(900));
        assert!(state.grant(1, first + Duration::from_millis(999)).is_some());
        assert!(state.grant(1, first + Duration::from_secs(1)).is_none());
        assert!(state.grant(2, now).is_some());
        assert!(state.grant(2, now + Duration::from_secs(15)).is_none());
        assert!(state.grant(3, now + Duration::from_secs(60)).is_none());
    }
}
