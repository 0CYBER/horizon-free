//! The `replace_vanilla_commands` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The vanilla root commands a dedicated server's mod takes over: push the root names
    /// (`ban`, `kick`, `pardon`...; no slash). Asked with `register_commands`, on a dedicated
    /// server only. The vanilla command is then gone from that server, its aliases too (`tp`
    /// with `teleport`): your `register_commands` and `register_node_commands` usages of the root
    /// go in every player's tree instead, the parsed command reaches `run_mod_command` (yours
    /// only), and so does the same line typed at the console or RCON, or run through
    /// `run_command`. Other mods' usages of a root you took are left out. A root none of your
    /// usages made it into the tree for (none registered, or all refused) stays vanilla's, and
    /// the server logs an error naming your mod. A LAN host and single player keep vanilla's.
    /// When two mods push the same root, `command-override.<root>=<mod id>` in
    /// `server.properties` names the one that gets it; without that line the server refuses to
    /// start, naming both. A line naming another mod than the only one that pushes the root
    /// keeps vanilla's, logged. A root vanilla doesn't have is ignored: register it as any
    /// command.
    #[hook(
        side = "server",
        contract = "collect",
        out = "roots",
        answered_by = "mod",
        neoforge = "none (a NeoForge mod removes the root from the dispatcher in RegisterCommandsEvent and registers its own)",
        paper = "none (a plugin's command of the same name wins on Paper)"
    )]
    fn replace_vanilla_commands();
}
