//! The `client_crosshair` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The game picked what the crosshair is on (`Minecraft.pick`, `Minecraft.hitResult`).
    /// `target` is its pick, `None` for a miss; replace or clear it to aim at something else.
    /// `block` is the block in reach the view meets, an entity in front of it or not, and
    /// `entity` the nearest entity along the view, behind a block or not, as far as the longer
    /// of the block and entity reach: past its own reach an entity still hides the block behind
    /// it, which makes `target` a miss.
    ///
    /// Attacks, mining, using an item, placing, the middle click, the block outline, the attack
    /// indicator and `crosshair_target` follow the answer. An item that looks along the view by
    /// itself, as a bucket or a brush does, doesn't, and neither does a spear's jab. While an answer
    /// holds, `ClientTargeting::entity` waits. Asked at each tick's pick, before its clicks, and
    /// on each frame before the outline; an answer lasts until the next question, so give it
    /// each time. Not asked while the camera is on another entity.
    ///
    /// The game checks an answer and keeps its own pick if it can't be aimed at: a block has to
    /// be loaded, not air, hit on one face by a point within a block of its centre on each axis and
    /// within the block reach; an entity has to be one the crosshair can pick, by a straight line from the eyes to
    /// the given point on it within the entity reach. Blocks in between don't matter. The state
    /// in a block target isn't read. The server still checks every click by its own rules.
    /// Client-side.
    #[notes = r##"## What the crosshair aims at

`client_crosshair` hears the crosshair's pick every tick and frame and can change it. This aims
past the player's own pets at the block behind them:

```rust
fn client_crosshair(&self, _: &mut dyn ClientHost, event: &mut ClientCrosshairEvent<'_>) {
    if let Some(CrosshairTarget::Entity { entity, .. }) = event.entity
        && self.is_pet(entity)
    {
        *event.target = event.block;
    }
}
```

`event.block` and `event.entity` are what the view meets of each kind, so setting the target to
`event.entity` hits a mob through tall grass. Any other block or entity in reach works too, and
`None` is a miss. The block outline shows what a click will do. An answer the player couldn't reach
leaves the game's own pick, and the server checks the click as always. To change only who a melee
click hits, use `client_attack_target`; for the middle click, `client_pick`."##]
    #[hook(
        side = "client",
        contract = "collect",
        out = "target",
        cancellable = false,
        neoforge = "none (mods mixin into LocalPlayer.pick or raycastHitResult)",
        fabric = "none (mods mixin into LocalPlayer.pick or raycastHitResult)"
    )]
    fn client_crosshair();
}
