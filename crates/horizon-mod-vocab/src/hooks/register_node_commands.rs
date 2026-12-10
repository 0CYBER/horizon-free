//! The `register_node_commands` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The server commands whose permission is a Boolean permission node: push
    /// `Command::op(usage, level).with_node(&node)`, where `level` is what a source with no player
    /// behind it must have (`Command::new` is level 0). Asked in the same places and as often as
    /// `register_commands`, which keeps its API 0.2 payload and takes no node; a mod built for
    /// 0.2 that registers commands loads as before. Both kinds of usage share one command tree and
    /// its rules (words, argument kinds, vanilla names left out).
    ///
    /// The selected permission handler's answer for the node decides which players see and run
    /// the usage, and a handler error refuses the run: the usage's level is not asked of a
    /// player. The built-in handler answers from the node's default (`Level` against the
    /// player's operator level, `Nobody` for no one); a mod's handler (`permission-handler` in
    /// server.properties) answers as it decides. A source with no player behind it (a command
    /// block, a function no player runs, the console) runs the usage at its level, whatever the
    /// handler would answer. A node that is not Boolean refuses the usage.
    ///
    /// A raw listener (`registered_player_command`) sees no line under a root where a node
    /// refuses the player a gated path, unless the line is a complete usage the player may run;
    /// it has to treat such a line as the usage the dispatcher parses. A player refused nothing
    /// under the root keeps the raw route for every line. Side: server.
    #[hook(
        side = "server",
        contract = "collect",
        out = "commands",
        collect_validator = "crate::command::owners::own_usages"
    )]
    fn register_node_commands();
}
