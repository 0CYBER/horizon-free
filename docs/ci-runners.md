# CI runners

GitHub runs Horizon's checks and holds its pull requests. GitLab keeps the issue and merge-request history from the days Horizon was hosted there.

GitHub gives the organisation 20 hosted jobs at a time, shared by every pull request, every push to main and the
bots. On 2026-11-03 that pool had 283–351 jobs waiting (median wait 43–55 minutes) for jobs that work 1–18
minutes, and the bots' two small runners had 327–371 waiting. Since then (the maintainer's decision: "use everything
we have to the max") every job that can runs on our own machines, and GitHub's pool keeps only what can't move.

| Runner | Machine | Labels | Takes |
| --- | --- | --- | --- |
| `vps-checks-1`, `vps-checks-2` | the CI VPS (14 vCPU, 62 GB, no GPU), isolated user `gha` | `horizon-checks` | `mod-registry`, `telemetry-server`, `pack load bench`; `checks`' `verify` only with `SELF_HOSTED_CI=all` |
| `vps-light-1`…`-8` | the CI VPS | `horizon-light` | The bots, as playhorizon's light runners below |
| `playhorizon-light-1`…`-12` | playhorizon (partner's server, 8 vCPU) | `horizon-light`, `playhorizon-light` | The bots that run main's own scripts: `pr labels`, `overlap note`, `cancel-on-close`, `claim command`, `triage command`, `mojang republish`, `nightly build`'s `answer`, and `checks`' `parity-scope` |
| `playhorizon-ci-1`, `playhorizon-ci-2` | playhorizon | `playhorizon-ci` | Nothing routed since 2026-11-03 (they took `checks` of this repository's own pull requests with the old `SELF_HOSTED_CI=all`) |
| `playhorizon-horizon` | playhorizon, when registered | `horizon-game` | Pull-request parity ([release-flow.md](release-flow.md#the-parity-job)): automatic only with `SELF_HOSTED_PARITY=true`, otherwise only a `run-parity`/`frame-identity` label queues it; no current repository runner advertises this label |
| `z2-parity-main` | z2-mini Linux, dedicated service user | `horizon-parity-main` | `parity-main` every night and on trusted manual dispatches on `main` |
| Signing Mac | Mac mini, retired in December 2026 | `horizon-game`, `macOS` (audit) | The manual nightly audit waits for a matching runner. The game and SDK use `blacksmith-12vcpu-macos-15`. |

The parity service has a private, read-only copy of the imported Minecraft data. Its systemd unit hides all user homes,
has no access to SSH, Bitwarden or agent-vault files, denies private and tailnet network ranges, and runs a root-owned
job-start hook. The hook accepts only this repository's `main` ref and trusted push, schedule or manual-dispatch events,
so a workflow edited on a fork cannot use the data runner. It never publishes the data or a workspace artifact
containing it. playhorizon's runners are installed by `tools/ci/checks-runners.sh`. Every persistent checkout
(playhorizon's and the z2 service's) is kept small by [`tools/ci/git-slim.sh`](../tools/ci/git-slim.sh) before a job or
while the runner is idle.

Blacksmith's runners (outside GitHub's 20-job pool) took over from GitHub's on 2026-11-17 for jobs that hold no
secret and neither publish nor release: `checks`' `verify` ([below](#verify-on-blacksmith)), `perf-wasm`, `launcher`'s
`test` (Windows ARM64 on GitHub's),
`cargo-horizon-mod`'s `plan`, `wasm std hosts`, `needs-info`, `stale pull requests`, `l10n (changed paths)`, and the bots whenever `SELF_HOSTED_CI=off` sends them away from ours.
One exception holds secrets there: [hosted parity](#hosted-parity), started by hand, whose fetch step reads the
maintainers' vanilla data. `recordings` ([tuned-build.md](tuned-build.md#in-the-nightlies)) has that step too. It passes the
prepared resources on to its Windows job sealed for a key pair made before the checkout, so no step has a secret of the data
once code of the commit has run in its job, on main or on a `dry-run/recordings-*` branch.

## What stays on GitHub, and why

- **Every job that holds a secret, or whose token can push, tag, publish or start workflows** (`contents: write`,
  `actions: write`): `release`'s and `launcher`'s `decide` (they choose the commit a release builds and start the
  build), `nightly build`'s `pick`, `sign` and `publish`, `launcher`'s `sign` and `publish`, `nightly command` (it
  writes the set of pull requests the Nightly holds), `native hook stamp` (it pushes a branch). playhorizon is a
  partner's server that the partner can reach, and a checks runner keeps what a fork's job left behind: neither may
  decide or sign what players download. `tests/test_ci_runners.py` pins it.
  Not on GitHub's own runners, as the one exception: [hosted parity](#hosted-parity)'s fetch step, on Blacksmith's,
  holds the vanilla data's two secrets. It decides, signs and publishes nothing, and its token only reads.
- **Release builds**: Linux on Blacksmith's `blacksmith-16vcpu-ubuntu-2204`, except Alpine on
  `blacksmith-8vcpu-ubuntu-2204` (GitHub's Ubuntu 22.04 image, glibc
  2.35 baseline; players' binaries must link against its older glibc, and our Linux machines have newer ones;
  Blacksmith lists the 22.04 image as deprecated with no removal date, and a retired pool would leave jobs queued
  and hold later Nightlies, so the way back is changing the five labels in game-build.yml and prebuilt-game-build.yml
  back to `ubuntu-22.04`, together with the runner pins and allowlists in tests/test_nightly.py that require the
  Blacksmith label, then cancelling any Nightly already queued on the retired pool and starting a new one from the
  corrected revision: a queued run keeps its old workflow revision, and the train starts no new build while one
  waits), Windows x64 (game, Polytone and both GNU SDKs) on `blacksmith-16vcpu-windows-2025` and
  both Mac architectures on `blacksmith-12vcpu-macos-15`. Windows ARM64 stays on GitHub's `windows-11-vs2026-arm`.
  The Intel SDK runs x86-64 rustc under Rosetta and checks its host before compiling. The Intel game uses the
  ARM compiler with an x86-64 target. Both start their Intel binaries under Rosetta.
  The Intel SDK uses the pinned ARM64 toolchain only for `horizon-stage`, the source generator it reuses for the API export.
  The secret-holding `exporters` and `smoke` jobs stay on GitHub's `ubuntu-24.04` for the vanilla data's two
  secrets, by [hosted parity](#hosted-parity)'s rules ([the game build's data](#the-game-builds-data)); `smoke` still
  executes the Blacksmith-built Linux archive against the private resources, so Blacksmith is trusted for the
  archive's contents, not only for producing the release bytes.

- **SDK index**: Alongside the platform builds, `prebuilt-game-build.yml` generates the API archive and builds
  the comparison tool and wire layouts on `blacksmith-8vcpu-ubuntu-2404`. After the builds, `sdk-publish.yml` compares the layouts
  and checks the archives on `blacksmith-16vcpu-ubuntu-2404`. Both jobs have read-only tokens, no signing
  credentials and no shared build cache. They produce the SDK release candidate, so they are trusted for the contents just as
  the platform builders are. Signing, verification and publication stay on GitHub's runners.

- **Native Clippy**: `checks` lints `horizon-client --no-default-features`, `horizon-threads`, `horizon-perf-format`,
  `horizon-perf-share` and `horizon-server` on Blacksmith's `blacksmith-8vcpu-windows-2025` and
  `blacksmith-6vcpu-macos-15`, with all targets and warnings denied.
  These two jobs run beside Linux `verify-lint`, skip documentation-only pull requests and run no tests or
  release builds. A pull request gets the macOS one only when it changes a Rust file that names a platform, a module only macOS builds, or what every
  crate is built with (`needs_macos_lint` in `tools/ci/rust_changes.py`). Their result feeds the required `verify` aggregate: a failure or cancellation blocks it, while a
  skipped job passes. Main and manual runs also lint. Only main pushes can publish the native Clippy and Android
  caches that pull requests read. Each platform's first successful build of the UTC day can save its cache, even
  on days without a merge during the old 04 UTC window. A small daily marker limits repeated saves (#30207).
  Windows Clippy and the Android check include workspace
  products and the corresponding source dates in the same archive. The dates follow the same object and
  checkout conversion checks as the Linux disks.
  Above 3 GiB of target output the writer removes workspace products after checking and keeps the dependencies.
  The Android image can preinstall the version in `tools/ci/rust-version` with the Android ARM64 target. The runners are disposable, so untrusted builds stay away from the
  Mac mini's game files and signing setup; their tokens are read-only.
  The merge queue skips them; each queued pull request was already linted.
  Windows moved off GitHub's `windows-latest` on 2026-12-23 (#27155): it finished last in most pull request runs.
  Blacksmith's Windows runners are in public beta; going back means changing that matrix entry and the one
  `test_native_lint_coverage_and_host_isolation` expects (`tests/test_ci_runners.py`).

## verify on Blacksmith

`checks`' `verify` runs on Blacksmith's runners (blacksmith.sh sponsors our minutes) for every pull request, forks'
included, the whole merge queue and main's pushes: ~100 runs an hour on 2026-11-03, more than the CI VPS's two checks
runners could take. They are GitHub's image on faster machines, outside GitHub's 20-job pool, so `verify` is one job
per part, side by side, each on a size that fits it:

| Job | Runner | Merge queue |
| --- | --- | --- |
| `verify (which parts run)` (`verify-scope`): `tools/ci/rust_changes.py`'s answers for the launcher and Rust parts, so a change that doesn't reach a part never starts its runner | 2 vCPU | yes |
| `verify (tree and Python tests)` (`verify-tree`) | 8 vCPU: the Python tests run one module per process (`tools/ci/unittest_parallel.py`) | yes |
| `verify (format and lint)` (`verify-lint`), when `verify-scope` finds a Rust change (always on main's pushes) | 8 vCPU: clippy kept 16% of 16 busy | yes, without Clippy's own lints; `QUEUE_LINT=off` leaves it out |
| `verify (server build lint)` (`verify-server`), when `verify-scope` finds a Rust change | 4 vCPU: its clippy keeps about two cores busy | no |
| `verify (staged native mod SDK)` (`verify-sdk`) runs `python3 tools/prebuilt_game.py check-staged` for crate sources, manifests, generator inputs and toolchain changes. It checks both staged client libraries with the SDK's warning policy. | 16 vCPU | yes, same selection |
| `verify (launcher)` (`verify-launcher`), when `verify-scope` (`rust_changes.py --launcher`) says the change reaches it | 4 vCPU: it kept 29% of 8 busy | yes, its tests |
| `verify (launcher Windows x64)` (`verify-launcher-windows`), selected alongside the Linux launcher job. Runs the locked test suite in a scratch home with the test profile and no debug info or shared cache. | Blacksmith's `blacksmith-16vcpu-windows-2025` | no |
| `verify (Rust tests)` (`verify-test`), when `verify-scope` finds a Rust change | 16 vCPU: a cold build folder compiles the workspace | yes |
| `verify (mod API)` (`verify-mod-api`), when `verify-scope` says the change can reach the mod API: the comparison and the surface report run on pull requests only; elsewhere it builds the generator to warm its disk | 4 vCPU: the comparison uses one core; the compiles and the generator (about 10 s) use them all | yes |
| `verify (native and wasm mods)` (`verify-extension-pair`), runs a wasm mod beside a native one (`tools/ci/extension_pair.sh`) on main's pushes and try runs. Pull requests use the separate `extension_pair` selector in `rust_changes.py` for the mod crates, `cargo horizon-mod`, guest stack, selected core files and build inputs. A client hook can select `mod_api` alone. | 8 vCPU | no |
| `verify (Windows Wasm cache)` (`verify-windows-wasm-cache`), also runs chunk-store tests; on pull requests changing `crates/horizon-mod-wasm/`, `crates/horizon-chunk-store/`, workspace Cargo configuration, the Rust toolchain pin, the workflow, or the selector | Blacksmith's `blacksmith-8vcpu-windows-2025`, x64 MSVC | no |
| `verify (Linux ARM64 check)` (`verify-linux-arm64`), when `verify-scope` finds a Rust change: a cross `cargo check` for `aarch64-unknown-linux-gnu` of the engine crates (SIMD, core, threads, world, chunk store), with the C cross compiler mimalloc needs | 4 vCPU, x64 cross-checking | no |
| `verify (Android ARM64 check)` (`verify-android`): a cross `cargo check` for `aarch64-linux-android` of `horizon-threads`, `horizon-system`, `horizon-client-input`, `horizon-client-render` and `horizon-client`, with the Android NDK and default features disabled. Runs on try runs and pull requests touching those crates, the shared client library, workspace build configuration or vendored dependencies. Main runs the same check in the separate `Android ARM64` workflow, outside the desktop release gate | GitHub's `ubuntu-24.04`, x64 cross-checking | no |

**When the lint part blocks the merge queue.** CI installs the newest stable Rust. A new release's Clippy lints can't
fail the queue (it runs `clippy -D warnings -A clippy::all`), but a new warning of rustc itself can, for code nobody
touched. Then set the repository variable `QUEUE_LINT` to `off` (`gh variable set QUEUE_LINT --body off`): new
queue runs leave the part out and `verify` accepts that. A run that has already started doesn't change, so queue its
entry again. Pull requests and main still lint. Delete the variable once main is fixed (`gh variable delete QUEUE_LINT`).

Only `verify` is required, and it waits for all the parts. A queue entry starts the Rust test steps
alongside scope on the same class of runner as a PR. Exactly one of the two test jobs runs when Rust
is required. The verdict checks both results. PR verdicts use `ubuntu-slim` for the short shell step
(set `VERIFY_BLACKSMITH=true` to use the previous pool). Queue entries retain the full runner and
delegated merge checks. `SELF_HOSTED_CI=all` sends the Linux parts to our checks
runners. The Windows part runs the `horizon-mod-wasm` `module_cache` tests and the `horizon-chunk-store` tests on a
fresh Blacksmith runner; main's pushes save the Rust cache pull requests read, once a day as above. The chunk-store step runs its non-ignored tests, the `power_cut_windows` checker
tests included, with `CARGO_PROFILE_TEST_OPT_LEVEL=2` so the crash and fault campaigns fit the job's budget. `verify`
accepts a skipped part when `verify-scope` answers exactly `false`
or the event excludes that part. A failed or cancelled `verify-scope` fails `verify`. The pooled Linux build parts end with a
`load probe:` line (`tools/ci/load_probe.sh`: cores, load, CPU and memory use, seconds) for choosing runner sizes; its
`peak` is the job's cgroup peak, file cache included, so it reads higher than the memory the processes held.

The sizes came from those lines and the step times of 39 pull requests' runs on 2026-11-20. A size halved halves a
minute's price (Blacksmith bills by vCPU, 2 vCPU and 8 GB at a time; 4 vCPU has 16 GB, 8 vCPU 32 GB), and only the
compiles in a part, and the mod API generator, slow down on fewer cores. The sticky disks' keys don't name the size, so a resized part keeps its
build folder.

Each Linux Rust job keeps its Cargo build folder between runs on a Blacksmith sticky disk, as the VPS keeps its own
(`tools/ci/build_folder.sh`): one disk per job, so jobs that ran side by side don't replace each other's build. A
checkout dates every file now; the script gives each file whose Git object is the one the disk's last job saw that
job's date back (`tools/ci/source_mtimes.py`), so Cargo rebuilds only what changed, and empties a disk past 50 GB
(`MAX_TARGET_GB`). The Rust test job instead trims superseded hashed products above 40 GiB after a successful
workspace run on a writer, using Cargo's artifact list. Read-only runs benefit from that same disk. Its emergency
reset is at 70 GiB or over 50 GiB with less than 18 GiB free. For a prebuilt Ubuntu runner image, install
`libasound2-dev libudev-dev mold` before taking the image. The setup step checks package status and falls back
to the bounded apt update and install if any are missing. A failed or cancelled job leaves its disk as it found it. The jobs build with
incremental compilation on, except `verify-test` (`BUILD_INCREMENTAL=0`): its builds are mostly several merges
behind the disk, where writing the incremental state cost more than reusing it saved (#27157). Testboxes mount its
disk and build the same way. Only main's pushes and the merge queue
ask to save the disks (`SAVE_BUILD_DISK` in `ci.yml`); pull requests and [try runs](#try-runs) say `commit: false`,
build on main's latest and discard what they add. In the queue, `verify (launcher)` does the same, and
`verify (format and lint)` saves a disk only queue runs mount (`-verify-lint-queue-own`). The organisation's branch-protected caches setting also refuses,
on Blacksmith's side, a pull request's save ("... not a trusted trigger" in its logs) and that of a run on any other
branch than main ("... is not the default branch"), the merge queue's excepted: its save is accepted (run
44622983852). So a pull request's disks are warm only once main has pushed since the job's disk was created, and a
fork's copy of the workflow cannot write this repository's disks. Forks' pull requests mount main's disks as well:
until 2026-11-17 they had a set of their own that nothing could save, so each built the whole workspace (7-10 minutes
per Rust part, against ~2 for a branch here).
`verify (mod API)` also keeps two results by commit, on main's pushes and in the merge queue: the generated mod API's
snapshot (`mod-points-snapshots`, the newest 30, a name kept from the job's earlier name) and the compiled wire layouts
(`wire-layouts`). A pull request whose `HEAD^1` has them compares with them instead of building the base
(`tools/check_mod_api_unchanged.py --snapshots`, `tools/ci/surface_report.py`). The disk alone lost most of them, as runs
that save it side by side replace each other's, so each run also uploads its commit's two as the artifact
`mod-api-base-<commit>` (7 days), which a pull request fetches (`tools/ci/mod_api_baseline.py`). Any pull request can
upload an artifact of that name, so one is taken only from a run of `ci.yml` on that very commit for a push to main or a
`merge_group` event: code of the commit itself. They are keyed by commit rather than by the content of the generator's
inputs because the generator reads the sources of every `horizon-*` crate, and 212 of 250 merges (2026-12-23) changed
something under `crates/`. A commit merged past the queue whose push run GitHub cancelled has no results: the pull
request builds the base.

## Try runs

The way to compile and test a branch of this repository without a pull request, and without building on your own PC:
push the branch, then start `checks` on it. Only who can push here (the organisation's owners, and their agents) can
start one; a fork can't. Prefer it to a local build.

```sh
git push origin HEAD:try/<name>                               # any branch here works; try/ starts nothing by itself
gh workflow run checks --ref try/<name>                       # verify's parts, including Windows x64 launcher tests
gh workflow run checks --ref try/<name> -f windows=true       # also the Windows x64 game and release-profile launcher tests
gh run list --workflow checks --branch try/<name> --limit 1   # its id; then gh run watch <id>
gh run download <id> -n horizon-windows-x64                   # the Windows game, for 3 days
git push origin --delete try/<name>                           # when done
```

- **Linux**: verify's parts on Blacksmith, as for a push to main: the whole workspace's tests, clippy, the server build,
  the launcher, the Python tests and the whole history's tree check. Not the mod API comparison (pull requests only).
  They mount main's disks and never save them, so a branch near main takes about as long as a pull request: 7 minutes
  on 2026-11-19, the tree check of the whole history the slowest part. The Windows job took 85 on 2026-12-23: 46 for the
  game, 5 for the folder, 8 for the Wasm cache tests, 24 for the launcher's; another run had not finished at 90. Its
  limit is 150 minutes.
- **Windows x64** (`-f windows=true`, `windows-x64`, on GitHub's `windows-latest`): the game built as
  `game-build.yml` builds it, uploaded as the artifact `horizon-windows-x64` (kept 3 days): `horizon-client.exe`,
  `horizon-ctl.exe`, `horizon-prepare.exe`, `horizon-server.exe`, `horizon-wasm-std.wasm` and DXC. No exporters (they
  are compiled from Minecraft's jars in the Nightly's Linux job), so point it at resources an installed Horizon already prepared
  (`--resources`). Then the Wasm cache and launcher tests run. It builds from scratch, with no Rust cache read or
  saved. The repository is public: anyone signed in to GitHub can download the artifact for its 3 days, so a try run
  is no private channel.
- `-f arm64=true` adds the Windows ARM64 job (about 90 minutes) and `-f jfr=true` the JFR analysis on the Linux game
  runner; every hand-started run ran both before the inputs existed.
- No job of a try run holds a secret; verify's parts and the Windows x64 job save no disk or cache
  (`tests/test_ci_runners.py`). Runs of one commit share a concurrency group: a second waits for the first.
- A try run reports `verify` on the branch's commit, as a pull request's run of that commit does. It is no proof for
  a pull request: it skips the mod API comparison, and the merge queue still needs its own green `verify` on the
  queue's commit, which a try run cannot give.
- The run uses the branch's own copy of `ci.yml`: a branch from before 2026-11-19 has no inputs and always starts the
  ARM64 and JFR jobs. Rebase it on main first.

## Testbox

`testbox.yml` gives a maintainer a Blacksmith runner for building, linting and testing local changes before pushing:
`blacksmith testbox warmup testbox.yml --ref testbox/<name> --idle-timeout 5`. The CLI syncs unpushed code to the
runner and runs commands there over SSH, so the job runs code nobody reviewed. It therefore runs only on `testbox/*`
branches and fails on any other ref: on main or a tag it could write Actions cache entries that release builds
restore, and on a branch another workflow builds (`launcher-*`) entries that a build holding a secret restores.
Cargo's settings (the build folder, mold, no incremental compilation, `HORIZON_NO_AUDIO`, `HORIZON_TELEMETRY_URL=off`)
are in the runner's `~/.cargo/config.toml`, so they reach only processes Cargo starts. The build folder is verify-test's
sticky disk (`-verify-test-own`), mounted without saving: a session starts from what main's pushes and the merge queue
last built, and nothing it builds reaches that disk or the next session (`commit: false` is the action's request at
the job's end; a session with sudo could ask otherwise, as a [try run](#try-runs) of unreviewed code already could). The settings match verify-test's (runner
size, checkout path, toolchain, rustflags, no incremental compilation), so `cargo test --locked --workspace --lib --bins
--tests` rebuilds only the workspace crates the session's tree changed and those above them (plus
`horizon-mod-host`, which embeds the commit, and horizon-client's unit tests, which verify-test builds with
`HORIZON_SKIP_DAILY_TESTS=1`: see [the daily tests](#the-daily-tests)). The CLI copies changed files with their laptop dates, so a `cargo` wrapper
in `~/.local/bin` first dates files that differ from `HEAD` and predate the session now: an edit made before main's
last build would otherwise look already built. The sync also dates now every file that differs from the dispatched
`testbox/*` ref, changed or not, so before the session's first build the same wrapper gives main's dates back to what
matches main's disk, judged by content, uncommitted files included (`source_mtimes.py --worktree`).

The session also mounts `verify-lint`'s disk (`-verify-lint-own`, never saved), and the wrapper points `cargo clippy` at
it, with the settings that job builds with. The two disks share one checkout, so a file gets main's date back only when
both saw that content, at the newer of their two dates. A build script that declares no `rerun-if-changed` needs the
exact date and would rebuild, so give each one that line. A clippy disk without its record of dates is emptied. Clippy also checks all workspace crates again when its arguments
differ, so `verify-lint` and `pr_ready.py` run the same command.

For `test`, `check`, `clippy` and `--example` builds without `--no-default-features`, the wrapper turns on Cargo's
workspace feature unification: without it a `-p` selection resolves other features for
shared dependencies and rebuilds those (`-p horizon-command --tests`: 63 crates, 49 s, against 5 and 10 s,
2026-12-29). The launcher builds in a folder of its own, so `pr_ready.py` runs its checks beside the workspace's. After the checkout the job refreshes Git's index, because the CLI's sync (`git reset --hard`) would
otherwise rewrite, and so date now, every file whose restored date the index did not know.

A session ends after its idle timeout or at the job's 120-minute limit, whichever comes first. The idle timeout
(`--idle-timeout`) counts minutes with neither a `testbox run` nor an open SSH connection to the runner: a command
still running, a copy over SSH or a forgotten interactive session keeps the session alive, and billed, until the limit.
`testbox.yml` caps it at 10 minutes, whatever the command asked for: a session left idle for longer costs more than
warming up a new one, which starts from main's build again.
A job left in the background (`nohup`) does not count as activity: keep its `testbox run` open.
Billing stops with the session, so the limit costs nothing in normal use and only caps a session that keeps running.
It is 120 rather than 60 because a release build starts cold (verify-test's disk holds only the test build): a cold
release build of the game, the server and the bots took 9 minutes on 2026-11-22, and comparing a branch with its base
builds twice.

## Hosted parity

`.github/workflows/parity-hosted.yml` runs vanilla harnesses on Blacksmith's 16-vCPU runners, outside the Mac mini.
A push to main starts it for every harness hosted runners can run, that commit alone (not merged with a newer
main), at most every 3 hours, and a maintainer can start it by hand. A full run of main is what a Nightly and an SDK
wait for ([below](#the-nightlys-gate)); any other run is advisory. No required check waits for it, and its jobs are named `hosted parity …` so nobody mistakes them for the Mac's `parity / parity`. The job to read is
`hosted parity verdict`: it fails when a shard failed, when the plan failed, and when the run had no access to
the data ("hosted parity did not run: no access to the data"). It passes only when every shard passed, or when the
plan had nothing to run.

- **Main's runs, one at a time.** Pushes to main share one concurrency group that never cancels a run in progress.
  Of the runs waiting, GitHub keeps only the newest. A hand-started run has a group of its own. There is no
  schedule: a scheduled event carries no repository object, which the cache gate and the trusted commit read.
- **Spacing.** A push runs in full only when main's last full push run started at least 3 hours ago, about 8 a day.
  Otherwise its first job, `hosted parity spacing`, ends it: `hosted parity verdict` passes with one line saying
  when the last full run started and after when the next push runs in full, and leaves no verdict. A full push run
  uploads a `parity-hosted-full-start` artifact (kept a day). The spacing job reads the newest one whose run the
  runs API names as this workflow file's, a push or hand start on main of this repository (another workflow's marker holds
  nothing back), with `actions: read`, the only permission any job has beyond `contents: read`; it checks nothing
  out, restores nothing and holds no secret. What it cannot read skips the run. A hand start (`-f full=true`, as the
  Nightly cut uses) is never spaced. When no push follows, `parity-catch-up.yml` asks every hour for a full run of
  main's head if it has none, running, waiting or finished; that one is spaced as a push is. It also starts the checks
  again at the newest commit with a full run, going on or green, when a later merge cancelled them while they waited:
  a Nightly needs both on one commit. Such a rerun has a concurrency group of its own.
- **A failure in a full run** is judged as parity-main judges it: `tools/parity_main.py verdict` runs the shard's failed
  harnesses once more at the same commit, on the same runner, and the shard passes only when they all pass then. Each
  harness that needed it is named in the verdict, and again wherever a Nightly takes the commit. Runs by name or by
  `base` have no rerun.
- **The verdict.** `hosted parity verdict` ends with the tested commit, the harnesses planned, passed and failed
  (by name), those that passed only when run again or on a retry, did not finish, or were left out (with why, as one escaped line), and
  the known failing ones that failed again, passed in every harness or shard they cover (those can come off
  the differences registry once parity-main agrees, shards left out of the plan included), or passed where run but not in all
  of them. When shards ran, it passes only with every shard's results downloaded and a result for every planned
  harness; otherwise it fails as incomplete, naming what is missing. The same is in the `parity-hosted-verdict`
  artifact (`verdict.json`, kept 30 days) and on one `parity-hosted-verdict {...}` line of the job's log. Main's
  verdict is the run whose `ref` is `refs/heads/main` and `selection` is `full`.

```sh
gh workflow run parity-hosted.yml --ref <branch> -f harnesses="food light spawn_loot"   # these, by name
gh workflow run parity-hosted.yml --ref <branch> -f base=<commit>                       # what the branch's changes reach
gh workflow run parity-hosted.yml --ref <branch> -f full=true                           # everything, as main's pushes
gh workflow run parity-hosted.yml --ref main -f full=true                               # main's newest commit, for a Nightly
python3 tools/parity_gate.py <full SHA>                                                 # whether a Nightly of a commit may be published
```

### The Nightly's gate

`tools/parity_gate.py` decides whether the vanilla harnesses passed on a commit, for `tools/release_train.py`,
`tools/ci/nightly.py` and the SDK's publication (`tools/prebuilt_game.py`). It asks GitHub's API, and anything missing,
unreadable or unexpected is not green:

- the run is `parity-hosted.yml`'s, of a push or a hand start on main, in this repository and not a fork (repository
  ids compared), at exactly that commit, finished with success. The newest full run at the commit decides;
- the plan job, every shard from 1 to N once and the verdict job all succeeded in the run's last attempt;
- the verdict, downloaded by that run's id, names this run, this attempt and this commit alone (not merged with a newer
  main), the full selection, no failure and nothing unfinished;
- every harness in that commit's tree was planned, or is left out for a reason that holds everywhere: named only, deep
  tier or known failing.

A pull request can create artifacts, cache entries and statuses of any name, so none of those is read by its name alone.
A push the spacing job ended is green but has no verdict, so it never counts.

A Nightly may start building while the run is still going. Its `parity` job (`tools/parity_gate.py --wait`) asks the
same questions once the run ends, before the release is signed.

### How it runs

- **The game's data.** Horizon's code never downloads the game. The data comes from `horizon-rust/vanilla-data`, a
  private repository of the maintainers' own Minecraft files.
  - It holds them encrypted (AES-256, zstd) in datasets made with `lab.py prepare`. The current dataset,
    `26.4.1-linux-x64`, contains jars and libraries without sources, sounds or other languages.
    `tools/ci/vanilla-data.sh` adds the sounds and languages, checked against the version's asset index.
  - A read-only deploy key (`VANILLA_DATA_DEPLOY_KEY`) clones it. Workflows pass
    `VANILLA_DATA_PASSPHRASE_26_4_1` to the isolated fetch and cache scripts as `VANILLA_DATA_PASSPHRASE`.
    Older branches still use the original secret and `26.3-linux-x64`.
  - Those two secrets reach the step that runs `tools/ci/fetch-vanilla-data.sh`, and the passphrase also reaches
    the steps that run `tools/ci/sealed-cache.sh` (below). The scripts write them to a private folder, remove that
    folder before they end, and print only sizes, counts and timings.
  - Fetching and unsealing run before the tested commit is checked out, sealing after the harnesses on main only.
    Each of those steps takes its script from the GitHub API at the default branch's commit (resolved through
    `heads/<branch>` by the plan job, which restores nothing) into a new private folder, checks that it is not empty
    and that its git blob id is the one the API names for that path (asked for separately), and runs it under
    `/usr/bin/bash` with `env -i`, `PATH=/usr/bin:/bin`, an empty `HOME`, no `BASH_ENV`/`ENV`, and the secrets on
    standard input. Nothing a secret step executes or reads as code comes from the workspace, `.git` or a restored
    path. Without the fetch script, or with one that fails the check, the shard stops; without `sealed-cache.sh` it
    starts cold and saves nothing. The workflow file itself comes from the dispatched ref, so who may dispatch
    (write access) is still the guard against a branch that edits it.
  - What this does not stop: a restore extracts with absolute paths, so a hostile entry can write any file the
    runner user owns, among them the code of a later action step (the cache action, node). Code run that way
    shares the secret steps' user and could watch them. Branch-scoped cache entries (GitHub's rule, and
    Blacksmith's default, which the owner confirms in its dashboard) are what keeps such an entry from a run of
    main.
  - Only a commit on a branch of this repository runs, resolved once to a full SHA that every job uses.
- **Caches.** A fork's pull request can restore this repository's cache entries, and a branch's copy of the workflow
  can name any key. So only a run of main writes them, and what is made from the data goes into one only sealed.
  Every other run restores and saves nothing. No sticky disk, no sccache.
  - The plan job's `saves` is true only for a push, schedule or dispatch whose ref is exactly `refs/heads/main`, is
    the default branch and is protected, compared in shell (expressions compare strings without case). It is a job
    output, not a variable: the oracle shim keys every variable the harnesses see, so a variable that differs
    between main's saving run and a reading run would make every reading run miss.
  - The dataset's encrypted chunks, as they are. The fetch script takes them only when they are plain files that
    match the MANIFEST it reads from `horizon-rust/vanilla-data` each run, and downloads the dataset otherwise.
  - Sealed by `tools/ci/sealed-cache.sh`: the build folders (`.local/parity-target`, `target/`, one entry per probe
    group, keyed by the toolchain and the UTC week), the prepared resources, and the oracle results with the
    parity state. Sealing is tar, zstd, the dataset's own encryption (AES-256-CBC, PBKDF2), then HMAC-SHA256 with
    a second key derived from the passphrase, over the entry's kind, its full cache key and the ciphertext.
    Sealing takes folders and regular files only: symbolic links stay out (each run makes its own again: the
    prepared resources' links to the data, the shim's `java` and `javac`), a folder given as one included.
    Unsealing checks the tag and that the key has the prefix the run asked for, decrypts, then lists the archive. It
    refuses absolute or `..` names, a name twice, any symbolic link, a hard link other than to a regular file
    listed before it by exact name (Cargo's binaries), and special files, then extracts into a new empty folder
    with `--keep-old-files`, renamed into place only when whole. An entry that fails is discarded with a warning,
    and the run goes on cold. The build is sealed too because a build script could copy data into it, and so that
    the binaries the harnesses run are authenticated.
  - Incremental builds are on (`CARGO_INCREMENTAL=1`) and `tools/ci/source_mtimes.py` gives unchanged sources their
    old dates, so a change rebuilds only what it touches. A damaged date file, oracle record or hash database is a
    miss, never a red job. A shim that meets a failing hash database hashes files itself and never removes it (another
    may have it open). Here, `tools/parity.py` removes a damaged one, found by `PRAGMA quick_check`, before any
    shim starts (`PARITY_REPAIR_ORACLE_HASHES=1`: the runner's one parity run owns the cache); elsewhere it only
    names it. An oracle record holds the length and SHA-256 of its output streams, which are written
    before it under temporary names: a stream cut short or of another write is a miss, never replayed. The oracle
    shim's runtime memo (`.local/parity-runner/runtime-memo`, guarded by one machine's file stat data) is never
    sealed or restored.
- **What never leaves the runner** unsealed: the data, what is prepared from it, and `.local/` but the build. None
  of it goes into an artifact.
- **What is public.** The job logs and the uploaded logs hold what `parity.yml`'s public runs already show: compared
  values, log tails and harness names. That is the only exception to "sizes, counts and timings only", which the
  fetch step keeps. The upload holds the first run's log of each retried harness, the last log of each that failed,
  and how each retry ended (from its saved record), kept 3 days. `tests/test_ci_runners.py` pins all of this.
- **Plan, shards, result.** A `plan` job, with no secret and no data, selects with `tools/parity.py` and splits the
  selection with `tools/parity_plan.py` into shards by the probe each harness builds (world, client, game, other), so
  a runner pays only that group's cold build.
  - There are no hosted dependency lists yet, so with `base` every harness counts as reached, and the full set is
    planned. The lists will come from a hosted full run on main.
  - `base` matters only when the head conflicts with main: otherwise the head is tested merged into main's tip and
    compared with it, as in `parity.yml`.
  - Each shard runs on a `run` runner with Xvfb and Mesa's software Vulkan (lavapipe), as playhorizon has. The oracle
    cache is created before the harnesses start, since shims that create it at once can fail.
  - Each shard uploads `results-<shard>.json`: whether each harness passed and whether it was retried, from the
    records its own run finished (the restored state holds main's earlier ones). A harness without one, a shard
    stopped mid-run or mid-retry included, is listed as not finished, never as passed.
- **Not run on hosted runners.** These are listed with their reason, never counted as passed:
  - harnesses the `hosted` entry of `tools/parity_hosts.json` excludes (none now: `datafix` makes its shard's sample
    worlds there with the older servers, which `tools/datafix_worlds.py` downloads and checks);
  - `named_only` and `local_only` ones, and known-failing registry ones except in a full run.
- **A full run (main's pushes), 2026-12-25.** 735 harnesses in 5 shards of 147: 38-47 min a shard, about 20 of it
  building the same probes on each. 209 minutes of 16-vCPU runner time and 47 min of wall time (run 51713309243); in
  15 shards of 49 it was 442 and 38 (run 51655857273). With the spacing, about 8 a day, plus a minute or two of
  2-vCPU time for each push that is skipped.
- **Cache entries by the week.** A key is never overwritten, and the runners' cache can be pruned only from its
  dashboard or with an account token no workflow holds. So the build and oracle keys name the UTC week instead of
  the commit: main's first full run of a week saves the build (about 15 GB) and one oracle entry per shard (about
  0.2 GB each); later runs that week restore them and save nothing. Last week's entries go unused and are evicted 7
  days after their last use: about 18 GB current, up to about 36 GB in the week after a change of week. During a
  week, a run rebuilds what changed since the week's first run (Cargo's fingerprints, with the sources' dates).
- **Cost, measured 2026-11-19 (cold).**
  - About a minute of setup and data per runner.
  - Cold probe builds: world 40 s; client 530 s (two profiles); the game 480 s.
  - Then 3-10 s of runner time per harness, 8 at a time, most of it in the vanilla oracle.
  - From main's caches, the builds take seconds, or what a change touches. The cached state serves the probes'
    prebuild and the oracle results' reuse, not the selection: the plan job holds no secret, and its dependency
    lists are still to come from a hosted full run on main.

### The game build's data

`.github/workflows/game-build.yml` (the Nightly's builds) needs the data twice: `exporters` compiles our exporter
classes against the pinned jars, and `smoke` prepares resources for the Linux build's 1500-frame smoke run. Both run on
GitHub's own `ubuntu-24.04`, not Blacksmith's, and take the data by the rules above, as the fuzzer's workflow does:

- **Same access.** `plan` asks whether the secrets are set and resolves the default branch's commit (hosted parity's
  steps, line for line), then checks through the API, by SHA, that the commit to build is main's or one a
  `dry-run/*` branch holds (what `tools/ci/nightly.py` builds: a Nightly of this repository never holds a merge
  request's head). Anything else, or no secrets, fails the plan, and nothing is built. The secrets reach the build only
  from `nightly-build.yml`, by name; the one step that holds them is hosted parity's fetch step, line for line, and
  the runner has only the JDK's pinned action before it and the checkout right after it.
- **No cache, no Cargo.** Neither job restores or saves a cache entry. `horizon-prepare` is built by `preparer`, with
  no secret and no data; `smoke` runs the Linux archive's own. The built commit's preparer, game and Python tools
  run beside the data, as in hosted parity.
- **What leaves the runner.** `exporters` uploads only our classes and their manifest (anything else fails the job);
  `smoke` uploads `smoke-test.json`.

`tests/test_ci_parity_fuzz.py` pins all of it.

### The fuzzer's workflow

`.github/workflows/parity-fuzz.yml` runs the scenario fuzzer (docs/parity-workflow.md, "Fuzzing scenarios") on the same
runners, started by hand only (`gh workflow run parity-fuzz.yml --ref <branch> -f family=commands -f seed=1 -f count=200
-f runners=2` for a wide search, or `-f seeds=1017,1325 -f shrink_rounds=4` for those seeds again, one slice each,
shrunk). It takes the data by the rules above and adds none:

- **Same access.** Only a commit on a branch of this repository; the fetch script comes from the default branch's
  commit; the one step that holds a secret is hosted parity's fetch step, line for line, and ends before the first
  checkout. It is a copy, not a shared step: an action or a reusable workflow would be one more file whose ref a
  run has to trust. `tests/test_ci_parity_fuzz.py` compares the two files instead, so a change to one that is not
  made in the other fails. Without the secrets the plan job fails: no green run that fuzzed nothing.
- **No cache.** No job restores or saves a cache entry, and the file says `cache-mode: none` for a cache service
  that honours it. A hand start may write to its branch's cache scope, so an entry restored before the step with a
  secret could be one the same run's build job wrote. Each fuzz job therefore downloads the dataset and prepares
  the resources itself; the sealed entries stay hosted parity's.
- **No Cargo beside the data.** The game and the preparer (`horizon-prepare`) are built once, in a job with no
  secret, no data and no cache. The fuzz jobs run those two programs (`HORIZON_PREPARE_BINARY` tells
  `tools/ci/vanilla-data.sh` to use the built preparer), so no build script of the tested commit runs on a runner
  that holds the data. The tested commit's game, preparer and Python tools do run there, as in hosted parity.
- **What leaves the runner.** Each fuzz job uploads a folder made new after its slices ended: each slice's output,
  and `found.json` and `report.json` (compared values and commands, as hosted parity's logs) parsed as JSON and
  written again. Only regular files are read, through no link (`staged` in `tools/parity_fuzz_probe.py`). A
  step that runs only when the slices step ran checks that folder against the exact names the slices step
  writes, and against the digest the slices step gives as its output once it has staged (also when it then fails for a lost slice); the upload runs only when that check passed and found results, so never a folder the slices step did not finish. The summary job uploads its merged
  table. All are kept 3 days.
- **Cost.** One 16-vCPU runner per 8 slices, plus one for the build.

### The daily tests

`.github/workflows/daily-tests.yml` runs horizon-client's tests marked `daily` (tools/ci/ignored-tests/README.md) every
night when `main` moved, on twelve of GitHub's own runners, which are free for a public repository. It is no check of a
pull request, the merge queue or a Nightly. It takes the data by the fuzzer's rules above, with these differences:

- **Main only.** It starts on its schedule or by hand (`gh workflow run daily-tests.yml`), and the plan job fails unless
  the run is on `refs/heads/main` of this repository. The jobs with the data and with the issue check that again. As
  above, write access is the guard against a branch that edits the workflow file itself.
- **One process per test.** `tools/ci/daily_each.py` runs the program the build job made: a test that crashes, hangs or
  fills the memory costs its own result only. One that fails runs once more, alone, before it counts. Each job's log
  ends with its slowest tests and their seconds.
- **Built here only.** `verify` and `tools/pr_ready.py` (except its Parity step) set `HORIZON_SKIP_DAILY_TESTS=1`:
  horizon-client's daily tests are then type-checked but not built (`crates/horizon-test-macros`), and one run from such
  a build fails and names the variable. Everything else builds them, a plain `cargo test` too.
- **Skipped tests.** Rows with the reason `wasm-fixture` need a compiled guest that no workflow builds. The log, the run's
  summary and the issue name them with that reason. One whose test is gone makes the run red, like any other row.
- **What leaves the runner.** One JSON file per job with test names, panic locations in tracked sources and counts. What
  a test prints is never logged or uploaded.
- **The issue.** `tools/ci/daily_summary.py` keeps one issue, "Daily tests": the failing tests and since when, a comment
  when a new one fails, closed when all are green. A result that is missing, compared with the rows by name, is red too:
  the issue says "Results incomplete" and the summary job fails. Known failures are the rows of `tools/ci/ignored-tests/`.

`tests/test_ci_daily_tests.py` pins this, and compares the step that holds the secrets with hosted parity's.

## Which jobs, and when

The repository variable `SELF_HOSTED_CI` decides, from the next job queued (queued jobs keep the runner they asked
for):

| `SELF_HOSTED_CI` | Bots (`horizon-light`) | `checks`, `mod-registry`, `telemetry-server`, `pack load bench` (`horizon-checks`) |
| --- | --- | --- |
| unset (default) | ours | `verify`: Blacksmith's; the rest ours, forks' pull requests excepted |
| `all` | ours | ours, every pull request, `verify` included |
| `light` | ours | Blacksmith's |
| `off` | Blacksmith's | Blacksmith's |

```sh
gh variable set SELF_HOSTED_CI --body light --repo horizon-rust/horizon   # or all, off
gh variable delete SELF_HOSTED_CI --repo horizon-rust/horizon             # the default
```

It is `light` since 2026-11-17, when the desktop's runners were removed. Set `light` when the CI VPS is down, `off`
when playhorizon is down or moves: the bots would wait for it. Back to the default when they return.

Pull-request parity uses a separate switch, `SELF_HOSTED_PARITY`, because its runner is a different pool:
`checks`' automatic `parity` job (a pull request that changes a harness, an oracle, a probe or the runner) runs only
with `SELF_HOSTED_PARITY=true`. Unset — the default, and the state while no repository runner advertises
`horizon-game` — that job is skipped instead of waiting a day for a runner nobody registered (#21695). A
`run-parity` or `frame-identity` label still queues it on purpose, `parity-main` and hosted parity still check
main, and hand-started nightly/JFR runs still queue where such a runner exists. Register a `horizon-game` runner
and set the variable to restore automatic pull-request parity:

```sh
gh variable set SELF_HOSTED_PARITY --body true --repo horizon-rust/horizon
gh variable delete SELF_HOSTED_PARITY --repo horizon-rust/horizon   # back to skipping automatic parity
```

## Forks

An approved fork's pull request runs `verify` on Blacksmith's runners, like this repository's own, on main's sticky
disks, which it cannot write ([above](#verify-on-blacksmith)). It ran on the CI VPS for numbers ending in 0 until
2026-11-17, and waited there 30 to 150 minutes when the VPS's two checks runners ran back to back. `mod-registry` and
`telemetry-server` check the head repository and run a fork's on Blacksmith's.

Before a pull request, a fork can run the self-check on its own GitHub runners: `self-check.yml`, by hand and in forks
only. It runs `tools/pr_ready.py --part` once per part of `PARTS` that the branch needs, side by side on 4-core
`ubuntu-24.04` runners, and `--merge` prints one block from the parts' results; a check fails unless its
part ran that very check on that clean commit, against the same base. Each test part builds its crates with the whole workspace's features, so together they build and run
what `--workspace` would. The parts keep third-party crates in the fork's Actions cache.

`SELF_HOSTED_CI` cannot move a fork's run (it sees no repository variable): with `all`, its `verify` still runs on
Blacksmith's. When our checks runners are off or paused, jobs waiting for them wait until they are back. `runner-watch.yml` opens an issue when no checks runner takes jobs
([below](#when-our-runners-are-offline)).

A fork's pull request is code nobody here wrote. Its own copy of the workflows could name any of our labels, so only the
checks runners may take it:

1. The checks runners are an isolated system user on the CI VPS (`gha`: no sudo, no logins, no SSH keys, `/home`
   invisible, the rest of the system read-only, no GPU or device), and their jobs' tokens write nothing and see no
   secret (`tests/test_ci_runners.py`).
2. The light runners take main's own scripts only: the bots run on `pull_request_target`, `issue_comment`,
   `schedule` and main's pushes, which always run main's workflow and main's scripts, never the pull request's
   (each workflow's header says how); `checks`' `parity-scope` only for this repository's own branches. The test
   pins both.
3. A fork's pull request runs its *own* copy of the workflows, so it could name the light labels anyway. Before
   every job, the runners' `job-started.sh` (`ACTIONS_RUNNER_HOOK_JOB_STARTED`) fails any pull request event whose
   head repository isn't this one, before a line of it is on disk, unless the runner's `.env` sets
   `HORIZON_RUNNER_POOL=checks` (only the checks runners do, the light ones never). It also kills the job's
   `Runner.Worker`, since the runner would still run steps with `if: always()` after a failed hook; the job then shows
   as failed, perhaps without the hook's message. `tools/ci/linux-runner.sh`
   installs the same hook on a `horizon-game` runner, which holds the imported Minecraft files, without that setting.
4. The repository asks a maintainer to approve the runs of every outside contributor's pull request (Settings →
   Actions → "Require approval for all external contributors").

## On the CI VPS

A VPS lent for CI since 2026-11-15 (Ubuntu 26.04, 14 vCPU, 62 GB, 400 GB, no GPU). Every runner is a system service
(`gha-runner-checks-<n>`, `gha-runner-light-<n>`) run by the isolated user `gha` (no sudo, no logins, `/home` hidden,
the rest of the system read-only), inside `gha.slice` (memory ≤ 56 GB). The before-job hook is `job-started.sh` from
`tools/ci/checks-runners.sh` unchanged. The two checks runners have `CARGO_BUILD_JOBS=7`, their own rustup homes and
build folders (`/var/lib/gha/checks-<n>/target`, emptied past 40 GB), one shared cargo home and Python 3.13. The eight
light runners have no Rust. No parity runner: without a GPU the game would render on the CPU.

## On playhorizon

Configure the `playhorizon` SSH alias with your authorized runner account before using these commands,
`tools/remote.sh` or the optional parity host. Check the account before piping a registration token to it.

Installed by `tools/ci/checks-runners.sh` (run it there; it reads the registration token on stdin, so the token never
touches the disk or the screen):

```sh
gh api -X POST repos/horizon-rust/horizon/actions/runners/registration-token --jq .token |
  ssh playhorizon 'bash ~/horizon-install/checks-runners.sh install'
ssh playhorizon 'bash ~/horizon-install/checks-runners.sh status'
```

- Each runner is a systemd user service (`horizon-runner-ci-<n>`, `horizon-runner-light-<n>`) in
  `~/.actions-runners/horizon-{ci,light}-<n>`, with its own work folder and `HOME`. `LIGHT_RUNNERS` (default 12) and
  `CI_RUNNERS` (default 2) say how many.
- All of them run nice and pinned to CPUs 4–7, inside `horizon-ci.slice` (the CPU quota and memory cap of all CI on
  the machine, `linux-runner.sh`). The checks runners have their own `horizon-ci-checks.slice` (memory ≤ 16 GB).
  CPUs 0–3 stay for `tools/remote.sh` runs, benchmarks and the servers.
- `job-started.sh`, before every job: refuses a fork's pull request unless `HORIZON_RUNNER_POOL=checks`; empties a cargo build folder over 40 GB
  (`MAX_TARGET_GB`); collects a checkout's `.git` over 1.5 GB with `git-slim.sh` (`git gc --prune=now`, installed beside
  the hook; it also folds many packs and removes the `tmp_pack_*` of cut-short fetches) and drops one still over 4 GB
  (`MAX_GIT_GB`), which the checkout then clones again; removes the runner's diagnostic logs older than a day.
  actions/checkout turns gc off in a persistent checkout and every job's fetch adds a pack: on 2026-11-03 each light
  runner's checkout held 6822 packs, 50 GB; on 2026-11-09 the desktop's checks runners held 1051 packs (111 GB in one).
- The checks runners share one cargo home (`~/.actions-runners/ci-shared/cargo`: registry and git sources). Each has
  its own rustup home and its own build folder (`CARGO_TARGET_DIR`, outside the checkout). `CARGO_BUILD_JOBS=4`.
- Python is the host's 3.13 (`ci-shared/bin/python3`); the apt packages the jobs need are installed by the script, so
  the jobs skip their `apt-get`, `setup-python` and build cache steps there (those run on Blacksmith's runners only,
  `startsWith(runner.name, 'blacksmith-')`).

## When our runners are offline

`.github/workflows/runner-watch.yml` runs every 30 minutes on GitHub's runners (never ours) and calls
`tools/ci/runner_watch.py`. When a job has waited over 2 hours for a self-hosted runner, in a pool where no job is
running at all (offline, not just busy), it opens one issue, "CI: self-hosted runners are not taking jobs", listing
each pool, what stops and what to do, and keeps its text current; it closes the issue once nothing waits. It needs
only the workflow token (`actions: read`, `issues: write`). What the Team and the council do meanwhile:
[operations.md](operations.md#self-hosted-runners-are-offline).
