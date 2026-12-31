# Proposed review for retiring a published mod API

This proposal asks the council to review **one contract at a time**. It authorizes no removals.
The [published SDK promise](direction.md#what-is-published-stays) still applies. A published part
can go only when keeping it would be wrong or unsafe, or when the vanilla code it represented is gone.

Use guidance to steer new work toward a mod or shared library. Keep existing consumers working.
[Deprecation](lifecycle.md#moving-a-feature-to-a-mod) requires a concrete, tested migration. Mod
authors can own that code. Horizon need not maintain a replacement library. Without a workable
migration, keep the contract protected. A deadline alone never authorizes removal.

## Evidence for a decision

1. **Define the scope.** List the exact SDK IDs, Wasm calls and behavior. Explain which exception
   applies and why guidance alone falls short. Keep unrelated contracts in separate decisions.
2. **Measure the impact.** Compare identical registry packages on the baseline and proposed builds.
   Separate new failures, existing failures, required dependencies and unknowns. Include older
   installed versions and private use where known. An empty registry search cannot establish safety.
3. **Give authors time to migrate.** Publish a working example, contact known owners and record
   the notice date, their responses and remaining blockers. Set a review date that respects the
   [stability windows](../../api/stability.md#stability-levels). Keep the old path working throughout.
4. **Prove recovery.** Test old, migrated and mixed mod sets. Save, reload and verify world contents.
   Demonstrate that a failed upgrade leaves the last working game, mods, settings and matching save
   playable together. Refuse incompatible combinations before opening the original world.
5. **Record the decision.** Link the independent design review and the specific
   [council decision](../../../GOVERNANCE.md#43-which-threshold-applies), including outstanding risks,
   the last working build and recovery instructions. A separate reviewed PR must update the lifecycle
   and surface checks for only the approved IDs, plus references and release notes. Keep the existing
   checks in force until then.
