//! `current_contextual_bar()` reads the HUD's contextual-bar choice; `set_experience_bar_pinned(pinned)` pins the experience bar over the locator bar for the calling mod. Bundles need "hooks": @API:current_contextual_bar@.

/// Which bar sits above the hotbar (`Hud.ContextualInfo`): the jump bar,
/// the locator bar, the experience bar, or none. The read is the HUD's own
/// choice, the same value the `minecraft:contextual_info_bar` layer body
/// branches on, including any experience-bar pin in force.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ContextualBar {
    /// No contextual bar: no waypoints, no jumpable mount, and no
    /// experience bar to show (creative or spectator), or no client world.
    #[default]
    Empty,
    /// The experience bar and level number.
    Experience,
    /// The locator bar (tracked waypoints).
    Locator,
    /// The jump bar of the mount the player controls.
    JumpableVehicle,
}
impl ContextualBar {
    /// `Hud.nextContextualInfoState`. `jumping` includes charging and the vehicle's jump cooldown;
    /// `recent_experience` means experience changed within the last 100 ticks; `experience_pinned`
    /// is whether an enabled mod's `set_experience_bar_pinned` pin is in force (preferring the
    /// experience bar over the locator bar while not controlling a jumpable vehicle).
    pub fn next(
        waypoints: bool,
        jumpable_vehicle: bool,
        jumping: bool,
        has_experience: bool,
        recent_experience: bool,
        experience_pinned: bool,
    ) -> Self {
        if waypoints {
            if jumpable_vehicle && jumping {
                Self::JumpableVehicle
            } else if has_experience
                && (recent_experience || (experience_pinned && !jumpable_vehicle))
            {
                Self::Experience
            } else {
                Self::Locator
            }
        } else if jumpable_vehicle {
            Self::JumpableVehicle
        } else if has_experience {
            Self::Experience
        } else {
            Self::Empty
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ContextualBar as B;

    #[test]
    fn next_respects_experience_pin() {
        // Survival with waypoints, not jumpable, not recent, pinned -> Experience.
        assert_eq!(B::next(true, false, false, true, false, true), B::Experience);
        // Without the pin, locator wins.
        assert_eq!(B::next(true, false, false, true, false, false), B::Locator);
        // Suppressed on a jumpable mount (idle or charging).
        assert_eq!(B::next(true, true, false, true, false, true), B::Locator);
        assert_eq!(
            B::next(true, true, true, true, false, true),
            B::JumpableVehicle
        );
        // No experience bar to pin in creative/spectator.
        assert_eq!(B::next(true, false, false, false, false, true), B::Locator);
    }
}
