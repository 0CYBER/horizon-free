//! Native side of the mod hook exchange. Each side compiles its own event and keys.
use mod_api::{Flow, Listen, ModHook, Registrar, ServerHost};

#[derive(mod_api::Wire)]
pub struct Fill {
    pub amount: u32,
    pub volumes: Vec<u32>,
    pub cancelled: bool,
}

static FILL: ModHook<Fill> =
    ModHook::<Fill>::server("extension_native:fill").cancellable(|e| e.cancelled);
static PULSE: ModHook<Vec<u32>> = ModHook::server("extension_wasm:pulse").collecting();

pub fn register(r: &mut dyn Registrar) {
    FILL.declare_hook(r);
    // Ordinarily add a full bucket. The wasm listener can veto this first.
    FILL.listen(r, Listen::default(), |_, e| {
        e.amount += 40;
        e.volumes.push(e.amount);
    });
    // Accept a small, cancelled fill instead. Resuming must let the final listener run.
    FILL.listen(r, Listen::priority(-1).receive_cancelled(), |_, e| {
        if e.cancelled && e.amount <= 5 {
            e.cancelled = false;
            e.amount *= 2;
            e.volumes.push(e.amount);
        }
    });
    FILL.listen(r, Listen::priority(-2), |_, e| {
        e.amount += 2;
        e.volumes.push(e.amount);
    });

    // This mod registers first, before the wasm half has declared its hook.
    PULSE.listen(r, Listen::default(), |host, pulses| {
        assert!(host.level("minecraft:overworld").is_some());
        pulses.push(7);
    });
}

pub fn fill(host: &mut dyn ServerHost, amount: u32) -> String {
    let mut event = Fill {
        amount,
        volumes: Vec::new(),
        cancelled: false,
    };
    let flow = FILL.post(host, &mut event).unwrap();
    assert_eq!(flow == Flow::Cancel, event.cancelled);
    format!("fill: {:?} {flow:?}", event.volumes)
}

pub fn check(chat: impl Fn(&str) -> Vec<String>) {
    // Native -> wasm, then back to the remaining native listeners.
    assert_eq!(chat("small fill"), ["fill: [5, 10, 12] Continue"]);
    assert_eq!(chat("large fill"), ["fill: [6] Cancel"]);
    // Wasm -> native -> wasm again, at equal priority in registration order.
    assert_eq!(chat("pulse"), ["extension_wasm: pulses=[7, 8, 9]"]);
    assert!(mod_api::__private::set_mod_enabled("extension_wasm", false));
    assert_eq!(chat("small fill"), ["fill: [42, 44] Continue"]);
    assert!(mod_api::__private::set_mod_enabled("extension_wasm", true));
    assert_eq!(chat("small fill"), ["fill: [5, 10, 12] Continue"]);
}
