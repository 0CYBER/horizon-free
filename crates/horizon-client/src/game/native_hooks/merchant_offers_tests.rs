//! `merchant_offers_rolled` and `villager_restock`: what the mods make of new offers and restocks.
#![cfg(test)]
use crate::game::native_entity_refs::tests::with_game;
use crate::game::native_merchant_refs::tests::{offer, spawn};
use crate::game::{Game, api_values::TryIntoApi};
use horizon_client::merchant::Trader;
use mod_api::{Flow, Hooks, MerchantOffersRolledEvent, ModEntry, ServerHost, VillagerRestockEvent};
use mod_platform::testing::with_mods;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

/// Doubles each offer's uses, adds one after them and one of air, which is left out.
struct Adder(Arc<Mutex<Vec<(i32, usize, usize)>>>);
#[mod_api::__subscriptions]
impl Hooks for Adder {
    fn merchant_offers_rolled(
        &self,
        host: &mut dyn ServerHost,
        event: &mut MerchantOffersRolledEvent<'_>,
    ) {
        let owned = event.merchant.offers(host).map_or(usize::MAX, |o| o.len());
        self.0
            .lock()
            .unwrap()
            .push((event.level, event.offers.len(), owned));
        for offer in event.offers.iter_mut() {
            offer.max_uses *= 2;
        }
        for cost in ["minecraft:coal", "minecraft:air"] {
            let added = offer(cost, "minecraft:diamond").try_into_api();
            event.offers.extend(added.ok());
        }
    }
}

fn farmer(game: &mut Game<'_>) -> usize {
    spawn(game, 40, "minecraft:villager");
    game.mobs[0].extra.profession = horizon_client::mobs::villager::ProfessionState::from_index(5);
    0
}

/// The first use rolls the offers and tells the mods once.
#[test]
#[ignore = "daily"]
fn the_first_offers_pass_the_mods_once() {
    let told = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new("adder", Box::new(Adder(told.clone())))].into();
    with_mods(mods, || {
        with_game(|game| {
            let index = farmer(game);
            assert_eq!(game.ensure_offers(index), Some(index));
            assert_eq!(game.ensure_offers(index), Some(index));
            let offers = game.mobs[index]
                .extra
                .trade
                .as_ref()
                .unwrap()
                .offers
                .clone();
            assert_eq!(std::mem::take(&mut *told.lock().unwrap()), [(1, 2, 0)]);
            assert_eq!(offers.len(), 3);
            assert_eq!(&*offers[2].base_cost_a.stack.item, "minecraft:coal");
            assert!(offers[..2].iter().all(|o| o.max_uses >= 24));

            // A trader without a trade set is told too.
            spawn(game, 41, "minecraft:villager");
            assert_eq!(game.ensure_offers(1), Some(1));
            assert_eq!(std::mem::take(&mut *told.lock().unwrap()), [(1, 0, 0)]);
            assert_eq!(game.mobs[1].extra.trade.as_ref().unwrap().offers.len(), 1);
            // A wandering trader's three sets are one batch.
            spawn(game, 42, "minecraft:wandering_trader");
            assert_eq!(game.ensure_offers(2), Some(2));
            let trader = std::mem::take(&mut *told.lock().unwrap());
            assert_eq!(trader.len(), 1);
            assert!(trader[0].0 == 1 && trader[0].1 > 2);
        });
    });
}

/// Makes a farmer a cleric when it hears of its offers.
struct Changer(Arc<Mutex<Vec<usize>>>);
#[mod_api::__subscriptions]
impl Hooks for Changer {
    fn merchant_offers_rolled(
        &self,
        host: &mut dyn ServerHost,
        event: &mut MerchantOffersRolledEvent<'_>,
    ) {
        let first = {
            let mut asked = self.0.lock().unwrap();
            asked.push(event.offers.len());
            asked.len() == 1
        };
        if first {
            assert!(event.merchant.set_profession(host, "minecraft:cleric"));
            // It rolls as a cleric for this one: the farmer's still don't join them.
            let coal = offer("minecraft:coal", "minecraft:diamond");
            let coal = coal.try_into_api().unwrap();
            assert!(event.merchant.add_offer(host, coal).is_ok());
        }
    }
}

/// Offers rolled for a profession the mod then changed are dropped.
#[test]
#[ignore = "daily"]
fn another_profession_drops_the_offers_of_the_old_one() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let changer = Changer(asked.clone());
    let mods = vec![ModEntry::new("changer", Box::new(changer))].into();
    with_mods(mods, || {
        with_game(|game| {
            let index = farmer(game);
            assert_eq!(game.ensure_offers(index), Some(index));
            let trade = game.mobs[index].extra.trade.as_ref().unwrap();
            let costs: Vec<&str> = (trade.offers.iter())
                .map(|o| &*o.base_cost_a.stack.item)
                .collect();
            assert_eq!(costs.len(), 3, "{costs:?}");
            assert!(costs[..2].contains(&"minecraft:rotten_flesh"), "{costs:?}");
            assert_eq!(costs[2], "minecraft:coal");
            assert_eq!(*asked.lock().unwrap(), [2, 2]);
        });
    });
}

/// Takes the merchant out, or its trade back for another profession, as it hears of its offers.
struct Undoer(bool);
#[mod_api::__subscriptions]
impl Hooks for Undoer {
    fn merchant_offers_rolled(
        &self,
        host: &mut dyn ServerHost,
        event: &mut MerchantOffersRolledEvent<'_>,
    ) {
        if self.0 {
            assert!(event.merchant.entity().discard(host));
        } else {
            assert!(event.merchant.set_profession(host, "minecraft:cleric"));
        }
    }
}

/// An offer added to a merchant whose first roll left it no trade is refused, not lost.
#[test]
#[ignore = "daily"]
fn an_offer_is_refused_when_the_first_roll_left_no_trade() {
    for discards in [true, false] {
        let mods = vec![ModEntry::new("undoer", Box::new(Undoer(discards)))].into();
        with_mods(mods, || {
            with_game(|game| {
                let index = farmer(game);
                let merchant = game.entity(40).and_then(|e| game.merchant(e)).unwrap();
                let coal = offer("minecraft:coal", "minecraft:diamond");
                assert!(!game.merchant_add_offer(merchant, coal));
                let trade = game.mobs.get(index).and_then(|m| m.extra.trade.as_ref());
                let mut costs = (trade.iter().flat_map(|trade| &trade.offers))
                    .map(|offer| &*offer.base_cost_a.stack.item);
                assert!(costs.all(|cost| cost != "minecraft:coal"));
            });
        });
    }
}

struct Refuser(Arc<AtomicBool>, Arc<Mutex<Vec<i32>>>);
#[mod_api::__subscriptions]
impl Hooks for Refuser {
    fn villager_restock(&self, _: &mut dyn ServerHost, event: &mut VillagerRestockEvent) -> Flow {
        self.1.lock().unwrap().push(event.restocks_today);
        if self.0.load(Ordering::Relaxed) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

/// A refused restock changes nothing and is asked again; an allowed one counts.
#[test]
#[ignore = "daily"]
fn a_refused_restock_leaves_the_offers_and_the_count() {
    let refuse = Arc::new(AtomicBool::new(true));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let refuser = Refuser(refuse.clone(), asked.clone());
    let mods = vec![ModEntry::new("refuser", Box::new(refuser))].into();
    with_mods(mods, || {
        with_game(|game| {
            let index = farmer(game);
            game.mobs[index].extra.trade = Some(Box::new(Trader {
                offers: vec![offer("minecraft:wheat", "minecraft:emerald")],
                ..Trader::default()
            }));
            let state = |game: &Game<'_>| {
                let trade = game.mobs[0].extra.trade.as_ref().unwrap();
                (
                    trade.offers[0].uses,
                    trade.offers[0].demand,
                    trade.restocks_today,
                )
            };
            let before = state(game);
            game.merchant_restock_offers(40);
            game.merchant_restock_offers(40);
            assert_eq!(state(game), before);
            refuse.store(false, Ordering::Relaxed);
            game.merchant_restock_offers(40);
            assert_eq!((state(game).0, state(game).2), (0, 1));
            assert_eq!(*asked.lock().unwrap(), [0, 0, 0]);
        });
    });
}
