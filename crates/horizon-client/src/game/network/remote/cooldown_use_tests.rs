//! A click on an entity with an item on cooldown: `Player.interactOn` passes on the server, and
//! `MultiPlayerGameMode.interact` passes on the client once it has sent Interact, so the item's
//! own use and the other hand follow.
use super::border_use_tests::{scene, sent};
use crate::game::Game;
use crate::game::native_entity_refs::tests::with_client_game;
use crate::game::native_guest_turn_tests::with_guests;
use horizon_client::{first_person::Hand, items::ItemStack, mobs::Mob};
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::play::Serverbound as S;
use std::sync::Arc;

/// Wheat on cooldown, or off it.
fn cool(game: &mut Game<'_>, cooling: bool) {
    game.cooldowns = Default::default();
    if cooling {
        game.cooldowns.add("minecraft:wheat".into(), 100);
    }
}

fn cow(game: &Game<'_>, id: u32, position: Vec3) -> Mob {
    let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
    let mut cow = Mob::new(id, kind, position, 0.0);
    cow.health = cow.attrs.max_health;
    cow
}

/// The use packets among `packets`, in the order sent: the packet, its hand and its entity.
fn clicks(packets: &[S]) -> Vec<(&'static str, i32, Option<i32>)> {
    let click = |p: &S| match p {
        S::Interact(p) => Some(("Interact", p.hand, Some(p.id))),
        S::UseItem(p) => Some(("UseItem", p.hand, None)),
        S::UseItemOn(p) => Some(("UseItemOn", p.hand, None)),
        _ => None,
    };
    packets.iter().filter_map(click).collect()
}

#[test]
#[ignore = "daily"]
fn a_guests_item_on_cooldown_feeds_no_cow() {
    with_guests(|game| {
        let gi = game.guest_index(12).unwrap();
        for cooling in [true, false] {
            game.mobs.clear();
            let cow = cow(game, 900, Vec3::new(4.5, 64.0, 5.0));
            game.mobs.push(cow);
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.guests.update(gi, |guest| {
                guest.inventory[0] = Some(ItemStack::new("minecraft:wheat", 2));
            });
            game.as_guest(12, |game| cool(game, cooling)).unwrap();
            let used = game.guest_interact(12, gi, 900, Hand::Main, [0.0; 3]);
            assert_eq!(used.unwrap(), !cooling, "cooling={cooling}");
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            let left = guest.inventory[0].as_ref().unwrap().count;
            assert_eq!(left, if cooling { 2 } else { 1 }, "cooling={cooling}");
        }
    });
}

/// A cow takes the wheat and a boat takes any hand. On cooldown the main hand passes at both, so
/// the click sends its UseItem and then the empty off hand's Interact.
#[test]
#[ignore = "daily"]
fn a_click_with_an_item_on_cooldown_goes_on_to_the_off_hand() {
    with_client_game(|game| {
        let (mut reader, _server) = scene(game);
        game.pitch = 40.0;
        let at = Vec3::new(0.5, 64.0, 2.0);
        for boat in [false, true] {
            game.mobs.clear();
            if boat {
                let oak = Arc::from("oak");
                game.boats
                    .push(crate::game::boats::Boat::new(43, oak, at, 0.0));
            } else {
                let cow = cow(game, 42, at);
                game.mobs.push(cow);
            }
            for cooling in [true, false] {
                game.crosshair.mob = crate::game::client_targeting::Pick::Live;
                game.forced_hit = None;
                game.crosshair.invalidate_block();
                game.inventory[game.selected] = Some(ItemStack::new("minecraft:wheat", 2));
                game.offhand = None;
                cool(game, cooling);
                game.remote_use(mod_api::InteractionAttempt::Press);
                let id = if boat { 43 } else { 42 };
                let mut expected = vec![("Interact", 0, Some(id))];
                if cooling {
                    expected.extend([("UseItem", 0, None), ("Interact", 1, Some(id))]);
                }
                assert_eq!(
                    clicks(&sent(&mut reader)),
                    expected,
                    "boat={boat} cooling={cooling}"
                );
            }
        }
    });
}

/// `Minecraft.startUseItem` on a sheep: a CONSUME of the main hand
/// (`Sheep.mobInteract`) ends the click, so the off hand gets no turn (#29790).
#[test]
#[ignore = "daily"]
fn a_click_that_the_sheep_takes_gives_the_off_hand_no_turn() {
    with_client_game(|game| {
        let (mut reader, _server) = scene(game);
        let kind = game.res.mob_types().get("minecraft:sheep").unwrap().clone();
        // (main hand, off hand, shorn, the click ends at the main hand)
        for (main, off, sheared, ends) in [
            ("red_dye", "blue_dye", false, true),
            ("red_dye", "wheat", false, true),
            ("shears", "wheat", true, true),
            ("red_dye", "wheat", true, false),
            ("stick", "wheat", false, false),
            ("stick", "blue_dye", false, false),
        ] {
            let mut sheep = Mob::new(42, kind.clone(), Vec3::new(0.5, 64.5, 2.5), 0.0);
            sheep.extra.color = 14;
            sheep.extra.sheared = sheared;
            game.mobs.clear();
            game.mobs.push(sheep);
            game.crosshair.mob = crate::game::client_targeting::Pick::Live;
            game.forced_hit = None;
            game.crosshair.invalidate_block();
            game.inventory[game.selected] = Some(ItemStack::new(&format!("minecraft:{main}"), 1));
            game.offhand = Some(ItemStack::new(&format!("minecraft:{off}"), 1));
            let swings = game.swings_started;
            game.remote_use(mod_api::InteractionAttempt::Press);
            let packets = sent(&mut reader);
            let clicks = clicks(&packets);
            if ends {
                assert_eq!(clicks, [("Interact", 0, Some(42))], "{main} + {off}");
                assert_eq!(game.swings_started, swings, "{main} + {off}");
            } else {
                assert!(
                    clicks.contains(&("Interact", 1, Some(42))),
                    "{main} + {off}: {clicks:?}"
                );
            }
        }
    });
}

/// `AbstractNautilus.mobInteract` on a client: food ends the click, and the hand
/// swings only when it ages a baby up, heals, or opens a tame adult's screen for a
/// player who sneaked at the last tick. The lead's holder unties it first, which swings.
#[test]
#[ignore = "daily"]
fn a_nautilus_that_only_consumes_its_food_does_not_swing_the_hand() {
    with_client_game(|game| {
        let (mut reader, _server) = scene(game);
        let kind = game.res.mob_types().get("minecraft:nautilus").unwrap();
        let kind = kind.clone();
        // (item, baby, locked, tame, health, sneaking, leashed, the hand swings)
        for (item, baby, locked, tame, health, sneaking, leashed, swings) in [
            ("cod", true, false, false, 15.0, false, false, true),
            ("cod", true, true, false, 15.0, false, false, false),
            ("cod", true, true, false, 5.0, false, false, false),
            (
                "golden_dandelion",
                true,
                true,
                false,
                15.0,
                false,
                false,
                true,
            ),
            ("pufferfish", false, false, false, 15.0, false, false, false),
            ("cod", false, false, true, 15.0, false, false, false),
            ("cod", false, false, true, 15.0, true, false, true),
            ("cod", false, false, true, 5.0, false, false, true),
            ("cod", false, false, true, 15.0, false, true, true),
            ("cod", true, true, false, 15.0, false, true, true),
            ("stick", false, false, true, 15.0, false, false, true),
        ] {
            let mut nautilus = Mob::new(42, kind.clone(), Vec3::new(0.5, 65.45, 2.5), 0.0);
            nautilus.extra.age = if baby { -24_000 } else { 0 };
            nautilus.extra.age_locked = locked;
            nautilus.extra.tame = tame;
            nautilus.health = health;
            nautilus.extra.leash = leashed.then_some(horizon_client::mobs::leash::Holder::Player);
            game.mobs.clear();
            game.mobs.push(nautilus);
            game.crosshair.mob = crate::game::client_targeting::Pick::Live;
            game.forced_hit = None;
            game.crosshair.invalidate_block();
            game.remote.as_mut().unwrap().last_input =
                if sneaking { super::SHIFT_INPUT } else { 0 };
            game.inventory[game.selected] = Some(ItemStack::new(&format!("minecraft:{item}"), 1));
            let asked = game.swings_asked;
            game.remote_use(mod_api::InteractionAttempt::Press);
            let case = format!(
                "{item} baby={baby} locked={locked} tame={tame} health={health} sneaking={sneaking} leashed={leashed}"
            );
            let packets = sent(&mut reader);
            assert_eq!(clicks(&packets), [("Interact", 0, Some(42))], "{case}");
            assert_eq!(game.swings_asked - asked, u32::from(swings), "{case}");
        }
    });
}

/// `Entity.interact` on a client's boat: a lead, or the player holding the boat's own lead, ends
/// the click even for a player who sneaks, so the off hand doesn't untie what the main hand tied.
#[test]
#[ignore = "daily"]
fn a_lead_on_a_boat_sneaked_at_gives_the_off_hand_no_turn() {
    use horizon_client::mobs::leash::Holder;
    let (main, item, off) = (
        ("Interact", 0, Some(43)),
        ("UseItem", 0, None),
        ("Interact", 1, Some(43)),
    );
    with_client_game(|game| {
        let (mut reader, _server) = scene(game);
        game.pitch = 40.0;
        let players = &mut game.remote.as_mut().unwrap().level_players;
        players.insert(77, 77);
        // (main hand, off hand, the lead's holder, the clicks sent, the hand swings)
        for (held, other, leash, expected, swings) in [
            ("lead", "", None, vec![main], false),
            (
                "lead",
                "",
                Some(Holder::Knot([3, 64, 3])),
                vec![main],
                false,
            ),
            (
                "lead",
                "",
                Some(Holder::Mob(77)),
                vec![main, item, off],
                false,
            ),
            ("", "", Some(Holder::Player), vec![main], true),
            (
                "shears",
                "",
                Some(Holder::Knot([3, 64, 3])),
                vec![main],
                true,
            ),
            ("", "lead", None, vec![main, off], false),
            ("stick", "", None, vec![main, item, off], false),
        ] {
            let at = Vec3::new(0.5, 64.0, 2.0);
            let mut boat = crate::game::boats::Boat::new(43, Arc::from("oak"), at, 0.0);
            boat.leash = leash;
            game.boats.clear();
            game.boats.push(boat);
            game.crosshair.mob = crate::game::client_targeting::Pick::Live;
            game.forced_hit = None;
            game.crosshair.invalidate_block();
            game.remote.as_mut().unwrap().last_input = super::SHIFT_INPUT;
            let stack =
                |id: &str| (!id.is_empty()).then(|| ItemStack::new(&format!("minecraft:{id}"), 1));
            game.inventory[game.selected] = stack(held);
            game.offhand = stack(other);
            let asked = game.swings_asked;
            game.remote_use(mod_api::InteractionAttempt::Press);
            let case = format!("{held} + {other} leash={leash:?}");
            assert_eq!(clicks(&sent(&mut reader)), expected, "{case}");
            assert_eq!(game.swings_asked - asked, u32::from(swings), "{case}");
        }
    });
}

/// `Entity.interact` on a client's mob: the player holding a cow's lead unties it with any item in
/// the hand, and that item is not used. Shears that cut a lead and a lead that ties end the click too.
#[test]
#[ignore = "daily"]
fn untying_a_mob_does_not_use_the_held_item() {
    use horizon_client::mobs::leash::Holder;
    let (main, item, off) = (
        ("Interact", 0, Some(42)),
        ("UseItem", 0, None),
        ("Interact", 1, Some(42)),
    );
    let knot = Some(Holder::Knot([3, 64, 3]));
    with_client_game(|game| {
        let (mut reader, _server) = scene(game);
        game.pitch = 40.0;
        let players = &mut game.remote.as_mut().unwrap().level_players;
        players.insert(77, 77);
        // (held item, the lead's holder, the clicks sent, the hand swings)
        for (held, leash, expected, swings) in [
            ("water_bucket", Some(Holder::Player), vec![main], true),
            ("ender_pearl", Some(Holder::Player), vec![main], true),
            ("wheat", Some(Holder::Player), vec![main], true),
            ("lead", Some(Holder::Player), vec![main], true),
            ("shears", knot, vec![main], true),
            ("lead", None, vec![main], false),
            ("lead", knot, vec![main], false),
            ("lead", Some(Holder::Mob(77)), vec![main, item, off], false),
            ("stick", knot, vec![main, item, off], false),
        ] {
            let mut cow = cow(game, 42, Vec3::new(0.5, 64.0, 2.0));
            cow.extra.leash = leash;
            game.mobs.clear();
            game.mobs.push(cow);
            game.crosshair.mob = crate::game::client_targeting::Pick::Live;
            game.forced_hit = None;
            game.crosshair.invalidate_block();
            game.inventory[game.selected] = Some(ItemStack::new(&format!("minecraft:{held}"), 1));
            game.offhand = None;
            let asked = game.swings_asked;
            game.remote_use(mod_api::InteractionAttempt::Press);
            let case = format!("{held} leash={leash:?}");
            assert_eq!(clicks(&sent(&mut reader)), expected, "{case}");
            assert_eq!(game.swings_asked - asked, u32::from(swings), "{case}");
        }
        // Shears also cut the lead of another mob that hangs on the clicked one.
        let mut other = cow(game, 44, Vec3::new(4.5, 64.0, 5.0));
        other.extra.leash = Some(Holder::Mob(42));
        game.mobs[0].extra.leash = None;
        game.mobs.push(other);
        game.crosshair.mob = crate::game::client_targeting::Pick::Live;
        game.forced_hit = None;
        game.crosshair.invalidate_block();
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:shears", 1));
        game.remote_use(mod_api::InteractionAttempt::Press);
        assert_eq!(clicks(&sent(&mut reader)), [main]);
    });
}

/// `Entity.interact` on a client's mannequin, which is no `Leashable`: a lead passes, so the off
/// hand gets its turn, and shears still cut the lead of a cow that hangs on the mannequin.
#[test]
#[ignore = "daily"]
fn a_lead_on_a_mannequin_goes_on_to_the_off_hand() {
    use horizon_client::mobs::leash::Holder;
    let main = ("Interact", 0, Some(42));
    let passed = vec![main, ("UseItem", 0, None), ("Interact", 1, Some(42))];
    with_client_game(|game| {
        let (mut reader, _server) = scene(game);
        game.pitch = 40.0;
        let kind = game.res.mob_types().get("minecraft:mannequin").unwrap();
        let mannequin = Mob::new(42, kind.clone(), Vec3::new(0.5, 64.0, 2.0), 0.0);
        let mut led = cow(game, 44, Vec3::new(4.5, 64.0, 5.0));
        led.extra.leash = Some(Holder::Mob(42));
        game.mobs.clear();
        game.mobs.push(mannequin);
        game.mobs.push(led);
        for (held, expected, swings) in [("lead", passed, 0), ("shears", vec![main], 1)] {
            game.crosshair.mob = crate::game::client_targeting::Pick::Live;
            game.forced_hit = None;
            game.crosshair.invalidate_block();
            game.inventory[game.selected] = Some(ItemStack::new(&format!("minecraft:{held}"), 1));
            let asked = game.swings_asked;
            game.remote_use(mod_api::InteractionAttempt::Press);
            assert_eq!(clicks(&sent(&mut reader)), expected, "{held}");
            assert_eq!(game.swings_asked - asked, swings, "{held}");
        }
    });
}

/// The player holding a foal's lead unties it with wheat in the hand: the foal is not fed, so the
/// client draws no growth particle.
#[test]
#[ignore = "daily"]
fn untying_a_foal_with_wheat_draws_no_growth_particle() {
    use horizon_client::mobs::leash::Holder;
    with_client_game(|game| {
        let (_reader, _server) = scene(game);
        game.pitch = 40.0;
        let kind = game.res.mob_types().get("minecraft:horse").unwrap().clone();
        for (leash, drawn) in [(None, 1), (Some(Holder::Player), 0)] {
            let mut foal = Mob::new(42, kind.clone(), Vec3::new(0.5, 64.0, 2.0), 0.0);
            foal.extra.age = -24_000;
            foal.extra.leash = leash;
            game.mobs.clear();
            game.mobs.push(foal);
            game.crosshair.mob = crate::game::client_targeting::Pick::Live;
            game.forced_hit = None;
            game.crosshair.invalidate_block();
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:wheat", 1));
            game.particles.requested = Some(Vec::new());
            game.remote_use(mod_api::InteractionAttempt::Press);
            let particles = game.particles.requested.take().unwrap();
            assert_eq!(particles.len(), drawn, "leash={leash:?}");
        }
    });
}

/// `Leashable.getLeashHolder` looks a delayed holder up again: a cow's lead that the server linked
/// before this client had the boat hangs on the boat, and shears on the boat cut it.
#[test]
#[ignore = "daily"]
fn shears_on_a_boat_see_a_lead_linked_before_the_boat_came() {
    use horizon_protocol::packets::play::{Clientbound, SetEntityLink};
    with_client_game(|game| {
        let (mut reader, _server) = scene(game);
        game.pitch = 40.0;
        let cow = cow(game, 42, Vec3::new(4.5, 64.0, 5.0));
        game.mobs.push(cow);
        let link = SetEntityLink {
            source: 42,
            dest: 43,
        };
        game.apply_packet_body(Clientbound::SetEntityLink(link))
            .unwrap();
        let at = [0.5, 64.0, 2.0];
        assert!(game.spawn_remote_object(43, "minecraft:oak_boat", at, (0.0, 0.0, 0.0), 0));
        game.crosshair.mob = crate::game::client_targeting::Pick::Live;
        game.forced_hit = None;
        game.crosshair.invalidate_block();
        game.remote.as_mut().unwrap().last_input = super::SHIFT_INPUT;
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:shears", 1));
        game.offhand = None;
        game.remote_use(mod_api::InteractionAttempt::Press);
        assert_eq!(clicks(&sent(&mut reader)), [("Interact", 0, Some(43))]);
    });
}

/// A mod that fails the main hand's click on an entity.
struct FailsMainHand;

#[mod_api::__subscriptions]
impl mod_api::Hooks for FailsMainHand {
    fn entity_interact(
        &self,
        _: mod_api::HostSide<'_>,
        event: &mut mod_api::EntityInteractEvent<'_>,
    ) -> Option<mod_api::InteractionResult> {
        (event.hand == Hand::Main).then_some(mod_api::InteractionResult::Fail)
    }
}

/// `entity_interact` answered `Fail` skips only that hand: the off hand still clicks a boat whose
/// own answer to the main hand would have ended the click.
#[test]
#[ignore = "daily"]
fn a_main_hand_click_on_a_boat_that_a_mod_fails_goes_on_to_the_off_hand() {
    use horizon_client::mobs::leash::Holder;
    let mods = vec![mod_api::ModEntry::new(
        "fails_main_hand",
        Box::new(FailsMainHand),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        with_client_game(|game| {
            let (mut reader, _server) = scene(game);
            game.pitch = 40.0;
            let at = Vec3::new(0.5, 64.0, 2.0);
            let mut boat = crate::game::boats::Boat::new(43, Arc::from("oak"), at, 0.0);
            boat.leash = Some(Holder::Knot([3, 64, 3]));
            game.boats.push(boat);
            game.crosshair.mob = crate::game::client_targeting::Pick::Live;
            game.forced_hit = None;
            game.crosshair.invalidate_block();
            game.remote.as_mut().unwrap().last_input = super::SHIFT_INPUT;
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:lead", 1));
            game.offhand = Some(ItemStack::new("minecraft:shears", 1));
            game.remote_use(mod_api::InteractionAttempt::Press);
            assert_eq!(
                clicks(&sent(&mut reader)),
                [
                    ("Interact", 0, Some(43)),
                    ("UseItem", 0, None),
                    ("Interact", 1, Some(43))
                ]
            );
        });
    });
}
