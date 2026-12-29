//! What one copy of a [`Scoreboard`] changed, as operations another copy can take in (docs/server-levels.md#the-global-tick).
//!
//! With regions on, the server's board is the one the global tick holds. A region reads a snapshot of it and its
//! commands and players change the region's own copy; at the end of the region's tick [`diff`] finds what changed
//! since the snapshot and the global tick [`apply`]s it to its board. Two regions may change the same thing in one
//! tick, so each operation says how it changed, not only what it became:
//!
//! - a score is sent as how far it moved (`delta`): two regions that each add 1 to a score leave it 2 higher, and a
//!   region's `set` is the move from the value it read. Its lock, display and number format are the last writer's;
//! - an objective's, a team's and a display slot's settings are the last writer's, and so is which team a holder is on;
//! - a removal (an objective, a team, a score reset) wins over another region's change made in the same tick.
use super::{Objective, Scoreboard, Team};
use std::collections::BTreeSet;

/// One change to a board.
#[derive(Clone, Debug, PartialEq)]
pub enum BoardOp {
    /// An objective made, preserving its identity across copies.
    Objective(Objective),
    /// A remove followed by a creation. Do not combine two competing replacements.
    ObjectiveReplaced(Objective),
    /// Settings of an existing objective. A late edit must not recreate it.
    ObjectiveEdited(Objective),
    ObjectiveRemoved {
        name: String,
        instance: u64,
    },
    /// Assign this objective instance or, for a clear, forget this instance only.
    Display {
        slot: String,
        objective: String,
        instance: u64,
        show: bool,
    },
    /// The score of `holder` in `objective` moved by `delta` (from 0 when `created`: the score was missing). The
    /// other fields are set when they changed (always for a created score).
    Score {
        holder: String,
        objective: String,
        instance: u64,
        created: bool,
        delta: i32,
        locked: Option<bool>,
        display: Option<Option<super::Comp>>,
        number_format: Option<Option<super::NumberFormat>>,
    },
    ScoreReset {
        holder: String,
        objective: String,
        instance: u64,
    },
    /// A team made, or its settings changed: everything but its members, which are [`BoardOp::Member`]s.
    Team {
        settings: Team,
        created: bool,
    },
    TeamRemoved(String),
    /// The holder is on `team` now, or on none.
    Member {
        holder: String,
        team: Option<String>,
    },
}

/// Whether two teams' settings are the same, members aside.
fn same_settings(a: &Team, b: &Team) -> bool {
    a.name == b.name
        && a.display_name == b.display_name
        && a.color == b.color
        && a.allow_friendly_fire == b.allow_friendly_fire
        && a.see_friendly_invisibles == b.see_friendly_invisibles
        && a.prefix == b.prefix
        && a.suffix == b.suffix
        && a.nametag_visibility == b.nametag_visibility
        && a.death_message_visibility == b.death_message_visibility
        && a.collision_rule == b.collision_rule
}

/// What `now` changed since `base`, in an order [`apply`] can follow: objectives before the scores and slots that
/// name them, teams before their members.
pub fn diff(base: &Scoreboard, now: &Scoreboard) -> Vec<BoardOp> {
    let mut ops = Vec::new();
    if base.same_snapshot(now) {
        return ops;
    }
    let mut replaced = BTreeSet::new();
    for o in &base.objectives {
        if now
            .objective(&o.name)
            .is_none_or(|n| n.instance != o.instance)
        {
            ops.push(BoardOp::ObjectiveRemoved {
                name: o.name.clone(),
                instance: o.instance,
            });
            replaced.insert(o.name.as_str());
        }
    }
    for o in &now.objectives {
        match base.objective(&o.name) {
            Some(b) if b.instance == o.instance => {
                if b != o {
                    ops.push(BoardOp::ObjectiveEdited(o.clone()));
                }
            }
            Some(_) => ops.push(BoardOp::ObjectiveReplaced(o.clone())),
            None => ops.push(BoardOp::Objective(o.clone())),
        }
    }
    let slots: BTreeSet<&String> = base.display.keys().chain(now.display.keys()).collect();
    for slot in slots {
        let was = base.display_objective(slot);
        let is = now.display_objective(slot);
        if was.map(Objective::instance) != is.map(Objective::instance)
            && let Some(changed) = is.or(was)
        {
            ops.push(BoardOp::Display {
                slot: slot.clone(),
                objective: changed.name.clone(),
                instance: changed.instance,
                show: is.is_some(),
            });
        }
    }
    for (holder, scores) in &now.scores {
        let before = base.scores.get(holder);
        for (objective, s) in scores {
            let b = before
                .and_then(|m| m.get(objective))
                .filter(|_| !replaced.contains(objective.as_str()));
            if b == Some(s) {
                continue;
            }
            let Some(o) = now.objective(objective) else {
                continue;
            };
            let created = b.is_none();
            let (value, locked, display, format) = match b {
                Some(b) => (
                    b.value,
                    Some(b.locked),
                    Some(&b.display),
                    Some(&b.number_format),
                ),
                None => (0, None, None, None),
            };
            ops.push(BoardOp::Score {
                holder: holder.clone(),
                objective: objective.clone(),
                instance: o.instance,
                created,
                delta: s.value.wrapping_sub(value),
                locked: (locked != Some(s.locked)).then_some(s.locked),
                display: (display != Some(&s.display)).then(|| s.display.clone()),
                number_format: (format != Some(&s.number_format)).then(|| s.number_format.clone()),
            });
        }
    }
    for (holder, scores) in &base.scores {
        let after = now.scores.get(holder);
        for objective in scores.keys() {
            // An objective removed takes its scores with it: its removal says so.
            if after.is_none_or(|m| !m.contains_key(objective))
                && !replaced.contains(objective.as_str())
                && let Some(o) = now.objective(objective)
            {
                ops.push(BoardOp::ScoreReset {
                    holder: holder.clone(),
                    objective: objective.clone(),
                    instance: o.instance,
                });
            }
        }
    }
    for t in &base.teams {
        if now.team(&t.name).is_none() {
            ops.push(BoardOp::TeamRemoved(t.name.clone()));
        }
    }
    for t in &now.teams {
        let before = base.team(&t.name);
        if before.is_none_or(|b| !same_settings(b, t)) {
            let mut settings = t.clone();
            settings.players = Default::default();
            ops.push(BoardOp::Team {
                settings,
                created: before.is_none(),
            });
        }
    }
    let members: BTreeSet<&str> = base.team_members().chain(now.team_members()).collect();
    for holder in members {
        let was = base.team_of.get(holder);
        let is = now.team_of.get(holder);
        // A team removed takes its members with it: its removal says so.
        if was != is && (is.is_some() || was.is_some_and(|t| now.team(t).is_some())) {
            ops.push(BoardOp::Member {
                holder: holder.to_owned(),
                team: is.cloned(),
            });
        }
    }
    ops
}

/// Settings are last-writer-wins, but edits must keep every live handle.
fn apply_settings(current: &mut Objective, incoming: &Objective) {
    current.display_name.clone_from(&incoming.display_name);
    current.render_type = incoming.render_type;
    current.display_auto_update = incoming.display_auto_update;
    current.number_format.clone_from(&incoming.number_format);
}

/// Takes in one change another copy of the board made. A change to something this board no longer has (a score
/// of an objective removed here meanwhile, a member of a team removed) is dropped: the removal won.
pub fn apply(board: &mut Scoreboard, op: &BoardOp) {
    match op {
        BoardOp::Objective(o) => {
            // Both regions started without this name. Keep the first identity
            // and accept the second region's dependent ops, even in a later
            // message sent before it saw the global board.
            if let Some(current) = board.objective_mut(&o.name) {
                if current.criteria == o.criteria && !current.has_instance(o.instance) {
                    current.concurrent_instances.push(o.instance);
                    apply_settings(current, o);
                }
            } else {
                board.insert_objective(o.clone());
            }
        }
        BoardOp::ObjectiveReplaced(o) => {
            board.insert_objective(o.clone());
        }
        BoardOp::ObjectiveEdited(o) => {
            if let Some(current) = board.objective_mut(&o.name)
                && current.has_instance(o.instance)
            {
                apply_settings(current, o);
            }
        }
        BoardOp::ObjectiveRemoved { name, instance } => {
            if board
                .objective(name)
                .is_some_and(|o| o.has_instance(*instance))
            {
                board.remove_objective(name);
            }
        }
        BoardOp::Display {
            slot,
            objective,
            instance,
            show,
        } => {
            // Slot writes are last-writer-wins while their original objective exists.
            if board
                .objective(objective)
                .is_some_and(|o| o.has_instance(*instance))
            {
                board.set_display_objective(slot, show.then_some(objective.as_str()));
            }
        }
        BoardOp::Score {
            holder,
            objective,
            instance,
            created,
            delta,
            locked,
            display,
            number_format,
        } => {
            if board
                .objective(objective)
                .is_none_or(|o| !o.has_instance(*instance))
                || (!created && board.score(holder, objective).is_none())
            {
                return;
            }
            let s = board.score_mut(holder, objective);
            s.value = s.value.wrapping_add(*delta);
            if let Some(l) = locked {
                s.locked = *l;
            }
            if let Some(d) = display {
                s.display.clone_from(d);
            }
            if let Some(f) = number_format {
                s.number_format.clone_from(f);
            }
        }
        BoardOp::ScoreReset {
            holder,
            objective,
            instance,
        } => {
            if board
                .objective(objective)
                .is_some_and(|o| o.has_instance(*instance))
            {
                board.reset_one(holder, objective);
            }
        }
        BoardOp::Team {
            settings: t,
            created,
        } => {
            if !created && board.team(&t.name).is_none() {
                return;
            }
            let team = board.add_team(&t.name);
            let players = std::mem::take(&mut team.players);
            *team = t.clone();
            team.players = players;
        }
        BoardOp::TeamRemoved(name) => board.remove_team(name),
        BoardOp::Member { holder, team } => match team {
            Some(t) if board.team(t).is_some() => {
                if board.team_of.get(holder) != Some(t) {
                    board.add_to_team(holder, t);
                }
            }
            Some(_) => {}
            None => {
                board.remove_from_team(holder);
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scoreboard::{RenderType, literal};

    fn board() -> Scoreboard {
        let mut b = Scoreboard::default();
        b.add_objective(
            "points",
            "dummy",
            literal("Points"),
            RenderType::Integer,
            false,
            None,
        );
        b.set("Alice", "points", 10);
        b
    }

    /// What two regions changed from one snapshot, applied in turn to the board the snapshot was of.
    fn merged(
        global: &Scoreboard,
        a: impl FnOnce(&mut Scoreboard),
        b: impl FnOnce(&mut Scoreboard),
    ) -> Scoreboard {
        let (mut ra, mut rb) = (global.clone(), global.clone());
        a(&mut ra);
        b(&mut rb);
        let mut out = global.clone();
        for op in diff(global, &ra).iter().chain(&diff(global, &rb)) {
            apply(&mut out, op);
        }
        out
    }

    #[test]
    fn two_regions_that_change_one_score_in_the_same_tick_lose_neither_change() {
        let global = board();
        let out = merged(
            &global,
            |r| {
                r.add("Alice", "points", 3);
            },
            |r| {
                r.add("Alice", "points", -1);
                r.add("Bob", "points", 5);
            },
        );
        assert_eq!(out.score("Alice", "points").unwrap().value, 12);
        assert_eq!(out.score("Bob", "points").unwrap().value, 5);
        // A score both regions made from nothing: both counts.
        let out = merged(
            &global,
            |r| {
                r.add("Carol", "points", 1);
            },
            |r| {
                r.add("Carol", "points", 1);
            },
        );
        assert_eq!(out.score("Carol", "points").unwrap().value, 2);
        // One region locks it, the other moves it: both stand.
        let out = merged(
            &global,
            |r| r.score_mut("Alice", "points").locked = false,
            |r| {
                r.add("Alice", "points", 4);
            },
        );
        let s = out.score("Alice", "points").unwrap();
        assert_eq!((s.value, s.locked), (14, false));
    }

    #[test]
    fn concurrent_creations_share_scores_and_handles_until_removal() {
        let empty = Scoreboard::default();
        let mut a = board();
        let mut b = board();
        b.set("Alice", "points", 2);
        b.set("Bob", "points", 5);
        b.set_display_objective("sidebar", Some("points"));
        let first = a.objective("points").unwrap().instance();
        let second = b.objective("points").unwrap().instance();
        for op in diff(&empty, &b) {
            apply(&mut a, &op);
        }
        assert_eq!(a.score("Alice", "points").unwrap().value, 12);
        assert_eq!(a.score("Bob", "points").unwrap().value, 5);
        let shown = a.display_objective("sidebar").unwrap();
        assert_eq!(shown.instance(), first);
        assert!(shown.has_instance(second));

        // Another tick from the second region before it received the acknowledgement.
        let mut next = b.clone();
        next.add("Bob", "points", 3);
        next.objective_mut("points").unwrap().display_name = literal("Total");
        let edits = diff(&b, &next);
        for op in &edits {
            apply(&mut a, op);
        }
        assert_eq!(a.score("Bob", "points").unwrap().value, 8);
        assert_eq!(
            a.objective("points").unwrap().display_name,
            literal("Total")
        );
        assert_eq!(a.objective("points").unwrap().instance(), first);

        for op in diff(&next, &empty) {
            apply(&mut a, &op);
        }
        assert!(a.objective("points").is_none());
        for op in diff(&empty, &board()).iter().chain(&edits) {
            apply(&mut a, op);
        }
        assert!(a.score("Bob", "points").is_none());
        let replacement = a.objective("points").unwrap();
        assert!(!replacement.has_instance(first) && !replacement.has_instance(second));
        assert_eq!(replacement.display_name, literal("Points"));
    }

    #[test]
    fn competing_replacements_and_different_criteria_do_not_combine() {
        let out = merged(&board(), |r| *r = board(), |r| *r = board());
        assert_eq!(out.score("Alice", "points").unwrap().value, 10);
        let out = merged(
            &Scoreboard::default(),
            |r| *r = board(),
            |r| {
                r.add_objective(
                    "points",
                    "playerKillCount",
                    literal("Kills"),
                    RenderType::Integer,
                    false,
                    None,
                );
                r.set("Bob", "points", 3);
                r.set_display_objective("sidebar", Some("points"));
            },
        );
        assert!(out.score("Bob", "points").is_none());
        assert!(out.display_objective("sidebar").is_none());
    }

    #[test]
    fn a_late_edit_cannot_recreate_a_reset_score_or_removed_team() {
        let mut global = board();
        global.add_team("red");
        let out = merged(
            &global,
            |r| {
                r.reset_one("Alice", "points");
                r.remove_team("red");
            },
            |r| {
                r.add("Alice", "points", 1);
                r.team_mut("red").unwrap().prefix = literal("[A]");
            },
        );
        assert!(out.score("Alice", "points").is_none());
        assert!(out.team("red").is_none());
    }

    #[test]
    fn identical_recreation_replaces_the_snapshot_and_rejects_late_writes() {
        let mut base = board();
        assert!(base.same_snapshot(&base.clone()));
        let other = board();
        assert_eq!(base, other);
        assert!(!base.same_snapshot(&other));
        base.set_display_objective("sidebar", Some("points"));
        let mut region = base.clone();
        region.remove_objective("points");
        region.add_objective(
            "points",
            "dummy",
            literal("Points"),
            RenderType::Integer,
            false,
            None,
        );
        region.set("Alice", "points", 10);
        region.set_display_objective("sidebar", Some("points"));
        let mut out = base.clone();
        for op in diff(&base, &region) {
            apply(&mut out, &op);
        }
        assert_ne!(
            out.objective("points").unwrap().instance(),
            base.objective("points").unwrap().instance()
        );
        assert_eq!(
            out.display_objective("sidebar").unwrap().instance(),
            region.objective("points").unwrap().instance()
        );
        let mut late = base.clone();
        late.objective_mut("points").unwrap().display_name = literal("Late");
        late.add("Alice", "points", 2);
        late.set_display_objective("sidebar", None);
        for op in diff(&base, &late) {
            apply(&mut out, &op);
        }
        assert_eq!(out.score("Alice", "points").unwrap().value, 10);
        assert_eq!(
            out.display_objective("sidebar").unwrap().instance(),
            region.objective("points").unwrap().instance()
        );
        assert_eq!(
            out.objective("points").unwrap().display_name,
            literal("Points")
        );
    }

    #[test]
    fn objectives_slots_teams_and_members_made_or_removed_in_a_region_reach_the_global_board() {
        let mut global = board();
        global.add_team("red");
        global.add_to_team("Alice", "red");
        let mut region = global.clone();
        region.add_objective(
            "kills",
            "playerKillCount",
            literal("Kills"),
            RenderType::Hearts,
            true,
            None,
        );
        region.set("Alice", "kills", 2);
        region.set_display_objective("sidebar", Some("kills"));
        region.reset_one("Alice", "points");
        let blue = region.add_team("blue");
        blue.prefix = literal("[B] ");
        blue.color = Some("blue".into());
        region.add_to_team("Alice", "blue");
        region.add_to_team("Bob", "blue");
        region.remove_team("red");
        let mut out = global.clone();
        for op in diff(&global, &region) {
            apply(&mut out, &op);
        }
        assert_eq!(out.objective("kills"), region.objective("kills"));
        assert_eq!(out.score("Alice", "kills").unwrap().value, 2);
        assert!(out.score("Alice", "points").is_none());
        assert_eq!(
            out.display_objective("sidebar").map(|o| o.name.as_str()),
            Some("kills")
        );
        assert!(out.team("red").is_none());
        assert_eq!(out.team("blue"), region.team("blue"));
        assert_eq!(
            out.players_team("Bob").map(|t| t.name.as_str()),
            Some("blue")
        );
        // Taking in the same board's changes again finds nothing more.
        assert!(diff(&out, &region).is_empty());
        // A removal on the global board wins over a region's change to what it removed.
        let mut global = board();
        let base = global.clone();
        let mut late = base.clone();
        late.add("Alice", "points", 1);
        global.remove_objective("points");
        for op in diff(&base, &late) {
            apply(&mut global, &op);
        }
        assert!(global.objective("points").is_none() && global.score("Alice", "points").is_none());
    }
}
