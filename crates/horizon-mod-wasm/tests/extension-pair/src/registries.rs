//! Guest library and consumer. No code or static references to the native half.
use super::ChemicalStack;
use mod_api::{ModRegistry, ModRegistryEntry, ModRegistryReader, Registrar, ServerHost};
use std::sync::Mutex;

const GASES: ModRegistry<ChemicalStack> = ModRegistry::new("extension_native:gas");
const FUELS: ModRegistry<ChemicalStack> = ModRegistry::new("extension_wasm:fuel");

struct Tables {
    gases: ModRegistryReader<ChemicalStack>,
    fuels: ModRegistryReader<ChemicalStack>,
    helium: ModRegistryEntry<ChemicalStack>,
}

static TABLES: Mutex<Option<Tables>> = Mutex::new(None);

pub(super) fn register(r: &mut dyn Registrar) {
    let gases = r.read_registry(&GASES);
    let fuels = r.declare_registry(&FUELS);
    let helium = r
        .register(
            &GASES,
            "extension_wasm:helium",
            ChemicalStack {
                chemical: "He".to_owned(),
                amount: 2,
            },
        )
        .unwrap();
    r.register(
        &FUELS,
        "extension_wasm:methane",
        ChemicalStack {
            chemical: "CH4".to_owned(),
            amount: 50,
        },
    )
    .unwrap();
    *TABLES.lock().unwrap() = Some(Tables {
        gases,
        fuels,
        helium,
    });
}

pub(super) fn reply(host: &dyn ServerHost) -> String {
    let guard = TABLES.lock().unwrap();
    let tables = guard.as_ref().unwrap();
    let order = tables
        .gases
        .iter(host)
        .map(|(_, gas)| format!("{}={}", gas.chemical, gas.amount))
        .collect::<Vec<_>>()
        .join(",");
    let ethanol = tables
        .fuels
        .by_name(host, "extension_native:ethanol")
        .unwrap();
    let helium = tables.gases.get(host, &tables.helium).unwrap();
    format!(
        "gases={order} {}={} helium={}",
        ethanol.chemical, ethanol.amount, helium.amount
    )
}
