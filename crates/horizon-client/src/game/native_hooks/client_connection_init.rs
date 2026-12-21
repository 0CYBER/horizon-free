use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// A client connection finished configuration and its play handler is
    /// initialized (Fabric's `ClientPlayConnectionEvents.INIT`): before the
    /// play login is accepted, so before `client_player_logging_in` and
    /// before any level or local player exists for this connection.
    /// `reconfigured` is set when play begins anew after configuration.
    pub(in crate::game) fn native_client_connection_init(
        &mut self,
        external_server: bool,
        reconfigured: bool,
    ) {
        self.fire_client_connection_init(external_server, reconfigured);
    }
}
