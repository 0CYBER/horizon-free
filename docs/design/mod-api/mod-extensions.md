# Design: mods extending the mod API

This design for [arismoko/horizon#2339](https://github.com/arismoko/horizon/issues/2339)
covers how a library mod exposes behavior and data to other mods. The explicit `Wire`
derive, recursive layout identity and [extension capabilities](#mixed-native-and-wasm-mods)
support [mod hooks](#1-mod-hooks), [Part kinds](#2-mod-part-kinds),
[server services](#3-mod-services) and [code registries](#4-mod-registries-code-defined).
The book explains [how mods use them across targets](../../modding/src/concepts/dependencies.md#native-and-wasm-mods-depending-on-each-other).
The original proposals also cover additional scopes, client sync and saved data.

## Background at the start of the design

These already work, read from the code at `54bee0f608`:

- **Plain calls.** A dependent names the library under `[dependencies]` and gets its crate as a Cargo dependency. On native, every code mod is linked into one game binary (`launcher/src/native_mods/api.rs`). On wasm, a library and everything that depends on it form one **dependency group**: one shared memory, one shared table and one copy of each member (`horizon-mod-wasm/src/link.rs`). Two mods that share a library share its group (`groups()` in `horizon-mod-wasm/src/lib.rs`). Calls, statics, generics, trait objects and `Drop` inside a group are ordinary Rust (`crates/horizon-mod-wasm/tests/real_library.rs`).
- **Mod capability keys.** `CapabilityKey::<dyn ResourceHandler<Chemical>>::new("chemlib:chemical")`, providers through `Registrar`, lookups through `level.capability`. A provider whose handler type belongs to a mod is stored erased (`OwnProvider`, `parts/capabilities.rs`). On wasm, an erased `Arc<dyn Any + Send + Sync>` crosses as a group-scoped resource id. The group that made it gets it back, and any other group gets `wire::Unsupported::CROSS_GROUP` (`wire_resources.rs`, generator `wire/mod.rs` `ERASED`).
- **Hook machinery.** `horizon_mod_runtime::subscribers::Subscribers` builds per-hook lists once at install. Order is priority descending, then dependency order. It also tracks `receive_cancelled` and keeps a bitset for the "anyone listening?" test. `set_mod_enabled` and `mark_mod` handle the player's switch and crash attribution.
- **Typed slot keys.** `BlockKey(u32)` and the other slot keys are backed by `horizon_mod_runtime::registry_keys::Names`: requested at load, then resolved to slots.
- **Attachments.** `AttachmentType<T>` on entity, player, block entity, chunk and level holders, with an optional codec, sync and copy-on-death (`horizon-mod-runtime/src/attachments.rs`). The Part instance state design ([arismoko/horizon#2328](https://github.com/arismoko/horizon/pull/2328)) makes this the only store for per-instance data.

**The fact:** a mod can name a library's types only if it depends on the library. On native it then sits in the same binary as the library; on wasm it sits in the same group. So within one target, a library-defined value never has to cross the Wire to reach the mods that can use it. The game's job is the part a library cannot do alone: names, ownership, refusals, ordering, the player's on/off switch, crash attribution, lifetimes tied to the server and its levels, and the Mods page. The payload stays in the caller's address space as an erased handle.

What breaks that fact is **mixed targets**: a native library with wasm addons, or the reverse. Those mods are in different address spaces, so anything shared has to go through the game. That case has its own section, and it is the only one that needs mod types to have Wire forms.

### Before the Wire derive

At that point the Wire transport served only the generated `mod_api` call tables.
Mods now use [the same derive](../../modding/src/concepts/wire-types.md) for shared
event and registry data. Trait calls use the layouts of their arguments and results.

## 0. `#[derive(Wire)]` for every type that crosses

Owner decision (2026-11-08): one derive in `horizon-mod-api-macros`, used by `mod_api`'s own types and by mods alike. `horizon-mod-api-gen` stops writing per-type `Wire` code and builds only the host call tables. There is no second mechanism. This section is the spec for that build. It comes before everything else in this note because mod hooks, registries and the mixed-target cases all depend on it.

### What the derive emits: the same bytes as today

The derive implements the existing trait (`crates/horizon-mod-vocab/src/wire/mod.rs`: `MIN`, `put`, `put_owned`, `take`). It copies the generator's rules from `wire/emit.rs` exactly, so no encoding changes:

| Shape | Bytes | `MIN` | `take` |
|---|---|---|---|
| Named record | each field's form, in declaration order, with no header | sum of the fields' `MIN` | inside `input.nested(…)` |
| Tuple record | each field's form, in order | sum of the fields' `MIN` | inside `input.nested(…)` |
| Unit struct | nothing | 0 | `Ok(Self)` |
| Enum with no payloads | `u32` LE of the case's **declaration index** (explicit discriminants are ignored, as today) | 4 | not nested; an unknown index is `WireError::Tag` |
| Enum with payloads | `u32` LE declaration index, then the payload fields in order | 4 | inside `input.nested(…)`; an unknown index is `WireError::Tag` |

- `put_owned` moves each field with `out.put_owned`, as the generator does, so resource fields hand over ownership.
- On a `#[non_exhaustive]` type the derive emits the same `_ => unreachable!` arm under `#[allow(unreachable_patterns)]`. Within the defining crate, `non_exhaustive` adds no case.

**Names.** Type names in this section are as of `54bee0f608`. D1, D2 and the golden test use the names as of D1's base. The restructure drops the `Native` prefix (106 renames, among them `NativeWorldEpoch`→`WorldEpoch`, `NativeTickId`→`TickId`, `NativeGoal`→`GoalSpec`, `NativeHeldItem`→`HeldItemSlot`, `NativeSpawner`→`SpawnSource`; the restructure PR carries the full table).

**Golden bytes.** These were taken from the current generated and hand-written impls at `54bee0f608` with a throwaway test, which was not committed:

| Value | Shape | `MIN` | Bytes |
|---|---|---|---|
| `Vec3 { x: 1.0, y: 2.0, z: -0.5 }` | record | 24 | `00 00 00 00 00 00 f0 3f 00 00 00 00 00 00 00 40 00 00 00 00 00 00 e0 bf` |
| `Direction::North` | enum (case 2) | 4 | `02 00 00 00` |
| `BlockStateId(7)` | tuple record | 4 | `07 00 00 00` |
| `Tag::Byte(5)` | enum with payload (case 1) | 4 | `01 00 00 00 05` |
| `Some(1u16)` | std, hand-written | 1 | `01 01 00` |
| `vec!["ab".to_string()]` | std, hand-written | 4 | `01 00 00 00 02 00 00 00 61 62` |
| `serde_json::json!(1)` | JSON string | 4 | `01 00 00 00 31` |

The first derive PR commits these as a golden test, plus one case per shape and per hand-written impl that becomes a derive. It runs against the generated impls first, then against the derive, so any byte change fails it.

**Nesting.** A derived record counts one `nested` level, exactly as the generated one does. A few hand-written impls that become derives (listed below) don't nest today. That changes no bytes; it only uses one more level of the shared 1040-level budget on those types. The budget is sized for 512 nested NBT levels, and `Tag` is already a generated variant enum.

### What the generator stops emitting, and what it keeps

**Stops:**
- **Value impls.** `emit::types` writes 532 of them at `54bee0f608`: 319 records, 128 enums without payloads, 74 enums with payloads, 3 tuple records and 8 matched as JSON. Of those, only 4 really are JSON: `serde_json::Value`, `serde_json::Map`, `ModelPart` and `MeshDefinition`.
- **The assertions for types it couldn't write.** There are 21 of them: `const _: fn() = || wire::<T>()`, for the slot keys, entity handles and attachment tokens. They become ordinary trait bounds (below).
- **The machinery behind them.** The `manual` scan that skipped hand-written impls; `Kind::Json`; the `kind()` / `reachable()` rules (`wire/ty.rs:635` onward) that read crate-visible fields from outside the type; and the use of `public_path` to name types. A derive sits on the type, in its module, with normal access to its fields. So the rule "a type with private fields needs a hand-written impl or is opaque" goes away.

**Keeps** (this is call-table plumbing, not a type's encoding):
- The `Arc<dyn Trait>` / `Box<dyn Trait>` resource impls for the exported traits and capability handlers (`emit.rs:109`, 70 traits × 2 plus `Any`). These come from the `EXPORTS` list, not from types.
- The constructors for borrowed records (`__wire_record_N`, 463 of them), and the `Put` impls with checked write-back for records that take appends, projections or views (3). These describe how a call's borrowed arguments cross and come back. That is a call-table concern.
- The guest and host call glue, the wasm coverage page, and `index.rs`. The index stays only to read trait signatures for the call tables. It stops resolving type definitions for owned value encodings only. It still reads the field definitions of the borrowed records whose constructors and `Put` impls it keeps.

The kept constructors and `Put` impls are generated at the API root, so after the restructure a field private to its module is invisible to them. The crate-visible-fields rule (`ty.rs:635`) therefore stays for those borrowed records and goes away only for value impls.

### Trait path, generics, borrowed types

- **Path.** The derive emits `::mod_api::wire::Wire`. Inside `mod_api` this resolves through the existing `extern crate self as mod_api`, so one expansion serves both. There is no `crate =` option.
- **Generics.** Each type parameter gets a `T: Wire` bound, as serde's derives add theirs. Today a generic type crosses only as JSON or not at all; with the derive it crosses structurally. Const generics pass through.
- **Lifetimes.**
  - A `&'static str` field works through the existing `Wire for &str`, which interns on read with the existing 256-byte / 4096-string limits.
  - `Cow<'static, str>` also already has a form.
  - Any other borrowed field (`&'a T`, `&'a [T]`) fails to compile with "`Wire` is for owned values; a borrowed record crosses as a call argument". Borrowed records stay with the call tables, as above.
- **Recursion.** `Tag` holds `Vec<Tag>`, and that works unchanged because `MIN` never recurses through a list (a list's `MIN` is 4). A record that holds itself directly can't exist in Rust, and one that holds itself through `Box` gets `Box<T>::MIN = T::MIN`. That is a const cycle, which the compiler reports. The generated code has the same limit today.

### Layout hash and versioning

- **A layout method on the trait, computed at run time.** `Wire` gains a hidden method `fn layout(visiting: &mut Vec<&'static str>) -> u64`. It is not a const: mod_api has recursion through more than one type (`Text` holds `TextContent` and `Vec<Text>`, and `TextContent` holds `Vec<Text>` and `Option<Box<Text>>`), so a const layout would fail with rustc's const-evaluation cycle. The derived method is FNV-1a over:
  - the type's **unqualified** name (not `module_path!`, so the restructure's moves change nothing and only a rename changes it);
  - its shape (record, tuple, unit, enum);
  - its field and case names in order;
  - each field's `F::layout(visiting)`.

  On entry it checks whether `std::any::type_name::<Self>()` is already in `visiting`. If it is, it returns a fixed "recursive" marker. If not, it pushes the name, hashes, and pops. The type name serves only as identity within the walk and is never hashed, so module paths still don't matter.
- **Layout follows the encoding, not the Rust spelling.** Types with the same bytes have the same layout:
  - one list kind for `Vec<T>`, `VecDeque<T>`, `Box<[T]>` and `Arc<[T]>`, hashed with `T::layout`;
  - one string kind for `String`, `Box<str>`, `Arc<str>`, `Cow<str>` and `&'static str`;
  - one map kind for `BTreeMap` and `HashMap`, with key and value;
  - one set kind;
  - `Box<T>` and `Arc<T>` transparent, the same as `T`.

  Every container hashes its kind, then its contents' `layout(visiting)`: element, key and value; all fields for tuples; element and `N` for `[T; N]`. That keeps the container's shape even when its element is recursive, so a change deep inside a `Vec<Option<T>>` still changes every hash above it. Leaf hand-written impls (numbers, `bool`, `char`, `()`, `Duration`, tokens) state a constant through a default method. Golden tests pin **bytes only**, never layout values, which are free to change when a type is renamed.
- **`WIRE_LAYOUT`.** It becomes the hash of the call tables' signatures (as now) plus the `layout` of every type in them, computed once at first use (`LazyLock`) in place of today's generated const. This replaces hashing the generator's `Def` debug strings. Any field change in any crossing type still changes it, and a mod built against another layout is still refused with `Refusal::Layout`.
- **A layout per type.** `cargo horizon-mod build` records the `layout` of each publicly reachable concrete type carrying a derive or hand-written `Wire` implementation in `layouts.json` at the package root. Its shape is `{"mod_id": {"crate::Type": "0123456789abcdef"}}`, including the mod dependencies it compiled against. A cached host probe computes these runtime identities for both build targets. Private types with no public path and uninstantiated generic declarations are not listed. A dependent on the other target that was built against another layout is refused at load, naming the mod and the first type whose layout differs.
- **No versioning inside the encoding.** There are no optional fields, defaults or version tags. A change means a rebuild, and the hash refuses a stale build at load. This is the clean-break rule applied to bytes.

### Always written, never added by the build

Owner decision (2026-11-09): the derive is always written on the type by hand. No build step adds it, whether `cargo horizon-mod build`, the staging pass or the generator.
- **`mod_api`.** Every public type carries `#[derive(Wire)]` or a hand-written impl, or else a `// no wire: <why>` line above it, in the style of `// exhaustive:`. A test in `tests/test_mod_api_boundary.py`, next to `test_every_public_type_is_non_exhaustive_or_says_why`, fails CI on a public type with neither. The derive PR makes every existing public type pass. Types that never cross, or that cross only through a call table's plumbing, get the reason line.
- **Mods.** A mod derives only the types it chooses to let cross. The keys for mod hooks and registries require a Wire form on both targets.

### A missing derive

Every place where a type has to cross, and that is known at compile time, is a trait bound. So a missing derive is a **compile error** that names the type:
- a field of a derived type, through the `out.put(&self.f)` bound;
- a parameter or return in a call table (the generator emits a bound check per signature type);
- a point record field (arismoko/horizon#2242's records are built from `mod_api` types);
- a mod hook's event and a mod registry's value: `ModHook` and `ModRegistry` require `E: Wire` / `T: Wire`. The bound costs nothing when nothing crosses, and it means a library's hooks and registries never have to refuse a cross-target addon.

`Wire` gets `#[diagnostic::on_unimplemented(message = "`{Self}` has no Wire form", label = "add #[derive(mod_api::Wire)] to it")]`.

A **refusal at load or registration** is left only where the type is decided at run time:
- a point on an engine function whose parameter has no API type, which is arismoko/horizon#2242's existing refusal naming the parameter (an engine type, not a derive question);
- a cross-target dependency whose recorded layout differs, refused naming the type.

### The trait stays unsealed

It has to be. The derive expands in the mod's crate, so the impl lives there, and a sealed trait would need a public, hidden seal, which seals nothing. Leaving it open is safe for three reasons:
1. `Wire` is safe code, so an impl can't cause memory unsafety. `Reader` itself checks lengths, UTF-8 and the depth of what `nested` wraps, but tag validation and calling `nested` are each impl's job: a hand-written impl can skip them. That is why the trust boundary is the **host's decoding**, not `Reader`.
2. Everything the game decodes is a `mod_api` type, a std type or an engine mirror, decoded by `mod_api`'s own impls (derived or hand-written in `mod_api`, never by a mod). Orphan rules stop a mod from implementing `Wire` for a `mod_api` type or an engine type, so the host always decodes `mod_api` values with `mod_api`'s own impls.
3. The game never decodes a mod's type. It forwards the bytes and compares the layout hash.

A mod may still write an impl by hand, for a type with invariants. It must then implement `layout` itself: the method has no default for compound types, so the derive PR's switch provides every impl in one go.

With this change, the parts of `mod_api::wire` a mod uses (`Wire`, `Reader`, `Writer`, `WireError`, the derive) become documented API. The transport (`INIT`, `RELEASE`, resources, `wire_guest`) stays hidden.

### One attribute: `#[wire(via = T)]`

Many hand-written impls exist only because the type is built through a checked constructor from a simpler form. `#[wire(via = String)]` encodes `T::from(&self)` and decodes through `TryFrom<T>`, mapping a failure to `WireError::Invalid("<type>")`. Its bytes and layout are `T`'s. Only the conversion is bounded (`T: Wire`, `T: From<&Self>`, `Self: TryFrom<T>`), not the type's own parameters. A failed `TryFrom` inside a record stops the outer decode with `Invalid`. This is the same derive, not a second mechanism, and it keeps validation at the boundary that owns it (the owner's coding rules). A JSON form is not an attribute: the 4 JSON types keep hand-written impls (below), so no type changes its encoding.

### Migrating the existing impls

| Where | Count | Becomes | Why |
|---|---|---|---|
| `wire.rs`: numbers, `bool`, `char`, `()`, strings, `Option`, `Result`, lists, sets, maps, arrays, tuples, `Duration`, `&str` | 23 | **stay hand-written** | foreign std types, the base the derive builds on |
| generated: `serde_json::Value`, `Map` | 2 | **move to `wire.rs` by hand** | foreign types; JSON string form kept byte for byte |
| generated: `ModelPart`, `MeshDefinition` | 2 | **hand-written JSON impls** beside the types | keeps their bytes; a structural derive later would be a deliberate layout change |
| generated: other value types | 528 | **`#[derive(Wire)]`** on the type | the rules above |
| `wire_types.rs`: `Transaction`, `TransactionSeal` | 2 | **stay hand-written** | game-issued tokens: a transaction's write token (`u64`), and a seal's write and close tokens; the game checks them on every use (arismoko/horizon#2424) |
| `wire_types.rs`: `LoadedMods`, `RegistrationContext` | 2 | **stay hand-written** | zero-byte lent tokens: the receiver rebuilds its own token. Boundary policy, not a layout |
| `wire_types.rs`: `OwnProvider`; `wire_slots.rs`: `Id` | 2 | **stay hand-written** | resource handles (group-scoped ids, the `Unsupported` marker) |
| `wire_types.rs`: slot keys (9 `u32`, `UnresolvedFluid` `u64`) | 1 macro | **stay hand-written** | the host checks each slot with `from_slot`; the guest carries it unchecked, which differs by target |
| `wire_types.rs`: field-by-field handles and values with plain constructors (`WorldEpoch`, `TickId`, `EntityRef` and the 9 entity handles, `LevelRef`, `ChunkRef`, `GlobalPos`, `Corners`, `PackageKind`, `Side`, `PackageInfo`, …) | ~35 | **derive**, after checking the field order matches the hand impl's `put` order | same bytes. `PackageKind`/`Side` return `WireError::Tag` in place of `Invalid` for an unknown case, a different error with the same refusal |
| `wire_types.rs`: impls whose `take` validates or converts (`Identifier`, `LevelKey`, `ConfigPath`, `JavaString`, `BlockState`, `BlockStateRange`, `Components`, `ItemStack`, `StatePredicate`, …) | ~25 | **`#[wire(via = …)]`** where one simple form exists (`LevelKey`, `ConfigPath` via `String`); **hand-written** where `take` runs several steps (`ItemStack`, `Identifier` as two strings) | validation stays where it is |
| `attachment_query.rs`: `AttachmentHolder` | 1 | **derive** | already a declaration-ordered `u32` case plus payload |
| `attachment_query.rs`: `AttachmentWriteToken`, `AttachmentBatch` | 2 | **stay hand-written** | tokens with generation checks |
| `wire_patch.rs`: `RecordPatch` | 1 | **deleted by arismoko/horizon#2242** | — |

The first PR classifies every impl in a table in its description, with the golden test proving each "derive" row.

- **Tests that go:** `the_hand_written_wire_impls_are_tracked_sources` (it guards the `manual` scan, which goes away) and the generator's emit fixtures.
- **Tests that change:** `layout_includes_private_borrowed_shapes` hashes the call-table shapes it still owns.
- **Tests that stay:** the wasm coverage page (rendered from the generator when the book builds) and `coverage_page_is_well_formed` describe calls, which still cross, so they stay.
- **Crossing layouts:** `crossing.rs` is deleted by arismoko/horizon#2242. The `WIRE_LAYOUT` value changes once, in the derive PR, which is expected and refuses old wasm builds.

### PR plan for the derive

| PR | What | Size (estimate) | Depends on |
|---|---|---|---|
| D1 | **One PR, in order:** (1) the golden byte test, passing against today's generated and hand-written impls; (2) the derive in `horizon-mod-api-macros` (shapes, `MIN`, `put_owned`, `non_exhaustive`, generic bounds, `via`, `layout`), the `layout` method on the trait with std layouts composed by encoding, `on_unimplemented`; (3) `mod_api` switched: `#[derive(Wire)]` on the 528 types, the hand-impl migration above, the generator stripped to call tables, `WIRE_LAYOUT` from `layout`, the golden test passing unchanged. `layout` has no default for compound types, so the derive can't land without every impl providing it: one PR, not two. Ordered before the restructure, as api-scaffold confirmed: the mover carries `#[derive(mod_api::Wire)]` with each item, and `::mod_api::wire::Wire` still resolves after `wire.rs` becomes `wire/mod.rs`. | ~2,200 changed, mostly one-line attributes; generator −1,000 | arismoko/horizon#2242 merged |
| D2 | Mods: documented `wire` API, per-mod layout in `cargo horizon-mod build` metadata, load refusal naming the type, a book page. | ~400 | D1 |

The restructure can be stacked on D1, or D1's attribute edits can be done inside the restructure's moves; api-scaffold and fork-lead decide which. Stages 2–6 of the plan below assume D1 has landed.

## 1. Mod hooks

### Contract

[Hooks owned by a mod](../../modding/src/concepts/mod-hooks.md) shows a tank library
declaring an event, an addon subscribing and the library deciding what to do with
the result. The key fixes the side and contract. The event implements `Wire`
and contains no resource handles. The registrar supplies the current mod id and
its place in dependency order. A failed registration rolls back its own
declarations and listeners.

| Point | Rule |
|---|---|
| Name | `<declaring mod id>:<path>`. `declare_hook` refuses a namespace other than the declaring mod's id, and refuses a second declaration of the same name, naming both mods. |
| Side | `HookServer`, `HookClient` or `HookBoth`, chosen by the key constructor. It fixes the host the listener gets (`&mut dyn ServerHost`, `&mut dyn ClientHost`, or `HostSide`), so a listener on the wrong side doesn't compile. |
| Contract | The catalog's four: `listen`, `cancel` (a `cancelled` field), `collect` (a `Vec` field listeners push to) and `replace` (an `Option` field, where the last writer in dispatch order wins, as the catalog's `out`). Using one set keeps a library's hooks reading like the game's. |
| Registration | Call `key.declare_hook(r)` or `key.listen(r, …)` during registration. Each calls the same object-safe registrar method. A mod may listen to the same hook more than once. Each listener gets a separate slot in `Subscribers`. Sealing refuses a listener with no declaration or with a different side, contract or event layout, naming the participants and types. |
| Order | Priority descending, then dependency order, then registration order within the mod. This is `Subscribers`' rule. |
| Cancellation | When a listener cancels, the listeners that follow are skipped unless they registered `receive_cancelled`. Those still run, see `cancelled`, and may clear it. `post` returns the outcome, and the poster decides what cancelling means. |
| Host and transactions | Listeners get the host the poster passed, so their writes run inside the poster's transaction (*every hook gets a `Host`*). |
| Who posts | Any mod that can name the hook. In practice that is the library and its addons. NeoForge doesn't restrict posting either. |
| Lifetime | Declarations and listeners are fixed when registration seals, and the order is resolved once. A mod the player switches off is skipped, through `mod_index_on`, as for catalog hooks. |
| Errors | A panic unwinds with the hook name and listener's mod id in the crash mark. A wasm trap stops its group. An unanswered listener or malformed reply aborts an open transaction. Nested posts share a depth limit of 32 across names and targets. Refusing a deeper post logs the hook name and returns `ModHookError::Unanswered`. |

**Points.** Under arismoko/horizon#2242 a point is a hook named by an engine function path, with a generated record. A mod hook is a hook named by a mod identifier, with a record the mod writes. Both use the same listener shape, contracts, order, switch and refusal style. The one difference is registration. Points are declared in `[[inject]]`, because the game fills compiled slots at load without source. Mod hooks are registered in code. Across targets, each mod compiles its own copy of the event type and key. `[[inject]]` applies only to engine API points, never to a mod's own hooks or functions, so `[[inject]] at = "chemlib:tank_filled"` is not a supported way to listen (question 2).

### On wasm

The game owns one dispatch list for every target. The generated Registrar call takes
a listener as an erased callback. Posting goes through the host's provider table
and lends it the server or client host for that call. The game passes event bytes
to the listeners in turn, carrying each change and cancellation into the next call.
A callback can post another hook, including one in its own wasm group. The initiating
mod decodes the final answer. Each target supplies the event's type and Wire code.

### NeoForge

A NeoForge library defines `class TankFilledEvent extends Event implements ICancellableEvent` and posts it with `IEventBus#post`, on `NeoForge.EVENT_BUS` or its own bus. Listeners set `priority` and `receiveCanceled` on `@SubscribeEvent` or pass them to `IEventBus#addListener(priority, receiveCanceled, eventType, consumer)`. Sources: public docs and javadoc only, namely the [events guide](https://docs.neoforged.net/docs/concepts/events/) (labelled 26.1) and the event bus javadoc (`IEventBus`, bus 8.0.5). 26.3 equivalence is **unverified**. Differences: NeoForge has five `EventPriority` steps where Horizon uses `i32`, as catalog hooks already do. NeoForge dispatches by event class where Horizon uses a declared name, because a name can be refused, shown and checked for type agreement. A Java listener for an event nobody posts is silently never called, while Horizon refuses it.

### Cost when unused

`listened(host)` looks up the name and signature and checks for an enabled listener.
On wasm this crosses to the game. A post with no enabled listeners skips event
encoding and callback delivery. A game with no mod hook registrations has no lists.

## 2. Mod Part kinds

[The implemented contract](../../modding/src/concepts/parts.md#library-defined-part-kinds)
covers the six existing holder types on the server. A library declares a `PartKind<dyn Trait>`
with `PartScope`, add-ons use `attach_part` with a `PartTarget`, and `visit` borrows each
implementation for one callback. The game resolves ids and block or item tags to `PartHolder`
keys at world open and reload. Custom registry scope is still a proposal.

### Proposed contract

A Part kind is a trait the library defines, plus a name, plus what its parts attach to. Addons implement the trait and attach it. The library asks the attached parts at its own moments.

```rust
pub trait Reactor: Send + Sync + 'static { fn react(&self, host: &mut dyn ServerHost, input: &Chemical) -> Option<Chemical>; }
pub static REACTORS: PartKind<dyn Reactor> = PartKind::new("chemlib:reactor", Scope::BlockEntityType);
// chemlib: r.declare_part_kind(&REACTORS);
// addon:   r.attach(&chemlib::REACTORS, Target::id("addon:fusion_chamber"), FusionReactor);
// chemlib, at its moment:
for reactor in REACTORS.parts(host, block_entity_type) { … }
```

| Point | Rule |
|---|---|
| Name | Namespaced by the declaring mod, declared once, with the same refusals as hooks. |
| Scope | What a part attaches to. It can be one of the holder kinds Parts use today (block, block entity type, item, entity type, fluid, menu type) or a mod registry (section 4), such as `Scope::Registry(&CHEMICALS)`, for behaviour attached to a chemical. Attaching to an id of the wrong kind, or to an id that doesn't exist, is refused, naming both. Note that `capability()` today returns silently for an unknown block entity type. |
| Targets | An id or a tag. Tags are resolved by each game at world open and on `/reload`, as built-in parts are, into a table keyed by slot. |
| Multiplicity | One part of each concrete type per kind and thing, the existing `insert_part` rule and message. Different mods' parts on one thing are all kept. |
| Order | Dependency order, then registration order within a mod, as `Attached` keeps it. |
| Contract | The library's own. `parts()` yields the parts in order, and the library decides whether all of them run, the first answer wins, or anything else. Part kind methods are part of the library's API: a pipe library's `PipeAttachment` trait is the library's to define and evolve. |
| State | Parts are shared behaviour. Data for each instance lives in attachments, as arismoko/horizon#2328 proposes. |
| Lifetime | Attached during `register` and frozen when it seals. The resolved table is rebuilt at world open and on `/reload`, and an iterator never outlives the call it was made in. |

A Part kind and a capability key share storage but answer different questions. A capability is "who answers this, from this side", with the first answer winning and possibly a default from the game. A Part kind is "every behaviour attached to this thing". Both should be built on one erased parts table (`Attached<dyn Any>`), not two. Whether `CapabilityKey` becomes a Part kind with a context is question 3.

### On wasm

The game keeps a single ordered list per kind and holder. Each implementation uses the
`#[mod_api::extension]` identity and handler path described below. A visit takes one entry
at a time through the game, so it can stop early and see which mods are enabled. A call
checks that the handler still belongs to the current game table before entering its owner.

### NeoForge

There is no first-class counterpart, and arismoko/horizon#41's Parts are already a fork addition. On NeoForge, a library that wants addons to attach behaviour to its blocks (say, filters and upgrades that fit into a pipe) defines its own interface and its own lookup table for it. Capabilities (`BlockCapability.createSided` plus `RegisterCapabilitiesEvent`, in the public [capabilities guide](https://docs.neoforged.net/docs/inventories/capabilities/), labelled 26.1) are the platform's nearest mechanism, and they map to `CapabilityKey`. Horizon gives every library the same table, the same refusals and tag resolution in place of hand-rolled maps.

### Cost when unused

Without a declaration there are no attachments to resolve. A visit with no enabled
implementations ends on the first lookup. Tag expansion runs at world open and reload.

## 3. Mod services

[Server service interfaces and scoped state](../../modding/src/concepts/services.md)
are implemented. Level and client lifetimes remain proposals.

**Scoped state.** A process-wide manager in a static outlives the world and can
mix the client and server in single player. A `Scoped` key lets the server own
a library's local Rust value.

```rust
pub const NETWORKS: Scoped<Server, Networks> = Scoped::new("chemlib:networks", Networks::default);
// In the library's registration hook
registrar.declare_scoped(&NETWORKS);
// In a server hook
NETWORKS.with_mut(host, |networks| networks.rebuild())?;
```

| Scope | Created | Dropped | Reached through |
|---|---|---|---|
| `Server` | on first use after `server_about_to_start` | after `server_stopped` | `ServerHost` |
| `Level` | on first use in a loaded level | after that level's `level_unload` | `ServerHost` plus `LevelRef` |
| `ClientSession` | on first use after the client logs in | after `ClientPlayerNetworkEvent.LoggingOut` | `ClientHost` |

- **No new lifecycle callbacks.** A library that wants to act at a scope's start or end listens to the existing hooks named in the table (one hook per moment).
- **Not saved.** Saved data goes through attachments. A level-scoped state saves through `AttachmentType` on `AttachmentHolder::Level`, which is NeoForge's `SavedData` on a level. Server-wide saved data has no holder today; question 4 asks whether to add `AttachmentHolder::Server`. A service keeps runtime state (graphs, caches, indexes) and rebuilds it from attachments when its scope starts.
- **Threads and types.** `with_mut` borrows both the server host and a `T: Send + 'static` for one call. Regions share the value. A second simultaneous borrower gets `ScopedError::Busy`.
- **Names.** Server services and scoped state share one namespace. The declaring mod owns the key and supplies the initializer. A consumer can require a key at registration, which refuses cross-target dependencies by name.

**Service interfaces.** For the server scope, the API mod declares its `ServiceKey<dyn EnergyGrid>` with `r.declare_service(&GRID)`. One implementing mod calls `r.provide_service(&GRID, factory)`. Consumers can depend only on the API mod and call `GRID.get(host)` for a typed proxy. A retained proxy works only during the same server session.

- A second provider is refused at load, naming both mods.
- With no provider installed, `get` returns `None`. A consumer that requires the service says so with `ServiceKey::required`, and it is then refused at load naming the key, not left to fail at run time.
- The provider owns one instance per server, shared by that server's regions.

Whether a provider may replace another one (an optimisation mod taking over a library's default) is question 5.

### On wasm

For a server service, the game keeps one handler per provider and session. A wasm implementation stays in its group, with the game keeping its resource handle until the server stops.

Scoped state uses the existing erased capability transport. Each server holds
one resource per requested key. Only the owning wasm group can recover a guest
resource, and only the declaring Rust type can borrow it. At server stop the
host releases its handle. The guest drains pending releases before its next call,
even when the next call belongs to a different server.

### NeoForge

NeoForge has no service type. Libraries combine Java `ServiceLoader` (an API jar with one implementation found at run time), `InterModComms` messages at load (`InterModEnqueueEvent` and `InterModProcessEvent`), `SavedData` (`SavedDataStorage#computeIfAbsent` on `ServerLevel#getDataStorage`, or `MinecraftServer#getDataStorage` for data not specific to a level) and data attachments on levels. Sources: public docs only, namely the [events guide](https://docs.neoforged.net/docs/concepts/events/), [saved data guide](https://docs.neoforged.net/docs/datastorage/saveddata/) and [attachments guide](https://docs.neoforged.net/docs/datastorage/attachments/), all labelled 26.1. Scoped state plus attachments covers `SavedData`. `ServiceKey` covers the `ServiceLoader` pattern, and adds a load-time refusal for two providers or a missing required one where Java just picks one. IMC isn't needed, because dependents call the library directly in dependency order.

### Cost when unused

Without providers or scoped keys there is no session allocation. A server with providers keeps a sorted directory and creates each instance on first lookup. Each method call checks the session and slot before forwarding its Wire arguments.

## 4. Mod registries (code-defined)

The [server-side API](../../modding/src/concepts/registry-keys.md#server-side-code-registries)
implements declarations, owned names, typed slots and sealed readers across native and wasm.
Each reader holds its own decoded table, so reads need no call across targets.
The sketch below describes the original proposal. The implemented API returns a
`ModRegistryReader<T>` and uses `ModRegistryEntry<T>` for a typed slot. The sync,
tags, defaults and save integration below remain proposals.

### Contract

```rust
pub static CHEMICALS: ModRegistry<Chemical> = ModRegistry::new("chemlib:chemical");
// chemlib: r.declare_registry(&CHEMICALS, RegistryOptions { sync: RegistrySync::Names, default: Some("chemlib:empty") });
// addon:   let PLASMA: RegistryEntry<Chemical> = r.register(&CHEMICALS, "addon:plasma", Chemical::gas(0xff00ff));
CHEMICALS.get(PLASMA) / CHEMICALS.by_name("addon:plasma") / CHEMICALS.iter()
```

| Point | Rule |
|---|---|
| Registry name | Namespaced by the declaring mod, declared once (refused otherwise, naming both). It shares one key space with the game's registries and with arismoko/horizon#2332's data-pack registries, and a collision with either is refused. |
| Entries | Named in the registering mod's own namespace, which is refused otherwise, as arismoko/horizon#2332 proposes. A duplicate entry name is refused, naming both mods. `register` returns a typed `RegistryEntry<T>` slot key, the same kind of key as `BlockKey`. |
| Order | Dependency order already makes the library's `declare_registry` run before any dependent's `register`, so one registration phase is enough. NeoForge registers a new registry in `NewRegistryEvent` and its entries afterwards through `DeferredRegister` or `RegisterEvent`; Horizon's declared dependency order makes that second phase unnecessary. |
| Freezing | The registry is frozen when registration seals. After sealing, the library builds its derived tables in a listener of the first lifecycle hook after registration. Which hook that is, and whether it needs a dedicated "registries frozen" hook with no NeoForge name, is question 6. |
| Slots | Fixed when registration seals and local to the session. Saves store names, never slots, as arismoko/horizon#2332 requires. A save naming an entry that is no longer registered follows arismoko/horizon#2336's quarantine rule. |
| Clients | With `RegistrySync::Names`, the server sends name→slot during configuration and the client remaps, as NeoForge's `sync(true)` does. Values aren't sent: both sides ran the same code. A client missing the declaring mod is refused at join with the registry named. `RegistrySync::None` registries are server-only. |
| Tags | `data/<ns>/tags/<registry ns>/<registry path>/…`, through the existing tag loader. Part kinds (section 2) can target these tags. |
| Data packs | A code registry has no entries from data packs. A registry whose entries come from data is arismoko/horizon#2332's. arismoko/horizon#2332 entries may refer to code-registry entries by name, resolved on the game side. |

### On wasm

The game checks names, slots, ownership and value layouts. Each contributor encodes
its values at registration. At seal the game delivers the full ordered table to every
registered reader. Once all readers have decoded their entries the game tells them to
publish the tables. Subsequent reads stay in the reader's own address space.

### NeoForge

`new RegistryBuilder<>(key)` with `.sync(true)` (integer id syncing) and `.defaultKey(…)`, built and registered in `NewRegistryEvent`. Entries come from `DeferredRegister.create(registry, modid)` or `RegisterEvent`. Sources: public docs only, namely the [registries guide](https://docs.neoforged.net/docs/concepts/registries/), labelled 26.1. 26.3 is **unverified**. Differences: there is one phase in place of two, for the reason above. Entry namespaces are enforced. A missing client mod is refused by registry name.

### Cost when unused

A registry stores a table for each reader. Cloning a reader shares its table. A read
by slot is an index and a name check. No table is sent during client configuration.

## Mixed native and wasm mods

Native and wasm mods can't call each other's functions: they live in different address spaces. **Implemented (horizon-rust/horizon#27537, first part):** a dependency across targets loads and is never linked. A wasm mod may list a native mod under `[dependencies]` and the reverse. The wasm loader's `groups()` leaves a native dependency the game runs out of the group and refuses the dependent (`MissingDependency`) when it doesn't run; the launcher's native build leaves a wasm dependency out of the Cargo graph; `cargo horizon-mod build` links no declared mod that isn't a wasm member and refuses a native mod's crate as a wasm mod's Cargo dependency, naming it. The game's joint resolution of both targets checks the version and orders the library first, a native mod whose library is missing, too old or refused at load is refused by name (and so are the wasm mods depending on that native mod), and a recorded layout mismatch is still refused, naming the type. The game forwards calls and data for the extension points below.

**Rule.** A library is loaded on exactly one target. An addon on the other target may still depend on it, but only through extension points that go through the game. It never links the library's code.

| Extension point | Across targets |
|---|---|
| Plain calls, statics, generics | **Refused at load** with "chemlib is a native mod; wasm mod X calls its code". On wasm this is an unresolved library symbol, which `link.rs` already refuses, with a better message. On native it is a link error at build time. |
| Mod hooks | **Work**: the event type always has a Wire form, since `ModHook` requires `E: Wire` (section 0). The game forwards the encoded event between the poster's target and the listeners on the other one, and the listeners' changes come back. Order and cancellation follow one merged list. |
| Mod registries | The game assigns names and slots. Each `ModRegistry<T>` reader decodes its own copy of the `T: Wire` entries at registration seal. |
| Part kinds | A library visits implementations on any of the six existing holder types through an `#[mod_api::extension]` trait. |
| Server service interfaces and capabilities | With `#[mod_api::extension]` the game checks identities and forwards encoded calls. |
| Scoped state | `Scoped<Server, T>` stays in the declaring native binary or wasm group. A refused cross-target borrow names the key. |

**Wire forms for mod types** come from the derive in section 0. Each mod with crossing types has its own layout hash, so a stale cross-target build is refused at load naming the type. The game never decodes a mod's type; it forwards bytes and compares hashes.

**What a cross-target addon compiles against.** The library can publish a crate
containing only its types, keys, traits and Wire derives. An addon may also write
its own matching copy of the interface. The package dependency names the library
so the game can order and validate the two mods without linking them.

### Capabilities across targets: `#[mod_api::extension]` (horizon-rust/horizon#27537, second part)

This is stage 7 for capabilities, the one a real library needs now (an AE2 add-on, wasm, using Mekanism's chemical capability, native). It needs none of stages 1 to 6: a capability's names, order, owner and refusals are the game's already, and only the handler's calls have to cross.

```rust
// the library (or a types crate both mods depend on)
#[mod_api::extension]
pub trait ChemicalHandler: Send + Sync {
    fn tanks(&self, host: &mut dyn ServerHost) -> usize;
    fn insert(&self, host: &mut dyn ServerHost, tx: &Transaction, chemical: &str, amount: u64) -> u64;
    fn contents(&self, host: &mut dyn ServerHost, tank: usize) -> Option<ChemicalStack>; // ChemicalStack: #[derive(Wire)]
}
pub const CHEMICAL: CapabilityKey<dyn ChemicalHandler> = CapabilityKey::extension("mekanism:chemical");
```

| Point | Rule |
|---|---|
| Opt-in | `#[mod_api::extension]` on the trait, and the key made with `CapabilityKey::extension`, `ItemCapabilityKey::extension` or `EntityCapabilityKey::extension` (whose context `C` must be `Wire`; its layout is mixed into the identity). A key made with `new` stays as it is: its providers answer only their own target and group. |
| Methods | Each takes `&self`, then `host: &mut dyn ServerHost`, then arguments that are `Wire` values, `&T` of one, `&str`, `&[T]`, or an `Option` of those borrows; it returns a `Wire` value that is also `Default`. Anything else (generic methods, `&mut` arguments, other hosts, returned trait objects) fails to compile, naming the method. |
| What the macro writes | `mod_api::Extension` for `dyn ChemicalHandler`: the trait's identity (the protocol version `extension/v1`, its unqualified name, each method's name, and the Wire layout of each argument and return, in order), a proxy that implements the trait by encoding each call, and a server that decodes a call and makes it on a real handler. |
| Registration | A provider registered with an extension key is kept twice: as itself, so lookups on its own target and in its own wasm group still call it directly (no encoding, as today), and as a crossing provider (`BlockExtensionProvider`, `ItemExtensionProvider`, `EntityExtensionProvider`, whose entity context comes encoded) that gives the hidden `ExtensionHandler` (`call(host, method, args) -> Option<Vec<u8>>`, with `Some` for success even when the answer is empty and `None` for failure). These are exported handler traits, so they cross the boundary as a `mod_api` capability handler does (a host-held object for a native provider, a wasm handler for a wasm one). The provider enums get one `Extension` case for it, holding a derived record per kind (`BlockExtension`, `ItemExtension`, `EntityExtension`: the trait's name and identity, the provider as itself and its crossing form). It has no hand-written codec, so no existing call's codec hash moves, and the surface report can read its shape. |
| Lookup | Asked by a mod that can't take the provider as itself (the other target, or another wasm group), the lookup takes the crossing provider if its identity is the key's handler's. The handler it gets is the macro's proxy: each call is the method's index and its encoded arguments, served on the provider's target with the host of the call, and its encoded answer comes back. The game forwards bytes; it never decodes a mod's type. Order, `before_game`, the player's switch and a disabled provider follow the one list, as for any provider. |
| Identity | Two mods may each write the trait (a shared types crate, or the addon's own copy): what makes them one capability is the identity. Registering one capability name with two identities is refused as two handler types, naming both mods. A lookup whose handler's identity differs from a provider's passes it over and warns once, naming the trait and both mods. |
| A call that can't complete | The other target's mod stopped (a trap) or let go of the handler. Outside a transaction the call answers the return type's `Default`, and the stop is reported as for any wasm handler. In an open transaction it panics (`extension_unanswered`), as the handler's own panic would on one target: `host.transaction` aborts as the panic passes, so a caller can't take the default for a no-op and commit what the provider wrote before it stopped. |
| Older mods | A mod built with an SDK before this one gets an `Extension` case as an own provider it passes over (`#[wire(since)]`), so nothing it does changes. |

[Part kinds](#2-mod-part-kinds) and [server services](#3-mod-services) use the
same handler protocol. The shared registrar records declarations and implementations
under their respective kinds, using the registering mod's identity and dispatch order.
A registration refusal restores the previous mod's entries. The game checks hooks
and required services before sending sealed registry tables to readers. The
[`extension_pair` fixture](../../../crates/horizon-mod-wasm/tests/extension_pair.rs)
exercises all four extension points and capabilities in both directions in one load.

## Staged PR plan

These are the original estimates. The implemented scopes are described above. The
shared registrar and installation table handle ownership, rollback and dispatch.
There is no separate install pass for each target.

| Stage | What | Size | Depends on |
|---|---|---|---|
| 0 | This note. | docs | — |
| D1–D2 | `#[derive(Wire)]`, as section 0's plan. **First.** | see section 0 | arismoko/horizon#2242; D1 before or with the restructure |
| 1 | (after D1) An erased table shared by owner, kind and name: the declare-once and namespace refusals, type-agreement checks, and the load-phase "resolved table" call into wasm groups. Ported onto it: `OwnProvider`, with the capability key plan's name/type refusals. | ~600 | the restructure (lands into `runtime`) |
| 2 | Mod hooks: `ModHook`, `declare_hook`, `listen`, the four contracts, `Subscribers` reused, the switch, crash attribution, the depth limit. Tests: a real wasm library and addon (`real_library` style) and the same source natively, covering order, cancel, `receive_cancelled`, a switched-off mod, an undeclared hook, type mismatch, and no listeners meaning no work. Sample: chem-api plus an addon listener in horizon-machine-sample. | ~900 | 1, and arismoko/horizon#2242 merged (shares listener shape and order code) |
| 3 | Mod registries: `ModRegistry`, slots through `Names`, sync during configuration, tags, saves by name. | ~900 | 1; coordinate the key space with arismoko/horizon#2332 |
| 4 | Part kinds on the shared table, including registry scope. | ~600 | 1, 3 (for registry scope) |
| 5 | Scoped state and `ServiceKey`; `AttachmentHolder::Server` if question 4 says yes. | ~600 | 1 |
| 6 | Mixed targets: cross-target dependencies that load without linking, with the refusals named (**done**, horizon-rust/horizon#27537), then cross-target hook forwarding and registry value reads over the derive's per-mod layouts. | ~300 + ~800 | D2, 2, 3; question 1 |
| 7 | Optional: `#[mod_api::extension]` cross-target trait calls. | large | 6; an owner decision |

The modding book links each extension point from [Dependencies between mods](../../modding/src/concepts/dependencies.md).

## Open questions for root

1. **Mixed targets.** Should the package model give stateless types crates an explicit role? Both targets already support shared interfaces through the game.
2. **Mod hooks use code registration.** A library mod publishes its own hooks and functions; `[[inject]]` applies only to engine API points, never to mod functions.
3. **Capability keys and Part kinds.** Should `CapabilityKey` be merged into `PartKind` (a part kind with a context and first-answer lookup)? Recommendation: keep NeoForge's name and API for capabilities and share only the storage.
4. **Server-wide saved data.** Should `AttachmentHolder::Server` be added for state that belongs to a server and not a level? NeoForge's public saved data guide attaches such data to `MinecraftServer#getDataStorage`.
5. **Replacing a service provider.** May a mod override another mod's service provider? Recommendation: no, refuse two providers, until a concrete case exists.
6. **The "registries frozen" moment.** Which existing hook is the first after registration seals? If none fits, a Horizon-only hook is needed.
8. **`#[wire(via = T)]`.** Is one conversion attribute on the derive acceptable? The alternative is keeping about 25 more impls hand-written.
