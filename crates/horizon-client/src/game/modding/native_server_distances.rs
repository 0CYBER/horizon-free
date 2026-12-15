//! What a server mod reads of the tick times and sets of the view and simulation distance.
use super::Game;

impl Game<'_> {
    /// `MinecraftServer.getTickTimesNanos`.
    pub(super) fn tick_times(&self) -> Vec<u64> {
        self.clock.tick_times()
    }
    /// `PlayerList.getViewDistance`.
    pub(super) fn server_view_distance(&self) -> Option<i32> {
        Some(self.lan.as_ref()?.hub.config.view_distance)
    }
    /// `PlayerList.getSimulationDistance`.
    pub(super) fn server_simulation_distance(&self) -> Option<i32> {
        Some(self.lan.as_ref()?.hub.config.simulation_distance)
    }
    /// `MinecraftServer.isPublished`: true on a dedicated server and on an
    /// integrated server while open to LAN.
    pub(super) fn server_is_published(&self) -> bool {
        self.is_dedicated_server() || self.published_port().is_some()
    }
    /// `PlayerList.setViewDistance` on a dedicated server; the tickets read the settings.
    pub(super) fn server_set_view_distance(&mut self, distance: i32) -> bool {
        if !(2..=32).contains(&distance) || self.options.dedicated.is_none() || self.lan.is_none() {
            return false;
        }
        self.set_view_distance(distance);
        self.settings.render_distance = distance;
        true
    }
    /// `PlayerList.setSimulationDistance` on a dedicated server: no floor of 2, as vanilla's.
    pub(super) fn server_set_simulation_distance(&mut self, distance: i32) -> bool {
        if !(0..=32).contains(&distance) || self.options.dedicated.is_none() || self.lan.is_none() {
            return false;
        }
        self.set_simulation_distance(distance);
        self.settings.simulation_distance = distance;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_guest_turn_tests::with_guests;

    /// The tick times are the clock's 100; the distances are the hub's, set live on a dedicated
    /// server only, the view within 2 to 32 and the simulation within 0 to 32.
    #[test]
    #[ignore = "daily"]
    fn a_mod_reads_and_sets_the_servers_distances() {
        with_guests(|game| {
            game.clock = crate::clock::FixedStep::default();
            for took in [40_000_000, 51_000_000, 62_000_000] {
                game.clock.record(std::time::Duration::from_nanos(took));
            }
            let host: &dyn mod_api::ServerHost = game;
            let times = host.tick_times();
            assert_eq!(times.len(), 100);
            assert_eq!(times[..4], [40_000_000, 51_000_000, 62_000_000, 0]);
            assert_eq!(game.server_view_distance(), Some(2));
            assert_eq!(game.server_simulation_distance(), Some(2));
            assert!(!game.server_set_view_distance(6), "an integrated server");
            game.options.dedicated = Some(Vec::new());
            assert!(game.server_set_view_distance(6));
            assert!(game.server_set_simulation_distance(5));
            assert!(!game.server_set_view_distance(1));
            assert!(!game.server_set_simulation_distance(33));
            assert_eq!(game.server_view_distance(), Some(6));
            assert_eq!(game.server_simulation_distance(), Some(5));
            assert_eq!(game.settings.simulation_distance, 5);
            // Vanilla has no floor of 2 on the simulation distance.
            assert!(game.server_set_simulation_distance(1));
            assert_eq!(game.server_simulation_distance(), Some(1));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn the_server_is_published_while_open_to_lan() {
        use super::super::execution_role::ExecutionRole;
        use super::super::lan::LanSettings;

        with_guests(|game| {
            // `publish` needs an installed `Serving`, not just the dedicated flag.
            let _serving = crate::game::integrated::tests::install_serving(game, false);
            // Headless integrated server: `options.dedicated` is set, but execution role is still integrated.
            game.options.dedicated = Some(Vec::new());
            let host: &dyn mod_api::ServerHost = game;
            assert!(!host.server_is_published());

            let _port = game
                .publish(LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                })
                .expect("integrated server publishes to LAN");
            let host: &dyn mod_api::ServerHost = game;
            assert!(host.server_is_published());

            assert!(game.unpublish());
            let host: &dyn mod_api::ServerHost = game;
            assert!(!host.server_is_published());

            game.options.execution_role = ExecutionRole::DedicatedServer;
            let host: &dyn mod_api::ServerHost = game;
            assert!(host.server_is_published());
        });
    }
}
