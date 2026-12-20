use super::*;
use crate::game::native_entity_refs::tests::with_game;
use crate::game::native_item_places::tests::{guest, open_to_lan};
use horizon_client::{
    chunk::Chunk,
    lan::{Out, PlayerSender},
};
use std::sync::{Arc, mpsc};

/// 26.4 ticks every entity (`EntityTickList.forEach`) before
/// `ChunkMap.sendEntityChanges`: a mob's hit lands after the guest's own
/// tick in that order has already run, so the SetEntityMotion packet carries
/// the knockback velocity as the hit left it, not the value this tick's
/// travel decays it to (ground friction and gravity would give about
/// (-0.2184, 0.2752) here).
#[test]
#[ignore = "daily"]
fn a_mob_hit_velocity_goes_out_before_the_guests_travel() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            open_to_lan(game);
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(0, 0));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(1, 63, 1, stone).unwrap();
            let mut landing = guest(1);
            landing.position = [1.5, 64.0, 1.5];
            landing.loaded = true;
            landing.on_ground = true;
            let mut motion = PlayerMotion::new(game.motion, Vec3::new(1.5, 64.0, 1.5)).unwrap();
            motion.velocity = Vec3::new(-0.4, 0.3608, 0.0);
            motion.health.sync_velocity = true;
            landing.motion = Some(Box::new(motion));
            let (tx, own) = mpsc::channel();
            landing.sender = PlayerSender::new(tx, Arc::default());
            game.lan.as_mut().unwrap().hub.guests.push(landing);
            game.guest_server_tick(1);
            let velocities: Vec<[f64; 3]> = own
                .try_iter()
                .flat_map(|out| match out {
                    Out::Packet(b) => vec![b],
                    Out::Packets(b) => b,
                    _ => vec![],
                })
                .filter_map(|body| {
                    let mut r = horizon_protocol::buf::Reader::new(&body);
                    let id = r.varint().unwrap();
                    match C::decode(id, r.rest()).unwrap() {
                        C::SetEntityMotion(s) => Some(s.velocity),
                        _ => None,
                    }
                })
                .collect();
            assert_eq!(velocities.len(), 1, "one motion packet: {velocities:?}");
            let [x, y, z] = velocities[0];
            assert!(
                (x + 0.4).abs() < 0.001 && (y - 0.3608).abs() < 0.001 && z.abs() < 0.001,
                "the hit's velocity, not decayed by travel: {velocities:?}"
            );
        })
    });
}
