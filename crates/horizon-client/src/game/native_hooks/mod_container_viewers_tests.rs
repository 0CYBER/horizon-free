#[cfg(test)]
mod tests {
    use crate::game::Game;
    use crate::game::native_hooks::{
        mod_container_opener_delta, mod_container_recheck_entry, mod_container_zero_crossing_event,
    };
    use horizon_client::{
        containers::{BlockEntity, ModBlockEntity, ModBlockEntityFields},
        sculk::Info,
    };
    use mod_api::{
        Hooks, ModContainer, ModContainerViewersEvent, ModEntry, Registrar, RegistrationContext,
        ServerHost,
    };
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[test]
    fn opener_delta_and_recheck_match_vanilla_counter_semantics() {
        let mut viewers = HashMap::new();
        let dim = "minecraft:overworld";

        // 0 -> 1 schedules recheck 5 ticks ahead and crosses zero (container_open).
        assert_eq!(
            mod_container_opener_delta(&mut viewers, dim, CONTAINER_POS, true, 100),
            Some((0, 1))
        );
        assert_eq!(viewers.get(&(dim, CONTAINER_POS)), Some(&(1, 105)));
        assert_eq!(
            mod_container_zero_crossing_event(0, 1, true),
            Some("minecraft:container_open")
        );

        // 1 -> 2 does not cross zero and keeps the scheduled recheck tick.
        assert_eq!(
            mod_container_opener_delta(&mut viewers, dim, CONTAINER_POS, true, 102),
            Some((1, 2))
        );
        assert_eq!(viewers.get(&(dim, CONTAINER_POS)), Some(&(2, 105)));
        assert_eq!(mod_container_zero_crossing_event(1, 2, true), None);

        // 2 -> 1 does not cross zero.
        assert_eq!(
            mod_container_opener_delta(&mut viewers, dim, CONTAINER_POS, false, 103),
            Some((2, 1))
        );
        assert_eq!(viewers.get(&(dim, CONTAINER_POS)), Some(&(1, 105)));
        assert_eq!(mod_container_zero_crossing_event(2, 1, true), None);

        // Periodic recheck with unchanged count reschedules +5 ticks and emits no change.
        assert_eq!(
            mod_container_recheck_entry(&mut viewers, dim, CONTAINER_POS, 1, 105),
            None
        );
        assert_eq!(viewers.get(&(dim, CONTAINER_POS)), Some(&(1, 110)));

        // Periodic recheck finding 0 openers removes the entry and crosses zero (container_close).
        assert_eq!(
            mod_container_recheck_entry(&mut viewers, dim, CONTAINER_POS, 0, 110),
            Some((1, 0))
        );
        assert!(!viewers.contains_key(&(dim, CONTAINER_POS)));
        assert_eq!(
            mod_container_zero_crossing_event(1, 0, true),
            Some("minecraft:container_close")
        );
        // When the block was removed, no container_close event is emitted on air.
        assert_eq!(mod_container_zero_crossing_event(1, 0, false), None);

        // Closing an already-closed container is a no-op.
        assert_eq!(
            mod_container_opener_delta(&mut viewers, dim, CONTAINER_POS, false, 111),
            None
        );
    }

    const BLOCK: &str = "viewers:probe_shulker_box";
    const MENU: &str = "minecraft:generic_9x1";
    const CONTAINER_POS: (i32, i32, i32) = (6, 64, 4);
    const SENSOR_POS: (i32, i32, i32) = (9, 64, 4);

    type ViewerRecord = (String, [i32; 3], u32, u32);

    struct Probe(Arc<Mutex<Vec<ViewerRecord>>>);

    #[mod_api::__subscriptions]
    impl Hooks for Probe {
        fn blocks(&self, _: &RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
            event
                .blocks
                .push(mod_api::Block::new(BLOCK, "minecraft:stone"));
        }

        fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
            let block = registrar.block_key(BLOCK);
            registrar.block_container(
                &block,
                ModContainer {
                    slots: 9,
                    menu: Some(MENU.into()),
                    ..Default::default()
                },
            );
        }

        fn mod_container_viewers(
            &self,
            _: &mut dyn ServerHost,
            event: &mut ModContainerViewersEvent<'_>,
        ) {
            self.0.lock().unwrap().push((
                event.dimension.to_string(),
                event.pos,
                event.viewers,
                event.previous,
            ));
        }
    }

    fn setup_mod_container_and_sensor(game: &mut Game<'_>) {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let containers = game.native_containers();
        game.world.block_entities.set_mod_containers(containers);
        let state = game.pack.assets.registry.default_state(BLOCK).unwrap();
        game.world
            .set(CONTAINER_POS.0, CONTAINER_POS.1, CONTAINER_POS.2, state)
            .unwrap();
        game.world.block_entities.insert(
            CONTAINER_POS,
            BlockEntity::Mod(Box::new(ModBlockEntity::new(
                BLOCK.into(),
                ModBlockEntityFields {
                    items: vec![None; 9],
                    ..Default::default()
                },
            ))),
        );
        assert_eq!(game.mod_menu_at(CONTAINER_POS), Some(MENU));
        reset_sensor(game);
    }

    fn reset_sensor(game: &mut Game<'_>) {
        let air = game
            .pack
            .assets
            .registry
            .default_state("minecraft:air")
            .unwrap();
        let sensor = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sculk_sensor")
            .unwrap();
        game.world
            .set(SENSOR_POS.0, SENSOR_POS.1, SENSOR_POS.2, air)
            .unwrap();
        game.world.block_entities.remove(&SENSOR_POS);
        game.world
            .set(SENSOR_POS.0, SENSOR_POS.1, SENSOR_POS.2, sensor)
            .unwrap();
        game.sculk_prepare();
        game.sculk_sync_index();
        assert!(selected_vibration(game).is_none());
    }

    fn selected_vibration(game: &Game<'_>) -> Option<Info> {
        let Some(BlockEntity::Sculk(sensor)) = game.world.block_entities.get(&SENSOR_POS) else {
            panic!("sculk sensor block entity must exist");
        };
        sensor.vibration.selector.current.map(|(info, _)| info)
    }

    /// Mod container opens and closes update viewer counts immediately (matching
    /// vanilla `ContainerOpenersCounter`), emit `container_open` on 0->1 and
    /// `container_close` on 1->0 crossings, skip spectators, and reconcile
    /// drift on the 5-tick periodic recheck.
    #[test]
    #[ignore = "daily"]
    fn mod_container_open_counts_and_game_events_match_vanilla_timing() {
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            "game::native_hooks::mod_container_viewers_tests::tests::mod_container_open_counts_and_game_events_match_vanilla_timing",
            "HORIZON_VIEWER_PROBE",
            &["integrated"],
        ) {
            return;
        }
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "viewers",
            Box::new(Probe(Arc::clone(&heard))),
        )]
        .into();
        let pos = [CONTAINER_POS.0, CONTAINER_POS.1, CONTAINER_POS.2];

        mod_platform::__private::install(mods.clone());
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_api::__private::mark_game_thread();
        let scratch = tempfile::tempdir().unwrap();
        let package = scratch.path().join("viewers");
        std::fs::create_dir(&package).unwrap();
        std::fs::write(
            package.join("horizon-mod.toml"),
            r#"id = "viewers"
name = "Viewer probe"
version = "1.0"
api = "0.2"
capabilities = ["registries"]
"#,
        )
        .unwrap();
        let selected = horizon_mod_package::selection::SelectedPackage {
            path: package.clone(),
            package: Arc::new(horizon_mod_package::Package::read(&package).unwrap()),
        };
        let sources = crate::game::mods::ModsState {
            dev: vec![package],
            selected: vec![selected].into(),
            ..Default::default()
        };
        let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let root = crate::game::mods::content_root(&base, &sources).unwrap();
        crate::game::native_guest_turn_tests::with_guests_at(root.prepared().to_owned(), |game| {
            setup_mod_container_and_sensor(game);

            // First opener (0 -> 1): immediate hook + container_open game event.
            assert!(game.lan_open_container(12, CONTAINER_POS));
            assert_eq!(
                *heard.lock().unwrap(),
                vec![("minecraft:overworld".to_owned(), pos, 1, 0)],
                "first open must notify immediately without waiting for a tick"
            );
            assert_eq!(
                selected_vibration(game).map(|info| info.event),
                Some("minecraft:container_open"),
                "0->1 crossing must emit minecraft:container_open"
            );

            // Second opener (1 -> 2): immediate hook, no game event.
            heard.lock().unwrap().clear();
            reset_sensor(game);
            assert!(game.lan_open_container(13, CONTAINER_POS));
            assert_eq!(
                *heard.lock().unwrap(),
                vec![("minecraft:overworld".to_owned(), pos, 2, 1)]
            );
            assert!(
                selected_vibration(game).is_none(),
                "1->2 must not emit container_open"
            );

            // First closer (2 -> 1): immediate hook, no game event.
            heard.lock().unwrap().clear();
            game.guest_close_all(12);
            assert_eq!(
                *heard.lock().unwrap(),
                vec![("minecraft:overworld".to_owned(), pos, 1, 2)]
            );
            assert!(
                selected_vibration(game).is_none(),
                "2->1 must not emit container_close"
            );

            // Last closer (1 -> 0): immediate hook + container_close game event.
            heard.lock().unwrap().clear();
            game.guest_close_all(13);
            assert_eq!(
                *heard.lock().unwrap(),
                vec![("minecraft:overworld".to_owned(), pos, 0, 1)]
            );
            assert_eq!(
                selected_vibration(game).map(|info| info.event),
                Some("minecraft:container_close"),
                "1->0 crossing must emit minecraft:container_close"
            );

            // Spectator opens and closes are never counted.
            heard.lock().unwrap().clear();
            reset_sensor(game);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.game_mode = 3)
                .unwrap();
            assert!(game.lan_open_container(12, CONTAINER_POS));
            game.guest_close_all(12);
            assert!(heard.lock().unwrap().is_empty());
            assert!(selected_vibration(game).is_none());
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.game_mode = 0)
                .unwrap();

            // Periodic 5-tick recheck reconciles drift (e.g. opener switched to spectator)
            // and emits container_close when the recounted openers drop to 0.
            game.world.game_time = 100;
            assert!(game.lan_open_container(12, CONTAINER_POS));
            heard.lock().unwrap().clear();
            reset_sensor(game);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.game_mode = 3)
                .unwrap();

            // Before CHECK_TICK_DELAY (5 ticks), recheck is not due yet.
            game.world.game_time = 104;
            game.tick_mod_container_viewers();
            assert!(heard.lock().unwrap().is_empty());
            assert!(selected_vibration(game).is_none());

            // At +5 ticks, recheck fires and closes the container.
            game.world.game_time = 105;
            game.tick_mod_container_viewers();
            assert_eq!(
                *heard.lock().unwrap(),
                vec![("minecraft:overworld".to_owned(), pos, 0, 1)]
            );
            assert_eq!(
                selected_vibration(game).map(|info| info.event),
                Some("minecraft:container_close")
            );

            // A container nothing was put in yet (a declared block entity starts empty) opens
            // with all its menu's slots.
            game.guest_close_all(12);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.game_mode = 0)
                .unwrap();
            game.world.block_entities.insert(
                CONTAINER_POS,
                BlockEntity::Mod(Box::new(ModBlockEntity::new(
                    BLOCK.into(),
                    ModBlockEntityFields::default(),
                ))),
            );
            assert!(game.lan_open_container(12, CONTAINER_POS));
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert_eq!(guest.menu.as_ref().unwrap().slot_count(), 9 + 36);
            game.guest_close_all(12);
            heard.lock().unwrap().clear();
            reset_sensor(game);

            // Host player open and close also fire immediately with game events.
            heard.lock().unwrap().clear();
            reset_sensor(game);
            game.open_block_effect_menu(pos);
            assert_eq!(
                *heard.lock().unwrap(),
                vec![("minecraft:overworld".to_owned(), pos, 1, 0)]
            );
            assert_eq!(
                selected_vibration(game).map(|info| info.event),
                Some("minecraft:container_open")
            );

            heard.lock().unwrap().clear();
            reset_sensor(game);
            game.close_container();
            assert_eq!(
                *heard.lock().unwrap(),
                vec![("minecraft:overworld".to_owned(), pos, 0, 1)]
            );
            assert_eq!(
                selected_vibration(game).map(|info| info.event),
                Some("minecraft:container_close")
            );

            // Copper golem direct open and close route through the mod counter
            // with immediate hook delivery and single zero-crossing game events.
            heard.lock().unwrap().clear();
            reset_sensor(game);
            game.world.game_time = 200;
            game.golem_chest_open(pos, true, 77);
            assert_eq!(
                *heard.lock().unwrap(),
                vec![("minecraft:overworld".to_owned(), pos, 1, 0)]
            );
            assert_eq!(
                selected_vibration(game).map(|info| info.event),
                Some("minecraft:container_open")
            );

            heard.lock().unwrap().clear();
            reset_sensor(game);
            game.golem_chest_open(pos, false, 77);
            assert_eq!(
                *heard.lock().unwrap(),
                vec![("minecraft:overworld".to_owned(), pos, 0, 1)]
            );
            assert_eq!(
                selected_vibration(game).map(|info| info.event),
                Some("minecraft:container_close")
            );

            // Copper golem opens the mod container then walks away without closing:
            // recheck_golem_openers clears chest_openers while suppressing its own
            // container_close so tick_mod_container_viewers owns the single close event.
            heard.lock().unwrap().clear();
            reset_sensor(game);
            game.world.game_time = 210;
            game.golem_chest_open(pos, true, 77);
            assert_eq!(
                *heard.lock().unwrap(),
                vec![("minecraft:overworld".to_owned(), pos, 1, 0)]
            );
            assert_eq!(
                selected_vibration(game).map(|info| info.event),
                Some("minecraft:container_open")
            );
            assert!(game.world.chest_openers.contains_key(&CONTAINER_POS));

            heard.lock().unwrap().clear();
            reset_sensor(game);
            game.world.game_time = 215;
            game.recheck_golem_openers();
            assert!(
                !game.world.chest_openers.contains_key(&CONTAINER_POS),
                "recheck_golem_openers must clear the stale golem opener"
            );
            assert!(
                selected_vibration(game).is_none(),
                "recheck_golem_openers must suppress container_close for a tracked mod container"
            );
            assert!(heard.lock().unwrap().is_empty());

            game.tick_mod_container_viewers();
            assert_eq!(
                *heard.lock().unwrap(),
                vec![("minecraft:overworld".to_owned(), pos, 0, 1)]
            );
            assert_eq!(
                selected_vibration(game).map(|info| info.event),
                Some("minecraft:container_close"),
                "tick_mod_container_viewers must emit the single container_close on walk-away"
            );
        });
    }
}
