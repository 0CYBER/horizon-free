//! `BigDripleafBlock.entityInside` fires for every entity whose box is inside
//! the leaf, and `BlockBehaviour.getEntityInsideCollisionShape` is the whole
//! block, so a motionless mob, a dropped item, a boat, a minecart and a trident
//! standing on one tilt it exactly as a player does: UNSTABLE, PARTIAL ten
//! ticks later, FULL ten ticks after that, and back to NONE 100 ticks after
//! FULL, where it tilts again if the entity is still there.

use super::Game;
use super::block_ticks::standing_feet;
use super::boats::Boat;
use super::game_tests::tests::server_game;
use super::minecarts::{CartKind, Minecart};
use super::trident::ThrownTrident;
use horizon_client::chunk::Chunk;
use horizon_client::entities::ItemEntity;
use horizon_client::items::ItemStack;
use horizon_client::mobs::Mob;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

#[test]
fn feet_exclude_a_leaf_only_touched_by_the_undeflated_box() {
    let mut standing = Vec::new();
    standing_feet(&mut standing, [1.3 - 0.000005, 64.9, 0.5], true, 0.3, 1);
    assert_eq!(standing.len(), 1);
    assert_eq!(
        standing[0].0,
        horizon_core::position::BlockPos::new(1, 64, 0)
    );
}

#[test]
fn feet_queue_only_grounded_contacts_above_the_leaf() {
    let mut standing = Vec::new();
    let edge = -1.0_f64 + 0.6875;
    for (ground, y) in [(false, edge.next_up()), (true, edge), (true, -0.000005)] {
        standing_feet(&mut standing, [0.0, y, 0.0], ground, 0.49, 1);
    }
    assert!(standing.is_empty());

    standing_feet(&mut standing, [0.0, edge.next_up(), 0.0], true, 0.49, 2);
    let cells: Vec<_> = standing.iter().map(|(p, ..)| (p.x, p.y, p.z)).collect();
    assert_eq!(cells, [(-1, -1, -1), (-1, -1, 0), (0, -1, -1), (0, -1, 0)]);
}

/// The `tilt` of the block at `pos`.
fn tilt(game: &Game<'_>, pos: [i32; 3]) -> String {
    let state = game.world.block(pos[0], pos[1], pos[2]);
    game.pack
        .assets
        .registry
        .state(state)
        .and_then(|s| s.properties.get("tilt").cloned())
        .unwrap_or_default()
}

/// A server's game whose chunk (0, 0) and its neighbours are lit, so its
/// scheduled ticks run (`ChunkMap.prepareTickingChunk`), with a player in it.
fn test_game<'a>(resources: &'a mut Option<Arc<crate::game::Resources>>) -> Game<'a> {
    let mut game = server_game(resources);
    game.settings.simulation_distance = 4;
    game.settings.render_distance = 8;
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(8.5, 65.0, 8.5)).unwrap(),
    );
    for x in -1..=1 {
        for z in -1..=1 {
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            game.world.chunks.insert((x, z), Arc::new(chunk));
        }
    }
    game.update_chunk_tickets();
    game
}

/// `n` level ticks of the block phases, each followed by the contacts of
/// the entities, which sit still on the leaf.
fn tick_blocks(game: &mut Game<'_>, n: u32) {
    for _ in 0..n {
        game.world.game_time += 1;
        game.tick_blocks().unwrap();
        game.tick_entity_contacts().unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn a_leaf_tilts_under_a_mob_an_item_a_boat_a_minecart_and_a_trident() {
    let mut resources = None;
    let mut game = test_game(&mut resources);
    let registry = &game.pack.assets.registry;
    let clay = registry.default_state("minecraft:clay").unwrap();
    let leaf = registry.default_state("minecraft:big_dripleaf").unwrap();
    // Six leaves on a clay floor at y 63; the fifth has nothing on it.
    let xs = [0, 2, 4, 6, 8, 10];
    for x in xs {
        game.world.set(x, 63, 8, clay).unwrap();
        game.world.set(x, 64, 8, leaf).unwrap();
    }
    // Each entity rests on the leaf's top (15/16, 64.9375) and stands on the
    // ground: what its own tick sets, and what canEntityTilt reads.
    let top = 64.9375;
    let mut zombie = Mob::new(
        1,
        game.res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone(),
        Vec3::new(0.5, top, 8.5),
        0.0,
    );
    zombie.on_ground = true;
    game.mobs.push(zombie);
    let mut item = ItemEntity::new(
        2,
        ItemStack::new("minecraft:stone", 1),
        Vec3::new(2.5, top, 8.5),
        Vec3::ZERO,
        0.0,
    );
    item.on_ground = true;
    game.dropped.push(item);
    let mut boat = Boat::new(3, "oak".into(), Vec3::new(4.5, top, 8.5), 0.0);
    boat.on_ground = true;
    game.boats.push(boat);
    let mut cart = Minecart::new(4, CartKind::Rideable, Vec3::new(6.5, top, 8.5));
    cart.on_ground = true;
    game.carts.push(cart);
    // `AbstractArrow.applyEffectsFromBlocks` reaches a stuck trident too.
    let mut trident = ThrownTrident::remote(5, Vec3::new(10.5, top, 8.5), 0.0, 0.0);
    trident.on_ground = true;
    game.tridents.push(trident);

    let tilted = |game: &Game<'_>| -> Vec<String> { xs.map(|x| tilt(game, [x, 64, 8])).to_vec() };
    let expect = |state: &str| -> Vec<String> { vec![state.to_owned(); 6] };
    assert_eq!(tilted(&game), expect("none"), "flat to start with");

    // One tick inside the leaf: UNSTABLE, with no sound and no vibration
    // (`setTiltAndScheduleTick` with no sound).
    game.audio.capture = Some(Vec::new());
    tick_blocks(&mut game, 1);
    let mut want = expect("unstable");
    want[4] = "none".to_owned();
    assert_eq!(tilted(&game), want);
    assert!(
        game.audio.capture.as_ref().unwrap().is_empty(),
        "going UNSTABLE plays nothing"
    );

    // PARTIAL ten ticks later, with the leaf's tilt-down sound under it.
    tick_blocks(&mut game, 10);
    let mut want = expect("partial");
    want[4] = "none".to_owned();
    assert_eq!(tilted(&game), want);
    let played: Vec<_> = game
        .audio
        .capture
        .take()
        .unwrap()
        .into_iter()
        .map(|s| (s.event, s.position, s.volume, s.pitch))
        .collect();
    let at = |x: i32| [f64::from(x) + 0.5, 64.5, 8.5];
    assert_eq!(played.len(), 5, "one sound per tilted leaf: {played:?}");
    // The leaves tick in the order their ticks were scheduled, which is the
    // order the entities were fed: check each leaf's sound, not that order.
    for x in [0, 2, 4, 6, 10] {
        let here: Vec<_> = played
            .iter()
            .filter(|(_, position, _, _)| *position == at(x))
            .collect();
        assert_eq!(here.len(), 1, "one sound at {x}: {played:?}");
        let (event, _, volume, pitch) = here[0];
        assert_eq!(event, "minecraft:block.big_dripleaf.tilt_down");
        assert_eq!(*volume, 1.0);
        // Mth.randomBetween(random, 0.8F, 1.2F) from the level random.
        assert!((0.8..1.2).contains(pitch), "pitch {pitch} outside 0.8..1.2");
    }

    // FULL ten ticks after PARTIAL, then back to NONE 100 ticks after FULL.
    tick_blocks(&mut game, 10);
    let mut want = expect("full");
    want[4] = "none".to_owned();
    assert_eq!(tilted(&game), want);
    tick_blocks(&mut game, 99);
    assert_eq!(tilted(&game), want);
    // The entities still stand there, so their contacts tilt it again in the
    // tick it comes back up.
    tick_blocks(&mut game, 1);
    let mut want = expect("unstable");
    want[4] = "none".to_owned();
    assert_eq!(tilted(&game), want, "the leaf comes back up");
}

#[test]
#[ignore = "daily"]
fn a_leaf_stays_flat_under_an_entity_that_cannot_tilt_it() {
    let mut resources = None;
    let mut game = test_game(&mut resources);
    let registry = &game.pack.assets.registry;
    let clay = registry.default_state("minecraft:clay").unwrap();
    let leaf = registry.default_state("minecraft:big_dripleaf").unwrap();
    let xs = [0, 2, 4];
    for x in xs {
        game.world.set(x, 63, 8, clay).unwrap();
        game.world.set(x, 64, 8, leaf).unwrap();
    }
    // canEntityTilt: `entity.onGround() && entity.position().y > pos.getY() +
    // 0.6875F`, and `checkInsideBlocks` skips a dead entity. One falls (not on
    // the ground), one floats at 0.6875 above the leaf's floor, one is dead:
    // all three are inside a leaf's box.
    let mut falling = Mob::new(
        1,
        game.res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone(),
        Vec3::new(0.5, 64.9375, 8.5),
        0.0,
    );
    falling.on_ground = false;
    game.mobs.push(falling);
    let mut low = Mob::new(
        2,
        game.res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone(),
        Vec3::new(2.5, 64.6875, 8.5),
        0.0,
    );
    low.on_ground = true;
    game.mobs.push(low);
    let mut dead = Mob::new(
        3,
        game.res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone(),
        Vec3::new(4.5, 64.9375, 8.5),
        0.0,
    );
    dead.on_ground = true;
    dead.health = 0.0;
    game.mobs.push(dead);
    tick_blocks(&mut game, 1);
    assert_eq!(
        xs.map(|x| tilt(&game, [x, 64, 8])).to_vec(),
        ["none", "none", "none"]
    );
}

/// What a `big_dripleaf_tilt` listener heard: the leaf's x, the entity's id and the tilt.
type Heard = Arc<std::sync::Mutex<Vec<(i32, u32, String)>>>;

/// Keeps every leaf flat under the entities `light` names.
struct LightFeet {
    light: Vec<u32>,
    heard: Heard,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for LightFeet {
    fn big_dripleaf_tilt(
        &self,
        _: &dyn mod_api::LevelHost,
        event: &mut mod_api::BigDripleafTiltEvent<'_>,
    ) -> mod_api::Flow {
        let id = event.entity.id();
        let heard = (event.pos.x, id, event.tilt.to_owned());
        self.heard.lock().unwrap().push(heard);
        if self.light.contains(&id) {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }
}

/// `big_dripleaf_tilt` names the entity on the leaf, or the projectile that hit it, and its
/// cancel keeps that leaf flat; the leaf another entity stands on still tilts.
#[test]
#[ignore = "daily"]
fn a_mod_keeps_a_leaf_flat_under_one_entity_and_one_projectile() {
    use crate::game::creatures::ProjectileHitter;
    let heard = Heard::default();
    let listener = LightFeet {
        light: vec![1, 11],
        heard: heard.clone(),
    };
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("light_feet", Box::new(listener))].into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut game = test_game(&mut resources);
        let registry = &game.pack.assets.registry;
        let clay = registry.default_state("minecraft:clay").unwrap();
        let leaf = registry.default_state("minecraft:big_dripleaf").unwrap();
        let xs = [0, 2, 4, 6];
        for x in xs {
            game.world.set(x, 63, 8, clay).unwrap();
            game.world.set(x, 64, 8, leaf).unwrap();
        }
        for (id, x) in [(1, 0.5), (2, 2.5)] {
            let kind = game.res.mob_types().get("minecraft:zombie").unwrap();
            let mut zombie = Mob::new(id, kind.clone(), Vec3::new(x, 64.9375, 8.5), 0.0);
            zombie.on_ground = true;
            game.mobs.push(zombie);
        }
        tick_blocks(&mut game, 1);
        for (id, x) in [(11, 4), (12, 6)] {
            let at = Vec3::new(f64::from(x) + 0.5, 64.9375, 8.5);
            let arrow = ProjectileHitter {
                id,
                owner: None,
                guest: None,
                arrow: true,
                kind: "minecraft:arrow",
                position: at,
            };
            game.projectile_block_impact(&arrow, [x, 64, 8], at, [0, 1, 0])
                .unwrap();
        }
        assert_eq!(
            xs.map(|x| tilt(&game, [x, 64, 8])),
            ["none", "unstable", "none", "full"]
        );
        let mut asked = heard.lock().unwrap().clone();
        asked.sort();
        let ask = |x, id, tilt: &str| (x, id, tilt.to_owned());
        assert_eq!(
            asked,
            [
                ask(0, 1, "unstable"),
                ask(2, 2, "unstable"),
                ask(4, 11, "full"),
                ask(6, 12, "full"),
            ]
        );
        // The refused leaves stay flat while the others go through their tilts.
        tick_blocks(&mut game, 10);
        assert_eq!(
            xs.map(|x| tilt(&game, [x, 64, 8])),
            ["none", "partial", "none", "full"]
        );
    });
}
