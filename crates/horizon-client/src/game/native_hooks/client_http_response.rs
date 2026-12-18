use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// A request the mod `owner` made with `client_http_get` is answered: `ticket` is what the call returned,
    /// `token` the value it was given and `outcome` the response or why there is none.
    pub(in crate::game) fn native_client_http_response(
        &mut self,
        owner: &str,
        ticket: HttpTicket,
        token: u64,
        outcome: &HttpOutcome,
    ) {
        self.fire_client_http_response(owner, ticket, token, outcome);
    }
}
