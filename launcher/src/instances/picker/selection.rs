//! The list and the commit gate are independent of the window, installs and SDK I/O.
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub tag: String,
    pub minecraft: Option<String>,
    pub installed: bool,
}

/// The picker lists local builds first, including ones no longer published.
/// Never suggest leaving a working (or unassessed) current version.
pub fn matching<'a>(
    choices: &'a [Choice],
    current: Option<&str>,
    mut fits: impl FnMut(&Choice) -> Result<bool, String>,
) -> Option<&'a Choice> {
    if let Some(current) = current {
        let playing = choices.iter().find(|c| c.installed && c.tag == current)?;
        if fits(playing) != Ok(false) {
            return None;
        }
    }
    choices
        .iter()
        .find(|c| Some(c.tag.as_str()) != current && fits(c) == Ok(true))
}

const WAITING: u8 = 0;
const CANCELLED: u8 = 1;
const COMMITTING: u8 = 2;

/// One stop request per selection. Cancellation and the last permission to
/// commit are mutually exclusive; neither operation ever resets the other.
#[derive(Default)]
pub struct Stop(AtomicU8);

impl Stop {
    pub fn cancel(&self) -> bool {
        self.0
            .compare_exchange(WAITING, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub fn cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire) == CANCELLED
    }

    pub fn begin_commit(&self) -> bool {
        self.0
            .compare_exchange(WAITING, COMMITTING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices() -> Vec<Choice> {
        ["current", "unknown", "expired", "download"]
            .map(|tag| Choice {
                tag: tag.into(),
                minecraft: None,
                installed: tag != "download",
            })
            .into()
    }

    #[test]
    fn offer_needs_a_known_mismatch_and_a_single_build_covering_every_mod() {
        let choices = choices();
        let pick = |allowed: &[&[&str]]| {
            matching(&choices, Some("current"), |choice| {
                if choice.tag == "unknown" {
                    return Err("offline".into());
                }
                Ok(allowed
                    .iter()
                    .all(|tags| tags.contains(&choice.tag.as_str())))
            })
            .map(|choice| choice.tag.as_str())
        };
        assert_eq!(pick(&[&["current"], &["expired"]]), None);
        assert_eq!(
            pick(&[&["expired", "download"], &["download"]]),
            Some("download")
        );
        assert_eq!(
            pick(&[&["expired", "download"], &["expired", "download"]]),
            Some("expired")
        );
        assert_eq!(pick(&[&["current", "expired"]]), None);
        assert_eq!(
            matching(&choices, Some("unknown"), |choice| {
                if choice.tag == "unknown" {
                    Err("offline".into())
                } else {
                    Ok(true)
                }
            }),
            None
        );
    }

    #[test]
    fn cancelling_a_queued_success_wins_without_cancelling_a_new_choice() {
        let old = Stop::default();
        let next = Stop::default();
        assert!(old.cancel());
        assert!(!old.begin_commit());
        assert!(next.begin_commit());
        assert!(!next.cancel());
        assert!(!next.begin_commit());
        assert!(old.cancelled());
        assert!(!next.cancelled());
    }
}
