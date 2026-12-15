# Block pick results

The game uses `BlockPart::clone_item_stack`, with the owning `ServerHost`, typed level,
position, state, and `include_data`. The requesting player runs as the acting player, so the
part can name them with `host.acting_player()`; when no requesting player can be
resolved the part is not asked and the game's item is kept. Return `None` to keep the ordinary
game result. The active block Part is queried once; the creative pick path then adds
block-entity components when requested. The guest packet path (`PickItemFromBlock`) and the
`PlayerRef::clone_item_stack` host call use that same query.

Diverges from upstream: upstream's `block_clone_item` query is folded into this
existing hook, not exposed as a second interception point. See the modding book's
[Block Parts](modding/src/concepts/parts/block-parts.md).
