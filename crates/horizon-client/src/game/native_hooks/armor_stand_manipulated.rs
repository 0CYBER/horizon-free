use super::*;

impl Game<'_> {
    /// A player's click moved items between their hand and an armor stand: `placed` went
    /// onto the stand's `slot`, `taken` came off it into the player's `hand`.
    pub(in crate::game) fn native_armor_stand_manipulated(
        &mut self,
        player: u128,
        stand_id: i32,
        slot: &str,
        hand: &str,
        placed: Option<&ItemStack>,
        taken: Option<&ItemStack>,
    ) {
        self.fire_armor_stand_manipulated(player, stand_id, slot, hand, placed, taken);
    }
}
