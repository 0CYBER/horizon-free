use super::{BlockEntityTick, BlockEntityTickSlot, OwnBlockEntities, TickedKind};
use crate::game::Game;
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game_at};
use crate::game::published_loops::LoopFlow;
use horizon_client::block_entities::Pos;
use horizon_client::containers::{BlockEntity, ModBlockEntity};
use horizon_core::geometry::Vec3;
use mod_api::*;
use std::sync::{Arc, OnceLock};

const A: &str = "own_a:machine";
const B: &str = "own_b:machine";
const DETECTOR: &str = "minecraft:daylight_detector";

/// A mod whose block `block` makes its ticking block entity type of the same id, which is
/// also valid on the block `also_on` (`BlockEntityType.validBlocks`, added by this mod).
struct Machines {
    block: &'static str,
    also_on: Option<&'static str>,
    keys: OnceLock<(BlockEntityTypeKey, BlockKey)>,
}
impl Machines {
    fn new(block: &'static str, also_on: Option<&'static str>) -> Self {
        Self {
            block,
            also_on,
            keys: OnceLock::new(),
        }
    }
}
#[mod_api::__subscriptions]
impl Hooks for Machines {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let kind = r.block_entity_type("machine").blocks(&[self.block]).build();
        r.block_entity_part(&kind, Ticks(self.block)).unwrap();
        if let Some(other) = self.also_on {
            let keys = (kind, r.block_key(other));
            assert_eq!(*self.keys.get_or_init(|| keys), keys);
        }
    }
    fn blocks(&self, _: &RegistrationContext, event: &mut BlocksEvent<'_>) {
        event
            .blocks
            .push(mod_api::Block::new(self.block, "minecraft:stone"));
    }
    fn block_entity_type_add_blocks(
        &self,
        _: &RegistrationContext,
        event: &mut BlockEntityTypeAddBlocksEvent<'_>,
    ) {
        if let Some(&(kind, block)) = self.keys.get() {
            event.modify(kind, &[block]);
        }
    }
}
/// Makes block `self.0`'s block entity tick, and notes each tick in the entity's data:
/// [`mark`] of the type whose part ran.
struct Ticks(&'static str);
#[mod_api::horizon_part]
impl BlockPart for Ticks {}
#[mod_api::horizon_part]
impl BlockEntityPart for Ticks {
    fn block_entity_ticks(&self, _: &dyn Host, event: &mut BlockEntityTicksEvent<'_>) {
        if event.block == self.0 {
            event.ticks = true;
        }
    }
    fn block_entity_tick(&self, _: &mut dyn ServerHost, event: &mut BlockEntityTickEvent<'_>) {
        event.entity.data.push(mark(self.0));
    }
}
/// What a tick of mod A's type (1) or mod B's (2) leaves in a block entity's data.
fn mark(kind: &str) -> i32 {
    if kind == A { 1 } else { 2 }
}

/// Counts what it is asked about, and notes those of its own types.
struct Count {
    own: OwnBlockEntities,
    visited: u32,
    mine: Vec<Pos>,
}
impl Count {
    fn new(ids: &'static [&'static str]) -> Self {
        Self {
            own: OwnBlockEntities::new(ids),
            visited: 0,
            mine: Vec::new(),
        }
    }
}
impl BlockEntityTickSlot for Count {
    fn before(&mut self, tick: &mut BlockEntityTick<'_, '_>) -> LoopFlow {
        self.visited += 1;
        if self.own.contains(tick) {
            self.mine.push(tick.pos);
        }
        LoopFlow::Continue
    }
}

/// `mods` installed, a game on the prepared resources with a player over chunk (0, 0), whose
/// blocks tick, and `placed` set there as a player's placement sets them.
fn with_machines(mods: Mods, placed: &[(Pos, &str)], test: impl FnOnce(&mut Game<'_>)) {
    mod_platform::testing::with_mods(mods.clone(), || {
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_api::__private::mark_game_thread();
        let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let root = crate::game::mods::content_root(&base, &Default::default()).unwrap();
        with_game_at(root.prepared().to_path_buf(), |game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(8.5, 65.0, 8.5))
                    .unwrap(),
            );
            game.update_chunk_tickets();
            let level = game.level(game.dim.id()).unwrap();
            for &((x, y, z), block) in placed {
                let state = game.pack.assets.registry.default_state(block).unwrap();
                assert!(
                    game.level_set_block(level, [x, y, z], state, BlockUpdateFlags::NONE)
                        .unwrap()
                );
            }
            test(game);
        });
    });
}

/// The block `block` at `pos` with a new block entity of the mod type `kind` on it, as a save
/// that holds it loads it.
fn place_mod_entity(game: &mut Game<'_>, pos: Pos, block: &str, kind: &str) {
    let state = game.pack.assets.registry.default_state(block).unwrap();
    game.world.set(pos.0, pos.1, pos.2, state).unwrap();
    let entity = ModBlockEntity::new(kind.into(), Default::default());
    game.world
        .block_entities
        .insert(pos, BlockEntity::Mod(Box::new(entity)));
}

/// The data of the mod block entity at `pos`: a [`mark`] for each of its ticks.
fn ticks_of(game: &Game<'_>, pos: Pos) -> Vec<i32> {
    match game.world.block_entities.get(&pos) {
        Some(BlockEntity::Mod(entity)) => entity.data.clone(),
        _ => panic!("no mod block entity at {pos:?}"),
    }
}

/// Two mods' block entities and a hopper in one world, one of mod B's standing on mod A's block
/// (B made its type valid there): each mod's slot is asked about all of them and counts only
/// its own entities, whatever block they stand on. An id with no type counts nothing.
#[test]
#[ignore = "daily"]
fn each_slot_counts_only_its_own_mods_block_entities() {
    // The content root freezes the process's block entity types.
    if run_fresh_cases(
        "game::block_entity_ticks::own_block_entity_tests::each_slot_counts_only_its_own_mods_block_entities",
        "HORIZON_OWN_BLOCK_ENTITIES_CHILD",
        &["run"],
    ) {
        return;
    }
    let mods: Mods = vec![
        ModEntry::new("own_a", Box::new(Machines::new(A, None))),
        ModEntry::new("own_b", Box::new(Machines::new(B, Some(A)))),
    ]
    .into();
    let (a, b, c) = ((1, 64, 1), (3, 64, 1), (5, 64, 1));
    let placed = [(a, A), (b, B), (c, A), ((7, 64, 1), "minecraft:hopper")];
    with_machines(mods, &placed, |game| {
        // Mod B's entity on mod A's block.
        let d = (9, 64, 1);
        assert!(horizon_client::block_entity_types::additional_valid(A, B));
        place_mod_entity(game, d, A, B);
        // An empty hopper with nothing to take sleeps and is not visited.
        if let Some(BlockEntity::Chest(items)) = game.world.block_entities.get_mut(&(7, 64, 1)) {
            items[0] = Some(horizon_client::items::ItemStack::new("minecraft:stone", 1));
        }
        let mut slots = (
            Count::new(&[A]),
            (Count::new(&[B]), Count::new(&["own_a:missing"])),
        );
        for _ in 0..2 {
            game.tick_block_entities_with(&mut slots).unwrap();
        }
        let (own_a, (own_b, missing)) = &mut slots;
        assert_eq!(
            (own_a.visited, own_b.visited, missing.visited),
            (10, 10, 10)
        );
        own_a.mine.sort_unstable();
        own_b.mine.sort_unstable();
        assert_eq!(own_a.mine, [a, a, c, c]);
        assert_eq!(own_b.mine, [b, b, d, d]);
        assert_eq!(missing.mine, []);
    });
}

/// Mod B's block entity standing on a vanilla block, a daylight detector, that B made its type
/// valid on, beside each mod's own block and a detector with its vanilla block entity: mod B's
/// slot counts it, mod A's doesn't, and it ticks as B's. Neither counts the vanilla detector.
#[test]
#[ignore = "daily"]
fn a_mods_block_entity_on_a_vanilla_block_is_only_its_own_mods() {
    // The content root freezes the process's block entity types.
    if run_fresh_cases(
        "game::block_entity_ticks::own_block_entity_tests::a_mods_block_entity_on_a_vanilla_block_is_only_its_own_mods",
        "HORIZON_OWN_BLOCK_ENTITIES_CHILD",
        &["run"],
    ) {
        return;
    }
    let mods: Mods = vec![
        ModEntry::new("own_a", Box::new(Machines::new(A, None))),
        ModEntry::new("own_b", Box::new(Machines::new(B, Some(DETECTOR)))),
    ]
    .into();
    let (a, b, vanilla) = ((1, 64, 1), (3, 64, 1), (7, 64, 1));
    with_machines(mods, &[(a, A), (b, B), (vanilla, DETECTOR)], |game| {
        assert!(matches!(
            game.world.block_entities.get(&vanilla),
            Some(BlockEntity::DaylightDetector)
        ));
        let d = (5, 64, 1);
        assert!(horizon_client::block_entity_types::additional_valid(
            DETECTOR, B
        ));
        assert!(!horizon_client::block_entity_types::additional_valid(
            DETECTOR, A
        ));
        place_mod_entity(game, d, DETECTOR, B);
        let mut slots = (Count::new(&[A]), Count::new(&[B]));
        for _ in 0..2 {
            game.tick_block_entities_with(&mut slots).unwrap();
        }
        let (own_a, own_b) = &mut slots;
        assert_eq!((own_a.visited, own_b.visited), (8, 8));
        own_a.mine.sort_unstable();
        own_b.mine.sort_unstable();
        assert_eq!(own_a.mine, [a, a]);
        assert_eq!(own_b.mine, [b, b, d, d]);
        assert_eq!(ticks_of(game, d), [2, 2]);
    });
}

/// Once, when asked about the block entity at `at`, replaces it in place (the loop's ticker
/// stays live) with a new one of mod B's type and answers Continue. Notes the entities it
/// sees after their tick.
struct Swap {
    at: Option<Pos>,
    after: Vec<Pos>,
}
impl BlockEntityTickSlot for Swap {
    fn before(&mut self, tick: &mut BlockEntityTick<'_, '_>) -> LoopFlow {
        if self.at == Some(tick.pos) {
            self.at = None;
            let Some(BlockEntity::Mod(entity)) = tick.block_entity() else {
                panic!("no mod block entity at {:?}", tick.pos);
            };
            **entity = ModBlockEntity::new(B.into(), Default::default());
        }
        LoopFlow::Continue
    }
    fn after(&mut self, tick: &mut BlockEntityTick<'_, '_>) {
        self.after.push(tick.pos);
    }
}

/// For each entry: its position, whether the cursor is of mod A's type and of mod B's, and
/// the type of the block entity standing there.
type Entry = (Pos, bool, bool, &'static str);

/// Notes each entry, as [`Entry`], before and after its tick.
struct Seen {
    a: OwnBlockEntities,
    b: OwnBlockEntities,
    before: Vec<Entry>,
    after: Vec<Entry>,
}
impl Seen {
    fn new() -> Self {
        Self {
            a: OwnBlockEntities::new(&[A]),
            b: OwnBlockEntities::new(&[B]),
            before: Vec::new(),
            after: Vec::new(),
        }
    }
    fn entry(&mut self, tick: &mut BlockEntityTick<'_, '_>) -> Entry {
        assert_eq!(tick.kind, TickedKind::Mod);
        let standing = match tick.block_entity() {
            Some(BlockEntity::Mod(entity)) if entity.id() == A => A,
            Some(BlockEntity::Mod(entity)) if entity.id() == B => B,
            _ => "other",
        };
        (
            tick.pos,
            self.a.contains(tick),
            self.b.contains(tick),
            standing,
        )
    }
}
impl BlockEntityTickSlot for Seen {
    fn before(&mut self, tick: &mut BlockEntityTick<'_, '_>) -> LoopFlow {
        let entry = self.entry(tick);
        self.before.push(entry);
        LoopFlow::Continue
    }
    fn after(&mut self, tick: &mut BlockEntityTick<'_, '_>) {
        let entry = self.entry(tick);
        self.after.push(entry);
    }
}

/// A slot's `before` replaces mod A's block entity with one of mod B's type and continues: a
/// later slot's `before` in the same entry still gets the cursor from before the edit (mod
/// A's type, though B's entity stands there), the replaced entity does not tick, as A's or at
/// all, and no slot's `after` sees it. The next pass visits it as B's.
#[test]
#[ignore = "daily"]
fn an_entity_replaced_by_another_mods_type_does_not_tick_as_the_old_one() {
    // The content root freezes the process's block entity types.
    if run_fresh_cases(
        "game::block_entity_ticks::own_block_entity_tests::an_entity_replaced_by_another_mods_type_does_not_tick_as_the_old_one",
        "HORIZON_OWN_BLOCK_ENTITIES_CHILD",
        &["run"],
    ) {
        return;
    }
    let mods: Mods = vec![
        ModEntry::new("own_a", Box::new(Machines::new(A, None))),
        ModEntry::new("own_b", Box::new(Machines::new(B, Some(A)))),
    ]
    .into();
    let (a, c) = ((1, 64, 1), (3, 64, 1));
    with_machines(mods, &[(a, A), (c, A)], |game| {
        let mut slots = (
            Swap {
                at: Some(a),
                after: Vec::new(),
            },
            Seen::new(),
        );
        game.tick_block_entities_with(&mut slots).unwrap();
        let (swap, seen) = &mut slots;
        seen.before.sort_unstable();
        assert_eq!(seen.before, [(a, true, false, B), (c, true, false, A)]);
        assert_eq!(seen.after, [(c, true, false, A)]);
        assert_eq!(swap.after, [c]);
        assert!(ticks_of(game, a).is_empty());
        assert_eq!(ticks_of(game, c), [1]);

        let (swap, seen) = &mut slots;
        (swap.after, seen.before, seen.after) = Default::default();
        game.tick_block_entities_with(&mut slots).unwrap();
        let (swap, seen) = &mut slots;
        seen.before.sort_unstable();
        seen.after.sort_unstable();
        swap.after.sort_unstable();
        assert_eq!(seen.before, [(a, false, true, B), (c, true, false, A)]);
        assert_eq!(seen.after, [(a, false, true, B), (c, true, false, A)]);
        assert_eq!(swap.after, [a, c]);
        assert_eq!(ticks_of(game, a), [2]);
        assert_eq!(ticks_of(game, c), [1, 1]);
    });
}

#[test]
#[ignore = "daily"]
fn waking_a_later_sleeping_ticker_runs_it_in_the_same_pass() {
    if run_fresh_cases(
        "game::block_entity_ticks::own_block_entity_tests::waking_a_later_sleeping_ticker_runs_it_in_the_same_pass",
        "HORIZON_OWN_BLOCK_ENTITIES_CHILD",
        &["run"],
    ) {
        return;
    }
    struct WakeLater {
        a: Pos,
        wake: Vec<Pos>,
        woke: bool,
        seen: Vec<Pos>,
    }
    impl BlockEntityTickSlot for WakeLater {
        fn before(&mut self, tick: &mut BlockEntityTick<'_, '_>) -> LoopFlow {
            self.seen.push(tick.pos);
            if tick.pos == self.a && !self.woke {
                self.woke = true;
                for &pos in &self.wake {
                    let _ = tick.game.world.block_entities.get_mut(&pos);
                }
            }
            LoopFlow::Continue
        }
    }
    let mods: Mods = vec![ModEntry::new("own_a", Box::new(Machines::new(A, None)))].into();
    let (early, a, b, c) = ((1, 64, 1), (3, 64, 1), (5, 64, 1), (7, 64, 1));
    with_machines(mods, &[(early, A), (a, A), (b, A), (c, A)], |game| {
        // First pass initializes states and promotes slots in placement order (early < a < b < c).
        game.tick_block_entities().unwrap();
        game.world.block_entities.sleep(early);
        game.world.block_entities.sleep(b);
        game.world.block_entities.sleep(c);

        // Visiting a wakes both early (slot < a) and b (slot > a); b runs in this same pass in
        // slot order, early waits until the next pass, and c stays skipped.
        let mut slot = WakeLater {
            a,
            wake: vec![early, b],
            woke: false,
            seen: Vec::new(),
        };
        game.tick_block_entities_with(&mut slot).unwrap();
        assert_eq!(slot.seen, [a, b]);
        assert_eq!(ticks_of(game, early), [1]);
        assert_eq!(ticks_of(game, a), [1, 1]);
        assert_eq!(ticks_of(game, b), [1, 1]);
        assert_eq!(ticks_of(game, c), [1]);
        assert!(game.world.block_entities.is_asleep(&c));

        slot.seen.clear();
        game.tick_block_entities_with(&mut slot).unwrap();
        assert_eq!(slot.seen, [early, a, b]);
        assert_eq!(ticks_of(game, early), [1, 1]);
        assert_eq!(ticks_of(game, a), [1, 1, 1]);
        assert_eq!(ticks_of(game, b), [1, 1, 1]);
        assert_eq!(ticks_of(game, c), [1]);
    });
}

/// A part on a vanilla block hears the tick of that block's existing block entity
/// (`block_entity_tick_post`) after it ticks, with a handle to it, and not another
/// block's.
#[test]
#[ignore = "daily"]
fn a_part_on_a_vanilla_block_hears_its_existing_block_entity_tick() {
    if run_fresh_cases(
        "game::block_entity_ticks::own_block_entity_tests::a_part_on_a_vanilla_block_hears_its_existing_block_entity_tick",
        "HORIZON_OWN_BLOCK_ENTITIES_CHILD",
        &["run"],
    ) {
        return;
    }
    static HEARD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    struct Watch;
    #[mod_api::horizon_part]
    impl BlockPart for Watch {}
    #[mod_api::horizon_part]
    impl BlockEntityPart for Watch {
        fn block_entity_tick_post(
            &self,
            host: &mut dyn ServerHost,
            event: &mut BlockEntityTickPostEvent<'_>,
        ) {
            assert_eq!(event.block, "minecraft:hopper");
            assert_eq!(event.entity.position(host), Some([1, 64, 1]));
            HEARD.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
    struct Watcher;
    #[mod_api::__subscriptions]
    impl Hooks for Watcher {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let hopper = r.block_key("minecraft:hopper");
            r.block_entity_part_on_block(hopper, Watch);
        }
    }
    let mods: Mods = vec![ModEntry::new("tick_post", Box::new(Watcher))].into();
    let (hopper, furnace) = ((1, 64, 1), (3, 64, 1));
    with_machines(
        mods,
        &[(hopper, "minecraft:hopper"), (furnace, "minecraft:furnace")],
        |game| {
            game.tick_block_entities().unwrap();
            assert_eq!(HEARD.load(std::sync::atomic::Ordering::SeqCst), 1);
        },
    );
}

/// A chest minecart moved over a sleeping hopper by mod code that an earlier hopper's tick runs is
/// taken from in the same pass: with only a listener of that tick (`block_entity_tick_post`), and
/// with only one of the chest that hopper pulls from (`contents_changed`).
#[test]
#[ignore = "daily"]
fn a_minecart_moved_by_what_a_hopper_runs_is_taken_from_in_the_same_pass() {
    use crate::game::minecarts::{CartKind, Minecart};
    use horizon_client::items::ItemStack;
    use std::sync::atomic::{AtomicBool, Ordering};
    if run_fresh_cases(
        "game::block_entity_ticks::own_block_entity_tests::a_minecart_moved_by_what_a_hopper_runs_is_taken_from_in_the_same_pass",
        "HORIZON_OWN_BLOCK_ENTITIES_CHILD",
        &["post", "contents"],
    ) {
        return;
    }
    const FIRST: Pos = (1, 64, 1);
    const CHEST: Pos = (1, 65, 1);
    const LATER: Pos = (5, 64, 5);
    static CART: OnceLock<EntityRef> = OnceLock::new();
    static MOVE: AtomicBool = AtomicBool::new(false);
    fn push(host: &mut dyn ServerHost) {
        if MOVE.swap(false, Ordering::SeqCst) {
            let cart = *CART.get().unwrap();
            assert!(cart.teleport_to(host, [5.5, 65.1, 5.5], None));
        }
    }
    struct Chest;
    #[mod_api::horizon_part]
    impl BlockPart for Chest {
        fn contents_changed(&self, host: &mut dyn ServerHost, _: &mut ContentsChangedEvent) {
            push(host);
        }
    }
    struct Push;
    #[mod_api::horizon_part]
    impl BlockPart for Push {}
    #[mod_api::horizon_part]
    impl BlockEntityPart for Push {
        fn block_entity_tick_post(
            &self,
            host: &mut dyn ServerHost,
            event: &mut BlockEntityTickPostEvent<'_>,
        ) {
            if event.entity.position(host) == Some([1, 64, 1]) {
                push(host);
            }
        }
    }
    struct Pusher {
        contents: bool,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Pusher {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            if self.contents {
                let chest = r.block_key("minecraft:chest");
                r.block_part(chest, Chest);
            } else {
                let hopper = r.block_key("minecraft:hopper");
                r.block_entity_part_on_block(hopper, Push);
            }
        }
    }
    let contents = std::env::var("HORIZON_OWN_BLOCK_ENTITIES_CHILD").unwrap() == "contents";
    let mods: Mods = vec![ModEntry::new("push", Box::new(Pusher { contents }))].into();
    let placed = [
        (FIRST, "minecraft:hopper"),
        (CHEST, "minecraft:chest"),
        (LATER, "minecraft:hopper"),
    ];
    with_machines(mods, &placed, |game| {
        game.next_entity += 1;
        let id = game.next_entity;
        let mut cart = Minecart::new(id, CartKind::Chest, Vec3::new(5.5, 75.1, 5.5));
        cart.items = vec![Some(ItemStack::new("minecraft:stone", 64)); 27];
        game.carts.push(cart);
        assert!(CART.set(game.entity(id).unwrap()).is_ok());
        let Some(BlockEntity::Chest(items)) = game.world.block_entities.get_mut(&CHEST) else {
            panic!("no chest");
        };
        items[0] = Some(ItemStack::new("minecraft:stone", 64));
        let pass = |game: &mut Game<'_>| {
            game.world.game_time += 1;
            // The first hopper ticks in every pass: only the later one sleeps.
            let _ = game.world.block_entities.get_mut(&FIRST);
            game.tick_block_entities().unwrap();
        };
        for _ in 0..10 {
            pass(game);
        }
        assert!(game.world.block_entities.is_asleep(&LATER));
        MOVE.store(true, Ordering::SeqCst);
        // The first hopper pulls, which the chest's listener hears, once in 8 ticks.
        for _ in 0..8 {
            pass(game);
            if !MOVE.load(Ordering::SeqCst) {
                break;
            }
        }
        assert!(!MOVE.load(Ordering::SeqCst), "the listener moved the cart");
        let held: u32 = match game.world.block_entities.get(&LATER) {
            Some(BlockEntity::Chest(items)) => items.iter().flatten().map(|s| s.count).sum(),
            other => panic!("no hopper: {other:?}"),
        };
        assert_eq!(held, 1, "taken in the pass the minecart was moved in");
    });
}
