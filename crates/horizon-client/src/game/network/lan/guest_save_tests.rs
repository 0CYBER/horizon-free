#[cfg(test)]
mod provenance_vehicle_tests {
    use super::*;
    use horizon_core::provenance::{Census, Held, Loaded, Location, Origin, Pass, Place, StackId};

    #[test]
    #[ignore = "daily"]
    fn provenance_login_restores_watched_vehicle_into_a_sealed_empty_chunk() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.world_root = game.save.root.clone();
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(super::super::Dim::Overworld);
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\ntrack='valuables'\nlog=''",
                &game.world_root,
            ) else {
                panic!("expected ledger")
            };
            let wrapper = horizon_core::nbt::parse_snbt(r#"{RootVehicle:{Attach:[I;0,0,0,51],Entity:{id:"minecraft:oak_chest_boat",UUID:[I;0,0,0,51],Pos:[3.5d,64.0d,5.5d],Items:[{Slot:0b,id:"minecraft:diamond",count:6}]}}}"#).unwrap().0;
            let host = game.lan.as_mut().unwrap();
            host.hub.set_provenance(Some(sink.clone()));
            host.hub
                .update_guest(12, |guest| {
                    guest.saved = Some(wrapper);
                    guest.saved_vehicle = Some([0, 0, 0, 51]);
                    playerdata::save_now_disk(guest, &game.world_root, true).unwrap();
                    guest.saved = None;
                    guest.saved_vehicle = None;
                    guest.placed = false;
                })
                .unwrap();
            let dim = horizon_client::lan::provenance::dimension_id(game.dim.id());
            let chunk = Place::EntityChunk { dim, cx: 0, cz: 0 };
            let cargo = [Held {
                at: Location::Entity { uuid: 51, slot: 0 },
                id: StackId::NONE,
                item: "minecraft:diamond".into(),
                count: 6,
                max: 64,
                origin: Origin::Kept,
            }];
            for pass in [Pass::Save, Pass::Unload] {
                sink.census(&Census {
                    tick: 0,
                    pass,
                    place: chunk,
                    held: &[],
                });
                sink.census(&Census {
                    tick: 0,
                    pass,
                    place: Place::Player(12),
                    held: &cargo,
                });
            }
            crate::game::native_entity_refs::tests::load_join_area(game);
            game.lan_guest_joined(12, &[], [3.0, 64.0, 5.0]);
            assert!(game.boats.is_empty() && game.world.loaded_entities.is_empty());
            let guest = game
                .lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |guest| {
                    assert_eq!(guest.saved_vehicle, Some([0, 0, 0, 51]));
                    guest.sent_chunks.insert((0, 0));
                    guest.placed
                })
                .unwrap();
            assert!(guest);
            game.restore_guest_vehicles();
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert!(guest.saved_vehicle.is_none() && guest.vehicle.is_some());
            let census = game
                .collect_entity_provenance(&std::collections::HashSet::from([(0, 0)]))
                .unwrap();
            assert!(census.iter().flat_map(|(_, held)| held).any(|stack| {
                stack.at.same_slot(cargo[0].at) && stack.item == cargo[0].item && stack.count == 6
            }));
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:?}");
        });
    }
}

#[cfg(test)]
mod guest_recipe_retain_tests {
    use super::*;

    /// `ServerRecipeBook.loadUntrusted` on the guest join path, as on the
    /// host's world open: recipe ids this world's manager does not have
    /// are dropped from a joining guest's book, and so never written back.
    #[test]
    #[ignore = "daily"]
    fn a_joining_guests_book_drops_recipes_the_world_does_not_have() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.world_root = game.save.root.clone();
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(super::super::Dim::Overworld);
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            let known = "minecraft:oak_planks";
            let unknown = "minecraft:no_such_recipe_anywhere";
            assert!(
                world_stations!(game).recipe_index.contains(known),
                "{known} is in this world's recipes"
            );
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |guest| {
                    guest.recipe_book.recipes =
                        [known.into(), unknown.into()].into_iter().collect();
                    guest.recipe_book.to_be_displayed =
                        [known.into(), unknown.into()].into_iter().collect();
                    playerdata::save_now_disk(guest, &game.world_root, true).unwrap();
                    guest.recipe_book = Default::default();
                    guest.placed = false;
                })
                .unwrap();
            game.lan_guest_joined(12, &[], [3.0, 64.0, 5.0]);
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert!(
                guest.recipe_book.recipes.contains(known),
                "the known recipe stays: {:?}",
                guest.recipe_book.recipes
            );
            assert!(
                !guest.recipe_book.recipes.contains(unknown)
                    && !guest.recipe_book.to_be_displayed.contains(unknown),
                "the unknown recipe is dropped, not written back: {:?} / {:?}",
                guest.recipe_book.recipes,
                guest.recipe_book.to_be_displayed
            );
        });
    }
}

#[cfg(test)]
mod owner_attachment_save_tests {
    use super::*;
    use horizon_core::nbt::Tag;
    use horizon_mod_runtime::attachments::{
        AttachmentCodec, AttachmentError, AttachmentType, Attachments,
    };

    static PROGRESS: AttachmentType<i32> = AttachmentType {
        namespace: "test",
        name: "progress",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |n: &i32| Ok([("n".into(), Tag::Int(*n))].into()),
            decode: |c| match c.get(&"n".into()) {
                Some(Tag::Int(n)) => Ok(*n),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: true,
        sync: false,
    };

    /// The live value as the named owner file would hold it.
    fn saved_value(game: &Game<'_>) -> Option<i32> {
        let Some(Tag::Compound(map)) = game.level.player_extra.as_ref() else {
            return None;
        };
        let data = horizon_mod_runtime::attachments::attachment_compound(
            map.get(&horizon_mod_runtime::attachments::ATTACHMENTS_KEY.into()),
        )
        .ok()
        .flatten()?;
        PROGRESS
            .get_existing(
                &mut Attachments::from_nbt(data.clone()),
                horizon_mod_runtime::attachments::Holder::Level,
            )
            .ok()
            .flatten()
    }

    /// Vanilla stand sync (`ArmorStand.updateInvisibilityStatus` overridden
    /// to `setInvisible(this.invisible)`): a stand's synched data never
    /// carries DATA_EFFECT_PARTICLES/DATA_EFFECT_AMBIENCE_ID and the
    /// invisibility effect never sets its shared invisible flag — only its
    /// own `Invisible` field does. The glowing flag does follow the glowing
    /// effect, and a speed effect's attribute modifier still syncs.
    #[test]
    #[ignore = "daily"]
    fn a_stands_sync_no_effect_particles_but_their_attribute_modifiers() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        game.level.health = 20.0;
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(14.5, 200.0, 14.5),
            )
            .unwrap(),
        );
        game.block_ticks
            .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        // Above the guest's fixed entity id.
        game.next_entity = 100;
        let _rx = crate::game::lan::world_spawn_sync_tests::host_for(&mut game);
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        assert!(game.run_command(
            "summon armor_stand 2.5 200.0 3.5 {UUID:[I;111,0,0,7],Tags:[\"sfx\"],NoGravity:1b}"
        ));
        let stand_uuid = "0000006f-0000-0000-0000-000000000007";
        assert!(game.run_command(&format!("effect give {stand_uuid} minecraft:speed 30")));
        assert!(game.run_command(&format!(
            "effect give {stand_uuid} minecraft:invisibility infinite"
        )));
        assert!(game.run_command(&format!(
            "effect give {stand_uuid} minecraft:glowing infinite"
        )));
        let stand_id = game.armor_stands[0].id;
        let mut states = States::default();
        game.lan_entities(&mut states, false, 0, None);
        {
            let state = game
                .stand_states
                .get(&stand_id)
                .expect("the stand's state is built");
            assert!(
                !state
                    .meta
                    .iter()
                    .any(|(index, _, _)| *index == 10 || *index == 11),
                "no effect particles or ambience for a stand: {:?}",
                state.meta
            );
            assert!(
                !state
                    .defaults
                    .iter()
                    .any(|(index, _, _)| *index == 10 || *index == 11),
                "and no such defaults either: {:?}",
                state.defaults
            );
            assert!(
                !state.meta.iter().any(|(index, _, value)| {
                    *index == 0 && matches!(value, Value::Byte(b) if b & 0x20 != 0)
                }),
                "the invisibility effect does not set the shared flag: {:?}",
                state.meta
            );
            assert!(
                state.meta.iter().any(|(index, _, value)| {
                    *index == 0 && matches!(value, Value::Byte(b) if b & 0x40 != 0)
                }),
                "the glowing effect sets its flag: {:?}",
                state.meta
            );
            assert!(
                state
                    .attributes
                    .iter()
                    .flat_map(|s| &s.modifiers)
                    .any(|m| m.id == "minecraft:effect.speed"
                        && m.amount == f64::from(0.2f32)
                        && m.operation == 2),
                "the speed effect's modifier syncs: {:?}",
                state.attributes
            );
        }
        // The stand's own Invisible field is what sets the shared flag.
        assert!(game.run_command(&format!("data merge entity {stand_uuid} {{Invisible:1b}}")));
        game.lan_entities(&mut states, false, 0, None);
        {
            let state = game
                .stand_states
                .get(&stand_id)
                .expect("the stand's state is rebuilt");
            assert!(
                state.meta.iter().any(|(index, _, value)| {
                    *index == 0 && matches!(value, Value::Byte(b) if b & 0x20 != 0)
                }),
                "the stand's own invisible field sets the flag: {:?}",
                state.meta
            );
        }
        assert!(game.run_command(&format!("effect clear {stand_uuid} minecraft:glowing")));
        game.lan_entities(&mut states, false, 0, None);
        let state = game
            .stand_states
            .get(&stand_id)
            .expect("the stand's state is rebuilt again");
        assert!(
            state.meta.iter().all(|(index, _, value)| {
                *index != 0 || !matches!(value, Value::Byte(b) if b & 0x40 != 0)
            }),
            "the glowing flag drops with its effect: {:?}",
            state.meta
        );
    }

    #[test]
    #[ignore = "daily"]
    fn an_autosave_writes_the_owners_live_attachments_to_the_file_it_loads() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        let _rx = super::world_spawn_sync_tests::host_for(&mut game);
        let uuid = 1;
        game.lan.as_mut().unwrap().owner = Some(Owner { uuid, saved: None });
        // The owner's own record holds their live map, the one `Holder::Player` writes outside a
        // turn; `player_state` holds a map only for the length of a turn.
        let conn = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .find(|g| g.uuid == uuid)
            .unwrap()
            .conn;
        let host = game.lan.as_mut().unwrap();
        PROGRESS
            .set(
                host.hub.guests.attachments_mut(conn).unwrap(),
                horizon_mod_runtime::attachments::Holder::Level,
                7,
            )
            .unwrap();
        assert!(game.store_owner(false).is_some());
        assert_eq!(
            saved_value(&game),
            Some(7),
            "the autosave stores the live value"
        );
        assert!(
            game.player_state.attachments.to_nbt().is_empty(),
            "the turn's map is empty outside a turn"
        );
        // A later change is what the next autosave writes.
        let host = game.lan.as_mut().unwrap();
        PROGRESS
            .set(
                host.hub.guests.attachments_mut(conn).unwrap(),
                horizon_mod_runtime::attachments::Holder::Level,
                9,
            )
            .unwrap();
        game.store_owner(false);
        assert_eq!(saved_value(&game), Some(9));
    }
}

#[cfg(test)]
mod waiting_owner_save_tests {
    use super::Owner;
    use horizon_client::{lan::playerdata, save::Level};
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn integrated_owner_autosave_updates_statistics_without_rewriting_progress() {
        use crate::game::{execution_role::ExecutionRole, stats::player_json};
        use std::{
            fs,
            time::{Duration, SystemTime},
        };
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        let dir = tempfile::tempdir().unwrap();
        game.world_root = dir.path().to_owned();
        game.options.execution_role = ExecutionRole::IntegratedServer;
        game.options.dedicated = Some(Vec::new());
        game.level.player_uuid = Some([0, 0, 0, 1]);
        game.advancement_tree();
        let _rx = super::world_spawn_sync_tests::host_for(&mut game);
        let host = game.lan.as_mut().unwrap();
        host.owner = Some(Owner {
            uuid: 1,
            saved: None,
        });
        host.play.entry(1).or_default().stats.custom("jump", 4);
        game.save_game_metadata(false, false).unwrap();
        let adv = player_json(dir.path(), "advancements", [0, 0, 0, 1]);
        let stats = player_json(dir.path(), "stats", [0, 0, 0, 1]);
        let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(946684800);
        let mark_old = |path: &std::path::Path| {
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(stamp)
                .unwrap();
        };
        mark_old(&adv);
        game.lan
            .as_mut()
            .unwrap()
            .play
            .get_mut(&1)
            .unwrap()
            .stats
            .custom("jump", 3);
        game.save_game_metadata(false, false).unwrap();
        game.world_writes.flush().unwrap();
        assert_eq!(fs::metadata(&adv).unwrap().modified().unwrap(), stamp);
        assert_eq!(
            crate::game::stats::Stats::read(&stats).get("custom", "minecraft:jump"),
            7
        );

        // The owner now saves to a file that a LAN guest can also write.
        game.level.player_uuid = Some([0, 0, 0, 2]);
        let shared = player_json(dir.path(), "advancements", [0, 0, 0, 2]);
        game.save_game_metadata(false, false).unwrap();
        mark_old(&shared);
        game.save_game_metadata(false, false).unwrap();
        game.world_writes.flush().unwrap();
        assert_ne!(fs::metadata(&shared).unwrap().modified().unwrap(), stamp);
    }

    /// A world closed while its owner waits for the land around them (this fixture streams no
    /// terrain, so they wait for good) leaves the file they joined with as it was.
    #[test]
    #[ignore = "daily"]
    fn a_world_closed_while_its_owner_waits_for_land_keeps_their_file() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        let dir = tempfile::tempdir().unwrap();
        game.world_root = dir.path().to_path_buf();
        game.save = Arc::new(horizon_client::save::SaveDir::new(
            dir.path().to_path_buf(),
            horizon_client::save::LevelShape::OVERWORLD,
        ));
        // The world as the owner left it, and opened again.
        let mut left = Level {
            position: Some([9000.5, 250.0, -7999.5]),
            dimension: "minecraft:overworld".into(),
            xp_level: 31,
            player_uuid: Some([0, 0, 0, 1]),
            ..game.level.clone()
        };
        left.write(dir.path()).unwrap();
        let file = playerdata::path(dir.path(), 1);
        let before = std::fs::read(&file).unwrap();
        game.level = Level::read(dir.path()).unwrap();
        let saved = Some(Box::new(game.level.clone()));
        // What finding the spawn does with the position (`settle_spawn`).
        game.level.position = None;
        let _rx = super::world_spawn_sync_tests::host_for(&mut game);
        let host = game.lan.as_mut().unwrap();
        host.owner = Some(Owner { uuid: 1, saved });
        host.hub.guests.update(0, |g| g.placed = false);

        game.lan_guest_joined(1, &[], [0.5, 80.0, 0.5]);
        let owner = &game.lan.as_ref().unwrap().hub.guests[0];
        assert!(!owner.placed, "the owner waits");
        assert_eq!(owner.position, left.position.unwrap(), "at their old place");
        game.save_game_metadata(true, true).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), before);
        game.save_game_metadata(false, false).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), before);

        // Placed, they are saved again.
        let host = game.lan.as_mut().unwrap();
        host.hub.guests.update(0, |g| {
            g.placed = true;
            g.position = [12.5, 70.0, 3.5];
        });
        game.save_game_metadata(true, true).unwrap();
        let now = Level::read(dir.path()).unwrap();
        assert_eq!(now.position, Some([12.5, 70.0, 3.5]));
        assert_eq!(now.xp_level, 31);
    }
}

#[cfg(test)]
mod connected_statistics_save_tests {
    use std::fs;

    fn connected_stats_save_control(stale: bool) {
        use super::super::{execution_role::ExecutionRole, stats};
        use std::sync::{Arc, Mutex};
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.options.execution_role = ExecutionRole::DedicatedServer;
        // The command's dedicated-only guard also checks the launch mode.
        game.options.dedicated = Some(Vec::new());
        let dir = std::env::current_dir().unwrap().join(if stale {
            "stats-stale"
        } else {
            "stats-missing"
        });
        fs::create_dir_all(&dir).unwrap();
        game.world_root = dir.clone();
        game.save = Arc::new(horizon_client::save::SaveDir::new(
            dir.clone(),
            horizon_client::save::LevelShape::OVERWORLD,
        ));
        use horizon_client::server::user_lists::{BanList, IpBanList, OpList, WhiteList};
        game.server_lists = Some(Arc::new(Mutex::new(super::super::dedicated::Lists {
            ops: OpList::new(dir.join("ops.json")),
            white: WhiteList::new(dir.join("whitelist.json")),
            bans: BanList::new(dir.join("banned-players.json")),
            ip_bans: IpBanList::new(dir.join("banned-ips.json")),
            use_whitelist: false,
            enforce_whitelist: false,
            op_level: 4,
            player_idle_timeout: 0,
            stop: false,
            autosave: true,
            whitelist_bypass: Vec::new(),
        })));
        game.set_allow_commands(true);
        let _rx = super::world_spawn_sync_tests::host_for(&mut game);
        let host = game.lan.as_mut().unwrap();
        host.owner = None;
        host.hub
            .guests
            .update(0, |guest| guest.dimension = "minecraft:overworld".into());
        assert!(host.hub.guests[0].placed);
        assert!(!host.hub.guests[0].released);
        assert_eq!(host.hub.guests[0].uuid, 1);
        let path = stats::player_json(&dir, "stats", [0, 0, 0, 1]);
        assert!(!path.exists());
        let play = host.play.entry(1).or_default();
        play.stats.loaded = true;
        if stale {
            play.stats.add("used", "minecraft:diamond_sword", 4);
            play.stats.write(&path);
        }
        play.stats.add("used", "minecraft:diamond_sword", 1);
        let expected = if stale { 5 } else { 1 };
        // Packet dirty state is not the file's authority: a stats response can
        // consume it before the connected player's next server save.
        assert!(!play.stats.take_dirty().is_empty());
        assert_eq!(play.stats.get("used", "minecraft:diamond_sword"), expected);
        assert!(play.stats.take_dirty().is_empty());
        for command in ["save-all", "save-all flush"] {
            game.chat_capture = Some(Vec::new());
            // Match dedicated registration without changing the process-wide
            // tree used by unrelated integrated-server tests.
            let dispatcher = horizon_client::command::vanilla::build_for(false, true);
            game.ui.registries.permission = 4;
            let parsed = dispatcher.parse(command, &game.ui.registries);
            let (ctx, _) = parsed.executable().expect("registered dedicated command");
            let (root, ctx) = (parsed.context.clone(), ctx.clone());
            assert_eq!(game.run_chain(&root, &ctx).unwrap(), 1);
            let messages = game.chat_capture.take().unwrap();
            assert!(
                messages
                    .iter()
                    .any(|m| m.translation_key() == Some("commands.save.success")),
                "actual save completion"
            );
            let host = game.lan.as_ref().unwrap();
            assert_eq!(host.hub.guests.len(), 1, "saved while still connected");
            assert_eq!(
                host.play[&1].stats.get("used", "minecraft:diamond_sword"),
                expected
            );
            let raw = fs::read_to_string(&path)
                .expect("save-all must write the connected guest's actual stats file");
            let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(
                json["stats"]["minecraft:used"]["minecraft:diamond_sword"], expected,
                "{command}: current live value, not stale disk data"
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn save_all_creates_the_connected_guests_statistics_file() {
        connected_stats_save_control(false);
    }

    #[test]
    #[ignore = "daily"]
    fn save_all_replaces_stale_connected_guest_statistics() {
        connected_stats_save_control(true);
    }
}

#[cfg(test)]
mod connected_statistics_save_exclusion_tests {

    /// Source controls for the bounded eligibility gates; these excluded
    /// guests are not counted as successfully saved players.
    #[test]
    #[ignore = "daily"]
    fn excluded_guest_records_are_not_invented_or_written() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        let _rx = super::world_spawn_sync_tests::host_for(&mut game);
        let dir = tempfile::tempdir().unwrap();
        game.world_root = dir.path().to_path_buf();
        let path = super::super::stats::player_json(&game.world_root, "stats", [0, 0, 0, 1]);
        let mut host = game.lan.take().unwrap();
        host.play
            .entry(1)
            .or_default()
            .stats
            .add("used", "minecraft:diamond_sword", 1);
        host.hub.guests.update(0, |guest| guest.placed = false);
        game.save_connected_guest_statistics(&host, true, None);
        assert!(!path.exists(), "not placed: no statistics file");
        host.hub.guests.update(0, |guest| guest.placed = true);
        host.hub.guests.update(0, |guest| guest.released = true);
        game.save_connected_guest_statistics(&host, true, None);
        assert!(!path.exists(), "released: no statistics file");
        host.hub.guests.update(0, |guest| guest.released = false);
        let play = host.play.remove(&1).unwrap();
        game.save_connected_guest_statistics(&host, true, None);
        assert!(!path.exists(), "no play record: no invented statistics");
        host.play.insert(1, play);
        game.lan = Some(host);
        // `PlayerList.saveAll` on an integrated server saves its LAN
        // guests' records with the world, not only on a dedicated server
        // and not only when a guest leaves.
        game.options.dedicated = None;
        game.options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        game.advancement_tree();
        assert!(game.adv.tree.get("minecraft:story/root").is_some());
        let granted = game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.advancements.grant(
                "minecraft:story/root",
                "crafting_table",
                "2026-11-05 00:00:00 +0000",
            )
        });
        assert!(granted);
        let advancements_path =
            super::super::stats::player_json(&game.world_root, "advancements", [0, 0, 0, 1]);
        game.save_game_metadata(true, true).unwrap();
        assert!(
            path.exists(),
            "integrated save writes the guest's statistics"
        );
        let saved_advancements: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&advancements_path).unwrap()).unwrap();
        assert_eq!(
            saved_advancements["minecraft:story/root"]["done"], true,
            "integrated save writes the guest's advancements"
        );
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(&advancements_path).unwrap();
        game.options.dedicated = Some(Vec::new());
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        game.save_game_metadata(true, true).unwrap();
        assert!(!path.exists(), "a client save writes no guest statistics");
        assert!(
            !advancements_path.exists(),
            "a client save writes no guest advancements"
        );
        game.options.execution_role = crate::game::execution_role::ExecutionRole::DedicatedServer;
        let host = game.lan.take().unwrap();
        game.save_game_metadata(true, true).unwrap();
        assert!(!path.exists(), "no hub: no substituted record");
        assert_eq!(
            host.play[&1].stats.get("used", "minecraft:diamond_sword"),
            1
        );
    }
}
