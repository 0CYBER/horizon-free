use super::*;

impl Game<'_> {
    /// A command block or a command block minecart in `level` at `pos` is about to run `line`,
    /// without its slash. Set `canceled` to run nothing; `replies` become the block's last
    /// output. Server-side.
    pub(in crate::game) fn native_command_block_command(
        &mut self,
        level: &str,
        pos: [i32; 3],
        line: &str,
        canceled: &mut bool,
        replies: &mut Vec<Text>,
    ) {
        self.fire_command_block_command(level, pos, line, canceled, replies);
    }

    /// What the mods make of `command` about to run in a command block or cart at `pos`: whether
    /// to run it, and the lines they answer. Runs nothing and answers nothing while no mod listens.
    pub(in crate::game) fn command_block_command_answer(
        &mut self,
        pos: [i32; 3],
        command: &str,
    ) -> (bool, Vec<Text>) {
        if !mod_api::__private::listened(mod_api::HookId::CommandBlockCommand) {
            return (true, Vec::new());
        }
        let level = self.dim.id().to_owned();
        let line = command.strip_prefix('/').unwrap_or(command);
        let (mut canceled, mut replies) = (false, Vec::new());
        self.native_command_block_command(&level, pos, line, &mut canceled, &mut replies);
        (!canceled, replies)
    }
}
