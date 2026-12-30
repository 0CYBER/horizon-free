use super::*;

impl Game<'_> {
    /// The `client_chat_display` hook point: how the retained chat message `call.id` is shown,
    /// `call.display` as it is stored.
    pub(in crate::game) fn native_client_chat_display(
        &self,
        call: mod_api::__private::ClientChatDisplayCall<'_>,
    ) {
        self.fire_client_chat_display(call);
    }
}
