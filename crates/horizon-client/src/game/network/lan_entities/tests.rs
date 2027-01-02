use super::*;

// NBT constructors assign ids. Reinstall unbound owners to exercise delayed tracking.
macro_rules! pending {
    ($list:expr) => {{
        let mut owner = $list.remove($list.len() - 1);
        owner.id = 0;
        $list.push(owner);
    }};
}

#[test]
#[ignore = "daily"]
fn tracking_ids_preserve_all_family_interleaving() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        for (kind, nbt) in [
            ("minecraft:tnt", "{fuse:80s}"),
            (
                "minecraft:falling_block",
                "{BlockState:{Name:\"minecraft:sand\"},Time:1}",
            ),
            ("minecraft:arrow", "{}"),
            ("minecraft:trident", "{}"),
            ("minecraft:firework_rocket", "{LifeTime:20}"),
            ("minecraft:end_crystal", "{}"),
            (
                "minecraft:ominous_item_spawner",
                "{item:{id:\"minecraft:stone\",count:1}}",
            ),
            ("minecraft:area_effect_cloud", "{Duration:200,Radius:3.0f}"),
        ] {
            game.summon_with_nbt(kind, [1.0, 70.0, 1.0], nbt).unwrap();
        }
        pending!(game.tnts);
        pending!(game.falling);
        pending!(game.creatures.projectiles);
        pending!(game.tridents);
        pending!(game.rockets);
        pending!(game.crystals);
        pending!(game.ominous_spawners);
        pending!(game.breath_clouds);
        game.spawn_remote_bolt(0, [1.0, 70.0, 1.0]);
        game.potions.add_remote_thrown(
            0,
            "minecraft:splash_potion",
            Default::default(),
            Default::default(),
        );
        game.end.add_remote_eye(0, [1.0, 70.0, 1.0], [0.0; 3]);
        let base = game.next_entity;
        let joined = game.persist.joined_seq;
        let announced = game.persist.live.clone();
        let mut slots = crate::game::entity::taken_pass_tests::SlotIdentities::default();
        for _ in 0..2 {
            game.lan_assign_ids();
            let ids = [
                game.tnts[0].id,
                game.falling[0].id,
                game.creatures.projectiles[0].id,
                game.tridents[0].id,
                game.rockets[0].id,
                game.crystals[0].id,
                game.bolts[0].id,
                game.ominous_spawners[0].id,
                *game.potions.thrown_ids().next().unwrap(),
                *game.end.eye_ids().next().unwrap(),
                game.breath_clouds[0].id,
            ];
            assert_eq!(
                ids,
                std::array::from_fn::<_, 11, _>(|i| base + i as u32 + 1)
            );
            assert_eq!(game.next_entity, base + 11);
            assert_eq!(game.persist.joined_seq, joined);
            assert_eq!(game.persist.live, announced);
            let epoch = game.native_lifecycle.epoch().unwrap();
            slots.observe(&mut game.falling, epoch, |f| f.id);
            game.creatures.projectiles.for_each_mut(|p| {
                let id = p.id;
                slots.observe_one(p, epoch, id);
            });
        }
    });
}

#[test]
#[ignore = "daily"]
fn tracking_ids_refuse_bound_zero_owners() {
    for kind in ["minecraft:falling_block", "minecraft:arrow"] {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let nbt = if kind == "minecraft:arrow" {
                "{}"
            } else {
                "{BlockState:{Name:\"minecraft:sand\"},Time:1}"
            };
            game.summon_with_nbt(kind, [1.0, 70.0, 1.0], nbt).unwrap();
            let epoch = game.native_lifecycle.epoch().unwrap();
            let mut slots = crate::game::entity::taken_pass_tests::SlotIdentities::default();
            if kind == "minecraft:arrow" {
                pending!(game.creatures.projectiles);
                game.creatures
                    .projectiles
                    .for_each_mut(|p| slots.observe_one(p, epoch, 0));
            } else {
                pending!(game.falling);
                slots.observe(&mut game.falling, epoch, |f| f.id);
            }
            let before = game.next_entity;
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| game.lan_assign_ids()));
            assert!(result.is_err());
            assert_eq!(game.next_entity, before);
        });
    }
}

#[test]
#[ignore = "daily"]
fn tracking_ids_only_number_the_spawn_buffer_during_a_taken_pass() {
    macro_rules! check {
        ($kind:expr, $nbt:expr, $game:ident, $list:expr) => {
            crate::game::native_entity_refs::tests::with_game(|$game| {
                $game
                    .summon_with_nbt($kind, [1.0, 70.0, 1.0], $nbt)
                    .unwrap();
                pending!($list);
                let taken = $list.lift();
                $game
                    .summon_with_nbt($kind, [2.0, 70.0, 1.0], $nbt)
                    .unwrap();
                pending!($list);
                let base = $game.next_entity;
                $game.lan_assign_ids();
                assert_eq!(taken[0].id, 0);
                assert_eq!($list[0].id, base + 1);
                $list.restore(
                    taken,
                    horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
                );
                $game.lan_assign_ids();
                assert_eq!(
                    $list.iter().map(|p| p.id).collect::<Vec<_>>(),
                    [base + 2, base + 1]
                );
                assert_eq!($game.next_entity, base + 2);
            });
        };
    }
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.summon_with_nbt("minecraft:arrow", [1.0, 70.0, 1.0], "{}")
            .unwrap();
        pending!(game.creatures.projectiles);
        let taken = game.take_entities();
        game.summon_with_nbt("minecraft:arrow", [2.0, 70.0, 1.0], "{}")
            .unwrap();
        pending!(game.creatures.projectiles);
        let base = game.next_entity;
        game.lan_assign_ids();
        assert_eq!(game.creatures.projectiles[0].id, base + 1);
        game.restore_entities(taken);
        assert_eq!(game.creatures.projectiles[0].id, 0);
        game.lan_assign_ids();
        assert_eq!(
            game.creatures
                .projectiles
                .iter()
                .map(|p| p.id)
                .collect::<Vec<_>>(),
            [base + 2, base + 1]
        );
        assert_eq!(game.next_entity, base + 2);
    });
    check!(
        "minecraft:area_effect_cloud",
        "{Duration:200,Radius:3.0f}",
        game,
        game.breath_clouds
    );
    check!(
        "minecraft:ominous_item_spawner",
        "{}",
        game,
        game.ominous_spawners
    );
}

#[test]
#[ignore = "daily"]
fn late_dragon_ids_reserve_parts_before_crystals() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.summon_with_nbt("minecraft:ender_dragon", [1.0, 70.0, 1.0], "{}")
            .unwrap();
        let mut dragon = game.dragon.extract().unwrap();
        dragon.id = 0;
        assert!(game.dragon.install(dragon).is_ok());
        for _ in 0..2 {
            game.summon_with_nbt("minecraft:end_crystal", [1.0, 70.0, 1.0], "{}")
                .unwrap();
            pending!(game.crystals);
        }
        let base = game.next_entity;
        for _ in 0..2 {
            game.assign_dragon_and_crystal_ids();
            assert_eq!(game.dragon.as_ref().unwrap().id, base + 1);
            assert_eq!(
                game.crystals.iter().map(|c| c.id).collect::<Vec<_>>(),
                [base + 10, base + 11]
            );
            assert_eq!(game.next_entity, base + 11);
            game.lan_assign_ids();
            assert_eq!(game.next_entity, base + 11);
        }
    });
}

#[test]
#[ignore = "daily"]
fn glowing_display_metadata_reaches_the_model_silhouettes() {
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::block_entity_render::{END_GATEWAY_LAYER, END_PORTAL_LAYER};
    use horizon_protocol::{
        item::Stack,
        packets::play::{self, Clientbound as C},
    };

    with_client_game(|game| {
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "display-glow-test").unwrap();
        let builtin = game.remote.as_ref().unwrap().builtin.clone();
        let types = builtin.get("minecraft:entity_type").unwrap();
        let planks = builtin
            .get("minecraft:item")
            .unwrap()
            .id("minecraft:oak_planks")
            .unwrap();
        let uuid = 1;
        let id = 42;
        let member = "00000000-0000-0000-0000-000000000001";
        let camera = glam::DVec3::new(0.0, 70.0, 0.0);
        let team = "red_team";
        let override_color = 0xff12_3456_u32 as i32;
        game.score.board.add_team(team).color = Some("red".into());

        for (kind, contents, end_cube) in [
            (
                "minecraft:item_display",
                r#"item:{id:"minecraft:oak_planks",count:1}"#,
                None,
            ),
            (
                "minecraft:block_display",
                r#"block_state:{id:"minecraft:oak_planks"}"#,
                None,
            ),
            (
                "minecraft:block_display",
                r#"block_state:{id:"minecraft:end_portal"}"#,
                Some((END_PORTAL_LAYER, [0.4375, 0.625])),
            ),
            (
                "minecraft:block_display",
                r#"block_state:{id:"minecraft:end_gateway"}"#,
                Some((END_GATEWAY_LAYER, [0.25, 0.75])),
            ),
            ("minecraft:text_display", r#"text:{text:"Glow"}"#, None),
        ] {
            game.handle_packet(C::AddEntity(play::AddEntity {
                id,
                uuid,
                kind: types.id(kind).unwrap(),
                position: [0.0, 70.0, -4.0],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }))
            .unwrap();
            let mut tracked = EntityState {
                id,
                kind: kind.into(),
                ..Default::default()
            };
            let transform = if end_cube.is_some() {
                ",transformation:{translation:[0.5f,0.25f,0.5f],scale:[2f,0.5f,1f],left_rotation:[0f,0f,0f,1f],right_rotation:[0f,0f,0f,1f]}"
            } else {
                ""
            };
            let tag = horizon_client::command::snbt::parse_fully(&format!(
                "{{Glowing:1b,glow_color_override:{override_color},{contents}{transform}}}"
            ))
            .unwrap();
            let stack = game.lan_display_data_kept(id as u32, &tag, &mut tracked);
            if let Some(stack) = stack {
                let (_, _, value) = tracked.meta.iter_mut().find(|entry| entry.0 == 23).unwrap();
                *value = Value::Item(Some(Stack::new(planks, stack.count as i32)));
            }
            let send = |game: &mut Game<'_>, values| {
                game.handle_packet(C::SetEntityData(play::SetEntityData { id, values }))
                    .unwrap();
            };
            let draw = |game: &mut Game<'_>, visible: bool, color: Option<u32>| {
                game.glowing_vertices.borrow_mut().clear();
                let mut model = Vec::new();
                game.block_item_display_geometry(camera, 0.0, &mut model);
                game.text_display_geometry(camera, 0.0, &mut model, &mut Vec::new());
                assert_eq!(model.is_empty(), !visible, "{contents}");
                if let Some((layer, y)) = end_cube.filter(|_| visible) {
                    assert_eq!(model.len(), 24, "{contents} should draw six faces");
                    assert!(model.iter().all(|v| v.layer == layer));
                    for (axis, planes) in [[0.5, 2.5], y, [-3.5, -2.5]].into_iter().enumerate() {
                        for coordinate in planes {
                            assert!(
                                model
                                    .as_chunks::<4>()
                                    .0
                                    .iter()
                                    .any(|face| face.iter().all(|v| v.pos[axis] == coordinate)),
                                "{contents} is missing its face at axis {axis}, {coordinate}"
                            );
                        }
                    }
                }
                let outline = game.glowing_vertices.borrow();
                if let Some(color) = color.filter(|_| kind != "minecraft:text_display") {
                    assert_eq!(outline.len(), model.len(), "{kind}");
                    for (outline, model) in outline.iter().zip(&model) {
                        assert_eq!(outline.color, color, "{kind}");
                        assert_eq!(
                            (outline.pos, outline.uv, outline.layer),
                            (model.pos, model.uv, model.layer)
                        );
                    }
                } else {
                    assert!(outline.is_empty(), "{kind} should draw no silhouette");
                }
            };

            game.score.board.add_to_team(member, team);
            send(game, tracked.meta);
            game.tick_text_displays();
            assert!(game.tracked_entity_glowing(id as u32), "{kind}");
            draw(game, true, Some(0xff56_3412));
            // Resetting metadata takes effect before another display tick.
            send(game, vec![(22, serializer::INT, Value::Int(-1))]);
            draw(game, true, Some(0xff55_55ff));
            game.score.board.remove_from_team(member);
            draw(game, true, Some(0xffff_ffff));
            send(game, vec![(22, serializer::INT, Value::Int(0))]);
            draw(game, true, Some(0xff00_0000));
            send(game, vec![(17, serializer::FLOAT, Value::Float(0.0))]);
            draw(game, false, None);
            send(game, vec![(17, serializer::FLOAT, Value::Float(1.0))]);
            draw(game, true, Some(0xff00_0000));
            send(
                game,
                vec![
                    (22, serializer::INT, Value::Int(override_color)),
                    (0, serializer::BYTE, Value::Byte(0)),
                ],
            );
            assert!(!game.tracked_entity_glowing(id as u32), "{kind}");
            draw(game, true, None);
            game.handle_packet(C::RemoveEntities(play::RemoveEntities { ids: vec![id] }))
                .unwrap();
        }
    });
}

#[test]
#[ignore = "daily"]
fn kept_display_data_is_what_a_build_gives() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let snbt = |s: &str| horizon_client::command::snbt::parse_fully(s).unwrap();
        let displays: [(&str, Tag, Tag); 3] = [
            (
                "minecraft:text_display",
                snbt(r#"{text:{text:"Shop",color:"gold"},billboard:"center",line_width:120}"#),
                snbt(r#"{text:{text:"Sold out",bold:1b},billboard:"center",background:0}"#),
            ),
            (
                "minecraft:block_display",
                snbt(r#"{block_state:{Name:"minecraft:oak_stairs",Properties:{facing:"east"}}}"#),
                snbt(r#"{block_state:{Name:"minecraft:glass"},brightness:{sky:15,block:3}}"#),
            ),
            (
                "minecraft:item_display",
                snbt(r#"{item:{id:"minecraft:diamond",count:3},item_display:"gui"}"#),
                snbt(
                    r#"{item:{id:"minecraft:apple",count:1},item_display:"head",glow_color_override:255}"#,
                ),
            ),
        ];
        let state = |kind: &str| EntityState {
            kind: kind.into(),
            ..Default::default()
        };
        for (id, (kind, first, second)) in displays.iter().enumerate() {
            let id = 900 + id as u32;
            // Ticks with the first compound, then the second, then the first
            // again: each answer is a fresh build's.
            for tag in [first, first, first, second, second, first] {
                let mut built = state(kind);
                let built_item = game.lan_display_data(tag, &mut built);
                assert!(!built.meta.is_empty(), "{kind}");
                let mut kept = state(kind);
                let kept_item = game.lan_display_data_kept(id, tag, &mut kept);
                assert_eq!(format!("{kept_item:?}"), format!("{built_item:?}"));
                assert_eq!(
                    format!("{:?}", kept.meta),
                    format!("{:?}", built.meta),
                    "{kind}"
                );
                assert_eq!(
                    format!("{:?}", kept.defaults),
                    format!("{:?}", built.defaults),
                    "{kind}"
                );
            }
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_fresh_arrow_reaches_a_guest_under_its_own_uuid() {
    use horizon_protocol::packets::play::Clientbound;
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let rx = crate::game::lan::mob_swing_sync_tests::guest_at(&mut game, [8.5, 64.0, 8.5]);
    let hub = &mut game.lan.as_mut().unwrap().hub;
    hub.update_guest(1, |g| {
        g.sent_chunks.insert((0, 0));
    })
    .unwrap();
    game.next_entity = 1000;
    let uuid = [0x54a7, 0, 0, 1];
    for kind in ["minecraft:arrow", "minecraft:snowball"] {
        let nbt = "{UUID:[I;21671,0,0,1],NoGravity:1b}";
        game.summon_with_nbt(kind, [8.5, 66.0, 8.5], nbt).unwrap();
        game.tick_lan(true);
        let sent: Vec<u128> = crate::game::native_stations_tests::sent(&rx)
            .into_iter()
            .filter_map(|packet| match packet {
                Clientbound::AddEntity(p) => Some(p.uuid),
                _ => None,
            })
            .collect();
        assert_eq!(sent, [ints_uuid(uuid)], "{kind}");
        let id = game.creatures.projectiles[0].id;
        game.remove_projectile(id);
    }
}

#[test]
fn summoned_ids_are_unique_and_survive_the_tracking_pass() {
    let mut next = 40;
    let mut roots = [0; 3];
    let returned = roots.each_mut().map(|id| assign_entity_id(&mut next, id));
    assert_eq!(returned, [41, 42, 43]);
    // Tracking sees the same roots plus an unrelated deferred entity.
    for id in &mut roots {
        assign_entity_id(&mut next, id);
    }
    let mut later = 0;
    assert_eq!(assign_entity_id(&mut next, &mut later), 44);
    assert_eq!(roots, returned);
    assert_eq!(next, 44);
}

#[test]
fn armor_stand_poses_send_only_what_differs() {
    let mut stand = horizon_client::entities::ArmorStand::new(1, Default::default(), 0.0);
    stand.pose[0] = [10.0, 20.0, 0.0];
    let meta = stand_poses(&stand);
    assert_eq!(
        meta,
        vec![(
            16,
            serializer::ROTATIONS,
            Value::Floats(vec![10.0, 20.0, 0.0])
        )]
    );
    let plain = horizon_client::entities::ArmorStand::new(1, Default::default(), 0.0);
    assert!(stand_poses(&plain).is_empty());
}

/// Issue #8050: a cart's custom display block and offset reach clients
/// as entries 11 and 12, the offset only off the kind's default.
#[test]
fn cart_display_block_and_offset_are_synched() {
    let mut e = state(1, "minecraft:minecart", [0.0; 3], 0.0, false);
    cart_display_data(&mut e, Some(BlockStateId(42)), Some(14), 6);
    assert_eq!(
        e.meta,
        vec![
            (11, serializer::OPTIONAL_BLOCK_STATE, Value::Id(42)),
            (12, serializer::INT, Value::Int(14)),
        ]
    );
    assert_eq!(
        e.defaults,
        vec![
            (11, serializer::OPTIONAL_BLOCK_STATE, Value::Id(0)),
            (12, serializer::INT, Value::Int(6)),
        ]
    );
    let mut plain = state(2, "minecraft:hopper_minecart", [0.0; 3], 0.0, false);
    cart_display_data(&mut plain, None, Some(1), 1);
    assert!(plain.meta.is_empty());
    assert_eq!(plain.defaults[1], (12, serializer::INT, Value::Int(1)));
}

#[test]
fn add_state_and_meta_helpers_reuse_pooled_capacity() {
    let mut states = States::default();
    let (kind_ptr, meta_ptr, meta_cap) = {
        let e = add_state(
            &mut states,
            10,
            "minecraft:armor_stand",
            [1.0, 2.0, 3.0],
            45.0,
            true,
        );
        let mut s = horizon_client::entities::ArmorStand::new(10, Default::default(), 0.0);
        s.pose[0] = [5.0, 0.0, 0.0];
        push_stand_poses(&mut e.meta, &s);
        vehicle_meta(e, 2, 1, 3.5);
        (e.kind.as_ptr(), e.meta.as_ptr(), e.meta.capacity())
    };
    assert!(meta_cap >= 2);

    states.clear();
    let (kind_ptr2, meta_ptr2, meta_cap2) = {
        let e = add_state(
            &mut states,
            11,
            "minecraft:boat",
            [4.0, 5.0, 6.0],
            0.0,
            false,
        );
        vehicle_meta(e, 0, 1, 0.0);
        (e.kind.as_ptr(), e.meta.as_ptr(), e.meta.capacity())
    };
    assert_eq!(kind_ptr2, kind_ptr);
    assert_eq!(meta_ptr2, meta_ptr);
    assert_eq!(meta_cap2, meta_cap);
}
