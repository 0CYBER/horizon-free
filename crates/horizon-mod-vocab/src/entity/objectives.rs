//! Server scoreboard handles and detached, read-only client views.
use crate::{DisplaySlot, ObjectiveRef, ScoreHolder, Text};

/// How the objective renders on the player list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum ObjectiveRenderType {
    /// A number.
    Integer,
    /// Hearts, as for the health criterion.
    Hearts,
}

/// Why a scoreboard operation was refused. No change was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum ScoreboardError {
    /// Outside a server world or in a phase without world access.
    Unavailable,
    /// The objective or team is gone, or the world has since been reopened.
    Stale,
    /// The name is not a nonempty unquoted command word.
    InvalidName,
    /// An objective of this name already exists.
    NameTaken,
    /// The criterion is not registered.
    UnknownCriteria,
    /// Only the game can set or add to this criterion's scores.
    ReadOnly,
    /// A stale player or entity, or an empty holder name.
    UnknownHolder,
    /// A string or component cannot be saved and sent intact.
    NotEncodable,
}

impl crate::NoBackend for ScoreboardError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl crate::AccessRefusal for ScoreboardError {
    fn access_refused() -> Self {
        Self::Unavailable
    }
}

impl From<crate::TextFormError> for ScoreboardError {
    fn from(_: crate::TextFormError) -> Self {
        Self::NotEncodable
    }
}

/// One score's address on the server. Constructing it never creates a score.
#[derive(Clone, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[non_exhaustive]
pub struct ScoreEntry {
    /// The exact objective, not another that reuses its name.
    pub objective: ObjectiveRef,
    /// A player by profile name, a non-player entity by UUID, or a literal name.
    pub holder: ScoreHolder,
}

impl ScoreEntry {
    /// An address for `score_value`, `set_score`, `change_score` and `reset_score`.
    pub fn new(objective: ObjectiveRef, holder: ScoreHolder) -> Self {
        Self { objective, holder }
    }
}

/// The saved objective's current settings, including data never sent to clients.
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ObjectiveSettings {
    /// Name used by `/scoreboard`.
    pub name: String,
    /// Canonical criterion name, for example `dummy` or `health`.
    pub criteria: String,
    /// Whether the game alone updates the scores.
    pub read_only: bool,
    /// Title shown to players.
    pub display_name: Text,
    /// Integer or hearts.
    pub render_type: ObjectiveRenderType,
    /// Whether score updates copy the holder's display name when one is available.
    pub display_auto_update: bool,
}

impl ObjectiveSettings {
    /// A snapshot of one server objective.
    pub fn new(
        name: String,
        criteria: String,
        read_only: bool,
        display_name: Text,
        render_type: ObjectiveRenderType,
        display_auto_update: bool,
    ) -> Self {
        Self {
            name,
            criteria,
            read_only,
            display_name,
            render_type,
            display_auto_update,
        }
    }
}

/// What this client knows of the scoreboard. Editing this value changes nothing in the game.
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ClientScoreboard {
    /// The objectives received and not yet removed, not all objectives on the server.
    pub objectives: Vec<ClientObjective>,
}

impl ClientScoreboard {
    /// A snapshot of the objectives received by one client.
    pub fn new(objectives: Vec<ClientObjective>) -> Self {
        Self { objectives }
    }

    /// Looks up a received objective by name.
    pub fn objective(&self, name: &str) -> Option<&ClientObjective> {
        self.objectives.iter().find(|o| o.name == name)
    }

    /// Reads a slot directly, without sidebar selection or team fallback.
    pub fn display_objective(&self, slot: DisplaySlot) -> Option<&ClientObjective> {
        self.objectives.iter().find(|o| o.slots.contains(&slot))
    }
}

/// A received objective. Criteria, automatic updates and score locks are server-only.
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ClientObjective {
    /// The objective's name on the connection.
    pub name: String,
    /// Title sent by the server, before local HUD edits.
    pub display_name: Text,
    /// Integer or hearts.
    pub render_type: ObjectiveRenderType,
    /// Every received slot showing this objective.
    pub slots: Vec<DisplaySlot>,
    /// All received scores, including hidden `#` names and rows beyond the HUD's limit.
    pub scores: Vec<ScoreRow>,
}

impl ClientObjective {
    /// One received objective, including its slots and rows.
    pub fn new(
        name: String,
        display_name: Text,
        render_type: ObjectiveRenderType,
        slots: Vec<DisplaySlot>,
        scores: Vec<ScoreRow>,
    ) -> Self {
        Self {
            name,
            display_name,
            render_type,
            slots,
            scores,
        }
    }

    /// The row with this exact holder key, including a zero-valued row, or None if absent.
    pub fn score(&self, holder: &str) -> Option<&ScoreRow> {
        self.scores.iter().find(|s| s.holder == holder)
    }
}

/// One server or client score, before team decorations, formatting or HUD filtering.
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ScoreRow {
    /// The holder's scoreboard key, not its display name.
    pub holder: String,
    /// Raw signed value, even if a number format hides it.
    pub value: i32,
    /// The score's optional display name override.
    pub display_name: Option<Text>,
}

impl ScoreRow {
    /// A score from its holder, value and optional display name.
    pub fn new(holder: String, value: i32, display_name: Option<Text>) -> Self {
        Self {
            holder,
            value,
            display_name,
        }
    }
}
