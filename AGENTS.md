# Horizon

Minecraft: Java Edition 26.4.1 in Rust (wgpu). Vanilla is the spec; internal perf changes stay vanilla-compatible ([CONTRIBUTING.md](CONTRIBUTING.md#when-it-doesnt-have-to-be-11)).
Crates, file map, `Game` layout, and server-thread details: [docs/architecture.md](docs/architecture.md).

## Rules

- **Never commit Mojang files** (game jars, assets, decompiled source, `.local/`). Checked by `tools/check_public_tree.py` (`git config core.hooksPath .githooks`).
- **Isolate all game/launcher runs.** Never write to `~/.local/share/{applications,horizon,horizon-launcher}` or `~/.local/bin`. Put fresh `mktemp -d` dirs in `HORIZON_HOME`, `HORIZON_LAUNCHER_HOME`, `XDG_DATA_HOME`, `XDG_CONFIG_HOME`, plus `HORIZON_LAUNCHER_NO_SELF_UPDATE=1` and `HORIZON_NO_AUDIO=1`; pass `--game-dir <scratch>` (or run from scratch) so saves, `options.txt`, and caches stay out of the repo. For launcher runs, also point `HORIZON_LAUNCHER_TRASH`, `HORIZON_LAUNCHER_CLIPBOARD`, and `HORIZON_LAUNCHER_DESKTOP` into the scratch home.
- **Mark agent posts once with `🤖 Agent:`**: issues, comments, and reviews start with `🤖 Agent: <text>` (`🤖 Agent: /claim`, `🤖 Agent: /unclaim`, triage commands as `🤖 Agent: /close`; `/nightly` goes on line 1, `🤖 Agent:` starts line 2). PR bodies end with `🤖 Agent: <Model> via <Tool>: <what it did>.` (one sentence per model). No agent `Co-Authored-By:` or `Generated with` lines (human `Co-Authored-By:` stays); write only as the posting account; don't rewrite older-format posts.
- **Mod first, before claiming.** Prefer a native mod or shared library. New mod APIs, host or wire contracts, platform crates, bundled providers and non-vanilla gameplay need an independently approved [design](docs/design/mod-first.md) at any size. Ask for the smallest missing primitive, measure performance exceptions and link `Design: #123` on the PR. Leave design decisions to human reviewers.
- **Mod SDK lifecycle.** List new public IDs and Wasm call keys in a [Preview group](docs/design/mod-api/lifecycle.md). Keep experiments out of Nightly. Preserve existing behavior and old entry points even after deprecation.
- **Claim before you start:** comment `/claim` on the issue (or open one, then claim); skip assigned or `in progress` issues; `/unclaim` when stopping (unlinked claims expire in 5 days). Free issues: `gh issue list --search 'is:open no:assignee -label:"in progress" -label:tracker -label:proposal -label:needs-design -label:belongs-in-mod -label:"not claimable" -linked:pr'`.
- **Layers ([docs/layers.md](docs/layers.md)):** engine uses engine; platform uses engine + platform; Horizon uses platform + Horizon only, never engine (`tools/check_layers.py`). Put new Horizon code behind `horizon-extras` and built-in addresses in `horizon-addresses`.
- **Everything players run is Rust.** Python/Java only for dev tools and harnesses in `tools/`.
- **Horizon-only features** follow [docs/design-system.md](docs/design-system.md) and stay off by default where they change the vanilla look. For [existing client Extras](docs/design/mod-first.md#moving-an-existing-client-extra), preserve settings and published callers. Moving code out of the engine does not require a mod ID.
- **PRs:** keep under ~3000 LOC (docs, test files, translations, `#[cfg(test)]`, and unchanged moved lines excluded: [CONTRIBUTING.md](CONTRIBUTING.md#pull-requests)). Labels: `feature` (player-facing new), `skip-release` (no player change), none for fixes; never add `release-now` ([docs/release-flow.md](docs/release-flow.md)).
- **No hardcoded user-facing strings:** use `tr("...")` / `trf("... {arg} ...", &[("arg", &val)])` from `crate::i18n` in `launcher/`, and `Text::tr` / `lang::get` in the game.
- **Machine translations stay unreviewed:** `tools/lang_review/` is human-verified only; never run `lang_coverage.py --mark-reviewed` on machine text ([docs/translations.md](docs/translations.md)).
- **Controllers:** draw controls with registering helpers (`ui::button`, `settings_shell::foot_button`), never paint-only `graphics_style::button` or `screen_draw::button`; register the whole screen (partial registration ends crosshair).
- **HDR passes:** passes reading, filtering, or redrawing the world image (upscaling, AA, sharpening, frame gen, post, captures) must follow [docs/hdr-passes.md](docs/hdr-passes.md).
- **Tabular figures for live numbers.** In `launcher/`, apply `glass_ui::tabular` to updating percentages, timers and counts so surrounding text doesn't jitter ([docs/design-system.md](docs/design-system.md)).
- **Governance ([GOVERNANCE.md](GOVERNANCE.md)):** Decisions on policy, licences, releases, and CODEOWNERS belong to the council (`.github/council.txt`, `@horizon-rust/council`).

## Workflow

- **Existing behavior.** Use `refactor` for code moves. For new internal integration points, link the work issue with `Architecture: #123` for one independent human review on the PR. If anything needs full design review, use only `Design: #123` for the review link.
- **Design labels, including on existing PRs.** `needs-design` and `needs-architecture` wait for human decisions, `belongs-in-mod` redirects the feature and `design-approved` and `architecture-approved` cover the current revision only. `architecture-review` requests advisory Greptile feedback. Never change these labels yourself. Use `🤖 Agent: /design check` to refresh the note. After a push, ask for a fresh review. [Reviewer guide](docs/design/mod-first.md#approval).
- **Worth a PR?** Every PR costs a review and a CI run. Bundle small cleanups that change no behaviour into one PR per area, with one issue, and skip those that only change spelling. Small bug fixes, removing real duplication and splitting big files are always welcome.
- **Look for what it breaks:** before opening a PR, check every caller, existing saves, and the write path if you changed a read.
- **Check for duplicate work first:** inspect linked PRs, run `gh pr list --state open --search "<issue number, function or file name>"`, then `/claim`.
- **Locate before reading:** use [docs/architecture.md](docs/architecture.md) and `python3 tools/port_ledger.py where Class.method`; read only changed functions and callers.
- **Compile cheaply:** run `cargo check -p <crate>` while editing; run clippy, fmt, and tests once at the end via `tools/pr_ready.py`. Never run `cargo clippy -p horizon-client` or `cargo build -p horizon-client` after every edit; build the game only when running it.
- **Don't poll:** background long commands or wait once; never use `sleep` or `until grep` loops on builds, harnesses, or CI.
- **Don't take the person's screen:** agent runs use `--offscreen` (no window, no pointer grab) or a `--control` window, which stays unfocused until they click it; a visible pointer-grabbing window (`--show`) only when they asked to look.
- **Unrelated CI failures:** if `verify` fails in a test your change cannot reach, note it in the PR and move on.
- **Stay with your PR:** after opening or pushing, monitor it until CI passes and CodeRabbit's initial review comments are addressed (fixed, or answered and resolved); don't hand off a red or unreviewed PR.
- **CodeRabbit reviews are advice:** fix valid findings, reply once with the reason and resolve wrong ones; missing/rate-limited reviews block nothing.
- **Unsure about a rule?** Pick the reading that lets you finish, state it in the PR, and don't stop or reverse mid-task.

## Tests

- Test observable behavior, not docs, comments, or source text (except machine-consumed contracts).
- Use independent expected values or a vanilla oracle; never derive answers from code under test.
- Test outcomes, not stub calls; use mocks only to isolate behavior.
- Skip tests for trivial constants/derives/getters or behavior already covered elsewhere.
- One test per changed behaviour; none for refactors or file moves; no harness where vanilla lacks a comparator.
- Put new `#[ignore = "daily"]` tests in a focused `tools/ci/ignored-tests/<area>.txt`, not the giant shared lists.
- Avoid pinning implementation details; speed up slow tests without dropping cases or weakening coverage.
- In review, ask for a test only to catch a real regression, and flag tests breaking these rules.
- Never delete ordinary tests that pin vanilla behavior.
- Vanilla is the spec, and parity harnesses check it. Merge or retire a harness only when another one compares the same vanilla behavior, or Horizon no longer has that behavior. Prove the overlap: break the behavior on purpose and show the remaining harness fails. Never remove one for being slow, flaky or failing; fix it.

## Build and test

```sh
cargo check -p <crate>
python3 tools/pr_ready.py                  # fmt, clippy -D warnings, touched crates' tests; paste block in PR
python3 tools/ci/format_scan.py --fix      # format the game workspace, 4x faster than `cargo fmt --all`; for launcher/: cd launcher && cargo fmt
python3 tools/pr_ready.py --harnesses      # also run affected harnesses
cargo test -p horizon-client -p horizon-client-lib --lib --bins --tests   # skips examples; run --doc separately
cargo test -p horizon-client-lib --lib mod_content::tests:: -- --ignored   # run when mod content/assets/blocks/items change
cargo build --profile fast -p horizon-game # optimized quick-link build for play or lan_e2e
python3 tools/parity.py --changed origin/main
python3 tools/parity.py --changed-files paths.txt --list
python3 tools/parity.py mob_ai sculk
python3 tools/lan_e2e.py --check chest
python3 tools/agent_control_e2e.py
python3 tools/lang_coverage.py --summary
python3 tools/lang_coverage.py --summary --show-keys
```

- Hosted try run: `gh workflow run checks --ref <branch>` (`-f windows=true` for Win x64: [docs/ci-runners.md](docs/ci-runners.md#try-runs)).
- Harnesses/game require prepared `.local/` data ([docs/parity-workflow.md](docs/parity-workflow.md)); probes build to `.local/parity-target/` (`lab.cargo_target()`, never `target/`).
- Harness = `tools/test_<name>_parity.py` + `mods/horizon/src/test/java/dev/horizonlab/parity/Vanilla*Oracle.java` + `crates/<crate>/examples/<name>_{probe,fixture}.rs` (or game binary fixture env var).
- Native mods: `horizon-launcher native-build --profile optimized` ([docs/native-mods.md](docs/native-mods.md)).
- Linux deps: `libasound2-dev libudev-dev`; `--no-default-features` drops audio, controllers, `discord`, `friends`, `heartbeat` (server build).
- Drive the game ([docs/horizon-ctl-commands.md](docs/horizon-ctl-commands.md)): `target/fast/horizon-ctl --socket $PWD/ctl.sock launch --world W --creative --offscreen --wait --resources $PWD/.local/horizon-client/26.4.1`, then `horizon-ctl --socket … state|keys|turn|command|screenshot|quit`.

## Vanilla reference

- Start parity work from `python3 tools/port_ledger.py issue N` (`where Class.method`, `what file:line`), and run `check --base origin/main` before the PR ([.claude/skills/vanilla-parity/SKILL.md](.claude/skills/vanilla-parity/SKILL.md), [docs/port-ledger.md](docs/port-ledger.md)).
- Decompiled sources: `.local/minecraft/26.4.1/sources/{client,server}/` (`python3 tools/lab.py decompile`).
- Bytecode queries: `python3 tools/rea_vanilla.py method net.minecraft.world.level.block.DispenserBlock dispenseFrom` ([docs/parity-workflow.md](docs/parity-workflow.md#reading-vanilla)).
- Oracle runs are cached by `tools/parity_shim.py`; pass `--fresh` to rerun.
- Mirror vanilla `Math` with `horizon_core::jmath` and RNG with `horizon_core::random` in vanilla draw order (perf PRs may reorder only where unobservable and documented in PR: [CONTRIBUTING.md](CONTRIBUTING.md#when-it-doesnt-have-to-be-11)).

## Docs

[CONTRIBUTING.md](CONTRIBUTING.md) · [docs/architecture.md](docs/architecture.md) · [docs/parity-workflow.md](docs/parity-workflow.md) · [docs/native-client.md](docs/native-client.md) · [docs/server-levels.md](docs/server-levels.md) · [docs/known-issues.md](docs/known-issues.md) · [docs/release-flow.md](docs/release-flow.md) · [docs/README.md](docs/README.md)
