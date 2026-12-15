use super::*;

impl Game<'_> {
    /// Whether any enabled mod's experience-bar pin is in force.
    pub(in crate::game) fn experience_bar_pinned(&self) -> bool {
        self.experience_bar_pins
            .iter()
            .any(|owner| self.mods.code_owner_enabled(owner))
    }

    /// `Hud.nextContextualInfoState` as a mod reads it, pin included:
    /// `Empty` outside a client world.
    pub(in crate::game) fn current_contextual_bar(&self) -> mod_api::ContextualBar {
        use horizon_client::locator_bar::ContextualBar as Bar;
        if !self.native_window() || self.player.is_none() {
            return mod_api::ContextualBar::Empty;
        }
        let spectator = self.spectator();
        match Bar::next(
            self.waypoints.has_waypoints(),
            !spectator && self.jumpable_mount(),
            self.mount_jumping(),
            !self.creative && !spectator,
            self.experience_recent(),
            self.experience_bar_pinned(),
        ) {
            Bar::Empty => mod_api::ContextualBar::Empty,
            Bar::Experience => mod_api::ContextualBar::Experience,
            Bar::Locator => mod_api::ContextualBar::Locator,
            Bar::JumpableVehicle => mod_api::ContextualBar::JumpableVehicle,
        }
    }

    /// A mod's experience-bar pin, recorded against the calling mod.
    pub(in crate::game) fn set_experience_bar_pinned(&mut self, pinned: bool) -> bool {
        if !self.native_window() {
            return false;
        }
        let Some(owner) = mod_api::content::crash::current_native_mod() else {
            return false;
        };
        self.experience_bar_pins.retain(|held| *held != owner);
        if pinned {
            self.experience_bar_pins.push(owner);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::packets::play::{
        TrackedWaypoint, WaypointId, WaypointTarget, waypoint_operation,
    };
    use mod_api::{ClientHost, ContextualBar as Bar, Hooks, ModEntry};
    use mod_platform::testing::with_mods;

    /// A mod with no hook: it only pins the experience bar.
    struct BarPinner;
    #[mod_api::__subscriptions]
    impl Hooks for BarPinner {}

    /// `f` run as mod `id`'s client tick.
    fn as_pinning_mod<R>(id: &'static str, f: impl FnOnce() -> R) -> R {
        let _call = mod_api::content::crash::enter_native_mod(mod_api::content::crash::ModCall {
            id,
            hook: "client_tick_post",
            part: None,
        });
        f()
    }

    fn track_waypoint(game: &mut Game<'_>, tracked: bool) {
        game.waypoints.apply(&TrackedWaypoint {
            operation: if tracked {
                waypoint_operation::TRACK
            } else {
                waypoint_operation::UNTRACK
            },
            id: WaypointId::Uuid(0x8315),
            style: mod_api::Identifier::parse("minecraft:default").unwrap(),
            color: None,
            target: WaypointTarget::Block([40, 64, 40]),
        });
    }

    fn pin_bar(game: &mut Game<'_>, id: &'static str, pinned: bool) -> bool {
        as_pinning_mod(id, || {
            (game as &mut dyn ClientHost).set_experience_bar_pinned(pinned)
        })
    }

    /// The read is the HUD's own choice, and two mods' pins compose as an
    /// OR: one releasing does not unpin the other's, and releasing the last
    /// returns to the locator bar at once. A call that is not a mod's
    /// records nothing, and creative has no experience bar to pin.
    #[test]
    #[ignore = "daily"]
    fn the_contextual_bar_read_and_experience_bar_pins() {
        let mods: mod_api::Mods = vec![
            ModEntry::new("bar-pinner-a", Box::new(BarPinner)),
            ModEntry::new("bar-pinner-b", Box::new(BarPinner)),
        ]
        .into();
        with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                game.options.execution_role = ExecutionRole::Client;
                game.creative = false;
                assert_eq!(
                    game.current_contextual_bar(),
                    Bar::Empty,
                    "outside a client world the read is Empty"
                );
                game.player = Some(
                    horizon_client::motion::PlayerMotion::new(
                        game.motion,
                        horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                    )
                    .unwrap(),
                );
                assert_eq!(game.current_contextual_bar(), Bar::Experience);
                track_waypoint(game, true);
                assert_eq!(game.current_contextual_bar(), Bar::Locator);
                assert!(
                    !game.set_experience_bar_pinned(true),
                    "a call that is not a mod's records nothing"
                );
                assert_eq!(game.current_contextual_bar(), Bar::Locator);
                assert!(pin_bar(game, "bar-pinner-a", true));
                assert!(pin_bar(game, "bar-pinner-b", true));
                assert_eq!(game.current_contextual_bar(), Bar::Experience);
                assert!(pin_bar(game, "bar-pinner-a", false));
                assert_eq!(game.current_contextual_bar(), Bar::Experience);
                game.creative = true;
                assert_eq!(game.current_contextual_bar(), Bar::Locator);
                game.creative = false;
                assert_eq!(game.current_contextual_bar(), Bar::Experience);
                assert!(pin_bar(game, "bar-pinner-b", false));
                assert_eq!(game.current_contextual_bar(), Bar::Locator);
                track_waypoint(game, false);
                assert_eq!(game.current_contextual_bar(), Bar::Experience);
            });
        });
    }
}
