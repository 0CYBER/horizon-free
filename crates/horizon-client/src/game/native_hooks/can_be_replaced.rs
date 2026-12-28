use super::*;

impl LevelView<'_> {
    /// `BlockBehaviour.canBeReplaced`: a block is about to be placed where the
    /// block of `call` stands. See the hook's declaration.
    #[inline(always)]
    pub(in crate::game) fn native_can_be_replaced(&self, call: super::fire::CanBeReplacedCall<'_>) {
        self.fire_can_be_replaced(call);
    }
}
