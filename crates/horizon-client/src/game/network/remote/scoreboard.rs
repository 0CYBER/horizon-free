//! Scoreboard objectives and teams from the server.

use super::*;

impl Game<'_> {
    /// `handleAddObjective`: add, remove or change an objective. A server
    /// past the objective count/byte caps (`MAX_OBJECTIVES`,
    /// `MAX_SCOREBOARD_BYTES`) ends the connection.
    pub(super) fn remote_objective_body(&mut self, p: play::SetObjective) -> Result<()> {
        use horizon_client::scoreboard::{
            MAX_SCOREBOARD_BYTES, RenderType, tag_to_json,
        };
        let board = &mut self.score.board;
        match (p.method, p.display) {
            (1, _) => board.remove_objective(&p.name),
            (method, Some((name, render, format))) => {
                let render = if render == 1 {
                    RenderType::Hearts
                } else {
                    RenderType::Integer
                };
                let format = format.as_ref().map(number_format);
                if method == 0 {
                    let existed = board.objective(&p.name).is_some();
                    if !board.try_add_objective(
                        &p.name,
                        "dummy",
                        tag_to_json(&name),
                        render,
                        false,
                        format,
                    ) && !existed
                    {
                        return Err(
                            "server exceeded the scoreboard objective limits".into()
                        );
                    }
                } else if let Some(o) = board.objective_mut(&p.name) {
                    o.display_name = tag_to_json(&name);
                    o.render_type = render;
                    o.number_format = format;
                }
                if board.state_bytes() > MAX_SCOREBOARD_BYTES {
                    return Err("server exceeded the scoreboard size limits".into());
                }
            }
            _ => {}
        }
        Ok(())
    }
    /// `handleSetPlayerTeamPacket`. A server past the team count/byte caps
    /// (`MAX_TEAMS`, `MAX_SCOREBOARD_BYTES`) ends the connection.
    pub(super) fn remote_team_body(&mut self, p: play::SetPlayerTeam) -> Result<()> {
        use horizon_client::scoreboard::{
            CollisionRule, MAX_SCOREBOARD_BYTES, Visibility, tag_to_json,
        };
        let board = &mut self.score.board;
        if p.method == 1 {
            board.remove_team(&p.name);
            return Ok(());
        }
        if p.method == 0 && board.try_add_team(&p.name).is_none() {
            return Err("server exceeded the scoreboard team limits".into());
        }
        // Vanilla's `ClientPacketListener.handleSetPlayerTeamPacket` returns
        // early for a non-ADD action naming an unknown team. Without this,
        // method 3 would call `add_to_team` for a team that does not exist.
        if p.method != 0 && board.team(&p.name).is_none() {
            return Ok(());
        }
        if let Some(params) = &p.parameters
            && let Some(team) = board.team_mut(&p.name)
        {
            team.display_name = tag_to_json(&params.display_name);
            team.prefix = tag_to_json(&params.prefix);
            team.suffix = tag_to_json(&params.suffix);
            team.color = params
                .color
                .and_then(|c| horizon_client::text::COLORS.get(c as usize))
                .map(|c| c.1.to_owned());
            team.allow_friendly_fire = params.options & 1 != 0;
            team.see_friendly_invisibles = params.options & 2 != 0;
            team.nametag_visibility = Visibility::ALL
                .get(params.name_tag_visibility as usize)
                .copied()
                .unwrap_or(Visibility::Always);
            team.collision_rule = CollisionRule::ALL
                .get(params.collision_rule as usize)
                .copied()
                .unwrap_or(CollisionRule::Always);
        }
        match p.method {
            0 | 3 => {
                for player in &p.players {
                    board.add_to_team(player, &p.name);
                }
            }
            // Scoreboard.removePlayerFromTeam: only out of this team (vanilla
            // throws for a player in another one).
            4 => {
                for player in &p.players {
                    if board.players_team(player).is_some_and(|t| t.name == p.name) {
                        board.remove_from_team(player);
                    }
                }
            }
            _ => {}
        }
        if board.state_bytes() > MAX_SCOREBOARD_BYTES {
            return Err("server exceeded the scoreboard size limits".into());
        }
        Ok(())
    }
}
