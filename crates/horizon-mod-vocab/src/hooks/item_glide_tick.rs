//! The `item_glide_tick` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// `IItemExtension.elytraFlightTick`: `stack`, worn by `entity`, is the
    /// glider whose turn it is to take the glide's wear, `ticks` glide ticks
    /// into the glide (`LivingEntity.getFallFlyingTicks` + 1: every 20th is a
    /// wear tick). Set `canceled` to skip vanilla's one point
    /// (`ItemStack.hurtAndBreak(1)`, which Unbreaking and `damage_item` would
    /// otherwise hear) and take or redirect the wear yourself, on the stack the
    /// mod keeps: this is where an item that carries the wings elsewhere
    /// (`item_can_glide`) pays for the glide instead of the chest it sits on.
    /// Only the `ItemPart`s attached to `stack`'s item hear it, once for each
    /// wear the game lands. `host` is a mutable `ServerHost`: a part may act
    /// on `entity` (and its equipment) through it to take or redirect that
    /// wear itself, so the game rechecks the worn stack's identity after
    /// the hook returns and never lands vanilla's point on a replacement.
    /// Not asked for a mob's glide, which stays vanilla's for the same
    /// reason as `item_can_glide`.
    /// Diverges from upstream: new hook; NeoForge asks every glide tick and the
    /// item runs the wear itself, where this asks on the wear tick and lets the
    /// mod skip vanilla's point.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        scope = "item",
        key = "stack",
        neoforge = "IItemExtension.elytraFlightTick"
    )]
    fn item_glide_tick();
}
