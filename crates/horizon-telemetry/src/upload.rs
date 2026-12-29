//! Sends the outbox, from the launcher at start and exit. Before anything else it reads the
//! consent again and deletes what the player no longer allows, so with everything off it
//! returns without opening a connection. Failures back off (a minute, doubling, at most a day)
//! and at most [`MAX_BATCHES_A_DAY`] batches leave a day.
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::batch::{self, Batch};
use crate::{Consent, outbox};

pub const MAX_BATCHES_A_DAY: u32 = 8;
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
pub enum Flush {
    /// Nothing to send, or nothing allowed: no connection was made.
    Nothing,
    /// Waiting after a failure, or for tomorrow's allowance.
    Later,
    Sent {
        items: usize,
        batches: usize,
    },
    /// The server could not be reached or failed, or [`hold`] did; tried again later.
    Failed(String),
}

/// The uploader's own state, beside the consent.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    day: u32,
    batches: u32,
    failures: u32,
    retry_at: u64,
}

fn state_path(home: &Path) -> PathBuf {
    crate::dir(home).join("upload.json")
}

fn load(home: &Path) -> State {
    std::fs::read(state_path(home))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save(home: &Path, state: &State) {
    if let Ok(json) = serde_json::to_vec(state) {
        let _ = crate::write_atomic(&state_path(home), &json);
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(TIMEOUT).build()
}

/// Keeps batches and "Delete my data" apart, in this process and others, until the file it gives
/// is dropped. Each batch is sent under it, and a deletion holds it from asking the server until
/// the install has its new ID: otherwise a batch could register the deleted install again.
/// Neither goes on without it. A batch waits for a deletion to end; the deletion, which the window
/// asks for, takes [`hold_now`].
pub fn hold(home: &Path) -> Result<std::fs::File, String> {
    let (file, path) = lock_file(home, "upload.lock")?;
    file.lock().map_err(|e| not_locked(&path, e))?;
    Ok(file)
}

/// [`hold`] without waiting: None while a batch is out.
pub fn hold_now(home: &Path) -> Result<Option<std::fs::File>, String> {
    try_hold(home, "upload.lock")
}

fn try_hold(home: &Path, name: &str) -> Result<Option<std::fs::File>, String> {
    let (file, path) = lock_file(home, name)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(not_locked(&path, e)),
    }
}

fn lock_file(home: &Path, name: &str) -> Result<(std::fs::File, PathBuf), String> {
    let dir = crate::dir(home);
    let path = dir.join(name);
    let file = std::fs::create_dir_all(&dir).and_then(|()| {
        std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
    });
    match file {
        Ok(file) => Ok((file, path)),
        Err(e) => Err(not_locked(&path, e)),
    }
}

fn not_locked(path: &Path, e: std::io::Error) -> String {
    format!("{}: {e}", path.display())
}

/// Sends what the player allows to `endpoint` (`https://host`, without a trailing slash).
pub fn flush(home: &Path, endpoint: &str) -> Flush {
    if outbox::pending(home).is_empty() {
        return Flush::Nothing;
    }
    // Keep ownership of the queue snapshot and upload.json through the last save.
    // upload.lock still opens between batches for a deletion or a change of consent.
    let _flush = match try_hold(home, "flush.lock") {
        Ok(Some(file)) => file,
        Ok(None) => return Flush::Later,
        Err(e) => return Flush::Failed(e),
    };
    let held = match hold(home) {
        Ok(held) => held,
        Err(e) => return Flush::Failed(e),
    };
    let mut consent = Consent::load(home);
    // What was turned off since it was kept never leaves.
    let allowed = outbox::retain_allowed(home);
    if allowed.is_empty() {
        return Flush::Nothing;
    }
    // An install saved before delete secrets existed gains and keeps one before its first
    // upgraded upload, so the batch registers its hash and "Delete my data" reuses that same
    // secret. One that cannot be saved here (or made at all) sends no hash this time, rather
    // than registering a hash for a secret this machine may not retain.
    let had_secret = crate::consent::is_delete_secret(&consent.delete_secret);
    let delete_hash = if consent.ensure_delete_secret() && !had_secret {
        match consent.save(home) {
            Ok(()) => consent.delete_hash(),
            Err(_) => String::new(),
        }
    } else {
        consent.delete_hash()
    };
    let mut state = load(home);
    let today = crate::today();
    if state.day != today {
        state.day = today;
        state.batches = 0;
    }
    if crate::now_secs() < state.retry_at || state.batches >= MAX_BATCHES_A_DAY {
        return Flush::Later;
    }
    drop(held);
    let agent = agent();
    let url = format!("{endpoint}/v1/batch");
    let (mut items, mut batches) = (0, 0);
    let mut groups = VecDeque::from(batch::split(allowed));
    while let Some(mut group) = groups.pop_front() {
        if state.batches >= MAX_BATCHES_A_DAY {
            break;
        }
        let _held = match hold(home) {
            Ok(held) => held,
            Err(e) => {
                save(home, &state);
                return Flush::Failed(e);
            }
        };
        // Since the last batch the player may have deleted their data or turned a switch off.
        let now = Consent::load(home);
        if now.install_id != consent.install_id
            || !group.iter().all(|(_, item)| now.allows(item.kind()))
        {
            break;
        }
        // Clearing the outbox with sending disabled keeps the ID. Do not send a
        // cached copy of a removed report, even if its switch is back on.
        group.retain(|(path, _)| path.is_file());
        if group.is_empty() {
            continue;
        }
        let list = group.iter().map(|(_, item)| item.clone()).collect();
        let mut batch = Batch::new(&consent.install_id, list);
        // Only the hash rides along: the server stores it and asks for the secret to delete.
        batch.delete_hash = delete_hash.clone();
        let body = batch::encode(&batch);
        // Too large for the server once compressed: its halves, unless it is a single item.
        if body.len() > batch::MAX_COMPRESSED && group.len() > 1 {
            let rest = group.split_off(group.len() / 2);
            groups.push_front(rest);
            groups.push_front(group);
            continue;
        }
        let remove = |group: &[(PathBuf, crate::Item)]| {
            group
                .iter()
                .for_each(|(path, _)| drop(std::fs::remove_file(path)));
        };
        let sent = agent
            .post(&url)
            .set("Content-Type", "application/json")
            .set("Content-Encoding", "zstd")
            .send_bytes(&body);
        match sent {
            Ok(_) => {
                state.batches += 1;
                state.failures = 0;
                items += group.len();
                batches += 1;
                remove(&group);
            }
            // Too large for what is in front of the server: a smaller one may pass.
            Err(ureq::Error::Status(413, _)) if group.len() > 1 => {
                state.batches += 1;
                let rest = group.split_off(group.len() / 2);
                groups.push_front(rest);
                groups.push_front(group);
            }
            // Refused for what it holds: sending it again would not help. Any other refusal (a
            // wrong address, a timeout, a proxy's) says nothing about the items, so they are kept.
            Err(ureq::Error::Status(400 | 413 | 422, _)) => {
                state.batches += 1;
                remove(&group);
            }
            Err(e) => {
                state.failures = (state.failures + 1).min(16);
                state.retry_at = crate::now_secs() + (60u64 << (state.failures - 1)).min(86_400);
                save(home, &state);
                return Flush::Failed(e.to_string());
            }
        }
    }
    save(home, &state);
    if batches == 0 {
        Flush::Later
    } else {
        Flush::Sent { items, batches }
    }
}

/// Asks the server to delete everything sent under `install_id`, proving this machine owns
/// it with `delete_secret` (the secret itself, never its hash: the server hashes it and
/// compares against the hash its batches carried).
pub fn delete_remote(endpoint: &str, install_id: &str, delete_secret: &str) -> Result<(), String> {
    if !crate::consent::is_install_id(install_id) {
        return Err("no install ID: nothing was sent".into());
    }
    if !crate::consent::is_delete_secret(delete_secret) {
        return Err("no delete secret: this install cannot prove the data is its".into());
    }
    agent()
        .delete(&format!("{endpoint}/v1/installs/{install_id}"))
        .set("Authorization", &format!("Bearer {delete_secret}"))
        .call()
        .map(|_| ())
        .map_err(|e| match e {
            // Kept distinct from a connection failure: the server is telling this install it
            // has no valid proof registered, which a retry alone cannot fix.
            ureq::Error::Status(403, _) => {
                "the server refused this deletion (403): no valid delete secret is \
                 registered for this install"
                    .into()
            }
            other => other.to_string(),
        })
}

/// The batch the next [`flush`] would send, as readable JSON ("View what would be sent").
pub fn preview(home: &Path) -> String {
    let consent = Consent::load(home);
    let items = outbox::retain_allowed(home)
        .into_iter()
        .map(|(_, item)| item)
        .collect();
    serde_json::to_string_pretty(&Batch::new(&consent.install_id, items)).unwrap_or_default()
}
