//! The scoreboard's display slots, and a score's text for one player.

use crate::{NoBackend, PlayerRef, ServerHost, TeamColor, Text, ViewerPresentationRefusal};

/// Where the client shows an objective (vanilla's `DisplaySlot`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum DisplaySlot {
    /// The Tab list, behind each player's name (`list`).
    List,
    /// The sidebar (`sidebar`).
    Sidebar,
    /// Below each player's name tag (`below_name`).
    BelowName,
    /// The sidebar of the players on a team of this colour (`sidebar.team.<colour>`).
    TeamSidebar(TeamColor),
}

impl DisplaySlot {
    /// Its id in commands and saves, such as `below_name` or `sidebar.team.red`.
    pub fn id(self) -> String {
        match self {
            Self::List => "list".into(),
            Self::Sidebar => "sidebar".into(),
            Self::BelowName => "below_name".into(),
            Self::TeamSidebar(color) => format!("sidebar.team.{}", color.name()),
        }
    }
}

impl TeamColor {
    /// Its name in commands and saves, such as `dark_blue`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Black => "black",
            Self::DarkBlue => "dark_blue",
            Self::DarkGreen => "dark_green",
            Self::DarkAqua => "dark_aqua",
            Self::DarkRed => "dark_red",
            Self::DarkPurple => "dark_purple",
            Self::Gold => "gold",
            Self::Gray => "gray",
            Self::DarkGray => "dark_gray",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Aqua => "aqua",
            Self::Red => "red",
            Self::LightPurple => "light_purple",
            Self::Yellow => "yellow",
            Self::White => "white",
        }
    }
}

impl PlayerRef {
    /// Shows this player alone `text` in place of the number of `target`'s score in the
    /// objective the world shows in `slot` (`ClientboundSetScorePacket` with a fixed number
    /// format). `score` is the value the client holds the score at (it orders a sidebar). `None`
    /// brings the real number's format back, as does the next score update the server sends for
    /// that holder. The server's scoreboard is untouched. Refuses, sending nothing, with
    /// `Client`, `Stale`, `NoConnection`, `NoObjective` (nothing is shown in the slot),
    /// `EmptyTarget` or `TooLarge` (a text the network cannot carry). Side: server.
    pub fn set_score_text(
        self,
        host: &mut dyn ServerHost,
        slot: DisplaySlot,
        target: &str,
        score: i32,
        text: Option<Text>,
    ) -> Result<(), ViewerPresentationRefusal> {
        let backend =
            crate::backend_mut_of(host).ok_or_else(ViewerPresentationRefusal::no_backend)?;
        backend.player_set_display_score_text(self, &slot.id(), target, score, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_slots_have_vanillas_ids() {
        assert_eq!(DisplaySlot::List.id(), "list");
        assert_eq!(DisplaySlot::Sidebar.id(), "sidebar");
        assert_eq!(DisplaySlot::BelowName.id(), "below_name");
        assert_eq!(
            DisplaySlot::TeamSidebar(TeamColor::DarkBlue).id(),
            "sidebar.team.dark_blue"
        );
    }
}
