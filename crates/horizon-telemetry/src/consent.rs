//! The player's answer, kept in `telemetry/consent.json` in the game folder: one switch per
//! kind of data, all off until they turn one on, with the consent version and when they answered.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{CONSENT_VERSION, Kind};

/// What the player allows, kind by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choices {
    /// Performance summaries: frame-time percentiles and buckets, tick times, memory, startup.
    pub performance: bool,
    /// Crash reports, without paths, names or addresses.
    pub crashes: bool,
    /// Bug reports the player writes and sends themselves.
    pub bugs: bool,
    /// Benchmark reports from the launcher and the game.
    pub benchmarks: bool,
}

impl Choices {
    pub const NONE: Self = Self {
        performance: false,
        crashes: false,
        bugs: false,
        benchmarks: false,
    };
    pub const ALL: Self = Self {
        performance: true,
        crashes: true,
        bugs: true,
        benchmarks: true,
    };

    pub fn allows(self, kind: Kind) -> bool {
        match kind {
            Kind::Perf => self.performance,
            Kind::Crash => self.crashes,
            Kind::Bug => self.bugs,
            Kind::Benchmark => self.benchmarks,
        }
    }

    pub fn set(&mut self, kind: Kind, on: bool) {
        match kind {
            Kind::Perf => self.performance = on,
            Kind::Crash => self.crashes = on,
            Kind::Bug => self.bugs = on,
            Kind::Benchmark => self.benchmarks = on,
        }
    }

    pub fn any(self) -> bool {
        Kind::ALL.into_iter().any(|k| self.allows(k))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Consent {
    /// The [`CONSENT_VERSION`] the player answered; 0 if they never did.
    pub version: u32,
    /// When they answered, in seconds since 1970 (UTC).
    pub answered: u64,
    pub choices: Choices,
    /// Random, made at the first yes and replaced on reset; it ties a player's items together
    /// so they can be deleted, and nothing else. Empty until then.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub install_id: String,
    /// While a deletion is in flight, its ID is usable only for retrying the deletion.
    /// A crash or failed final save must never make this ID active again.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pending_delete: String,
    /// Random, made with the install ID and replaced whenever it is. It proves possession to
    /// the server on `DELETE /v1/installs/<id>` and is kept only on this machine: the server
    /// gets (and keeps) only its SHA-256 ([`delete_hash`]), from the batches this install
    /// sends, so learning an install ID is no longer enough to delete what it sent once a
    /// batch has registered it (an install with rows but no hash yet keeps that residual:
    /// whoever registers a hash for it first chooses the secret). Empty
    /// until the first yes (or a reset), and on answers saved before it existed.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub delete_secret: String,
}

impl Consent {
    pub fn path(home: &Path) -> PathBuf {
        crate::dir(home).join("consent.json")
    }

    /// The saved answer; a missing or unreadable file is "never asked", which allows nothing.
    pub fn load(home: &Path) -> Self {
        Self::load_for_update(home).unwrap_or_default()
    }

    /// Writers must not replace an unreadable answer and lose the proof for deletion.
    pub fn load_for_update(home: &Path) -> std::io::Result<Self> {
        match std::fs::read(Self::path(home)) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, home: &Path) -> std::io::Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        crate::write_atomic(&Self::path(home), &json)
    }

    /// Whether the launcher should ask: never answered, or what is collected has changed since.
    pub fn needs_asking(&self) -> bool {
        self.version < CONSENT_VERSION
    }

    /// Whether items of `kind` may be kept and sent. Never before an answer to the current
    /// question (a newer launcher's answer covers an older game's).
    pub fn allows(&self, kind: Kind) -> bool {
        !self.needs_asking() && !self.install_id.is_empty() && self.choices.allows(kind)
    }

    /// Records the player's answer now. The install ID is made at the first yes and kept when
    /// they turn everything off, so "Delete my data" can still name it; the delete secret is
    /// made with it (an answer saved before the secret existed gains one here, to ride the
    /// next batch) and likewise kept when everything is off. Secure randomness failing leaves
    /// the secret unset: the next upload or deletion retries (see [`Self::ensure_delete_secret`]).
    pub fn answer(&mut self, choices: Choices) {
        self.version = CONSENT_VERSION;
        self.answered = crate::now_secs();
        self.choices = choices;
        // Preserve the proof across a settings change until a retry confirms deletion.
        if choices.any() && self.pending_delete.is_empty() {
            if self.install_id.is_empty() {
                self.install_id = new_install_id();
            }
            self.ensure_delete_secret();
        }
    }

    /// A new install ID (after "Delete my data"): nothing sent later links to what came before,
    /// and the new install gets a fresh delete secret (none with everything off). Returns
    /// whether the rotation happened. When secure randomness is unavailable it cannot: the
    /// deleted install's ID and secret are dropped instead of kept, so nothing is uploaded
    /// under the old ID (uploads need an ID, see [`Self::allows`]) until the next answer makes
    /// a fresh one, rather than pairing a new ID with a guessable secret or silently reusing
    /// the deleted one.
    pub fn reset_install_id(&mut self) -> bool {
        self.pending_delete.clear();
        self.rotate_install_id(new_delete_secret())
    }

    /// [`Self::reset_install_id`] with the would-be secret already made (or failed), so the
    /// failure path is testable without breaking the OS random source.
    fn rotate_install_id(&mut self, secret: Option<String>) -> bool {
        if self.choices.any() {
            match secret {
                Some(secret) => {
                    self.install_id = new_install_id();
                    self.delete_secret = secret;
                    true
                }
                None => {
                    self.install_id = String::new();
                    self.delete_secret = String::new();
                    false
                }
            }
        } else {
            self.install_id = String::new();
            self.delete_secret = String::new();
            true
        }
    }

    /// Gives an install that has an ID but no valid delete secret one (an answer saved before
    /// the secret existed), keeping the ID and choices. Secure randomness failing leaves the
    /// secret unset. Whether it is set when this returns; saving it is the caller's job, so a
    /// secret that cannot be kept locally is never registered with the server.
    pub fn ensure_delete_secret(&mut self) -> bool {
        if is_delete_secret(&self.delete_secret) {
            return true;
        }
        if !is_install_id(&self.install_id) {
            return false;
        }
        match new_delete_secret() {
            Some(secret) => {
                self.delete_secret = secret;
                true
            }
            None => false,
        }
    }

    /// The SHA-256 of [`Consent::delete_secret`] in hex, what batches carry so the server can
    /// check a later deletion without ever holding the secret; empty while there is none.
    pub fn delete_hash(&self) -> String {
        if is_delete_secret(&self.delete_secret) {
            delete_hash_hex(&self.delete_secret)
        } else {
            String::new()
        }
    }
}

/// 128 random bits in hex.
pub fn new_install_id() -> String {
    crate::random_hex(16)
}

/// Whether `id` looks like one of ours: 32 lowercase hex digits.
pub fn is_install_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 128 random bits in hex from secure randomness: the possession proof for deleting an
/// install's data. None when secure randomness is unavailable, so a secret is never made
/// from the clock (unlike install IDs, which only need to not collide).
pub fn new_delete_secret() -> Option<String> {
    crate::random_hex_secure(16)
}

/// Whether `secret` looks like one of ours: 32 lowercase hex digits, like an install ID.
pub fn is_delete_secret(secret: &str) -> bool {
    is_install_id(secret)
}

/// SHA-256 of `secret` as raw bytes: what the server compares a deletion's proof against.
pub fn delete_digest(secret: &str) -> [u8; 32] {
    use sha2::Digest;
    sha2::Sha256::digest(secret.as_bytes()).into()
}

/// [`delete_digest`] in lowercase hex: what a batch carries (`batch::Batch::delete_hash`).
pub fn delete_hash_hex(secret: &str) -> String {
    delete_digest(secret)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether `hash` looks like a [`delete_hash_hex`]: 64 lowercase hex digits.
pub fn is_delete_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_allowed_before_the_player_answers() {
        let home = crate::test_home::new("consent-default");
        let consent = Consent::load(&home);
        assert!(consent.needs_asking());
        assert!(Kind::ALL.iter().all(|&k| !consent.allows(k)));
        // A broken file is the same as none.
        std::fs::create_dir_all(crate::dir(&home)).unwrap();
        std::fs::write(Consent::path(&home), b"{not json").unwrap();
        assert_eq!(Consent::load(&home), Consent::default());
    }

    #[test]
    fn an_answer_allows_only_what_was_chosen_and_is_saved() {
        let home = crate::test_home::new("consent-answer");
        let mut consent = Consent::load(&home);
        consent.answer(Choices {
            crashes: true,
            ..Choices::NONE
        });
        consent.save(&home).unwrap();
        let back = Consent::load(&home);
        assert_eq!(back, consent);
        assert!(!back.needs_asking());
        assert!(back.allows(Kind::Crash));
        assert!(!back.allows(Kind::Perf) && !back.allows(Kind::Bug));
        assert!(!back.allows(Kind::Benchmark));
        assert!(is_install_id(&back.install_id));
        assert!(back.answered > 1_700_000_000);
    }

    #[test]
    fn an_older_answer_allows_nothing_until_asked_again() {
        let mut consent = Consent::default();
        consent.answer(Choices::ALL);
        consent.version = CONSENT_VERSION - 1;
        assert!(consent.needs_asking());
        assert!(Kind::ALL.iter().all(|&k| !consent.allows(k)));
    }

    #[test]
    fn no_id_is_made_for_a_no_and_a_reset_changes_it() {
        let mut consent = Consent::default();
        consent.answer(Choices::NONE);
        assert!(consent.install_id.is_empty() && consent.delete_secret.is_empty());
        assert!(consent.delete_hash().is_empty());
        consent.answer(Choices::ALL);
        let first = consent.install_id.clone();
        let secret = consent.delete_secret.clone();
        assert!(is_delete_secret(&secret) && secret != first);
        assert!(is_delete_hash(&consent.delete_hash()));
        assert_ne!(consent.delete_hash(), secret, "only the hash ever leaves");
        consent.answer(Choices::NONE);
        assert_eq!(consent.install_id, first, "kept so the data can be deleted");
        assert_eq!(consent.delete_secret, secret);
        consent.answer(Choices::ALL);
        assert!(consent.reset_install_id());
        assert!(is_install_id(&consent.install_id) && consent.install_id != first);
        assert!(is_delete_secret(&consent.delete_secret) && consent.delete_secret != secret);
    }

    #[test]
    fn an_answer_without_a_secret_gains_one() {
        // Saved before the secret existed: the old ID stays, a secret is made for it.
        let mut consent = Consent {
            install_id: new_install_id(),
            ..Consent::default()
        };
        consent.answer(Choices::ALL);
        assert!(is_delete_secret(&consent.delete_secret));
        assert!(is_delete_hash(&consent.delete_hash()));
    }

    #[test]
    fn a_failed_rotation_after_deletion_blocks_the_old_id() {
        // Secure randomness failing right after "Delete my data": the rotation reports its
        // failure and the deleted install's ID is gone, so nothing can be uploaded under it
        // (an upload needs an ID) until a later answer makes a fresh one.
        let mut consent = Consent::default();
        consent.answer(Choices::ALL);
        let old = consent.install_id.clone();
        assert!(!consent.rotate_install_id(None));
        assert!(consent.install_id.is_empty() && consent.delete_secret.is_empty());
        assert!(Kind::ALL.iter().all(|&k| !consent.allows(k)));
        consent.answer(Choices::ALL);
        assert!(is_install_id(&consent.install_id) && consent.install_id != old);
        assert!(consent.allows(Kind::Perf));
    }

    #[test]
    fn an_install_without_a_secret_gains_one_without_reanswering() {
        // The upgraded install that never re-answers (version unchanged): loading gains the
        // secret for its next upload, kept on every later look.
        let id = new_install_id();
        let mut consent = Consent {
            version: CONSENT_VERSION,
            choices: Choices::ALL,
            install_id: id.clone(),
            ..Consent::default()
        };
        assert!(consent.ensure_delete_secret());
        assert_eq!(consent.install_id, id);
        let secret = consent.delete_secret.clone();
        assert!(is_delete_secret(&secret) && secret != id);
        assert!(consent.ensure_delete_secret());
        assert_eq!(consent.delete_secret, secret, "made once, then kept");
    }
}
