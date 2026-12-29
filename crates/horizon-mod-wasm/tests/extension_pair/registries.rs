//! Native library and consumer. Both copies of ChemicalStack are compiled separately.
use super::ChemicalStack;
use mod_api::{ModRegistry, ModRegistryEntry, ModRegistryReader, Registrar, ServerHost};
use std::sync::Mutex;

const GASES: ModRegistry<ChemicalStack> = ModRegistry::new("extension_native:gas");
const FUELS: ModRegistry<ChemicalStack> = ModRegistry::new("extension_wasm:fuel");

struct Tables {
    gases: ModRegistryReader<ChemicalStack>,
    fuels: ModRegistryReader<ChemicalStack>,
    ethanol: ModRegistryEntry<ChemicalStack>,
}

static TABLES: Mutex<Option<Tables>> = Mutex::new(None);

pub(super) fn register(r: &mut dyn Registrar) {
    let gases = r.declare_registry(&GASES);
    // The guest declares its own registry later in the same registration pass.
    let fuels = r.read_registry(&FUELS);
    let add = |name: &str, amount| ChemicalStack {
        chemical: name.to_owned(),
        amount,
    };
    r.register(&GASES, "extension_native:xenon", add("Xe", 54))
        .unwrap();
    r.register(&GASES, "extension_native:argon", add("Ar", 18))
        .unwrap();
    let ethanol = r
        .register(&FUELS, "extension_native:ethanol", add("EtOH", 29))
        .unwrap();
    *TABLES.lock().unwrap() = Some(Tables {
        gases,
        fuels,
        ethanol,
    });
}

pub(super) fn reply(host: &dyn ServerHost) -> String {
    let guard = TABLES.lock().unwrap();
    let tables = guard.as_ref().unwrap();
    let helium = tables.gases.by_name(host, "extension_wasm:helium").unwrap();
    let methane = tables
        .fuels
        .by_name(host, "extension_wasm:methane")
        .unwrap();
    let ethanol = tables.fuels.get(host, &tables.ethanol).unwrap();
    format!(
        "{}={} {}={} {}={}",
        helium.chemical,
        helium.amount,
        methane.chemical,
        methane.amount,
        ethanol.chemical,
        ethanol.amount
    )
}
