//! The standard-library socket behind `UdpSocketRef`: an ephemeral non-blocking bind.
use mod_api::{
    MAX_UDP_DATAGRAM, MAX_UDP_POLL, UdpDatagram, UdpDatagramSocket, UdpRefusal, UdpSendError,
};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

// no wire: host-side socket implementation behind the handler slot, never a guest value.
#[non_exhaustive]
pub(super) struct StdUdpSocket {
    sockets: Mutex<Vec<UdpSocket>>,
    local: SocketAddr,
    closed: AtomicBool,
}

impl StdUdpSocket {
    /// Bind ephemeral local ports on all interfaces, IPv4 and IPv6 when available.
    pub(super) fn bind() -> Result<Arc<Self>, UdpRefusal> {
        let mut sockets = Vec::new();
        let mut local = None;
        if let Ok(socket) = UdpSocket::bind(("0.0.0.0", 0))
            && socket.set_nonblocking(true).is_ok()
            && let Ok(addr) = socket.local_addr()
        {
            local = Some(addr);
            sockets.push(socket);
        }
        if let Ok(socket) = UdpSocket::bind((std::net::Ipv6Addr::UNSPECIFIED, 0))
            && socket.set_nonblocking(true).is_ok()
            && let Ok(addr) = socket.local_addr()
        {
            if local.is_none() {
                local = Some(addr);
            }
            sockets.push(socket);
        }
        let local = local.ok_or(UdpRefusal::BindFailed)?;
        Ok(Arc::new(Self {
            sockets: Mutex::new(sockets),
            local,
            closed: AtomicBool::new(false),
        }))
    }
}

impl UdpDatagramSocket for StdUdpSocket {
    fn local_addr(&self) -> String {
        if self.is_closed() {
            String::new()
        } else {
            self.local.to_string()
        }
    }

    fn send_to(&self, destination: &str, bytes: &[u8]) -> Result<u32, UdpSendError> {
        if self.is_closed() {
            return Err(UdpSendError::Closed);
        }
        if bytes.len() > MAX_UDP_DATAGRAM {
            return Err(UdpSendError::TooLarge);
        }
        let addrs = destination
            .to_socket_addrs()
            .map_err(|_| UdpSendError::BadDestination)?;
        let guard = self.sockets.lock().unwrap();
        if self.is_closed() || guard.is_empty() {
            return Err(UdpSendError::Closed);
        }
        for addr in addrs {
            let Some(socket) = guard.iter().find(|socket| {
                socket
                    .local_addr()
                    .is_ok_and(|local| local.is_ipv4() == addr.is_ipv4())
            }) else {
                continue;
            };
            return socket
                .send_to(bytes, addr)
                .map(|sent| sent as u32)
                .map_err(|_| UdpSendError::Failed);
        }
        Err(UdpSendError::BadDestination)
    }

    fn poll(&self) -> Vec<UdpDatagram> {
        let mut out = Vec::new();
        let guard = self.sockets.lock().unwrap();
        if guard.is_empty() {
            return out;
        }
        let mut buf = [0u8; MAX_UDP_DATAGRAM];
        'sockets: for socket in guard.iter() {
            loop {
                if out.len() >= MAX_UDP_POLL {
                    break 'sockets;
                }
                match socket.recv_from(&mut buf) {
                    Ok((len, source)) => {
                        out.push(UdpDatagram::new(source.to_string(), buf[..len].to_vec()))
                    }
                    Err(_) => break,
                }
            }
        }
        out
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.sockets.lock() {
            guard.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port_of(addr: &str) -> u16 {
        addr.rsplit(':').next().unwrap().parse().unwrap()
    }

    fn wait_poll(socket: &StdUdpSocket) -> Vec<UdpDatagram> {
        for _ in 0..200 {
            let got = socket.poll();
            if !got.is_empty() {
                return got;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Vec::new()
    }

    #[test]
    fn loopback_datagrams_exchange_both_ways_and_close_releases() {
        let a = StdUdpSocket::bind().unwrap();
        let b = StdUdpSocket::bind().unwrap();
        assert!(!a.local_addr().is_empty());
        let b_port = port_of(&b.local_addr());
        a.send_to(&format!("127.0.0.1:{b_port}"), b"ping")
            .unwrap();
        let got = wait_poll(&b);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].bytes, b"ping");
        assert_eq!(
            got[0].source,
            format!("127.0.0.1:{}", port_of(&a.local_addr()))
        );
        b.send_to(&got[0].source, b"pong").unwrap();
        let back = wait_poll(&a);
        assert_eq!(back[0].bytes, b"pong");
        a.close();
        assert!(a.is_closed());
        assert_eq!(a.local_addr(), "");
        assert_eq!(a.send_to(&b.local_addr(), b"x"), Err(UdpSendError::Closed));
        assert!(a.poll().is_empty());
    }

    #[test]
    fn oversized_and_bad_destination_sends_refuse() {
        let a = StdUdpSocket::bind().unwrap();
        assert_eq!(
            a.send_to("127.0.0.1:9", &vec![0u8; MAX_UDP_DATAGRAM + 1]),
            Err(UdpSendError::TooLarge)
        );
        assert_eq!(
            a.send_to("not a destination", b"x"),
            Err(UdpSendError::BadDestination)
        );
    }

    #[test]
    fn closed_socket_refuses_oversized_send_as_closed() {
        let a = StdUdpSocket::bind().unwrap();
        a.close();
        assert_eq!(
            a.send_to("127.0.0.1:9", &vec![0u8; MAX_UDP_DATAGRAM + 1]),
            Err(UdpSendError::Closed)
        );
    }

    #[test]
    fn ipv6_loopback_exchange_when_available() {
        let Ok(receiver) = UdpSocket::bind((std::net::Ipv6Addr::LOCALHOST, 0)) else {
            return;
        };
        receiver.set_nonblocking(true).unwrap();
        let a = StdUdpSocket::bind().unwrap();
        let dest = receiver.local_addr().unwrap().to_string();
        a.send_to(&dest, b"six").expect("IPv6 send failed");
        let mut buf = [0u8; MAX_UDP_DATAGRAM];
        let mut source = None;
        for _ in 0..200 {
            if let Ok((len, from)) = receiver.recv_from(&mut buf) {
                assert_eq!(&buf[..len], b"six");
                source = Some(from);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let source = source.expect("IPv6 datagram not received");
        receiver.send_to(b"reply", source).unwrap();
        let got = wait_poll(&a);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].bytes, b"reply");
    }
}
