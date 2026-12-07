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
