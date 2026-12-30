use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// Completions for the command `input`, its word from byte `start` up to
    /// the cursor at byte `cursor`, beside `offered`: push them to
    /// `completions`. Asked each time a command's list is complete.
    /// Client-side.
    pub(in crate::game) fn native_command_suggestions(
        &self,
        input: &str,
        start: usize,
        cursor: usize,
        offered: &[Suggestion],
        completions: &mut Vec<Suggestion>,
    ) {
        self.fire_command_suggestions(input, start, cursor, offered, completions);
    }
}
