//! A server guest creates the board. The client guest sees it only after normal packet sync.
use mod_api::{
    ClientHost, DisplaySlot, ObjectiveRenderType, ScoreEntry, ScoreHolder, ScoreboardError,
    ServerHost, TeamCollisionRule, TeamColor, TeamNameTagVisibility, Text,
};

const SLOT: DisplaySlot = DisplaySlot::TeamSidebar(TeamColor::DarkBlue);

pub fn server_started(host: &mut dyn ServerHost) {
    let old = host.add_objective("probe", "dummy").unwrap();
    let stale = ScoreEntry::new(old, ScoreHolder::Name("guest12".into()));
    old.remove(host).unwrap();
    let objective = host.add_objective("probe", "dummy").unwrap();
    assert_eq!(host.objective("probe"), Some(objective));
    assert!(host.objectives().contains(&objective));
    assert_eq!(host.set_score(&stale, 7), Err(ScoreboardError::Stale));
    objective
        .set_display_name(host, Text::literal("Race"))
        .unwrap();
    objective
        .set_render_type(host, ObjectiveRenderType::Hearts)
        .unwrap();
    objective.set_display_auto_update(host, true).unwrap();
    assert!(objective.settings(host).unwrap().display_auto_update);
    let entry = ScoreEntry::new(objective, ScoreHolder::Name("guest12".into()));
    assert_eq!(host.score_value(&entry), Ok(None));
    host.set_score(&entry, 0).unwrap();
    assert_eq!(host.score_value(&entry), Ok(Some(0)));
    assert_eq!(host.reset_score(&entry), Ok(true));
    assert_eq!(host.change_score(&entry, 19), Ok(19));
    assert_eq!(host.set_display_objective(SLOT, Some(objective)), Ok(true));
    assert_eq!(host.display_objective(SLOT), Some(objective));
    let rows = host.scoreboard_scores(objective).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].holder.as_str(), rows[0].value), ("guest12", 19));
    let team = host.add_team("racers").unwrap();
    assert_eq!(
        host.team_set_prefix(team.clone(), Text::literal("[R] ")),
        Ok(true)
    );
    assert_eq!(
        host.team_set_suffix(team.clone(), Text::literal("!")),
        Ok(true)
    );
    let visibility = TeamNameTagVisibility::HideForOtherTeams;
    let rule = TeamCollisionRule::PushOwnTeam;
    assert!(host.team_set_name_tag_visibility(team.clone(), visibility));
    assert!(host.team_set_collision_rule(team.clone(), rule));
    assert_eq!(team.clone().prefix(host).unwrap().unwrap().plain(), "[R] ");
    assert_eq!(team.clone().suffix(host).unwrap().unwrap().plain(), "!");
    assert_eq!(team.clone().name_tag_visibility(host), Some(visibility));
    assert_eq!(team.collision_rule(host), Some(rule));
    host.change_score(&entry, 4).unwrap();
}

pub fn client_score(host: &dyn ClientHost) -> i32 {
    let board = host.client_scoreboard().unwrap();
    let objective = board.display_objective(SLOT).unwrap();
    assert_eq!(objective.name, "probe");
    assert_eq!(objective.display_name.plain(), "Race");
    assert_eq!(objective.render_type, ObjectiveRenderType::Hearts);
    objective.score("guest12").unwrap().value
}
