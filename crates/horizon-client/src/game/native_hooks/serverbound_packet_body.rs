use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// A play packet a player's client sent, after `serverbound_packet` let it through: `player` is the
    /// sender's UUID, `packet` its type (the view `serverbound_packet` gets) and `body` its bytes after the id. Change `body` and
    /// the server handles the changed packet; set `canceled` and it is dropped. Server-side.
    pub(in crate::game) fn native_serverbound_packet_body(
        &mut self,
        player: u128,
        packet: &ClientPacket,
        body: &mut Vec<u8>,
        canceled: &mut bool,
    ) {
        self.fire_serverbound_packet_body(player, packet, body, canceled);
    }
}
