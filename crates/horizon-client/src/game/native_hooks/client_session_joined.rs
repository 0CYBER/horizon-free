use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// A join the mod `owner` asked for with `session_join` is over: `ticket` is what the call returned,
    /// `token` the value it was given and `outcome` how it ended.
    pub(in crate::game) fn native_client_session_joined(
        &mut self,
        owner: &str,
        ticket: SessionJoinTicket,
        token: u64,
        outcome: &SessionJoinOutcome,
    ) {
        self.fire_client_session_joined(owner, ticket, token, outcome);
    }
}
