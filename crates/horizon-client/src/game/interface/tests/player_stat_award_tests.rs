//! The statistics `ServerPlayer` awards for what the player does, not the
//! counters a mob or a block posts: a ground jump (`ServerPlayer.jumpFromGround`),
//! a worn-out piece of equipment (`ServerPlayer.onEquippedItemBroken`) and the
//! bed slept in (`ServerPlayer.startSleepInBed`, whose statistic the bed picks:
//! `StrawBedBlock.getSleptInBedStatType`), and the sneak time
//! `ServerPlayer.doTick` counts while the sneak key is held.
use super::super::*;
use crate::game::game_tests::tests::server_game;
use crate::motion::{MotionWorld, PlayerMotion};
use horizon_client::items::ItemStack;
use horizon_world::registry::BlockStateId;

/// `ServerPlayer.jumpFromGround`: a jump off the ground counts as `custom.jump`.
#[test]
#[ignore = "daily"]
fn a_ground_jump_awards_the_jump_statistic() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let mut player = PlayerMotion::new(game.motion, Vec3::new(2.5, 64.0, 2.5)).unwrap();
    player.ground.on_ground = true;
    {
        let mut world = MotionWorld {
            entities: &[],
            player: &mut player,
            scene: &mut game.world,
            assets: &game.pack.assets,
            collision_binding: game.collision,
            resources: game.motion,
            health: &game.health_resources,
            tag_items: None,
            loop_context: &game.loop_context,
            damage_hooks: &game.damage_hooks,
            block_registries: Some(&game.pack.block_registries),
        };
        world.jump_from_ground().unwrap();
    }
    assert!(player.velocity.y > 0.0, "the jump pushed the player up");
    let events = std::mem::take(&mut player.events);
    game.player = Some(player);
    // The player's turn on the server reads the tick's events (`guest_server_tick`).
    game.record_combat(&events);
    assert_eq!(game.stats.get("custom", "minecraft:jump"), 1);
}

/// `ServerPlayer.onEquippedItemBroken` for a helmet worn out by a hit: the
/// piece leaves the slot and `broken.<item>` counts it.
#[test]
#[ignore = "daily"]
fn a_worn_out_helmet_awards_the_broken_statistic() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 64.0, 2.5)).unwrap());
    let mut helmet = ItemStack::new("minecraft:leather_helmet", 1);
    helmet.damage = 54;
    game.armor[0] = Some(helmet);
    // `getDamageAfterArmorAbsorb` -> `Player.hurtArmor`: max(1, 4 / 4) points.
    let source = horizon_client::health::HurtSource {
        damage_type: "minecraft:generic",
        causing: 0,
        direct: 0,
        position: None,
    };
    game.hurt_armor(&source, 4.0);
    assert!(game.armor[0].is_none(), "the helmet broke off the head");
    assert_eq!(game.stats.get("broken", "minecraft:leather_helmet"), 1);
}

/// A bed's state with its `part`, facing north.
fn bed_state(game: &Game<'_>, kind: &str, part: &str) -> BlockStateId {
    let registry = &game.pack.assets.registry;
    let mut state = registry
        .state(registry.default_state(kind).unwrap())
        .unwrap()
        .clone();
    state.properties.insert("part".into(), part.into());
    registry.id(&state).unwrap()
}

/// Both halves of a bed of `kind` at `x`, facing north: the foot at z+1, the
/// head at z. Answers the head.
fn place_bed(game: &mut Game<'_>, x: i32, kind: &str) -> [i32; 3] {
    let foot = bed_state(game, kind, "foot");
    let head = bed_state(game, kind, "head");
    game.world.set(x, 64, 3, foot).unwrap();
    game.world.set(x, 64, 2, head).unwrap();
    [x, 64, 2]
}

/// `ServerPlayer.bedBlocked` uses `Player.freeAt` (isSuffocating), not a
/// full-collision check: soul sand above a bed is obstructing even though its
/// shape is short, and glass is not.
#[test]
#[ignore = "daily"]
fn a_suffocating_block_above_the_bed_obstructs_sleep() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.world.day_time = 18000;
    let head = place_bed(&mut game, 2, "minecraft:red_bed");
    let registry = &game.pack.assets.registry;
    let soul_sand = registry.default_state("minecraft:soul_sand").unwrap();
    let glass = registry.default_state("minecraft:glass").unwrap();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 64.0, 3.5)).unwrap());

    game.world
        .set(head[0], head[1] + 1, head[2], soul_sand)
        .unwrap();
    game.try_sleep(head);
    assert!(
        game.sleeping.is_none(),
        "soul sand above the head blocks sleep"
    );

    game.world
        .set(head[0], head[1] + 1, head[2], glass)
        .unwrap();
    game.try_sleep(head);
    assert_eq!(game.sleeping, Some(head), "glass does not block sleep");
}

/// `ServerPlayer.startSleepInBed` awards the bed's own statistic: a straw bed
/// counts as `sleep_in_straw_bed` (`StrawBedBlock.getSleptInBedStatType`), and
/// an ordinary bed still as `sleep_in_bed`.
#[test]
#[ignore = "daily"]
fn sleeping_in_a_straw_bed_awards_its_own_statistic() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    // `Level.isDarkOutside`: midnight, so a bed may be slept in.
    game.world.day_time = 18000;
    let straw = place_bed(&mut game, 2, "minecraft:straw_bed");
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 64.0, 3.5)).unwrap());
    game.try_sleep(straw);
    assert_eq!(
        game.sleeping,
        Some(straw),
        "the player lay in the straw bed"
    );
    assert_eq!(game.stats.get("custom", "minecraft:sleep_in_straw_bed"), 1);
    assert_eq!(game.stats.get("custom", "minecraft:sleep_in_bed"), 0);
    game.wake_up(true, true);
    // An ordinary bed keeps the plain statistic.
    let red = place_bed(&mut game, 4, "minecraft:red_bed");
    game.player.as_mut().unwrap().position = Vec3::new(4.5, 64.0, 3.5);
    game.try_sleep(red);
    assert_eq!(game.sleeping, Some(red), "the player lay in the red bed");
    assert_eq!(game.stats.get("custom", "minecraft:sleep_in_bed"), 1);
    assert_eq!(game.stats.get("custom", "minecraft:sleep_in_straw_bed"), 1);
}

/// `ServerPlayer.startSleepInBed` fires `slept_in_bed` only when the bed's rule
/// can set the respawn point (`canSetSpawn`). A straw bed never sets it, so the
/// player sleeps there without the trigger; an ordinary bed fires it.
#[test]
#[ignore = "daily"]
fn only_a_bed_that_can_set_the_spawn_triggers_slept_in_bed() {
    use horizon_client::advancements::Tree;
    use horizon_world::loot::PackOverlay;
    use std::sync::Arc;

    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.options.dedicated = None;
    let files = vec![(
        "advancement/parity:slept".into(),
        vec![br#"{"criteria":{"slept":{"trigger":"minecraft:slept_in_bed"}}}"#.to_vec()],
    )];
    game.adv.tree = Arc::new(Tree::load_with(
        &game.options.resources.join("data"),
        &PackOverlay {
            files: &files,
            ..PackOverlay::NONE
        },
    ));
    game.adv.loaded = true;
    let slept = game.adv.tree.by_id["parity:slept"];
    // `Level.isDarkOutside`: midnight, so both beds may be slept in.
    game.world.day_time = 18000;
    let straw = place_bed(&mut game, 2, "minecraft:straw_bed");
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 64.0, 3.5)).unwrap());
    game.try_sleep(straw);
    assert_eq!(
        game.sleeping,
        Some(straw),
        "the player lay in the straw bed"
    );
    assert!(
        !game.adv.progress.done(&game.adv.tree.list[slept]),
        "a straw bed can't set the spawn, so it doesn't fire slept_in_bed"
    );
    game.wake_up(true, true);
    let red = place_bed(&mut game, 4, "minecraft:red_bed");
    game.player.as_mut().unwrap().position = Vec3::new(4.5, 64.0, 3.5);
    game.try_sleep(red);
    assert_eq!(game.sleeping, Some(red), "the player lay in the red bed");
    assert!(
        game.adv.progress.done(&game.adv.tree.list[slept]),
        "an ordinary bed fires slept_in_bed"
    );
}

/// The dimension facts a data pack patched over the Overworld's, with the
/// given `bed_rule` and `straw_bed_rule` attributes.
fn facts_with_bed_rules(
    bed_rule: serde_json::Value,
    straw_bed_rule: serde_json::Value,
) -> horizon_world::dimension_type::DimensionFacts {
    use horizon_world::dimension_type::DimensionFacts;
    DimensionFacts::patched(
        DimensionFacts::overworld(),
        "test:bed_dimension",
        &serde_json::json!({
            "min_y": -64,
            "height": 384,
            "logical_height": 384,
            "attributes": {
                "minecraft:gameplay/bed_rule": bed_rule,
                "minecraft:gameplay/straw_bed_rule": straw_bed_rule,
            }
        }),
    )
    .unwrap()
}

/// The dimension facts a data pack patched over the Overworld's, with the
/// given `bed_rule` attribute.
fn facts_with_bed_rule(
    bed_rule: serde_json::Value,
) -> horizon_world::dimension_type::DimensionFacts {
    facts_with_bed_rules(
        bed_rule,
        serde_json::json!({
            "can_sleep": "when_dark",
            "can_set_spawn": "never",
            "destroy_on_leave": true,
            "error_message": {"translate": "block.minecraft.bed.no_sleep"}
        }),
    )
}

/// The overlay text the game shows, spans joined.
fn overlay_text(game: &Game<'_>) -> String {
    game.titles
        .overlay
        .as_ref()
        .map(|text| text.spans.iter().map(|s| s.text.as_str()).collect())
        .unwrap_or_default()
}

/// `AbstractBedBlock.useWithoutItem`: a destroy-on-use bed rule naming an
/// error message shows it as an overlay before the bed is removed and
/// explodes.
#[test]
#[ignore = "daily"]
fn a_destroy_on_use_bed_shows_its_error_message_before_exploding() {
    use horizon_core::LevelKey;
    use horizon_world::dimension_type::DimensionFacts;
    crate::game::in_own_process(
        "game::stats::player_stat_award_tests::\
         a_destroy_on_use_bed_shows_its_error_message_before_exploding",
        || {
            let mut resources = None;
            let mut game = server_game(&mut resources);
            let facts = facts_with_bed_rule(serde_json::json!({
                "can_sleep": "never",
                "can_set_spawn": "never",
                "destroy_on_use": true,
                "error_message": {"text": "Boom warning from the bed rule"}
            }));
            DimensionFacts::set_levels(vec![(LevelKey::OVERWORLD, facts)]);
            let head = place_bed(&mut game, 2, "minecraft:red_bed");
            game.destroy_bed_on_use(head).unwrap();
            assert_eq!(
                overlay_text(&game),
                "Boom warning from the bed rule",
                "the bed rule's error message is the overlay"
            );
            assert_eq!(game.world.block(head[0], head[1], head[2]), game.world.air);
            assert_eq!(
                game.world.block(head[0], head[1], head[2] + 1),
                game.world.air,
                "both halves are gone"
            );
            DimensionFacts::set_levels(Vec::new());
        },
    );
}

/// `ServerPlayer.startSleepInBed` with a bed rule that cannot be slept in
/// now (`BedRule.asProblem`): the refusal is the rule's own error message,
/// not a hard-coded one.
#[test]
#[ignore = "daily"]
fn a_bed_that_cannot_be_slept_in_now_shows_its_error_message() {
    use horizon_core::LevelKey;
    use horizon_world::dimension_type::DimensionFacts;
    crate::game::in_own_process(
        "game::stats::player_stat_award_tests::\
         a_bed_that_cannot_be_slept_in_now_shows_its_error_message",
        || {
            let mut resources = None;
            let mut game = server_game(&mut resources);
            let facts = facts_with_bed_rule(serde_json::json!({
                "can_sleep": "when_dark",
                "can_set_spawn": "always",
                "error_message": {"text": "No rest under this sky"}
            }));
            DimensionFacts::set_levels(vec![(LevelKey::OVERWORLD, facts)]);
            // Midday: `when_dark` cannot be slept in now.
            game.world.day_time = 6000;
            let head = place_bed(&mut game, 2, "minecraft:red_bed");
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 64.0, 3.5)).unwrap());
            game.try_sleep(head);
            assert_eq!(game.sleeping, None, "the player stayed up");
            assert_eq!(
                overlay_text(&game),
                "No rest under this sky",
                "the bed rule's error message is the refusal"
            );
            DimensionFacts::set_levels(Vec::new());
        },
    );
}

/// A bed rule naming no `errorMessage` (the built-in `DESTROY_ON_USE`):
/// a bed destroyed on use shows nothing, and a sleep refused now reports
/// nothing.
#[test]
#[ignore = "daily"]
fn a_bed_rule_naming_no_error_message_reports_nothing() {
    use horizon_core::LevelKey;
    use horizon_world::dimension_type::DimensionFacts;
    crate::game::in_own_process(
        "game::stats::player_stat_award_tests::\
         a_bed_rule_naming_no_error_message_reports_nothing",
        || {
            let mut resources = None;
            let mut game = server_game(&mut resources);
            let facts = facts_with_bed_rule(serde_json::json!({
                "can_sleep": "never",
                "can_set_spawn": "never",
                "destroy_on_use": true
            }));
            DimensionFacts::set_levels(vec![(LevelKey::OVERWORLD, facts)]);
            let head = place_bed(&mut game, 2, "minecraft:red_bed");
            game.destroy_bed_on_use(head).unwrap();
            assert_eq!(
                overlay_text(&game),
                "",
                "a destroy-on-use rule naming no message shows none"
            );
            assert_eq!(game.world.block(head[0], head[1], head[2]), game.world.air);
            assert_eq!(
                game.world.block(head[0], head[1], head[2] + 1),
                game.world.air,
                "both halves are gone"
            );
            let facts = facts_with_bed_rule(serde_json::json!({
                "can_sleep": "when_dark",
                "can_set_spawn": "always"
            }));
            DimensionFacts::set_levels(vec![(LevelKey::OVERWORLD, facts)]);
            // Midday: `when_dark` cannot be slept in now.
            game.world.day_time = 6000;
            let head = place_bed(&mut game, 4, "minecraft:red_bed");
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 64.0, 3.5)).unwrap());
            game.try_sleep(head);
            assert_eq!(game.sleeping, None, "the player stayed up");
            assert_eq!(
                overlay_text(&game),
                "",
                "a refusal under a rule naming no message reports nothing"
            );
            DimensionFacts::set_levels(Vec::new());
        },
    );
}

/// `AbstractBedBlock.getBedRule` delegates to the subclass, so a straw bed
/// reads `straw_bed_rule` where an ordinary bed reads `bed_rule`: with the
/// two rules naming different messages and different `destroy_on_use`, each
/// bed reports and destroys by its own rule.
#[test]
#[ignore = "daily"]
fn a_straw_bed_reads_the_straw_rule_not_the_bed_rule() {
    use horizon_core::LevelKey;
    use horizon_world::dimension_type::DimensionFacts;
    crate::game::in_own_process(
        "game::stats::player_stat_award_tests::\
         a_straw_bed_reads_the_straw_rule_not_the_bed_rule",
        || {
            let mut resources = None;
            let mut game = server_game(&mut resources);
            let facts = facts_with_bed_rules(
                serde_json::json!({
                    "can_sleep": "never",
                    "can_set_spawn": "never",
                    "error_message": {"text": "Bed rule message"}
                }),
                serde_json::json!({
                    "can_sleep": "never",
                    "can_set_spawn": "never",
                    "destroy_on_use": true,
                    "error_message": {"text": "Straw rule message"}
                }),
            );
            DimensionFacts::set_levels(vec![(LevelKey::OVERWORLD, facts)]);
            // The destroy-on-use gate and its message follow the straw rule.
            let straw = place_bed(&mut game, 2, "minecraft:straw_bed");
            assert!(game.beds_destroy_on_use(straw));
            game.destroy_bed_on_use(straw).unwrap();
            assert_eq!(
                overlay_text(&game),
                "Straw rule message",
                "the straw bed shows its own rule's error message"
            );
            assert_eq!(
                game.world.block(straw[0], straw[1], straw[2]),
                game.world.air,
                "the straw bed is destroyed on use"
            );
            // An ordinary bed under the same facts destroys on neither rule:
            // its refusal names the bed rule's message instead.
            let red = place_bed(&mut game, 4, "minecraft:red_bed");
            assert!(!game.beds_destroy_on_use(red));
            game.titles.overlay = None;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 64.0, 3.5)).unwrap());
            game.try_sleep(red);
            assert_eq!(game.sleeping, None, "the player stayed up");
            assert_eq!(
                overlay_text(&game),
                "Bed rule message",
                "the ordinary bed shows the bed rule's error message"
            );
            DimensionFacts::set_levels(Vec::new());
        },
    );
}

/// `ServerPlayer.doTick` counts `custom.sneak_time` while `isDiscrete()`, the
/// held sneak key (`isShiftKeyDown`), whatever the pose.
#[test]
#[ignore = "daily"]
fn sneak_time_follows_the_sneak_key_not_the_pose() {
    use horizon_client::pose::Pose;
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let mut player = PlayerMotion::new(game.motion, Vec3::new(2.5, 64.0, 2.5)).unwrap();
    // Flying in creative with sneak held to descend: standing pose, key down.
    player.flying = true;
    player.shift_key_down = true;
    player.pose = Pose::Standing;
    game.player = Some(player);
    game.count_tick_stats(false);
    assert_eq!(game.stats.get("custom", "minecraft:sneak_time"), 1);
    // Under a 1.5-block ceiling with the key up: crouching pose, key up.
    let player = game.player.as_mut().unwrap();
    player.flying = false;
    player.shift_key_down = false;
    player.pose = Pose::Crouching;
    game.count_tick_stats(false);
    assert_eq!(game.stats.get("custom", "minecraft:sneak_time"), 1);
}

/// A host's harming splash that lands in a guest's turn settles its dealt
/// stats on the host's instance, not on the guest being splashed.
#[test]
#[ignore = "daily"]
fn a_host_splash_stats_are_not_credited_to_the_guest_it_hits() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let mut mob = Mob::new(
        2,
        game.res.mob_types()["minecraft:pig"].clone(),
        Vec3::new(2.5, 64.0, 2.5),
        0.0,
    );
    mob.add_effect("minecraft:resistance", 600, 0);
    let at = mob.position;
    game.mobs.push(mob);
    let stack = ItemStack::new("minecraft:splash_potion", 1).with_potion("minecraft:harming");
    let owner = game.potion_owner(Some(horizon_client::mobs::Who::Player), None);
    game.lan_acting = Some(42);
    game.splash(&stack, at, Some(at), None, 3, &owner, true, Vec3::ZERO);
    assert!(game.mobs[0].health < 10.0);
    assert_eq!(
        game.stats.get("custom", "minecraft:damage_dealt_resisted"),
        0,
        "the guest victim is not credited for the host's splash"
    );
    game.lan_acting = None;
    game.mobs[0].invulnerable = 0;
    game.splash(&stack, at, Some(at), None, 3, &owner, true, Vec3::ZERO);
    assert_eq!(
        game.stats.get("custom", "minecraft:damage_dealt_resisted"),
        12,
        "only the second splash credits the host, for 20% of six damage"
    );
}

#[test]
#[ignore = "daily"]
fn projectile_stats_belong_only_to_the_shooter_and_the_targets_of_that_hit() {
    use horizon_client::mobs::{Damage, Who};
    use horizon_client::projectiles::{Hit, Projectile, ProjectileKind};

    crate::game::native_guest_turn_tests::with_guests(|game| {
        let pig = game.res.mob_types()["minecraft:pig"].clone();
        for (id, hearts) in [(70, 1.5), (71, 2.5), (72, 4.0)] {
            let mut m = Mob::new(id, pig.clone(), Vec3::new(id as f64, 64.0, 0.0), 0.0);
            m.add_effect("minecraft:absorption", 600, 0);
            m.absorption = hearts;
            game.mobs.push(m);
        }
        // A separate attack is still pending when the two arrows land. Neither
        // shooter may collect that attack's credit, even on a different row.
        let target = game.mobs.iter_mut().find(|m| m.id == 72).unwrap();
        target.damage_with(
            crate::game::entity::damage_level_of!(game),
            4.0,
            Damage::player([0.0; 3]),
            None,
        );
        for (conn, id, tenths) in [(12, 70, 15), (13, 71, 25)] {
            game.lan
                .as_mut()
                .unwrap()
                .play
                .insert(conn, Default::default());
            let mut arrow = Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::new(id as f64, 64.5, 0.0),
                Some(Who::Player),
            );
            arrow.id = id + 100;
            arrow.guest = Some(conn);
            arrow.velocity = Vec3::new(2.0, 0.0, 0.0);
            game.projectile_hit(
                &arrow,
                Hit::Entity {
                    who: Who::Mob(id),
                    at: arrow.position,
                },
            )
            .unwrap();
            let play = &game.lan.as_ref().unwrap().play[&conn];
            assert_eq!(
                play.stats.get("custom", "minecraft:damage_dealt_absorbed"),
                tenths
            );
        }
        game.settle_dealt_stats(true);
        assert_eq!(
            game.stats.get("custom", "minecraft:damage_dealt_absorbed"),
            40
        );
    });
}

/// `LivingEntity.hurtServer` gets a sleeper up before the damage: a hit through the game's own
/// funnel at once, and one the player's own tick dealt when the game next looks at the sleeper.
/// A hit the player is immune to never reaches that step.
#[test]
#[ignore = "daily"]
fn a_hit_gets_a_sleeper_out_of_bed_unless_it_is_refused() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.world.day_time = 18000;
    let head = place_bed(&mut game, 2, "minecraft:red_bed");
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 64.0, 3.5)).unwrap());

    game.try_sleep(head);
    assert_eq!(game.sleeping, Some(head), "the player lay down");
    game.player.as_mut().unwrap().invulnerable = true;
    game.hurt_player_by("minecraft:generic", 2.0);
    assert_eq!(game.sleeping, Some(head), "a refused hit lets them sleep");

    let player = game.player.as_mut().unwrap();
    player.invulnerable = false;
    let before = player.health.health();
    game.hurt_player_by("minecraft:generic", 2.0);
    let player = game.player.as_ref().unwrap();
    assert!(player.health.health() < before, "the hit landed");
    assert_eq!(game.sleeping, None, "and got the player up");

    // The next night, starving in bed. The level's tick frees the bed first.
    game.free_left_beds();
    game.try_sleep(head);
    assert_eq!(game.sleeping, Some(head), "back in bed");
    let rules = game.world.health_rules;
    let player = game.player.as_mut().unwrap();
    // The first hit's cooldown would swallow a weaker one.
    player.health.hurt.cooldown = 0;
    player.health.food.food = 0;
    player.health.food.saturation = 0.0;
    player.health.food.exhaustion = 5.0;
    player.health.food.timer = 79;
    let before = player.health.health();
    player
        .food_tick(
            &game.loop_context,
            crate::game::entity::damage_level_of!(game),
            &game.health_resources,
            rules,
        )
        .unwrap();
    assert!(player.health.health() < before, "starvation hurt");
    game.tick_sleep();
    assert_eq!(game.sleeping, None, "starvation got the player up");
}
