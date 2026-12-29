//! Scoreboard teams for mods (`/team add|join|leave|remove|modify`), entity team reads
//! and client invisibility.
use super::fangs::{Party, illager_considers, is_illager};
use super::mace::is_tamable;
use super::native_entity_view_data::fits_frame;
use super::native_objectives::saved_component;
use super::native_server::PlayerRead;
use super::{Game, commands::Target};
use horizon_client::lan::playerdata::ints_uuid;
use horizon_client::lan::scoreboard::wire_team_parameters;
use horizon_client::mobs::{Mob, Species, Who, allay::is_liked_player, equine::is_equine};
use horizon_client::text::Text;
use horizon_client_core::scoreboard as sb;
use horizon_protocol::packets::play::{Clientbound, SetPlayerTeam};
use mod_api::__private::game::{Fields, team_ref};
use mod_api::{
    EntityRef, PlayerRef, ScoreHolder, ScoreboardError, TeamCollisionRule, TeamColor,
    TeamColorSetting, TeamError, TeamNameTagVisibility, TeamRef,
};

enum Decoration {
    Prefix,
    Suffix,
}

/// Whether the scoreboard's save keeps `text` as it is: the disk writer empties an NBT string whose modified
/// UTF-8 form (U+0000 as two bytes, a character past the basic plane as a surrogate pair of three bytes each)
/// exceeds 65535 bytes, so a team or a holder named by it could not be loaded under that name; and the
/// team packet's own limit of 32767 UTF-16 units.
pub(super) fn saves_intact(text: &str) -> bool {
    // The team packet writes a name and a holder as strings of at most 32767 UTF-16 units; a longer one is
    // refused by the client, which then misses the team or the membership.
    if text.encode_utf16().count() > 32_767 {
        return false;
    }
    let encoded: usize = text
        .chars()
        .map(|c| match c as u32 {
            0 => 2,
            1..=0x7f => 1,
            0x80..=0x7ff => 2,
            0x800..=0xffff => 3,
            _ => 6,
        })
        .sum();
    encoded <= usize::from(u16::MAX)
}

/// The [`TeamColor`] a scoreboard team's stored colour name names.
pub(super) fn team_color_from_name(name: &str) -> Option<TeamColor> {
    Some(match name {
        "black" => TeamColor::Black,
        "dark_blue" => TeamColor::DarkBlue,
        "dark_green" => TeamColor::DarkGreen,
        "dark_aqua" => TeamColor::DarkAqua,
        "dark_red" => TeamColor::DarkRed,
        "dark_purple" => TeamColor::DarkPurple,
        "gold" => TeamColor::Gold,
        "gray" => TeamColor::Gray,
        "dark_gray" => TeamColor::DarkGray,
        "blue" => TeamColor::Blue,
        "green" => TeamColor::Green,
        "aqua" => TeamColor::Aqua,
        "red" => TeamColor::Red,
        "light_purple" => TeamColor::LightPurple,
        "yellow" => TeamColor::Yellow,
        "white" => TeamColor::White,
        _ => return None,
    })
}

/// One entity of an `Entity.isAlliedTo` check, with its `getTeam`.
#[derive(Clone, Copy)]
struct AllySide<'a> {
    target: Target,
    team: Option<&'a sb::Team>,
}

impl Game<'_> {
    /// The name of a team handle that still names a team: of this open of the world and on a server.
    fn live_team(&mut self, team: &TeamRef) -> Option<String> {
        if self.remote.is_some() || self.native_lifecycle.epoch()? != team.fields().epoch {
            return None;
        }
        self.load_scoreboard();
        let name = team.fields().name;
        self.score.board.team(name).map(|_| name.to_owned())
    }
    /// Team joins use the same holder keys as score writes and may mint an entity UUID.
    fn holder_key(&mut self, holder: &ScoreHolder) -> Option<String> {
        Some(self.score_holder_for_write(holder).ok()?.into_owned())
    }

    fn team_state(&self, handle: &TeamRef) -> Option<&sb::Team> {
        if self.native_lifecycle.epoch()? != handle.fields().epoch {
            return None;
        }
        self.score.board.team(handle.fields().name)
    }

    fn team_state_mut(&mut self, handle: &TeamRef) -> Option<&mut sb::Team> {
        let name = self.live_team(handle)?;
        self.score.board.team_mut(&name)
    }

    /// `Scoreboard.getPlayerTeam`: the team of that name, or None.
    pub(super) fn team(&self, name: &str) -> Option<TeamRef> {
        if self.remote.is_some() {
            return None;
        }
        let epoch = self.native_lifecycle.epoch()?;
        // The board loads with the world; a team no one has touched yet is read from it first.
        self.score.board.team(name)?;
        Some(team_ref(epoch, name.to_owned()))
    }
    /// `Scoreboard.addPlayerTeam`: a new team with no colour. `NameTaken` when it exists;
    /// `Unavailable` on a client and for a name that is empty, has a space or is one the saved
    /// scoreboard could not keep.
    pub(super) fn add_team(&mut self, name: &str) -> Result<TeamRef, TeamError> {
        if self.remote.is_some()
            || name.is_empty()
            || name.contains(char::is_whitespace)
            || !saves_intact(name)
        {
            return Err(TeamError::Unavailable);
        }
        let epoch = self
            .native_lifecycle
            .epoch()
            .ok_or(TeamError::Unavailable)?;
        self.load_scoreboard();
        if self.score.board.team(name).is_some() {
            return Err(TeamError::NameTaken);
        }
        self.score.board.add_team(name);
        Ok(team_ref(epoch, name.to_owned()))
    }
    /// `PlayerTeam.setColor`: true when the colour changed.
    pub(super) fn team_set_color(&mut self, team: TeamRef, color: Option<TeamColor>) -> bool {
        let Some(t) = self.team_state_mut(&team) else {
            return false;
        };
        let color = color.map(|color| color.name().to_owned());
        if t.color == color {
            return false;
        }
        t.color = color;
        true
    }
    /// `PlayerTeam.setSeeFriendlyInvisibles`: true when it changed.
    pub(super) fn team_set_see_friendly_invisibles(&mut self, team: TeamRef, on: bool) -> bool {
        let Some(t) = self.team_state_mut(&team) else {
            return false;
        };
        std::mem::replace(&mut t.see_friendly_invisibles, on) != on
    }

    fn set_team_decoration(
        &mut self,
        team: TeamRef,
        text: Text,
        decoration: Decoration,
    ) -> Result<bool, ScoreboardError> {
        if self.remote.is_some() || !self.is_logical_server() {
            return Err(ScoreboardError::Unavailable);
        }
        let t = self.team_state_mut(&team).ok_or(ScoreboardError::Stale)?;
        let value = text.component();
        let mut params = wire_team_parameters(t);
        let (field, parameter) = match decoration {
            Decoration::Prefix => (&mut t.prefix, &mut params.prefix),
            Decoration::Suffix => (&mut t.suffix, &mut params.suffix),
        };
        let tag = saved_component(&value)?;
        if *parameter == tag {
            return Ok(false);
        }
        *parameter = tag;
        // A joining player gets both components and the whole roster in a single frame.
        if !fits_frame(&Clientbound::SetPlayerTeam(SetPlayerTeam {
            name: t.name.clone(),
            method: 0,
            parameters: Some(params),
            players: t.players.iter().cloned().collect(),
        })) {
            return Err(ScoreboardError::NotEncodable);
        }
        *field = value;
        Ok(true)
    }

    pub(super) fn team_set_prefix(
        &mut self,
        team: TeamRef,
        prefix: Text,
    ) -> Result<bool, ScoreboardError> {
        self.set_team_decoration(team, prefix, Decoration::Prefix)
    }

    pub(super) fn team_set_suffix(
        &mut self,
        team: TeamRef,
        suffix: Text,
    ) -> Result<bool, ScoreboardError> {
        self.set_team_decoration(team, suffix, Decoration::Suffix)
    }

    pub(super) fn team_set_name_tag_visibility(
        &mut self,
        team: TeamRef,
        visibility: TeamNameTagVisibility,
    ) -> bool {
        let Some(t) = self.team_state_mut(&team) else {
            return false;
        };
        let value = match visibility {
            TeamNameTagVisibility::Always => sb::Visibility::Always,
            TeamNameTagVisibility::Never => sb::Visibility::Never,
            TeamNameTagVisibility::HideForOtherTeams => sb::Visibility::HideForOtherTeams,
            TeamNameTagVisibility::HideForOwnTeam => sb::Visibility::HideForOwnTeam,
            _ => return false,
        };
        std::mem::replace(&mut t.nametag_visibility, value) != value
    }

    pub(super) fn team_set_collision_rule(
        &mut self,
        team: TeamRef,
        rule: TeamCollisionRule,
    ) -> bool {
        let Some(t) = self.team_state_mut(&team) else {
            return false;
        };
        let value = match rule {
            TeamCollisionRule::Always => sb::CollisionRule::Always,
            TeamCollisionRule::Never => sb::CollisionRule::Never,
            TeamCollisionRule::PushOtherTeams => sb::CollisionRule::PushOtherTeams,
            TeamCollisionRule::PushOwnTeam => sb::CollisionRule::PushOwnTeam,
            _ => return false,
        };
        std::mem::replace(&mut t.collision_rule, value) != value
    }

    /// `Scoreboard.addPlayerToTeam`: `holder` leaves its team and joins `team`; Ok(false) when it
    /// is on that team already.
    pub(super) fn team_join(
        &mut self,
        team: TeamRef,
        holder: ScoreHolder,
    ) -> Result<bool, TeamError> {
        if self.remote.is_some() {
            return Err(TeamError::Unavailable);
        }
        let name = self.live_team(&team).ok_or(TeamError::Stale)?;
        let key = self.holder_key(&holder).ok_or(TeamError::UnknownHolder)?;
        if self
            .score
            .board
            .players_team(&key)
            .is_some_and(|current| current.name == name)
        {
            return Ok(false);
        }
        self.score.board.add_to_team(&key, &name);
        Ok(true)
    }
    /// `Scoreboard.removePlayerFromTeam`: true when `holder` was on `team`.
    pub(super) fn team_leave(&mut self, team: TeamRef, holder: ScoreHolder) -> bool {
        let Some(name) = self.live_team(&team) else {
            return false;
        };
        let Ok(Some(key)) = self.score_holder(&holder) else {
            return false;
        };
        if self
            .score
            .board
            .players_team(&key)
            .is_none_or(|current| current.name != name)
        {
            return false;
        }
        self.score.board.remove_from_team(&key)
    }
    /// `Scoreboard.removePlayerTeam`: true when the team existed.
    pub(super) fn team_remove(&mut self, team: TeamRef) -> bool {
        let Some(name) = self.live_team(&team) else {
            return false;
        };
        self.score.board.remove_team(&name);
        true
    }
    /// `PlayerTeam.setAllowFriendlyFire`: true when it changed.
    pub(super) fn team_set_friendly_fire(&mut self, team: TeamRef, on: bool) -> bool {
        let Some(t) = self.team_state_mut(&team) else {
            return false;
        };
        std::mem::replace(&mut t.allow_friendly_fire, on) != on
    }
    /// The scoreboard name of the local player on either side: this client's profile name, or
    /// the acting server player's name.
    fn local_scoreboard_name(&self) -> String {
        self.remote
            .as_ref()
            .filter(|remote| remote.logged_in)
            .map_or_else(
                || self.acting_player_name().to_owned(),
                |remote| remote.profile_name.clone(),
            )
    }
    /// The scoreboard name of a player handle: its profile or guest name. None for a stale or
    /// unavailable player.
    fn player_scoreboard_name(&self, player: PlayerRef) -> Option<String> {
        Some(match self.player_read_both(player)? {
            PlayerRead::Acting { .. } => self.local_scoreboard_name(),
            PlayerRead::Guest(guest) => guest.name.clone(),
        })
    }
    /// The team of an entity the scoreboard keys by its UUID string (`Entity.getScoreboardName`).
    fn uuid_team(&self, entity: EntityRef) -> Option<&sb::Team> {
        let uuid = self.entity_known_uuid(entity)?;
        self.score
            .board
            .players_team(&horizon_protocol::crypto::uuid_string(uuid))
    }
    /// The team an entity handle names now: `Some(Some(team))` on a team, `Some(None)` on no
    /// team, and None for a stale handle.
    fn entity_team_ref(&self, entity: EntityRef) -> Option<Option<&sb::Team>> {
        let target = self.native_entity_read_target(entity)?;
        Some(match target {
            Target::Player => {
                let name = self.local_scoreboard_name();
                self.score.board.players_team(&name)
            }
            Target::Guest(conn) => self
                .command_guest(conn)
                .and_then(|guest| self.score.board.players_team(&guest.name)),
            // The pet's fallback to its owner is `mob_team`'s; the UUID read covers a mob whose
            // UUID is not in the save's table yet.
            Target::Mob(id) => self.mob_team(id).or_else(|| self.uuid_team(entity)),
            _ => self.uuid_team(entity),
        })
    }
    /// `Entity.getTeam` / `TamableAnimal.getTeam`: the team an entity is on, else a tamed pet's
    /// root owner's. None when it is on no team and for a stale handle.
    pub(super) fn entity_team(&self, entity: EntityRef) -> Option<TeamRef> {
        let epoch = self.native_lifecycle.epoch()?;
        let team = self.entity_team_ref(entity)??;
        Some(team_ref(epoch, team.name.clone()))
    }
    /// `Entity.isAlliedTo`: the same entity, or either considers the other an ally. None for a
    /// stale handle.
    pub(super) fn entity_is_allied_to(&self, a: EntityRef, b: EntityRef) -> Option<bool> {
        let side = |entity| {
            Some(AllySide {
                target: self.native_entity_read_target(entity)?,
                team: self.entity_team_ref(entity)?,
            })
        };
        let (own, other) = (side(a)?, side(b)?);
        Some(a == b || self.considers_ally(own, other) || self.considers_ally(other, own))
    }
    /// `Entity.isAlliedTo` between two loaded mobs.
    pub(super) fn mobs_are_allied(&self, a: u32, b: u32) -> bool {
        self.targets_are_allied(Target::Mob(a), Target::Mob(b))
    }
    /// `Entity.isAlliedTo` between two loaded mobs or players.
    pub(super) fn targets_are_allied(&self, a: Target, b: Target) -> bool {
        let (own, other) = (self.ally_side(a), self.ally_side(b));
        a == b || self.considers_ally(own, other) || self.considers_ally(other, own)
    }
    /// The loaded entity with this UUID as one side of an ally check.
    fn ally_side_of(&self, uuid: [i32; 4]) -> Option<AllySide<'_>> {
        Some(self.ally_side(self.target_by_uuid(ints_uuid(uuid))?))
    }
    fn ally_side(&self, target: Target) -> AllySide<'_> {
        let team = match target {
            Target::Player => self.score.board.players_team(&self.local_scoreboard_name()),
            Target::Guest(conn) => self
                .command_guest(conn)
                .and_then(|guest| self.score.board.players_team(&guest.name)),
            Target::Mob(id) => self.mob_team(id),
            _ => None,
        };
        AllySide { target, team }
    }
    /// The mob a side of an ally check is.
    fn ally_mob(&self, side: AllySide<'_>) -> Option<&Mob> {
        let Target::Mob(id) = side.target else {
            return None;
        };
        self.mobs.iter().find(|m| m.id == id)
    }
    /// `me.considersEntityAsAlly(other)`: allied teams, and what `TamableAnimal`, `Allay`,
    /// `AbstractIllager` and `Evoker` override it with.
    fn considers_ally(&self, me: AllySide<'_>, other: AllySide<'_>) -> bool {
        let teams = sb::teams_allied(me.team, other.team);
        let Some(mob) = self.ally_mob(me) else {
            return teams;
        };
        let species = mob.species();
        if is_tamable(mob) {
            // A tamed pet asks its root owner; without one in the level, its own team.
            let root = self
                .tame_root_owner(mob)
                .and_then(|uuid| self.ally_side_of(uuid));
            return root.map_or(teams, |root| {
                root.target == other.target || self.considers_ally(root, other)
            });
        }
        if species == Species::Allay {
            let player = match other.target {
                Target::Player => self.player_uuid_of(self.lan_acting),
                Target::Guest(conn) => self.player_uuid_of(Some(conn)),
                _ => None,
            };
            return teams
                || player.is_some_and(|uuid| is_liked_player(mob, Some(Who::Player), uuid));
        }
        if !is_illager(species) {
            return teams;
        }
        let party = |side: AllySide<'_>| {
            let illager = self.ally_mob(side).is_some_and(|m| is_illager(m.species()));
            illager_considers(
                Party {
                    illager: true,
                    team: me.team,
                },
                Party {
                    illager,
                    team: side.team,
                },
            )
        };
        if party(other) || species != Species::Evoker {
            return party(other);
        }
        // An evoker's ally is also a vex whose owner is that evoker or its ally.
        self.ally_mob(other)
            .filter(|vex| vex.species() == Species::Vex)
            .and_then(|vex| self.vex_root_owner(vex))
            .is_some_and(|owner| owner.target == me.target || party(owner))
    }
    /// `Vex.getRootOwner` (`OwnableEntity`): the owner, followed through owners that are
    /// ownable themselves. None when the chain ends without an owner or loops.
    fn vex_root_owner<'a>(&'a self, vex: &'a Mob) -> Option<AllySide<'a>> {
        let mut seen = vec![vex.id];
        let mut owned = vex;
        loop {
            let owner = if owned.species() == Species::Vex && owned.extra.counter2 != 0 {
                let id = owned.extra.counter2 as u32;
                AllySide {
                    target: Target::Mob(id),
                    team: self.mob_team(id),
                }
            } else {
                self.ally_side_of(owned.extra.owner?)?
            };
            let Some(next) = self
                .ally_mob(owner)
                .filter(|m| m.species() == Species::Vex || is_tamable(m) || is_equine(m.species()))
            else {
                return Some(owner);
            };
            if seen.contains(&next.id) {
                return None;
            }
            seen.push(next.id);
            owned = next;
        }
    }
    /// `Scoreboard.getPlayersTeam`: the team of a holder, read without minting an entity UUID.
    pub(super) fn team_of(&self, holder: &ScoreHolder) -> Option<TeamRef> {
        if self.remote.is_some() {
            return None;
        }
        let epoch = self.native_lifecycle.epoch()?;
        let key = self.score_holder(holder).ok()??;
        let team = self.score.board.players_team(&key)?;
        Some(team_ref(epoch, team.name.clone()))
    }
    /// `PlayerTeam.canSeeFriendlyInvisibles` for a team handle on this client's scoreboard.
    pub(super) fn team_see_friendly_invisibles(&self, team: TeamRef) -> Option<bool> {
        Some(self.team_state(&team)?.see_friendly_invisibles)
    }
    /// `PlayerTeam.isAllowFriendlyFire`. None for a stale handle.
    pub(super) fn team_friendly_fire(&self, team: TeamRef) -> Option<bool> {
        Some(self.team_state(&team)?.allow_friendly_fire)
    }

    pub(super) fn team_prefix(&self, team: TeamRef) -> Option<Text> {
        Some(sb::comp_text(&self.team_state(&team)?.prefix))
    }

    pub(super) fn team_suffix(&self, team: TeamRef) -> Option<Text> {
        Some(sb::comp_text(&self.team_state(&team)?.suffix))
    }

    pub(super) fn team_name_tag_visibility(&self, team: TeamRef) -> Option<TeamNameTagVisibility> {
        Some(match self.team_state(&team)?.nametag_visibility {
            sb::Visibility::Always => TeamNameTagVisibility::Always,
            sb::Visibility::Never => TeamNameTagVisibility::Never,
            sb::Visibility::HideForOtherTeams => TeamNameTagVisibility::HideForOtherTeams,
            sb::Visibility::HideForOwnTeam => TeamNameTagVisibility::HideForOwnTeam,
        })
    }

    pub(super) fn team_collision_rule(&self, team: TeamRef) -> Option<TeamCollisionRule> {
        Some(match self.team_state(&team)?.collision_rule {
            sb::CollisionRule::Always => TeamCollisionRule::Always,
            sb::CollisionRule::Never => TeamCollisionRule::Never,
            sb::CollisionRule::PushOtherTeams => TeamCollisionRule::PushOtherTeams,
            sb::CollisionRule::PushOwnTeam => TeamCollisionRule::PushOwnTeam,
        })
    }

    /// `PlayerTeam.getColor`. None for a stale handle.
    pub(super) fn team_color(&self, team: TeamRef) -> Option<TeamColorSetting> {
        let existing = self.team_state(&team)?;
        Some(
            existing
                .color
                .as_deref()
                .and_then(team_color_from_name)
                .map_or(TeamColorSetting::Uncolored, TeamColorSetting::Color),
        )
    }
    /// `Entity.isInvisibleTo`: whether `entity` is invisible to `viewer`, including the
    /// spectator and friendly-invisibility team rules. None for a stale entity or viewer.
    pub(super) fn entity_is_invisible_to(
        &self,
        entity: EntityRef,
        viewer: PlayerRef,
    ) -> Option<bool> {
        let target = self.native_entity_read_target(entity)?;
        let invisible = match target {
            Target::Player => {
                self.potions.effects.get("invisibility").is_some()
                    || self
                        .remote
                        .as_ref()
                        .is_some_and(|remote| remote.logged_in && remote.own_invisible)
            }
            Target::Guest(conn) => self
                .command_guest(conn)?
                .effects
                .get("invisibility")
                .is_some(),
            Target::Mob(id) => self.mobs.iter().find(|m| m.id == id)?.is_invisible(),
            Target::Stand(id) => self.armor_stands.iter().find(|s| s.id == id)?.invisible,
            Target::Frame(id) => self.item_frames.iter().find(|f| f.id == id)?.invisible,
            _ => return None,
        };
        let spectator = self.player_is_spectator(viewer)?;
        let viewer_name = self.player_scoreboard_name(viewer)?;
        let viewer_team = self.score.board.players_team(&viewer_name);
        let own_team = self.entity_team_ref(entity)?;
        Some(sb::invisible_to(
            own_team,
            viewer_team,
            spectator,
            invisible,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_guest_turn_tests::with_guests;
    use horizon_client::mobs::Mob;
    use horizon_core::geometry::Vec3;
    use mod_api::{EntityRef, ScoreHolder, TeamColor, TeamColorSetting, TeamError, WorldEpoch};

    /// A team's see-friendly-invisibles option is set in the world's scoreboard; the same value
    /// again, and a removed team, change nothing.
    #[test]
    #[ignore = "daily"]
    fn see_friendly_invisibles_is_kept_in_the_worlds_scoreboard() {
        with_guests(|game| {
            game.load_scoreboard();
            let team = game.add_team("ghosts").unwrap();
            assert!(
                game.score
                    .board
                    .team("ghosts")
                    .unwrap()
                    .see_friendly_invisibles
            );
            assert!(!game.team_set_see_friendly_invisibles(team.clone(), true));
            assert!(game.team_set_see_friendly_invisibles(team.clone(), false));
            assert!(!game.team_set_see_friendly_invisibles(team.clone(), false));
            assert!(
                !game
                    .score
                    .board
                    .team("ghosts")
                    .unwrap()
                    .see_friendly_invisibles
            );
            assert!(game.team_remove(team.clone()));
            assert!(
                !game.team_set_see_friendly_invisibles(team, true),
                "a removed team is stale"
            );
        });
    }
    /// Teams are made, coloured, joined, left and removed in the world's scoreboard, which
    /// the next tick's sync sends to the players; refused input changes nothing.
    #[test]
    #[ignore = "daily"]
    fn teams_are_kept_in_the_worlds_scoreboard() {
        with_guests(|game| {
            game.load_scoreboard();
            let red = game.add_team("red").unwrap();
            assert_eq!(game.add_team("red"), Err(TeamError::NameTaken));
            assert_eq!(game.team("red"), Some(red.clone()));
            assert!(game.team("blue").is_none());
            assert_eq!(game.add_team("two words"), Err(TeamError::Unavailable));
            // a name the packet or the saved scoreboard could not carry is refused; one at the limit is kept
            assert_eq!(
                game.add_team(&"a".repeat(32_768)),
                Err(TeamError::Unavailable)
            );
            assert_eq!(
                game.add_team(&"\u{1F600}".repeat(16_384)),
                Err(TeamError::Unavailable)
            );
            assert!(game.add_team(&"b".repeat(32_767)).is_ok());
            // colours: a change is true, the same colour again is not
            assert!(game.team_set_color(red.clone(), Some(TeamColor::Red)));
            assert_eq!(
                game.score.board.team("red").unwrap().color.as_deref(),
                Some("red")
            );
            assert!(!game.team_set_color(red.clone(), Some(TeamColor::Red)));
            assert!(game.team_set_color(red.clone(), None));
            assert_eq!(game.score.board.team("red").unwrap().color, None);
            // holders
            let guest = ScoreHolder::Name("guest12".into());
            assert_eq!(game.team_join(red.clone(), guest.clone()), Ok(true));
            assert_eq!(
                game.team_join(red.clone(), guest.clone()),
                Ok(false),
                "already on that team"
            );
            let a = game.player(12).unwrap();
            assert_eq!(
                game.team_join(red.clone(), ScoreHolder::Player(a)),
                Ok(false),
                "a player is keyed by name"
            );
            for bad in ["", &"h".repeat(32_768)] {
                assert_eq!(
                    game.team_join(red.clone(), ScoreHolder::Name(bad.to_owned())),
                    Err(TeamError::UnknownHolder)
                );
            }
            assert_eq!(
                game.score.board.players_team("guest12").unwrap().name,
                "red"
            );
            assert!(!game.team_leave(red.clone(), ScoreHolder::Name("guest13".into())));
            assert!(game.team_leave(red.clone(), guest.clone()));
            assert!(!game.team_leave(red.clone(), guest));
            assert_eq!(
                game.team_join(red.clone(), ScoreHolder::Name("guest13".into())),
                Ok(true)
            );
            assert!(game.team_remove(red.clone()));
            assert!(game.score.board.players_team("guest13").is_none());
            assert!(!game.team_remove(red.clone()), "a removed team is stale");
            assert_eq!(
                game.team_join(red, ScoreHolder::Name("guest13".into())),
                Err(TeamError::Stale)
            );
        });
    }
    /// Entity team and ally reads follow the scoreboard's holders and teams; a stale handle
    /// reads nothing and the same entity is allied to itself.
    #[test]
    #[ignore = "daily"]
    fn entity_teams_and_allies_are_read_from_the_scoreboard() {
        with_guests(|game| {
            game.load_scoreboard();
            let red = game.add_team("red").unwrap();
            let blue = game.add_team("blue").unwrap();
            let a = game.player(12).unwrap();
            let b = game.player(13).unwrap();
            assert_eq!(
                game.team_join(red.clone(), ScoreHolder::Player(a)),
                Ok(true)
            );
            assert_eq!(
                game.team_join(blue.clone(), ScoreHolder::Player(b)),
                Ok(true)
            );
            assert_eq!(game.entity_team(a.entity()), Some(red.clone()));
            assert_eq!(game.entity_team(b.entity()), Some(blue.clone()));
            assert_eq!(game.entity_is_allied_to(a.entity(), a.entity()), Some(true));
            assert_eq!(
                game.entity_is_allied_to(a.entity(), b.entity()),
                Some(false)
            );
            assert_eq!(
                game.team_join(red.clone(), ScoreHolder::Player(b)),
                Ok(true)
            );
            assert_eq!(game.entity_is_allied_to(a.entity(), b.entity()), Some(true));
            assert_eq!(game.entity_is_allied_to(b.entity(), a.entity()), Some(true));

            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(300001, zombie.clone(), Vec3::ZERO, 0.0));
            game.mobs.push(Mob::new(300002, zombie, Vec3::ZERO, 0.0));
            game.persist.uuids.insert(300001, [1, 2, 3, 4]);
            game.persist.uuids.insert(300002, [5, 6, 7, 8]);
            let mob = game.entity(300001).unwrap();
            let other = game.entity(300002).unwrap();
            // A mob is keyed by its UUID string; an unteamed mob has no team but is allied to itself.
            assert_eq!(game.entity_team(mob), None);
            assert_eq!(game.entity_is_allied_to(mob, mob), Some(true));
            assert_eq!(game.entity_is_allied_to(mob, other), Some(false));
            assert_eq!(
                game.team_join(red.clone(), ScoreHolder::Entity(mob)),
                Ok(true)
            );
            assert_eq!(game.entity_team(mob), Some(red.clone()));
            assert_eq!(game.entity_is_allied_to(mob, a.entity()), Some(true));
            assert_eq!(game.entity_is_allied_to(mob, other), Some(false));
            assert_eq!(game.team_of(&ScoreHolder::Entity(mob)), Some(red.clone()));
            let stale = EntityRef::new(WorldEpoch::new(mob.epoch().get() + 1), mob.id());
            assert_eq!(game.entity_team(stale), None);
            assert_eq!(game.entity_is_allied_to(stale, mob), None);
            assert_eq!(game.entity_is_allied_to(mob, stale), None);
            assert_eq!(game.team_of(&ScoreHolder::Entity(stale)), None);
            assert!(game.team_remove(red.clone()));
            assert_eq!(game.entity_team(a.entity()), None);
            assert_eq!(
                game.entity_is_allied_to(a.entity(), b.entity()),
                Some(false)
            );
        });
    }
    /// `Entity.considersEntityAsAlly`'s overrides ally entities without a team, in both orders.
    #[test]
    #[ignore = "daily"]
    fn pets_allays_and_illagers_are_allied_as_vanilla_says() {
        with_guests(|game| {
            game.load_scoreboard();
            let a = game.player(12).unwrap();
            let b = game.player(13).unwrap();
            let words = horizon_client::lan::playerdata::uuid_ints(a.uuid());
            let spawn = |game: &mut super::Game<'_>, id: u32, kind: &str| {
                let kind = game.res.mob_types().get(kind).unwrap().clone();
                game.mobs.push(Mob::new(id, kind, Vec3::ZERO, 0.0));
                game.persist.uuids.insert(id, [id as i32, 0, 0, 1]);
                game.entity(id).unwrap()
            };
            fn mob<'a>(game: &'a mut super::Game<'_>, of: EntityRef) -> &'a mut Mob {
                game.mobs.iter_mut().find(|m| m.id == of.id()).unwrap()
            }
            let allied = |game: &super::Game<'_>, a: EntityRef, b: EntityRef| {
                let there = game.entity_is_allied_to(a, b).unwrap();
                assert_eq!(game.entity_is_allied_to(b, a), Some(there), "either order");
                there
            };

            // A tamed wolf and its owner; not another player, and not before it is tamed.
            let wolf = spawn(game, 300011, "minecraft:wolf");
            let pup = spawn(game, 300012, "minecraft:wolf");
            mob(game, wolf).extra.owner = Some(words);
            assert!(!allied(game, wolf, a.entity()), "not tamed");
            mob(game, wolf).extra.tame = true;
            assert!(allied(game, wolf, a.entity()));
            assert!(!allied(game, wolf, b.entity()));
            // Two pets of one owner are allied through the owner's team only.
            mob(game, pup).extra.owner = Some(words);
            mob(game, pup).extra.tame = true;
            assert!(!allied(game, wolf, pup));
            let team = game.add_team("pack").unwrap();
            game.team_join(team.clone(), ScoreHolder::Player(a))
                .unwrap();
            assert!(allied(game, wolf, pup));
            assert!(game.team_remove(team));
            // An owner who is not in the level leaves the wolf its own team.
            mob(game, pup).extra.owner = Some([7, 7, 7, 7]);
            assert!(!allied(game, pup, a.entity()));

            // An allay and the player it likes.
            let allay = spawn(game, 300013, "minecraft:allay");
            assert!(!allied(game, allay, a.entity()));
            mob(game, allay).extra.tame = true;
            mob(game, allay).extra.owner = Some(words);
            assert!(allied(game, allay, a.entity()));
            assert!(!allied(game, allay, b.entity()));
            // It does not take that player's team.
            let friends = game.add_team("friends").unwrap();
            game.team_join(friends.clone(), ScoreHolder::Player(a))
                .unwrap();
            assert_eq!(game.entity_team(allay), None);
            assert!(game.team_remove(friends));

            // Illagers without teams, and an evoker's vex.
            let evoker = spawn(game, 300014, "minecraft:evoker");
            let other = spawn(game, 300015, "minecraft:evoker");
            let vindicator = spawn(game, 300016, "minecraft:vindicator");
            let vex = spawn(game, 300017, "minecraft:vex");
            let zombie = spawn(game, 300018, "minecraft:zombie");
            assert!(allied(game, evoker, vindicator));
            assert!(!allied(game, evoker, zombie));
            assert!(!allied(game, evoker, vex), "nobody's vex");
            mob(game, vex).extra.counter2 = evoker.id() as i32;
            assert!(allied(game, evoker, vex));
            assert!(allied(game, other, vex), "the vex of an ally");
            assert!(!allied(game, vindicator, vex), "only an evoker asks");
            // A vex's vex: the root owner counts, not the direct one.
            let minion = spawn(game, 300019, "minecraft:vex");
            mob(game, minion).extra.counter2 = vex.id() as i32;
            assert!(allied(game, evoker, minion));
            // A team on one side ends the illagers' own rule.
            let raid = game.add_team("raid").unwrap();
            game.team_join(raid, ScoreHolder::Entity(vindicator))
                .unwrap();
            assert!(!allied(game, evoker, vindicator));
        });
    }
    /// A holder's team is read without minting a UUID, refused for bad holders; friendly fire
    /// and colour are read back from the team the world's scoreboard keeps.
    #[test]
    #[ignore = "daily"]
    fn team_of_and_friendly_fire_follow_the_worlds_scoreboard() {
        with_guests(|game| {
            game.load_scoreboard();
            let team = game.add_team("party").unwrap();
            let a = game.player(12).unwrap();
            let b = game.player(13).unwrap();
            assert_eq!(game.team_of(&ScoreHolder::Player(a)), None);
            assert_eq!(
                game.team_join(team.clone(), ScoreHolder::Player(a)),
                Ok(true)
            );
            assert_eq!(
                game.team_join(team.clone(), ScoreHolder::Player(b)),
                Ok(true)
            );
            assert_eq!(game.team_of(&ScoreHolder::Player(a)), Some(team.clone()));
            assert_eq!(
                game.team_of(&ScoreHolder::Name("guest12".into())),
                Some(team.clone())
            );
            assert_eq!(game.team_of(&ScoreHolder::Name("".into())), None);
            assert_eq!(game.team_of(&ScoreHolder::Name("nobody".into())), None);
            let other = mod_api::__private::game::player_ref(
                EntityRef::new(
                    WorldEpoch::new(a.entity().epoch().get() + 1),
                    a.entity().id(),
                ),
                a.uuid(),
            );
            assert_eq!(game.team_of(&ScoreHolder::Player(other)), None);

            // The colour is read from the team.
            let uncolored = Some(TeamColorSetting::Uncolored);
            assert_eq!(game.team_color(team.clone()), uncolored);
            assert!(game.team_set_color(team.clone(), Some(TeamColor::Gold)));
            assert_eq!(
                game.team_color(team.clone()),
                Some(TeamColorSetting::Color(TeamColor::Gold))
            );
            assert!(game.team_set_color(team.clone(), None));
            assert_eq!(game.team_color(team.clone()), uncolored);

            // Friendly fire: a new team allows it; the flag really drives ally damage.
            assert_eq!(
                game.entity_entities_team_damage_allowed(a.entity(), b.entity()),
                Some(true)
            );
            assert_eq!(game.team_friendly_fire(team.clone()), Some(true));
            assert!(!game.team_set_friendly_fire(team.clone(), true));
            assert!(game.team_set_friendly_fire(team.clone(), false));
            assert!(!game.team_set_friendly_fire(team.clone(), false));
            assert_eq!(game.team_friendly_fire(team.clone()), Some(false));
            assert_eq!(
                game.entity_entities_team_damage_allowed(a.entity(), b.entity()),
                Some(false)
            );
            assert!(game.team_set_friendly_fire(team.clone(), true));
            assert_eq!(
                game.entity_entities_team_damage_allowed(a.entity(), b.entity()),
                Some(true)
            );
            assert!(game.team_remove(team.clone()));
            assert!(!game.team_set_friendly_fire(team.clone(), false));
            assert_eq!(game.team_of(&ScoreHolder::Player(a)), None);
            assert_eq!(game.team_friendly_fire(team.clone()), None);
            assert_eq!(game.team_color(team), None);
        });
    }
    /// Client team and invisibility reads follow `Entity.isInvisibleTo` and
    /// `PlayerTeam.canSeeFriendlyInvisibles`.
    #[test]
    #[ignore = "daily"]
    fn client_team_and_invisible_to_follow_vanilla_team_rules() {
        with_guests(|game| {
            game.load_scoreboard();
            let team = game.add_team("ghosts").unwrap();
            assert_eq!(game.team_see_friendly_invisibles(team.clone()), Some(true));
            let a = game.player(12).unwrap();
            let b = game.player(13).unwrap();
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut mob = Mob::new(300003, zombie, Vec3::ZERO, 0.0);
            mob.invisible = true;
            game.mobs.push(mob);
            game.persist.uuids.insert(300003, [9, 9, 9, 9]);
            let mob = game.entity(300003).unwrap();
            // Invisible and unteamed: hidden from a non-spectator viewer.
            assert_eq!(game.entity_is_invisible_to(mob, a), Some(true));
            assert_eq!(game.entity_team(mob), None);
            assert_eq!(
                game.team_join(
                    team.clone(),
                    ScoreHolder::Name(horizon_client::save::uuid_text([9, 9, 9, 9]))
                ),
                Ok(true)
            );
            assert_eq!(
                game.team_join(team.clone(), ScoreHolder::Player(a)),
                Ok(true)
            );
            assert_eq!(game.entity_team(mob), Some(team.clone()));
            // Same team that sees friendly invisibles: visible to the teammate.
            assert_eq!(game.entity_is_invisible_to(mob, a), Some(false));
            // A viewer on another team still cannot see it.
            assert_eq!(game.entity_is_invisible_to(mob, b), Some(true));
            // With the team option off, the invisible teammate is hidden again.
            assert!(game.team_set_see_friendly_invisibles(team.clone(), false));
            assert_eq!(game.team_see_friendly_invisibles(team.clone()), Some(false));
            assert_eq!(game.entity_is_invisible_to(mob, a), Some(true));
            // A spectator sees any entity, invisible or not.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |guest| guest.game_mode = 3)
                .unwrap();
            assert_eq!(game.entity_is_invisible_to(mob, a), Some(false));
            game.mobs
                .iter_mut()
                .find(|m| m.id == 300003)
                .unwrap()
                .invisible = false;
            assert_eq!(game.entity_is_invisible_to(mob, a), Some(false));
            // Stale handles read nothing.
            let stale = EntityRef::new(WorldEpoch::new(mob.epoch().get() + 1), mob.id());
            assert_eq!(game.entity_is_invisible_to(stale, a), None);
            let stale_viewer = mod_api::__private::game::player_ref(
                EntityRef::new(
                    WorldEpoch::new(a.entity().epoch().get() + 1),
                    a.entity().id(),
                ),
                a.uuid(),
            );
            assert_eq!(game.entity_is_invisible_to(mob, stale_viewer), None);
            assert!(game.team_remove(team.clone()));
            assert_eq!(game.team_see_friendly_invisibles(team), None);
        });
    }
}
