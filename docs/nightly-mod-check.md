# Checking a Nightly against the published catalog

The reusable [catalog check](../.github/workflows/mod-catalog.yml) runs on Blacksmith with
`contents: read`, no inherited secrets and no publishing step. The Nightly caller still needs to opt in.

## Where to call it

In `nightly-build.yml`, add this job alongside `mod-list`, after the previous Nightly has been captured,
the SDK published and the candidate signed. The signed SDK and game index can be staged before moving
the Nightly release. Waiting for the new public releases list here would deadlock publication.

```yaml
  mod-catalog:
    needs: [pick, build, sdk-index, sign, mod-baseline]
    if: >-
      !cancelled() && needs.pick.result == 'success' && needs.build.result == 'success' &&
      needs.sdk-index.result == 'success' && needs.sign.result == 'success' &&
      needs.pick.outputs.dry_run != 'true'
    permissions:
      contents: read
    uses: ./.github/workflows/mod-catalog.yml
    with:
      candidate: nightly-${{ needs.pick.outputs.date }}-${{ needs.pick.outputs.short }}
      commit: ${{ needs.pick.outputs.sha }}
```

**Report only until a signed pair has completed successfully.** Initially leave `publish`
unchanged. Check that the job staged the expected SDKs and confirmed the flagged packages.
On a full rerun the snapshot job is skipped. Download the original `mod-baseline-index`
artifact by name from the same run, independent of the skipped job's outputs. Never take
a new snapshot after the public pointer might have moved. A forced rebuild of the same
commit still gets a report and cannot introduce a regression against itself.

**After that first run**, add `mod-catalog` to `publish.needs` and explicitly require
`(needs.pick.outputs.dry_run == 'true' || needs.mod-catalog.result == 'success')` in its existing
`if`. Keep dry runs advisory.
Retire the duplicate post-publication builds on live runs.

* Hold a real promotion for a regression. The same package and required dependencies must build or
  load on the baseline and fail twice on the candidate. A single intervening squash PR is named when
  the history establishes one. The job reports an older failure separately.
* Hold when there is no overall result, including a missing or expired baseline artifact.
  Inspect the failed step and retry with the same baseline. An infrastructure failure says nothing
  about a particular mod.
* Report only static mismatches, unresolved or unavailable packages, timeouts, failures that do not
  repeat, failures with an unknown or failing baseline and game patches. Read the
  `published-mod-results` artifact for all rows, package hashes, attempts and diagnostics. Package
  code may influence its own diagnostics. Inspect them before attributing a break.

## What was checked

The launcher verifies the registry. In registry order take the first eligible version per mod or
native-mod project, skipping yanks, project revocations and revoked file hashes. This measures
current files, including those targeting an earlier Minecraft version. Installed packs or older
files the launcher might select can differ. The report retains the index digest and download rank.

On a cache miss the registry offers a whole archive. Check its size and SHA-256, read members in
place, and cache only the table, names, imports and relevant metadata by package digest. Newly
published versions pay the download cost once. The cache also holds public SDK call descriptions.
Only the workflow revision reads and updates this cache. Build the two Nightly loaders afterwards.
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
