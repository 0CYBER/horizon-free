use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// A request the mod `owner` made with `http_get` is answered: `ticket` is what `http_get` returned,
    /// `token` the value it was given and `outcome` the response or why there is none. At the start of the
    /// server tick after the one that found it done, after `native_server_tick`'s start phase.
    pub(in crate::game) fn native_http_response(
        &mut self,
        owner: &str,
        ticket: HttpTicket,
        token: u64,
        outcome: &HttpOutcome,
    ) {
        self.fire_http_response(owner, ticket, token, outcome);
    }
}
