use super::*;
use horizon_client::health::{DamageLevel, Hurting};
use horizon_client::projectiles::ProjectileKind;
use mod_api::{Flow, ModEntry};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[test]
#[ignore = "daily"]
fn vanished_staff_are_excluded_from_the_arena_ticket() {
    use horizon_client::lan::guest::SPECTATOR;
    use mod_api::{PermissionNode, PermissionValueType};

    crate::game::native_guest_turn_tests::with_guests(|game| {
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.guests.remove(1);
        hub.update_guest(12, |g| g.loaded = true).unwrap();
        let node = PermissionNode::new("staff-tools.vanish.see", PermissionValueType::Boolean);
        hub.set_node_hidden(12, Some(node));
        game.update_chunk_tickets();
        assert!(!game.fight_has_players());
        assert!(game.fight_players().is_empty());
        assert!(!game.tickets.levels().entity_ticking(0, 0));
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |g| g.game_mode = SPECTATOR)
            .unwrap();
        game.update_chunk_tickets();
        assert!(!game.fight_has_players());
        assert!(!game.tickets.levels().entity_ticking(0, 0));
        let other = PermissionNode::new("other.vanish.see", PermissionValueType::Boolean);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_node_hidden(12, Some(other));
        game.update_chunk_tickets();
        assert!(game.fight_has_players());
        assert!(game.tickets.levels().entity_ticking(0, 0));
    });
}

#[test]
fn strafe_fireball_uses_the_float_dot_at_the_edge_of_its_arc() {
    // At 9.5 degrees the biased angle rounds to 9.99999F, not 10.
    assert!(within_strafe_angle(0.0, 0.16734260908141957, -1.0));
    assert!(!within_strafe_angle(0.0, 0.1673427885018913, -1.0));
}

/// Vanilla's `EnderDragon.findClosestNode` builds 24 nodes by feeding a
/// float angle to `Mth.cos`/`Mth.sin`, which index a 65,536-entry table of
/// f32 sines rather than calling `cosf`. Each pair is the `x`/`z` vanilla
/// floors out of that table (computed on the 26.4 client jar, whose `Mth`
/// rounds to the nearest table entry).
#[test]
fn dragon_path_nodes_match_the_vanilla_sine_table() {
    let expected = [
        (60, 0),
        (51, 29),
        (29, 51),
        (0, 60),
        (-30, 51),
        (-52, 29),
        (-60, 0),
        (-52, -30),
        (-30, -52),
        (0, -60),
        (29, -52),
        (51, -30),
        (40, 0),
        (28, 28),
        (0, 40),
        (-29, 28),
        (-40, 0),
        (-29, -29),
        (0, -40),
        (28, -29),
        (20, 0),
        (0, 20),
        (-20, 0),
        (0, -20),
    ];
    let got: Vec<(i32, i32)> = (0..24).map(dragon_node_column).collect();
    assert_eq!(got, expected);
}

#[test]
#[ignore = "daily"]
fn spawn_egg_dragons_join_independently_and_canceled_spawn_fails() {
    use mod_api::{EntityJoinLevelEvent, Hooks, ServerHost};
    use std::sync::{Mutex, atomic::AtomicBool};

    struct Observer {
        joins: Arc<Mutex<Vec<(u32, bool)>>>,
        cancel: Arc<AtomicBool>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Observer {
        fn entity_join_level(
            &self,
            _: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            if event.kind != "minecraft:ender_dragon" {
                return Flow::Continue;
            }
            self.joins
                .lock()
                .unwrap()
                .push((event.entity, event.loaded_from_disk));
            if self.cancel.load(Ordering::Relaxed) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }
    let joins = Arc::new(Mutex::new(Vec::new()));
    let cancel = Arc::new(AtomicBool::new(false));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "dragon-joins",
        Box::new(Observer {
            joins: joins.clone(),
            cancel: cancel.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.dragon.discard();
            game.native_joins_skip();
            let at = [4.5, 200.0, 4.5];
            let id = game
                .spawn_mob_spawned(
                    "minecraft:ender_dragon",
                    at,
                    super::super::creatures::SpawnSite::Finalizing(
                        horizon_client::mobs::spawn_rules::Reason::SpawnItemUse,
                    ),
                )
                .unwrap();
            assert_eq!(game.dragon.as_ref().unwrap().id, id);
            assert_eq!(*joins.lock().unwrap(), vec![(id, false)]);
            game.native_joins_flush(false, 0);
            assert_eq!(joins.lock().unwrap().len(), 1, "a join is told only once");
            let dispenser =
                SpawnSite::Finalizing(horizon_client::mobs::spawn_rules::Reason::Dispenser);
            assert!(game.spawn_dragon_spawned(at, dispenser).is_some());
            assert_eq!(joins.lock().unwrap().len(), 2, "both dragons join");

            game.dragon.discard();
            cancel.store(true, Ordering::Relaxed);
            // The dispenser calls the shared constructor directly.
            assert!(game.spawn_dragon_spawned(at, dispenser).is_none());
            assert!(game.dragon.is_none(), "a refused dragon never stays loaded");
            game.native_joins_flush(false, 0);
            assert_eq!(
                *joins.lock().unwrap(),
                vec![(id, false), (id + 9, false), (id + 18, false)]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn dragon_finalization_preserves_the_site_and_both_cancels() {
    use horizon_client::mobs::spawn_rules::Reason;
    use mod_api::{FinalizeSpawnEvent, Hooks, Host};

    #[derive(Clone, Copy, PartialEq)]
    enum Answer {
        Keep,
        Skip,
        Refuse,
    }
    struct Listener {
        answer: Answer,
        reason: Reason,
        calls: Arc<AtomicUsize>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Listener {
        fn finalize_spawn(&self, _: &dyn Host, event: &mut FinalizeSpawnEvent<'_>) -> Flow {
            assert_eq!(event.kind, "minecraft:ender_dragon");
            assert_eq!(event.reason, self.reason);
            assert!(event.spawner.is_none());
            self.calls.fetch_add(1, Ordering::Relaxed);
            match self.answer {
                Answer::Keep => Flow::Continue,
                Answer::Skip => Flow::Cancel,
                Answer::Refuse => {
                    event.spawn_cancelled = true;
                    Flow::Continue
                }
            }
        }
    }
    super::super::native_entity_refs::tests::with_game(|game| {
        for reason in [Reason::SpawnItemUse, Reason::Dispenser] {
            for answer in [Answer::Keep, Answer::Skip, Answer::Refuse] {
                game.dragon.discard();
                game.world.random.set_seed(42);
                let calls = Arc::new(AtomicUsize::new(0));
                let mods: mod_api::Mods = vec![ModEntry::new(
                    "dragon-finalize",
                    Box::new(Listener {
                        answer,
                        reason,
                        calls: calls.clone(),
                    }),
                )]
                .into();
                let result = mod_platform::testing::with_mods(mods, || {
                    game.spawn_dragon_spawned([4.5, 200.0, 4.5], SpawnSite::Finalizing(reason))
                });
                assert_eq!(calls.load(Ordering::Relaxed), 1);
                assert_eq!(result.is_none(), answer == Answer::Refuse);
                assert_eq!(game.dragon.is_none(), answer == Answer::Refuse);
                // snapTo always draws yaw; only completed Mob.finalizeSpawn
                // draws the follow-range triangle and handedness roll.
                let mut expected = LegacyRandom::new(42);
                let yaw = horizon_client::camera::wrap_degrees(expected.next_float() * 360.0);
                if let Some(dragon) = game.dragon.as_ref() {
                    assert_eq!(dragon.yaw, yaw);
                    assert_eq!(dragon.previous_yaw, yaw);
                }
                if answer == Answer::Keep {
                    expected.triangle(0.0, 0.114_850_000_000_000_01);
                    expected.next_float();
                }
                assert_eq!(game.world.random.next_long(), expected.next_long());
            }
        }
    });
}

#[test]
#[ignore = "daily"]
fn dragon_summon_command_finalizes_only_without_nbt() {
    use horizon_client::mobs::spawn_rules::Reason;
    use mod_api::{EntityJoinLevelEvent, FinalizeSpawnEvent, Hooks, Host, ServerHost};

    #[derive(Clone, Copy, PartialEq)]
    enum Answer {
        Keep,
        Skip,
        Refuse,
        RefuseJoin,
    }
    struct Listener {
        answer: Answer,
        reason: Reason,
        calls: Arc<AtomicUsize>,
        joins: Arc<AtomicUsize>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Listener {
        fn entity_join_level(
            &self,
            _: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            assert_eq!(event.kind, "minecraft:ender_dragon");
            assert!(!event.loaded_from_disk);
            self.joins.fetch_add(1, Ordering::Relaxed);
            if self.answer == Answer::RefuseJoin {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
        fn finalize_spawn(&self, _: &dyn Host, event: &mut FinalizeSpawnEvent<'_>) -> Flow {
            assert_eq!(event.kind, "minecraft:ender_dragon");
            assert_eq!(event.reason, self.reason);
            assert!(event.spawner.is_none());
            self.calls.fetch_add(1, Ordering::Relaxed);
            match self.answer {
                Answer::Keep | Answer::RefuseJoin => Flow::Continue,
                Answer::Skip => Flow::Cancel,
                Answer::Refuse => {
                    event.spawn_cancelled = true;
                    Flow::Continue
                }
            }
        }
    }
    super::super::native_entity_refs::tests::with_game(|game| {
        for nbt in [None, Some("{}"), Some("{Silent:1b}")] {
            let reason = Reason::Command;
            for answer in [
                Answer::Keep,
                Answer::Skip,
                Answer::Refuse,
                Answer::RefuseJoin,
            ] {
                game.dragon.discard();
                game.world.random.set_seed(42);
                let calls = Arc::new(AtomicUsize::new(0));
                let joins = Arc::new(AtomicUsize::new(0));
                let mods: mod_api::Mods = vec![ModEntry::new(
                    "dragon-finalize",
                    Box::new(Listener {
                        answer,
                        reason,
                        calls: calls.clone(),
                        joins: joins.clone(),
                    }),
                )]
                .into();
                let result = mod_platform::testing::with_mods(mods, || {
                    game.build_registries();
                    game.set_allow_commands(true);
                    let suffix = nbt.map(|tag| format!(" {tag}")).unwrap_or_default();
                    game.run_command(&format!(
                        "summon minecraft:ender_dragon 4.5 200 4.5{suffix}"
                    ))
                });
                assert_eq!(calls.load(Ordering::Relaxed), usize::from(nbt.is_none()));
                let refused_finalization = nbt.is_none() && answer == Answer::Refuse;
                assert_eq!(
                    joins.load(Ordering::Relaxed),
                    usize::from(!refused_finalization)
                );
                let refused = refused_finalization || answer == Answer::RefuseJoin;
                assert_eq!(result, !refused);
                assert_eq!(game.dragon.is_none(), refused);
                if !refused {
                    assert_eq!(game.dragon_silent(), nbt == Some("{Silent:1b}"));
                    let dragon = game.dragon.as_ref().unwrap();
                    assert_eq!(dragon.position, Vec3::new(4.5, 200.0, 4.5));
                    assert_eq!(dragon.yaw, 0.0);
                    assert_eq!(dragon.previous_yaw, 0.0);
                }
                // Command construction consumes no placement yaw. Mob.finalizeSpawn
                // draws follow range and handedness unless skipped. The NBT
                // loader seeds the dragon's own random without drawing from the level RNG.
                let mut expected = LegacyRandom::new(42);
                if nbt.is_none() && matches!(answer, Answer::Keep | Answer::RefuseJoin) {
                    expected.triangle(0.0, 0.114_850_000_000_000_01);
                    expected.next_float();
                }
                assert_eq!(game.world.random.next_long(), expected.next_long());
            }
        }
    });
}

#[test]
fn a_dragon_save_keeps_equipment_only_while_something_is_equipped() {
    use horizon_client::items::ItemStack;
    use horizon_items::equipment::{BODY, SADDLE};
    let mut d = Dragon::new(Vec3::ZERO, 0.0, 0);
    // An old save has no `equipment` key: the dragon loads empty and saves none.
    let old = d.to_nbt([0; 4], None);
    assert!(old.get("equipment").is_none());
    assert!(Dragon::from_nbt(&old, 0).unwrap().equipment.is_empty());
    // Body and saddle round-trip with their name and damage.
    let mut body = ItemStack::new("minecraft:diamond_horse_armor", 1);
    body.damage = 6;
    body.data_mut().custom_name = Some(Tag::String("Plate".into()));
    d.equipment[BODY] = Some(body);
    d.equipment[SADDLE] = Some(ItemStack::new("minecraft:saddle", 1));
    let saved = d.to_nbt([0; 4], None);
    assert_eq!(Dragon::from_nbt(&saved, 0).unwrap().equipment, d.equipment);
    // Saving over a raw save that holds a stale key removes it once emptied.
    d.equipment.take_all().for_each(drop);
    assert!(d.to_nbt([0; 4], Some(&saved)).get("equipment").is_none());
}

fn player_box(feet: [f64; 3]) -> (Aabb, Vec3) {
    (
        Aabb::new(
            Vec3::new(feet[0] - 0.3, feet[1], feet[2] - 0.3),
            Vec3::new(feet[0] + 0.3, feet[1] + 1.8, feet[2] + 0.3),
        ),
        Vec3::new(feet[0], feet[1], feet[2]),
    )
}

/// `Entity.load` and `EndCrystal.readAdditionalSaveData` read their booleans with
/// `getBooleanOr`: any number, `ShowBottom` true when absent.
#[test]
fn a_crystal_reads_its_flags_from_any_number() {
    let crystal = |fields: Vec<(&str, Tag)>| {
        let pos = [0.5f64, 64.0, 0.5].map(|v| Tag::Double(v.to_bits()));
        let mut all = vec![("Pos", Tag::List(pos.to_vec()))];
        all.extend(fields);
        Crystal::from_nbt(&Tag::compound(all), 0).unwrap()
    };
    let c = crystal(vec![
        ("Invulnerable", Tag::Byte(2)),
        ("ShowBottom", Tag::Int(0)),
    ]);
    assert!(c.invulnerable && !c.show_bottom);
    let c = crystal(Vec::new());
    assert!(!c.invulnerable && c.show_bottom);
}

/// Under `HORIZON_STILL` a crystal's spin and bob start from its position, whichever order
/// the crystals load in; without it each takes the next draw, as vanilla's do.
#[test]
fn a_still_crystal_starts_from_its_position_in_any_load_order() {
    let spikes = [Vec3::new(42.5, 77.0, 0.5), Vec3::new(-33.5, 95.0, 24.5)];
    let starts = |order: [usize; 2], still: bool| {
        let mut random = LegacyRandom::new(5);
        let mut times = [0; 2];
        for i in order {
            let drawn = random.next_int_bound(100_000).unwrap();
            times[i] = Crystal::start_time(spikes[i], drawn, still);
        }
        times
    };
    let still = starts([0, 1], true);
    assert_eq!(still, starts([1, 0], true));
    assert_ne!(still[0], still[1], "each crystal keeps its own phase");
    let first = LegacyRandom::new(5).next_int_bound(100_000).unwrap();
    assert_eq!(starts([0, 1], false)[0], first);
    assert_eq!(
        starts([1, 0], false)[1],
        first,
        "the first loaded takes the first draw"
    );
}
/// `Mth.wrapDegrees`: `% 360` then one step of 360, exact for a negative angle
/// (a remainder made positive and back again loses the float's low bits).
#[test]
fn wrap_is_mth_wrap_degrees() {
    for (d, wrapped) in [
        (-10.123456_f32, -10.123456_f32),
        (190.0, -170.0),
        (-190.0, 170.0),
        (540.25, 180.25 - 360.0),
        (-0.0001, -0.0001),
    ] {
        assert_eq!(wrap(d), wrapped, "{d}");
    }
    assert_eq!(wrap64(-10.123456789), -10.123456789);
}
/// `EnderDragon.tickDeath` roars (`globalLevelEvent(1028)`) only when
/// `!isSilent()`; `Silent` is saved only when set, as a byte.
#[test]
fn a_dragon_is_silent_only_with_a_set_silent_byte() {
    use horizon_core::nbt::{Compound, Tag};
    let with = |v: Option<i8>| {
        let mut map = Compound::new();
        if let Some(b) = v {
            map.insert("Silent".into(), Tag::Byte(b));
        }
        Tag::Compound(map)
    };
    assert!(!super::saved_silent(None));
    assert!(!super::saved_silent(Some(&with(None))));
    assert!(!super::saved_silent(Some(&with(Some(0)))));
    assert!(super::saved_silent(Some(&with(Some(1)))));
}

#[test]
fn breath_lifetime_excludes_the_wait() {
    assert!(!breath_expired(219, 200));
    assert!(breath_expired(220, 200));
    assert!(!breath_expired(619, 600));
    assert!(breath_expired(620, 600));
}

#[test]
fn breath_victims_cadence() {
    let (a, b) = (FightWho::Host, FightWho::Guest(1));
    let mut v = Vec::new();
    assert!(breath_victims(15, &mut v, [a]).is_empty());
    assert_eq!(breath_victims(20, &mut v, [a]), vec![a]);
    assert!(breath_victims(25, &mut v, [a]).is_empty());
    // A newcomer is hit at the next 5-tick check, not the next 20.
    assert_eq!(breath_victims(30, &mut v, [a, b]), vec![b]);
    assert!(breath_victims(35, &mut v, [a, b]).is_empty());
    assert_eq!(breath_victims(40, &mut v, [a, b]), vec![a]);
    assert_eq!(breath_victims(50, &mut v, [a, b]), vec![b]);
}

#[test]
fn instant_damage_at_cloud_scale() {
    assert_eq!(harm_amount(0), 3.0);
    assert_eq!(harm_amount(1), 6.0);
}

#[test]
fn cloud_box_is_half_a_block_tall_from_its_floor() {
    let at = [0.0, 64.0, 0.0];
    let hit = |feet: [f64; 3], r: f32| {
        let (b, p) = player_box(feet);
        cloud_hits(at, r, b, p)
    };
    assert!(hit([0.0, 64.0, 0.0], 3.0));
    // Feet above the 0.5 box: the old |dy| < 1 test hit here.
    assert!(!hit([0.0, 64.6, 0.0], 3.0));
    // Feet below, head reaching into the box.
    assert!(hit([0.0, 63.0, 0.0], 3.0));
    // Box overlaps but the centre is outside the radius.
    assert!(!hit([3.2, 64.0, 0.0], 3.0));
    assert!(hit([3.0, 64.0, 0.0], 3.0));
}

/// `DragonFireball.onHit` creates the cloud at the fireball's hit position.
/// The shared projectile engine stores the box bottom there, so no -0.5.
#[test]
#[ignore = "daily"]
fn a_fireballs_breath_cloud_starts_at_its_hit_position() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let at = Vec3::new(0.5, 120.0, 0.5);
        game.dragon_fireball_on_hit(at);
        let cloud = game.breath_clouds.last().expect("one breath cloud");
        assert_eq!(cloud.at, [at.x, at.y, at.z]);
    });
}

#[test]
fn fireball_cloud_snaps_to_a_player_within_four() {
    let (b, p) = player_box([2.0, 70.0, 1.0]);
    assert_eq!(
        fireball_cloud_origin([0.0, 70.0, 0.0], &[(b, p)]),
        [2.0, 70.0, 1.0]
    );
    let (b, p) = player_box([4.5, 70.0, 0.0]);
    assert_eq!(
        fireball_cloud_origin([0.0, 70.0, 0.0], &[(b, p)]),
        [0.0, 70.0, 0.0]
    );
}

#[test]
fn dying_dragons_keep_their_flight_pose_between_frames() {
    let mut dragon = Dragon::new(Vec3::new(0.0, 80.0, 0.0), 0.0, 432);
    dragon.history.fill((70.0, 170.0));
    dragon.position.y = 90.0;
    dragon.yaw = -170.0;
    dragon.record();
    assert_eq!(dragon.sample_lerp(0, 0.5), (80.0, 180.0));
    dragon.health = 0.0;
    for partial in [0.0, 0.25, 0.5, 0.75, 1.0] {
        assert_eq!(dragon.sample_lerp(0, partial), (70.0, 170.0));
    }
}

/// Driven by `tools/test_dragon_render_parity.py`; compares the actual
/// ray vertices with EnderDragonRenderer's captured VertexConsumer output.
#[test]
#[ignore]
fn dragon_render_parity_fixture() {
    let path = std::env::var("HORIZON_DRAGON_RENDER_OUTPUT").expect("harness output path");
    let mut cases = Vec::new();
    for t in [0.0, 0.05, 0.25, 0.5, 0.8, 0.9, 0.95, 1.0] {
        let mut vertices = Vec::new();
        dragon_rays(
            glam::Mat4::IDENTITY,
            t,
            horizon_client::hud::Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                w: 1,
                h: 1,
            },
            &mut vertices,
        );
        // The fourth quad vertex only pads a triangle for our index buffer.
        let triangles: Vec<_> = vertices
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|q| &q[..3])
            .map(|v| serde_json::json!([v.pos[0], v.pos[1], v.pos[2], v.color]))
            .collect();
        cases.push(triangles);
    }
    std::fs::write(path, serde_json::to_vec(&cases).unwrap()).unwrap();
}

#[test]
fn the_dying_model_reads_the_mask_where_it_reads_the_skin() {
    // The skin in the atlas's top-left quarter, the mask in its bottom-right one.
    let mut quad = [Vertex {
        pos: [0.0; 3],
        uv: [0.25, 0.125],
        layer: 0,
        color: 0,
        light: 0,
        normal: [0; 4],
        glint_uv: [0.0; 2],
    }];
    dissolve_mask(&mut quad, [0.0, 0.0, 0.5, 0.5], [0.5, 0.5, 1.0, 1.0]);
    assert_eq!(quad[0].glint_uv, [0.75, 0.625]);
    // ARGB.white(1 - deathTime / 200): floor(127.5), and past 200 the int shift wraps.
    assert_eq!(dissolve_color(100.0), 0x7FFF_FFFF);
    assert_eq!(dissolve_color(200.5), 0xFFFF_FFFF);
}

#[test]
fn death_rays_sample_inside_the_white_sprite() {
    // A four-texel white sprite surrounded by transparent atlas pixels.
    // A border UV can round outside it during perspective interpolation.
    let size = 1024.0;
    let white = horizon_client::hud::Rect {
        u0: 20.0 / size,
        v0: 60.0 / size,
        u1: 24.0 / size,
        v1: 64.0 / size,
        w: 4,
        h: 4,
    };
    for t in [0.25, 0.8, 0.95, 1.0] {
        let mut vertices = Vec::new();
        dragon_rays(glam::Mat4::IDENTITY, t, white, &mut vertices);
        assert!(!vertices.is_empty());
        for v in &vertices {
            assert!(
                v.uv[0] > white.u0 + 0.5 / size && v.uv[0] < white.u1 - 0.5 / size,
                "death-ray U touches the atlas border: {}",
                v.uv[0]
            );
            assert!(
                v.uv[1] > white.v0 + 0.5 / size && v.uv[1] < white.v1 - 0.5 / size,
                "death-ray V touches the atlas border: {}",
                v.uv[1]
            );
        }
    }
}

/// The damage type of the hits below, which count.
const HIT: Option<HurtSource> = Some(HurtSource {
    damage_type: "minecraft:player_attack",
    causing: 0,
    direct: 0,
    position: None,
});
fn dragon(phase: Phase) -> Dragon {
    let mut d = Dragon::new(Vec3::new(0.0, 70.0, 0.0), 0.0, 1);
    d.phase = phase;
    d
}

/// `EnderDragon.readAdditionalSaveData` reads `sitting_damage_received`
/// (`getFloatOr`, 0 when absent); the writer already saved it. Horizon
/// only wrote it, so a perched dragon that took a quarter of its health
/// but was saved before taking off came back with the damage forgotten.
#[test]
fn a_perched_dragons_damage_survives_the_chunk_save() {
    let mut d = dragon(Phase::Flaming { ticks: 0 });
    d.sitting_damage = 12.5;
    let mut tag = d.to_nbt([1, 2, 3, 4], None);
    let back = Dragon::from_nbt(&tag, 0).unwrap();
    assert_eq!(back.sitting_damage, 12.5);
    // No key at all reads as no damage accumulated.
    if let horizon_core::nbt::Tag::Compound(fields) = &mut tag {
        fields.remove(&"sitting_damage_received".into());
    }
    assert_eq!(Dragon::from_nbt(&tag, 0).unwrap().sitting_damage, 0.0);
}
fn flying() -> Phase {
    Phase::Holding {
        path: None,
        target: None,
        clockwise: false,
    }
}

/// `DragonLandingPhase.doClientTick`: eight puffs a tick from the head,
/// along `getHeadLookVector(1)` (a quarter turn of it is thrown away in
/// vanilla) plus the dragon's own motion.
#[test]
fn a_landing_dragon_breathes_eight_puffs_from_its_head() {
    let look = [0.0, -0.6, 0.8];
    let head = [10.0, 70.5, -3.0];
    let motion = [0.25, -0.05, 0.5];
    let mut random = LegacyRandom::new(7);
    let puffs = breath_puffs(
        &Phase::Landing { target: None },
        look,
        head,
        motion,
        &mut random,
    );
    assert_eq!(puffs.len(), 8);
    let speed = [
        -look[0] * f64::from(0.08_f32) + motion[0],
        -look[1] * f64::from(0.3_f32) + motion[1],
        -look[2] * f64::from(0.08_f32) + motion[2],
    ];
    for (at, v) in puffs {
        assert_eq!(v, speed);
        // The head's centre, jittered by `nextGaussian() / 2`.
        for a in 0..3 {
            assert!(
                (at[a] - head[a]).abs() < 2.0,
                "puff {} off the head: {at:?}",
                a
            );
        }
    }
}

/// `DragonSittingFlamingPhase.doClientTick`: on the even ticks of the first
/// ten, eight starts each breathe a fan of six puffs down the look line.
#[test]
fn a_flaming_dragon_breathes_a_fan_on_every_second_tick() {
    let look = [0.6, -0.0, 0.8];
    let head = [0.0, 65.5, 4.0];
    for (tick, want) in [(1, 0), (2, 48), (3, 0), (4, 48), (8, 48), (9, 0), (10, 0)] {
        let mut random = LegacyRandom::new(11);
        let puffs = breath_puffs(
            &Phase::Flaming { ticks: tick },
            look,
            head,
            [0.0; 3],
            &mut random,
        );
        assert_eq!(puffs.len(), want, "flame tick {tick}");
    }
    let mut random = LegacyRandom::new(11);
    let puffs = breath_puffs(
        &Phase::Flaming { ticks: 2 },
        look,
        head,
        [0.0; 3],
        &mut random,
    );
    for (i, (at, v)) in puffs.iter().enumerate() {
        let j = (i % 6) as f64;
        // Six puffs leave from each of the eight starts.
        assert_eq!(at, &puffs[i - i % 6].0);
        assert_eq!(
            *v,
            [
                -look[0] * f64::from(0.08_f32) * j,
                -look[1] * f64::from(0.6_f32),
                -look[2] * f64::from(0.08_f32) * j,
            ]
        );
    }
}

/// No other phase has a `doClientTick` that breathes.
#[test]
fn only_the_landing_and_flaming_phases_breathe() {
    let mut random = LegacyRandom::new(3);
    for phase in [
        flying(),
        Phase::Scanning { time: 5 },
        Phase::Hover { target: None },
        Phase::Takeoff {
            first: false,
            path: None,
            target: None,
        },
        Phase::Attacking { ticks: 3 },
        Phase::Dying {
            target: None,
            time: 0,
        },
    ] {
        assert!(
            breath_puffs(&phase, [0.0, -1.0, 0.0], [0.0; 3], [0.0; 3], &mut random).is_empty(),
            "{phase:?}"
        );
    }
}

#[test]
fn a_perched_dragon_shrugs_arrows_off() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let level = &mut test_level.level();
    // AbstractDragonSittingPhase.onHurt: an arrow does nothing, melee does.
    let mut d = dragon(Phase::Scanning { time: 0 });
    assert_eq!(d.hurt(level, 0, 9.0, HIT, true), Hurt::Shrugged);
    assert_eq!(d.health, MAX_HEALTH);
    assert_eq!(
        d.hurt(level, 0, 9.0, HIT, false),
        Hurt::Landed { full: true }
    );
    assert_eq!(d.health, MAX_HEALTH - 9.0);
    // In flight an arrow lands.
    let mut d = dragon(flying());
    assert_eq!(
        d.hurt(level, 0, 9.0, HIT, true),
        Hurt::Landed { full: true }
    );
    assert_eq!(d.health, MAX_HEALTH - 9.0);
    // DragonHoverPhase sits but keeps the base onHurt: an arrow lands (#20703).
    let mut d = dragon(Phase::Hover { target: None });
    assert_eq!(
        d.hurt(level, 0, 9.0, HIT, true),
        Hurt::Landed { full: true }
    );
    assert_eq!(d.health, MAX_HEALTH - 9.0);
}

/// `EnderDragon.knockback` calls `LivingEntity.knockback` only when the
/// phase is not sitting. `dealDefaultKnockback` uses `0.4F` away from the
/// attacker's feet. Resistance is 0 and `onGround` stays false
/// (`noPhysics`), so from velocity `(1, -0.3, 0.5)` and a source 3 by 4
/// blocks away the push is `(0.5 - 0.6p, -0.3, 0.25 - 0.8p)` with
/// `p = (double) 0.4F`. A perched hit, including one that makes it take
/// off, leaves the velocity alone. A hit inside the damage cooldown is
/// not a full hit, so it does not push either.
#[test]
fn a_melee_hit_knocks_a_flying_dragon_and_not_a_perched_one() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let from = Vec3::new(3.0, 70.0, 4.0);
    let velocity = Vec3::new(1.0, -0.3, 0.5);
    let power = f64::from(0.4_f32);
    let pushed = Vec3::new(0.5 - 0.6 * power, -0.3, 0.25 - 0.8 * power);

    let mut perched = dragon(Phase::Scanning { time: 0 });
    perched.velocity = velocity;
    assert_eq!(
        perched.hurt_from(level, 0, 9.0, HIT, false, Some(from), false),
        Hurt::Landed { full: true }
    );
    assert_eq!(perched.velocity, velocity);

    let mut taking_off = dragon(Phase::Flaming { ticks: 0 });
    taking_off.velocity = velocity;
    taking_off.hurt_from(level, 0, 60.0, HIT, false, Some(from), false);
    taking_off.settle_phases();
    assert!(matches!(taking_off.phase, Phase::Takeoff { .. }));
    assert_eq!(taking_off.velocity, velocity);

    let mut flying = dragon(flying());
    flying.velocity = velocity;
    assert_eq!(
        flying.hurt_from(level, 0, 9.0, HIT, false, Some(from), false),
        Hurt::Landed { full: true }
    );
    assert_eq!(flying.velocity, pushed);
    assert_eq!(
        flying.hurt_from(level, 0, 20.0, HIT, false, Some(from), false),
        Hurt::Landed { full: false }
    );
    assert_eq!(flying.velocity, pushed);
}

/// What a damage hook writes to the dragon's own velocity comes before the hit's knockback, as on
/// a mob, and stays when the hook cancels the hit. A write to anyone else is left to the game.
#[test]
fn a_hooks_push_comes_before_the_dragons_knockback() {
    use horizon_client::health::{DamageContainer, DamageHooks, HitWrite, Victim};
    fn push(level: &DamageLevel<'_>, entity: u32, delta: [f64; 3]) {
        let entity = mod_api::EntityRef::new(mod_api::WorldEpoch::new(1), entity);
        level.queue_hit_write(HitWrite::Push { entity, delta });
    }
    fn incoming(
        level: DamageLevel<'_>,
        hurting: Hurting<'_>,
        _: Victim,
        _: &mut DamageContainer,
    ) -> bool {
        let Hurting::Dragon(id, _) = hurting else {
            panic!("only a dragon is hurt here");
        };
        push(&level, id as u32, [0.5, 0.25, -0.5]);
        push(&level, 7, [1.0, 0.0, 0.0]);
        id == 9101
    }
    fn post(level: DamageLevel<'_>, _: Hurting<'_>, _: &DamageContainer) {
        push(&level, 9100, [0.0, 0.0, 2.0]);
    }
    let hooks = DamageHooks {
        incoming: Some(incoming),
        post: Some(post),
        ..DamageHooks::NONE
    };
    let mut test_level = horizon_client::health::TestLevel::with_hooks(0, hooks);
    let level = &mut test_level.level();
    let from = Vec3::new(3.0, 70.0, 4.0);
    let power = f64::from(0.4_f32);
    for (id, full, velocity) in [
        // The first push is halved with the rest and knocked back; the last one is not.
        (
            9100,
            true,
            Vec3::new(0.75 - 0.6 * power, 0.75, 0.25 - 0.8 * power + 2.0),
        ),
        (9101, false, Vec3::new(1.5, 0.75, 0.5)),
    ] {
        let mut d = dragon_as(id);
        d.velocity = Vec3::new(1.0, 0.5, 1.0);
        assert_eq!(
            d.hurt_from(level, 0, 9.0, HIT, false, Some(from), false),
            Hurt::Landed { full }
        );
        assert_eq!(d.velocity, velocity);
        let left = level.take_hit_writes();
        assert!(
            matches!(left[..], [HitWrite::Push { entity, .. }] if entity.id() == 7),
            "{left:?}"
        );
    }
}

/// Minimal registry for standalone part hits. Game tests below load the world's
/// real damage definitions and exercise tag replacement on reload.
pub(super) fn part_tags(kind: DamageKind) -> DamageTags {
    use horizon_world::damage_source::Catalog;
    use serde_json::json;
    static CATALOG: std::sync::LazyLock<Catalog> = std::sync::LazyLock::new(|| {
        let types: Vec<_> = [
            "arrow",
            "trident",
            "thrown",
            "wind_charge",
            "fireball",
            "on_fire",
            "player_attack",
            "wither_skull",
            "magic",
        ]
        .into_iter()
        .map(|name| {
            json!({
                "id": format!("minecraft:{name}"), "message_id": name, "exhaustion": "00000000",
                "scaling": "never", "effects": "hurt", "death_message_type": "default",
            })
        })
        .collect();
        Catalog::from_json(
            &json!({"data_version": horizon_world::DATA_VERSION, "types": types}),
            &json!({
                "minecraft:is_fire": r#"{"values":["minecraft:fireball","minecraft:on_fire"]}"#,
                "minecraft:cannot_hurt_perching_ender_dragon":
                    r#"{"values":["minecraft:arrow","minecraft:trident","minecraft:thrown","minecraft:wind_charge"]}"#,
            }),
        ).unwrap()
    });
    DamageTags::of(&CATALOG, horizon_client::health::damage_type(kind, true))
}

#[test]
fn a_part_refuses_fire() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let level = &mut test_level.level();
    // EnderDragonPart.hurtServer: the dragon is fire immune, so a
    // fireball's hit is refused on the head and on the other parts.
    for part in [0, 2] {
        let mut d = dragon(flying());
        let hurt = d.hurt_part(level, part, 6.0, HIT, DamageKind::Fireball);
        assert_eq!(hurt, Hurt::Refused);
        assert_eq!(d.health, MAX_HEALTH);
    }
    let mut d = dragon(flying());
    let hurt = d.hurt_part(level, 0, 5.0, HIT, DamageKind::Fireball);
    assert_eq!(hurt, Hurt::Refused);
    assert_eq!(d.health, MAX_HEALTH);
}

/// 26.4.1 `AbstractDragonSittingPhase.onHurt` goes by `#cannot_hurt_perching_ender_dragon`: arrows,
/// tridents, thrown things and every wind charge, whoever shot it. A fist still lands.
#[test]
fn a_perched_dragon_shrugs_off_the_damage_types_of_the_tag() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let level = &mut test_level.level();
    for kind in [
        DamageKind::Arrow,
        DamageKind::Trident,
        DamageKind::Thrown,
        DamageKind::WindCharge,
    ] {
        let mut d = dragon(Phase::Scanning { time: 0 });
        assert_eq!(d.hurt_part(level, 0, 1.0, HIT, kind), Hurt::Shrugged);
        assert_eq!(d.health, MAX_HEALTH, "{kind:?}");
        // In flight each of them lands.
        let mut d = dragon(flying());
        let hurt = d.hurt_part(level, 0, 1.0, HIT, kind);
        assert_eq!(hurt, Hurt::Landed { full: true });
        assert_eq!(d.health, MAX_HEALTH - 1.0, "{kind:?}");
    }
    let mut d = dragon(Phase::Scanning { time: 0 });
    let hurt = d.hurt_part(level, 0, 1.0, HIT, DamageKind::PlayerAttack);
    assert_eq!(hurt, Hurt::Landed { full: true });
}

/// Reload changes the very next part hit, including a pack that removes defaults.
#[test]
#[ignore = "daily"]
fn dragon_parts_follow_replaced_damage_tags_until_the_next_reload() {
    use horizon_client::motion::PlayerMotion;
    use horizon_world::loot::PackOverlay;

    super::super::native_entity_refs::tests::with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        let mut perched = dragon_as(405);
        perched.phase = Phase::Scanning { time: 0 };
        game.dragon.replace(perched);

        let files: Vec<_> = [
            ("always_hurts_ender_dragons", "arrow"),
            ("cannot_hurt_perching_ender_dragon", "spear"),
            ("is_fire", "player_attack"),
        ]
        .into_iter()
        .map(|(tag, value)| {
            let json =
                serde_json::json!({"replace": true, "values": [format!("minecraft:{value}")]});
            (
                format!("tags/minecraft:damage_type/{tag}"),
                vec![json.to_string().into_bytes()],
            )
        })
        .collect();
        game.health_resources = game
            .health_resources
            .with_packs(&game.options.resources, &PackOverlay::new(&files), true)
            .unwrap();

        // A part refuses fire before the perching phase. An unaffiliated blast
        // remains an explosion but no longer has permission to hurt the dragon.
        let hit =
            |game: &mut Game<'_>, player, kind| game.hit_special(SPECIAL, 8.0, player, kind, None);
        assert_eq!(hit(game, true, DamageKind::PlayerAttack), Hurt::Refused);
        assert_eq!(
            hit(game, false, DamageKind::Explosion),
            Hurt::Landed { full: false }
        );
        assert_eq!(game.dragon.as_ref().unwrap().health, 200.0);
        assert_eq!(hit(game, true, DamageKind::Spear), Hurt::Shrugged);
        assert_eq!(game.player.as_ref().unwrap().fire_ticks, 20);
        assert_eq!(
            hit(game, false, DamageKind::Arrow),
            Hurt::Landed { full: true }
        );
        assert_eq!(game.dragon.as_ref().unwrap().health, 192.0);

        game.health_resources = game
            .health_resources
            .with_packs(&game.options.resources, &PackOverlay::NONE, true)
            .unwrap();
        assert_eq!(hit(game, false, DamageKind::Arrow), Hurt::Shrugged);
        assert_eq!(game.dragon.as_ref().unwrap().health, 192.0);
    });
}

/// EnderDragon.onCrystalDestroyed hurts the head from the healing crystal.
#[test]
#[ignore = "daily"]
fn a_healing_crystal_pushes_the_dragon_when_the_pack_allows_knockback() {
    use horizon_world::loot::PackOverlay;

    super::super::native_entity_refs::tests::with_game(|game| {
        game.dim = super::super::Dim::End;
        game.reset_entity_residency();
        let files = [(
            "tags/minecraft:damage_type/no_knockback".to_string(),
            vec![br#"{"replace":true,"values":[]}"#.to_vec()],
        )];
        game.health_resources = game
            .health_resources
            .with_packs(&game.options.resources, &PackOverlay::new(&files), true)
            .unwrap();

        let crystal = Crystal::new(9000, Vec3::new(5.0, 70.0, 0.0), false, 0);
        let mut dragon = dragon_as(15);
        dragon.nearest_crystal = Some(crystal.join);
        game.dragon.replace(dragon);
        game.fight.dragon_uuid = Some(game.uuid_for(15));
        game.crystal_destroyed(&crystal, Some(FightWho::Host), false);

        let dragon = game.dragon.as_ref().unwrap();
        assert_eq!(dragon.health, 190.0);
        assert_eq!(dragon.velocity.x, -f64::from(0.4_f32));
        assert_eq!(dragon.velocity.z, 0.0);
    });
}

#[test]
fn only_a_player_owned_wither_skull_takes_the_dragons_health() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let level = &mut test_level.level();
    // WitherSkull.onHitEntity: EnderDragon.hurt takes the wither's skull
    // (not a player, not an explosion) but takes no health, even perched.
    let wither = super::super::wither::skull_source(Some(Who::Mob(7)), [0.0; 3]);
    assert_eq!((wither.amount, wither.kind), (8.0, DamageKind::WitherSkull));
    let mut d = dragon(Phase::Scanning { time: 0 });
    let hurt = d.hurt_part(level, 2, wither.amount, None, wither.kind);
    assert_eq!(hurt, Hurt::Landed { full: false });
    assert_eq!(d.health, MAX_HEALTH);
    // A player's skull: 8 on the head, 8 / 4 + 1 on the body.
    let player = super::super::wither::skull_source(Some(Who::Player), [0.0; 3]);
    let mut d = dragon(Phase::Scanning { time: 0 });
    let hurt = d.hurt_part(level, 0, player.amount, HIT, player.kind);
    assert_eq!(hurt, Hurt::Landed { full: true });
    assert_eq!(d.health, MAX_HEALTH - 8.0);
    let mut d = dragon(flying());
    d.hurt_part(level, 2, player.amount, HIT, player.kind);
    assert_eq!(d.health, MAX_HEALTH - 3.0);
}

#[test]
fn the_cooldown_lets_only_the_excess_through() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let level = &mut test_level.level();
    // LivingEntity.hurtServer: damageCooldownTime > 10 keeps lastHurt.
    let mut d = dragon(flying());
    assert_eq!(
        d.hurt(level, 0, 6.0, HIT, false),
        Hurt::Landed { full: true }
    );
    assert_eq!(
        d.hurt(level, 0, 4.0, HIT, false),
        Hurt::Landed { full: false }
    );
    assert_eq!(d.health, MAX_HEALTH - 6.0);
    assert_eq!(
        d.hurt(level, 0, 10.0, HIT, false),
        Hurt::Landed { full: false }
    );
    assert_eq!(d.health, MAX_HEALTH - 10.0);
    // Ten ticks on, the window is over: a full hit again.
    d.invulnerable = 10;
    assert_eq!(
        d.hurt(level, 0, 3.0, HIT, false),
        Hurt::Landed { full: true }
    );
    assert_eq!(d.health, MAX_HEALTH - 13.0);
}

#[test]
fn parts_and_sources() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let level = &mut test_level.level();
    // Neither head nor neck: a quarter plus one.
    let mut d = dragon(flying());
    assert_eq!(
        d.hurt(level, 2, 20.0, HIT, false),
        Hurt::Landed { full: true }
    );
    assert_eq!(d.health, MAX_HEALTH - 6.0);
    // Not a player's and not an explosion: true, but no damage.
    let mut d = dragon(flying());
    assert_eq!(
        d.hurt(level, 0, 20.0, None, false),
        Hurt::Landed { full: false }
    );
    assert_eq!(d.health, MAX_HEALTH);
    // Too little after the part's cut, and nothing while dying.
    assert_eq!(d.hurt(level, 3, 0.001, HIT, false), Hurt::Refused);
    d.phase = Phase::Dying {
        target: None,
        time: 0,
    };
    assert_eq!(d.hurt(level, 0, 20.0, HIT, false), Hurt::Refused);
}

/// The dragon hits the hook of these tests saw: entity, damage type,
/// causing and direct entities, amount.
type Seen = (String, i32, i32, f32);
static SEEN: std::sync::Mutex<Vec<(i32, Seen)>> = std::sync::Mutex::new(Vec::new());
fn seen(entity: i32) -> Vec<Seen> {
    let seen = SEEN.lock().unwrap();
    seen.iter()
        .filter(|s| s.0 == entity)
        .map(|s| s.1.clone())
        .collect()
}
/// Sets the native damage hook of these tests: it records the dragon
/// hits of entities 9001 to 9005, cancels 9001's, doubles 9002's, makes
/// 9003's -5 and 9004's NaN. The other tests' dragons are entity 0.
fn hooks() -> horizon_client::health::DamageHooks {
    use horizon_client::health::{DamageContainer, DamageHooks, Victim};
    fn hook(
        _: DamageLevel<'_>,
        hurting: Hurting<'_>,
        _: Victim,
        container: &mut DamageContainer,
    ) -> bool {
        let Hurting::Dragon(entity @ 9001..=9005, s) = hurting else {
            return false;
        };
        let amount = container.new_damage();
        let hit = (s.damage_type.to_owned(), s.causing, s.direct, amount);
        SEEN.lock().unwrap().push((entity, hit));
        match entity {
            9002 => container.set_new_damage(amount * 2.0),
            9003 => container.set_new_damage(-5.0),
            9004 => container.set_new_damage(f32::NAN),
            _ => {}
        }
        entity == 9001
    }
    DamageHooks {
        incoming: Some(hook),
        ..DamageHooks::NONE
    }
}
#[test]
fn base_check_only_receives_qualifying_dragon_hits() {
    let mut d = dragon(flying());
    assert!(d.reaches_base_check(0, 1.0, true, true));
    assert!(!d.reaches_base_check(0, 1.0, false, false));
    assert!(!d.reaches_base_check(BODY, 0.001, true, false));
    d.set_phase(Phase::Dying {
        target: None,
        time: 0,
    });
    assert!(!d.reaches_base_check(0, 1.0, true, false));
}

/// Cancels every `dragon_change_phase` and remembers what was asked.
struct KeepPhase(std::sync::Arc<std::sync::Mutex<Vec<(i32, i32)>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for KeepPhase {
    fn dragon_change_phase(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::DragonChangePhaseEvent<'_>,
    ) -> mod_api::Flow {
        self.0
            .lock()
            .unwrap()
            .push((event.current.id(), event.new_phase.id()));
        mod_api::Flow::Cancel
    }
}

#[test]
#[ignore = "daily"]
fn a_hit_that_would_make_the_dragon_take_off_asks_mods_but_dying_is_never_offered() {
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "keep-phase",
        Box::new(KeepPhase(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let hit = |game: &mut Game<'_>, amount| {
                game.hurt_dragon(0, amount, Some(FightWho::Host), DamageKind::Generic)
            };
            // Perched and flaming: 60 damage is over a quarter of its health, so it
            // would take off (4); the listener keeps it on the fountain (5).
            game.dragon.replace(dragon(Phase::Flaming { ticks: 0 }));
            assert_eq!(hit(game, 60.0), Hurt::Landed { full: true });
            assert_eq!(game.dragon.as_ref().unwrap().phase.id(), 5);
            assert_eq!(*asked.lock().unwrap(), vec![(5, 4)]);
            // Flying with its last health: the killing blow starts the dying flight (9)
            // whatever the listener says, and is not asked about.
            asked.lock().unwrap().clear();
            game.dragon.replace(dragon(flying()));
            game.dragon.as_mut().unwrap().health = 1.0;
            hit(game, 5.0);
            assert_eq!(game.dragon.as_ref().unwrap().phase.id(), 9);
            assert!(asked.lock().unwrap().is_empty());
        })
    });
}

#[test]
#[ignore = "daily"]
fn a_phase_asked_while_the_hook_runs_is_applied_without_asking_again() {
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "keep-phase",
        Box::new(KeepPhase(asked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.dragon.replace(dragon(flying()));
            // What a listener's nested change sees: the guard is up.
            game.dragon.as_mut().unwrap().changing_phase = true;
            assert!(game.change_dragon_phase(Phase::Flaming { ticks: 0 }));
            assert_eq!(game.dragon.as_ref().unwrap().phase.id(), 5);
            assert!(asked.lock().unwrap().is_empty());
            // Down again, the same change is asked about (and the listener cancels it).
            game.dragon.as_mut().unwrap().changing_phase = false;
            assert!(!game.change_dragon_phase(Phase::Takeoff {
                first: true,
                path: None,
                target: None,
            }));
            assert_eq!(asked.lock().unwrap().len(), 1);
            assert!(!game.dragon.as_ref().unwrap().changing_phase);
        })
    });
}

#[test]
#[ignore = "daily"]
fn carry_dragon_dispatches_only_after_phase_and_source_guards() {
    struct Probe(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Probe {
        fn entity_invulnerability_check(
            &self,
            _: mod_api::LevelSide<'_>,
            _: &mut mod_api::EntityInvulnerabilityCheckEvent<'_>,
        ) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let heard = Arc::new(AtomicUsize::new(0));
    let mods = vec![mod_api::ModEntry::new(
        "probe",
        Box::new(Probe(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.dragon.replace(dragon(Phase::Scanning { time: 0 }));
            let hit = |game: &mut Game<'_>, player: bool, kind| {
                game.hurt_dragon(0, 2.0, player.then_some(FightWho::Host), kind)
            };
            assert_eq!(hit(game, true, DamageKind::Trident), Hurt::Shrugged);
            assert_eq!(heard.load(Ordering::SeqCst), 0);
            game.dragon.replace(dragon(flying()));
            let id = game.dragon.as_ref().unwrap().id;
            assert!(game.command_damage_dragon(
                id,
                2.0,
                "minecraft:generic",
                DamageKind::Generic,
                (None, None, None)
            ));
            assert_eq!(heard.load(Ordering::SeqCst), 0);
            assert!(matches!(
                hit(game, false, DamageKind::Generic),
                Hurt::Landed { .. }
            ));
            assert_eq!(heard.load(Ordering::SeqCst), 0);
            hit(game, true, DamageKind::Generic);
            assert_eq!(heard.load(Ordering::SeqCst), 1);
        });
    });
}

fn dragon_as(entity: u32) -> Dragon {
    let mut d = dragon(flying());
    d.id = entity;
    d
}

#[test]
fn dragon_invulnerability_hook_blocks_the_matching_damage_type() {
    use horizon_client::health::DamageHooks;
    fn hook(_: DamageLevel<'_>, hurting: Hurting<'_>, vanilla: bool) -> bool {
        match hurting {
            Hurting::Dragon(9100, source) => source.damage_type == "minecraft:arrow",
            _ => vanilla,
        }
    }
    let hooks = DamageHooks {
        invulnerable: Some(hook),
        ..DamageHooks::NONE
    };
    let mut test_level = horizon_client::health::TestLevel::with_hooks(0, hooks);
    let level = &mut test_level.level();
    let mut d = dragon_as(9100);
    let arrow = HurtSource {
        damage_type: "minecraft:arrow",
        ..HIT.unwrap()
    };
    let generic = HurtSource {
        damage_type: "minecraft:generic",
        ..HIT.unwrap()
    };
    assert_eq!(
        d.hurt(level, 0, 4.0, Some(arrow), false),
        Hurt::Landed { full: false }
    );
    assert_eq!(d.health, MAX_HEALTH);
    assert_eq!(
        d.hurt(level, 0, 4.0, Some(generic), false),
        Hurt::Landed { full: true }
    );
    assert_eq!(d.health, MAX_HEALTH - 4.0);
}

#[test]
fn dragon_part_respects_a_hook_override_of_fire_immunity() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut d = dragon(flying());
    assert_eq!(
        d.hurt_part_from(level, 0, 4.0, HIT, DamageKind::OnFire, None, false),
        Hurt::Refused
    );
    assert_eq!(
        d.hurt_part_from(level, 0, 4.0, HIT, DamageKind::OnFire, None, true),
        Hurt::Landed { full: true }
    );
    assert_eq!(d.health, MAX_HEALTH - 4.0);
}

#[test]
fn the_native_damage_hook_changes_or_cancels_a_dragons_hit() {
    let mut test_level = horizon_client::health::TestLevel::with_hooks(0, hooks());
    let level = &mut test_level.level();
    // EnderDragon.hurt returns true whatever reallyHurt did. A canceled
    // hit takes no health, starts no cooldown and isn't full: what
    // hurt_dragon_part reads to credit the player and play the hurt sound.
    let mut d = dragon_as(9001);
    let arrow = HurtSource {
        damage_type: "minecraft:arrow",
        causing: 12,
        direct: 0,
        position: None,
    };
    let hurt = d.hurt(level, 0, 9.0, Some(arrow), false);
    assert_eq!(hurt, Hurt::Landed { full: false });
    assert_eq!(seen(9001), [("minecraft:arrow".to_owned(), 12, 0, 9.0)]);
    assert_eq!(d.health, MAX_HEALTH);
    assert_eq!((d.invulnerable, d.last_hurt, d.hurt_time), (0, 0.0, 0));
    // The hook sees the amount after the part's cut (20 / 4 + 1).
    let mut d = dragon_as(9002);
    assert_eq!(
        d.hurt(level, 2, 20.0, HIT, false),
        Hurt::Landed { full: true }
    );
    assert_eq!(
        seen(9002),
        [("minecraft:player_attack".to_owned(), 0, 0, 6.0)]
    );
    assert_eq!(d.health, MAX_HEALTH - 12.0);
    // Neither a hit that doesn't count nor one cut below 0.01 reaches
    // reallyHurt.
    let mut d = dragon_as(9005);
    assert_eq!(
        d.hurt(level, 0, 9.0, None, false),
        Hurt::Landed { full: false }
    );
    assert_eq!(d.hurt(level, 3, 0.001, HIT, false), Hurt::Refused);
    assert!(seen(9005).is_empty());
    // LivingEntity.hurtServer: a negative amount hurts by 0, a NaN by
    // Float.MAX_VALUE (the killing blow: the dying flight).
    let mut d = dragon_as(9003);
    assert_eq!(
        d.hurt(level, 0, 9.0, HIT, false),
        Hurt::Landed { full: true }
    );
    assert_eq!(d.health, MAX_HEALTH);
    let mut d = dragon_as(9004);
    assert_eq!(
        d.hurt(level, 0, 9.0, HIT, false),
        Hurt::Landed { full: true }
    );
    assert_eq!(d.health, 1.0);
    d.settle_phases();
    assert!(matches!(d.phase, Phase::Dying { .. }));
}

#[test]
fn a_hit_names_the_player_behind_it() {
    let source = |kind, by, direct| {
        let s = super::hurt_source(kind, by, direct);
        (s.damage_type, s.causing, s.direct)
    };
    let melee = source(DamageKind::PlayerAttack, Some(12), None);
    assert_eq!(melee, ("minecraft:player_attack", 12, 12));
    let mut arrow = Projectile::new(
        ProjectileKind::Trident { critical: false },
        Vec3::ZERO,
        None,
    );
    arrow.id = 37;
    let shot = source(DamageKind::Arrow, Some(12), Some(arrow.id as i32));
    assert_eq!(shot, ("minecraft:arrow", 12, 37));
    let skull = source(DamageKind::WitherSkull, Some(12), Some(arrow.id as i32));
    assert_eq!(skull, ("minecraft:wither_skull", 12, 37));
    // DamageSources.magic(): an ownerless skull names no direct entity.
    let magic = source(DamageKind::Magic, None, Some(arrow.id as i32));
    assert_eq!(magic, ("minecraft:magic", 0, 0));
    let blast = source(DamageKind::Explosion, Some(12), None);
    assert_eq!(blast, ("minecraft:player_explosion", 12, 0));
    let blast = source(DamageKind::Explosion, None, None);
    assert_eq!(blast, ("minecraft:explosion", 0, 0));
}

#[test]
fn deferred_killing_blow_clamps_health_until_handle_killing_blow() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let level = &mut test_level.level();
    // Flying dragon: deferred killing blow leaves health at 0 without entering Dying,
    // then handle_killing_blow starts the dying flight at health 1.
    let mut d = dragon(flying());
    d.health = 5.0;
    assert_eq!(
        d.hurt_part_with(
            level,
            0,
            10.0,
            HIT,
            part_tags(DamageKind::PlayerAttack),
            None,
            true,
            false
        ),
        Hurt::Landed { full: true }
    );
    assert_eq!(d.health, 0.0);
    d.settle_phases();
    assert!(!matches!(d.phase, Phase::Dying { .. }));
    d.handle_killing_blow();
    d.settle_phases();
    assert_eq!(d.health, 1.0);
    assert!(matches!(d.phase, Phase::Dying { .. }));

    // Sitting dragon: handle_killing_blow keeps health at 0 and does not enter Dying.
    let mut sitting = dragon(Phase::Flaming { ticks: 0 });
    sitting.health = 5.0;
    assert_eq!(
        sitting.hurt_part_with(
            level,
            0,
            10.0,
            HIT,
            part_tags(DamageKind::PlayerAttack),
            None,
            true,
            false,
        ),
        Hurt::Landed { full: true }
    );
    assert_eq!(sitting.health, 0.0);
    sitting.handle_killing_blow();
    sitting.settle_phases();
    assert_eq!(sitting.health, 0.0);
    assert!(!matches!(sitting.phase, Phase::Dying { .. }));
}

#[test]
fn a_quarter_of_its_health_while_perched_makes_it_take_off() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut d = dragon(Phase::Flaming { ticks: 0 });
    d.hurt(level, 0, 30.0, HIT, false);
    assert!(d.phase.sitting());
    d.invulnerable = 0;
    d.hurt(level, 0, 21.0, HIT, false);
    d.settle_phases();
    assert!(matches!(d.phase, Phase::Takeoff { .. }));
    assert_eq!(d.sitting_damage, 0.0);
}

#[test]
fn an_explosion_pushes_the_dragon_along_the_blast() {
    let mut d = dragon(flying());
    d.position = Vec3::new(0.0, 70.0, 0.0);
    d.velocity = Vec3::ZERO;
    // Power 5 right under the dragon: it is thrown up, away from the blast.
    let push = d.explosion_knockback([0.0, 66.0, 0.0], 5.0, 1.0).unwrap();
    assert!(push[1] > 0.0 && push[0] == 0.0 && push[2] == 0.0);
    // Out of reach or fully covered: no push.
    assert_eq!(d.explosion_knockback([0.0, 40.0, 0.0], 5.0, 1.0), None);
    assert_eq!(
        d.explosion_knockback([0.0, 66.0, 0.0], 5.0, 0.0),
        Some([0.0; 3])
    );
}

#[test]
fn explosions_hit_each_part_by_its_exposure() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut d = dragon(flying());
    for (i, part) in d.parts.iter_mut().enumerate() {
        part.0 = Vec3::new(i as f64 * 4.0, 70.0, 0.0);
    }
    // A power-6 blast at the dragon's feet: diameter 12.
    let center = [0.0, 70.0, 0.0];
    let open = d.explosion_hits(center, 6.0, |_| 1.0);
    // The dragon itself (its body), then the parts within 12 blocks.
    let parts: Vec<usize> = open.iter().map(|h| h.0).collect();
    assert_eq!(parts, vec![2, 0, 1, 2, 3]);
    // At the centre: (1 + 1) / 2 * 7 * 12 + 1.
    assert_eq!(open[0].1, 85.0);
    // Behind cover (no ray reaches the box) only the 1 is left.
    let covered = d.explosion_hits(center, 6.0, |_| 0.0);
    assert!(covered.iter().all(|h| h.1 == 1.0));
    // Through the cooldown the strongest hit after the part's cut wins.
    for (part, amount) in open {
        d.hurt(level, part, amount, HIT, false);
    }
    assert_eq!(d.health, MAX_HEALTH - 85.0);
}

fn player(who: FightWho, x: f64, creative: bool, spectator: bool) -> FightPlayer {
    let position = Vec3::new(x, 64.0, 0.0);
    FightPlayer {
        who,
        position,
        bounds: Aabb::new(position, Vec3::new(x + 0.6, 65.8, 0.6)),
        alive: true,
        creative,
        spectator,
        visibility: 1.0,
    }
}

#[test]
fn the_first_crystal_destroyed_in_a_tick_names_the_strafed_player() {
    // DragonHoldingPatternPhase.onCrystalDestroyed strafes at once, and
    // the strafing phase ignores the next crystal.
    let (host, guest) = (
        player(FightWho::Host, 1.0, false, false),
        player(FightWho::Guest(8), 2.0, false, false),
    );
    let mut d = dragon(flying());
    d.strafe_after_crystal(Some(&host));
    d.strafe_after_crystal(Some(&guest));
    assert_eq!(d.strafe_request, Some(FightWho::Host));
    // Nobody, or a player it can't attack, leaves the next crystal free.
    let creative = player(FightWho::Host, 1.0, true, false);
    let mut d = dragon(flying());
    d.strafe_after_crystal(None);
    d.strafe_after_crystal(Some(&creative));
    d.strafe_after_crystal(Some(&guest));
    assert_eq!(d.strafe_request, Some(FightWho::Guest(8)));
    // Only while it holds its pattern.
    let mut d = dragon(Phase::Scanning { time: 0 });
    d.strafe_after_crystal(Some(&guest));
    assert_eq!(d.strafe_request, None);
}

#[test]
fn the_dragon_targets_any_player_it_can_attack() {
    let at = Vec3::new(0.0, 64.0, 0.0);
    // A spectating host and a creative guest are never targets: the
    // survival guest further away is.
    let players = [
        player(FightWho::Host, 1.0, false, true),
        player(FightWho::Guest(7), 2.0, true, false),
        player(FightWho::Guest(8), 30.0, false, false),
    ];
    let t = nearest_enemy(&players, at, None, |_| true);
    assert_eq!(t.map(|p| p.who), Some(FightWho::Guest(8)));
    // Out of a 20-block range, or filtered out: none.
    assert!(nearest_enemy(&players, at, Some((at, 20.0)), |_| true).is_none());
    assert!(nearest_enemy(&players, at, None, |p| p.position.x < 10.0).is_none());
    // The nearest of several, measured from where it looks (the egg).
    let players = [
        player(FightWho::Host, 5.0, false, false),
        player(FightWho::Guest(8), -3.0, false, false),
    ];
    let t = nearest_enemy(&players, at, None, |_| true);
    assert_eq!(t.map(|p| p.who), Some(FightWho::Guest(8)));
    let t = nearest_enemy(&players, Vec3::new(9.0, 64.0, 0.0), None, |_| true);
    assert_eq!(t.map(|p| p.who), Some(FightWho::Host));
}

/// `TargetingConditions.test` with the dragon as targeter scales a range by
/// `getVisibilityPercent`, to no less than 2 blocks: a perched dragon's
/// 20-block scan misses a player sneaking 18 blocks off (16 blocks) and an
/// unarmoured invisible one 3 blocks off (0.07 × 20, floored at 2); a full
/// suit keeps an invisible player seen out to 14 blocks.
#[test]
fn sneaking_and_invisibility_shorten_the_dragons_ranges() {
    let at = Vec3::new(0.0, 64.0, 0.0);
    let seen = |x: f64, sneaking, invisible, cover| {
        let mut p = player(FightWho::Host, x, false, false);
        p.visibility = visibility_percent(sneaking, invisible, cover, &Vec::new());
        nearest_enemy(&[p], at, Some((at, 20.0)), |_| true).is_some()
    };
    assert!(seen(18.0, false, false, 0.0));
    assert!(!seen(18.0, true, false, 0.0));
    assert!(seen(15.0, true, false, 0.0));
    assert!(!seen(3.0, false, true, 0.0));
    assert!(seen(2.0, false, true, 0.0));
    assert!(seen(13.5, false, true, 1.0));
    assert!(!seen(14.5, false, true, 1.0));
}
/// `DragonSittingScanningPhase.doServerTick` searches with the dragon as
/// targeter, and `TargetingConditions.test` asks the difficulty only without
/// one: on Peaceful a dragon that scanned 100 ticks with nobody in its
/// 20-block range charges a survival player 30 blocks off, not taking off.
#[test]
#[ignore = "daily"]
fn on_peaceful_a_perched_dragon_still_charges_a_player() {
    use horizon_client::motion::PlayerMotion;
    super::super::native_entity_refs::tests::with_game(|game| {
        game.ui.difficulty = 0;
        game.creative = false;
        let at = Vec3::new(30.0, 70.0, 0.0);
        game.player = Some(PlayerMotion::new(game.motion, at).unwrap());
        game.dragon.replace(dragon(Phase::Scanning { time: 99 }));
        game.tick_phase();
        let phase = &game.dragon.as_ref().unwrap().phase;
        assert!(
            matches!(phase, Phase::Charging { target: Some(t), .. } if *t == at),
            "{phase:?}"
        );
    });
}
#[test]
fn a_landed_hurt_sets_the_dragon_hurt_flash_time() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut d = dragon_as(42);
    assert_eq!(d.hurt_time, 0);
    let hurt = d.hurt(level, 0, 5.0, HIT, false);
    assert_eq!(hurt, Hurt::Landed { full: true });
    assert_eq!(d.hurt_time, 10);
}

#[test]
#[ignore = "daily"]
fn the_tracked_dragon_lists_its_data_defaults() {
    use horizon_protocol::entity_data::serializer;
    super::super::native_entity_refs::tests::with_game(|game| {
        let mut dragon = Dragon::new(Vec3::ZERO, 0.0, 0);
        dragon.id = 15;
        game.dragon.replace(dragon);
        let state = game.lan_dragon_states(0).next().unwrap();
        assert_eq!(
            state.defaults,
            vec![
                (4, serializer::BOOLEAN, Value::Bool(false)),
                (9, serializer::FLOAT, Value::Float(1.0)),
                (15, serializer::BYTE, Value::Byte(0)),
                (16, serializer::INT, Value::Int(10)),
            ]
        );
    });
}

/// `EnderDragonFight.CODEC` keeps the respawn's crystals as UUIDs under
/// `respawn_crystals`: a vanilla file's list loads, and is written back in the
/// same form, so a respawn in progress survives a move between the games.
/// A Horizon file's older blocks are read too, and stay blocks until a crystal
/// stands on them.
#[test]
fn respawn_crystals_load_and_save_as_vanilla_uuids() {
    let uuids = [[1, 2, 3, 4], [-5, 6, -7, 8]];
    let vanilla = Tag::compound([(
        "respawn_crystals",
        Tag::List(uuids.iter().map(|u| Tag::IntArray(u.to_vec())).collect()),
    )]);
    let loaded = respawn_crystals_from_nbt(Some(&vanilla));
    assert_eq!(
        loaded,
        uuids.map(RespawnCrystal::Uuid).to_vec(),
        "vanilla's respawn crystals"
    );
    let saved = respawn_crystals_to_nbt(&loaded);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].0, "respawn_crystals");
    assert_eq!(Some(&saved[0].1), vanilla.get("respawn_crystals"));

    let older = Tag::compound([("horizon_respawn_crystals", Tag::IntArray(vec![3, 65, 0]))]);
    let loaded = respawn_crystals_from_nbt(Some(&older));
    assert_eq!(loaded, vec![RespawnCrystal::At(Vec3::new(3.5, 65.0, 0.5))]);
    let saved = respawn_crystals_to_nbt(&loaded);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].0, "horizon_respawn_crystals");
    assert_eq!(saved[0].1, Tag::IntArray(vec![3, 65, 0]));
    // No respawn: neither key, as vanilla leaves the empty list out.
    assert!(respawn_crystals_to_nbt(&[]).is_empty());
}

/// `DragonHoldingPatternPhase.findNewTarget` aims the fight's dragon at the
/// outer ring whenever its fight is set (`aliveCrystals() >= 0`), while
/// `DragonStrafePlayerPhase.findNewTarget` and any dragon that isn't the
/// fight's keep to the middle ring once no crystal stands
/// (`aliveCrystals() > 0`). `findPath` never enters the outer ring then, so
/// an outer target the dragon's own node is nearest to gives no path.
#[test]
#[ignore = "daily"]
fn the_holding_pattern_aims_at_the_outer_ring_with_no_crystal_left() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.dim = super::super::Dim::End;
        game.reset_entity_residency();
        let mut dragon = Dragon::new(Vec3::ZERO, 0.0, 0);
        dragon.id = 15;
        game.dragon.replace(dragon);
        let fight_uuid = game.uuid_for(15);
        // Node 14 is (0, 40) on the middle ring; one step clockwise is 15,
        // or 3, the outer node at (0, 60), whose nearest middle node is 14.
        let node = game.dragon_nodes()[14];
        // A seed whose first `nextInt(8)` keeps the direction.
        let seed = (0..)
            .find(|&s| LegacyRandom::new(s).next_int_bound(8) != Ok(0))
            .unwrap();
        let step = |game: &mut Game<'_>, ours: bool, crystals: i32, holding: bool| {
            game.fight.dragon_uuid = Some(if ours { fight_uuid } else { [1, 2, 3, 4] });
            game.fight.alive_crystals = crystals;
            let d = game.dragon.as_mut().unwrap();
            d.position = Vec3::new(node[0].into(), node[1].into(), node[2].into());
            d.random = LegacyRandom::new(seed);
            let mut clockwise = true;
            game.ring_path(&mut clockwise, holding)
                .map(|p| p.nodes.last().copied().unwrap())
        };
        let nodes = game.dragon_nodes();
        // Crystals standing: the fight's dragon goes to the outer node.
        assert_eq!(step(game, true, 3, true), Some(nodes[3]));
        assert_eq!(step(game, true, 3, false), Some(nodes[3]));
        // None left: the holding pattern still aims there and finds no path;
        // a strafe goes round the middle ring.
        assert_eq!(step(game, true, 0, true), None);
        assert_eq!(step(game, true, 0, false), Some(nodes[15]));
        // Not the fight's dragon: the middle ring, whatever the count.
        assert_eq!(step(game, false, 3, true), Some(nodes[15]));
    });
}

/// `DragonChargePlayerPhase.doServerTick`: once counting, the counter steps
/// twice a tick near the point and once away from it, and the charge ends on
/// the tick its old value is 10 or more. Reaching the point (the first step)
/// and staying within 10 blocks ends it 6 ticks later; leaving at once, 10.
#[test]
fn the_charge_ends_six_ticks_after_the_point_when_near_and_ten_when_away() {
    let ticks_after_reaching = |near_after: bool| {
        let mut since = 0;
        assert!(!charge_tick(&mut since, 400.0, false));
        assert_eq!(since, 0, "far from the point and inside 150 blocks");
        assert!(!charge_tick(&mut since, 50.0, false));
        assert_eq!(since, 1, "reaching the point starts the count");
        let dist = if near_after { 50.0 } else { 400.0 };
        (1..=20)
            .find(|_| charge_tick(&mut since, dist, false))
            .expect("the charge ends")
    };
    assert_eq!(ticks_after_reaching(true), 6);
    assert_eq!(ticks_after_reaching(false), 10);
}

/// The dragon sounds a game played, by event name, from its captured sounds.
fn dragon_sounds(game: &Game<'_>, event: &str) -> usize {
    game.audio
        .capture
        .as_ref()
        .unwrap()
        .iter()
        .filter(|s| s.event == event)
        .count()
}

/// `EnderDragon.onFlap` and the client growl of `aiStep` check `isSilent`: a
/// client's copy of a dragon the server marked silent (`DATA_SILENT`) makes
/// neither sound, while the same copy without the mark, flying its holding
/// pattern, beats its wings and growls within 400 ticks (`growlTime` is at
/// most 399).
#[test]
#[ignore = "daily"]
fn a_silent_dragons_client_copy_neither_flaps_nor_growls() {
    super::super::native_entity_refs::tests::with_game(|game| {
        for silent in [false, true] {
            let mut dragon = Dragon::new(Vec3::new(0.5, 100.0, 0.5), 0.0, 0);
            dragon.id = 15;
            game.dragon.replace(dragon);
            // In the holding pattern (phase 0): a hovering dragon sits, and never growls.
            game.remote_dragon_data(15, &[(4, 0, Value::Bool(silent)), (16, 0, Value::Int(0))]);
            game.audio.capture = Some(Vec::new());
            for _ in 0..400 {
                game.tick_remote_dragon(None);
            }
            let flaps = dragon_sounds(game, "minecraft:entity.ender_dragon.flap");
            let growls = dragon_sounds(game, "minecraft:entity.ender_dragon.growl");
            if silent {
                assert_eq!((flaps, growls), (0, 0), "a silent dragon is heard");
                // `--growlTime` is skipped too: the countdown keeps its start.
                assert_eq!(game.dragon.as_ref().unwrap().growl, 100);
            } else {
                assert!(flaps > 0 && growls > 0, "flaps {flaps}, growls {growls}");
            }
            // A dead copy whose countdown has run out growls on its next tick
            // and restarts the countdown at 200..400, unless it is silent.
            let mut dragon = Dragon::new(Vec3::new(0.5, 100.0, 0.5), 0.0, 0);
            dragon.id = 15;
            dragon.growl = 0;
            game.dragon.replace(dragon);
            game.remote_dragon_data(
                15,
                &[
                    (4, 0, Value::Bool(silent)),
                    (9, 0, Value::Float(0.0)),
                    (16, 0, Value::Int(0)),
                ],
            );
            game.audio.capture = Some(Vec::new());
            game.tick_remote_dragon(None);
            let growls = dragon_sounds(game, "minecraft:entity.ender_dragon.growl");
            let growl = game.dragon.as_ref().unwrap().growl;
            if silent {
                assert_eq!((growls, growl), (0, 0), "a dead silent dragon growls");
            } else {
                assert_eq!(growls, 1, "a dead dragon's growl");
                assert!((200..400).contains(&growl), "growl time {growl}");
            }
        }
    });
}

/// The server leaves the flaps and growls to the clients (`onFlap` and the
/// growl run only where `level().isClientSide()`), and tells them a dragon
/// is silent through `DATA_SILENT`, whose ambient sound it then keeps quiet
/// (`Entity.playSound` checks `isSilent`).
#[test]
#[ignore = "daily"]
fn the_server_sends_a_dragons_silence_and_never_its_flaps_or_growls() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.set_allow_commands(true);
        for silent in [false, true] {
            let _ = game.dragon.extract();
            let nbt = if silent { "{Silent:1b}" } else { "{}" };
            game.summon_with_nbt("minecraft:ender_dragon", [0.5, 100.0, 0.5], nbt)
                .unwrap();
            game.assign_dragon_and_crystal_ids();
            let state = game.lan_dragon_states(0).next().unwrap();
            assert_eq!(
                state
                    .meta
                    .iter()
                    .any(|e| e.0 == 4 && e.2 == Value::Bool(true)),
                silent,
                "DATA_SILENT in {:?}",
                state.meta
            );
            game.audio.capture = Some(Vec::new());
            for _ in 0..400 {
                game.tick_dragon();
            }
            assert_eq!(dragon_sounds(game, "minecraft:entity.ender_dragon.flap"), 0);
            assert_eq!(
                dragon_sounds(game, "minecraft:entity.ender_dragon.growl"),
                0
            );
            let ambient = dragon_sounds(game, "minecraft:entity.ender_dragon.ambient");
            assert_eq!(ambient == 0, silent, "{ambient} ambient sounds");
        }
    });
}

/// `EnderDragonFight.abortRespawnSequence` resets only the spike crystals: a
/// portal crystal still alive keeps the beam the respawn gave it (#20783).
#[test]
#[ignore = "daily"]
fn an_aborted_respawn_leaves_the_surviving_portal_crystals_beams_on() {
    super::super::native_entity_refs::tests::with_game(|game| {
        // Only the End's level has a fight for its crystals to report to.
        game.dim = super::super::Dim::End;
        game.crystals.clear();
        let portal = [
            Vec3::new(3.5, 65.0, 0.5),
            Vec3::new(-2.5, 65.0, 0.5),
            Vec3::new(0.5, 65.0, 3.5),
            Vec3::new(0.5, 65.0, -2.5),
        ];
        let beam = Some([42, 77, 0]);
        for (i, p) in portal.into_iter().enumerate() {
            let mut c = Crystal::new(9000 + i as u32, p, false, 0);
            c.beam = beam;
            game.crystals.push(c);
        }
        game.fight.respawn_crystals = portal.map(RespawnCrystal::At).to_vec();
        game.fight.respawn = Some((Respawn::Pillars, 40));
        game.kill_crystal(9000);
        assert!(game.fight.respawn.is_none(), "the respawn is aborted");
        let left: Vec<_> = game.crystals.iter().map(|c| (c.id, c.beam)).collect();
        assert_eq!(left, vec![(9001, beam), (9002, beam), (9003, beam)]);
    });
}
/// `DragonRespawnStage.PREPARING_TO_SUMMON_PILLARS` at tick 50: the growl reaches the
/// guests as level event 3001 alone, not as a sound packet heard 1024 blocks away.
#[test]
#[ignore = "daily"]
fn the_respawn_growl_is_sent_as_a_level_event() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.dim = super::super::Dim::End;
        let at = Vec3::new(3.5, 65.0, 0.5);
        game.crystals.clear();
        game.crystals.push(Crystal::new(9000, at, false, 0));
        game.fight.respawn_crystals = vec![RespawnCrystal::At(at)];
        game.fight.respawn = Some((Respawn::Preparing, 50));
        game.level_outbox.events.clear();
        // Capturing is what a `Game` open to the network does.
        game.audio.capture = Some(Vec::new());
        game.tick_respawn();
        let sent: Vec<_> = game
            .level_outbox
            .events
            .iter()
            .map(|e| (e.kind, e.pos, e.data))
            .collect();
        assert_eq!(sent, [(3001, [0, 128, 0], 0)]);
        assert!(game.audio.capture.as_ref().unwrap().is_empty());
    });
}
/// #11334: a crystal the player destroys carries them into its blast:
/// `EndCrystal.hurtServer` builds the explosion source from the hit's
/// causing entity, so a bystander's hurt reads `player_explosion` from
/// the player, not a bare explosion.
#[test]
#[ignore = "daily"]
fn a_crystal_destroyed_by_the_player_carries_them_into_its_blast() {
    use horizon_client::motion::PlayerMotion;
    super::super::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        game.options.dedicated = None;
        game.creative = false;
        game.ui.difficulty = 2;
        game.build_registries();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(10.5, 64.0, 8.5)).unwrap());
        game.crystals.clear();
        game.crystals
            .push(Crystal::new(9000, Vec3::new(8.5, 64.0, 8.5), false, 0));
        let own = game.own_entity_id() as u32;
        game.destroy_crystal(0, Some(FightWho::Host), CrystalDamage::Direct);
        assert!(game.crystals.is_empty(), "the crystal is destroyed");
        let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
        game.record_combat(&events);
        assert_eq!(
            game.combat
                .last_blow()
                .map(|(kind, id)| (kind.to_owned(), id)),
            Some(("minecraft:player_explosion".to_owned(), own))
        );
    });
}

/// `CactusBlock.entityInside` hurts a crystal, which blows up; an `Invulnerable` one stays.
#[test]
#[ignore = "daily"]
fn a_cactus_sets_a_crystal_off() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        game.build_registries();
        let cactus = game.pack.assets.registry.default_state("minecraft:cactus");
        game.world.set(8, 64, 8, cactus.unwrap()).unwrap();
        for invulnerable in [true, false] {
            game.crystals.clear();
            let mut crystal = Crystal::new(9000, Vec3::new(8.5, 64.2, 8.5), false, 0);
            crystal.invulnerable = invulnerable;
            game.crystals.push(crystal);
            game.tick_crystals();
            assert_eq!(game.crystals.len(), usize::from(invulnerable));
        }
    });
}

/// `DragonDeathPhase.doClientTick` on the integrated (single-player) dragon:
/// `time++ % 10` (old time tested), so an explosion puff on the first dying
/// tick and every ten after (old times 0, 10, 20), while the health-1 server
/// tick keeps it flying.
#[test]
#[ignore = "daily"]
fn a_dying_integrated_dragon_puffs_every_ten_ticks() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let _ = game.dragon.extract();
        let mut dragon = Dragon::new(Vec3::new(100.5, 100.0, 100.5), 0.0, 0);
        dragon.health = 1.0;
        dragon.phase = Phase::Dying {
            target: Some(Vec3::new(0.5, 100.0, 0.5)),
            time: 0,
        };
        game.dragon.replace(dragon);
        let puffs = |game: &mut Game<'_>| {
            game.particles
                .created_requests
                .take()
                .unwrap()
                .iter()
                .filter(|(o, _, _)| o.ty == ParticleType::ExplosionEmitter)
                .count()
        };
        game.particles.created_requests = Some(Vec::new());
        game.tick_dragon();
        assert_eq!(puffs(game), 1, "the first tick puffs (old time 0)");
        game.particles.created_requests = Some(Vec::new());
        for _ in 0..9 {
            game.tick_dragon();
        }
        assert_eq!(puffs(game), 0, "no puff on old times 1..=9");
        game.particles.created_requests = Some(Vec::new());
        game.tick_dragon();
        assert_eq!(puffs(game), 1, "the eleventh tick puffs (old time 10)");
        game.particles.created_requests = Some(Vec::new());
        for _ in 0..9 {
            game.tick_dragon();
        }
        assert_eq!(puffs(game), 0, "no puff on old times 11..=19");
        game.particles.created_requests = Some(Vec::new());
        game.tick_dragon();
        assert_eq!(puffs(game), 1, "puffs again at old time 20");
        game.particles.created_requests = Some(Vec::new());
        game.tick_dragon();
        assert_eq!(puffs(game), 0, "the twenty-second tick does not puff");
        let d = game.dragon.as_ref().expect("dragon");
        assert_eq!(d.health, 1.0, "still in the dying flight");
        assert!(matches!(d.phase, Phase::Dying { time: 22, .. }));
    });
}

/// `DragonDeathPhase.doClientTick` on a remote (multiplayer) dragon: the
/// same `time++ % 10` cadence as the integrated dragon — a puff on the
/// first dying tick and every ten after (old times 0, 10, 20).
#[test]
#[ignore = "daily"]
fn a_dying_remote_dragon_puffs_every_ten_ticks() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let _ = game.dragon.extract();
        let mut dragon = Dragon::new(Vec3::new(100.5, 100.0, 100.5), 0.0, 0);
        dragon.health = 1.0;
        dragon.phase = Phase::Dying {
            target: Some(Vec3::new(0.5, 100.0, 0.5)),
            time: 0,
        };
        game.dragon.replace(dragon);
        let puffs = |game: &mut Game<'_>| {
            game.particles
                .created_requests
                .take()
                .unwrap()
                .iter()
                .filter(|(o, _, _)| o.ty == ParticleType::ExplosionEmitter)
                .count()
        };
        game.particles.created_requests = Some(Vec::new());
        game.tick_remote_dragon(None);
        assert_eq!(puffs(game), 1, "the first tick puffs (old time 0)");
        game.particles.created_requests = Some(Vec::new());
        for _ in 0..9 {
            game.tick_remote_dragon(None);
        }
        assert_eq!(puffs(game), 0, "no puff on old times 1..=9");
        game.particles.created_requests = Some(Vec::new());
        game.tick_remote_dragon(None);
        assert_eq!(puffs(game), 1, "the eleventh tick puffs (old time 10)");
        game.particles.created_requests = Some(Vec::new());
        for _ in 0..9 {
            game.tick_remote_dragon(None);
        }
        assert_eq!(puffs(game), 0, "no puff on old times 11..=19");
        game.particles.created_requests = Some(Vec::new());
        game.tick_remote_dragon(None);
        assert_eq!(puffs(game), 1, "puffs again at old time 20");
        game.particles.created_requests = Some(Vec::new());
        game.tick_remote_dragon(None);
        assert_eq!(puffs(game), 0, "the twenty-second tick does not puff");
        let d = game.dragon.as_ref().expect("dragon");
        assert!(matches!(d.phase, Phase::Dying { time: 22, .. }));
    });
}

/// `EntityHitboxDebugRenderer.showHitboxes` draws each `EnderDragonPart` at
/// `getPosition(partialTick)`, the lerp from where the part stood last tick
/// to where it stands now: a quarter of the way from (10, 64, -4) to
/// (14, 66, -2) puts the 5-by-3 body around (11, 64.5, -3.5), not at its
/// tick position.
#[test]
fn a_dragon_parts_debug_box_follows_the_partial_tick() {
    let mut d = Dragon::new(Vec3::new(0.0, 64.0, 0.0), 0.0, 0);
    d.parts[2].1 = Vec3::new(10.0, 64.0, -4.0);
    d.parts[2].0 = Vec3::new(14.0, 66.0, -2.0);
    let body = d.part_boxes_at(0.25)[2];
    assert_eq!(
        (body.min_position(), body.max_position()),
        (Vec3::new(8.5, 64.5, -6.0), Vec3::new(13.5, 67.5, -1.0))
    );
}
