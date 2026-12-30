//! `client_crosshair`: what the clicks and the outline aim at when a mod answers.
#![cfg(test)]
use crate::game::{
    Game, native_entity_refs::tests::with_client_game, remote::tests::connect_menu_test,
};
use horizon_client::{chunk::Chunk, motion::PlayerMotion};
use horizon_core::geometry::Vec3;
use horizon_protocol::{
    connection::ConnReader,
    packets::play::{AddEntity, Clientbound as C, Serverbound as S},
};
use mod_api::{
    BlockHit, BlockPos, ClientCrosshairEvent, ClientHost, CrosshairTarget, Hooks, ModEntry,
};
use mod_platform::testing::with_mods;
use std::sync::{Arc, Mutex};

type Answer = Box<dyn Fn(&mut ClientCrosshairEvent<'_>) + Send>;
struct Aimer(Arc<Mutex<Answer>>);
#[mod_api::__subscriptions]
impl Hooks for Aimer {
    fn client_crosshair(&self, host: &mut dyn ClientHost, event: &mut ClientCrosshairEvent<'_>) {
        // A listener reads the game's own pick.
        if event.target.is_some() {
            assert_eq!(host.crosshair_target(), *event.target);
        }
        (self.0.lock().unwrap())(event);
    }
}

fn add(game: &mut Game<'_>, id: i32, kind: &str, position: [f64; 3]) {
    let kinds = &game.remote.as_ref().unwrap().builtin;
    let kinds = kinds.get("minecraft:entity_type").unwrap();
    game.handle_packet(C::AddEntity(AddEntity {
        id,
        uuid: id as u128,
        kind: kinds.id(kind).unwrap(),
        position,
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    }))
    .unwrap();
}

/// The block or the entity's id the crosshair is on, which every reader of the pick agrees on.
fn aimed(game: &Game<'_>) -> (Option<[i32; 3]>, Option<u32>) {
    let entity = game.crosshair_entity(true).map(|p| p.id as u32);
    assert_eq!(game.entity_targeted(), entity.is_some());
    assert_eq!(game.crosshair_entity(false).map(|p| p.id as u32), entity);
    let mob = game.mob_hit().filter(|(_, d, _)| game.before_block(*d));
    let of_mob = entity.filter(|id| game.mobs.iter().any(|m| m.id == *id));
    assert_eq!(mob.map(|(i, ..)| game.mobs[i].id), of_mob);
    let block = game.pick().filter(|_| entity.is_none()).map(|hit| hit.pos);
    match game.crosshair_target() {
        Some(CrosshairTarget::Block { pos, .. }) => {
            assert_eq!((block, entity), (Some([pos.x, pos.y, pos.z]), None));
        }
        Some(CrosshairTarget::Entity { entity: e, .. }) => assert_eq!(entity, Some(e.id())),
        _ => assert_eq!((block, entity), (None, None)),
    }
    (block, entity)
}

/// The blocks an attack click starts to dig, as the server reads its packets.
fn attacked(game: &mut Game<'_>, reader: &mut ConnReader) -> Vec<[i32; 3]> {
    game.hand_input.clicks.miss_time = 0;
    game.remote_start_attack();
    let wait = std::time::Duration::from_millis(200);
    reader.set_read_timeout(Some(wait)).unwrap();
    let mut starts = Vec::new();
    while let Ok((id, body)) = reader.recv() {
        if let Ok(S::PlayerAction(dig)) = S::decode(id, &body)
            && dig.action == 0
        {
            starts.push(dig.pos);
        }
    }
    starts
}

fn block(pos: [i32; 3], point: [f64; 3], face: [i32; 3]) -> Answer {
    Box::new(move |event| {
        // The state isn't read, so the one aimed at serves.
        let Some(CrosshairTarget::Block { pos: p, hit, .. }) = event.target else {
            panic!("a block under the crosshair");
        };
        *p = BlockPos::new(pos[0], pos[1], pos[2]);
        *hit = BlockHit::new(point, face, false);
    })
}

/// The eyes look east at a stone with a pig behind it; a second pig and a second stone stand to
/// the south, off the view.
#[test]
#[ignore = "daily"]
fn clicks_and_outline_follow_a_checked_answer() {
    let answer: Arc<Mutex<Answer>> = Arc::new(Mutex::new(Box::new(|_| {})));
    let mods = vec![ModEntry::new("aimer", Box::new(Aimer(answer.clone())))].into();
    with_mods(mods, || {
        with_client_game(|game| {
            let (mut reader, _writer) = connect_menu_test(game);
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            (remote.entity_id, remote.profile) = (7, 42);
            game.native_lifecycle
                .begin_open(mod_api::Authority::RemoteClient);
            game.title = None;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 1.0, 0.5)).unwrap());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let (near, side) = ([1, 2, 0], [0, 2, 3]);
            for [x, y, z] in [near, side, [9, 2, 0]] {
                game.world.set(x, y, z, stone).unwrap();
            }
            (game.yaw, game.pitch) = (-90.0, 0.0);
            add(game, 31, "minecraft:pig", [2.6, 2.0, 0.5]);
            add(game, 32, "minecraft:pig", [0.5, 2.0, 2.4]);
            let south = game.entity(32).unwrap();
            let ask = |game: &mut Game<'_>, new: Answer| {
                *answer.lock().unwrap() = new;
                game.pick_tick_targets();
                let tick = aimed(game);
                game.release_tick_targets();
                game.ask_crosshair();
                assert_eq!(aimed(game), tick, "a frame aims as the tick did");
                tick
            };

            let own = (Some(near), None);
            let keep: Answer = Box::new(|event| {
                assert_eq!(event.block, *event.target);
                assert!(
                    matches!(event.entity, Some(CrosshairTarget::Entity { entity, .. }) if entity.id() == 31)
                );
            });
            assert_eq!(ask(game, keep), own);
            attacked(game, &mut reader); // And what the connection sent before.
            // The pig through the stone, a pig off the view, nothing, and a stone off the view.
            assert_eq!(
                ask(game, Box::new(|e| *e.target = e.entity)),
                (None, Some(31))
            );
            let off_view = move |event: &mut ClientCrosshairEvent<'_>| {
                let mut target = event.entity;
                let Some(CrosshairTarget::Entity { entity, point }) = &mut target else {
                    panic!("the pig behind the stone");
                };
                (*entity, *point) = (south, [0.5, 2.5, 2.4]);
                *event.target = target;
            };
            assert_eq!(ask(game, Box::new(off_view)), (None, Some(32)));
            assert_eq!(ask(game, Box::new(|e| *e.target = None)), (None, None));
            assert!(attacked(game, &mut reader).is_empty());
            let at = [0.5, 2.5, 3.0];
            assert_eq!(ask(game, block(side, at, [0, 0, -1])), (Some(side), None));
            assert_eq!(game.pick().unwrap().face, [0, 0, -1]);
            assert_eq!(attacked(game, &mut reader), [side]);
            // Refused: out of reach, air, no face, a point off the block.
            for (pos, point, face) in [
                ([9, 2, 0], [9.0, 2.5, 0.5], [-1, 0, 0]),
                ([0, 3, 1], [0.5, 3.0, 1.0], [0, 0, -1]),
                (side, at, [0, 0, 0]),
                (side, [0.5, 2.5, 1.4], [0, 0, -1]),
            ] {
                assert_eq!(ask(game, block(pos, point, face)), own);
            }
            assert!(game.mobs.iter_mut().any(|m| {
                let pig = m.id == 32;
                if pig {
                    m.position = Vec3::new(0.5, 2.0, 8.5);
                }
                pig
            }));
            assert_eq!(ask(game, Box::new(off_view)), own, "a pig out of reach");

            // A pig past the entity reach hides the block behind it: the tick's pick is a miss,
            // which a mod can turn into that block.
            let air = game.world.block(0, 3, 1);
            game.world.set(1, 2, 0, air).unwrap();
            game.world.set(4, 2, 0, stone).unwrap();
            let pig = game.mobs.iter_mut().find(|m| m.id == 31).unwrap();
            pig.position = Vec3::new(4.0, 2.0, 0.5);
            *answer.lock().unwrap() = Box::new(|event| {
                assert_eq!(*event.target, None);
                assert!(matches!(event.block, Some(CrosshairTarget::Block { .. })));
                assert!(
                    matches!(event.entity, Some(CrosshairTarget::Entity { entity, .. }) if entity.id() == 31)
                );
            });
            game.pick_tick_targets();
            assert!(game.entity_targeted() && game.crosshair_entity(true).is_none());
            game.release_tick_targets();
            let behind = ask(game, Box::new(|e| *e.target = e.block));
            assert_eq!(behind, (Some([4, 2, 0]), None));

            // A crystal off the view; the pig in view stays a target of `client_attack_target`.
            let pig = game.mobs.iter_mut().find(|m| m.id == 31).unwrap();
            pig.position = Vec3::new(2.6, 2.0, 0.5);
            add(game, 33, "minecraft:end_crystal", [0.5, 2.0, 3.0]);
            let (pig, crystal) = (game.entity(31).unwrap(), game.entity(33).unwrap());
            let to_crystal: Answer = Box::new(move |event| {
                let mut target = event.entity;
                let Some(CrosshairTarget::Entity { entity, point }) = &mut target else {
                    panic!("the pig in view");
                };
                (*entity, *point) = (crystal, [0.5, 2.5, 2.0]);
                *event.target = target;
            });
            assert_eq!(ask(game, to_crystal), (None, Some(33)));
            assert!(game.dragon_hit().is_some(), "F3 reads the crystal too");
            assert!(game.targeting_entity_hit(pig).is_some());

            // An entity a mod targets waits while an answer holds, and is back after it.
            let mut targeting = mod_api::ClientTargeting::default();
            targeting.entity = Some(pig);
            assert!(game.set_targeting(targeting));
            assert_eq!(ask(game, Box::new(|e| *e.target = None)), (None, None));
            assert_eq!(ask(game, Box::new(|_| {})), (None, Some(31)));
            assert!(game.set_targeting(mod_api::ClientTargeting::default()));

            // A bucket looks along the view, not where the answer aims.
            let pig = game.mobs.iter_mut().find(|m| m.id == 31).unwrap();
            pig.position = Vec3::new(0.5, 2.0, 9.5);
            let ahead = Some([4, 2, 0]);
            assert_eq!(game.pick_fluid().map(|hit| hit.pos), ahead);
            assert_eq!(ask(game, block(side, at, [0, 0, -1])), (Some(side), None));
            assert_eq!(game.pick_fluid().map(|hit| hit.pos), ahead);

            // With a spear, whose reach asks for mobs alone, a boat before the wall is still
            // what the click hits.
            game.selected = 0;
            game.inventory[0] = Some(horizon_client::items::ItemStack::new(
                "minecraft:iron_spear",
                1,
            ));
            assert!(game.active_attack_range().is_some());
            assert_eq!(ask(game, Box::new(|_| {})), (ahead, None));
            add(game, 34, "minecraft:oak_boat", [3.0, 2.3, 0.5]);
            let boat: Answer = Box::new(|event| {
                assert!(
                    matches!(event.target, Some(CrosshairTarget::Entity { entity, .. }) if entity.id() == 34)
                );
            });
            assert_eq!(ask(game, boat), (None, Some(34)));
        });
    });
}
