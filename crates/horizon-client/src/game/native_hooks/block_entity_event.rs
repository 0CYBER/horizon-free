use super::*;

impl Game<'_> {
    pub(in crate::game) fn native_block_entity_event(
        &mut self,
        call: super::fire::BlockEntityEventCall<'_>,
    ) {
        self.fire_block_entity_event(call);
    }
}
