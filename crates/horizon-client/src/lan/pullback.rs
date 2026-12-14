//! Why the server sent a guest back to where it has them (horizon-rust/horizon#16273). Diagnostics only: nothing
//! here decides whether a move is accepted, the checks stay as vanilla's. [`Hub::note_pullback`] counts each
//! cause per guest and logs the first of each and then the 2nd, 4th, 8th, so a run's log says which check sent
//! the bots back (a wall the bot walked into, an entity, a late teleport) and how long after joining.
//!
//! [`Hub::note_pullback`]: super::hub::Hub

/// What sent a guest back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    /// `moved too quickly!`: the move covers more ground than the packet limit allows.
    TooQuickly,
    /// A sleeper moved more than a block (`handlePlayerPositionChange`'s sleeping branch).
    Sleeping,
    /// `moved wrongly!` from a clear start: the blocks (or the border) stopped the move short of where the client
    /// claims to be.
    MovedWrongly,
    /// The move's box enters an entity the old box was clear of (a boat, a shulker): vanilla sends it back
    /// without a line in the log.
    Entity,
    /// The move's box enters a block the old box was clear of: silent in vanilla too.
    Block,
    /// A mod's `player_move` decision that is not the request.
    Gate,
    /// The client left a teleport unanswered for 20 ticks, so it is sent again.
    Unanswered,
}

impl Cause {
    const COUNT: usize = 7;

    /// The word the log line gives it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Cause::TooQuickly => "moved too quickly",
            Cause::Sleeping => "moved while asleep",
            Cause::MovedWrongly => "moved wrongly",
            Cause::Entity => "into an entity",
            Cause::Block => "into a block",
            Cause::Gate => "a mod's decision",
            Cause::Unanswered => "teleport unanswered",
        }
    }
}

/// How often each [`Cause`] sent one guest back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    counts: [u32; Cause::COUNT],
}

impl Tally {
    /// Counts one more pull-back for `cause`. Returns its new count when this one is to be logged (the 1st, 2nd,
    /// 4th, 8th...), so a guest that walks into a wall every tick writes a handful of lines, not thousands.
    pub(crate) fn note(&mut self, cause: Cause) -> Option<u32> {
        let n = &mut self.counts[cause as usize];
        *n = n.saturating_add(1);
        n.is_power_of_two().then_some(*n)
    }

    /// The pull-backs of every cause.
    pub(crate) fn total(&self) -> u64 {
        self.counts.iter().map(|&n| u64::from(n)).sum()
    }

    /// The pull-backs `cause` sent.
    #[cfg(test)]
    pub(crate) fn count(&self, cause: Cause) -> u32 {
        self.counts[cause as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeating_cause_is_logged_at_the_powers_of_two_only() {
        let mut tally = Tally::default();
        let logged: Vec<u32> = (0..20).filter_map(|_| tally.note(Cause::Block)).collect();
        assert_eq!(logged, [1, 2, 4, 8, 16]);
        assert_eq!(tally.count(Cause::Block), 20);
    }

    #[test]
    fn each_cause_counts_and_logs_on_its_own() {
        let mut tally = Tally::default();
        for _ in 0..5 {
            tally.note(Cause::Block);
        }
        // The first of another cause is logged although the guest was sent back five times already.
        assert_eq!(tally.note(Cause::Entity), Some(1));
        assert_eq!(tally.note(Cause::TooQuickly), Some(1));
        assert_eq!(tally.count(Cause::Block), 5);
        assert_eq!(tally.count(Cause::Entity), 1);
        assert_eq!(tally.count(Cause::MovedWrongly), 0);
        assert_eq!(tally.total(), 7);
    }

    #[test]
    fn every_cause_has_its_own_name_and_slot() {
        let all = [
            Cause::TooQuickly,
            Cause::Sleeping,
            Cause::MovedWrongly,
            Cause::Entity,
            Cause::Block,
            Cause::Gate,
            Cause::Unanswered,
        ];
        assert_eq!(all.len(), Cause::COUNT);
        let mut tally = Tally::default();
        for cause in all {
            assert_eq!(tally.note(cause), Some(1), "{}", cause.name());
        }
        let names: std::collections::HashSet<_> = all.iter().map(|c| c.name()).collect();
        assert_eq!(names.len(), all.len());
        assert_eq!(tally.total(), all.len() as u64);
    }
}
