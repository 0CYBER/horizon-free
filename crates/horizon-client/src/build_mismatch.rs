//! A Horizon client and a Horizon server of different builds that can't agree on Horizon's own
//! protocol (`horizon:payloads`): the refusal names both builds, and which one to update, instead
//! of the negotiation's error alone.
//!
//! Each end sends its build on [`CHANNEL`] before its first `horizon:payloads` message, so the
//! other end has it before anything there can fail. Vanilla clients discard the payload, as they
//! discard the negotiation's Query; builds from before this never send it, which is how an end
//! knows the other is older.
//!
//! A mod's payload that one end lacks has nothing to do with builds: [`missing_mod`] names the mod.
use crate::{lang::Language, text::Text};
use horizon_protocol::payload_negotiation::{Error, Mismatch, Negotiation};
use mod_api::PackageInfo;
use std::cmp::Ordering;

pub const CHANNEL: &str = "horizon:build";
/// The refusal's key: the auto-reconnect never retries it.
pub const KEY: &str = "horizon.multiplayer.build_mismatch";
// Under `KEY`, so the auto-reconnect of any client never retries them either.
const SERVER_LACKS_MOD: &str = "horizon.multiplayer.build_mismatch.server_lacks_mod";
const CLIENT_LACKS_MOD: &str = "horizon.multiplayer.build_mismatch.client_lacks_mod";
const DIFFERENT_MOD: &str = "horizon.multiplayer.build_mismatch.different_mod_version";
/// The longest build name read from the other end.
const MAX_BUILD: usize = 128;

/// The build this binary is, as the crash report and the title screen name it.
pub fn this_build() -> String {
    crate::crash::version()
}

pub fn encode(build: &str) -> Vec<u8> {
    let mut w = horizon_protocol::buf::Writer::new();
    w.string(build);
    w.data
}

pub fn decode(data: &[u8]) -> Option<String> {
    horizon_protocol::buf::Reader::new(data)
        .string(MAX_BUILD)
        .ok()
}

fn translated(key: &str, args: &[Text]) -> Text {
    let english = Language::load(&[], crate::lang::DEFAULT);
    Text::translate_with_fallback(key, english.get(key).unwrap(), args)
}

/// The refusal when one end lacks a payload the other's mod needs; `None` for any other error.
/// `negotiation` is the one that failed with `error`. `at_server`: whether it is the server's, so
/// its `local` side is the server's. The mod is named by its display name among `mods`, this
/// end's, else by the payload's namespace.
pub fn missing_mod<'a>(
    negotiation: &Negotiation,
    error: &Error,
    at_server: bool,
    mods: impl IntoIterator<Item = &'a PackageInfo>,
) -> Option<Text> {
    let Error::Incompatible {
        id,
        reason: Mismatch::Missing,
        local,
        ..
    } = error
    else {
        return None;
    };
    let namespace = id.split_once(':').map_or(id.as_str(), |(n, _)| n);
    let mods: Vec<_> = mods.into_iter().collect();
    let name = mods
        .iter()
        .find(|m| m.id() == namespace)
        .or_else(|| mods.iter().find(|m| m.namespaces().any(|n| n == namespace)))
        .map(|m| m.name())
        .filter(|name| !name.is_empty())
        .unwrap_or(namespace);
    // `local` is the end that has the payload.
    let key = if negotiation.lacking_end_has_namespace(error) {
        DIFFERENT_MOD
    } else if local.is_some() != at_server {
        SERVER_LACKS_MOD
    } else {
        CLIENT_LACKS_MOD
    };
    Some(
        translated(key, &[Text::literal(name)])
            .append("\n")
            .append(Text::literal(error.to_string())),
    )
}

/// The refusal for a failed negotiation between `server` and `client`; `None` for a build that
/// never announced itself, so one older than this code. `detail` is the negotiation's error, kept
/// on its own line for reports. `None` when both ends run the same build: then the builds are
/// not the cause.
pub fn refusal(server: Option<&str>, client: Option<&str>, detail: &str) -> Option<Text> {
    if server.is_some() && server == client {
        return None;
    }
    let named = |build: Option<&str>| match build {
        Some(build) => translated(
            "horizon.multiplayer.build_mismatch.build",
            &[Text::literal(build)],
        ),
        None => translated("horizon.multiplayer.build_mismatch.older", &[]),
    };
    let newer = match (server, client) {
        (None, _) => Some(Ordering::Less),
        (_, None) => Some(Ordering::Greater),
        (Some(server), Some(client)) => compare(server, client),
    };
    let advice = match newer {
        Some(Ordering::Greater) => "horizon.multiplayer.build_mismatch.update_game",
        Some(Ordering::Less) => "horizon.multiplayer.build_mismatch.update_server",
        _ => "horizon.multiplayer.build_mismatch.same_build",
    };
    Some(
        translated(KEY, &[named(server), named(client)])
            .append(" ")
            .append(translated(advice, &[]))
            .append("\n")
            .append(Text::literal(detail)),
    )
}

/// Which of two builds is newer, when their names say: two nightlies or snapshots by their date,
/// two releases by their version. A build from source (`Custom build`) says neither, so it
/// compares with nothing.
fn compare(a: &str, b: &str) -> Option<Ordering> {
    let order = match (key(a)?, key(b)?) {
        (Key::Dated(a), Key::Dated(b)) => a.cmp(b),
        (Key::Release(a), Key::Release(b)) => a.cmp(&b),
        _ => return None,
    };
    (order != Ordering::Equal).then_some(order)
}

enum Key<'a> {
    /// `Nightly 2026-10-28 · 0c02067`: the date.
    Dated(&'a str),
    /// `v0.2.3`, or a release from before 0.2 (`v0.1.9 (client 0.1.0)`): the numbers.
    Release(Vec<u64>),
}

fn key(build: &str) -> Option<Key<'_>> {
    let mut words = build.split_whitespace();
    let first = words.next()?;
    if matches!(first, "Nightly" | "Snapshot") {
        let date = words.next()?;
        let dated = date.len() == 10
            && date.bytes().enumerate().all(|(i, b)| {
                if i == 4 || i == 7 {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            });
        return dated.then_some(Key::Dated(date));
    }
    let numbers = first
        .strip_prefix('v')?
        .split('.')
        .map(|n| n.parse().ok())
        .collect::<Option<Vec<u64>>>()?;
    Some(Key::Release(numbers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_mod_is_named_on_whichever_end_lacks_it() {
        use horizon_protocol::payload_negotiation::{Control, Flow, Manifest, RegistrationPhase};
        let manifest = |payloads: &[&str]| {
            let mut builder = Manifest::builder();
            for id in payloads {
                builder
                    .register(RegistrationPhase::Play, id, Flow::ToServer, "1", false)
                    .unwrap();
            }
            builder.finish().unwrap()
        };
        let with_mod = manifest(&["smart_inventory:action"]);
        // An older copy of the mod, from before `action`.
        let older = manifest(&["smart_inventory:open"]);
        let newer = manifest(&["smart_inventory:action", "smart_inventory:open"]);
        let mut details = mod_api::PackageDetails::default();
        details.name = "Smart Inventory".into();
        let mods = [PackageInfo::new(
            "smart_inventory".into(),
            "1".into(),
            mod_api::PackageKind::Code,
            mod_api::Side::Client,
            vec!["smart_inventory".into()],
            vec![],
        )
        .with_details(details)];
        let server_lacks = "This server doesn't have the mod Smart Inventory, and the mod only works if the server has it too. Turn the mod off to join.";
        let different = "This server has a different version of the mod Smart Inventory. Use the same version to join.";
        let client_lacks =
            "This server needs the mod Smart Inventory. Install it or turn it on to join.";
        for (local, peer, at_server, expected) in [
            (&with_mod, Manifest::default(), false, server_lacks),
            (&with_mod, Manifest::default(), true, client_lacks),
            // The older server, seen by the client and by the server itself.
            (&newer, older.clone(), false, different),
            (&older, newer.clone(), true, different),
        ] {
            let mut negotiation = Negotiation::new(local.clone());
            let error = negotiation.receive(Control::Offer(peer)).unwrap_err();
            let text = missing_mod(&negotiation, &error, at_server, &mods)
                .unwrap()
                .plain();
            assert_eq!(text.lines().next(), Some(expected));
            assert!(text.contains("incompatible payload smart_inventory:action"));
        }
        // The end without the mod can only name it by its namespace.
        for (at_server, expected) in [
            (
                false,
                "This server needs the mod smart_inventory. Install it or turn it on to join.",
            ),
            (
                true,
                "This server doesn't have the mod smart_inventory, and the mod only works if the server has it too. Turn the mod off to join.",
            ),
        ] {
            let mut negotiation = Negotiation::new(Manifest::default());
            let error = negotiation
                .receive(Control::Offer(with_mod.clone()))
                .unwrap_err();
            let text = missing_mod(&negotiation, &error, at_server, []).unwrap();
            assert_eq!(text.plain().lines().next(), Some(expected));
        }
    }

    #[test]
    fn the_newer_build_is_told_by_date_or_release() {
        let nightly = |date: &str| format!("Nightly {date} · 0c02067");
        assert_eq!(
            compare(&nightly("2026-11-18"), &nightly("2026-11-16")),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare("Snapshot 2026-11-13 · 1a2b3c4", &nightly("2026-11-16")),
            Some(Ordering::Less)
        );
        assert_eq!(compare("v0.2.10", "v0.2.9"), Some(Ordering::Greater));
        assert_eq!(
            compare("v0.1.9 (client 0.1.0)", "v0.2.0"),
            Some(Ordering::Less)
        );
        // Same day, a release against a nightly, or a build from source: nothing to tell.
        assert_eq!(
            compare(&nightly("2026-11-18"), "Nightly 2026-11-18 · 9f9f9f9"),
            None
        );
        assert_eq!(compare("v0.2.3", &nightly("2026-11-18")), None);
        assert_eq!(compare("0.2.0", "v0.2.3"), None);
    }
}
