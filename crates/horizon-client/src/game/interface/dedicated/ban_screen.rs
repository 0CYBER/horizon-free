//! The mods' say over the screen a banned player is refused with (`player_login_refused`). The
//! ban check runs on the login connection's thread, which has no game to run a hook in, so it
//! queues the refusal here and waits; the game thread answers each tick. With no mod listening
//! the check costs one atomic load and vanilla's text goes out as before.
use horizon_core::nbt::Tag;
use horizon_server_files::user_lists::{BanEntry, NameAndId};
use std::{
    net::IpAddr,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

/// How long a refused connection waits for the mods before it gets vanilla's text.
pub(in crate::game) const WAIT: Duration = Duration::from_secs(5);

/// The ban a login met.
#[derive(Clone, Debug)]
pub(in crate::game) enum Ban {
    Player(BanEntry<NameAndId>),
    Ip(BanEntry<String>),
}

/// One refusal the mods are asked about.
pub(in crate::game) struct Ask {
    id: u64,
    pub uuid: u128,
    pub name: String,
    pub address: IpAddr,
    pub ban: Ban,
    reply: mpsc::SyncSender<Option<Tag>>,
}

impl Ask {
    /// Hand the mods' text (None: vanilla's) to the waiting connection.
    pub fn answer(self, text: Option<Tag>) {
        let _ = self.reply.send(text);
    }
}

#[derive(Default)]
pub(in crate::game) struct Gate {
    listened: AtomicBool,
    next: AtomicU64,
    queue: Mutex<Vec<Ask>>,
}

impl Gate {
    pub const fn new() -> Self {
        Self {
            listened: AtomicBool::new(false),
            next: AtomicU64::new(0),
            queue: Mutex::new(Vec::new()),
        }
    }

    /// Whether an enabled mod hears the hook; the game sets it each tick.
    pub fn set_listened(&self, on: bool) {
        self.listened.store(on, Ordering::Relaxed);
    }

    /// The refusals waiting for the game thread, oldest first.
    pub fn take(&self) -> Vec<Ask> {
        std::mem::take(&mut *self.queue.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// The text a login refused for `ban` goes out with: a mod's, else `vanilla`. A connection
    /// the game thread hasn't answered within `wait` gets `vanilla`.
    pub fn text(
        &self,
        user: &NameAndId,
        address: IpAddr,
        ban: Ban,
        vanilla: Tag,
        wait: Duration,
    ) -> Tag {
        if !self.listened.load(Ordering::Relaxed) {
            return vanilla;
        }
        let (reply, answer) = mpsc::sync_channel(1);
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Ask {
                id,
                uuid: user.id,
                name: user.name.clone(),
                address,
                ban,
                reply,
            });
        match answer.recv_timeout(wait) {
            Ok(text) => text.unwrap_or(vanilla),
            Err(_) => {
                // Nobody will answer a connection that is gone: do not leave it queued.
                self.queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|ask| ask.id != id);
                vanilla
            }
        }
    }
}

/// The server's one gate: the login check (a connection thread) and the game thread share it.
pub(in crate::game) static BAN_SCREEN: Gate = Gate::new();

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn nbt(text: &str) -> Tag {
        Tag::String(text.into())
    }

    fn steve() -> NameAndId {
        NameAndId {
            id: 7,
            name: "Steve".into(),
        }
    }

    fn ban() -> Ban {
        Ban::Player(BanEntry::new(steve(), Some("Op".into()), None, None))
    }

    /// The game thread sees who was refused and its text is what the connection sends.
    #[test]
    fn a_listening_mod_replaces_the_text_and_silence_keeps_vanilla() {
        let gate = Arc::new(Gate::new());
        gate.set_listened(true);
        let game = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                let mut answered = 0;
                while answered < 2 {
                    for ask in gate.take() {
                        assert_eq!((ask.uuid, ask.name.as_str()), (7, "Steve"));
                        let text = (answered == 0).then(|| nbt("Banned: #12"));
                        ask.answer(text);
                        answered += 1;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
        };
        let ip: IpAddr = "203.0.113.9".parse().unwrap();
        let first = gate.text(&steve(), ip, ban(), nbt("vanilla"), WAIT);
        let second = gate.text(&steve(), ip, ban(), nbt("vanilla"), WAIT);
        game.join().unwrap();
        assert_eq!(first, nbt("Banned: #12"));
        assert_eq!(second, nbt("vanilla"));
    }

    /// With no mod listening nothing is queued; with no answer in time vanilla's text goes out
    /// and the question is taken back.
    #[test]
    fn vanilla_without_a_listener_or_an_answer() {
        let gate = Gate::new();
        let ip: IpAddr = "203.0.113.9".parse().unwrap();
        assert_eq!(
            gate.text(&steve(), ip, ban(), nbt("vanilla"), WAIT),
            nbt("vanilla")
        );
        assert!(gate.take().is_empty());
        gate.set_listened(true);
        let late = gate.text(
            &steve(),
            ip,
            ban(),
            nbt("vanilla"),
            Duration::from_millis(20),
        );
        assert_eq!(late, nbt("vanilla"));
        assert!(gate.take().is_empty());
    }
}
