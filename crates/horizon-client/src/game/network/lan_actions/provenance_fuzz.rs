//! A seeded fuzz of real play against the real ledger with `track = "valuables"` and
//! `mode = "quarantine"`. Every step is a packet, a command or a server call a guest's turn
//! makes; after each one the test checks that the ledger raised nothing, that no ID exists
//! twice, that every held stack is still whole and with its holder, and that nothing sent to
//! a client carries an ID.
//!
//! `ANTIDUPE_FUZZ_STEPS` sets the step count and `ANTIDUPE_FUZZ_SEED` the seed.
//! `ANTIDUPE_FUZZ_TRACK=all` gives every stack an ID, stackable ones too.
//!
//! A seed fixes the whole run: every step draws from a random of its own, made from the seed
//! and the step's number, the game's unseeded randoms repeat (`random_source::repeat_seeds`),
//! and the test reads the game's maps in a fixed order. Two runs of one seed print the same
//! `ANTIDUPE_FUZZ_DIGEST`, in one process or in two. `ANTIDUPE_FUZZ_TRACE` names a file for
//! every note and every step's state, part by part, and `ANTIDUPE_FUZZ_DUMP` a step whose
//! state is written there in full.
//!
//! A run that fails is shrunk: steps are left out, in parallel runs (`ANTIDUPE_FUZZ_JOBS`),
//! while the same assertion still fails, and the steps that are left are printed as
//! `ANTIDUPE_FUZZ_KEEP`, which replays them. `ANTIDUPE_FUZZ_SHRINK=0` skips that.
//!
//! For a failure, `ANTIDUPE_FUZZ_LOG` sets how many of the last notes are printed,
//! `ANTIDUPE_FUZZ_SLOTS` notes every change of a player's slots with the IDs in them, and
//! `ANTIDUPE_FUZZ_WATCH` names an ID, as a decimal number, whose place and ledger entry are
//! noted whenever they change.
#![cfg(test)]

use super::*;
use crate::game::native_guest_turn_tests::with_guests;
use crate::game::native_inventories::NativeInventoryKind;
use horizon_client::lan::{Out, PlayerSender, playerdata};
use horizon_client::merchant::{ItemCost, MerchantOffer, Trader};
use horizon_core::provenance::{
    Actor, Alert, Census, Flush, Held, Loaded, Minted, Pass, Policy, Query, Report, Sink, StackId,
    Transaction, Verdict,
};
use std::{
    collections::{BTreeMap, VecDeque},
    io::Write as _,
    ops::Range,
    sync::{Arc, Mutex, atomic::AtomicUsize, mpsc::Receiver},
};

/// Its two high bytes make an ID's raw form easy to find in a packet.
const INSTANCE: u16 = 0xabc;
const CHESTS: [(i32, i32, i32); 2] = [(4, 64, 5), (2, 64, 5)];
const FURNACE: (i32, i32, i32) = (4, 64, 7);
/// Stone whose south face a guest places a block on, and the block's place.
const ANCHOR: [i32; 3] = [3, 64, 6];
const PLACED: (i32, i32, i32) = (3, 64, 7);
/// A hopper under the placed box, which it empties, as it takes in what lies on it.
const DRAIN: (i32, i32, i32) = (3, 63, 7);
/// Where the dispenser places a box.
const DISPENSED: (i32, i32, i32) = (2, 64, 6);
const BOXES: [(i32, i32, i32); 2] = [PLACED, DISPENSED];
/// Recipes the guests know, for the recipe book's placement.
const RECIPES: [&str; 9] = [
    "minecraft:oak_button",
    "minecraft:stick",
    "minecraft:stone_button",
    "minecraft:netherite_block",
    "minecraft:netherite_ingot_from_netherite_block",
    "minecraft:diamond_block",
    "minecraft:coal_block",
    "minecraft:raw_iron_block",
    "minecraft:iron_ingot_from_smelting_raw_iron",
];
/// Where `/clone` copies the first chest to.
const CLONE: (i32, i32, i32) = (6, 64, 5);
/// A player who is never on the server: only their file holds their inventories.
const AWAY: u128 = 42;
/// Under the second chest, which it empties.
const HOPPER: (i32, i32, i32) = (2, 63, 5);
const BREWING: (i32, i32, i32) = (3, 64, 3);
const CRAFTER: (i32, i32, i32) = (4, 64, 3);
const ENDER: (i32, i32, i32) = (0, 64, 5);
/// The two halves of one large chest.
const DOUBLE: [(i32, i32, i32); 2] = [(0, 64, 6), (0, 64, 7)];
/// Faces the first chest, which takes what it ejects.
const DROPPER: (i32, i32, i32) = (5, 64, 5);
/// Faces open air.
const DISPENSER: (i32, i32, i32) = (1, 64, 6);
/// A hopper that faces the placed box and fills it.
const FUNNEL: (i32, i32, i32) = (3, 64, 8);
/// The containers a guest opens, besides the placed box.
const OPENED: [(i32, i32, i32); 12] = [
    CHESTS[0], CHESTS[1], CHESTS[0], CHESTS[1], FURNACE, ENDER, DOUBLE[0], DROPPER, DISPENSER,
    HOPPER, FUNNEL, DRAIN,
];
/// One of each makes a netherite pickaxe on the smithing table.
const TEMPLATE: &str = "minecraft:netherite_upgrade_smithing_template";
/// Items that never stack: an ID on one of them can only leave with the item.
const SINGLE: [&str; 8] = [
    "minecraft:netherite_helmet",
    "minecraft:elytra",
    "minecraft:netherite_sword",
    "minecraft:totem_of_undying",
    "minecraft:diamond_pickaxe",
    "minecraft:netherite_pickaxe",
    "minecraft:purple_shulker_box",
    "minecraft:bundle",
];
/// The blocks whose menus keep their slots with the player, the brewing stand and the crafter.
const STATIONS: [(&str, (i32, i32, i32)); 11] = [
    ("crafting_table", (0, 64, 3)),
    ("anvil", (1, 64, 3)),
    ("grindstone", (2, 64, 3)),
    ("brewing_stand", BREWING),
    ("crafter", CRAFTER),
    ("smithing_table", (5, 64, 3)),
    ("beacon", (6, 64, 3)),
    ("stonecutter", (2, 64, 7)),
    ("loom", (1, 64, 7)),
    ("enchanting_table", (5, 64, 7)),
    ("cartography_table", (6, 64, 7)),
];
/// Blocks that take one item of the hand's stack to cook, play, show or shelve, with an item
/// each takes and the most of it an operator puts in a hand.
const DISPLAYS: [(&str, (i32, i32, i32), &str, usize); 7] = [
    ("campfire[lit=false]", (1, 64, 4), "minecraft:beef", 4),
    ("jukebox", (2, 64, 4), "minecraft:music_disc_13", 1),
    ("decorated_pot", (4, 64, 4), "minecraft:diamond", 5),
    ("lectern", (5, 64, 4), "minecraft:written_book", 3),
    (
        "chiseled_bookshelf[facing=south]",
        (6, 64, 4),
        "minecraft:book",
        5,
    ),
    (
        "oak_shelf[facing=south]",
        (7, 64, 4),
        "minecraft:totem_of_undying",
        1,
    ),
    (POWERED_SHELF, (3, 64, 4), "minecraft:totem_of_undying", 1),
];
/// A shelf over a block of redstone, which swaps its slots with the last three of the hotbar.
const POWERED_SHELF: &str = "oak_shelf[facing=south,powered=true]";
/// What the villager sells: the payment, one stack or two, and the result.
const OFFERS: [(&[(&str, u32)], (&str, u32)); 4] = [
    (&[("minecraft:diamond", 2)], ("minecraft:emerald", 1)),
    (
        &[("minecraft:totem_of_undying", 1)],
        ("minecraft:diamond", 3),
    ),
    (
        &[("minecraft:netherite_ingot", 2), ("minecraft:coal", 1)],
        ("minecraft:elytra", 1),
    ),
    (
        &[("minecraft:raw_iron", 3)],
        ("minecraft:enchanted_golden_apple", 1),
    ),
];
const ITEMS: [(&str, u32); 18] = [
    ("minecraft:netherite_helmet", 1),
    ("minecraft:elytra", 1),
    (TEMPLATE, 64),
    ("minecraft:netherite_block", 64),
    ("minecraft:netherite_ingot", 64),
    ("minecraft:blaze_powder", 64),
    ("minecraft:oak_planks", 64),
    ("minecraft:enchanted_golden_apple", 64),
    ("minecraft:netherite_sword", 1),
    ("minecraft:totem_of_undying", 1),
    ("minecraft:diamond_pickaxe", 1),
    ("minecraft:purple_shulker_box", 1),
    ("minecraft:bundle", 1),
    ("minecraft:diamond", 64),
    ("minecraft:stone", 64),
    ("minecraft:coal", 64),
    ("minecraft:raw_iron", 64),
    ("minecraft:ender_pearl", 16),
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// The real ledger, with every alert it hands the hub kept for the test.
struct Recorder {
    inner: Arc<dyn Sink>,
    alerts: Mutex<Vec<Alert>>,
}

impl Sink for Recorder {
    fn policy(&self) -> Policy {
        self.inner.policy()
    }
    fn reserve(&self, count: u32) -> Range<u64> {
        self.inner.reserve(count)
    }
    fn transaction(&self, t: &Transaction<'_>) -> Verdict {
        self.inner.transaction(t)
    }
    fn census(&self, c: &Census<'_>) {
        self.inner.census(c);
    }
    fn census_vehicle_restore(&self, c: &Census<'_>, player: u128, imported: &[Held]) {
        self.inner.census_vehicle_restore(c, player, imported);
    }
    fn alerts(&self, out: &mut Vec<Alert>) {
        let from = out.len();
        self.inner.alerts(out);
        self.alerts.lock().unwrap().extend_from_slice(&out[from..]);
    }
    fn alert_level(&self) -> u8 {
        self.inner.alert_level()
    }
    fn minted(&self, m: &Minted) {
        self.inner.minted(m);
    }
    fn query(&self, ticket: u64, q: &Query) -> Report {
        self.inner.query(ticket, q)
    }
    fn query_as(&self, ticket: u64, query: &Query, tick: u64, actor: Actor) -> Report {
        self.inner.query_as(ticket, query, tick, actor)
    }
    fn reports(&self, out: &mut Vec<(u64, Report)>) {
        self.inner.reports(out);
    }
    fn standing(&self, out: &mut Vec<(StackId, bool)>) {
        self.inner.standing(out);
    }
    fn flush(&self, why: Flush) {
        self.inner.flush(why);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Owner {
    Guest(u32),
    Away,
    Block((i32, i32, i32)),
    Ground(u32),
    /// An armor stand or an item frame.
    Entity(u32),
    /// What a mob carries: a donkey's chest, its saddle, a villager's inventory.
    Mob(u32),
}

/// What the armor stands and the item frames hold.
fn displayed(game: &Game<'_>) -> Vec<(Owner, ItemStack)> {
    let stands = game.armor_stands.iter().flat_map(|stand| {
        let worn = stand.equipment.iter().flatten();
        worn.map(|stack| (Owner::Entity(stand.id), stack.clone()))
    });
    let frames = game.item_frames.iter().filter_map(|frame| {
        let item = frame.item.as_ref();
        item.map(|stack| (Owner::Entity(frame.id), stack.clone()))
    });
    stands.chain(frames).collect()
}

/// What the mobs carry: a donkey's chest, what they wear and hold, their inventories.
fn mob_stacks(game: &Game<'_>) -> Vec<(Owner, ItemStack)> {
    let mut out = Vec::new();
    for mob in &game.mobs {
        let chest = mob.extra.items.iter().flatten();
        let worn = mob.extra.equipment.iter().flatten();
        let stacks = chest.chain(worn).chain(&mob.extra.inventory);
        out.extend(stacks.map(|stack| (Owner::Mob(mob.id), stack.clone())));
    }
    out
}

/// A held ID's holder and the whole top-level stack around it.
#[derive(Clone, Debug, PartialEq)]
struct Custody {
    owner: Owner,
    item: String,
    count: u32,
    ids: Vec<u64>,
}

fn ids(stack: &ItemStack) -> Vec<u64> {
    let mut ids = Vec::new();
    stack.visit_provenance(&mut |id| ids.push(id.raw()));
    ids
}

/// Every top-level stack a player or the world holds, with the slot it is in.
fn placed(game: &Game<'_>) -> Vec<(Owner, String, ItemStack)> {
    let mut out = Vec::new();
    for guest in &game.lan.as_ref().unwrap().hub.guests {
        let owner = Owner::Guest(guest.conn);
        let paid = trading(game, guest.conn).map_or(&[][..], |trade| &trade.slots[..2]);
        let named = |name: &'static str| move |(slot, stack)| (format!("{name}[{slot}]"), stack);
        let slots = (guest.inventory.iter().enumerate().map(named("inventory")))
            .chain(guest.armor.iter().enumerate().map(named("armor")))
            .chain(
                std::iter::once(&guest.offhand)
                    .enumerate()
                    .map(named("offhand")),
            )
            .chain(
                std::iter::once(&guest.carried)
                    .enumerate()
                    .map(named("cursor")),
            )
            .chain(guest.craft_grid.iter().enumerate().map(named("craft_grid")))
            .chain(guest.ender_items.iter().enumerate().map(named("ender")))
            .chain(paid.iter().enumerate().map(named("payment")));
        for (slot, stack) in slots {
            if let Some(stack) = stack {
                out.push((owner, slot, stack.clone()));
            }
        }
        for (slot, stack) in guest.retained_inputs.iter().enumerate() {
            out.push((owner, format!("retained_inputs[{slot}]"), stack.clone()));
        }
    }
    out
}

/// What the blocks keep: the stacks of their block entities, and the one a decorated pot
/// has in its saved data. The blocks come in the order of their places, not in the order of
/// the map that keeps them, which changes from run to run.
fn block_stacks(game: &Game<'_>) -> Vec<((i32, i32, i32), ItemStack)> {
    let mut out = Vec::new();
    let mut entities: Vec<_> = game.world.block_entities.iter().collect();
    entities.sort_by_key(|(pos, _)| **pos);
    for (&pos, entity) in entities {
        out.extend(entity.contents().into_iter().map(|stack| (pos, stack)));
    }
    // A guest places a pot too, when a pot is the block in their hand.
    let displays = DISPLAYS.iter().map(|&(_, pos, ..)| pos);
    for (x, y, z) in displays.chain([PLACED]) {
        if game.pot_data([x, y, z]).is_some() {
            let pot = crate::game::spill::saved_entity(&game.world, [x, y, z]);
            let stack = pot.and_then(|tag| game.pot_item_for_transfer(&tag));
            out.extend(stack.map(|stack| ((x, y, z), stack)));
        }
    }
    out
}

/// The item `/give` shows for a moment (`ItemEntity.makeFakeItem`).
fn flash(item: &horizon_client::entities::ItemEntity) -> bool {
    item.age == 5999 && item.pickup_delay == 32767
}

/// Every top-level stack a player or the world holds.
fn stacks(game: &Game<'_>) -> Vec<(Owner, ItemStack)> {
    let mut out: Vec<_> = placed(game)
        .into_iter()
        .map(|(owner, _, stack)| (owner, stack))
        .collect();
    let in_blocks = block_stacks(game).into_iter();
    out.extend(in_blocks.map(|(pos, stack)| (Owner::Block(pos), stack)));
    for item in &game.dropped {
        out.push((Owner::Ground(item.id), item.stack.clone()));
    }
    out.extend(displayed(game));
    out.extend(mob_stacks(game));
    for kind in [NativeInventoryKind::Player, NativeInventoryKind::Ender] {
        let away = game.native_inventory(AWAY, kind).unwrap();
        out.extend(
            away.slots
                .into_iter()
                .flatten()
                .map(|stack| (Owner::Away, stack)),
        );
    }
    let mut open: Vec<_> = game.lan.as_ref().unwrap().menus.iter().collect();
    open.sort_by_key(|(conn, _)| **conn);
    for (&conn, menus) in open {
        let station = menus.station.as_ref().map(|station| &*station.menu);
        let table = menus.crafting.table.as_ref().map(|(_, _, menu, _)| &**menu);
        for menu in station.into_iter().chain(table) {
            // A result slot shows what the inputs make, which can carry an input's ID.
            let mut shown = Vec::new();
            for stack in (0..menu.slot_count() - 36).filter_map(|slot| menu.slot(slot)) {
                let ids = ids(stack);
                if ids.iter().all(|id| *id == 0 || !shown.contains(id)) {
                    out.push((Owner::Guest(conn), stack.clone()));
                }
                shown.extend(ids);
            }
        }
        // A trade's result gets its ID when it is taken.
        let result = trading(game, conn).and_then(|trade| trade.slots[2].as_ref());
        let result = result.filter(|stack| ids(stack).iter().any(|id| *id != 0));
        out.extend(result.map(|stack| (Owner::Guest(conn), stack.clone())));
    }
    out
}

/// What a step must not change unless it makes or uses up items: the count of every item
/// held anywhere, at any depth, and the IDs on the items that never stack. A result slot
/// only shows what its inputs would make, so it is left out.
#[derive(Debug, PartialEq)]
struct Kept {
    items: BTreeMap<String, u64>,
    single: Vec<u64>,
}

fn kept(game: &Game<'_>) -> Kept {
    fn add(stack: &ItemStack, kept: &mut Kept) {
        *kept.items.entry(stack.item.to_string()).or_default() += u64::from(stack.count);
        if SINGLE.contains(&&*stack.item) && stack.stack_id.raw() != 0 {
            kept.single.push(stack.stack_id.raw());
        }
        if let Some(data) = stack.extra.as_deref() {
            for (_, child) in &data.container {
                add(child, kept);
            }
            for child in &data.bundle_contents {
                add(child, kept);
            }
        }
    }
    let mut kept = Kept {
        items: BTreeMap::new(),
        single: Vec::new(),
    };
    for (_, _, stack) in placed(game) {
        add(&stack, &mut kept);
    }
    for (_, stack) in block_stacks(game) {
        add(&stack, &mut kept);
    }
    for item in &game.dropped {
        add(&item.stack, &mut kept);
    }
    for (_, stack) in displayed(game).into_iter().chain(mob_stacks(game)) {
        add(&stack, &mut kept);
    }
    for kind in [NativeInventoryKind::Player, NativeInventoryKind::Ender] {
        let away = game.native_inventory(AWAY, kind).unwrap();
        for stack in away.slots.iter().flatten() {
            add(stack, &mut kept);
        }
    }
    for menus in game.lan.as_ref().unwrap().menus.values() {
        if let Some(station) = menus.station.as_ref() {
            let inputs = crate::game::lan_stations::station_inputs(station);
            for stack in inputs.iter().flatten() {
                add(stack, &mut kept);
            }
        }
        if let Some((_, _, menu, _)) = menus.crafting.table.as_ref() {
            for stack in (1..10).filter_map(|slot| menu.slot(slot)) {
                add(stack, &mut kept);
            }
        }
    }
    kept.single.sort_unstable();
    kept
}

/// The trade a guest has open with the villager: two payment slots and the result.
fn trading<'a>(
    game: &'a Game<'_>,
    conn: u32,
) -> Option<&'a crate::game::lan_trading::GuestMerchant> {
    let play = game.lan.as_ref().unwrap().play.get(&conn)?;
    play.merchant.as_ref()
}

/// The window a guest's clicks go to: its ID, its state and the count of its own slots.
fn window(game: &Game<'_>, conn: u32) -> (i32, i32, usize) {
    let host = game.lan.as_ref().unwrap();
    let guest = host.hub.guest(conn).unwrap();
    let menus = host.menus.get(&conn);
    if let Some(menu) = &guest.menu {
        (menu.window, menu.state, menu.size)
    } else if let Some(trade) = trading(game, conn) {
        (trade.window, 0, 3)
    } else if let Some(mount) = (host.play.get(&conn)).and_then(|play| play.mount_window.as_ref()) {
        (mount.window, 0, mount.own_slots())
    } else if let Some(station) = menus.and_then(|menus| menus.station.as_ref()) {
        (station.window, 0, station.menu.slot_count() - 36)
    } else if let Some((window, state, menu, _)) =
        menus.and_then(|menus| menus.crafting.table.as_ref())
    {
        (*window, *state, menu.slot_count() - 36)
    } else {
        (0, guest.menu_state, 9)
    }
}

struct Fuzz {
    rng: Rng,
    sink: Arc<Recorder>,
    wire: Vec<(u32, Receiver<Out>)>,
    held: BTreeMap<u64, Custody>,
    log: VecDeque<String>,
    stats: BTreeMap<&'static str, u64>,
    sequence: i32,
    scratch: tempfile::TempDir,
    wire_bytes: u64,
    /// The last step was a pickup or a mod's transfer: a whole held stack may go to a player.
    moved_whole: bool,
    /// The last step was an operator's: a command may move or remove what is held.
    operator: bool,
    /// The last step was a join: its packets carry the player's whole inventory.
    joined: bool,
    /// The step may make items or use them up: a craft, a command, a machine's work.
    free: bool,
    /// The button a guest began a drag with, in an earlier step.
    drags: BTreeMap<u32, i8>,
    /// The station a guest last opened.
    stations: BTreeMap<u32, &'static str>,
    /// The display IDs of `RECIPES`.
    recipes: Vec<i32>,
    /// The hotbar slot an operator last filled for a guest, and the display that takes its item.
    hands: BTreeMap<u32, (usize, usize)>,
    /// How many notes a failure prints.
    lines: usize,
    /// Whether every change of a player's slots is noted.
    slots: bool,
    /// An ID to follow, and where it was last seen.
    watch: Option<(u64, String)>,
    /// The entity ID of the villager.
    villager: i32,
    /// The entity ID of the donkey, while it lives.
    donkey: Option<u32>,
    /// The last clicks each guest sent, to send again.
    clicks: BTreeMap<u32, VecDeque<play::ContainerClick>>,
    /// What the last save left on the disk.
    saved: Option<crash::Saved>,
    /// Something wrote to the disk after the last save.
    dirty: bool,
    /// The ledger's folder, and its configuration, for a reopen after a crash.
    ledger: tempfile::TempDir,
    toml: String,
    /// A crash left a stack in two places: the run ends there.
    ended: bool,
    /// Where every note and every step's state goes, for a comparison of two runs.
    trace: Option<std::fs::File>,
    /// A digest of every note and of the state after every step.
    digest: u64,
    /// A run of the shrinker prints nothing of its failure.
    quiet: bool,
}

impl Drop for Fuzz {
    fn drop(&mut self) {
        if std::thread::panicking() && !self.quiet {
            eprintln!("gameplay fuzz failed; the last steps were:");
            for line in &self.log {
                eprintln!("  {line}");
            }
        }
    }
}

impl Fuzz {
    fn note(&mut self, line: String) {
        self.digest = fnv(self.digest, &line);
        if let Some(trace) = &mut self.trace {
            writeln!(trace, "{line}").unwrap();
        }
        if self.log.len() == self.lines {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }

    fn count(&mut self, what: &'static str) {
        *self.stats.entry(what).or_default() += 1;
    }

    fn conn(&mut self) -> u32 {
        [12, 13][self.rng.below(2)]
    }

    fn console(&mut self, game: &mut Game<'_>, command: &str) -> bool {
        self.note(format!("/{command}"));
        game.as_console_in_overworld(|game| game.run_command(command))
    }

    fn packet(&mut self, game: &mut Game<'_>, conn: u32, packet: play::Serverbound) {
        self.note(format!("guest{conn} {packet:?}"));
        let respawn = Self::dead(game, conn)
            && matches!(
                packet,
                play::Serverbound::ClientCommand(play::ClientCommand { action: 0 })
            );
        // The hub reads a client's input itself (handlePlayerInput), and the game never sees
        // it: the keys, and the sneak once the client is loaded.
        if let play::Serverbound::PlayerInput(input) = &packet {
            let flags = input.flags;
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(conn, |guest| {
                guest.input = flags;
                if guest.client_loaded() {
                    guest.sneaking = flags & 0x20 != 0;
                }
            })
            .unwrap();
        }
        game.lan_guest_packet(conn, packet);
        if respawn && !Self::dead(game, conn) {
            // They walk back from the world's spawn point to the blocks.
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(conn, |guest| guest.place([3.0, 64.0, 5.0]))
                .unwrap();
            Self::client_loaded(game, conn);
        }
        let index = game.guest_index(conn).unwrap();
        game.observe_finished_guest(index);
    }

    fn click(&mut self, game: &mut Game<'_>, conn: u32, slot: i16, button: i8, input: i32) {
        let (container, state, _) = window(game, conn);
        let click = play::ContainerClick {
            container,
            state,
            slot,
            button,
            input,
            changed: vec![],
            carried: None,
        };
        let sent = self.clicks.entry(conn).or_default();
        if sent.len() == 8 {
            sent.pop_front();
        }
        sent.push_back(click.clone());
        self.packet(game, conn, play::Serverbound::ContainerClick(click));
    }

    /// A slot of the open window, biased to the slots that hold something held.
    fn slot(&mut self, game: &Game<'_>, conn: u32) -> i16 {
        let (container, _, size) = window(game, conn);
        if self.rng.chance(4) {
            return -999;
        }
        // The inventory's own window ends with the off hand.
        if container == 0 && self.rng.chance(6) {
            return 45;
        }
        if self.rng.chance(35) {
            // The top rows: the container, or the crafting grid and armor.
            return self.rng.below(size) as i16;
        }
        let hotbar = self.rng.chance(40);
        let slot = if hotbar {
            27 + self.rng.below(9)
        } else {
            self.rng.below(27)
        };
        (size + slot) as i16
    }

    /// Whether the block at `pos` has a held ID in its slots.
    fn holds_in(&self, game: &Game<'_>, pos: (i32, i32, i32)) -> bool {
        let inside = block_stacks(game).into_iter();
        let mut ids = inside
            .filter(|(at, _)| *at == pos)
            .flat_map(|(_, stack)| ids(&stack));
        ids.any(|id| self.held.contains_key(&id))
    }

    fn step(&mut self, game: &mut Game<'_>) {
        // Every top-level stack with its holder, for the report of a failure.
        let listed = |game: &Game<'_>| -> Vec<String> {
            let stacks = stacks(game).into_iter();
            stacks
                .map(|(owner, stack)| format!("{owner:?} {} x{}", stack.item, stack.count))
                .collect()
        };
        let before = placed(game);
        let stood = listed(game);
        let had = kept(game);
        self.free = false;
        self.act(game);
        if before != placed(game) {
            self.count("steps_that_moved_a_stack");
            if self.slots {
                let after = placed(game);
                let named = |(owner, slot, stack): &(Owner, String, ItemStack)| {
                    let (item, count) = (&stack.item, stack.count);
                    format!("{owner:?} {slot} {item} x{count} {:x?}", ids(stack))
                };
                let gone = before.iter().filter(|at| !after.contains(at)).map(named);
                let gone: Vec<_> = gone.collect();
                let come = after.iter().filter(|at| !before.contains(at)).map(named);
                let come: Vec<_> = come.collect();
                self.note(format!("the slots lost {gone:?} and gained {come:?}"));
            }
        }
        if !self.free {
            let has = kept(game);
            if had.items != has.items {
                let mut come = listed(game);
                let mut gone = stood;
                gone.retain(|stack| {
                    let same = come.iter().position(|other| other == stack);
                    same.map(|at| come.swap_remove(at)).is_none()
                });
                self.note(format!("the holders lost {gone:?} and gained {come:?}"));
            }
            assert_eq!(had.items, has.items, "the step made or lost items");
            let lost: Vec<_> = (had.single.iter())
                .filter(|id| !has.single.contains(id))
                .collect();
            assert!(lost.is_empty(), "the step lost the identities {lost:x?}");
            self.count("steps_checked_for_conservation");
        }
        if let Some((id, seen)) = self.watch.take() {
            let with_players = placed(game).into_iter();
            let mut now: Vec<_> = with_players
                .filter(|(_, _, stack)| ids(stack).contains(&id))
                .map(|(owner, slot, _)| format!("{owner:?} {slot}"))
                .collect();
            let elsewhere = stacks(game).into_iter();
            now.extend(
                elsewhere
                    .filter(|(owner, stack)| {
                        !matches!(owner, Owner::Guest(_)) && ids(stack).contains(&id)
                    })
                    .map(|(owner, _)| format!("{owner:?}")),
            );
            let tick = game.lan.as_ref().unwrap().hub.ticks;
            let query = Query::Trace(StackId::from_raw(id));
            let ledger = self.sink.query_as(0, &query, tick, Actor::Server).lines;
            let now = format!("{now:?}, and the ledger has {ledger:?}");
            if now != seen {
                self.note(format!("the watched ID is in {now}"));
            }
            self.watch = Some((id, now));
        }
    }

    /// Whether a click on `slot` of the guest's window takes what a recipe made.
    fn result_slot(game: &Game<'_>, conn: u32, slot: i16) -> bool {
        let host = game.lan.as_ref().unwrap();
        if host.hub.guest(conn).unwrap().menu.is_some() {
            return false;
        }
        if trading(game, conn).is_some() {
            return slot == 2;
        }
        let menus = host.menus.get(&conn);
        match menus.and_then(|menus| menus.station.as_ref()) {
            Some(station) => {
                let inputs = crate::game::lan_stations::station_inputs(station).len();
                let own = station.menu.slot_count() - 36;
                (inputs..own).contains(&(slot.max(0) as usize))
            }
            None => slot == 0,
        }
    }

    fn dead(game: &Game<'_>, conn: u32) -> bool {
        game.lan.as_ref().unwrap().hub.guest(conn).unwrap().dead
    }

    /// The window slot of the guest's inventory slot `index`.
    fn window_slot(game: &Game<'_>, conn: u32, index: usize) -> i16 {
        (window(game, conn).2 + (index + 27) % 36) as i16
    }

    /// Takes a stack of one of `items` from the guest's inventory to the cursor.
    fn take(&mut self, game: &mut Game<'_>, conn: u32, items: &[&str], least: u32) -> bool {
        let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
        if guest.carried.is_some() {
            return false;
        }
        let found: Vec<usize> = (0..36)
            .filter(|&index| {
                guest.inventory[index].as_ref().is_some_and(|stack| {
                    stack.count >= least && (items.is_empty() || items.contains(&&*stack.item))
                })
            })
            .collect();
        if found.is_empty() {
            return false;
        }
        let slot = Self::window_slot(game, conn, found[self.rng.below(found.len())]);
        self.click(game, conn, slot, 0, 0);
        let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
        guest.carried.is_some()
    }

    /// A recipe laid out by hand in the inventory's grid or the crafting table's, and its
    /// result taken: one craft to the cursor, or every craft by a shift-click.
    fn craft(&mut self, game: &mut Game<'_>, conn: u32) {
        self.free = true;
        let menus = game.lan.as_ref().unwrap().menus.get(&conn);
        let table = menus.is_some_and(|menus| menus.crafting.table.is_some());
        let (container, _, size) = window(game, conn);
        if !table && container != 0 {
            return;
        }
        let before = Self::identities(game).1;
        if table && self.rng.chance(50) {
            // Nine of one item make its block.
            let nine = [
                "minecraft:netherite_ingot",
                "minecraft:diamond",
                "minecraft:raw_iron",
                "minecraft:coal",
            ];
            if !self.take(game, conn, &nine, 9) {
                return;
            }
            for slot in 1..10 {
                self.click(game, conn, slot, 1, 0);
            }
            let back = (size..size + 36).map(|slot| slot as i16).find(|&slot| {
                let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                guest.inventory[(slot as usize - size + 9) % 36].is_none()
            });
            if let Some(back) = back {
                self.click(game, conn, back, 0, 0);
            }
        } else {
            // One of these alone makes a button, or nine ingots.
            let one = [
                "minecraft:oak_planks",
                "minecraft:stone",
                "minecraft:netherite_block",
            ];
            if !self.take(game, conn, &one, 1) {
                return;
            }
            self.click(game, conn, 1, 0, 0);
        }
        let all = self.rng.chance(50);
        self.click(game, conn, 0, 0, i32::from(all));
        self.count("craft");
        if before != Self::identities(game).1 {
            self.count(if all { "crafted_all" } else { "crafted_one" });
        }
    }

    /// The inputs of the guest's open station filled from their inventory, the station's
    /// buttons pressed and its result taken.
    fn station_work(&mut self, game: &mut Game<'_>, conn: u32) {
        self.free = true;
        let name = ["smithing_table", "grindstone", "stonecutter", "anvil"][self.rng.below(4)];
        let tools = [
            "minecraft:diamond_pickaxe",
            "minecraft:netherite_sword",
            "minecraft:purple_shulker_box",
            "minecraft:bundle",
        ];
        let wanted: [&[&str]; 3] = match name {
            "smithing_table" => [
                &[TEMPLATE],
                &["minecraft:diamond_pickaxe"],
                &["minecraft:netherite_ingot"],
            ],
            "grindstone" => [
                &["minecraft:diamond_pickaxe"],
                &["minecraft:diamond_pickaxe"],
                &[],
            ],
            "stonecutter" => [&["minecraft:stone"], &[], &[]],
            // A rename of one item, or two tools made one.
            _ if self.rng.chance(50) => [&tools, &[], &[]],
            _ => [
                &["minecraft:diamond_pickaxe"],
                &["minecraft:diamond_pickaxe", "minecraft:diamond"],
                &[],
            ],
        };
        if self.rng.chance(60) {
            for item in wanted.iter().filter_map(|items| items.first()) {
                self.console(game, &format!("give guest{conn} {item}"));
            }
        }
        let (x, y, z) = (STATIONS.iter().find(|(station, _)| *station == name))
            .unwrap()
            .1;
        self.use_on(game, conn, [x, y, z], 1, [0.5, 1.0, 0.5]);
        let host = game.lan.as_ref().unwrap();
        let Some(station) = host.menus.get(&conn).and_then(|m| m.station.as_ref()) else {
            return;
        };
        let inputs = crate::game::lan_stations::station_inputs(station);
        let (container, result) = (station.window, inputs.len() as i16);
        let before = Self::identities(game).1;
        for (slot, items) in wanted.iter().enumerate().take(inputs.len()) {
            if (slot == 0 || !items.is_empty())
                && inputs[slot].is_none()
                && self.take(game, conn, items, 1)
            {
                self.click(game, conn, slot as i16, 0, 0);
            }
        }
        if self.rng.chance(70) {
            let name = ["", "fuzz", "a name"][self.rng.below(3)].into();
            self.packet(
                game,
                conn,
                play::Serverbound::RenameItem(play::RenameItem { name }),
            );
        }
        if self.rng.chance(70) {
            let button = self.rng.below(3) as _;
            self.packet(
                game,
                conn,
                play::Serverbound::ContainerButtonClick(play::ContainerButtonClick {
                    container,
                    button,
                }),
            );
        }
        let all = self.rng.chance(50);
        self.click(game, conn, result, 0, i32::from(all));
        self.count("station_work");
        if before != Self::identities(game).1 {
            self.count("station_made_a_result");
        }
    }

    fn use_on(&mut self, game: &mut Game<'_>, conn: u32, pos: [i32; 3], face: i32, at: [f32; 3]) {
        self.sequence += 1;
        self.packet(
            game,
            conn,
            play::Serverbound::UseItemOn(play::UseItemOn {
                hand: 0,
                pos,
                face,
                cursor: at,
                inside: false,
                world_border: false,
                sequence: self.sequence,
            }),
        );
    }

    /// The recipe book's placement of a recipe the guest knows, into the grid of the window
    /// they have open.
    fn place_recipe(&mut self, game: &mut Game<'_>, conn: u32) {
        let container = window(game, conn).0;
        let recipe = self.recipes[self.rng.below(self.recipes.len())];
        let use_max = self.rng.chance(50);
        let before = placed(game);
        self.packet(
            game,
            conn,
            play::Serverbound::PlaceRecipe(horizon_protocol::packets::recipes::PlaceRecipe {
                container,
                recipe,
                use_max,
            }),
        );
        self.count("place_recipe");
        if before != placed(game) {
            self.count("place_recipe_moved_a_stack");
        }
    }

    /// A use of the hand's item on an armor stand or an item frame, which swaps the two or
    /// turns what the frame shows.
    fn interact(&mut self, game: &mut Game<'_>, conn: u32) {
        let stands = game.armor_stands.iter().map(|stand| stand.id);
        let targets: Vec<u32> = stands
            .chain(game.item_frames.iter().map(|frame| frame.id))
            .collect();
        if targets.is_empty() {
            return;
        }
        let id = targets[self.rng.below(targets.len())] as i32;
        let slot = self.rng.below(9) as _;
        self.packet(
            game,
            conn,
            play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot }),
        );
        let before = displayed(game);
        let held =
            (before.iter().flat_map(|(_, stack)| ids(stack))).any(|id| self.held.contains_key(&id));
        // The height of the click on an armor stand picks the slot.
        let location = [0.0, [0.2, 0.6, 1.0, 1.4, 1.8][self.rng.below(5)], 0.0];
        let hand = i32::from(self.rng.chance(20));
        self.packet(
            game,
            conn,
            play::Serverbound::Interact(play::Interact {
                id,
                hand,
                location,
                secondary: false,
            }),
        );
        self.count("interact");
        if before != displayed(game) {
            self.count("interact_changed_a_display");
        }
        if held {
            self.count("interact_beside_a_hold");
        }
    }

    /// A hit on an armor stand or an item frame, which knocks out what it shows.
    fn attack(&mut self, game: &mut Game<'_>, conn: u32) {
        let stands = game.armor_stands.iter().map(|stand| stand.id);
        let targets: Vec<u32> = stands
            .chain(game.item_frames.iter().map(|frame| frame.id))
            .collect();
        if targets.is_empty() {
            return;
        }
        let id = targets[self.rng.below(targets.len())] as i32;
        let before = displayed(game);
        let standing = game.armor_stands.len() + game.item_frames.len();
        // Two hits in a row break an armor stand.
        for _ in 0..1 + self.rng.below(2) {
            self.packet(game, conn, play::Serverbound::Attack(play::Attack { id }));
        }
        self.count("attack");
        if before != displayed(game) {
            self.count("attack_knocked_an_item_out");
        }
        // A broken stand or frame drops as an item. A guest sets up stands of their own.
        self.free = game.armor_stands.len() + game.item_frames.len() < standing;
        if game.armor_stands.is_empty() {
            self.note("a new armor stand".into());
            let stand = "summon armor_stand 5.5 64 6.5 {NoGravity:1b,ShowArms:1b}";
            assert!(game.run_command(stand));
            self.count("armor_stand_broken");
        }
        if game.item_frames.is_empty() {
            game.run_command("summon item_frame 6 64 6 {Facing:1b}");
            self.count("item_frame_broken");
        }
    }

    /// A guest breaks a placed box or a display, which drops as an item with what it kept.
    /// An operator puts a display back.
    fn dig(&mut self, game: &mut Game<'_>, conn: u32) {
        let display = (self.rng.chance(60)).then(|| DISPLAYS[self.rng.below(DISPLAYS.len())]);
        let (x, y, z) = display.map_or(BOXES[self.rng.below(2)], |display| display.1);
        let placed = game.world.block_entities.contains_key(&(x, y, z));
        if (display.is_none() && !placed) || Self::dead(game, conn) {
            return;
        }
        let held = self.holds_in(game, (x, y, z));
        self.note(format!("guest{conn} breaks the block at ({x}, {y}, {z})"));
        let broken = game.as_guest(conn, |game| game.player_break_block([x, y, z]).unwrap());
        let index = game.guest_index(conn).unwrap();
        game.observe_finished_guest(index);
        self.free = true;
        if let Some((block, ..)) = display
            && broken == Some(true)
        {
            assert!(game.run_command(&format!("setblock {x} {y} {z} {block}")));
        }
        self.count(match (broken == Some(true), held) {
            (true, _) => "guest_broke_a_block",
            (false, true) => "guest_break_refused_for_a_hold",
            (false, false) => "guest_break_refused",
        });
    }

    /// An operator's `/item` puts an item a display takes in a guest's hotbar.
    fn stock_hand(&mut self, game: &mut Game<'_>, conn: u32) {
        self.free = true;
        self.operator = true;
        let (slot, display) = (self.rng.below(9), self.rng.below(DISPLAYS.len()));
        let (.., item, max) = DISPLAYS[display];
        let count = 1 + self.rng.below(max);
        let command = format!("item replace entity guest{conn} hotbar.{slot} with {item} {count}");
        if self.console(game, &command) {
            self.hands.insert(conn, (slot, display));
            self.count("command_item_replace_hand");
        }
    }

    /// A use of the hand's item on a campfire, a jukebox, a decorated pot, a lectern or a
    /// chiseled bookshelf, which takes one item of it or gives its own back.
    fn display(&mut self, game: &mut Game<'_>, conn: u32) {
        let (slot, display) = match self.hands.get(&conn) {
            Some(&hand) if self.rng.chance(70) => hand,
            _ => (self.rng.below(9), self.rng.below(DISPLAYS.len())),
        };
        self.packet(
            game,
            conn,
            play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot: slot as _ }),
        );
        let (block, (x, y, z), ..) = DISPLAYS[display];
        // A shelf's slots are on its front; the others take the item from above.
        let (face, at) = if block.contains("shelf") {
            let column = [0.17, 0.5, 0.83][self.rng.below(3)];
            (3, [column, [0.25, 0.75][self.rng.below(2)], 1.0])
        } else {
            (1, [0.5, 1.0, 0.5])
        };
        let before = placed(game);
        let held = self.holds_in(game, (x, y, z));
        self.use_on(game, conn, [x, y, z], face, at);
        self.count("use_on_a_display");
        if held {
            self.count("use_on_a_display_with_a_hold");
        }
        // A lectern gives its book up through its menu: Take Book, or a click on its slot.
        let play = game.lan.as_ref().unwrap().play.get(&conn);
        let lectern = play.and_then(|play| play.lectern.as_ref());
        if let Some(container) = lectern.map(|lectern| lectern.window)
            && block == "lectern"
            && self.rng.chance(70)
        {
            let packet = if self.rng.chance(70) {
                play::Serverbound::ContainerButtonClick(play::ContainerButtonClick {
                    container,
                    button: 3,
                })
            } else {
                play::Serverbound::ContainerClick(play::ContainerClick {
                    container,
                    state: 0,
                    slot: 0,
                    button: 0,
                    input: 0,
                    changed: vec![],
                    carried: None,
                })
            };
            self.packet(game, conn, packet);
            self.count("lectern_menu");
        }
        if before != placed(game) {
            self.count("display_changed_a_hand");
        }
    }

    /// Whether a guest has a stack in the inputs of a station or of a crafting table.
    fn works(game: &Game<'_>, conn: u32) -> bool {
        let menus = game.lan.as_ref().unwrap().menus.get(&conn);
        menus.is_some_and(|menus| {
            let station = menus.station.as_ref().is_some_and(|station| {
                let inputs = crate::game::lan_stations::station_inputs(station);
                inputs.iter().any(Option::is_some)
            });
            let table = menus.crafting.table.as_ref();
            station || table.is_some_and(|(.., menu, _)| (1..10).any(|n| menu.slot(n).is_some()))
        })
    }

    /// Whether a guest has a stack in the payment slots of a trade.
    fn paid(game: &Game<'_>, conn: u32) -> bool {
        trading(game, conn).is_some_and(|trade| trade.slots[..2].iter().any(Option::is_some))
    }

    /// A trade with the villager: its screen opened, an offer chosen, which moves the payment
    /// from the inventory to its two slots, and the result taken.
    fn trade(&mut self, game: &mut Game<'_>, conn: u32) {
        self.free = true;
        let offer = self.rng.below(OFFERS.len());
        let costs = OFFERS[offer].0;
        if self.rng.chance(60) {
            for (item, count) in costs {
                let count = count * (1 + self.rng.below(3) as u32);
                self.console(game, &format!("give guest{conn} {item} {count}"));
            }
        }
        if trading(game, conn).is_none() {
            let (id, location) = (self.villager, [0.0, 1.0, 0.0]);
            let interact = play::Interact {
                id,
                hand: 0,
                location,
                secondary: false,
            };
            self.packet(game, conn, play::Serverbound::Interact(interact));
            if trading(game, conn).is_none() {
                // A villager trades with one player at a time, and a held stack in the hand
                // is used on nothing.
                let other = [12, 13].into_iter().find(|other| *other != conn).unwrap();
                let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                let hand = guest.inventory[guest.selected].iter().flat_map(ids);
                let held = hand.into_iter().any(|id| self.held.contains_key(&id));
                let villager = game.mobs.iter().find(|mob| mob.id as i32 == self.villager);
                let offers = villager.and_then(|mob| mob.extra.trade.as_ref());
                let offers = offers.map(|trader| trader.offers.len());
                let at = villager.map(|mob| (mob.bounds(), mob.alive()));
                let hand = guest.inventory[guest.selected]
                    .as_ref()
                    .map(|stack| &stack.item);
                assert!(
                    held || Self::dead(game, conn) || trading(game, other).is_some(),
                    "the villager does not trade with guest{conn}: its offers {offers:?}, its box and \
                     life {at:?}, the hand {hand:?}; the guest at {:?} in {}, mode {}, menu {:?}, \
                     placed {}, mounted {:?}",
                    guest.position,
                    guest.dimension,
                    guest.game_mode,
                    guest.menu.as_ref().map(|menu| menu.window),
                    guest.placed,
                    (game.lan.as_ref().unwrap().play.get(&conn))
                        .map(|play| play.mount_window.as_ref().map(|mount| mount.window)),
                );
                return;
            }
            self.count("opened_a_trade");
        }
        let before = placed(game);
        if self.rng.chance(75) {
            let item = offer as i32;
            let select = play::SelectTrade { item };
            let had = kept(game).items;
            self.packet(game, conn, play::Serverbound::SelectTrade(select));
            assert_eq!(had, kept(game).items, "the choice made or lost items");
            self.count("select_trade");
            if before != placed(game) {
                self.count("select_trade_moved_a_stack");
            }
        } else if self.take(game, conn, &[costs[0].0], 1) {
            // The payment laid in by hand: the whole stack, or one item of it.
            let button = self.rng.below(2) as i8;
            self.click(game, conn, 0, button, 0);
        }
        let Some([first, second, result]) = trading(game, conn).map(|trade| trade.slots.clone())
        else {
            return;
        };
        let paid = [&first, &second].into_iter().flatten().flat_map(ids);
        let paid: Vec<u64> = paid.filter(|id| *id != 0).collect();
        if let Some(&id) = paid.first()
            && !self.held.contains_key(&id)
            && self.rng.chance(40)
        {
            self.hold_id(game, Owner::Guest(conn), id);
            self.count("hold_in_a_trade");
        }
        let held = paid.iter().any(|id| self.held.contains_key(id));
        if self.rng.chance(20) {
            return;
        }
        // A click takes the result of one trade and a shift-click of every trade the payment
        // is enough for; a number key puts it in the hotbar and the drop key throws it.
        let (button, input) = match self.rng.below(6) {
            0..=1 => (0, 0),
            2..=3 => (0, 1),
            4 => (self.rng.below(9) as i8, 2),
            _ => (self.rng.below(2) as i8, 4),
        };
        let items = Self::identities(game).1;
        self.click(game, conn, 2, button, input);
        self.count("trade");
        let now = Self::identities(game).1;
        let traded = items != now;
        if traded {
            // A trade takes its price and gives its result a whole number of times, and
            // changes nothing else.
            let count = |items: &BTreeMap<String, u64>, item: &str| {
                items.get(item).copied().unwrap_or(0) as i64
            };
            let change: BTreeMap<&str, i64> = (items.keys().chain(now.keys()))
                .map(|item| (&**item, count(&now, item) - count(&items, item)))
                .filter(|(_, change)| *change != 0)
                .collect();
            let fair = OFFERS.iter().any(|(costs, (result, given))| {
                let times = change.get(result).copied().unwrap_or(0) / i64::from(*given);
                let paid = (costs.iter()).map(|(item, cost)| (*item, -times * i64::from(*cost)));
                let fair: BTreeMap<&str, i64> =
                    paid.chain([(*result, times * i64::from(*given))]).collect();
                times > 0 && fair == change
            });
            assert!(fair, "a trade changed the items by {change:?}");
            self.count("traded");
        }
        if held && result.is_some() && !traded {
            self.count("trade_refused_for_a_hold");
        }
    }

    /// A slot of a block filled by an operator's `/item`.
    fn stock(&mut self, game: &mut Game<'_>) {
        self.free = true;
        self.operator = true;
        let blocks = [FUNNEL, DROPPER, DISPENSER, CHESTS[1], HOPPER];
        let (x, y, z) = blocks[self.rng.below(blocks.len())];
        let (item, max) = ITEMS[self.rng.below(ITEMS.len())];
        let (slot, count) = (self.rng.below(5), 1 + self.rng.below(max.min(8) as usize));
        let command =
            format!("item replace block {x} {y} {z} container.{slot} with {item} {count}");
        if self.console(game, &command) {
            self.count("command_item_replace_block");
        }
    }

    /// `ServerPlayer.die` for a guest whose health ran out, then the ticks of the death
    /// animation, which end with the cursor's stack leaving and the open menus closing.
    fn die(&mut self, game: &mut Game<'_>, conn: u32) {
        if Self::dead(game, conn) {
            return;
        }
        let keep = self.rng.chance(30);
        self.console(game, &format!("gamerule keep_inventory {keep}"));
        let rule = horizon_client::gamerules::vanilla::KEEP_INVENTORY;
        assert_eq!(game.ui.rules.bool_at(rule), keep);
        let index = game.guest_index(conn).unwrap();
        let holds = (self.held.values()).any(|custody| custody.owner == Owner::Guest(conn));
        if Self::paid(game, conn) {
            self.count("death_at_a_trade_with_payment");
        }
        self.note(format!("guest{conn} dies"));
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(conn, |guest| guest.health = 0.0).unwrap();
        game.guest_die(index, conn);
        if !Self::dead(game, conn) {
            // A totem of undying in a hand was used up instead.
            self.free = true;
            self.count("death_refused_by_a_totem");
            return;
        }
        for _ in 0..self.rng.below(25) {
            game.guest_tick_death(index);
        }
        if self.rng.chance(70) {
            game.lan_containers_tick();
        }
        game.observe_finished_guest(index);
        self.count(if keep {
            "death_keeping_the_inventory"
        } else {
            "death"
        });
        if holds {
            self.count("death_with_a_hold");
        }
    }

    /// The client of guest `conn` says it shows the level (handleAcceptPlayerLoad), as a real
    /// one does after a join or a respawn. The hub drops a client's uses and interactions until
    /// then, and its input's sneak, but the fuzz's packets don't pass through the hub.
    pub(super) fn client_loaded(game: &mut Game<'_>, conn: u32) {
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(conn, |guest| {
            guest.loaded = true;
            guest.loading = false;
            guest.load_timeout = 0;
        })
        .unwrap();
    }

    fn respawn(&mut self, game: &mut Game<'_>, conn: u32) {
        self.packet(
            game,
            conn,
            play::Serverbound::ClientCommand(play::ClientCommand { action: 0 }),
        );
        assert!(!Self::dead(game, conn));
        self.count("respawn");
    }

    /// One packet of a drag, so that other steps fall between its start and its end.
    fn drag_packet(&mut self, game: &mut Game<'_>, conn: u32) {
        if self.rng.chance(12) {
            // Out of order: an end with no start, another kind's end, a start twice.
            let slot = self.slot(game, conn);
            let button = self.rng.below(11) as i8;
            self.click(game, conn, slot, button, 5);
            self.drags.remove(&conn);
            self.count("click_quick_craft_out_of_order");
            return;
        }
        match self.drags.get(&conn).copied() {
            None => {
                // A drag spreads what the cursor holds.
                self.take(game, conn, &[], 2);
                let start = [0, 4, 8][self.rng.below(3)];
                self.click(game, conn, -999, start, 5);
                self.drags.insert(conn, start);
            }
            Some(start) if self.rng.chance(65) => {
                let slot = self.slot(game, conn).max(0);
                self.click(game, conn, slot, start + 1, 5);
            }
            Some(start) => {
                let before = placed(game);
                self.click(game, conn, -999, start + 2, 5);
                self.drags.remove(&conn);
                self.count("click_quick_craft_over_steps");
                if before != placed(game) {
                    self.count("click_quick_craft_over_steps_moved_a_stack");
                }
            }
        }
    }

    /// A dropper's or a dispenser's ejection, as a redstone pulse triggers it.
    fn dispense(&mut self, game: &mut Game<'_>) {
        let (x, y, z) = if self.rng.chance(50) {
            DROPPER
        } else {
            // A dispenser uses what it ejects: it places a box and wears out a tool.
            self.free = true;
            DISPENSER
        };
        self.note(format!("({x}, {y}, {z}) ejects"));
        if self.holds_in(game, (x, y, z)) {
            self.count("dispense_with_a_hold_inside");
        }
        let state = game.world.block(x, y, z);
        let before = game.world.block_entities[&(x, y, z)].slots().to_vec();
        let boxed = game.world.block_entities.contains_key(&DISPENSED);
        game.dispense_from(horizon_core::position::BlockPos::new(x, y, z), state)
            .unwrap();
        self.count("dispense");
        if before != game.world.block_entities[&(x, y, z)].slots() {
            self.count("dispense_ejected_an_item");
        }
        if !boxed && game.world.block_entities.contains_key(&DISPENSED) {
            self.count("dispenser_placed_a_box");
        }
    }

    fn act(&mut self, game: &mut Game<'_>) {
        let conn = self.conn();
        // A dead guest's client shows the death screen, but nothing stops its packets.
        if Self::dead(game, conn) {
            self.count("steps_of_a_dead_guest");
            if self.rng.chance(35) {
                return self.respawn(game, conn);
            }
        }
        // A drag is three packets or more: most of the time the next one follows.
        if self.drags.contains_key(&conn) && self.rng.chance(55) {
            return self.drag_packet(game, conn);
        }
        match self.rng.below(212) {
            0..=8 => {
                let (item, max) = ITEMS[self.rng.below(ITEMS.len())];
                let count = 1 + self.rng.below(max.min(12) as usize);
                self.free = true;
                self.console(game, &format!("give guest{conn} {item} {count}"));
                self.count("give");
            }
            130..=137 => self.drag_packet(game, conn),
            138..=141 => self.craft(game, conn),
            142..=145 => self.station_work(game, conn),
            146 => self.die(game, conn),
            147..=148 => self.stock(game),
            149..=151 => self.dispense(game),
            152..=156 => self.place_recipe(game, conn),
            157..=158 => {
                let (slot, index) = (self.slot(game, conn).max(0).into(), self.rng.below(4) as _);
                self.packet(
                    game,
                    conn,
                    play::Serverbound::SelectBundleItem(play::SelectBundleItem { slot, index }),
                );
                self.count("select_bundle_item");
            }
            159..=164 => self.interact(game, conn),
            165..=167 => self.stock_hand(game, conn),
            168..=173 => self.display(game, conn),
            174..=176 => self.attack(game, conn),
            177..=178 => self.dig(game, conn),
            179..=184 => self.trade(game, conn),
            9..=11 => {
                self.free = true;
                // A shulker box or a bundle that already holds valuables, one level or two.
                let sword = r#"{id:"minecraft:netherite_sword"}"#;
                let totem = r#"{id:"minecraft:totem_of_undying"}"#;
                // One item that never stacks fills a bundle. A fuller one, which only a command
                // makes, loses an item that a slot refuses, as in vanilla.
                let inside = match self.rng.chance(50) {
                    true => sword,
                    false => r#"{id:"minecraft:diamond",count:3}"#,
                };
                let bundle = format!(
                    r#"{{id:"minecraft:bundle",components:{{"minecraft:bundle_contents":[{inside}]}}}}"#
                );
                let item = match self.rng.below(3) {
                    0 => format!("minecraft:bundle[minecraft:bundle_contents=[{inside}]]"),
                    1 => format!(
                        "minecraft:purple_shulker_box[minecraft:container=[{{slot:0,item:{sword}}},{{slot:5,item:{totem}}}]]"
                    ),
                    _ => format!(
                        "minecraft:purple_shulker_box[minecraft:container=[{{slot:2,item:{bundle}}},{{slot:3,item:{totem}}}]]"
                    ),
                };
                assert!(self.console(game, &format!("give guest{conn} {item}")));
                self.count("give_filled");
            }
            12..=39 => {
                let slot = self.slot(game, conn);
                let (button, input) = match self.rng.below(12) {
                    0..=3 => (self.rng.below(2) as i8, 0),
                    4..=5 => (self.rng.below(2) as i8, 1),
                    // A number key, or the key that swaps with the off hand.
                    6..=7 if self.rng.chance(25) => (40, 2),
                    6..=7 => (self.rng.below(9) as i8, 2),
                    8..=9 => (self.rng.below(2) as i8, 4),
                    10 => (0, 6),
                    _ => (2, 3),
                };
                self.free = Self::result_slot(game, conn, slot);
                if trading(game, conn).is_some() {
                    self.count("click_in_a_trade");
                }
                self.click(game, conn, slot, button, input);
                self.count(match input {
                    0 => "click_pickup",
                    1 => "click_quick_move",
                    2 => "click_swap",
                    4 => "click_throw",
                    6 => "click_pickup_all",
                    _ => "click_clone",
                });
            }
            40..=45 => {
                let right = self.rng.chance(50);
                let start = if right { 4 } else { 0 };
                let (trade, before) = (trading(game, conn).is_some(), placed(game));
                self.click(game, conn, -999, start, 5);
                for _ in 0..1 + self.rng.below(4) {
                    let slot = self.slot(game, conn).max(0);
                    self.click(game, conn, slot, start + 1, 5);
                }
                self.click(game, conn, -999, start + 2, 5);
                self.count("click_quick_craft");
                if trade {
                    self.count("click_quick_craft_in_a_trade");
                    if before != placed(game) {
                        self.count("click_quick_craft_in_a_trade_moved_a_stack");
                    }
                }
            }
            46..=53 => {
                let pos = OPENED[self.rng.below(OPENED.len())];
                self.note(format!("guest{conn} opens {pos:?}"));
                let opened = game.lan_open_container(conn, pos);
                let index = game.guest_index(conn).unwrap();
                game.observe_finished_guest(index);
                self.count("open_menu");
                if opened {
                    self.count(match pos {
                        ENDER => "opened_the_ender_chest",
                        DROPPER | DISPENSER => "opened_a_dropper",
                        HOPPER | FUNNEL => "opened_a_hopper",
                        FURNACE => "opened_the_furnace",
                        pos if pos == DOUBLE[0] => "opened_the_large_chest",
                        _ => "opened_a_chest",
                    });
                }
            }
            54..=59 => {
                let container = window(game, conn).0;
                self.packet(
                    game,
                    conn,
                    play::Serverbound::ContainerClose(play::ContainerClose { container }),
                );
                self.count("close_menu");
            }
            60..=66 => {
                self.sequence += 1;
                // The whole stack dropped, one item dropped, the use released, the use
                // cancelled, the hands swapped.
                let action = [4, 5, 6, 7, 8, 8][self.rng.below(6)];
                let before = placed(game);
                self.packet(
                    game,
                    conn,
                    play::Serverbound::PlayerAction(play::PlayerAction {
                        action,
                        pos: [0; 3],
                        direction: 0,
                        sequence: self.sequence,
                    }),
                );
                self.count(match action {
                    4 => "drop",
                    5 => "drop_one",
                    6 => "release_use",
                    7 => "cancel_use",
                    _ => "swap_hands",
                });
                if action == 8 && before != placed(game) {
                    self.count("swapped_hands");
                }
            }
            67..=73 => {
                // What `/give` flashes out of a player's head is no item to pick up, and
                // is gone on its first tick.
                for item in game.dropped.iter_mut().filter(|item| !flash(item)) {
                    item.pickup_delay = 0;
                }
                self.note(format!("guest{conn} picks up"));
                let index = game.guest_index(conn).unwrap();
                game.guest_pickups(index);
                game.observe_finished_guest(index);
                self.moved_whole = true;
                self.count("pickup");
            }
            74..=77 => match self.rng.below(5) {
                4 => {
                    // Item entities fall, rest and merge with their neighbours; off the floor
                    // they fall out of the world.
                    self.free = true;
                    self.note("ground ticks".into());
                    let before: Vec<_> = (game.dropped.iter())
                        .filter(|item| !flash(item))
                        .map(|item| (item.id, item.position))
                        .collect();
                    // A dedicated server has no player of its own to pick the items up.
                    let host = game.player.take();
                    for _ in 0..3 {
                        game.tick_items();
                    }
                    game.player = host;
                    self.count("ground_ticks");
                    for (id, at) in before {
                        if game.dropped.iter().any(|item| item.id == id) {
                            continue;
                        }
                        self.note(format!("the item entity {id} at {at:?} is gone"));
                        // Under the floor it was on its way out of the world.
                        self.count(if at.y < 63.0 {
                            "ground_stack_fell_out_of_the_world"
                        } else {
                            "ground_stacks_merged"
                        });
                    }
                }
                0 => {
                    self.free = true;
                    self.note("furnace tick".into());
                    if self.holds_in(game, FURNACE) {
                        self.count("furnace_tick_with_a_hold_inside");
                    }
                    game.tick_furnace(FURNACE).unwrap();
                    self.count("furnace_tick");
                }
                1 => {
                    // A hopper moves one item every eighth tick.
                    self.note("hopper ticks".into());
                    if self.holds_in(game, HOPPER) || self.holds_in(game, CHESTS[1]) {
                        self.count("hopper_ticks_beside_a_hold");
                    }
                    if self.holds_in(game, FUNNEL) || self.holds_in(game, PLACED) {
                        self.count("funnel_ticks_beside_a_hold");
                    }
                    let inside = |game: &Game<'_>, pos| {
                        let entity = game.world.block_entities.get(&pos);
                        entity.map(|entity| entity.slots().to_vec())
                    };
                    if self.holds_in(game, DRAIN) {
                        self.count("drain_ticks_with_a_hold_inside");
                    }
                    let before = [HOPPER, PLACED, DRAIN].map(|pos| inside(game, pos));
                    let boxed = before[1].is_some();
                    for _ in 0..9 {
                        game.world.game_time += 1;
                        for hopper in [HOPPER, FUNNEL, DRAIN] {
                            game.tick_hopper(hopper);
                        }
                    }
                    self.count("hopper_ticks");
                    let after = [HOPPER, PLACED, DRAIN].map(|pos| inside(game, pos));
                    if before[0] != after[0] {
                        self.count("hopper_took_an_item");
                    }
                    if boxed && before[1] != after[1] {
                        self.count("hoppers_changed_the_placed_box");
                    }
                    if before[2] != after[2] {
                        self.count(if boxed {
                            "drain_emptied_the_placed_box"
                        } else {
                            "drain_took_an_item_off_the_ground"
                        });
                    }
                }
                2 => {
                    self.free = true;
                    self.note("brewing stand tick".into());
                    if self.holds_in(game, BREWING) {
                        self.count("brewing_tick_with_a_hold_inside");
                    }
                    game.tick_brewing_stand(BREWING).unwrap();
                    self.count("brewing_tick");
                }
                _ => {
                    self.free = true;
                    self.note("crafter tick".into());
                    if self.holds_in(game, CRAFTER) {
                        self.count("crafter_tick_with_a_hold_inside");
                    }
                    game.tick_crafter(CRAFTER);
                    self.count("crafter_tick");
                }
            },
            78..=83 => self.reload(game, conn),
            84..=91 => self.hold(game),
            92..=96 => self.release(game),
            97..=99 => {
                let index = game.guest_index(conn).unwrap();
                game.observe_finished_guest(index);
                // The server's tick closes the menus no longer in reach.
                if self.rng.chance(50) {
                    game.lan_containers_tick();
                    game.tick_lan_mount_menus();
                }
                self.count("turn");
            }
            100..=105 => {
                let slot = self.rng.below(9) as _;
                self.packet(
                    game,
                    conn,
                    play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot }),
                );
                self.sequence += 1;
                let hand = self.rng.below(2) as _;
                self.free = true;
                self.packet(
                    game,
                    conn,
                    play::Serverbound::UseItem(play::UseItem {
                        hand,
                        yaw: 0.0,
                        pitch: 0.0,
                        sequence: self.sequence,
                    }),
                );
                self.count("use_item");
            }
            106..=112 => {
                let slot = self.rng.below(9) as _;
                self.packet(
                    game,
                    conn,
                    play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot }),
                );
                // Against the anchor a block is placed; a station or the placed box opens its
                // menu.
                self.free = true;
                let mut station = None;
                let (pos, face, at) = match self.rng.below(6) {
                    0..=1 => (ANCHOR, 3, [0.5, 0.5, 1.0]),
                    2 => ([PLACED.0, PLACED.1, PLACED.2], 1, [0.5, 1.0, 0.5]),
                    _ => {
                        let (name, (x, y, z)) = STATIONS[self.rng.below(STATIONS.len())];
                        station = Some(name);
                        self.count("use_on_a_station");
                        ([x, y, z], 1, [0.5, 1.0, 0.5])
                    }
                };
                let stations = |game: &Game<'_>| {
                    let menus = &game.lan.as_ref().unwrap().menus;
                    menus
                        .values()
                        .filter(|menus| menus.station.is_some() || menus.crafting.table.is_some())
                        .count()
                };
                let open = stations(game);
                let placed = game.world.block_entities.contains_key(&PLACED);
                self.use_on(game, conn, pos, face, at);
                self.count("use_item_on");
                if !placed && game.world.block_entities.contains_key(&PLACED) {
                    self.count("placed_a_shulker_box");
                }
                if stations(game) > open {
                    self.count("opened_a_station");
                    self.stations.extend(station.map(|name| (conn, name)));
                }
                let host = game.lan.as_ref().unwrap();
                if pos == [PLACED.0, PLACED.1, PLACED.2]
                    && host.hub.guest(conn).unwrap().menu.is_some()
                {
                    self.count("opened_the_placed_box");
                }
            }
            113..=117 => self.native_move(game),
            118..=121 => {
                let item = ITEMS[self.rng.below(ITEMS.len())].0;
                let ([x, y, z], [a, b, c]) = (
                    [CHESTS[0].0, CHESTS[0].1, CHESTS[0].2],
                    [CLONE.0, CLONE.1, CLONE.2],
                );
                let command = match self.rng.below(9) {
                    0 => format!("clear guest{conn}"),
                    1..=2 => format!("clear guest{conn} {item}"),
                    3..=5 => format!("clone {x} {y} {z} {x} {y} {z} {a} {b} {c}"),
                    6 => format!("setblock {a} {b} {c} air"),
                    7 => format!("fill {a} {b} {c} {a} {b} {} chest", c + 1),
                    _ => {
                        let (x, y, z) = BOXES[self.rng.below(2)];
                        format!("setblock {x} {y} {z} air")
                    }
                };
                self.free = true;
                let done = self.console(game, &command);
                self.operator = true;
                self.count(match command.split(' ').next().unwrap() {
                    "clear" => "command_clear",
                    "clone" if done => "command_clone",
                    "setblock" if done => "command_setblock",
                    "fill" if done => "command_fill",
                    _ => "command_failed",
                });
            }
            122..=124 => {
                let (x, y, z) = BOXES[self.rng.below(2)];
                if game.world.block_entities.contains_key(&(x, y, z)) {
                    self.free = true;
                    self.note(format!("the box at ({x}, {y}, {z}) is broken"));
                    game.destroy_block_dropping([x, y, z]).unwrap();
                    self.operator = true;
                    self.count("break_and_spill");
                }
            }
            125..=127 => self.rejoin(game, conn),
            185 => self.chunk_reload(game),
            186..=193 => self.hostile(game, conn),
            194..=199 => self.shared(game),
            200..=203 => self.donkey(game, conn),
            204..=205 => self.wander(game, conn),
            206..=209 => self.save_all(game),
            _ => self.crash(game),
        }
    }

    /// A mod's transfer of one whole stack between two inventories: the guests' live ones
    /// and the away player's file.
    fn native_move(&mut self, game: &mut Game<'_>) {
        let kinds = [NativeInventoryKind::Player, NativeInventoryKind::Ender];
        let players = [12, 13, AWAY];
        let (from, to) = (players[self.rng.below(3)], players[self.rng.below(3)]);
        let (from_kind, to_kind) = (kinds[self.rng.below(2)], kinds[self.rng.below(2)]);
        // A mod cannot read the inventory of a dead player.
        let Ok(inventory) = game.native_inventory(from, from_kind) else {
            return;
        };
        let slots = inventory.slots;
        let filled: Vec<usize> = (0..slots.len()).filter(|&i| slots[i].is_some()).collect();
        if filled.is_empty() {
            return;
        }
        let slot = filled[self.rng.below(filled.len())];
        let expected = slots[slot].clone().unwrap();
        let moved = game.native_move_stack((from, from_kind, slot), &expected, (to, to_kind));
        // The away player's file is written at once.
        self.dirty |= moved.is_ok() && (from == AWAY || to == AWAY);
        self.note(format!(
            "mod moves player {from} {from_kind:?}[{slot}] to player {to} {to_kind:?}: {moved:?}"
        ));
        for conn in [12, 13] {
            let index = game.guest_index(conn).unwrap();
            game.observe_finished_guest(index);
        }
        self.moved_whole = true;
        self.count(match (&moved, from == AWAY, to == AWAY) {
            (Err(_), ..) => "native_move_refused",
            (Ok(()), false, false) => "native_move",
            (Ok(()), false, true) => "native_move_to_a_file",
            (Ok(()), true, _) => "native_move_from_a_file",
        });
    }

    /// The world still holds every item and every ID it held `before`. A census may give a
    /// stack that had no ID its first one, and a stackable stack that returns to an inventory
    /// may join another, whose ID the two then share.
    fn same_identities(game: &Game<'_>, before: &(Vec<u64>, BTreeMap<String, u64>), what: &str) {
        let (ids, items) = Self::identities(game);
        assert_eq!(before.1, items, "{what} changed the world's items");
        let lost: Vec<_> = before.0.iter().filter(|id| !ids.contains(id)).collect();
        assert!(
            lost.is_empty() || tracks_all(),
            "{what} lost the identities {lost:x?}"
        );
    }

    /// Every ID in the world, and the count of every item.
    fn identities(game: &Game<'_>) -> (Vec<u64>, BTreeMap<String, u64>) {
        let mut all: Vec<u64> = (stacks(game).iter())
            .flat_map(|(_, stack)| ids(stack))
            .filter(|id| *id != 0)
            .collect();
        all.sort_unstable();
        (all, kept(game).items)
    }

    /// The server's own leave and join: the player is saved to their file and unloaded, then
    /// loaded from it.
    fn rejoin(&mut self, game: &mut Game<'_>, conn: u32) {
        let before = Self::identities(game);
        self.note(format!("guest{conn} leaves and joins"));
        if Self::works(game, conn) {
            self.count("leave_at_a_station_with_inputs");
        }
        if Self::paid(game, conn) {
            self.count("leave_at_a_trade_with_payment");
        }
        game.guest_disconnected(conn);
        let index = game.guest_index(conn).unwrap();
        let mut guest = game.lan.as_mut().unwrap().hub.guests.take_for_save(index);
        game.take_parent_vehicle(&mut guest);
        game.save_guest(&mut guest);
        self.dirty = true;
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.guests.insert(index, guest);
        hub.update_guest(conn, |guest| {
            guest.placed = false;
            // Only the file can bring these back.
            guest.inventory.fill(None);
            guest.ender_items.fill(None);
        })
        .unwrap();
        game.lan_guest_joined(conn, &[], [3.0, 64.0, 5.0]);
        Self::client_loaded(game, conn);
        let index = game.guest_index(conn).unwrap();
        game.observe_finished_guest(index);
        Self::same_identities(game, &before, &format!("a leave and join of guest{conn}"));
        self.joined = true;
        self.count("leave_and_join");
    }

    /// The chunk's save and load: its block entities come back from the region file.
    fn chunk_reload(&mut self, game: &mut Game<'_>) {
        let before = Self::identities(game);
        self.note("the chunk is saved and loaded".into());
        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Save, &census);
        let resident = game.world.chunks.get(&(0, 0)).unwrap();
        let chunks = game.with_entities([resident]);
        let (registry, biomes) = (game.pack.assets.registry, game.res.biomes());
        game.save.save(&chunks, registry, biomes).unwrap();
        self.dirty = true;
        let mut loaded = game.save.load(0, 0, registry, biomes).unwrap();
        game.world.block_entities.clear();
        game.world.install_chunk_block_entities(&mut loaded);
        game.world.chunks.insert((0, 0), Arc::new(loaded));
        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Load, &census);
        Self::same_identities(game, &before, "the chunk's save and load");
        self.count("chunk_save_and_load");
    }

    /// A relog: the disconnect returns or retains the cursor, the player's file is written
    /// and read back, and the join gives a retained cursor back.
    fn reload(&mut self, game: &mut Game<'_>, conn: u32) {
        let before = Self::identities(game);
        let dir = self.scratch.path().to_owned();
        self.note(format!("guest{conn} relogs"));
        if Self::works(game, conn) {
            self.count("leave_at_a_station_with_inputs");
        }
        if Self::paid(game, conn) {
            self.count("leave_at_a_trade_with_payment");
        }
        game.guest_disconnected(conn);
        let hub = &mut game.lan.as_mut().unwrap().hub;
        playerdata::directory(&dir);
        assert!(playerdata::save_disk(hub.guest(conn).unwrap(), &dir, true));
        hub.update_guest(conn, |guest| {
            assert!(playerdata::load_disk(
                guest,
                &dir,
                &Default::default(),
                true
            ));
        })
        .unwrap();
        let index = game.guest_index(conn).unwrap();
        game.guest_carried_back(index);
        game.observe_finished_guest(index);
        Self::same_identities(game, &before, &format!("a relog of guest{conn}"));
        self.count("save_load");
    }

    fn hold(&mut self, game: &mut Game<'_>) {
        let mut candidates: Vec<(Owner, u64)> = stacks(game)
            .iter()
            .flat_map(|(owner, stack)| ids(stack).into_iter().map(|id| (*owner, id)))
            .filter(|(_, id)| *id != 0 && !self.held.contains_key(id))
            .collect();
        // Half of the holds go to what no player carries, where machines and pickups reach.
        let loose = |(owner, _): &(Owner, u64)| {
            matches!(
                owner,
                Owner::Block(_) | Owner::Ground(_) | Owner::Entity(_) | Owner::Mob(_)
            )
        };
        if self.rng.chance(50) && candidates.iter().any(loose) {
            candidates.retain(loose);
        }
        if candidates.is_empty() {
            return;
        }
        let (owner, id) = candidates[self.rng.below(candidates.len())];
        self.hold_id(game, owner, id);
    }

    fn hold_id(&mut self, game: &mut Game<'_>, owner: Owner, id: u64) {
        self.count(match owner {
            Owner::Block(_) => "hold_in_a_block",
            Owner::Ground(_) => "hold_on_the_ground",
            Owner::Entity(_) => "hold_on_a_display",
            Owner::Guest(_) | Owner::Away => "hold_with_a_player",
            Owner::Mob(_) => "hold_with_a_mob",
        });
        let tick = game.lan.as_ref().unwrap().hub.ticks;
        let query = Query::Quarantine(StackId::from_raw(id));
        let report = self.sink.query_as(0, &query, tick, Actor::Server);
        self.note(format!("hold {id:#x}: {:?}", report.lines));
        assert!(report.lines[0].ends_with(" held."), "{:?}", report.lines);
        game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
        let custody = custody(game, id).expect("the held ID is in the world");
        self.count(if custody.ids[0] == id {
            "hold_top_level"
        } else {
            "hold_nested"
        });
        self.held.insert(id, custody);
    }

    fn release(&mut self, game: &mut Game<'_>) {
        let Some(&id) = self.held.keys().nth(self.rng.below(self.held.len().max(1))) else {
            return;
        };
        let tick = game.lan.as_ref().unwrap().hub.ticks;
        let query = Query::Release(StackId::from_raw(id));
        let report = self.sink.query_as(0, &query, tick, Actor::Server);
        self.note(format!("release {id:#x}: {:?}", report.lines));
        assert!(report.lines[0].ends_with("released."), "{:?}", report.lines);
        game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
        self.held.remove(&id);
        self.count("release");
    }

    fn check(&mut self, game: &mut Game<'_>) {
        if self.ended {
            return;
        }
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.drain_provenance_alerts();
        hub.ticks += 1;
        let alerts = std::mem::take(&mut *self.sink.alerts.lock().unwrap());
        if !alerts.is_empty() {
            let tick = game.lan.as_ref().unwrap().hub.ticks;
            let entries: Vec<_> = (alerts.iter())
                .map(|alert| {
                    let query = Query::Trace(alert.id);
                    self.sink.query_as(0, &query, tick, Actor::Server).lines
                })
                .collect();
            panic!("false alert on legal play: {alerts:#?}; the ledger has {entries:#?}");
        }

        let mut seen = BTreeMap::new();
        for pos in BOXES {
            let placed = game.world.block_stack_id(pos).raw();
            if placed != 0 {
                seen.insert(placed, Owner::Block(pos));
            }
        }
        for (owner, stack) in stacks(game) {
            for id in ids(&stack).into_iter().filter(|id| *id != 0) {
                if let Some(other) = seen.insert(id, owner) {
                    let slots: Vec<_> = (placed(game).into_iter())
                        .filter(|(_, _, stack)| ids(stack).contains(&id))
                        .map(|(owner, slot, stack)| format!("{owner:?} {slot} x{}", stack.count))
                        .collect();
                    panic!(
                        "{id:#x} exists twice: with {other:?} and with {owner:?}; the players \
                         have it in {slots:?}"
                    );
                }
            }
        }
        let moved_whole = std::mem::take(&mut self.moved_whole);
        let operator = std::mem::take(&mut self.operator);
        let (mut moved, mut grown, mut removed) = (0, 0, Vec::new());
        for (&id, kept) in &mut self.held {
            let now = custody(game, id);
            if operator {
                match now {
                    Some(now) => *kept = now,
                    None => removed.push(id),
                }
                continue;
            }
            if moved_whole
                && let Some(now) = &now
                && matches!(now.owner, Owner::Guest(_) | Owner::Away)
                && now.owner != kept.owner
            {
                kept.owner = now.owner;
                moved += 1;
            }
            // More of its item may join a held stack: that takes nothing out of custody.
            if let Some(now) = &now
                && now.count > kept.count
            {
                kept.count = now.count;
                grown += 1;
            }
            assert_eq!(now.as_ref(), Some(&*kept), "held {id:#x} left its custody");
        }
        *self.stats.entry("held_stack_moved_whole").or_default() += moved;
        *self.stats.entry("held_stack_grew").or_default() += grown;
        for id in removed {
            self.held.remove(&id);
            self.count("held_removed_by_operator");
        }
        if !self.held.is_empty() {
            self.count("steps_with_a_hold");
        }

        // An ID is private to the server: neither its key nor its value reaches a client.
        let joined = std::mem::take(&mut self.joined);
        let high = (u64::from(INSTANCE) << 52).to_be_bytes();
        let (be, le) = (&high[..6], [0, 0, 0, 0, high[1], high[0]]);
        for (conn, wire) in &self.wire {
            while let Ok(out) = wire.try_recv() {
                let bodies = match out {
                    Out::Packet(body) => vec![body],
                    Out::Packets(bodies) => bodies,
                    Out::Disconnect(reason) => panic!("guest{conn} was disconnected: {reason:?}"),
                };
                for body in bodies {
                    self.wire_bytes += body.len() as u64;
                    if joined {
                        *self.stats.entry("packets_scanned_at_a_join").or_default() += 1;
                    }
                    *self.stats.entry("packets_scanned").or_default() += 1;
                    for needle in [&b"horizon:stack_id"[..], b"horizon:provenance", be, &le] {
                        assert!(
                            !body.windows(needle.len()).any(|window| window == needle),
                            "a packet to guest{conn} carries {needle:x?}: {body:x?}"
                        );
                    }
                }
            }
        }
    }
}

/// FNV-1a over a line, carried on from `seed`.
fn fnv(seed: u64, line: &str) -> u64 {
    let step = |hash: u64, byte: &u8| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
    line.as_bytes().iter().chain(b"\n").fold(seed, step)
}

/// The state a step leaves behind, part by part and in a fixed order, so that the first
/// step at which two runs of one seed differ names the part that differs.
fn parts(game: &Game<'_>) -> Vec<(&'static str, String)> {
    let players = placed(game).into_iter();
    let players: Vec<_> = players
        .map(|(owner, slot, stack)| format!("{owner:?} {slot} {stack:?}"))
        .collect();
    let blocks: Vec<_> = (block_stacks(game).into_iter())
        .map(|(pos, stack)| format!("{pos:?} {stack:?}"))
        .collect();
    let ground: Vec<_> = (game.dropped.iter())
        .map(|item| {
            let (at, speed) = (item.position, item.velocity);
            let (age, delay) = (item.age, item.pickup_delay);
            format!(
                "{} {at:?} {speed:?} {age} {delay} {:?}",
                item.id, item.stack
            )
        })
        .collect();
    let displays: Vec<_> = (displayed(game).into_iter())
        .map(|(owner, stack)| format!("{owner:?} {stack:?}"))
        .collect();
    let mut away = Vec::new();
    for kind in [NativeInventoryKind::Player, NativeInventoryKind::Ender] {
        away.push(format!(
            "{:?}",
            game.native_inventory(AWAY, kind).unwrap().slots
        ));
    }
    let host = game.lan.as_ref().unwrap();
    let mut menus = Vec::new();
    for conn in [12, 13] {
        let (window, state, size) = window(game, conn);
        menus.push(format!(
            "guest{conn} window {window} state {state} size {size}"
        ));
        let Some(open) = host.menus.get(&conn) else {
            continue;
        };
        let station = open.station.as_ref().map(|station| &*station.menu);
        let table = open.crafting.table.as_ref().map(|(_, _, menu, _)| &**menu);
        for menu in station.into_iter().chain(table) {
            let slots: Vec<_> = (0..menu.slot_count() - 36).map(|n| menu.slot(n)).collect();
            menus.push(format!("guest{conn} {slots:?}"));
        }
        let trade = trading(game, conn).map(|trade| &trade.slots);
        menus.push(format!("guest{conn} trade {trade:?}"));
    }
    let mobs: Vec<_> = (mob_stacks(game).into_iter())
        .map(|(owner, stack)| format!("{owner:?} {stack:?}"))
        .collect();
    let world = format!(
        "next entity {} time {}",
        game.next_entity, game.world.game_time
    );
    vec![
        ("players", players.join("\n")),
        ("blocks", blocks.join("\n")),
        ("ground", ground.join("\n")),
        ("displays", displays.join("\n")),
        ("mobs", mobs.join("\n")),
        ("away", away.join("\n")),
        ("menus", menus.join("\n")),
        ("world", world),
    ]
}

fn custody(game: &Game<'_>, id: u64) -> Option<Custody> {
    stacks(game).into_iter().find_map(|(owner, stack)| {
        let ids = ids(&stack);
        ids.contains(&id).then(|| Custody {
            owner,
            item: stack.item.to_string(),
            count: stack.count,
            ids,
        })
    })
}

fn tracks_all() -> bool {
    std::env::var("ANTIDUPE_FUZZ_TRACK").is_ok_and(|track| track == "all")
}

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// One run: the seed, how many steps it has and which of them it makes.
#[derive(Clone)]
struct Plan {
    seed: u64,
    steps: u64,
    /// The steps to make, in rising order; every step without it.
    keep: Option<Vec<u64>>,
    quiet: bool,
    /// A fault of the test's own, for the test of the shrinker.
    planted: Option<fn(&Game<'_>) -> bool>,
}

/// What a run that passed leaves.
#[derive(Debug)]
struct Done {
    digest: u64,
    wire_bytes: u64,
    stats: BTreeMap<&'static str, u64>,
}

/// Where a run failed: the place of the assertion in the source, and its message.
#[derive(Clone, Debug)]
struct Failure {
    at: String,
    step: u64,
    message: String,
}

/// The place of the last panic of every thread that runs a plan.
static PANICS: Mutex<Vec<(std::thread::ThreadId, String)>> = Mutex::new(Vec::new());

thread_local! {
    /// This thread runs a plan of the shrinker, whose failures are not printed.
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs a plan on a thread of its own, with seeds that repeat, and catches its failure.
fn attempt(plan: Plan) -> Result<Done, Failure> {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let print = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            let at = panic
                .location()
                .map(|at| format!("{}:{}", at.file(), at.line()));
            let thread = std::thread::current().id();
            let mut panics = PANICS.lock().unwrap_or_else(|poison| poison.into_inner());
            panics.retain(|(other, _)| *other != thread);
            panics.push((thread, at.unwrap_or_default()));
            drop(panics);
            if !QUIET.with(std::cell::Cell::get) {
                print(panic);
            }
        }));
    });
    let step = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (at_step, seed, quiet) = (step.clone(), plan.seed, plan.quiet);
    // The game's turns are deep: the stack of a test's thread is not enough for every one.
    let thread = std::thread::Builder::new().stack_size(64 << 20);
    let thread = thread.spawn(move || {
        QUIET.with(|flag| flag.set(quiet));
        horizon_client::random_source::repeat_seeds(seed as i64, || run(&plan, &at_step))
    });
    let thread = thread.unwrap();
    let id = thread.thread().id();
    thread.join().map_err(|panic| {
        let message = (panic.downcast_ref::<String>().cloned())
            .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()));
        let mut panics = PANICS.lock().unwrap_or_else(|poison| poison.into_inner());
        let at = panics.iter().position(|(thread, _)| *thread == id);
        Failure {
            at: at.map(|at| panics.swap_remove(at).1).unwrap_or_default(),
            step: step.load(std::sync::atomic::Ordering::Relaxed),
            message: message.unwrap_or_default(),
        }
    })
}

/// The fewest steps of a failed run that still fail at the same assertion, found by leaving
/// out ever smaller parts of them (delta debugging), `jobs` runs at a time.
fn shrink(plan: &Plan, failure: &Failure, jobs: usize) -> Vec<u64> {
    let all = plan.keep.clone();
    let mut keep = all.unwrap_or_else(|| (0..plan.steps).collect());
    keep.retain(|step| *step <= failure.step);
    let mut parts = 2;
    let mut runs = 0;
    while keep.len() >= 2 {
        let size = keep.len().div_ceil(parts);
        // Each candidate leaves one part out.
        let candidates: Vec<Vec<u64>> = (0..keep.len().div_ceil(size))
            .map(|part| {
                let (from, to) = (part * size, (part * size + size).min(keep.len()));
                [&keep[..from], &keep[to..]].concat()
            })
            .collect();
        let mut found = None;
        for batch in candidates.chunks(jobs.max(1)) {
            let results: Vec<_> = std::thread::scope(|scope| {
                let runs: Vec<_> = (batch.iter())
                    .map(|candidate| {
                        let plan = Plan {
                            keep: Some(candidate.clone()),
                            quiet: true,
                            ..plan.clone()
                        };
                        scope.spawn(move || attempt(plan))
                    })
                    .collect();
                runs.into_iter().map(|run| run.join().unwrap()).collect()
            });
            runs += batch.len();
            // The first that fails in the list's order, so that a shrink repeats too.
            let same = |result: &Result<Done, Failure>| {
                result.as_ref().is_err_and(|other| other.at == failure.at)
            };
            if let Some(at) = results.iter().position(same) {
                found = Some(batch[at].clone());
                break;
            }
        }
        match found {
            Some(candidate) => {
                keep = candidate;
                parts = (parts - 1).max(2);
            }
            None if size == 1 => break,
            None => parts = (parts * 2).min(keep.len()),
        }
        eprintln!("shrinking: {} steps left after {runs} runs", keep.len());
    }
    keep
}

fn list(steps: &[u64]) -> String {
    let steps: Vec<_> = steps.iter().map(u64::to_string).collect();
    steps.join(",")
}

#[test]
#[ignore = "daily"]
fn provenance_fuzz_real_play_keeps_custody_and_raises_no_false_alert() {
    let seed = env("ANTIDUPE_FUZZ_SEED", 1);
    let steps = env("ANTIDUPE_FUZZ_STEPS", 400);
    let keep = std::env::var("ANTIDUPE_FUZZ_KEEP").ok().map(|keep| {
        let steps = keep.split(',').filter(|step| !step.is_empty());
        steps.map(|step| step.trim().parse().unwrap()).collect()
    });
    let replay = keep.is_some();
    let plan = Plan {
        seed,
        steps,
        keep,
        quiet: false,
        planted: None,
    };
    let track = std::env::var("ANTIDUPE_FUZZ_TRACK").unwrap_or("valuables".into());
    let done = match attempt(plan.clone()) {
        Ok(done) => done,
        Err(failure) => {
            let Failure { at, step, message } = &failure;
            if !replay && env("ANTIDUPE_FUZZ_SHRINK", 1) != 0 {
                let keep = shrink(&plan, &failure, env("ANTIDUPE_FUZZ_JOBS", 4) as usize);
                println!(
                    "ANTIDUPE_FUZZ_SHRUNK seed={seed} track={track} at={at} steps={} \
                     replay with ANTIDUPE_FUZZ_SEED={seed} ANTIDUPE_FUZZ_KEEP={}",
                    keep.len(),
                    list(&keep)
                );
            }
            panic!("seed {seed} failed at step {step}, {at}: {message}");
        }
    };
    println!(
        "ANTIDUPE_FUZZ_DIGEST seed={seed} steps={steps} {:016x}",
        done.digest
    );
    println!(
        "ANTIDUPE_GAMEPLAY_FUZZ track={track} seed={seed} steps={steps} wire_bytes={} {:?}",
        done.wire_bytes, done.stats
    );
    // A long run reaches every kind of step: the rarest comes up six times in 2000 steps.
    if steps >= 8_000 && !replay {
        for name in EVERY_KIND {
            assert!(
                done.stats.get(name).is_some_and(|&n| n > 0),
                "{name} never ran"
            );
        }
        assert!(done.wire_bytes > 0);
    }
}

/// One seed gives one run: twice at the same time in one process, with every step or with
/// the list of all of them, and another seed gives another run.
#[test]
#[ignore = "daily"]
fn provenance_fuzz_repeats_a_seed() {
    let plan = |seed, keep| Plan {
        seed,
        steps: 300,
        keep,
        quiet: false,
        planted: None,
    };
    let plans = [
        plan(7, None),
        plan(7, None),
        plan(7, Some((0..300).collect())),
        plan(8, None),
    ];
    let digests: Vec<u64> = std::thread::scope(|scope| {
        let runs: Vec<_> = (plans.into_iter())
            .map(|plan| scope.spawn(move || attempt(plan).map(|done| done.digest)))
            .collect();
        let digests = runs.into_iter().map(|run| run.join().unwrap().unwrap());
        digests.collect()
    });
    assert_eq!(digests[0], digests[1], "one seed gave two runs");
    assert_eq!(
        digests[0], digests[2],
        "the list of every step gave another run"
    );
    assert_ne!(digests[0], digests[3], "two seeds gave one run");
}

#[path = "provenance_fuzz/crash.rs"]
mod crash;
#[path = "provenance_fuzz/hostile.rs"]
mod hostile;
#[path = "provenance_fuzz/teardown.rs"]
mod teardown;

fn a_stack_on_the_ground(game: &Game<'_>) -> bool {
    game.dropped.iter().any(|item| item.stack.count > 1)
}

/// A fault of the test's own, that a stack of more than one item lies on the ground, is
/// shrunk to the few steps that put it there, and those steps replay it.
#[test]
#[ignore = "daily"]
fn provenance_fuzz_shrinks_a_failure_to_a_few_steps_that_replay_it() {
    // The first seed that drops a stack before a crash's duplicate ends its run.
    let (plan, failure) = (1..=32)
        .find_map(|seed| {
            let plan = Plan {
                seed,
                steps: 400,
                keep: None,
                quiet: true,
                planted: Some(a_stack_on_the_ground),
            };
            let failure = attempt(plan.clone()).err()?;
            (failure.message == "the planted fault").then_some((plan, failure))
        })
        .expect("no seed dropped a stack in 400 steps");
    let keep = shrink(&plan, &failure, 4);
    println!(
        "ANTIDUPE_FUZZ_SHRUNK seed {} from {} steps to {keep:?}",
        plan.seed,
        failure.step + 1
    );
    assert!(keep.len() <= 4, "{keep:?}");
    for _ in 0..2 {
        let replay = Plan {
            keep: Some(keep.clone()),
            ..plan.clone()
        };
        let again = attempt(replay).expect_err("the shrunk steps pass");
        assert_eq!(
            (again.at.as_str(), again.step),
            (&*failure.at, *keep.last().unwrap())
        );
    }
    // One step less no longer fails.
    for left_out in 0..keep.len() {
        let mut fewer = keep.clone();
        fewer.remove(left_out);
        let replay = Plan {
            keep: Some(fewer),
            ..plan.clone()
        };
        assert!(!attempt(replay).is_err_and(|other| other.at == failure.at));
    }
}

fn run(plan: &Plan, at_step: &std::sync::atomic::AtomicU64) -> Done {
    let (seed, steps) = (plan.seed, plan.steps);
    let mut done = None;
    with_guests(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        // The fixture's guests took entity IDs 12 and 13 without the allocator knowing.
        game.next_entity = game.next_entity.max(1_000);
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        // A floor that reaches into the chunks around, so that what is dropped stays: what a
        // broken block spills flies a little, and nothing held may fall out of the world.
        for (cx, cz) in (-1..=1).flat_map(|cx| (-1..=1).map(move |cz| (cx, cz))) {
            if (cx, cz) != (0, 0) {
                let chunk = horizon_client::chunk::Chunk::empty(cx, cz);
                game.world.chunks.insert((cx, cz), Arc::new(chunk));
                let corner = horizon_core::position::BlockPos::new(cx * 16, 0, cz * 16);
                game.block_ticks.add_empty_chunk(corner.chunk()).unwrap();
            }
        }
        assert!(game.run_command("fill -8 63 -8 23 63 23 stone"));
        for (x, y, z) in CHESTS {
            assert!(game.run_command(&format!("setblock {x} {y} {z} chest")));
        }
        let (x, y, z) = FURNACE;
        assert!(game.run_command(&format!("setblock {x} {y} {z} furnace")));
        let (x, y, z) = HOPPER;
        assert!(game.run_command(&format!("setblock {x} {y} {z} hopper")));
        for (block, (x, y, z)) in STATIONS {
            assert!(game.run_command(&format!("setblock {x} {y} {z} {block}")));
        }
        for (block, (x, y, z)) in [
            ("ender_chest", ENDER),
            ("chest[facing=east,type=left]", DOUBLE[0]),
            ("chest[facing=east,type=right]", DOUBLE[1]),
            ("dropper[facing=west]", DROPPER),
            ("dispenser[facing=east]", DISPENSER),
            ("hopper[facing=north]", FUNNEL),
            ("hopper[facing=down]", DRAIN),
            ("stone", (ANCHOR[0], ANCHOR[1], ANCHOR[2])),
        ] {
            assert!(game.run_command(&format!("setblock {x} {y} {z} {block}")));
        }
        assert!(game.run_command("setblock 3 63 4 redstone_block"));
        for (block, (x, y, z), ..) in DISPLAYS {
            assert!(game.run_command(&format!("setblock {x} {y} {z} {block}")));
            // Glass over a display keeps a block item in the hand from being placed on it.
            if !block.contains("shelf") {
                assert!(game.run_command(&format!("setblock {x} 65 {z} glass")));
            }
        }
        assert!(game.run_command("summon armor_stand 5.5 64 6.5 {NoGravity:1b,ShowArms:1b}"));
        assert_eq!(game.armor_stands.len(), 1);
        // An item frame lies on the floor, if the level takes one there.
        game.run_command("summon item_frame 6 64 6 {Facing:1b}");
        // A villager that never runs out of what it sells.
        assert!(game.run_command("summon villager 1.5 64 5.5 {NoAI:1b,Invulnerable:1b}"));
        let cost = |&(item, count): &(&str, u32)| ItemCost {
            stack: ItemStack::new(item, count),
        };
        let offers = OFFERS.iter().map(|(costs, (item, count))| MerchantOffer {
            base_cost_a: cost(&costs[0]),
            cost_b: costs.get(1).map(cost),
            result: ItemStack::new(item, *count),
            uses: 0,
            max_uses: 1_000_000,
            reward_exp: false,
            special_price_diff: 0,
            demand: 0,
            price_multiplier: 0.0,
            xp: 0,
        });
        let villager = game.mobs.last_mut().unwrap();
        villager.extra.profession = horizon_client::mobs::villager::ProfessionState::from_index(5);
        villager.extra.villager_level = 5;
        villager.extra.trade = Some(Box::new(Trader {
            offers: offers.collect(),
            ..Trader::default()
        }));
        let villager = villager.id as i32;
        assert!(game.run_command("recipe give @a *"));
        let index = &game.stations().recipe_index;
        let recipes: Vec<i32> = (RECIPES.iter())
            .map(|id| index.first_display(id).expect(id))
            .collect();
        // The stations that ask for experience levels get them.
        for conn in [12, 13] {
            assert!(game.run_command(&format!("experience add guest{conn} 1000 levels")));
        }
        // Players are saved to this test's own folder.
        game.world_root = game.save.root.clone();
        let away = playerdata::path(&game.world_root, AWAY);
        std::fs::create_dir_all(away.parent().unwrap()).unwrap();
        let empty = horizon_client::save::Level::default().player_tag();
        horizon_client::save::write_dat(&away, empty).unwrap();

        let scratch = tempfile::tempdir().unwrap();
        let track = std::env::var("ANTIDUPE_FUZZ_TRACK").unwrap_or("valuables".into());
        let toml = format!(
            "[antidupe]\nenabled=true\ntrack='{track}'\nmode='quarantine'\nlog=''\ninstance={INSTANCE}"
        );
        let ledger = tempfile::tempdir().unwrap();
        let Loaded::Active(inner) = horizon_antidupe::load_from_server_toml(&toml, ledger.path())
        else {
            panic!("expected quarantine ledger")
        };
        let sink = Arc::new(Recorder {
            inner,
            alerts: Mutex::default(),
        });
        // As a dedicated server with the ledger on: the saves keep the stacks' IDs.
        game.save.set_provenance(true);
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.set_provenance(Some(sink.clone()));
        let mut wire = Vec::new();
        for conn in [12, 13] {
            let (tx, rx) = std::sync::mpsc::channel();
            hub.update_guest(conn, |guest| {
                guest.sender = PlayerSender::new(tx, Arc::new(AtomicUsize::new(0)));
            })
            .unwrap();
            wire.push((conn, rx));
        }
        game.refresh_provenance_commands();

        // Every step has a random of its own, so that a step left out moves no other.
        let base = Rng(seed).next();
        let mut fuzz = Fuzz {
            rng: Rng(base),
            sink,
            wire,
            held: BTreeMap::new(),
            log: VecDeque::new(),
            stats: BTreeMap::new(),
            sequence: 0,
            scratch,
            wire_bytes: 0,
            moved_whole: false,
            operator: false,
            joined: false,
            free: false,
            drags: BTreeMap::new(),
            stations: BTreeMap::new(),
            recipes,
            hands: BTreeMap::new(),
            lines: env("ANTIDUPE_FUZZ_LOG", 80) as usize,
            slots: std::env::var_os("ANTIDUPE_FUZZ_SLOTS").is_some(),
            watch: (std::env::var("ANTIDUPE_FUZZ_WATCH").ok())
                .and_then(|id| id.parse().ok())
                .map(|id| (id, String::new())),
            villager,
            trace: (std::env::var_os("ANTIDUPE_FUZZ_TRACE"))
                .filter(|_| !plan.quiet)
                .map(|path| std::fs::File::create(path).unwrap()),
            digest: 0,
            quiet: plan.quiet,
            donkey: None,
            clicks: BTreeMap::new(),
            saved: None,
            dirty: false,
            ledger,
            toml,
            ended: false,
        };
        // Guests may not use the creative inventory's packets.
        for conn in [12, 13] {
            assert!(
                !game
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(conn)
                    .unwrap()
                    .creative()
            );
            Fuzz::client_loaded(game, conn);
        }
        fuzz.summon_donkey(game);
        let dump = (std::env::var("ANTIDUPE_FUZZ_DUMP").ok()).and_then(|step| step.parse().ok());
        // The two halves open as one large chest.
        assert!(game.lan_open_container(12, DOUBLE[0]));
        assert_eq!(window(game, 12).2, 54);
        game.guest_close_menus_and_tell(12);
        let kept: Vec<u64> = match &plan.keep {
            Some(keep) => keep.iter().copied().filter(|step| *step < steps).collect(),
            None => (0..steps).collect(),
        };
        for step in kept {
            at_step.store(step, std::sync::atomic::Ordering::Relaxed);
            fuzz.rng = Rng(base ^ step.wrapping_mul(0xd134_2543_de82_ef95));
            fuzz.note(format!("step {step}"));
            fuzz.step(game);
            fuzz.check(game);
            if plan.planted.is_some_and(|planted| planted(game)) {
                panic!("the planted fault");
            }
            if fuzz.ended {
                fuzz.note(format!("the run ends at step {step}"));
                break;
            }
            let parts = parts(game);
            let state: Vec<_> = (parts.iter())
                .map(|(name, part)| format!("{name}={:016x}", fnv(0, part)))
                .collect();
            let rng = fuzz.rng.0;
            let line = format!("state {step} rng={rng:016x} {}", state.join(" "));
            fuzz.digest = fnv(fuzz.digest, &line);
            if let Some(trace) = &mut fuzz.trace {
                writeln!(trace, "{line}").unwrap();
                if dump == Some(step) {
                    for (name, part) in &parts {
                        writeln!(trace, "--- {name}\n{part}").unwrap();
                    }
                }
            }
        }
        done = Some(Done {
            digest: fuzz.digest,
            wire_bytes: fuzz.wire_bytes,
            stats: std::mem::take(&mut fuzz.stats),
        });
    });
    done.unwrap()
}

/// The kinds of step a long run must reach.
const EVERY_KIND: [&str; 59] = [
    "give",
    "give_filled",
    "steps_that_moved_a_stack",
    "click_pickup",
    "click_quick_move",
    "click_swap",
    "click_throw",
    "click_pickup_all",
    "click_quick_craft",
    "open_menu",
    "close_menu",
    "drop",
    "swap_hands",
    "pickup",
    "furnace_tick",
    "save_load",
    "hold_top_level",
    "hold_nested",
    "release",
    "steps_with_a_hold",
    "use_item",
    "use_item_on",
    "native_move",
    "command_clear",
    "command_clone",
    "leave_and_join",
    "packets_scanned_at_a_join",
    "chunk_save_and_load",
    "hopper_ticks",
    "ground_ticks",
    "hold_in_a_block",
    "hold_on_the_ground",
    "native_move_to_a_file",
    "native_move_from_a_file",
    "brewing_tick",
    "crafter_tick",
    "use_on_a_station",
    "opened_a_station",
    "steps_checked_for_conservation",
    "drop_one",
    "swapped_hands",
    "click_quick_craft_over_steps",
    "click_quick_craft_out_of_order",
    "opened_the_ender_chest",
    "opened_the_large_chest",
    "opened_a_dropper",
    "opened_a_hopper",
    "opened_the_furnace",
    "dispense",
    "craft",
    "station_work",
    "place_recipe",
    "interact",
    "select_bundle_item",
    "use_on_a_display",
    "attack",
    "opened_a_trade",
    "select_trade",
    "traded",
];
