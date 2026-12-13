//! `CombatTracker.getDeathMessage` details: the damage type's own message key
//! (a trident is not an arrow), `getFallMessage`'s comparison of display names,
//! and the intentional-game-design link's click and hover.
use super::*;
use crate::game::native_machines::tests::server_game;
use horizon_client::mobs::{Mob, Who};
use horizon_client::motion::PlayerMotion;
use horizon_client::projectiles::{Hit, Projectile, ProjectileKind};
use horizon_core::geometry::Vec3;

/// A tamed wolf of the local player, killed by a drowned's trident: the owner
/// is told `death.attack.trident` ("was impaled by"), not the arrow's message.
#[test]
#[ignore = "daily"]
fn a_trident_kills_with_the_trident_message() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.options.dedicated = None;
    game.build_registries();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    let owner = [0, 0, 0, 1];
    game.level.player_uuid = Some(owner);
    let drowned = game
        .res
        .mob_types()
        .get("minecraft:drowned")
        .unwrap()
        .clone();
    game.mobs
        .push(Mob::new(90, drowned, Vec3::new(5.5, 64.0, 0.5), 0.0));
    let wolf = game.res.mob_types().get("minecraft:wolf").unwrap().clone();
    let mut pet = Mob::new(91, wolf, Vec3::new(0.5, 64.0, 0.5), 0.0);
    pet.health = 1.0;
    pet.extra.tame = true;
    pet.extra.owner = Some(owner);
    game.mobs.push(pet);
    game.chat_capture = Some(Vec::new());
    let trident = Projectile::new(
        ProjectileKind::Trident { critical: false },
        Vec3::new(0.5, 64.0, 0.5),
        Some(Who::Mob(90)),
    );
    game.projectile_hit(
        &trident,
        Hit::Entity {
            who: Who::Mob(91),
            at: trident.position,
        },
    )
    .unwrap();
    let pet = game.mobs.iter().find(|m| m.id == 91).unwrap().clone();
    assert!(!pet.alive(), "the trident's 8 damage must kill a wolf at 1");
    // A real projectile is the direct entity, named by the damage type.
    assert_eq!(pet.last_direct, None);
    let view = game.damage_view(pet.last_damage.unwrap().0);
    assert_eq!(view.direct.as_ref().unwrap().kind, "minecraft:trident");
    assert!(!view.is_direct, "the trident is not its owner");
    // TamableAnimal.die tells the owner how it died.
    game.tell_owner_pet_died(&pet, None);
    let said = game.chat_capture.take().unwrap_or_default();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(
        said[0].translation_key(),
        Some("death.attack.trident"),
        "{}",
        said[0].plain()
    );
}

/// `DamageSources.fireball(fireball, owner)`: a fireball nobody shot hurts
/// with `unattributed_fireball` (message id `onFire`), an owned one's type
/// is `fireball` — on the player as on a mob.
#[test]
#[ignore = "daily"]
fn a_fireball_without_an_owner_hits_the_player_as_unattributed() {
    for (owner, expected) in [
        (None, "death.attack.onFire"),
        (Some(Who::Mob(90)), "death.attack.fireball"),
    ] {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.build_registries();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        if owner.is_some() {
            let blaze = game.res.mob_types().get("minecraft:blaze").unwrap().clone();
            game.mobs
                .push(Mob::new(90, blaze, Vec3::new(5.5, 64.0, 0.5), 0.0));
        }
        let ball = Projectile::new(
            ProjectileKind::SmallFireball,
            Vec3::new(0.5, 64.0, 0.5),
            owner,
        );
        game.projectile_hit(
            &ball,
            Hit::Entity {
                who: Who::Player,
                at: ball.position,
            },
        )
        .unwrap();
        let player = game.player.as_ref().unwrap();
        assert!(player.health.health() < 20.0, "the fireball's 5 must land");
        let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
        game.record_combat(&events);
        let text = game.combat_death_message_for(Text::literal("Victim"));
        assert_eq!(
            text.translation_key(),
            Some(expected),
            "{}",
            text.plain()
        );
    }
}

/// `CombatTracker.getFallMessage` compares display names: two unnamed zombies
/// are the same attacker, so the last blow finishes the fall. The killing blow
/// is a `fall` an entity caused, as `/damage <target> minecraft:fall from
/// <zombie>` builds one.
#[test]
#[ignore = "daily"]
fn two_unnamed_zombies_are_the_same_attacker() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    let knock_off = game
        .health_resources
        .damage
        .id("minecraft:mob_attack")
        .unwrap();
    let fall = game.health_resources.damage.id("minecraft:fall").unwrap();
    let zombie = game
        .res
        .mob_types()
        .get("minecraft:zombie")
        .unwrap()
        .clone();
    for id in [41, 42] {
        game.mobs
            .push(Mob::new(id, zombie.clone(), Vec3::new(3.5, 64.0, 0.5), 0.0));
    }
    let hit = |source, amount| {
        vec![MotionEvent::Health(HealthEvent::RecordedDamage {
            source,
            amount,
        })]
    };
    // Zombie 41 knocks the player off; the fall is 8 blocks; zombie 42, of the
    // same type and unnamed, lands a fall hit on the way down.
    game.note_attacker("minecraft:mob_attack", 41);
    game.record_combat(&hit(knock_off, 1.0));
    game.player.as_mut().unwrap().fall_distance = 8.0;
    game.record_combat(&hit(fall, 8.0));
    game.note_attacker("minecraft:fall", 42);
    game.record_combat(&hit(fall, 1.0));
    let text = game.combat_death_message_for(Text::literal("Victim"));
    assert_eq!(
        text.translation_key(),
        Some("death.fell.finish"),
        "{}",
        text.plain()
    );
}

/// `bad_respawn_point` is an intentional game design: the bracketed link opens
/// the bug tracker and shows `MCPE-28723`, on the death screen as in chat.
#[test]
#[ignore = "daily"]
fn the_bad_respawn_point_link_carries_its_click_and_hover() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    let source = game
        .health_resources
        .damage
        .id("minecraft:bad_respawn_point")
        .unwrap();
    game.record_combat(&[MotionEvent::Health(HealthEvent::RecordedDamage {
        source,
        amount: 5.0,
    })]);
    let text = game.combat_death_message_for(Text::literal("Victim"));
    assert_eq!(
        text.translation_key(),
        Some("death.attack.badRespawnPoint.message"),
        "{}",
        text.plain()
    );
    let component = text.component();
    let link = &component["with"][1];
    // `ComponentUtils.wrapInSquareBrackets`: the brackets are the translatable
    // `chat.square_brackets` around the link text, not literal characters.
    assert_eq!(link["translate"], "chat.square_brackets");
    assert_eq!(
        link["with"][0]["translate"],
        "death.attack.badRespawnPoint.link"
    );
    assert_eq!(link["click_event"]["action"], "open_url");
    assert_eq!(
        link["click_event"]["url"],
        "https://bugs.mojang.com/browse/MCPE-28723"
    );
    assert_eq!(link["hover_event"]["action"], "show_text");
    assert_eq!(link["hover_event"]["value"]["text"], "MCPE-28723");
    // What the death screen's `ClickableStyleFinder` reads: the bracketed
    // text's own spans.
    let clickable: String = text
        .spans
        .iter()
        .filter(|s| s.style.click.is_some())
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(clickable, "[Intentional Game Design]");
}

/// `ServerPlayer.onEnterCombat` / `onLeaveCombat`: in a guest's turn the
/// transitions queue the enter packet (unit) and, once 300 ticks pass
/// without a hit, the end packet with the fight's duration
/// (`combatEndTime - combatStartTime`). The host's own player queues
/// nothing: it has no connection, and the integrated client's handlers are
/// no-ops.
#[test]
#[ignore = "daily"]
fn combat_enter_and_leave_queue_their_packets_for_the_acting_guest() {
    use horizon_protocol::packets::play::Clientbound as C;
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    let zombie = game
        .res
        .mob_types()
        .get("minecraft:zombie")
        .unwrap()
        .clone();
    game.mobs
        .push(Mob::new(41, zombie, Vec3::new(3.5, 64.0, 0.5), 0.0));
    let attack = game
        .health_resources
        .damage
        .id("minecraft:mob_attack")
        .unwrap();
    let fall = game.health_resources.damage.id("minecraft:fall").unwrap();
    let hit = |source, amount| {
        vec![MotionEvent::Health(HealthEvent::RecordedDamage {
            source,
            amount,
        })]
    };
    game.lan_acting = Some(7);
    game.world.game_time = 10;
    game.note_attacker("minecraft:mob_attack", 41);
    game.record_combat(&hit(attack, 1.0));
    assert!(
        matches!(&game.guest_packets[..], [C::PlayerCombatEnter(_)]),
        "{:?}",
        game.guest_packets.len()
    );
    // A second hit in the same fight sends no second enter.
    game.world.game_time = 20;
    game.note_attacker("minecraft:mob_attack", 41);
    game.record_combat(&hit(attack, 1.0));
    assert_eq!(game.guest_packets.len(), 1);
    // 301 ticks after the last hit, the next recorded damage rechecks the
    // tracker first (`recordDamage`'s `recheckStatus`): the fight that
    // started at tick 10 ends at 321, a duration of 311.
    game.world.game_time = 321;
    game.record_combat(&hit(fall, 1.0));
    assert!(matches!(
        &game.guest_packets[1],
        C::PlayerCombatEnd(p) if p.duration == 311
    ));
    // The host's own player has no guest queue to fill.
    game.guest_packets.clear();
    game.lan_acting = None;
    game.world.game_time = 400;
    game.note_attacker("minecraft:mob_attack", 41);
    game.record_combat(&hit(attack, 1.0));
    assert!(game.guest_packets.is_empty());
}

/// `FallLocation.getCurrentFallLocation`: with no climbable underfoot the fall is a
/// water fall exactly when `Entity.isInWater` — the `wasTouchingWater` flag — says so,
/// not when the feet block holds water.
#[test]
#[ignore = "daily"]
fn a_fall_into_water_reads_the_touching_water_flag() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.options.dedicated = Some(Vec::new());
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
    let level = game.level("minecraft:overworld").unwrap();
    let water = game
        .pack
        .assets
        .registry
        .default_state("minecraft:water")
        .unwrap();
    assert_eq!(
        game.level_set_block(
            level,
            [0, 64, 0],
            water,
            mod_api::BlockUpdateFlags::NEIGHBORS
        ),
        Ok(true)
    );
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    game.player.as_mut().unwrap().fall_distance = 8.0;
    // Water at the feet but the flag clear: not a water fall.
    assert_eq!(game.fall_location(), (None, 8.0));
    game.player.as_mut().unwrap().fluids.was_touching_water = true;
    assert_eq!(game.fall_location(), (Some("water"), 8.0));
}
