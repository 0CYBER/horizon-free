use super::*;
use crate::mobs::sensor_scan_tests::kind;
use crate::mobs::world::level_random;
use std::sync::Arc;

fn piglin() -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:piglin".into();
    k.species = Species::Piglin;
    Mob::new(1, kind, Vec3::ZERO, 0.0)
}

/// `AnimationUtils.animateCrossbowCharge`: the pulling arm turns from 0.4
/// to 0.85 over the crossbow's own charge duration, a partial tick at a
/// time.
#[test]
fn a_loading_piglin_pulls_smoothly_over_its_crossbows_charge_time() {
    use crate::mobs::anim::state;
    let pull = |duration: i32, used: i32, partial: f32| {
        let mut m = piglin();
        m.extra.set_main_hand(Some("minecraft:crossbow".into()));
        m.extra.flag = true;
        m.extra.ints[5] = duration;
        m.extra.using_item = used;
        let mut p = Poses::from_entries(
            [
                "head",
                "body",
                "right_arm",
                "left_arm",
                "right_leg",
                "left_leg",
                "right_ear",
                "left_ear",
            ]
            .map(|part| (part, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0])),
        );
        piglin_anim(&m, &state(&m, partial), &mut p);
        p.get("left_arm")[4]
    };
    let turned = |alpha: f32| 0.4 + alpha * (0.85 - 0.4);
    for (duration, used, partial, alpha) in [
        (25, 5, 0.0, 5.0 / 25.0),
        (25, 5, 0.5, 5.5 / 25.0),
        // Quick Charge III: 10 ticks.
        (10, 5, 0.0, 5.0 / 10.0),
        (10, 12, 0.5, 1.0),
    ] {
        let got = pull(duration, used, partial);
        assert!(
            (got - turned(alpha)).abs() < 1.0e-5,
            "{used}+{partial} of {duration} ticks: {got}"
        );
    }
}

#[test]
fn admired_item_drops_when_killed_without_a_player() {
    use crate::mobs::drops::{Death, Drop, die};
    use crate::random_sequences::RandomSequences;
    use horizon_world::loot::{LootData, PackOverlay};

    let root =
        std::env::temp_dir().join(format!("horizon-piglin-drop-test-{}", std::process::id()));
    std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let loot = LootData::load(&root, &PackOverlay::default(), &defaults).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let death = Death {
        loot: &loot,
        damage: None,
        player: None,
        player_killed: false,
        luck: 0.0,
        vehicle: None,
        mob_drops: true,
        world_seed: 0,
        raid_at: false,
        custom_data: None,
        scores: Default::default(),
        nbt: None,
    };
    let mut apple = piglin();
    hold_in_offhand(
        &mut apple,
        crate::items::ItemStack::new("minecraft:golden_apple", 1),
    );
    assert!(apple.persistent);
    let mut m = piglin();
    hold_in_offhand(
        &mut m,
        crate::items::ItemStack::new("minecraft:gold_ingot", 1),
    );
    assert!(!m.persistent);
    let (drops, _) = die(
        &mut m,
        &death,
        &mut RandomSequences::default(),
        &mut level_random(7),
    );
    assert!(
        drops
            .iter()
            .any(|drop| matches!(drop, Drop::Item(item) if item.item == "minecraft:gold_ingot"))
    );
}

/// The spawn weapon is equipped after the goals are registered, so the
/// crossbow goal must exist on a piglin that holds nothing yet, and the
/// melee goal must be off once a crossbow is held.
#[test]
fn a_piglin_with_a_crossbow_shoots_instead_of_meleeing() {
    let mut m = piglin();
    assert!(format!("{:?}", m.ai.goals).contains("CrossbowAttack"));
    assert!(!super::super::spear_use::holds_non_melee_weapon(&m));
    m.extra.set_main_hand(Some("minecraft:crossbow".into()));
    assert!(super::super::spear_use::holds_non_melee_weapon(&m));
    m.extra.set_main_hand(Some("minecraft:golden_sword".into()));
    assert!(!super::super::spear_use::holds_non_melee_weapon(&m));
}

#[test]
fn a_loved_item_in_sight_is_admired_until_too_far_or_too_long() {
    let mut b = Memories::default();
    // Seen: the memory is set at once, and not again while it is there.
    b.admire_seen(false, Some(25.0), true);
    assert_eq!(b.seen_admire, ADMIRE);
    b.seen_admire = 50;
    b.admire_seen(false, Some(25.0), true);
    assert_eq!(b.seen_admire, 50);
    // An item that is not loved starts nothing.
    let mut c = Memories::default();
    c.admire_seen(false, Some(25.0), false);
    assert_eq!(c.seen_admire, 0);
    // 9 blocks away or gone (`closerThan(9)`) ends it.
    b.admire_seen(false, Some(81.0), true);
    assert_eq!(b.seen_admire, 0);
    b.seen_admire = 50;
    b.admire_seen(false, None, true);
    assert_eq!(b.seen_admire, 0);
    // Admiring disabled by a player's blow: never starts.
    let mut d = Memories {
        admire_disabled: 3,
        ..Memories::default()
    };
    d.admire_seen(false, Some(1.0), true);
    assert_eq!(d.seen_admire, 0);
    // Tired of trying: 201 ticks near the item stop it and disable the walk
    // for 200 ticks, in which it does not start again.
    let mut e = Memories::default();
    e.admire_seen(false, Some(4.0), true);
    for _ in 0..203 {
        e.seen_admire = 50;
        e.admire_seen(false, Some(4.0), true);
    }
    assert_eq!((e.seen_admire, e.walk_off, e.reach_time), (0, 200, None));
    e.admire_seen(false, Some(4.0), true);
    assert_eq!(e.seen_admire, 0);
    // An item in the off hand leaves the memory alone.
    let mut f = Memories {
        seen_admire: 40,
        ..Memories::default()
    };
    f.admire_seen(true, None, false);
    assert_eq!(f.seen_admire, 40);
}
