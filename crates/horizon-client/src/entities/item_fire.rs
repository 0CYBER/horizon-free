//! The end of `Entity.applyEffectsFromBlocks` for a dropped item: rain puts it out, and
//! `playEntityOnFireExtinguishedSound` plays the hiss of an item that water or rain put out.
//! The burn itself (`Entity.baseTick`) is [`super::ItemEntity::burning_tick`]'s, which runs before the block effects.
use super::ItemEntity;

impl ItemEntity {
    /// `Entity.applyEffectsFromBlocks`: rain clears a burning item's fire, after the
    /// block contacts that may have ignited it or put it out. Returns whether the hiss plays:
    /// `playEntityOnFireExtinguishedSound` for an item that burned before the
    /// block effects and does not now.
    pub fn extinguish_if_wet(&mut self, in_rain: bool, was_on_fire: bool) -> bool {
        if in_rain {
            // Entity.clearFire keeps only a fire-immune countdown.
            self.fire_ticks = self.fire_ticks.min(0);
        }
        was_on_fire && self.fire_ticks <= 0
    }
}
