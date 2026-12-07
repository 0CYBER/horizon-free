//! The "Chat messages can't be verified" toast `ClientPacketListener.handleLogin` adds on a
//! server that doesn't enforce secure chat (`SystemToastId.UNSECURE_SERVER_WARNING`), once a
//! connection.
use super::Game;
use horizon_client::{text::Text, toasts::SystemToast};

/// `seenInsecureChatWarning` and the toast it led to.
#[derive(Default)]
pub(super) struct InsecureChatWarning {
    /// `seenInsecureChatWarning`: this connection showed the toast. A reconfiguration
    /// (`handleConfigurationStart`) and a transfer (`TransferState`) carry it along.
    seen: bool,
    /// `handleLogin` ran on a server's connection and the check is still to make: it waits for
    /// `canValidateProfileKeys()` when the server enforces secure chat and the keys aren't known yet.
    due: bool,
    /// The toast, in its `ToastManager` slot.
    pub(super) toast: Option<SystemToast>,
}

impl InsecureChatWarning {
    /// `ConnectScreen.startConnecting`: a transfer's `TransferState` carries
    /// `seenInsecureChatWarning`; any other connection starts without it.
    pub(super) fn connect(&mut self, transferring: bool) {
        self.due = false;
        if !transferring {
            self.seen = false;
        }
    }
    /// `handleLogin`: the check runs on a connection with `ServerData` (not single player's own
    /// server) that hasn't shown the toast.
    pub(super) fn logged_in(&mut self, server_data: bool) {
        self.due = server_data && !self.seen;
    }
    /// `handleLogin`'s `!enforcesSecureChat()` check, with the client's `enforcesSecureChat()`
    /// (None: not known yet). The toast to add, at most once a connection.
    pub(super) fn take_due(&mut self, enforces: Option<bool>) -> Option<SystemToast> {
        if !self.due {
            return None;
        }
        let enforces = enforces?;
        self.due = false;
        if enforces {
            return None;
        }
        self.seen = true;
        Some(
            SystemToast::new(
                Text::tr("multiplayer.unsecureserver.toast.title", &[]),
                Some(Text::tr("multiplayer.unsecureserver.toast", &[])),
            )
            .with_display_time(SystemToast::LONG_DISPLAY_TIME),
        )
    }
}

impl Game<'_> {
    /// `ClientPacketListener.handleLogin`: on a server's connection that doesn't enforce secure
    /// chat, the `UNSECURE_SERVER_WARNING` toast, once. Runs at login and on every frame after,
    /// for a check still waiting on the services' keys.
    pub(super) fn add_insecure_chat_toast(&mut self) {
        let Some(remote) = self.remote.as_ref() else {
            return;
        };
        let Some(toast) = self
            .insecure_chat
            .take_due(remote.client_enforces_secure_chat())
        else {
            return;
        };
        if let Some(toast) = self.add_system_toast(toast) {
            self.insecure_chat.toast = Some(toast);
        }
    }
    /// `handleLogin`'s `serverData != null`: a server joined from the server list, a direct
    /// connection, LAN or a transfer, not single player's own server (or a replay). A
    /// splitscreen guest in the host's world joins it by memory, as `"local"` too; one on the
    /// host's server has that server's data, as its own client would.
    pub(super) fn connection_has_server_data(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| {
            !matches!(remote.session.address.as_str(), "local" | "studio-replay")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(warning: &mut InsecureChatWarning, enforces: Option<bool>) -> bool {
        warning.take_due(enforces).is_some()
    }

    #[test]
    fn the_toast_shows_once_a_connection_on_a_server_that_does_not_enforce_secure_chat() {
        let mut warning = InsecureChatWarning::default();
        // Single player's own server has no ServerData.
        warning.connect(false);
        warning.logged_in(false);
        assert!(!shown(&mut warning, Some(false)));

        // A server that enforces secure chat, keys known: no toast, and none later.
        warning.connect(false);
        warning.logged_in(true);
        assert!(!shown(&mut warning, Some(true)));
        assert!(!shown(&mut warning, Some(false)));

        // The keys still on their way: the check waits for them, then shows it
        // (canValidateProfileKeys() false makes enforcesSecureChat() false).
        warning.connect(false);
        warning.logged_in(true);
        assert!(!shown(&mut warning, None));
        assert!(shown(&mut warning, Some(false)));
        assert!(!shown(&mut warning, Some(false)));

        // A reconfiguration logs in again on the same connection: seen, no toast.
        warning.logged_in(true);
        assert!(!shown(&mut warning, Some(false)));
        // A transfer carries the flag (TransferState).
        warning.connect(true);
        warning.logged_in(true);
        assert!(!shown(&mut warning, Some(false)));
        // A new connection starts without it.
        warning.connect(false);
        warning.logged_in(true);
        let toast = warning.take_due(Some(false)).expect("the toast");
        assert_eq!(toast.display_time(), SystemToast::LONG_DISPLAY_TIME);
    }
}
