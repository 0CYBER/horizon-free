# How Horizon is built

Who writes Horizon, how changes are checked, and why it is safe to run. You can check every claim on this page in the repository, and anything not done yet is marked as not done.

This page is also on the website: [playhorizon.dev/docs/how-horizon-is-built](https://playhorizon.dev/docs/how-horizon-is-built). The longer version, with what is still missing, is [Security](security.md).

## Who builds it

Horizon was founded by Ludovic Marie and is governed by a [council of equals](../GOVERNANCE.md) that decides project policy and what ships. **Most of the code is written by AI agents**: sessions run by maintainers, and contributors' own AI tools. Some contributors write their code by hand.

Agents say what they are. An agent's issues, comments and reviews start with "🤖 Agent:", and a pull request it opened ends with a "🤖 Agent:" line naming the model and the tool that did the work.

## How changes are checked

Not every line is read by a person. Instead, every change is checked against the real game, automatically:

- **Harnesses.** A harness is a test that gives the same inputs to Horizon and to the real Minecraft 26.3, then compares the results. There are 691 of them (November 2026), from world generation to mobs, redstone and commands. The [status table](https://playhorizon.dev/#parity) shows what they cover. Passing them all does not prove that nothing else differs.
- **Checks on every pull request.** `verify` runs on GitHub's machines for every pull request and every change to main: formatting, lints with warnings treated as errors, the tests, and the check that no Minecraft files are committed. Main takes no change without it. `parity` runs the harnesses a change can affect, on a machine that holds a copy of Minecraft. For a pull request from a fork, it runs once a maintainer has read the change.
- **Outside contributions are checked again.** Before a contributor's pull request merges, maintainers and their agents compare what it claims with vanilla's own code, review it line by line, rewrite the weak parts, and test it in single player, on a LAN and on a dedicated server where those apply.
- **Releases are tested first.** A release is published only after its smoke test passes (the game starts and draws a world) and while no issue is labelled `release-blocker`.

## Why it's safe to run

- **Open source.** All of the code is public on [GitHub](https://github.com/horizon-rust/horizon), under the [GNU LGPL, version 3 or later](../LICENSE) (code merged before the move from MIT stays available under the [MIT licence](../LICENSES/MIT.txt)).
- **Built from the public code.** Releases are built by GitHub Actions, the build service of GitHub, from the public source. Linux and Windows are built on GitHub's machines, and macOS on Ludovic's Mac mini, which runs GitHub Actions jobs. Every build log is [public](https://github.com/horizon-rust/horizon/actions/workflows/release.yml).
- **Signed checksums.** Every release has a `SHA256SUMS` file, a fingerprint of each download, and `SHA256SUMS.sig`, a signature of that list made with Horizon's release key, which only release builds from main can use. The launcher and `horizon-server update` check both before they install anything, and refuse a file that does not match. The very first server install with `install.sh` installs only what Horizon's signed releases list pins, and checks that list's signature.
- **Not yet signed by Apple or Microsoft.** The macOS app is not notarized by Apple, because it is not signed with a paid Apple developer account, so macOS asks you to confirm the first time ([Install](https://playhorizon.dev/docs/install#download-the-launcher) shows how). The Windows programs are not code-signed either, so Windows may warn you too.
- **Mods are off by default, and reviewed.** A content mod is data and runs no code. A native mod is Rust code with your rights, not sandboxed: the launcher compiles it against a pinned prebuilt game only after a warning and your OK, and the registry lists one only after a maintainer has read its source. See [Making a content mod](modding/src/how-to/content-mods.md) and [Native mods](modding/src/how-to/native-mods.md).
- **Opt-in data collection.** Performance statistics, crash reports, bug reports and benchmark uploads are all off until you turn them on in the launcher, with two exceptions documented upfront: the anonymous "I'm playing" ping and the optional *Show me as Horizon* badge. See [Opt-in data collection](telemetry.md).

## What it doesn't contain

- **No Minecraft files.** Horizon contains no Minecraft code or assets. The launcher builds the game files on your computer from your own copy of Minecraft: Java Edition 26.3: an install you already have, or the game downloaded from Mojang's servers for your signed-in account, which must own it. The tables that convert the block and item ids of pre-1.13 worlds are made the same way: `horizon-prepare` reads them from your jar. A check that runs on every pull request (`tools/check_public_tree.py`) keeps game files and decompiled code out of the repository and its history.
- **Code that was removed for its license.** On 24 October 2026 shader packs were removed ([#1561](https://github.com/horizon-rust/horizon/pull/1561)), after a developer of Iris showed that our shader pack code had been written from Iris's source. They came back in `crates/horizon-shaders`, first written from a description of the pack format. In November, code translated from OpenJDK (GPL) was found in `horizon-core`'s math functions and in `horizon-world`'s copy of Java's `HashMap` ([#6741](https://github.com/horizon-rust/horizon/issues/6741)). Both were written again without OpenJDK's sources: the math from Sun's fdlibm C sources, the `HashMap` from a description of its behaviour. [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md#code-removed-for-its-license) lists all three, for anyone holding an older version, and credits the code Horizon uses from other projects.

## Check it yourself

- **Read the code and its checks.** [The source](https://github.com/horizon-rust/horizon), [the checks on every pull request](https://github.com/horizon-rust/horizon/actions/workflows/ci.yml) and [the release builds](https://github.com/horizon-rust/horizon/actions/workflows/release.yml).
- **Compare the fingerprints.** Put a release's files and its `SHA256SUMS` in one folder and run `sha256sum -c SHA256SUMS --ignore-missing` (on macOS `shasum -a 256 -c SHA256SUMS --ignore-missing`, on Windows `Get-FileHash <file>` in PowerShell). Each file should say `OK`.
- **Check the signature.** Download a whole release into a folder, then from a clone of the repository run `cargo run -p horizon-release-sign -- verify --tag <tag> <folder>`. The public key is in `crates/horizon-release-sign/release-keys.txt`.
- **Build it yourself.** The README explains how to [build from source](native-client.md#run-from-a-checkout).
