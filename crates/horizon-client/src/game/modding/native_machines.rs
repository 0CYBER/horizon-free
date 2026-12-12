// game-module-cfg: test
//! The borrowed-resources server fixture the tests carried over from Horizon
//! main call (`native_machines::tests::server_game(resources)`): the caller
//! owns the loaded resources in the slot declared before the returned game, so
//! both drop together at the end of the caller's scope.
pub(in crate::game) mod tests {

    /// A server's game on the prepared resources: nobody is playing, and the chunk at the origin
    /// is loaded.
    pub(in crate::game) fn server_game<'a>(
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    ) -> crate::game::Game<'a> {
        crate::game::game_tests::tests::server_game(resources)
    }
}
