//! `MaceItem.knockback` for a smash on another player (#20682): the mobs around the victim are
//! pushed away and up, but not the victim, nor the pets the victim owns
//! (`knockbackPredicate`'s `animal.isOwnedBy(entity)`).
use super::PlayerTarget;
use crate::game::native_guest_turn_tests::with_guests;
use horizon_client::{
    items::ItemStack, lan::playerdata::uuid_ints, mobs::Mob, motion::PlayerMotion,
};
use horizon_core::geometry::Vec3;

const ATTACKER: u32 = 12;
const VICTIM: u32 = 13;

fn mob_at(game: &mut super::Game<'_>, kind: &str, id: u32, at: Vec3) {
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    game.mobs.push(Mob::new(id, kind, at, 0.0));
}

fn velocity(game: &super::Game<'_>, id: u32) -> Vec3 {
    game.mobs.iter().find(|m| m.id == id).unwrap().velocity
}

#[test]
#[ignore = "daily"]
fn a_smash_on_a_player_pushes_the_mobs_around_them_but_not_them_or_their_pets() {
    with_guests(|game| {
        let victim_at = Vec3::new(3.0, 64.0, 5.0);
        for (conn, at) in [(ATTACKER, Vec3::new(2.0, 66.0, 5.0)), (VICTIM, victim_at)] {
            let mut body = PlayerMotion::new(game.motion, at).unwrap();
            body.entity_id = conn as i32;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(conn, |g| {
                    g.motion = Some(Box::new(body));
                    g.load_timeout = 0;
                    g.loaded = true;
                    if conn == ATTACKER {
                        g.inventory[g.selected] = Some(ItemStack::new("minecraft:mace", 1));
                    }
                })
                .unwrap();
        }
        mob_at(game, "minecraft:zombie", 900, Vec3::new(5.0, 64.0, 5.0));
        mob_at(game, "minecraft:wolf", 901, Vec3::new(3.0, 64.0, 7.0));
        let pet = game.mobs.iter_mut().find(|m| m.id == 901).unwrap();
        pet.extra.tame = true;
        pet.extra.owner = Some(uuid_ints(u128::from(VICTIM)));
        let victim_before = game
            .as_guest(VICTIM, |g| g.player.as_ref().unwrap().velocity)
            .unwrap();

        let target = PlayerTarget {
            entity_id: VICTIM as i32,
            uuid: uuid_ints(u128::from(VICTIM)),
            position: victim_at,
            on_ground: true,
        };
        game.as_guest(ATTACKER, |g| {
            g.player.as_mut().unwrap().fall_distance = 6.0;
            g.weapon_hit_player(Some(target));
        })
        .unwrap();
        game.flush_smash_pushes();

        // Two blocks out after a heavy fall: (3.5 - 2) * 0.7 * 2 along +x, and 0.7 up.
        let zombie = velocity(game, 900);
        assert!(
            (zombie.x - 1.5 * f64::from(0.7f32) * 2.0).abs() < 1e-9,
            "{zombie:?}"
        );
        assert!((zombie.y - f64::from(0.7f32)).abs() < 1e-9, "{zombie:?}");
        assert_eq!(
            velocity(game, 901),
            Vec3::ZERO,
            "the victim's own pet is spared"
        );
        let victim_after = game
            .as_guest(VICTIM, |g| g.player.as_ref().unwrap().velocity)
            .unwrap();
        assert_eq!(victim_after, victim_before, "the victim is spared");
    });
}

/// `knockbackPredicate`'s team form of `isAlliedTo`: a mob on the attacker's
/// scoreboard team (by its UUID name) is spared a smash's knockback, a mob
/// on no team is pushed.
#[test]
#[ignore = "daily"]
fn a_smash_spares_mobs_on_the_attackers_team() {
    with_guests(|game| {
        let victim_at = Vec3::new(3.0, 64.0, 5.0);
        for (conn, at) in [(ATTACKER, Vec3::new(2.0, 66.0, 5.0)), (VICTIM, victim_at)] {
            let mut body = PlayerMotion::new(game.motion, at).unwrap();
            body.entity_id = conn as i32;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(conn, |g| {
                    g.motion = Some(Box::new(body));
                    g.load_timeout = 0;
                    g.loaded = true;
                    if conn == ATTACKER {
                        g.inventory[g.selected] = Some(ItemStack::new("minecraft:mace", 1));
                    }
                })
                .unwrap();
        }
        mob_at(game, "minecraft:zombie", 900, Vec3::new(5.0, 64.0, 5.0));
        mob_at(game, "minecraft:zombie", 901, Vec3::new(3.0, 64.0, 7.0));
        // The attacker is `guest12` in `with_guests`; mob 901 joins its team
        // under its UUID name, as `Entity.getScoreboardName` names a mob.
        game.score.board.add_team("red");
        assert!(game.score.board.add_to_team("guest12", "red"));
        let ally_uuid = [901, 0, 0, 1];
        game.persist.uuids.insert(901, ally_uuid);
        assert!(
            game.score
                .board
                .add_to_team(&horizon_client::save::uuid_text(ally_uuid), "red")
        );

        let target = PlayerTarget {
            entity_id: VICTIM as i32,
            uuid: uuid_ints(u128::from(VICTIM)),
            position: victim_at,
            on_ground: true,
        };
        game.as_guest(ATTACKER, |g| {
            assert_eq!(g.player_team().map(|t| t.name.as_str()), Some("red"));
            g.player.as_mut().unwrap().fall_distance = 6.0;
            g.weapon_hit_player(Some(target));
        })
        .unwrap();
        game.flush_smash_pushes();

        assert_eq!(
            velocity(game, 901),
            Vec3::ZERO,
            "a mob on the attacker's team is spared"
        );
        // Two blocks out after a heavy fall, as in the smash above.
        let pushed = velocity(game, 900);
        assert!(
            (pushed.x - 1.5 * f64::from(0.7f32) * 2.0).abs() < 1e-9,
            "{pushed:?}"
        );
        assert!((pushed.y - f64::from(0.7f32)).abs() < 1e-9, "{pushed:?}");
    });
}

/// The push of a smash on the other players moves the players it moved when every guest took its turn, and enters
/// only the guests whose box can be within its reach. A crowd along a line, the push centred in it, a heavy and a
/// plain fall, the attacker left out; against the loop over every guest.
#[test]
#[ignore = "daily"]
fn a_smash_push_enters_only_the_guests_in_reach_and_moves_the_players_the_full_loop_moves() {
    use super::{SmashPush, Spared};
    use crate::game::lan_actions::LOCAL_SWAPS;
    use crate::game::lan_mobs::view_tests::game_of;
    let names: Vec<(u32, String, f64)> = (2..42u32)
        .map(|conn| (conn, format!("G{conn}"), 2.5 + f64::from(conn % 28)))
        .collect();
    let list: Vec<(u32, &str, f64)> = names.iter().map(|(c, n, x)| (*c, n.as_str(), *x)).collect();
    let run = |full: bool, heavy: f64, attacker: Option<u32>| {
        let mut resources = None;
        let (mut game, _received) = game_of(&mut resources, &list);
        for _ in 0..3 {
            game.tick_lan_packets();
            game.tick_guests();
        }
        let push = SmashPush {
            center: Vec3::new(10.0, 100.0, 8.5),
            heavy,
            attacker,
            target: Spared::Nothing,
            team: None,
        };
        let swaps = LOCAL_SWAPS.get();
        if full {
            game.smash_push_players_full(&push);
        } else {
            game.smash_push_players(&push);
        }
        let entered = LOCAL_SWAPS.get() - swaps;
        let velocities: Vec<_> = (2..42u32)
            .map(|conn| {
                (
                    conn,
                    game.as_guest(conn, |g| g.player.as_ref().map(|p| p.velocity))
                        .flatten(),
                )
            })
            .collect();
        (velocities, entered)
    };
    for (heavy, attacker) in [(1.0, None), (2.0, None), (2.0, Some(11))] {
        let (full, full_entered) = run(true, heavy, attacker);
        let (area, area_entered) = run(false, heavy, attacker);
        assert_eq!(area, full, "heavy {heavy}, attacker {attacker:?}");
        assert!(
            full.iter().any(|(_, v)| v.is_some_and(|v| v.y > 0.1)),
            "the push moves somebody"
        );
        assert!(
            area_entered < full_entered && area_entered <= 26,
            "the area's loop entered {area_entered} guests, the full loop {full_entered}"
        );
    }
}
