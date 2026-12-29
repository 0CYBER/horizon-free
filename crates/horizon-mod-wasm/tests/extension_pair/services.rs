//! The native library provides a grid visited by the guest and consumes the
//! guest's meter. Neither instance is global or bound to a block entity.
use super::{Flow, Host, Registrar, ServerChatEvent, ServerHost, Text, WorldEpoch, chat_with};
use mod_api::{__private::ServerServices, Scoped, ScopedError, ServerServiceRef, ServiceKey};
use std::sync::atomic::{AtomicU32, Ordering};

#[mod_api::extension]
trait Grid: Send + Sync {
    fn charge(&self, host: &mut dyn ServerHost, amount: u32) -> u32;
}

const GRID: ServiceKey<dyn Grid> = ServiceKey::new("extension_native:grid");

#[mod_api::extension]
trait Meter: Send + Sync {
    fn sample(&self, host: &mut dyn ServerHost, watts: u32) -> u32;
}

const METER: ServiceKey<dyn Meter> = ServiceKey::new("extension_wasm:meter");

#[derive(Default)]
struct Visits(u32);
const LOCAL: Scoped<mod_api::Server, Visits> =
    Scoped::new("extension_native:visits", Visits::default);
const FOREIGN: Scoped<mod_api::Server, Visits> =
    Scoped::new("extension_wasm:visits", Visits::default);

#[derive(Default)]
struct Network(AtomicU32);

impl Grid for Network {
    fn charge(&self, _: &mut dyn ServerHost, amount: u32) -> u32 {
        self.0.fetch_add(amount, Ordering::Relaxed) + amount
    }
}

pub(super) fn register(r: &mut dyn Registrar) {
    r.declare_scoped(&LOCAL);
    r.declare_service(&GRID);
    r.provide_service(&GRID, || Box::<Network>::default());
}

pub(super) fn chat(host: &mut dyn ServerHost, event: &mut ServerChatEvent<'_>) -> Option<Flow> {
    let answer = match event.raw_text {
        "sample" => format!("peak={}", METER.get(host)?.sample(host, 87)),
        "visit" => LOCAL
            .with_mut(host, |visits| {
                visits.0 += 1;
                format!("visit={}", visits.0)
            })
            .unwrap(),
        "foreign" => match FOREIGN.with_mut(host, |_| ()) {
            Err(ScopedError::NotLocal(key)) => format!("refused {key}"),
            result => format!("unexpected {result:?}"),
        },
        _ => return None,
    };
    *event.message = Text::literal(format!("extension_native: {answer}"));
    Some(Flow::Continue)
}

struct Server(ServerServices);
impl Host for Server {}
mod_api::impl_host_areas!(Server);
impl ServerHost for Server {}
mod_api::impl_server_host_areas!(Server, except(mod_services));

impl mod_api::prelude::ModServicesServerHost for Server {
    fn scoped_server_state(&mut self, name: &str) -> Option<mod_api::OwnProvider> {
        self.0.scoped(name)
    }

    fn resolve_mod_service(&self, name: &str, identity: u64) -> Option<ServerServiceRef> {
        self.0.resolve(name, identity)
    }

    fn invoke_mod_service(
        &mut self,
        service: ServerServiceRef,
        method: u32,
        args: &[u8],
    ) -> Option<Vec<u8>> {
        self.0.for_region().invoke(self, service, method, args)
    }
}

pub(super) fn exercise() {
    let mut server = Server(ServerServices::open(|| WorldEpoch::new(1)));
    assert_eq!(
        chat_with(&mut server, "visit"),
        [
            "extension_native: visit=1",
            "extension_wasm: visit=1 dropped=0",
        ]
    );
    assert_eq!(
        chat_with(&mut server, "foreign"),
        [
            "extension_native: refused extension_wasm:visits",
            "extension_wasm: refused extension_native:visits",
        ]
    );
    assert_eq!(
        chat_with(&mut server, "visit"),
        [
            "extension_native: visit=2",
            "extension_wasm: visit=2 dropped=0",
        ]
    );
    assert_eq!(
        chat_with(&mut server, "charge"),
        ["extension_wasm: charge=25"]
    );
    assert_eq!(
        chat_with(&mut server, "charge"),
        ["extension_wasm: charge=50"]
    );
    let network = GRID.get(&server).unwrap();
    assert_eq!(network.charge(&mut server, 1), 51);
    // The guest owns the peak reading and the native side samples it.
    assert_eq!(
        chat_with(&mut server, "sample"),
        ["extension_native: peak=87"]
    );
    assert_eq!(chat_with(&mut server, "peak"), ["extension_wasm: peak=87"]);

    drop(server);
    let mut next = Server(ServerServices::open(|| WorldEpoch::new(2)));
    assert_eq!(
        chat_with(&mut next, "charge"),
        ["extension_wasm: charge=25"]
    );
    assert_eq!(chat_with(&mut next, "peak"), ["extension_wasm: peak=10"]);
    // The guest group stays loaded through both servers. Its release queue
    // must retire the old scoped value before another session reads it.
    assert_eq!(
        chat_with(&mut next, "visit"),
        [
            "extension_native: visit=1",
            "extension_wasm: visit=1 dropped=1",
        ]
    );
}
