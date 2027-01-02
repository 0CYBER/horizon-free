//! `LivingEntity.dealDefaultKnockback` of `indirectMagic(potion, owner)`: a harming potion and its
//! cloud push what they hurt 0.4 away from themselves.
use super::*;
use crate::game::dragon::FightWho;
use crate::game::native_guest_turn_tests::with_guests;
use horizon_client::motion::PlayerMotion;
use horizon_world::food::Difficulty;

const AT: Vec3 = Vec3::new(3.0, 64.0, 5.0);
const WITCH: u32 = 70;
const COW: u32 = 71;
const GUEST: u32 = 12;
const KNOCKBACK: f64 = 0.4_f32 as f64;
const STILL: (bool, Vec3, bool) = (false, Vec3::ZERO, false);

/// Makes the player fresh and still at `AT`, on the ground or in the air.
fn ready(g: &mut Game<'_>, who: FightWho, ground: bool) {
    if let FightWho::Guest(conn) = who {
        // A guest stands where its client last said so.
        let hub = &mut g.lan.as_mut().unwrap().hub;
        hub.update_guest(conn, |guest| guest.on_ground = ground)
            .unwrap();
    }
    g.as_fight_player(who, |g| {
        g.creative = false;
        let fresh = PlayerMotion::new(g.motion, AT).unwrap();
        let p = g.player.as_mut().unwrap();
        p.health = fresh.health;
        p.position = AT;
        p.velocity = Vec3::ZERO;
        p.ground.on_ground = ground;
    });
}
/// Whether the player was hurt, the velocity they have, and whether they are sent it.
fn left(g: &mut Game<'_>, who: FightWho) -> (bool, Vec3, bool) {
    let mut left = None;
    g.as_fight_player(who, |g| {
        let p = g.player.as_ref().unwrap();
        let hurt = p.health.health() < 20.0;
        left = Some((hurt, p.velocity, p.health.sync_velocity));
    });
    left.expect("the player's turn ran")
}
/// `potion` of `owner` bursts a block west of `AT`.
fn splash(g: &mut Game<'_>, potion: &str, owner: Option<Who>) {
    let thrower = g.potion_owner(owner, None);
    let stack = ItemStack::new("minecraft:splash_potion", 1).with_potion(potion);
    let west = Vec3::new(AT.x - 1.0, AT.y, AT.z);
    g.splash(&stack, west, None, None, 3, &thrower, true, Vec3::ZERO);
}
/// `effect` of `owner`'s cloud, its middle a block south of `AT`.
fn cloud(g: &mut Game<'_>, who: FightWho, effect: &'static str, owner: Option<Who>) {
    g.cloud_affect(
        Victim::Player(who),
        &[(effect, 100, 0)],
        (&[], &[], 1.0),
        [AT.x, AT.y, AT.z + 1.0],
        &Text::literal("cloud"),
        (owner, None),
        None,
    );
}

#[test]
#[ignore = "daily"]
fn a_harming_potion_and_its_cloud_knock_players_back() {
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
        let east = (true, Vec3::new(KNOCKBACK, 0.0, 0.0), true);
        let north = (true, Vec3::new(0.0, 0.0, -KNOCKBACK), true);
        let harming = "minecraft:harming";
        for who in [FightWho::Host, FightWho::Guest(GUEST)] {
            g.world.health_rules.difficulty = Difficulty::Normal;
            for owner in [Some(Who::Mob(WITCH)), Some(Who::Player), None] {
                ready(g, who, false);
                splash(g, harming, owner);
                assert_eq!(left(g, who), east, "splash of {owner:?} on {who:?}");
                // The same again in the damage cooldown is refused.
                splash(g, harming, owner);
                assert_eq!(left(g, who), east, "refused splash on {who:?}");

                ready(g, who, false);
                cloud(g, who, "instant_damage", owner);
                assert_eq!(left(g, who), north, "cloud of {owner:?} on {who:?}");
            }
            // From the ground it lifts them too, to 0.4 at most.
            ready(g, who, true);
            splash(g, harming, None);
            let lifted = (true, Vec3::new(KNOCKBACK, 0.4, 0.0), true);
            assert_eq!(left(g, who), lifted, "{who:?} on the ground");

            // What does not harm does not push.
            for potion in ["minecraft:healing", "minecraft:swiftness"] {
                ready(g, who, false);
                splash(g, potion, None);
                assert_eq!(left(g, who), STILL, "{potion} on {who:?}");
            }
            for effect in ["instant_health", "speed"] {
                ready(g, who, false);
                cloud(g, who, effect, None);
                assert_eq!(left(g, who), STILL, "cloud of {effect} on {who:?}");
            }
            // In Peaceful a witch's does no harm, a player's still does.
            g.world.health_rules.difficulty = Difficulty::Peaceful;
            ready(g, who, false);
            splash(g, harming, Some(Who::Mob(WITCH)));
            cloud(g, who, "instant_damage", Some(Who::Mob(WITCH)));
            assert_eq!(left(g, who), STILL, "a witch's on {who:?} in Peaceful");
            splash(g, harming, Some(Who::Player));
            assert_eq!(left(g, who), east, "a player's on {who:?} in Peaceful");
        }

        // Mobs take the same push.
        let kind = g.res.mob_types()["minecraft:cow"].clone();
        g.mobs.push(Mob::new(COW, kind, AT, 0.0));
        splash(g, harming, None);
        let cow = g.mobs.iter().find(|m| m.id == COW).unwrap();
        assert_eq!((cow.velocity.x, cow.velocity.z), (KNOCKBACK, 0.0));
    });
}
