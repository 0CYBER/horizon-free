# Mod-first design review

Start with the mod you would write today. If that works, ship it. If several mods would use the same
algorithm, share a Rust library. If they need to talk to each other, try a
[mod-defined capability](../modding/src/concepts/capabilities/own-capability.md). If a mod still
cannot do the job, propose the smallest reusable change that would let it.

Keep vanilla behavior, world authority, validation, efficient data access and rendering primitives in
Horizon. Keep domain rules, algorithms and presentation with the mods that choose them. An official
mod can ship with the game. Existing published contracts keep their [SDK guarantees](mod-api/direction.md#what-is-published-stays).

| Goal | Possible Horizon responsibility | Mod or shared library |
| --- | --- | --- |
| Connect rotating machines | Query neighbors in bulk and exchange capabilities | Gears, RPM, stress and network simulation |
| Recognize a multiblock | Read block states and tags consistently | Match patterns and find hollow shells |
| Browse recipes | Query recipes, draw slots and validate transfers on the server | Search, layout, paging and shortcuts |
| Show a minimap or PvP HUD | Cached terrain, textures, confirmed hits and HUD placement | Map presentation, combo and click counters |
| Run a distant farm | Load chunks and enforce global spawn limits | Decide where and when to simulate a player |
| Move a structure | Snapshot blocks and apply moves safely | Compute mass and inertia |

## Moving an existing client Extra

Decide what players manage before choosing a package. Moving code out of the engine under
[M5](../layers.md#how-a-horizon-crate-plugs-in) is a separate decision from changing how it ships.

| What the player manages | Where the feature belongs |
| --- | --- |
| A setting that updates with the official client | A Horizon crate such as `horizon-pregen` or `horizon-name-tag`. Use platform hooks and register it in `horizon-official`. Keep one setting and no mod ID. |
| A package they can install, update and remove independently | A registry mod such as [Zoom or FPS Counter](../extras.md#moved-to-mods). A collection can group packages while preserving individual choices. |
| A mod that needs to ship with the client and can be disabled separately | A bundled mod such as [Horizon Inventory](../../extras/mods/inventory/horizon-mod.toml). Justify both bundling and the extra switch. |
| Rules chosen by a server operator | A server mod. Shared validation and world authority stay in the game. |

For example, a player who turns on Auto-reconnect already controls whether the client retries.
The retry budget and delays can live in a Horizon crate. The game still connects, shows the
countdown and handles Cancel. A second switch would leave the player guessing why their first
choice had no effect.

Review the move on a fresh install and an upgrade. Check the original default, saved key, per-player
choices, keybindings, server restrictions and calls made by published mods. Keep a single writer
for each setting. Check what happens when the plain client has no provider. For rendering controls,
preserve the [options available to forks](../forking.md).

Use the usual design process below for new hooks, built-in features and provider registrations.
An existing setting or a link to a tracking issue grants no approval. If the bot flags an internal
registration as a bundled provider, explain what it registers and how players control it.

## Before implementation

Use the [design form](https://github.com/horizon-rust/horizon/issues/new?template=design.yml) for new public mod
API, public hooks, host or wire contracts, platform crates, non-vanilla gameplay systems and built-in features that
could be mods. Bundling a mod with Horizon also needs review, even when it uses only the existing SDK.
Explain why it should ship with the game, who enables it and what happens to existing settings and saves
if it is disabled. This applies at any size, even if the addition fixes a port. Ordinary fixes, vanilla parity,
internal optimizations, code moves, tests and docs that introduce none of these follow the normal process.
Use a regular work issue for an [internal integration](#internal-integration) that preserves an existing feature.

For an existing issue, use the same seven `###` headings. A short answer to each is enough.

1. **Limitation** — give an example a mod author or player can reproduce.
2. **Existing API** — identify the nearest alternatives and the gap.
3. **Mod or library** — explain what a native mod, shared library or custom capability can own.
4. **Smallest primitive** — spell out the proposed interface and what stays outside Horizon.
5. **Other uses** — give independent examples if available. A concrete gap can justify a first user.
6. **Compatibility** — identify the obligations for existing mods, wire formats, settings and saves.
7. **Performance** — when performance is the reason, compare representative workloads with a mod or batched
   implementation. Include native and Wasm costs where relevant. Otherwise say performance is not the reason.

## Approval

| What changes | PR description | Required review |
| --- | --- | --- |
| Existing behavior moves behind the same interfaces | Choose `refactor` and describe what stays the same | Ordinary code review |
| An existing feature needs a new internal hook, registration or settings connection | Link the work issue with `Architecture: #123` | One independent check on the PR |
| New gameplay, a bundled provider, a platform crate or a built-in feature | Link the approved proposal with `Design: #123` | Design approval before claiming, then ordinary code review |
| A public mod API, host call, wire contract or engine extension point | Link the approved proposal with `Design: #123` | Design approval before claiming and a scope check on each PR revision |

Use the strongest applicable review for the whole PR. A `refactor` checkbox cannot excuse a new public
contract or a bundled provider. Ordinary code review, proof requirements and CODEOWNERS always apply.
If a fix, parity change or optimization affects player-facing text, saves or packets, use its actual kind.
For a refactor touching those areas, explain how the behavior stays the same. A reviewer should check
the evidence before accepting that explanation. New settings, telemetry, systems and very large features
that vanilla doesn't have need a [full design](#full-design) before implementation.

### Internal integration

For example, moving Auto-reconnect's retry delays into another file is an ordinary refactor.
Giving the official client a new way to supply that policy to the game needs an internal review.
Exposing the hook to mods or adding a new gameplay feature needs a full design.

1. Claim a regular issue. On the PR, put `Architecture: #123` on its own line. Keep `Fixes #123` too
   if it closes the task. Describe the existing behavior and who owns the new interface.
2. A council member or active trusted reviewer independent of both authors who did not write the change
   checks the diff. Confirm that
   the interface stays internal and that defaults, saved settings, published callers and the client without
   a provider still work. Post the bot's exact `/design approve <revision>` command alone on the PR.
   No separate issue approval or seven-question proposal is needed.
3. Re-run failed checks. Each push or change to the linked task's title or description requires a fresh
   PR decision. A reviewer can require a full proposal with `/design hold` or redirect with `/design mod`.
   A hold or redirect on the linked task also blocks approval. Leave these decisions to humans.

When several agents share one account, a fresh agent that did not write the change can review the code.
Record the reviewer's name, model, full head SHA and findings. This gives the human reviewer evidence
for that exact revision. GitHub can identify the account but cannot prove who wrote or reviewed the
code. The author's account cannot grant its own approval, even with a separate agent review.

### Full design

1. Open a `Design:` or `mod API:` issue. Keep it open until the PR merges. The bot shows the missing answers
   or a command with the current revision. A council member or an active listed trusted reviewer reads the
   proposal and posts the exact `/design approve <revision>` command alone in a new comment. The reviewer
   must be independent of the issue author and the person taking the work. Wait for approval before `/claim`.
2. Include `Design: #123` on its own line in the PR description. Keep `Fixes #123` too when closing the issue.
   Record new public IDs and Wasm calls in the [lifecycle catalog](mod-api/lifecycle.md).
   For [mod APIs](mod-api/direction.md#what-new-api-looks-like), name the closest existing call, its gap
   and a concrete example. For always-running callbacks, world-changing calls and new subsystems, also
   identify a published mod, someone building one or the design decision that needs it.
   Large changes can use the same issue for [the plan](../../CONTRIBUTING.md#large-pull-requests).
3. The plan is approved once: pushes to the PR keep that approval, and the normal reviewer also checks that the
   PR stays within the plan. Changing the issue's title or text cancels it.
   A PR that may change what published mods rely on also needs the **PR's** approval command after each push.
   The bot decides that from the diff, and asks when it can't read all of it. If only the SDK comparison in
   `verify` finds the addition, the failed check shows the command.
   For SDK changes, check the [published mod comparison](../nightly-mod-check.md#before-merge) for
   affected packages, their dependents and gaps in coverage.
   The same independent reviewer can do both checks. After an issue decision, comment `/design check` on
   the PR to refresh its note. After approval, re-run failed jobs on the current head. No empty commit is necessary.
4. For a missed case or a change of plan, reviewers use `/design hold`. Use `/design mod` to redirect a feature.
   To reconsider a smaller proposal, update it and have a reviewer post `/design hold` to get the new
   approval command. Use a fresh comment for every decision. Leave earlier commands intact.
   An edited decision command puts the design on hold until a reviewer posts a fresh decision.
   Agents must leave these decisions to people.

### Reading the labels

| Label | Next step |
| --- | --- |
| `needs-design` | Read the bot note. Fill in missing answers, link the proposal or get an independent decision. |
| `design-approved` | The design is approved for this issue or PR. Continue normal review and CI. |
| `needs-architecture` | Link the open work issue and get one independent review of the internal change on the PR. |
| `architecture-approved` | The current PR revision and linked task have passed internal review. |
| `belongs-in-mod` | Move the feature to a mod or library. A reviewer can reopen a narrower proposal with `/design hold`. |
| `architecture-review` | Nothing to do. An optional AI opinion from Greptile was requested. It decides nothing. |

**Already open PRs** keep their claims. An explicit `Design:` link still requests full review. For a move
that only adds internal wiring, update the title and kind to `refactor` and replace the design link with
`Architecture: #123` using the existing issue. Once the kind label updates, comment `/design check`
to refresh the note. A check started against older policy may need a branch update to pick up the new
base. The merge queue checks live decisions again. If a queue check failed, queue again after approval.

**Reviewers** should check whether an existing hook or a shared library already suffices and compare the
diff with the approved primitive. Use `/design hold` for a missed case, including a gameplay rule inside
an existing function. After a proposal edit, ask the contributor to refresh the PR with `/design check`.

The bot maintains one note and one decision label.
Approval comes from the current revision and the reviewer's numeric GitHub ID. A label, a PR checkbox,
a bot review or a copied command from another revision cannot grant approval. A paused trusted-reviewer
list leaves only council members eligible.

## What automation catches

The required `verify` check compares exported SDK IDs and host calls. In the merge queue it compares each
squash with its parent, so only the PR that adds a contract needs approval for it. The bot and queue also inspect
new declarations, wire handlers, platform entries in the layer map, built-in modules and game PRs marked
`feature` or `extra`. They read GitHub data using the base branch's policy. The queue checks each PR head
against live decisions again, including ordinary team merges and labels added after a green `verify`. A group also
fails while an entry ahead of it is blocked, because a green group merges everything ahead of it. The queue then
drops the blocked PR and builds the others again. If an SDK addition surfaces only in CI, add
the design link to get the review note. A reviewer still needs to read the diff for gameplay policy hidden
inside an existing function.

For internal review, the bot looks for new interfaces in `horizon-hooks` and `horizon-platform`, wiring
in `horizon-official` and new hook slots. On a claimed refactor it also looks for new text, persistence
and packet handling. New settings and telemetry signals prompt full review. These are clues.
Include the architecture link even when
the bot misses a new internal interface. The advisory `architecture-review` label is separate from the
human decision and the automatic Greptile budget still covers only full designs.

The workflow reads diffs and file contents as data using the base branch's code. If GitHub cannot
return the current diff, linked issue or decisions, check the link and retry the failed job.

A **new bundled provider** triggers review regardless of the PR title, kind or labels. The gate checks
for a new `extras/mods/<name>/horizon-mod.toml`, a new mod ID or enabling `builtin` in an existing
manifest. It also checks for new built-in registrations in `horizon-official` and `horizon-mod-host`,
so wiring up a previously added package needs a design too. A version bump, a fix inside an
existing mod or moving an unchanged registration within its crate does not trigger this rule.
If GitHub omits a patch needed to check a manifest or registration, the gate requests review.

### Optional second opinion

[Greptile](https://www.greptile.com/docs/code-review/greptile-config-reference) reviews PRs to main
with the `architecture-review` label. Its instructions ask for one concrete recommendation and a smaller
alternative where possible. Auto-approval and the status check are off. Its availability never decides a merge.

Set the repository variable `GREPTILE_ARCHITECTURE` to `budgeted` for Plus reviews on ready PRs with
approved proposals. The workflow requests at most 620 labelled reviews in 31 days. It reserves the last
40 for capabilities and wire contracts. Below 120 requests in the past week, it also reviews other
approved designs alongside mod API declarations and engine extension points. To narrow the scope, use
`mod-api` or `capabilities`. Clear the variable to stop automatic labelling.

The workflow counts open and closed PRs with the label by last update, so later activity can keep a
review in the count longer. Leave the label on across pushes. The budget estimates requests, not actual
billing. At three credits each, 620 reviews leave 140 of Horizon's 2,000 monthly OSS credits for manual
reviews and repeats when a labelled PR reopens or becomes ready again. Keep paid overflow disabled in
Greptile. A maintainer can add the label directly for a difficult case.
