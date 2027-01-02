//! `MinecartTNT`'s click and fuse: vanilla has no `interact` override, so
//! flint and steel leaves the cart alone (`Entity.interact` passes), and
//! `primeFuse` plays `entity.tnt.primed` on the blocks source only when the
//! cart is not silent.
use super::super::*;
use super::{CartHit, CartKind, Minecart};
use crate::game::game_tests::tests::server_game;
use horizon_client::items::ItemStack;

/// A server's game on the prepared resources, or None when they are absent
/// (CI has none: the tests then skip quietly).
fn server(resources: &mut Option<std::sync::Arc<crate::game::Resources>>) -> Option<Game<'_>> {
    std::env::var_os("HORIZON_TEST_RESOURCES")?;
    Some(server_game(resources))
}

/// A lone TNT cart at (0.5, 64, 0.5); a silent one keeps `Silent:1b` where
/// `Entity.saveWithoutId` does.
fn tnt_cart(game: &mut Game<'_>, id: u32, silent: bool) {
    game.carts.clear();
    game.carts
        .push(Minecart::new(id, CartKind::Tnt, Vec3::new(0.5, 64.0, 0.5)));
    game.persist.raw.remove(&id);
    game.level_outbox.entity_events.clear();
    if silent {
        let (tag, _) = horizon_core::nbt::parse_snbt("{Silent:1b}").unwrap();
        game.persist.raw.insert(id, tag);
    }
}

#[test]
fn flint_and_steel_passes_on_a_tnt_cart_without_lighting_it() {
    let mut resources = None;
    let Some(mut game) = server(&mut resources) else {
        return;
    };
    tnt_cart(&mut game, 42, false);
    game.inventory[game.selected] = Some(ItemStack::new("minecraft:flint_and_steel", 1));
    game.audio.capture = Some(Vec::new());
    let used = game.interact_cart(Some(InteractTarget {
        id: 42,
        location: [0.0, 0.0, 0.0],
    }));
    assert!(!used, "Entity.interact passes to the held item");
    assert_eq!(game.carts[0].fuse, -1, "flint and steel lit the cart");
    let sounds = game.audio.capture.take().unwrap();
    assert!(sounds.is_empty(), "{sounds:?}");
}

#[test]
fn a_silent_tnt_cart_primes_without_its_sound() {
    let mut resources = None;
    let Some(mut game) = server(&mut resources) else {
        return;
    };
    // Silent: the fuse is lit, the entity event goes out, no sound is played.
    tnt_cart(&mut game, 42, true);
    game.audio.capture = Some(Vec::new());
    let mut silent = game.carts[0].clone();
    game.activate_cart(&mut silent, true);
    assert_eq!(silent.fuse, 80, "a silent cart still primes");
    assert!(
        game.queued_entity_packets()
            .iter()
            .any(|(id, event)| *id == 42 && *event == 70),
        "a silent cart still broadcasts EntityEvent.TNT_PRIME: {:?}",
        game.level_outbox.entity_events
    );
    let sounds = game.audio.capture.take().unwrap();
    assert!(sounds.is_empty(), "a silent cart hissed: {sounds:?}");

    // Not silent: exactly one `entity.tnt.primed` at the cart, on the blocks
    // source (`SoundSource.BLOCKS` ordinal 4), volume and pitch 1.
    tnt_cart(&mut game, 43, false);
    game.audio.capture = Some(Vec::new());
    let mut normal = game.carts[0].clone();
    game.activate_cart(&mut normal, true);
    assert_eq!(normal.fuse, 80);
    let sounds = game.audio.capture.take().unwrap();
    assert_eq!(sounds.len(), 1, "{sounds:?}");
    let sound = &sounds[0];
    assert_eq!(sound.event, "minecraft:entity.tnt.primed");
    assert_eq!(sound.position, [0.5, 64.0, 0.5]);
    assert_eq!(sound.volume, 1.0);
    assert_eq!(sound.pitch, 1.0);
    assert_eq!(sound.source, 4, "SoundSource.BLOCKS");
}

/// A fresh victim player at (8.5, 64, 8.5) for a blast case, and the blow it
/// took from its last explosion.
fn victim(game: &mut Game<'_>) {
    game.combat = Default::default();
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap(),
    );
}

fn last_blow(game: &mut Game<'_>) -> (String, u32) {
    let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
    game.record_combat(&events);
    let (kind, id) = game.combat.last_blow().expect("the blast hit the player");
    (kind.to_owned(), id)
}

/// `MinecartTNT.primeFuse` records `explosion(this, source.getEntity())` as
/// the cart's ignition when a hit lights it, and the blast that cart later
/// makes (fuse out here) lands as that player's `player_explosion`. A cart
/// an activator rail primes carries none and blasts ownerless, a burning
/// arrow sets its cart off with the shooter's explosion at once, and an
/// ownerless arrow is its own causing entity, at the hit and at a
/// destroying prime alike.
#[test]
fn a_tnt_cart_blasts_as_whoever_lit_it() {
    use horizon_client::mobs::Who;
    let mut resources = None;
    let Some(mut game) = server(&mut resources) else {
        return;
    };
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
    game.set_allow_commands(true);
    // Lit by the player's own fire hit (`MinecartTNT.destroy` primes with the
    // hit's source): the player is the blast's causing entity.
    victim(&mut game);
    let player_id = game.player.as_ref().unwrap().entity_id as u32;
    game.carts.clear();
    game.carts
        .push(Minecart::new(42, CartKind::Tnt, Vec3::new(9.5, 64.0, 8.5)));
    assert!(game.hurt_cart_result(0, 100.0, false, true, CartHit::player()));
    assert!(game.carts[0].fuse >= 0, "the hit primed the cart");
    assert_eq!(
        game.carts[0].ignition.as_ref().map(|i| i.who),
        Some(Who::Player),
        "the player's hit is the cart's ignition"
    );
    // The fuse-out tick blast reads the recorded ignition itself.
    game.carts.update(0, |c| c.fuse = 0);
    game.tick_carts();
    assert!(game.carts.is_empty(), "the cart went off");
    assert_eq!(
        last_blow(&mut game),
        ("minecraft:player_explosion".to_owned(), player_id),
        "the blast lands as the igniter player's"
    );
    // An activator rail primes with no source: an ownerless blast.
    victim(&mut game);
    game.carts.clear();
    game.carts
        .push(Minecart::new(43, CartKind::Tnt, Vec3::new(9.5, 64.0, 8.5)));
    let mut primed = game.carts[0].clone();
    game.activate_cart(&mut primed, true);
    assert_eq!(primed.fuse, 80);
    assert!(primed.ignition.is_none(), "the rail carries no igniter");
    let ignition = primed.ignition.clone();
    assert!(game.explode_cart(&mut primed, 0.0, ignition));
    assert_eq!(
        last_blow(&mut game),
        ("minecraft:explosion".to_owned(), 0),
        "an ownerless cart blast is a plain explosion"
    );
    // A burning arrow: `hurtServer` explodes the cart at once with the
    // shooter's explosion, a skeleton's here.
    victim(&mut game);
    game.carts.clear();
    game.carts
        .push(Minecart::new(44, CartKind::Tnt, Vec3::new(9.5, 64.0, 8.5)));
    let skeleton_kind = game
        .res
        .mob_types()
        .get("minecraft:skeleton")
        .unwrap()
        .clone();
    game.mobs.push(horizon_client::mobs::Mob::new(
        99,
        skeleton_kind,
        Vec3::new(12.5, 64.0, 8.5),
        0.0,
    ));
    let skeleton = 99;
    game.arrow_hits_cart(
        0,
        0.0,
        Vec3::new(0.0, 0.0, 1.0),
        true,
        false,
        Some(Who::Mob(skeleton)),
        None,
        451,
    );
    assert!(game.carts.is_empty(), "the burning arrow set the cart off");
    assert_eq!(
        last_blow(&mut game),
        ("minecraft:player_explosion".to_owned(), skeleton),
        "the blast lands as the shooter's"
    );
    // An ownerless (dispenser) burning arrow: `AbstractArrow.onHitEntity`
    // falls back to the arrow itself as the causing entity.
    victim(&mut game);
    game.carts.clear();
    game.carts
        .push(Minecart::new(45, CartKind::Tnt, Vec3::new(9.5, 64.0, 8.5)));
    game.arrow_hits_cart(
        0,
        0.0,
        Vec3::new(0.0, 0.0, 1.0),
        true,
        false,
        None,
        None,
        555,
    );
    assert!(game.carts.is_empty(), "the burning arrow set the cart off");
    assert_eq!(
        last_blow(&mut game),
        ("minecraft:player_explosion".to_owned(), 555),
        "an ownerless arrow's blast is credited to the arrow itself"
    );
    // The same fallback primes a fast cart the hit destroys: the recorded
    // ignition is the arrow, and its fuse-out blast credits the arrow.
    victim(&mut game);
    game.carts.clear();
    game.carts
        .push(Minecart::new(46, CartKind::Tnt, Vec3::new(9.5, 64.0, 8.5)));
    game.carts
        .update(0, |c| c.velocity = Vec3::new(0.5, 0.0, 0.0));
    game.arrow_hits_cart(
        0,
        100.0,
        Vec3::new(0.0, 0.0, 1.0),
        false,
        false,
        None,
        None,
        556,
    );
    assert!(
        game.carts[0].fuse >= 0,
        "the destroying hit primed the cart"
    );
    assert_eq!(
        game.carts[0].ignition.as_ref().map(|i| i.entity),
        Some(556),
        "the ownerless arrow is the cart's ignition"
    );
    let mut primed = game.carts[0].clone();
    let ignition = primed.ignition.clone();
    assert!(game.explode_cart(&mut primed, 0.0, ignition));
    assert_eq!(
        last_blow(&mut game),
        ("minecraft:player_explosion".to_owned(), 556),
        "the primed cart's blast lands as the arrow's"
    );
}

/// The three old-behavior checks use the previous fluid sample. Only the
/// final check in AbstractMinecart.tick uses the new sample.
#[test]
fn the_tick_a_cart_leaves_lava_still_scales_each_fall_check() {
    let mut resources = None;
    let Some(mut game) = server(&mut resources) else {
        return;
    };
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
    let registry = &game.pack.assets.registry;
    let lava = registry.default_state("minecraft:lava").unwrap();
    let air = registry.default_state("minecraft:air").unwrap();
    game.world.set(8, 64, 8, lava).unwrap();
    let mut cart = Minecart::new(42, CartKind::Tnt, Vec3::new(8.5, 64.0, 8.5));
    cart.fall_distance = 4.0;
    cart.no_gravity = true;
    game.carts.push(cart);
    game.tick_carts();
    assert_eq!(game.carts[0].fall_distance, 2.0);
    assert_eq!(game.carts[0].damage, 120.0);
    assert!(game.carts[0].fuse >= 0);
    game.carts.update(0, |c| c.fuse = 80);
    game.world.set(8, 64, 8, air).unwrap();
    game.tick_carts();
    assert_eq!(game.carts[0].fall_distance, 0.25);
    assert_eq!(game.carts[0].damage, 119.0);
}

/// A cauldron has two block passes but no `isInLava` pass. A TNT cart
/// survives both hits so we can also observe the unhalved fall.
#[test]
fn a_lava_cauldron_primes_a_cart_without_fluid_immersion() {
    let mut resources = None;
    let Some(mut game) = server(&mut resources) else {
        return;
    };
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
    let lava = game
        .pack
        .assets
        .registry
        .default_state("minecraft:lava_cauldron")
        .unwrap();
    game.world.set(8, 64, 8, lava).unwrap();
    let mut cart = Minecart::new(42, CartKind::Tnt, Vec3::new(8.5, 64.5, 8.5));
    cart.first_tick = false;
    cart.no_gravity = true;
    cart.fall_distance = 4.0;
    game.carts.push(cart);
    game.tick_carts();
    let cart = &game.carts[0];
    assert!(cart.fuse >= 0);
    assert_eq!(cart.damage, 80.0);
    assert_eq!(cart.fall_distance, 4.0);
}

/// A cart updates its fluid sample after the behavior's movement and
/// halves the fall in lava even on its first tick.
#[test]
fn an_unridden_cart_scales_its_fall_during_and_after_lava_moves() {
    let mut resources = None;
    let Some(mut game) = server(&mut resources) else {
        return;
    };
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
    let lava = game
        .pack
        .assets
        .registry
        .default_state("minecraft:lava")
        .unwrap();
    game.world.set(8, 64, 8, lava).unwrap();
    game.carts.clear();
    game.carts
        .push(Minecart::new(42, CartKind::Tnt, Vec3::new(8.5, 64.0, 8.5)));
    game.carts.update(0, |c| c.fall_distance = 4.0);
    game.tick_carts();
    let cart = &game.carts[0];
    assert_eq!(cart.damage, 120.0, "two block passes and one tick-end hurt");
    assert!(cart.fuse >= 0, "the hurt primed the TNT cart");
    assert!((cart.fall_distance - 2.02).abs() < 1e-9);
    // Keep the random fuse from going out on the second tick.
    game.carts.update(0, |c| c.fuse = 80);
    game.tick_carts();
    let cart = &game.carts[0];
    assert_eq!(cart.damage, 239.0);
    // Vanilla 26.4.1 with the old behavior, starting at y=64 and fall=4.
    assert!((cart.fall_distance - 0.135_999_999_940).abs() < 1e-9);
}

/// A cart lit by an ownerless arrow blasts as the arrow, and that blast
/// primes the next cart with the arrow too: the blast's kill credit keeps
/// the causing entity a projectile, so the second cart records it instead
/// of looking the arrow up among the mobs and finding none.
#[test]
fn a_blast_from_an_ownerless_arrow_lit_cart_primes_the_next_cart_as_the_arrow() {
    use horizon_client::mobs::Who;
    let mut resources = None;
    let Some(mut game) = server(&mut resources) else {
        return;
    };
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
    game.set_allow_commands(true);
    victim(&mut game);
    game.carts.clear();
    game.carts
        .push(Minecart::new(46, CartKind::Tnt, Vec3::new(9.5, 64.0, 8.5)));
    game.carts
        .push(Minecart::new(47, CartKind::Tnt, Vec3::new(10.5, 64.0, 8.5)));
    game.carts
        .update(0, |c| c.velocity = Vec3::new(0.5, 0.0, 0.0));
    game.arrow_hits_cart(
        0,
        100.0,
        Vec3::new(0.0, 0.0, 1.0),
        false,
        false,
        None,
        None,
        557,
    );
    assert_eq!(
        game.carts[0].ignition.as_ref().map(|i| i.entity),
        Some(557),
        "the destroying hit primed the first cart as the arrow"
    );
    // The fuse-out tick blast primes the neighbouring cart.
    game.carts.update(0, |c| c.fuse = 0);
    game.tick_carts();
    assert_eq!(game.carts.len(), 1, "only the primed neighbour remains");
    let ignition = game.carts[0].ignition.clone().expect("the blast primed it");
    assert_eq!(
        ignition.entity, 557,
        "the neighbour took the arrow as igniter"
    );
    assert_eq!(ignition.who, Who::Mob(557), "the species-less carrier");
    assert_eq!(ignition.species, None, "no mob species for an arrow");
    assert_eq!(
        last_blow(&mut game),
        ("minecraft:player_explosion".to_owned(), 557),
        "the first blast lands as the arrow's"
    );
    // And the neighbour's own fuse-out blast lands as the arrow's too.
    victim(&mut game);
    game.carts.update(0, |c| c.fuse = 0);
    game.tick_carts();
    assert!(game.carts.is_empty(), "the neighbour went off");
    assert_eq!(
        last_blow(&mut game),
        ("minecraft:player_explosion".to_owned(), 557),
        "the primed neighbour's blast lands as the arrow's"
    );
}

/// `MinecartTNT.shouldSourceDestroy` for a projectile's hurt: the fire of the
/// projectile itself (`Projectile.isOnFire`) counts as fire, so a burning
/// snowball sets a TNT cart off where a cold one only rocks it.
#[test]
fn a_burning_projectile_sets_off_a_tnt_cart() {
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    let mut resources = None;
    let Some(mut game) = server(&mut resources) else {
        return;
    };
    let cold = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 64.5, 0.5), None);
    tnt_cart(&mut game, 42, true);
    game.hurt_vehicle(&cold, 42, 0.0);
    assert_eq!(game.carts[0].fuse, -1, "a cold snowball lit the cart");
    let mut burning = cold.clone();
    burning.ignite_for_ticks(160);
    assert!(burning.on_fire(), "the snowball burns");
    tnt_cart(&mut game, 42, true);
    game.hurt_vehicle(&burning, 42, 0.0);
    assert!(
        game.carts[0].fuse >= 0,
        "the burning snowball did not set the cart off"
    );
}
