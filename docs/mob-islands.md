# Parallel mob tick: reach and acceptance requirements

Design: [#14457](https://github.com/horizon-rust/horizon/issues/14457).
Implementation: `crates/horizon-client/src/game/creatures/mob_islands.rs`.
The parallel mob loop (`mob_group.rs`, `mob_islands.rs`, `prep.rs`) is currently compiled only with the nondefault
`upstream-parallel-mobs` feature (`game/mobs/creatures/mod.rs`), so `parallel_tick` does not run mob islands in the
default build; the other parallel phases follow the setting.
Design approval and normal implementation review are separate gates.

## Reach is a correctness contract

Two mobs may run in different groups only if neither turn can read or write state whose serial
ordering depends on the other. Bounds must cover the entire turn, including positions reached
after movement or teleportation, nearby queries at those positions, pushes, and brain events.
An initial resting, unloaded, sitting or leashed state is not proof of independence: earlier
turns can change another mob before its turn.

When changing a mob's movement, locomotion attributes or effects, teleportation, query range,
remembered entity references, or cross-mob writes:

1. Audit `reaches`, `jump`, `reads_villages`, ID links and the production fallback checks.
2. Extend the conservative bounds, or keep a serial fallback for every affected tick until
   those bounds are established. Never use an unsupported local bound to keep a tick parallel.
3. Add or extend a behavioral regression with independently placed interacting mobs. Check
   that the planner joins them or that the production entry point actually falls back.
4. For a supported parallel interaction, compare grouped and serial outcomes and assert that
   multiple groups really ran. For a fallback, check production and verify, including that
   verify does not execute a cloned reference tick. A serial-only test cannot prove grouping.

Verify logs discrepancies and retains the grouped result. It is diagnostic coverage, not a
production recovery mechanism or a substitute for the reach audit.

## Locomotion bound

Initial velocity does not bound a mob's movement during its turn: `MoveControl.tick` sets the
mob's `speed` from a goal's speed modifier and the movement or flying speed attribute, and
`LivingEntity.travel` accelerates by it before the mob moves. The `2 * |v| + SLACK` term is the
reach of a mob whose locomotion is its type's (`default_locomotion`). Any other mob, changed
attributes or a Speed, Slowness, Jump Boost or Dolphin's Grace effect, whatever its role or NoAI
state, adds `locomotion(m)` to its reach. A value that isn't finite keeps the tick serial.

Derivation. In one turn the mob moves once (`do_move`), by its velocity after the turn changed it;
friction scales the velocity only after the move. So the displacement is at most `|v0|` (the
velocity it starts with, pushes included: the existing `2 * |v| + SLACK` term) plus everything the
turn added before the move:

- `moveRelative(amount, input)` adds `input * amount` with the input normalized when longer than
  1, so it adds at most `|amount|`. Its `amount` is, by travel mode: on the ground
  `getFrictionInfluencedSpeed`, which is `speed` (Horizon's `friction_speed`: `speed` for a
  friction of 0.6 or less, `speed * 0.216 / friction³ < speed` above); in the air the flying speed,
  `0.02` or a tenth of `speed` for a ridden mount; in water `0.02 + (speed - 0.02) * efficiency`,
  at most `max(0.02, speed)`; flying mobs the type's air speed or `speed` (allay, nautilus,
  dolphin); fish and other swimmers constants of at most 0.1 or `speed`. So one call adds at most
  `push = max(speed, air speed, 0.1)`. A turn makes at most two: travel's, and one of a jump (a
  rabbit's hop, a mob's push forward in water) or a swimmer's climb (`0.1 * speed`).
- A jump sets the vertical velocity to the jump power: the jump strength times the block's jump
  factor (at most 1), plus 0.1 per Jump Boost level. A sprinting jump adds 0.2 horizontally, a
  ridden horse's jump 0.4 forward, a ridden camel's dash `22.2222 * movement speed` along its look
  and 0.6 up (`Camel.executeRidersJump`).
- `speed` is at most `max(|speed now|, modifier * max(walk, fly))`: the move control's value from
  this turn, or the one it left last turn when it doesn't run. `modifier` is the largest of the
  current move and navigation modifiers and `MAX_SPEED_MODIFIER` = 4.0. Audit of the vanilla
  values: goals and behaviours pass constants of at most 2.25 (panics, tempts, avoids), a llama
  following a caravan grows its own up to 3.6, a husk's spear charge on a camel husk uses 4.0
  (`SpearUseGoal`). Content mods carry no goal speeds; native mods' goals run only while every
  mod is quiet, which excludes registering goals.
- `walk` is the movement speed with every modifier that only lowers it left out and every one
  that can rise in the turn at its highest: the larger of the base and the type's speed, plus an
  enderman's 0.15 attack bonus, times the speed bonus, the sprint's 1.3, each Speed effect's
  `1 + 0.2 * level` (Slowness left out: it can expire before the move) and a witch's Swiftness
  (1.2, it can finish drinking in its turn); at least the effective value. `fly` is the larger of
  the effective and the type's flying speed.

So `locomotion = 2 * push + dash + 0.4 + 0.2 + jump`. Dolphin's Grace only changes the water's
friction, which applies after the move. Leaps whose velocity doesn't depend on the attributes (a
frog's or goat's long jump, a breeze's) are the same for a changed mob as for its type, and stay
in the default term. Ordinary effects give small bounds (Speed II on a cow: about 4 blocks); a
speed of 96 gives a body hundreds of blocks wide, which joins most islands: right, but serial.

The resource-backed regression gives a stationary cow a movement speed of 8: it joins the next herd,
96 blocks on, and not the one after, runs into it over 20 ticks while two groups run, and matches
the serial mobs and level random in production and verify.

## Mobs that skip their AI (DAB)

With `[entities] dab` on ([hosting](hosting.md)), a far mob's goals, brains and `customServerAiStep` run on some
ticks only (`mobs/dab.rs`). The reach bounds stay valid: they bound what one turn can add to the velocity, and a
turn without AI adds less (no goal sets a speed, the move control keeps the `speed` of its last AI tick, which the
locomotion bound already allows). Which ticks skip depends on the mob's age and its nearest player, which the loop
reads the same way in a group and in the serial loop (`MobsNearest`), and a skipped turn draws no level random, which
the ordered draws allow as a turn that draws less.

## Owner teleports

`TamableAnimal.tryToTeleportToOwner` (`FollowOwnerGoal`, `TamableAnimalPanicGoal`) puts a pet on
a block within 3 of its owner's on each horizontal axis and 1 vertically, feet at the block's
bottom centre. The owner is a player, and players are read-only during the mob loop, so the plan
knows where each stands: the host's player and the guests a mob can see. For each player the pet's
owner can be (`tame::owned_by`), the destination box (the pet's body over those blocks), grown by
its motion, is a second place of the pet's island (`Away`), with its reads around it. The pet
joins the mobs near its owner and no mob between. A pet whose owner isn't in this level gets no
such place: it cannot teleport. The resource-backed regression teleports a wolf, a cat and a
parrot from one herd to their owner in the next, with the third herd in a group of its own.

## Villager points of interest

A villager's claims are the points it already holds (its snapshot's `job`, `bed`, `potential_job` and `meeting`, at any distance) plus the POI blocks it could claim this tick: acquisition (`pois_in_range`) searches the world's POI index within 48 blocks (`POI_CLAIM`), so the planner enumerates those blocks (`villager_brain::pois_in_block_box`) once per column of villagers and claims their points, not the whole 48-block box around every villager. With no POI block in range a villager claims nothing and joins no village reader, so herds of villagers with no beds or job blocks tick apart however far a reader's village reads reach (#15519). A column too wide to enumerate (a teleporting meal's body reaches the world's floor) keeps the whole acquisition box instead.

## Teleport consumables

A mob that finishes an item whose consumable has `ConsumeEffect::TeleportRandomly` (chorus fruit;
a fox eats it in `Fox.aiStep`) lands within half the `diameter` of where it stood on each axis
(`Entity.randomTeleport`), then drops to the first ground below, as deep as the world goes. Its
reach adds `diameter / 2 + 1` to its motion, and its body reaches down to `i32::MIN`. The check
reads the item, never the species. The regression puts a fox 85 blocks above one herd; it joins
that herd only, eats, lands, and matches the serial result with three groups.

## Raids

A raider's hurt order comes from a process-wide counter (`raider::next_hurt_seq`), and `raids.rs`
compares it only among one raid's raiders. A raid's raiders share an island, so their order is the
serial one. The numbers themselves differ from the serial run's; verify compares mobs without
them, as it does `section_seq`. The regression puts one raider in each of two far herds.

## Wither and warden

Neither reaches the whole level. A wither's side heads keep their targets by id and look them up
in the level's mobs (`wither::target_pos`): those ids are links. A new head target is picked
within 20 blocks, inside its reads. A warden keeps its suspects, memories, noted attackers and
pending vibration as mob ids, read and angered at any distance: every id in its state is a link.
The suspects it keeps by UUID resolve only to the host's player during the loop, serially as in
groups (`LoopLookup`).

## Villagers draw their own random

The ordered level random (above) makes a mob's first draw wait for every mob before it in the
list, on every group. A villager's brain draws on nearly every turn (behaviour durations in
`Timed::begin`, one-in-N rolls such as `nextInt(20) != 0`), and the result of most rolls decides
what the villager does in the same turn, so those draws cannot be put off. With
`HORIZON_PARALLEL_TICK` on, the brain therefore draws from a `LegacyRandom` seeded from a hash of
the mob's id and the game time (`parallel::villagers_own_random`, `villager::tick_brain`), not
from the level random. The seed takes no draw, so the villager's own random (movement, looks,
sounds) keeps vanilla's sequence. No villager waits for another mob's draws, and a measured world whose
only level-random draws were villagers' had none left to wait for.

This is a deliberate departure from vanilla's draw order, accepted for the parallel tick: the
odds of every roll are vanilla's, the values are not the ones a vanilla level would give, and the
level random is no longer advanced by villagers. The serial loop draws the same way while the
switch is on, so the grouped result still equals the serial result and `verify` compares like
with like. With the parallel tick off nothing changes, and the villager parity harnesses (which
pin vanilla's exact draws) run with it off. A test turns the switch on with
`parallel::OWN_RANDOM_TEST`.

## Every turn draws its own random

The villagers were not the only mobs that draw every tick. A fish that leads a school rolls one
in 200 on the level random on every tick (`aquatic::school_tick`), a parrot one in 400, and the
brains of the other mobs draw their durations. Each of those draws is a barrier across the lanes:
the mob waits until every lane has passed its place in the list. The official server's capture of
2026-11-13 (50 players, 4 cores, about 2,500 mobs ticking) shows what that cost: 131 salmon took
76 µs a turn and two parrots 540 µs, against 5 µs for a zombie, nearly all of it waiting, the
process used 1.4 cores, and the loop took as long as the serial one.

With `HORIZON_PARALLEL_TICK` on, a turn's level-random draws therefore come from a `LegacyRandom`
seeded from the mob's id and the game time (`parallel::mobs_own_random`, `mob_turn_random`,
`Group::tick`), as the villagers' brains already did, and the mob loop no longer advances the
level random. The same reasoning holds: vanilla's odds, not its values, which no player can rely
on since the level's stream is shared with every chunk's spawns and blocks; the mob's own entity
random keeps vanilla's sequence; the serial loop draws the same way, so the grouped result equals
the serial one; with the parallel tick off nothing changes. The ordered stream stays for the
turns' new RNGs (`in_seed_order`) and the lookups by id.

## Why a tick ran serially

A capture (`horizon-ctl profile`, `/profiler`) counts every tick of the loop under `mob_islands.ticks`, labelled
`verdict`: `grouped`, or the rule that kept the tick serial: `one_lane`, `mods_hook_turns`, `few_mobs`
(under 256 mobs in the loop), `repeating_seeds`, `mod_effect`, `few_ticking`, `over_budget`, `one_island` (one island holds more than
three quarters of the ticking mobs) and `one_group`, or one of four that say a reach has no finite bound, which keeps every mob of the level
serial: `unbounded_state` (a mob's position or velocity is not finite), `unbounded_locomotion`,
`unbounded_meal` and `unbounded_lists`. The server log names the first such mob, once a minute. The gauges `mob_islands.ticking`, `.islands` and
`.largest_island` hold what the last plan that got that far found. Read them with
`horizon-perf query series` on the capture.

## Native mods and the profiler

What a mod can run in a mob's turn: the hooks of its tick, `native_living_change_target`,
`native_living_heal`, `native_living_breathe`, `native_living_drown`, `native_living_fall`,
`native_living_death_message`, `native_living_incoming_damage`, `native_living_damage_pre` and
`native_living_knockback`; the hooks of its move, `native_trample` (farmland it falls on),
`native_block_step_on` (a content mod's block it touches), and the block parts it asks there,
`native_fall_on`, `native_bounce_on`, `native_step_on` and `native_entity_inside` (the block it
lands on, the one it bounces off, the one underfoot, and the ones its sweep crosses).
Movement also uses
`native_friction`, `native_block_speed_factor`, `native_block_jump_factor`, `native_is_ladder`,
`native_makes_open_trapdoor_above_climbable`, `native_living_speed`, `native_living_jump_power`,
`native_living_flying_speed`, `native_fluid_flow` and `native_sound_type` (the surface under it,
the speeds it travels with, the fluid that pushes it, the ladder it climbs and the sound its step
makes); the questions its AI asks while it ticks, `native_block_path_type` and
`native_adjacent_block_path_type` (how it types the blocks of the path it finds),
`native_living_visibility` and `native_enderman_anger` (what may see it, and an enderman a mod
keeps calm), and `native_can_entity_destroy` and `native_entity_mob_griefing` (what it may break,
and whether it may change the world at all); `native_ender_entity_teleport` (an enderman's or a
shulker's own teleport, in its AI step); a content mod effect's ticks; and the two it calls without
waiting, `native_living_jump` and `native_living_damage_post`. The parallel build finds which using
its static scanner: the loop stays serial when a mixin injects into one of those hook points, into
any other function of a module a turn can reach, or a trait package defines a function named for a
hook the turn waits on (all but the last two). The rule for modules: a target lies outside a turn
only when it names a module inside the window's own drawing — the renderer, the HUD, widgets and
shared screen drawing, the options screens — or inside the wire's codecs, framing and packets.
The rest of the render crate lies inside: a turn reads its world data, collides through it and
draws the level's random with it, and every part hook's forwarder reads its `api_context`, so a
mixin there, like one into any module the scanner cannot place, keeps the tick serial. That is the
side to err on: an unknown module costs parallelism, a module the turn does run would cost the
order of the simulation. A game built without that finding, with trait mods, stays
serial too. While no mod hooks, grouped turns skip the hooks that hand something back (no mod
listens) and keep the two notifications, which the server thread tells at the join, ordered by
turn. A mob carrying a content mod's effect keeps the tick serial while mods
are loaded. The entity tick Pre's cancellations are heard before the loop and passed to every group.

A lingering potion cloud doses its mobs at its own place in the join order (#12183): a cloud
that joined before some of the loop's mobs doses before the turn of the first of them, every mob
in its box, whatever their island. A tick with such a dose runs serially. A cloud that joined after
every mob doses after the loop, so its dose does not keep the tick serial (another rule still can).

The tick profiler samples on whichever thread runs a mob: each helper samples for whoever
samples on the server thread, into its own sums, which join the server thread's when it ends.
A sampled mob's time on a helper includes its waits for earlier mobs' level random.

The default build does not include that static scanner, grouped-turn deferral API or helper-thread sampler:
none has a consumer in its retained implementation. The default borrowed loop dispatches typed
callbacks directly, without deferral TLS checks. Report sampling keeps its single accumulator,
CPU attribution, span-owner arbitration and calibration state restoration. This does not establish
parallel safety for dynamically loaded mods; integration remains behind the gate described above.

Acceptance command (not validation of the default build, which keeps the loop serial):

```sh
cargo test -p horizon-client --lib game::creatures::mob_islands:: -- --include-ignored --test-threads=1
```

Set `HORIZON_TEST_RESOURCES` to prepared resources and isolate game homes as `AGENTS.md`
requires. Do not set `HORIZON_TEST_SEEDS` when proving grouped execution: it forces fallback.

## Other ways a turn moves a mob

Audited by grepping position writes, `teleport`, `set_pos` and `move_to` under `mobs/` and
`game/creatures/`:

- Enderman and shulker teleports (`jump`) and the hurt-time teleports in `ai.rs`: margins.
- `tame::teleport_to_owner`: the owner's destination box above.
- Teleporting meals: the consumable reach above.
- Motion: `travel`, vex `noPhysics` travel, turtle and bat adjustments: the velocity reach and
  the locomotion bound.
- Villager `start_sleeping`/`stop_sleeping` and the first-tick bed position: the villager claim box
  (its bed and points of interest).
- `riders::stop_riding` and `conversion::single`: placed at the vehicle or at the converted mob,
  both ids linked in the reach.
- Block landing (`landing.rs`), resizing (`living.rs`): sub-block adjustments.
- `MobEvent::Push` and `SetVelocity` (ravager roar, hoglin/piglin knockback, entity pushing,
  frog tongue): they change velocity, not position, on a target in the actor's own reads, so the
  target is in its island. Open: a ravager's fling is `4 / d` and unbounded for centres closer than
  about 0.03 blocks, so a mob pressed against a ravager could move farther than its reach in the
  same tick.

## Before merge

- Pass `pr_ready.py` on the exact proposed head and review the port-ledger warnings. Resolve
  failing tests or establish their cause; missing directories are not a passing result.
- Refresh the affected parity and real server-thread/TCP guest proof on that head. Record
  actual grouped execution and verify counts; fallback-only parity is separate evidence.
- Supply serial-versus-parallel measurements of tick time, including median and tail latency,
  CPU time and planning overhead. Include separated herds, RNG-heavy mobs, crowded worlds
  and pets, raids and changed speeds, on representative worker counts. Record hardware, configuration,
  mob counts, warmup, duration and commit. Show that gains justify thread creation and waits
  and that fallback overhead is acceptable before accepting this as a performance change.

These are acceptance requirements, not a claim that the draft has already satisfied them.
