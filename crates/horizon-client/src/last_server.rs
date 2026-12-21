//! The multiplayer server this window connected to last, which splitscreen players join and the
//! friends service's presence names, and the connection's lifecycle as the hooks of the layers
//! above hear it (`horizon_hooks`: connecting, joined, left, ended). A hook may plan another
//! attempt when a connection ends; the Disconnected screen shows its countdown ([`offer`]).
use crate::{multiplayer, net, title};
use horizon_hooks::{Ended, Reconnect, Server, engine};

/// Why the last connection ended, coarse enough for a mod to decide whether a
/// reconnect is sensible. The reason text carries the detail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisconnectKind {
    /// The player left on purpose.
    UserQuit,
    /// The server removed the player: a kick, a ban, or a whitelist refusal.
    Kicked,
    /// The server closed, is restarting, or the attempt timed out: retryable.
    ServerClosed,
    /// The connection itself failed.
    NetworkError,
    /// Anything else.
    Other,
}

/// The last disconnect as the mod API reads it: the reason as shown to the
/// player, the server address, and the coarse kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastDisconnect {
    /// The reason as shown to the player; empty for a user quit.
    pub reason: String,
    /// The server address, when there was one.
    pub address: Option<String>,
    /// The coarse kind.
    pub kind: DisconnectKind,
}

/// Classify a disconnect from its reason, translation key, and origin. Keys
/// decide when known; the key and text lists are shared with `reconnect`.
fn classify(reason: &str, key: Option<&str>, from_server: bool) -> DisconnectKind {
    use crate::reconnect::{NEVER_KEYS, NEVER_WORDS, RETRY_KEYS, RETRY_WORDS};
    if key.is_some_and(|k| {
        k == "disconnect.loginFailedInfo" || NEVER_KEYS.iter().any(|base| k.starts_with(base))
    }) {
        return DisconnectKind::Kicked;
    }
    if key.is_some_and(|k| RETRY_KEYS.iter().any(|base| k.starts_with(base))) {
        return DisconnectKind::ServerClosed;
    }
    let r = reason.to_lowercase();
    if NEVER_WORDS.iter().any(|w| r.contains(w)) {
        return DisconnectKind::Kicked;
    }
    if RETRY_WORDS.iter().any(|w| r.contains(w)) {
        return DisconnectKind::ServerClosed;
    }
    if !from_server {
        return DisconnectKind::NetworkError;
    }
    DisconnectKind::Other
}

/// What the window knows of its last server. Forgotten when the player leaves it, or when a
/// connection ends with no attempt planned. The last disconnect's facts are
/// kept separately for the disconnected screen, until a new connection starts.
#[derive(Debug, Default)]
pub struct LastServer {
    address: Option<String>,
    lan: bool,
    last_disconnect: Option<LastDisconnect>,
    /// The open connection joined from Realms: `ServerData.isRealm` for the friends service's
    /// presence status.
    pub realm: bool,
}

impl LastServer {
    /// A connection to a multiplayer server starts.
    pub fn connecting(&mut self, address: &str, name: &str, lan: bool) {
        self.address = Some(address.to_owned());
        self.lan = lan;
        self.last_disconnect = None;
        engine::connecting(&Server::new(address, name, lan));
    }
    /// The server let the player in.
    pub fn joined(&self) {
        engine::joined();
    }
    /// The player left on purpose.
    pub fn left(&mut self) {
        self.last_disconnect = Some(LastDisconnect {
            reason: String::new(),
            address: self.address.clone(),
            kind: DisconnectKind::UserQuit,
        });
        self.forget();
        engine::left();
    }
    /// The connection ended: the attempt a hook plans, if any.
    pub fn ended(
        &mut self,
        reason: &str,
        key: Option<&str>,
        from_server: bool,
    ) -> Option<Reconnect> {
        self.last_disconnect = Some(LastDisconnect {
            reason: reason.to_owned(),
            address: self.address.clone(),
            kind: classify(reason, key, from_server),
        });
        let plan = engine::ended(&Ended::new(reason, key, from_server));
        if plan.is_none() {
            self.forget();
        }
        plan
    }
    fn forget(&mut self) {
        self.address = None;
        self.lan = false;
    }
    /// The server's address, while the window keeps it.
    pub fn address(&self) -> Option<&str> {
        self.address.as_deref()
    }
    /// That server was found on the local network.
    pub fn lan(&self) -> bool {
        self.lan
    }
    /// The last disconnect's facts, until a new connection starts.
    pub fn last_disconnect(&self) -> Option<&LastDisconnect> {
        self.last_disconnect.as_ref()
    }
}

/// Shows a planned attempt's countdown on the Disconnected screen.
pub fn offer(title: Option<&mut title::Title>, plan: Option<Reconnect>) {
    let Some(plan) = plan else {
        return;
    };
    if let Some(title) = title
        && let title::Mode::Multiplayer(multiplayer::Screen::Disconnected { retry, .. }) =
            &mut title.mode
    {
        log::info!(
            "Horizon: reconnecting to {} in {} s",
            net::shown_address(&plan.address),
            plan.seconds_left(std::time::Instant::now())
        );
        *retry = Some(plan);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_is_forgotten_when_left_or_lost_without_a_plan() {
        let mut last = LastServer::default();
        last.connecting("example.org", "Player", true);
        assert_eq!((last.address(), last.lan()), (Some("example.org"), true));
        // No hook plans an attempt in this test process.
        assert_eq!(last.ended("Timed out", None, false), None);
        assert_eq!((last.address(), last.lan()), (None, false));
        last.connecting("example.org:25566", "Player", false);
        last.left();
        assert_eq!(last.address(), None);
    }

    #[test]
    fn the_last_disconnect_keeps_reason_address_and_kind() {
        let mut last = LastServer::default();
        assert_eq!(last.last_disconnect(), None);
        last.connecting("play.example.net:25565", "Player", false);
        last.ended(
            "Server closed",
            Some("multiplayer.disconnect.server_shutdown"),
            true,
        );
        let ended = last.last_disconnect().unwrap();
        assert_eq!(ended.reason, "Server closed");
        assert_eq!(ended.address.as_deref(), Some("play.example.net:25565"));
        assert_eq!(ended.kind, DisconnectKind::ServerClosed);
        // A new connection clears the stale facts.
        last.connecting("play.example.net:25565", "Player", false);
        assert_eq!(last.last_disconnect(), None);
        // Leaving on purpose is distinguishable from a kick.
        last.left();
        assert_eq!(
            last.last_disconnect().map(|d| d.kind),
            Some(DisconnectKind::UserQuit)
        );
        last.connecting("play.example.net", "Player", false);
        last.ended(
            "Kicked by an operator",
            Some("multiplayer.disconnect.kicked"),
            true,
        );
        assert_eq!(
            last.last_disconnect().map(|d| d.kind),
            Some(DisconnectKind::Kicked)
        );
        last.connecting("play.example.net", "Player", false);
        last.ended("Connection reset by peer", None, false);
        assert_eq!(
            last.last_disconnect().map(|d| d.kind),
            Some(DisconnectKind::NetworkError)
        );
    }

    #[test]
    fn classify_mirrors_reconnect_allowed_lists() {
        assert_eq!(
            classify(
                "Server restarting soon",
                Some("disconnect.loginFailedInfo.invalidSession"),
                true
            ),
            DisconnectKind::Kicked
        );
        assert_eq!(
            classify("You are banned. Server restarting soon", None, true),
            DisconnectKind::Kicked
        );
        assert_eq!(
            classify(
                "Authentication servers are down",
                Some("disconnect.loginFailedInfo.serversUnavailable"),
                true
            ),
            DisconnectKind::ServerClosed
        );
        assert_eq!(
            classify("Invalid session", None, true),
            DisconnectKind::Kicked
        );
    }
}
