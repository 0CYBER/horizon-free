# Item abilities

Ability names are plain, case-sensitive strings with no namespace. They are not registry identifiers.

An item's Part can change the answer to an ability question. The hook receives a read-only Host. Keep answers pure functions of the stack and ability so the client and server agree.

```rust,ignore
#[horizon_part]
impl ItemPart for CarvingTool {
    fn can_perform_action(&self, _: &dyn Host, event: &mut CanPerformActionEvent<'_>) {
        if event.ability == "shears_carve" {
            event.can_perform = true;
        }
    }
}
```

Attach this Part to your item with the registrar's `item_part` method. This grants pumpkin carving only: `shears_harvest` is a separate ability for mob and dispenser shearing. `shield_block` permits blocking and uses the stack's blocking component, or the default component when absent. Leave unknown abilities unchanged.

The game asks these 14 abilities (`host.item_abilities()` returns them sorted) at the following action sites:

| Ability | Consumers |
| --- | --- |
| `brush_brush` | Brushing an armadillo (`Armadillo.mobInteract`, server and client prediction). |
| `firestarter_light` | Priming TNT (`TntBlock.useItemOn`, server and client prediction); lighting a campfire, candle or candle cake by hand, client prediction, or from a dispenser (via `ToolAbility::FirestarterLight` and `block_tool_modification`). |
| `fishing_rod_cast` | Keeping a cast fishing hook alive (`FishingHook.shouldStopFishing`), picking the cast rod hand, and another player's cast rod hand. |
| `shears_carve` | Pumpkin carving (server and client prediction). |
| `shears_dig` | Shears durability wear when mining blocks (`ShearsItem.mineBlock`). |
| `shears_disarm` | Disarming tripwire on break (`TripWireBlock.playerWillDestroy`). |
| `shears_harvest` | Shearing sheep, mooshrooms, snow golems, bogged and copper golems (server and client prediction); dispenser shearing; harvesting bee nest honeycombs (server and client prediction); cutting leads on mobs, boats and leash knots. |
| `shears_remove_armor` | Removing a mount's saddle, llama carpet, happy ghast harness, sulfur cube body, or wolf armor. |
| `shears_trim` | Cropping growing plant heads (kelp, weeping, twisting and cave vines). |
| `shield_block` | Raising a blocking item and blocking attacks. |
| `shovel_douse` | Dousing a lit campfire (server and client prediction). |
| `spyglass_scope` | Scoping FOV (`Player.isScoping`), spectated player FOV, and an avatar holding the spyglass to its eye. |
| `sword_sweep` | Melee sweep attacks (shared by client prediction and server). |
| `trident_throw` | Throwing a trident (`TridentItem.use`; a denial stops the throw, while a grant does nothing for other items). |

`event.can_perform` starts with vanilla's answer. Set it to `true` to grant an ability or `false` to deny it. The answer controls permission, not the action's world effects or item wear.
