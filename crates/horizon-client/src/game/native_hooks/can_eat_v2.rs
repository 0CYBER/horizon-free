use super::*;

impl Game<'_> {
    /// `Player.canEat` for `stack` (the eaten food stack for food items, or `None` for cake
    /// and candle cake bites). Cake uses `can_always_eat = false`; `vanilla_can_eat` is vanilla's
    /// answer (creative, `can_always_eat`, or hungry). Answer `Some(false)` to refuse the food,
    /// `Some(true)` to let a full player eat; `can_eat` left `None` keeps `vanilla_can_eat`.
    /// Both sides (the client starts eating as the server does), so answer from the stack and
    /// the player alone.
    pub(in crate::game) fn native_can_eat_v2(
        &self,
        stack: Option<&ItemStack>,
        vanilla_can_eat: bool,
        can_eat: &mut Option<bool>,
    ) {
        self.fire_can_eat_v2(stack, vanilla_can_eat, can_eat);
    }
}
