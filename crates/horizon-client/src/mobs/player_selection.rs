//! A mob tick's switchable view of the players in its level.
//!
//! The views are immutable for the lifetime of a tick. Changing the selected
//! index therefore never invalidates a reference already returned to a goal.
//! The mob ticks build one for a pass whenever the level holds two players or
//! more (vanilla's goals scan `Level.players()`, `mobs/level_players.rs`), or a
//! target-change listener needs player redirection; with one player the
//! ordinary one-player view and tick fast path need no allocation.

use std::cell::Cell;

use super::PlayerView;

/// A real player available to the current mob tick. A `None` connection is
/// the local host; a guest is identified by its connection rather than by a
/// snapshot's position or name.
#[derive(Clone, Debug)]
pub struct TickPlayer {
    pub entity_id: u32,
    pub connection: Option<u32>,
    pub view: PlayerView,
}

/// The player the tick currently sees, selected among its stable player views.
///
/// Event routing needs [`Self::has_switched`] even if selection later returns
/// to its initial player: events emitted after the first switch must retain
/// the identity selected at emission, not the identity at the end of the tick.
#[derive(Debug)]
pub struct PlayerSelection {
    players: Vec<TickPlayer>,
    initial: Cell<Option<usize>>,
    selected: Cell<Option<usize>>,
    switched: Cell<bool>,
    /// The tick's player was chosen by a rule that binds the mob to them (an
    /// owner, a lead's holder, an attacker): goals don't switch it.
    pinned: Cell<bool>,
    /// `lastHurtByPlayer` of the mobs that have one: the victim's id and the
    /// entity id of the player who hurt it, among `players`.
    credits: Vec<(u32, u32)>,
}

impl PlayerSelection {
    /// Build a selection from the real players in this level. Duplicate entity
    /// IDs, or an initial ID that is not among the players, are invalid.
    pub fn new(players: Vec<TickPlayer>, initial: Option<u32>) -> Option<Self> {
        if players
            .iter()
            .enumerate()
            .any(|(i, p)| players[..i].iter().any(|q| q.entity_id == p.entity_id))
        {
            return None;
        }
        let selected = match initial {
            Some(id) => Some(players.iter().position(|p| p.entity_id == id)?),
            None => None,
        };
        Some(Self {
            players,
            initial: Cell::new(selected),
            selected: Cell::new(selected),
            switched: Cell::new(false),
            pinned: Cell::new(false),
            credits: Vec::new(),
        })
    }

    /// Start the next mob's tick with `initial` selected: false (and nothing
    /// selected) when that player is not among the views.
    pub fn reset(&self, initial: u32, pinned: bool) -> bool {
        let index = self.players.iter().position(|p| p.entity_id == initial);
        self.initial.set(index);
        self.selected.set(index);
        self.switched.set(false);
        self.pinned.set(pinned);
        index.is_some()
    }

    /// Keep the players who hurt each mob (`LivingEntity.lastHurtByPlayer`),
    /// by the victim's id and the player's entity id.
    pub fn with_credits(mut self, credits: Vec<(u32, u32)>) -> Self {
        self.credits = credits;
        self
    }

    /// Every player of the level, in the order the selection was built.
    pub fn players(&self) -> &[TickPlayer] {
        &self.players
    }

    /// Whether the tick's player binds the mob (see [`Self::reset`]).
    pub fn pinned(&self) -> bool {
        self.pinned.get()
    }

    /// The entity id of the player who last hurt mob `victim`, if they are here.
    pub fn credit(&self, victim: u32) -> Option<u32> {
        self.credits
            .iter()
            .find(|(v, _)| *v == victim)
            .map(|(_, player)| *player)
    }

    /// Select `id` for a test without switching: the token restores the
    /// previous selection ([`Self::end_trial`]). None for an unknown id.
    pub fn trial(&self, id: u32) -> Option<Option<usize>> {
        let index = self.players.iter().position(|p| p.entity_id == id)?;
        Some(self.selected.replace(Some(index)))
    }

    /// Undo a [`Self::trial`].
    pub fn end_trial(&self, previous: Option<usize>) {
        self.selected.set(previous);
    }

    /// The selected player, or none when the tick sees no player.
    pub fn selected(&self) -> Option<&TickPlayer> {
        self.selected.get().map(|index| &self.players[index])
    }

    /// The player selected at the start of the tick.
    pub fn initial(&self) -> Option<&TickPlayer> {
        self.initial.get().map(|index| &self.players[index])
    }

    /// Find a real player in this tick's level by entity ID.
    pub fn get(&self, id: u32) -> Option<&TickPlayer> {
        self.players.iter().find(|player| player.entity_id == id)
    }

    /// Find a real player in this tick's level by UUID, selected or not.
    pub fn by_uuid(&self, uuid: [i32; 4]) -> Option<&TickPlayer> {
        self.players.iter().find(|player| player.view.uuid == uuid)
    }

    /// Find a player riding this mob, independently of the combat target.
    pub fn rider(&self, mob_id: u32) -> Option<&TickPlayer> {
        self.players
            .iter()
            .find(|player| player.view.riding_vehicle == Some(mob_id))
    }

    /// Select a real player. An unknown or fake player's ID is refused and
    /// leaves the previous selection unchanged; callers build the input list
    /// from real players in the current level only.
    pub fn select(&self, id: u32) -> bool {
        let Some(index) = self.players.iter().position(|p| p.entity_id == id) else {
            return false;
        };
        if self.selected.replace(Some(index)) != Some(index) {
            self.switched.set(true);
        }
        true
    }

    /// Whether the selected player changed at least once during this tick.
    pub fn has_switched(&self) -> bool {
        self.switched.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::world::test_player;
    use horizon_core::geometry::Vec3;

    fn player(id: u32, conn: Option<u32>) -> TickPlayer {
        TickPlayer {
            entity_id: id,
            connection: conn,
            view: test_player(Vec3::new(f64::from(id), 64.0, 0.0)),
        }
    }

    #[test]
    fn switches_keep_borrowed_views_stable_and_track_event_routing() {
        let mut rider = player(2, Some(42));
        rider.view.riding_vehicle = Some(77);
        let players = PlayerSelection::new(vec![player(1, None), rider], Some(1)).unwrap();
        let previous = players.selected().unwrap();
        assert!(!players.has_switched());
        assert!(players.select(1));
        assert!(!players.has_switched());
        assert!(players.select(2));
        assert_eq!(previous.entity_id, 1);
        assert_eq!(previous.connection, None);
        assert_eq!(players.selected().unwrap().connection, Some(42));
        assert!(players.has_switched());
        assert!(!players.select(999));
        assert_eq!(players.selected().unwrap().entity_id, 2);
        assert!(players.select(1));
        assert!(players.has_switched());
        assert_eq!(players.initial().unwrap().entity_id, 1);
        assert_eq!(players.rider(77).unwrap().entity_id, 2);
        assert!(players.rider(88).is_none());
    }

    #[test]
    fn by_uuid_finds_a_player_who_is_not_selected() {
        let mut owner = player(2, Some(42));
        owner.view.uuid = [7, 0, 0, 0];
        let players = PlayerSelection::new(vec![player(1, None), owner], Some(1)).unwrap();
        // The selected player is id 1, nearer or not: the owner is found by
        // UUID among every player, and an unknown UUID finds nobody.
        assert_eq!(players.selected().unwrap().entity_id, 1);
        assert_eq!(players.by_uuid([7, 0, 0, 0]).unwrap().entity_id, 2);
        assert!(players.by_uuid([9, 0, 0, 0]).is_none());
        assert_eq!(players.players().len(), 2);
    }

    #[test]
    fn invalid_or_ambiguous_initial_selection_is_rejected() {
        assert!(PlayerSelection::new(vec![player(1, None)], Some(2)).is_none());
        assert!(PlayerSelection::new(vec![player(1, None), player(1, Some(4))], None).is_none());
        let no_player = PlayerSelection::new(vec![player(1, None)], None).unwrap();
        assert!(no_player.selected().is_none());
        assert!(no_player.select(1));
        assert!(no_player.has_switched());
    }
}
