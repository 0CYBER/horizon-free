//! The service fakes: the commands a mod runs and the messages it sends.
use crate::{CommandResult, Commands, Messages, Text};
use std::cell::RefCell;
use std::collections::HashSet;

// no wire: in-process testing harness state, not a mod boundary payload.
/// The server's command service: the commands run, in order, of which those listed as known
/// succeed, and the feedback given.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct FakeCommands {
    known: HashSet<String>,
    /// Each command line run, in order.
    pub ran: Vec<String>,
    /// Each feedback line given, in order.
    pub feedback: Vec<Text>,
    /// Whether each feedback line was sent with admin broadcast, parallel to `feedback`.
    pub feedback_broadcast: Vec<bool>,
    /// Each failure line given, in order.
    pub failure: Vec<Text>,
}

impl FakeCommands {
    /// Makes command line `line` succeed when run.
    pub fn known(&mut self, line: &str) -> &mut Self {
        self.known.insert(line.to_owned());
        self
    }
}

impl Commands for FakeCommands {
    fn run_command(&mut self, line: &str) -> bool {
        self.ran.push(line.to_owned());
        self.known.contains(line)
    }
    fn run_command_with_output(&mut self, line: &str) -> CommandResult {
        CommandResult::new(self.run_command(line), Vec::new())
    }
    fn run_console_command(&mut self, line: &str) -> CommandResult {
        self.run_command_with_output(line)
    }
    fn feedback(&mut self, line: Text) -> Result<(), crate::text::TextFormError> {
        line.validate_depth()?;
        self.feedback.push(line);
        self.feedback_broadcast.push(false);
        Ok(())
    }
    fn feedback_broadcast(&mut self, line: Text) -> Result<(), crate::text::TextFormError> {
        line.validate_depth()?;
        self.feedback.push(line);
        self.feedback_broadcast.push(true);
        Ok(())
    }
    fn failure(&mut self, line: Text) -> Result<(), crate::text::TextFormError> {
        line.validate_depth()?;
        self.failure.push(line);
        Ok(())
    }
}

// no wire: in-process testing harness state, not a mod boundary payload.
/// The server's message service: the lines broadcast, in order, and the texts `text_allowed`
/// blocks.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct FakeMessages {
    blocked: HashSet<String>,
    broadcast: RefCell<Vec<Text>>,
}

impl FakeMessages {
    /// Makes `text_allowed` answer false for `text`.
    pub fn blocked(&mut self, text: &str) -> &mut Self {
        self.blocked.insert(text.to_owned());
        self
    }
    /// Each line broadcast, in order.
    pub fn broadcast_lines(&self) -> Vec<Text> {
        self.broadcast.borrow().clone()
    }
}

impl Messages for FakeMessages {
    fn broadcast(&self, line: Text) -> Result<(), crate::text::TextFormError> {
        line.validate_depth()?;
        self.broadcast.borrow_mut().push(line);
        Ok(())
    }
    fn text_allowed(&self, text: &str) -> Option<bool> {
        Some(!self.blocked.contains(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_commands_records_feedback_and_broadcast_flags() {
        let mut commands = FakeCommands::default();
        commands.feedback(Text::literal("quiet")).unwrap();
        commands
            .feedback_broadcast(Text::literal("announced"))
            .unwrap();
        assert_eq!(
            commands.feedback,
            vec![Text::literal("quiet"), Text::literal("announced")]
        );
        assert_eq!(commands.feedback_broadcast, vec![false, true]);
    }
}
