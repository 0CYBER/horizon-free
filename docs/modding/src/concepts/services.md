# Server services

A power grid can listen to its machines without requiring every cable mod to know which
grid implementation the server installed. The library declares a [service key](#declare-a-key).
Exactly one mod can provide it. A machine asks the host for that service and calls it even
when one mod runs natively and the other runs as wasm.

A service belongs to the whole server. For storage on a specific machine, use a
[capability](capabilities.md). To persist data across server restarts, use
[attachments](attachments.md).

## Declare a key

In the `power` library, define an interface and key. Each method follows the
[extension rules](capabilities/own-capability.md#across-native-and-wasm-mods).

```rust,ignore
use mod_api::{Registrar, ServerHost, ServiceKey};

#[mod_api::extension]
pub trait Grid: Send + Sync {
    fn report_load(&self, host: &mut dyn ServerHost, watts: u32) -> u32;
}

pub const GRID: ServiceKey<dyn Grid> = ServiceKey::new("power:grid");

fn register_library(r: &mut dyn Registrar) {
    r.declare_service(&GRID);
}
```

Call `register_library` from the library's `Hooks::register`. The name must belong to
that mod's namespace. A second declaration refuses the load.

## Provide an implementation

The library or a [dependent mod](dependencies.md) calls `provide_service` during
registration. Here a meter remembers the largest load reported in the session.

```rust,ignore
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Default)]
struct Meter(AtomicU32);

impl Grid for Meter {
    fn report_load(&self, _: &mut dyn ServerHost, watts: u32) -> u32 {
        self.0.fetch_max(watts, Ordering::Relaxed).max(watts)
    }
}

fn register_meter(r: &mut dyn Registrar) {
    r.provide_service(&GRID, || Box::<Meter>::default());
}
```

The factory runs on first lookup. Every region shares this instance, so use thread-safe
state. It is available from `server_about_to_start` through `server_stopped`. Leaving a
world releases the instance even if a mod still has a handle. Starting another server
creates a fresh meter on demand. A region still finishing a call when the stopped
listeners return loses access to further service calls and scoped state at that point.

## Consume the service

An optional consumer handles a missing or disabled service.

```rust,ignore
fn peak_after_reporting(host: &mut dyn ServerHost, watts: u32) -> Option<u32> {
    let grid = GRID.get(host)?;
    Some(grid.report_load(host, watts))
}
```

If the machine cannot work without a grid, call `GRID.required(r)` during registration.
Horizon checks requirements after every mod has registered, so the provider can load
after the consumer. Two providers refuse the load and the message names them both.
A provider or requirement with a different interface for the same key is also refused.

Across targets, both mods compile the same interface and key without linking each other's
executable code. The game compares the trait name, method order, names and
[Wire layouts](wire-types.md). The object and its state stay on the provider's target.
Every call checks the session and both mods' switches. A call through an expired handle
returns the method's default value outside a transaction and aborts an open transaction.

## Scoped state

A library and its local addons can share a Rust value for the duration of a
server. For example, the `power` library can collect pending grid repairs.

```rust,ignore
use mod_api::{Registrar, Scoped, ScopedError, Server, ServerHost};

pub const REPAIRS: Scoped<Server, Vec<[i32; 3]>> =
    Scoped::new("power:repairs", Vec::new);

fn register_repairs(r: &mut dyn Registrar) {
    r.declare_scoped(&REPAIRS);
}

fn queue_repair(host: &mut dyn ServerHost, pos: [i32; 3]) -> Result<(), ScopedError> {
    REPAIRS.with_mut(host, |repairs| repairs.push(pos))
}
```

Call `register_repairs` from the library's `Hooks::register`. The library's
initializer runs on the first successful borrow. The server releases the value
after `server_stopped`. Starting another server gives it an empty repair queue.

The value needs `Send + 'static`. It can contain types without a Wire codec.
The closure holds an exclusive borrow, so finish the borrow before calling the
host again. If another region already holds the value, `with_mut` returns
`ScopedError::Busy`. An absent or switched-off library gives `ScopedError::Unavailable`.

An addon in the same native binary or wasm group can import the library's key.
Call `REPAIRS.required(r)` during registration to refuse a missing library or a
dependency across targets. A runtime borrow from another target, another wasm
group or with the wrong Rust type returns `ScopedError::NotLocal` with the key.
Use a [service interface](#declare-a-key) for calls across targets.
