//! Launcher-owned authentication operations. UI and CLI receive only public status.
//! The launcher hands a session file to the game when it starts.
use super::*;
use std::fs::{File, OpenOptions};
use std::sync::MutexGuard;
use std::time::{Duration, Instant};

/// Public progress only; no account credentials or provider response bodies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Queued,
    Keychain,
    Microsoft,
    Xbox,
    Minecraft,
    Ownership,
    Profile,
    Saving,
    SigningOut,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Waiting for account access…",
            Self::Keychain if cfg!(target_os = "macos") => {
                crate::i18n::tr("Reading saved sign-in…")
            }
            Self::Keychain => "Reading keychain…",
            Self::Microsoft => "Renewing Microsoft sign-in…",
            Self::Xbox => "Signing in to Xbox Live…",
            Self::Minecraft => "Getting Minecraft session…",
            Self::Ownership => "Checking Minecraft ownership…",
            Self::Profile => "Loading Minecraft profile…",
            Self::Saving => "Saving sign-in…",
            Self::SigningOut => "Signing out…",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Ready,
    NeedsRefresh,
    SignInRequired,
    Retry,
    OwnershipRequired,
}

/// Safe to show or serialize: contains no credential or secret-store contents.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Status {
    pub state: State,
    pub expires_at: Option<u64>,
    pub message: String,
}

const DAMAGED_SIGN_IN: &str = "Could not read the saved sign-in. Sign in again.";

impl Status {
    pub fn label(&self) -> &'static str {
        match self.state {
            State::Ready => "Ready for online play",
            State::NeedsRefresh => "Needs refresh",
            State::SignInRequired => "Sign in again",
            State::Retry => "Could not check sign-in",
            State::OwnershipRequired => "Minecraft account needs attention",
        }
    }

    /// This status from a process that ends now: a renewed sign-in only it has (`unsaved`,
    /// [`take_unsaved`]) is gone with it, so the account isn't ready.
    pub fn after_this_process(mut self, unsaved: Option<String>) -> Self {
        if let Some(said) = unsaved {
            if self.state == State::Ready {
                self.state = State::Retry;
                self.message = said;
            } else {
                self.message = format!("{}\n{said}", self.message);
            }
        }
        self
    }

    fn failed(message: &str) -> Self {
        Self {
            state: if message == DAMAGED_SIGN_IN {
                State::SignInRequired
            } else {
                State::Retry
            },
            expires_at: None,
            message: message.into(),
        }
    }

    fn from_secrets(secrets: Option<&Secrets>) -> Self {
        let state = match secrets {
            None => State::SignInRequired,
            Some(s) if s.sign_in_required => State::SignInRequired,
            Some(s) if !s.owns => State::OwnershipRequired,
            Some(s) if s.minecraft_expires_at <= now() + RENEW_BEFORE => State::NeedsRefresh,
            Some(_) => State::Ready,
        };
        let mut status = Self {
            state,
            expires_at: secrets.map(|s| s.minecraft_expires_at),
            message: String::new(),
        };
        status.message = match state {
            State::SignInRequired if cfg!(target_os = "macos") && secrets.is_none() => {
                mac_sign_in_again().into()
            }
            State::SignInRequired => "Sign in again in your browser.".into(),
            State::OwnershipRequired => {
                "Check Minecraft: Java Edition ownership and your profile at minecraft.net.".into()
            }
            _ => status.label().into(),
        };
        status
    }
}

/// The process lock of the stores that share one keychain ([`SecretStore::operations`]).
pub(super) fn process_lock() -> &'static Mutex<()> {
    static OPERATIONS: Mutex<()> = Mutex::new(());
    &OPERATIONS
}

pub(super) struct Operation<'a> {
    _process: MutexGuard<'a, ()>,
    _file: Option<File>,
}

/// How long a status read waits behind another account operation (a refresh or a launch check
/// can hold the lock for a network timeout) before it answers "busy" instead.
const STATUS_WAIT: Duration = Duration::from_secs(3);
pub(super) const BUSY: &str = "Another account operation is running. Try again in a moment.";

/// Serialize refresh with sign-in, sign-out and launch, before reading any credential.
/// The file is a lock only: it never contains tokens. Fail closed if locking fails.
pub(super) fn lock(store: &dyn SecretStore) -> Result<Operation<'_>, String> {
    lock_within(store, None)
}

/// [`lock`], giving up with [`BUSY`] after `within` when one is given.
pub(super) fn lock_within(
    store: &dyn SecretStore,
    within: Option<Duration>,
) -> Result<Operation<'_>, String> {
    let deadline = within.map(|d| Instant::now() + d);
    // Waits for `take` to stop answering None (busy), or until the deadline.
    let wait = |take: &mut dyn FnMut() -> Result<Option<()>, String>| loop {
        match take()? {
            Some(()) => return Ok(()),
            None if deadline.is_some_and(|d| Instant::now() >= d) => return Err(BUSY.to_string()),
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let mut process = None;
    match deadline {
        None => process = Some(store.operations().lock().unwrap_or_else(|e| e.into_inner())),
        Some(_) => wait(&mut || match store.operations().try_lock() {
            Ok(guard) => {
                process = Some(guard);
                Ok(Some(()))
            }
            Err(std::sync::TryLockError::WouldBlock) => Ok(None),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                process = Some(poisoned.into_inner());
                Ok(Some(()))
            }
        })?,
    }
    let file = store
        .lock_file()
        .map(|path| {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|_| "Could not create the account lock.")?;
            }
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(path)
                .map_err(|_| "Could not open the account lock.")?;
            let failed = "Could not lock account operations.";
            match deadline {
                None => file.lock().map_err(|_| failed)?,
                Some(_) => wait(&mut || match file.try_lock() {
                    Ok(()) => Ok(Some(())),
                    Err(std::fs::TryLockError::WouldBlock) => Ok(None),
                    Err(std::fs::TryLockError::Error(_)) => Err(failed.into()),
                })?,
            }
            Ok::<_, String>(file)
        })
        .transpose()?;
    Ok(Operation {
        _process: process.expect("taken above"),
        _file: file,
    })
}

fn parse_secret(result: Result<Option<String>, String>) -> Result<Option<Secrets>, String> {
    result
        .map_err(|_| {
            if cfg!(target_os = "macos") {
                crate::i18n::tr("Could not read the secrets file. Check the launcher folder.")
                    .into()
            } else {
                "Could not read the keychain. Unlock it and retry.".to_string()
            }
        })?
        .map(|text| serde_json::from_str(&text).map_err(|_| DAMAGED_SIGN_IN.into()))
        .transpose()
}

fn read(store: &dyn SecretStore, uuid: &str) -> Result<Option<Secrets>, String> {
    parse_secret(store.get(uuid))
}

/// Inspect local expiry and remembered failures without contacting authentication services.
/// Call off the UI thread: unlocking the keychain can require user interaction.
/// Waits at most `STATUS_WAIT` behind another account operation (`account list`, MCP).
pub fn status(store: &dyn SecretStore, uuid: &str) -> Status {
    status_within(store, uuid, &|_| {}, Some(STATUS_WAIT))
}

/// [`status`] for the launcher's own status workers: they run off the UI thread and show
/// "Waiting for account access…" meanwhile, so they wait for the lock instead of answering
/// [`BUSY`], which would show a false "Could not check sign-in" behind another account's renewal.
pub fn status_with_progress(
    store: &dyn SecretStore,
    uuid: &str,
    progress: &dyn Fn(Phase),
) -> Status {
    status_within(store, uuid, progress, None)
}

fn status_within(
    store: &dyn SecretStore,
    uuid: &str,
    progress: &dyn Fn(Phase),
    within: Option<Duration>,
) -> Status {
    let result = (|| {
        progress(Phase::Queued);
        let _operation = lock_within(store, within)?;
        progress(Phase::Keychain);
        Ok::<_, String>(Status::from_secrets(read(store, uuid)?.as_ref()))
    })();
    result.unwrap_or_else(|e| Status::failed(&e))
}

/// [`status`] for several accounts from one snapshot where the store can, under one account
/// operation lock. Results are in the order of `uuids`.
pub fn statuses(store: &dyn SecretStore, uuids: &[String]) -> Vec<Status> {
    statuses_within(store, uuids, &|_, _| {}, Some(STATUS_WAIT))
}

/// [`statuses`] for the launcher's own status worker: it waits for the lock instead of answering
/// [`BUSY`], and reports [`Phase`] per account.
pub fn statuses_with_progress(
    store: &dyn SecretStore,
    uuids: &[String],
    progress: &dyn Fn(&str, Phase),
) -> Vec<Status> {
    statuses_within(store, uuids, progress, None)
}

fn statuses_within(
    store: &dyn SecretStore,
    uuids: &[String],
    progress: &dyn Fn(&str, Phase),
    within: Option<Duration>,
) -> Vec<Status> {
    if uuids.is_empty() {
        return Vec::new();
    }
    let result = (|| {
        for uuid in uuids {
            progress(uuid, Phase::Queued);
        }
        let _operation = lock_within(store, within)?;
        for uuid in uuids {
            progress(uuid, Phase::Keychain);
        }
        let keys: Vec<&str> = uuids.iter().map(String::as_str).collect();
        let found = store.get_many(&keys);
        Ok::<_, String>(
            uuids
                .iter()
                .zip(found)
                .map(|(_, found)| match parse_secret(found) {
                    Ok(secrets) => Status::from_secrets(secrets.as_ref()),
                    Err(e) => Status::failed(&e),
                })
                .collect(),
        )
    })();
    result.unwrap_or_else(|e| uuids.iter().map(|_| Status::failed(&e)).collect())
}

/// Whether a background renewal is due for an account whose last status is `status`, at `now`:
/// a usable sign-in whose token has less than [`RENEW_AHEAD`] left. Play renews only below an
/// hour; renewing earlier, while the launcher waits, keeps the renewal's round trips off Play.
/// A `Retry` with its expiry kept (a transient network failure) is due on the same terms: the
/// periodic check re-inspects it every `RENEW_CHECK_EVERY` (its bound), so a recovered network
/// renews without a wake or an explicit action. A `Retry` with no expiry came from
/// [`Status::failed`] (an unreadable or locked keychain, or the operations lock failing), not
/// from the network; re-inspecting it on the periodic check would re-read the keychain every
/// `RENEW_CHECK_EVERY` and on every wake, repeatedly prompting to unlock it while the launcher
/// sits idle. `SignInRequired` is never due.
pub fn renew_ahead(status: &Status, now: u64) -> bool {
    match status.state {
        State::Ready | State::NeedsRefresh | State::Retry => {
            status.expires_at.is_some_and(|at| at <= now + RENEW_AHEAD)
        }
        State::SignInRequired | State::OwnershipRequired => false,
    }
}

/// The Unix time now, for [`renew_ahead`].
pub fn now_secs() -> u64 {
    now()
}

/// A finished refresh or recheck and whether it saved a changed profile name or skin to
/// accounts.json.
#[derive(Clone, Debug)]
pub struct Refreshed {
    /// Safe to show or serialize, as [`Status`].
    pub status: Status,
    /// The account's saved name or skin changed: the window reloads its account list.
    pub profile_changed: bool,
}

/// Asks the services again whether `who` owns the game (and for its profile), renewing its token
/// only when due: after a Play that started on the kept answer. A "no" is kept, and blocks the
/// next Play.
pub fn recheck_with_progress(who: &str, progress: &dyn Fn(Phase)) -> Result<Status, String> {
    recheck_with_progress_tracked(who, progress).map(|refreshed| refreshed.status)
}

/// [`recheck_with_progress`], also saying whether the profile saved to accounts.json changed.
pub fn recheck_with_progress_tracked(
    who: &str,
    progress: &dyn Fn(Phase),
) -> Result<Refreshed, String> {
    let account = Accounts::load()
        .find(who)
        .cloned()
        .ok_or("That account isn't signed in.")?;
    Ok(refresh_account_tracked(
        &Endpoints::live(),
        client_id().as_deref(),
        store(),
        &account,
        &Accounts::path(),
        false,
        progress,
    ))
}

/// Force a renewal even when the access token is fresh. Does not select an account, change
/// the public account list, or return a token.
pub fn refresh(who: &str) -> Result<Status, String> {
    refresh_with_progress(who, &|_| {})
}

pub fn refresh_with_progress(who: &str, progress: &dyn Fn(Phase)) -> Result<Status, String> {
    refresh_with_progress_tracked(who, progress).map(|refreshed| refreshed.status)
}

/// [`refresh_with_progress`], also saying whether the profile saved to accounts.json changed.
pub fn refresh_with_progress_tracked(
    who: &str,
    progress: &dyn Fn(Phase),
) -> Result<Refreshed, String> {
    let account = Accounts::load()
        .find(who)
        .cloned()
        .ok_or("That account isn't signed in.")?;
    Ok(refresh_account_tracked(
        &Endpoints::live(),
        client_id().as_deref(),
        store(),
        &account,
        &Accounts::path(),
        true,
        progress,
    ))
}

#[cfg(test)]
pub(super) fn refresh_with(
    ep: &Endpoints,
    client_id: Option<&str>,
    store: &dyn SecretStore,
    account: &Account,
    accounts: &Path,
) -> Status {
    refresh_account(ep, client_id, store, account, accounts, true, &|_| {})
}

/// `accounts`: the accounts.json a renewed name or skin is saved to (`Accounts::path()`).
/// `renew`: renew the token even when it has time left; else only when it is due.
pub(super) fn refresh_account(
    ep: &Endpoints,
    client_id: Option<&str>,
    store: &dyn SecretStore,
    account: &Account,
    accounts: &Path,
    renew: bool,
    progress: &dyn Fn(Phase),
) -> Status {
    refresh_account_tracked(ep, client_id, store, account, accounts, renew, progress).status
}

/// [`refresh_account`], also saying whether a new profile name or skin was saved.
pub(super) fn refresh_account_tracked(
    ep: &Endpoints,
    client_id: Option<&str>,
    store: &dyn SecretStore,
    account: &Account,
    accounts: &Path,
    renew: bool,
    progress: &dyn Fn(Phase),
) -> Refreshed {
    let mut profile_changed = false;
    let result = (|| {
        progress(Phase::Queued);
        let _operation = lock(store)?;
        progress(Phase::Keychain);
        let Some(secrets) = read(store, &account.uuid)? else {
            return Ok(Status::from_secrets(None));
        };
        let before =
            serde_json::to_string(&secrets).map_err(|_| "Could not read the saved sign-in.")?;
        let (mut status, secrets) =
            match check_with(ep, client_id, account, secrets, renew, progress) {
                Check::Owns(renewed, s) | Check::Trusted(renewed, s) => {
                    // A new name or skin goes to accounts.json, as launch() saves it, so the
                    // row and its profile head follow the refresh, not the next Play.
                    let mut saved = Accounts::load_from(accounts);
                    if saved
                        .accounts
                        .iter()
                        .any(|a| a.uuid == renewed.uuid && *a != renewed)
                    {
                        saved.update(renewed);
                        profile_changed = saved.save_to(accounts).is_ok();
                    }
                    (Status::from_secrets(Some(&s)), s)
                }
                Check::DoesNot(s) => (Status::from_secrets(Some(&s)), s),
                Check::NoAnswer(e, s) => {
                    let mut status = Status::from_secrets(Some(&s));
                    if !s.sign_in_required {
                        status.state = State::Retry;
                    }
                    status.message = e;
                    (status, s)
                }
            };
        let after =
            serde_json::to_string(&secrets).map_err(|_| "Could not save the renewed sign-in.")?;
        if before != after {
            progress(Phase::Saving);
        }
        if before != after && store.set(&account.uuid, &after).is_err() {
            status.state = State::Retry;
            status.message = if cfg!(target_os = "macos") {
                crate::i18n::tr("Could not save the sign-in. Check the launcher folder.").into()
            } else {
                "The renewed sign-in could not be saved in the keychain. Unlock it and retry."
                    .into()
            };
        }
        Ok::<_, String>(status)
    })();
    Refreshed {
        status: result.unwrap_or_else(|e| Status::failed(&e)),
        profile_changed,
    }
}

/// Mojang's session server: what an online-mode server asks to check that a player is who they
/// say (`hasJoined`), after the client said so (`join`).
pub const SESSION_SERVER: &str = "https://sessionserver.mojang.com";

/// Prove to a service that `who` owns their Minecraft account the way a client proves it to an
/// online-mode server: tell Mojang's session server that this account joins `server_id`, a
/// one-time value the service chose. The service then asks Mojang (`hasJoined`) and never sees
/// the account's token, which only goes to Mojang.
pub fn join_server(who: &str, server_id: &str) -> Result<(), String> {
    let account = Accounts::load()
        .find(who)
        .cloned()
        .ok_or("Sign in with a Minecraft account first.")?;
    join_server_with(
        &Endpoints::live(),
        SESSION_SERVER,
        client_id().as_deref(),
        store(),
        &account,
        &Accounts::path(),
        server_id,
    )
}

pub(super) fn join_server_with(
    ep: &Endpoints,
    session: &str,
    client_id: Option<&str>,
    store: &dyn SecretStore,
    account: &Account,
    accounts: &Path,
    server_id: &str,
) -> Result<(), String> {
    let status = refresh_account(ep, client_id, store, account, accounts, true, &|_| {});
    if status.state != State::Ready {
        return Err(status.message);
    }
    let secrets = {
        let _operation = lock(store)?;
        read(store, &account.uuid)?.ok_or("Sign in with a Minecraft account first.")?
    };
    let body = json!({
        "accessToken": secrets.minecraft_token,
        "selectedProfile": account.uuid,
        "serverId": server_id,
    });
    let url = format!("{session}/session/minecraft/join");
    match send(
        request_to("POST", &url),
        Some(Body::Json(body)),
        "Mojang's session server",
    )? {
        (200..=299, _) => Ok(()),
        (403, _) => Err("Mojang could not confirm your account. Sign in again and retry.".into()),
        _ => Err("Mojang's session server is not answering. Try again later.".into()),
    }
}
