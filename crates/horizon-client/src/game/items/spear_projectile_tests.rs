//! A spear's stabs (`Player.stabAttack`) on redirectable projectiles, its
//! hurt-hand damage scaling, and the attacker's own slowdown
//! (`Player.causeExtraKnockback`) on a stab and on an ordinary melee blow.
use super::*;
use horizon_client::{
    chunk::Chunk,
    first_person::Hand,
    mobs::Who,
    motion::PlayerMotion,
    projectiles::{Projectile, ProjectileKind},
};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

/// A world with one player standing at (0.5, 64, 0.5) and nothing else.
fn game(creative: bool) -> Game<'static> {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res: &'static _ = Box::leak(Box::new(loaded.resources));
    let mut game = Game::new(
        res,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    game.creative = creative;
    game.mode = if creative {
        horizon_client::command::args::GameMode::Creative
    } else {
        horizon_client::command::args::GameMode::Survival
    };
    // A full attack charge (`getAttackStrengthScale(0.5)` = 1).
    game.attack_ticks = 20;
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game
}

/// A base value of an attribute of the player, as `/attribute ... base set` writes it.
fn set_base(player: &mut PlayerMotion, name: &str, value: f64) {
    let key = player.attributes.key(name).expect("attribute key");
    let handle = player
        .attributes
        .get_instance(Some(key))
        .unwrap()
        .expect("attribute instance");
    player
        .attributes
        .edit(&handle, |v, observer| v.set_base_value(value, observer))
        .unwrap();
}

/// A pig at (0.5, 64, 2.5), 2 blocks south of the player.
fn summon_pig(game: &mut Game<'_>) {
    assert!(game.run_command(
        "summon minecraft:pig 0.5 64.0 2.5 {NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b}"
    ));
    assert_eq!(game.mobs.len(), 1, "the pig was summoned");
}

/// Look at the center of `area`.
fn aim_at_box(game: &mut Game<'_>, area: horizon_core::geometry::Aabb) {
    let (lo, hi) = (area.min_position(), area.max_position());
    let center = [
        (lo.x + hi.x) / 2.0,
        (lo.y + hi.y) / 2.0,
        (lo.z + hi.z) / 2.0,
    ];
    let eye = game.eye_position().expect("player");
    let (dx, dy, dz) = (center[0] - eye[0], center[1] - eye[1], center[2] - eye[2]);
    game.yaw = (-dx).atan2(dz).to_degrees() as f32;
    game.pitch = (-dy).atan2((dx * dx + dz * dz).sqrt()).to_degrees() as f32;
}

fn aim_at_mob(game: &mut Game<'_>) {
    aim_at_box(game, game.mobs[0].bounds());
}

/// A wind charge flying at the player turns around a jab:
/// `PiercingWeapon.attack` stabs it, and `stabAttack`'s
/// `deflectProjectile` aims it back along the player's view, the player its
/// owner — the same turn an ordinary blow gives it (`Player.attack`).
#[test]
#[ignore = "daily"]
fn a_jab_deflects_a_wind_charge() {
    let mut game = game(false);
    game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_spear", 1));
    let mut charge = Projectile::new(
        ProjectileKind::WindCharge,
        Vec3::new(0.5, 65.0, 3.5),
        Some(Who::Mob(7)),
    );
    charge.velocity = Vec3::new(0.0, 0.0, -1.5);
    // Past `WindCharge.noDeflectTicks`.
    charge.no_deflect_ticks = 0;
    charge.id = game.take_entity_id();
    game.creatures.projectiles.push(charge);
    let area = game.creatures.projectiles[0].bounds();
    aim_at_box(&mut game, area);
    assert!(game.jab().is_some(), "the jab happened");
    let p = &game.creatures.projectiles[0];
    assert_eq!(p.owner, Some(Who::Player), "the jab took the charge over");
    assert!(
        p.velocity.z > 0.9,
        "the charge flies along the view: {:?}",
        p.velocity
    );
    assert!(!p.left_owner, "not into the one who turned it");
}

/// A jab at a wind charge still in its first five ticks: it refuses the
/// turn. The stab falls through to `causeExtraKnockback`'s pushes, but a
/// wind charge's `push` does nothing, so its motion is unchanged — while
/// the attacker's own slowdown and the tail's `setLastHurtMob` clear and
/// exhaustion still land (`stabAttack` on the `dealsKnockback` path,
/// where a successful deflect returns before them).
#[test]
#[ignore = "daily"]
fn a_jab_at_a_fresh_wind_charge_keeps_its_motion_and_costs_exhaustion() {
    let mut game = game(false);
    game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_spear", 1));
    let mut charge = Projectile::new(
        ProjectileKind::WindCharge,
        Vec3::new(0.5, 65.0, 3.5),
        Some(Who::Mob(7)),
    );
    charge.velocity = Vec3::new(0.0, 0.0, -1.5);
    // Still inside `WindCharge.noDeflectTicks`.
    charge.no_deflect_ticks = 5;
    charge.id = game.take_entity_id();
    game.creatures.projectiles.push(charge);
    let area = game.creatures.projectiles[0].bounds();
    aim_at_box(&mut game, area);
    game.player.as_mut().unwrap().velocity = Vec3::new(0.2, 0.0, 0.1);
    game.combat.last_hurt_mob = Some((12345, 0));
    assert!(game.jab().is_some(), "the jab happened");
    let p = &game.creatures.projectiles[0];
    assert_eq!(
        p.owner,
        Some(Who::Mob(7)),
        "the fresh charge kept its owner"
    );
    assert_eq!(
        p.velocity,
        Vec3::new(0.0, 0.0, -1.5),
        "a wind charge's push does nothing: its motion is unchanged"
    );
    assert!(
        game.combat.last_hurt_mob.is_none(),
        "setLastHurtMob cleared the last hurt mob for a non-living target"
    );
    let player = game.player.as_ref().unwrap();
    assert!(
        (player.health.food.exhaustion - 0.1).abs() < 1e-9,
        "the tail's exhaustion: {}",
        player.health.food.exhaustion
    );
    assert!(
        (player.velocity.x - 0.12).abs() < 1e-9,
        "the attacker was cut to 0.6: {:?}",
        player.velocity
    );
}

/// A running charge (`KineticWeapon.damageEntities`) meets a ghast's
/// fireball within its knockback window: the stab deflects it the same way.
#[test]
#[ignore = "daily"]
fn a_kinetic_charge_deflects_a_fireball() {
    let mut game = game(false);
    game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_spear", 1));
    let stack = game.inventory[game.selected].clone().unwrap();
    let mut ball = Projectile::fireball(
        ProjectileKind::LargeFireball { power: 1 },
        Vec3::new(0.5, 65.0, 3.5),
        Some(Who::Mob(7)),
        [0.0, 0.0, -0.1],
    );
    ball.id = game.take_entity_id();
    game.creatures.projectiles.push(ball);
    let area = game.creatures.projectiles[0].bounds();
    aim_at_box(&mut game, area);
    // Six blocks a second along the view clears the iron spear's knockback
    // condition (5.1) for a tick inside its window.
    let pos = game.player.as_ref().unwrap().position;
    game.previous_position = Vec3::new(pos.x, pos.y, pos.z - 0.3);
    game.using = Some((game.selected, 13));
    game.spear_tick(&stack, 13);
    let p = &game.creatures.projectiles[0];
    assert_eq!(
        p.owner,
        Some(Who::Player),
        "the charge took the fireball over"
    );
    assert!(
        p.velocity.z > 0.9,
        "the fireball flies along the view: {:?}",
        p.velocity
    );
}

/// `causeExtraKnockback` on the attacker: a jab that knocks a mob back cuts
/// the attacker's horizontal speed to 0.6 (once, with no ATTACK_KNOCKBACK)
/// and stops its sprint.
#[test]
#[ignore = "daily"]
fn a_jab_cuts_the_attackers_speed_to_three_fifths() {
    let mut game = game(false);
    game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_spear", 1));
    summon_pig(&mut game);
    aim_at_mob(&mut game);
    {
        let player = game.player.as_mut().unwrap();
        player.velocity = Vec3::new(0.2, 0.0, 0.1);
        let _ = player.set_sprinting(true);
    }
    assert!(game.jab().is_some(), "the jab happened");
    assert!(
        game.mobs[0].health < 10.0,
        "the jab hurt the pig: {}",
        game.mobs[0].health
    );
    let player = game.player.as_ref().unwrap();
    assert!(
        (player.velocity.x - 0.12).abs() < 1e-9,
        "x cut to 0.6: {}",
        player.velocity.x
    );
    assert!(
        (player.velocity.z - 0.06).abs() < 1e-9,
        "z cut to 0.6: {}",
        player.velocity.z
    );
    assert!(!player.sprinting, "the sprint stopped");
}

/// The same attacker cut on an ordinary melee blow whose
/// `causeExtraKnockback` amount is the attacker's ATTACK_KNOCKBACK, halved.
#[test]
#[ignore = "daily"]
fn a_melee_blow_cuts_the_attackers_speed_to_three_fifths() {
    let mut game = game(false);
    game.inventory[game.selected] = Some(ItemStack::new("minecraft:wooden_shovel", 1));
    summon_pig(&mut game);
    set_base(
        game.player.as_mut().unwrap(),
        "minecraft:attack_knockback",
        2.0,
    );
    aim_at_mob(&mut game);
    game.player.as_mut().unwrap().velocity = Vec3::new(0.2, 0.0, 0.1);
    assert!(game.attack(), "the attack reached the pig");
    assert!(game.mobs[0].velocity.z > 0.0, "the pig was knocked back");
    let player = game.player.as_ref().unwrap();
    assert!(
        (player.velocity.x - 0.12).abs() < 1e-9 && (player.velocity.z - 0.06).abs() < 1e-9,
        "the attacker was cut to 0.6: {:?}",
        player.velocity
    );
}

/// The damage a pig takes from one uncharged jab, with `hand` in use (or
/// nothing, for `None`): the charge is spent (`attack_ticks` 0).
fn pig_damage(hand: Option<Hand>) -> f32 {
    let mut game = game(false);
    game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_spear", 1));
    summon_pig(&mut game);
    aim_at_mob(&mut game);
    game.attack_ticks = 0;
    game.using = hand.map(|h| {
        (
            if h == Hand::Off {
                super::shield::OFFHAND_SLOT
            } else {
                game.selected
            },
            0,
        )
    });
    assert!(game.jab().is_some(), "the jab happened");
    10.0 - game.mobs[0].health
}

/// `Player.stabAttack` scales a stab's damage by the attack strength unless
/// the spear is the item in use: a jab begun while the off hand is in use
/// scales like a jab begun using nothing, and far below a jab begun using
/// the spear itself.
#[test]
#[ignore = "daily"]
fn a_jab_scales_by_the_attack_strength_unless_the_spear_is_in_use() {
    let idle = pig_damage(None);
    let offhand = pig_damage(Some(Hand::Off));
    let main = pig_damage(Some(Hand::Main));
    assert!(idle > 0.0, "the uncharged jab hurt the pig: {idle}");
    assert!(
        (idle - offhand).abs() < 1e-6,
        "using the off hand scales like using nothing: {idle} vs {offhand}"
    );
    assert!(
        main > idle * 2.0,
        "using the spear itself does not scale: {main} vs {idle}"
    );
}

/// One charge tick at six blocks a second along the view (inside the iron
/// spear's knockback window), the spear in use since tick 13.
fn charge_tick(game: &mut Game<'_>) {
    let stack = game.inventory[game.selected].clone().unwrap();
    let pos = game.player.as_ref().unwrap().position;
    game.previous_position = Vec3::new(pos.x, pos.y, pos.z - 0.3);
    game.using = Some((game.selected, 13));
    game.spear_tick(&stack, 13);
}

/// `KineticWeapon.damageEntities` remembers a deflected projectile like any
/// stabbed entity (its contact cooldown), and the deflection still counts
/// as affected for the hit feedback — but the spear_mobs trigger counts
/// only living entities stabbed in the use, so a deflected fireball does
/// not advance it while a stabbed pig does.
#[test]
#[ignore = "daily"]
fn a_deflected_projectile_does_not_count_toward_spear_mobs() {
    {
        let mut game = game(false);
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_spear", 1));
        let mut ball = Projectile::fireball(
            ProjectileKind::LargeFireball { power: 1 },
            Vec3::new(0.5, 65.0, 3.5),
            Some(Who::Mob(7)),
            [0.0, 0.0, -0.1],
        );
        ball.id = game.take_entity_id();
        let ball_id = ball.id;
        game.creatures.projectiles.push(ball);
        let area = game.creatures.projectiles[0].bounds();
        aim_at_box(&mut game, area);
        charge_tick(&mut game);
        assert_eq!(
            game.creatures.projectiles[0].owner,
            Some(Who::Player),
            "the charge deflected the fireball"
        );
        assert!(
            game.stabbed.contains_key(&(None, ball_id)),
            "the cooldown still remembers the projectile"
        );
        assert_eq!(
            game.living_stabbed_count(None),
            0,
            "a deflected projectile is no living entity stabbed"
        );
    }

    let mut game = game(false);
    game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_spear", 1));
    summon_pig(&mut game);
    aim_at_mob(&mut game);
    charge_tick(&mut game);
    assert!(game.mobs[0].health < 10.0, "the charge stabbed the pig");
    assert_eq!(
        game.living_stabbed_count(None),
        1,
        "a stabbed mob counts toward spear_mobs"
    );
}
