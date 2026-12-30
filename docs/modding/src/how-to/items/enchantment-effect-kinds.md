# Custom enchantment effect kinds

Implement `Hooks::enchant_effect_v2` to handle custom
`minecraft:post_attack` effects on any landed melee hit:

- Player hitting a mob (direct melee, spear stab, sweep).
- Player hitting a player (direct melee, spear stab, sweep).
- Armed mob hitting a mob.
- Armed mob hitting a player (melee and spear stab).

The original `Hooks::enchant_effect` still receives player hits on mobs with
its `u32` victim ID. Implement just the new listener to avoid handling those
hits twice. No manifest change is needed.

An entry dispatches when:

- The enchantment's `slots` cover the main hand.
- `enchanted` is `attacker` and `affected` is `victim`.
- `effect.type` has a namespace other than `minecraft:`. A bare type name uses
  the `minecraft` namespace.
- The entry's `requirements` pass against the hit's damage type, attacker,
  victim and victim origin.

The event provides the enchantment ID, effect kind, borrowed `Tag` payload,
enchantment level, `attacker` and `victim` (`EntityRef`, the victim may have
just died), and the `weapon` stack the attacker hit with.

Other components and attacker/victim pairs, and entries nested inside
`minecraft:all_of`, do not dispatch this hook. An unclaimed kind does nothing.
Payloads are converted to retained NBT when definitions load; invalid payloads
refuse the definition rather than failing during a hit.

## After a hit of the mod's own

A real attack runs the `post_attack` effects by itself. A mod that deals damage another way (a
beam, a weapon that hits several mobs) runs them with `victim.post_attack_effects`, once the hurt
call has answered true:

```rust,ignore
if victim.entity().hurt(host, "minecraft:magic", 6.0, None, Some(caster)) == Some(true) {
    victim.post_attack_effects(host, "minecraft:magic", None, Some(caster), Some(staff))?;
}
```

Thorns on the victim's armor runs first, then the weapon's Fire Aspect, Bane of Arthropods and
data pack effects, each if its requirements accept this damage. Vanilla's Fire Aspect asks for a
direct hit, where the direct and the causing entity are the same one, so this beam sets nothing on
fire. `None` for the weapon uses what the causing entity holds. The call deals no damage
or knockback of its own. It answers false for a victim that isn't a mob: a player's effects run
only with a real hit. Custom effect kinds are asked only when a player is the cause.
