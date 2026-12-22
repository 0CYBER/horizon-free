use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// The `client_chat_receive_overlay` hook point.
    pub(in crate::game) fn native_client_chat_receive_overlay(
        &mut self,
        call: mod_api::__private::ClientChatReceiveOverlayCall<'_>,
    ) {
        self.fire_client_chat_receive_overlay(call);
    }
}
