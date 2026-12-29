//! `VehicleEntity.hurtServer` on a minecart: the `ENTITY_DAMAGE` game event it
//! posts, the `CustomName` `destroy` puts on the drop, and
//! `chestVehicleDestroyed`'s angry piglins. Prepared resources only.
use super::super::{CartKind, Minecart};
use super::CartHit;
use crate::game::Game;
use crate::game::game_tests::tests::server_game;
use horizon_client::mobs::{Species, Who};
use horizon_core::geometry::Vec3;

/// A server game with a player at `(8.5, 64, 8.5)`, as a window's player is
/// there for the piglins that look at it.
fn game_with_player(resources: &mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'_> {
    let mut game = server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap(),
    );
    game
}

fn start_events() {
    crate::game::sculk::TEST_POSTED_EVENTS.with(|e| *e.borrow_mut() = Some(Vec::new()));
}

fn take_events() -> Vec<(&'static str, [f64; 3], Option<Who>)> {
    crate::game::sculk::TEST_POSTED_EVENTS
        .with(|e| std::mem::take(e.borrow_mut().as_mut().unwrap()))
}

fn stop_events() {
    crate::game::sculk::TEST_POSTED_EVENTS.with(|e| *e.borrow_mut() = None);
}

/// `VehicleEntity.hurtServer`: the hit shakes the cart, adds `damage * 10`,
/// and posts one `ENTITY_DAMAGE` at the cart, attributed to
/// `source.getEntity()`; a creative hit posts it too, and discards the cart.
#[test]
#[ignore = "daily"]
fn a_hit_posts_one_entity_damage_from_its_causing_entity() {
    let mut resources = None;
    let mut game = game_with_player(&mut resources);
    let at = Vec3::new(8.5, 64.0, 8.5);
    game.carts.push(Minecart::new(1, CartKind::Rideable, at));
    start_events();
    assert!(game.hurt_cart_result(0, 1.0, false, false, CartHit::player()));
    assert_eq!(
        take_events(),
        vec![(
            "minecraft:entity_damage",
            [8.5, 64.0, 8.5],
            Some(Who::Player)
        )],
        "one event, at the cart, from the player whose hit it was"
    );
    assert_eq!((game.carts[0].hurt_time, game.carts[0].damage), (10, 10.0));
    // An arrow's hit is the shooter's (`AbstractArrow.getOwner`), here a mob.
    game.carts.push(Minecart::new(2, CartKind::Rideable, at));
    assert!(game.hurt_cart_result(
        1,
        1.0,
        false,
        false,
        CartHit::projectile(Some(Who::Mob(7)), None)
    ));
    assert_eq!(
        take_events(),
        vec![(
            "minecraft:entity_damage",
            [8.5, 64.0, 8.5],
            Some(Who::Mob(7))
        )],
        "an arrow attributes the hit to its owner"
    );
    // A creative hit breaks the cart at once, and is heard the same way.
    assert!(game.hurt_cart_result(0, 0.0, true, false, CartHit::player()));
    assert!(game.carts.iter().all(|c| c.id != 1));
    assert_eq!(take_events().len(), 1, "a creative hit posts it too");
    stop_events();
}

/// `VehicleEntity.destroy`: the drop is the cart's item, carrying the
/// vehicle's `CustomName` (`DataComponents.CUSTOM_NAME`).
#[test]
#[ignore = "daily"]
fn a_broken_cart_drops_its_item_under_its_name() {
    let mut resources = None;
    let mut game = game_with_player(&mut resources);
    assert!(game.run_command(r#"summon minecart 8.5 64 8.5 {CustomName:"Boat"}"#));
    assert_eq!(game.carts.len(), 1);
    assert_eq!(game.carts[0].kind, CartKind::Rideable);
    assert!(game.hurt_cart_result(0, 100.0, false, false, CartHit::default()));
    assert!(game.carts.is_empty(), "the cart is broken");
    assert_eq!(game.dropped.len(), 1, "the cart item alone");
    let stack = &game.dropped[0].stack;
    assert_eq!(&*stack.item, "minecraft:minecart");
    assert_eq!(
        stack.custom_name().as_deref(),
        Some("Boat"),
        "the drop is named as the cart was"
    );
}

/// The piglin calm again, before the next case.
fn calm(game: &mut Game<'_>, piglin: usize) {
    let m = &mut game.mobs[piglin];
    m.extra.anger = 0;
    m.ai.target = None;
    m.extra.piglin.guarded_angry_at = None;
}

/// `chestVehicleDestroyed`: a player's own hit that breaks a chest cart, with
/// `entity_drops` on, angers the piglins that see the player; a creative hit
/// only discards the cart, so they stay calm.
#[test]
#[ignore = "daily"]
fn a_chest_cart_broken_by_a_player_angers_the_piglins_that_see_them() {
    let mut resources = None;
    let mut game = game_with_player(&mut resources);
    assert!(game.run_command("summon piglin 8.5 64 12.5 {NoAI:1b,PersistenceRequired:1b}"));
    let piglin = game
        .mobs
        .iter()
        .position(|m| m.species() == Species::Piglin)
        .expect("the summoned piglin");
    assert!(
        game.ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS)
    );
    let at = Vec3::new(8.5, 64.0, 8.5);
    game.carts.push(Minecart::new(901, CartKind::Chest, at));
    game.carts.push(Minecart::new(902, CartKind::Chest, at));
    // A creative hit discards the cart: nothing drops, no one is angered.
    assert!(game.hurt_cart_result(0, 0.0, true, false, CartHit::player()));
    assert!(game.dropped.is_empty());
    assert!(
        game.mobs[piglin].extra.piglin.guarded_angry_at.is_none(),
        "a creative hit angers no piglin"
    );
    // `/damage ... by @p`: the player is the hit's direct entity, too.
    assert!(
        game.run_command(
            "damage @e[type=chest_minecart,limit=1] 100 minecraft:player_attack by @p"
        )
    );
    assert!(game.carts.is_empty(), "the damage command broke the cart");
    assert!(
        game.mobs[piglin].extra.piglin.guarded_angry_at.is_some(),
        "by @p angers the piglins that see the player"
    );
    calm(&mut game, piglin);
    // A player's own hit that breaks it does.
    game.carts.push(Minecart::new(903, CartKind::Chest, at));
    assert!(game.hurt_cart_result(0, 100.0, false, false, CartHit::player()));
    assert!(game.carts.is_empty());
    let m = &game.mobs[piglin];
    assert!(
        m.extra.piglin.guarded_angry_at.is_some(),
        "the piglin saw it"
    );
    assert_eq!(m.extra.anger, 600, "PiglinAi.setAngerTarget's 600 ticks");
    assert_eq!(m.ai.target, Some(Who::Player));
}
/// #11334: a TNT cart primed by the player's fire hit records the player as
/// its ignition (`MinecartTNT.ignitionSource`), and its blast hurts as
/// `player_explosion` from them instead of ownerless.
#[test]
#[ignore = "daily"]
fn a_tnt_cart_primed_by_the_player_blasts_as_theirs() {
    let mut resources = None;
    let mut game = game_with_player(&mut resources);
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
    game.creative = false;
    game.ui.difficulty = 2;
    let at = Vec3::new(8.5, 64.0, 8.5);
    game.carts.push(Minecart::new(1, CartKind::Tnt, at));
    assert!(game.hurt_cart_result(0, 100.0, false, true, CartHit::player()));
    let cart = &game.carts[0];
    assert!(cart.fuse >= 0, "the fire hit primed the cart");
    let ignition = cart
        .ignition
        .as_ref()
        .expect("the priming hit is the ignition");
    assert!(ignition.who == Who::Player && ignition.guest.is_none());
    assert_eq!(ignition.entity, game.own_entity_id() as u32);
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(10.5, 64.0, 8.5)).unwrap(),
    );
    let own = game.own_entity_id() as u32;
    let mut cart = game.carts[0].clone();
    let igniter = cart.ignition.clone();
    assert!(game.explode_cart(&mut cart, 0.0, igniter));
    let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
    game.record_combat(&events);
    assert_eq!(
        game.combat
            .last_blow()
            .map(|(kind, id)| (kind.to_owned(), id)),
        Some(("minecraft:player_explosion".to_owned(), own))
    );
}

/// `MinecartTNT.destroy` chooses a short fuse with two nextInt(20) calls.
/// The first two nextLongs of Entity.random already made the UUID, even
/// when Entity.load replaced it with a saved one.
#[test]
#[ignore = "daily"]
fn a_tnt_carts_fuse_follows_its_constructor_uuid_draws() {
    use horizon_client::{entity_nbt, lan::playerdata::uuid_ints, random_source::repeat_seeds};

    let mut resources = None;
    let mut game = game_with_player(&mut resources);
    let keys = [(0, 0)].into_iter().collect();
    let ignite = |game: &mut Game<'_>| {
        assert!(game.hurt_cart_result(0, 100.0, false, true, CartHit::default()));
        game.carts[0].fuse
    };
    // 26.4.1 LegacyRandomSource with the clock omitted. Mth.createInsecureUUID
    // produces this UUID from the first stream, then nextInt(20) gives 6, 9, 6, 15.
    let generated = uuid_ints(0xe96869c4_48d34f4e_9f51a938_3a58c3da);
    for (suffix, expected, transfer) in [
        (" {UUID:[I;0,0,0,2]}", [0, 0, 0, 2], true),
        ("", generated, false),
    ] {
        let command = format!("summon minecraft:tnt_minecart 8.5 64 8.5{suffix}");
        assert!(repeat_seeds(0, || game.run_command(&command)));
        let id = game.carts[0].id;
        let (_, saved) = game.save_cart(0, &keys).unwrap();
        assert_eq!(entity_nbt::uuid(&saved), Some(expected));
        assert_eq!(ignite(&mut game), 15);

        // Reading the old data into the same object unprimes the cart but
        // does not rewind its random. A second hit uses the next two rolls.
        game.carts.update(0, |cart| cart.load(&saved).unwrap());
        assert_eq!(ignite(&mut game), 21);

        // Loading from disk and teleporting across dimensions both construct
        // another object. With uniquifier 8682522807148014 it rolls 15, 5.
        let state = transfer.then(|| game.take_transferred_entity_state(id));
        game.carts.remove(0);
        game.forget_entity(id);
        let id = repeat_seeds(1, || {
            game.load_cart_transferred(saved, Some(expected), "minecraft:tnt_minecart", state)
        })
        .unwrap();
        assert_eq!(game.uuid_for(id), expected);
        assert_eq!(ignite(&mut game), 20);
        game.carts.remove(0);
        game.forget_entity(id);
    }
}
