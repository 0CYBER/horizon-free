//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The server host's methods of the `scoreboard` area, implemented by the game and reached through [`ServerHost`].
#[horizon_mod_api_macros::host_area]
pub trait ScoreboardServerHost {
    /// Side: server.
    /// The team `name` (`Scoreboard.getPlayerTeam`), or None when there is none, for a name that
    /// is empty or has a space, and on a client. Teams are kept with the world's scoreboard,
    /// which the server saves.
    #[access(WorldOnly)]
    fn team(&self, name: &str) -> Option<TeamRef>;
    /// Side: server.
    /// The team `entity` is on (`Entity.getTeam`; a tamed pet with no team of its own takes its
    /// root owner's, `TamableAnimal.getTeam`), or None when it is on no team, for a stale handle
    /// and on a client. Players are keyed by their name and other entities by their UUID string,
    /// as the scoreboard keys holders.
    #[access(WorldOnly)]
    fn entity_team(&self, entity: EntityRef) -> Option<TeamRef>;
    /// Side: server.
    /// Whether `a` and `b` are allied (`Entity.isAlliedTo`): the same entity, two entities on the
    /// same team, or either one's own rule (`Entity.considersEntityAsAlly`), which needs no team:
    /// a tamed pet and its owner, an allay and the player it likes, illagers without teams, and
    /// an evoker and its vexes. None when either handle is stale or on a client.
    #[access(WorldOnly)]
    fn entity_is_allied_to(&self, a: EntityRef, b: EntityRef) -> Option<bool>;
    /// Side: server.
    /// `Scoreboard.getPlayersTeam`: the team `holder` is on, or None when it is on no team, when
    /// the holder cannot be keyed (an empty or unsaveable name, a stale player or entity), and
    /// on a client.
    #[access(WorldOnly)]
    fn team_of(&self, holder: &ScoreHolder) -> Option<TeamRef>;
    /// Side: server.
    /// `Scoreboard.addPlayerTeam`, as `/team add`: a new team with no colour and no members.
    /// `NameTaken` when a team of that name exists; `Unavailable` on a client and for a name
    /// that is empty, has a space, or one the saved scoreboard could not keep (its modified
    /// UTF-8 form is over 65535 bytes).
    #[access(WorldOnly)]
    fn add_team(&mut self, name: &str) -> Result<TeamRef, TeamError>;
    /// Side: server.
    /// `PlayerTeam.setColor`, as `/team modify <team> color`: the team's members' names take
    /// the colour in every client from the next tick's scoreboard sync, and None (`reset`)
    /// takes it away. True when the colour changed; false for a stale team, on a client and
    /// when the team already has that colour.
    #[access(WorldOnly)]
    fn team_set_color(&mut self, team: TeamRef, color: Option<TeamColor>) -> bool;
    /// Side: server.
    /// Side: server.
    /// `PlayerTeam.setSeeFriendlyInvisibles`, as `/team modify <team> seeFriendlyInvisibles`:
    /// whether members of the team see their invisible teammates (a new team does). Clients
    /// get it with the next tick's scoreboard sync. True when it changed; false for a stale
    /// team, on a client and when the team has that value.
    #[access(WorldOnly)]
    fn team_set_see_friendly_invisibles(&mut self, team: TeamRef, on: bool) -> bool;
    /// Side: server.
    /// `PlayerTeam.setAllowFriendlyFire`, as `/team modify <team> friendlyFire`: whether members
    /// of the team may hurt each other (a new team allows it). Clients get it with the next
    /// tick's scoreboard sync. True when it changed; false for a stale team, on a client and when
    /// the team has that value.
    #[access(WorldOnly)]
    fn team_set_friendly_fire(&mut self, team: TeamRef, on: bool) -> bool;
    /// Side: server.
    /// Sets the component before members' names, as `/team modify <team> prefix`.
    /// Returns whether it changed. Refuses a stale team, a client or unsaveable text.
    #[access(WorldOnly)]
    fn team_set_prefix(&mut self, team: TeamRef, prefix: Text) -> Result<bool, ScoreboardError>;
    /// Side: server.
    /// Sets the component after members' names, as `/team modify <team> suffix`.
    /// Returns whether it changed. Refuses a stale team, a client or unsaveable text.
    #[access(WorldOnly)]
    fn team_set_suffix(&mut self, team: TeamRef, suffix: Text) -> Result<bool, ScoreboardError>;
    /// Side: server.
    /// As `/team modify <team> nametagVisibility`. False if unchanged, stale or on a client.
    #[access(WorldOnly)]
    fn team_set_name_tag_visibility(
        &mut self,
        team: TeamRef,
        visibility: TeamNameTagVisibility,
    ) -> bool;
    /// Side: server.
    /// As `/team modify <team> collisionRule`. False if unchanged, stale or on a client.
    #[access(WorldOnly)]
    fn team_set_collision_rule(&mut self, team: TeamRef, rule: TeamCollisionRule) -> bool;
    /// Side: server.
    /// `Scoreboard.addPlayerToTeam`, as `/team join`: `holder` leaves the team it is on and
    /// joins `team`, in every client from the next tick's sync. Ok(false) when it is on that
    /// team already. `Stale` for a team that is gone, `UnknownHolder` for a holder the
    /// scoreboard cannot key (an empty name, one the saved scoreboard could not keep, a stale
    /// player or entity), `Unavailable` on a client.
    #[access(WorldOnly)]
    fn team_join(&mut self, team: TeamRef, holder: ScoreHolder) -> Result<bool, TeamError>;
    /// Side: server.
    /// `Scoreboard.removePlayerFromTeam`, as `/team leave`: `holder` leaves `team`. False for
    /// a stale team, a holder that is not on it, and on a client.
    #[access(WorldOnly)]
    fn team_leave(&mut self, team: TeamRef, holder: ScoreHolder) -> bool;
    /// Side: server.
    /// `Scoreboard.removePlayerTeam`, as `/team remove`: the team is gone and its members have
    /// no team. False for a stale team and on a client.
    #[access(WorldOnly)]
    fn team_remove(&mut self, team: TeamRef) -> bool;
    /// Side: server.
    /// The score a holder has on an objective (`Scoreboard.getOrCreateScore`'s value, Paper's
    /// `Score#getScore` through `Objective#getScore`). The holder is the scoreboard's key: a
    /// player's name, an entity's UUID as text, or a name as written (`/scoreboard players`).
    /// None when the holder has no score on that objective, the objective does not exist, or
    /// this is a client, whose scoreboard the server keeps.
    #[access(WorldOnly)]
    fn scoreboard_score(&self, holder: &str, objective: &str) -> Option<i32>;
    /// Side: server.
    /// The saved objective with this name. None if absent or outside a server world.
    #[access(WorldOnly)]
    #[default_on_unavailable]
    fn objective(&self, name: &str) -> Option<ObjectiveRef>;
    /// Side: server.
    /// All objectives, even those not shown in a slot. Empty outside a server world.
    #[access(WorldOnly)]
    #[default_on_unavailable]
    fn objectives(&self) -> Vec<ObjectiveRef>;
    /// Side: server.
    /// As `/scoreboard objectives add`: a command name and a registered criterion (use
    /// `dummy` for mod-managed scores). Initially titled with its name, with the criterion's
    /// default render type and no slot. Fails rather than replacing an existing objective.
    #[access(WorldOnly)]
    fn add_objective(
        &mut self,
        name: &str,
        criteria: &str,
    ) -> Result<ObjectiveRef, ScoreboardError>;
    /// Side: server.
    /// The objective assigned to exactly this slot, not the HUD's choice of sidebar.
    #[access(WorldOnly)]
    #[default_on_unavailable]
    fn display_objective(&self, slot: DisplaySlot) -> Option<ObjectiveRef>;
    /// Side: server.
    /// Assigns a saved display slot, or clears it with None. Returns whether it changed.
    /// The next scoreboard sync tracks objectives shown in at least one slot.
    #[access(WorldOnly)]
    fn set_display_objective(
        &mut self,
        slot: DisplaySlot,
        objective: Option<ObjectiveRef>,
    ) -> Result<bool, ScoreboardError>;
    /// Side: server.
    /// All of this objective's scores in `Scoreboard.listPlayerScores` order, including
    /// zero values, offline players and hidden names. Does not create scores.
    #[access(WorldOnly)]
    fn scoreboard_scores(&self, objective: ObjectiveRef) -> Result<Vec<ScoreRow>, ScoreboardError>;
    /// Side: server.
    /// Reads without creating a score. A missing score is `Ok(None)`, not `Ok(Some(0))`.
    #[access(WorldOnly)]
    fn score_value(&self, entry: &ScoreEntry) -> Result<Option<i32>, ScoreboardError>;
    /// Side: server.
    /// Sets the score, creating it if needed. Keeps its lock, format and display settings.
    #[access(WorldOnly)]
    fn set_score(&mut self, entry: &ScoreEntry, value: i32) -> Result<(), ScoreboardError>;
    /// Side: server.
    /// Adds a signed amount to the score (initially zero), returning the new value.
    /// Wraps as a Java integer, including when subtracting.
    #[access(WorldOnly)]
    fn change_score(&mut self, entry: &ScoreEntry, amount: i32) -> Result<i32, ScoreboardError>;
    /// Side: server.
    /// Removes only this score. Returns false if already absent. As with `/scoreboard players
    /// reset`, a read-only criterion allows removal.
    #[access(WorldOnly)]
    fn reset_score(&mut self, entry: &ScoreEntry) -> Result<bool, ScoreboardError>;
}
/// The client host's methods of the `scoreboard` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait ScoreboardClientHost {
    /// Side: client.
    /// A detached snapshot of the objectives, slots and scores received on this connection,
    /// without Horizon's temporary sidebars. None outside a logged-in client world.
    #[access(WorldOnly)]
    #[default_on_unavailable]
    fn client_scoreboard(&self) -> Option<ClientScoreboard>;
    /// Side: client.
    /// The team `entity` is on (`Entity.getTeam`; a tamed pet with no team of its own takes its
    /// root owner's, `TamableAnimal.getTeam`), read from this client's scoreboard: the world's in
    /// singleplayer or the server's synced teams. None when it is on no team or for a stale
    /// handle.
    #[access(WorldOnly)]
    fn entity_team(&self, entity: EntityRef) -> Option<TeamRef>;
    /// Side: client.
    /// `PlayerTeam.canSeeFriendlyInvisibles` for `team` on this client's scoreboard: whether its
    /// members see their invisible team-mates (`Entity.isInvisibleTo`). None for a stale team.
    #[access(WorldOnly)]
    fn team_see_friendly_invisibles(&self, team: TeamRef) -> Option<bool>;
    /// Side: client.
    /// `Entity.isInvisibleTo`: whether `entity` is invisible to `viewer`: false for a spectator
    /// viewer and for an entity whose team is allied with the viewer's and sees friendly
    /// invisibles, otherwise whether the entity is invisible. None for a stale entity or viewer,
    /// and for a kind `entity_is_invisible` does not read.
    #[access(WorldOnly)]
    fn entity_is_invisible_to(&self, entity: EntityRef, viewer: PlayerRef) -> Option<bool>;
}
/// The handles' reads of the `scoreboard` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait ScoreboardBackend {
    /// Side: server.
    /// Current settings of this saved objective. Refuses a stale handle or a client.
    #[access(WorldOnly)]
    fn objective_settings(
        &self,
        objective: ObjectiveRef,
    ) -> Result<ObjectiveSettings, ScoreboardError>;
    /// Side: both.
    /// The team's colour (`PlayerTeam.getColor`). None for a stale team.
    #[access(WorldOnly)]
    fn team_color(&self, team: TeamRef) -> Option<TeamColorSetting>;
    /// Side: both.
    /// The component before members' names (`PlayerTeam.getPlayerPrefix`). None for a stale team.
    #[access(WorldOnly)]
    fn team_prefix(&self, team: TeamRef) -> Result<Option<Text>, TextFormError>;
    /// Side: both.
    /// The component after members' names (`PlayerTeam.getPlayerSuffix`). None for a stale team.
    #[access(WorldOnly)]
    fn team_suffix(&self, team: TeamRef) -> Result<Option<Text>, TextFormError>;
    /// Side: both.
    /// Who can see members' name tags (`PlayerTeam.getNameTagVisibility`). None for a stale team.
    #[access(WorldOnly)]
    fn team_name_tag_visibility(&self, team: TeamRef) -> Option<TeamNameTagVisibility>;
    /// Side: both.
    /// The team's collision rule (`PlayerTeam.getCollisionRule`). None for a stale team.
    #[access(WorldOnly)]
    fn team_collision_rule(&self, team: TeamRef) -> Option<TeamCollisionRule>;
    /// Side: both.
    /// Whether members of the team may hurt each other (`PlayerTeam.isAllowFriendlyFire`), as
    /// `team_set_friendly_fire` sets it. None for a stale team.
    #[access(WorldOnly)]
    fn team_friendly_fire(&self, team: TeamRef) -> Option<bool>;
}

/// The server's objective edits, reached through [`ObjectiveRef`].
// hidden: a handle's backend, reached through `BackendMut`
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait ScoreboardBackendMut {
    /// Side: server.
    /// Changes the title clients see. Refuses text that cannot be saved and sent.
    #[access(WorldOnly)]
    fn objective_set_display_name(
        &mut self,
        objective: ObjectiveRef,
        name: Text,
    ) -> Result<(), ScoreboardError>;
    /// Side: server.
    /// Chooses integer or heart rendering, as `/scoreboard objectives modify ... rendertype`.
    #[access(WorldOnly)]
    fn objective_set_render_type(
        &mut self,
        objective: ObjectiveRef,
        render: ObjectiveRenderType,
    ) -> Result<(), ScoreboardError>;
    /// Side: server.
    /// Whether future score writes copy a live holder's display name into the score.
    #[access(WorldOnly)]
    fn objective_set_display_auto_update(
        &mut self,
        objective: ObjectiveRef,
        enabled: bool,
    ) -> Result<(), ScoreboardError>;
    /// Side: server.
    /// Removes this objective, all its scores and all its slot assignments. Invalidates the handle.
    #[access(WorldOnly)]
    fn objective_remove(&mut self, objective: ObjectiveRef) -> Result<(), ScoreboardError>;
}
