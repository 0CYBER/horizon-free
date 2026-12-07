//! The tick's spare time, as mods read it (`MinecraftServer.haveTime`).
use super::Game;
use std::time::Instant;

impl Game<'_> {
    /// `MinecraftServer.haveTime`: the current server tick has not reached the
    /// moment the next one is due. A client, and a server outside a scheduled
    /// tick, always has time, as NeoForge's client `LevelTickEvent.hasTime` does.
    pub(super) fn server_has_time(&self) -> bool {
        !self.is_logical_server()
            || self
                .server_tick_deadline
                .is_none_or(|end| Instant::now() < end)
    }
}

#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::{with_client_game, with_game};
    use mod_api::{
        Hooks, HostSide, LevelTickPreEvent, ModEntry, ServerHost, ServerTickEvent, ServerTickPhase,
    };
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "daily"]
    fn a_server_has_time_until_its_tick_deadline_passes() {
        with_game(|game| {
            game.server_tick_deadline = None;
            assert!(game.server_has_time());
            game.server_tick_deadline = Some(Instant::now() + Duration::from_secs(60));
            assert!(game.server_has_time());
            game.server_tick_deadline = Some(Instant::now() - Duration::from_millis(1));
            assert!(!game.server_has_time());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_client_level_always_has_time() {
        with_client_game(|game| {
            game.server_tick_deadline = Some(Instant::now() - Duration::from_millis(1));
            assert!(game.server_has_time());
        });
    }

    /// What `host.server_has_time()` answered inside each listener the docs name.
    struct Spare(Arc<Mutex<Vec<(&'static str, bool)>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Spare {
        fn server_tick(&self, host: &mut dyn ServerHost, _: &mut ServerTickEvent<'_>) {
            self.0
                .lock()
                .unwrap()
                .push(("server_tick", host.server_has_time()));
        }
        fn level_tick_pre(&self, host: HostSide, _: &mut LevelTickPreEvent) {
            if let HostSide::Server(host) = host {
                self.0
                    .lock()
                    .unwrap()
                    .push(("level_tick_pre", host.server_has_time()));
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn the_tick_listeners_see_the_deadline_through_the_host() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("spare", Box::new(Spare(heard.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let _phase =
                    mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
                let context =
                    mod_api::LifecycleContext::from(mod_api::__private::built::LifecycleContext {
                        authority: mod_api::Authority::DedicatedServer,
                        epoch: mod_api::WorldEpoch::new(5),
                        tick: mod_api::TickId::new(1),
                    });
                let level = game.level("minecraft:overworld").unwrap();
                for (deadline, spare) in [
                    (Instant::now() + Duration::from_secs(60), true),
                    (Instant::now() - Duration::from_millis(1), false),
                ] {
                    game.server_tick_deadline = Some(deadline);
                    game.native_server_tick(
                        &context,
                        ServerTickPhase::ServerTickStart {
                            world_running: true,
                        },
                    );
                    game.native_level_tick_pre(level);
                    assert_eq!(
                        std::mem::take(&mut *heard.lock().unwrap()),
                        [("server_tick", spare), ("level_tick_pre", spare)]
                    );
                }
            });
        });
    }

    /// A mod that reads the dimension in `level_tick_pre` the way a mod like chunky does
    /// (`event.level.dimension_id()` on the server side, nothing else registered at load).
    struct Dims(Arc<Mutex<Vec<String>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Dims {
        fn level_tick_pre(&self, host: HostSide, event: &mut LevelTickPreEvent) {
            if let HostSide::Server(_) = host {
                self.0
                    .lock()
                    .unwrap()
                    .push(event.level.dimension_id().to_owned());
            }
        }
    }

    /// `level_tick_pre` reaches a listener once per tick for every level the server ticks (one with a
    /// player in it, a forced chunk, ...), registered before any of them was open and keyed by nothing:
    /// the Overworld with a guest in it, then the Nether once the guest is there. A level nobody is in is
    /// not ticked, so it hears nothing (a mod that needs it must not wait for the hook).
    #[test]
    #[ignore = "daily"]
    fn a_level_tick_pre_listener_hears_each_ticked_level_by_its_dimension_id() {
        use crate::game::{
            Dim,
            view_pass::tests::{host_a_viewer, open_game},
        };
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home = std::env::var_os("HORIZON_HOME")
            .map_or_else(std::env::temp_dir, std::path::PathBuf::from)
            .join("level-tick-pre-dims");
        let _ = std::fs::remove_dir_all(&home);
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("dims", Box::new(Dims(heard.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            let mut resources = None;
            let mut game = open_game(&mut resources, &root, &home);
            let _rx = host_a_viewer(&mut game);
            // `observe_level` of the server tick: a hosted game, as a dedicated server is.
            game.options.dedicated = Some(Vec::new());
            let _phase =
                mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
            game.native_lifecycle
                .begin_open(mod_api::Authority::IntegratedServer);
            for _ in 0..3 {
                game.tick_server(false).unwrap();
            }
            let overworld = std::mem::take(&mut *heard.lock().unwrap());
            assert!(
                overworld.len() >= 3 && overworld.iter().all(|d| d == "minecraft:overworld"),
                "overworld pass: {overworld:?}"
            );
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |guest| guest.dimension = Dim::Nether.id().into());
            for _ in 0..3 {
                game.tick_server(false).unwrap();
            }
            let later = std::mem::take(&mut *heard.lock().unwrap());
            assert!(
                later.iter().any(|d| d == "minecraft:the_nether"),
                "nether pass: {later:?}"
            );
        });
    }
}
