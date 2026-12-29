# How Horizon is built

Who writes Horizon, how changes are checked, and why it is safe to run. You can check every claim on this page in the repository, and anything not done yet is marked as not done.

This page is also on the website: [playhorizon.dev/docs/how-horizon-is-built](https://playhorizon.dev/docs/how-horizon-is-built). The longer version, with what is still missing, is [Security](security.md).

## Who builds it

Ludovic Marie founded Horizon. The [council](../GOVERNANCE.md) decides project policy and what ships. **Most of the code is written by AI agents**: sessions run by maintainers, and contributors' own AI tools. Some contributors write their code by hand.

Agents say what they are. An agent's issues, comments and reviews start with "🤖 Agent:", and a pull request it opened ends with a "🤖 Agent:" line naming the model and the tool that did the work.

## How changes are checked

Checks depend on which files a change touches.

- **Harnesses.** A harness gives Horizon and Minecraft 26.4.1 the same inputs and compares the results. The [status table](https://playhorizon.dev/#parity) records the project's first audit. Passing the comparisons does not rule out other differences.
- **Pull requests and main.** The [checks workflow](https://github.com/horizon-rust/horizon/actions/workflows/ci.yml) selects formatting, lint, test and public-tree checks. The [parity workflow](parity-workflow.md) explains when comparisons run. For pull requests from forks, see [how maintainers run parity checks](release-flow.md#the-parity-job).
- **Outside contributions are checked again.** Before a contributor's pull request merges, maintainers and their agents compare what it claims with vanilla's own code, review it line by line, rewrite the weak parts, and test it in single player, on a LAN and on a dedicated server where those apply.
- **Releases are tested first.** A release is published only after its smoke test passes (the game starts and draws a world) and while no issue is labelled `release-blocker`.

## Why it's safe to run

- **Open source.** All of the code is public on [GitHub](https://github.com/horizon-rust/horizon), under the [GNU LGPL, version 3 or later](../LICENSE) (code merged before the move from MIT stays available under the [MIT licence](../LICENSES/MIT.txt)).
- **Built from the public code.** GitHub Actions builds the game for Linux, Windows and macOS on hosted runners. The launcher workflow still has a manual signing option for a dedicated Mac, but that runner has been retired. See the [runner inventory](ci-runners.md) and [public build logs](https://github.com/horizon-rust/horizon/actions/workflows/release.yml).
- **Signed checksums.** Every release has a `SHA256SUMS` file, a fingerprint of each download, and `SHA256SUMS.sig`, a signature of that list made with Horizon's release key, which only release builds from main can use. The launcher and `horizon-server update` check both before they install anything, and refuse a file that does not match. The very first server install with `install.sh` installs only what Horizon's signed releases list pins, and checks that list's signature.
- **Not yet signed by Apple or Microsoft.** The macOS app is not notarized by Apple, because it is not signed with a paid Apple developer account, so macOS asks you to confirm the first time ([Install](https://playhorizon.dev/docs/install#download-the-launcher) shows how). The Windows programs are not code-signed either, so Windows may warn you too.
- **Mods.** Content mods supply data, and WebAssembly mods run in a sandbox. Native mods run with your permissions. The launcher asks before building them locally against the signed SDK for the exact game build. Read the [mod guide](modding/src/how-to/native-mods.md) before installing native code.
- **Privacy controls.** Performance statistics, crash reports, bug reports and benchmark uploads are opt-in. The anonymous player count and *Show me as Horizon* are on by default. The latter publishes signed-in account presence. *Horizon logos* also looks up other players by default. See [privacy settings](telemetry.md) for the separate controls.

## What it doesn't contain

- **No Minecraft files.** Horizon contains no Minecraft code or assets. The launcher builds the game files on your computer from your own copy of Minecraft: Java Edition 26.4.1: an install you already have, or the game downloaded from Mojang's servers for your signed-in account, which must own it. The tables that convert the block and item ids of pre-1.13 worlds are made the same way: `horizon-prepare` reads them from your jar. A check that runs on every pull request (`tools/check_public_tree.py`) keeps game files and decompiled code out of the repository and its history.
- **Code that was removed for its license.** On 24 October 2026 shader packs were removed ([#1561](https://github.com/horizon-rust/horizon/pull/1561)), after a developer of Iris showed that our shader pack code had been written from Iris's source. They came back in `crates/horizon-shaders`, first written from a description of the pack format. In November, code translated from OpenJDK (GPL) was found in `horizon-core`'s math functions and in `horizon-world`'s copy of Java's `HashMap` ([#6741](https://github.com/horizon-rust/horizon/issues/6741)). Both were written again without OpenJDK's sources: the math from Sun's fdlibm C sources, the `HashMap` from a description of its behaviour. [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md#code-removed-for-its-license) lists all three, for anyone holding an older version, and credits the code Horizon uses from other projects.

## Check it yourself

- **Read the code and its checks.** [The source](https://github.com/horizon-rust/horizon), [the checks on every pull request](https://github.com/horizon-rust/horizon/actions/workflows/ci.yml) and [the release builds](https://github.com/horizon-rust/horizon/actions/workflows/release.yml).
- **Compare the fingerprints.** Put a release's files and its `SHA256SUMS` in one folder and run `sha256sum -c SHA256SUMS --ignore-missing` (on macOS `shasum -a 256 -c SHA256SUMS --ignore-missing`, on Windows `Get-FileHash <file>` in PowerShell). Each file should say `OK`.
- **Check the signature.** Download a whole release into a folder, then from a clone of the repository run `cargo run -p horizon-release-sign -- verify --tag <tag> <folder>`. The public key is in `crates/horizon-release-sign/release-keys.txt`.
- **Build it yourself.** The README explains how to [build from source](native-client.md#run-from-a-checkout).
