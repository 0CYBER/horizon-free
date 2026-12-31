use super::*;
use crate::mobs::world::with_test_world;

/// The ambient sound one tick of `play_ambient` makes, after `setup`.
fn sound(
    w: &MobWorld<'_>,
    types: &crate::mobs::MobTypes,
    kind: &str,
    setup: impl FnOnce(&mut Mob),
) -> Option<&'static str> {
    let mut m = Mob::new(
        1,
        std::sync::Arc::new(types.types[kind].clone()),
        Vec3::new(0.5, 64.0, 0.5),
        0.0,
    );
    setup(&mut m);
    let mut events = Vec::new();
    play_ambient(&mut m, w, &mut events);
    events.into_iter().find_map(|e| match e {
        MobEvent::Sound(s, ..) => Some(s),
        _ => None,
    })
}

/// `Villager.getAmbientSound`: silent while asleep, the trade sound while a
/// player has its menu open, ambient otherwise. `WanderingTrader` only has
/// the trade branch.
#[test]
#[ignore = "daily"]
fn a_villager_is_silent_asleep_and_noisy_while_trading() {
    assert!(
        with_test_world(&[], |w, types| {
            assert_eq!(
                sound(w, types, "minecraft:villager", |_| {}),
                Some("entity.villager.ambient")
            );
            assert_eq!(
                sound(w, types, "minecraft:villager", |m| m.extra.flag2 = true),
                Some("entity.villager.trade")
            );
            assert_eq!(
                sound(w, types, "minecraft:villager", |m| m.extra.ints[1] = 1),
                None,
                "asleep"
            );
            assert_eq!(
                sound(w, types, "minecraft:villager", |m| {
                    m.extra.ints[1] = 1;
                    m.extra.flag2 = true;
                }),
                None,
                "sleeping wins over trading"
            );
            let trading = |m: &mut Mob| m.extra.flag2 = true;
            assert_eq!(
                sound(w, types, "minecraft:wandering_trader", trading),
                Some("entity.wandering_trader.trade")
            );
        }),
        "vanilla data is missing"
    );
}
