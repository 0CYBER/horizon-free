//! The `living_breathe` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0151

pub trait Hooks {
    /// An entity's breathing this tick (`LivingBreatheEvent`, posted from
    /// `LivingEntity.baseTick` every tick on a server): `entity` is the
    /// living entity (`LivingRef`, a mob or a player). Read its air and
    /// maximum air through the host (`entity_air_supply`, `entity_max_air_supply`),
    /// inspect equipment and blocks, edit items through `ItemPlace::edit`, or
    /// trigger criteria.
    /// `can_breathe`, `consume` and `refill` come in as Horizon decided them
    /// (a mod-free game changes nothing); set them to change this tick. With
    /// `can_breathe` the air rises by `refill`, up to its maximum (300; 4800
    /// for a dolphin; 6000 for an axolotl); a dolphin's vanilla `refill` is
    /// its maximum minus its current air. Without breath, air falls by
    /// `consume`, and at -20 it is set to 0 and the entity takes 2 drowning
    /// damage. Negative amounts count as 0.
    /// A water animal, axolotl or nautilus comes in with its own air logic's
    /// answer: where it breathes (water, or rain for an axolotl) `can_breathe`
    /// and a `refill` to its full air; elsewhere no breath and `consume` 1.
    /// Running out deals its own damage (drowning, or drying out).
    /// Listener writes and answer validation run in one transaction. The
    /// answer applies to the air that was decided on: if the entity is gone,
    /// dead, in another dimension, or has different air when the listener
    /// returns, the update is refused rather than recomputed — the air stays
    /// as the listener left it, and transactional writes (such as inventory
    /// edits) are rolled back. `player_trigger_criterion` is immediate by
    /// design: a criterion granted by the listener stays granted even if the
    /// apply is refused. Server-side only; a client's prediction of its own
    /// player keeps vanilla air without firing this hook. Named injections
    /// request `hook_version = 3`.
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "LivingBreatheEvent",
        cancellable = false,
        version = 3
    )]
    fn living_breathe();
}
