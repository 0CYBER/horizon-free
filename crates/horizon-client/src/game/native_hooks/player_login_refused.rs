use super::*;

impl Game<'_> {
    /// A dedicated server refused a login because a ban lists the player or their address:
    /// `ban` is the entry. A mod's answer replaces vanilla's refusal text; the refusal stands.
    pub(in crate::game) fn native_player_login_refused(
        &mut self,
        player: u128,
        name: &str,
        address: &str,
        ban: &mod_api::LoginBan,
        message: &mut Option<Text>,
    ) {
        self.fire_player_login_refused(player, name, address, ban, message);
    }
}
