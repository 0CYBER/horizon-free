use super::*;
use crate::game::native_guest_turn_tests::with_guests;
use horizon_core::provenance::{Loaded, Pass, Query, Sink, StackId};
use std::sync::Arc;

const JUKEBOX: [i32; 3] = [2, 64, 4];
const BOOKSHELF: [i32; 3] = [3, 64, 3];
const LECTERN: [i32; 3] = [2, 64, 6];
const CAMPFIRE: [i32; 3] = [1, 64, 5];
const SHELF: [i32; 3] = [5, 64, 3];
const POWERED_SHELF: [i32; 3] = [1, 64, 3];
const POT: [i32; 3] = [4, 64, 6];
const BLOCKS: [(&str, [i32; 3]); 8] = [
    ("jukebox", JUKEBOX),
    ("chiseled_bookshelf[facing=south]", BOOKSHELF),
    ("lectern", LECTERN),
    ("campfire[lit=false]", CAMPFIRE),
    ("oak_shelf[facing=south]", SHELF),
    ("redstone_block", [1, 63, 3]),
    ("oak_shelf[facing=south,powered=true]", POWERED_SHELF),
    ("decorated_pot", POT),
];
/// The face of a click and its place on the block: the middle of the top, and the upper
/// middle of the front of a block that faces south.
const TOP: (i32, [f32; 3]) = (1, [0.5, 1.0, 0.5]);
const FRONT: (i32, [f32; 3]) = (3, [0.5, 0.75, 1.0]);

/// Guest 12 beside an armor stand with arms, an item frame and `BLOCKS`, and a ledger in
/// quarantine mode that tracks every stack.
fn with_displays(test: impl FnOnce(&mut Game<'_>, &Arc<dyn Sink>)) {
    let dir = tempfile::tempdir().unwrap();
    with_guests(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        // The fixture's guests took entity IDs 12 and 13 without the allocator knowing.
        game.next_entity = game.next_entity.max(1_000);
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\ntrack='all'\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("ledger did not open");
        };
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.set_provenance(Some(sink.clone()));
        hub.update_guest(12, |guest| guest.place([3.0, 64.0, 5.0]))
            .unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command("fill 0 63 0 9 63 9 stone"));
        assert!(game.run_command("summon armor_stand 4.5 64 5.5 {NoGravity:1b,ShowArms:1b}"));
        assert!(game.run_command("summon item_frame 4 64 4 {Facing:1b}"));
        for (block, [x, y, z]) in BLOCKS {
            let command = format!("setblock {x} {y} {z} {block}");
            assert!(game.run_command(&command), "{command}");
        }
        test(game, &sink);
        census(game, &sink);
    });
}

/// A save's census of the chunk, which raises nothing.
fn census(game: &mut Game<'_>, sink: &Arc<dyn Sink>) {
    let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
    game.publish_provenance_census(Pass::Save, &census);
    let mut alerts = Vec::new();
    sink.alerts(&mut alerts);
    assert!(alerts.is_empty(), "{alerts:#?}");
}

/// Guest 12's hand: the count and the ID of its stack.
fn hand(game: &Game<'_>) -> Option<(u32, u64)> {
    let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
    let stack = guest.inventory[guest.selected].as_ref();
    stack.map(|stack| (stack.count, stack.stack_id.raw()))
}

/// `stack` in guest 12's hand, with the ID the ledger gives it.
fn take(game: &mut Game<'_>, stack: Option<ItemStack>) -> u64 {
    let hub = &mut game.lan.as_mut().unwrap().hub;
    hub.update_guest(12, |guest| guest.inventory[guest.selected] = stack)
        .unwrap();
    let index = game.guest_index(12).unwrap();
    game.observe_finished_guest(index);
    hand(game).map_or(0, |(_, id)| id)
}

/// Guest 12's click on entity `id`, at height `y` of it.
fn interact(game: &mut Game<'_>, id: u32, y: f64) {
    game.lan_guest_packet(
        12,
        S::Interact(play::Interact {
            id: id as i32,
            hand: 0,
            location: [0.0, y, 0.0],
            secondary: false,
        }),
    );
    let index = game.guest_index(12).unwrap();
    game.observe_finished_guest(index);
}

/// Guest 12's use of the hand's stack on a block.
fn use_on(game: &mut Game<'_>, pos: [i32; 3], (face, cursor): (i32, [f32; 3])) {
    game.lan_guest_packet(
        12,
        S::UseItemOn(play::UseItemOn {
            hand: 0,
            pos,
            face,
            cursor,
            inside: false,
            world_border: false,
            sequence: 0,
        }),
    );
    let index = game.guest_index(12).unwrap();
    game.observe_finished_guest(index);
}

/// What the block at `pos` keeps: the count and the ID of each stack.
fn inside(game: &Game<'_>, pos: [i32; 3]) -> Vec<(u32, u64)> {
    let entity = game.world.block_entities.get(&(pos[0], pos[1], pos[2]));
    let stacks = entity.map(|entity| entity.contents()).unwrap_or_default();
    let shown = stacks.iter();
    shown
        .map(|stack| (stack.count, stack.stack_id.raw()))
        .collect()
}

/// An operator's command to the ledger, which the hub hears of at once.
fn ask(game: &mut Game<'_>, sink: &Arc<dyn Sink>, query: Query, answer: &str) {
    let mut alerts = Vec::new();
    sink.alerts(&mut alerts);
    assert!(alerts.is_empty(), "{alerts:#?}");
    let report = sink.query_as(0, &query, 1, Actor::Server);
    assert!(report.lines[0].ends_with(answer), "{:?}", report.lines);
    game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
}

fn hold(game: &mut Game<'_>, sink: &Arc<dyn Sink>, id: u64) {
    ask(
        game,
        sink,
        Query::Quarantine(StackId::from_raw(id)),
        "held.",
    );
}

fn release(game: &mut Game<'_>, sink: &Arc<dyn Sink>, id: u64) {
    ask(
        game,
        sink,
        Query::Release(StackId::from_raw(id)),
        "released.",
    );
}

/// A packet of guest 12.
fn packet(game: &mut Game<'_>, packet: S) {
    game.lan_guest_packet(12, packet);
    let index = game.guest_index(12).unwrap();
    game.observe_finished_guest(index);
}

#[test]
#[ignore = "daily"]
fn provenance_one_item_goes_on_a_stand_or_in_a_frame_without_the_stack_identity() {
    with_displays(|game, _| {
        let (stand, frame) = (game.armor_stands[0].id, game.item_frames[0].id);
        let shown = |stack: &Option<ItemStack>| {
            let stack = stack.as_ref();
            stack.map(|stack| (stack.count, stack.stack_id.raw()))
        };

        // One of three: the hand keeps the ID, the item on display gets one of its own.
        let diamonds = take(game, Some(ItemStack::new("minecraft:diamond", 3)));
        assert_ne!(diamonds, 0);
        interact(game, stand, 1.0);
        assert_eq!(hand(game), Some((2, diamonds)));
        let one = shown(&game.armor_stands[0].equipment[0]);
        assert!(
            matches!(one, Some((1, id)) if id != 0 && id != diamonds),
            "{one:x?}"
        );
        let emeralds = take(game, Some(ItemStack::new("minecraft:emerald", 2)));
        assert_ne!(emeralds, 0);
        interact(game, frame, 0.5);
        assert_eq!(hand(game), Some((1, emeralds)));
        let one = shown(&game.item_frames[0].item);
        assert!(
            matches!(one, Some((1, id)) if id != 0 && id != emeralds),
            "{one:x?}"
        );

        // A whole stack takes its ID along.
        let ingot = take(game, Some(ItemStack::new("minecraft:netherite_ingot", 1)));
        assert_ne!(ingot, 0);
        interact(game, stand, 1.0);
        assert_eq!(shown(&game.armor_stands[0].equipment[0]), Some((1, ingot)));
        assert_eq!(hand(game).map(|(count, _)| count), Some(1));
    });
}

#[test]
#[ignore = "daily"]
fn provenance_quarantine_keeps_a_held_stack_on_an_armor_stand() {
    with_displays(|game, sink| {
        let stand = game.armor_stands[0].id;
        let head = |game: &Game<'_>| {
            let stack = game.armor_stands[0].equipment[5].as_ref();
            stack.map(|stack| stack.stack_id.raw())
        };
        let helmet = take(game, Some(ItemStack::new("minecraft:netherite_helmet", 1)));
        assert_ne!(helmet, 0);
        interact(game, stand, 1.8);
        assert_eq!((hand(game), head(game)), (None, Some(helmet)));
        hold(game, sink, helmet);

        // Neither an empty hand nor another helmet takes it off the stand.
        interact(game, stand, 1.8);
        assert_eq!((hand(game), head(game)), (None, Some(helmet)));
        let other = take(game, Some(ItemStack::new("minecraft:golden_helmet", 1)));
        interact(game, stand, 1.8);
        assert_eq!((hand(game), head(game)), (Some((1, other)), Some(helmet)));

        // Released, it comes off as any other.
        release(game, sink, helmet);
        take(game, None);
        interact(game, stand, 1.8);
        assert_eq!((hand(game), head(game)), (Some((1, helmet)), None));
    });
}

/// A stack taken off an armor stand leaves the stand in the ledger too: dropped beside it,
/// it is one stack at the next save, not the stand's and the ground's.
#[test]
#[ignore = "daily"]
fn provenance_a_stack_taken_off_a_stand_is_not_still_on_it() {
    with_displays(|game, sink| {
        let stand = game.armor_stands[0].id;
        let ingot = take(game, Some(ItemStack::new("minecraft:netherite_ingot", 1)));
        assert_ne!(ingot, 0);
        interact(game, stand, 1.0);
        assert_eq!(hand(game), None);
        census(game, sink);
        interact(game, stand, 1.0);
        assert_eq!(hand(game), Some((1, ingot)));
        packet(
            game,
            S::PlayerAction(play::PlayerAction {
                action: 4,
                pos: [0, 0, 0],
                direction: 0,
                sequence: 1,
            }),
        );
        assert_eq!(hand(game), None);
        assert!(
            game.dropped
                .iter()
                .any(|item| item.stack.stack_id.raw() == ingot)
        );
    });
}

#[test]
#[ignore = "daily"]
fn provenance_one_item_goes_in_a_block_without_the_stack_identity() {
    with_displays(|game, _| {
        // One of three: the hand keeps the ID.
        for (item, pos, at) in [
            ("minecraft:book", BOOKSHELF, FRONT),
            ("minecraft:written_book", LECTERN, TOP),
            ("minecraft:beef", CAMPFIRE, TOP),
        ] {
            let id = take(game, Some(ItemStack::new(item, 3)));
            assert_ne!(id, 0);
            use_on(game, pos, at);
            assert_eq!(hand(game), Some((2, id)), "{item}");
            let kept = inside(game, pos);
            assert!(
                matches!(kept[..], [(1, one)] if one != id),
                "{item}: {kept:x?}"
            );
        }

        // A creative hand keeps its disc, and the ID with it.
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(12, |guest| guest.game_mode = 1).unwrap();
        let disc = take(game, Some(ItemStack::new("minecraft:music_disc_13", 1)));
        assert_ne!(disc, 0);
        use_on(game, JUKEBOX, TOP);
        assert_eq!(hand(game), Some((1, disc)));
        let kept = inside(game, JUKEBOX);
        assert!(matches!(kept[..], [(1, one)] if one != disc), "{kept:x?}");
    });
}

/// One of three goes in a pot: the ledger hears of it from the use, and the item in the pot
/// has an ID of its own at once, which the chunk's census keeps.
#[test]
#[ignore = "daily"]
fn provenance_one_item_goes_in_a_pot_with_an_id_of_its_own() {
    with_displays(|game, sink| {
        let id = take(game, Some(ItemStack::new("minecraft:diamond", 3)));
        assert_ne!(id, 0);
        use_on(game, POT, TOP);
        assert_eq!(hand(game), Some((2, id)));
        let in_pot = |game: &Game<'_>| {
            let tag = crate::game::spill::saved_entity(&game.world, POT).unwrap();
            let item = game.pot_item_for_transfer(&tag).unwrap();
            (item.count, item.stack_id.raw())
        };
        let (count, one) = in_pot(game);
        assert_eq!(count, 1);
        assert!(one != 0 && one != id, "{one:x}");
        census(game, sink);
        assert_eq!(in_pot(game), (1, one));
    });
}

#[test]
#[ignore = "daily"]
fn provenance_quarantine_keeps_a_held_stack_in_the_block_that_shows_it() {
    with_displays(|game, sink| {
        for (item, pos, at) in [
            ("minecraft:music_disc_13", JUKEBOX, TOP),
            ("minecraft:book", BOOKSHELF, FRONT),
            ("minecraft:totem_of_undying", SHELF, FRONT),
        ] {
            let id = take(game, Some(ItemStack::new(item, 1)));
            assert_ne!(id, 0);
            use_on(game, pos, at);
            let kept = (None, vec![(1, id)]);
            assert_eq!((hand(game), inside(game, pos)), kept, "{item}");
            hold(game, sink, id);
            let ground = game.dropped.len();

            // Neither an empty hand nor another stack takes it out.
            use_on(game, pos, at);
            assert_eq!((hand(game), inside(game, pos)), kept, "{item}");
            let stick = take(game, Some(ItemStack::new("minecraft:stick", 1)));
            use_on(game, pos, at);
            let kept = (Some((1, stick)), vec![(1, id)]);
            assert_eq!((hand(game), inside(game, pos)), kept, "{item}");
            assert_eq!(game.dropped.len(), ground, "{item}");

            // Released, it comes out as any other.
            release(game, sink, id);
            take(game, None);
            use_on(game, pos, at);
            assert!(inside(game, pos).is_empty(), "{item}");
        }

        // A lectern gives its book up through its menu: Take Book, or a click on the slot.
        let carries = |game: &Game<'_>, id: u64| {
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            let mut stacks = guest.inventory.iter().chain([&guest.carried]).flatten();
            stacks.any(|stack| stack.stack_id.raw() == id)
        };
        let book = take(game, Some(ItemStack::new("minecraft:written_book", 1)));
        use_on(game, LECTERN, TOP);
        assert_eq!((hand(game), inside(game, LECTERN)), (None, vec![(1, book)]));
        hold(game, sink, book);
        use_on(game, LECTERN, TOP);
        let host = game.lan.as_ref().unwrap();
        let container = host.play[&12].lectern.as_ref().unwrap().window;
        let take_book = || {
            S::ContainerButtonClick(play::ContainerButtonClick {
                container,
                button: 3,
            })
        };
        packet(game, take_book());
        assert_eq!(inside(game, LECTERN), [(1, book)]);
        packet(
            game,
            S::ContainerClick(play::ContainerClick {
                container,
                state: 0,
                slot: 0,
                button: 0,
                input: 0,
                changed: vec![],
                carried: None,
            }),
        );
        assert_eq!(inside(game, LECTERN), [(1, book)]);
        assert!(!carries(game, book));
        release(game, sink, book);
        packet(game, take_book());
        assert!(inside(game, LECTERN).is_empty() && carries(game, book));

        // A powered shelf swaps its slots with the last three of the hotbar.
        let sixth = |game: &Game<'_>| {
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            guest.inventory[6]
                .as_ref()
                .map(|stack| stack.stack_id.raw())
        };
        take(game, None);
        let hub = &mut game.lan.as_mut().unwrap().hub;
        let totem = Some(ItemStack::new("minecraft:totem_of_undying", 1));
        hub.update_guest(12, |guest| guest.inventory[6] = totem)
            .unwrap();
        let index = game.guest_index(12).unwrap();
        game.observe_finished_guest(index);
        let totem = sixth(game).unwrap();
        use_on(game, POWERED_SHELF, FRONT);
        let shelved = (None, vec![(1, totem)]);
        assert_eq!((sixth(game), inside(game, POWERED_SHELF)), shelved);
        hold(game, sink, totem);
        use_on(game, POWERED_SHELF, FRONT);
        assert_eq!((sixth(game), inside(game, POWERED_SHELF)), shelved);
        release(game, sink, totem);
        use_on(game, POWERED_SHELF, FRONT);
        assert_eq!(
            (sixth(game), inside(game, POWERED_SHELF)),
            (Some(totem), vec![])
        );
        hold(game, sink, totem);
        use_on(game, POWERED_SHELF, FRONT);
        assert_eq!(
            (sixth(game), inside(game, POWERED_SHELF)),
            (Some(totem), vec![])
        );
        release(game, sink, totem);
    });
}

#[test]
#[ignore = "daily"]
fn provenance_quarantine_keeps_a_held_stack_through_a_punch_and_a_break() {
    with_displays(|game, sink| {
        let (stand, frame) = (game.armor_stands[0].id, game.item_frames[0].id);
        let punch = |game: &mut Game<'_>, id: u32| {
            packet(game, S::Attack(play::Attack { id: id as i32 }));
        };
        let dig = |game: &mut Game<'_>| {
            let broken = game.as_guest(12, |game| game.player_break_block(JUKEBOX).unwrap());
            let index = game.guest_index(12).unwrap();
            game.observe_finished_guest(index);
            broken
        };
        let shown = |game: &Game<'_>| {
            let stand = game.armor_stands.first();
            let head = stand.and_then(|stand| stand.equipment[5].as_ref());
            let frame = game.item_frames.first();
            let framed = frame.and_then(|frame| frame.item.as_ref());
            (
                head.map(|stack| stack.stack_id.raw()),
                framed.map(|stack| stack.stack_id.raw()),
                inside(game, JUKEBOX),
            )
        };
        let helmet = take(game, Some(ItemStack::new("minecraft:netherite_helmet", 1)));
        interact(game, stand, 1.8);
        let emerald = take(game, Some(ItemStack::new("minecraft:emerald", 1)));
        interact(game, frame, 0.5);
        let disc = take(game, Some(ItemStack::new("minecraft:music_disc_13", 1)));
        use_on(game, JUKEBOX, TOP);
        let all = (Some(helmet), Some(emerald), vec![(1, disc)]);
        assert_eq!((hand(game), shown(game)), (None, all.clone()));
        for id in [helmet, emerald, disc] {
            hold(game, sink, id);
        }

        // Two punches break an armor stand, one empties a frame, and a broken jukebox
        // drops its disc.
        for target in [stand, stand, frame] {
            punch(game, target);
        }
        assert_eq!(dig(game), Some(false));
        assert_eq!(shown(game), all);
        assert!(game.dropped.is_empty());

        // Released, the stacks come out as any other.
        for id in [helmet, emerald, disc] {
            release(game, sink, id);
        }
        punch(game, frame);
        assert_eq!(dig(game), Some(true));
        assert_eq!(shown(game), (Some(helmet), None, vec![]));
        let ground: Vec<u64> = (game.dropped.iter())
            .map(|item| item.stack.stack_id.raw())
            .collect();
        assert!(
            ground.contains(&emerald) && ground.contains(&disc),
            "{ground:x?}"
        );
    });
}

#[test]
#[ignore = "daily"]
fn provenance_summon_raises_no_alert_for_what_reached_the_chunk_since_its_save() {
    with_displays(|game, sink| {
        let (stand, frame) = (game.armor_stands[0].id, game.item_frames[0].id);
        // The entities are saved with a stack in the frame. Then one stack goes on the
        // stand and another on the ground.
        take(game, Some(ItemStack::new("minecraft:emerald", 1)));
        interact(game, frame, 0.5);
        game.save_entities(true).unwrap();
        let pickaxe = take(game, Some(ItemStack::new("minecraft:diamond_pickaxe", 1)));
        interact(game, stand, 1.0);
        let sword = take(game, Some(ItemStack::new("minecraft:netherite_sword", 1)));
        packet(
            game,
            S::PlayerAction(play::PlayerAction {
                action: 4,
                pos: [0, 0, 0],
                direction: 0,
                sequence: 0,
            }),
        );
        assert_eq!(hand(game), None);

        // A summon brings a load census of the chunk's entities, which never left.
        assert!(game.run_command("summon armor_stand 6.5 64 6.5 {NoGravity:1b}"));
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:#?}");
        let shown = game.armor_stands[0].equipment[0].as_ref();
        assert_eq!(shown.map(|stack| stack.stack_id.raw()), Some(pickaxe));
        assert_eq!(
            game.dropped.iter().next().unwrap().stack.stack_id.raw(),
            sword
        );
    });
}

#[test]
#[ignore = "daily"]
fn provenance_quarantine_keeps_a_held_stack_on_the_ground_out_of_a_merge() {
    with_displays(|game, sink| {
        let ground = |game: &Game<'_>| {
            let stacks = game.dropped.iter().map(|item| &item.stack);
            let mut stacks: Vec<(u32, u64)> = stacks
                .map(|stack| (stack.count, stack.stack_id.raw()))
                .collect();
            stacks.sort_unstable();
            stacks
        };
        // Two stacks of diamonds, thrown to one spot.
        let mut thrown = [0; 2];
        for (id, count) in thrown.iter_mut().zip([3, 2]) {
            *id = take(game, Some(ItemStack::new("minecraft:diamond", count)));
            packet(
                game,
                S::PlayerAction(play::PlayerAction {
                    action: 4,
                    pos: [0, 0, 0],
                    direction: 0,
                    sequence: 0,
                }),
            );
            assert_eq!(hand(game), None);
        }
        let [three, two] = thrown;
        assert_eq!(ground(game), [(2, two), (3, three)]);

        // The smaller stack of two merges into the larger: a held one stays as it is.
        hold(game, sink, two);
        for _ in 0..80 {
            game.tick_items();
        }
        assert_eq!(ground(game), [(2, two), (3, three)]);

        // Released, it merges as any other.
        release(game, sink, two);
        for _ in 0..80 {
            game.tick_items();
        }
        assert_eq!(ground(game), [(5, three)]);
    });
}

#[test]
#[ignore = "daily"]
fn provenance_a_stack_keeps_its_identity_in_a_pot_on_a_lectern_and_on_a_campfire() {
    with_displays(|game, sink| {
        // A held stack stays in the hand that uses it on a block.
        let disc = take(game, Some(ItemStack::new("minecraft:music_disc_13", 1)));
        hold(game, sink, disc);
        use_on(game, JUKEBOX, TOP);
        assert_eq!(
            (hand(game), inside(game, JUKEBOX)),
            (Some((1, disc)), vec![])
        );
        release(game, sink, disc);

        for (item, pos) in [
            ("minecraft:totem_of_undying", POT),
            ("minecraft:written_book", LECTERN),
            ("minecraft:beef", CAMPFIRE),
        ] {
            let id = take(game, Some(ItemStack::new(item, 1)));
            assert_ne!(id, 0);
            use_on(game, pos, TOP);
            assert_eq!(hand(game), None, "{item}");
            census(game, sink);
            let broken = game.as_guest(12, |game| game.player_break_block(pos).unwrap());
            assert_eq!(broken, Some(true), "{item}");
            let index = game.guest_index(12).unwrap();
            game.observe_finished_guest(index);
            let ground: Vec<u64> = (game.dropped.iter())
                .map(|item| item.stack.stack_id.raw())
                .collect();
            assert!(ground.contains(&id), "{item}: {id:x} is not in {ground:x?}");
            census(game, sink);
        }
    });
}

#[test]
#[ignore = "daily"]
fn provenance_a_stack_that_comes_back_from_a_stand_is_one_stack() {
    with_displays(|game, sink| {
        let stand = game.armor_stands[0].id;
        // A totem is on the shelf at the chunk's census.
        let totem = take(game, Some(ItemStack::new("minecraft:totem_of_undying", 1)));
        assert_ne!(totem, 0);
        use_on(game, SHELF, FRONT);
        assert_eq!(inside(game, SHELF), [(1, totem)]);
        census(game, sink);
        // It goes on to the stand, where the save of the entities sees it.
        use_on(game, SHELF, FRONT);
        assert_eq!(hand(game), Some((1, totem)));
        interact(game, stand, 1.0);
        assert_eq!(hand(game), None);
        game.save_entities(true).unwrap();
        // Back on the shelf before the entities are read again, it is one stack.
        interact(game, stand, 1.0);
        assert_eq!(hand(game), Some((1, totem)));
        use_on(game, SHELF, FRONT);
        assert_eq!(inside(game, SHELF), [(1, totem)]);
        census(game, sink);
    });
}

/// A villager beside guest 12, which buys diamonds and wheat for emeralds.
fn villager(game: &mut Game<'_>) -> u32 {
    use crate::game::native_merchant_refs::tests::offer;
    assert!(game.run_command("summon villager 3.5 64 6.5 {NoAI:1b}"));
    let villager = game.mobs.last_mut().unwrap();
    villager.extra.profession = horizon_client::mobs::villager::ProfessionState::from_index(5);
    let offers = ["minecraft:diamond", "minecraft:wheat"];
    let offers = offers.map(|cost| offer(cost, "minecraft:emerald"));
    villager.extra.trade = Some(Box::new(horizon_client::merchant::Trader {
        offers: offers.into(),
        ..Default::default()
    }));
    villager.id
}

/// Guest 12's open trade: its window, and the count and the ID of each payment.
fn trade(game: &Game<'_>) -> Option<(i32, [Option<(u32, u64)>; 2])> {
    let play = game.lan.as_ref().unwrap().play.get(&12)?;
    let trade = play.merchant.as_ref()?;
    let paid = |slot: usize| {
        let stack = trade.slots[slot].as_ref();
        stack.map(|stack| (stack.count, stack.stack_id.raw()))
    };
    Some((trade.window, [paid(0), paid(1)]))
}

/// The count of every stack with `id` that guest 12 has, in a slot, on the cursor or kept
/// for a free slot.
fn kept(game: &Game<'_>, id: u64) -> Vec<u32> {
    let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
    let stacks = (guest.inventory.iter().flatten())
        .chain(&guest.carried)
        .chain(&guest.retained_inputs);
    let stacks = stacks.filter(|stack| stack.stack_id.raw() == id);
    stacks.map(|stack| stack.count).collect()
}

/// Guest 12's left click on a slot of the trade's window.
fn click_trade(game: &mut Game<'_>, slot: i16) {
    let container = trade(game).unwrap().0;
    packet(
        game,
        S::ContainerClick(play::ContainerClick {
            container,
            state: 0,
            slot,
            button: 0,
            input: 0,
            changed: vec![],
            carried: None,
        }),
    );
}

/// Guest 12 opens the trade with seven diamonds in the inventory and lays five more in
/// the first payment slot. The five's ID.
fn pay(game: &mut Game<'_>, villager: u32) -> u64 {
    let hub = &mut game.lan.as_mut().unwrap().hub;
    let more = Some(ItemStack::new("minecraft:diamond", 7));
    hub.update_guest(12, |guest| guest.inventory[20] = more)
        .unwrap();
    let paid = take(game, Some(ItemStack::new("minecraft:diamond", 5)));
    assert_ne!(paid, 0);
    interact(game, villager, 1.0);
    // After the three slots of the trade come the inventory's rows, then the hotbar.
    let selected = game.lan.as_ref().unwrap().hub.guest(12).unwrap().selected;
    click_trade(game, 30 + selected as i16);
    click_trade(game, 0);
    assert_eq!(trade(game).unwrap().1, [Some((5, paid)), None]);
    paid
}

#[test]
#[ignore = "daily"]
fn provenance_quarantine_keeps_held_stacks_whole_when_a_trade_closes() {
    with_displays(|game, sink| {
        let villager = villager(game);
        let close = |game: &mut Game<'_>| {
            let container = trade(game).unwrap().0;
            packet(game, S::ContainerClose(play::ContainerClose { container }));
            assert!(trade(game).is_none());
        };
        // A held payment does not join the other diamonds when the trade closes.
        let paid = pay(game, villager);
        hold(game, sink, paid);
        close(game);
        assert_eq!(kept(game, paid), [5]);

        // Nor does a held stack on the cursor.
        release(game, sink, paid);
        interact(game, villager, 1.0);
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        let slot = |stack: &Option<ItemStack>| {
            (stack.as_ref()).is_some_and(|stack| stack.stack_id.raw() == paid)
        };
        let slot = guest.inventory.iter().position(slot).unwrap();
        click_trade(game, 3 + ((slot + 27) % 36) as i16);
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        let carried = guest.carried.as_ref();
        assert_eq!(carried.map(|stack| stack.stack_id.raw()), Some(paid));
        hold(game, sink, paid);
        close(game);
        assert_eq!(kept(game, paid), [5]);
        release(game, sink, paid);
    });
}

#[test]
#[ignore = "daily"]
fn provenance_quarantine_keeps_a_held_payment_in_its_slot_when_a_trade_is_chosen() {
    with_displays(|game, sink| {
        let villager = villager(game);
        let paid = pay(game, villager);
        hold(game, sink, paid);
        // The choice of another offer sends the payment back to the inventory, where it
        // would join the other diamonds.
        packet(game, S::SelectTrade(play::SelectTrade { item: 1 }));
        assert_eq!(trade(game).unwrap().1, [Some((5, paid)), None]);
        assert!(kept(game, paid).is_empty());

        release(game, sink, paid);
        packet(game, S::SelectTrade(play::SelectTrade { item: 1 }));
        assert_eq!(trade(game).unwrap().1, [None, None]);
    });
}

#[test]
#[ignore = "daily"]
fn provenance_a_chosen_trade_takes_part_of_a_stack_without_the_stack_identity() {
    with_displays(|game, _| {
        let villager = villager(game);
        let hub = &mut game.lan.as_mut().unwrap().hub;
        let more = Some(ItemStack::new("minecraft:diamond", 40));
        hub.update_guest(12, |guest| guest.inventory[20] = more)
            .unwrap();
        assert_ne!(take(game, Some(ItemStack::new("minecraft:diamond", 40))), 0);
        interact(game, villager, 1.0);
        // The two stacks fill the payment slot, and sixteen diamonds stay behind.
        packet(game, S::SelectTrade(play::SelectTrade { item: 0 }));
        let Some((_, [Some((64, paid)), None])) = trade(game) else {
            panic!("{:?}", trade(game));
        };
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        let diamonds =
            (guest.inventory.iter().flatten()).filter(|stack| &*stack.item == "minecraft:diamond");
        let left: Vec<_> = diamonds
            .map(|stack| (stack.count, stack.stack_id.raw()))
            .collect();
        assert!(
            matches!(left[..], [(16, left)] if left != 0 && left != paid),
            "{left:?} stay, and the payment is {paid}"
        );
        assert_ne!(paid, 0);
    });
}

#[test]
#[ignore = "daily"]
fn provenance_closed_menu_click_ignores_higher_id_ground_items_from_other_regions() {
    use crate::game::ItemEntity;
    use horizon_core::{geometry::Vec3, provenance::AlertKind};
    use horizon_protocol::packets::play;
    let (_dir, sink) = test_ledger();
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        // Seed a pre-existing ground item with an entity ID higher than this region's
        // `next_entity` (as happens after region merge or entity handoff between regions with
        // disjoint entity ID blocks).
        let higher_id = game.next_entity.saturating_add(5000);
        game.dropped.push(ItemEntity::new(
            higher_id,
            ItemStack::new("minecraft:bone", 4),
            Vec3::new(0.5, 64.0, 0.5),
            Vec3::ZERO,
            0.0,
        ));
        game.as_guest(12, |game| {
            game.inventory[0] = Some(ItemStack::new("minecraft:wheat_seeds", 3));
        })
        .unwrap();
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");

        // Pick up the stack in menu 0 (slot 36 = hotbar 0): a closed survival transaction.
        let click = play::ContainerClick {
            container: 0,
            state: 0,
            slot: 36,
            button: 0,
            input: 0,
            changed: Vec::new(),
            carried: None,
        };
        assert!(game.lan_inventory_click(12, &click));
        sink.alerts(&mut alerts);
        assert!(
            alerts.is_empty(),
            "pre-existing higher-ID ground items must not inflate menu 0 clicks: {alerts:?}"
        );

        // Genuine count inflation inside a closed menu 0 transaction must still trigger.
        let mut obs = game.provenance_click_before(12, &click).unwrap();
        obs.closed = true;
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| {
                guest.inventory[1] = Some(ItemStack::new("minecraft:bone", 2));
            })
            .unwrap();
        game.provenance_click_after(Some(obs), &click);
        sink.alerts(&mut alerts);
        assert!(
            alerts.iter().any(|a| {
                matches!(a.kind, AlertKind::CountInflation) && a.item.as_ref() == "minecraft:bone"
            }),
            "genuine closed-transaction inflation must still alert: {alerts:?}"
        );
    });
}

#[test]
#[ignore = "daily"]
fn provenance_hooked_grindstone_quick_move_does_not_inflate_count() {
    use crate::game::stations::Kind as StationKind;
    use horizon_protocol::packets::play;
    let (_dir, sink) = test_ledger();
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        let mut enchanted_book = ItemStack::new("minecraft:enchanted_book", 1);
        enchanted_book
            .data_mut()
            .stored_enchantments
            .push(("minecraft:sharpness".into(), 1));
        let window = game
            .lan_open_station_at(
                12,
                StationKind::Grindstone,
                [0, 64, 0],
                vec![Some(enchanted_book)],
            )
            .expect("guests use grindstones")
            .expect("grindstone window opened");
        // Simulate a loaded native mod deferring Grindstone onTake until after menu.click().
        game.lan
            .as_mut()
            .unwrap()
            .menus
            .get_mut(&12)
            .unwrap()
            .station
            .as_mut()
            .unwrap()
            .menu
            .grind_hook = true;
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");

        // QUICK_MOVE (mode 1) on the grindstone result slot (slot 2) disenchants
        // `enchanted_book` into `minecraft:book`.
        let click = play::ContainerClick {
            container: window,
            state: 0,
            slot: 2,
            button: 0,
            input: 1,
            changed: Vec::new(),
            carried: None,
        };
        assert!(game.lan_station_click(12, &click));
        sink.alerts(&mut alerts);
        assert!(
            alerts.is_empty(),
            "hooked grindstone QUICK_MOVE result take must not trigger CountInflation: {alerts:?}"
        );
        let has_book = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guest(12)
            .unwrap()
            .inventory
            .iter()
            .flatten()
            .any(|stack| stack.item.as_ref() == "minecraft:book");
        assert!(has_book, "player should receive the disenchanted book");
    });
}
