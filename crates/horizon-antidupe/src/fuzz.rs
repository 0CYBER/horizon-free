//! A seeded state-machine fuzzer for the ledger, its WAL and its snapshot codec.
//!
//! The shadow world holds ground truth only: where each stack is, what was destroyed, what
//! each holder last saved. It does not model the ledger's pending, sealed or departed rules.
//! Every observation has the shape `horizon-client`'s adapter emits (`lan/provenance.rs`):
//! a transaction's `after` view gives a repeated ID a fresh one with `Origin::CopyOf`, a census
//! view never does, a player's turn has no `before`, and a mod write is never closed.
//!
//! One episode is a fresh store, a run of legal steps that must raise no alert, and one ending:
//! a clean restart, an injected fault that must be detected, or an unclean reopen of a damaged
//! copy of the store. `ANTIDUPE_FUZZ_STEPS` sets the step count and `ANTIDUPE_FUZZ_SEED` the
//! first seed. Hash-map order decides the order of records inside one WAL batch, so byte
//! offsets differ between runs of one seed; the operations and every checked state do not.
//!
//! Not covered: velocity rules (off here, their alerts are advisory), a change of `track`
//! between restarts, and `Place::Mod` (the server never sends it; a mod's escrow is a stack
//! that leaves and re-enters a player through `Cause::ModWrite`).
use crate::{
    Config, Mode, Track, VelocityConfig,
    ledger::{Ledger, LocationKey, State},
};
use horizon_core::provenance::{
    Actor, Alert, AlertKind, Cause, Census, Destroy, Flush, Held, Location, MintSource, Minted,
    Origin, Pass, Place, Query, Sink, StackId, Transaction,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    fmt::Write as _,
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const SWORD: &str = "minecraft:netherite_sword";
const TOTEM: &str = "minecraft:totem_of_undying";
const SHULKER: &str = "minecraft:shulker_box";
const BUNDLE: &str = "minecraft:bundle";
const DIAMOND: &str = "minecraft:diamond";
const DIRT: &str = "minecraft:dirt";
const PEARL: &str = "minecraft:ender_pearl";

const DIM: u32 = 7;
const INSTANCE: u16 = 12;
const OPERATOR: u128 = 900;
const CURSOR: u16 = 256;
const INVENTORY: usize = 6;
const ENDER: usize = 2;
const CHEST: usize = 4;

fn max_stack(item: &str) -> u32 {
    match item {
        DIAMOND | DIRT => 64,
        PEARL => 16,
        _ => 1,
    }
}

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

    fn pick<T: Copy>(&mut self, from: &[T]) -> Option<T> {
        (!from.is_empty()).then(|| from[self.below(from.len())])
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Stack {
    id: u64,
    item: &'static str,
    count: u32,
    kids: Vec<Stack>,
}

impl Stack {
    fn leaf(item: &'static str, count: u32) -> Self {
        Self {
            id: 0,
            item,
            count,
            kids: Vec::new(),
        }
    }

    fn ids(&self, out: &mut Vec<u64>) {
        if self.id != 0 {
            out.push(self.id);
        }
        for kid in &self.kids {
            kid.ids(out);
        }
    }

    fn holds_kids(&self) -> bool {
        matches!(self.item, SHULKER | BUNDLE)
    }

    /// `BundleContents` takes no shulker box and a shulker box takes no shulker box.
    fn accepts(&self, kid: &Stack) -> bool {
        self.kids.len() < 3
            && match self.item {
                SHULKER => kid.item != SHULKER,
                BUNDLE => !kid.holds_kids(),
                _ => false,
            }
    }
}

type Slots = Vec<Option<Stack>>;

#[derive(Clone, Debug, Default, PartialEq)]
struct Carried {
    inventory: Slots,
    cursor: Option<Stack>,
    ender: Slots,
}

struct Player {
    uuid: u128,
    online: bool,
    now: Carried,
    saved: Option<Carried>,
}

struct Chunk {
    cx: i32,
    loaded: bool,
    dirty_blocks: bool,
    dirty_ground: bool,
    chests: Vec<Slots>,
    ground: BTreeMap<u128, Stack>,
    saved_chests: Option<Vec<Slots>>,
    saved_ground: Option<BTreeMap<u128, Stack>>,
}

impl Chunk {
    fn blocks(&self) -> Place {
        Place::Chunk {
            dim: DIM,
            cx: self.cx,
            cz: 0,
        }
    }

    fn entities(&self) -> Place {
        Place::EntityChunk {
            dim: DIM,
            cx: self.cx,
            cz: 0,
        }
    }
}

struct World {
    players: Vec<Player>,
    chunks: Vec<Chunk>,
    escrow: Vec<Stack>,
    /// Destroyed or merged away in a way the ledger was told is final.
    terminal: BTreeSet<u64>,
    /// Gone without a final record (an open merge): the ledger may keep the entry.
    soft_gone: BTreeSet<u64>,
    held: BTreeSet<u64>,
    /// Every ID an operator held at some time: a torn WAL can lose the release.
    ever_held: BTreeSet<u64>,
    next_entity: u128,
}

impl World {
    fn new() -> Self {
        Self {
            players: (1..=3)
                .map(|uuid| Player {
                    uuid,
                    online: false,
                    now: Carried {
                        inventory: vec![None; INVENTORY],
                        cursor: None,
                        ender: vec![None; ENDER],
                    },
                    saved: None,
                })
                .collect(),
            chunks: (0..2)
                .map(|cx| Chunk {
                    cx,
                    loaded: false,
                    dirty_blocks: false,
                    dirty_ground: false,
                    chests: vec![vec![None; CHEST]; 2],
                    ground: BTreeMap::new(),
                    saved_chests: None,
                    saved_ground: None,
                })
                .collect(),
            escrow: Vec::new(),
            terminal: BTreeSet::new(),
            soft_gone: BTreeSet::new(),
            held: BTreeSet::new(),
            ever_held: BTreeSet::new(),
            next_entity: 10_000,
        }
    }

    /// Every tracked stack with where the adapter would report it; `None` for escrow.
    fn located(&self) -> Vec<(u64, Option<LocationKey>, &'static str, u32)> {
        fn walk(
            stack: &Stack,
            at: Option<LocationKey>,
            out: &mut Vec<(u64, Option<LocationKey>, &'static str, u32)>,
        ) {
            if stack.id != 0 {
                out.push((stack.id, at, stack.item, stack.count));
            }
            for (index, kid) in stack.kids.iter().enumerate() {
                let index = index as u16 + if stack.item == BUNDLE { 256 } else { 0 };
                let at = if stack.id != 0 {
                    at.map(|_| LocationKey::Nested(stack.id, index))
                } else {
                    at
                };
                walk(kid, at, out);
            }
        }
        let mut out = Vec::new();
        for player in &self.players {
            for (slot, stack) in player.now.inventory.iter().enumerate() {
                if let Some(stack) = stack {
                    let at = LocationKey::PlayerSlot(player.uuid, slot as u16);
                    walk(stack, Some(at), &mut out);
                }
            }
            if let Some(stack) = &player.now.cursor {
                let at = LocationKey::PlayerSlot(player.uuid, CURSOR);
                walk(stack, Some(at), &mut out);
            }
            for (slot, stack) in player.now.ender.iter().enumerate() {
                if let Some(stack) = stack {
                    let at = LocationKey::EnderChest(player.uuid, slot as u16);
                    walk(stack, Some(at), &mut out);
                }
            }
        }
        for chunk in &self.chunks {
            for (chest, slots) in chunk.chests.iter().enumerate() {
                for (slot, stack) in slots.iter().enumerate() {
                    if let Some(stack) = stack {
                        let at = LocationKey::Block(DIM, chest_pos(chunk.cx, chest), slot as u16);
                        walk(stack, Some(at), &mut out);
                    }
                }
            }
            for (&uuid, stack) in &chunk.ground {
                walk(stack, Some(LocationKey::Entity(uuid, 0)), &mut out);
            }
        }
        for stack in &self.escrow {
            walk(stack, None, &mut out);
        }
        out
    }
}

fn chest_pos(cx: i32, chest: usize) -> [i32; 3] {
    [cx * 16 + chest as i32, 64, 0]
}

#[derive(Default)]
struct IdPool {
    next: u64,
    end: u64,
    /// The highest raw ID any process of this store's lineage has reserved.
    issued: u64,
}

impl IdPool {
    fn mint(&mut self, ledger: &Ledger) -> u64 {
        if self.next == self.end {
            let range = ledger.reserve(256);
            assert!(!range.is_empty(), "the ledger refused to reserve IDs");
            assert!(
                range.start > self.issued,
                "reserve reissued {range:#x?}; {:#x} was already handed out",
                self.issued
            );
            self.issued = range.end - 1;
            self.next = range.start;
            self.end = range.end;
        }
        self.next += 1;
        self.next - 1
    }
}

/// `lan::provenance::View`: `pool` is absent for a `before` snapshot, `rekey` is set for a
/// transaction's `after` view and clear for a census.
struct View<'a> {
    all: bool,
    pool: Option<(&'a mut IdPool, &'a Ledger)>,
    rekey: bool,
    seen: HashSet<u64>,
    held: Vec<Held>,
}

impl View<'_> {
    fn stack(&mut self, at: Location, stack: &mut Stack) {
        let max = max_stack(stack.item);
        let track = self.all || max == 1;
        let mut origin = Origin::Kept;
        if track && let Some((ids, ledger)) = self.pool.as_mut() {
            let previous = stack.id;
            if previous == 0 || (self.rekey && !self.seen.insert(previous)) {
                stack.id = ids.mint(ledger);
                self.seen.insert(stack.id);
                origin = if previous == 0 {
                    Origin::Fresh
                } else {
                    Origin::CopyOf(StackId::from_raw(previous))
                };
            }
        }
        let id = if track { stack.id } else { 0 };
        self.held.push(Held {
            at,
            id: StackId::from_raw(id),
            item: stack.item.into(),
            count: stack.count,
            max,
            origin,
        });
        let bundle = stack.item == BUNDLE;
        for (index, kid) in stack.kids.iter_mut().enumerate() {
            let at = if id != 0 {
                Location::Nested {
                    within: StackId::from_raw(id),
                    index: index as u16 + if bundle { 256 } else { 0 },
                }
            } else {
                at
            };
            self.stack(at, kid);
        }
    }

    fn slots(&mut self, slots: &mut Slots, at: impl Fn(u16) -> Location) {
        for (slot, stack) in slots.iter_mut().enumerate() {
            if let Some(stack) = stack {
                self.stack(at(slot as u16), stack);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Part {
    /// `/give` reads the 36 inventory slots only.
    Inventory(usize),
    /// `View::player(guest, true, true)`.
    Player(usize),
    /// `View::player(guest, true, false)`: a census leaves the cursor out.
    Saved(usize),
    Chest(usize, usize),
    Blocks(usize),
    Entity(usize, u128),
    Entities(usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Snapshot,
    Hygiene,
    Census,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    /// Legal play on a clean lineage: no alert, and the ledger's entries match the world.
    Strict,
    /// After an unclean reopen: every alert is tagged `post_crash` and nothing new is held.
    PostCrash,
    /// A store that was edited with valid checksums: only panics count.
    Smoke,
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "horizon-antidupe-fuzz-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => panic!("create scratch folder: {err}"),
            }
        }
    }

    fn world(&self) -> PathBuf {
        self.0.join("world")
    }

    fn storage(&self) -> PathBuf {
        self.world().join("horizon-antidupe")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("fuzz store kept at {}", self.0.display());
        } else {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn copy_store(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == "ledger.lock" || name.to_string_lossy().ends_with(".tmp") {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy_store(&entry.path(), &to.join(name));
        } else {
            fs::copy(entry.path(), to.join(name)).unwrap();
        }
    }
}

/// What a store holds, in a form equal for a live state and its replay. `sealed` and a
/// pending sight's `live` belong to the process, and the snapshot keeps no local tombstone.
fn digest(state: &State, terminal: bool) -> String {
    let mut out = format!("high_water={}", state.high_water_seq);
    let mut active: Vec<_> = state.active.iter().collect();
    active.sort_by_key(|(id, _)| **id);
    write!(out, "\nactive={active:?}").unwrap();
    let held: BTreeSet<_> = state.held.iter().collect();
    write!(out, "\nheld={held:?}").unwrap();
    let minted: BTreeMap<_, _> = state
        .minted
        .iter()
        .map(|(id, minted)| (id, format!("{minted:?}")))
        .collect();
    write!(out, "\nminted={minted:?}").unwrap();
    let sources: BTreeMap<_, _> = state
        .sources
        .iter()
        .map(|(id, source)| (id, format!("{source:?}")))
        .collect();
    write!(out, "\nsources={sources:?}").unwrap();
    if terminal {
        let terminal: BTreeSet<_> = state.terminal.keys().collect();
        write!(out, "\nterminal={terminal:?}").unwrap();
    }
    let departed: BTreeMap<_, _> = state
        .departed
        .iter()
        .map(|(id, place)| (id, format!("{place:?}")))
        .collect();
    write!(out, "\ndeparted={departed:?}").unwrap();
    let sealed: BTreeMap<_, _> = state
        .sealed_places
        .iter()
        .map(|(place, saved)| {
            let ids: BTreeSet<_> = saved.ids.iter().collect();
            (
                format!("{place:?}"),
                format!("{ids:?} {:?} {:?}", saved.watched, saved.vehicles),
            )
        })
        .collect();
    write!(out, "\nsealed={sealed:?}").unwrap();
    let pending: BTreeMap<_, _> = state
        .pending_collisions
        .iter()
        .map(|(id, sights)| {
            let sights: BTreeSet<_> = sights
                .iter()
                .map(|sight| format!("{:?} {:?}", sight.candidate, sight.actor))
                .collect();
            (id, sights)
        })
        .collect();
    write!(out, "\npending={pending:?}").unwrap();
    out
}

#[derive(Clone, Copy, Debug)]
enum Ending {
    Clean,
    DuplicateAcrossHolders,
    DuplicateInOneView,
    StaleSave,
    Terminal,
    WatchedReload,
    ClosedGain,
    Overstack,
    Truncate,
    Flip,
    FlipOther,
    Forge,
    CrashOverlap,
}

const ENDINGS: [Ending; 13] = [
    Ending::Clean,
    Ending::DuplicateAcrossHolders,
    Ending::DuplicateInOneView,
    Ending::StaleSave,
    Ending::Terminal,
    Ending::WatchedReload,
    Ending::ClosedGain,
    Ending::Overstack,
    Ending::Truncate,
    Ending::Flip,
    Ending::FlipOther,
    Ending::Forge,
    Ending::CrashOverlap,
];

struct Harness {
    /// The episode's own seed: `ANTIDUPE_FUZZ_EPISODE` replays it alone.
    seed: u64,
    rng: Rng,
    scratch: Scratch,
    config: Config,
    ledger: Option<Arc<Ledger>>,
    ids: IdPool,
    w: World,
    tick: u64,
    phase: Phase,
    /// Flush after every call, so that the WAL length marks a batch boundary.
    exact: bool,
    boundaries: Vec<(u64, String)>,
    published: BTreeSet<u64>,
    /// Where this process saw each ID outside a load.
    live_sights: HashMap<u64, HashSet<LocationKey>>,
    log: VecDeque<String>,
    steps: u64,
    stats: BTreeMap<&'static str, u64>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "ledger fuzz failed: ANTIDUPE_FUZZ_EPISODE={} step={} phase={:?} mode={:?} track={:?} checkpoint_mb={}",
                self.seed,
                self.steps,
                self.phase,
                self.config.mode,
                self.config.track,
                self.config.checkpoint_mb
            );
            for line in &self.log {
                eprintln!("  {line}");
            }
        }
    }
}

impl Harness {
    fn new(seed: u64) -> Self {
        let mut harness = Self {
            seed,
            rng: Rng(seed),
            scratch: Scratch::new(),
            config: Config::default(),
            ledger: None,
            ids: IdPool::default(),
            w: World::new(),
            tick: 0,
            phase: Phase::Strict,
            exact: true,
            boundaries: Vec::new(),
            published: BTreeSet::new(),
            live_sights: HashMap::new(),
            log: VecDeque::new(),
            steps: 0,
            stats: BTreeMap::new(),
        };
        harness.config = Config {
            enabled: true,
            instance: INSTANCE,
            log: String::new(),
            velocity: VelocityConfig {
                enabled: false,
                ..VelocityConfig::default()
            },
            ..Config::default()
        };
        harness
    }

    fn note(&mut self, line: String) {
        if self.log.len() == 120 {
            self.log.pop_front();
        }
        self.log.push_back(format!("t{} {line}", self.tick));
    }

    fn count(&mut self, what: &'static str) {
        *self.stats.entry(what).or_default() += 1;
    }

    fn ledger(&self) -> Arc<Ledger> {
        self.ledger.clone().expect("the ledger is open")
    }

    fn all(&self) -> bool {
        self.config.track == Track::All
    }

    fn tracked(&self, stack: &Stack) -> bool {
        self.all() || max_stack(stack.item) == 1
    }

    fn quarantine(&self) -> bool {
        self.config.mode == Mode::Quarantine
    }

    fn uuid(&self, player: usize) -> u128 {
        self.w.players[player].uuid
    }

    fn survival(&self, player: usize) -> Actor {
        Actor::Player {
            uuid: self.uuid(player),
            creative: false,
            op: 0,
        }
    }

    fn open(&mut self) {
        let ledger = Ledger::open(self.config.clone(), &self.scratch.world())
            .unwrap_or_else(|err| panic!("open the fuzz ledger: {err}"));
        self.adopt(ledger);
    }

    fn adopt(&mut self, ledger: Ledger) {
        self.ledger = Some(Arc::new(ledger));
        self.ids.next = 0;
        self.ids.end = 0;
        self.published.clear();
        self.live_sights.clear();
        self.boundaries.clear();
        self.mark();
    }

    /// Record the WAL length and the state it replays to.
    fn mark(&mut self) {
        if !self.exact {
            return;
        }
        let ledger = self.ledger();
        ledger.flush(Flush::Save);
        let len = fs::metadata(self.scratch.storage().join("wal.log"))
            .unwrap()
            .len();
        let digest = ledger.with_state(|state| digest(state, true));
        self.boundaries.push((len, digest));
    }

    fn view(&mut self, kind: Kind, parts: &[Part]) -> Vec<Held> {
        let ledger = self.ledger.as_deref().expect("the ledger is open");
        let mut view = View {
            all: self.config.track == Track::All,
            pool: (kind != Kind::Snapshot).then_some((&mut self.ids, ledger)),
            rekey: kind == Kind::Hygiene,
            seen: HashSet::new(),
            held: Vec::new(),
        };
        for &part in parts {
            match part {
                Part::Inventory(p) | Part::Player(p) | Part::Saved(p) => {
                    let player = &mut self.w.players[p];
                    let uuid = player.uuid;
                    view.slots(&mut player.now.inventory, |slot| Location::PlayerSlot {
                        player: uuid,
                        slot,
                    });
                    if matches!(part, Part::Inventory(_)) {
                        continue;
                    }
                    if matches!(part, Part::Player(_))
                        && let Some(stack) = &mut player.now.cursor
                    {
                        let at = Location::PlayerSlot {
                            player: uuid,
                            slot: CURSOR,
                        };
                        view.stack(at, stack);
                    }
                    view.slots(&mut player.now.ender, |slot| Location::EnderChest {
                        player: uuid,
                        slot,
                    });
                }
                Part::Chest(c, chest) => {
                    let chunk = &mut self.w.chunks[c];
                    let pos = chest_pos(chunk.cx, chest);
                    view.slots(&mut chunk.chests[chest], |slot| Location::Block {
                        dim: DIM,
                        pos,
                        slot,
                    });
                }
                Part::Blocks(c) => {
                    let chunk = &mut self.w.chunks[c];
                    for (chest, slots) in chunk.chests.iter_mut().enumerate() {
                        let pos = chest_pos(chunk.cx, chest);
                        view.slots(slots, |slot| Location::Block {
                            dim: DIM,
                            pos,
                            slot,
                        });
                    }
                }
                Part::Entity(c, uuid) => {
                    if let Some(stack) = self.w.chunks[c].ground.get_mut(&uuid) {
                        view.stack(Location::Entity { uuid, slot: 0 }, stack);
                    }
                }
                Part::Entities(c) => {
                    for (&uuid, stack) in &mut self.w.chunks[c].ground {
                        view.stack(Location::Entity { uuid, slot: 0 }, stack);
                    }
                }
            }
        }
        view.held
    }

    fn transaction(&mut self, t: Transaction<'_>) {
        self.note(format!(
            "transaction {:?} {:?} closed={} view={:?}\n      before={}\n      after={}\n      destroyed={}",
            t.actor,
            t.cause,
            t.closed,
            t.player_view,
            show(t.before),
            show(t.after),
            show(t.destroyed)
        ));
        let _ = self.ledger().transaction(&t);
        self.sighted(t.after);
        self.mark();
    }

    fn census(&mut self, pass: Pass, place: Place, held: &[Held]) {
        self.note(format!("census {pass:?} {place:?} {}", show(held)));
        self.ledger().census(&Census {
            tick: self.tick,
            pass,
            place,
            held,
        });
        if !matches!(pass, Pass::Load) {
            self.sighted(held);
        }
        self.mark();
    }

    fn sighted(&mut self, held: &[Held]) {
        for stack in held.iter().filter(|stack| stack.id.is_tracked()) {
            self.live_sights
                .entry(stack.id.raw())
                .or_default()
                .extend(LocationKey::from_location(stack.at));
        }
    }

    /// Two copies of `id` exist and this process saw both where they are, outside a load.
    fn overlap_seen_live(&self, id: u64) -> bool {
        let seen = self.live_sights.get(&id);
        self.w
            .located()
            .iter()
            .filter(|(other, at, ..)| {
                *other == id && at.is_some_and(|at| seen.is_some_and(|seen| seen.contains(&at)))
            })
            .count()
            >= 2
    }

    fn copies(&self, id: u64) -> usize {
        self.w
            .located()
            .iter()
            .filter(|(other, ..)| *other == id)
            .count()
    }

    fn alerts(&mut self) -> Vec<Alert> {
        let mut alerts = Vec::new();
        self.ledger().alerts(&mut alerts);
        alerts
    }

    fn standing(&mut self) -> Vec<(u64, bool)> {
        let mut changes = Vec::new();
        self.ledger().standing(&mut changes);
        for &(id, held) in &changes {
            if held {
                self.published.insert(id.raw());
            } else {
                self.published.remove(&id.raw());
            }
        }
        changes
            .into_iter()
            .map(|(id, held)| (id.raw(), held))
            .collect()
    }

    /// Check what the phase promises after one operation.
    fn settle(&mut self) -> Vec<Alert> {
        let alerts = self.alerts();
        let changes = self.standing();
        match self.phase {
            Phase::Strict => {
                assert!(alerts.is_empty(), "false alert on legal play: {alerts:#?}");
                let expected = if self.quarantine() {
                    self.w.held.clone()
                } else {
                    BTreeSet::new()
                };
                assert_eq!(self.published, expected, "published holds drifted");
                self.check_state();
            }
            Phase::PostCrash => {
                // A crash leaves a stack in two saves when only one of them was written
                // after a move. That overlap is held once both copies were seen outside a
                // load; every other finding is tagged and holds nothing.
                for alert in &alerts {
                    let tagged = alert.post_crash
                        && matches!(
                            alert.kind,
                            AlertKind::Resurrection
                                | AlertKind::LocationCollision
                                | AlertKind::CountInflation
                        );
                    assert!(
                        tagged || self.overlap_seen_live(alert.id.raw()),
                        "an alert after an unclean reopen is not tagged post_crash: {alert:#?}"
                    );
                    self.count(if tagged {
                        "post_crash_tagged_alert"
                    } else {
                        "post_crash_live_overlap_alert"
                    });
                }
                for &(id, held) in &changes {
                    if held && !self.w.held.contains(&id) {
                        assert!(
                            self.overlap_seen_live(id),
                            "a recovery-ambiguous finding was held: {id:#x} {alerts:#?}"
                        );
                        self.w.held.insert(id);
                        self.count("post_crash_live_overlap_hold");
                    }
                }
            }
            Phase::Smoke => {}
        }
        alerts
    }

    fn check_state(&self) {
        let located = self.w.located();
        let mut live = BTreeMap::new();
        for &(id, at, item, count) in &located {
            assert!(
                live.insert(id, (at, item, count)).is_none(),
                "the model duplicated {id:#x}"
            );
        }
        self.ledger().with_state(|state| {
            for (id, &(at, item, count)) in &live {
                let Some(entry) = state.active.get(id) else {
                    assert!(
                        state.minted.contains_key(id),
                        "{id:#x} ({item}) is live and unknown to the ledger"
                    );
                    continue;
                };
                assert_eq!(
                    (&*entry.item, entry.count),
                    (item, count),
                    "{id:#x} drifted"
                );
                if let Some(at) = at {
                    assert_eq!(entry.home, at, "{id:#x} ({item}) is recorded elsewhere");
                }
            }
            for id in state.active.keys() {
                assert!(
                    live.contains_key(id) || self.w.soft_gone.contains(id),
                    "{id:#x} is active in the ledger and gone from the world"
                );
            }
            for id in &self.w.terminal {
                assert!(
                    !state.active.contains_key(id),
                    "{id:#x} was destroyed and is still active"
                );
            }
            let held: BTreeSet<u64> = state.held.iter().copied().collect();
            assert_eq!(held, self.w.held, "saved holds drifted");
        });
    }

    fn fresh(&mut self) -> Stack {
        let rng = &mut self.rng;
        let leaf = |rng: &mut Rng| {
            let item = [SWORD, TOTEM, DIAMOND, DIRT, PEARL][rng.below(5)];
            Stack::leaf(item, 1 + rng.below(max_stack(item).min(12) as usize) as u32)
        };
        let bundle = |rng: &mut Rng| Stack {
            kids: (0..rng.below(3)).map(|_| leaf(rng)).collect(),
            ..Stack::leaf(BUNDLE, 1)
        };
        match rng.below(8) {
            0 => Stack {
                kids: (0..rng.below(3))
                    .map(|_| {
                        if rng.chance(30) {
                            bundle(rng)
                        } else {
                            leaf(rng)
                        }
                    })
                    .collect(),
                ..Stack::leaf(SHULKER, 1)
            },
            1 => bundle(rng),
            _ => leaf(rng),
        }
    }

    fn online(&mut self) -> Option<usize> {
        let online: Vec<_> = (0..self.w.players.len())
            .filter(|&p| self.w.players[p].online)
            .collect();
        self.rng.pick(&online)
    }

    fn loaded(&mut self) -> Option<usize> {
        let loaded: Vec<_> = (0..self.w.chunks.len())
            .filter(|&c| self.w.chunks[c].loaded)
            .collect();
        self.rng.pick(&loaded)
    }

    fn slot(&mut self, slots: &Slots, filled: bool) -> Option<usize> {
        let slots: Vec<_> = (0..slots.len())
            .filter(|&slot| slots[slot].is_some() == filled)
            .collect();
        self.rng.pick(&slots)
    }

    fn inventory(&mut self, player: usize, filled: bool) -> Option<usize> {
        let slots = self.w.players[player].now.inventory.clone();
        self.slot(&slots, filled)
    }

    fn click(&mut self, player: usize, before: &[Held], closed: bool) {
        let after = self.view(Kind::Hygiene, &[Part::Player(player)]);
        let mode = self.rng.below(7) as u8;
        let t = Transaction::new(
            self.tick,
            self.survival(player),
            Cause::Click { menu: 0, mode },
        )
        .closed(closed)
        .player_view(self.uuid(player))
        .before(before)
        .after(&after);
        self.transaction(t);
    }

    fn give(&mut self) -> bool {
        let Some(p) = self.online() else { return false };
        let Some(slot) = self.inventory(p, false) else {
            return false;
        };
        let stack = self.fresh();
        let (item, count, tracked) = (stack.item, stack.count, self.tracked(&stack));
        let before = self.view(Kind::Snapshot, &[Part::Inventory(p)]);
        self.w.players[p].now.inventory[slot] = Some(stack);
        let after = self.view(Kind::Hygiene, &[Part::Inventory(p)]);
        let actor = Actor::Command { by: Some(OPERATOR) };
        self.transaction(
            Transaction::new(self.tick, actor, Cause::Command)
                .mint(MintSource::Command)
                .before(&before)
                .after(&after),
        );
        if !tracked
            && self
                .ledger()
                .policy()
                .mint_items
                .iter()
                .any(|i| &**i == item)
        {
            // `command_minted_quantity` reports the count of an untracked watched item.
            self.ledger().minted(&Minted {
                tick: self.tick,
                id: StackId::NONE,
                item: item.into(),
                count,
                source: MintSource::Command,
                actor,
                at: Location::PlayerSlot {
                    player: self.uuid(p),
                    slot: slot as u16,
                },
            });
            self.mark();
        }
        true
    }

    /// A block or mob drop: `prepare_mint` stamps the stack and reports it before any view.
    fn spawn(&mut self) -> bool {
        let Some(c) = self.loaded() else { return false };
        let mut stack = self.fresh();
        let ledger = self.ledger();
        let tracked = self.tracked(&stack);
        if tracked {
            stack.id = self.ids.mint(&ledger);
        }
        if tracked
            || ledger
                .policy()
                .mint_items
                .iter()
                .any(|i| &**i == stack.item)
        {
            let source = [
                MintSource::BlockBreak,
                MintSource::MobDrop,
                MintSource::Fishing,
                MintSource::LootChest,
            ][self.rng.below(4)];
            let minted = Minted {
                tick: self.tick,
                id: StackId::from_raw(stack.id),
                item: stack.item.into(),
                count: stack.count,
                source,
                actor: if self.rng.chance(50) {
                    Actor::Server
                } else {
                    self.survival(0)
                },
                at: Location::Block {
                    dim: DIM,
                    pos: chest_pos(self.w.chunks[c].cx, 9),
                    slot: u16::MAX,
                },
            };
            self.note(format!("minted {minted:?}"));
            ledger.minted(&minted);
            self.mark();
        }
        let uuid = self.w.next_entity;
        self.w.next_entity += 1;
        self.w.chunks[c].ground.insert(uuid, stack);
        self.w.chunks[c].dirty_ground = true;
        true
    }

    fn shuffle(&mut self) -> bool {
        let Some(p) = self.online() else { return false };
        let before = self.view(Kind::Snapshot, &[Part::Player(p)]);
        let variant = self.rng.below(6);
        let filled = self.inventory(p, true);
        let empty = self.inventory(p, false);
        let ender = self.w.players[p].now.ender.clone();
        let now = &mut self.w.players[p].now;
        match variant {
            0 => {
                let (Some(a), Some(b)) = (filled, empty) else {
                    return false;
                };
                now.inventory[b] = now.inventory[a].take();
            }
            1 => {
                let Some(a) = filled else { return false };
                let b = self.rng.below(INVENTORY);
                now.inventory.swap(a, b);
            }
            2 => {
                let Some(a) = filled else { return false };
                std::mem::swap(&mut now.cursor, &mut now.inventory[a]);
            }
            3 => {
                let Some(b) = empty else { return false };
                if now.cursor.is_none() {
                    return false;
                }
                now.inventory[b] = now.cursor.take();
            }
            4 => {
                let (Some(a), Some(e)) = (filled, self.slot(&ender, false)) else {
                    return false;
                };
                let now = &mut self.w.players[p].now;
                now.ender[e] = now.inventory[a].take();
            }
            _ => {
                let (Some(b), Some(e)) = (empty, self.slot(&ender, true)) else {
                    return false;
                };
                let now = &mut self.w.players[p].now;
                now.inventory[b] = now.ender[e].take();
            }
        }
        let closed = self.rng.chance(85);
        self.click(p, &before, closed);
        true
    }

    fn split(&mut self) -> bool {
        let Some(p) = self.online() else { return false };
        let (Some(a), Some(b)) = (self.inventory(p, true), self.inventory(p, false)) else {
            return false;
        };
        let count = self.w.players[p].now.inventory[a].as_ref().unwrap().count;
        if count < 2 {
            return false;
        }
        let before = self.view(Kind::Snapshot, &[Part::Player(p)]);
        let taken = 1 + self.rng.below(count as usize - 1) as u32;
        let now = &mut self.w.players[p].now;
        let source = now.inventory[a].as_mut().unwrap();
        source.count -= taken;
        // The split half is a clone: it carries the source's ID until a view rekeys it.
        let half = Stack {
            count: taken,
            ..source.clone()
        };
        now.inventory[b] = Some(half);
        self.click(p, &before, true);
        true
    }

    fn merge(&mut self) -> bool {
        let Some(p) = self.online() else { return false };
        let inventory = &self.w.players[p].now.inventory;
        let pairs: Vec<_> = (0..INVENTORY)
            .flat_map(|a| (0..INVENTORY).map(move |b| (a, b)))
            .filter(|&(a, b)| {
                a != b
                    && matches!((&inventory[a], &inventory[b]), (Some(x), Some(y))
                        if x.item == y.item && max_stack(x.item) > 1 && x.count < max_stack(x.item))
            })
            .collect();
        let Some((a, b)) = self.rng.pick(&pairs) else {
            return false;
        };
        let before = self.view(Kind::Snapshot, &[Part::Player(p)]);
        let closed = self.rng.chance(85);
        let now = &mut self.w.players[p].now;
        let mut from = now.inventory[b].take().unwrap();
        let into = now.inventory[a].as_mut().unwrap();
        let moved = from.count.min(max_stack(into.item) - into.count);
        into.count += moved;
        from.count -= moved;
        if from.count > 0 {
            now.inventory[b] = Some(from);
        } else if from.id != 0 && self.config.track == Track::All {
            // A closed click retires the merged stack; an open one leaves its entry behind.
            if closed {
                self.w.terminal.insert(from.id);
            } else {
                self.w.soft_gone.insert(from.id);
            }
        }
        self.click(p, &before, closed);
        true
    }

    fn nest(&mut self) -> bool {
        let Some(p) = self.online() else { return false };
        let inventory = &self.w.players[p].now.inventory;
        let pairs: Vec<_> = (0..INVENTORY)
            .flat_map(|a| (0..INVENTORY).map(move |b| (a, b)))
            .filter(|&(a, b)| {
                a != b
                    && matches!((&inventory[a], &inventory[b]), (Some(x), Some(y)) if x.accepts(y))
            })
            .collect();
        let Some((a, b)) = self.rng.pick(&pairs) else {
            return false;
        };
        let before = self.view(Kind::Snapshot, &[Part::Player(p)]);
        let now = &mut self.w.players[p].now;
        let kid = now.inventory[b].take().unwrap();
        now.inventory[a].as_mut().unwrap().kids.push(kid);
        self.click(p, &before, true);
        true
    }

    fn unnest(&mut self) -> bool {
        let Some(p) = self.online() else { return false };
        let Some(b) = self.inventory(p, false) else {
            return false;
        };
        let inventory = &self.w.players[p].now.inventory;
        let holders: Vec<_> = (0..INVENTORY)
            .filter(|&a| inventory[a].as_ref().is_some_and(|s| !s.kids.is_empty()))
            .collect();
        let Some(a) = self.rng.pick(&holders) else {
            return false;
        };
        let before = self.view(Kind::Snapshot, &[Part::Player(p)]);
        let kids = self.w.players[p].now.inventory[a]
            .as_ref()
            .unwrap()
            .kids
            .len();
        let kid = self.rng.below(kids);
        let now = &mut self.w.players[p].now;
        let kid = now.inventory[a].as_mut().unwrap().kids.remove(kid);
        now.inventory[b] = Some(kid);
        self.click(p, &before, true);
        true
    }

    fn chest(&mut self) -> bool {
        let (Some(p), Some(c)) = (self.online(), self.loaded()) else {
            return false;
        };
        let chest = self.rng.below(2);
        let parts = [Part::Player(p), Part::Chest(c, chest)];
        let before = self.view(Kind::Snapshot, &parts);
        let slots = self.w.chunks[c].chests[chest].clone();
        let filled = self.inventory(p, true);
        let empty = self.inventory(p, false);
        match self.rng.below(3) {
            0 => {
                let (Some(a), Some(s)) = (filled, self.slot(&slots, false)) else {
                    return false;
                };
                self.w.chunks[c].chests[chest][s] = self.w.players[p].now.inventory[a].take();
            }
            1 => {
                let (Some(b), Some(s)) = (empty, self.slot(&slots, true)) else {
                    return false;
                };
                self.w.players[p].now.inventory[b] = self.w.chunks[c].chests[chest][s].take();
            }
            _ => {
                let (Some(a), Some(s)) = (filled, self.slot(&slots, true)) else {
                    return false;
                };
                std::mem::swap(
                    &mut self.w.players[p].now.inventory[a],
                    &mut self.w.chunks[c].chests[chest][s],
                );
            }
        }
        self.w.chunks[c].dirty_blocks = true;
        let after = self.view(Kind::Hygiene, &parts);
        // `ObservedClick::record` sets no player view.
        let t = Transaction::new(
            self.tick,
            self.survival(p),
            Cause::Click { menu: 1, mode: 0 },
        )
        .closed(true)
        .before(&before)
        .after(&after);
        self.transaction(t);
        true
    }

    fn drop_item(&mut self) -> bool {
        let (Some(p), Some(c)) = (self.online(), self.loaded()) else {
            return false;
        };
        let Some(a) = self.inventory(p, true) else {
            return false;
        };
        let before = self.view(Kind::Snapshot, &[Part::Player(p)]);
        let count = self.w.players[p].now.inventory[a].as_ref().unwrap().count;
        let dropped = if count > 1 && self.rng.chance(40) {
            let taken = 1 + self.rng.below(count as usize - 1) as u32;
            let source = self.w.players[p].now.inventory[a].as_mut().unwrap();
            source.count -= taken;
            Stack {
                count: taken,
                ..source.clone()
            }
        } else {
            self.w.players[p].now.inventory[a].take().unwrap()
        };
        let uuid = self.w.next_entity;
        self.w.next_entity += 1;
        self.w.chunks[c].ground.insert(uuid, dropped);
        self.w.chunks[c].dirty_ground = true;
        let after = self.view(Kind::Hygiene, &[Part::Player(p), Part::Entity(c, uuid)]);
        let t = Transaction::new(self.tick, self.survival(p), Cause::Drop)
            .player_view(self.uuid(p))
            .before(&before)
            .after(&after);
        self.transaction(t);
        true
    }

    fn pickup(&mut self) -> bool {
        let (Some(p), Some(c)) = (self.online(), self.loaded()) else {
            return false;
        };
        let entities: Vec<_> = self.w.chunks[c].ground.keys().copied().collect();
        let Some(uuid) = self.rng.pick(&entities) else {
            return false;
        };
        let entity = &self.w.chunks[c].ground[&uuid];
        let inventory = &self.w.players[p].now.inventory;
        let onto = (0..INVENTORY).find(|&slot| {
            inventory[slot].as_ref().is_some_and(|stack| {
                stack.item == entity.item
                    && entity.kids.is_empty()
                    && stack.count + entity.count <= max_stack(stack.item)
                    && max_stack(stack.item) > 1
            })
        });
        let empty = self.inventory(p, false);
        if onto.is_none() && empty.is_none() {
            return false;
        }
        let before = self.view(Kind::Snapshot, &[Part::Player(p), Part::Entity(c, uuid)]);
        let entity = self.w.chunks[c].ground.remove(&uuid).unwrap();
        self.w.chunks[c].dirty_ground = true;
        if let Some(slot) = onto {
            // `Inventory.add` grows the resident stack: the picked stack's own ID is gone
            // without a final record.
            self.w.players[p].now.inventory[slot]
                .as_mut()
                .unwrap()
                .count += entity.count;
            if entity.id != 0 {
                self.w.soft_gone.insert(entity.id);
            }
        } else {
            self.w.players[p].now.inventory[empty.unwrap()] = Some(entity);
        }
        let after = self.view(Kind::Hygiene, &[Part::Player(p)]);
        let t = Transaction::new(self.tick, self.survival(p), Cause::Pickup)
            .player_view(self.uuid(p))
            .before(&before)
            .after(&after);
        self.transaction(t);
        true
    }

    fn turn(&mut self, p: usize) {
        let after = self.view(Kind::Hygiene, &[Part::Player(p)]);
        let t = Transaction::new(self.tick, self.survival(p), Cause::Tick)
            .player_view(self.uuid(p))
            .after(&after);
        self.transaction(t);
    }

    /// `flush_provenance_gone`: a used or broken stack is both `before` and `destroyed`.
    fn consume(&mut self) -> bool {
        let Some(p) = self.online() else { return false };
        let Some(a) = self.inventory(p, true) else {
            return false;
        };
        let stack = self.w.players[p].now.inventory[a].as_mut().unwrap();
        if !stack.kids.is_empty() {
            return false;
        }
        if stack.count > 1 && self.rng.chance(50) {
            stack.count -= 1;
        } else {
            let mut stack = self.w.players[p].now.inventory[a].take().unwrap();
            if self.tracked(&stack) && stack.id != 0 {
                let mut view = View {
                    all: self.all(),
                    pool: None,
                    rekey: false,
                    seen: HashSet::new(),
                    held: Vec::new(),
                };
                let at = Location::PlayerSlot {
                    player: self.uuid(p),
                    slot: a as u16,
                };
                view.stack(at, &mut stack);
                let destroyed = view.held;
                let reason = [Destroy::Used, Destroy::Broke][self.rng.below(2)];
                let t = Transaction::new(self.tick, self.survival(p), Cause::Destroy(reason))
                    .before(&destroyed)
                    .destroyed(&destroyed);
                self.transaction(t);
                self.w.terminal.insert(stack.id);
            }
        }
        self.turn(p);
        true
    }

    fn despawn(&mut self) -> bool {
        let Some(c) = self.loaded() else { return false };
        let entities: Vec<_> = self.w.chunks[c].ground.keys().copied().collect();
        let Some(uuid) = self.rng.pick(&entities) else {
            return false;
        };
        let destroyed: Vec<_> = self
            .view(Kind::Snapshot, &[Part::Entity(c, uuid)])
            .into_iter()
            .filter(|held| held.id.is_tracked())
            .collect();
        let stack = self.w.chunks[c].ground.remove(&uuid).unwrap();
        self.w.chunks[c].dirty_ground = true;
        let mut ids = Vec::new();
        stack.ids(&mut ids);
        if !self.all() {
            ids.retain(|id| destroyed.iter().any(|held| held.id.raw() == *id));
        }
        if !destroyed.is_empty() {
            let reason = [Destroy::Despawn, Destroy::Burn, Destroy::Void][self.rng.below(3)];
            let t = Transaction::new(self.tick, Actor::Server, Cause::Destroy(reason))
                .before(&destroyed)
                .destroyed(&destroyed);
            self.transaction(t);
        }
        self.w.terminal.extend(ids);
        true
    }

    /// A mod takes a stack into its own storage: the player's view loses it in a mod write.
    fn escrow_take(&mut self) -> bool {
        let Some(p) = self.online() else { return false };
        let Some(a) = self.inventory(p, true) else {
            return false;
        };
        let before = if self.rng.chance(50) {
            self.view(Kind::Snapshot, &[Part::Player(p)])
        } else {
            Vec::new()
        };
        let stack = self.w.players[p].now.inventory[a].take().unwrap();
        self.w.escrow.push(stack);
        self.mod_write(p, &before);
        true
    }

    fn escrow_give(&mut self) -> bool {
        let Some(p) = self.online() else { return false };
        let Some(b) = self.inventory(p, false) else {
            return false;
        };
        if self.w.escrow.is_empty() {
            return false;
        }
        let before = if self.rng.chance(50) {
            self.view(Kind::Snapshot, &[Part::Player(p)])
        } else {
            Vec::new()
        };
        let stack = self
            .w
            .escrow
            .swap_remove(self.rng.below(self.w.escrow.len()));
        self.w.players[p].now.inventory[b] = Some(stack);
        self.mod_write(p, &before);
        true
    }

    fn mod_write(&mut self, p: usize, before: &[Held]) {
        let after = self.view(Kind::Hygiene, &[Part::Player(p)]);
        let t = Transaction::new(self.tick, Actor::Mod, Cause::ModWrite)
            .player_view(self.uuid(p))
            .before(before)
            .after(&after);
        self.transaction(t);
    }

    fn save_player(&mut self, p: usize, unload: bool) {
        let held = self.view(Kind::Census, &[Part::Saved(p)]);
        let place = Place::Player(self.uuid(p));
        self.census(Pass::Save, place, &held);
        if unload {
            self.census(Pass::Unload, place, &held);
            self.w.players[p].online = false;
        }
        self.w.players[p].saved = Some(self.w.players[p].now.clone());
    }

    fn logout(&mut self) -> bool {
        let Some(p) = self.online() else { return false };
        if self.w.players[p].now.cursor.is_some() {
            return false;
        }
        self.save_player(p, true);
        true
    }

    fn login(&mut self, p: usize) {
        let held = self.view(Kind::Census, &[Part::Saved(p)]);
        self.census(Pass::Load, Place::Player(self.uuid(p)), &held);
        self.w.players[p].online = true;
    }

    fn save_chunk(&mut self, c: usize, blocks: bool, ground: bool, unload: bool) {
        if blocks {
            let held = self.view(Kind::Census, &[Part::Blocks(c)]);
            let place = self.w.chunks[c].blocks();
            // An unloading chunk is written only when something changed it.
            if !unload || self.w.chunks[c].dirty_blocks || self.w.chunks[c].saved_chests.is_none() {
                self.census(Pass::Save, place, &held);
            }
            if unload {
                self.census(Pass::Unload, place, &held);
            }
            self.w.chunks[c].saved_chests = Some(self.w.chunks[c].chests.clone());
            self.w.chunks[c].dirty_blocks = false;
        }
        if ground {
            let held = self.view(Kind::Census, &[Part::Entities(c)]);
            let place = self.w.chunks[c].entities();
            if !unload || self.w.chunks[c].dirty_ground || self.w.chunks[c].saved_ground.is_none() {
                self.census(Pass::Save, place, &held);
            }
            if unload {
                self.census(Pass::Unload, place, &held);
            }
            self.w.chunks[c].saved_ground = Some(self.w.chunks[c].ground.clone());
            self.w.chunks[c].dirty_ground = false;
        }
        if unload {
            self.w.chunks[c].loaded = false;
        }
    }

    fn load_chunk(&mut self, c: usize) {
        let held = self.view(Kind::Census, &[Part::Blocks(c)]);
        let place = self.w.chunks[c].blocks();
        self.census(Pass::Load, place, &held);
        let held = self.view(Kind::Census, &[Part::Entities(c)]);
        let place = self.w.chunks[c].entities();
        self.census(Pass::Load, place, &held);
        self.w.chunks[c].loaded = true;
    }

    fn tracked_ids(&self) -> Vec<u64> {
        self.w.located().into_iter().map(|(id, ..)| id).collect()
    }

    fn hold(&mut self, release: bool) -> bool {
        let candidates: Vec<u64> = if release {
            self.w.held.iter().copied().collect()
        } else {
            self.tracked_ids()
                .into_iter()
                .filter(|id| !self.w.held.contains(id))
                .collect()
        };
        let Some(id) = self.rng.pick(&candidates) else {
            return false;
        };
        let query = if release {
            Query::Release(StackId::from_raw(id))
        } else {
            Query::Quarantine(StackId::from_raw(id))
        };
        let actor = Actor::Command { by: Some(OPERATOR) };
        let report = self.ledger().query_as(0, &query, self.tick, actor);
        self.note(format!("{query:?} -> {:?}", report.lines));
        let line = &report.lines[0];
        if !self.quarantine() {
            assert!(line.contains("disabled"), "{line}");
        } else if release {
            assert!(line.ends_with("released."), "{line}");
            self.w.held.remove(&id);
        } else {
            assert!(line.ends_with(" held."), "{line}");
            self.w.held.insert(id);
            self.w.ever_held.insert(id);
        }
        self.mark();
        true
    }

    fn query(&mut self) {
        let ledger = self.ledger();
        let ids = self.tracked_ids();
        let query = match self.rng.below(3) {
            0 => Query::Status,
            1 => Query::Alerts { limit: 300 },
            _ => Query::Trace(StackId::from_raw(self.rng.pick(&ids).unwrap_or(77))),
        };
        let _ = ledger.query(self.steps, &query);
        let mut reports = Vec::new();
        ledger.reports(&mut reports);
    }

    /// Every player logs out and every chunk unloads before the server stops.
    fn park(&mut self) {
        for p in 0..self.w.players.len() {
            if !self.w.players[p].online {
                continue;
            }
            if self.w.players[p].now.cursor.is_some() {
                let before = self.view(Kind::Snapshot, &[Part::Player(p)]);
                let now = &mut self.w.players[p].now;
                if let Some(slot) = now.inventory.iter().position(Option::is_none) {
                    now.inventory[slot] = now.cursor.take();
                    self.click(p, &before, true);
                } else {
                    // A full inventory drops the cursor stack at the player's feet.
                    let c = match self.loaded() {
                        Some(c) => c,
                        None => {
                            self.load_chunk(0);
                            0
                        }
                    };
                    let stack = self.w.players[p].now.cursor.take().unwrap();
                    let uuid = self.w.next_entity;
                    self.w.next_entity += 1;
                    self.w.chunks[c].ground.insert(uuid, stack);
                    self.w.chunks[c].dirty_ground = true;
                    let after = self.view(Kind::Hygiene, &[Part::Player(p), Part::Entity(c, uuid)]);
                    let t = Transaction::new(self.tick, self.survival(p), Cause::Drop)
                        .player_view(self.uuid(p))
                        .before(&before)
                        .after(&after);
                    self.transaction(t);
                }
            }
            self.save_player(p, true);
        }
        for c in 0..self.w.chunks.len() {
            if self.w.chunks[c].loaded {
                self.save_chunk(c, true, true, true);
            }
        }
    }

    fn restart(&mut self) {
        self.park();
        self.settle();
        let before = self.shutdown();
        if self.rng.chance(50) {
            self.config.mode = if self.quarantine() {
                Mode::Alert
            } else {
                Mode::Quarantine
            };
        }
        if self.rng.chance(40) {
            // A changed watch list only compares items the previous seal covered.
            if let Some(at) = self.config.watched.iter().position(|item| item == PEARL) {
                self.config.watched.remove(at);
            } else {
                self.config.watched.push(PEARL.into());
            }
        }
        self.note(format!("clean restart as {:?}", self.config.mode));
        self.open();
        let after = self.ledger().with_state(|state| digest(state, false));
        assert_eq!(
            before, after,
            "the snapshot did not restore the saved state"
        );
    }

    fn shutdown(&mut self) -> String {
        let ledger = self.ledger.take().unwrap();
        let before = ledger.with_state(|state| digest(state, false));
        ledger.flush(Flush::Shutdown);
        drop(Arc::into_inner(ledger).expect("one owner at shutdown"));
        before
    }

    fn step(&mut self) {
        self.tick += 1;
        self.steps += 1;
        const OPS: [(&str, u32); 24] = [
            ("give", 10),
            ("spawn", 6),
            ("shuffle", 12),
            ("split", 5),
            ("merge", 5),
            ("chest", 12),
            ("nest", 6),
            ("unnest", 5),
            ("drop", 7),
            ("pickup", 8),
            ("consume", 4),
            ("despawn", 3),
            ("turn", 3),
            ("escrow_take", 3),
            ("escrow_give", 4),
            ("autosave_player", 4),
            ("logout", 3),
            ("login", 6),
            ("autosave_chunk", 4),
            ("unload_chunk", 2),
            ("load_chunk", 5),
            ("hold", 2),
            ("release", 2),
            ("query", 2),
        ];
        let total: u32 = OPS.iter().map(|(_, weight)| weight).sum();
        for _ in 0..64 {
            let mut roll = self.rng.below(total as usize) as u32;
            let name = OPS
                .iter()
                .find(|(_, weight)| {
                    if roll < *weight {
                        true
                    } else {
                        roll -= weight;
                        false
                    }
                })
                .unwrap()
                .0;
            let done = match name {
                "give" => self.give(),
                "spawn" => self.spawn(),
                "shuffle" => self.shuffle(),
                "split" => self.split(),
                "merge" => self.merge(),
                "chest" => self.chest(),
                "nest" => self.nest(),
                "unnest" => self.unnest(),
                "drop" => self.drop_item(),
                "pickup" => self.pickup(),
                "consume" => self.consume(),
                "despawn" => self.despawn(),
                "turn" => self.online().map(|p| self.turn(p)).is_some(),
                "escrow_take" => self.escrow_take(),
                "escrow_give" => self.escrow_give(),
                "autosave_player" => self.online().map(|p| self.save_player(p, false)).is_some(),
                "logout" => self.logout(),
                "login" => {
                    let offline: Vec<_> = (0..self.w.players.len())
                        .filter(|&p| !self.w.players[p].online)
                        .collect();
                    self.rng.pick(&offline).map(|p| self.login(p)).is_some()
                }
                "autosave_chunk" => self
                    .loaded()
                    .map(|c| {
                        let which = self.rng.below(3);
                        self.save_chunk(c, which != 1, which != 0, false);
                    })
                    .is_some(),
                "unload_chunk" => self
                    .loaded()
                    .map(|c| self.save_chunk(c, true, true, true))
                    .is_some(),
                "load_chunk" => {
                    let away: Vec<_> = (0..self.w.chunks.len())
                        .filter(|&c| !self.w.chunks[c].loaded)
                        .collect();
                    self.rng.pick(&away).map(|c| self.load_chunk(c)).is_some()
                }
                "hold" => self.phase == Phase::Strict && self.hold(false),
                "release" => self.phase == Phase::Strict && self.hold(true),
                _ => {
                    self.query();
                    true
                }
            };
            if done {
                self.count(name);
                if !self.exact && self.rng.chance(15) {
                    let flush = [Flush::Save, Flush::Periodic][self.rng.below(2)];
                    self.ledger().flush(flush);
                }
                self.settle();
                return;
            }
        }
    }

    /// Census every resident holder; a duplicate across two of them is confirmed on the
    /// second holder's turn, so two rounds bound the detection.
    fn sweep(&mut self) {
        for _ in 0..2 {
            self.tick += 1;
            for p in 0..self.w.players.len() {
                if self.w.players[p].online {
                    let held = self.view(Kind::Census, &[Part::Saved(p)]);
                    self.census(Pass::Save, Place::Player(self.uuid(p)), &held);
                }
            }
            for c in 0..self.w.chunks.len() {
                if self.w.chunks[c].loaded {
                    let held = self.view(Kind::Census, &[Part::Blocks(c)]);
                    let place = self.w.chunks[c].blocks();
                    self.census(Pass::Save, place, &held);
                    let held = self.view(Kind::Census, &[Part::Entities(c)]);
                    let place = self.w.chunks[c].entities();
                    self.census(Pass::Save, place, &held);
                }
            }
        }
    }

    /// Resident top-level slots: `(player or chunk, inventory or chest, slot)`.
    fn resident_slots(&self, filled: bool) -> Vec<(bool, usize, usize, usize)> {
        let mut out = Vec::new();
        for (p, player) in self.w.players.iter().enumerate() {
            if player.online {
                for (slot, stack) in player.now.inventory.iter().enumerate() {
                    if stack.is_some() == filled {
                        out.push((true, p, 0, slot));
                    }
                }
            }
        }
        for (c, chunk) in self.w.chunks.iter().enumerate() {
            if chunk.loaded {
                for (chest, slots) in chunk.chests.iter().enumerate() {
                    for (slot, stack) in slots.iter().enumerate() {
                        if stack.is_some() == filled {
                            out.push((false, c, chest, slot));
                        }
                    }
                }
            }
        }
        out
    }

    fn at(
        &mut self,
        (player, holder, chest, slot): (bool, usize, usize, usize),
    ) -> &mut Option<Stack> {
        if player {
            &mut self.w.players[holder].now.inventory[slot]
        } else {
            &mut self.w.chunks[holder].chests[chest][slot]
        }
    }

    fn expect_alert(&mut self, what: &'static str, kinds: &[AlertKind], id: u64) -> Vec<Alert> {
        let alerts = self.alerts();
        assert!(
            alerts.iter().any(|alert| alert.id.raw() == id
                && kinds.iter().any(
                    |kind| std::mem::discriminant(kind) == std::mem::discriminant(&alert.kind)
                )),
            "{what} was not detected for {id:#x}: {alerts:#?}"
        );
        self.count(what);
        alerts
    }

    /// A confirmed finding on a clean lineage is held, or counted where quarantine is off.
    fn expect_hold(&mut self, id: u64) {
        if self.quarantine() {
            self.standing();
            assert!(self.published.contains(&id), "{id:#x} was not held");
        } else {
            let status = self.ledger().query(0, &Query::Status);
            assert!(
                status
                    .lines
                    .iter()
                    .any(|line| line.starts_with("would quarantine ")
                        && line != "would quarantine 0"),
                "{status:?}"
            );
        }
    }

    /// A tracked single item in a resident top-level slot, to copy or to resurrect.
    fn single(&mut self) -> Option<(bool, usize, usize, usize)> {
        let slots: Vec<_> = self
            .resident_slots(true)
            .into_iter()
            .filter(|&at| {
                let (player, holder, chest, slot) = at;
                let stack = if player {
                    &self.w.players[holder].now.inventory[slot]
                } else {
                    &self.w.chunks[holder].chests[chest][slot]
                };
                stack
                    .as_ref()
                    .is_some_and(|stack| stack.id != 0 && max_stack(stack.item) == 1)
            })
            .collect();
        self.rng.pick(&slots)
    }

    fn ensure_single(&mut self) -> (bool, usize, usize, usize) {
        if let Some(at) = self.single() {
            return at;
        }
        // Give one player a sword and let a second player be there to receive a copy.
        for p in 0..2 {
            if !self.w.players[p].online {
                self.login(p);
            }
        }
        if let Some(at) = self.single() {
            return at;
        }
        self.tick += 1;
        let before = self.view(Kind::Snapshot, &[Part::Inventory(0)]);
        if let Some(old) = self.w.players[0].now.inventory[0].take() {
            let mut ids = Vec::new();
            old.ids(&mut ids);
            self.w.soft_gone.extend(ids);
        }
        self.w.players[0].now.inventory[0] = Some(Stack::leaf(SWORD, 1));
        let after = self.view(Kind::Hygiene, &[Part::Inventory(0)]);
        let actor = Actor::Command { by: Some(OPERATOR) };
        self.transaction(
            Transaction::new(self.tick, actor, Cause::Command)
                .mint(MintSource::Command)
                .before(&before)
                .after(&after),
        );
        self.settle();
        (true, 0, 0, 0)
    }

    fn fault(&mut self, ending: Ending) {
        self.note(format!("ending {ending:?}"));
        self.tick += 1;
        match ending {
            Ending::DuplicateAcrossHolders => {
                let from = self.ensure_single();
                let mut copy = self.at(from).clone().unwrap();
                copy.kids.clear();
                let id = copy.id;
                let targets: Vec<_> = self
                    .resident_slots(false)
                    .into_iter()
                    .filter(|to| (to.0, to.1) != (from.0, from.1))
                    .collect();
                let to = match self.rng.pick(&targets) {
                    Some(to) => to,
                    None => {
                        let c = self.w.chunks.iter().position(|c| !c.loaded).unwrap_or(0);
                        if !self.w.chunks[c].loaded {
                            self.load_chunk(c);
                        }
                        let slot = self.w.chunks[c].chests[0]
                            .iter()
                            .position(Option::is_none)
                            .unwrap_or(0);
                        if let Some(old) = self.w.chunks[c].chests[0][slot].take() {
                            let mut ids = Vec::new();
                            old.ids(&mut ids);
                            self.w.soft_gone.extend(ids);
                        }
                        (false, c, 0, slot)
                    }
                };
                *self.at(to) = Some(copy);
                // The original's holder may be away: its sealed save still names the ID.
                if self.rng.chance(40) {
                    if from.0 && self.w.players[from.1].now.cursor.is_none() {
                        self.save_player(from.1, true);
                    } else if !from.0 {
                        self.save_chunk(from.1, true, true, true);
                    }
                }
                self.sweep();
                self.expect_alert(
                    "fault_duplicate_across_holders",
                    &[AlertKind::LocationCollision],
                    id,
                );
                self.expect_hold(id);
            }
            Ending::DuplicateInOneView => {
                let from = self.ensure_single();
                let mut copy = self.at(from).clone().unwrap();
                copy.kids.clear();
                let id = copy.id;
                let targets: Vec<_> = self
                    .resident_slots(false)
                    .into_iter()
                    .filter(|to| (to.0, to.1, to.2) == (from.0, from.1, from.2))
                    .collect();
                let Some(to) = self.rng.pick(&targets) else {
                    self.count("fault_skipped");
                    return;
                };
                *self.at(to) = Some(copy);
                if from.0 && self.rng.chance(50) {
                    // The turn rekeys the copy and reports its parent; nothing is held.
                    self.turn(from.1);
                    self.expect_alert("fault_copy_in_a_turn", &[AlertKind::LocationCollision], id);
                } else {
                    self.sweep();
                    self.expect_alert(
                        "fault_duplicate_in_one_view",
                        &[AlertKind::LocationCollision],
                        id,
                    );
                    self.expect_hold(id);
                }
            }
            Ending::StaleSave => {
                // A chest is saved with the item, the item is taken out, the chest is saved
                // again and unloads; then the first save comes back.
                let (Some(p), Some(c)) = (self.online(), self.loaded()) else {
                    self.count("fault_skipped");
                    return;
                };
                let (Some(slot), Some(b)) = (
                    self.w.chunks[c].chests[0].iter().position(Option::is_none),
                    self.inventory(p, false),
                ) else {
                    self.count("fault_skipped");
                    return;
                };
                self.w.chunks[c].chests[0][slot] = Some(Stack::leaf(TOTEM, 1));
                self.w.chunks[c].dirty_blocks = true;
                self.save_chunk(c, true, false, false);
                let stale = self.w.chunks[c].chests.clone();
                let id = stale[0][slot].as_ref().unwrap().id;
                let parts = [Part::Player(p), Part::Chest(c, 0)];
                let before = self.view(Kind::Snapshot, &parts);
                self.w.players[p].now.inventory[b] = self.w.chunks[c].chests[0][slot].take();
                let after = self.view(Kind::Hygiene, &parts);
                self.tick += 1;
                let t = Transaction::new(
                    self.tick,
                    self.survival(p),
                    Cause::Click { menu: 1, mode: 0 },
                )
                .closed(true)
                .before(&before)
                .after(&after);
                self.transaction(t);
                // Sold to a mod's storage, the taken stack is in no later view: only the
                // chest's own save history can show that its copy came back.
                let sold = self.rng.chance(50);
                if sold {
                    self.tick += 1;
                    let stack = self.w.players[p].now.inventory[b].take().unwrap();
                    self.w.escrow.push(stack);
                    self.mod_write(p, &[]);
                }
                self.w.chunks[c].dirty_blocks = true;
                self.save_chunk(c, true, true, true);
                self.settle();
                self.tick += 1;
                self.w.chunks[c].chests = stale;
                self.load_chunk(c);
                self.sweep();
                if sold {
                    self.expect_alert("fault_stale_save_sold", &[AlertKind::Resurrection], id);
                } else {
                    self.expect_alert(
                        "fault_stale_save",
                        &[AlertKind::Resurrection, AlertKind::LocationCollision],
                        id,
                    );
                }
                self.expect_hold(id);
            }
            Ending::Terminal => {
                // Destroy a tracked item for good, then show it again.
                let from = self.ensure_single();
                let mut stack = self.at(from).take().unwrap();
                let lost: Vec<Stack> = std::mem::take(&mut stack.kids);
                let mut ids = Vec::new();
                for kid in &lost {
                    kid.ids(&mut ids);
                }
                self.w.soft_gone.extend(ids);
                let id = stack.id;
                let at = if from.0 {
                    Location::PlayerSlot {
                        player: self.uuid(from.1),
                        slot: from.3 as u16,
                    }
                } else {
                    Location::Block {
                        dim: DIM,
                        pos: chest_pos(self.w.chunks[from.1].cx, from.2),
                        slot: from.3 as u16,
                    }
                };
                let destroyed = [Held {
                    at,
                    id: StackId::from_raw(id),
                    item: stack.item.into(),
                    count: 1,
                    max: 1,
                    origin: Origin::Kept,
                }];
                let t = Transaction::new(self.tick, Actor::Server, Cause::Destroy(Destroy::Burn))
                    .before(&destroyed)
                    .destroyed(&destroyed);
                self.transaction(t);
                self.w.terminal.insert(id);
                let compacted = self.rng.chance(50);
                if compacted {
                    // A restart compacts the tombstone; the ID is then only "seen before".
                    self.restart();
                    for p in 0..self.w.players.len() {
                        self.login(p);
                    }
                    for c in 0..self.w.chunks.len() {
                        self.load_chunk(c);
                    }
                }
                self.settle();
                self.tick += 1;
                let to = if (from.0 && self.w.players[from.1].online)
                    || (!from.0 && self.w.chunks[from.1].loaded)
                {
                    from
                } else {
                    self.rng.pick(&self.resident_slots(false)).unwrap()
                };
                *self.at(to) = Some(stack);
                if to.0 && self.rng.chance(50) {
                    self.turn(to.1);
                } else {
                    self.sweep();
                }
                let alerts = self.expect_alert("fault_terminal", &[AlertKind::Resurrection], id);
                assert!(
                    compacted
                        || alerts
                            .iter()
                            .any(|alert| alert.detail.contains("terminal ID")),
                    "{alerts:#?}"
                );
                self.expect_hold(id);
            }
            Ending::WatchedReload => {
                if self.config.track != Track::Valuables {
                    self.count("fault_skipped");
                    return;
                }
                let c = match self.loaded() {
                    Some(c) => c,
                    None => {
                        self.load_chunk(0);
                        0
                    }
                };
                self.save_chunk(c, true, true, true);
                self.settle();
                self.tick += 1;
                let slots = &mut self.w.chunks[c].chests[1];
                if let Some(stack) = slots
                    .iter_mut()
                    .flatten()
                    .find(|stack| stack.item == DIAMOND && stack.count < 64)
                {
                    stack.count += 1;
                } else if let Some(slot) = slots.iter().position(Option::is_none) {
                    slots[slot] = Some(Stack::leaf(DIAMOND, 3));
                } else {
                    slots[0] = Some(Stack::leaf(DIAMOND, 64));
                    slots[1] = Some(Stack::leaf(DIAMOND, 64));
                    slots[2] = Some(Stack::leaf(DIAMOND, 64));
                    slots[3] = Some(Stack::leaf(DIAMOND, 64));
                }
                self.phase = Phase::Smoke;
                self.load_chunk(c);
                let alerts = self.alerts();
                assert!(
                    alerts
                        .iter()
                        .any(|alert| matches!(alert.kind, AlertKind::CountInflation)
                            && &*alert.item == DIAMOND
                            && !alert.post_crash),
                    "a reloaded chest with more diamonds was not detected: {alerts:#?}"
                );
                self.count("fault_watched_reload");
            }
            Ending::ClosedGain => {
                let p = match self.online() {
                    Some(p) => p,
                    None => {
                        self.login(0);
                        0
                    }
                };
                let before = self.view(Kind::Snapshot, &[Part::Player(p)]);
                let item = [DIAMOND, DIRT, PEARL][self.rng.below(3)];
                let now = &mut self.w.players[p].now;
                if let Some(stack) = now
                    .inventory
                    .iter_mut()
                    .flatten()
                    .find(|stack| stack.item == item && stack.count < max_stack(item))
                {
                    stack.count += 1;
                } else if let Some(slot) = now.inventory.iter().position(Option::is_none) {
                    now.inventory[slot] = Some(Stack::leaf(item, 2));
                } else {
                    self.count("fault_skipped");
                    return;
                }
                self.click(p, &before, true);
                let alerts = self.alerts();
                assert!(
                    alerts
                        .iter()
                        .any(|alert| matches!(alert.kind, AlertKind::CountInflation)
                            && &*alert.item == item),
                    "a closed click that gained {item} was not detected: {alerts:#?}"
                );
                self.count("fault_closed_gain");
            }
            Ending::Overstack => {
                let c = match self.loaded() {
                    Some(c) => c,
                    None => {
                        self.load_chunk(0);
                        0
                    }
                };
                let item = [SWORD, PEARL, DIAMOND][self.rng.below(3)];
                if let Some(old) = self.w.chunks[c].chests[0][0].take() {
                    let mut ids = Vec::new();
                    old.ids(&mut ids);
                    self.w.soft_gone.extend(ids);
                }
                self.w.chunks[c].chests[0][0] = Some(Stack::leaf(item, max_stack(item) + 1));
                self.sweep();
                let alerts = self.alerts();
                assert!(
                    alerts
                        .iter()
                        .any(|alert| matches!(alert.kind, AlertKind::CountInflation)
                            && &*alert.item == item),
                    "{item} above its stack limit was not detected: {alerts:#?}"
                );
                self.count("fault_overstack");
            }
            _ => unreachable!("not a fault"),
        }
    }

    /// The world as its files have it: every holder falls back to its last save.
    fn roll_back(&mut self) {
        for player in &mut self.w.players {
            let mut saved = player.saved.clone().unwrap_or(Carried {
                inventory: vec![None; INVENTORY],
                cursor: None,
                ender: vec![None; ENDER],
            });
            if let Some(stack) = saved.cursor.take()
                && let Some(slot) = saved.inventory.iter().position(Option::is_none)
            {
                saved.inventory[slot] = Some(stack);
            }
            player.now = saved;
            player.online = false;
        }
        for chunk in &mut self.w.chunks {
            chunk.chests = chunk
                .saved_chests
                .clone()
                .unwrap_or_else(|| vec![vec![None; CHEST]; 2]);
            chunk.ground = chunk.saved_ground.clone().unwrap_or_default();
            chunk.loaded = false;
            chunk.dirty_blocks = false;
            chunk.dirty_ground = false;
        }
    }

    /// Copy the store as a crash leaves it, damage the copy and reopen it.
    fn crash(&mut self, ending: Ending) {
        self.note(format!("ending {ending:?}"));
        self.mark();
        let next = Scratch::new();
        copy_store(&self.scratch.storage(), &next.storage());
        let old = self.ledger.take().unwrap();
        drop(Arc::into_inner(old).expect("one owner at the crash"));
        let wal = next.storage().join("wal.log");
        let bytes = fs::read(&wal).unwrap();
        let mut expected = None;
        let at = |boundaries: &[(u64, String)], offset: u64| {
            boundaries
                .iter()
                .rev()
                .find(|(len, _)| *len <= offset)
                .unwrap_or(&boundaries[0])
                .1
                .clone()
        };
        match ending {
            Ending::Truncate => {
                let cut = self.rng.below(bytes.len() + 1);
                self.note(format!(
                    "truncate the WAL to {cut} of {} bytes",
                    bytes.len()
                ));
                fs::write(&wal, &bytes[..cut]).unwrap();
                if self.exact {
                    expected = Some(at(&self.boundaries, cut as u64));
                }
            }
            Ending::Flip => {
                let mut bytes = bytes;
                let offset = self.rng.below(bytes.len());
                bytes[offset] ^= 1 << self.rng.below(8);
                self.note(format!("flip a bit at WAL byte {offset}"));
                fs::write(&wal, bytes).unwrap();
                if self.exact {
                    expected = Some(at(&self.boundaries, offset as u64));
                }
            }
            Ending::FlipOther => {
                let mut files = vec![next.storage().join("id_state.bin")];
                files.push(next.storage().join("snapshot.bin"));
                if let Ok(history) = fs::read_dir(next.storage().join("history")) {
                    files.extend(history.map(|entry| entry.unwrap().path()));
                }
                files.retain(|file| file.metadata().is_ok_and(|meta| meta.len() > 0));
                let file = self
                    .rng
                    .pick(&(0..files.len()).collect::<Vec<_>>())
                    .unwrap();
                let mut bytes = fs::read(&files[file]).unwrap();
                if self.rng.chance(30) {
                    bytes.truncate(self.rng.below(bytes.len()));
                } else {
                    for _ in 0..1 + self.rng.below(3) {
                        let offset = self.rng.below(bytes.len());
                        bytes[offset] ^= 1 << self.rng.below(8);
                    }
                }
                self.note(format!("damage {}", files[file].display()));
                fs::write(&files[file], bytes).unwrap();
            }
            Ending::Forge => self.forge(&next),
            _ => unreachable!("not a crash"),
        }
        let config = self.config.clone();
        let world = next.world();
        let opened = catch_unwind(AssertUnwindSafe(|| Ledger::open(config, &world)));
        self.scratch = next;
        let ledger = match opened {
            Err(_) => panic!("opening a damaged store panicked"),
            Ok(Err(err)) => {
                assert!(
                    !matches!(ending, Ending::Truncate),
                    "a torn WAL tail must reopen: {err}"
                );
                self.note(format!("refused: {err}"));
                self.count("reopen_refused");
                return;
            }
            Ok(Ok(ledger)) => ledger,
        };
        self.count("reopen_recovered");
        if let Some(expected) = expected {
            let recovered = ledger.replayed(|state| digest(state, true));
            assert_eq!(
                recovered, expected,
                "the reopened store is not the state at the last whole batch"
            );
            self.count("reopen_exact_prefix");
        }
        let exact = std::mem::replace(&mut self.exact, false);
        let held: BTreeSet<u64> = ledger.with_state(|state| state.held.iter().copied().collect());
        assert!(
            matches!(ending, Ending::FlipOther | Ending::Forge)
                || held.is_subset(&self.w.ever_held),
            "a reopened store holds IDs nobody held: {held:x?}"
        );
        self.w.held = held;
        self.adopt(ledger);
        // `reserve` asserts that nothing handed out before the crash comes back.
        let old_ids = self.ids.issued;
        self.ids.mint(&self.ledger());
        self.roll_back();
        if matches!(ending, Ending::Truncate | Ending::Flip) {
            self.phase = Phase::PostCrash;
            let saved_holds = self.standing();
            assert!(
                saved_holds
                    .iter()
                    .all(|(id, held)| *held && self.w.held.contains(id)),
                "a reopened store published holds nobody made: {saved_holds:x?}"
            );
            self.settle();
            // The rest come back through the ordinary login and load steps, or never.
            for p in 0..self.w.players.len() {
                if self.rng.chance(60) {
                    self.tick += 1;
                    self.login(p);
                    self.settle();
                }
            }
            for c in 0..self.w.chunks.len() {
                if self.rng.chance(60) {
                    self.tick += 1;
                    self.load_chunk(c);
                    self.settle();
                }
            }
            for _ in 0..5 + self.rng.below(40) {
                self.step();
            }
            if self.rng.chance(50) {
                self.live_overlap(old_ids);
            } else {
                self.second_restart();
            }
        } else {
            // A store edited with valid checksums promises only that nothing panics.
            self.phase = Phase::Smoke;
            let smoke = catch_unwind(AssertUnwindSafe(|| {
                for p in 0..self.w.players.len() {
                    self.tick += 1;
                    self.login(p);
                }
                for c in 0..self.w.chunks.len() {
                    self.tick += 1;
                    self.load_chunk(c);
                }
                for _ in 0..20 {
                    self.step();
                }
                self.query();
                self.ledger().flush(Flush::Shutdown);
            }));
            assert!(smoke.is_ok(), "play on a damaged store panicked");
        }
        self.exact = exact;
    }

    /// A stack moves from a saved chest to a player, the player is saved and the server dies
    /// before the chest is written again: both saves hold the stack. What the reload shows
    /// holds nothing; once both copies were seen outside a load, the ID is held.
    fn crash_overlap(&mut self) {
        self.note("ending CrashOverlap".into());
        let p = match self.online() {
            Some(p) => p,
            None => {
                self.login(0);
                0
            }
        };
        let c = match self.loaded() {
            Some(c) => c,
            None => {
                self.load_chunk(0);
                0
            }
        };
        let (Some(slot), Some(b)) = (
            self.w.chunks[c].chests[0].iter().position(Option::is_none),
            self.inventory(p, false),
        ) else {
            self.count("fault_skipped");
            return;
        };
        self.tick += 1;
        self.ledger().flush(Flush::Save);
        let wal = self.scratch.storage().join("wal.log");
        let known = fs::metadata(&wal).unwrap().len();
        self.w.chunks[c].chests[0][slot] = Some(Stack::leaf(TOTEM, 1));
        self.w.chunks[c].dirty_blocks = true;
        self.save_chunk(c, true, false, false);
        let id = self.w.chunks[c].chests[0][slot].as_ref().unwrap().id;
        let parts = [Part::Player(p), Part::Chest(c, 0)];
        let before = self.view(Kind::Snapshot, &parts);
        self.w.players[p].now.inventory[b] = self.w.chunks[c].chests[0][slot].take();
        let after = self.view(Kind::Hygiene, &parts);
        self.tick += 1;
        let t = Transaction::new(
            self.tick,
            self.survival(p),
            Cause::Click { menu: 1, mode: 0 },
        )
        .closed(true)
        .before(&before)
        .after(&after);
        self.transaction(t);
        self.w.chunks[c].dirty_blocks = true;
        self.save_player(p, false);
        self.settle();

        self.ledger().flush(Flush::Save);
        let next = Scratch::new();
        copy_store(&self.scratch.storage(), &next.storage());
        let old = self.ledger.take().unwrap();
        drop(Arc::into_inner(old).expect("one owner at the crash"));
        // Half the time the WAL also lost every record of the stack: its ID is then below
        // the durable bound and unknown.
        let lost = self.config.checkpoint_mb != 0 && self.rng.chance(50);
        if lost {
            let wal = next.storage().join("wal.log");
            let bytes = fs::read(&wal).unwrap();
            fs::write(&wal, &bytes[..known as usize]).unwrap();
        }
        self.scratch = next;
        self.open();
        self.phase = Phase::PostCrash;
        self.roll_back();
        self.standing();
        self.tick += 1;
        self.login(p);
        self.settle();
        self.load_chunk(c);
        self.settle();
        self.tick += 1;
        self.save_player(p, false);
        let alerts = self.settle();
        assert!(
            lost || alerts.iter().any(|alert| alert.id.raw() == id
                && matches!(alert.kind, AlertKind::LocationCollision)
                && alert.post_crash),
            "the reloaded copy of {id:#x} was not reported: {alerts:#?}"
        );
        assert!(!self.published.contains(&id), "a reload alone held {id:#x}");
        self.tick += 1;
        self.save_chunk(c, true, false, false);
        self.settle();
        self.save_player(p, false);
        let alerts = self.settle();
        let confirmed = alerts.iter().any(|alert| {
            alert.id.raw() == id
                && matches!(alert.kind, AlertKind::LocationCollision)
                && !alert.post_crash
        });
        if lost {
            // Known gap: an ID with no surviving record is refused at every sight, so its
            // two copies are never compared. `ANTIDUPE_FUZZ_STRICT_RECOVERY` makes it fail.
            self.count(if confirmed {
                "crash_overlap_lost_record_confirmed"
            } else {
                "crash_overlap_lost_record_unconfirmed"
            });
            assert!(
                confirmed || std::env::var_os("ANTIDUPE_FUZZ_STRICT_RECOVERY").is_none(),
                "a live overlap of {id:#x} with a lost record was not confirmed: {alerts:#?}"
            );
            return;
        }
        assert!(
            confirmed,
            "a live overlap of {id:#x} was not confirmed: {alerts:#?}"
        );
        self.expect_hold(id);
        self.count("crash_overlap");
    }

    /// Rewrite frames or the snapshot with valid checksums, so that the decoders and the
    /// replay see well-framed nonsense.
    fn forge(&mut self, store: &Scratch) {
        let crc = |bytes: &mut Vec<u8>| {
            let sum = crc32fast::hash(bytes).to_le_bytes();
            bytes.extend_from_slice(&sum);
        };
        let mutate = |rng: &mut Rng, payload: &mut Vec<u8>| {
            for _ in 0..1 + rng.below(4) {
                match rng.below(5) {
                    0 if !payload.is_empty() => {
                        payload.truncate(rng.below(payload.len()));
                    }
                    1 => payload.extend((0..rng.below(12)).map(|_| rng.next() as u8)),
                    2 if payload.len() >= 4 => {
                        // A length or count field set to an extreme.
                        let at = rng.below(payload.len() - 3);
                        let value = [0u32, 1, u32::MAX, 0x7fff_ffff][rng.below(4)];
                        payload[at..at + 4].copy_from_slice(&value.to_le_bytes());
                    }
                    _ if !payload.is_empty() => {
                        let at = rng.below(payload.len());
                        payload[at] = rng.next() as u8;
                    }
                    _ => {}
                }
            }
        };
        let snapshot = store.storage().join("snapshot.bin");
        if snapshot.is_file() && self.rng.chance(50) {
            let bytes = fs::read(&snapshot).unwrap();
            // Keep the version and generation: the body is what the decoder walks.
            let mut head = bytes[..9].to_vec();
            let mut body = bytes[9..bytes.len() - 4].to_vec();
            mutate(&mut self.rng, &mut body);
            head.append(&mut body);
            crc(&mut head);
            fs::write(snapshot, head).unwrap();
            self.note("forge the snapshot".into());
            return;
        }
        let wal = store.storage().join("wal.log");
        let bytes = fs::read(&wal).unwrap();
        let mut frames = Vec::new();
        let mut from = 0;
        while from + 9 <= bytes.len() {
            let len = u32::from_le_bytes(bytes[from + 1..from + 5].try_into().unwrap()) as usize;
            frames.push((bytes[from], bytes[from + 5..from + 5 + len].to_vec()));
            from += len + 9;
        }
        let victim = self.rng.below(frames.len());
        if victim == 0 && self.rng.chance(50) {
            frames[0].0 = self.rng.next() as u8;
        } else {
            mutate(&mut self.rng, &mut frames[victim].1);
        }
        if self.rng.chance(20) {
            let copy = frames[self.rng.below(frames.len())].clone();
            frames.push(copy);
        }
        let mut out = Vec::new();
        for (version, payload) in frames {
            let mut frame = vec![version];
            frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            frame.extend_from_slice(&payload);
            crc(&mut frame);
            out.append(&mut frame);
        }
        fs::write(wal, out).unwrap();
        self.note(format!("forge WAL frame {victim}"));
    }

    /// A clean stop after the recovery ends the `post_crash` tagging. A stack that exists
    /// once must still raise nothing in the next process.
    fn second_restart(&mut self) {
        self.park();
        self.settle();
        self.shutdown();
        self.note("clean restart after the recovery".into());
        self.open();
        self.phase = Phase::Smoke;
        let mut single = Vec::new();
        for p in 0..self.w.players.len() {
            self.tick += 1;
            self.login(p);
            self.single_stack_alerts(&mut single);
        }
        for c in 0..self.w.chunks.len() {
            self.tick += 1;
            self.load_chunk(c);
            self.single_stack_alerts(&mut single);
        }
        self.sweep();
        self.single_stack_alerts(&mut single);
        self.count("second_restart");
        // Known gap: the next process no longer knows which IDs the crash made ambiguous.
        // `ANTIDUPE_FUZZ_STRICT_RECOVERY` makes it fail.
        for alert in &single {
            self.count(if alert.detail.contains("unknown previously observed") {
                "second_restart_single_stack_unknown_id"
            } else if alert.detail.contains("terminal ID") {
                "second_restart_single_stack_terminal_id"
            } else if alert.detail.contains("after a save without") {
                "second_restart_single_stack_stale_save"
            } else if alert.detail.contains("sealed home") {
                "second_restart_single_stack_sealed_home"
            } else if alert.detail.contains("both hold") {
                "second_restart_single_stack_both_hold"
            } else if matches!(alert.kind, AlertKind::CountInflation) {
                "second_restart_count"
            } else {
                "second_restart_single_stack_other"
            });
        }
        if !single.is_empty() {
            self.count("second_restart_with_single_stack_alert");
            assert!(
                std::env::var_os("ANTIDUPE_FUZZ_STRICT_RECOVERY").is_none(),
                "a single stack was reported after the recovery's clean restart: {single:#?}"
            );
        }
    }

    fn single_stack_alerts(&mut self, out: &mut Vec<Alert>) {
        for alert in self.alerts() {
            if alert.id.raw() == 0 || self.copies(alert.id.raw()) < 2 {
                out.push(alert);
            }
        }
    }

    /// After a crash, an ID from before it is held once both of its holders were seen in
    /// this process, and not before.
    fn live_overlap(&mut self, old_ids: u64) {
        self.tick += 1;
        let old: Vec<_> = self
            .resident_slots(true)
            .into_iter()
            .filter(|&at| {
                let (player, holder, chest, slot) = at;
                let stack = if player {
                    &self.w.players[holder].now.inventory[slot]
                } else {
                    &self.w.chunks[holder].chests[chest][slot]
                };
                stack.as_ref().is_some_and(|stack| {
                    stack.id != 0
                        && stack.id <= old_ids
                        && max_stack(stack.item) == 1
                        && !self.w.held.contains(&stack.id)
                        && self.copies(stack.id) == 1
                })
            })
            .collect();
        let Some(from) = self.rng.pick(&old) else {
            self.count("overlap_skipped");
            return;
        };
        let mut copy = self.at(from).clone().unwrap();
        copy.kids.clear();
        let id = copy.id;
        let home = if from.0 {
            LocationKey::PlayerSlot(self.uuid(from.1), from.3 as u16)
        } else {
            LocationKey::Block(
                DIM,
                chest_pos(self.w.chunks[from.1].cx, from.2),
                from.3 as u16,
            )
        };
        // Two holders need an entry at the first one that nothing else disputes.
        let settled = self.ledger().with_state(|state| {
            state.active.get(&id).is_some_and(|entry| {
                entry.home == home
                    && entry.missing_since_tick.is_none()
                    && !state.pending_collisions.contains_key(&id)
                    && state
                        .sealed_places
                        .get(&entry.place)
                        .is_none_or(|saved| !saved.sealed)
            })
        });
        let empty = self.resident_slots(false);
        let across: Vec<_> = empty
            .iter()
            .copied()
            .filter(|to| (to.0, to.1) != (from.0, from.1))
            .collect();
        let within: Vec<_> = empty
            .iter()
            .copied()
            .filter(|to| (to.0, to.1, to.2) == (from.0, from.1, from.2))
            .collect();
        let (to, what) = match (self.rng.pick(&across), self.rng.pick(&within)) {
            (Some(to), _) if settled && self.rng.chance(60) => (to, "overlap_two_holders"),
            (_, Some(to)) => (to, "overlap_one_view"),
            _ => {
                self.count("overlap_skipped");
                return;
            }
        };
        self.note(format!("live overlap of {id:#x}: {what}"));
        *self.at(to) = Some(copy);
        self.phase = Phase::Smoke;
        self.sweep();
        let alerts = self.alerts();
        assert!(
            alerts.iter().any(|alert| alert.id.raw() == id
                && matches!(alert.kind, AlertKind::LocationCollision)
                && !alert.post_crash),
            "{what}: a live overlap of {id:#x} was not confirmed: {alerts:#?}"
        );
        self.expect_hold(id);
        self.count(what);
    }

    fn episode(&mut self, budget: u64) {
        self.config.mode = if self.rng.chance(50) {
            Mode::Quarantine
        } else {
            Mode::Alert
        };
        self.config.track = [Track::Unstackable, Track::Valuables, Track::All][self.rng.below(3)];
        let ending = ENDINGS[self.rng.below(ENDINGS.len())];
        // A zero threshold rotates the WAL at every save: the snapshot path, at a cost.
        if self.rng.chance(6) {
            self.config.checkpoint_mb = 0;
            self.exact = false;
            self.count("episode_rotating");
        }
        self.open();
        let length = if self.exact {
            20 + self.rng.below(260)
        } else {
            10 + self.rng.below(50)
        } as u64;
        let end = self.steps + length.min(budget.max(1));
        while self.steps < end {
            if self.rng.chance(1) {
                self.restart();
                self.count("clean_restart");
            }
            self.step();
        }
        self.steps += 1;
        match ending {
            Ending::Clean => {
                self.restart();
                for p in 0..self.w.players.len() {
                    self.tick += 1;
                    self.login(p);
                    self.settle();
                }
                for c in 0..self.w.chunks.len() {
                    self.tick += 1;
                    self.load_chunk(c);
                    self.settle();
                }
                self.sweep();
                self.settle();
                self.count("ending_clean");
            }
            Ending::CrashOverlap => self.crash_overlap(),
            Ending::Truncate | Ending::Flip | Ending::FlipOther | Ending::Forge => {
                self.crash(ending);
                self.count(match ending {
                    Ending::Truncate => "ending_truncate",
                    Ending::Flip => "ending_flip",
                    Ending::FlipOther => "ending_flip_other",
                    _ => "ending_forge",
                });
            }
            fault => self.fault(fault),
        }
        if let Some(ledger) = self.ledger.take() {
            drop(Arc::into_inner(ledger).expect("one owner at the end"));
        }
    }
}

fn show(held: &[Held]) -> String {
    let mut out = String::from("[");
    for stack in held {
        let item = stack.item.rsplit(':').next().unwrap();
        write!(
            out,
            "{:#x}:{item}x{}@{:?}{} ",
            stack.id.raw(),
            stack.count,
            LocationKey::from_location(stack.at).unwrap(),
            match stack.origin {
                Origin::Fresh => " fresh".to_owned(),
                Origin::CopyOf(parent) => format!(" copy of {:#x}", parent.raw()),
                _ => String::new(),
            }
        )
        .unwrap();
    }
    out + "]"
}

fn env(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

fn run(seed: u64, steps: u64) -> BTreeMap<&'static str, u64> {
    let mut seeds = Rng(seed);
    let mut stats = BTreeMap::new();
    let mut done = 0;
    while done < steps {
        let mut harness = Harness::new(seeds.next());
        harness.stats = stats;
        harness.steps = done;
        harness.episode(steps - done);
        done = harness.steps;
        stats = std::mem::take(&mut harness.stats);
    }
    stats
}

#[test]
fn fuzz_ledger_state_machine_finds_no_false_alert_and_every_fault() {
    if let Some(episode) = env("ANTIDUPE_FUZZ_EPISODE") {
        Harness::new(episode).episode(u64::MAX);
        return;
    }
    let steps = env("ANTIDUPE_FUZZ_STEPS").unwrap_or(3_000);
    let first = env("ANTIDUPE_FUZZ_SEED").unwrap_or(1);
    let seeds = 4;
    let mut total = BTreeMap::<&'static str, u64>::new();
    for seed in first..first + seeds {
        for (name, count) in run(seed, steps / seeds) {
            *total.entry(name).or_default() += count;
        }
    }
    println!(
        "ANTIDUPE_LEDGER_FUZZ seeds={first}..{} steps={steps} {total:?}",
        first + seeds
    );
    if steps >= 50_000 {
        for name in [
            "give",
            "spawn",
            "shuffle",
            "split",
            "merge",
            "chest",
            "nest",
            "unnest",
            "drop",
            "pickup",
            "consume",
            "despawn",
            "turn",
            "escrow_take",
            "escrow_give",
            "autosave_player",
            "logout",
            "login",
            "autosave_chunk",
            "unload_chunk",
            "load_chunk",
            "hold",
            "release",
            "query",
            "clean_restart",
            "episode_rotating",
            "ending_clean",
            "fault_duplicate_across_holders",
            "fault_duplicate_in_one_view",
            "fault_copy_in_a_turn",
            "fault_stale_save",
            "fault_stale_save_sold",
            "fault_terminal",
            "fault_watched_reload",
            "post_crash_tagged_alert",
            "second_restart",
            "fault_closed_gain",
            "fault_overstack",
            "ending_truncate",
            "ending_flip",
            "ending_flip_other",
            "ending_forge",
            "reopen_recovered",
            "reopen_refused",
            "reopen_exact_prefix",
            "overlap_one_view",
            "overlap_two_holders",
            "crash_overlap",
        ] {
            assert!(
                total.get(name).is_some_and(|&count| count > 0),
                "{name} never ran"
            );
        }
    }
}
