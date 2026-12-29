# Dependencies between mods

A mod can publish functions and statics from its root crate for another mod to call.
Declare dependencies in `horizon-mod.toml`, not `Cargo.toml`:

```toml
[dependencies]
base_mod = "^1"
extra_mod = { version = "^2", optional = true }
```

Requirements use Cargo semver syntax and are checked against each installed mod's `horizon-mod.toml`
`version`, not its Cargo package version. Content-only mods use these declarations to validate their
requirements and, by default, load their layers after dependencies. Code dependencies additionally require
API packages for the dependent and every installed dependency. Missing required dependencies,
incompatible versions and cycles refuse resolution with the mods named. An absent optional dependency
is permitted; an installed optional dependency must match its requirement.

The game leaves out a code mod whose required library is missing, refused or too old, native or wasm, with
every mod that needs it, content-only mods too. The log and the Mods page name the library and what to do, and
the game starts. A native mod that patches the game can't be left out: the game stops and names it.

Detailed rows also accept `side`, `order`, `reason` and `url`; see the
[complete manifest schema](../reference/manifest.md). Side filters the declaration by installation
before checking it: an integrated server is client, a dedicated server is server. `order = "before"`
or `"none"` changes listener/content dispatch, not compiler staging or actual imports.

The instance's `horizon-mods/dependency-overrides.toml` can drop a logical constraint/dispatch edge
or make it a warning. These overrides also cover ordinary dependency rows. This policy is a Horizon
addition: it cannot fabricate a code library or bypass native Cargo or wasm ABI/hash/toolchain checks.
A code dependency still links dependency-first or is refused by name. Selected content and loaded
native/wasm code share one rule resolver; warnings and every applied override appear on both affected
installed Mods rows, alongside any failed/off status.

The launcher adds a path dependency using the mod ID as the Cargo alias and the target's actual Cargo
package name. Optional dependencies also get a Cargo feature named exactly as their mod ID, enabled
only when that mod is installed. Guard calls with `if_installed!`, which builds the block only with
that feature and runs it only when the mod is installed, so the same source works when built to
`mod.wasm`, where the library is linked at load and an absent one's functions trap:

```rust,ignore
mod_api::if_installed!(host, extra_mod, {
    extra_mod::register_extra(host);
});
```

Do not define these dependencies or features yourself in `Cargo.toml`.
Public statics must use appropriate synchronization for shared and reentrant hooks; private state in
another mod's hook object is not exposed.

## Native and wasm mods depending on each other

A mod can depend on a mod built for the other target: a wasm addon on a native library, or a native
addon on a wasm library. Native and wasm code live in different address spaces, so such a dependency
is never linked: the addon can't call the library's functions or read its statics. It reaches the
library only through the game, and the dependency still means what it means within one target:

- the library must be installed in a matching version and turned on, or the addon is refused, naming it;
- the library's listeners, registrations and content come before the addon's (`order` applies);
- if the library doesn't load, the addon is refused with it ("its dependency ... didn't load"). A
  native addon that patches the game (mixins, bridges, state, loops) can't be left out once the game
  is built with it, so its refusal stops the start, naming it.

An addon can still use the library's blocks, items, fluids, tags, recipes and other content
by id. The game also connects these extension points across targets.

- A [capability](capabilities/own-capability.md#across-native-and-wasm-mods) can use a
  `mod_api` handler (items, fluids, energy) or a library trait marked `#[mod_api::extension]`.
- An addon can listen to or post the library's [own hooks](mod-hooks.md). All listeners share
  one order and see the changes and cancellation decisions of earlier listeners.
- A [server-side code registry](registry-keys.md#server-side-code-registries) accepts entries
  from either target. Each reader decodes the final values when registration seals.
- An addon can attach a [library-defined Part](parts.md#library-defined-part-kinds) to a block,
  block entity type, item, entity type, fluid or menu type. The library visits implementations
  in dispatch order.
- A [server service](services.md) lets mods call one provider's implementation for the whole
  server session. The provider keeps its state on its own target.

[Scoped state](services.md#scoped-state) stays in the declaring native binary or wasm
group. Requiring it across targets fails at registration and names the key. To offer
the same operations to other targets, publish a service interface.

List such a library under `[dependencies]` in `horizon-mod.toml` only. A wasm addon must not name a
native library's crate in `Cargo.toml`: that would compile a second copy of the library into the
addon, and `cargo horizon-mod build` refuses it, naming the library. A wasm addon may still depend
on a wasm library and a native one at once: it links the wasm one into its group as usual. The
launcher's native build leaves a wasm library out of the Cargo graph, so a native addon that names
the library's crate in code fails to compile with that crate unresolved.

Each mod compiles its own copy of the shared keys, types and interfaces. A types-only crate
can supply them to both mods. Mark Part and service interfaces with `#[mod_api::extension]`.
A library's types recorded in the addon's `layouts.json` must match the installed library's, or the
addon is refused, naming the type ([Wire types](wire-types.md)).

Hook listeners run in descending priority, then resolved dependency dispatch order, with dependency-order ties kept in bundle order. Mixin injection order remains
horizon-mixins' priority, mod ID, then injection ID for source splices. Function-slot listeners
instead use descending priority, dependency/registration order, then injection ID within a mod;
call-site listeners retain mod-ID tie ordering.
