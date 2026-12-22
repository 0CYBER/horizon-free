use super::*;

impl Game<'_> {
    /// `LevelEventHandler.levelEvent(event, pos, data)` is about to play: the mods hear it first.
    /// Client-side.
    pub(in crate::game) fn native_client_level_event(
        &self,
        call: mod_api::__private::ClientLevelEventCall,
    ) {
        self.fire_client_level_event(call);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_client_game;
    use mod_api::{ClientHost, ClientLevelEventEvent, Hooks, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    type Log = Arc<Mutex<Vec<(i32, [i32; 3], i32)>>>;

    /// Records each level event it hears.
    struct Events(Log);

    #[mod_api::__subscriptions]
    impl Hooks for Events {
        fn client_level_event(&self, _: &dyn ClientHost, event: &mut ClientLevelEventEvent) {
            self.0.lock().unwrap().push((
                event.event,
                [event.pos.x, event.pos.y, event.pos.z],
                event.data,
            ));
        }
    }

    /// A mod hears each level event the client plays, with its id, position and data.
    #[test]
    #[ignore = "daily"]
    fn a_mod_hears_each_level_event() {
        let log: Log = Arc::default();
        let mods: mod_api::Mods =
            vec![ModEntry::new("events", Box::new(Events(log.clone())))].into();
        with_mods(mods, || {
            with_client_game(|game| {
                game.level_event_at(1501, [3, 64, -2], 0);
                game.level_event_at(2001, [4, 65, 5], 1);
            });
        });
        assert_eq!(
            *log.lock().unwrap(),
            [(1501, [3, 64, -2], 0), (2001, [4, 65, 5], 1)]
        );
    }

    /// The integrated server's `Game` raises the same events and sends them on: only the client's
    /// own copy tells the mods, or single player would hear each twice.
    #[test]
    #[ignore = "daily"]
    fn the_integrated_server_does_not_tell_the_mods() {
        use crate::game::execution_role::ExecutionRole;
        use crate::game::native_entity_refs::tests::with_game_role;
        let log: Log = Arc::default();
        let mods: mod_api::Mods =
            vec![ModEntry::new("events", Box::new(Events(log.clone())))].into();
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        with_mods(mods, || {
            with_game_role(root, ExecutionRole::IntegratedServer, |game| {
                game.level_event_at(2001, [4, 65, 5], 1);
            });
        });
        assert!(log.lock().unwrap().is_empty());
    }
}
