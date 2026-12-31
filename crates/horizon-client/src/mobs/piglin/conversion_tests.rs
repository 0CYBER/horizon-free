use super::*;
use crate::mobs::world::with_test_world;

#[test]
#[ignore = "daily"]
fn converting_piglin_drops_its_inventory_before_conversion() {
    let ran = with_test_world(&[], |w, types| {
        let at = [0.5, 64.0, 0.5];
        let mut m = Mob::new(
            1,
            std::sync::Arc::new(types.types["minecraft:piglin"].clone()),
            Vec3::new(at[0], at[1], at[2]),
            0.0,
        );
        let stacks = vec![
            crate::items::ItemStack {
                stack_id: horizon_core::provenance::StackId::NONE,
                item: "minecraft:gold_nugget".into(),
                count: 7,
                damage: 0,
                extra: None,
            },
            crate::items::ItemStack {
                stack_id: horizon_core::provenance::StackId::NONE,
                item: "minecraft:gold_ingot".into(),
                count: 3,
                damage: 0,
                extra: None,
            },
        ];
        m.extra.inventory = stacks.clone();
        m.extra.set_slot_id(
            horizon_items::equipment::OFFHAND,
            Some("minecraft:gold_ingot".into()),
        );
        m.extra.using_item = 60;
        m.extra.counter2 = CONVERSION + 1;
        let mut events = Vec::new();
        tick_brain(&mut m, w, &mut events);
        let relevant: Vec<_> = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    MobEvent::DropItem { .. }
                        | MobEvent::DropStack { .. }
                        | MobEvent::Convert { .. }
                )
            })
            .collect();
        assert!(
            matches!(relevant.as_slice(), [MobEvent::DropItem { .. }, MobEvent::DropStack { stack: a, at: p, .. }, MobEvent::DropStack { stack: b, .. }, MobEvent::Convert { from, .. }] if *a == stacks[0] && *b == stacks[1] && *p == at && from.extra.inventory.is_empty())
        );
        // `AbstractPiglin.finishConversion` leaves the new mob nauseous:
        // the step rides on the event, not on the new mob's type.
        let after = relevant
            .iter()
            .find_map(|e| match e {
                MobEvent::Convert { after, .. } => Some(*after),
                _ => None,
            })
            .expect("the piglin converts");
        assert_eq!(after, super::super::conversion::After::Nausea);
        assert!(m.extra.inventory.is_empty());
    });
    // Without the vanilla data there is nothing to check.
    assert!(ran, "vanilla data is missing");
}

/// `Piglin.finishConversion` cancels the admire before it converts: the
/// item in the off hand is dropped at the piglin's feet and the zombified
/// piglin does not carry it, where Horizon used to hand it over.
#[test]
#[ignore = "daily"]
fn a_converted_piglin_drops_the_item_it_was_admiring() {
    let ran = with_test_world(&[], |w, types| {
        let mut m = Mob::new(
            1,
            std::sync::Arc::new(types.types["minecraft:piglin"].clone()),
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        );
        m.extra.set_slot_id(
            horizon_items::equipment::OFFHAND,
            Some("minecraft:gold_ingot".into()),
        );
        m.extra.using_item = 60;
        m.extra.counter2 = CONVERSION + 1;
        let mut events = Vec::new();
        tick_brain(&mut m, w, &mut events);
        assert!(
            events.iter().any(|e| matches!(
                e,
                MobEvent::DropItem { item, count, .. }
                    if &**item == "minecraft:gold_ingot" && *count == 1
            )),
            "the admired item is dropped"
        );
        let from = events
            .iter()
            .find_map(|e| match e {
                MobEvent::Convert { from, .. } => Some(from),
                _ => None,
            })
            .expect("the piglin converts");
        assert_eq!(
            from.extra.off_hand_id(),
            None,
            "the new mob carries nothing"
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `Mob.makeSound` for the converted sound: a baby piglin's is pitched at
/// 1.5 ± 0.2 and plays at its feet, and a silent hoglin converts without
/// one, where Horizon played a fixed 1.0 at the box centre for both.
#[test]
#[ignore = "daily"]
fn the_converted_sound_is_the_mobs_voice() {
    let ran = with_test_world(&[], |w, types| {
        let convert = |id: &str, baby: bool, silent: bool| {
            let mut m = Mob::new(
                1,
                std::sync::Arc::new(types.types[id].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            if baby {
                m.extra.age = -24000;
            }
            m.silent = silent;
            m.extra.counter2 = CONVERSION + 1;
            let mut events = Vec::new();
            tick_brain(&mut m, w, &mut events);
            assert!(
                events.iter().any(|e| matches!(e, MobEvent::Convert { .. })),
                "{id} converts"
            );
            events
                .into_iter()
                .filter_map(|e| match e {
                    MobEvent::Sound(sound, at, _, pitch)
                        if sound.ends_with("converted_to_zombified") =>
                    {
                        Some((at, pitch))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let baby = convert("minecraft:piglin", true, false);
        assert!(
            matches!(baby.as_slice(), [(at, pitch)] if *at == [0.5, 64.0, 0.5] && (1.3..=1.7).contains(pitch)),
            "{baby:?}"
        );
        assert!(convert("minecraft:hoglin", false, true).is_empty());
    });
    assert!(ran, "vanilla data is missing");
}
