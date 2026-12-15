//! `ItemPart::on_stop_using` fires once per ended use on the item's own part,
//! after the use state is cleared, for a natural finish, a button release,
//! a hotbar slot change, and an item replacement.
use super::item_use::interact_vibration_tests::with_game;
use super::*;
use mod_api::{
    Hand as ApiHand, Hooks, HostSide, ItemPart, OnStopUsingEvent, Registrar, RegistrationContext,
};
use std::sync::{Arc, Mutex};

type StopRecord = (Option<i32>, ApiHand, i32, String);

#[derive(Clone, Default)]
struct StopProbe {
    stops: Arc<Mutex<Vec<StopRecord>>>,
}

#[mod_api::__subscriptions]
impl Hooks for StopProbe {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let apple = r.item_key("minecraft:golden_apple");
        r.item_part(apple, self.clone());
    }
}

#[mod_api::horizon_part]
impl ItemPart for StopProbe {
    fn on_stop_using(&self, _: HostSide<'_>, event: &mut OnStopUsingEvent<'_>) {
        let item = mod_api::__private::item_key_id(event.stack.item())
            .unwrap()
            .to_owned();
        self.stops
            .lock()
            .unwrap()
            .push((event.entity, event.hand, event.time_left, item));
    }
}

fn with_probe(probe: &StopProbe, test: impl FnOnce()) {
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "stop_using_probe",
        Box::new(probe.clone()),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, test);
}

fn take_stops(probe: &StopProbe) -> Vec<StopRecord> {
    std::mem::take(&mut *probe.stops.lock().unwrap())
}

#[test]
#[ignore = "daily"]
fn a_part_hears_each_stop_of_its_items_use_once() {
    let probe = StopProbe::default();
    with_probe(&probe, || {
        with_game("minecraft:golden_apple", |game| {
            game.creative = false;
            game.screen = Screen::Playing;

            // 1. Natural finish: 32 ticks of eating -> 0 ticks remaining.
            game.inventory[0] = Some(ItemStack::new("minecraft:golden_apple", 4));
            game.selected = 0;
            game.right = true;
            assert!(game.start_using_item());
            for _ in 0..32 {
                assert!(game.using.is_some());
                game.tick_using();
            }
            assert!(game.using.is_none());
            assert_eq!(game.inventory[0].as_ref().map(|s| s.count), Some(3));
            assert_eq!(
                take_stops(&probe),
                [(None, ApiHand::Main, 0, "minecraft:golden_apple".into())]
            );
            game.tick_using();
            assert!(take_stops(&probe).is_empty());

            // 2. Button release after 5 ticks -> 27 ticks remaining, apple not eaten.
            game.right = true;
            assert!(game.start_using_item());
            for _ in 0..5 {
                game.tick_using();
            }
            assert_eq!(game.using, Some((0, 5)));
            game.right = false;
            game.tick_using();
            assert!(game.using.is_none());
            assert_eq!(game.inventory[0].as_ref().map(|s| s.count), Some(3));
            assert_eq!(
                take_stops(&probe),
                [(None, ApiHand::Main, 27, "minecraft:golden_apple".into())]
            );
            game.tick_using();
            assert!(take_stops(&probe).is_empty());

            // 3. Hotbar slot change after 7 ticks -> 25 ticks remaining.
            game.right = true;
            assert!(game.start_using_item());
            for _ in 0..7 {
                game.tick_using();
            }
            assert_eq!(game.using, Some((0, 7)));
            game.selected = 1;
            game.tick_using();
            assert!(game.using.is_none());
            assert_eq!(
                take_stops(&probe),
                [(None, ApiHand::Main, 25, "minecraft:golden_apple".into())]
            );
            game.tick_using();
            assert!(take_stops(&probe).is_empty());

            // 4. Item replacement in the same slot after 4 ticks -> 28 ticks remaining.
            game.selected = 0;
            game.right = true;
            assert!(game.start_using_item());
            for _ in 0..4 {
                game.tick_using();
            }
            assert_eq!(game.using, Some((0, 4)));
            game.inventory[0] = Some(ItemStack::new("minecraft:bow", 1));
            game.tick_using();
            assert!(game.using.is_none());
            assert_eq!(
                take_stops(&probe),
                [(None, ApiHand::Main, 28, "minecraft:golden_apple".into())]
            );
            game.tick_using();
            assert!(take_stops(&probe).is_empty());
        })
        .expect("prepared resources");
    });
}

/// A use that already ended silently (its hand emptied, its shield broke)
/// leaves a start snapshot behind: stopping from it must not notify the
/// item again.
#[test]
#[ignore = "daily"]
fn a_stale_use_start_notifies_nothing() {
    let probe = StopProbe::default();
    with_probe(&probe, || {
        with_game("minecraft:golden_apple", |game| {
            let apple = ItemStack::new("minecraft:golden_apple", 1);
            game.inventory[0] = Some(apple.clone());
            game.selected = 0;
            game.use_start = super::using_item::UseStart::of(apple);
            assert!(game.using.is_none());
            game.stop_active_item_use();
            assert!(game.use_start.item.is_none());
            assert!(take_stops(&probe).is_empty());
        })
        .expect("prepared resources");
    });
}
