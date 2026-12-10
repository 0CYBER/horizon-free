//! Mutes on the server side (docs/mutes.md): a muted player's chat and message commands reach nobody,
//! and they are told why in private. The list is `horizon_server_files::mutes`, set on dedicated
//! servers; the commands that change it are the gameplay's (`game/administration/mutes.rs`).
use super::{Hub, chat::now_millis};
use horizon_core::nbt::{JavaString, Tag};
use horizon_protocol::{
    packets::play::{self, Clientbound as C},
    text::literal,
};
use horizon_server_files::{duration::duration_text, mutes::Mute};

/// What a muted player reads: when they try to chat, and when they are muted.
pub fn muted_notice(mute: &Mute, now: i64) -> String {
    let time = match mute.until {
        // "2 more minutes".
        Some(until) => format!(
            "for {}",
            duration_text(until - now).replacen(' ', " more ", 1)
        ),
        None => "until an operator unmutes you".into(),
    };
    match &mute.reason {
        Some(why) => format!("You're muted {time}: {why}."),
        None => format!("You're muted {time}."),
    }
}

/// The notice in red.
fn red(text: &str) -> Tag {
    let mut t = literal(text);
    if let Tag::Compound(map) = &mut t {
        map.insert(
            JavaString::from("color"),
            Tag::String(JavaString::from("red")),
        );
    }
    t
}

impl Hub {
    /// Whether guest `i` is muted now.
    pub fn is_guest_muted(&self, i: usize) -> bool {
        let uuid = self.guests[i].uuid;
        self.mutes
            .as_ref()
            .is_some_and(|m| m.get(uuid, now_millis()).is_some())
    }

    /// Whether guest `i` is muted, telling them so: what they sent to chat goes nowhere.
    pub fn refuse_muted(&self, i: usize) -> bool {
        let (uuid, now) = (self.guests[i].uuid, now_millis());
        let Some(mute) = self.mutes.as_ref().and_then(|m| m.get(uuid, now)) else {
            return false;
        };
        self.guests[i].send(&C::SystemChat(play::SystemChat {
            content: red(&muted_notice(mute, now)),
            overlay: false,
        }));
        true
    }

    /// Mutes the player and tells them if they are here. False where the server keeps no mutes.
    pub fn mute(
        &mut self,
        uuid: u128,
        name: &str,
        until: Option<i64>,
        by: &str,
        reason: Option<String>,
    ) -> bool {
        let Some(mutes) = self.mutes.as_mut() else {
            return false;
        };
        mutes.mute(uuid, name, until, by, reason);
        let now = now_millis();
        if let Some(text) = mutes.get(uuid, now).map(|m| muted_notice(m, now)) {
            for g in self.guests.iter().filter(|g| g.uuid == uuid) {
                g.send(&C::SystemChat(play::SystemChat {
                    content: red(&text),
                    overlay: false,
                }));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_muted_player_reads_how_long_and_why() {
        let now = 1_000_000;
        let mute = |until, reason: Option<&str>| Mute {
            uuid: String::new(),
            name: "Ann".into(),
            until,
            by: Some("Op".into()),
            reason: reason.map(Into::into),
        };
        assert_eq!(
            muted_notice(&mute(Some(now + 61_000), None), now),
            "You're muted for 2 more minutes."
        );
        assert_eq!(
            muted_notice(&mute(None, Some("spam")), now),
            "You're muted until an operator unmutes you: spam."
        );
        assert_eq!(
            muted_notice(&mute(Some(now + 7_200_000), None), now),
            "You're muted for 2 more hours."
        );
    }
}
