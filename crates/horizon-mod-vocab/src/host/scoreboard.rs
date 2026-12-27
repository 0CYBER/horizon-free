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
}
/// The client host's methods of the `scoreboard` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait ScoreboardClientHost {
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
    /// Side: both.
    /// The team's colour (`PlayerTeam.getColor`). None for a stale team.
    #[access(WorldOnly)]
    fn team_color(&self, team: TeamRef) -> Option<TeamColorSetting>;
    /// Side: both.
    /// Whether members of the team may hurt each other (`PlayerTeam.isAllowFriendlyFire`), as
    /// `team_set_friendly_fire` sets it. None for a stale team.
    #[access(WorldOnly)]
    fn team_friendly_fire(&self, team: TeamRef) -> Option<bool>;
}
