use super::*;

/// A mob of a real type, from the extracted data (`entity-types.json`), so the
/// `undead`, `MobCategory` and species facts are the ones the game has.
fn mob(types: &MobTypes, id: &str) -> Mob {
    let kind = Arc::new(types.types.get(id).expect(id).clone());
    Mob::new(1, kind, Vec3::new(0.0, 64.0, 0.0), 0.0)
}
/// `LivingEntity.addEffect` asks `canBeAffected` before it stores anything: an
/// effect the mob's type refuses never joins the list, so the cloud on its head,
/// the `/effect` reply and an effect tick never see it. The refused ones are the
/// `immune_to_*` tags (`#minecraft:undead` for poison and regeneration), a silverfish's
/// infested and a slime's oozing, the classes that override the rule, and the
/// wither, whose `addEffect` refuses every effect.
#[test]
fn an_effect_the_mobs_type_refuses_is_never_added() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("entity-types.json").exists() {
        return;
    }
    let types = MobTypes::load_for_server(&root, &MobTypes::root_catalog(&root).unwrap()).unwrap();
    let refused = |id: &str, effect: &'static str| {
        let mut m = mob(&types, id);
        m.add_effect(effect, 200, 0);
        let listed = m.has_effect(effect);
        (listed, m.extra.effects.len())
    };
    // `#minecraft:undead` is in `immune_to_poison` and `immune_to_regeneration`: a zombie, a
    // skeleton and a phantom turn both poison and regeneration away.
    for undead in [
        "minecraft:zombie",
        "minecraft:skeleton",
        "minecraft:phantom",
        "minecraft:zombie_horse",
    ] {
        for effect in ["minecraft:poison", "minecraft:regeneration"] {
            assert_eq!(refused(undead, effect), (false, 0), "{undead} {effect}");
        }
        // Every other effect still lands on it.
        assert_eq!(refused(undead, "minecraft:strength"), (true, 1), "{undead}");
    }
    // The tag's other two effects, each refused by the one type in it.
    assert_eq!(
        refused("minecraft:silverfish", "minecraft:infested"),
        (false, 0)
    );
    assert_eq!(
        refused("minecraft:silverfish", "minecraft:poison"),
        (true, 1)
    );
    assert_eq!(refused("minecraft:slime", "minecraft:oozing"), (false, 0));
    // A magma cube is not in `immune_to_oozing`, so oozing takes.
    assert_eq!(
        refused("minecraft:magma_cube", "minecraft:oozing"),
        (true, 1)
    );
    // Spider.canBeAffected and CaveSpider's inheritance: poison is refused, and a
    // nautilus refuses it too (AbstractNautilus.canBeAffected), the zombie one
    // through the same override, an ordinary mob not at all.
    for spider in [
        "minecraft:spider",
        "minecraft:cave_spider",
        "minecraft:nautilus",
    ] {
        assert_eq!(refused(spider, "minecraft:poison"), (false, 0), "{spider}");
    }
    assert_eq!(refused("minecraft:cow", "minecraft:poison"), (true, 1));
    // WitherBoss.addEffect returns false: the boss takes no effect at all.
    for effect in [
        "minecraft:wither",
        "minecraft:strength",
        "minecraft:speed",
        "minecraft:poison",
    ] {
        assert_eq!(
            refused("minecraft:wither", effect),
            (false, 0),
            "wither {effect}"
        );
    }
    // WitherSkeleton.canBeAffected refuses the wither effect only, which a
    // zombie takes.
    assert_eq!(
        refused("minecraft:wither_skeleton", "minecraft:wither"),
        (false, 0)
    );
    assert_eq!(
        refused("minecraft:wither_skeleton", "minecraft:strength"),
        (true, 1)
    );
    assert_eq!(refused("minecraft:zombie", "minecraft:wither"), (true, 1));
    // Parched.canBeAffected: weakness only, slowness takes.
    assert_eq!(
        refused("minecraft:parched", "minecraft:weakness"),
        (false, 0)
    );
    assert_eq!(
        refused("minecraft:parched", "minecraft:slowness"),
        (true, 1)
    );
}

fn check_squid_damage_result(id: &str) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let types = MobTypes::load_for_server(&root, &MobTypes::root_catalog(&root).unwrap()).unwrap();
    let mut attacker = mob(&types, "minecraft:cow");
    attacker.id = 2;
    attacker.position = Vec3::new(4.0, 64.0, 4.0);
    assert!(attacker.alive());
    let by_cow = Damage {
        kind: DamageKind::Generic,
        ..Damage::mob(attacker.id, [4.0, 64.0, 4.0]).with_species(Species::Cow)
    };
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    // An unrelated parent's generic acceptance remains true.
    let mut cow = mob(&types, "minecraft:cow");
    assert!(cow.damage(level, 1.0, Damage::of(DamageKind::Generic)));
    assert_eq!(cow.health, 9.0);
    // A parent's existing rejection never reaches the subclass aftermath.
    let mut protected = mob(&types, id);
    protected.invulnerable_flag = true;
    assert!(!protected.damage(level, 1.0, by_cow));
    assert_eq!(protected.health, 10.0);
    if protected.species() == Species::GlowSquid {
        assert_eq!(aquatic::dark_ticks(&protected), 0);
    }
    for no_ai in [false, true] {
        for attributed in [true, false] {
            let mut victim = mob(&types, id);
            victim.no_ai = no_ai;
            assert_eq!(victim.health, 10.0);
            assert!(victim.ai.last_hurt_by.is_none());
            let source = if attributed {
                by_cow
            } else {
                Damage::of(DamageKind::Generic)
            };
            let accepted = victim.damage(level, 1.0, source);
            // Check the parent's state first: false must not roll back damage.
            assert_eq!(victim.health, 9.0);
            assert_eq!(
                victim.ai.last_hurt_by,
                attributed.then_some(Who::Mob(attacker.id))
            );
            if victim.species() == Species::GlowSquid {
                assert_eq!(
                    aquatic::dark_ticks(&victim),
                    if attributed { 100 } else { 0 }
                );
            }
            assert_eq!(accepted, attributed, "{id} NoAI={no_ai}");
        }
    }
}

#[test]
#[ignore = "daily"]
fn glow_squid_damage_result_keeps_parent_health_side_effect() {
    check_squid_damage_result("minecraft:glow_squid");
}

#[test]
#[ignore = "daily"]
fn squid_damage_result_keeps_parent_health_side_effect() {
    check_squid_damage_result("minecraft:squid");
}

/// Squid.hurtServer reports a hit only when a living entity dealt it, so
/// environmental damage leaves a glow squid glowing; a mob's blow dims it.
#[test]
fn only_a_mobs_blow_dims_a_glow_squid() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("entity-types.json").exists() {
        return;
    }
    let types = MobTypes::load_for_server(&root, &MobTypes::root_catalog(&root).unwrap()).unwrap();
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut burned = mob(&types, "minecraft:glow_squid");
    burned.health = 10.0;
    assert!(!burned.damage(level, 1.0, Damage::of(DamageKind::Campfire)));
    assert_eq!(burned.health, 9.0);
    assert_eq!(aquatic::dark_ticks(&burned), 0);
    let mut struck = mob(&types, "minecraft:glow_squid");
    struck.health = 10.0;
    assert!(struck.damage(level, 1.0, Damage::mob(2, [0.0, 64.0, 0.0])));
    assert_eq!(struck.health, 9.0);
    assert_eq!(aquatic::dark_ticks(&struck), 100);
}
