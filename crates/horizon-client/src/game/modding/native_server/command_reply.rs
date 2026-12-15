//! Command sources a mod kept to answer after the command (`Commands::detach_reply` and
//! `Commands::reply_later`).
use super::{Game, execute, system_chat};
use horizon_client::text::Text;
use mod_api::{CommandReplyHandle, CommandReplyRefusal};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// How many kept sources the session holds; the oldest is let go for a newer one.
pub(super) const KEPT_SOURCES: usize = 64;

/// What a kept handle answers to.
#[derive(Clone, Copy, Debug)]
enum Kept {
    /// A silenced source: it takes the line and drops it, as vanilla's does.
    Silent,
    /// The console, RCON or a server-side function: the server log.
    Console,
    /// A player who typed the command, by UUID.
    Player(u128),
    /// A command block or command-block minecart, answered through its own output.
    Source(execute::Source),
}

/// The kept sources of one session, newest last.
#[derive(Default)]
pub(in crate::game) struct ReplyBook {
    next: u64,
    kept: VecDeque<(u64, Kept)>,
}

impl ReplyBook {
    fn keep(&mut self, source: Kept) -> u64 {
        self.next += 1;
        if self.kept.len() >= KEPT_SOURCES {
            self.kept.pop_front();
        }
        self.kept.push_back((self.next, source));
        self.next
    }
    fn get(&self, id: u64) -> Option<Kept> {
        self.kept
            .iter()
            .find(|(kept, _)| *kept == id)
            .map(|(_, source)| *source)
    }
}

/// Shared handle to a server's [`ReplyBook`]: a region game clones the server game's handle
/// (`copy_world_settings_from`), so a handle issued in Region A can be replied to on the global
/// game or Region B with globally monotonic IDs.
#[derive(Clone, Default)]
pub(in crate::game) struct SharedReplyBook(Arc<Mutex<ReplyBook>>);

impl SharedReplyBook {
    fn keep(&self, source: Kept) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keep(source)
    }
    fn get(&self, id: u64) -> Option<Kept> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
    }
}

/// The most bytes of one console line a reply writes; a longer one is cut at a character boundary.
const MAX_REPLY_LINE_BYTES: usize = 4096;

/// `text` as console lines: split at line breaks, control characters replaced by spaces and each
/// line cut to `MAX_REPLY_LINE_BYTES`, so a reply can not forge a log line of another shape.
fn console_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| {
            let line: String = line
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            let mut end = line.len().min(MAX_REPLY_LINE_BYTES);
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            line[..end].to_owned()
        })
        .collect()
}

impl Game<'_> {
    /// `Commands::detach_reply`: keeps the source of the mod command whose `run_mod_command`
    /// listeners are running. None outside them, and for a player's command with no acting
    /// player.
    pub(in crate::game) fn native_detach_reply(&mut self) -> Option<CommandReplyHandle> {
        mod_api::content::crash::current_native_call()
            .filter(|call| call.hook == "run_mod_command")?;
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        let kept = if source.silent {
            Kept::Silent
        } else if source.block.is_some() || source.cart.is_some() {
            Kept::Source(execute::Source {
                dimension: source.origin_dimension,
                ..source
            })
        } else if source.origin_player {
            Kept::Player(self.native_acting_player()?.uuid())
        } else {
            Kept::Console
        };
        Some(CommandReplyHandle::new(
            self.native_commands.replies.keep(kept),
        ))
    }

    /// `Commands::reply_later`: `line` to what the handle kept, as `feedback` would have told it
    /// inside the command.
    pub(in crate::game) fn native_reply_later(
        &mut self,
        handle: CommandReplyHandle,
        line: Text,
    ) -> Result<(), CommandReplyRefusal> {
        let kept = self
            .native_commands
            .replies
            .get(handle.id)
            .ok_or(CommandReplyRefusal::Unknown)?;
        match kept {
            Kept::Silent => Ok(()),
            Kept::Console => {
                for line in console_lines(&line.plain()) {
                    log::info!("{line}");
                }
                Ok(())
            }
            Kept::Player(uuid) => {
                if !self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::SEND_COMMAND_FEEDBACK)
                {
                    return Ok(());
                }
                if self.native_send(uuid, system_chat(&line)) {
                    Ok(())
                } else {
                    Err(CommandReplyRefusal::SourceGone)
                }
            }
            Kept::Source(source) => {
                self.with_source(source, |game| game.feedback_unbroadcast(line));
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The newest handles are kept, the oldest let go, and ids never repeat.
    #[test]
    fn the_book_keeps_the_newest_sources() {
        let mut book = ReplyBook::default();
        let first = book.keep(Kept::Console);
        for _ in 0..KEPT_SOURCES {
            book.keep(Kept::Silent);
        }
        assert!(book.get(first).is_none(), "the oldest was let go");
        let newest = book.keep(Kept::Player(7));
        assert!(matches!(book.get(newest), Some(Kept::Player(7))));
        assert!(book.get(newest + 1).is_none());
        assert_eq!(book.kept.len(), KEPT_SOURCES);
        assert!(newest > first);
    }

    /// A reply is one log line per text line, with no control characters, cut to its limit.
    #[test]
    fn console_lines_cannot_forge_log_lines() {
        assert_eq!(
            console_lines("undo done\r\n\x1b[0mnext\tline"),
            vec!["undo done ".to_owned(), " [0mnext line".to_owned()]
        );
        let long = "é".repeat(MAX_REPLY_LINE_BYTES);
        let cut = &console_lines(&long)[0];
        assert!(cut.len() <= MAX_REPLY_LINE_BYTES && cut.chars().all(|c| c == 'é'));
    }

    /// A `ReplyBook` cloned across regions keeps handles issued in a worker region resolvable from
    /// the global game (or another region) with globally monotonic IDs.
    #[test]
    fn shared_reply_book_resolves_worker_handle_on_global_game() {
        let global = SharedReplyBook::default();
        let worker = global.clone();
        let worker_id = worker.keep(Kept::Player(42));
        let global_id = global.keep(Kept::Console);
        assert!(global_id > worker_id);
        assert!(matches!(global.get(worker_id), Some(Kept::Player(42))));
        assert!(matches!(worker.get(global_id), Some(Kept::Console)));
    }
}
