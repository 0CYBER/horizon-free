# Native mods: building and shipping

A native mod is Rust source in a `.hmod`. The launcher compiles it on the player's machine, with its own pinned Rust
toolchain, against the selected prebuilt game. The pin in `[native]` records the original build.
[API-only source can move to a compatible build](../concepts/compatibility.md). The game itself is never
rebuilt for a mod: the mods are compiled and linked against that prebuilt game, and the instance then plays the
result.

Native mods and their build scripts can run with your computer account's permissions. The launcher asks
before building a group of mods for an instance, even if you allowed its members individually. It checks
the files that will be compiled. A changed file or a new group member needs another review, even when
the version numbers stay the same. The launcher also asks before compiling newly resolved registry
dependencies, build scripts or procedural macros. Cancelling a build leaves your mod selection intact.

On the command line, pass `--trust-native-code` to `horizon-launcher native-build` only after reviewing
the sources and dependencies. An unchanged build remembers the decision. Installed mods, a source folder
you supply and a server export have separate approvals. Revoke them in **Settings > Storage**.
For a sandboxed mod, use [WebAssembly](wasm-mods.md).

In the launcher's Mods browser, open a project and select a release under **Versions** to see
which builds it fits. Install and Update use the standard release rules. For a newly supported
release pair, choose the earlier package in **Versions** and confirm the version and source
Minecraft release. The launcher verifies that exact package before installing.
For the same release and the two original migration pairs, the launcher compares other builds in
the background. It downloads each candidate and compares
what it uses with that build's SDK, whose index and surface it fetches once (under 10 MB), then
tries older ones: up to 8 releases, and no more once 32 MB were read. It doesn't run the mod or change the
instance's version. A positive check still
needs a successful build. Content mods are checked by their declared API line, without a package download.

Within one game release and the two original migration pairs, when something your mod uses changed
or its package has no `uses.json`, only the compiler can tell whether it still
works. A mod that only uses the mod API is then shown as **Not tested with this game** and can be installed: the next
build compiles it, and when that fails, switches it off with a message, keeps the other mods, and doesn't offer that
release for that game again. A release that is known to fit is always preferred. A mod that changes the
game's own code (mixins, loops, internals) isn't tried: it is refused when that code changed.

## Checking what the API has, before you port

Before porting a mod, it is worth knowing which of the symbols it needs the
mod API already covers and which are gaps, rather than finding a missing hook
or host method one at a time while the port is under way. The hook catalog in
`crates/horizon-mod-vocab/src/hooks` and the host declarations in
`crates/horizon-mod-vocab/src/host` are the source of truth, and a small tool
reads both (plus the Part kinds hooks target) to answer the question:

```sh
python tools/mod_port_readiness.py --list          # the full catalog
python tools/mod_port_readiness.py --symbols needs.txt   # check a list
python tools/mod_port_readiness.py --mod /path/to/mod/src   # scan a mod's source
```

Each symbol is reported **available** (with the Horizon hook or host method to
use), **class-partial** (a bare event class with some covered methods),
**gap** (a hook need with no counterpart), or **n/a** (a vanilla/loader type,
not a hook). `--cover` lists the hook or host method to use; `--json` is
machine output; the tool exits non-zero when there are gaps. Hook
counterparts are the NeoForge/Fabric/Paper names a Java mod references, and
host methods are matched by their name, so a porter can check a mod's needs
against the API before writing code against a hook that does not exist.

The pages in this section follow a mod from its source to a player's game and a server:

<!-- section-pages -->

## Living knockback entry

`living_knockback` fires once per full-entry call, before resistance and motion changes.
The read-only `entry` is `KnockbackEntry::Short` when the short overload delegated the push,
otherwise `KnockbackEntry::Full`. To model doubling strength at both entries, double it
once, then double it again only on `Short`: an input of 0.4 becomes 1.6 for `Short`
and 0.8 for `Full`. There is no second hook dispatch. Two non-commuting listeners run
in dispatch order, each completing its rewrites before the next; this does not simulate
two separate passes over the listener list. Cancellation still leaves motion unchanged.

## Living death contract version 2

[`living_death` version 2](https://github.com/horizon-rust/horizon/blob/main/docs/native-mods.md#living-death-version-2) supplies
the accepted killing source and its captured weapon stack. Cancellation keeps the
health a listener leaves, suppresses loot, experience and death messages, and does
not heal the body. An unhealed cancelled body is removed at tick 20 without loot
or another death dispatch.

### Custom statistics

Declare custom statistic identities in `Hooks::register`, using the same
`Registrar` route for native and wasm mods:

```rust,ignore
fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
    registrar.register_custom_stat("steps").unwrap();
}
```

For a mod named `rewrite`, this declares `rewrite:steps` in
`minecraft:custom_stat`. An explicit `rewrite:steps` or another manifest-owned
namespace is also accepted; `minecraft`, foreign namespaces, malformed IDs and
duplicates are refused. Ignoring the returned `Result<(), String>` does not
bypass installation failure. A mod's explicit registration refusal rolls back
its declarations, and the installed inventory freezes before worlds open.

These declarations populate the integrated command/statistic inventory and
append after vanilla's IDs in LAN and client built-in registry reads, preserving
vanilla IDs. Servers declaring custom statistics require Horizon clients with
the same ordered statistic inventory; configuration rejects mismatches before
play. Register the target before rewriting an award to it; an arbitrary
identifier alone does not register a statistic.

`/scoreboard objectives add steps minecraft.custom:rewrite.steps` creates an
objective for this registered counter.
