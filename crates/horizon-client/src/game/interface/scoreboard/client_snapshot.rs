//! The scoreboard packets seen by a client, before HUD rendering or temporary presentations.
use super::{ScoreState, sb};
use crate::game::{
    native_client_session::api_text,
    native_objectives::{render_type, score_row},
    native_server::{SENT_SIDEBAR_OBJECTIVE, SIDEBAR_OBJECTIVE},
    native_teams::team_color_from_name,
};
use mod_api::{ClientObjective, ClientScoreboard, DisplaySlot};
use std::collections::HashMap;

/// The two personal sidebars and `Hub::set_display_score`'s per-player objectives. Their
/// reserved names cannot be created by scoreboard commands. Other packet names are opaque.
fn temporary(name: &str) -> bool {
    matches!(
        name,
        SIDEBAR_OBJECTIVE | SENT_SIDEBAR_OBJECTIVE | "horizon slot 0" | "horizon slot 2"
    )
}

fn display_slot(id: &str) -> Option<DisplaySlot> {
    Some(match id {
        sb::SLOT_LIST => DisplaySlot::List,
        sb::SLOT_SIDEBAR => DisplaySlot::Sidebar,
        sb::SLOT_BELOW_NAME => DisplaySlot::BelowName,
        _ => DisplaySlot::TeamSidebar(team_color_from_name(id.strip_prefix("sidebar.team.")?)?),
    })
}

impl ScoreState {
    /// Keep the ordinary packet assignment underneath an overlay. The HUD still gets exactly
    /// the server's last slot packet, including the overlay. Never infer a slot from scores.
    pub(in crate::game) fn receive_display_objective(&mut self, slot: String, name: String) {
        if self.board.objective(&name).is_none() {
            self.covered_slots.remove(&slot);
            self.board.display.remove(&slot);
            return;
        }
        if temporary(&name) {
            if let Some(old) = self.board.display_objective(&slot)
                && !temporary(&old.name)
            {
                self.covered_slots.insert(slot.clone(), old.instance());
            }
        } else {
            self.covered_slots.remove(&slot);
        }
        self.board.display.insert(slot, name);
    }

    pub(in crate::game) fn client_snapshot(&self) -> ClientScoreboard {
        let mut objectives = Vec::with_capacity(self.board.objectives.len());
        let mut index = HashMap::with_capacity(self.board.objectives.len());
        for o in &self.board.objectives {
            if temporary(&o.name) {
                continue;
            }
            let slots = self.board.display.iter().filter_map(|(slot, name)| {
                if *name == o.name
                    || (temporary(name) && self.covered_slots.get(slot) == Some(&o.instance()))
                {
                    display_slot(slot)
                } else {
                    None
                }
            });
            index.insert(o.name.as_str(), objectives.len());
            objectives.push(ClientObjective::new(
                o.name.clone(),
                api_text(&o.display_text()),
                render_type(o.render_type),
                slots.collect(),
                Vec::new(),
            ));
        }
        // Visit each received row once, not every holder for every objective.
        for (holder, scores) in &self.board.scores {
            for (name, score) in scores {
                if let Some(&i) = index.get(name.as_str()) {
                    objectives[i].scores.push(score_row(holder, score));
                }
            }
        }
        ClientScoreboard::new(objectives)
    }
}
