use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// The `client_chat_send` hook point.
    pub(in crate::game) fn native_client_chat_send(
        &mut self,
        call: mod_api::__private::ClientChatSendCall<'_>,
    ) {
        self.fire_client_chat_send(call);
    }
}
