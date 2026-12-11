use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// A play packet of an id a mod watches (`watch_outgoing_packets`) is about to be sent to the player `player` (their UUID): `packet_id` is its
    /// protocol id, `packet` its type (a custom payload also exposes its channel and bytes),
    /// `from_mod` whether a mod's hook was running when it was sent (a send a mod made, or one the
    /// game made for it) and `body` the bytes after the id. Change `body` and the player is sent the changed packet; set
    /// `canceled` and it is not sent. Ruled on once a tick, before the tick hands the packets over,
    /// in the order sent, together with what was sent to the player after it that tick. Server-side, for every player of the world.
    pub(in crate::game) fn native_server_packet(
        &mut self,
        player: u128,
        packet_id: i32,
        packet: &ClientPacket,
        from_mod: bool,
        body: &mut Vec<u8>,
        canceled: &mut bool,
    ) {
        self.fire_server_packet(player, packet_id, packet, from_mod, body, canceled);
    }
}
