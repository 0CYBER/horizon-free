# Piston push reactions

`BlockPart::piston_push_reaction(event)` returns `Option<PushReaction>` for
`event.state`, without a Host. `None` preserves the block properties. Values
are `PushPull`, `Push`, `Popped`, `Immoveable`, and `IgnoreEntity`.
Answers must depend only on state and agree on both sides. They are resolved
when parts are installed at load and reload; simulation and client replay
read one cached answer. Removing the last subscriber restores the properties.

The order is the reaction first, then the shared block-entity rule for
push-pull and ignore-entity only. Unbreakable hardness, immovable reactions, and
push-only in the wrong direction refuse before `piston_carries_block_entity` is
asked. A push-only block pushed in line moves with its block entity without the
carries hook being asked, so `None` or `Some(false)` cannot keep it in place.
On the default branch the carries hook is asked only for an otherwise-pushable
block; for one with a block entity, only `Some(true)` permits movement, and
`None` and `Some(false)` refuse it.

The carry machinery takes the entity and attachments out before a
source is overwritten, holds them in the moving piston (including mid-move
saves), and installs them at the destination without inventory drops.
For example, a chest with 27 slots and seven diamonds in slot 4 remains intact
at its source when push-pull has no carry answer. With carry true, all seven
diamonds remain in slot 4 at the destination, with exactly one block entity.
Push-pull alone is refused. Push-only in line reaches the destination outcome
with no carry answer at all; push-only in the wrong direction is refused.

`Popped` destroys the block through the normal drop and removal
paths without asking the carry hook. The chest drops its seven diamonds once,
and no block entity travels. The destruction callback and entity push-reaction
query remain separate APIs.

Position-owned names, lock/loot/source fields, container limits and hopper cooldowns
travel in the carried payload, including saves during movement. Open menus close;
opener counts, animation state and render membership are invalidated rather than
retargeted. The destination becomes a fresh ticker holder. A vanilla entity whose
state exists only in raw saved data or a separate circuit store (for example a
comparator), and any payload borrowed by its ticker, is refused:
there is no live owned payload to transfer safely.
