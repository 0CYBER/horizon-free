use super::*;

impl GameLevel<'_> {
    /// An authoritative server has just put the block `state` at `pos` where `old` was
    /// (`BlockBehaviour.onPlace`). Set `handled` to skip the template's own `onPlace`.
    #[inline(always)]
    pub(in crate::game) fn native_on_place(
        &mut self,
        ticks: &mut Ticks,
        call: super::fire::OnPlaceCall<'_>,
    ) {
        self.fire_on_place(ticks, call);
    }
}
