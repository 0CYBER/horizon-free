# Reading tags in custom loot evaluation

`LootFunctionEvent` and `LootConditionEvent` carry `tags: &dyn Tags` alongside
their owned context and candidate snapshots. This is a read-only view of the
merged tags used by the current loot evaluator, not a full `Host`.

Resolve an `Identifier` with `event.tags.key(&id)`, retain the resulting `TagKey`,
and call `is_in_tag(item, tag)` for item membership. A retained key keeps its
identity across reloads, but its members come from the current evaluation's tables.

Use `lookup_items(tag)`, `lookup_blocks(tag)` or `lookup_fluids(tag)` when the
difference between missing and empty matters. `Missing` means the tag did not
bind, including when a required reference failed. `Members(keys)` preserves
registry tag order and can be empty. `Unavailable` means the evaluator cannot
establish binding or map every member to a key. For example, a resource-only
loot load without the block registry cannot verify block tags.

The list methods `items(tag)`, `blocks(tag)` and `fluids(tag)` still return
`Some(Vec::new())` for an unknown tag and `None` for an unavailable mapping.
To enumerate bound names, including empty tags, use `item_tag_names()`,
`block_tag_names()` or `fluid_tag_names()`. A single lookup needs no list of names.

The same Tags resource crosses Wire for native and wasm callbacks. Neither
callback gains a mutable game host or an opportunity to change tags. No tag
snapshot is copied when a loot hook has no subscribers.
