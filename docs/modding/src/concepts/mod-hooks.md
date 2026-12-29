# Hooks owned by a mod

A tank library can let addons change the amount entering a tank or cancel a fill.
The library chooses where to post the event and what to do when it returns.
A native library and a wasm addon can participate in the same post, in either direction.

## Declare the event

Use an owned [Wire type](wire-types.md) and a full name in the declaring mod's own namespace.
This example belongs to a mod with id `tanks`.

```rust
use mod_api::{Flow, Listen, ModHook, ModHookError, Registrar, ServerHost};

#[derive(mod_api::Wire)]
pub struct Fill {
    pub amount: u32,
    pub cancelled: bool,
}

pub static FILL: ModHook<Fill> =
    ModHook::<Fill>::server("tanks:fill").cancellable(|event| event.cancelled);

// Call from the library's Hooks::register.
fn declare(r: &mut dyn Registrar) {
    FILL.declare_hook(r);
}

// Call from an addon's Hooks::register.
fn subscribe(r: &mut dyn Registrar) {
    FILL.listen(r, Listen::priority(10), |_host, event| {
        if event.amount > 1_000 {
            event.cancelled = true;
        }
    });
}

// The library calls this before it commits the fill.
fn accepted(host: &mut dyn ServerHost, amount: u32) -> Result<u32, ModHookError> {
    let mut event = Fill { amount, cancelled: false };
    if FILL.post(host, &mut event)? == Flow::Cancel {
        return Ok(0);
    }
    Ok(event.amount)
}
```

A library and addon built for different targets each compile the key and event type in
their own crate. The addon depends on the library through
[the manifest](dependencies.md#native-and-wasm-mods-depending-on-each-other). The game
keeps one ordered list. Each listener reads the event with its own Wire implementation
and returns the updated value. Keep the event small. Resource handles such as
`Arc<dyn BlockPart>` belong to a particular group and cannot be carried inside the event.

## Pick the host and contract

| Key type | Constructor | Host for posting and listening |
| --- | --- | --- |
| `ModHook<E>` | `ModHook::server` | `&mut dyn ServerHost` |
| `ModHook<E, HookClient>` | `ModHook::client` | `&mut dyn ClientHost` |
| `ModHook<E, HookBoth>` | `ModHook::both` | `HostSide` |

A plain listener sees the current event. For a list of contributions, use
`.collecting()` on the key and push onto a vector in the event.
For a single answer, use `.replacing()` and assign an `Option` in the event.
The last writer wins. The game checks the contract at load. The event's author
chooses the fields and how listeners should edit them.

For cancellation, both copies of the key use `.cancellable(|e| e.cancelled)`.
A cancelled event skips ordinary listeners. A listener registered with
`Listen::priority(-1).receive_cancelled()` still sees it and may clear the flag.
The final flag decides the returned `Flow`.

## Ordering and failures

Listeners run from highest to lowest priority, then in dependency order, then
in registration order inside one mod. A disabled listener's mod is skipped.
Use `FILL.listened(host)` before building a costly event. A wasm caller asks
the game for this lookup. Posting without enabled listeners skips encoding.

During loading the game refuses a foreign or duplicate declaration, a listener
with no declaration, or a mismatch in side, contract or event layout. A refused
registration leaves no listeners behind. The game skips none of these checks
when the listener registers before the library.

The post borrows the caller's host, including its open transaction. A chain
of posts can be at most 32 deep, even across different hooks. A refused call
returns `ModHookError`, leaving the caller's event intact. A listener's
world writes follow the usual transaction rules. An unanswered listener or
malformed reply aborts an open server transaction, just as a panic does.
Propagate other errors out of the transaction to roll back its writes.
