//! Validation of stack-valued particle sends after the API stack boundary.
//! Mirrors what the wire encoding needs (`Hub::particle`): an item needs its
//! stack, a trail its target and duration, a vibration its destination.
use horizon_client::particles::{ParticleOptions, ParticleType};
use mod_api::client::particles::PositionSource;
pub(super) fn supported(options: &ParticleOptions) -> bool {
    match options.ty {
        ParticleType::Item => options
            .item_stack
            .as_ref()
            .is_some_and(|stack| stack.count > 0),
        ParticleType::Trail => options
            .trail
            .is_some_and(|(target, _)| target.iter().all(|v| v.is_finite())),
        ParticleType::Vibration => options.vibration.as_ref().is_some_and(|(source, dest, _)| {
            dest.iter().all(|v| v.is_finite())
                && match source {
                    PositionSource::Block(_) => true,
                    PositionSource::Entity { y_offset, .. } => y_offset.is_finite(),
                    _ => false,
                }
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::items::ItemStack;

    /// The gate mirrors the wire: trail and vibration send when their option
    /// fields are present, an item only with a stack to send.
    #[test]
    fn trail_vibration_and_item_send_gates() {
        let trail = ParticleOptions::trail([1.0, 2.0, 3.0], 0xFF0000, 20);
        assert!(supported(&trail));
        assert!(!supported(&ParticleOptions::simple(ParticleType::Trail)));
        let vibration =
            ParticleOptions::vibration(PositionSource::Block([0, 64, 0]), [0.5, 64.5, 0.5], 20);
        assert!(supported(&vibration));
        assert!(!supported(&ParticleOptions::simple(
            ParticleType::Vibration
        )));
        let item = ParticleOptions {
            item_stack: Some(ItemStack::new("minecraft:apple", 1)),
            ..ParticleOptions::simple(ParticleType::Item)
        };
        assert!(supported(&item));
        assert!(!supported(&ParticleOptions::simple(ParticleType::Item)));
        let empty = ParticleOptions {
            item_stack: Some(ItemStack::new("minecraft:apple", 0)),
            ..ParticleOptions::simple(ParticleType::Item)
        };
        assert!(!supported(&empty));
    }
}
