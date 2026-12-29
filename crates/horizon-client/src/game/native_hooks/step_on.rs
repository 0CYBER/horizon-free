use super::*;

impl Game<'_> {
    /// `Block.stepOn`: step parts run on the support state before the inside walk,
    /// without lending the game or the ticking entity to the callback.
    pub(in crate::game) fn native_step_on(call: super::fire::StepOnCall<'_>) {
        Self::fire_step_on(call);
    }
}
