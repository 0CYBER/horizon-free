//! Which bound actions fingers hold. Several fingers can hold one action (the use and shield
//! buttons, the attack button and a still hold): the first presses it and the last lets go.

/// The held actions, once for each finger holding one, and the releases put off by `release_later`.
#[derive(Default)]
pub struct Holds {
    held: Vec<&'static str>,
    late: Vec<&'static str>,
}

impl Holds {
    /// A finger takes `action`: whether that presses it.
    pub fn press(&mut self, action: &'static str) -> bool {
        let first = !self.contains(action);
        self.held.push(action);
        first
    }

    /// A finger lets go of `action`: whether that releases it.
    pub fn release(&mut self, action: &str) -> bool {
        if let Some(i) = self.held.iter().position(|a| *a == action) {
            self.held.remove(i);
        }
        !self.contains(action)
    }

    pub fn contains(&self, action: &str) -> bool {
        self.held.contains(&action)
    }

    /// A finger lets go of `action`, which stays held until `settle`.
    pub fn release_later(&mut self, action: &'static str) {
        self.late.push(action);
    }

    /// The releases of `action` that were put off, one for each finger: whether they release it.
    pub fn settle(&mut self, action: &str) -> bool {
        let before = self.late.len();
        self.late.retain(|a| *a != action);
        let mut released = false;
        for _ in self.late.len()..before {
            released = self.release(action);
        }
        released
    }

    /// Every finger lets go at once: the actions that releases.
    pub fn clear(&mut self) -> Vec<&'static str> {
        self.late.clear();
        let mut held = std::mem::take(&mut self.held);
        held.sort_unstable();
        held.dedup();
        held
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_action_lasts_until_its_last_finger_lifts() {
        let mut holds = Holds::default();
        assert!(holds.press("key.use"));
        assert!(!holds.press("key.use"));
        assert!(!holds.release("key.use"));
        assert!(holds.contains("key.use"));
        assert!(holds.release("key.use"));
        assert!(!holds.contains("key.use"));
    }

    #[test]
    fn two_fingers_tapping_an_action_in_one_tick_both_let_go_of_it() {
        let mut holds = Holds::default();
        for _ in 0..2 {
            holds.press("key.jump");
        }
        for _ in 0..2 {
            holds.release_later("key.jump");
        }
        assert!(holds.contains("key.jump"));
        assert!(holds.settle("key.jump"));
        assert!(!holds.contains("key.jump"));
    }

    #[test]
    fn a_finger_still_down_keeps_an_action_whose_other_finger_lifts_late() {
        let mut holds = Holds::default();
        holds.press("key.jump");
        holds.press("key.jump");
        holds.release_later("key.jump");
        assert!(!holds.settle("key.jump"));
        assert!(holds.contains("key.jump"));
        assert!(!holds.settle("key.jump"));
    }
}
