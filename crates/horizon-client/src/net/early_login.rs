//! The login of a launch that joins a server at once (`--server`), done while the game's
//! resources load. Everything up to the end of the login needs only the account and the
//! address; the configuration phase needs the loaded game, so [`super::run`] takes the logged-in
//! connection from here and goes on with it. Vanilla starts connecting once it has loaded.

use super::{
    Event, FRIEND, LoginAttempt, Reached, Reason, SharedCounters, event_channel, ingress,
    login_once,
};
use crate::auth::AuthSession;
use horizon_protocol::{adapter::ServerVersion, text::Language};
use std::{
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};

/// How long a finished login waits for the game. A server asks for a keep-alive 15 seconds into
/// the configuration phase, and nothing answers it here: past this the connection is closed, and
/// the game logs in again.
const HELD_FOR: Duration = Duration::from_secs(10);
/// How often the game's network thread passes on the login's status and looks for a cancel.
const POLL: Duration = Duration::from_millis(20);

/// A login's outcome, and the release it was a guess for (`login_once`'s `guess`).
pub(super) type Finished = (Result<LoginAttempt, Reason>, Option<Option<ServerVersion>>);

enum State {
    Running,
    Done(Box<Finished>),
    /// Taken, or closed after [`HELD_FOR`].
    Gone,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    cancelled: AtomicBool,
    reached: AtomicU8,
    counters: SharedCounters,
}

impl Shared {
    fn new() -> Self {
        Self {
            state: Mutex::new(State::Running),
            changed: Condvar::new(),
            cancelled: AtomicBool::new(false),
            reached: AtomicU8::new(Reached::Connecting as u8),
            counters: Mutex::new(None),
        }
    }
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Publishes the outcome and holds it until it is taken, cancelled or `held_for` has passed.
    /// A rate limit has no connection to close, and stays: the game still has to wait it out.
    fn finish(&self, finished: Finished, held_for: Duration) {
        let rate_limited = matches!(finished.0, Ok(LoginAttempt::RateLimited(_)));
        let mut state = self.state();
        *state = State::Done(Box::new(finished));
        self.changed.notify_all();
        if rate_limited {
            return;
        }
        let (mut state, _) = self
            .changed
            .wait_timeout_while(state, held_for, |state| {
                matches!(state, State::Done(_)) && !self.cancelled.load(Ordering::Acquire)
            })
            .unwrap_or_else(PoisonError::into_inner);
        *state = State::Gone;
    }
}

pub(super) struct EarlyLogin {
    address: String,
    uuid: u128,
    shared: Arc<Shared>,
    events: ingress::Consumer<Event>,
}

/// The login under way, until a connection takes it.
static EARLY: Mutex<Option<EarlyLogin>> = Mutex::new(None);

fn slot() -> std::sync::MutexGuard<'static, Option<EarlyLogin>> {
    EARLY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Start logging `auth` in to `address` in the background. The next connection there with that
/// account takes the login over; [`cancel`] ends it. `language` gives the player's language, for
/// the reason a login fails with. An invite code is left to the game, whose tunnel it needs.
pub fn start(
    address: &str,
    auth: Arc<AuthSession>,
    language: impl FnOnce() -> Language + Send + 'static,
) {
    // Subscriptions are frozen before the loading window opens. When a mod can veto
    // this join, wait for the client host instead of opening a socket speculatively.
    if !address.starts_with(FRIEND)
        && !mod_api::__private::listened(mod_api::HookId::ClientConnectPre)
    {
        *slot() = EarlyLogin::start(address, auth, language, HELD_FOR);
    }
}

/// [`EarlyLogin::start`], held for `held_for`.
#[cfg(test)]
pub(super) fn start_held(address: &str, auth: Arc<AuthSession>, held_for: Duration) -> EarlyLogin {
    EarlyLogin::start(address, auth, Language::new, held_for).unwrap()
}

/// End the login [`start`] began, if no connection took it.
pub fn cancel() {
    drop(slot().take());
}

/// The login under way for `address` as `auth`.
pub(super) fn take(address: &str, auth: Option<&AuthSession>) -> Option<EarlyLogin> {
    slot().take_if(|early| early.address == address && auth.is_some_and(|a| a.uuid == early.uuid))
}

impl EarlyLogin {
    fn start(
        address: &str,
        auth: Arc<AuthSession>,
        language: impl FnOnce() -> Language + Send + 'static,
        held_for: Duration,
    ) -> Option<Self> {
        let (send, events) = event_channel();
        let shared = Arc::new(Shared::new());
        let early = Self {
            address: address.to_owned(),
            uuid: auth.uuid,
            shared: shared.clone(),
            events,
        };
        let address = address.to_owned();
        std::thread::Builder::new()
            .name("horizon-early-login".into())
            .spawn(move || {
                let _step = crate::spans::startup::quiet_step("net.early_login");
                let mut guess = None;
                let result = login_once(
                    None,
                    &address,
                    &auth.name,
                    Some(&auth),
                    &language(),
                    &send,
                    &shared.counters,
                    &Default::default(),
                    false,
                    false,
                    &shared.reached,
                    &shared.cancelled,
                    &mut 0,
                    None,
                    &mut guess,
                );
                drop(_step);
                shared.finish((result, guess), held_for);
            })
            .inspect_err(|e| log::warn!("Horizon: no early login: {e}"))
            .ok()?;
        Some(early)
    }

    /// The login's outcome, as if the caller had made it: waits for it, passing its status on.
    /// `None` when the caller has to log in itself: the login ended unusable or was `cancelled`.
    pub(super) fn wait(
        self,
        send: &ingress::Producer<Event>,
        counters: &SharedCounters,
        reached: &AtomicU8,
        cancelled: &AtomicBool,
    ) -> Option<Finished> {
        let mut state = self.shared.state();
        loop {
            for receipt in self.events.take_turn() {
                let _ = send.send(receipt.into_parts().0);
            }
            reached.store(
                self.shared.reached.load(Ordering::Acquire),
                Ordering::Release,
            );
            if cancelled.load(Ordering::Acquire) {
                return None;
            }
            match std::mem::replace(&mut *state, State::Gone) {
                State::Done(finished) => {
                    self.shared.changed.notify_all();
                    *counters.lock().unwrap() = self.shared.counters.lock().unwrap().take();
                    return Some(*finished);
                }
                State::Gone => {
                    reached.store(Reached::Connecting as u8, Ordering::Release);
                    return None;
                }
                State::Running => *state = State::Running,
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl Drop for EarlyLogin {
    fn drop(&mut self) {
        self.shared.cancelled.store(true, Ordering::Release);
        // Under the lock, so the login's thread is not between its check and its wait.
        let _state = self.shared.state();
        self.shared.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::JoinError;

    /// Otherwise a long load would have the game ask again before the wait it was given is over.
    #[test]
    fn a_rate_limit_outlasts_the_hold() {
        let shared = Shared::new();
        let limited = LoginAttempt::RateLimited(JoinError::Unavailable);
        shared.finish((Ok(limited), None), Duration::ZERO);
        assert!(matches!(
            &*shared.state(),
            State::Done(finished) if matches!(finished.0, Ok(LoginAttempt::RateLimited(_)))
        ));
    }
}
