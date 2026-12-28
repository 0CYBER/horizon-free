# The mod's crate

The root `Cargo.toml` and `src/` form the mod's crate. It depends on `horizon-mod-api` (lib
`mod_api`), never directly on the game. The launcher supplies the pinned SDK and declared
[mod dependencies](../../concepts/dependencies.md).

**Registry dependencies belong to the mod.** A mod may use crates.io packages that the game does
not use, or different versions of packages the game uses. Each package must have an exact version
and SHA-256 checksum in the mod's registry dependency lock, stored as `Cargo.lock` beside its
`Cargo.toml`. Keep this file in version control and include it in the mod package. Changing it
changes the native build's cache identity.

Generate it explicitly after choosing your registry dependencies:

```sh
horizon-launcher native-lock path/to/mod
# To deliberately resolve fresh pins and replace an existing lock:
horizon-launcher native-lock path/to/mod --update-lock
```

The launcher consumes this **registry dependency lock** during staging. Ordinary Cargo may not
resolve the original pinned SDK declaration offline. The command creates an inert copy
of the manifests, removes only SDK dependencies naming the exact pinned Horizon repository and
revision, and resolves registry metadata. It does not copy or execute mod sources, build scripts
or proc macros. It does not modify the original manifests or Cargo configuration. Existing pins
are not replaced without `--update-lock`; a refused input leaves the existing lock untouched.
A starter that uses only the launcher-owned SDK does not need registry pins until it adds a
registry dependency.

Builds consume an existing lock; they never silently generate it or repin a missing dependency.
The launcher may resolve registry **index metadata** online using the staged workspace's real
requirements, aliases and features. Before fetching crate archives, every resulting identity,
checksum and dependency must be accounted for by the supplied locks. Cargo checks downloaded
archives against those checksums. The remaining build runs **offline**.

If two mods lock different patches of a private crate, Cargo can use one version for both.
For example, mods locked to `1.2.3` and `1.2.4` that both ask for `1.2` can share `1.2.4`, but
cannot pick up an unpinned `1.2.5`. This also applies to dependencies of those crates. An installed
mod must actually use the selected version in its lock, including any dependencies its features
add. The launcher leaves the original files alone. Cargo can build separate versions such as
`1.x` and `2.x` together, but cannot satisfy both `=1.2.3` and `=1.2.4` from crates.io in one
build. In that case the authors need to allow a common version and refresh their locks.

The game's locked packages, checksums and dependency graph stay immutable. A different mod-owned
version may coexist where Cargo permits it. If a requested version would replace a game version,
the build refuses it rather than updating the game. A native library with conflicting providers
cannot be silently substituted: only on Linux, and only the SDK's own provider at its exact
crates.io version, may provide it again. The mod compiles its own copy of every registry package it uses,
so its features may differ from the game's: the edges they add must be in the mod's lock, and they
must not introduce unpinned packages or move a locked version.

Git dependencies other than the proven launcher-owned SDK declaration, alternate registries,
paths escaping the mod, linked dependency paths, `[patch]`, `[replace]`, and mod-owned Cargo source
configuration are refused. Local crates inside the mod are traversed without copying their code
into the registry resolver. Registry dependencies remain native code: their build scripts and
proc macros execute during compilation, and the resulting mod runs with your rights. Trust their
authors as well as the mod's author.

Before compiling these dependencies, the launcher shows how many registry crates the mod adds and
names the reachable build scripts and proc macros. Declining stops before any mod dependency is
compiled. Native-code permission is also required; downloading a checksummed crate
does not make its code trusted.

For native builds, Cargo compiles the mod's registry graph and the final wrapper
against immutable SDK binaries. Registry dependencies never cause an automatic source rebuild.
The SDK must include its locked graph and runtime native-library inventory; SDKs without
that information refuse registry builds. The launcher preserves the compiler/cache wrapper chain
and uses its pinned Rust compiler.

**SDK crate identities are not interchangeable.** A registry-built copy of a trait or type is not
the SDK's copy, even at the same version. For example, passing an SDK value implementing the SDK's
`serde::Serialize` to a registry-built `serde_json` can fail with Rust E0277. The launcher reports
that boundary; it does not replace either library or rebuild the game to hide it. Keep private
registry types behind your mod's API-facing values.

Runtime native libraries emitted by registry builds are collected only from managed build and
Cargo directories. Host-only build tools and proc macros are not packaged into the game. Conflicting
native providers or output filenames, escaping outputs, relative native search paths, and bundled
framework outputs are refused explicitly. System libraries remain system dependencies. These
restrictions do not trigger a source fallback. The mod's copy of the SDK's own provider (for
example `alsa-sys`, which binds the system's `libasound`) is kept only if both sides share one
shared library: each mod library the provider is linked into needs a `lib<name>.so*` soname for
each library the provider links, the prebuilt game needs the same soname, and that mod library
searches no folder the provider named. Otherwise it is refused after compiling: a provider that compiles or bundles a
native library (such as `ring`), a static link, or a game whose own copy is static. A provider
whose `links` names no library (such as `rayon-core`) is kept, with its own state beside the
game's.

On Linux, no file a build installs beside the game may stand in for a system library the game
loads: a file named as, or with the soname of, a library the game needs and doesn't ship (such
as another dependency's bundled `libasound.so.2`) is refused, because the game's folder comes
before the system's when libraries are looked up.

## Local crates

A mod may split its code into local crates inside its folder, under `src/` (the package carries only `.rs` and
`.toml` files there), joined to the root crate by path dependencies. Their manifests follow the same rules, and
none of them may hold `[workspace]`. A local crate may depend on `horizon-mod-api` and `horizon-mod-points` itself,
naming the mod's one SDK copy from its own folder:

```toml
# src/engine/Cargo.toml
horizon-mod-api = { path = "../../.horizon/sdk/api/crates/horizon-mod-api" }
```

The launcher takes that dependency out and compiles the crate against the pinned SDK's libraries, as it does the
root crate. Any other path to the SDK is refused under `E_SDK_SOURCE`, naming the path it expects. As in the root
crate, the SDK comes with its pinned features: asking for others (`features`, or `default-features = false`) is
refused under `E_NATIVE_FEATURES`. The SDK is always there, so a local crate can't make it `optional` either: no
feature can switch it off. A proc-macro crate runs on the build machine, where the SDK's libraries don't
link, so it may not name the SDK at all: keep the API calls in the crates its macros expand into.
`horizon-internals` is the root crate's alone: the facade is generated for the mod's crate. A mod with local
crates builds with Cargo against the SDK, the route registry dependencies take.

## Build restrictions

A mod's own build script is refused with `E_NATIVE_BUILD_SCRIPT`: ship generated source instead.
`E_NATIVE_FEATURES` refuses mod feature declarations and custom SDK feature requests; use the
pinned SDK's feature set. These restrictions do not prohibit the separately approved build scripts
of registry dependencies.

The launcher adds a small generated module to the crate's root, the library entry that the game
loads, and that module exports two `#[unsafe(no_mangle)]` functions. A crate root may say
`#![deny(unsafe_code)]`, which the module overrides for itself alone, but not
`#![forbid(unsafe_code)]`, which nothing can override: such a mod is refused by name before it
compiles.
