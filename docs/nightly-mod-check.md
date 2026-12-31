# Checking a Nightly against the published catalog

## Before merge

On a PR that changes the exported API, Wasm calls, Wasm loading rules or content API, open **verify (mod API)**
in the checks summary. The advisory report compares the base with GitHub's proposed merge
using one Nightly snapshot. Check its date and digest. New publications since that snapshot,
older versions and private installations need separate review.

Start with **New static mismatches**. Inspect the package, its failing item or Wasm call and
the mods that require it. A dependent counts once, even through multiple required client
dependencies. A new finding requires a static match on the base. Existing mismatches, game
patches and uncertain results stay separate. A missing table, a name scan or imports alone
cannot establish a new break. A static match gives no proof of a successful load or save.

The proposed merge builds the comparison tool and generates both SDK exports. If the sources
that define its Wasm rules change, the report skips the base Wasm check even when the exports
are identical. Check the merge result under **Insufficient evidence** and the changed rule
files in `wasm_rule_changes` in the artifact. Verify these packages with each build's own
loader before attributing a failure. Required dependents inherit the uncertainty.

The `pr-mod-compat` artifact retains both commit IDs, the registry digest, every selected
package hash, the reasons on both sides and the dependency leading to each indirect finding
for seven days. Only the main Nightly job writes the cache. PRs reuse the public index
verified by the launcher and cached metadata without downloading or executing any mod for
this comparison. A cache miss for one package leaves it unknown. If the entire snapshot
is missing or the helper fails, the summary says the comparison is unavailable. The
separate native reference scan and required SDK checks still run.

## Where to find the report

Open [Published mod report](https://github.com/horizon-rust/horizon/actions/workflows/nightly-mod-report.yml)
and match the Nightly run number. The report is advisory. It starts after a successful real
Nightly workflow on main, including the existing native comparison. Publication and the next
Nightly do not wait for the catalog comparison. Dry runs use throwaway signatures and skip it.
An unchanged selection needs no comparison. Forced builds of the same commit reuse one result.

The [Nightly job](../.github/workflows/nightly-build.yml) saves the selection in
`mod-catalog-request` alongside the build. No other job depends on it. The release train checks
whether the entire Nightly workflow is still active, so the [report](../.github/workflows/nightly-mod-report.yml)
calls the [catalog worker](../.github/workflows/mod-catalog.yml) in a separate run. All new jobs
use Blacksmith. The worker has 110 minutes, read-only access to contents and Actions, and no
inherited secrets. The Nightly handoff only needs read access to contents.

The summary compares the **same current packages** with both builds. “Worked” and “failed” use
a real baseline attempt after a repeated failure, or the same commit's result. “Static match”
means only the prior SDK's records matched. “Not certain” includes missing evidence, and patches
are skipped on both sides. The `published-mod-results` artifact keeps all package hashes,
attempts and diagnostics for 14 days. Package code may influence its own diagnostics.

**No complete published mod report** means the comparison could not finish. Check the failed job
and rerun the report while the source artifacts are available (three days). The source run ID
selects the original `mod-baseline-index`, `sdk-index`, `signature` and `wasm-std`. Even a full
Nightly rerun skips baseline capture. Never replace that snapshot with the current public tag.

## Later, after two real reports

Check the signed SDKs, coverage and confirmed failures on both runs first. A release gate would
require a separate change to `nightly-build.yml`. Replace the handoff with the reusable check
after `pick`, `build`, `sdk-index`, `sign` and `mod-baseline`. Allow a skipped baseline job on
reruns and use its original artifact. Do not wait for publication or a new signed releases list.
Give the check an explicit regression output, add it to `publish.needs` and keep all existing
publication conditions. One manual boolean input, off by default, could bypass only this new
hold for an urgent release. Keep dry runs outside the gate.

Hold only when the exact same installation worked on the last Nightly and fails twice on the
candidate. A failure on both builds, warnings, inconclusive attempts and game patches do not hold.
Keep an explicit warning for crashes or missing results. Never infer a regression from a job failure.

## What was checked

The launcher verifies the registry. In registry order take the first eligible version per mod or
native-mod project, skipping yanks, project revocations and revoked file hashes. This measures
current files, including those targeting an earlier Minecraft version. Installed packs or older
files the launcher might select can differ. The report retains the index digest and download rank.

On a cache miss the registry offers a whole archive. Check its size and SHA-256, read members in
place, and cache only the table, names, imports and relevant metadata by package digest. Newly
published versions pay the download cost once. The cache also holds public SDK call descriptions.
The Nightly report saves the matching public index with those records. Build the two Nightly loaders afterwards.
The comparison timer includes reading the snapshot,
cache misses, the surface diff, the batch checks and dependency propagation. It excludes building
the tools, staging SDKs and real compilation and loading.

* **Fits** means the published API records passed the same checks as `horizon-stage fits`, Wasm
  imports and callbacks matched under the launcher's rules, or the declared content API matches.
  This cannot prove initialization, valid data, runtime behavior or that a world opens.
* **Uncertain** includes Rust name scans, which can miss aliases or match unrelated names.
  Search identifiers outside comments and strings for losses since the baseline. A hit,
  unreadable table, stale native SDK pin, Wasm uncertainty or mismatch flags the package for a real check.
  Each table or name scan reports the full mismatch count and up to four examples. Required
  dependents inherit warnings. Old Wasm packages lacking tables use their actual imports.
* **Works** means the isolated launcher selected the requested native ID on the exact candidate
  SDK, or the candidate Wasm loader included that ID in its loaded manifests. Each attempt gets
  a fresh filesystem. Compile published mods without network and with limits.
  Wasm uses a 120-second compile budget because
  the containers share CPU time. Required packages are staged at their
  current hashes. Check version ranges with the game resolver before reporting a Wasm load.
  A missing dependency or ambiguous diagnostic stays uncertain. A successful native build
  also stays uncertain if a required Wasm library failed to load or its result was inconclusive.
* **Breaks** gives the repeated candidate failure and the baseline outcome. The loader distinguishes
  a refused call or wire layout from missing worker inputs. The launcher's build record catches mods
  omitted even on a successful exit. The unit is the requested installation. Shared refusals list
  affected members together where the loader does not identify a single cause. Ambiguous runtime
  errors, including failures during hook subscription, stay uncertain.
* **Patch** excludes native mixins, bridges, modules, loops, state and internals from verdicts.

## World starts

`top_20` lists the highest-download eligible projects outside the patch group. No world is opened.
[Hosted parity](ci-runners.md#hosted-parity) and the game smoke job use private data credentials.
Even the sealed recordings handoff needs a passphrase in the receiving job. A separate approved
way to supply disposable prepared resources to a secret-free Blacksmith job is needed. Keep the
resources out of public artifacts, caches and testboxes. Then run the game offscreen like
`tools/ci/game_smoke.sh`, verifying the expected loaded IDs as well as entry into a fresh world.
