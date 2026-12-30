#[derive(Default)]
pub(super) enum StickBlock {
    #[default]
    Free,
    UntilNeutral,
    Screen([f32; 2]),
}

impl StickBlock {
    pub(super) fn block(&mut self, axes: [f32; 2], held: bool, inventory: bool) {
        // The filtered axes of an already blocked stick are zero. Carry the original
        // direction through a quick open and close, and never weaken a focus block.
        if inventory {
            if held && matches!(self, Self::Free) {
                *self = Self::Screen(axes);
            }
        } else if held || matches!(self, Self::Screen(_)) {
            *self = Self::UntilNeutral;
        }
    }

    pub(super) fn blocks(&mut self, axes: [f32; 2], held: bool) -> bool {
        if !held {
            *self = Self::Free;
        } else if let Self::Screen(origin) = self {
            // At a very small deadzone the stick can come to rest without ever
            // reporting neutral. Remember the low point and wait for a fresh push.
            let radius = |[x, y]: [f32; 2]| (x * x + y * y).sqrt();
            let from = radius(*origin);
            let now = radius(axes);
            let change = horizon_client::gamepad::Activity::STICK_CHANGE;
            let fresh = if from <= change {
                now > from + change
            } else {
                // A quarter turn or more leaves none of the old direction.
                now > change && origin[0] * axes[0] + origin[1] * axes[1] <= 0.0
            };
            if fresh {
                *self = Self::Free;
            } else if now <= change && now < from {
                *origin = axes;
            }
        }
        !matches!(self, Self::Free)
    }
}

#[cfg(test)]
mod tests {
    use super::StickBlock;

    #[test]
    fn inventory_handoff_accepts_a_new_direction_without_a_center_sample() {
        let mut stick = StickBlock::Screen([0.0, 1.0]);
        assert!(stick.blocks([0.0, 1.0], true));
        assert!(stick.blocks([0.01, 0.4], true));
        assert!(!stick.blocks([1.0, 0.0], true));
        assert!(!stick.blocks([0.0, 1.0], true));

        let mut stick = StickBlock::UntilNeutral;
        assert!(stick.blocks([0.0, -1.0], true));
        assert!(!stick.blocks([0.02, 0.0], false));
        assert!(!stick.blocks([0.0, -1.0], true));
    }

    #[test]
    fn a_fresh_push_after_a_noisy_return_to_center_resumes_input() {
        let mut stick = StickBlock::Screen([0.0, 1.0]);
        // A zero deadzone can keep reporting a hold at rest.
        for y in [0.6, 0.2, 0.025, 0.045, 0.02] {
            assert!(stick.blocks([0.0, y], true));
        }
        assert!(!stick.blocks([0.0, 0.8], true));

        let mut focus = StickBlock::UntilNeutral;
        assert!(focus.blocks([0.0, 0.025], true));
        assert!(focus.blocks([0.0, 0.8], true));
    }
}
