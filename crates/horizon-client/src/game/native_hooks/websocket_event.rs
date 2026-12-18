use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// An event on the WebSocket `ticket` the mod `owner` opened with `websocket_open`: `token` is the value
    /// it was given and `event` what happened.
    pub(in crate::game) fn native_websocket_event(
        &mut self,
        owner: &str,
        ticket: WebSocketTicket,
        token: u64,
        event: &WebSocketEvent,
    ) {
        self.fire_websocket_event(owner, ticket, token, event);
    }
}
