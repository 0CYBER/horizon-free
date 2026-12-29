//! `MobEffect.particleFactory`: Wind Charged, Weaving, Oozing and Infested
//! are registered with a particle of their own (`MobEffects`), and every
//! other effect an entity effect in its colour, faint when ambient. This is
//! the list `LivingEntity.tickEffects` swirls around the window's player and
//! around the mobs of this game.
use super::effect_particle;
use super::*;
use crate::game::*;
use horizon_client::effects::EffectInstance;
use horizon_client::motion::PlayerMotion;
use horizon_client::particles::{ParticleOptions, ParticleType};
use std::path::PathBuf;
use std::time::Instant;

/// The particle type an effect shows, or a panic naming the effect.
fn ty(effect: &str, ambient: bool) -> ParticleType {
    match effect_particle(effect, ambient) {
        Some(p) => p.ty,
        None => panic!("{effect} shows no particle"),
    }
}

#[test]
fn the_four_party_effects_show_their_own_particle_types() {
    // `WindChargedMobEffect` passes `ParticleTypes.SMALL_GUST`, `Weaving`
    // `ITEM_COBWEB`, `Oozing` `ITEM_SLIME` and `Infested` `INFESTED`.
    let own = [
        ("oozing", ParticleType::ItemSlime),
        ("weaving", ParticleType::ItemCobweb),
        ("wind_charged", ParticleType::SmallGust),
        ("infested", ParticleType::Infested),
    ];
    for (effect, want) in own {
        for ambient in [false, true] {
            assert_eq!(ty(effect, ambient), want, "{effect} ambient {ambient}");
            // The effects' ids also arrive namespaced.
            let named = format!("minecraft:{effect}");
            assert_eq!(ty(&named, ambient), want, "{named} ambient {ambient}");
        }
    }
}

#[test]
fn every_other_effect_stays_an_entity_effect_in_its_colour() {
    // `MobEffects.SPEED` is 0x33EBFF, `SLOWNESS` 0x8BAFE0; an ambient
    // instance's alpha is `AMBIENT_ALPHA` (38) of 255.
    let channel = |color: u32, shift: u32| ((color >> shift) & 255) as f32 / 255.0;
    let entity = |color: u32, alpha: f32| {
        ParticleOptions::colored(
            ParticleType::EntityEffect,
            [
                channel(color, 16),
                channel(color, 8),
                channel(color, 0),
                alpha,
            ],
        )
    };
    for (effect, color) in [("speed", 0x33_EBFF), ("slowness", 0x8B_AFE0)] {
        let shown = effect_particle(effect, false).unwrap();
        let want = entity(color, 1.0);
        assert_eq!(shown.ty, want.ty, "{effect}");
        assert_eq!(shown.color, want.color, "{effect}");
        let faint = effect_particle(effect, true).unwrap();
        assert_eq!(faint.color, entity(color, 38.0 / 255.0).color, "{effect}");
    }
}

/// A game with the prepared vanilla resources (`HORIZON_TEST_RESOURCES`): the
/// tests that use it are `#[ignore]`d, as CI has no resources.
fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let mut g = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    g.options.dedicated = Some(Vec::new());
    g.world = World::new(g.res.facts().air, 1);
    test(&mut g);
}

/// The first of three steps has arrived on the client. The packet destination,
/// the current box and the frame halfway through that step are three different
/// places. Only the latter two should be visible to these consumers.
#[test]
#[ignore = "daily"]
fn remote_mob_frame_and_tick_sample_the_same_step() {
    use crate::game::native_client_session::tests::logged_client;
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::mobs::render::base_transform;
    use horizon_protocol::packets::play::{self, Clientbound as C};

    with_client_game(|game| {
        let _server = logged_client(game);
        game.mobs.clear();
        game.spawn_entity(40, 40, "minecraft:zombie", [1.0, 64.0, 5.0], [0.0; 3]);
        let sync = |path| {
            C::EntityPositionSync(play::EntityPositionSync {
                id: 40,
                path,
                yaw: 0.0,
                pitch: 0.0,
                head_yaw: 0.0,
                on_ground: true,
            })
        };
        game.handle_packet(sync(play::PositionPath::Stepped(
            vec![([3.0, 65.0, 7.0], 1), ([11.0, 67.0, 13.0], 2)],
            false,
        )))
        .unwrap();
        game.tick_remote_entities(true);
        game.mobs[0].ignite_for_ticks(40);

        let camera = glam::DVec3::new(1.0, 64.0, 4.0);
        let model_feet = |game: &Game<'_>| {
            // Undo LivingEntityRenderer.submit's final translation in model space.
            let root = base_transform(&game.mobs[0], 0.5, camera);
            root.transform_point3(glam::Vec3::Y * 1.501).as_dvec3() + camera
        };
        let flame_feet = |game: &Game<'_>| {
            // Opposite billboards put the same bottom corner symmetrically
            // about the origin, irrespective of the sprite's width and depth.
            let corner = |yaw| {
                let mut out = Vec::new();
                game.mob_flame_geometry(camera, 0.5, yaw, None, &mut out);
                glam::Vec3::from_array(out[0].pos).as_dvec3()
            };
            (corner(0.0) + corner(180.0)) * 0.5 + camera
        };
        let halfway = glam::DVec3::new(2.0, 64.5, 6.0);
        assert!(model_feet(game).abs_diff_eq(halfway, 1e-6));
        assert!(flame_feet(game).abs_diff_eq(halfway, 1e-6));
        let shadow_at =
            |game: &Game<'_>, alpha| game.entity_shadow_casters(alpha).next().unwrap().position;
        assert_eq!(shadow_at(game, 0.5), halfway);
        // A fraction that rounds to the very same float must not leave the
        // shadow or light probe in the previous cell while the model crosses.
        let partial = 0.5 - 1e-9;
        assert_eq!(shadow_at(game, partial), halfway);
        assert_eq!(game.mobs[0].light_probe(partial), [2, 66, 6]);
        let mut hitbox = None;
        game.for_each_debug_hitbox(0.5, |id, _, _, shape| {
            if id == 40 {
                hitbox = Some(shape.position);
            }
        });
        assert_eq!(hitbox, Some(halfway.to_array()));

        // The F3+B box moves with the frame. The actual pick and interact
        // location, unlike it, are relative to the current feet (3,65,7).
        let pick = |x| {
            pick_entity::pick_mob_within(
                &game.mobs,
                [x, 65.5, 4.0],
                [0.0, 0.0, 1.0],
                4.0,
                [None; 2],
                None,
                &|_| None,
            )
        };
        assert_eq!(pick(2.0), None);
        let (_, distance, hit) = pick(3.0).unwrap();
        assert!((distance - 2.7).abs() < 1e-6);
        assert_eq!([hit[0], hit[1]], [0.0, 0.5]);
        assert!((hit[2] + 0.3).abs() < 1e-6);

        game.mobs[0]
            .extra
            .effect_particles
            .push(ParticleOptions::simple(ParticleType::SmallGust));
        game.particles.seed_randoms(42, 43, 44);
        game.particles.requested = Some(Vec::new());
        for _ in 0..64 {
            game.effect_swirls();
        }
        let swirls = game.particles.requested.take().unwrap();
        assert!(!swirls.is_empty());
        for (_, [x, y, z], _) in swirls {
            assert!((x - 3.0).abs() <= 0.301 && (z - 7.0).abs() <= 0.301);
            assert!((65.0..67.0).contains(&y));
        }

        // A far sync snaps both ends immediately, even mid-step.
        let far = glam::DVec3::new(100.0, 65.0, 7.0);
        game.handle_packet(sync(play::PositionPath::Linear(far.to_array())))
            .unwrap();
        assert!(model_feet(game).abs_diff_eq(far, 1e-6));
        assert!(flame_feet(game).abs_diff_eq(far, 1e-5));
        assert_eq!(shadow_at(game, 0.5), far);

        // A replacement must not inherit a pending step or either old endpoint.
        game.handle_packet(sync(play::PositionPath::Linear([104.0, 65.0, 7.0])))
            .unwrap();
        game.handle_packet(C::RemoveEntities(play::RemoveEntities { ids: vec![40] }))
            .unwrap();
        assert!(game.entity_shadow_casters(0.5).next().is_none());
        let spawn = glam::DVec3::new(5.0, 64.0, 8.0);
        game.spawn_entity(40, 41, "minecraft:enderman", spawn.to_array(), [0.0; 3]);
        game.tick_remote_entities(true);
        assert!(model_feet(game).abs_diff_eq(spawn, 1e-6));
        game.mobs[0].ignite_for_ticks(40);
        game.mobs[0].extra.flag = true;
        // EndermanRenderer.getRenderOffset moves flames with the model,
        // but EntityRenderer.extractShadow still samples the unshifted state.
        let shifted = model_feet(game);
        assert!(!shifted.abs_diff_eq(spawn, 1e-6));
        assert!(flame_feet(game).abs_diff_eq(shifted, 1e-6));
        assert_eq!(shadow_at(game, 0.5), spawn);

        // Only one quadrant has a block under it. The near corner of that
        // clipped piece is the feet, translated by the dispatcher. Moving the
        // sampler instead would leave the corner fixed at the block edge.
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(5, 63, 8, stone).unwrap();
        game.settings.entity_shadows = true;
        let vertices = game
            .entity_geometry(camera, 0.5, None, Vec::new(), &mut Vec::new())
            .0;
        let corner = vertices
            .iter()
            .filter(|v| v.layer == horizon_client::gfx::SHADOW_OVERLAY)
            .map(|v| glam::Vec3::from_array(v.pos).as_dvec3() + camera)
            .reduce(glam::DVec3::min)
            .expect("shadow on the stone");
        assert!(corner.abs_diff_eq(shifted, 1e-6), "{corner} vs {shifted}");
    });
}

/// `LivingEntity.tickEffects` on a client: the window's own player, oozing,
/// swirls a slime ball crumb (`OozingMobEffect` passes `ITEM_SLIME`) at its
/// own box, and the crumb has the slime ball's model to draw
/// (`BreakingItemParticle.SlimeProvider`).
#[test]
#[ignore = "daily"]
fn an_oozing_player_swirls_slime_ball_crumbs() {
    with_game(|g| {
        let oozing = horizon_client::brewing::effect("oozing").unwrap().id;
        g.potions.effects.add(EffectInstance::new(oozing, 400, 0));
        g.player = Some(PlayerMotion::new(g.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        // `ParticleEngine.add` records what the level is asked for instead of
        // drawing it, so the swirls are read exactly.
        g.particles.requested = Some(Vec::new());
        // One tick in four swirls one particle.
        for _ in 0..64 {
            g.effect_swirls();
        }
        let asked = g.particles.requested.take().unwrap();
        assert!(
            asked
                .iter()
                .any(|(options, ..)| options.ty == ParticleType::ItemSlime),
            "no slime ball crumb: {:?}",
            asked.iter().map(|(o, ..)| o.ty).collect::<Vec<_>>()
        );
        // The crumb draws the slime ball's model, not the missing sprite.
        let sprites = g.particles.item_sprites.get(&ParticleType::ItemSlime);
        assert!(sprites.is_some_and(|s| !s.is_empty()), "{sprites:?}");
    });
}
