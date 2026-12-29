use super::Game;

impl Game<'_> {
    /// A multiplayer join before its connector runs. Only the veto travels back.
    pub(in crate::game) fn native_client_connect_pre(
        &self,
        address: &str,
        name: Option<&str>,
        cancel: &mut bool,
    ) {
        self.fire_client_connect_pre(address, name, cancel);
    }
}
