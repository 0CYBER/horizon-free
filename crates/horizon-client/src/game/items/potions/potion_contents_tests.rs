//! `AbstractThrownPotion.onHit` reads the stack's whole `potion_contents`: the
//! potion's effects and the stack's `custom_effects`, the colour they mix to
//! (or `custom_color`) and its `potion_duration_scale`.
use super::*;
use crate::game::game_tests::tests::server_game;
use horizon_client::motion::PlayerMotion;

/// A server's game with a player standing at the origin's block.
fn player_game(resources: &mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'_> {
    let mut game = server_game(resources);
    add_player(&mut game);
    game
}

fn add_player(game: &mut Game<'_>) {
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    // A fixed name: no generated horizon-player.txt in the working directory.
    game.options.player_name = Some("PotionContents".into());
    game.build_registries();
    game.set_allow_commands(true);
}

/// A stack with `custom_effects` of `(effect, duration, amplifier)` on top of
/// whatever potion it carries, as `PotionContents.customEffects`.
fn with_custom_effects(mut stack: ItemStack, effects: &[(&str, i32, i32)]) -> ItemStack {
    let list = effects
        .iter()
        .map(|(id, duration, amp)| {
            Tag::compound([
                ("id", Tag::String(format!("minecraft:{id}").as_str().into())),
                ("duration", Tag::Int(*duration)),
                ("amplifier", Tag::Int(*amp)),
            ])
        })
        .collect();
    stack
        .data_mut()
        .potion_extra
        .push(("custom_effects".into(), Tag::List(list)));
    stack
}

/// `ThrownSplashPotion.onHitAsPotion` over `PotionContents.getAllEffects` and
/// `PotionContents.getColor`: a swiftness potion carrying a custom poison
/// effect lands both, each for `(int)(scale * d * durationScale + 0.5)` of its
/// ticks, and the splash's hundred spell particles are drawn in the contents'
/// `custom_color`.
#[test]
#[ignore = "daily"]
fn a_splash_potion_applies_its_custom_effects_and_duration_scale() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    let mut stack = with_custom_effects(
        ItemStack::new("minecraft:splash_potion", 1).with_potion("minecraft:swiftness"),
        &[("poison", 900, 0)],
    );
    stack.data_mut().set_other(
        "minecraft:potion_duration_scale",
        Some(Tag::Float(0.125f32.to_bits())),
    );
    stack
        .data_mut()
        .potion_extra
        .push(("custom_color".into(), Tag::Int(0x0020_4080)));
    game.particles.requested = Some(Vec::new());
    let at = Vec3::new(0.5, 64.0, 0.5);
    game.splash(
        &stack,
        at,
        None,
        None,
        0,
        &PotionOwner::default(),
        true,
        Vec3::ZERO,
    );
    let effects = &game.potions.effects;
    // The potion's 3600 ticks and the custom effect's 900, both at 0.125.
    assert_eq!(
        effects.get("speed").map(|e| e.duration),
        Some(450),
        "the potion's own effect, scaled"
    );
    assert_eq!(
        effects.get("poison").map(|e| e.duration),
        Some(113),
        "the custom effect, scaled"
    );
    let spell: Vec<[f32; 4]> = game
        .particles
        .requested
        .as_ref()
        .unwrap()
        .iter()
        .filter(|(o, ..)| o.ty == ParticleType::Effect)
        .map(|(o, ..)| o.color)
        .collect();
    assert_eq!(spell.len(), 100, "the splash's spell particles");
    for c in spell {
        // 0x204080, brightened by each particle's own 0.75 to 1.
        assert!(
            (c[0] * 2.0 - c[1]).abs() < 1.0e-4 && (c[1] * 2.0 - c[2]).abs() < 1.0e-4,
            "{c:?}"
        );
    }
}

/// `ThrownLingeringPotion.onHitAsPotion` with `AreaEffectCloud.applyComponentsFromItemStack`:
/// contents with only custom effects still make a cloud, in their colour, and
/// it sprays them at the stack's `potion_duration_scale` (1.0 here, over the
/// lingering potion's own 0.25).
#[test]
#[ignore = "daily"]
fn a_lingering_potion_of_custom_effects_makes_its_cloud() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    let mut stack = with_custom_effects(
        ItemStack::new("minecraft:lingering_potion", 1),
        &[("poison", 900, 0)],
    );
    stack
        .data_mut()
        .potion_extra
        .push(("custom_color".into(), Tag::Int(0x0012_3456)));
    stack.data_mut().set_other(
        "minecraft:potion_duration_scale",
        Some(Tag::Float(1.0f32.to_bits())),
    );
    game.splash(
        &stack,
        Vec3::new(0.5, 64.0, 0.5),
        None,
        None,
        0,
        &PotionOwner::default(),
        true,
        Vec3::ZERO,
    );
    assert_eq!(
        game.breath_clouds.len(),
        1,
        "a cloud for custom-only contents"
    );
    let cloud = game.breath_clouds[0].potion.as_ref().unwrap();
    assert_eq!(cloud.effects, vec![("poison", 900, 0)]);
    assert_eq!(cloud.settings.duration_scale, 1.0);
    let particle = cloud.particle();
    assert_eq!(particle.ty, ParticleType::EntityEffect);
    assert_eq!(
        particle.color,
        [
            0x12 as f32 / 255.0,
            0x34 as f32 / 255.0,
            0x56 as f32 / 255.0,
            1.0
        ],
        "the cloud's particles are drawn in the contents' colour"
    );
}

#[test]
#[ignore = "daily"]
fn water_teleports_an_invulnerable_enderman_only_for_a_creative_thrower() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    game.player.as_mut().unwrap().entity_id = 41;
    let owner = PotionOwner {
        player: true,
        entity: 41,
        ..Default::default()
    };
    let water = ItemStack::new("minecraft:splash_potion", 1).with_potion("minecraft:water");
    let at = Vec3::new(0.0, 64.0, 0.0);
    // Provide a landing surface below every possible teleport destination.
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    for x in -2..2 {
        for z in -2..2 {
            game.world.chunks.insert(
                (x, z),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(x, z)),
            );
        }
    }
    for x in -32..32 {
        for z in -32..32 {
            game.world.set(x, 30, z, stone).unwrap();
        }
    }
    let kind = game
        .res
        .mob_types()
        .get("minecraft:enderman")
        .unwrap()
        .clone();
    for (creative, cooldown) in [(false, false), (true, false), (true, true)] {
        game.creative = creative;
        let mut mob = Mob::new(42, kind.clone(), at, 0.0);
        mob.invulnerable_flag = true;
        if cooldown {
            mob.invulnerable = 20;
            mob.last_hurt = 1.0;
        }
        game.mobs.push(mob);
        game.splash(&water, at, Some(at), None, 3, &owner, true, Vec3::ZERO);
        game.settle_hurt_teleports().unwrap();
        let mob = game.mobs.pop().unwrap();
        assert_eq!(mob.health, if creative && !cooldown { 39.0 } else { 40.0 });
        assert_eq!(mob.position != at, creative, "cooldown {cooldown}");
    }
}

/// `AbstractThrownPotion.affectEntitiesAround` with `Axolotl.rehydrate`:
/// water refills an axolotl's air by 1800 once, not once per copy of the
/// `#rehydrates_axolotls` check.
#[test]
#[ignore = "daily"]
fn a_water_potion_refills_an_axolotl_once() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    assert!(game.run_command(
        "summon minecraft:axolotl 0.5 64 0.5 {NoAI:1b,PersistenceRequired:1b,Silent:1b}"
    ));
    game.mobs[0].air = 0;
    let water = ItemStack::new("minecraft:splash_potion", 1).with_potion("minecraft:water");
    game.splash(
        &water,
        Vec3::new(0.5, 64.0, 0.5),
        None,
        None,
        0,
        &PotionOwner::default(),
        true,
        Vec3::ZERO,
    );
    assert_eq!(game.mobs[0].air, 1800, "one rehydrate, capped at the max");
}

/// `PotionContents.is(PotionTags.DOUSES_FIRE)` needs `isPotionWithoutCustomEffects`:
/// water carrying a custom effect leaves a lit campfire alone, while plain
/// water still puts it out.
#[test]
#[ignore = "daily"]
fn a_water_potion_with_custom_effects_does_not_douse_fire() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let pos = [2, 4, 3];
    let campfire = game
        .pack
        .assets
        .registry
        .default_state("minecraft:campfire")
        .unwrap();
    game.world.set(pos[0], pos[1], pos[2], campfire).unwrap();
    let lit = |game: &Game<'_>| {
        game.pack
            .assets
            .registry
            .state(game.world.block(pos[0], pos[1], pos[2]))
            .and_then(|s| s.properties.get("lit"))
            .is_some_and(|v| v == "true")
    };
    assert!(lit(&game), "the campfire starts lit");
    // The potion hits the top of the block under the campfire, so the cell
    // `AbstractThrownPotion.douseFire` looks at first is the campfire's.
    let hit = Some(([2, 3, 3], Direction::Up));
    let at = Vec3::new(2.5, 3.5, 3.5);
    let throw = |game: &mut Game<'_>, stack: &ItemStack| {
        game.splash(
            stack,
            at,
            None,
            hit,
            0,
            &PotionOwner::default(),
            true,
            Vec3::ZERO,
        )
    };
    let water = ItemStack::new("minecraft:splash_potion", 1).with_potion("minecraft:water");
    throw(
        &mut game,
        &with_custom_effects(water.clone(), &[("slowness", 1800, 0)]),
    );
    assert!(
        lit(&game),
        "water with custom effects is not in #douses_fire"
    );
    throw(&mut game, &water);
    assert!(!lit(&game), "plain water puts the campfire out");
}

/// `AreaEffectCloud.serverTick` takes its victims through
/// `getEntitiesOfClass(LivingEntity, box)`, which skips spectators
/// (`EntitySelector.NO_SPECTATORS`): a spectator in a lingering cloud gets
/// none of its effect and leaves its radius to `radiusPerTick` alone, while a
/// survival player in the same spot is dosed and costs it `radiusOnUse`.
#[test]
#[ignore = "daily"]
fn a_lingering_cloud_skips_a_spectator() {
    use horizon_client::command::args::GameMode;
    let mut resources = None;
    let mut game = player_game(&mut resources);
    game.mode = GameMode::Spectator;
    let stack =
        ItemStack::new("minecraft:lingering_potion", 1).with_potion("minecraft:night_vision");
    game.splash(
        &stack,
        Vec3::new(0.5, 64.0, 0.5),
        None,
        None,
        0,
        &PotionOwner::default(),
        true,
        Vec3::ZERO,
    );
    assert_eq!(game.breath_clouds.len(), 1, "the lingering cloud");
    let radius = |game: &Game<'_>| game.breath_clouds[0].radius;
    let shrink = game.breath_clouds[0]
        .potion
        .as_ref()
        .unwrap()
        .radius_per_tick;
    let start = radius(&game);
    // The first dose falls at age 10, the end of the cloud's wait.
    for _ in 0..LINGERING_WAIT {
        game.tick_potion_clouds();
    }
    assert!(
        game.potions.effects.get("night_vision").is_none(),
        "a spectator gets no effect"
    );
    assert!(
        game.breath_clouds[0]
            .potion
            .as_ref()
            .unwrap()
            .victims
            .is_empty(),
        "a spectator takes no reapplication slot"
    );
    // Waiting, it keeps its radius; age 10 is its first tick of `radiusPerTick`.
    let ticked = start + shrink;
    assert!(
        (radius(&game) - ticked).abs() < 1.0e-4,
        "only radiusPerTick, not radiusOnUse: {} vs {ticked}",
        radius(&game)
    );
    // The same player in survival is dosed at the next five-tick mark.
    game.mode = GameMode::Survival;
    let before = radius(&game);
    for _ in 0..5 {
        game.tick_potion_clouds();
    }
    assert!(
        game.potions.effects.get("night_vision").is_some(),
        "a survival player is dosed"
    );
    assert!(
        (radius(&game) - (before + shrink * 5.0 - 0.5)).abs() < 1.0e-4,
        "and the dose costs radiusOnUse: {} vs {}",
        radius(&game),
        before + shrink * 5.0 - 0.5
    );
}

/// `AreaEffectCloud.serverTick` takes a victim only when at least one of
/// its effects `canBeAffected` it: a player none of the cloud's effects can
/// affect (here a mod denies the cloud's effect for the player) standing in
/// a lingering cloud takes no victim slot and costs no `radiusOnUse`, while
/// an affectable mob in the same cloud is dosed and costs it.
#[test]
#[ignore = "daily"]
fn a_lingering_cloud_skips_a_player_no_effect_can_affect() {
    use mod_api::{EffectApplicable, Hooks, MobEffectApplicableEvent, ModEntry, ServerHost};

    struct DenyPlayer(i32);
    #[mod_api::__subscriptions]
    impl Hooks for DenyPlayer {
        fn mob_effect_applicable(
            &self,
            _: &mut dyn ServerHost,
            event: &mut MobEffectApplicableEvent,
        ) -> Option<EffectApplicable> {
            (event.entity.entity().id() == self.0 as u32).then_some(EffectApplicable::Deny)
        }
    }

    // Mods are asked by effect key, which `server_game` does not resolve.
    crate::game::native_entity_refs::tests::with_game(|game| {
        add_player(game);
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.mode = horizon_client::command::args::GameMode::Survival;
        let stack =
            ItemStack::new("minecraft:lingering_potion", 1).with_potion("minecraft:night_vision");
        game.splash(
            &stack,
            Vec3::new(0.5, 64.0, 0.5),
            None,
            None,
            0,
            &PotionOwner::default(),
            true,
            Vec3::ZERO,
        );
        assert_eq!(game.breath_clouds.len(), 1, "the lingering cloud");
        let radius = |game: &Game<'_>| game.breath_clouds[0].radius;
        let shrink = game.breath_clouds[0]
            .potion
            .as_ref()
            .unwrap()
            .radius_per_tick;
        let start = radius(game);
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(9001, kind, Vec3::new(1.5, 64.0, 0.5), 0.0));
        let player_id = game.player.as_ref().unwrap().entity_id;
        let mods: mod_api::Mods = vec![ModEntry::new(
            "deny-cloud-player",
            Box::new(DenyPlayer(player_id)),
        )]
        .into();
        // The first dose falls at age 10, the end of the cloud's wait.
        mod_platform::testing::with_mods(mods, || {
            for _ in 0..LINGERING_WAIT {
                game.tick_potion_clouds();
            }
        });
        assert!(
            game.potions.effects.get("night_vision").is_none(),
            "the denied player gets no effect"
        );
        assert!(
            game.mobs[0].has_effect(mob_effect_id("night_vision").unwrap()),
            "the mob is dosed"
        );
        let victims = &game.breath_clouds[0].potion.as_ref().unwrap().victims;
        assert_eq!(
            victims.len(),
            1,
            "only one victim takes a reapplication slot"
        );
        assert!(
            matches!(victims[0].0, Victim::Mob(9001)),
            "the mob is the victim, not the denied player"
        );
        // Age 10 is the cloud's first tick of `radiusPerTick`, and the mob's
        // dose costs `radiusOnUse`; the denied player costs nothing.
        let ticked = start + shrink - 0.5;
        assert!(
            (radius(game) - ticked).abs() < 1.0e-4,
            "only the mob's dose costs radiusOnUse: {} vs {ticked}",
            radius(game)
        );
    });
}

/// A stack whose `custom_effects` carry `MobEffectInstance.Details`' flags:
/// `(effect, duration, [(flag, value)])`, each flag a byte as `/give` writes it.
fn with_flagged_effects(mut stack: ItemStack, effects: &[(&str, i32, &[(&str, i8)])]) -> ItemStack {
    let list = effects
        .iter()
        .map(|(id, duration, flags)| {
            let mut tag = Tag::compound([
                ("id", Tag::String(format!("minecraft:{id}").as_str().into())),
                ("duration", Tag::Int(*duration)),
            ]);
            if let Tag::Compound(map) = &mut tag {
                for (flag, value) in *flags {
                    map.insert((*flag).into(), Tag::Byte(*value));
                }
            }
            tag
        })
        .collect();
    stack
        .data_mut()
        .potion_extra
        .push(("custom_effects".into(), Tag::List(list)));
    stack
}

/// The player's `(ambient, show_particles, show_icon, duration)` for an effect.
fn flags(game: &Game<'_>, id: &str) -> Option<(bool, bool, bool, i32)> {
    game.potions
        .effects
        .get(id)
        .map(|e| (e.ambient, e.visible, e.show_icon, e.duration))
}

/// `PotionContents.onConsume` adds each custom effect as `withScaledDuration`'s copy, so a
/// drunk potion keeps the flags `MobEffectInstance.Details.MAP_CODEC` read: `show_icon`
/// follows `show_particles` when absent, and an explicit one stands apart from it (#20816).
#[test]
#[ignore = "daily"]
fn a_drunk_potion_keeps_its_custom_effects_flags() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    let stack = with_flagged_effects(
        ItemStack::new("minecraft:potion", 1),
        &[
            ("speed", 600, &[("show_particles", 0)]),
            ("haste", 600, &[("ambient", 1), ("show_icon", 0)]),
            ("jump_boost", 600, &[]),
        ],
    );
    assert!(game.finish_drinking(0, &stack));
    assert_eq!(flags(&game, "speed"), Some((false, false, false, 600)));
    assert_eq!(flags(&game, "haste"), Some((true, true, false, 600)));
    assert_eq!(flags(&game, "jump_boost"), Some((false, true, true, 600)));
}

/// `Consumable.startConsuming`: a drink that takes no time is drunk by the click itself, with its
/// own effects, and no use begins.
#[test]
#[ignore = "daily"]
fn a_drink_that_takes_no_time_is_drunk_by_the_click() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    for (item, effect, left) in [
        ("minecraft:potion", "speed", Some("minecraft:glass_bottle")),
        ("minecraft:ominous_bottle", "bad_omen", None),
    ] {
        let mut stack = with_flagged_effects(ItemStack::new(item, 1), &[("speed", 600, &[])]);
        let seconds = Tag::Float(0.0_f32.to_bits());
        stack.data_mut().set_other(
            "minecraft:consumable",
            Some(Tag::compound([("consume_seconds", seconds)])),
        );
        *game.held_mut() = Some(stack.clone());
        assert!(game.use_potion_item(&stack).unwrap(), "{item}");
        assert_eq!(game.using, None, "{item}");
        assert!(flags(&game, effect).is_some(), "{item}");
        assert_eq!(game.held().map(|stack| &*stack.item), left, "{item}");
    }
}

/// `Arrow.doPostHurtEffects` gives `PotionContents.forEachEffect`'s scaled copies: a tipped
/// arrow's custom effect lasts an eighth and keeps its ambient, particle and icon flags.
#[test]
#[ignore = "daily"]
fn a_tipped_arrow_keeps_its_custom_effects_flags() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    let mut arrow = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        Vec3::new(0.5, 65.0, 0.5),
        None,
    );
    arrow.arrow.as_mut().unwrap().pickup_item = with_flagged_effects(
        ItemStack::new("minecraft:tipped_arrow", 1),
        &[("speed", 800, &[("ambient", 1), ("show_particles", 0)])],
    );
    game.arrow_post_hurt_effects(&arrow, Who::Player);
    assert_eq!(flags(&game, "speed"), Some((true, false, false, 100)));
}

/// `ThrownSplashPotion.onHitAsPotion` builds `new MobEffectInstance(effect, duration,
/// amplifier, ambient, visible)`: ambient and particles are kept, and the icon shows exactly
/// when the particles do, whatever `show_icon` the stack says.
#[test]
#[ignore = "daily"]
fn a_splash_potion_keeps_ambient_and_particles_and_ties_the_icon_to_them() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    let stack = with_flagged_effects(
        ItemStack::new("minecraft:splash_potion", 1),
        &[
            ("speed", 900, &[("show_particles", 0), ("show_icon", 1)]),
            ("haste", 900, &[("ambient", 1), ("show_icon", 0)]),
        ],
    );
    game.splash(
        &stack,
        Vec3::new(0.5, 64.0, 0.5),
        None,
        None,
        0,
        &PotionOwner::default(),
        true,
        Vec3::ZERO,
    );
    assert_eq!(flags(&game, "speed"), Some((false, false, false, 900)));
    assert_eq!(flags(&game, "haste"), Some((true, true, true, 900)));
}

/// A harming splash hurts its player, whose shoulder parrot comes off
/// inside that hurt (`Player.hurtServer` offset 48). The splash gathered
/// its mob targets before the player pass, as vanilla does, so the
/// just-released parrot is not a target of the same splash.
#[test]
#[ignore = "daily"]
fn a_harming_splash_spares_the_shoulder_parrot_it_just_released() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    game.set_game_mode(horizon_client::command::args::GameMode::Survival);
    game.world.game_time = 100;
    let parrot = Tag::compound([("id", Tag::String("minecraft:parrot".into()))]);
    game.level.player_extra = Some(Tag::compound([("ShoulderEntityLeft", parrot)]));
    let stack = ItemStack::new("minecraft:splash_potion", 1).with_potion("minecraft:harming");
    game.splash(
        &stack,
        Vec3::new(0.5, 64.0, 0.5),
        None,
        None,
        0,
        &PotionOwner::default(),
        true,
        Vec3::ZERO,
    );
    assert!(
        game.player.as_ref().unwrap().health.health() < 20.0,
        "the splash hurt the player"
    );
    assert!(
        game.level
            .player_extra
            .as_ref()
            .and_then(|e| e.get("ShoulderEntityLeft"))
            .is_none_or(|t| matches!(t, Tag::Compound(c) if c.is_empty())),
        "the parrot came off inside the hurt"
    );
    let back = game
        .mobs
        .iter()
        .find(|m| !m.removed && m.species() == horizon_client::mobs::Species::Parrot)
        .expect("the parrot is back in the world");
    assert_eq!(
        back.health, back.attrs.max_health,
        "the same splash did not also hit the parrot it released"
    );
}

/// `Consumable.onConsume` runs every `ConsumableListener` the stack carries, whatever the item.
#[test]
#[ignore = "daily"]
fn any_consumed_item_gives_its_potion_and_bad_omen() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    let seconds = Tag::Float(0.0_f32.to_bits());
    let instant = Tag::compound([("consume_seconds", seconds)]);
    let mut stick = with_custom_effects(ItemStack::new("minecraft:stick", 1), &[("speed", 600, 1)]);
    let data = stick.data_mut();
    data.set_other("minecraft:consumable", Some(instant));
    data.ominous_amplifier = Some(2);
    let slot = game.selected;
    game.inventory[slot] = Some(stick);
    let info = game.items().get("minecraft:stick").unwrap().clone();
    assert!(game.start_eating(&info));
    assert!(game.inventory[slot].is_none());
    assert_eq!(game.potions.effects.amplifier("speed"), Some(1));
    assert_eq!(game.potions.effects.amplifier("bad_omen"), Some(2));

    // A potion and an ominous bottle each give what the other's component holds.
    let speed = |item: &str| with_custom_effects(ItemStack::new(item, 1), &[("speed", 600, 1)]);
    let mut potion = speed("minecraft:potion");
    potion.data_mut().ominous_amplifier = Some(2);
    for (stack, omen) in [(potion, 2), (speed("minecraft:ominous_bottle"), 0)] {
        game.potions.effects.list.clear();
        assert!(game.finish_drinking(slot, &stack));
        assert_eq!(game.potions.effects.amplifier("speed"), Some(1));
        assert_eq!(game.potions.effects.amplifier("bad_omen"), Some(omen));
    }

    game.potions.effects.list.clear();
    let mut bottle = ItemStack::new("minecraft:ominous_bottle", 1);
    bottle.data_mut().set_other(
        "!minecraft:ominous_bottle_amplifier",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert!(game.finish_drinking(slot, &bottle));
    assert_eq!(game.potions.effects.amplifier("bad_omen"), None);
}

/// A drunk potion leaves its own `use_remainder`.
#[test]
#[ignore = "daily"]
fn a_drunk_potion_leaves_its_own_remainder() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    let slot = game.selected;
    let bowl = Tag::compound([("id", Tag::String("minecraft:bowl".into()))]);
    let none = Tag::compound(Vec::<(&str, Tag)>::new());
    for (patch, left) in [
        (None, Some("minecraft:glass_bottle")),
        (
            Some(("minecraft:use_remainder", bowl)),
            Some("minecraft:bowl"),
        ),
        (Some(("!minecraft:use_remainder", none)), None),
    ] {
        let mut stack = ItemStack::new("minecraft:potion", 1);
        if let Some((name, value)) = patch {
            stack.data_mut().set_other(name, Some(value));
        }
        game.inventory[slot] = Some(stack.clone());
        assert!(game.finish_drinking(slot, &stack));
        assert_eq!(game.inventory[slot].as_ref().map(|s| &*s.item), left);
    }
}
