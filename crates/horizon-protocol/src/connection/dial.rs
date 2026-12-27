//! One post-resolution budget. Only the winner leaves the pending socket set.
use super::{ATTEMPT_DELAY, ipv4_first};
use mio::{Events, Interest, Poll, Token, net::TcpStream};
use std::{
    io,
    net::{self, SocketAddr},
    time::{Duration, Instant},
};

pub(super) fn connect(addrs: Vec<SocketAddr>, timeout: Duration) -> io::Result<net::TcpStream> {
    connect_with(addrs, timeout, start)
}

pub(super) fn start(poll: &Poll, index: usize, addr: SocketAddr) -> io::Result<TcpStream> {
    let mut socket = TcpStream::connect(addr)?;
    poll.registry()
        .register(&mut socket, Token(index), Interest::WRITABLE)?;
    Ok(socket)
}

pub(super) fn connect_with(
    addrs: Vec<SocketAddr>,
    timeout: Duration,
    launch: impl FnMut(&Poll, usize, SocketAddr) -> io::Result<TcpStream>,
) -> io::Result<net::TcpStream> {
    let began = Instant::now();
    let mut poll = Poll::new()?;
    let mut events = Events::with_capacity(1);
    let mut socket = race(
        &ipv4_first(addrs),
        timeout,
        || began.elapsed(),
        &mut poll,
        launch,
        |poll, pending, wait| {
            poll.poll(&mut events, Some(wait))?;
            let Some(event) = events.iter().next() else {
                return Ok(None);
            };
            let Token(i) = event.token();
            let Some(socket) = pending[i].as_mut() else {
                return Ok(None);
            };
            let result = match socket.take_error() {
                Ok(Some(err)) | Err(err) => Err(err),
                Ok(None) => match socket.peer_addr() {
                    Ok(_) => Ok(()),
                    // Spurious readiness: rearm the socket, not the timer.
                    Err(err) if err.kind() == io::ErrorKind::NotConnected => {
                        poll.registry()
                            .reregister(socket, Token(i), Interest::WRITABLE)?;
                        return Ok(None);
                    }
                    Err(err) => Err(err),
                },
            };
            Ok(Some((i, result)))
        },
    )?;
    poll.registry().deregister(&mut socket)?;
    let stream = net::TcpStream::from(socket);
    stream.set_nonblocking(false)?;
    Ok(stream)
}

type Completion = Option<(usize, io::Result<()>)>;

fn race<P, S>(
    addrs: &[SocketAddr],
    timeout: Duration,
    elapsed: impl Fn() -> Duration,
    poll: &mut P,
    mut launch: impl FnMut(&P, usize, SocketAddr) -> io::Result<S>,
    mut wait: impl FnMut(&mut P, &mut [Option<S>], Duration) -> io::Result<Completion>,
) -> io::Result<S> {
    let mut sockets = Vec::with_capacity(addrs.len());
    let mut pending = 0;
    let mut next = Duration::ZERO;
    let mut first_error = None;
    loop {
        let now = elapsed();
        if now >= timeout {
            break;
        }
        let i = sockets.len();
        if i < addrs.len() && now >= next {
            match launch(poll, i, addrs[i]) {
                Ok(socket) => {
                    sockets.push(Some(socket));
                    pending += 1;
                    next = now.saturating_add(ATTEMPT_DELAY);
                }
                Err(err) => {
                    sockets.push(None);
                    if i == 0 {
                        first_error = Some(err);
                    }
                }
            }
            continue;
        }
        if pending == 0 {
            break;
        }
        let until = if i < addrs.len() {
            next.min(timeout)
        } else {
            timeout
        };
        let (index, result) = match wait(poll, &mut sockets, until - now) {
            Ok(Some(done)) => done,
            Ok(None) => continue,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(first_error.unwrap_or(err)),
        };
        if elapsed() >= timeout {
            break;
        }
        let socket = sockets[index].take().unwrap();
        match result {
            Ok(()) => return Ok(socket),
            Err(err) => {
                if index == 0 {
                    first_error = Some(err);
                }
                pending -= 1;
                next = Duration::ZERO;
            }
        }
    }
    // Vanilla tries only the first address; later failures often just mean no IPv6 route.
    Err(first_error.unwrap_or_else(|| io::ErrorKind::TimedOut.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn staggered_attempts_share_the_deadline_and_drop_losers() {
        let budget = Duration::from_millis(400);
        let addresses = [SocketAddr::from(([127, 0, 0, 1], 25565)); 3];
        for finish in [Some(399), Some(401), None] {
            let time = Cell::new(Duration::ZERO);
            let mut starts = Vec::new();
            let result = race(
                &addresses,
                budget,
                || time.get(),
                &mut (),
                |_, i, _| {
                    let socket = Rc::new(i);
                    starts.push((time.get(), Rc::downgrade(&socket)));
                    Ok(socket)
                },
                |_, pending, wait| {
                    if pending.len() == 1 {
                        time.set(time.get() + wait);
                        return Ok(None);
                    }
                    assert_eq!(time.get() + wait, budget);
                    if let Some(ms) = finish {
                        time.set(Duration::from_millis(ms));
                        Ok(Some((1, Ok(()))))
                    } else {
                        time.set(time.get() + wait);
                        Ok(None)
                    }
                },
            );
            assert_eq!(starts.len(), 2);
            assert_eq!(starts[1].0, ATTEMPT_DELAY);
            assert!(starts[0].1.upgrade().is_none());
            if finish == Some(399) {
                assert_eq!(*result.unwrap(), 1);
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
                assert!(starts[1].1.upgrade().is_none());
            }
        }
    }

    #[test]
    fn first_failure_survives_a_stalled_fallback() {
        let time = Cell::new(Duration::ZERO);
        let err = race(
            &[SocketAddr::from(([127, 0, 0, 1], 25565)); 2],
            Duration::from_millis(50),
            || time.get(),
            &mut (),
            |_, _, _| Ok(()),
            |_, pending, wait| {
                if pending.len() == 1 {
                    return Ok(Some((0, Err(io::ErrorKind::ConnectionRefused.into()))));
                }
                time.set(time.get() + wait);
                Ok(None)
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
        assert_eq!(time.get(), Duration::from_millis(50));
    }
}
