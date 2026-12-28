//! The session join for a server up to 26.3, made while its connection opens. Its hash covers only
//! the secret the client picks and the server's public key, which stays the same until the server
//! restarts. So with the key kept from the last login ([`super::server_version::take_key`]) the join
//! needs nothing from this connection. From 26.4 the hash also covers a salt made for each login.

use crate::auth::{AuthSession, JoinError};
use horizon_protocol::crypto::{generate_secret, server_hash};
use std::{
    sync::{Mutex, mpsc},
    thread::JoinHandle,
};

/// The last early join's thread, until [`settle`] waits for it.
static LAST: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

pub(super) struct EarlyJoin {
    pub(super) key: Vec<u8>,
    secret: [u8; 16],
    joined: mpsc::Receiver<Result<(), JoinError>>,
}

impl EarlyJoin {
    /// Join the server whose key was `key`.
    pub(super) fn start(key: Vec<u8>, account: &AuthSession) -> Option<Self> {
        let account = account.clone();
        Self::start_with(key, move |hash| crate::auth::join_server(&account, hash))
    }

    fn start_with(
        key: Vec<u8>,
        join: impl FnOnce(&str) -> Result<(), JoinError> + Send + 'static,
    ) -> Option<Self> {
        let secret = generate_secret().ok()?;
        let hash = server_hash("", &secret, &key);
        let (send, joined) = mpsc::channel();
        let mut last = LAST.lock().unwrap();
        let before = last.take();
        *last = std::thread::Builder::new()
            .name("horizon-early-join".into())
            .spawn(move || {
                if let Some(before) = before {
                    let _ = before.join();
                }
                let _ = send.send(join(&hash));
            })
            .ok();
        Some(Self {
            key,
            secret,
            joined,
        })
    }

    /// The secret the account joined with, when the server's hello is the one expected. `None`: join
    /// as usual, which also reports what went wrong.
    pub(super) fn finish(self, server_id: &str, key: &[u8]) -> Option<[u8; 16]> {
        if !server_id.is_empty() || self.key != key {
            return None;
        }
        self.joined.recv().ok()?.ok()?;
        Some(self.secret)
    }
}

/// Wait for an early join that was not used, so it cannot reach the session service after, and
/// replace, the join about to be made.
pub(super) fn settle() {
    // Held while waiting: a second login that settles meanwhile waits too.
    let mut last = LAST.lock().unwrap();
    if let Some(last) = last.take() {
        let _ = last.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_join_is_used_only_for_the_key_it_was_made_for() {
        let (send, hashes) = mpsc::channel();
        let start = |result: Result<(), JoinError>| {
            let send = send.clone();
            EarlyJoin::start_with(vec![1, 2, 3], move |hash| {
                std::thread::sleep(Duration::from_millis(50));
                send.send(hash.to_owned()).unwrap();
                result
            })
            .unwrap()
        };
        let secret = start(Ok(())).finish("", &[1, 2, 3]).unwrap();
        assert_eq!(
            hashes.try_recv().unwrap(),
            server_hash("", &secret, &[1, 2, 3])
        );

        // The server restarted with another key: the unused join is over before the next one.
        assert_eq!(start(Ok(())).finish("", &[4]), None);
        settle();
        assert!(hashes.try_recv().is_ok());

        let refused = start(Err(JoinError::Unavailable));
        assert_eq!(refused.finish("", &[1, 2, 3]), None);
    }
}
