//! Named ticket controllers (NeoForge's `TicketController` and `RegisterTicketControllersEvent`): a
//! mod registers each controller once at startup, from [`Hooks::register`](crate::Hooks::register),
//! and holds the [`TicketController`] it gets back to hold chunks with.

/// How a [`TicketController`]'s forced chunks propagate loading and ticking levels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
// exhaustive: bounded to footprints that fit within Streaming's FORCED_FULL_RING (radius 2)
pub enum TicketFootprint {
    /// Vanilla `/forceload` (`FORCED` ticket, level 31 on the chunk):
    /// 1×1 `ENTITY_TICKING`, 3×3 `BLOCK_TICKING`, 5×5 `FULL`.
    #[default]
    Vanilla,
    /// Compact 1×1 loader on each forced chunk:
    /// 1×1 (`±0`) `ENTITY_TICKING` and 3×3 (`±1`) `FULL` (loaded only),
    /// skipping the `BLOCK_TICKING` ring.
    Compact1x1,
    /// Compact 3×3 loader centered on each forced chunk:
    /// 3×3 (`±1`) `ENTITY_TICKING` and 5×5 (`±2`) `FULL` (loaded only),
    /// skipping the 5×5 `BLOCK_TICKING` ring.
    Compact3x3,
}

/// What the game knows about a registered controller.
pub(crate) struct ControllerInfo {
    /// The namespaced id, `mymod:quarry`, which the tickets are saved under.
    pub(crate) id: Box<str>,
    /// The `[mod] id` that registered it, the only mod that may use it.
    pub(crate) mod_id: &'static str,
    /// Whether it validates its saved tickets (NeoForge's `LoadingValidationCallback`).
    pub(crate) validates: bool,
    /// Loading and ticking footprint for this controller's forced chunks.
    pub(crate) footprint: TicketFootprint,
}

/// A ticket controller a mod registered with
/// [`Registrar::register_ticket_controller`](crate::TicketsRegistrar::register_ticket_controller): the
/// handle `chunk.set_mod_forced` and `level.mod_forced_chunks` take. Only the registrar makes
/// one, resolved once there, and it is `Copy`: keep it from `register`, for example in a
/// `OnceLock`. Another mod's controller does not work.
// no wire: host decoding requires membership in the installed ticket-controller table; a wasm guest carries the host-issued opaque slot and its registered id without consulting guest tables.
#[derive(Clone, Copy, Debug)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct TicketController {
    /// Its place in the installed controller table.
    pub(crate) slot: u32,
    /// The registered id carried with the handle, empty when the table is the
    /// source (a native handle made before installation) or registration was refused.
    pub(crate) registered_id: &'static str,
}

// Identity is the slot alone: a handle that carries its id and one that reads
// it from the installed table are the same controller.
impl PartialEq for TicketController {
    fn eq(&self, other: &Self) -> bool {
        self.slot == other.slot
    }
}
impl Eq for TicketController {}
impl std::hash::Hash for TicketController {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.slot.hash(state);
    }
}

impl TicketController {
    /// The controller's namespaced id (`mymod:quarry`), as its tickets are saved under it; empty
    /// for a registration that was refused.
    pub fn id(self) -> &'static str {
        if !self.registered_id.is_empty() {
            return self.registered_id;
        }
        self.info().map_or("", |info| &info.id)
    }
    /// The controller in slot `slot` of the installed table. For the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn from_slot(slot: u32) -> Option<Self> {
        controllers().get(slot as usize).map(|info| Self {
            slot,
            registered_id: &info.id,
        })
    }
    /// The installed controller with this id. For the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn from_id(id: &str) -> Option<Self> {
        let slot = controllers().iter().position(|info| &*info.id == id)?;
        Some(Self {
            slot: slot as u32,
            registered_id: &controllers()[slot].id,
        })
    }
    /// Its slot in the installed table. For the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn slot(self) -> u32 {
        self.slot
    }
    /// The `[mod] id` that owns it. For the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn owner(self) -> Option<&'static str> {
        self.info().map(|info| info.mod_id)
    }
    /// Whether it validates its saved tickets. For the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn validates(self) -> bool {
        self.info().is_some_and(|info| info.validates)
    }
    /// Loading and ticking footprint for this controller's forced chunks. For the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn footprint(self) -> TicketFootprint {
        self.info()
            .map_or(TicketFootprint::Vanilla, |info| info.footprint)
    }
    fn info(self) -> Option<&'static ControllerInfo> {
        controllers().get(self.slot as usize)
    }
}

#[cfg(any(test, feature = "testing"))]
thread_local! {
    /// The controllers a test's mods registered (`testing::with_dispatch`), in place of the
    /// process-wide table.
    pub(crate) static TEST_CONTROLLERS: std::cell::Cell<Option<&'static [ControllerInfo]>> =
        const { std::cell::Cell::new(None) };
}

fn controllers() -> &'static [ControllerInfo] {
    #[cfg(any(test, feature = "testing"))]
    if let Some(table) = TEST_CONTROLLERS.get() {
        return table;
    }
    crate::parts::installed_controllers()
}
