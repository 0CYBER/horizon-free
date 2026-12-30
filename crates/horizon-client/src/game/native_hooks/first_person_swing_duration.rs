use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// The ticks the first-person hand draws a swing of `hand` over, `ticks` coming in as
    /// vanilla's for it.
    pub(in crate::game) fn native_first_person_swing_duration(
        &self,
        hand: Hand,
        stack: Option<&mod_api::ItemStack>,
        item_ticks: i32,
        ticks: &mut i32,
    ) {
        self.fire_first_person_swing_duration(hand, stack, item_ticks, ticks);
    }
}

/// The longest swing a mod may draw, in ticks: a minute.
const MAX_DRAWN_SWING_TICKS: i32 = 1200;

impl Game<'_> {
    /// Starts the first-person hand's own drawing of a swing the local player asked for, over
    /// the duration the mods give it. `vanilla` is the swing's real one.
    pub(in crate::game) fn draw_swing(
        &mut self,
        hand: Hand,
        animation: horizon_client::first_person::SwingAnimation,
        vanilla: i32,
    ) {
        // Only the window draws a hand: not a server, nor a LAN host swinging for a guest.
        if !self.native_window()
            || self.lan_acting_uuid.is_some()
            || !mod_api::__private::listened(mod_api::HookId::FirstPersonSwingDuration)
        {
            return;
        }
        let held = match hand {
            Hand::Main => self.inventory[self.selected].as_ref(),
            Hand::Off => self.offhand.as_ref(),
        };
        let stack = held
            .filter(|stack| stack.count > 0)
            .try_into_api()
            .ok()
            .flatten();
        let mut ticks = vanilla;
        self.native_first_person_swing_duration(
            hand,
            stack.as_ref(),
            animation.duration,
            &mut ticks,
        );
        if !(1..=MAX_DRAWN_SWING_TICKS).contains(&ticks) {
            ticks = vanilla;
        }
        self.drawn_swing.start_if_able(hand, animation, ticks);
    }

    /// The swing the first-person hand draws: the player's own, unless a mod has a say in how
    /// long it takes.
    pub(in crate::game) fn first_person_swing(&self) -> &horizon_client::first_person::SwingState {
        if mod_api::__private::listened(mod_api::HookId::FirstPersonSwingDuration) {
            &self.drawn_swing
        } else {
            &self.swing
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::{first_person::SwingAnimation, motion::PlayerMotion};
    use horizon_core::geometry::Vec3;
    use mod_api::{ClientHost, Hand, Hooks, ModEntry};
    use mod_platform::testing::with_mods;

    struct Slow;
    #[mod_api::__subscriptions]
    impl Hooks for Slow {
        fn first_person_swing_duration(
            &self,
            _: &dyn ClientHost,
            event: &mut mod_api::FirstPersonSwingDurationEvent<'_>,
        ) {
            event.ticks *= 2;
        }
    }

    /// Each tick of one swing of an item whose component says `duration`: the real swing, and
    /// the hand as drawn.
    fn swung(duration: i32) -> Vec<(horizon_client::first_person::SwingState, Vec<[f32; 3]>)> {
        let mut seen = Vec::new();
        with_client_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            game.tick_player_model();
            let animation = SwingAnimation {
                duration,
                ..SwingAnimation::DEFAULT
            };
            game.swing_hand(Hand::Main, animation);
            for _ in 0..16 {
                game.tick_hand();
                let (hand, _) = game.hand_geometry(1.0);
                seen.push((game.swing, hand.iter().map(|v| v.pos).collect()));
            }
        });
        seen
    }

    /// A mod that doubles a swing draws the hand as vanilla draws a swing twice as long, while
    /// the swing itself stays the item's.
    #[test]
    #[ignore = "daily"]
    fn a_mods_swing_duration_changes_the_drawing_alone() {
        let (six, twelve) = (swung(6), swung(12));
        let mods: mod_api::Mods = vec![ModEntry::new("slow", Box::new(Slow))].into();
        let mut slowed = Vec::new();
        with_mods(mods, || slowed = swung(6));
        for (tick, (modded, (vanilla, longer))) in
            slowed.iter().zip(six.iter().zip(&twelve)).enumerate()
        {
            assert_eq!(modded.0, vanilla.0, "the real swing, tick {tick}");
            assert_eq!(modded.1, longer.1, "the drawn hand, tick {tick}");
        }
        assert!(six.iter().zip(&twelve).any(|(a, b)| a.1 != b.1));
    }
}
