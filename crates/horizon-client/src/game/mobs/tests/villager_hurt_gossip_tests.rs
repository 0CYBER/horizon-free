//! Per-hit hurt gossip through the production reputation tick: two guests
//! hit one villager in the same tick, and each hit must count against its
//! own attacker (`Villager.setLastHurtByMob`), not whoever hit last.
use super::*;
use horizon_client::mobs::{Damage, DamageKind};

#[test]
#[ignore = "daily"]
fn two_guests_hits_on_one_villager_gossip_against_each_guest() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.mobs.clear();
        let kind = game
            .res
            .mob_types()
            .get("minecraft:villager")
            .unwrap()
            .clone();
        game.mobs.push(Mob::new(
            100,
            kind,
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        ));
        let guest_a = horizon_client::lan::playerdata::uuid_ints(12);
        let guest_b = horizon_client::lan::playerdata::uuid_ints(13);
        let mut level = horizon_client::health::TestLevel::new(0);
        // Guest 12 hits, then guest 13 hits harder, all before the tick.
        for (conn, amount) in [(12, 1.0), (13, 3.0)] {
            let hit = game.mobs[0].damage(
                &mut level.level(),
                amount,
                Damage {
                    kind: DamageKind::PlayerAttack,
                    attacker: Some(Who::Player),
                    from: Some([1.5, 64.0, 0.5]),
                    attacker_species: None,
                    direct: true,
                    direct_on_fire: false,
                },
            );
            assert!(hit, "guest {conn}'s hit lands");
            game.as_guest(conn, |game| game.remember_mob_player_credit(100))
                .unwrap();
        }
        game.villager_reputation_tick();
        assert_eq!(
            game.villager_reputation_of(100, guest_a),
            -25,
            "guest 12's hit counts against guest 12"
        );
        assert_eq!(
            game.villager_reputation_of(100, guest_b),
            -25,
            "guest 13's hit counts against guest 13, not twice"
        );
        assert!(
            villager::ext(&game.mobs[0])
                .is_some_and(|e| e.pending_hurt_by.is_empty()),
            "the tick drains the queue"
        );
    });
}
