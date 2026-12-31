# Mod API lifecycle

An installed mod keeps its existing compatibility rules. A native binary still belongs to
one build. API-only native source can [fit another build](../../modding/src/reference/sdk/04-fit.md).
Wasm packages keep their [wire checks](../../modding/src/reference/sdk/02-surface.md#wasm-mods-on-a-later-build).
Changing a lifecycle annotation changes none of those results.

## Before opening a PR

Get [design approval](../mod-first.md) first. When adding an SDK item, add its exact ID to
[the lifecycle catalog](../../../tools/ci/api-lifecycle.json). Include member IDs and generated
Wasm call keys. The mod API check names missing entries. Group the records that belong to one
decision. For example, a hypothetical new read-only method and its wire call could share this entry.

```json
{
  "name": "Sample clock",
  "owner": "Simulation",
  "design": 123,
  "level": "preview",
  "items": ["method:Host::sample_clock"],
  "calls": ["Host::sample_clock"]
}
```

The owner is the responsible maintainer or area. Use the actual design issue number. The reviewer
checks that the group matches the approved proposal and that the old behavior still works. A number
in the catalog never grants approval. Put a new operation in its own Preview group even when it
extends a Stable type.

## What the levels mean

| Entry | How to use it |
| --- | --- |
| Inherited (`protected`) | Every existing export at rollout keeps the [published SDK promise](direction.md#what-is-published-stays). This is the default for unannotated legacy records. |
| Experimental | Try a design against an exact development checkout in an isolated instance with copied worlds. An `experimental` entry reserves names. Ordinary SDK exports must omit them. |
| Preview | The first public version. Provide a real consumer, generated reference, example, usage guide and compatibility tests. The published contract already applies. |
| Stable | Promote after a full release line of real use and a council decision under the [stability policy](../../api/stability.md#stability-levels). Keep the evidence with the decision. |

Do not publish an experiment to a normal Nightly or depend on an installation warning. There is
no player opt-in channel yet. Before offering one, the launcher and server must identify every
experiment and dependent mod, ask before installing or updating, keep the working instance, and
refuse to overwrite the only copy of a world. An unrecognized package cannot count as consent.

## Moving a feature to a mod

A `guidance` sentence can steer new authors toward an external library while existing API users
continue working. For example, keep new gearbox rules and network simulation in a mod or library.
The existing kinetic handler, network and wire calls remain supported. An add-on needs a way to
interoperate with the same network before it can migrate.

Deprecation is separate from the level. Add both `deprecated_since` (YYYY-MM-DD) and `replacement`
(a concrete migration path, which can be a mod or library). Test the old path, the replacement,
mixed dependencies and a save/load cycle. Keep the old implementation or a compatible adapter.
A date never authorizes removal. An exceptional retirement under the published SDK policy needs
its own reviewed migration and an explicit change to the checks.
The [proposed retirement process](retirement.md) is for council review. It does not change
the published promise or authorize a removal.

## Checks and inventory

The PR and queue compare exact exported IDs and call keys with the parent tree. Ordinary additions
start in Preview. Checks reject missing entries, removals, downgrades and experimental exports.
The [surface check](../../modding/src/reference/sdk/02-surface.md) still checks signatures and layouts.
Keep behavioral tests for timing, defaults, contents of saves and other changes a hash cannot see.

The SDK index job checks the candidate again against the previous authenticated SDK once that SDK
has a catalog. A release can include several PRs, so a new Preview may already have a promotion
or deprecation from a later PR. The first run adopts what was already present. The separate `sdk-lifecycle-<commit>`
Actions artifact contains `lifecycle.json`. Its `items` and `calls` map each key to a group name or
`null` for the protected default. This is review information. It stays outside the signed release
folder, so existing SDK installers see the same files and hashes. The catalog is versioned with the
source. Neither it nor the artifact is evidence that a package is safe to run.
