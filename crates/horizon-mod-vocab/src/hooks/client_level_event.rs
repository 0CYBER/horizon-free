//! The `client_level_event` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// `LevelEventHandler.levelEvent`: a level event is about to be played by this client at block
    /// `pos`. `event` is vanilla's numeric `LevelEvent` id (2001 block destroyed with `data` the
    /// state id, 2002 splash and 2007 instant-effect splash potions, 2004 spawner effects, 1500 composter
    /// fill, 1501 lava fizz, 2006 dragon breath, 2009 sponge steam, 1505 bone meal growth) and
    /// `data` the event's data. Heard before the game plays its own sound and particles for the
    /// event, which still happen: the hook is a listener, to add effects of a mod's own beside them.
    /// Once for each event this client plays, in single player (the integrated server sends it
    /// like any server) and on a remote server alike, and only while a mod listens. Global
    /// events (`globalLevelEvent`, such as the end portal opening) and block events (a chest lid's
    /// open count) are not covered. Client-side. Diverges from upstream: new hook (NeoForge has no
    /// event for it; Java mods mix into `LevelEventHandler.levelEvent`).
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "none (vanilla LevelEventHandler.levelEvent; Java mods mix into it)"
    )]
    fn client_level_event(event: i32, pos: BlockPos, data: i32);
}
