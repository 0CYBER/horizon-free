# Release flow

How a change gets from a pull request to players: the checks a pull request passes, how it merges, and the
automatic releases that follow. Releases are automatic and frequent so the latest Horizon is always playable.
Since 2026-10-28 Horizon ships only the **Nightly** (Ludovic's decision; the Team proposed it): the batch train builds
a Nightly instead of a `vX.Y.Z` release, it is published once its smoke test passed and no `release-blocker` is open,
and every launcher and `horizon-server update` install it ([Nightly only](#nightly-only)).

## Pull request checks

The `checks` workflow (`.github/workflows/ci.yml`) runs two jobs on every pull request (opened, pushed to or
reopened; labels never start it):

| Job | Runs on | What | Time |
| --- | --- | --- | --- |
| `verify` | Blacksmith's runners for every pull request (approved forks' included), the merge queue and main's pushes. `SELF_HOSTED_CI=all` sends this repository's own to our checks runners (label `horizon-checks`, the CI VPS's); forks' pull requests see no repository variable, so no switch moves them ([CI runners](ci-runners.md)) | One job per part, side by side: the public-tree check and the Python tests (`verify (tree and Python tests)`), rustfmt and clippy with warnings denied (`verify (format and lint)`), clippy of the server build (`verify (server build lint)`), the launcher's checks (`verify (launcher)`) and the Rust tests (`verify (Rust tests)`); `verify` waits for them and passes when each passed or had nothing to do. Each Rust part keeps its build folder between runs (a sticky disk on Blacksmith's, the runner's own on ours) | ~8 min |
| `parity / parity` | A registered runner with the label `horizon-game`; no current repository runner advertises this label | Only for a change to a harness, an oracle, a probe or the runner (or the `run-parity` label), and a harness change only with `SELF_HOSTED_PARITY=true`: the vanilla harnesses the change can affect (`tools/parity.py --changed <base>`). Other pull requests skip it: [parity-main](#parity-on-main) checks them on main | seconds when nothing is affected; minutes per affected harness |

Pushes to main run `verify` only; the nightly audit covers main's harnesses.

`verify` is the check main requires, so it has no condition and runs in every run of `checks`: GitHub counts a
*skipped* required check as passed, and labels used to start runs whose `verify` was skipped, which let
auto-merge merge before the real `verify` finished. A pull request that changes no Rust (docs, tools) runs only its
quick steps and finishes in about a minute. A pull request's public-tree check reads only
its own commits (`--range base..head`); a push to main that the merge queue didn't verify reads the whole history
reachable from `HEAD` (`--history`), on a full clone, since reading old blobs through a partial clone takes over 30
minutes.

### The parity job

The job is `.github/workflows/parity.yml`, a reusable workflow: `checks` calls it for pull requests from this
repository, `run-parity.yml` for a fork's pull request a maintainer labels `run-parity`.

A pull request every harness reaches (a crate split moves files every probe links: #2160 ran all 352 harnesses) carries
the `full-parity` label. Its job uses the `horizon-game` route when a runner is registered. No current repository
runner advertises that label, so this remains advisory and waits for the route to return. Labels don't start `checks`:
add it when opening the pull request (`gh pr create --label full-parity`), or before the next push.

A pull request that must leave the picture alone (HDR, shader packs) carries the `frame-identity` label: its job also
runs `frame_identity` ([parity-workflow.md](parity-workflow.md)), which no automatic selection picks, since it fails
any change that moves the picture on purpose. Like `full-parity`, it is read when the job starts.

Horizon never downloads the game, so pull-request harnesses run only on a registered `horizon-game` runner with
the maintainer's own copy. No current repository runner advertises that label, so automatic pull-request parity
(a harness change with no label) is skipped while `SELF_HOSTED_PARITY` is unset instead of queueing for a day
(#21695); a `run-parity` or `frame-identity` label still queues the job on purpose. Main's harnesses run on Blacksmith
(hosted parity) and on the dedicated `horizon-parity-main` runner ([Parity on main](#parity-on-main)).

The job tests the pull request's head merged into main's current tip, which is what merging it would land: harness
and game fixes that reached main after the branch was made apply to it too, and an old branch runs main's runner
scripts and selection unless it changes them. The base for the selection is that main commit, so only the pull
request's own changes count. The job summary names the main commit. A head that conflicts with main is tested
alone, with a warning. The check is still reported on the head.

1. `tools/ci/runner-env.sh` puts the machine's Python 3.13 and the JDK `research-lock.json` pins on the PATH
   (Homebrew and `java_home` on the Mac; on Linux what `linux-runner.sh` pinned, else nixpkgs), and sccache when
   the machine has it.
2. `tools/ci/vanilla-data.sh` links `.local/` to the runner's copy of the vanilla data, cloned once from
   `~/code/horizon-parity/shared-local` into `~/.actions-runners/horizon/_work/horizon/shared-local`, and
   prepares `.local/horizon-client` with the pull request's own `horizon-prepare` once per preparer version
   (its sources, the exporters in `mods/horizon/src/test/java` and `research-lock.json`). The game's sounds, which
   depend only on the Minecraft version, are kept once in `shared-local/sounds/<version>/` (copied from a folder
   `horizon-prepare sounds` made from the maintainer's own game; the Mac mini has no official launcher of its own)
   and cloned into each preparation (not linked: vanilla's packs refuse symbolic links), for the audio harnesses.
   `tools/prepare_output.py check` then compares what was prepared with `crates/horizon-prepare/output-versions.txt`:
   launchers keep a player's prepared resources across releases whose preparer declares the same `OUTPUT_VERSION`
   (`crates/horizon-prepare/src/lib.rs`), so a change to the prepared files fails here until it bumps the number
   and appends the new digest (the error gives both lines).
3. `tools/parity.py --changed <base sha>` picks the harnesses whose traced dependencies (their script, Python
   modules, Java oracles and every Rust source their probes compile) changed since the merge base, plus any
   harness nothing is recorded about yet, and runs those that have no pass for their current inputs. A change to
   `Cargo.lock` or `research-lock.json` affects every harness. Each harness has 25 minutes, the job 45.

Failed harnesses' logs are uploaded as the `parity-logs` artifact.

**Hosted parity.** A push to main runs the full hosted selection on Blacksmith's runners, away from the Mac mini,
at most every 3 hours, and a maintainer can run harnesses there too:
`gh workflow run parity-hosted.yml --ref <branch> -f harnesses="..."`, or `-f base=<commit>` for what the branch's
changes reach. The data comes encrypted from the maintainers' private `horizon-rust/vanilla-data`. The only thing
that leaves the runner is the harness logs: the first-attempt and failure logs, holding compared values, log tails and
names, as this job's public logs already do ([ci-runners.md](ci-runners.md#hosted-parity)). For a pull request
its result is advisory; this job is still the check.

**Platform-specific harnesses.** A harness listed under `linux_only` in `tools/parity_hosts.json` gives
different results on macOS for a reason that is not a Horizon bug (the reason is printed). `parity.py` skips it on
other platforms unless it is named on the command line. It is empty today:
`options`, `chunk_generation`, `world_border_render` and `mob_ai`, which once differed on macOS through the
platform's libm, pass on the Mac mini since `horizon_core::jmath` computes what HotSpot computes (checked
2026-10-14).

**Pull requests from forks** never run code on `horizon-parity-main`. A maintainer who has read the change can add the
`run-parity` label, which queues the job on `horizon-game` when that runner route is available. The current repository
has no runner advertising `horizon-game`, so the job remains advisory until an approved host returns.

## Merging

Pull requests go through the merge queue, which squashes each one into a single commit titled with the pull
request's title and number (`kind(area): what changes (#123)`); never `gh pr merge --auto`. Branch protection on main
requires `verify` for everyone, and a council member's review (team `council`) for the files `.github/CODEOWNERS` lists (what builds, signs
and ships releases). Branches don't have to be up to date with main: main's own `checks` run catches the rare
semantic conflict.

**Who merges.** The Horizon Team (GitHub team `horizon-team`: kacpherek, levzzz5154, rdbtCVS, Online5277, dezer-x,
NikitaMGrimm) and Ludovic. A [merge reviewer](#merge-reviewers) merges by comment, inside the folders and until
the day the council gave them. The orchestrator's agents prove only the risky pull requests (below), so a contributor's
ordinary pull request doesn't wait for them.

**An ordinary pull request merges on CI.** A Team member:

1. reads the whole diff (for a fork, before adding `run-parity`: that runs the fork's code on a maintainer's machine);
2. adds `run-parity` to a fork's pull request; our own branches run `parity` by themselves when
   `SELF_HOSTED_PARITY=true`, and `run-parity` only asks for it deliberately otherwise. Since #2448 it tests
   the pull request merged into main;
3. merges once `verify` passes, `parity` too when `SELF_HOSTED_PARITY=true` or `run-parity` asked for it, nobody's
   change request is open, and every comment has been read (a "don't merge" from anyone holds it). A gameplay
   change waits for its `needs-proof` proof first.

Never merge your own pull request: another Team member reviews and merges it. Never push to, force-push or rebase a
contributor's branch.

**The one exception: the nightly translations pull request merges itself.** `l10n/crowdin`, which
`.github/workflows/crowdin.yml` opens, carries only `lang/*.json` and `tools/lang_review/game/*.json`, and nothing on
it is a person's judgement: the strings come from Crowdin's approved export. So with the repository variable
`CROWDIN_AUTOMERGE` set, the run that opens it waits for `verify` and `l10n (changed paths)` by name on
the commit it pushed, and then adds it to the merge queue (`enqueuePullRequest`, bound with
`expectedHeadOid` to that same commit). Every other condition above still
applies, and three of them are checked by machine rather than by a reader:

- `tools/l10n_merge_guard.py` reads the branch's whole diff before anything is queued: every changed path must be a
  language file or a review record (`en_us.json`, the source, never), and every changed string must be one the
  export the run downloaded with `export_only_approved` carries; the record's mark alone is not enough,
  because a person may add one by hand and a proofreader may withdraw one. A string the export does not
  carry queues nothing, so a language with no proofreader, or a translator's unproofread edit, flows through the pull request as
  it always did: a Team member reads and merges it.
- `l10n (changed paths)` (`.github/workflows/l10n-paths.yml`) is the same path allowlist as a required check, so a
  later push cannot add a workflow, a tool or a manifest to the branch after it was queued. The workflow runs on
  `pull_request_target`, so the definition that decides is main's: the branch is fetched as git objects, diffed
  from its merge base and never checked out, and the verdict is reported on the branch's own commit. The guard it
  runs is main's copy too, never the branch's, so a pull request cannot grade its own work, and it answers
  `merge_group` as well, or a required check that only speaks for pull requests would stall the queue.
- The token is the whole job's, not the sync's: `crowdin.yml` imports with the built-in token and hands its files
  to a second job that pushes, opens and queues, and only that one holds `CROWDIN_PAT` — repository-scoped, with
  `contents` and `pull requests` write and no ruleset bypass.
- The switch stays off until a language has an active proofreader in Crowdin: until then every string is unproofread
  and the pull request holds itself for a person.

Nothing here judges how a translation is formatted: a conversion the game cannot render still passes `verify` and
reaches a player as the raw template ([#19966](https://github.com/horizon-rust/horizon/issues/19966) tracks that
check), so that part of translation quality is not covered by this exception.

Setting it up takes nothing in Settings: `main` already requires the merge queue, and this repository's
`autoMergeAllowed` is `false` on purpose, so "Allow auto-merge" is not a switch that enables this and `gh pr merge
--auto` has nothing to enable — which is why the run stays until the checks are done and then adds the entry itself.
It takes the variable `CROWDIN_AUTOMERGE=true`, the secret `CROWDIN_PAT` (a fine-grained token with `contents` and
`pull requests` write, so the pull request's checks start), and the ruleset on `main` listing `l10n (changed paths)`
among its required checks ([translations.md](translations.md#crowdin)).

**A risky pull request gets the `needs-proof` label** and waits for an agent's local proof (both single-player
paths, `lan_e2e`, a screenshot for anything visible) before it merges. Risky means any of:

- it changes what is saved or loaded (`save.rs`, `entity_nbt.rs`, `block_entity_nbt.rs`, `region.rs`, `datafix/`):
  a bug there damages players' worlds;
- the network or the server thread: `horizon-protocol`, `net.rs`, `remote*.rs`, `lan/`, `lan*.rs`,
  `integrated.rs`, `levels.rs`, `dedicated*`;
- world generation (`worldgen/`): seeds must keep generating the same terrain;
- the launcher's installs and updates, or the mod runtime;
- the harnesses themselves (`tools/test_*_parity.py`, the Java oracles): a wrong harness hides regressions;
- over ~3000 lines of code ([what counts](../CONTRIBUTING.md#pull-requests)), or `parity` failed, was skipped or ran no harness for gameplay code.

Unsure? Add `needs-proof`: it costs a few hours, a broken release costs more.

`parity` becomes required once it has run green on pull requests for a while (a week without a false failure):

```sh
gh api -X POST repos/horizon-rust/horizon/branches/main/protection/required_status_checks/contexts -f 'contexts[]=parity / parity'
```

A skipped `parity` (a fork's pull request without the label) counts as passed, so requiring it never blocks a
fork's pull request: the Team member decides whether to run it, and a skipped run makes the pull request risky.

## Parity on main

Most pull requests merge on `verify` alone and leave the vanilla harnesses to main, where two workflows run them:

- **Hosted parity** (`.github/workflows/parity-hosted.yml`, [ci-runners.md](ci-runners.md#hosted-parity)) runs every
  harness at one commit of main, at most every 3 hours after a push, or when started by hand, in about an hour. This is
  what Nightlies and the SDK wait for ([the gate](ci-runners.md#the-nightlys-gate)).
- **parity-main** (`.github/workflows/parity-main.yml`) runs them once a night on the dedicated z2-mini Linux runner, for
  the merges since its last green run, in 4 to 6 hours. It is a second look on another machine: a red night means a
  harness to look into, but holds nothing.

About parity-main:

- It starts at 01:17 UTC, one run at a time (`concurrency: parity-main`), and by hand on main.
- `tools/parity_main.py base` gives the newest commit main contains whose parity-main passed (else the last
  merge's parent), and the run is `tools/parity.py --changed <that commit>`: the union of the harnesses every merge
  since then can affect, once, with every earlier pass reused.
- On a failure, `tools/parity_main.py verdict` decides the run, as before: the failed harnesses (known failing
  ones aside) run again at HEAD on the same build, and the run passes only when they all pass then (a flake, counted
  as a pass). It reads only the list this run's `tools/parity.py` recorded (`PARITY_RUN_ID`, the run id and attempt):
  a batch that stopped before recording one fails the run instead of judging an earlier run's list. The step has
  50 minutes, so a hung rerun ends red. The search for the merge that broke a harness is no longer part of the run:
  it held the only gate runner for up to an hour. Run it by hand on a machine whose
  `.local/parity-runner/last-run.json` holds the failed harnesses (`python3 tools/parity.py <them>` on the run's
  commit writes it; the verdict report lists them): `python3 tools/parity_main.py bisect <base> [--comment]` reruns
  them at HEAD as the gate did, then checks out the batch's first-parent merges by halves, names the first merge they
  fail on and, with `--comment`, comments on its pull request. It has 90 minutes (`--budget`), then says between
  which merges each harness broke; a later search from the same base goes on from there
  (`.local/parity-runner/bisect.json`).
- The prebuild's Cargo runs go side by side, one lane per profile folder (`debug`, `fast`), and share the machine's
  build jobs. Under the Mac's compile lock they go one after another.
- On Linux `tools/compile_lock.py` is a no-op. parity-main's prebuild has 240 minutes (`PREBUILD_LIMIT`), past which
  its Cargo process group is stopped and the run fails.
- The verdict report, `verdict-<run id>-<attempt>.json` (the run's `parity-main-verdict` artifact, uploaded best
  effort), holds the head, the base, the run id and attempt, the exit code, each failed harness's tries (the batch's,
  its retry if `tools/parity.py` gave one, the rerun at HEAD) and `repeat_flakers`: harnesses not on a
  known-flaky registry entry (`tools/differences/`) that passed only when run again in 3 or more of the last 10
  runs (kept in `.local/parity-runner/verdict-history.json` on the runner). The run's summary names each; they
  don't fail it: give one a known-flaky entry with its issue, or fix it. Neither the report nor the history can
  change the verdict.
- The `parity-main-prebuild-timings` artifact (7 days, best effort) tells which crates take the probe prebuild's
  minutes: Cargo's `--timings` report of each prebuild run (`cargo-NN.html`, the largest left out above 20 MB in
  all) and `prebuild-calls.txt`, each run's `cargo N/M` line with the change in the machine's sccache hits and
  misses since the reading before it. Only parity-main
  collects them (`HORIZON_PARITY_PREBUILD_TIMINGS=1` on its harness step).
- Nightlies are published only from a commit both `checks` and hosted parity's full run passed on (`tools/release_train.py`,
  `tools/ci/nightly.py`, see below; the builds may start while that run is going), so a broken merge holds them instead of reaching players. They take the
  newest such commit even when a later run failed: that failure is in merges the green commit doesn't contain, so
  a broken harness holds only what landed after the last green run, never the whole Nightly (before
  2026-11-03, any later failure held every Nightly until a run passed again: 30 h without one). Forcing a Nightly
  (`force=true`) can rebuild an unchanged commit, but the same checks still apply.
- A harness that keeps failing on main while its issue is open gets a known-failing entry in
  `tools/differences/` ([parity-workflow.md](parity-workflow.md)): it still runs and reports, but no longer
  fails either workflow, so main's last green commit moves on and later merges are checked and bisected on their own.
  From 2026-11-15 to 11-17 one batch of regressions kept every run red and no Nightly could ship. Harnesses whose
  difference harms players (crashes, saves, multiplayer) stay off the registry: they hold the Nightly until fixed.

A pull request still runs its own parity job when it changes a harness script, an oracle
(`mods/horizon/src/test/`), a probe (`crates/*/examples/`, `game/*_fixture.rs`, `game/*_harness.rs`), the runner
(`tools/parity*.py`, `tools/lab.py`, `tools/parity_hosts.json`, `tools/differences/`, `parity*.yml`), or carries the `run-parity` label
(`run-parity.yml` runs it when the label is added) — a harness change with no label queues only with
`SELF_HOSTED_PARITY=true`, since no repository runner advertises `horizon-game` now (#21695).

## Game releases

`.github/workflows/release.yml` is the batch train: it decides when a new Nightly goes out and starts
`nightly build` (`.github/workflows/nightly-build.yml`, [Nightly channel](#nightly-channel)) on the commit it
decided, which builds, signs and publishes it. It has started only by hand since 2026-11-15.

The Nightly is built and published by `nightly build` alone, with the mod SDK of its commit ([Mod SDK](#mod-sdk)).

```mermaid
flowchart LR
    pr(["pull request"]) --> checks{"verify<br/>parity"}
    checks -- green --> merge["merge queue<br/>(squash)"]
    merge --> main(["main"])
    main --> mainchecks{"checks and<br/>hosted parity"}
    mainchecks -- green --> decide{"decide<br/>tools/release_train.py"}
    cron(["every 10 minutes"]) --> decide
    decide -- "5 player-facing PRs settled 5 min,<br/>the oldest waited 6 h, or release-now" --> nightly["nightly build:<br/>that commit + the reviewers' picks"]
    decide -- otherwise --> wait(["wait"])
    nightly --> gate{"smoke test drew a world,<br/>no release-blocker is open"}
    gate -- no --> nothing(["nothing is published"])
    gate -- yes --> publish["publish the nightly pre-release<br/>notes: what merged since the last one"]
    publish --> launcher(["every launcher and server installs it"])
    publish --> kira(["Kira posts it; the first after<br/>20:00 UTC pings, once a day"])
```

### Mod SDK

The mod SDK of a Nightly is built inside `nightly build`, for the exact main commit `pick` chose:

1. `sdk` builds the commit's prebuilt SDK on hosted runners (`prebuilt-game-build.yml`), next to the game's build.
   Linux client and server, Windows GNU client and macOS ARM64 client are required. Builds declaring Windows GNU
   server or macOS x64 client also require their corresponding hosted legs. The builder and signed-index checks
   read the selected commit's literal `SDK_LEGS` without executing it. Older four- and five-leg commits keep their
   exact contracts on a rebuild; missing files never downgrade a six-leg build. Each leg builds two
   native starter mods against the SDK alone, starts their installed executable, and checks Windows export capacity.
   A live run can reuse an existing SDK only after its complete inventory and signed index are authenticated.
   Each leg logs its runner's cores and memory. On a dry run only (`dry_run`, which sets `HORIZON_SDK_TIMINGS`), it
   also uploads `sdk-timings-<leg>` (3 days), the `cargo rustc --timings` report of its SDK build, apart from the
   SDK's own artifact: cargo fails a build that can't write the report, so a published SDK's build never makes one. The surface export reuses the `horizon-stage` that
   staging built (`target/prebuilt/tools`).
   Alongside the platform builds, a read-only job prepares the generated API source, surface comparison tool and
   compiled wire layouts in a same-run artifact named for this commit. The layouts are filed under the previous SDK's full commit.
2. After the game build (including its smoke test), `sdk-publish.yml` gathers identical build data and surfaces
   and checks the previous SDK again. If another SDK has appeared or either layout is missing, it rebuilds
   the pair for the comparison. It writes `sdk.json` and checks every slice's commit, host, side, compiler,
   checksums and exact carried registry patches. Publication requires a successful `checks` push run and a
   green [hosted parity full run](ci-runners.md#the-nightlys-gate) on that exact main SHA, no open `release-blocker`, and `RELEASES_PAUSED` unset.
3. Only the signing job uses the existing protected, main-only `release` environment. It checks out only the
   signing script from the caller's trusted workflow revision, checks main ancestry again, and hashes the assets
   without running them. The SDK signature names `sdk-<sha>`, not a game tag. No unsigned SDK is accepted.
   Builders and index jobs have no signing/write credentials and use no shared build caches.
4. A read-only verification job checks the signature and exact asset set, including dry runs. Only a live main
   publication starts the separate write-authorized job, which rechecks the exact-main gates and creates the
   immutable prerelease `sdk-<sha>` (never latest). It never overwrites an existing exact-build SDK.
   `sdk-index` copies its authenticated `sdk.json` into both Nightly signatures and the Nightly release; publication
   checks `require-sdk` again before rotation and before creating the Nightly.

`prebuilt-game.yml` is the same SDK build/publication route by hand. It defaults to a full dry run; branch runs are
always dry. Dry runs rebuild all legs declared by that commit, use a throwaway signing key, and publish no SDK tag or release. Nightly
dry runs consume that run's validated index without requiring a published SDK, and run beside a real Nightly in a
concurrency group of their own ([When it releases](#when-it-releases)).

```sh
gh workflow run prebuilt-game.yml --ref main                         # full dry run
gh workflow run nightly-build.yml --ref main -f dry_run=true         # SDK + game dry run
gh workflow run prebuilt-game.yml --ref main -f dry_run=false         # maintainer publication, after review/CI
gh workflow run prebuilt-game.yml --ref main -f off_main=true -f commit=<full sha>   # dry run of a dry-run/* commit
```

Its `commit` gets the Nightly's base rule (its dry run off main, under
[Trusted reviewers pick the Nightly's pull requests](#trusted-reviewers-pick-the-nightlys-pull-requests): `nightly.py
base`, run from this workflow's own commit, checked out beside the judged one and never inside it): on main, or, in a
dry run with `off_main` only, a commit a
freshly fetched `dry-run/*` branch holds. A pull request's head, another branch's commit or a bare SHA is refused, a
dry run's too, and so is `off_main` with a commit on main or in a real run; the run's name says `(off main)`. A
branch run's own commit, off main, needs the same: a `dry-run/*` branch holding it and `off_main`. The
dry run runs the commit's own build scripts in jobs whose GitHub Actions cache scope is main's when dispatched from
main, which is why the commit must be one somebody with push rights chose. No job on the route saves a cache: no
`actions/cache`, Rust cache, sticky disk or compiler cache (tests/test_nightly.py pins it).

These are publication machinery, not evidence that a candidate has shipped. Activate a candidate only after
code-owner review, green exact-head CI and the real platform/native canaries. A Nightly predating this route may
have no SDK; consumers must report that rather than rebuilding the game per mod.

The game workflow also builds `horizon-wasm-std.wasm` once with the pinned Rust toolchain, `rust-src` and
`wasm32-unknown-unknown`, without credentials or shared caches. Every client archive (including musl) and the Linux
server archive take that same member beside the executable through xtask's required-input preflight.
The dedicated executable is built from `horizon-game --no-default-features --bin horizon-client`.

For `[[native.mixin]]`, delivery currently uses the existing pinned-source tool build when no matching prebuilt
exists. Building that small tool once per pin/patch/platform does not rebuild any game crate. The former unsigned
`prebuilt-mixins-tool.yml` publication route is not restored; checksums and identity alone are not release signatures.
The launcher still supports matching existing prebuilts and the explicit `native-build --mixins-from-source` canary.

For the candidate's native canaries, `SDK_BASE` must hold exactly one complete `sdk-<candidate SHA>` folder and
`LAUNCHER` must be the matching launcher for the machine running the command. Use a fresh `SCRATCH` parent;
the script creates isolated game/launcher/XDG homes and checks that the prebuilt game library's hash is unchanged.
Dry-run SDKs additionally require a debug-assertions launcher with `HORIZON_SDK_TRUSTED_KEY` set to that run's
throwaway public key; never pass production private signing material.

```sh
# Linux x86-64: runtime proof with prepared read-only RESOURCES, plus client build/link proof.
FNR_SIDE=server FNR_TARGET=x86_64-unknown-linux-gnu FNR_MIXINS_FROM_SOURCE=1 \
  tools/ci/fn_replace_check.sh "$LAUNCHER" "$SDK_BASE" "$SCRATCH/linux-server" "$RESOURCES"
FNR_SIDE=client FNR_TARGET=x86_64-unknown-linux-gnu FNR_MIXINS_FROM_SOURCE=1 \
  tools/ci/fn_replace_check.sh "$LAUNCHER" "$SDK_BASE" "$SCRATCH/linux-client"
# On Windows x86-64 (Git Bash), then on macOS ARM64:
FNR_SIDE=client FNR_TARGET=x86_64-pc-windows-gnu FNR_MIXINS_FROM_SOURCE=1 \
  tools/ci/fn_replace_check.sh "$LAUNCHER" "$SDK_BASE" "$SCRATCH/windows-client"
FNR_SIDE=client FNR_TARGET=aarch64-apple-darwin FNR_MIXINS_FROM_SOURCE=1 \
  tools/ci/fn_replace_check.sh "$LAUNCHER" "$SDK_BASE" "$SCRATCH/macos-client"
```

Each hosted SDK leg must complete `prebuilt_game.py build`, `smoke`, `start`, `exports`
and `pack` on their real hosts. A local source check does not substitute for these platform results.

### Tests outside the checks

`daily.yml` and the workflows it called (`ignored-tests.yml`, `wasm-mods.yml`,
`fn-replace-check.yml`, `native-dylib-probe.yml`, `launcher-windows-check.yml`), and `hot-paths.yml`,
`paper-parity.yml` and `wasm-coverage.yml`, are gone from main. The workflows that run Rust tests now:

| Workflow (job) | When | What it tests |
|---|---|---|
| `ci.yml` (`verify (Rust tests)`) | A pull request that `tools/ci/rust_changes.py` selects (any change except `docs/`, Markdown, and Python under `tools/` and `tests/`; `rust_changes.py` and `release_train.py` themselves count); every merge-queue entry, manual dispatch and push to main (a push only builds when a merge-queue run already passed on its commit) | On Linux: the workspace's unit, binary, integration and doc tests, and the `#[ignore]`d `mod_content::tests::` (they pass at once without the vanilla data, which no GitHub runner holds) |
| `ci.yml` (`verify (launcher)`) | A pull request, merge-queue entry or push to main that `rust_changes.py --launcher` selects, or whose earlier commit can't be read; every manual dispatch. The merge queue leaves out its formatting and Clippy, and a push to main only builds when a merge-queue run already passed on its commit | On Linux: the launcher's library and binary tests |
| `ci.yml` (`verify (mod API)`) | A pull request that `rust_changes.py` selects for the mod API (see `needs_mod_api`: crate manifests count, for example); every merge-queue entry, manual dispatch and push to main | On Linux, pull requests only: the generated mod API against the base (`tools/check_mod_api_unchanged.py`) and the surface report |
| `ci.yml` (`Windows ARM64 game and launcher`) | Manual dispatch with `-f arm64=true` only | The launcher's library tests and the `#[ignore]`d `rust_toolchain::tests::managed_arm64_toolchain_builds_the_game` |
| `ci.yml` (`Windows x64 game and launcher tests`) | Manual dispatch with `-f windows=true` only, a [try run](ci-runners.md#try-runs) | On Windows x64: the launcher's tests; the game's release build, uploaded for 3 days |
| `launcher.yml` (`test`, beside `build`; `sign` waits for both) | See the workflow's `on:` (pushes to `main`, `launcher` and `launcher-*` within its path filter, a schedule, manual dispatch) and its `decide` job: it builds when a launcher release is due, and on every dry run (every run off main, and a dispatch with `dry_run`, the default), which publishes nothing | The launcher's tests on Linux, macOS (two builds, one for x86-64) and Windows (x64, ARM64) |
| `game-build.yml`, from `nightly-build.yml` | Each Nightly build | On Windows x64, in release, in its own job (`polytone windows`) beside the Windows build, which `sign` and `publish` wait for as for the builds: `horizon-client-render`'s `particles::polytone::tests::` |
| `perf-wasm.yml` | Pull requests and pushes to main that change `crates/horizon-perf/`, `crates/horizon-perf-format/`, `crates/horizon-bench/`, `xtask/`, `Cargo.lock`, `Cargo.toml` or the workflow itself; manual dispatch | On Linux: `horizon-perf`'s `wasm` test |
| `mod-registry.yml` | Pull requests and pushes to main that change `crates/horizon-mod-package/`, `crates/horizon-mod-registry/` or the workflow itself | On Linux: `horizon-mod-registry`'s tests |
| `telemetry-server.yml` | Pull requests and pushes to main that change `crates/horizon-telemetry/`, `crates/horizon-telemetry-server/` or the workflow itself | On Linux: `horizon-telemetry-server`'s tests |
| `parity.yml`, from `ci.yml` (`parity`) and `run-parity.yml` | A pull request from this repository that changes a harness, an oracle, a probe or the runner (automatic only with `SELF_HOSTED_PARITY=true`), or carries the `run-parity` or `frame-identity` label; the `run-parity` label being added | On a registered self-hosted `horizon-game` runner: the harnesses the change can affect (`tools/parity.py --changed`); no current repository runner advertises this label |
| `parity-main.yml` | Every night (01:17 UTC); manual dispatch on `main` | On z2-mini's self-hosted Linux `horizon-parity-main` runner: the harnesses the merges since its last green run can affect |
| `daily-tests.yml` | Every night (02:37 UTC) when `main` moved; manual dispatch on `main` | On GitHub's free Linux runners with the vanilla data: `horizon-client`'s tests marked `daily`, each in its own process. No other package's daily tests. Red tests are listed in the issue "Daily tests" and block nothing (docs/ci-runners.md, "The daily tests") |
| `nightly.yml` (`audit`) | Manual dispatch only (no schedule since the Mac mini left in 2026-12) | On a self-hosted macOS `horizon-game` runner, which no machine provides now: every harness (`tools/parity.py --all`) |

An `#[ignore]`d test also runs when something else starts it:

- An ordinary test can start it as a child process, as `processes_sharing_the_secrets_file_lose_nothing` starts
  `secrets_file_writer` (`launcher/src/account/tests.rs`).
- A parity harness can run it with its oracle's output: the tests in `tools/ci/ignored-tests/parity-harness.txt`, such
  as `vanilla_bed_poi_states`, which `tools/test_bed_poi_parity.py` (`bed_poi`) runs with `HORIZON_BED_POI_ORACLE` set.
  Run these through their harness (`python3 tools/parity.py bed_poi`), not with `-- --ignored`: without the
  oracle's file the test panics.

Run by no workflow: the other `#[ignore]`d tests (among them the other packages' `daily` ones), the launcher's tests on Windows between
the runs above (a try run with `-f windows=true` runs them on a branch), and `horizon-mod-package`'s tests on Windows
with its `runtime-process` feature. Run them by hand when a change reaches them:

- A crate's ignored tests: `cargo test -p <crate> -- --ignored`, naming the test to run one. In `launcher/`, a
  separate workspace, `cargo test -- --ignored`.
- The launcher on Windows: `cargo test` in `launcher/`.
- `horizon-mod-package` on Windows: `cargo test -p horizon-mod-package --features runtime-process`, and its ignored
  tests with `-- --ignored` added.
- Tests that read the vanilla data need resources prepared with `horizon-prepare`; without them they prove nothing.

The function-replacement check above is run by hand too. It compares hashes with `sha256sum`
(`tools/ci/fn_replace_check.sh`), so on macOS put a `sha256sum` on `PATH` first (GNU coreutils has one).

### When it releases

`tools/release_train.py decide --kind game` looks at the pull requests merged into main (first-parent merge
commits) since the commit the published Nightly was built on:

- A pull request counts when it changed what players run: `crates/` (not `examples/`, `tests/`, `benches/`),
  `xtask/`, `packaging/`, `Cargo.toml`, `Cargo.lock`, `research-lock.json`, or an exporter `horizon-prepare`
  compiles (the `mods/horizon/src/test/java/dev/horizonlab/parity/*.java` files its sources name). Markdown never
  counts.
- It goes in batches, so players get a few Nightlies a day rather than one per merge: once 5 pull requests count
  and the newest of them merged at least 5 minutes ago (a wave of merges becomes one Nightly), or once the oldest has
  waited 6 hours, however few they are.
- A pull request labelled `release-now` (a crash or a blocker) goes out at once.
- A pull request labelled `skip-release` (work players don't see) doesn't count and isn't listed in the notes.
- An open issue labelled `release-blocker` holds every Nightly, forced ones too (`held by release-blocker #N`);
  `nightly build` checks again right before publishing.
- One Nightly build at a time: while one runs or waits, dry runs included, the train starts none. Real builds share
  the concurrency group `nightly-build`, which never cancels a running build. A dry run (`dry_run`, or any dispatch
  off main) gets a group of its own, `nightly-build-dry-<run id>`: it never holds up a real cut (the rerun of its
  `sdk-publish` jobs queues in the shared group) nor replaces it or another dry run as the waiting run, so a dry run
  can start while a cut waits. The run's name says `(dry run)` or `(real)` and the `base` it was given, and
  `(off main)` for a dry run's base off main. At most 12
  builds a UTC day (the reviewers' `/nightly` builds count): past that the train waits for the next day, except for
  `release-now` and `force=true`.
- A run takes main's newest commit where `checks` passed and hosted parity's full run passed or is running its
  harnesses (a later failed run doesn't change it). In the second case it builds meanwhile, and its `parity` job holds
  the release signatures and publication until that run passes; if it fails, nothing is published. For a Nightly of main's
  newest commit, start the full run, and `nightly build` once `checks` passed and the run's shards are listed. When a failed
  run passes after "Re-run failed jobs", the same on the Nightly publishes its builds, unless a newer Nightly is out by then. A dry run takes only a commit
  where both passed. On a live run with an explicit `base`, `pick` checks the same on that commit before pushing the
  build branch, even with `force`. A run requested while `checks` is still pending must be started again once
  it passes. An existing signed SDK cannot replace expired parity evidence. If the requested SHA no longer has
  a qualifying run, choose a green commit or omit `base` for automatic selection. SDK publication checks again.

### Nightly only

Ludovic decided on 2026-10-28 that Horizon ships only the Nightly. No `vX.Y.Z` game release is made any more:
the last one stays GitHub's *latest*, so launchers and servers from before the switch (which don't read Nightlies)
keep a working build until they update themselves. `.github/release-line.txt` still numbers the launcher's releases
(`launcher@X.Y.Z`).

- **Launchers** (#3342) install the current `nightly` pre-release as their update, as the version
  `nightly-<date>-<commit>`, after checking its checksums signed for the Nightly channel. A player on the newest
  release, on a Nightly or on nothing moves to it at the next check; a version picked by hand or pinned by an
  instance stays. Worlds are in the game's folder, never in a version's, so nothing touches them. The "Nightly
  builds" setting is gone. The last week's Nightlies (`nightly-<date>`) and the old releases stay on the Versions
  page. An instance on Stable set to Latest is offered the newest Nightly of each week and plays an installed
  Nightly, never one of the old releases (up to `v0.2.97`) unless no Nightly is installed yet: they stay full
  releases for `releases/latest`, but Stable skips them. A newer game release, not a pre-release, with a build for the player's platform replaces
  that weekly Nightly.
- **Servers** (#3331): `horizon-server update`, `install.sh` and `install.ps1` follow the Nightly the same way.
- **Kira** posts each Nightly in #releases; the bug template asks for the version the game shows.
- **Everyone gets the reviewers' picks.** A Nightly is main plus the pull requests the trusted reviewers picked
  ([below](#trusted-reviewers-pick-the-nightlys-pull-requests)), so a pick reaches every player with the next
  Nightly. `/nightly clear` makes it main alone.

### Labels

| Label | Effect |
| --- | --- |
| `feature` | Listed under **New** in the Nightly's and the launcher's notes |
| `release-now` | A Nightly as soon as main's checks and hosted parity pass, past the batch rule and the day's cap |
| `skip-release` | Doesn't trigger a Nightly or a launcher release and isn't listed in the notes |
| `run-parity` | Runs the parity job once on a fork's pull request |
| `full-parity` | Requests every affected harness on the `horizon-game` route; no current repository runner advertises this label |
| `parity-regression` | Opened by the nightly audit for a harness that fails on main |
| `release-blocker` | On an issue: no Nightly is published while it is open ([When it releases](#when-it-releases)) |

Pull requests without `feature` are listed under **Fixed**. Titles are written for players, since they become
the notes.

### Builds

| Archive | Runs on | Checks |
| --- | --- | --- |
| `horizon-linux-x86_64.tar.gz` | Blacksmith `blacksmith-16vcpu-ubuntu-2204` (Ubuntu 22.04 image, older glibc, so it runs on any recent distribution) | the standard loader and libraries only (`tools/check_imports.py`) |
| `horizon-linux-musl-x86_64.tar.gz` | Alpine 3.22 in Docker on Blacksmith `blacksmith-8vcpu-ubuntu-2204`, targeting `x86_64-unknown-linux-musl` | musl loader and libraries only (`tools/check_imports.py --musl`), CPU baseline and every program's startup checked inside Alpine |
| `horizon-server-linux-x86_64.tar.gz` | the same Linux job, after the client archive: `horizon-server`, `horizon-prepare` and the game built with `--no-default-features` as `horizon-engine` (docs/server.md) | as above, and neither `libasound.so.2` nor `libudev.so.1` (`tools/check_imports.py --server`) |
| `horizon-windows-x64.zip` | Blacksmith `blacksmith-16vcpu-windows-2025`, C runtime linked in | system DLLs only (`tools/check_imports.py`); PE machine is x64 |
| `horizon-windows-arm64.zip` | GitHub `windows-11-vs2026-arm`, built for `aarch64-pc-windows-msvc`, C runtime linked in | system DLLs only (`tools/check_imports.py`); PE machine is ARM64 and binaries start on the native runner |
| `horizon-macos-arm64.zip` | Blacksmith `blacksmith-12vcpu-macos-15` (Apple Silicon), every program signed ad hoc | system libraries only (`otool -L`); signatures verified before the checks and again in the packaged folder |
| `horizon-macos-x64.zip` | the same Blacksmith Mac, cross-built for `x86_64-apple-darwin` (#1161), signed ad hoc | as `horizon-macos-arm64.zip`, every program's checks run under Rosetta 2 |

Each builds `horizon-client`, `horizon-ctl`, `horizon-prepare` and `horizon-server` in release mode, checks they
exist, verifies Windows PE architectures, checks the `--help` and `--version` entry points, packages the folder with
`cargo run -p xtask -- package` and archives it. The Intel SDK runs the x86-64 toolchain under
Rosetta so its compiler host and its target match. No build saves a Cargo cache for a Nightly.

**The smoke test** (`smoke-test.json`, which `publish` checks before it publishes anything) starts as soon as the
Linux glibc build finishes. While other platforms build, the Linux archive draws a new world offscreen for 1500 frames
(about 12 s on a GPU, as 300 frames end before the world has loaded) on hosted `ubuntu-24.04`, on the CPU
(Xvfb and Mesa's lavapipe), with resources its own
`horizon-prepare` makes from the vanilla data (`tools/ci/game_smoke.sh`: frames drawn, chunks generated and meshed, a
player, no error). The Mac builds no longer draw a world before they ship, as the Mac mini's did: the hosted Macs have
no game files of their own, and the data's secret steps run on Linux only. `exporters`, which every leg packages,
takes the same data the same way. Both follow [hosted parity's rules](ci-runners.md#hosted-parity).

The musl archive is an optional manual download for musl-based Linux desktops; see
[installation and updates](native-client.md#musl-linux-manual-installation). The launcher still selects the
standard glibc archive. Inside Alpine, Cargo's compiler wrapper loads jemalloc to speed up compilation.
The packaged programs and their startup checks run with the normal system libraries. The musl client and tools keep audio and controllers enabled and link musl dynamically
(`-C target-feature=-crt-static`) to load graphics and window libraries at runtime. A failed musl build does
not block other platforms: signing and publication omit the missing archive with a warning. The dedicated
server archive remains glibc; the bundled musl `horizon-server` refuses automatic updates to glibc archives.

Musl gameplay parity is not yet validated. On x86-64, `horizon-core::jmath` uses the platform libm for several
functions, so musl may round differently from glibc or HotSpot. Values near a simulation threshold could
therefore change world generation or mob behaviour for the same seed. This build has no musl parity results;
CLI startup checks do not establish gameplay parity. Before merging the platform support, record a successful
Nightly dry run and a musl-desktop launch covering the title screen, a new world, sound and a controller.

Building Windows ARM64 locally: [Windows ARM64](windows-arm64.md).

### Notes

`tools/ci/nightly.py pick` writes them: what reached main since the previous Nightly (`### New`, label `feature`,
and `### Fixed`, one line per pull request: its title, its number, the issues it closes; `release_train.bullet`),
then the picked pull requests (`### Not merged yet`), `### Known issues` (the bullets of
[docs/known-issues.md](known-issues.md)), thanks to outside contributors, the source commit and the disclaimer. The
title stays `Nightly <date> · <commit>`, which launchers and servers read the version from. Pull request titles
are written for players, since they become the notes.

Kira posts every Nightly once in Discord's #releases. It pings the releases role at most once a day: the first
Nightly published after 20:00 UTC, with a short list of what came out since its last ping. Every other post is
silent (no ping and Discord's @silent flag). Launcher releases post without a ping.

### One channel

Before 2026-10-28 game releases were `vX.Y.Z` (numbering: [versioning.md](versioning.md)), each published by this
workflow as the release and GitHub's *latest*. From 2026-10-23 there was one channel (the Alpha pre-releases and the
daily promotion at 20:00 UTC ended: `promote.yml` and its script are gone), and from 2026-10-27 the
Nightly was opt-in beside it. Since 2026-10-28 the one channel is the Nightly ([Nightly only](#nightly-only)).

### Signed checksums

Every game and launcher release carries `SHA256SUMS` (the archives' SHA-256, `sha256sum`'s format) and
`SHA256SUMS.sig`: one base64 Ed25519 signature per line over `horizon release <tag>\n` followed by SHA256SUMS,
so a signed list can't be reused under another tag.

- A `sign` job of its own makes them: `tools/ci/sign_release.sh` runs the runner's `sha256sum` and OpenSSL and
  nothing else. It is the only job that holds the private key, the `RELEASE_SIGNING_KEY` secret of the
  repository's `release` environment, which only real releases from main enter (`environment:` is empty in dry
  runs, which sign with a throwaway key). No code from the repository runs beside the key, so no pull request
  can read it by changing what a build compiles; GitHub's key is in no file, no log and no password vault, and
  nobody needs to read it (GitLab's has one backup copy with the owner: "Two keys since December 2026" below).
- The publish job then checks the signature the way launchers do (`horizon-release-sign verify --publishing`,
  crates/horizon-release-sign), against the public keys built in from
  `crates/horizon-release-sign/release-keys.txt`. While that file lists no key, releases go out with SHA256SUMS
  alone and a warning (today's releases keep working). Once it lists one, a missing secret or a key it doesn't
  list fails the release before anything is published, instead of publishing something launchers would refuse.
- Making the key: `tools/ci/new_release_key.sh` pipes a new key from `horizon-release-sign keygen` straight into
  `gh secret set RELEASE_SIGNING_KEY --env release` and prints only the public key, which then goes into
  release-keys.txt by pull request.

**Releases from before signing.** The launcher and `horizon-server update` install only signed releases, with
one exception, so a player or a server can still go back to an older version: every release published before
signing began has its archives' SHA-256 pinned in `crates/horizon-release-sign/legacy-releases.txt`, built into
both. Those releases install only with exactly those files, whatever GitHub serves for them later. The file was
written once by `tools/ci/legacy_releases.py` from the SHA-256s GitHub computed at upload; it lists no signed
release and never changes again (`--check` says whether it is complete).

**Rotating the key** (a new key every year, or at once if the old one may have leaked). The publish job signs
with every key the environment holds, `RELEASE_SIGNING_KEY` and `RELEASE_SIGNING_KEY_NEXT`, and the two names take
turns:

1. `tools/ci/new_release_key.sh <the empty name>` makes the next key; add its public key to release-keys.txt,
   to the roles' `releases` keys (a roles file the root signs: upload the lists re-signed for its epoch first and
   the new `roles-<n>.json` last, then build it in as one more line of `BUILT_IN_CHAIN` in
   `crates/horizon-release-sign/src/dist_store.rs`), to `packaging/server/releases-list-keys.txt` and to the installers' copies
   (`packaging/server/install.sh`, `install.ps1`) beside the old one, then upload both scripts from main to
   `dl.playhorizon.dev/install/`. From then on
   every release is signed with both keys (one line each).
2. Wait until launchers and servers built with both keys are in use (a few weeks: launchers update themselves).
3. Delete the old key's secret (`gh secret delete <its name> --env release`) and its line in release-keys.txt,
   releases-list-keys.txt and the installers, and upload the installers to `dl.playhorizon.dev/install/` again.
   The next rotation makes its new key under the name just freed.

If the old key may have leaked, skip the wait: stop publishing, remove its public key from release-keys.txt (and
releases-list-keys.txt and the installers' copies) at once, upload the installers from main to
`dl.playhorizon.dev/install/` (new installs fetch that copy first) and delete its secret. Removing a key from the source doesn't untrust it in
binaries already installed, so ship new launchers, servers and installers through a channel players can check.
Launchers built before the new key cannot check releases signed only with it: they refuse to install them with a
clear message, and players download the launcher again from the website once.

**Two keys since December 2026.** While GitHub hid the organisation, its `release` environment's key (the first
in release-keys.txt) couldn't sign anything, so a second key was made for GitLab's `release` environment and
added beside it. It stays with the owner alone until GitLab CI has the same protected signing job as GitHub's,
then becomes the `RELEASE_SIGNING_KEY` variable of GitLab's `release` environment (the owner keeps one backup
copy). Until GitHub's key can sign again, releases carry the GitLab key's signature alone: launchers and servers
built before the second key refuse them. Moving those over takes one release signed with GitHub's key whose
binaries list both keys, or a launcher installed again by hand. A release can carry both signatures without either
key leaving its environment: each environment signs the same SHA256SUMS bytes, and the lines are joined.

### Starting one by hand

```sh
gh workflow run release --ref <branch>                         # dry run: decides and says why, starts nothing
gh workflow run release --ref main -f dry_run=false            # the usual decision, now
gh workflow run release --ref main -f dry_run=false -f force=true   # a Nightly now, whatever the rules (even while paused)
```

### Pausing

```sh
gh variable set RELEASES_PAUSED --body 1     # no automatic Nightly or launcher releases
gh variable delete RELEASES_PAUSED           # back on; the next run catches up
```

While paused, runs still decide and say why in their summary; `force=true` still starts a Nightly, but never past an
open `release-blocker`. The reviewers' `/nightly` and the 20:17 UTC build still run: a line `paused` in
`.github/trusted-reviewers.txt` stops the reviewers' commands.

### Rolling back

To stop the next Nightlies while a problem is fixed, label an issue about it `release-blocker`. The way out is
forward: revert the pull request (or `/nightly remove` a pick), label the revert `release-now`, and a fixed Nightly
is out as soon as main's checks and hosted parity pass. Meanwhile a player can pick an earlier build on the launcher's
Versions page (the last week's `nightly-<date>`, or a `vX.Y.Z`), and `horizon-server update --version <tag>` does
the same for a server.

## Prebuilt SDK retention design (horizon-rust/horizon, arismoko/horizon#3011)

**Proposed for review, not enabled.** This is an availability policy, not an implementation or an instruction to
build an SDK. Automated SDK pruning stays removed until this design is reviewed. SDK signing and authentication
of downloads or caches belong to arismoko/horizon#3009; retaining a release does not authenticate it.

### Current publication contract

The [Nightly workflow](../.github/workflows/nightly-build.yml) builds the SDK of its source commit, publishes it as
`sdk-<sha>` ([sdk-publish.yml](../.github/workflows/sdk-publish.yml)), and calls `require-sdk`
([`tools/ci/nightly.py`](../tools/ci/nightly.py)) before rotation and again before publication. A complete SDK means a
published, non-draft `sdk-<40 lowercase hex SHA>` release holding every asset
`nightly.py sdk-assets` names: `sdk.json`, `SHA256SUMS` signed for `sdk-<sha>` (`SHA256SUMS.sig`), `surface.json`,
`calls.json`, `api-source.tar.xz`, `build-data.tar.xz` and the `runtime`, `api` and `engine` slices of the six packages
(Linux client and server, Windows GNU client and server, macOS ARM64 and macOS x64); its `sdk.json` must match those
sums and name that build and this package format. The
Nightly carries that `sdk.json` in its own signed sums. The SDK signature's message names `sdk-<sha>`, so it never
passes for a game release, nor a game release's for an SDK (`horizon-release-sign`: `signed_digest`, `sdk_digest`).
One publish step ([sdk-publish.yml](../.github/workflows/sdk-publish.yml)), called by the Nightly workflow and by the
[SDK workflow](../.github/workflows/prebuilt-game.yml)'s hand dispatch, publishes those exact-SHA releases without
pruning; it signs through the `release` environment on main only, and any other run signs with a throwaway key and
publishes nothing. Each new SDK release shows the verified inventory's change notes in order: affected ids,
why they changed and how to migrate. Preview the description with
`python3 tools/prebuilt_game.py release-notes dist <commit>` on a verified release folder. The full notes are
in `sdk.json` under `surface.notes` if they exceed the release page limit. Older `prebuilt-<sha>` releases
are outside this workflow and are removed by hand.
These workflows currently have separate concurrency groups (`nightly-build` and `prebuilt-game`): the two
publication-time checks alone would not make concurrent deletion safe.

Nightly publication rotates `nightly` to `nightly-YYYY-MM-DD`, replacing a previous dated release for the same
day. It prunes dated releases whose date is strictly older than UTC today minus seven days; it never expires
the current `nightly`. `nightly.py source_line` writes the full source commit into release notes, and
`keep-source` preserves it under `nightly-source/<date>-<short>`. Those permanent source tags preserve source
availability, not a promise to retain compiled SDKs forever.

### What pruning deletes

Once SDKs publish as `sdk-<sha>` releases, each asset's `kind` is listed in the release's signed `sdk.json`.
Pruning deletes only assets whose `kind` is `runtime`, `api` or `engine`, never the release, its small files or
its signature. An evicted build keeps `sdk.json`, `surface.json`, `build-data.tar.xz`, `api-source.tar.xz`,
`SHA256SUMS` and `SHA256SUMS.sig`, so `cargo horizon-mod sdk diff` and the fit test keep working for it; only
building against it needs the compiled assets back.

### Keep set and bound

At one UTC instant T, let R be **all actually existing** current and dated Nightly releases, including drafts,
plus matching Nightly tags without a release. Protect each one's resolved full source SHA, regardless of age.
Do not assume a dated Nightly is gone just because its date is outside the usual seven-day window. A failed or
stalled Nightly cleanup must not turn a still-downloadable game into an unpaired game.

Keep every exact-SHA SDK referenced by R, and the **10 newest unreferenced exact-SHA SDK releases**, ordered by
publication time (`published_at`) descending, then release ID descending as a deterministic tie-breaker.
For drafts without `published_at`, use draft `created_at` as the provisional ordering timestamp;
publication replaces that timestamp. Never use a published release's `created_at` for publication order:
GitHub derives it from the target commit's date. Delete only the
remaining unreferenced SDK releases. Count incomplete and draft SDK releases toward those 10 too: neither is
an excuse to delete a referenced release. There is no age exemption or accumulating grace-period queue.
The reserve covers SDKs published since the last Nightly pick that no Nightly references yet.
Never delete unrelated tags, release families, permanent source tags or build branches in this operation.

After a successful complete sweep the SDK release count is at most `distinct protected SHAs + 10` (assuming
one exact-SHA release per SHA). Under normal dated-Nightly cleanup this is at most 19: eight inclusive UTC
date buckets and one current Nightly, often fewer because pins overlap. This is a count bound, not a byte
quota. If older Nightlies remain, the bound grows with their distinct pins; a hard global cap cannot coexist
with preserving every retained Nightly. Report excess retained Nightlies for repair rather than overriding
their protection. API failures likewise favor availability over the target bound.

Installed games whose Nightly release has already expired are not additional server-side roots: their source
tag stays, but their SDK may eventually be evicted. Keeping their SDK indefinitely would require an additional
reference-registration contract and would defeat this bound. Do not delete a player's local SDK cache.

### Complete source discovery, or no deletion

1. While holding the shared publication lock below, enumerate the repository's entire releases API history,
   following every pagination link to normal exhaustion, and enumerate every matching Git tag. A fixed limit
   such as the existing Nightly pruner's `--limit 200`, the latest release, workflow run history, or a cached
   release list is not sufficient. Record release IDs, names, draft status, timestamps and tag identities.
2. For each `nightly` or valid `nightly-YYYY-MM-DD` root, resolve its actual Git tag to a commit. Recursively
   peel annotated tags; require a full 40-digit lowercase commit SHA. Never interpret `target_commitish`
   as the source pin: it can be a branch name, not the commit the built game used.
3. For each Nightly release, require its notes' full `Source: commit <SHA>` pin and require equality with the
   resolved tag commit. Cross-check any named permanent source tag against that same commit. A short SHA in
   the title, today's main head, a date or the suffix of a source tag cannot substitute for the full pin.
   A tag-only root is conservatively protected by its resolved commit; a release whose tag is missing or whose
   pin is missing, ambiguous or inconsistent aborts the sweep, rather than guessing that it is obsolete.
4. Build a deduplicated protected set and a reverse map of SHA to all roots for the review summary. Discover
   SDK candidates only by the exact `prebuilt-[0-9a-f]{40}` release tag-name pattern. Resolve each candidate's tag
   and require it to agree with the SHA in its name. An unreferenced draft whose exact-SHA tag is absent
   (for example, a failed upload) still counts toward the reserve and is eligible for release-only deletion
   outside it; do not invent or delete a tag for that draft. A referenced draft or missing tag still fails
   closed. Other malformed SDK-family names or mismatches abort the sweep
   for manual review. For every protected SHA require the corresponding SDK to exist and be complete under
   the publication contract above. A missing pair is an availability incident: delete nothing and report it;
   pruning neither rebuilds it nor silently removes its Nightly.
5. Finish all discovery and validation before the first destructive request. Any missing page, truncated or
   malformed response, permission/rate-limit/network error, unresolved tag (except the unreferenced SDK draft
   exception above) or incomplete asset listing means
   **zero deletions**, a failed run and an actionable summary. An empty result is accepted only after successful
   exhaustive queries and tag reconciliation; a 404 or an API exception is not an empty history.

### Publication/deletion exclusion

Retention defaults to dry-run: it issues zero release or tag mutations and reports the protected roots,
reserve and proposed deletions. Review a complete dry-run summary before enabling pruning. Mutation
requires an explicit `--apply` switch; neither a schedule nor a saved plan implicitly enables it.
On apply, acquire the shared lock and repeat complete discovery and validation to compute a fresh plan,
not replay the earlier dry-run inventory. Keep the lock through deletion.

Before enabling pruning, replace the independent workflow concurrency groups with one repository-wide,
non-cancelling group, `nightly-sdk-publication`, used by the **entire** real Nightly workflow, SDK workflow and
retention workflow. Acquire it before Nightly source selection and SDK readiness checks, not just before
`gh release create`, and retain it through rotation, publication and cleanup. Entire-workflow serialization
deliberately trades throughput for a simple invariant; do not nest a job lock inside that workflow lock.
All dispatch, scheduled, retry and recovery paths that mutate these releases/tags must honor this exclusion.
Manual operations must use the same serialized maintenance path, not out-of-band API writes.
With GitHub Actions' default concurrency queue, a newer pending run can replace an older pending run even when
`cancel-in-progress` is false. Treat a canceled pending publication or retention run as not executed; surface it
and retry it, or use a supported durable queue. Never infer that every requested publication or sweep ran.

A Nightly that wins the lock first publishes before retention discovers its roots; retention therefore keeps
its pair. Retention that wins first finishes before Nightly selects and freshly checks an available pair.
If a requested historical SDK was evicted, the later explicit Nightly request fails before rotating current;
it does not publish a missing pair. SDK publishing cannot interleave with discovery either. Rechecking readiness
without this exclusion leaves a check/delete/create race and is not an alternative.

Within the lock, re-read root IDs and resolved pins and each candidate's release ID/tag immediately before
deletion; unexpected changes abort remaining work. Delete by the inventoried release ID, never a newly looked-up
name; remove its exact SDK tag only after successful release deletion and confirming the tag still has the
inventoried value. Stop on a failed mutation and report completed deletions; an interrupted sweep may leave an
unreferenced SDK tag, which a later sweep may remove only after the same full discovery and SHA checks.
Do not claim transactional rollback. Concurrent manual writes bypassing the lock invalidate the guarantee,
so pruning must remain disabled unless every authorized writer follows it.

### Review cases

| Case | Required outcome |
| --- | --- |
| Current `nightly` is months old while SDKs keep publishing | Keep its exact SDK regardless of count or date, plus the bounded unreferenced reserve. |
| Current and several dated Nightlies share a SHA | One protected SDK; deleting one Nightly never releases the other roots' protection. |
| Dated Nightly expires or is replaced by another on the same day | Its SDK becomes eligible only once no current, dated or tag-only root references it; the 10-release reserve still applies. |
| An old dated Nightly remains after failed cleanup | Keep its SDK; report the larger protected set instead of inferring deletion from age. |
| API history stops after a page, a source tag cannot resolve, or a release lacks its full source pin | No deletions; fail closed, even if known roots appear safe. |
| A referenced SDK is missing assets or absent | No deletions; report the broken pair for recovery. |
| Nightly and retention start together, including a retry using an old explicit base | Shared lock orders them; discovery protects an already published pair, or selection refuses the evicted base before rotation. |
| A sweep dies after deleting a release but before its tag | No protected pair was eligible; rediscover everything before cleaning the orphan tag or resuming. |

Implementation review must exercise these outcomes with synthetic paginated release/tag inventories and
controlled publication/deletion interleavings, including annotated tags, API errors and partial mutation failure.
No SDK compilation is needed to evaluate this design.

## Launcher releases

`.github/workflows/launcher.yml` releases the launcher the same way. It starts on a push to main that changes
`launcher/`, `crates/horizon-prepare/` or `crates/horizon-theme/` (what the launcher builds in), every hour at :47,
and by hand; pushes to `launcher` and `launcher-*` branches only build. Branch builds of the launcher (any run off
main) are unsigned and run on GitHub-hosted runners; signing stays on main. The notes and the signature check
run on every run with a token that only reads; a separate publish job, only for main's real release, creates the
release.

The tag is made by the `tag` job as the run starts, and `publish` releases on it: GitHub lets the run's token tag a
commit only while its workflow files match main's, and a merge can change them during the build. An `untag` job
deletes the tag when nothing was published. If `tag` fails with HTTP 403, main's workflow files already differ from the
chosen commit's: the next run takes a newer one. A rerun of a failed run makes the tag again, so after main's workflow
files changed, start a new run instead.

- `tools/release_train.py decide --kind launcher` counts the pull requests merged since the last published
  launcher release that changed those paths (not `launcher/links.json`, which the launcher reads from main, nor
  tests or Markdown), with the same batching rule except that the oldest waits 1 hour, not 6 (5 pull requests settled
  5 minutes, or the oldest 1 hour: a fix to installs or updates starts its release at most ~70 minutes after it
  merges, as the decision runs every 10 minutes, then builds and publishes), `release-now`, `skip-release` and
  `RELEASES_PAUSED`.
- A fix merged through a security advisory's private fork has no pull request, so the decision doesn't count it.
  Release it by hand: `gh workflow run launcher --ref main -f dry_run=false -f force=true`, but only after the
  `checks` run on the fix's commit on `main` has passed. The dispatch releases the newest commit on `main` whose
  `checks` passed, so one sent earlier ships a commit without the fix. Confirm the release's commit contains the
  fix, then publish the advisory.
- The tag is `launcher@X.Y.Z` on the release line (`launcher@0.2.0` first; the game and the launcher count their
  patches separately). Without `.github/release-line.txt`, `launcher-vX.Y.Z`: the patch after the last launcher tag,
  or the next minor (`X.Y+1.0`) when one of those pull requests is labelled `feature`. `launcher-v0.2.0` was taken
  long before 0.2, hence the new prefix.
- No version-bump commits: the build gets the version in `HORIZON_LAUNCHER_VERSION` and the tag in
  `HORIZON_LAUNCHER_TAG`, which `launcher/src/backend.rs` reads with `option_env!` (falling back to `Cargo.toml`'s),
  so `--version`, the window, the User-Agent and the self-update comparison all use them. Each build checks
  `--version` says it.
- Linux on GitHub `ubuntu-22.04`, Windows x64 on `windows-latest`, Windows ARM64 on `windows-11-vs2026-arm`, and
  macOS on GitHub's `macos-15` (the Mac mini is gone; only `-f hosted_macos=false` waits for one); each runs the launcher's tests and checks its libraries. The smoke test installs
  the newest game build for that platform; Intel macOS skips only the install step while no matching build is
  available yet, and Windows ARM64 installs the x64 build (under emulation) from a Nightly without an ARM64 one.
- Published with `--latest=false`: the repository's latest release stays a game release. Notes list the pull
  requests under New and Fixed; Kira posts launcher releases without pinging.
- Windows also publishes `horizon-launcher-setup.exe` (x64) and `horizon-launcher-setup-arm64.exe`, the launcher's
  binary under another name: with no
  arguments it opens the per-user setup (`launcher/src/installer.rs`) instead of Home, and
  `horizon-launcher.exe uninstall` removes it again. When `SIGNPATH_ORGANIZATION_ID` is configured on a real `main`
  release, the `sign` job (`release` environment) Authenticode-signs the Windows ZIPs and setup executables via
  SignPath Foundation before `SHA256SUMS` is generated. It stays unset: `windows-signing.yml` replaces this, for now
  by hand and with a test certificate ([`packaging/windows/README.md`](../packaging/windows/README.md)).
  Both files are in the release's signed `SHA256SUMS`.
- On a real `main` release, the `homebrew` job after `publish` updates `horizon-rust/homebrew-tap`'s
  `Casks/horizon.rb` with the release's `version` and both macOS `.dmg` SHA-256s from the signed
  `SHA256SUMS` ([packaging/macos/README.md](../packaging/macos/README.md#homebrew-cask)); it skips
  with a notice while the `HOMEBREW_TAP_TOKEN` secret of the `release` environment is unset.

Making a launcher release GitHub's latest instead would break servers: builds of `horizon-server` from before signed
lists ask for `releases/latest` and expect the game's archives there. A server that
can't update can't fetch the fix either. So the game release stays the latest, and it sends people to the launcher
(#1647): its notes open with a "Want to play? Download the Horizon launcher" block (`PLAYERS` in
`tools/release_train.py`: raw HTML, which GitHub shows and launchers' notes skip; the site's Releases page leaves
it out too), which `PLAYERS_FOOTER` repeats above the disclaimer at the end, and its archives carry labels ("Game files the
launcher installs: Linux (…)") that GitHub shows in place of the file names. Everything that downloads matches
the asset's name, which is unchanged.

Starting by hand, pausing and rolling back work as for the game (`gh workflow run launcher …`,
`RELEASES_PAUSED`, `gh release edit launcher@X.Y.Z --draft`). Launchers older than the withdrawn release then
see the previous one as the newest; launchers that already updated keep running.

With several game releases a day, the newest launcher release soon falls out of the newest 100 releases the
launcher and the website read: both then look the newest launcher tags up one by one
(`git/matching-refs/tags/launcher@`, then `launcher-v` if there is none, then `releases/tags/<tag>`).

## Nightly channel

`.github/workflows/nightly-build.yml` builds and publishes the Nightly, the only build players get since
2026-10-28: when the batch train decides ([Game releases](#game-releases), with the commit as `base`), once a night
(20:17 UTC) and when a trusted reviewer asks (#2681). It builds main's newest commit where
`checks` passed and hosted parity's full run passed or is under way (or the `base` input; [nothing is published before
it passes](#when-it-releases)), plus the pull requests the trusted
reviewers picked, merged in their order; with none picked, that commit alone (`tools/ci/nightly.py pick`). No green
commit builds nothing. A night with nothing new publishes nothing. A pull request goes in without a review: a trusted
reviewer or Ludovic can pick any open pull request to main, reviewed or not (Ludovic, 2026-10-30, at the Team's
request, because they were often blocked on the launcher; from 2026-10-28 it needed an approving review at the
head that is built). The guards stay: the pull request must be open and target main, it must leave the
CODEOWNERS-guarded files alone, the sets and builds stay capped, `paused` stops the reviewers, the council's `remove`
sticks, and the build runs without secrets. Each pull request is built at the head it was picked at; a push after
the pick waits until someone picks it again (`/nightly add`).

Every Nightly ships its exact source. Its notes name the commit; `horizon-source.tar.gz` on the release is that
commit's `git archive`, signed with the builds in `SHA256SUMS`; and `nightly.py keep-source` tags the commit
`nightly-source/<date>-<short>`. That tag is never pruned, unlike the `nightly-<date>` release and the
`nightly/build-*` branch (7 days each), because native mods pin a Nightly's commit and the launcher downloads that
commit's source to build them ([modding/src/how-to/native-mods.md](modding/src/how-to/native-mods.md)).

### Published native mod compatibility

Before publication, a read-only job saves the previous Nightly's name and signed SDK index. After a live
publish, a two-core Blacksmith job checks the signed releases list about every five minutes for up to an
hour. The Nightly tag and the SDK tag for its full commit must both pin this run's `sdk.json`. Until then
the launcher may be unable to check the mods. If the list never catches up, the summary says
`skipped: not in the signed list yet` and the comparison job is skipped. Publication does not wait.
The release train still waits for the workflow to finish. Dry runs and standalone smoke checks skip the wait.

The advisory job uses the original snapshot to compare the previous Nightly's SDK with the candidate's
Linux x86-64 client SDK. It takes one snapshot of the launcher-verified registry. For each listed native mod it uses the
launcher's normal install and dependency selection on the baseline. It copies that installation before
building, so both builds see the same package version and dependencies. Each installed package must match
a version and checksum from the starting snapshot. The launcher's installer filters packages by its compiled
game version, so the report leaves comparisons across Minecraft versions inconclusive. The launcher verifies
the SDK signatures and runs its usual native build and fit checks. The worker never starts the game. Its
temporary launcher home contains only the metadata needed to compile.

The Actions job summary names mods that built on the baseline and then reported a compiler error or a fit
refusal on the candidate. If a required dependency failed, the summary includes the dependency chain.
When a partial build succeeds after the launcher identifies one mod that failed to compile, the report
includes the compiler error it recorded for that mod.
The report separates exact-build packages and baseline failures from inconclusive comparisons, including
toolchain failures and timeouts. It processes native projects in descending order of registry downloads, with
ties sorted by mod ID. Live runs install serially and compare up to six projects concurrently in separate
containers. Each project must build on the baseline first. The report keeps download order and counts the
projects that fit in the same one-hour budget. A dry run samples
five projects against the previous published SDK twice, exercising the worker with a real signed SDK.
Mods that need to compile patches against the game's source also require that source to be pinned in the
signed releases list. A candidate with no source pin can still be checked for fit, but an attempted patch
build on it is inconclusive until the source is pinned.
For a worker-only dry run, dispatch `nightly-mod-compat.yml`. It uses the signed public SDK and can run on a fork.
Changes to the worker or its workflows run the same smoke test directly on the pull request, without starting
the Nightly release workflow.

The coordinator installs packages without building them. Every build attempt runs in a fresh non-root
container on a disposable runner. The Nightly uses `blacksmith-32vcpu-ubuntu-2404` for the worker. Pull requests
and standalone smoke runs stay on GitHub's `ubuntu-24.04`. The image contains the launcher and its verified Rust
toolchain. The SDK mirror and staged packages are mounted read only. Each attempt gets its own writable
launcher home and compiler caches, including when the smoke test uses the same SDK twice. The worker can
reach public dependency hosts and has no checkout, GitHub token, release keys or writable host mounts.
The report is a triage aid because package code can influence logs and results in its own build container.
Publication waits for the baseline snapshot attempt and the existing release prerequisites. The advisory
worker's 100-minute timeout includes setup and starts after the signed list is ready.

Only the first attempt saves the baseline. A live comparison requires a baseline with a different SDK
commit from the candidate. While the original artifacts are available (three days), retry the compatibility
job to reuse the snapshot. If the wait expired, retry **Wait for the signed Nightly and SDK** instead
so it checks the list again and starts the comparison when ready. Check the wait logs for verification
errors first. During a role rotation the list can move to a newer epoch before the checkout includes
its signed roles file. A retry of that checkout cannot verify the newer epoch. The comparison stays
skipped until a build with the updated roles can verify the list.

### Trusted reviewers

One list, `.github/trusted-reviewers.txt`, governs two things for the people on it (kacpherek, rdbtCVS and
Online5277 since 2026-10-27, levzzz5154 since 2026-10-28) and for Ludovic, with no repository role: `/nightly` (below) and triage by comment.

```text
/close                    closes an issue as completed; a pull request is closed without merging
/close not planned        closes an issue as not planned
/close duplicate of #123  comments "Duplicate of #123", closes as a duplicate
/reopen
/label bug, good first issue    existing labels only; never creates one
/unlabel bug
/unclaim @login           releases someone else's claim on an issue (anyone can `/claim` and `/unclaim` their own)
```

- **Where.** At the start of a comment on the issue or pull request (`.github/workflows/triage-command.yml`,
  `tools/ci/triage_command.py`), after `🤖 Agent:` when an agent writes it. The workflow answers with one comment,
  `🤖 Triage: <action>, on behalf of @login`, linking the comment that asked; a refusal answers too. Claims are their
  own workflow (`.github/workflows/claim-command.yml`, `tools/ci/claim_command.py`), open to everyone for their own
  claim.
- **Refused.** Any label with `release` in its name (`release-now`, `release-blocker`, `skip-release`) and
  `full-parity`, `run-parity`, and removing `needs-proof` (adding it is fine); anything on Ludovic's own issues and pull requests; a merged pull request; a locked thread; more
  than 60 actions per reviewer in 24 hours (counted from the workflow's own comments).
- **Safety.** Same as `/nightly`: main's copy of the workflow runs, no pull request's code is checked out or run,
  the comment reaches the script as env vars, and the token has `issues` and `pull-requests` write only.
- **`needs-info`.** `/label needs-info` on an issue asks its author for more. A person's comment takes it off
  (bots' don't count); with no answer in 7 days, `.github/workflows/needs-info.yml` (`tools/ci/needs_info.py`)
  closes the issue as not planned. It can be reopened once the details are there.
- **The council stays in charge.** A one-line pull request removing a reviewer's line revokes it as soon as it merges
  (the council reviews the file under CODEOWNERS). A line `paused` stops `/nightly`, the triage commands and the
  reviewers' claim powers for every reviewer; the council's own still work.
- **Accounts, not names.** Each line is `<numeric GitHub ID> <login>`, and every command decides by the comment
  author's ID (`AUTHOR_ID`, from `github.event.comment.user.id`), never by the login: GitHub hands a renamed or deleted
  account's login to whoever claims it next, while an ID is never reused. The council's members are listed the same way in `.github/council.txt` (and the founder is `OWNER_ID` in
  `tools/ci/nightly_set.py`); each holds these owner powers. A line in any other form, a bare login included, grants nothing.
  `python3 tools/ci/resolve_reviewer_ids.py` fills in IDs for new lines; `--check` reports a listed ID whose login
  changed (a rename to look at) or whose account is gone.

### Merge reviewers

A merge reviewer sends other people's pull requests to the merge queue with a comment, inside the folders a line of
`.github/merge-reviewers.txt` names and until the day it names, with no repository role: no push, no labels, no
workflow approval. It is how someone reviews and merges for a month before the Team decides about them.

After approving the current head commit, put `/merge` on the first line of a comment on the pull request.

```text
/merge
```

- **The line.** `<numeric GitHub ID> <login> until <YYYY-MM-DD> </folder/> ...`, folders written from the root:
  `/crates/horizon-world/` is that folder and all below it, `/tools/test_*_parity.py` those files (`*` stays inside
  one name; no `**`). It works through that day (UTC) and then stops by itself. The day can be at most 31 days away: a later
  one grants nothing until it is that close (and fails `tests/test_merge_command.py` in the pull request that writes
  it), so staying a merge reviewer takes a new date every month. Changing the date extends it. Removing the line or
  adding a `paused` line stops new requests once the change reaches main. The council reviews every change to the
  file under `.github/`.
- **Client scope.** CODEOWNERS currently covers zero files inside `crates/horizon-client/`. A crate-wide grant
  includes the mod API, native hooks, networking, LAN, anticheat, agent control and HDR. For gameplay reviews,
  start with `/crates/horizon-world/` and the needed client folders, such as `/crates/horizon-client/src/game/blocks/`,
  `/crates/horizon-client/src/game/mobs/` and `/crates/horizon-client/src/game/items/`.
- **What it takes.** The pull request is open, to main, not a draft, not the reviewer's own and holds no commit of
  theirs, co-written ones included. Every path in the contributed diff and in the diff that GitHub's test merge
  applies to current main must be in the reviewer's folders and clear of CODEOWNERS. Both names of a rename count.
  This also covers edits that apply to a new path because main moved a file after the pull request branched.
  `/merge` refuses if GitHub's test merge is missing or its parents differ from current main and the head being
  reviewed. The reviewer's own approving review is on the head commit. Nobody's
  change request is open, `verify` and every other check of the head passed, and it carries neither `needs-proof`
  nor `release-now` (those stay the Team's, as in a Team member's probation). At most 60 merges per reviewer in 24
  hours, a soft cap counted from the workflow's own answers.
- **What happens.** The workflow answers with one comment, `🤖 Merge: added to the merge queue at <commit>, on behalf
  of @login`, or with the reason it refused. After reading the quota, the workflow checks that main still matches
  the checked-out policy and that the head and test merge are still the ones whose paths it checked. After looking
  up GitHub Actions' `verify` on that exact head, it reads main's tip again and checks the live grants against the
  current UTC date. GitHub pins the approved head when enqueueing. The queue can apply the change on top of
  newer commits and earlier queue entries. The merge group's `verify` uses GitHub's queue entries to identify
  each `/merge` squash commit, then checks the paths that commit actually applies to its parent. The workflow's
  reply identifies the reviewer, PR head and queue entry. The queue check retries while the reply becomes visible.
  If posting the reply fails after retries, the command reports the failure. GitHub's dequeue API targets the
  pull request, so automatic cleanup could remove a maintainer's replacement entry. The required `verify`
  check fails a group containing a delegated entry without its matching receipt. The grant must still be live
  and cover the paths under the policy at the group's base and the commit's parent. A `needs-proof` or
  `release-now` label on a delegated entry at verification time fails the group's `verify`. This includes labels
  added after enqueue. A maintainer's
  own queue entries keep their usual checks. The rules of
  [Merging](#merging) still bind the reviewer: read the whole diff, wait for `parity` on gameplay code, and a "don't
  merge" from anyone holds it. A fork's workflow runs and `run-parity` still take a Team member.
- **Where.** `.github/workflows/merge-command.yml`, `tools/ci/merge_command.py`. Main's copy of the workflow runs,
  on GitHub's own runner; no pull request's code is checked out or run, and the comment reaches the script as env
  vars.
- **Security boundary.** GitHub loads the `merge_group` workflow from the merge-group ref in this repository.
  The verifier script comes from the group's base commit. For the rename race to bypass the workflow step itself,
  a council-approved commit on `main` would have to rename a file covered by the grant directly onto
  `.github/workflows/ci.yml` between enqueue and group build. Horizon accepts this GitHub Actions boundary.
  An organization-level required workflow could move that check outside the group ref.
- **Two tokens.** The workflow's own token reads and answers. A GitHub App's token enqueues the pull request. A pull
  request queued by the workflow's own token gets no `merge_group` run, so `verify` would never start. The App
  token is made only when the comment's author has a live line. Until the app exists, `/merge` answers that it
  isn't switched on. An organisation owner sets it up once: a
  GitHub App with **Contents** and **Pull requests** read and write and no webhook, installed on this repository
  only; then an environment `merge-command`, deployable from `main` only, holding the app's client ID as the
  variable `MERGE_APP_CLIENT_ID` and its private key as the secret `MERGE_APP_PRIVATE_KEY`. Once the workflow
  reaches `main`, set the repository variable `MERGE_APP_BOT_ID` to the app bot's numeric account ID from
  `gh api 'users/<app-slug>%5Bbot%5D' --jq .id`. `/merge` verifies the token's bot account before using it, and
  `verify` uses that ID to identify the app's queue entries. With the ID unset, delegation checks are off and
  other bots keep their usual checks. Let the app's entries leave the queue before removing or replacing the ID.

### Stale pull requests

`.github/workflows/stale-prs.yml` (`tools/ci/stale_prs.py`, daily) closes pull requests left waiting on their author.
An open pull request to main gets the `stale` label and one comment naming the reason when it conflicts with main
and saw no activity from its author for 4 days, or when its head is still the commit a changes-requested review
looked at 7 days later and that reviewer hasn't been asked to look again, or when it is a draft and its author has
done nothing on it for 7 days. A draft is only ever swept for that last reason, however long it has also conflicted
or waited on a review: the longer window replaces the other two for drafts. Any push or person's comment takes
the label off, as does marking a draft ready for review; unchanged 3 days after the notice, it is closed with a
comment (its unfinished checks are cancelled, as `cancel-on-close.yml` would), and reopening it starts again. The merge
queue, other bases and the labels `keep-open`, `pinned`, `proposal`, `tracker` and `release-now` are never touched, nor
is a pull request whose mergeable state GitHub hasn't worked out yet; each one is read again right before it is
labelled or closed. At most 30 actions a run. A dry run by hand: `gh workflow run stale-prs.yml` (its `dry_run` box is
ticked by default), or locally `python3 tools/ci/stale_prs.py`, which only reads. Before the first scheduled run,
`python3 tools/ci/stale_prs.py create --apply` creates the labels.

### Trusted reviewers pick the Nightly's pull requests

The Nightly is where contributors test pull requests before the gate. The trusted reviewers listed in
`.github/trusted-reviewers.txt` (kacpherek, rdbtCVS and Online5277 since 2026-10-27, levzzz5154 since 2026-10-28) and the council pick them with a
comment on any issue or pull request (`.github/workflows/nightly-command.yml`, `tools/ci/nightly_set.py`):

```text
/nightly 2640 2642     the set becomes these pull requests, merged onto main in this order; builds now
/nightly add 2650      adds one, or takes its newest head again; builds now
/nightly remove 2640   drops one; builds now
/nightly clear         empties the set: back to main alone; builds now
/nightly status        what the set holds
/nightly dry-run 2640  builds main + these and signs with a throwaway key; publishes nothing, the set stays
                       (in a fork: here a Nightly is main's own commit, so it is refused)
```

- **The answer.** The workflow answers in the thread with one comment starting `🤖 Nightly:`: the set, the build's
  run, and later the published Nightly (or why it failed).
- **The set** is `set.json` on the `nightly-state` branch: who asked, when, and each pull request at the head it had
  then. A head is taken again only when someone asks again, never silently in between. The
  scheduled run builds every pull request at that head and drops the merged, closed and refused ones; the notes say so.
  `builds.jsonl` there records each build's set (for `nightly_stats.py`).
- **Assembly.** `pick` (main's code) fetches each head and merges them onto main with `git merge-tree
  --write-tree`: git objects only, no working tree, so no file, hook or filter of theirs reaches the runner. The
  result is pushed as `nightly/build-<date>-<n>` and `build` compiles that, without secrets, as for a release.
  Equal inputs give the same commit, so an unchanged set and main publish nothing new. On a conflict the build
  stops and answers which two pull requests conflict and where; a reviewer can then open an integration pull
  request from their fork that combines them, and pick that one instead.
- **Old builds.** The scheduled run deletes the `nightly/build-*` branches older than 7 days (Ludovic,
  2026-10-27), and lists each in its summary. It never deletes the newest build, a build a published `nightly` or
  `nightly-<date>` release points to, or any other branch (`nightly.py prune-builds`).
- **Refused.** A pull request that changes a path CODEOWNERS gives to the council (`.github/`, `tools/ci/`, the
  signing and update code, `launcher/src/backend.rs`, `launcher/links.json`…), in any upper or lower case, more than 30 in a set, and more than
  12 builds a day (the scheduled one always runs; 6 until 2026-10-28).
- **No repository role.** Reviewers need no permission on the repository: the list file and the workflow are the
  whole of it.
- **The council stays in charge.**
  - A council member's `/nightly clear` or `/nightly remove` always applies. Past the day's 12 builds it saves the
    set and starts no build. A pull request the council removed can only come back when a council member adds it.
  - A one-line pull request removing a login from `.github/trusted-reviewers.txt` revokes it as soon as it merges
    (the council reviews the file under CODEOWNERS).
  - A line `paused` in that file stops every reviewer's `/nightly` (and triage commands); the council's still work.
  - Main and the gate don't change, but a pick reaches every player with the next Nightly.

- **Jobs.** `pick` assembles the commit and writes the notes: what reached main since the previous Nightly (New and
  Fixed, as a release's notes), then each picked pull request with its title, author and who picked it, the known
  issues and the thanks. `build` is
  `game-build.yml`, the same builds and smoke test as a release, with the version `nightly-<date>` and
  `HORIZON_NIGHTLY="<date> <short sha>"` built in, macOS signed ad hoc. `sign` signs SHA256SUMS for the channel
  (the message says `horizon release nightly`, so a nightly's signature never passes for a release's). `publish`
  checks the signature, the smoke test and that no `release-blocker` is open (as a release; a dry run only warns, so
  `/nightly dry-run <pr>` still tries a blocker's fix), renames the
  previous `nightly` pre-release to `nightly-<its date>`, publishes the new one as the `nightly` pre-release (never
  GitHub's latest), and deletes the `nightly-<date>` pre-releases and tags older than 7 days, nothing else.
- **The signing key never meets the pull requests' code.** Every workflow file and script runs from main's copy (a
  schedule and `issue_comment` run the default branch; `uses: ./…` takes the caller's commit), never a merge
  request's `.github/`, and a pull request that changes `.github/` or `tools/ci/` is refused. `build` compiles the
  merge with a read-only token that isn't kept in the checkout and no signing key or Developer ID. Its `exporters` and
  `smoke` jobs alone get the vanilla data's two secrets, by hosted parity's rules, and only when the build is main's
  commit or an off-main dry run's (below). `sign` is the only job with the key, and checks out only main's `tools/ci/sign_release.sh`, which
  hashes the archives with the runner's `sha256sum` and signs with its OpenSSL: it never runs what `build` made.
  `publish` runs main's `horizon-release-sign`, never the archives.
- **Where it builds.** `release.yml` starts `nightly-build.yml`, which calls `game-build.yml` with `trusted: false`
  and `developer_id: false`, so releases build as Nightlies do. The [builders](#builds) use disposable runners, and
  no job saves the Rust cache.
- **Players.** Every launcher and `horizon-server update` install the `nightly` pre-release
  ([Nightly only](#nightly-only)). It is never GitHub's latest: the last `vX.Y.Z` stays that, for launchers,
  servers and `install.sh` from before the switch.

```sh
gh workflow run "nightly build"                  # now; skips when the pick is the commit already published
gh workflow run "nightly build" -f force=true    # build and publish anyway
gh workflow run "nightly build" -f dry_run=true  # build and sign with a throwaway key, publish nothing
```

A dry run can build a commit that is not on main yet, so a fix is tried before it merges. Push the commit to a
branch under `dry-run/` (the one prefix reserved for this; pushing there is someone with push rights saying "this
commit may be dry-run built"), dispatch from main with the full SHA, and delete the branch afterwards:

```sh
git push origin <sha>:refs/heads/dry-run/<name>
gh workflow run "nightly build" --ref main -f dry_run=true -f off_main=true -f base=<full sha>
git push origin --delete dry-run/<name>          # once the run is over
```

`pick` takes such a base only in a dry run with `off_main` set, and only when a `dry-run/*` branch, fetched fresh,
holds it. Any other branch doesn't count (some hold outside code nobody reviewed: fork snapshots, Dependabot's
bumps), nor does a pull request's `refs/pull/*` head: GitHub hands out a fork's commits by SHA here too, so having
the commit proves nothing. `off_main` with a base on main stops too, so the run's name (`(off main)`) and summary
never say it wrongly. Such a run gets no signing key (those reach `sign` jobs on a real run only), and nothing
publishes. It does get the vanilla data for its `exporters` and `smoke` jobs, as main's commit does: a dry-run/*
branch is pushed only by people with push rights, who can read those secrets anyway. Every dry run's own `nightly/dry-run-<run id>-<attempt>` branch is deleted when it ends,
failed or cancelled too (`dry-run-cleanup`, by that exact name).

What it proves: the candidate's build, smoke test and SDK indexing. It still runs main's `nightly-build.yml`, the
reusable workflows and `nightly.py pick`, so a fix to those can't be proven this way.

An off-main dry run builds with `trusted: false` on the same runners as a Nightly, and never saves
the Rust cache.

## Nightly audit

`.github/workflows/nightly.yml` runs every harness from scratch (`tools/parity.py --all`) on main, on a registered
self-hosted `horizon-game` runner, after preparing the resources again if the preparer or its exporters changed. The
Mac mini route left in 2026-12, so it has no schedule now and runs only by hand where such a runner exists. Hosted
parity's runs of main ([ci-runners.md](ci-runners.md#hosted-parity))
run every harness hosted runners can run, but file no `parity-regression` issues.
`tools/ci/parity_issues.py` then compares the results with the previous audit
(`.local/parity-runner/audit.json` in the runner's checkout):

- a harness that fails now and passed last night, or is in its first audit, gets an issue labelled
  `parity-regression`, titled `Parity regression: <harness>`, with the commit, the run and the end of its log (one
  issue per harness: an open one gets a comment instead);
- a harness with an open issue that passes again gets its issue closed.

The bugs session picks the issues up. The audit's logs are the run's `nightly-parity-logs` artifact; harnesses
listed `linux_only` are skipped there (see above). By hand: `gh workflow run "nightly audit"` (add
`-f dry_run=true` to leave issues alone).

## Disk

Releases ship often, so nothing they leave behind may grow without bound.

- **Artifacts:** every upload keeps 3 days (nightly parity logs 7); a release's assets live on the release itself.
- **Mac runners:** `tools/ci/runner-gc.sh` runs every 30 minutes from launchd (`StartInterval` 1800) on the Mac mini, as a copy taken from main
  (`~/.actions-runners/runner-gc.sh`, plist `dev.horizon.runner-gc`), never from a pull request's checkout. It skips a
  runner in a job, removes a checkout's cargo build folders past 25 GB (`MAX_TARGET_GB`, set from parity-main's
  measured 18.9 GB prebuild folder in runs 49132486978 and 49104579449 on 2026-12-13) and harness work folders
  under `.local/` untouched for 3 days (`STALE_DAYS`), and keeps the 2 newest shared preparations (`KEEP_PREPARED`)
  while no runner works. It also stops harness JVMs (vanilla servers, oracles) left orphaned for 3 hours
  (`ORPHAN_HOURS`): parent gone, command line under a runner's checkout or a worktree's `.local/`. `tools/parity.py`
  stops its own harnesses on SIGTERM and SIGHUP (a cancelled job), so these come only from a SIGKILL or a harness run
  by hand. Runner builds go through the machine's sccache (`tools/ci/runner-env.sh`), so what it removes
  comes back from the cache. It also runs `tools/ci/git-slim.sh` on each idle runner's checkout (the nightly runner's
  too): actions/checkout switches git's gc off in a persistent checkout and fetches into it at every job, so packs
  pile up (1051 of them, 111 GB, in one desktop checkout on 2026-11-09). git-slim removes the leftovers of cut-short
  fetches, collects a `.git` over 5 GB (`MAX_GIT_MB`) with `git gc --prune=now` and folds more than 40 packs
  (`MAX_PACKS`) into few. Update the copies after changing the scripts (git-slim.sh goes beside runner-gc.sh):
  `ssh macmini 'cd ~/.actions-runners && for f in runner-gc.sh git-slim.sh; do curl -fsSL https://raw.githubusercontent.com/horizon-rust/horizon/main/tools/ci/$f -o $f; done'`.

Guest-stack release note (arismoko/horizon#3232): game and server executables reserve 136 MiB
(144 MiB on macOS) for their main stack through MSVC `/STACK` or Apple `-stack_size` linker arguments;
Linux raises RLIMIT_STACK and re-execs before initialization. Rosetta 2 ignores `-stack_size`, so an
Intel macOS program there runs its `main` on a stack its main thread allocates (`run_main`).
