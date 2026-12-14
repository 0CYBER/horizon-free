//! `SharedConstants.DEBUG_DEFAULT_SKIN_OVERRIDE` as Horizon reads it from the process
//! environment, for tools/test_debug_skin_override_parity.py. The flag is cached on
//! first read (vanilla's static final), so the harness runs one process per case.
pub fn main() {
    println!("{}", horizon_client::skins::debug_default_skin_override());
}
