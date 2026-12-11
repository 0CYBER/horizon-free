use super::*;

impl Game<'_> {
    /// `structure_block_size_limit`: vanilla structure block size/offset limit
    /// (48), overridable via `replace` listeners.
    pub(in crate::game) fn native_structure_block_size_limit(
        &mut self,
        default_limit: i32,
        limit: &mut Option<i32>,
    ) {
        self.fire_structure_block_size_limit(default_limit, limit);
    }
}
