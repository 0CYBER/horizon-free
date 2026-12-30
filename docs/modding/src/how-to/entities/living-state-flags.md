# Living entity state

`host.living(entity)` and `host.mob(entity)` give you handles for living entities and mobs. State flags follow vanilla ownership: the ones `LivingEntity` owns read and write through `LivingRef`, the ones
`Mob` owns through `MobRef`. Reads take the shared host, writes the server one; a stale handle or a kind the game keeps
no such state for reads `None` and writes `false`, as every handle does.

## Living flags

Through `LivingRef`: the glide (`is_gliding`, `gliding_ticks`, `start_gliding`, `stop_gliding`), the sleep of a server player or a
villager (`is_sleeping`, `sleeping_pos`, `start_sleeping`, `stop_sleeping`, `set_sleeping_pos`, `clear_sleeping_pos`),
the jump flag (`is_jumping`, `set_is_jumping`), climbing (`is_climbing`, the same `onClimbable`
movement uses, including the gliding exclusion for vines), the baby read (`baby`) and shield blocking
(`is_blocking`: `LivingEntity.isBlocking`, an item with `blocks_attacks` in use past its block delay, for players
and mobs). Server player sleep writes
work for the integrated owner, LAN guests and dedicated-server guests in the level in place, both inside and
outside their own turn; guests in another dimension and fake players refuse all four sleep writes without
mutation. A suspended outer actor is unavailable during a nested turn. Glide counters, starts and stops follow the
same authoritative body across turns; `LivingRef::start_gliding` (server) and `ClientHost::start_local_player_gliding`
(client, typically from `player_tick_pre` so the tick sends `START_FALL_FLYING`) write the raw fall-flying flag
without running `Player.tryToStartFallFlying` elytra eligibility checks. These reads do not add client tracked-entity coverage.

`is_jumping` reads the current jump flag of the player in place or a mob. A guest outside their turn reads
`false`. Only the player in place accepts `set_is_jumping`. For a mob, `MobRef::jump` queues a request that
its jump control applies when it next ticks. The flag can clear while the mob is still in the air.

`start_sleeping` requires a bed with an available sleep shape before changing any state (a villager also refuses an
occupied bed). It moves the sleeper onto that shape and occupies the bed. `stop_sleeping` stands the sleeper up
beside the bed with the normal wake animation, teleport and pose sync; the usual level pass frees a player's bed.
`set_sleeping_pos` and `clear_sleeping_pos` only change a player's sleeping position/pose, without moving them,
occupying a bed or playing a wake animation. The next entity sync publishes the changed pose and bed to clients.
Villagers use `start_sleeping`/`stop_sleeping`, not the raw player position setters.

`EntityRef::set_sprinting(host, sprinting)` (`Entity.setSprinting`, server only) pairs with `EntityRef::is_sprinting`:
for a player (integrated owner or guest, parked or acting), it updates the sprinting flag, the `minecraft:sprinting`
movement speed modifier, and the guest's stored sprinting state so it survives turn boundaries; for a mob, it sets the
shared sprinting flag (which mob movement speed reads as the same modifier) and marks it for sync. It returns `false` on
a client, for stale handles, for kinds with no sprinting flag, and for a guest with no body yet.

## Portals and leashes

`EntityRef::portal_cooldown` takes `&dyn Host` and reads the remaining portal cooldown in ticks from the
server's portal state: a player's own (the acting player inside its turn and other players outside it), and the
level's for mobs, items, experience orbs, boats, minecarts, primed TNT, falling blocks, arrows and the other
projectiles a chunk saves, fireworks and tridents; an ender pearl's comes from End gateways only. Zero means no
cooldown; `None` means a kind with no portal cooldown (armor stands, the separately modelled dragon and others), a
client, or a stale, parked or otherwise unavailable handle. The read does not load levels.

`EntityRef::set_portal_cooldown` takes `&mut dyn ServerHost` and writes the value the read returns, for the kinds
whose cooldown the level's portal walk owns: mobs, items, experience orbs, boats, minecarts, primed TNT, fireworks,
tridents, arrows and the other projectiles a chunk saves. A positive value blocks portal entry on the next tick (and
is refilled while the entity stands in a portal), and `0` lets it enter at once. A negative value, a client-side write
and a stale handle are refused (`false`). The write also refuses a player, an acting guest, a
falling block and an ender pearl by name: each keeps its cooldown in a store of its own (the player and guest portal
states, the falling block's saved field, an End gateway traveller) that this write does not own, so a write can only
reach them once that kind has its own owner decision.

`MobRef::can_use_portal` reads the existing server portal decision for a mob in the current level, including mounts and player riders. It takes `&dyn Host`: `Some(false)` means the mob is ineligible, while `None` means a client, stale or unavailable handle, parked mob, or the separately modelled dragon. It does not load a level.

`EntityRef::leash_holder` takes `&dyn Host` and reads the live lead of a mob or boat. `LeashHolder::Unleashed`
is a definite absence; `Entity` holds an existing entity handle for a player, mob or boat, and `Knot` holds
fence coordinates. `None` means an entity that takes no lead, that the entity or holder is unavailable, that the
level is parked, or that a saved holder has not resolved; this read neither loads a level nor changes the lead.

`EntityRef::leash_to` and `leash_to_knot` take `&mut dyn ServerHost` and hand the lead to a player, mob, boat or
fence as `Leashable.setLeashedTo` does: the entity lets go of any other holder and gets off its vehicle, and neither
`canBeLeashed` nor the distance is asked, so a holder too far away snaps the lead on the next tick. `detach_leash`
drops the lead as an item or removes it; a mob's removal fires `entity_unleash`.

For a tow line that starts pulling at 10 blocks and breaks past 20, call
`boat.set_leash_distance(host, Some((10.0, 20.0)))?` on the server. Set the distances on the mob or boat being
towed. The spring measures between the rope's attachment points. Attaching a player's lead and checking for a
break both measure between the entities' box centres. Changing the distances also affects a lead already attached.
The setting lasts until the entity unloads, even if the holder changes. Use `None` to restore vanilla's distances
(6 and 12 blocks, or 10 and 16 for ghasts and happy ghasts). Both values must be finite and satisfy
`0 <= elastic <= snap`. A `LeashDistanceError` leaves both unchanged. For very long leads, the mob's AI home
radius stops growing at 46,340 blocks so its square fits in a signed integer. The rope still uses the full distances.

## Physics

`EntityRef::no_physics` takes `&dyn Host` and reads `Entity.noPhysics`: whether the entity's moves pass
through blocks. A player's is its spectator state; a mob's and an unsimulated kind's is the value a mod
wrote, `Some(false)` until then; an armor stand's is `Marker || NoGravity` until a mod writes it; an item
entity reads `None`, because its own tick recomputes the flag from the blocks it is in. The ender dragon, an
area-effect cloud, an ominous item spawner and a shulker bullet start at `Some(true)`, the value their
constructors set, and answer it until a mod writes another.
`set_no_physics` takes `&mut dyn ServerHost` and writes it on the server only.
It is refused for a player, an item entity and a vex, whose own tick rewrites the flag. An arrow's or a
trident's write also updates the synced flag clients read. An armor stand recomputes the flag as
`Marker || NoGravity` when it is loaded, so its write is not persisted; an unsimulated kind keeps the value
in its saved compound.

## Mob flags

Through `MobRef`: `no_ai`/`set_no_ai` (`Mob.isNoAi` and `setNoAi`: the mob stands, saved as `NoAI`) and
`set_baby` (`Mob.setBaby` through the canonical species-specific setup). Ageable mobs start at their species'
baby age (`-48000` for a sniffer, otherwise `-24000`) or become adults at `0`, including the age-boundary
attribute, navigation and AI changes. Their age is saved as `Age` where the kind saves one. Non-ageable babies,
such as zombies and piglins, keep their non-growing baby state instead. A species with no baby form refuses
`set_baby` without changing anything. Neither `set_baby` nor `set_no_ai` changes `PersistenceRequired`.

`ai_paused`/`set_ai_paused` pause a mob's AI step while its physics runs on, as vanilla's `isImmobile` does for a
dying mob or a stunned ravager. A paused mob skips `Mob.serverAiStep` whole: its Brain or its goal and target
selectors, its navigation and its controls, for brain mobs (allays, piglins, villagers) and goal mobs alike.
`LivingEntity.aiStep` runs with every move input and the jump flag zeroed, so it still falls, swims, is pushed,
knocked back, hurt and killed, which `NoAI` does not allow. Its path, move target, target, running goals and brain
memories are kept and resume on the next AI step, and the navigation timeout does not count the pause. `NoAI` is
neither read nor written. The pause is saved with the mob as an attachment-style value (`horizon:attachments`,
`horizon` / `ai_paused`, never a vanilla key) and read back on load. A refusal is a `MobAiPauseRefusal`: `Stale`
(another epoch's handle or no such entity), `Client`, `HeldOut` (a mob held out of the level for its own tick),
`NoAiStep` (the dragon and its parts) or `NotAMob` (a player, an armor stand). None changes anything.

```rust
// A spawner's movable no-AI mob: paused once, and still paused after a reload.
if let Some(mob) = host.mob(entity) {
    let _ = mob.set_ai_paused(host, true);
}
```

The persistence pair `persistence_required`/`set_persistence_required` reads and sets `Mob.isPersistenceRequired`;
vanilla gives that setter no way back. `requires_custom_persistence` is a separate despawn predicate
(`Mob.requiresCustomPersistence` and its species overrides): passengers, leashes and species-specific reasons
such as an enderman carrying a block. It is independent of `PersistenceRequired` and `NoAI`, not an alias for
either flag. The separately modeled dragon has no such predicate and answers `None` to this query, even though
its persistence flag can be read and set. A `/summon` and a spawn egg set their flags before the entity-join hook
runs, so a mod's own write in that hook is what stays.

`living.set_sprinting(host, sprinting)` (`living_set_sprinting`) sets the shared sprinting flag of a mob, the one `Entity.setSprinting` writes (a cat or ocelot dashing after its target keeps it), and sends it to the players tracking the mob. It returns `false`, changing nothing, for a player, a guest, an armor stand, the dragon or a stale handle: a player's sprint is what their own client reports, so the server could not hold it.
`living.set_tamed(host, tamed)` (`living_set_tamed`) sets whether a tamable mob (a wolf, cat, parrot or horse) is tame, as vanilla's `TamableAnimal.setTame(tame, false)` does: the owner stays as it was, and the taming side effects (the owner's advancement, the particles, the attribute update) do not run. It returns `false`, changing nothing, for a kind that cannot be tamed, a player, an armor stand, the dragon or a stale handle. `living_is_tamed` reads the flag back.

## Riding topology and resident handles

`EntityRef` names only an entity resident in the current level. A rejected Mob
passenger can remain a full object in a riding tree without becoming resident;
its saved UUID does not make another object's handle refer to it.

`is_passenger` and `is_vehicle` describe the actual relationships, including
retained off-level objects. Thus `is_passenger` can be `Some(true)` while
`vehicle` is `None`, and `is_vehicle` can be `Some(true)` while `passengers`
returns an empty list. Dying passengers keep their place until removed.

`passengers` returns only resident direct passengers in boarding order.
`indirect_passengers` walks the full tree depth-first, through retained objects,
and omits only unrepresentable handles: a resident grandchild below an off-level
passenger appears. `root_vehicle` also traverses retained intermediaries,
but returns `None` if the actual root is off-level; it never returns a resident
descendant in its place. `is_passenger_of_same_vehicle` compares the actual roots,
so two resident entities can share an off-level root even though neither can
obtain its handle. Cyclic relationships have no root and return `None`.

`controlling_passenger` chooses the actual first passenger before checking whether
its handle can be returned. An off-level first passenger means `None`, not a later
resident rider. All these reads refuse stale input handles; none loads a retained
object into the level or exposes a handle for it.

On a client, `vehicle`, `is_passenger`, `passengers`, `root_vehicle`, and
`is_vehicle` also answer from applied `SetPassengers` packets for tracked entities
and the local player, with passenger handles in packet order and stale, untracked,
or cyclic links safely ignored. Ender Dragon parts resolve as live client handles
with empty riding relationships and never become packet graph endpoints.

During boat or cart destruction, mob dismount notifications run, but remaining
riding relationships are unlinked even when a listener cancels. Each mob keeps its
resident or off-level classification, and descendant state remains frozen.
Cancellation can prevent ejection while the vehicle remains live, including
underwater or activator ejection.

## Behaviour switches

Five switches are Horizon's own, not vanilla's, and sit on a mob: none is saved with it, so a mod sets them again
when the mob loads. Each reads back through its own call and returns `false` (or `None` from a read) for anything
but a mob.

`entity.set_targetable(host, false)` takes the mob out of every other mob's target selection: the nearest-attackable
and hurt-by goals skip it, a target another mob holds on it is dropped at that mob's next check, and `mob.set_target`
on it is refused as for any invalid target. Brain-backed species pick targets through their sensors, which it does
not reach. `entity.set_leashable(host, false)` refuses a player's lead on the mob (`Mob.canBeLeashed`); `true` gives
the species' own rule back and does not let a species lead that vanilla refuses. `entity.leash_to` skips the rule, as
in vanilla, and a lead the mob already holds is kept.

`mob.set_navigation_ticks(host, true)` lets a `NoAI` mob follow the path or move a mod gave it: `PathNavigation.tick`,
the move, look and jump controls and the travel they drive run, with gravity, fluids and pushes, while neither goals
nor brains do, so it goes only where `move_to` or `move_to_path` sent it. It changes nothing without `NoAI`, and a
mob whose AI a mod paused stays paused.

`entity.set_tracking_range(host, Some(blocks))` gives the mob its own tracking distance in blocks (rounded up), in
place of its type's: a client within it is sent the mob, still capped by the client's view distance and scaled by
`entity-broadcast-range-percentage`. `entity.set_activation_range(host, Some(blocks))` gives it its own distance to the
nearest player within which it runs its full AI every tick under dynamic activation of brain (`[entities] dab`); with
that setting off every mob runs its AI at any distance and the range changes nothing. `None` restores the default for
both. A range that is not finite or is negative is refused.

## Entity-type default attributes

`host.entity_type_default_attribute(entity_type, attribute)` (`ItemsHost`, side both, `Metadata` access) reads an
entity type's default value of `attribute` without spawning one (`DefaultAttributes.getSupplier(type).getValue(attribute)`).
It returns the supplier base clamped to the attribute's range — what a fresh entity reads before any saved values or
modifiers — including mod-declared entity rows and attribute additions. Names follow `Identifier::parse` (`zombie` and
`:zombie` resolve in `minecraft`). It returns `None` for an unknown entity type, a type without a supplier (such as
`minecraft:item`), an attribute the type lacks, an unknown attribute, or an invalid identifier.
