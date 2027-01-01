use super::*;
use horizon_client::{
    lan::provenance::ProvenanceHost,
    mobs::{Mob, MobTypes},
};
use horizon_core::provenance::{AlertKind, Loaded, Pass, Place};
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn provenance_unchanged_nested_turn_does_not_allocate() {
    let (_dir, sink) = test_ledger();
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.lan.as_mut().unwrap().hub.set_provenance(Some(sink));
        game.as_guest(12, |game| {
            game.as_guest(13, |_| {}).unwrap();
            assert_eq!(game.provenance_finished_guests.capacity(), 0);
            game.as_guest(13, |game| {
                game.inventory[0] = Some(ItemStack::new("minecraft:diamond_sword", 1));
            })
            .unwrap();
            assert_eq!(game.provenance_finished_guests, [13]);
        })
        .unwrap();
        assert!(game.provenance_finished_guests.is_empty());
        let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
        assert!(guest.inventory[0].as_ref().unwrap().stack_id.is_tracked());
    });
}

#[test]
#[ignore = "daily"]
fn provenance_totem_use_consumes_the_offhand_identity() {
    use horizon_core::provenance::{Census, Origin};
    let (_dir, sink) = test_ledger();
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        game.as_guest(12, |game| {
            game.offhand = Some(ItemStack::new("minecraft:totem_of_undying", 1));
        })
        .unwrap();
        let guest = |game: &Game<'_>| {
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .offhand
                .clone()
        };
        let original = guest(game).unwrap();
        assert!(original.stack_id.is_tracked());
        game.as_guest(12, |game| {
            game.player.as_mut().unwrap().health.totem_used = true
        })
        .unwrap();
        assert!(guest(game).is_none());
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");
        sink.census(&Census {
            tick: 1,
            pass: Pass::Load,
            place: Place::Player(12),
            held: &[Held {
                at: Location::PlayerSlot {
                    player: 12,
                    slot: 150,
                },
                id: original.stack_id,
                item: original.item,
                count: 1,
                max: 1,
                origin: Origin::Kept,
            }],
        });
        sink.alerts(&mut alerts);
        assert_eq!(alerts.len(), 1, "{alerts:?}");
        assert!(
            matches!(alerts[0].kind, AlertKind::Resurrection)
                && alerts[0].detail.contains("terminal")
        );
    });
}

#[test]
#[ignore = "daily"]
fn provenance_guest_disappearance_is_soft_and_attributed_uses_are_terminal() {
    use horizon_core::provenance::Origin;
    let (_dir, sink) = test_ledger();
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        game.build_registries();
        game.set_allow_commands(true);
        let get = |game: &Game<'_>| {
            game.lan.as_ref().unwrap().hub.guest(12).unwrap().inventory[0]
                .clone()
                .unwrap()
        };
        game.as_guest(12, |game| {
            game.inventory[0] = Some(ItemStack::new("minecraft:diamond_sword", 1))
        })
        .unwrap();
        let sword = get(game);
        assert!(sword.stack_id.is_tracked());
        game.as_guest(12, |game| game.inventory[0] = None).unwrap();
        game.as_guest(12, |game| game.inventory[1] = Some(sword.clone()))
            .unwrap();
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");

        for item in [
            "minecraft:potion",
            "minecraft:powder_snow_bucket",
            "minecraft:diamond_pickaxe",
            "minecraft:diamond_axe",
            "minecraft:diamond_helmet",
        ] {
            let armor = item == "minecraft:diamond_helmet";
            let current = |game: &Game<'_>| {
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                if armor {
                    guest.armor[0].clone()
                } else {
                    guest.inventory[0].clone()
                }
            };
            game.as_guest(12, |game| {
                game.selected = 0;
                if armor {
                    game.armor[0] = Some(ItemStack::new(item, 1));
                } else {
                    game.inventory[0] = Some(ItemStack::new(item, 1));
                }
            })
            .unwrap();
            let used = current(game).unwrap();
            assert!(used.stack_id.is_tracked(), "{item}");
            match item {
                "minecraft:diamond_axe" => assert!(game.as_console(|game| {
                    game.run_command("clear guest12 minecraft:diamond_axe")
                })),
                _ => {
                    game.as_guest(12, |game| match item {
                        "minecraft:powder_snow_bucket" => {
                            game.world.chunks.insert(
                                (0, 0),
                                Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
                            );
                            game.block_ticks
                                .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                                .unwrap();
                            let stone = game
                                .pack
                                .assets
                                .registry
                                .default_state("minecraft:stone")
                                .unwrap();
                            game.world.set(3, 63, 3, stone).unwrap();
                            let hit = crate::game::Hit {
                                pos: [3, 63, 3],
                                face: [0, 1, 0],
                                point: [3.5, 64.0, 3.5],
                                inside: false,
                            };
                            assert!(game.use_hand(Some(&hit)).unwrap());
                            assert_eq!(&*game.block_name([3, 64, 3]), "minecraft:powder_snow");
                        }
                        "minecraft:diamond_pickaxe" => game.damage_held(u32::MAX),
                        "minecraft:diamond_helmet" => game.hurt_armor(
                            &horizon_client::health::HurtSource {
                                damage_type: "minecraft:generic",
                                causing: 0,
                                direct: 0,
                                position: None,
                            },
                            100_000.0,
                        ),
                        _ => game.consume_held(),
                    })
                    .unwrap();
                }
            }
            if item == "minecraft:powder_snow_bucket" {
                let returned = current(game).unwrap();
                assert_eq!((&*returned.item, returned.count), ("minecraft:bucket", 1));
                assert!(!returned.stack_id.same_id(used.stack_id));
            } else {
                assert!(current(game).is_none(), "{item}");
            }
            let at = Location::PlayerSlot {
                player: 12,
                slot: if armor { 103 } else { 0 },
            };
            let stale = Held {
                at,
                id: used.stack_id,
                item: used.item,
                count: 1,
                max: 1,
                origin: Origin::Kept,
            };
            sink.census(&horizon_core::provenance::Census {
                tick: 10,
                pass: Pass::Load,
                place: Place::Player(12),
                held: &[stale],
            });
            sink.alerts(&mut alerts);
            assert_eq!(alerts.len(), 1, "{item}: {alerts:?}");
            assert!(
                matches!(alerts[0].kind, AlertKind::Resurrection),
                "{alerts:?}"
            );
            assert!(alerts[0].detail.contains("terminal"), "{alerts:?}");
            alerts.clear();
        }

        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| {
                for slot in 0..2 {
                    let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
                    sword.damage = 1000;
                    guest.craft_grid[slot] = Some(sword);
                }
            })
            .unwrap();
        game.as_guest(12, |_| {}).unwrap();
        // The result is offered before it can be taken.
        game.guest_craft_result(12);
        let grid = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guest(12)
            .unwrap()
            .craft_grid
            .clone();
        let click = play::ContainerClick {
            container: 0,
            slot: 0,
            state: 0,
            button: 0,
            input: 0,
            changed: Vec::new(),
            carried: None,
        };
        assert!(game.lan_inventory_click(12, &click));
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        assert!(guest.craft_grid.iter().all(Option::is_none));
        assert_eq!(
            &*guest.carried.as_ref().unwrap().item,
            "minecraft:diamond_sword"
        );
        let old_grid: Vec<_> = grid
            .into_iter()
            .enumerate()
            .filter_map(|(slot, stack)| {
                let stack = stack?;
                Some(Held {
                    item: stack.item,
                    id: stack.stack_id,
                    count: 1,
                    max: 1,
                    origin: Origin::Kept,
                    at: Location::PlayerSlot {
                        player: 12,
                        slot: horizon_client::lan::provenance::CURSOR_SLOT + 1 + slot as u16,
                    },
                })
            })
            .collect();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");
        sink.census(&horizon_core::provenance::Census {
            tick: 11,
            pass: Pass::Load,
            place: Place::Player(12),
            held: &old_grid,
        });
        sink.alerts(&mut alerts);
        assert_eq!(alerts.len(), 2);
        assert!(
            alerts
                .iter()
                .all(|alert| matches!(alert.kind, AlertKind::Resurrection)
                    && alert.detail.contains("terminal")),
            "{alerts:?}"
        );
    });
}

#[test]
#[ignore = "daily"]
fn provenance_ground_tick_consumes_burn_damage_void_and_despawn() {
    use horizon_client::motion::PlayerMotion;
    use horizon_core::position::BlockPos;
    use horizon_core::provenance::{Census, Origin, StackId};
    let (_dir, sink) = test_ledger();
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 70.0, 8.5)).unwrap());
        game.update_chunk_tickets();
        game.ticked_entities_through = u32::MAX;
        let cactus = game
            .pack
            .assets
            .registry
            .default_state("minecraft:cactus")
            .unwrap();
        game.world.set(10, 70, 8, cactus).unwrap();
        let place = Place::EntityChunk {
            dim: 1,
            cx: 0,
            cz: 0,
        };
        let mut stale = Vec::new();
        let first_id = sink.reserve(7).start;
        let child_id = StackId::from_raw(first_id + 5);
        let blast_child_id = StackId::from_raw(first_id + 6);
        for (index, at) in [
            [12.5, 70.0, 8.5],
            // Against the cactus: one stuck in it takes nothing (`Entity.isAffectedByBlocks`).
            [11.07, 70.0, 8.5],
            [12.5, -200.0, 8.5],
            [13.5, 70.0, 8.5],
            [5.5, 80.0, 8.5],
        ]
        .into_iter()
        .enumerate()
        {
            let mut stack = ItemStack::new(
                if index == 0 || index == 4 {
                    "minecraft:shulker_box"
                } else {
                    "minecraft:diamond_sword"
                },
                1,
            );
            stack.stack_id = StackId::from_raw(first_id + index as u64);
            if index == 0 || index == 4 {
                let mut child = ItemStack::new("minecraft:diamond_sword", 1);
                child.stack_id = if index == 0 { child_id } else { blast_child_id };
                stack.data_mut().container.push((7, child));
            }
            game.spawn_item(stack.clone(), at, [0.0; 3], 40);
            let spawned = game.dropped.len() - 1;
            let uuid = game.provenance_entity_uuid(game.dropped[spawned].id);
            stale.push(Held {
                at: Location::Entity { uuid, slot: 0 },
                id: stack.stack_id,
                item: stack.item,
                count: 1,
                max: 1,
                origin: Origin::Kept,
            });
            match index {
                0 => {
                    game.dropped[spawned].health = 1;
                    game.dropped[spawned].fire_ticks = 20;
                }
                1 => game.dropped[spawned].health = 1,
                3 => game.dropped[spawned].age = 5999,
                _ => {}
            }
        }
        let mut before = stale.clone();
        before.push(Held {
            at: Location::Nested {
                within: stale[0].id,
                index: 7,
            },
            id: child_id,
            item: "minecraft:diamond_sword".into(),
            count: 1,
            max: 1,
            origin: Origin::Kept,
        });
        before.push(Held {
            at: Location::Nested {
                within: stale[4].id,
                index: 7,
            },
            id: blast_child_id,
            item: "minecraft:diamond_sword".into(),
            count: 1,
            max: 1,
            origin: Origin::Kept,
        });
        sink.census(&Census {
            tick: 0,
            pass: Pass::Load,
            place,
            held: &before,
        });
        game.tick_items();
        assert_eq!(
            game.dropped.len(),
            2,
            "the spilled sword and TNT target survive the tick"
        );
        assert!(
            game.dropped
                .iter()
                .any(|item| item.stack.stack_id.same_id(child_id))
        );
        game.explode(
            None,
            [5.5, 80.0, 8.5],
            2.0,
            crate::game::explosion::ExplosionSource::default().with_entity(0, "minecraft:tnt"),
        )
        .unwrap();
        assert_eq!(game.dropped.len(), 2, "both spilled swords survive");
        assert!(
            game.dropped
                .iter()
                .any(|item| item.stack.stack_id.same_id(blast_child_id))
        );
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");
        sink.census(&Census {
            tick: 1,
            pass: Pass::Load,
            place,
            held: &stale,
        });
        sink.alerts(&mut alerts);
        assert_eq!(alerts.len(), 5, "{alerts:?}");
        assert!(
            alerts
                .iter()
                .all(|alert| matches!(alert.kind, AlertKind::Resurrection)
                    && alert.detail.contains("terminal")),
            "{alerts:?}"
        );
    });
}

#[test]
fn provenance_mount_cargo_and_equipment_share_the_closed_click_view() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("entity-types.json"),
        r#"{"minecraft:donkey":{}}"#,
    )
    .unwrap();
    let catalog = horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
        "data_version": horizon_world::DATA_VERSION, "attributes": [], "entities": {}
    }))
    .unwrap();
    let mut types = MobTypes::load_for_server(dir.path(), &catalog).unwrap();
    let kind = Arc::new(types.types.remove("minecraft:donkey").unwrap());
    let mut mount = Mob::new(12, kind, Vec3::default(), 0.0);
    mount
        .extra
        .items
        .push(Some(ItemStack::new("minecraft:diamond", 5)));
    mount.extra.equipment[horizon_items::equipment::SADDLE] =
        Some(ItemStack::new("minecraft:saddle", 1));

    let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
        "[antidupe]\nenabled=true\ntrack='all'\nlog=''",
        dir.path(),
    ) else {
        panic!("missing ledger")
    };
    let mut observer = ProvenanceHost::new(sink.clone());
    let max = |stack: &ItemStack| {
        if stack.item.as_ref() == "minecraft:saddle" {
            1
        } else {
            64
        }
    };
    let mut view = observer.census_view(&max);
    provenance_mount(&mut view, 12, &mut mount);
    let before = view.finish();
    assert_eq!(before.len(), 2);
    observer.census(
        1,
        Pass::Load,
        Place::EntityChunk {
            dim: 0,
            cx: 0,
            cz: 0,
        },
        &before,
    );

    let mut cargo = mount.extra.items[0].take().unwrap();
    let location = Location::PlayerSlot { player: 3, slot: 0 };
    let mut visit = |observer: &mut ProvenanceHost, cargo: &mut ItemStack| {
        let mut view = observer.hygiene_and_collect(&max);
        provenance_mount(&mut view, 12, &mut mount);
        view.stack(location, cargo);
        view.finish()
    };
    let after = visit(&mut observer, &mut cargo);
    let action = Transaction::new(
        2,
        Actor::Player {
            uuid: 3,
            creative: false,
            op: 0,
        },
        Cause::Click { menu: 1, mode: 1 },
    )
    .closed(true)
    .before(&before)
    .after(&after);
    observer.transaction(&action);
    let mut alerts = Vec::new();
    sink.alerts(&mut alerts);
    assert!(alerts.is_empty(), "{alerts:?}");

    cargo.count += 2;
    let inflated = visit(&mut observer, &mut cargo);
    observer.transaction(
        &{
            let mut t = action;
            t.tick = 3;
            t
        }
        .before(&after)
        .after(&inflated),
    );
    sink.alerts(&mut alerts);
    assert!(
        alerts
            .iter()
            .any(|alert| matches!(alert.kind, AlertKind::CountInflation))
    );
}
