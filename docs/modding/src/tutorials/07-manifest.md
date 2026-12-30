# Lesson 7: The manifest: capabilities and dependencies

Every Horizon mod ships as one `.hmod`: a zip holding a `horizon-mod.toml` manifest, the mod's `assets/` and
`data/` folders, and, for a code mod, its Rust source or compiled `mod.wasm`. In this lesson you read the
manifest and declare what your mod needs.

## The shared fields

`horizon-mod.toml` is the only source of the mod's id and version. Cargo's package name and version are not the
mod's identity. IDs are plain `[a-z0-9_]{1,64}` names, also used as resource namespaces:

```toml
id = "glowing_blocks"
name = "Glowing Blocks"
version = "0.1.0"
description = "A block that glows."
authors = ["you"]
api = "0.2"
side = "both"
capabilities = ["registries"]
```

- `api` is the content API version, checked for exact equality.
- `capabilities` names what the mod may do. `registries` lets it add blocks, items, mob effects or entity types.
  A mod without it cannot add registry entries.
- `side` is the installation the mod runs in: `"both"`, `"client"`, `"server"` or `"both_optional"`.
- Unknown fields refuse the manifest. The game names the field, so the fix is a typo away.

The whole schema is in [The manifest and the package](../reference/manifest.md).

## The three package shapes

| Shape | Files | Extra manifest |
| --- | --- | --- |
| Content only | `horizon-mod.toml`, `assets/`, `data/`, optional `icon.png` | none; nothing compiles |
| Native code | the above plus root `Cargo.toml` and `src/` | `[native]`: `game`, `horizon` (the exact build commit) and `mixins` pins |
| Wasm code | the above plus `mod.wasm` | `[wasm]`: `sha512` and `toolchain`, written by the build |

A mod carries native code or WebAssembly, never both. `icon.png` is optional: a square PNG, at most 512 × 512
pixels and 256 KiB encoded.

A native mod can opt into a few extra permissions in `[native]`, each off by default: `world_control` (open one
of the player's worlds from the title screen), `level_reset` (regenerate the vanilla dimensions) and `http`
(half of the permission to fetch URLs; the server admin must also list the hosts).

## Dependencies between mods

Declare dependencies in `horizon-mod.toml`, not `Cargo.toml`. Requirements use Cargo semver syntax and are
checked against each installed mod's `horizon-mod.toml` `version`:

```toml
[dependencies]
base_mod = "^1"
extra_mod = { version = "^2", optional = true }
```

- A missing required dependency, an incompatible installed version or a dispatch cycle refuses loading with the
  mods named. An absent optional dependency is ignored; an installed one must match its requirement.
- Detailed rows also accept `side`, `order` (`"after"`, `"before"`, `"none"`), `reason` and `url`.
- A code mod whose root crate calls another mod's functions guards each call with `mod_api::if_installed!`, so
  the same source works when the other mod is absent:

```rust,ignore
mod_api::if_installed!(host, extra_mod, {
    extra_mod::register_extra(host);
});
```

Do not define these dependencies or Cargo features yourself. The full rules are in
[Dependencies between mods](../concepts/dependencies.md).

## Load rules

`horizon-mod.toml` can also refuse or warn beside other mods, and order against them:

```toml
load_before = ["minimap"]            # their hooks run after ours when they are loaded

[incompatible]
old_lib = "<2"                       # refuse to start beside old_lib below 2.0

[discouraged]
shaders = { version = "*", reason = "Flickers with the water shader", url = "https://example.org/w" }
```

A matching incompatible mod refuses startup with the owner's reason and link; a matching discouraged mod loads
with a warning. A player can override a rule in `horizon-mods/dependency-overrides.toml`.

## Key ideas

- One `.hmod`, one manifest, three shapes: content, native, wasm.
- `id` and `version` come only from `horizon-mod.toml`.
- `capabilities`, `[dependencies]`, `load_before`, `[incompatible]` and `[discouraged]` declare what the mod
  needs and how it sits beside other mods.

## Next

- [Lesson 8: Registry keys](08-keys.md) — address blocks, items and effects by key.
- [The manifest and the package](../reference/manifest.md) — every field, rule and limit.
