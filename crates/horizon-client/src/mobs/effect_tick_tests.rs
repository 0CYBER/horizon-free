use super::{Mob, Species, ai::tick_effects};
use crate::health::DamageLevel;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

fn mob() -> Mob {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:pig".into();
    kind.species = Species::Pig;
    Mob::new(202, Arc::new(kind), Vec3::ZERO, 0.0)
}

#[test]
fn effect_tick_adding_effect_stops_pass_and_counts_current_once() {
    struct AddOnTick(std::cell::Cell<bool>);
    impl crate::mobs::ModEffectTicks for AddOnTick {
        fn effect_expired(&self, _: u32, _: usize, _: i32, _: &mut bool) {}
        fn tick_mod_effect(
            &self,
            _: Option<&crate::mobs::MobWorld<'_>>,
            _: &mut DamageLevel<'_>,
            _: usize,
            m: &mut Mob,
            _: i32,
            _: i32,
        ) -> bool {
            if !self.0.replace(true) {
                m.add_effect("minecraft:strength", 30, 0);
            }
            true
        }
    }
    let mut m = mob();
    m.add_effect("testfx:adder", 10, 0);
    m.extra.effects[0].registry_index = Some(0);
    m.add_effect("minecraft:speed", 20, 0);
    let mods = AddOnTick(std::cell::Cell::new(false));
    tick_effects(
        &mut m,
        crate::test_resources::server_loop_context(),
        &mut crate::health::TestLevel::new(0).level(),
        Some((&mods, None)),
        |_| {},
    );
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration))
            .collect::<Vec<_>>(),
        [
            ("testfx:adder", 9),
            ("minecraft:speed", 20),
            ("minecraft:strength", 30),
        ]
    );
    // Next tick runs all three normally.
    tick_effects(
        &mut m,
        crate::test_resources::server_loop_context(),
        &mut crate::health::TestLevel::new(0).level(),
        Some((&mods, None)),
        |_| {},
    );
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration))
            .collect::<Vec<_>>(),
        [
            ("testfx:adder", 8),
            ("minecraft:speed", 19),
            ("minecraft:strength", 29),
        ]
    );
}

#[test]
fn effect_tick_removing_earlier_or_self_stops_pass_without_miscounting() {
    enum RemoveMode {
        Earlier,
        SelfOnly,
        SelfAndReadd,
    }
    struct RemoveOnTick(RemoveMode);
    impl crate::mobs::ModEffectTicks for RemoveOnTick {
        fn effect_expired(&self, _: u32, _: usize, _: i32, _: &mut bool) {}
        fn tick_mod_effect(
            &self,
            _: Option<&crate::mobs::MobWorld<'_>>,
            _: &mut DamageLevel<'_>,
            _: usize,
            m: &mut Mob,
            _: i32,
            _: i32,
        ) -> bool {
            match self.0 {
                RemoveMode::Earlier => {
                    m.retain_effects(|e| e.id != "minecraft:speed");
                }
                RemoveMode::SelfOnly => {
                    m.retain_effects(|e| e.id != "testfx:remover");
                }
                RemoveMode::SelfAndReadd => {
                    m.retain_effects(|e| e.id != "testfx:remover");
                    m.add_effect("testfx:remover", 50, 0);
                }
            }
            true
        }
    }
    // Removing an earlier effect shifts the current entry's index: it must
    // still count down accurately and stop before later effects tick.
    let mut m = mob();
    m.add_effect("minecraft:speed", 20, 0);
    m.add_effect("testfx:remover", 10, 0);
    m.extra.effects[1].registry_index = Some(0);
    m.add_effect("minecraft:strength", 30, 0);
    tick_effects(
        &mut m,
        crate::test_resources::server_loop_context(),
        &mut crate::health::TestLevel::new(0).level(),
        Some((&RemoveOnTick(RemoveMode::Earlier), None)),
        |_| {},
    );
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration))
            .collect::<Vec<_>>(),
        [("testfx:remover", 9), ("minecraft:strength", 30)]
    );

    // Removing itself stops before later effects tick.
    let mut m = mob();
    m.add_effect("testfx:remover", 10, 0);
    m.extra.effects[0].registry_index = Some(0);
    m.add_effect("minecraft:speed", 20, 0);
    tick_effects(
        &mut m,
        crate::test_resources::server_loop_context(),
        &mut crate::health::TestLevel::new(0).level(),
        Some((&RemoveOnTick(RemoveMode::SelfOnly), None)),
        |_| {},
    );
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration))
            .collect::<Vec<_>>(),
        [("minecraft:speed", 20)]
    );

    // Removing and re-adding the same ID leaves the replacement un-ticked.
    let mut m = mob();
    m.add_effect("testfx:remover", 10, 0);
    m.extra.effects[0].registry_index = Some(0);
    m.add_effect("minecraft:speed", 20, 0);
    tick_effects(
        &mut m,
        crate::test_resources::server_loop_context(),
        &mut crate::health::TestLevel::new(0).level(),
        Some((&RemoveOnTick(RemoveMode::SelfAndReadd), None)),
        |_| {},
    );
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration))
            .collect::<Vec<_>>(),
        [("minecraft:speed", 20), ("testfx:remover", 50)]
    );
}

#[test]
fn effect_tick_inplace_update_does_not_stop_pass() {
    struct UpdateInPlace;
    impl crate::mobs::ModEffectTicks for UpdateInPlace {
        fn effect_expired(&self, _: u32, _: usize, _: i32, _: &mut bool) {}
        fn tick_mod_effect(
            &self,
            _: Option<&crate::mobs::MobWorld<'_>>,
            _: &mut DamageLevel<'_>,
            _: usize,
            m: &mut Mob,
            _: i32,
            _: i32,
        ) -> bool {
            m.add_effect("testfx:inplace", 15, 0);
            m.add_effect("minecraft:speed", 40, 1);
            true
        }
    }
    let mut m = mob();
    m.add_effect("testfx:inplace", 10, 0);
    m.extra.effects[0].registry_index = Some(0);
    m.add_effect("minecraft:speed", 20, 0);
    tick_effects(
        &mut m,
        crate::test_resources::server_loop_context(),
        &mut crate::health::TestLevel::new(0).level(),
        Some((&UpdateInPlace, None)),
        |_| {},
    );
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration, e.amplifier))
            .collect::<Vec<_>>(),
        [("testfx:inplace", 14, 0), ("minecraft:speed", 39, 1)]
    );
}
