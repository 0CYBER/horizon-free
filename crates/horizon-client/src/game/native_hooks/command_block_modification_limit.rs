use super::*;

impl Game<'_> {
    /// `command_block_modification_limit`: vanilla `MAX_BLOCK_MODIFICATIONS`
    /// game rule value, overridable via `replace` listeners.
    pub(in crate::game) fn native_command_block_modification_limit(
        &mut self,
        default_limit: i32,
        limit: &mut Option<i32>,
    ) {
        self.fire_command_block_modification_limit(default_limit, limit);
    }
}
