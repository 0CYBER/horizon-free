//! `player_handshake`: the game's half of a login connection's handshake, which a connection
//! thread queued for the mods (`horizon_client::lan::handshake_gate`).
use super::Game;
use horizon_client::lan::handshake_gate::Answer;
use horizon_client::text::Text;

impl Game<'_> {
    /// Tell the mods about the handshakes the connection threads are waiting on, and hand each
    /// connection the host the mods left or their refusal.
    pub(in crate::game) fn answer_handshakes(&mut self) {
        let Some(gate) = self.lan.as_ref().map(|host| &host.hub.lan.shared.handshake) else {
            return;
        };
        let asks = gate.take();
        for ask in asks {
            let mut host = ask.host.clone();
            let (mut cancel, mut reason): (bool, Option<Text>) = (false, None);
            let address = ask.address.map(|ip| ip.to_string()).unwrap_or_default();
            self.native_player_handshake(
                &mut host,
                i32::from(ask.port),
                ask.protocol,
                &address,
                &mut cancel,
                &mut reason,
            );
            let refusal = cancel.then(|| match reason {
                Some(text) => horizon_client::lan::data::component_nbt(&text.component()),
                None => horizon_protocol::text::translatable("multiplayer.disconnect.generic", &[]),
            });
            ask.answer(Answer { host, refusal });
        }
    }
}

impl Game<'_> {
    /// Tell the mods about the banned logins the connection threads are refusing
    /// (`player_login_refused`), and hand each connection the text a mod answered. Only a
    /// dedicated server has ban lists; the gate says each tick whether a mod listens.
    pub(in crate::game) fn answer_ban_screens(&mut self) {
        use super::dedicated::ban_screen::{BAN_SCREEN, Ban};
        if self.options.dedicated.is_none() {
            return;
        }
        BAN_SCREEN.set_listened(mod_api::__private::enabled_listened(
            mod_api::HookId::PlayerLoginRefused,
        ));
        for ask in BAN_SCREEN.take() {
            let ban = match &ask.ban {
                Ban::Player(ban) => {
                    mod_api::LoginBan::Player(super::native_player_moderation::api_ban(ban))
                }
                Ban::Ip(ban) => {
                    mod_api::LoginBan::Ip(super::native_player_moderation::api_ip_ban(ban))
                }
            };
            let mut message: Option<Text> = None;
            self.native_player_login_refused(
                ask.uuid,
                &ask.name,
                &ask.address.to_string(),
                &ban,
                &mut message,
            );
            ask.answer(
                message.map(|text| horizon_client::lan::data::component_nbt(&text.component())),
            );
        }
    }
}
