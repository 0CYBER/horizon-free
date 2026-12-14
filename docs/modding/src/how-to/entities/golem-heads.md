# Golem heads

Add blocks that can serve as a snow, iron, or copper golem's carved head with
the block tag `horizon:golem_heads`. For example,
`data/horizon/tags/block/golem_heads.json`:

```json
{"values": ["mymod:carved_melon"]}
```

Entries add to vanilla's carved pumpkin and jack o'lantern heads. Vanilla
`minecraft:carved_pumpkin` and `minecraft:jack_o_lantern` continue to build
golems even when `horizon:golem_heads` is absent or empty.

Tags use normal world-open and `/reload` tag resolution. Placing a tagged block
on a snow, iron, or copper golem base triggers golem construction even when the
block does not use the carved pumpkin template; if the block carries a `facing`
property, a copper golem's chest inherits that facing (defaulting to `north`).
Removing entries on reload restores vanilla behavior.
