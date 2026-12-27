//! Portable item provenance vocabulary and the opt-in disk codec scope.
use std::cell::Cell;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, OnceLock};

pub const BLOCK_SELF_SLOT: u16 = u16::MAX;

pub const STACK_ID_NBT_KEY: &str = "horizon:stack_id";

/// An instance number and sequence attached to a stack. Stack value equality
/// and hashing ignore this metadata. Use `same_id` or `raw` for identity keys.
#[derive(Clone, Copy, Default)]
#[repr(transparent)]
pub struct StackId(u64);

impl StackId {
    const SEQ_BITS: u32 = 52;
    const SEQ_MASK: u64 = (1 << Self::SEQ_BITS) - 1;

    /// Sentinel for a stack without a provenance identity.
    pub const NONE: Self = Self(0);

    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Packs the low 12 bits of `instance` and the low 52 bits of `seq`.
    pub const fn new(instance: u16, seq: u64) -> Self {
        Self(((instance as u64) << Self::SEQ_BITS) | (seq & Self::SEQ_MASK))
    }

    pub const fn raw(self) -> u64 {
        self.0
    }

    pub const fn is_tracked(self) -> bool {
        self.0 != 0
    }

    pub const fn instance(self) -> u16 {
        (self.0 >> Self::SEQ_BITS) as u16
    }

    pub const fn seq(self) -> u64 {
        self.0 & Self::SEQ_MASK
    }

    pub const fn same_id(self, other: Self) -> bool {
        self.0 == other.0
    }
}

impl PartialEq for StackId {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for StackId {}
impl Hash for StackId {
    fn hash<H: Hasher>(&self, _: &mut H) {}
}
impl fmt::Debug for StackId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_tracked() {
            write!(f, "StackId({:#018x})", self.0)
        } else {
            f.write_str("StackId(0)")
        }
    }
}

thread_local! {
    static DISK_CODEC_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Enable provenance metadata for item codecs called synchronously in `f`.
/// Nested scopes and unwinding restore the caller's previous state.
pub fn with_disk_codec<R>(f: impl FnOnce() -> R) -> R {
    struct RestoreDepth<'a>(&'a Cell<u32>, u32);

    impl Drop for RestoreDepth<'_> {
        fn drop(&mut self) {
            self.0.set(self.1);
        }
    }

    DISK_CODEC_DEPTH.with(|depth| {
        let previous = depth.get();
        depth.set(previous + 1);
        let _restore = RestoreDepth(depth, previous);
        f()
    })
}

pub fn in_disk_codec() -> bool {
    DISK_CODEC_DEPTH.get() != 0
}

#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Location {
    PlayerSlot { player: u128, slot: u16 },
    EnderChest { player: u128, slot: u16 },
    Block { dim: u32, pos: [i32; 3], slot: u16 },
    Entity { uuid: u128, slot: u16 },
    Nested { within: StackId, index: u16 },
}

impl Location {
    pub fn same_slot(self, other: Self) -> bool {
        match (self, other) {
            (Self::PlayerSlot { player: a, slot: x }, Self::PlayerSlot { player: b, slot: y })
            | (Self::EnderChest { player: a, slot: x }, Self::EnderChest { player: b, slot: y })
            | (Self::Entity { uuid: a, slot: x }, Self::Entity { uuid: b, slot: y }) => {
                (a, x) == (b, y)
            }
            (
                Self::Block {
                    dim: a,
                    pos: p,
                    slot: x,
                },
                Self::Block {
                    dim: b,
                    pos: q,
                    slot: y,
                },
            ) => (a, p, x) == (b, q, y),
            (
                Self::Nested {
                    within: a,
                    index: x,
                },
                Self::Nested {
                    within: b,
                    index: y,
                },
            ) => a.same_id(b) && x == y,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Place {
    Player(u128),
    Chunk { dim: u32, cx: i32, cz: i32 },
    EntityChunk { dim: u32, cx: i32, cz: i32 },
    Mod(&'static str),
}

#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Pass {
    Load,
    Save,
    Unload,
}

#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Actor {
    Player { uuid: u128, creative: bool, op: u8 },
    Server,
    Command { by: Option<u128> },
    Mod,
}

#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Cause {
    Click { menu: i32, mode: u8 },
    CreativeSlot,
    Pickup,
    Drop,
    Command,
    ModWrite,
    Destroy(Destroy),
    Place,
    Tick,
}

#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Destroy {
    Despawn,
    Burn,
    Void,
    Damage,
    Explosion,
    Used,
    Broke,
    Command,
}

#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Origin {
    Kept,
    Fresh,
    CopyOf(StackId),
}

#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum MintSource {
    Unattributed,
    Adopted,
    Creative,
    Command,
    Menu(i32),
    BlockBreak,
    Craft,
    Smelt,
    MobDrop,
    LootChest,
    Trade,
    Fishing,
    Copy,
    Mod,
}

#[derive(Clone, Debug)]
pub struct Held {
    pub at: Location,
    pub id: StackId,
    pub item: Arc<str>,
    pub count: u32,
    pub max: u32,
    pub origin: Origin,
}

#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Transaction<'a> {
    pub tick: u64,
    pub actor: Actor,
    pub cause: Cause,
    pub closed: bool,
    pub player_view: Option<u128>,
    pub before: &'a [Held],
    pub after: &'a [Held],
    pub destroyed: &'a [Held],
    pub mint: MintSource,
}

impl<'a> Transaction<'a> {
    pub fn new(tick: u64, actor: Actor, cause: Cause) -> Self {
        Self {
            tick,
            actor,
            cause,
            closed: false,
            player_view: None,
            before: &[],
            after: &[],
            destroyed: &[],
            mint: MintSource::Unattributed,
        }
    }
    pub fn closed(mut self, closed: bool) -> Self {
        self.closed = closed;
        self
    }

    /// The player whose complete inventory this view covers.
    pub fn player_view(mut self, player: u128) -> Self {
        self.player_view = Some(player);
        self
    }

    pub fn before(mut self, before: &'a [Held]) -> Self {
        self.before = before;
        self
    }

    pub fn after(mut self, after: &'a [Held]) -> Self {
        self.after = after;
        self
    }

    pub fn destroyed(mut self, destroyed: &'a [Held]) -> Self {
        self.destroyed = destroyed;
        self
    }

    pub fn mint(mut self, mint: MintSource) -> Self {
        self.mint = mint;
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Census<'a> {
    pub tick: u64,
    pub pass: Pass,
    pub place: Place,
    pub held: &'a [Held],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Policy {
    pub track_stackables: bool,
    pub tracked: Arc<[Arc<str>]>,
    pub watched: Arc<[Arc<str>]>,
    pub quarantine: bool,
    pub mint_items: Arc<[Arc<str>]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum Verdict {
    Allow,
    Flag,
    Deny,
}

#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Flush {
    Periodic,
    Save,
    Shutdown,
}

#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum AlertKind {
    Resurrection,
    LocationCollision,
    CountInflation,
    StorageDegraded,
    Velocity,
}

#[derive(Clone, Debug)]
pub struct Alert {
    pub kind: AlertKind,
    pub tick: u64,
    pub id: StackId,
    pub item: Arc<str>,
    pub actor: Option<Actor>,
    pub detail: String,
    pub post_crash: bool,
}

#[derive(Clone, Debug)]
pub struct Minted {
    pub tick: u64,
    pub id: StackId,
    pub item: Arc<str>,
    pub count: u32,
    pub source: MintSource,
    pub actor: Actor,
    pub at: Location,
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Query {
    Status,
    Trace(StackId),
    Alerts { limit: usize },
    Quarantine(StackId),
    Release(StackId),
}

#[derive(Clone, Debug)]
pub struct Report {
    pub lines: Vec<String>,
    pub done: bool,
}

pub trait Sink: Send + Sync {
    fn policy(&self) -> Policy;
    fn reserve(&self, count: u32) -> Range<u64>;
    fn transaction(&self, t: &Transaction<'_>) -> Verdict;
    fn census(&self, c: &Census<'_>);
    /// A destination census after admitting the named player's saved RootVehicle.
    /// Imported stacks come from that file's vehicle tree, before join hooks.
    fn census_vehicle_restore(&self, c: &Census<'_>, _player: u128, _imported: &[Held]) {
        self.census(c);
    }
    fn alerts(&self, out: &mut Vec<Alert>);
    fn alert_level(&self) -> u8 {
        2
    }
    fn minted(&self, _m: &Minted) {}
    fn query(&self, _ticket: u64, _q: &Query) -> Report {
        Report {
            lines: Vec::new(),
            done: true,
        }
    }
    /// Run an operator query with the server tick and its authenticated requester.
    fn query_as(&self, ticket: u64, query: &Query, _tick: u64, _actor: Actor) -> Report {
        self.query(ticket, query)
    }

    /// Whether the ledger has `id` live with `at` as its home. A sink that keeps no homes says
    /// no.
    fn live_at(&self, _id: StackId, _at: Location) -> bool {
        false
    }

    fn reports(&self, _out: &mut Vec<(u64, Report)>) {}
    /// Drain changes to the held-ID set. The first call supplies saved holds.
    fn standing(&self, _out: &mut Vec<(StackId, bool)>) {}
    fn flush(&self, why: Flush);

    /// How long the last provenance checkpoint took to write on disk, if measured.
    fn last_checkpoint_write(&self) -> Option<std::time::Duration> {
        None
    }
}

#[non_exhaustive]
pub enum Loaded {
    Disabled,
    MissingLoader,
    Active(Arc<dyn Sink>),
    Error(String),
}

pub type Loader = fn(server_toml: &str, world_dir: &Path) -> Loaded;

static LOADER: OnceLock<Loader> = OnceLock::new();
/// Starts reading what [`Loader`] will need, ahead of it.
pub type Preloader = fn(server_toml: &str, world_dir: &Path);
static PRELOADER: OnceLock<Preloader> = OnceLock::new();

pub fn register_preloader(preloader: Preloader) -> bool {
    PRELOADER.set(preloader).is_ok()
}

/// Lets a loader that asked for it read ahead for a later [`load`] of the same world. Writes
/// nothing and reports nothing: [`load`] stays the one that opens, and fails.
pub fn preload(server_toml: &str, world_dir: &Path) {
    if let Some(preloader) = PRELOADER.get() {
        preloader(server_toml, world_dir);
    }
}

pub fn register_loader(loader: Loader) -> bool {
    LOADER.set(loader).is_ok()
}

pub fn has_loader() -> bool {
    LOADER.get().is_some()
}

pub fn load(server_toml: &str, world_dir: &Path) -> Loaded {
    LOADER.get().map_or(Loaded::MissingLoader, |loader| {
        loader(server_toml, world_dir)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::DefaultHasher;
    use std::panic::catch_unwind;

    #[test]
    fn stack_id_packs_identity_without_changing_value_equality_or_hash() {
        let id = StackId::new(0xabc, 0xd_1234_5678_9abc);
        assert_eq!(id.raw(), 0xabcd_1234_5678_9abc);
        assert_eq!(id.instance(), 0xabc);
        assert_eq!(id.seq(), 0xd_1234_5678_9abc);
        assert!(id.same_id(StackId::from_raw(0xabcd_1234_5678_9abc)));
        assert!(!id.same_id(StackId::NONE));
        assert!(id.is_tracked());
        assert!(!StackId::default().is_tracked());
        assert_eq!(id, StackId::NONE);
        let mut hasher = DefaultHasher::new();
        let before = hasher.finish();
        id.hash(&mut hasher);
        assert_eq!(hasher.finish(), before);
    }

    #[test]
    fn disk_codec_is_thread_local_and_restores_each_scope_on_unwind() {
        assert!(!in_disk_codec());
        with_disk_codec(|| {
            assert!(in_disk_codec());
            assert!(!std::thread::spawn(in_disk_codec).join().unwrap());
            assert!(with_disk_codec(in_disk_codec));
            assert!(catch_unwind(|| with_disk_codec(|| panic!("inner scope"))).is_err());
            assert!(in_disk_codec());
        });
        assert!(!in_disk_codec());
        assert!(catch_unwind(|| with_disk_codec(|| panic!("outer scope"))).is_err());
        assert!(!in_disk_codec());
    }
}
