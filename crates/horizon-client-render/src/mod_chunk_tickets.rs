//! The chunk tickets native mods hold through their ticket controllers
//! (NeoForge's `TicketController`): one ticket per (controller, owner, chunk),
//! so two machines in one chunk don't release
//! each other's. `Streaming` keeps the union with `/forceload`'s chunks in its
//! `forced` set, which is all loading and ticking read.
pub use mod_api::TicketFootprint;
pub use mod_api::world::mod_chunk_tickets::{
    ControllerTickets, ModTicket, TicketOwner, TicketSet, TicketValidation,
};
use std::collections::{BTreeMap, HashMap};

/// Compact-footprint ticket summary for a forced chunk that has at least one compact ticket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompactForced {
    /// Whether `/forceload` or a [`TicketFootprint::Vanilla`] mod ticket also holds this chunk.
    pub also_vanilla: bool,
    /// Whether any [`TicketFootprint::Compact1x1`] mod ticket holds this chunk.
    pub compact_1x1: bool,
    /// Whether any [`TicketFootprint::Compact3x3`] mod ticket holds this chunk.
    pub compact_3x3: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ChunkCounts {
    vanilla: u32,
    compact_1x1: u32,
    compact_3x3: u32,
    natural_spawning: u32,
}

impl ChunkCounts {
    fn total(self) -> u32 {
        self.vanilla + self.compact_1x1 + self.compact_3x3
    }

    fn compact(self) -> Option<CompactForced> {
        (self.compact_1x1 > 0 || self.compact_3x3 > 0).then_some(CompactForced {
            also_vanilla: self.vanilla > 0,
            compact_1x1: self.compact_1x1 > 0,
            compact_3x3: self.compact_3x3 > 0,
        })
    }
}

/// A runtime-only ticket (`ChunkRef::set_transient_forced`): `controller`
/// holds `chunk` for one operation it names, such as finding a teleport
/// destination. Kept apart from [`ModTicket`], so it is never saved, never
/// validated and never listed by `mod_forced_chunks`; it ends with its level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TransientTicket {
    pub controller: u32,
    pub operation: u128,
    pub chunk: (i32, i32),
    pub natural_spawning: bool,
}

/// The tickets of one level.
#[derive(Debug, Default)]
pub struct ModTickets {
    held: BTreeMap<ModTicket, TicketFootprint>,
    /// Runtime-only tickets, held alongside `held` but never saved.
    transient: BTreeMap<TransientTicket, TicketFootprint>,
    /// Read from the save, not yet validated: they hold nothing until
    /// `take_loaded` hands them out and the survivors are inserted.
    loaded: Vec<ModTicket>,
    /// Per chunk: active ticket counts by footprint and natural-spawning flag.
    per_chunk: HashMap<(i32, i32), ChunkCounts>,
}

impl ModTickets {
    /// Tickets read from a save, whose controllers are registered (the save
    /// drops the others): they wait in the loaded set for
    /// validation and hold nothing yet.
    pub fn from_saved(saved: Vec<ModTicket>) -> Self {
        Self {
            loaded: saved,
            ..Self::default()
        }
    }
    /// Hold `ticket` with [`TicketFootprint::Vanilla`]: true when it was new.
    pub fn insert(&mut self, ticket: ModTicket) -> bool {
        self.insert_with_footprint(ticket, TicketFootprint::Vanilla)
    }
    /// Hold `ticket` with `footprint`: true when it was new.
    pub fn insert_with_footprint(&mut self, ticket: ModTicket, footprint: TicketFootprint) -> bool {
        let (chunk, spawning) = (ticket.chunk, ticket.natural_spawning);
        if self.held.contains_key(&ticket) {
            return false;
        }
        self.held.insert(ticket, footprint);
        self.count(chunk, footprint, spawning);
        true
    }
    /// Release `ticket`: true when it was held.
    pub fn remove(&mut self, ticket: &ModTicket) -> bool {
        let Some(footprint) = self.held.remove(ticket) else {
            return false;
        };
        self.uncount(ticket.chunk, footprint, ticket.natural_spawning);
        true
    }
    /// Hold a runtime-only `ticket` with [`TicketFootprint::Vanilla`]: true when it was new.
    pub fn insert_transient(&mut self, ticket: TransientTicket) -> bool {
        self.insert_transient_with_footprint(ticket, TicketFootprint::Vanilla)
    }
    /// Hold a runtime-only `ticket` with `footprint`: true when it was new.
    pub fn insert_transient_with_footprint(
        &mut self,
        ticket: TransientTicket,
        footprint: TicketFootprint,
    ) -> bool {
        if self.transient.contains_key(&ticket) {
            return false;
        }
        self.transient.insert(ticket, footprint);
        self.count(ticket.chunk, footprint, ticket.natural_spawning);
        true
    }
    /// Whether the runtime-only `ticket` is held.
    pub fn holds_transient(&self, ticket: &TransientTicket) -> bool {
        self.transient.contains_key(ticket)
    }
    /// Release a runtime-only `ticket`: true when it was held.
    pub fn remove_transient(&mut self, ticket: &TransientTicket) -> bool {
        let Some(footprint) = self.transient.remove(ticket) else {
            return false;
        };
        self.uncount(ticket.chunk, footprint, ticket.natural_spawning);
        true
    }
    fn count(&mut self, chunk: (i32, i32), footprint: TicketFootprint, spawning: bool) {
        let counts = self.per_chunk.entry(chunk).or_default();
        match footprint {
            TicketFootprint::Vanilla => counts.vanilla += 1,
            TicketFootprint::Compact1x1 => counts.compact_1x1 += 1,
            TicketFootprint::Compact3x3 => counts.compact_3x3 += 1,
        }
        counts.natural_spawning += u32::from(spawning);
    }
    fn uncount(&mut self, chunk: (i32, i32), footprint: TicketFootprint, spawning: bool) {
        if let Some(counts) = self.per_chunk.get_mut(&chunk) {
            match footprint {
                TicketFootprint::Vanilla => counts.vanilla -= 1,
                TicketFootprint::Compact1x1 => counts.compact_1x1 -= 1,
                TicketFootprint::Compact3x3 => counts.compact_3x3 -= 1,
            }
            counts.natural_spawning -= u32::from(spawning);
            if counts.total() == 0 {
                self.per_chunk.remove(&chunk);
            }
        }
    }
    /// Whether any mod holds `chunk`.
    pub fn holds(&self, chunk: (i32, i32)) -> bool {
        self.per_chunk.contains_key(&chunk)
    }
    /// Compact footprint summary for `chunk`, or `None` when no compact ticket holds it.
    pub fn compact_at(&self, chunk: (i32, i32)) -> Option<CompactForced> {
        self.per_chunk.get(&chunk).and_then(|c| c.compact())
    }
    /// Whether a ticket that forces natural spawning holds `chunk`
    /// (`TicketStorage.shouldForceNaturalSpawning`).
    pub fn forces_natural_spawning(&self, chunk: (i32, i32)) -> bool {
        self.per_chunk
            .get(&chunk)
            .is_some_and(|counts| counts.natural_spawning > 0)
    }
    /// The chunks any mod holds.
    pub fn chunks(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.per_chunk.keys().copied()
    }
    /// The loaded tickets still to validate, taken out of the store.
    pub fn take_loaded(&mut self) -> Vec<ModTicket> {
        std::mem::take(&mut self.loaded)
    }
    /// Whether tickets loaded from the save wait for validation.
    pub fn has_loaded(&self) -> bool {
        !self.loaded.is_empty()
    }
    /// The tickets `controller` holds, in order.
    pub fn of_controller(&self, controller: u32) -> impl Iterator<Item = &ModTicket> {
        self.held.keys().filter(move |t| t.controller == controller)
    }
    /// One controller slot per active persistent or transient ticket on `chunk`.
    /// Tickets awaiting validation hold nothing and are not included.
    pub fn controllers_at(&self, chunk: (i32, i32)) -> impl Iterator<Item = u32> + '_ {
        let count = self
            .per_chunk
            .get(&chunk)
            .map_or(0, |counts| counts.total());
        self.held
            .keys()
            .filter(move |t| t.chunk == chunk)
            .map(|t| t.controller)
            .chain(
                self.transient
                    .keys()
                    .filter(move |t| t.chunk == chunk)
                    .map(|t| t.controller),
            )
            .take(count as usize)
    }
    /// Every ticket to save, the loaded ones not yet validated included.
    pub fn to_save(&self) -> impl Iterator<Item = &ModTicket> {
        self.held.keys().chain(&self.loaded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(controller: u32, owner: TicketOwner, chunk: (i32, i32)) -> ModTicket {
        ModTicket {
            controller,
            owner,
            chunk,
            natural_spawning: false,
        }
    }

    #[test]
    fn a_chunk_is_held_while_any_ticket_holds_it() {
        let mut tickets = ModTickets::default();
        let (a, b) = (TicketOwner::Block([1, 2, 3]), TicketOwner::Entity(9));
        assert!(tickets.insert(ticket(0, a, (0, 0))));
        assert!(!tickets.insert(ticket(0, a, (0, 0))));
        assert!(tickets.insert(ticket(0, b, (0, 0))));
        // The same owner under another controller is another ticket.
        assert!(tickets.insert(ticket(1, a, (0, 0))));
        assert!(tickets.remove(&ticket(0, a, (0, 0))));
        assert!(!tickets.remove(&ticket(0, a, (0, 0))));
        assert!(tickets.holds((0, 0)));
        assert_eq!(tickets.of_controller(0).count(), 1);
        assert!(tickets.remove(&ticket(0, b, (0, 0))));
        assert!(tickets.remove(&ticket(1, a, (0, 0))));
        assert!(!tickets.holds((0, 0)));
        assert_eq!(tickets.chunks().count(), 0);
    }

    #[test]
    fn natural_spawning_is_forced_while_any_such_ticket_holds_the_chunk() {
        let mut tickets = ModTickets::default();
        let owner = TicketOwner::Entity(1);
        let spawning = ModTicket {
            natural_spawning: true,
            ..ticket(0, owner, (2, 2))
        };
        assert!(tickets.insert(ticket(0, owner, (2, 2))));
        assert!(tickets.holds((2, 2)) && !tickets.forces_natural_spawning((2, 2)));
        // The same owner holds both kinds apart.
        assert!(tickets.insert(spawning.clone()));
        assert!(tickets.forces_natural_spawning((2, 2)));
        assert!(tickets.remove(&spawning));
        assert!(tickets.holds((2, 2)) && !tickets.forces_natural_spawning((2, 2)));
    }

    #[test]
    fn a_transient_ticket_holds_its_chunk_but_is_not_listed() {
        let mut tickets = ModTickets::default();
        let block = ticket(0, TicketOwner::Block([1, 2, 3]), (4, 5));
        let entity = ticket(0, TicketOwner::Entity(9), (6, 7));
        let transient = TransientTicket {
            controller: 0,
            operation: 1,
            chunk: (4, 5),
            natural_spawning: true,
        };
        tickets.insert(block.clone());
        tickets.insert(entity.clone());
        assert!(tickets.insert_transient(transient));
        assert!(tickets.forces_natural_spawning((4, 5)));
        assert_eq!(
            tickets.of_controller(0).collect::<Vec<_>>(),
            [&block, &entity]
        );
        assert!(tickets.remove(&block));
        assert!(tickets.holds((4, 5)), "the transient ticket still holds it");
        assert!(tickets.remove_transient(&transient));
        assert!(!tickets.holds((4, 5)));
        assert!(tickets.holds((6, 7)));
    }

    #[test]
    fn saved_tickets_wait_for_validation_and_hold_nothing_yet() {
        let saved = vec![ticket(0, TicketOwner::Entity(1), (4, 4))];
        let mut tickets = ModTickets::from_saved(saved);
        assert!(tickets.has_loaded() && !tickets.holds((4, 4)));
        assert_eq!(tickets.to_save().count(), 1);
        for ticket in tickets.take_loaded() {
            tickets.insert(ticket);
        }
        assert!(tickets.holds((4, 4)));
    }

    fn set(plain: &[[i32; 2]], spawning: &[[i32; 2]]) -> TicketSet {
        TicketSet {
            non_natural_spawning: plain.to_vec(),
            natural_spawning: spawning.to_vec(),
        }
    }

    fn in_mod(id: &'static str) -> crate::crash::ModGuard {
        crate::crash::enter_native_mod(crate::crash::ModCall {
            id,
            hook: "test",
            part: None,
        })
    }

    #[test]
    fn validation_shows_and_removes_the_controllers_tickets_to_its_owner_only() {
        let (block, entity) = (TicketOwner::Block([1, 2, 3]), TicketOwner::Entity(9));
        let mut v = ControllerTickets::new(
            "m",
            vec![
                ticket(0, block, (0, 0)),
                ticket(0, block, (0, 1)),
                ticket(0, entity, (5, 5)),
            ],
        );
        assert!(v.block_tickets().is_empty(), "no caller, no tickets");
        {
            let _other = in_mod("n");
            assert!(v.block_tickets().is_empty() && v.entity_tickets().is_empty());
            assert_eq!(v.remove_block_tickets([1, 2, 3]), 0, "not its controller");
            assert!(!format!("{v:?}").contains("(0, 0)"));
        }
        let _owner = in_mod("m");
        assert_eq!(
            v.block_tickets(),
            vec![([1, 2, 3], set(&[[0, 0], [0, 1]], &[]))]
        );
        assert_eq!(v.entity_tickets(), vec![(9, set(&[[5, 5]], &[]))]);
        assert!(v.remove_block_ticket([1, 2, 3], [0, 1], false));
        assert!(!v.remove_block_ticket([1, 2, 3], [0, 1], false));
        assert_eq!(v.remove_entity_tickets(9), 1);
        assert_eq!(v.remove_block_tickets([1, 2, 3]), 1);
        assert_eq!(v.into_removed().len(), 3);
    }

    #[test]
    fn validation_removes_either_kind_apart_and_remove_all_removes_both() {
        let owner = TicketOwner::Block([4, 5, 6]);
        let spawning = ModTicket {
            natural_spawning: true,
            ..ticket(0, owner, (3, 3))
        };
        let both = vec![ticket(0, owner, (3, 3)), spawning];
        let mut v1 = ControllerTickets::new("m", both.clone());
        let v = &mut v1;
        let _m = in_mod("m");
        assert_eq!(
            v.block_tickets(),
            vec![([4, 5, 6], set(&[[3, 3]], &[[3, 3]]))]
        );
        // A singular removal takes the kind it names and leaves the other.
        assert!(v.remove_block_ticket([4, 5, 6], [3, 3], true));
        assert!(!v.remove_block_ticket([4, 5, 6], [3, 3], true));
        assert_eq!(v.block_tickets(), vec![([4, 5, 6], set(&[[3, 3]], &[]))]);
        assert!(v.remove_block_ticket([4, 5, 6], [3, 3], false));
        assert!(v.block_tickets().is_empty());
        // The other order, and the entity side.
        let mut v2 = ControllerTickets::new("m", both.clone());
        assert!(v2.remove_block_ticket([4, 5, 6], [3, 3], false));
        assert_eq!(v2.block_tickets(), vec![([4, 5, 6], set(&[], &[[3, 3]]))]);
        // Remove-all takes both.
        let mut v3 = ControllerTickets::new("m", both);
        assert_eq!(v3.remove_block_tickets([4, 5, 6]), 2);
        assert_eq!(v1.into_removed().len(), 2);
        assert_eq!(v2.into_removed().len(), 1);
        assert_eq!(v3.into_removed().len(), 2);
        let entity = TicketOwner::Entity(7);
        let mut v = ControllerTickets::new(
            "m",
            vec![
                ticket(0, entity, (1, 1)),
                ModTicket {
                    natural_spawning: true,
                    ..ticket(0, entity, (1, 1))
                },
            ],
        );
        assert!(v.remove_entity_ticket(7, [1, 1], true));
        assert_eq!(v.entity_tickets(), vec![(7, set(&[[1, 1]], &[]))]);
        assert!(v.into_removed()[0].natural_spawning);
    }

    #[test]
    fn compact_and_vanilla_footprints_track_independently_on_the_same_chunk() {
        let mut tickets = ModTickets::default();
        let c1 = ticket(0, TicketOwner::Block([1, 64, 1]), (4, 5));
        let c3 = TransientTicket {
            controller: 1,
            operation: 1,
            chunk: (4, 5),
            natural_spawning: false,
        };
        let van = ticket(2, TicketOwner::Entity(7), (4, 5));

        assert!(tickets.insert_with_footprint(c1.clone(), TicketFootprint::Compact1x1));
        assert_eq!(
            tickets.compact_at((4, 5)),
            Some(CompactForced {
                also_vanilla: false,
                compact_1x1: true,
                compact_3x3: false,
            })
        );

        assert!(tickets.insert_transient_with_footprint(c3, TicketFootprint::Compact3x3));
        assert_eq!(
            tickets.compact_at((4, 5)),
            Some(CompactForced {
                also_vanilla: false,
                compact_1x1: true,
                compact_3x3: true,
            })
        );

        assert!(tickets.insert_with_footprint(van.clone(), TicketFootprint::Vanilla));
        assert_eq!(
            tickets.compact_at((4, 5)),
            Some(CompactForced {
                also_vanilla: true,
                compact_1x1: true,
                compact_3x3: true,
            })
        );

        assert!(tickets.remove(&c1));
        assert_eq!(
            tickets.compact_at((4, 5)),
            Some(CompactForced {
                also_vanilla: true,
                compact_1x1: false,
                compact_3x3: true,
            })
        );

        assert!(tickets.remove_transient(&c3));
        assert_eq!(tickets.compact_at((4, 5)), None);
        assert!(tickets.holds((4, 5)));

        assert!(tickets.remove(&van));
        assert!(!tickets.holds((4, 5)));
        assert_eq!(tickets.compact_at((4, 5)), None);
    }
}
