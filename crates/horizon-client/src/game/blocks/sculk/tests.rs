use super::*;
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::{chunk::Chunk, items::ItemStack, motion::PlayerMotion};
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn vanished_guest_moves_silently_and_can_stand_on_a_sensor() {
    use crate::game::lan_mobs::view_tests::game_of;

    let mut resources = None;
    let (mut game, _received) = game_of(&mut resources, &[(2, "Staff", 8.5)]);
    game.tick_guests();
    let registry = &game.pack.assets.registry;
    let sensor = registry.default_state("minecraft:sculk_sensor").unwrap();
    let ore = registry.default_state("minecraft:redstone_ore").unwrap();
    game.sculk_prepare();
    game.world.set(10, 99, 8, sensor).unwrap();
    game.world.set(8, 99, 8, ore).unwrap();
    game.sculk_sync_index();
    let node = mod_api::PermissionNode::new(
        "staff-tools.vanish.see",
        mod_api::PermissionValueType::Boolean,
    );
    let hub = &mut game.lan.as_mut().unwrap().hub;
    assert!(hub.set_node_hidden(2, Some(node)));
    let heard = |game: &mut Game<'_>| {
        game.sculk_entity((10, 99, 8))
            .unwrap()
            .vibration
            .selector
            .current
            .map(|(info, _)| info.event)
    };
    game.as_guest(2, |game| {
        game.player.as_mut().unwrap().ground.on_ground = true;
        game.tick_player_sculk_events();
        assert_eq!(game.world.block(8, 99, 8), ore);
        game.player.as_mut().unwrap().position.x = 10.5;
        game.tick_player_sculk_events();
        game.sculk_step_on_player();
        assert_eq!(heard(game), None);
        assert!(game.lan.as_mut().unwrap().hub.set_node_hidden(2, None));
        game.tick_player_sculk_events();
        assert_eq!(heard(game), None);
        game.sculk_step_on_player();
    })
    .unwrap();
    assert_eq!(heard(&mut game), Some("minecraft:step"));
}

/// The X of each particle packet the first of these guests was sent.
fn particles_from(
    received: &[(u32, std::sync::mpsc::Receiver<horizon_client::lan::Out>)],
) -> Vec<f64> {
    use horizon_client::lan::Out;
    use horizon_protocol::{buf::Reader, packets::play::Clientbound};
    std::iter::from_fn(|| received[0].1.try_recv().ok())
        .flat_map(|out| match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            _ => Vec::new(),
        })
        .filter_map(|body| {
            let mut reader = Reader::new(&body);
            let id = reader.varint().ok()?;
            match Clientbound::decode(id, reader.rest()).ok()? {
                Clientbound::LevelParticles(p) => Some(p.pos[0]),
                _ => None,
            }
        })
        .collect()
}

/// With a chunk alias a sensor is stored once. Stood on at another alias it hears the step from
/// there: at full strength, and the particle starts at the feet of who stands on it.
#[test]
#[ignore = "daily"]
fn a_sensor_stood_on_at_another_alias_hears_the_step_where_it_is() {
    use horizon_core::geometry::Vec3;

    for x in [64.0 + 3.5, -64.0 + 3.5] {
        let mut resources = None;
        let (mut game, received) =
            crate::game::lan_mobs::view_tests::game_of(&mut resources, &[(2, "Guest", x)]);
        crate::game::block_entity_anims::repeat_every_4_chunks(&mut game.world);
        let at = Vec3::new(x, 99.5, 8.5);
        game.player.as_mut().unwrap().position = at;
        game.sculk_prepare();
        let sensor = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sculk_sensor")
            .unwrap();
        game.world.set(3, 99, 8, sensor).unwrap();
        game.sculk_sync_index();
        for (_, packets) in &received {
            while packets.try_recv().is_ok() {}
        }
        game.sculk_stand_on(&[Standing::of(EventSource::Player, at)]);
        for _ in 0..4 {
            game.world.game_time += 1;
            game.tick_sculk_block((3, 99, 8), true).unwrap();
        }
        let state = game.world.block(3, 99, 8);
        assert_eq!(game.state_property(state, "power"), Some("15"));
        game.lan_broadcast_effects();
        assert_eq!(particles_from(&received), [x]);
    }
}

#[test]
fn game_event_cause_uses_acting_guest() {
    assert_eq!(
        event_cause(Some(Who::Player.into()), Some(42), None),
        Some(42)
    );
    assert_eq!(event_cause(Some(Who::Player.into()), None, None), None);
    // Nobody acting, but the context names the player by UUID (a guest
    // boat driver's splash): that guest is the cause.
    assert_eq!(
        event_cause(Some(Who::Player.into()), None, Some(42)),
        Some(42)
    );
    // An acting guest still wins over the named one.
    assert_eq!(
        event_cause(Some(Who::Player.into()), Some(7), Some(42)),
        Some(7)
    );
    assert_eq!(
        event_cause(Some(Who::Mob(7).into()), Some(42), None),
        Some(7)
    );
    assert_eq!(
        event_cause(Some(EventSource::Entity(99)), Some(42), None),
        Some(99)
    );
    assert_eq!(event_cause(None, Some(42), Some(42)), None);
}

/// `RedStoneOreBlock.useItemOn`: the interact runs unconditionally —
/// dust and lit in every arm. PASS (placement continues) only for a
/// block item whose placement cell can be replaced; a solid cell or a
/// non-block item answers SUCCESS instead.
#[test]
#[ignore = "daily"]
fn redstone_ore_passes_only_when_the_held_block_can_be_placed() {
    use mod_api::InteractionResult;

    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        // The dust limiter drops particles past 32 blocks of the camera.
        game.particles.camera = [1.5, 65.5, 1.5];
        let registry = &game.pack.assets.registry;
        let ore = registry.default_state("minecraft:redstone_ore").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let air = registry.default_state("minecraft:air").unwrap();
        let lit = |game: &Game<'_>| {
            game.pack
                .assets
                .registry
                .state(game.world.block(1, 64, 1))
                .and_then(|s| s.properties.get("lit").cloned())
                == Some("true".into())
        };
        let click = |game: &mut Game<'_>, held: &ItemStack| {
            game.particles.clear();
            let answer = game
                .use_redstone_ore(
                    [1, 64, 1],
                    [0, 1, 0],
                    [1.5, 65.0, 1.5],
                    false,
                    false,
                    Some(held),
                )
                .unwrap();
            // Spawned dust queues in the engine until its next tick.
            let level = horizon_client::particles::ParticleLevel {
                world: &game.world,
                facts: game.res.facts(),
                collision: game.collision,
                player: None,
                cached_chunk: std::cell::Cell::new(None),
            };
            game.particles.tick(&level);
            (answer, !game.particles.is_empty())
        };
        let block_item = ItemStack::new("minecraft:stone", 1);
        let stick = ItemStack::new("minecraft:stick", 1);
        game.world.set(1, 64, 1, ore).unwrap();
        assert_eq!(
            click(game, &block_item),
            (Some(InteractionResult::Pass), true),
            "air above: interact lights and dusts, then passes to placement"
        );
        assert!(lit(game), "the interact lit the ore even on the PASS arm");

        game.world.set(1, 64, 1, ore).unwrap();
        game.world.set(1, 65, 1, stone).unwrap();
        assert_eq!(
            click(game, &block_item),
            (Some(InteractionResult::Success), true),
            "a solid cell above cannot take the block: SUCCESS, still lit and dusted"
        );
        assert!(lit(game), "the ore lit");

        game.world.set(1, 64, 1, ore).unwrap();
        game.world.set(1, 65, 1, air).unwrap();
        assert_eq!(
            click(game, &stick),
            (Some(InteractionResult::Success), true),
            "a non-block item: SUCCESS, lit and dusted whatever stands above"
        );
        assert!(lit(game), "the ore lit");
    });
}

#[test]
#[ignore = "daily"]
fn world_tag_reload_changes_sensor_events_and_loot_membership() {
    use horizon_world::loot::{LootData, LootTags};
    use serde_json::json;
    use std::fs;

    with_game(|game| {
        let temp = tempfile::tempdir().unwrap();
        game.options.dedicated = Some(Vec::new());
        game.world_root = temp.path().to_owned();
        let write = |path: &str, value: serde_json::Value| {
            let file = temp.path().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, value.to_string()).unwrap();
        };
        for pack in ["base", "upper"] {
            write(
                &format!("datapacks/{pack}/pack.mcmeta"),
                json!({"pack":{"description":"tag fixture"}}),
            );
        }
        write(
            "datapacks.json",
            json!({"enabled":["file/base", "file/upper"],"disabled":[]}),
        );
        let loot_kinds = [
            ("block", "stone", "dirt"),
            ("fluid", "water", "lava"),
            ("entity_type", "pig", "parrot"),
            ("enchantment", "silk_touch", "sharpness"),
            ("instrument", "sing_goat_horn", "ponder_goat_horn"),
            ("damage_type", "cramming", "drown"),
            ("worldgen/biome", "desert", "plains"),
            ("worldgen/structure", "fortress", "stronghold"),
            ("item", "apple", "stick"),
        ];
        for (kind, removed, kept) in loot_kinds
            .into_iter()
            .chain([("game_event", "step", "swim")])
        {
            let tag = if kind == "game_event" {
                "vibrations"
            } else {
                "sample"
            };
            write(
                &format!("datapacks/base/data/minecraft/tags/{kind}/{tag}.json"),
                json!({"replace":true,"values":[removed,"#fixture:nested"]}),
            );
            write(
                &format!("datapacks/base/data/fixture/tags/{kind}/nested.json"),
                json!({"values":[{"id":kept,"required":false},{"id":"fixture:unknown","required":false}]}),
            );
            write(
                &format!("datapacks/upper/data/minecraft/tags/{kind}/{tag}.json"),
                json!({"remove":[removed],"values":[{"id":"#fixture:missing","required":false}]}),
            );
            write(
                &format!("datapacks/upper/data/fixture/tags/{kind}/broken.json"),
                json!({"values":[kept,"#fixture:missing"]}),
            );
        }
        game.open_world_datapacks(&[]).unwrap();
        let loot = LootData::load(
            &game.options.resources,
            &game.pack_files(),
            game.res.item_defaults(),
        )
        .unwrap();
        for (kind, _, kept) in loot_kinds {
            assert_eq!(
                loot.members(kind, "minecraft:sample"),
                [format!("minecraft:{kept}")],
                "{kind}"
            );
            assert!(loot.members(kind, "fixture:broken").is_empty(), "{kind}");
        }
        game.sculk_prepare();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let sensor = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sculk_sensor")
            .unwrap();
        game.world.set(1, 64, 1, sensor).unwrap();
        game.sculk_sync_index();
        let pos = [3.5, 64.0, 1.5];
        for event in ["minecraft:step", "minecraft:block_place"] {
            game.post_game_event(event, pos, Context::default());
            assert!(
                game.sculk_entity((1, 64, 1))
                    .unwrap()
                    .vibration
                    .selector
                    .current
                    .is_none()
            );
        }
        game.post_game_event("minecraft:swim", pos, Context::default());
        let selected = &mut game
            .sculk_entity((1, 64, 1))
            .unwrap()
            .vibration
            .selector
            .current;
        assert_eq!(selected.take().unwrap().0.event, "minecraft:swim");
        write(
            "datapacks/upper/data/minecraft/tags/game_event/vibrations.json",
            json!({"replace":true,"values":["step"]}),
        );
        game.reload_datapacks(true, &[]).unwrap();
        game.post_game_event("minecraft:step", pos, Context::default());
        assert_eq!(
            game.sculk_entity((1, 64, 1))
                .unwrap()
                .vibration
                .selector
                .current
                .as_ref()
                .unwrap()
                .0
                .event,
            "minecraft:step"
        );
    });
}

#[test]
#[ignore = "daily"]
fn dropped_wool_dampens_its_own_vibrations() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.sculk_prepare();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let sensor = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sculk_sensor")
            .unwrap();
        game.world.set(1, 64, 1, sensor).unwrap();
        game.sculk_sync_index();
        game.spawn_item(
            ItemStack::new("minecraft:white_wool", 1),
            [3.5, 64.0, 1.5],
            [0.0; 3],
            0,
        );
        let id = game.dropped[0].id;
        let entity = game.entity(id).unwrap();
        assert!(game.entity_game_event(entity, "minecraft:step"));
        assert!(
            game.sculk_entity((1, 64, 1))
                .unwrap()
                .vibration
                .selector
                .current
                .is_none()
        );
        game.dropped[0].stack = ItemStack::new("minecraft:stone", 1);
        assert!(game.entity_game_event(entity, "minecraft:step"));
        let (info, _) = game
            .sculk_entity((1, 64, 1))
            .unwrap()
            .vibration
            .selector
            .current
            .unwrap();
        assert_eq!(info.source, Some(EventSource::Entity(id)));
        game.sculk_entity((1, 64, 1))
            .unwrap()
            .vibration
            .selector
            .current = None;
        game.projectile_landed_event(123, Some(Who::Player), [3.5, 64.0, 1.5]);
        let (info, _) = game
            .sculk_entity((1, 64, 1))
            .unwrap()
            .vibration
            .selector
            .current
            .unwrap();
        assert_eq!(info.source, Some(EventSource::Entity(123)));
        assert_eq!(info.owner, Some(Who::Player));
    });
}

/// `MobEffectUtil.addEffectToPlayersAround` spares a player allied to the
/// source: a warden's darkness does not land on its own team, while a
/// shrieker's sourceless darkness (source null) lands on everyone.
#[test]
#[ignore = "daily"]
fn a_warden_spares_its_allies_the_darkness() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        let warden_kind = game
            .res
            .mob_types()
            .get("minecraft:warden")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(77, warden_kind, Vec3::new(0.5, 64.0, 0.5), 0.0));
        let words = [0, 0, 0, 77];
        game.persist.uuids.insert(77, words);
        game.score.board.add_team("red");
        let player_name = game.acting_player_name().to_owned();
        assert!(game.score.board.add_to_team(&player_name, "red"));
        assert!(
            game.score
                .board
                .add_to_team(&crate::save::uuid_text(words), "red")
        );
        let at = [0.5, 64.0, 0.5];
        game.apply_darkness(at, 20.0, Some(77));
        assert!(
            game.potions.effects.get("darkness").is_none(),
            "a player on the warden's team is spared"
        );
        game.apply_darkness(at, 20.0, None);
        assert!(
            game.potions.effects.get("darkness").is_some(),
            "a sourceless shrieker darkness still lands"
        );
    });
}

/// `ServerExplosion.explode` posts `explode` from the wind charge, with its
/// shooter as the projectile's owner; the sensor that hears it relays
/// both (`SculkSensorBlock.activate`), so the shrieker beside it answers
/// the player (`SculkShriekerBlockEntity.tryGetPlayer`).
#[test]
#[ignore = "daily"]
fn a_players_wind_charge_blast_sets_off_a_shrieker_through_a_sensor() {
    use horizon_client::projectiles::{Hit, Projectile, ProjectileKind};

    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.sculk_prepare();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let sensor = registry.default_state("minecraft:sculk_sensor").unwrap();
        let shrieker = registry.default_state("minecraft:sculk_shrieker").unwrap();
        game.world.set(1, 64, 1, sensor).unwrap();
        game.world.set(3, 64, 1, shrieker).unwrap();
        game.sculk_sync_index();

        let at = Vec3::new(6.5, 64.0, 1.5);
        let mut charge = Projectile::new(ProjectileKind::WindCharge, at, Some(Who::Player));
        charge.id = 900;
        charge.previous = at;
        game.wind_charge_hit(
            &charge,
            Hit::Block {
                pos: [6, 63, 1],
                at,
                face: [0, 1, 0],
            },
        )
        .unwrap();
        let (info, _) = game
            .sculk_entity((1, 64, 1))
            .unwrap()
            .vibration
            .selector
            .current
            .unwrap();
        assert_eq!(info.event, "minecraft:explode");
        assert_eq!(info.source, Some(EventSource::Entity(900)));
        assert_eq!(info.owner, Some(Who::Player));

        for _ in 0..20 {
            game.world.game_time += 1;
            game.tick_sculk_block((1, 64, 1), true).unwrap();
            game.tick_sculk_block((3, 64, 1), true).unwrap();
        }
        let state = game.world.block(3, 64, 1);
        assert!(
            game.shrieker_shrieking(state),
            "the shrieker answers the player"
        );
    });
}

/// Places a sculk sensor at (6, 64, 4), moves the vehicle the test put in
/// the level 0.4 blocks along x each tick from x 0.5 at height `y`, and
/// returns what the sensor heard: the event and its source.
fn vehicle_heard(
    game: &mut Game<'_>,
    y: f64,
    moved: impl Fn(&mut Game<'_>, Vec3),
) -> Option<(&'static str, Option<EventSource>)> {
    let sensor = game
        .pack
        .assets
        .registry
        .default_state("minecraft:sculk_sensor")
        .unwrap();
    game.world.set(6, 64, 4, sensor).unwrap();
    game.sculk_sync_index();
    for tick in 0..10 {
        moved(game, Vec3::new(0.5 + 0.4 * f64::from(tick), y, 1.5));
        game.tick_entity_events();
    }
    game.sculk_entity((6, 64, 4))
        .unwrap()
        .vibration
        .selector
        .current
        .map(|(info, _)| (info.event, info.source))
}

/// `AbstractMinecart.getMovementEmission` is `EVENTS` and `isOnRails`
/// counts as stepping: a cart rolling on rails is heard as `step`.
#[test]
#[ignore = "daily"]
fn a_minecart_rolling_on_rails_steps_for_a_sensor() {
    use horizon_gameplay::minecarts::{CartKind, Minecart};

    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.sculk_prepare();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let (stone, rail) = {
            let registry = &game.pack.assets.registry;
            (
                registry.default_state("minecraft:stone").unwrap(),
                registry.default_state("minecraft:rail").unwrap(),
            )
        };
        for x in 0..8 {
            game.world.set(x, 63, 1, stone).unwrap();
            game.world.set(x, 64, 1, rail).unwrap();
        }
        let mut cart = Minecart::new(71, CartKind::Rideable, Vec3::new(0.5, 64.0625, 1.5));
        cart.on_rails = true;
        game.carts.push(cart);
        let heard = vehicle_heard(game, 64.0625, |game, at| {
            game.carts.update(0, |c| c.position = at);
        });
        assert_eq!(
            heard,
            Some(("minecraft:step", Some(EventSource::Entity(71))))
        );
    });
}

/// Multi-level servers swap sculk state between levels every tick
/// (`swap_level` unprimes both), so priming must not reset vehicle
/// steps: a cart rolling on rails keeps accumulating travel across
/// swaps and its steps still reach the sensor.
#[test]
#[ignore = "daily"]
fn a_minecart_keeps_its_sculk_steps_across_level_swaps() {
    use horizon_gameplay::minecarts::{CartKind, Minecart};

    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.sculk_prepare();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let (stone, rail) = {
            let registry = &game.pack.assets.registry;
            (
                registry.default_state("minecraft:stone").unwrap(),
                registry.default_state("minecraft:rail").unwrap(),
            )
        };
        for x in 0..8 {
            game.world.set(x, 63, 1, stone).unwrap();
            game.world.set(x, 64, 1, rail).unwrap();
        }
        let sensor = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sculk_sensor")
            .unwrap();
        game.world.set(6, 64, 4, sensor).unwrap();
        game.sculk_sync_index();
        let mut cart = Minecart::new(71, CartKind::Rideable, Vec3::new(0.5, 64.0625, 1.5));
        cart.on_rails = true;
        game.carts.push(cart);
        game.spawn_item(
            ItemStack::new("minecraft:stone", 1),
            [0.5, 70.0, 0.5],
            [0.0; 3],
            0,
        )
        .unwrap();
        game.dropped[0].fall_distance = 4.0;

        // Another level's sculk state, ticked between this level's
        // ticks: every swap unprimes, so each tick here re-primes.
        let mut other = SculkState::default();
        for tick in 0..10 {
            game.sculk_prime_if_listening();
            game.carts.update(0, |c| {
                c.position = Vec3::new(0.5 + 0.4 * f64::from(tick), 64.0625, 1.5)
            });
            game.tick_entity_events();
            game.sculk.swap_level(&mut other);
            game.sculk_prime_if_listening();
            game.sculk.swap_level(&mut other);
        }
        assert_eq!(
            game.dropped[0].fall_distance, 4.0,
            "priming across swaps keeps the item's pending fall"
        );
        let (info, _) = game
            .sculk_entity((6, 64, 4))
            .unwrap()
            .vibration
            .selector
            .current
            .expect("the sensor heard the rolling cart across level swaps");
        assert_eq!(info.event, "minecraft:step");
        assert_eq!(info.source, Some(EventSource::Entity(71)));
        assert!(
            game.sculk.vehicle_steps[&71].next_step > 2.0,
            "travel accumulated across swaps through earned steps: {:?}",
            game.sculk.vehicle_steps[&71]
        );
    });
}

/// `AbstractBoat.getMovementEmission` is `EVENTS` too: a boat moving on
/// water, neither on the ground nor on rails, is heard as `swim`.
#[test]
#[ignore = "daily"]
fn a_boat_moving_on_water_swims_for_a_sensor() {
    use horizon_gameplay::boats::{Boat, Status};

    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.sculk_prepare();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let water = game
            .pack
            .assets
            .registry
            .default_state("minecraft:water")
            .unwrap();
        for x in 0..8 {
            for z in 0..3 {
                game.world.set(x, 64, z, water).unwrap();
            }
        }
        let mut boat = Boat::new(72, "oak".into(), Vec3::new(0.5, 64.5, 1.5), 0.0);
        boat.status = Status::InWater;
        game.boats.push(boat);
        let heard = vehicle_heard(game, 64.5, |game, at| {
            game.boats.update(0, |b| b.position = at);
        });
        assert_eq!(
            heard,
            Some(("minecraft:swim", Some(EventSource::Entity(72))))
        );
    });
}

#[test]
#[ignore = "daily"]
fn sculk_step_on_skips_empty_index_and_detects_sensor_steps() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.sculk_prepare();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let mut player = PlayerMotion::new(game.motion, Vec3::new(1.5, 65.0, 1.5)).unwrap();
        player.ground.on_ground = true;
        game.player = Some(player);
        let pig_kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let mut mob = Mob::new(1, pig_kind, Vec3::new(2.5, 65.0, 2.5), 0.0);
        mob.on_ground = true;
        game.mobs.push(mob);
        assert!(game.sculk.index.set.is_empty());
        game.sculk_step_on();

        let sensor = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sculk_sensor")
            .unwrap();
        game.world.set(1, 64, 1, sensor).unwrap();
        game.sculk_sync_index();
        assert!(!game.sculk.index.set.is_empty());

        game.sculk_step_on_player();
        let (info, _) = game
            .sculk_entity((1, 64, 1))
            .unwrap()
            .vibration
            .selector
            .current
            .unwrap();
        assert_eq!(info.event, "minecraft:step");
        assert_eq!(info.source, Some(Who::Player.into()));
    });
}

/// #14221: with no sculk listener anywhere, the entity tick drops
/// every tracker (nothing grows, nothing replays) while the warden
/// tracker still ticks. Placing a sensor and priming at tick start
/// baselines the trackers from the entities' own counters before
/// anything moves, so the very next step lands exactly where
/// vanilla's `moveDist`/`nextStep` put it and is heard, and standing
/// on a sensor is heard at once.
#[test]
#[ignore = "daily"]
fn idle_sculk_tick_drops_trackers_and_a_placed_sensor_primes_steps() {
    with_game(|game| {
        step_on_world(game);
        game.player.as_mut().unwrap().position = Vec3::new(1.5, 65.0, 1.5);
        game.player.as_mut().unwrap().ground.on_ground = true;
        // A stone floor for the pig to walk on (the sensor replaces
        // one block of it below).
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in 0..9 {
            game.world.set(x, 64, 2, stone).unwrap();
        }
        let pig_kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let mut pig = Mob::new(1, pig_kind, Vec3::new(5.5, 65.0, 2.5), 0.0);
        pig.on_ground = true;
        // The pig's own movement emission advanced its counters while
        // it walked (as its tick does), just short of a step.
        pig.ai.steps.move_dist = 0.9;
        pig.ai.steps.next_step = 1.0;
        game.next_entity = pig.id;
        game.mobs.push(pig);
        // Stale tracker entries from an earlier stretch with a listener.
        game.sculk.steps.insert(
            Who::Mob(1),
            Steps {
                move_dist: 41.0,
                next_step: 42.0,
                last: [0.0, 0.0, 0.0],
                on_ground: false,
                in_water: false,
            },
        );
        game.sculk.damaged.insert(1, 7);
        game.sculk.mounts.insert(Who::Mob(1), (99, [0.0, 0.0, 0.0]));
        // An item finishes a fall while no listener is present.
        game.spawn_item(
            ItemStack::new("minecraft:stone", 1),
            [7.5, 65.0, 2.5],
            [0.0; 3],
            0,
        )
        .unwrap();
        game.dropped[0].fall_distance = 4.0;
        game.ticked_entities_through = u32::MAX;
        game.tick_items();
        game.sculk.tracker.cooldown_ticks = 3;
        assert!(game.sculk.index.set.is_empty());

        for _ in 0..2 {
            game.tick_sculk_entities();
        }
        assert!(game.sculk.steps.is_empty(), "no steps tracked while idle");
        assert!(game.sculk.damaged.is_empty(), "no hits tracked while idle");
        assert!(game.sculk.mounts.is_empty(), "no mounts tracked while idle");
        assert_eq!(
            game.dropped[0].fall_distance, 0.0,
            "the idle landing is over"
        );
        assert!(!game.sculk.trackers_primed);
        assert_eq!(
            game.sculk.tracker.cooldown_ticks, 1,
            "the warden tracker itself still ticks down while idle"
        );

        let registry = &game.pack.assets.registry;
        let sensor = registry.default_state("minecraft:sculk_sensor").unwrap();
        game.world.set(1, 64, 1, sensor).unwrap();
        game.world.set(2, 64, 2, sensor).unwrap();
        game.sculk_sync_index();
        // Tick start, as `tick_world` does it before anything moves:
        // baselines are start-of-tick state, so this tick's movement
        // is still posted by the scan at its end.
        game.sculk_prime_if_listening();
        assert!(game.sculk.trackers_primed, "activation primes the trackers");
        assert_eq!(
            game.sculk.steps[&Who::Mob(1)].move_dist,
            0.9,
            "primed from the pig's own counter, before it moves"
        );
        assert_eq!(
            game.sculk.damaged[&1], 0,
            "hits already taken are baselined, not replayed"
        );
        game.tick_sculk_entities();
        let (info, _) = game
            .sculk_entity((1, 64, 1))
            .unwrap()
            .vibration
            .selector
            .current
            .expect("standing on the new sensor is heard at once");
        assert_eq!(info.event, "minecraft:step");
        assert_eq!(info.source, Some(Who::Player.into()));
        assert!(
            game.sculk_entity((2, 64, 2))
                .unwrap()
                .vibration
                .selector
                .current
                .is_none(),
            "the pig has not stepped yet: its sensor heard nothing"
        );

        // The pig walks the rest of the metre its own counter had due.
        // It never stands on the sensor at (2, 64, 2), so a vibration
        // there can only be this tick's motion event — posted because
        // priming ran before the move, not after it.
        game.mobs.update(0, |m| m.position.x += 0.2);
        game.tick_sculk_entities();
        let pig_steps = game.sculk.steps[&Who::Mob(1)];
        assert!(
            pig_steps.move_dist > 1.0,
            "walked past the primed threshold: {pig_steps:?}"
        );
        assert_eq!(pig_steps.next_step, 2.0, "the step was earned and posted");
        let (info, _) = game
            .sculk_entity((2, 64, 2))
            .unwrap()
            .vibration
            .selector
            .current
            .expect("the pig's sensor heard it");
        assert_eq!(info.event, "minecraft:step");
        assert_eq!(info.source, Some(Who::Mob(1).into()));
    });
}

/// Redstone ore lit by standing on it needs no sculk listener: a mob
/// on ore lights it on an otherwise idle tick, as on an active one.
#[test]
#[ignore = "daily"]
fn idle_sculk_tick_still_lights_redstone_ore_under_a_mob() {
    with_game(|game| {
        step_on_world(game);
        let registry = &game.pack.assets.registry;
        let ore = registry.default_state("minecraft:redstone_ore").unwrap();
        game.world.set(2, 64, 2, ore).unwrap();
        let pig_kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let mut pig = Mob::new(1, pig_kind, Vec3::new(2.5, 65.0, 2.5), 0.0);
        pig.on_ground = true;
        game.mobs.push(pig);
        assert!(
            game.sculk.index.set.is_empty(),
            "no sculk listener anywhere"
        );
        assert_eq!(
            game.state_property(game.world.block(2, 64, 2), "lit"),
            Some("false")
        );

        game.tick_sculk_entities();
        assert_eq!(
            game.state_property(game.world.block(2, 64, 2), "lit"),
            Some("true"),
            "the ore under the pig lit while idle"
        );
    });
}

/// `Entity.getOnPosLegacy`: the player and a mob on the edge of an ore light
/// it although their middle is over the next block, with or without a sculk
/// listener near, and leave an ore dark that only their middle is over.
#[test]
#[ignore = "daily"]
fn redstone_ore_lights_by_the_supporting_block() {
    with_game(|game| {
        step_on_world(game);
        let registry = &game.pack.assets.registry;
        let ore = registry.default_state("minecraft:redstone_ore").unwrap();
        let sensor = registry.default_state("minecraft:sculk_sensor").unwrap();
        let pig_kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        // (the middle of the feet, the block that holds them up, the ore, lit)
        let cases = [
            (Vec3::new(2.2, 65.0, 2.5), [1, 64, 2], [1, 64, 2], true),
            (Vec3::new(2.2, 65.0, 2.5), [1, 64, 2], [2, 64, 2], false),
        ];
        for listener in [false, true] {
            if listener {
                game.world.set(12, 64, 12, sensor).unwrap();
                game.sculk_sync_index();
            }
            for (at, support, [x, y, z], lit) in cases {
                for by_player in [false, true] {
                    game.world.set(x, y, z, ore).unwrap();
                    game.mobs.clear();
                    let player = game.player.as_mut().unwrap();
                    player.ground.on_ground = by_player;
                    if by_player {
                        player.position = at;
                        player.ground.supporting_block =
                            Some(BlockPos::new(support[0], support[1], support[2]));
                    } else {
                        let mut pig = Mob::new(1, pig_kind.clone(), at, 0.0);
                        pig.on_ground = true;
                        pig.supporting = Some(support);
                        game.mobs.push(pig);
                    }
                    game.tick_sculk_entities();
                    assert_eq!(
                        game.state_property(game.world.block(x, y, z), "lit") == Some("true"),
                        lit,
                        "ore at {x}, by the player {by_player}, listener {listener}"
                    );
                }
            }
        }
    });
}

/// `Cat.isSteppingCarefully`: while it crouches a cat neither lights the
/// redstone ore under it, with or without a sculk listener near, nor is
/// its step heard.
#[test]
#[ignore = "daily"]
fn a_crouching_cat_steps_carefully() {
    use horizon_client::mobs::sync::{CROUCHING, STANDING};

    with_game(|game| {
        step_on_world(game);
        let registry = &game.pack.assets.registry;
        let ore = registry.default_state("minecraft:redstone_ore").unwrap();
        let sensor = registry.default_state("minecraft:sculk_sensor").unwrap();
        let kind = game.res.mob_types().get("minecraft:cat").unwrap().clone();
        let mut cat = Mob::new(1, kind, Vec3::new(2.5, 65.0, 2.5), 0.0);
        cat.on_ground = true;
        game.mobs.push(cat);
        for listener in [false, true] {
            if listener {
                game.world.set(5, 64, 5, sensor).unwrap();
                game.sculk_sync_index();
            }
            for (pose, lit) in [(CROUCHING, "false"), (STANDING, "true")] {
                game.world.set(2, 64, 2, ore).unwrap();
                game.mobs.update(0, |m| m.extra.pose = pose);
                game.tick_sculk_entities();
                assert_eq!(
                    game.state_property(game.world.block(2, 64, 2), "lit"),
                    Some(lit),
                    "pose {pose}, listener {listener}"
                );
                let step = game.vibration_event(sculk::Listener::Sensor, "minecraft:step");
                let context = game.mob_context(1, None);
                assert_eq!(step.valid(&context), pose == STANDING, "pose {pose}");
            }
        }
    });
}

/// A grounded test world around chunk (0, 0), with the player standing
/// off to the side so the chunk is entity-ticking.
fn step_on_world(game: &mut Game<'_>) {
    game.options.dedicated = Some(Vec::new());
    game.sculk_prepare();
    for x in -2..=2 {
        for z in -2..=2 {
            game.world
                .chunks
                .insert((x, z), Arc::new(Chunk::empty(x, z)));
        }
    }
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 70.0, 8.5)).unwrap());
    game.update_chunk_tickets();
    assert!(game.entity_ticking_area()(1, 1));
}

/// `SculkSensorBlock.stepOn` through `Entity.applyEffectsFromBlocks`: a
/// dropped item and an experience orb lying on a sensor schedule a step,
/// with the entity as its source.
#[test]
#[ignore = "daily"]
fn items_and_orbs_lying_on_a_sensor_step_on_it() {
    use horizon_client::entities::ExperienceOrb;

    with_game(|game| {
        step_on_world(game);
        let sensor = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sculk_sensor")
            .unwrap();
        game.world.set(1, 64, 1, sensor).unwrap();
        game.world.set(4, 64, 4, sensor).unwrap();
        game.sculk_sync_index();
        let item = game
            .spawn_item(
                ItemStack::new("minecraft:white_wool", 1),
                [1.5, 64.5, 1.5],
                [0.0; 3],
                0,
            )
            .unwrap();
        game.dropped.last_mut().unwrap().on_ground = true;
        let mut orb = ExperienceOrb::new(9_001, Vec3::new(4.5, 64.5, 4.5), Vec3::ZERO, 3);
        orb.on_ground = true;
        game.orbs.push(orb);

        game.sculk_step_on();
        for (key, id) in [((1, 64, 1), item), ((4, 64, 4), 9_001)] {
            let (info, _) = game
                .sculk_entity(key)
                .unwrap()
                .vibration
                .selector
                .current
                .expect("the entity lying on the sensor is heard");
            assert_eq!(info.event, "minecraft:step");
            assert_eq!(info.source, Some(EventSource::Entity(id)));
        }
    });
}

/// `SculkShriekerBlock.stepOn`'s `tryGetPlayer`: an item the player threw
/// onto a shrieker makes it shriek; an orb, owned by nobody, does not.
#[test]
#[ignore = "daily"]
fn an_item_its_thrower_dropped_on_a_shrieker_sets_it_off() {
    use horizon_client::entities::ExperienceOrb;

    with_game(|game| {
        step_on_world(game);
        let shrieker = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sculk_shrieker")
            .unwrap();
        game.world.set(1, 64, 1, shrieker).unwrap();
        game.sculk_sync_index();
        let shrieking = |game: &Game<'_>| {
            let state = game.world.block(1, 64, 1);
            game.shrieker_shrieking(state)
        };
        let mut orb = ExperienceOrb::new(9_001, Vec3::new(1.5, 64.5, 1.5), Vec3::ZERO, 3);
        orb.on_ground = true;
        game.orbs.push(orb);
        game.sculk_step_on();
        assert!(!shrieking(game), "an orb names no player");

        game.orbs.clear();
        game.spawn_item(
            ItemStack::new("minecraft:stone", 1),
            [1.5, 64.5, 1.5],
            [0.0; 3],
            0,
        )
        .unwrap();
        let thrower = game.acting_uuid();
        let dropped = game.dropped.last_mut().unwrap();
        dropped.on_ground = true;
        dropped.thrower = Some(thrower);
        game.sculk_step_on();
        assert!(shrieking(game), "the thrower's item sets the shrieker off");
    });
}

/// `SpawnUtil.trySpawnMob`: a candidate outside the world border is
/// refused before the mob is created, so a shrieker whose every
/// candidate is outside a far border summons nothing, while the
/// same ground inside a wide border summons the warden.
#[test]
#[ignore = "daily"]
fn a_warden_summon_stays_inside_the_world_border() {
    with_game(|game| {
        step_on_world(game);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in -6..=6 {
            for z in -6..=6 {
                game.world.set(x, 64, z, stone).unwrap();
            }
        }
        let wardens = |game: &Game<'_>| {
            game.mobs
                .iter()
                .filter(|m| m.kind.id == "minecraft:warden")
                .count()
        };
        // A border far from the shrieker: every candidate is outside.
        game.border.set_center([1000.0, 1000.0]);
        game.border.set_size(10.0);
        assert!(!game.try_summon_warden((0, 65, 0), 4));
        assert_eq!(wardens(game), 0);
        // The same ground inside a wide border summons.
        game.border.set_center([0.0, 0.0]);
        game.border.set_size(100.0);
        assert!(game.try_summon_warden((0, 65, 0), 4));
        assert_eq!(wardens(game), 1);
    });
}

/// `vanilla_game_event` hears `GameEvent.Context.affectedState`: the state a context
/// was made with reaches the listener, and a context made with none reads as None.
#[test]
#[ignore = "daily"]
fn vanilla_game_event_carries_the_affected_state() {
    use mod_api::{Hooks, ModEntry, VanillaGameEventEvent};
    use mod_platform::testing::with_mods;
    use std::sync::Mutex;

    struct Heard(Arc<Mutex<Vec<Option<BlockStateId>>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Heard {
        fn vanilla_game_event(
            &self,
            _host: &mut dyn mod_api::ServerHost,
            event: &mut VanillaGameEventEvent<'_>,
        ) -> mod_api::Flow {
            self.0
                .lock()
                .unwrap()
                .push(event.affected_state.map(|state| {
                    crate::game::api_values::TryIntoEngine::try_into_engine(&state, &()).unwrap()
                }));
            mod_api::Flow::Continue
        }
    }

    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new("heard", Box::new(Heard(heard.clone())))].into();
    with_mods(mods, || {
        with_game(|game| {
            let state = BlockStateId(3);
            let placed = game.player_context(Some(state));
            game.post_game_event("minecraft:block_place", [0.5, 64.0, 0.5], placed);
            let stepped = game.who_context(None, None);
            game.post_game_event("minecraft:step", [0.5, 64.0, 0.5], stepped);
        });
    });
    assert_eq!(*heard.lock().unwrap(), vec![Some(BlockStateId(3)), None]);
}

/// Each served player keeps a warden spawn tracker of their own
/// (`ServerPlayer.wardenSpawnTracker`): A setting a shrieker off raises
/// A's, never B's across the map, and B's own shriek isn't held by A's
/// cooldown. Each one's tracker ticks once a tick (`ServerPlayer.tick`).
#[test]
#[ignore = "daily"]
fn a_shriek_warns_only_the_served_players_near_it() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let tracker = |game: &Game<'_>, conn: u32| {
            let guests = &game.lan.as_ref().unwrap().hub.guests;
            guests[guests.connection_index(conn).unwrap()].warden
        };
        let raised = |warning_level: i32| WardenSpawnTracker {
            ticks_since_last_warning: 0,
            warning_level,
            cooldown_ticks: 200,
        };
        // A (12) stays by the shrieker; B (13) stands a hundred blocks off.
        let guests = &mut game.lan.as_mut().unwrap().hub.guests;
        let b = guests.connection_index(13).unwrap();
        guests.update(b, |g| {
            g.position = [103.0, 64.0, 5.0];
            g.warden.set_warning_level(2);
        });
        let warned = game
            .as_guest(12, |game| game.try_to_warn((3, 63, 5)))
            .unwrap();
        assert!(warned);
        assert_eq!(tracker(game, 12), raised(1));
        let b_before = WardenSpawnTracker {
            warning_level: 2,
            ..Default::default()
        };
        assert_eq!(tracker(game, 13), b_before, "B is far away");
        // A vibration of B's sets one off by B after B's turn: A's cooldown
        // holds nothing there.
        game.sculk.shrieker = ShriekPlayer::Guest(13);
        assert!(game.try_to_warn((103, 63, 5)));
        game.sculk.shrieker = ShriekPlayer::InPlace;
        assert_eq!(tracker(game, 13), raised(3));
        assert_eq!(tracker(game, 12), raised(1));
        game.tick_guests();
        for conn in [12, 13] {
            let t = tracker(game, conn);
            assert_eq!((t.ticks_since_last_warning, t.cooldown_ticks), (1, 199));
        }
    });
}

/// The wardens that hear an event are those in the list when it is
/// posted, however the list changed since the last one.
#[test]
#[ignore = "daily"]
fn wardens_hear_events_however_the_list_changed_between_them() {
    with_game(|game| {
        game.sculk_prepare();
        let warden = game
            .res
            .mob_types()
            .get("minecraft:warden")
            .cloned()
            .unwrap();
        let zombie = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .cloned()
            .unwrap();
        let at = |x| horizon_core::geometry::Vec3::new(x, 100.0, 0.0);
        let post = |game: &mut Game<'_>| {
            game.post_game_event("minecraft:explode", [0.5, 100.5, 0.5], Context::default());
            let later = game.world.game_time + 1;
            let heard = |m: &mut Mob| {
                let warden = m.extra.warden.as_mut()?;
                let heard = warden.vibration.selector.chosen_candidate(later);
                warden.vibration = Default::default();
                heard
            };
            let mut ids: Vec<u32> = game
                .mobs
                .iter_mut()
                .filter_map(|m| heard(m).map(|_| m.id))
                .collect();
            ids.sort_unstable();
            ids
        };
        assert_eq!(post(game), [0u32; 0], "nobody to hear it");
        assert_eq!(post(game), [0u32; 0]);

        game.mobs.push(Mob::new(1, zombie.clone(), at(1.0), 0.0));
        game.mobs.push(Mob::new(2, warden.clone(), at(2.0), 0.0));
        assert_eq!(post(game), [2], "one that joined since");
        assert_eq!(post(game), [2], "and again with nothing changed");

        game.mobs
            .insert(0, Mob::new(3, warden.clone(), at(3.0), 0.0));
        assert_eq!(post(game), [2, 3], "the slots moved");

        let level = game.mobs.lift();
        assert_eq!(post(game), [0u32; 0], "another level's list");
        game.mobs.restore(
            level,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
        assert_eq!(post(game), [2, 3], "this level's again");

        game.mobs.retain(|m| m.id != 3);
        assert_eq!(post(game), [2], "one that left");

        // A write that keeps every slot and makes the zombie's a listener.
        game.mobs[0] = Mob::new(1, warden, at(1.0), 0.0);
        assert_eq!(post(game), [1, 2], "one replaced in its slot");

        game.mobs[0].removed = true;
        game.mobs[0].health = 0.0;
        assert_eq!(post(game), [2], "the dead hear nothing");
    });
}

/// Retaining keeps the insertion order and the membership in step.
#[test]
fn the_index_retains_in_order() {
    let mut index = Index::default();
    for key in [(5, 0, 0), (40, 1, 0), (6, 2, 17), (-3, 3, 0), (41, 4, 0)] {
        index.insert(key);
    }
    index.retain(|p| p.0 >> 4 != 2 && p.2 >> 4 != 1);
    assert_eq!(index.order, [(5, 0, 0), (-3, 3, 0)]);
    assert!(index.contains(&(5, 0, 0)) && !index.contains(&(41, 4, 0)));
    assert_eq!(index.set.len(), 2);
    index.insert((41, 4, 0));
    assert_eq!(index.iter().last(), Some(&(41, 4, 0)));
}

/// The listeners near a point come out as filtering the whole index in
/// order would give them, through inserts, removals and retains.
#[test]
fn listeners_within_a_radius_are_the_filtered_index_in_order() {
    let mut index = Index::default();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |n: i32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % (2 * n as u64 + 1)) as i32 - n
    };
    for step in 0..3000 {
        let key = (next(70), next(40), next(70));
        match step % 7 {
            0..=3 => index.insert(key),
            4..=5 => {
                let picked = index
                    .order
                    .get(next(1000).unsigned_abs() as usize % index.order.len().max(1))
                    .copied();
                if let Some(k) = picked {
                    index.remove(&k);
                }
            }
            _ if step % 500 == 6 => index.retain(|p| (p.0 ^ p.2) & 3 != 0),
            _ => {}
        }
        let at = [next(80), next(50), next(80)];
        let radius = next(16).abs();
        let expected: Vec<_> = index
            .iter()
            .copied()
            .filter(|p| dist_sqr(at, *p) <= i64::from(radius * radius))
            .collect();
        assert_eq!(
            index.within(at, radius),
            expected,
            "step {step} at {at:?} r {radius}"
        );
    }
    assert!(index.cells.values().map(Vec::len).sum::<usize>() == index.order.len());
}

/// A bat flaps every tenth tick while it is not resting, whether it is on
/// the ground or not; a resting bat never flaps and nothing else does.
#[test]
fn a_bat_flaps_every_tenth_tick_unless_it_is_resting() {
    assert!(flaps(Species::Bat, false, false, 0));
    assert!(flaps(Species::Bat, false, true, 10));
    assert!(!flaps(Species::Bat, false, false, 11));
    assert!(!flaps(Species::Bat, true, false, 20), "resting");
    assert!(flaps(Species::Bee, false, false, 4));
    assert!(!flaps(Species::Bee, false, true, 4), "a bee on the ground");
    assert!(!flaps(Species::Bat, false, false, 5));
    assert!(!flaps(Species::Cow, false, false, 0));
}

#[test]
fn centres_and_blocks_agree() {
    assert_eq!(center((1, 2, 3)), [1.5, 2.5, 3.5]);
    assert_eq!(block_of([1.5, 2.5, -0.5]), [1, 2, -1]);
    assert_eq!(dist_sqr([0, 0, 0], (3, 4, 0)), 25);
}
