//! Private custom-book connection state and client network services.
use super::Game;
use super::native_udp_socket::StdUdpSocket;
use mod_api::{
    MAX_UDP_SOCKETS_PER_MOD, SendPacketError, ServerboundPlayPacket, UdpDatagramSocket, UdpRefusal,
    UdpSocketRef,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
#[derive(Default)]
pub(super) struct NativeNet {
    pub(super) placement: super::native_book_placement::State,
    pub(super) book_connections:
        HashMap<u32, horizon_client::recipe_book::settings_connection::Connection>,
    pub(super) book_view: horizon_client::recipe_book::settings_sync::ClientView,
    pub(super) book_request: u64,
    pub(super) book_ready: bool,
    pub(super) book_retry_at: Option<std::time::Instant>,
    /// A mod's `disconnect` (its reason, if any), carried out at the end of the frame.
    pub(super) leave: Option<super::native_disconnect::LeaveRequest>,
    /// Payloads staged from a shared (`&dyn ClientHost`) hook, drained each client tick
    /// by `Game::flush_shared_payloads`.
    pub(super) shared_payloads:
        super::payload_transport::SharedQueue<super::payload_transport::Deferred>,
    /// Open mod UDP sockets (`open_udp_socket`), by owning mod; weak so a dropped handle
    /// closes its socket, and the game can close the rest on disconnect.
    pub(super) udp_sockets: Mutex<Vec<(String, Weak<dyn UdpDatagramSocket>)>>,
}

impl Game<'_> {
    /// A mod's chat line or command (`/` first), sent as `send_chat` sends
    /// it (ClientPacketListener.sendChat / sendCommand), to any server: no
    /// chat history, and no client chat event (vanilla's `ClientChatEvent`
    /// comes only from ChatScreen). An error when the player isn't in a
    /// server's play state or the Chat option blocks the message. API
    /// 404.
    pub(super) fn send_chat(&mut self, message: &str) -> Result<(), String> {
        let Some(remote) = self.remote.as_ref() else {
            return Err("not connected to a server".into());
        };
        // A server that reconfigures the player has them out of the play state.
        if !remote.joined || remote.reconfiguring.is_some() {
            return Err("the player has not joined yet".into());
        }
        let message = message.trim();
        if message.is_empty() {
            return Err("the message is empty".into());
        }
        if !self.chat_abilities().allows(message) {
            return Err("the Chat option blocks this message".into());
        }
        self.send_signed_chat_input(message);
        Ok(())
    }

    /// Opens the chat screen with `text` typed in and the cursor at its end,
    /// as T and / open it (`ChatScreen` with its initial text): a command
    /// macro can fill in `/tp ` for the player to finish. Nothing is sent; the
    /// player edits and sends it, or presses Escape. The box keeps its limit
    /// (256 characters) and its character filter. An error with no player in a
    /// world, or while another screen is open. API @API:open_chat@.
    pub(super) fn open_chat(&mut self, text: &str) -> Result<(), String> {
        if self.player.is_none() {
            return Err("no player in a world".into());
        }
        if self.screen != super::Screen::Playing {
            return Err("another screen is open".into());
        }
        self.begin_chat_screen(text, false);
        Ok(())
    }

    /// Validate and reserve a vanilla packet for root-commit publication on this
    /// exact physical protocol incarnation. Registered and engine-reserved
    /// channels require their payload/service API; unrelated plugin payloads
    /// retain vanilla's discard-codec limit. No local effects are applied. API 409.
    pub(super) fn send_packet(
        &mut self,
        packet: ServerboundPlayPacket,
    ) -> Result<(), SendPacketError> {
        let remote = self.remote.as_ref().ok_or(SendPacketError::NotConnected)?;
        if !remote.joined || remote.reconfiguring.is_some() {
            return Err(SendPacketError::NotInPlay);
        }
        let moved = crate::game::remote::SentPose::of_mod_packet(&packet);
        let prepared = remote.session.prepare_mod_packet(packet)?;
        self.after_commit(super::transactions::After::Packet(
            prepared,
            moved.map(Box::new),
        ));
        Ok(())
    }

    /// For a client mod: opens a UDP datagram socket on an ephemeral port. Needs the
    /// calling mod's own `[native] udp_socket` declaration.
    pub(super) fn open_udp_socket(&self) -> Result<UdpSocketRef, UdpRefusal> {
        let Some(owner) = mod_api::content::crash::current_native_mod() else {
            return Err(UdpRefusal::Unavailable);
        };
        if self.native_grant(|native| native.udp_socket).is_none() {
            return Err(UdpRefusal::NotPermitted);
        }
        let mut sockets = self.native_net.udp_sockets.lock().unwrap();
        sockets.retain(|(_, weak)| weak.upgrade().is_some_and(|socket| !socket.is_closed()));
        if sockets.iter().filter(|(id, _)| *id == owner).count() >= MAX_UDP_SOCKETS_PER_MOD {
            return Err(UdpRefusal::TooManySockets);
        }
        let socket: UdpSocketRef = StdUdpSocket::bind()?;
        sockets.push((owner.to_owned(), Arc::downgrade(&socket)));
        Ok(socket)
    }

    /// Close every mod UDP socket; called when the client disconnects or a world closes,
    /// so no socket survives either.
    pub(super) fn close_udp_sockets(&self) {
        if let Ok(mut sockets) = self.native_net.udp_sockets.lock() {
            for (_, weak) in sockets.drain(..) {
                if let Some(socket) = weak.upgrade() {
                    socket.close();
                }
            }
        }
    }

    /// Close and forget UDP sockets held by disabled mods, keeping other owners' sockets.
    pub(super) fn close_udp_sockets_of_disabled(
        &self,
        disabled: &std::collections::BTreeSet<String>,
    ) {
        if let Ok(mut sockets) = self.native_net.udp_sockets.lock() {
            sockets.retain(|(owner, weak)| {
                if !disabled.contains(owner) {
                    return true;
                }
                if let Some(socket) = weak.upgrade() {
                    socket.close();
                }
                false
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::{run_fresh_cases, with_client_game};
    use super::{SendPacketError, ServerboundPlayPacket};
    use horizon_protocol::{buf::Writer, connection::Pipe};
    use mod_api::Identifier;

    /// A joined flag cannot manufacture a physical transport. Packet codec,
    /// reservation, and framing cases live in net::mod_packet_tests.
    #[test]
    #[ignore = "daily"]
    fn mod_packets_require_joined_player_and_physical_transport() {
        if run_fresh_cases(
            "game::native_net::tests::mod_packets_require_joined_player_and_physical_transport",
            "HORIZON_PACKET_GUARD_CHILD",
            &["guards"],
        ) {
            return;
        }
        with_client_game(|game| {
            let packet = || {
                let mut body = Writer::new();
                body.string("voicechat:request_secret");
                body.bytes(&[1, 2, 3, 4]);
                ServerboundPlayPacket::new(
                    Identifier::parse("minecraft:custom_payload").unwrap(),
                    body.data,
                )
            };
            assert_eq!(
                game.send_packet(packet()),
                Err(SendPacketError::NotConnected)
            );
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "PacketTest").unwrap();
            assert_eq!(game.send_packet(packet()), Err(SendPacketError::NotInPlay));
            // Deliberately inconsistent actor state: no handshake has installed
            // a writer. Acceptance must still require the physical provider.
            game.remote.as_mut().unwrap().joined = true;
            assert_eq!(
                game.send_packet(packet()),
                Err(SendPacketError::NotConnected)
            );
        });
    }
}
