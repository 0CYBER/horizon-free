//! The guests' boxes a projectile pass gathers at the first projectile that asks for them give the
//! hits that gathering them before the loop gave. Needs prepared resources (`HORIZON_TEST_RESOURCES`),
//! like the other guest turn tests.
use crate::game::lan_mobs::view_tests::{cmd, game_of};
use crate::game::lan_mobs::{EAGER_PROJECTILE_GUESTS, PROJECTILE_GUESTS_GATHERED};
use std::fmt::Write as _;

/// An arrow that sticks in the ground away from everyone (once stuck it asks for no box, and nothing
/// is gathered), then arrows falling onto two of the three guests. Tick by tick the same guests and the
/// same projectiles; the guests' boxes are gathered on few of the ticks.
#[test]
#[ignore = "daily"]
fn guest_boxes_gathered_when_a_projectile_asks_hit_as_those_gathered_before_the_loop() {
    use horizon_core::random::{LegacyRandom, LevelRandom};
    const THREE: [(u32, &str, f64); 3] = [(2, "A", 4.5), (3, "B", 8.5), (4, "C", 12.5)];
    const TICKS: usize = 80;
    let run = |eager: bool| -> (Vec<String>, Vec<bool>, u32) {
        EAGER_PROJECTILE_GUESTS.set(eager);
        let before = PROJECTILE_GUESTS_GATHERED.get();
        let mut resources = None;
        let (mut game, received) = game_of(&mut resources, &THREE);
        // The receivers would be dropped: a closed connection is no guest of the turns.
        std::mem::forget(received);
        game.tick_guests();
        game.world.random = LevelRandom::for_level(LegacyRandom::new(12345));
        game.next_entity = 100;
        let mut seen = Vec::new();
        for t in 0..TICKS {
            match t {
                0 => cmd(
                    &mut game,
                    "summon minecraft:arrow 24.5 101.0 3.5 {Motion:[0.0d,-1.0d,0.0d]}",
                ),
                30 => cmd(
                    &mut game,
                    "summon minecraft:arrow 8.5 104.0 8.5 {Motion:[0.0d,-2.0d,0.0d],damage:4.0d}",
                ),
                50 => cmd(
                    &mut game,
                    "summon minecraft:arrow 12.5 104.0 8.5 {Motion:[0.0d,-2.0d,0.0d],damage:4.0d}",
                ),
                _ => {}
            }
            let _ = game.tick_projectiles();
            game.tick_guests();
            let mut line = String::new();
            for g in game.lan.as_ref().unwrap().hub.guests.iter() {
                let _ = write!(
                    line,
                    "[{} hp {:08x} at {:?}] ",
                    g.conn,
                    g.health.to_bits(),
                    g.position.map(f64::to_bits)
                );
            }
            for p in game.creatures.projectiles.iter() {
                let (at, v) = (p.position, p.velocity);
                let _ = write!(
                    line,
                    "<{} {:?} {:?}> ",
                    p.id,
                    [at.x, at.y, at.z].map(f64::to_bits),
                    [v.x, v.y, v.z].map(f64::to_bits)
                );
            }
            seen.push(line);
        }
        let hurt = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .map(|g| g.health < 20.0)
            .collect();
        EAGER_PROJECTILE_GUESTS.set(false);
        (seen, hurt, PROJECTILE_GUESTS_GATHERED.get() - before)
    };
    let (eager, eager_hurt, eager_gathered) = run(true);
    let (lazy, lazy_hurt, gathered) = run(false);
    for (t, (a, b)) in eager.iter().zip(&lazy).enumerate() {
        assert_eq!(
            a, b,
            "tick {t}: gathered before the loop (left) against when asked (right)"
        );
    }
    assert_eq!(
        eager_hurt,
        [false, true, true],
        "the falling arrows hit B and C"
    );
    assert_eq!(lazy_hurt, eager_hurt);
    assert!(
        eager_gathered as usize > TICKS / 2,
        "gathered before every pass: {eager_gathered}"
    );
    assert!(
        gathered > 0 && (gathered as usize) < TICKS / 2,
        "gathered when asked: {gathered} of {TICKS} ticks"
    );
}
