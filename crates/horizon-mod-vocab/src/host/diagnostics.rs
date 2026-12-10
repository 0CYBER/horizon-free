//! Host method declarations; access defaults and game forwarders are generated.
#![allow(unused_variables)]
use crate::*;
/// The host's methods both sides share of the `diagnostics` area, implemented by the game and reached through [`Host`].
#[horizon_mod_api_macros::host_area]
pub trait DiagnosticsHost {
    /// Side: both.
    /// How many block states the game's block table holds: ids run from 0 to one less, so a
    /// section's global palette needs `ceil(log2(n))` bits per entry. 0 before the tables are
    /// loaded.
    #[access(WorldOnly)]
    fn block_state_registry_size(&self) -> u32;
    /// Side: both.
    /// How many biomes the world has, its data packs' included: the length of the biome table
    /// a chunk's biome palette indexes. 0 before the game's tables are loaded.
    #[access(WorldOnly)]
    fn biome_registry_size(&self) -> u32;
}
/// The server host's methods of the `diagnostics` area, implemented by the game and reached through [`ServerHost`].
#[horizon_mod_api_macros::host_area]
pub trait DiagnosticsServerHost {
    /// Side: server.
    /// Starts a timed profiler session, as `/spark profiler` does: from the next tick on, for
    /// `scope.duration_ticks` server ticks, the engine records what each mod hook, each named
    /// step of the tick, each mob type and each block entity type took (and each chunk's block
    /// entities at `ProfileLevel::Chunks`), then ends the session by itself. The recording is
    /// cheap: one clock read pair per timed call, nothing while no session runs. One session
    /// runs at a time; a finished session's report stays readable until the next one starts.
    /// Refuses with `ProfileRefusal::NotServer` (a client, no world), `Running`,
    /// `ModProfilerBusy` (the `/modprofile` command or an event trace holds the mod timings)
    /// or `BadDuration` (0 or above 72000 ticks).
    #[access(WorldOnly)]
    fn profiler_start(&mut self, scope: ProfileScope) -> Result<ProfileHandle, ProfileRefusal>;
    /// Side: server.
    /// What the session has measured so far, or all of it once it ended. None for a handle that
    /// is not the last session's and on a client.
    #[access(WorldOnly)]
    fn profiler_report(&self, handle: ProfileHandle) -> Option<ProfileReport>;
    /// Side: server.
    /// Ends the session now; its report stays readable. False for a handle that is not the
    /// running session, and on a client.
    #[access(WorldOnly)]
    fn profiler_stop(&mut self, handle: ProfileHandle) -> bool;
    /// Side: server.
    /// Starts recording, for each mod listener that runs in `player`'s turns (the hooks of what
    /// that player does; every listener for None), the hook, the mod and the nanoseconds, up to
    /// `limit` entries (at most 4096); entries past the limit are dropped. Replaces an earlier
    /// trace. The mod timings run only for as long as the trace does. Refuses with
    /// `EventTraceRefusal::NotServer`, `ModProfilerBusy` (a profiler session or `/modprofile`
    /// holds them) or `NoLimit`.
    #[access(WorldOnly)]
    fn event_trace_start(
        &mut self,
        player: Option<u128>,
        limit: u32,
    ) -> Result<(), EventTraceRefusal>;
    /// Side: server.
    /// The entries recorded since the last call, in the order the listeners ran; clears them.
    /// Empty while no trace runs.
    #[access(WorldOnly)]
    fn event_trace_take(&mut self) -> Vec<EventTraceEntry>;
    /// Side: server.
    /// Ends the trace and drops what it held. False when none ran, and on a client.
    #[access(WorldOnly)]
    fn event_trace_stop(&mut self) -> bool;
}
