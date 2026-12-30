//! Work-site restocking and the trading-player refresh event.
use super::{Mob, MobEvent, MobWorld};
use crate::merchant::Trader;

/// `WorkAtPoi.start`'s restock.
pub(in crate::mobs) fn restock_if_due(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if w.professions.state_index(&m.extra.profession).is_none() {
        return;
    }
    let day = w.day_time.div_euclid(24000);
    // `shouldRestock` asks `getOffers`, which rolls a never-traded villager's
    // offers on the spot — but only on a new day (catch-up demand) or when
    // restocking is allowed (`needsToRestock`); otherwise it returns without
    // rolling. The level does that roll (the brain has no trade data) and
    // runs the counters and catch-up demand on them there.
    if m.extra.trade.as_ref().is_none_or(|t| t.unset) {
        let trade = m
            .extra
            .trade
            .get_or_insert_with(|| {
                Box::new(Trader {
                    unset: true,
                    ..Default::default()
                })
            })
            .as_mut();
        trade.unset = true;
        if trade.restock_rolls_offers(w.game_time, day) {
            events.push(MobEvent::VillagerRestock { mob: m.id });
        } else {
            // `shouldRestock` stamps the check day even when it never asks.
            trade.check_day = day;
        }
        return;
    }
    // The level asks the mods before a restock (`villager_restock`), so it runs this one.
    if mod_api::__private::listened(mod_api::HookId::VillagerRestock) {
        events.push(MobEvent::VillagerRestock { mob: m.id });
        return;
    }
    if let Some(t) = m.extra.trade.as_mut() {
        let before = t.offers.clone();
        let before_restock = (t.last_restock, t.restocks_today);
        let restock = t.should_restock(w.game_time, day);
        if restock {
            t.restock(w.game_time);
        }
        // shouldRestock also catches up missed demand on a new day.
        if restock || t.offers != before || (t.last_restock, t.restocks_today) != before_restock {
            events.push(MobEvent::VillagerRestocked { mob: m.id });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merchant::Trader;
    use horizon_core::geometry::Vec3;
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn work_site_refreshes_real_restock_and_counter_only_catchup() {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
        );
        let ran = crate::mobs::world::with_resource_test_world(
            &root,
            &[],
            true,
            true,
            |_, _| {},
            |world, types| {
                let mut world = world.clone();
                world.game_time = 6000;
                world.day_time = 2000;
                // Used stock restocks; next-day catch-up must still refresh the
                // trading player when only counters change; unused fresh stock does not.
                for (uses, last, restocks, demand, expected_last, expected_restocks, refresh) in [
                    (12, 0, 0, 12, 6000, 1, true),
                    (0, -24000, 2, 0, 6000, 0, true),
                    (0, 6000, 1, 0, 6000, 1, false),
                ] {
                    let mut mob = Mob::new(
                        77,
                        Arc::new(types.types["minecraft:villager"].clone()),
                        Vec3::ZERO,
                        0.0,
                    );
                    mob.extra.trade = Some(Box::new(Trader {
                        xp: 20,
                        offers: crate::entity_nbt::offers_from_nbt(&horizon_core::nbt::parse_snbt(
                            &format!(concat!("{{Recipes:[{{buy:{{id:\"minecraft:emerald\",count:4}},",
                                "sell:{{id:\"minecraft:glass\",count:3}},uses:{uses},maxUses:12,",
                                "rewardExp:0b,xp:1,priceMultiplier:0.05f,demand:0,specialPrice:0}}]}}"), uses = uses)
                        ).unwrap().0).expect("restock fixture offers decode"),
                        last_restock: last,
                        restocks_today: restocks,
                        ..Default::default()
                    }));
                    let mut events = Vec::new();
                    restock_if_due(&mut mob, &world, &mut events);
                    assert_eq!(events.len(), usize::from(refresh));
                    if refresh {
                        assert!(matches!(events[0], MobEvent::VillagerRestocked { mob: 77 }));
                    }
                    let trade = mob.extra.trade.as_ref().unwrap();
                    assert_eq!(trade.offers[0].uses, 0);
                    assert_eq!(trade.offers[0].demand, demand);
                    assert_eq!(trade.last_restock, expected_last);
                    assert_eq!(trade.restocks_today, expected_restocks);
                    assert_eq!(trade.xp, 20);
                    events.clear();
                    restock_if_due(&mut mob, &world, &mut events);
                    assert!(
                        events.is_empty(),
                        "the same work tick must not refresh twice"
                    );
                }
            },
        );
        assert!(
            ran,
            "the prepared resource fixture must execute all three controls"
        );
    }

    /// While a mod listens to `villager_restock` the level restocks, after asking it.
    #[test]
    #[ignore = "daily"]
    fn a_listened_restock_is_left_to_the_level() {
        struct Listener;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Listener {
            fn villager_restock(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::VillagerRestockEvent,
            ) -> mod_api::Flow {
                panic!("the work tick has no level to ask with")
            }
        }
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
        );
        let mods = vec![mod_api::ModEntry::new("listener", Box::new(Listener))].into();
        let ran = mod_platform::testing::with_mods(mods, || {
            let test = |world: &MobWorld, types: &crate::mobs::MobTypes| {
                let kind = Arc::new(types.types["minecraft:villager"].clone());
                let mut mob = Mob::new(77, kind, Vec3::ZERO, 0.0);
                mob.extra.trade = Some(Box::default());
                let mut events = Vec::new();
                restock_if_due(&mut mob, world, &mut events);
                assert!(matches!(
                    events[..],
                    [MobEvent::VillagerRestock { mob: 77 }]
                ));
                assert_eq!(mob.extra.trade.unwrap().restocks_today, 0);
            };
            crate::mobs::world::with_resource_test_world(&root, &[], true, true, |_, _| {}, test)
        });
        assert!(ran, "the prepared resources are required");
    }

    /// `WorkAtPoi.start` on a villager whose offers were never rolled:
    /// `shouldRestock` asks `getOffers`, so the tick asks the level to roll
    /// them (`VillagerRestock`) instead of skipping the restock altogether.
    /// A profession change before the first roll keeps the experience.
    #[test]
    #[ignore = "daily"]
    fn work_site_asks_the_level_to_roll_a_never_traded_villagers_offers() {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
        );
        let ran = crate::mobs::world::with_resource_test_world(
            &root,
            &[],
            true,
            true,
            |_, _| {},
            |world, types| {
                let mut world = world.clone();
                world.game_time = 6000;
                world.day_time = 2000;
                let mut mob = Mob::new(
                    78,
                    Arc::new(types.types["minecraft:villager"].clone()),
                    Vec3::ZERO,
                    0.0,
                );
                let mut events = Vec::new();
                restock_if_due(&mut mob, &world, &mut events);
                assert!(
                    matches!(events[..], [MobEvent::VillagerRestock { mob: 78 }]),
                    "{events:?}"
                );
                let trade = mob.extra.trade.as_ref().unwrap();
                assert!(trade.unset && trade.offers.is_empty() && trade.xp == 0);

                let mut mob = Mob::new(
                    79,
                    Arc::new(types.types["minecraft:villager"].clone()),
                    Vec3::ZERO,
                    0.0,
                );
                mob.extra.trade = Some(Box::new(Trader {
                    xp: 20,
                    unset: true,
                    ..Default::default()
                }));
                let mut events = Vec::new();
                restock_if_due(&mut mob, &world, &mut events);
                assert!(matches!(
                    events[..],
                    [MobEvent::VillagerRestock { mob: 79 }]
                ));
                let trade = mob.extra.trade.as_ref().unwrap();
                assert!(trade.unset && trade.xp == 20);

                // Vanilla `shouldRestock` asks for the offers only on a new
                // day or when restocking is allowed: an unrolled villager
                // already at two restocks (or one inside the cooldown) is
                // not rolled, but the check day is still stamped. A new day
                // rolls it even from two restocks.
                for (mob_id, restocks, last, check_day, now, day_time, rolls) in [
                    (80, 2, 26_000, 0, 26_000, 26_000, false),
                    (81, 1, 26_000, 0, 26_000, 26_000, false),
                    (82, 2, 49_000, 1, 50_000, 50_000, true),
                ] {
                    world.game_time = now;
                    world.day_time = day_time;
                    let mut mob = Mob::new(
                        mob_id,
                        Arc::new(types.types["minecraft:villager"].clone()),
                        Vec3::ZERO,
                        0.0,
                    );
                    mob.extra.trade = Some(Box::new(Trader {
                        xp: 20,
                        unset: true,
                        last_restock: last,
                        restocks_today: restocks,
                        check_day,
                        ..Default::default()
                    }));
                    let mut events = Vec::new();
                    restock_if_due(&mut mob, &world, &mut events);
                    if rolls {
                        assert!(
                            matches!(&events[..], [MobEvent::VillagerRestock { mob }] if *mob == mob_id),
                            "{events:?}"
                        );
                    } else {
                        assert!(events.is_empty(), "{events:?}");
                        let day = day_time.div_euclid(24000);
                        let trade = mob.extra.trade.as_ref().unwrap();
                        assert_eq!(trade.check_day, day, "the check day is stamped");
                        assert_eq!(trade.last_restock, last);
                        assert_eq!(trade.restocks_today, restocks);
                    }
                    let trade = mob.extra.trade.as_ref().unwrap();
                    assert!(trade.unset && trade.offers.is_empty() && trade.xp == 20);
                }
            },
        );
        assert!(
            ran,
            "the prepared resource fixture must execute all controls"
        );
    }
}
