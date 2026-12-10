//! Mutes (docs/mutes.md), a Horizon extra for dedicated servers: operators of level 3 (`/ban`'s level)
//! and the console mute and unmute players with `/mute`, `/tempmute`, `/mutelist` and `/unmute`. A muted
//! player's chat and message commands are refused (`horizon_client::lan::hub::mutes`).
use super::lan::LanHost;
use super::{Game, dedicated};
use horizon_client::text::Text;
use horizon_core::nbt::Tag;
use horizon_protocol::packets::play::{self, Clientbound as C};
use horizon_protocol::text::translatable;
use horizon_server_files::duration::{
    DurationUnit, duration_parts, duration_text, now_millis, parse_duration,
};

/// A moderation reply retains its translation component for each client's language.
#[derive(Debug, PartialEq)]
pub(super) struct Reply(Text);

impl Reply {
    pub(super) fn translated(key: &str, args: &[Text]) -> Self {
        Self(Self::translation(key, args))
    }

    /// Vanilla clients lack Horizon's keys, so preserve a readable fallback too.
    pub(super) fn translation(key: &str, args: &[Text]) -> Text {
        if key.starts_with("horizon.") {
            static ENGLISH: std::sync::OnceLock<horizon_client::lang::Language> =
                std::sync::OnceLock::new();
            let english =
                ENGLISH.get_or_init(|| horizon_client::lang::Language::load(&[], "en_us"));
            Text::translate_with_fallback(key, english.get(key).unwrap_or(key), args)
        } else {
            Text::translate(key, args)
        }
    }

    pub(super) fn no_player() -> Self {
        Self::translated("argument.entity.notfound.player", &[])
    }

    pub(super) fn already_banned() -> Self {
        Self::translated("commands.ban.failed", &[])
    }

    pub(super) fn duration(millis: i64) -> Text {
        let (count, unit) = duration_parts(millis);
        let key = match (unit, count == 1) {
            (DurationUnit::Minute, true) => "horizon.moderation.duration.minute",
            (DurationUnit::Minute, false) => "horizon.moderation.duration.minutes",
            (DurationUnit::Hour, true) => "horizon.moderation.duration.hour",
            (DurationUnit::Hour, false) => "horizon.moderation.duration.hours",
            (DurationUnit::Day, true) => "horizon.moderation.duration.day",
            (DurationUnit::Day, false) => "horizon.moderation.duration.days",
        };
        Self::translation(key, &[Text::literal(count.to_string())])
    }

    pub(super) fn with_reason(self, reason: Option<&str>) -> Self {
        match reason {
            Some(reason) => Self::translated(
                "horizon.moderation.reason",
                &[self.0, Text::literal(reason)],
            ),
            None => self,
        }
    }

    pub(super) fn tag(&self) -> Tag {
        horizon_client::lan::data::component_nbt(&self.0.component())
    }

    pub(super) fn text(&self) -> Text {
        self.0.clone()
    }
}

/// The operator level the mute commands need, as `/ban`'s.
const MUTE_LEVEL: u8 = 3;

/// The commands of `mute_command`.
pub(super) const MUTE_COMMANDS: [&str; 4] = ["mute", "tempmute", "mutelist", "unmute"];

/// The mute commands as operators' clients get them in the command tree (`command_tree`'s usages).
pub(super) const MUTE_USAGES: [&str; 4] = [
    "mute <player:player> [duration_and_reason:text]",
    "tempmute <player:player> <duration:word> [reason:text]",
    "mutelist",
    "unmute <player:player>",
];

/// `/mute <player> [duration] [reason]` (`words`, the command first): how long, when the word after
/// the name is a duration (`10m`, `2h`, `1d`; none: until `/unmute`), and the index the reason starts at.
fn mute_time(words: &[&str]) -> (Option<i64>, usize) {
    match words.get(2).and_then(|w| parse_duration(w)) {
        Some(ms) => (Some(ms), 3),
        None => (None, 2),
    }
}

impl Game<'_> {
    /// Whether guest `i`'s command may run: false for a muted player's message command (`/msg`,
    /// `/me`, `/say`, `/teammsg`...), who is told why.
    pub(super) fn command_allowed_if_muted(&mut self, i: usize, command: &str) -> bool {
        let Some(permission) = self
            .lan
            .as_ref()
            .filter(|host| host.hub.is_guest_muted(i))
            .map(|host| host.hub.guests[i].permission)
        else {
            return true;
        };
        if self.signable_arguments(permission, command).is_empty() {
            return true;
        }
        !self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.refuse_muted(i))
    }

    /// A mute command from a guest: operators of level 3 (`/ban`'s); vanilla's unknown command for
    /// the others.
    pub(super) fn guest_mute_command(&mut self, host: &mut LanHost, conn: u32, words: &[&str]) {
        let Some(g) = host.hub.guest(conn) else {
            return;
        };
        let (permission, by) = (g.permission, g.name.clone());
        let replies = if permission < MUTE_LEVEL {
            vec![translatable("command.unknown.command", &[])]
        } else {
            let words: Vec<&str> = words.iter().copied().filter(|w| !w.is_empty()).collect();
            self.mute_command(host, &words, &by)
                .iter()
                .map(Reply::tag)
                .collect()
        };
        for content in replies {
            host.hub.send_to(
                conn,
                &C::SystemChat(play::SystemChat {
                    content,
                    overlay: false,
                }),
            );
        }
    }

    /// `/mute <player> [reason]`, `/tempmute <player> <duration> [reason]`, `/mutelist` and
    /// `/unmute <player>` (`words`, the command first) by `by`: the lines to answer.
    pub(super) fn mute_command(
        &mut self,
        host: &mut LanHost,
        words: &[&str],
        by: &str,
    ) -> Vec<Reply> {
        let reason = |from: usize| (words.len() > from).then(|| words[from..].join(" "));
        match words {
            ["mutelist"] => {
                let now = now_millis();
                let mutes = host
                    .hub
                    .mutes
                    .as_ref()
                    .map_or_else(Vec::new, |m| m.active(now));
                if mutes.is_empty() {
                    return vec![Reply::translated("horizon.moderation.mutelist.empty", &[])];
                }
                let mut lines = vec![Reply::translated(
                    "horizon.moderation.mutelist.count",
                    &[Text::literal(mutes.len().to_string())],
                )];
                for m in mutes {
                    // The file's older entries may not say who.
                    let by = Text::literal(m.by.as_deref().unwrap_or("Server"));
                    let until = m.until.map_or_else(
                        || Reply::translation("horizon.moderation.until_unmuted", &[]),
                        |u| {
                            Reply::translation(
                                "horizon.moderation.remaining",
                                &[Reply::duration(u - now)],
                            )
                        },
                    );
                    lines.push(
                        Reply::translated(
                            "horizon.moderation.mutelist.entry",
                            &[Text::literal(&m.name), by, until],
                        )
                        .with_reason(m.reason.as_deref()),
                    );
                }
                lines
            }
            ["unmute", name] => vec![self.unmute(host, name, by)],
            ["mute", name, ..] => {
                let (time, from) = mute_time(words);
                vec![self.mute(host, name, time, reason(from), by)]
            }
            ["tempmute", name, time, ..] => match parse_duration(time) {
                Some(ms) => vec![self.mute(host, name, Some(ms), reason(3), by)],
                None => vec![Reply::translated(
                    "horizon.moderation.invalid_duration",
                    &[Text::literal(*time)],
                )],
            },
            ["mute", ..] => vec![Reply::translated("horizon.moderation.usage.mute", &[])],
            ["tempmute", ..] => vec![Reply::translated("horizon.moderation.usage.tempmute", &[])],
            ["unmute", ..] => vec![Reply::translated("horizon.moderation.usage.unmute", &[])],
            _ => vec![Reply::translated("horizon.moderation.usage.mutelist", &[])],
        }
    }

    /// Mutes `name` for `time` milliseconds (`None`: until `/unmute`), logged; what to answer.
    fn mute(
        &mut self,
        host: &mut LanHost,
        name: &str,
        time: Option<i64>,
        reason: Option<String>,
        by: &str,
    ) -> Reply {
        // A player here, else one the server has seen (the user cache).
        let user = host
            .hub
            .guests
            .iter()
            .find(|g| g.name.eq_ignore_ascii_case(name))
            .map(|g| (g.uuid, g.name.clone()))
            .or_else(|| self.resolve_name(name).map(|u| (u.id, u.name)));
        let Some((uuid, name)) = user else {
            return Reply::no_player();
        };
        let until = time.map(|ms| now_millis() + ms);
        let what = time.map_or_else(
            || "until unmuted".into(),
            |ms| format!("for {}", duration_text(ms)),
        );
        let why = reason
            .as_deref()
            .map(|r| format!(": {r}"))
            .unwrap_or_default();
        host.hub.mute(uuid, &name, until, by, reason.clone());
        dedicated::log("INFO", &format!("[mute] {by} muted {name} {what}{why}"));
        let until = time.map_or_else(
            || Reply::translation("horizon.moderation.until_unmuted", &[]),
            |ms| Reply::translation("horizon.moderation.for_duration", &[Reply::duration(ms)]),
        );
        Reply::translated("horizon.moderation.muted", &[Text::literal(name), until])
            .with_reason(reason.as_deref())
    }

    /// Lifts `name`'s mute, logged; what to answer.
    pub(super) fn unmute(&mut self, host: &mut LanHost, name: &str, by: &str) -> Reply {
        match host.hub.mutes.as_mut().and_then(|m| m.unmute(name)) {
            Some(name) => {
                dedicated::log("INFO", &format!("[mute] {by} unmuted {name}"));
                Reply::translated("horizon.moderation.unmuted", &[Text::literal(name)])
            }
            None => Reply::translated("horizon.moderation.not_muted", &[Text::literal(name)]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanillas_messages_go_out_as_its_translation_keys() {
        for (reply, key) in [
            (Reply::no_player(), "argument.entity.notfound.player"),
            (Reply::already_banned(), "commands.ban.failed"),
        ] {
            assert_eq!(reply.tag(), translatable(key, &[]));
            assert_eq!(reply.text().translation_key(), Some(key));
        }
    }

    #[test]
    fn horizons_replies_keep_nested_translation_components() {
        let reply = Reply::translated(
            "horizon.moderation.muted",
            &[
                Text::literal("Steve"),
                Reply::translation(
                    "horizon.moderation.for_duration",
                    &[Reply::duration(61_000)],
                ),
            ],
        )
        .with_reason(Some("literal reason"));
        let component = reply.text().component();
        assert_eq!(component["translate"], "horizon.moderation.reason");
        assert_eq!(
            component["with"][0]["translate"],
            "horizon.moderation.muted"
        );
        assert_eq!(
            component["with"][0]["with"][1]["with"][0]["translate"],
            "horizon.moderation.duration.minutes"
        );
        assert_eq!(component["with"][1]["text"], "literal reason");
        assert_eq!(
            reply.tag(),
            horizon_client::lan::data::component_nbt(&component)
        );
    }

    #[test]
    fn clients_can_translate_nested_replies_or_use_the_fallback() {
        use horizon_client::lang::{self, Language};
        lang::scoped(Language::load(&[], "en_us"), || {
            let reply = Reply::translated(
                "horizon.moderation.muted",
                &[
                    Text::literal("Steve"),
                    Reply::translation(
                        "horizon.moderation.for_duration",
                        &[Reply::duration(61_000)],
                    ),
                ],
            )
            .with_reason(Some("reason %s"));
            let wire = reply.tag();
            assert_eq!(
                horizon_protocol::text::plain(&wire, &Default::default()),
                "Muted Steve for 2 minutes: reason %s"
            );
            let language = [
                (
                    "horizon.moderation.reason".to_owned(),
                    "%1$s (%2$s)".to_owned(),
                ),
                (
                    "horizon.moderation.muted".to_owned(),
                    "M %2$s %1$s".to_owned(),
                ),
                (
                    "horizon.moderation.for_duration".to_owned(),
                    "D %s".to_owned(),
                ),
                (
                    "horizon.moderation.duration.minutes".to_owned(),
                    "%s min_local".to_owned(),
                ),
            ]
            .into_iter()
            .collect();
            assert_eq!(
                horizon_protocol::text::plain(&wire, &language),
                "M D 2 min_local Steve (reason %s)"
            );
        });
    }

    #[test]
    fn bundled_languages_resolve_the_reply_on_the_receiving_client() {
        use horizon_client::lang::{self, Language};
        lang::scoped(Language::load(&[], "en_us"), || {
            let reply = Reply::translated(
                "horizon.moderation.muted",
                &[
                    Text::literal("Steve"),
                    Reply::translation(
                        "horizon.moderation.for_duration",
                        &[Reply::duration(61_000)],
                    ),
                ],
            )
            .with_reason(Some("reason %s"));
            for (code, expected) in [
                (
                    "fr_fr",
                    "Steve a été réduit au silence pour 2 minutes : reason %s",
                ),
                (
                    "de_de",
                    "Steve wurde für 2 Minuten stummgeschaltet: reason %s",
                ),
                (
                    "es_es",
                    "Se ha silenciado a Steve durante 2 minutos: reason %s",
                ),
            ] {
                let language = Language::load(&[], code);
                assert_eq!(
                    horizon_protocol::text::plain(&reply.tag(), language.map()),
                    expected,
                    "{code}"
                );
            }
        });
    }

    #[test]
    fn mute_takes_a_duration_after_the_name_or_mutes_until_unmuted() {
        assert_eq!(mute_time(&["mute", "Steve"]), (None, 2));
        assert_eq!(mute_time(&["mute", "Steve", "spamming", "chat"]), (None, 2));
        assert_eq!(
            mute_time(&["mute", "Steve", "1h", "spam"]),
            (Some(3_600_000), 3)
        );
        assert_eq!(mute_time(&["mute", "Steve", "30m"]), (Some(1_800_000), 3));
        // Not a duration: the word starts the reason.
        assert_eq!(mute_time(&["mute", "Steve", "0m", "spam"]), (None, 2));
    }
}
