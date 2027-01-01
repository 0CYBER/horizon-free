use horizon_core::geometry::Vec3;

/// One particle-engine tick: queued spawns go live (`particlesToAdd`).
fn tick_particles(game: &mut crate::game::Game<'_>) {
    let level = horizon_client::particles::ParticleLevel {
        world: &game.world,
        facts: game.res.facts(),
        collision: game.collision,
        player: None,
        cached_chunk: std::cell::Cell::new(None),
    };
    game.particles.tick(&level);
}

/// A game with a stone floor at y 189, commands on, and a stand summoned at `y` over
/// (4.5, 4.5) after `setup`.
fn stand_game<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    setup: &str,
    y: f64,
) -> crate::game::Game<'a> {
    let mut game = super::loaded_stand_game(resources);
    assert!(game.run_command("fill 0 189 0 15 189 15 stone"));
    assert!(game.run_command(setup));
    assert!(game.run_command(&format!(
        "summon armor_stand 4.5 {y} 4.5 {{UUID:[I;42325,0,0,1],Motion:[0.0d,0.0d,0.0d]}}"
    )));
    game
}

/// `PowderSnowBlock.entityInside` -> `makeStuckInBlock` for a living entity whose feet are
/// in powder snow: the fall so far is forgotten, and the next move goes 1.5 times the
/// speed and stops it. Since 26.4 the fall update runs after the inside effects, so the
/// entry tick's own sink (0.37663049823865435 from y=192) is what remains recorded.
#[test]
#[ignore = "daily"]
fn a_stand_in_powder_snow_is_stuck_and_forgets_its_fall() {
    let mut resources = None;
    let mut game = stand_game(&mut resources, "setblock 4 190 4 powder_snow", 192.0);
    let mut inside = false;
    for t in 1..=40 {
        let (y, speed) = {
            let a = &game.armor_stands[0];
            (a.position.y, a.velocity.y)
        };
        game.tick_armor_stands().unwrap();
        let a = &game.armor_stands[0];
        if inside {
            assert!(
                (a.position.y - (y + speed * 1.5)).abs() < 1.0e-9,
                "tick {t}: stuck, it moves 1.5 times {speed}: from {y} to {}",
                a.position.y
            );
            assert_eq!(a.velocity.y, -0.08 * f64::from(0.98f32), "tick {t}");
            return;
        }
        if a.position.y < 191.0 {
            assert!(
                (a.enchantment_fall_distance - 0.37663049823865435).abs() < 1.0e-12,
                "tick {t}: in the snow, fall {}",
                a.enchantment_fall_distance
            );
            inside = true;
        }
    }
    panic!("the stand never reached the snow");
}

/// `PowderSnowBlock.entityInside` for a stand: a burning stand melts the
/// snow it is in even outside the world border, because vanilla's
/// `Entity.mayInteract` is unconditional and `ServerLevel` restricts only
/// players (`ServerPlayer.mayInteract`).
#[test]
#[ignore = "daily"]
fn a_burning_stand_melts_powder_snow_outside_the_border() {
    let mut resources = None;
    let mut game = stand_game(&mut resources, "setblock 4 190 4 powder_snow", 190.0);
    game.border.set_center([1000.0, 1000.0]);
    game.border.set_size(100.0);
    game.armor_stands[0].fire_ticks = 100;
    game.tick_armor_stands().unwrap();
    let state = game.world.block(4, 190, 4);
    assert_eq!(
        &*game.res.facts().get(state).name,
        "minecraft:air",
        "the burning stand melts the snow outside the border"
    );
    assert!(
        game.armor_stands[0].fire_ticks <= 0,
        "the snow puts the stand out"
    );
}

/// `PowderSnowBlock.entityInside`'s snowflake for a stand: the gate is
/// `getKnownMovement`, the move this tick made, not the velocity the
/// stuck move zeroes, so a stand travelling sideways through powder snow
/// throws snowflakes tick after tick.
#[test]
#[ignore = "daily"]
fn a_stand_moving_through_powder_snow_throws_snowflakes() {
    let mut resources = None;
    let mut game = stand_game(&mut resources, "fill 0 190 0 15 196 15 powder_snow", 193.0);
    game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
    // `ClientLevel.addParticle` drops flakes past 32 blocks of the camera.
    game.particles.camera = [4.5, 193.0, 4.5];
    // Spawned particles queue in the engine until its next tick.
    tick_particles(&mut game);
    // One tick to establish the stuck state before the baseline: a new
    // stand starts unstuck, so its first move keeps its horizontal
    // velocity and a velocity-gated snowflake could satisfy the count
    // below even if every stuck tick emitted nothing.
    game.armor_stands[0].velocity.x = 0.3;
    game.tick_armor_stands().unwrap();
    tick_particles(&mut game);
    let before = game.particles.len();
    for _ in 0..40 {
        game.armor_stands[0].velocity.x = 0.3;
        game.tick_armor_stands().unwrap();
    }
    tick_particles(&mut game);
    assert!(
        game.particles.len() > before,
        "a sideways stand in powder snow throws snowflakes: {} -> {}",
        before,
        game.particles.len()
    );
}

/// `Entity.applyEffectsFromBlocks` sweeps the whole move: a stand falling 4 blocks in one
/// tick straight through a single cobweb is stuck by it and forgets its fall so far;
/// since 26.4 the fall update then adds this tick's movement, recording the full 4.
#[test]
#[ignore = "daily"]
fn a_stand_falling_fast_through_a_cobweb_is_stuck_by_it() {
    let mut resources = None;
    let mut game = stand_game(&mut resources, "setblock 4 195 4 cobweb", 197.0);
    game.armor_stands[0].velocity = Vec3::new(0.0, -4.0, 0.0);
    game.tick_armor_stands().unwrap();
    let a = &game.armor_stands[0];
    assert!(
        a.position.y + 1.975 < 195.0,
        "the move passed the web: y {}",
        a.position.y
    );
    assert_eq!(
        a.enchantment_fall_distance, 4.0,
        "the web forgot the fall so far"
    );
    assert!(a.stuck.length_squared() > 0.0, "the web left it stuck");
}

/// `WebBlock.entityInside` -> `makeStuckInBlock`: a stand in a cobweb moves 0.25 of its
/// speed across and 0.05 of it down, and stops.
#[test]
#[ignore = "daily"]
fn a_stand_in_a_cobweb_is_stuck() {
    let mut resources = None;
    let mut game = stand_game(&mut resources, "setblock 4 191 4 cobweb", 191.5);
    game.tick_armor_stands().unwrap();
    let (y, speed) = {
        let a = &game.armor_stands[0];
        (a.position.y, a.velocity.y)
    };
    assert!(speed < 0.0, "gravity pulls it");
    game.tick_armor_stands().unwrap();
    let a = &game.armor_stands[0];
    assert!(
        (a.position.y - (y + speed * f64::from(0.05f32))).abs() < 1.0e-9,
        "stuck in the web: from {y} by {speed} to {}",
        a.position.y
    );
}

/// `RedStoneOreBlock.stepOn` runs in the stand's own tick, at rest too: a stand whose tick a mod
/// cancels lights nothing.
#[test]
#[ignore = "daily"]
fn a_stand_lights_redstone_ore_only_in_a_tick_that_runs() {
    use mod_api::{EntityTickListenedEvent, EntityTickPreEvent, Flow, Hooks, ModEntry, ServerHost};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    struct Cancel(Arc<AtomicBool>);
    #[mod_api::__subscriptions]
    impl Hooks for Cancel {
        fn entity_tick_listened(
            &self,
            _: &mut dyn ServerHost,
            event: &mut EntityTickListenedEvent,
        ) {
            event.listened = true;
        }
        fn entity_tick_pre(&self, _: &mut dyn ServerHost, _: &mut EntityTickPreEvent<'_>) -> Flow {
            if self.0.load(Ordering::Relaxed) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }

    let cancel = Arc::new(AtomicBool::new(false));
    let hook = Box::new(Cancel(cancel.clone()));
    let mods: mod_api::Mods = vec![ModEntry::new("cancel", hook)].into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut game = stand_game(&mut resources, "setblock 4 189 4 redstone_ore", 190.0);
        game.options.dedicated = Some(Vec::new());
        for _ in 0..5 {
            game.tick_armor_stands().unwrap();
        }
        assert!(game.armor_stands[0].on_ground);
        for canceled in [false, true] {
            assert!(game.run_command("setblock 4 189 4 redstone_ore[lit=false]"));
            cancel.store(canceled, Ordering::Relaxed);
            game.tick_armor_stands().unwrap();
            game.tick_sculk_entities();
            let lit = game.run_command("execute if block 4 189 4 redstone_ore[lit=true]");
            assert_eq!(lit, !canceled, "canceled {canceled}");
        }
    });
}
