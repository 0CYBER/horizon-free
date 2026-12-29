//! The wasm mod's copy of the native library's hook and its own pulse hook.
use mod_api::{Listen, ModHook, Registrar, ServerHost};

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
    FILL.listen(r, Listen::priority(10), |host, e| {
        assert!(host.level("minecraft:overworld").is_some());
        e.amount += 3;
        e.volumes.push(e.amount);
        e.cancelled = true;
    });
    PULSE.declare_hook(r);
    PULSE.listen(r, Listen::default(), |_, pulses| pulses.push(8));
    PULSE.listen(r, Listen::default(), |_, pulses| pulses.push(9));
}

pub fn pulse(host: &mut dyn ServerHost) -> String {
    assert!(PULSE.listened(host));
    let mut pulses = Vec::new();
    PULSE.post(host, &mut pulses).unwrap();
    format!("pulses={pulses:?}")
}
