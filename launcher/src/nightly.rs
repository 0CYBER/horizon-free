//! Nightly (docs/release-flow.md): the only build Horizon ships since 2026-10-28, main plus the pull
//! requests the trusted reviewers picked, published as the `nightly` pre-release a few times a day.
//! Every launcher installs it as its update (`backend::horizon_update`), as its own version
//! `nightly-<date>-<commit>`, beside the player's worlds, which it never touches. Its checksums must
//! be the ones Horizon's releases list pins (`backend::install`).
//!
//! Before that it was opt-in and played in its own "Nightly" instance (`instances/nightly/`):
//! that instance, and its worlds, stay, and keep following the Nightly.
use crate::backend::{self, Release};
use crate::instances;
use horizon_release_sign::NIGHTLY;

/// The id of the instance (its folder in `instances/`) the opt-in Nightly played in.
pub const INSTANCE: &str = "nightly";

/// The version a nightly installs as: `nightly-2026-10-28-0c02067`, from its title
/// ("Nightly 2026-10-28 · 0c02067"), else its publication date.
pub fn version_of(release: &Release) -> Option<String> {
    let mut words = release
        .name
        .strip_prefix("Nightly ")
        .unwrap_or_default()
        .split(" · ");
    let date = words
        .next()
        .filter(|d| is_date(d))
        .or_else(|| is_date(&release.date).then_some(release.date.as_str()))?;
    let commit = words
        .next()
        .filter(|c| !c.is_empty() && c.chars().all(|c| c.is_ascii_hexdigit()));
    Some(match commit {
        Some(commit) => format!("{NIGHTLY}-{date}-{commit}"),
        None => format!("{NIGHTLY}-{date}"),
    })
}

/// The date of a nightly's version (`nightly-2026-10-28-0c02067`), or None for any other version.
pub fn date_of(version: &str) -> Option<&str> {
    let date = version.strip_prefix("nightly-")?.get(..10)?;
    is_date(date).then_some(date)
}

/// A day as players read it, "Nov 1", from `2026-11-01`; anything else as it is.
pub fn day(date: &str) -> String {
    use crate::i18n::trf;
    let day = date
        .get(8..10)
        .map(|d| d.trim_start_matches('0').to_string())
        .unwrap_or_default();
    let args = [("day", day.as_str())];
    match date.get(5..7) {
        Some("01") => trf("Jan {day}", &args),
        Some("02") => trf("Feb {day}", &args),
        Some("03") => trf("Mar {day}", &args),
        Some("04") => trf("Apr {day}", &args),
        Some("05") => trf("May {day}", &args),
        Some("06") => trf("Jun {day}", &args),
        Some("07") => trf("Jul {day}", &args),
        Some("08") => trf("Aug {day}", &args),
        Some("09") => trf("Sep {day}", &args),
        Some("10") => trf("Oct {day}", &args),
        Some("11") => trf("Nov {day}", &args),
        Some("12") => trf("Dec {day}", &args),
        _ => date.to_string(),
    }
}

/// When each Nightly the release lists read came out: its tag, and its publication date and
/// time (`HH:MM` UTC). A Nightly's tag keeps the day its cut started, which can be the day before
/// it came out, so every name of it reads its day from here ([`published`]).
static PUBLISHED: std::sync::RwLock<Vec<(String, String, String)>> =
    std::sync::RwLock::new(Vec::new());

/// Keeps, from the release list `releases`, when each Nightly came out, so every name of it says
/// that day, and its time when another came out the same day. A Nightly the list no longer has
/// (older than a week, say) keeps what it was seen with, and still counts toward its day.
pub fn note_published(releases: &[Release]) {
    let mut kept = PUBLISHED
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut known: Vec<(String, String, String)> = releases
        .iter()
        .filter(|r| r.nightly.is_some() && is_date(&r.date))
        .map(|r| (r.tag.clone(), r.date.clone(), r.time.clone()))
        .collect();
    for old in kept.iter() {
        if known.iter().all(|(t, ..)| *t != old.0) {
            known.push(old.clone());
        }
    }
    *kept = known;
}

/// When Nightly `version` came out, as its names say it: the day it was published (its tag's
/// day if no release list said), and the time (`HH:MM` UTC) when another came out that day, so
/// two never share a name. None for anything that is not a Nightly.
pub fn published(version: &str) -> Option<(String, Option<String>)> {
    let tag_date = date_of(version)?;
    let kept = PUBLISHED
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((_, date, time)) = kept.iter().find(|(tag, ..)| tag == version) else {
        return Some((tag_date.to_owned(), None));
    };
    let shared = kept.iter().filter(|(_, d, _)| d == date).count() > 1;
    Some((
        date.clone(),
        (shared && !time.is_empty()).then(|| time.clone()),
    ))
}

/// When Nightly `version` came out, `YYYY-MM-DD HH:MM` UTC (the day alone when the list gave no
/// time), if a release list said; for ordering two of one day.
pub fn published_at(version: &str) -> Option<String> {
    PUBLISHED
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(tag, ..)| tag == version)
        .map(|(_, date, time)| format!("{date} {time}").trim_end().to_owned())
}

/// When Nightly `version` came out, `HH:MM` UTC, if another came out the same day.
pub fn same_day_time(version: &str) -> Option<String> {
    published(version)?.1
}

/// A Nightly as the Versions page names it, "the Nov 13 update" for `nightly-2026-11-13` (with
/// or without its commit), with its time when another came out that day ("the Nov 13, 07:22 UTC
/// update"); None for anything that is not one. The day is the one it came out ([`published`]).
pub fn update_name(version: &str) -> Option<String> {
    let (date, time) = published(version)?;
    Some(match time {
        Some(time) => crate::i18n::trf(
            "the {day}, {time} UTC update",
            &[("day", &day(&date)), ("time", &time)],
        ),
        None => crate::i18n::trf("the {day} update", &[("day", &day(&date))]),
    })
}

/// A full 40-character commit as a player reads it, `b1ff51d9e…`; anything else as it is.
pub fn short_commit(version: &str) -> String {
    if version.len() == 40 && version.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("{}…", &version[..9])
    } else {
        version.to_owned()
    }
}

/// A Nightly's version as a player reads it: `Nightly · 4baa571` for `nightly-2026-10-29-4baa571`,
/// or None for anything that is not one. The date is already on the row beside it.
pub fn label(version: &str) -> Option<String> {
    if let Some(label) = crate::developer_install::label(version) {
        return Some(label);
    }
    date_of(version)?;
    Some(match commit_of(version) {
        Some(commit) => format!("Nightly · {commit}"),
        None => "Nightly".to_owned(),
    })
}

/// A Nightly's commit, `4baa571` of `nightly-2026-10-29-4baa571`: what follows its date. None
/// for a Nightly without one, or anything that is not a Nightly.
pub fn commit_of(version: &str) -> Option<&str> {
    let date = date_of(version)?;
    version
        .strip_prefix("nightly-")?
        .strip_prefix(date)?
        .strip_prefix('-')
        .filter(|c| !c.is_empty())
}

fn is_date(text: &str) -> bool {
    text.len() == 10
        && text.chars().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        })
        && chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

/// After a Nightly update, older automatically installed Nightlies can go once no instance
/// plays them. Manual and legacy installs stay.
pub fn after_update(version: &str) {
    let installed = backend::installed();
    let Ok(settings) = backend::Settings::load_checked() else {
        return;
    };
    let Ok(protected) = instances::protected_versions(&installed, &settings) else {
        return;
    };
    for old in stale(&installed, version, &protected, backend::auto_installed) {
        let _ = backend::remove(&old);
    }
}

fn stale(
    installed: &[String],
    current: &str,
    protected: &[String],
    auto: impl Fn(&str) -> bool,
) -> Vec<String> {
    installed
        .iter()
        .skip_while(|v| v.as_str() != current)
        .skip(1)
        .filter(|v| date_of(v).is_some() && auto(v) && !protected.contains(v))
        .cloned()
        .collect()
}

/// Reconstructs Stable only during migration. Only pre-instance launchers used
/// the global selection as a fallback before the newest Nightly.
pub(crate) fn legacy_stable_latest(installed: &[String], selected: Option<&str>) -> Option<String> {
    // v0.2.97 was the last release before Nightlies. Older tags were never eligible.
    let before_nightlies =
        |tag: &str| backend::is_game_tag(tag) && backend::compare_versions(tag, "v0.2.97").is_le();
    newest(installed, |tag| {
        backend::is_game_tag(tag) && !tag.contains('-') && !before_nightlies(tag)
    })
    .or_else(|| {
        selected
            .filter(|tag| !before_nightlies(tag))
            .map(str::to_owned)
    })
    .or_else(|| newest(installed, |tag| date_of(tag).is_some()))
}

/// Latest follows the newest installed Nightly. Keep an installed fallback until one arrives.
pub fn latest_for(installed: &[String], selected: Option<&str>) -> Option<String> {
    newest(installed, |tag| date_of(tag).is_some())
        .or_else(|| {
            installed
                .iter()
                .find(|tag| Some(tag.as_str()) == selected)
                .cloned()
        })
        .or_else(|| installed.first().cloned())
}

fn newest(installed: &[String], keep: impl Fn(&str) -> bool) -> Option<String> {
    installed
        .iter()
        .filter(|tag| keep(tag))
        // On a tie the first listed wins. The installed list orders same-day Nightlies by
        // publication time when known.
        .reduce(|a, b| {
            if backend::compare_versions(b, a).is_gt() {
                b
            } else {
                a
            }
        })
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(name: &str, date: &str) -> Release {
        Release {
            tag: NIGHTLY.into(),
            name: name.into(),
            body: String::new(),
            date: date.into(),
            time: String::new(),
            asset: Some(("https://example/horizon.zip".into(), 1)),
            withdrawn: false,
            prerelease: true,
            nightly: None,
            minecraft: None,
        }
    }

    #[test]
    fn a_nightly_installs_under_its_date_and_commit() {
        let r = release("Nightly 2026-10-28 · 0c02067", "2026-10-28");
        let version = version_of(&r).unwrap();
        assert_eq!(version, "nightly-2026-10-28-0c02067");
        let untitled = release("Something else", "2026-10-29");
        assert_eq!(version_of(&untitled).as_deref(), Some("nightly-2026-10-29"));
        assert_eq!(date_of(&version), Some("2026-10-28"));
        assert_eq!(date_of("v0.2.95"), None);
        assert_eq!(date_of("nightly"), None);
        assert!(horizon_release_sign::is_nightly(&version));
    }

    #[test]
    fn a_nightly_needs_a_valid_date() {
        assert_eq!(version_of(&release("Untitled", "../worlds/")), None);
        assert_eq!(version_of(&release("Nightly 2026-02-30", "")), None);
        let fallback = release("Nightly 2026-02-30", "2026-02-28");
        assert_eq!(version_of(&fallback).as_deref(), Some("nightly-2026-02-28"));
    }

    #[test]
    fn two_nightlies_of_one_day_are_named_with_their_times() {
        let nightly = |version: &str, date: &str, time: &str| Release {
            tag: version.into(),
            time: time.into(),
            nightly: Some(NIGHTLY.into()),
            ..release("", date)
        };
        note_published(&[
            nightly("nightly-2031-03-04-bbbbbbb", "2031-03-04", "18:05"),
            nightly("nightly-2031-03-04-aaaaaaa", "2031-03-04", "07:22"),
            nightly("nightly-2031-03-03-ccccccc", "2031-03-03", "09:00"),
        ]);
        let late = update_name("nightly-2031-03-04-bbbbbbb").unwrap();
        let early = update_name("nightly-2031-03-04-aaaaaaa").unwrap();
        assert_ne!(late, early);
        assert!(
            late.contains("18:05") && early.contains("07:22"),
            "{late} / {early}"
        );
        // Alone on its day, a Nightly keeps its day's name.
        assert_eq!(
            update_name("nightly-2031-03-03-ccccccc"),
            update_name("nightly-2031-03-03")
        );
    }

    #[test]
    fn a_nightly_the_list_no_longer_has_keeps_its_time() {
        let nightly = |version: &str, time: &str| Release {
            tag: version.into(),
            time: time.into(),
            nightly: Some(NIGHTLY.into()),
            ..release("", "2032-05-06")
        };
        let late = nightly("nightly-2032-05-06-bbbbbbb", "18:05");
        note_published(&[late.clone(), nightly("nightly-2032-05-06-aaaaaaa", "07:22")]);
        // A later list without the earlier build: both still read apart.
        note_published(&[late]);
        assert_eq!(
            same_day_time("nightly-2032-05-06-aaaaaaa").as_deref(),
            Some("07:22")
        );
        assert_eq!(
            same_day_time("nightly-2032-05-06-bbbbbbb").as_deref(),
            Some("18:05")
        );
    }

    #[test]
    fn a_nightly_is_named_by_when_it_came_out_and_reads_its_commit_after_the_date() {
        let nightly = |version: &str, date: &str, time: &str| Release {
            tag: version.into(),
            time: time.into(),
            nightly: Some(NIGHTLY.into()),
            ..release("", date)
        };
        // The 2026-11-19 cut of 5ef7734 came out on 11-20: its tag's day and its publication
        // day differ.
        note_published(&[
            nightly("nightly-2026-11-20-0a875da", "2026-11-20", "11:18"),
            nightly("nightly-2026-11-19-5ef7734", "2026-11-20", "02:32"),
            nightly("nightly-2026-11-19-f00125f", "2026-11-19", "15:33"),
            nightly("nightly-2026-11-18-dd67b76", "2026-11-18", "09:41"),
        ]);
        // The launcher's language may not be English: build the names it should say.
        let name = |v: &str| update_name(v).unwrap();
        let at = |date: &str, time: &str| {
            crate::i18n::trf(
                "the {day}, {time} UTC update",
                &[("day", &day(date)), ("time", time)],
            )
        };
        let on = |date: &str| crate::i18n::trf("the {day} update", &[("day", &day(date))]);
        assert_eq!(
            name("nightly-2026-11-20-0a875da"),
            at("2026-11-20", "11:18")
        );
        assert_eq!(
            name("nightly-2026-11-19-5ef7734"),
            at("2026-11-20", "02:32")
        );
        // Alone on the day it came out, a Nightly is named by that day alone, even if another
        // shares its tag's day.
        assert_eq!(name("nightly-2026-11-19-f00125f"), on("2026-11-19"));
        assert_eq!(name("nightly-2026-11-18-dd67b76"), on("2026-11-18"));
        assert_eq!(same_day_time("nightly-2026-11-19-f00125f"), None);
        assert_eq!(
            published("nightly-2026-11-19-5ef7734"),
            Some(("2026-11-20".into(), Some("02:32".into())))
        );
        // A Nightly no list said anything about keeps its tag's day.
        assert_eq!(
            published("nightly-2026-11-17-1234567"),
            Some(("2026-11-17".into(), None))
        );
        for (tag, commit) in [
            ("nightly-2026-11-20-0a875da", "0a875da"),
            ("nightly-2026-11-19-5ef7734", "5ef7734"),
            ("nightly-2026-11-19-f00125f", "f00125f"),
            ("nightly-2026-11-18-dd67b76", "dd67b76"),
        ] {
            assert_eq!(commit_of(tag), Some(commit));
            assert_eq!(label(tag), Some(format!("Nightly · {commit}")));
        }
        assert_eq!(commit_of("nightly-2026-11-18"), None);
        assert_eq!(commit_of("nightly-2026-11-18-"), None);
        assert_eq!(commit_of("v0.2.97"), None);
    }

    #[test]
    fn a_full_commit_reads_as_nine_characters() {
        let full = "b1ff51d9e0123456789abcdef0123456789abcde";
        assert_eq!(short_commit(full), "b1ff51d9e…");
        assert_eq!(short_commit("v0.2.97"), "v0.2.97");
    }

    #[test]
    fn a_nightly_reads_as_its_commit() {
        assert_eq!(
            label("nightly-2026-10-29-4baa571").as_deref(),
            Some("Nightly · 4baa571")
        );
        assert_eq!(label("nightly-2026-10-29").as_deref(), Some("Nightly"));
        assert_eq!(label("v0.2.97"), None);
    }

    #[test]
    fn latest_nightly_uses_the_newest_installed_nightly_or_the_installed_fallback() {
        let (old, newest) = ("nightly-2026-11-21-aaaaaaa", "nightly-2026-11-22-bbbbbbb");
        let installed = ["v0.2.97", old, newest].map(String::from);
        assert_eq!(latest_for(&installed, Some(old)).as_deref(), Some(newest));
        let without_nightlies = ["v0.2.97", "v0.2.96"].map(String::from);
        assert_eq!(
            latest_for(&without_nightlies, Some("v0.2.96")).as_deref(),
            Some("v0.2.96")
        );
        assert_eq!(
            latest_for(&without_nightlies, Some(old)).as_deref(),
            Some("v0.2.97")
        );
        assert_eq!(latest_for(&[], Some(old)), None);
    }

    #[test]
    fn only_unused_older_nightlies_are_removed() {
        let installed = [
            "nightly-2026-10-29-aaaaaaa",
            "nightly-2026-10-28-bbbbbbb",
            "nightly-2026-10-28-ccccccc",
            "nightly-2026-10-27-ddddddd",
            "v0.2.95",
        ]
        .map(String::from);
        let pinned = ["nightly-2026-10-27-ddddddd".to_string()];
        assert_eq!(
            stale(&installed, "nightly-2026-10-29-aaaaaaa", &pinned, |tag| tag
                != "nightly-2026-10-28-ccccccc"),
            ["nightly-2026-10-28-bbbbbbb"]
        );
    }

    #[test]
    fn cli_update_keeps_unselected_manual_nightly() {
        let newer = "nightly-2026-11-06-aaaaaaa";
        let current = "nightly-2026-11-05-aaaaaaa";
        let manual = "nightly-2026-11-03-bbbbbbb";
        let previous_auto = "nightly-2026-11-02-ccccccc";
        let installed = [newer, current, manual, previous_auto].map(String::from);
        assert_eq!(
            stale(&installed, current, &[], |tag| tag != manual),
            [previous_auto]
        );
    }
}
