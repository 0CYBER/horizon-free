# Item and tag parts

For an item-specific Part, request its canonical registry key once in `register`:
`let stick = r.item_key("minecraft:stick"); r.item_part(stick, Sharp);`. Bare names use the
`minecraft:` namespace. Requests may refer to content declared later; the final item registry refuses
unknown IDs with the requesting mod. `ItemKey` equality uses its load-owned slot, and `key.id(host)`
reads its canonical diagnostic name. Item capability registration and item helpers use strings.

`r.block_part_tag("minecraft:logs", Rotates)` and `r.item_part_tag("minecraft:axes", Sharp)` attach a part to
every member of a tag (its name without `#`). Each game resolves them against its own tags when its world
opens, again on `/reload`, and when a client joins a server, so the window's game and its server thread each
answer from the tags they play with; a block that leaves the tag is no longer asked. A mod's parts on one
thing run in the order it registered them, by key or by tag. A part a tag gives a thing
that already has that kind of part warns, naming both mods, and the earlier mod's part stays. A tag that
doesn't exist warns. Opening a world fails, naming the mod, when a part is attached to a block or item the game
doesn't have. Scoped hooks run on a game's thread; one dispatched from any other thread (which no game hook
does) can't see tag parts, and warns once.

## Right click on a block

`Hooks::right_click_block` corresponds to NeoForge 26.3's
`PlayerInteractEvent.RightClickBlock`, on the clicking client and server, with
identical switches for native and wasm mods:

- `use_block = TriState::True` allows block use even while sneaking with an item
  in either hand. `Default` skips while sneaking with either hand full; `False` skips block use.
- `use_item = TriState::True` enters the item's `useOn` phase even with an empty
  hand or an item on cooldown. `Default` requires a held stack off cooldown;
  `False` skips this phase. Adventure placement restrictions apply.

A consuming block result ends the click before the item phase. For forced empty-hand
use, `use_item_on_block` fires with `phase = UsePhase::ItemAfterBlock` and
`click.stack = None`; a listener can consume that use. Without a listener answer,
there is no item Part or vanilla item behaviour to run and the empty use passes.
Canceling `right_click_block` skips both uses and substitutes `cancellation_result`.

`BlockPart::use_item_on` and `use_without_item` run on the server only, so the client goes on to the held item
and the off hand after a consuming answer. The server refuses that rest of the click. Answer
`right_click_block` on the client as well when the hand should swing at once.

## Instant item use

`ItemPart::use_item` receives `UseItemEvent { stack, hand, player, player_entity_id }`.
`hand: Hand` is the interaction hand of this click (`Hand::Main` or `Hand::Off`),
including air clicks with identical stacks in both hands. Read it directly when
choosing which held stack to shrink. `player` and `player_entity_id` name who clicked,
as `UseOnEvent` does: on a server the acting player's UUID and entity id (a guest's
own, never the host's), on a client this client's own player. They come with the
event, so a Part does not need `players().acting_player()` to be set while it runs. `living_used_item_hand` instead answers only during active item use and
cannot identify an instantaneous click. The Part runs on both sides with `HostSide`,
after the global right-click event and before the item's own use, on native and wasm.
Return `Some(InteractionResult::Success)` to consume and swing on the client,
`Some(SuccessServer)` to consume and swing on the server, or `Some(Consume)`
to consume without a swing. `Some(Fail)` skips this item's own use without
swinging and allows the off-hand sequence to proceed; unlike a block-use Fail,
it does not end the entire click.
`None` (the default) lets later Parts answer; if none answers, the item's own use
runs. `Some(Pass)` stops dispatch to later Parts and continues directly to the
item's own use.
`TryWithEmptyHand` belongs to block use and is treated as Pass here.
A thrown item can return Success on the client and Consume on the server.
The hand field corresponds to NeoForge's
`PlayerInteractEvent.RightClickItem.getHand()`.

`Hooks::right_click_item` runs before `Item.use`, including after the same hand's
unhandled block or entity interaction. A block success or FAIL, or an entity success, stops fallback.
The server fires it for the separate use-item packet, once for that packet's hand.
Canceling skips the item Part and vanilla action on native and wasm alike.
`Success`, `SuccessServer` and `Consume` end the client's hand loop.
`Success` swings on the client, `SuccessServer` on the server, and `Consume` has no swing.

## Item use on a block

`Hooks::use_item_on_block` (`UseItemOnBlockEvent`) runs on native and wasm with
`HostSide` before each selected phase: `ItemBeforeBlock`, `Block`, then
`ItemAfterBlock`. `event.click` describes the hit, hand, held stack and player.
Return `Flow::Cancel` to skip the selected phase's Part and vanilla behaviour,
using `*event.cancellation_result` (initially `TryWithEmptyHand`) as its result.

Canceling `ItemBeforeBlock` skips the item's `on_item_use_first` Part. `Pass`
continues to the block phase; any non-`Pass` result ends the block interaction. Cancellation alone does not suppress the later phases when its answer is `Pass`. A block-phase `TryWithEmptyHand`
can run the block's empty-hand behaviour on the main hand.

`ItemPart::use_on`, `Hooks::entity_interact` and `ItemPart::item_interact_mob`
use version 2, run on both logical sides, and expose native `HostSide`.
Their mutable `result` is `Option<InteractionResult>`: `None` defers to later
listeners and the ordinary behaviour; `Some(result)` supplies the replacement
answer. `item_interact_mob` also carries the interaction `hand`.
`ItemPart::use_item` keeps its existing both-side, version-2 contract.

Client execution predicts hands only. Client hosts allow reads and local effects,
not authoritative world, inventory or entity writes; perform those on the server.
Answer on the client as well when prediction must stop the hand loop: an answer
made only on the server cannot suppress an offhand attempt already predicted by
the client.

`Success`, `SuccessServer` and `Consume` consume the interaction and end the
client's hand loop. Only `Success` swings on the client; `SuccessServer` swings
on the server and `Consume` never swings. `Fail` ends block interaction only,
not an entity or air-use hand loop. `Pass` and `TryWithEmptyHand` fall through
(the latter can select the block's empty-hand behaviour at the block phase).

## Item wear

`ItemPart::damage_item` is `IItemExtension.damageItem`: the wear a stack of the part's item is about to take
(`ItemStack.hurtAndBreak`), after Unbreaking, as NeoForge passes it. The part reads `event.amount`, the points
about to be lost, and changes it (0 or less leaves the item whole) or returns `Flow::Cancel` for no wear at all.
`event.entity` is who wears or uses the item (`None` for a dispenser's tool), and setting `event.break_now` breaks
the item through the vanilla break whatever durability it has left, as NeoForge's `onBroken` does. It
runs on every wear path: a player's tools, armour, shield and mace, a tool a dispenser uses, and a mob's armour. It is
not asked when Unbreaking already saved the item or for a creative player's tools, and an item with no part costs
one table lookup. With no part, the vanilla amount applies.

To change wear without attaching a Part to an item, use an enchantment's
`minecraft:item_damage` effect (the component Unbreaking uses), or an injection.
A part does not get the wearing entity;
`host.players().acting_player()` names the player on the paths a player takes.

`ItemPart::get_equip_sound` is `IItemExtension.getEquipSound`: the sound event played when `event.stack` is equipped
in `event.slot` (`head`, `offhand`, and so on, or a mod's own place name). `event.sound` arrives with the stack's own
`equippable.equip_sound` (`None` for the generic armour sound); a part may set it to any `namespace:path` id, including
one from its own content mod's resources. A different answer for a different slot lets one item sound different in
different places. It is asked where the game decides an equip sound: a player's armour and off hand, a `LivingRef`
equipment change (mobs, armor stands and the dragon), a mount's saddle and a dispenser's armour. A mod that equips
items into its own places can ask the same hook from its own equip moment. It only chooses the sound; it cannot stop
the equip. Server-side.

## Mending repair

`ItemPart::xp_repair_ratio` is `IItemExtension.getXpRepairRatio`: the durability points Mending restores to a
stack of the part's item per point of experience (`ExperienceOrb.repairPlayerItems`), asked on the server once for
each item it repairs, from an orb or from `PlayerRef::give_experience_points`. `event.ratio` arrives as vanilla's:
the item's `minecraft:repair_with_xp` repair divided by `event.experience`, 2.0 for vanilla Mending. The repair
becomes `floor(experience × ratio)`, capped at the item's damage, and the experience it doesn't use goes on to the
next damaged Mending item, then to the player. A ratio left as it arrived keeps vanilla's repair exactly. One that
isn't finite is refused (vanilla's repair is used, with one warning per item), and a negative one counts as 0; a
ratio that takes a positive repair to 0 leaves the experience for the player. The `Host` is read-only.

To change Mending for every item at once,
change the enchantment's `minecraft:repair_with_xp` effect in a data pack; the ratio a part gets arrives with it. To
change it for particular items, vanilla's or another mod's included, attach a part to their item keys.

## Enchanting and pick block

Four methods, each with a read-only `Host`:

- `ItemPart::supports_enchantment` is `IItemExtension.supportsEnchantment` (both sides, `replace` contract): whether
  `event.enchantment` can be applied to the part's item (anvils, `/enchant`, compatibility-filtered `enchant_randomly`
  in loot and merchant offers, and the support check of `is_primary_item_for`). Each part returns `Option<bool>`: the
  first `Some(answer)` wins, and `None` falls through to the next part and then the enchantment's `supported_items`.
  Asked once per registered enchantment when parts install (world open, `/reload`, and client tag sync after
  `tags_updated`), with the item's default stack, and stored on the active enchantment and loot snapshots until the
  next install or the world closing: answer from the item and the enchantment alone. Creative anvil bypass,
  enchanted-book combining, enchantment conflicts, and `Host::enchantment_supports` (stock `supported_items`
  membership) keep their existing behaviour.
- `ItemPart::is_primary_item_for` is `IItemExtension.isPrimaryItemFor` (server-side, version 2): whether enchantment
  selection may offer `event.enchantment` to the part's item. `event.primary` arrives with enchantment support
  (`supports_enchantment` / `supported_items`) checked before `primary_items`; a plain `minecraft:book` arrives with
  `event.primary == true` and is asked so a listener may refuse it. Selection chooses the enchanting table's offers
  and clues, loot `enchant_with_levels`, trades and spawn gear, all inside a roll. So the part is asked once per
  registered enchantment on the server after `supports_enchantment` when parts install (world open and `/reload`),
  with the item's default stack, and selection reads the answers stored on that server's enchantment and loot
  snapshots until the next install or the world closing: answer from the item and the enchantment alone.
- `ItemPart::apply_enchantments` is `IItemExtension.applyEnchantments` (server-side): the enchanting table's result for the
  input stack and the list it chose (`event.enchantments`). `event.result` arrives as vanilla's (a book becomes
  an enchanted book, then each level is added). The input slot holds what the part leaves, and
  `player_enchant_item`, the `enchanted_item` trigger and `enchant_item` see it; the levels and lapis paid don't
  change. An invalid stack, or a count other than the input's, is refused, and vanilla's result is kept.
- `ItemPart::is_not_replaceable_by_pick_action` is `IItemExtension.isNotReplaceableByPickAction` (server-side): when a pick
  moves an item into a full hotbar, whether the stack in `event.slot` must stay. `event.not_replaceable` arrives
  as vanilla's (the stack is enchanted). The hotbar is asked from the selected slot on until a stack answers
  `false`, and the pick uses that slot; with every stack kept, it uses the selected one.

## Hand, break and name on the client

Three client-side methods change how the local player's client shows and handles a held stack. Each `event` field
arrives holding vanilla's answer, which the part may set either way, and an item with no such part costs one table
lookup.

- `ItemPart::should_cause_reequip_animation` is `IItemExtension.shouldCauseReequipAnimation`: whether the
  first-person hand lowers and rises again to show `event.stack`, the stack the hand holds now, in place of
  `event.old`, the stack it shows. `event.slot_changed` says the stack came from another slot (always false for the
  off hand). `event.reequip` starts `false` for the same stack changed in place or an equal one but for its damage.
  It is asked each client tick, for each hand, while the shown and held stacks differ; an empty hand isn't asked.
- `Hooks::should_cause_reequip_animation_in_slot` is the same question asked right after it, for every mod that
  listens and whatever the item, with `event.slot` naming the equipment slot (`mainhand` or `offhand`) and
  `event.reequip` holding the answer the item parts left. `ItemPart::should_cause_reequip_animation` and its fields are
  unchanged, so a mod built against it keeps working.
- `ItemPart::should_cause_block_break_reset` is `IItemExtension.shouldCauseBlockBreakReset`: whether a break
  restarts because the main hand changed. `event.stack` is the stack the break began with and `event.held` the main
  hand now. `event.reset` starts `true` when they aren't the same item with the same components (count and damage
  left out). `false` keeps the break and its progress; `true` sends the abort and a new start, from 0. It is asked on
  each tick of a break of the same block, in single player and on a server's client. A `true` for an unchanged stack
  restarts the break every tick, so it never finishes.
- `ItemPart::item_name` is vanilla's `Item.getName(ItemStack)`: the display name of a stack computed from its
  components on both sides, read across hover names (`Host::hover_name`), tooltips, the hotbar highlight, command
  feedback, and anvil rename comparisons. `event.name` starts as `None`, which keeps the default
  (`minecraft:item_name` or the item's own name); setting `Some(text)` replaces that default. `minecraft:custom_name`
  still wins over both everywhere. Only parts attached to the stack's item are asked, with a read-only `Host`.

```rust,ignore
#[mod_api::horizon_part]
impl ItemPart for DataModel {
    fn item_name(&self, _: &dyn mod_api::Host, event: &mut mod_api::ItemNameEvent<'_>) {
        if event.stack.count() > 1 {
            *event.name = Some(mod_api::Text::literal("Zombie Data Model"));
        }
    }
}
```

- `ItemPart::highlight_tip` is `IItemExtension.getHighlightTip`: the name drawn above the hotbar for the selected
  stack. `event.name` arrives as vanilla draws it (the hover name in its rarity colour, italic when renamed), and the
  text the part leaves is drawn at the same place and fade. It is asked once a client tick while the name shows. The
  name's timer still restarts only when the item or its hover name changes, so a tip that changes every tick doesn't
  keep it up.

## Grindstone, repair combining and container items

Three methods answer item questions that vanilla asks inside its menus and recipe matching. They run on both
sides, the server's menus and the client's own result display, so they take the loop `context` and no `Host`:
answer from `event.stack` and `context` alone, and fast. Each `event` field arrives holding vanilla's answer, which
the part may set either way, and an item with no such part costs one table lookup.

- `ItemPart::can_grindstone_repair` is `IItemExtension.canGrindstoneRepair`. `event.can_repair` starts with
  whether the stack is damageable. It is asked for the top input when both grindstone inputs are single stacks of
  the same item. `true` gives one item with the enchantments of both merged and only the curses kept (durability is
  merged only when the item has some); `false` gives two of an item that stacks, when the inputs match, and nothing
  otherwise. The input slots ask it too: a granted stack can be placed. A single enchanted input is never asked.
- `ItemPart::is_combine_repairable` is `IItemExtension.isCombineRepairable`. `event.repairable` starts with
  whether the stack has durability. Two single stacks of the same item in a crafting grid repair each other when
  both answer `true`. A `true` for a stack with no maximum damage is refused, with one warning per item, because the
  result needs one. The anvil keeps vanilla's test.
- `ItemPart::can_fit_inside_container_items` is `IItemExtension.canFitInsideContainerItems`. `event.fits` starts
  `true` for everything but a shulker box. It is asked by a shulker box's slots, a bundle (clicks and the `/item`
  contents) and the item slots a mod gives an item. A hopper filling a shulker box doesn't ask. A `true` for a
  shulker box lets shulker boxes nest: that is the mod's choice, bounded by the NBT readers' depth limit.

Global events cover the rest of these menus: `grindstone_place` and `grindstone_take` change a grindstone's result
after it is made, and `MenuPart::menu_slot_rules` answers per menu type and slot.

## Stopping a use

`ItemPart::on_stop_using` is `IItemExtension.onStopUsing`: it fires once on both sides (`HostSide`) whenever a use of
the part's item ends — whether the player released the button, switched hotbar slots, had the stack replaced, swapped
hands, finished using the item naturally, or a mob released its use. `event.stack` is the stack that was being used,
`event.entity` is `None` for a player or `Some(id)` for a mob, `event.hand` is the hand that held it, and
`event.time_left` is the remaining ticks (`0` when the use finished naturally). It fires after the active use state is
cleared (and after `release_using`, `living_entity_use_item_finish`, and the finish interaction vibration), so a
listener sees no use in progress. An emptied hand (such as `/clear` or a broken shield) ends silently without firing
`on_stop_using`.
