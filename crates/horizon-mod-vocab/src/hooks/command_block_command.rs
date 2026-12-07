//! The `command_block_command` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0711

pub trait Hooks {
    /// A command block or a command block minecart is about to run its command (Bukkit's
    /// `ServerCommandEvent` for a block's sender, NeoForge's `CommandEvent`), without the leading
    /// slash, before the command is read. `level` is the level's dimension id and `pos` the
    /// block's position, or the cart's block position. Set `canceled` to run nothing: the block
    /// counts no success. Lines pushed to `replies` become the block's last output, stamped with
    /// the time as a command's own output is, whether or not it was cancelled; so a mod that
    /// runs the line itself (a world editor's `//set` run from a block, in the block's level and
    /// at its position) answers the block the way a command would. Only a block that is set to
    /// run (the `command_blocks_work` rule on, the command not empty) asks. Not heard for a
    /// command a mod runs itself, nor for the console (`console_command`). Server-side.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        neoforge = "CommandEvent",
        paper = "ServerCommandEvent",
        cancellable = true
    )]
    fn command_block_command();
}
