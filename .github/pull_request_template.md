## What and why

<!-- What this changes, and why. Link the issue it fixes ("Fixes #123"). Over about 3000 lines of code
     (docs, tests, translations and moved lines don't count): link the issue with its approved spec too ("Spec: #123"),
     CONTRIBUTING.md "Large pull requests". -->

## Kind

<!-- Tick one: it sets the pull request's label (CONTRIBUTING.md "Pull requests"). Start the title with it too:
     `kind(area): what changes`, for example `parity(mobs): ...`. -->

- [ ] parity: Horizon now does what vanilla 26.4.1 does
- [ ] bug: a crash or a breakage
- [ ] perf: faster, or less memory
- [ ] feature: something new for players (listed under New in the release notes)
- [ ] extra: a new Horizon feature, off by default
- [ ] refactor: reorganize existing code without adding player features
- [ ] tooling: tools, CI, tests, harnesses
- [ ] docs

## Layer

<!-- engine, platform or Horizon (docs/layers.md, "Where a new feature goes"). Reviewers check:
     - the new code sits in a crate or module of that layer;
     - no new dependency its layer may not use (CI's layer check): no engine code calling platform or Horizon code,
       and Horizon code using the platform's public API only, never the engine directly;
     - Horizon features in the game are behind `horizon-extras`, and platform features that change the vanilla
       look are off by default;
     - no new built-in server address outside the Horizon layer. -->

<!-- For an existing feature, name the current setting or behavior and what stays unchanged.
     For a new internal integration point, put Architecture: #123 on its own line outside this
     comment and describe the boundary. An independent reviewer checks it on this PR.
     New mod APIs, platform capabilities, built-in features and non-vanilla gameplay need independent
     design approval even for a small diff (docs/design/mod-first.md). Put Design: #123 on its own line
     outside this comment. Name the smallest missing primitive, what stays in a mod or library and any
     changes since approval. Keep the issue link for closing it too. -->

## Build time

<!-- Only for a pull request that moves gameplay code out of horizon-client (#18047). Name the placement: below
     horizon-client (it still recompiles when the moved code changes) or beside it (it does not). Paste the output of
     `python3 tools/build_times.py run --only incremental --crates <crate> --file <crate>=<file> --profiles dev`
     twice: before, on the base, with the crate and file the code is in there; after, on this branch, with the new
     crate and the moved file. Delete this section otherwise. -->

## Vanilla reference

<!-- The vanilla classes and methods this follows (tools/rea_vanilla.py), and the harness that checks it.
     "Horizon-only" for a feature vanilla doesn't have; "none" for tooling or docs. -->

## Self-check

<!-- Paste the block `python3 tools/pr_ready.py` prints (`--base upstream/main` from a fork). -->

## Proof

<!-- For a change players see or feel in the game: show it working on this pull request's head commit
     (CONTRIBUTING.md "Pull requests"). Before and after screenshots or a short video, or the lan_e2e, harness or
     horizon-ctl commands you ran with their output. A unit test alone isn't proof. Without it the pull request gets
     needs-proof and waits. Delete this section only for tooling, docs, tests or a refactor. -->

<!-- Please tick "Allow edits by maintainers": we push small fixups ourselves instead of a round trip.
     See CONTRIBUTING.md. -->

<!-- Written with an AI agent? Last line: "🤖 Agent: <model> via <tool>: <what it did>." One sentence per model
     (AGENTS.md, "Mark what an agent posts, once"). -->
