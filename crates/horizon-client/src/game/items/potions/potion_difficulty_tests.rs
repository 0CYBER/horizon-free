//! `indirectMagic(potion, owner)` on a player: the difficulty scales what a mob's potion does,
//! never a player's.
use super::*;
use crate::game::dragon::FightWho;
use crate::game::native_guest_turn_tests::with_guests;
use horizon_client::motion::PlayerMotion;
use horizon_world::food::Difficulty;

const AT: Vec3 = Vec3::new(3.0, 64.0, 5.0);
const WITCH: u32 = 70;
const GUEST: u32 = 12;

/// What `hurt` takes from a fresh, unarmored player standing at `AT`.
fn lost(g: &mut Game<'_>, who: FightWho, hurt: impl FnOnce(&mut Game<'_>)) -> f32 {
    g.as_fight_player(who, |g| {
        g.creative = false;
        let fresh = PlayerMotion::new(g.motion, AT).unwrap();
        g.player.as_mut().unwrap().health = fresh.health;
    });
    hurt(g);
    let mut left = None;
    g.as_fight_player(who, |g| {
        left = Some(g.player.as_ref().unwrap().health.health())
    });
    20.0 - left.expect("the player's turn ran")
}

/// A potion of Harming does 6 where it lands and 3 from its cloud. `Player.hurtServer` scales that
/// for a witch's: nothing in Peaceful, `min(d / 2 + 1, d)` on Easy, `d * 3 / 2` on Hard. A player's,
/// and one whose witch is gone (`getOwner` is null), hurt the same everywhere, and so does a
/// witch's tipped arrow: its effect hurts as plain `magic()`, which names nobody.
#[test]
#[ignore = "daily"]
fn only_a_mobs_harming_potion_scales_with_the_difficulty() {
    with_guests(|g| {
        g.player = Some(PlayerMotion::new(g.motion, AT).unwrap());
        // Loaded: nothing hurts a player whose client is still loading.
        let hub = &mut g.lan.as_mut().unwrap().hub;
        hub.update_guest(GUEST, |guest| {
            guest.loaded = true;
            guest.load_timeout = 0;
        })
        .unwrap();
        let kind = g.res.mob_types()["minecraft:witch"].clone();
        let far = Vec3::new(100.0, 64.0, 100.0);
        g.mobs.push(Mob::new(WITCH, kind, far, 0.0));
        let potion = ItemStack::new("minecraft:splash_potion", 1).with_potion("minecraft:harming");

        for (difficulty, splashed, clouded) in [
            (Difficulty::Peaceful, 0.0, 0.0),
            (Difficulty::Easy, 4.0, 2.5),
            (Difficulty::Normal, 6.0, 3.0),
            (Difficulty::Hard, 9.0, 4.5),
        ] {
            g.world.health_rules.difficulty = difficulty;
            for who in [FightWho::Host, FightWho::Guest(GUEST)] {
                for (owner, splashed, clouded) in [
                    (Who::Mob(WITCH), splashed, clouded),
                    (Who::Mob(WITCH + 1), 6.0, 3.0),
                    (Who::Player, 6.0, 3.0),
                ] {
                    let case = format!("{owner:?} on {who:?}, {difficulty:?}");
                    let splash = lost(g, who, |g| {
                        let thrower = g.potion_owner(Some(owner), None);
                        g.splash(&potion, AT, None, None, 3, &thrower, true, Vec3::ZERO);
                    });
                    assert_eq!(splash, splashed, "splash of {case}");
                    let cloud = lost(g, who, |g| {
                        g.cloud_affect(
                            Victim::Player(who),
                            &[("instant_damage", 1, 0)],
                            (&[], &[], 1.0),
                            AT.components(),
                            &Text::literal("cloud"),
                            (Some(owner), None),
                            None,
                        );
                    });
                    assert_eq!(cloud, clouded, "cloud of {case}");
                }
                let arrow = lost(g, who, |g| {
                    let mut arrow = Projectile::new(
                        ProjectileKind::Arrow {
                            base_damage: 2.0,
                            critical: false,
                            effect: Some(("instant_damage", 1)),
                        },
                        AT,
                        Some(Who::Mob(WITCH)),
                    );
                    arrow.velocity = Vec3::ZERO;
                    g.as_fight_player(who, |g| g.arrow_post_hurt_effects(&arrow, Who::Player));
                });
                assert_eq!(arrow, 6.0, "tipped arrow on {who:?}, {difficulty:?}");
            }
        }
    });
}
