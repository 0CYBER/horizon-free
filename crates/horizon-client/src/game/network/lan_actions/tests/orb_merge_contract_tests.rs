//! The issue arismoko/horizon#3977 merge contract through a real `Game`: `3 x 2` and `5 x 1` become
//! `11 x 1`, which saves unchanged and pays 11 once on pickup.
use crate::game::native_entity_refs::tests::with_game;
use crate::game::native_item_places::tests::{guest, open_to_lan};
use horizon_client::entities::ExperienceOrb;
use horizon_client::entity_nbt::{orb_to_nbt, orbs_from_nbt};
use horizon_core::geometry::Vec3;
use mod_api::{ExperienceOrbCanMergeEvent, ExperienceOrbMergeEvent, Flow, Hooks, ServerHost};

fn orb(id: u32, x: f64, value: i32, count: u32) -> ExperienceOrb {
    let at = Vec3::new(x, 70.0, 0.5);
    ExperienceOrb {
        stuck: horizon_core::geometry::Vec3::ZERO,
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        rotation: [0.0, 0.0],
        join: Default::default(),
        section_order: 0,
        id,
        position: at,
        previous: at,
        velocity: Vec3::ZERO,
        value,
        age: 0,
        on_ground: true,
        support: Default::default(),
        count,
        fire_ticks: 0,
        ticks: 0,
        health: 5,
        air: 300,
        no_gravity: true,
        following: None,
        first_tick: false,
        size_answer: None,
    }
}

fn open(game: &mut crate::game::Game<'_>) {
    open_to_lan(game);
    let mut g = guest(1);
    g.loaded = true;
    g.position = [0.5, 70.0, 0.5];
    game.lan.as_mut().unwrap().hub.guests.push(g);
}

/// Forced merge of different values, then the exact total written back.
struct Normalize;
#[mod_api::__subscriptions]
impl Hooks for Normalize {
    fn experience_orb_can_merge(
        &self,
        _: &mut dyn ServerHost,
        event: &mut ExperienceOrbCanMergeEvent<'_>,
    ) {
        event.can_merge = true;
    }
    fn experience_orb_merge(
        &self,
        host: &mut dyn ServerHost,
        event: &mut ExperienceOrbMergeEvent<'_>,
    ) -> Flow {
        if (
            event.into_value,
            event.into_count,
            event.from_value,
            event.from_count,
        ) == (3, 2, 5, 1)
        {
            assert!(host.set_experience_orb(event.dimension, event.into, Some(11), Some(1), None));
        }
        Flow::Continue
    }
}

/// The merge hook writes the total to `into` (with an age), then says no: both orbs stay as they were.
struct Cancel;
#[mod_api::__subscriptions]
impl Hooks for Cancel {
    fn experience_orb_can_merge(
        &self,
        _: &mut dyn ServerHost,
        event: &mut ExperienceOrbCanMergeEvent<'_>,
    ) {
        event.can_merge = true;
    }
    fn experience_orb_merge(
        &self,
        host: &mut dyn ServerHost,
        event: &mut ExperienceOrbMergeEvent<'_>,
    ) -> Flow {
        assert!(host.set_experience_orb(event.dimension, event.into, Some(11), Some(1), Some(99)));
        Flow::Cancel
    }
}

/// Lets every merge through and records what the hook was told: (`into_value`, `into_count`,
/// `from_value`, `from_count`).
struct Record;
static SEEN: std::sync::Mutex<Vec<(i32, u32, i32, u32)>> = std::sync::Mutex::new(Vec::new());
#[mod_api::__subscriptions]
impl Hooks for Record {
    fn experience_orb_can_merge(
        &self,
        _: &mut dyn ServerHost,
        event: &mut ExperienceOrbCanMergeEvent<'_>,
    ) {
        event.can_merge = true;
    }
    fn experience_orb_merge(
        &self,
        _: &mut dyn ServerHost,
        event: &mut ExperienceOrbMergeEvent<'_>,
    ) -> Flow {
        SEEN.lock().unwrap().push((
            event.into_value,
            event.into_count,
            event.from_value,
            event.from_count,
        ));
        Flow::Continue
    }
}

/// Writes the total, then changes the source so the decision no longer applies.
struct Stale;
#[mod_api::__subscriptions]
impl Hooks for Stale {
    fn experience_orb_can_merge(
        &self,
        _: &mut dyn ServerHost,
        event: &mut ExperienceOrbCanMergeEvent<'_>,
    ) {
        event.can_merge = true;
    }
    fn experience_orb_merge(
        &self,
        host: &mut dyn ServerHost,
        event: &mut ExperienceOrbMergeEvent<'_>,
    ) -> Flow {
        assert!(host.set_experience_orb(event.dimension, event.into, Some(11), Some(1), None));
        assert!(host.set_experience_orb(event.dimension, event.from, Some(6), None, None));
        Flow::Continue
    }
}

fn mods(hooks: impl Hooks + 'static) -> mod_api::Mods {
    vec![mod_api::ModEntry::new("orb-contract", Box::new(hooks))].into()
}

#[test]
#[ignore = "daily"]
fn a_resident_merge_of_three_times_two_and_five_saves_and_pays_eleven() {
    let mut paid = 0;
    mod_platform::testing::with_mods(mods(Normalize), || {
        with_game(|game| {
            open(game);
            game.orbs.push(orb(1, 0.5, 3, 2));
            game.orbs.push(orb(41, 0.7, 5, 1));
            game.merge_orb(0);
            assert_eq!(game.orbs.len(), 1);
            assert_eq!((game.orbs[0].value, game.orbs[0].count), (11, 1));
            let saved = orb_to_nbt(&game.orbs[0], [0; 4]);
            let back = orbs_from_nbt(&saved);
            assert_eq!((back[0].value, back[0].count), (11, 1));
            game.guest_orbs(0);
            assert!(game.orbs.is_empty());
            paid = game.lan.as_ref().unwrap().hub.guests[0].xp_total;
        });
    });
    assert_eq!(paid, 11);
}

#[test]
#[ignore = "daily"]
fn a_merge_hook_can_make_a_later_pair_match_in_the_same_scan() {
    struct Combine;
    #[mod_api::__subscriptions]
    impl Hooks for Combine {
        fn experience_orb_merge(
            &self,
            host: &mut dyn ServerHost,
            event: &mut ExperienceOrbMergeEvent<'_>,
        ) -> Flow {
            if event.from == 1 {
                assert!(host.set_experience_orb(
                    event.dimension,
                    event.into,
                    Some(6),
                    Some(1),
                    None
                ));
            }
            Flow::Continue
        }
    }

    mod_platform::testing::with_mods(mods(Combine), || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            // Taking the earlier orb shifts 41's slot and changes its value to match 81.
            game.orbs.push(orb(1, 0.5, 3, 1));
            game.orbs.push(orb(41, 0.5, 3, 1));
            game.orbs.push(orb(81, 0.5, 6, 1));
            for id in 100..113 {
                game.orbs.push(orb(id, 0.5, 7, 1));
            }
            game.merge_orb(1);
            assert_eq!(game.orbs.len(), 14);
            let merged = &game.orbs[0];
            assert_eq!((merged.id, merged.value, merged.count), (41, 6, 2));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_spawning_merge_of_three_times_two_and_five_saves_and_pays_eleven() {
    let mut paid = 0;
    mod_platform::testing::with_mods(mods(Normalize), || {
        with_game(|game| {
            open(game);
            game.orbs.push(orb(41, 0.5, 3, 2));
            game.award_orb([0.5, 70.0, 0.5], 5, 1);
            assert_eq!(game.orbs.len(), 1);
            assert_eq!((game.orbs[0].value, game.orbs[0].count), (11, 1));
            let back = orbs_from_nbt(&orb_to_nbt(&game.orbs[0], [0; 4]));
            assert_eq!((back[0].value, back[0].count), (11, 1));
            game.guest_orbs(0);
            assert!(game.orbs.is_empty());
            paid = game.lan.as_ref().unwrap().hub.guests[0].xp_total;
        });
    });
    assert_eq!(paid, 11);
}

#[test]
#[ignore = "daily"]
fn a_canceled_merge_keeps_both_orbs_as_they_were() {
    mod_platform::testing::with_mods(mods(Cancel), || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.orbs.push(orb(1, 0.5, 3, 2));
            game.orbs.push(orb(41, 0.7, 5, 1));
            game.merge_orb(0);
            let left: Vec<_> = game
                .orbs
                .iter()
                .map(|o| (o.id, o.value, o.count, o.age))
                .collect();
            assert_eq!(left, [(1, 3, 2, 0), (41, 5, 1, 0)]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_canceled_spawning_merge_puts_the_destination_back_and_spawns_its_own_orb() {
    mod_platform::testing::with_mods(mods(Cancel), || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.orbs.push(orb(41, 0.5, 3, 2));
            game.award_orb([0.5, 70.0, 0.5], 5, 1);
            let left: Vec<_> = game
                .orbs
                .iter()
                .map(|o| (o.value, o.count, o.age))
                .collect();
            assert_eq!(left[0], (3, 2, 0));
            assert_eq!(left.len(), 2, "the refused orb spawns on its own");
            assert_eq!((left[1].0, left[1].1), (5, 1));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_spawning_merge_tells_the_hook_the_signed_destination_value() {
    SEEN.lock().unwrap().clear();
    mod_platform::testing::with_mods(mods(Record), || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.orbs.push(orb(41, 0.5, -32768, 1));
            game.award_orb([0.5, 70.0, 0.5], 5, 1);
        });
    });
    assert_eq!(*SEEN.lock().unwrap(), [(-32768, 1, 5, 1)]);
}

#[test]
#[ignore = "daily"]
fn a_changed_source_refuses_the_merge_and_puts_the_written_orb_back() {
    mod_platform::testing::with_mods(mods(Stale), || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.orbs.push(orb(1, 0.5, 3, 2));
            game.orbs.push(orb(41, 0.7, 5, 1));
            game.merge_orb(0);
            let left: Vec<_> = game.orbs.iter().map(|o| (o.value, o.count)).collect();
            assert_eq!(left, [(3, 2), (6, 1)]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_count_past_what_a_save_holds_refuses_the_merge() {
    with_game(|game| {
        game.orbs.push(orb(1, 0.5, 3, i32::MAX as u32));
        game.orbs.push(orb(41, 0.7, 3, 1));
        game.merge_orb(0);
        assert_eq!(game.orbs.len(), 2);
        assert_eq!(game.orbs[0].count, i32::MAX as u32);
    });
}

/// Two stacks of one item side by side merge into one, unless `item_entity_merge` cancels it:
/// then both stay as they were.
#[test]
#[ignore = "daily"]
fn a_canceled_item_merge_keeps_both_stacks() {
    use horizon_client::entities::{ItemCells, ItemEntity};
    use horizon_client::items::ItemStack;
    use mod_api::ItemEntityMergeEvent;

    struct Apart;
    #[mod_api::__subscriptions]
    impl Hooks for Apart {
        fn item_entity_merge(
            &self,
            _: &mut dyn ServerHost,
            event: &mut ItemEntityMergeEvent<'_>,
        ) -> Flow {
            assert_eq!((event.into, event.from), (1, 2));
            assert_eq!((event.into_stack.count(), event.from_stack.count()), (5, 3));
            Flow::Cancel
        }
    }
    struct Listens;
    #[mod_api::__subscriptions]
    impl Hooks for Listens {}

    fn merged(game: &mut crate::game::Game<'_>) -> Vec<(u32, u32)> {
        let mut items: Vec<_> = [(1, 5), (2, 3)]
            .into_iter()
            .map(|(id, count)| {
                let stack = ItemStack::new("minecraft:stone", count);
                ItemEntity::new(id, stack, Vec3::new(0.5, 70.0, 0.5), Vec3::ZERO, 0.0)
            })
            .collect();
        let mut removed = vec![false; items.len()];
        let mut cells = ItemCells::new(&items);
        game.merge_dropped(&mut items[..], &mut removed, &mut cells, 0, false);
        items
            .iter()
            .zip(removed)
            .filter(|(_, removed)| !removed)
            .map(|(item, _)| (item.id, item.stack.count))
            .collect()
    }

    mod_platform::testing::with_mods(mods(Listens), || {
        with_game(|game| assert_eq!(merged(game), [(1, 8)]));
    });
    mod_platform::testing::with_mods(mods(Apart), || {
        with_game(|game| assert_eq!(merged(game), [(1, 5), (2, 3)]));
    });
}
