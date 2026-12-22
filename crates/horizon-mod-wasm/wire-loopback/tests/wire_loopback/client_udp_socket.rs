use super::*;
use mod_api::prelude::*;
use mod_api::{UdpDatagram, UdpDatagramSocket, UdpRefusal, UdpSendError, UdpSocketRef};
use std::sync::Mutex;

fn pong_datagram() -> UdpDatagram {
    let mut out = Writer::new();
    out.nested(|out| {
        out.put_str("127.0.0.1:9");
        out.put(&b"pong".to_vec());
    });
    Reader::decode::<UdpDatagram>(out.bytes()).unwrap()
}

struct FakeSocket {
    calls: Arc<Mutex<Vec<String>>>,
    closed: Mutex<bool>,
}

impl UdpDatagramSocket for FakeSocket {
    fn local_addr(&self) -> String {
        self.calls.lock().unwrap().push("local_addr".into());
        "127.0.0.1:4242".into()
    }
    fn send_to(&self, destination: &str, bytes: &[u8]) -> Result<u32, UdpSendError> {
        self.calls.lock().unwrap().push(format!(
            "send_to {destination} {}",
            String::from_utf8_lossy(bytes)
        ));
        Ok(bytes.len() as u32)
    }
    fn poll(&self) -> Vec<UdpDatagram> {
        self.calls.lock().unwrap().push("poll".into());
        vec![pong_datagram()]
    }
    fn is_closed(&self) -> bool {
        *self.closed.lock().unwrap()
    }
    fn close(&self) {
        self.calls.lock().unwrap().push("close".into());
        *self.closed.lock().unwrap() = true;
    }
}

struct Client {
    calls: Arc<Mutex<Vec<String>>>,
}

impl mod_api::Host for Client {}
mod_api::impl_host_areas!(Client);
impl mod_api::ClientHost for Client {}
mod_api::impl_client_host_areas!(Client, except(network));
impl NetworkClientHost for Client {
    fn open_udp_socket(&self) -> Result<UdpSocketRef, UdpRefusal> {
        self.calls.lock().unwrap().push("open_udp_socket".into());
        Ok(Arc::new(FakeSocket {
            calls: self.calls.clone(),
            closed: Mutex::new(false),
        }))
    }
}

#[test]
fn udp_socket_round_trips_and_refuses_wrong_phase_by_name() {
    mod_api::__private::initialize().unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut client = Client {
        calls: calls.clone(),
    };
    let mut frame = boundary::Frame::default();
    frame.set_client_host_mut(&mut client);
    let mut cx = Box::new(boundary::Cx::default());
    cx.frames.push(frame);
    let pointer = &mut *cx as *mut boundary::Cx;
    // SAFETY: client and cx remain live for this synchronous transport.
    let transport = unsafe { host_dispatch::transport(pointer) };
    let _transport = TransportScope(None);
    guest::set_transport(Some(transport));
    let _guest = guest::resource_scope();

    // Wrong phase returns UdpRefusal::Unavailable across Wire instead of trapping.
    {
        let _phase =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
        assert_eq!(
            guest::Guest.open_udp_socket().unwrap_err(),
            UdpRefusal::Unavailable
        );
    }

    // World phase opens a held socket handle.
    {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let handle = guest::Guest.open_udp_socket().unwrap();
        assert_eq!(handle.local_addr(), "127.0.0.1:4242");
        assert_eq!(handle.send_to("127.0.0.1:9", b"ping"), Ok(4));
        let polled = handle.poll();
        assert_eq!(polled.len(), 1);
        assert_eq!(polled[0].source, "127.0.0.1:9");
        assert_eq!(polled[0].bytes, b"pong");
        assert!(!handle.is_closed());
        handle.close();
        assert!(handle.is_closed());
    }
}
