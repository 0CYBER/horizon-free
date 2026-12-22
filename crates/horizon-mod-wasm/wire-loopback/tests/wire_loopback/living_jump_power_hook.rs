use super::*;

pub(super) struct LivingJumpPowerHooks;
impl LivingJumpPowerHooks {
    pub(super) fn living_jump_power(
        &self,
        context: &dyn LoopContext,
        event: &mut mod_api::LivingJumpPowerEvent<'_>,
    ) {
        // This is a plain import made through the generated Guest, not a stubbed reply.
        assert!(matches!(context.side(), mod_api::LoopSide::Server));
        assert_eq!(event.living.id(), 42);
        assert_eq!(event.living.health(), Some(14.5));
        assert_eq!(event.living.max_health(), Some(20.0));
        assert_eq!(event.living.absorption(), Some(2.0));
        assert_eq!(
            event.living.attribute_value("minecraft:jump_strength"),
            Some(0.42)
        );
        assert_eq!(event.living.no_ai(), Some(false));
        event.entity = 99;
        event.power = 7.25;
        event.kind = "must not write back";
    }
}
