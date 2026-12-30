//! `block_changed_by`: the cause each source names, and the old block entity a rollback restores
//! through `edit_blocks` and `block_entity_replace_data`, against real LAN guests.

use super::native_guest_turn_tests::with_guests;
use horizon_client::chunk::Chunk;
use horizon_core::nbt::Compound;
use mod_api::{BlockChangeCause, Hooks, ModEntry};
use std::sync::{Arc, Mutex};

type Heard = Arc<Mutex<Vec<([i32; 3], BlockChangeCause, Option<Compound>)>>>;

struct Log(Heard);

#[mod_api::__subscriptions]
impl Hooks for Log {
    fn block_changed_by(
        &self,
        _: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockChangedByEvent<'_>,
    ) {
        self.0.lock().unwrap().push((
            [event.pos.x, event.pos.y, event.pos.z],
            event.cause.clone(),
            event.old_block_entity.clone(),
        ));
    }
}

fn logging(heard: &Heard) -> mod_api::Mods {
    vec![ModEntry::new("blocklog", Box::new(Log(heard.clone())))].into()
}

/// The causes heard at `pos`, in order.
fn causes(heard: &Heard, pos: [i32; 3]) -> Vec<BlockChangeCause> {
    heard
        .lock()
        .unwrap()
        .iter()
        .filter(|(at, _, _)| *at == pos)
        .map(|(_, cause, _)| cause.clone())
        .collect()
}

fn open(game: &mut super::Game<'_>) {
    game.build_registries();
    game.set_allow_commands(true);
    game.options.dedicated = Some(Vec::new());
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    super::Game::sync_block_change_causes();
}

/// A write asks only what the tick last synced (`sync_block_change_causes`), one thread-local
/// read, not the hook table: a listener is heard from the next sync on, and not after a sync that
/// finds none.
#[test]
fn a_write_hears_block_changed_by_as_the_tick_last_synced_it() {
    let heard = Heard::default();
    mod_platform::testing::with_mods(logging(&heard), || {
        horizon_world::level::change_cause::set_active(false);
        assert!(!super::block_change_cause::heard(), "not synced yet");
        super::Game::sync_block_change_causes();
        assert!(super::block_change_cause::heard());
    });
    horizon_world::level::change_cause::set_active(true);
    assert!(
        super::block_change_cause::heard(),
        "the last sync still holds"
    );
    super::Game::sync_block_change_causes();
    assert!(!super::block_change_cause::heard());
}

#[test]
#[ignore = "daily"]
fn block_changed_by_names_the_player_the_command_the_explosion_and_the_mod() {
    use super::mod_api_host::LevelTicks;
    use crate::game::api_values::TryIntoApi;
    use mod_api::{BlockUpdateFlags, LevelWriteHost};
    let heard = Heard::default();
    mod_platform::testing::with_mods(logging(&heard), || {
        with_guests(|game| {
            open(game);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let api_stone = stone.try_into_api().unwrap();
            // A guest's action.
            game.as_guest(12, |g| {
                g.with_level(|_, level, ticks| {
                    LevelWriteHost::set_block(
                        &mut LevelTicks::new(level, ticks),
                        [3, 64, 0],
                        api_stone,
                        BlockUpdateFlags::NEIGHBORS,
                    )
                })
            })
            .unwrap();
            assert_eq!(
                causes(&heard, [3, 64, 0]),
                [BlockChangeCause::Player { uuid: 12 }]
            );
            // A command.
            assert!(game.run_command("setblock 4 64 0 stone"));
            assert_eq!(causes(&heard, [4, 64, 0]), [BlockChangeCause::Command]);
            // A blast with no entity behind it.
            game.server_explode(
                [4.5, 64.5, 0.5],
                2.0,
                super::explosion::BlockInteraction::Destroy,
                false,
            )
            .unwrap();
            assert!(
                causes(&heard, [4, 64, 0]).contains(&BlockChangeCause::Explosion {
                    kind: None,
                    uuid: None
                }),
                "{:?}",
                causes(&heard, [4, 64, 0])
            );
            // A mod's edit, which `block_changed` doesn't hear.
            let dimension = game.dim.id().to_owned();
            let edit = mod_api::BlockEdit {
                palette: vec![api_stone],
                filters: Vec::new(),
                runs: vec![mod_api::BlockRun {
                    x: 6,
                    z: 0,
                    y: 64,
                    height: 1,
                    surface: None,
                    block: 0,
                    only: None,
                }],
            };
            assert_eq!(game.edit_blocks(&dimension, &edit), Ok(1));
            assert!(matches!(
                causes(&heard, [6, 64, 0]).as_slice(),
                [BlockChangeCause::Mod { .. }]
            ));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_rollback_restores_a_chest_and_a_sign_from_what_block_changed_by_kept() {
    use crate::game::api_values::TryIntoApi;
    let heard = Heard::default();
    mod_platform::testing::with_mods(logging(&heard), || {
        with_guests(|game| {
            open(game);
            assert!(game.run_command(
                "setblock 1 64 0 chest{Items:[{Slot:0b,id:\"minecraft:apple\",count:20}]}"
            ));
            assert!(game.run_command(
                "setblock 2 64 0 oak_sign{front_text:{messages:[\"Keep out\",\"\",\"\",\"\"]}}"
            ));
            let level = game.level(game.dim.id()).unwrap();
            let before = |game: &mut super::Game<'_>, pos| {
                let entity = game.block_entity(level, pos).unwrap();
                game.block_entity_data(entity).unwrap()
            };
            let (chest, sign) = (before(game, [1, 64, 0]), before(game, [2, 64, 0]));
            assert!(chest.contains_key(&"Items".into()), "{chest:?}");
            // A grief: both go, and the log keeps what they held.
            assert!(game.run_command("fill 1 64 0 2 64 0 air"));
            let kept = |pos| {
                heard
                    .lock()
                    .unwrap()
                    .iter()
                    .rev()
                    .find(|(at, cause, _)| *at == pos && *cause == BlockChangeCause::Command)
                    .and_then(|(_, _, entity)| entity.clone())
                    .unwrap()
            };
            let (kept_chest, kept_sign) = (kept([1, 64, 0]), kept([2, 64, 0]));
            assert_eq!((&kept_chest, &kept_sign), (&chest, &sign));
            // The rollback: the blocks back in one edit, then their data.
            let registry = &game.pack.assets.registry;
            let state = |name: &str| {
                registry
                    .default_state(name)
                    .unwrap()
                    .try_into_api()
                    .unwrap()
            };
            let edit = mod_api::BlockEdit {
                palette: vec![state("minecraft:chest"), state("minecraft:oak_sign")],
                filters: Vec::new(),
                runs: [(1, 0), (2, 1)]
                    .map(|(x, block)| mod_api::BlockRun {
                        x,
                        z: 0,
                        y: 64,
                        height: 1,
                        surface: None,
                        block,
                        only: None,
                    })
                    .to_vec(),
            };
            let dimension = game.dim.id().to_owned();
            assert_eq!(game.edit_blocks(&dimension, &edit), Ok(2));
            for (pos, data) in [([1, 64, 0], kept_chest), ([2, 64, 0], kept_sign)] {
                let entity = game.block_entity(level, pos).unwrap();
                game.block_entity_replace_data(entity, data).unwrap();
            }
            assert_eq!(before(game, [1, 64, 0]), chest);
            assert_eq!(before(game, [2, 64, 0]), sign);
        });
    });
}

type Changes = Arc<Mutex<Vec<([i32; 3], mod_api::BlockState, mod_api::BlockState)>>>;

/// Keeps each change's position, old state and new state.
struct States(Changes);

#[mod_api::__subscriptions]
impl Hooks for States {
    fn block_changed_by(
        &self,
        _: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockChangedByEvent<'_>,
    ) {
        self.0.lock().unwrap().push((
            [event.pos.x, event.pos.y, event.pos.z],
            event.old,
            event.new,
        ));
    }
}

/// A bulk edit that writes one position twice reports the writes in the order they happened, so
/// a log replays air, then stone, then a chest.
#[test]
#[ignore = "daily"]
fn a_bulk_edit_reports_one_positions_writes_in_order() {
    use crate::game::api_values::TryIntoApi;
    let changes = Changes::default();
    let mods: mod_api::Mods =
        vec![ModEntry::new("blocklog", Box::new(States(changes.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            open(game);
            let registry = &game.pack.assets.registry;
            let state = |name: &str| {
                registry
                    .default_state(name)
                    .unwrap()
                    .try_into_api()
                    .unwrap()
            };
            let (air, stone, chest) = (
                state("minecraft:air"),
                state("minecraft:stone"),
                state("minecraft:chest"),
            );
            let run = |block| mod_api::BlockRun {
                x: 5,
                z: 0,
                y: 64,
                height: 1,
                surface: None,
                block,
                only: None,
            };
            let edit = mod_api::BlockEdit {
                palette: vec![stone, chest],
                filters: Vec::new(),
                runs: vec![run(0), run(1)],
            };
            let dimension = game.dim.id().to_owned();
            game.edit_blocks(&dimension, &edit).unwrap();
            let at: Vec<_> = changes
                .lock()
                .unwrap()
                .iter()
                .filter(|(pos, _, _)| *pos == [5, 64, 0])
                .map(|&(_, old, new)| (old, new))
                .collect();
            assert_eq!(at, [(air, stone), (stone, chest)]);
        });
    });
}

/// A bulk edit that takes a chest away, puts one back and takes it again reports what each
/// removal took: the filled chest first, then the empty one the edit placed in between.
#[test]
#[ignore = "daily"]
fn a_bulk_edits_second_removal_carries_the_chest_it_placed() {
    use crate::game::api_values::TryIntoApi;
    let heard = Heard::default();
    mod_platform::testing::with_mods(logging(&heard), || {
        with_guests(|game| {
            open(game);
            assert!(game.run_command(
                "setblock 9 64 0 chest{Items:[{Slot:0b,id:\"minecraft:apple\",count:20}]}"
            ));
            let registry = &game.pack.assets.registry;
            let state = |name: &str| {
                registry
                    .default_state(name)
                    .unwrap()
                    .try_into_api()
                    .unwrap()
            };
            let run = |block| mod_api::BlockRun {
                x: 9,
                z: 0,
                y: 64,
                height: 1,
                surface: None,
                block,
                only: None,
            };
            let edit = mod_api::BlockEdit {
                palette: vec![state("minecraft:air"), state("minecraft:chest")],
                filters: Vec::new(),
                runs: vec![run(0), run(1), run(0)],
            };
            let dimension = game.dim.id().to_owned();
            game.edit_blocks(&dimension, &edit).unwrap();
            let held: Vec<Option<Compound>> = heard
                .lock()
                .unwrap()
                .iter()
                .filter(|(at, cause, _)| {
                    *at == [9, 64, 0] && matches!(cause, BlockChangeCause::Mod { .. })
                })
                .map(|(_, _, entity)| entity.clone())
                .collect();
            // How many stacks a removed chest held: None for no block entity.
            let stacks = |entity: &Option<Compound>| {
                entity.as_ref().map(|data| match data.get(&"Items".into()) {
                    Some(horizon_core::nbt::Tag::List(items)) => items.len(),
                    _ => 0,
                })
            };
            let counts: Vec<Option<usize>> = held.iter().map(stacks).collect();
            // The filled chest, nothing for the air, then the empty chest the edit placed.
            assert_eq!(counts, [Some(1), None, Some(0)]);
        });
    });
}

/// A bulk edit that takes a named, locked chest away, puts a chest back and takes it again
/// reports the name and lock with the first removal only: the chest the edit placed has neither.
#[test]
#[ignore = "daily"]
fn a_bulk_edits_second_removal_has_no_name_or_lock_from_the_first() {
    use crate::game::api_values::TryIntoApi;
    let heard = Heard::default();
    mod_platform::testing::with_mods(logging(&heard), || {
        with_guests(|game| {
            open(game);
            assert!(game.run_command(
                r#"setblock 11 64 0 chest{CustomName:"Stash",lock:{items:"minecraft:diamond"}}"#
            ));
            let registry = &game.pack.assets.registry;
            let state = |name: &str| {
                registry
                    .default_state(name)
                    .unwrap()
                    .try_into_api()
                    .unwrap()
            };
            let run = |block| mod_api::BlockRun {
                x: 11,
                z: 0,
                y: 64,
                height: 1,
                surface: None,
                block,
                only: None,
            };
            let edit = mod_api::BlockEdit {
                palette: vec![state("minecraft:air"), state("minecraft:chest")],
                filters: Vec::new(),
                runs: vec![run(0), run(1), run(0)],
            };
            let dimension = game.dim.id().to_owned();
            game.edit_blocks(&dimension, &edit).unwrap();
            // Whether each removal carried a name and a lock: None for no block entity.
            let marks: Vec<Option<(bool, bool)>> = heard
                .lock()
                .unwrap()
                .iter()
                .filter(|(at, cause, _)| {
                    *at == [11, 64, 0] && matches!(cause, BlockChangeCause::Mod { .. })
                })
                .map(|(_, _, entity)| {
                    entity.as_ref().map(|data| {
                        (
                            data.get(&"CustomName".into()).is_some(),
                            data.get(&"lock".into()).is_some(),
                        )
                    })
                })
                .collect();
            assert_eq!(marks, [Some((true, true)), None, Some((false, false))]);
        });
    });
}

/// A bulk edit gives each write the block entity made for it, by the entity at that step: a chest
/// placed on air, turned to face east (it keeps its entity) and then replaced leaves no chest's
/// entity behind, so air has none and a hopper has its own.
#[test]
#[ignore = "daily"]
fn a_bulk_edit_gives_each_write_the_block_entity_made_for_it() {
    use crate::game::api_values::TryIntoApi;
    let heard = Heard::default();
    mod_platform::testing::with_mods(logging(&heard), || {
        with_guests(|game| {
            open(game);
            assert!(game.run_command("setblock 12 64 0 chest[facing=east]"));
            let registry = &game.pack.assets.registry;
            let state = |name: &str| {
                registry
                    .default_state(name)
                    .unwrap()
                    .try_into_api()
                    .unwrap()
            };
            let east = game.world.block(12, 64, 0).try_into_api().unwrap();
            let palette = vec![
                state("minecraft:air"),
                state("minecraft:chest"),
                east,
                state("minecraft:hopper"),
            ];
            let dimension = game.dim.id().to_owned();
            for (x, last) in [(13, 0), (15, 3)] {
                let run = |block| mod_api::BlockRun {
                    x,
                    z: 0,
                    y: 64,
                    height: 1,
                    surface: None,
                    block,
                    only: None,
                };
                let edit = mod_api::BlockEdit {
                    palette: palette.clone(),
                    filters: Vec::new(),
                    runs: vec![run(1), run(2), run(last)],
                };
                game.edit_blocks(&dimension, &edit).unwrap();
            }
            assert!(
                game.world.block_entities.get(&(13, 64, 0)).is_none(),
                "air has no block entity"
            );
            assert!(
                game.world
                    .block_entities
                    .get(&(15, 64, 0))
                    .is_some_and(|entity| entity.fits("minecraft:hopper")),
                "the hopper has its own block entity"
            );
        });
    });
}

const NUMBERED: &str = "audit:numbered";

/// A mod block whose block entity factory numbers each instance it makes (`Serial`, from 1), and
/// a `block_changed_by` log.
#[derive(Clone)]
struct Numbered {
    made: Arc<std::sync::atomic::AtomicI32>,
    heard: Heard,
}

#[mod_api::horizon_part]
impl mod_api::BlockPart for Numbered {}
#[mod_api::horizon_part]
impl mod_api::BlockEntityPart for Numbered {
    fn block_entity(
        &self,
        _: mod_api::LevelSide<'_>,
        _: &mut mod_api::BlockEntityEvent<'_>,
    ) -> Option<Compound> {
        let serial = self.made.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        Some(Compound::from([(
            "Serial".into(),
            horizon_core::nbt::Tag::Int(serial),
        )]))
    }
}

#[mod_api::__subscriptions]
impl Hooks for Numbered {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let kind = r.block_entity_type("numbered").blocks(&[NUMBERED]).build();
        r.block_entity_part(&kind, self.clone()).unwrap();
    }

    fn blocks(&self, _: &mod_api::RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
        event
            .blocks
            .push(mod_api::Block::new(NUMBERED, "minecraft:white_banner"));
    }

    fn block_changed_by(
        &self,
        host: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockChangedByEvent<'_>,
    ) {
        Log(self.heard.clone()).block_changed_by(host, event);
    }
}

/// A bulk edit's audit reports the block entity the edit takes away, never a new one: a mod block
/// whose factory numbers each instance, placed and taken away again in one edit, is reported with
/// the number of the instance placed, and the factory runs once, for the one placement.
#[test]
#[ignore = "daily"]
fn a_bulk_edit_reports_the_instance_it_removed_without_making_another() {
    use crate::game::api_values::TryIntoApi;
    use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game_at};
    if run_fresh_cases(
        "game::native_block_changed_by_tests::a_bulk_edit_reports_the_instance_it_removed_without_making_another",
        "HORIZON_BULK_AUDIT_CHILD",
        &["game"],
    ) {
        return;
    }
    let heard = Heard::default();
    let made = Arc::new(std::sync::atomic::AtomicI32::new(0));
    let numbered = Numbered {
        made: made.clone(),
        heard: heard.clone(),
    };
    let mods: mod_api::Mods = vec![ModEntry::new("audit", Box::new(numbered))].into();
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = crate::game::mods::content_root(&base, &Default::default())
        .unwrap()
        .prepared()
        .to_path_buf();
    with_game_at(root, |game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        super::Game::sync_block_change_causes();
        let registry = &game.pack.assets.registry;
        let state = |name: &str| {
            registry
                .default_state(name)
                .unwrap()
                .try_into_api()
                .unwrap()
        };
        let run = |block| mod_api::BlockRun {
            x: 3,
            z: 0,
            y: 64,
            height: 1,
            surface: None,
            block,
            only: None,
        };
        let edit = mod_api::BlockEdit {
            palette: vec![state("minecraft:air"), state(NUMBERED)],
            filters: Vec::new(),
            runs: vec![run(1), run(0)],
        };
        let dimension = game.dim.id().to_owned();
        game.edit_blocks(&dimension, &edit).unwrap();
        let serials: Vec<Option<i32>> = heard
            .lock()
            .unwrap()
            .iter()
            .filter(|(at, cause, _)| {
                *at == [3, 64, 0] && matches!(cause, BlockChangeCause::Mod { .. })
            })
            .map(|(_, _, entity)| {
                entity
                    .as_ref()
                    .map(|data| match data.get(&"Serial".into()) {
                        Some(horizon_core::nbt::Tag::Int(serial)) => *serial,
                        _ => 0,
                    })
            })
            .collect();
        // Nothing for the air, then the instance the edit placed: number 1.
        assert_eq!(serials, [None, Some(1)]);
        assert_eq!(
            made.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the factory runs for the one placement only"
        );
    });
}

/// A falling block's landing is the falling block's change: its entity, not `Unknown`. So is the
/// frogspawn that it breaks.
#[test]
#[ignore = "daily"]
fn a_falling_blocks_landing_names_the_falling_block() {
    let heard = Heard::default();
    mod_platform::testing::with_mods(logging(&heard), || {
        with_guests(|game| {
            open(game);
            // A floor, or the landing has air below it and breaks instead of placing.
            assert!(game.run_command("setblock 7 63 0 stone"));
            let sand = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sand")
                .unwrap();
            let dimension = game.dim.id().to_owned();
            assert!(game.spawn_falling_block(
                &dimension,
                sand,
                [7.5, 66.0, 0.5],
                [0.0; 3],
                mod_api::Falling::default()
            ));
            let join = game.falling[0].join;
            let block = game.falling.extract(join).unwrap();
            let id = block.id;
            assert!(game.run_command("setblock 7 65 0 frogspawn"));
            game.falling_block_breaks(
                &block,
                vec![horizon_core::position::BlockPos::new(7, 65, 0)],
            );
            let broken = causes(&heard, [7, 65, 0]);
            assert!(
                matches!(
                    broken.as_slice(),
                    [_, BlockChangeCause::Entity { kind, .. }] if kind == "minecraft:falling_block"
                ),
                "{broken:?}"
            );
            game.finish_falling_block(block, [7, 64, 0]);
            game.falling.retire_extracted(id, join);
            let causes = causes(&heard, [7, 64, 0]);
            assert!(
                matches!(
                    causes.as_slice(),
                    [BlockChangeCause::Entity { kind, .. }] if kind == "minecraft:falling_block"
                ),
                "{causes:?}"
            );
        });
    });
}

type Swaps = Arc<Mutex<Vec<(String, Option<u32>, Option<u32>)>>>;

/// Hears each armor stand swap done (slot, placed count, taken count), and refuses every attempt
/// with `refuse`.
struct Stands {
    swaps: Swaps,
    refuse: bool,
}

#[mod_api::__subscriptions]
impl Hooks for Stands {
    fn armor_stand_manipulate(
        &self,
        _: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::ArmorStandManipulateEvent<'_>,
    ) -> mod_api::Flow {
        if self.refuse {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }
    fn armor_stand_manipulated(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::ArmorStandManipulatedEvent<'_>,
    ) {
        self.swaps.lock().unwrap().push((
            event.slot.to_owned(),
            event.placed.map(|s| s.count()),
            event.taken.map(|s| s.count()),
        ));
    }
}

/// A guest's click on stand 950 with `held` in hand; what the hand holds after.
fn click_stand(
    game: &mut super::Game<'_>,
    held: Option<horizon_client::items::ItemStack>,
) -> Option<String> {
    game.as_guest(12, |g| {
        g.inventory[0] = held;
        g.interact_armor_stand(Some(crate::game::InteractTarget {
            id: 950,
            location: [0.0, 1.0, 0.0],
        }));
        g.inventory[0].as_ref().map(|s| s.item.to_string())
    })
    .unwrap()
}

/// A swap heard after it is done, both ways, and a refused attempt not heard and not done.
#[test]
#[ignore = "daily"]
fn an_armor_stand_swap_is_heard_done_and_a_refused_one_is_not() {
    use horizon_client::entities::ArmorStand;
    use horizon_client::items::ItemStack;
    for refuse in [false, true] {
        let swaps = Swaps::default();
        let mods: mod_api::Mods = vec![ModEntry::new(
            "stands",
            Box::new(Stands {
                swaps: swaps.clone(),
                refuse,
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_guests(|game| {
                open(game);
                game.armor_stands.push(ArmorStand::new(
                    950,
                    horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                ));
                let helmet = ItemStack::new("minecraft:iron_helmet", 1);
                let left = click_stand(game, Some(helmet));
                let head = game.armor_stands[0].equipment[5].clone();
                if refuse {
                    assert_eq!(left.as_deref(), Some("minecraft:iron_helmet"));
                    assert!(head.is_none());
                    assert!(swaps.lock().unwrap().is_empty());
                    return;
                }
                assert_eq!(left, None);
                assert_eq!(
                    head.map(|s| s.item.to_string()).as_deref(),
                    Some("minecraft:iron_helmet")
                );
                assert_eq!(*swaps.lock().unwrap(), [("head".to_owned(), Some(1), None)]);
                // The empty hand takes it back (a click at the head's height).
                let back = game.as_guest(12, |g| {
                    g.inventory[0] = None;
                    g.interact_armor_stand(Some(crate::game::InteractTarget {
                        id: 950,
                        location: [0.0, 1.8, 0.0],
                    }));
                    g.inventory[0].as_ref().map(|s| s.item.to_string())
                });
                assert_eq!(back.flatten().as_deref(), Some("minecraft:iron_helmet"));
                assert_eq!(
                    swaps.lock().unwrap()[1..],
                    [("head".to_owned(), None, Some(1))]
                );
            });
        });
    }
}

type FrameChanges = Arc<Mutex<Vec<(String, String)>>>;

struct Frames(FrameChanges);

#[mod_api::__subscriptions]
impl Hooks for Frames {
    fn player_item_frame_change(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PlayerItemFrameChangeEvent<'_>,
    ) {
        self.0
            .lock()
            .unwrap()
            .push((event.action.to_owned(), event.item.to_owned()));
    }
}

/// A player breaking a frame with an item in it is heard with that item, the one dropped with it.
#[test]
#[ignore = "daily"]
fn a_frame_a_player_breaks_is_heard_with_its_old_item() {
    use horizon_client::entities::ItemFrame;
    use horizon_client::items::ItemStack;
    let changes = FrameChanges::default();
    let mods: mod_api::Mods =
        vec![ModEntry::new("frames", Box::new(Frames(changes.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            open(game);
            game.item_frames.push(ItemFrame {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: 951,
                pos: [8, 64, 0],
                facing: 3,
                glow: false,
                item: Some(ItemStack::new("minecraft:apple", 1)),
                rotation: 0,
                drop_chance: 1.0,
                fixed: true,
                invisible: false,
                custom_name: None,
                random: horizon_core::random::EntityRandom::own(
                    horizon_core::random::LegacyRandom::new(0),
                ),
                check_interval: 0,
                size_answer: None,
            });
            // A creative player's shot breaks a fixed frame whole, item and all.
            assert_eq!(
                game.as_guest(12, |g| g.projectile_hurts_frame_from(
                    951,
                    Some(crate::game::commands::Target::Player),
                    true,
                    "minecraft:arrow",
                )),
                Some(true)
            );
            assert!(game.item_frames.is_empty());
            assert_eq!(
                *changes.lock().unwrap(),
                [("break".to_owned(), "minecraft:apple".to_owned())]
            );
        });
    });
}
