//! Only the raw pipe read can block indefinitely. Keep it off the build and parser
//! threads so neither has to wait for EOF before terminating the process tree.
use super::{Ordering, CANCEL};
use std::io::{self, BufRead, Read};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::Duration;

pub(super) const POLL: Duration = Duration::from_millis(20);

type Buffer = Box<[u8; 8192]>;

pub(super) struct Reader {
    ready: Receiver<io::Result<(Buffer, usize)>>,
    spare: SyncSender<Buffer>,
    buffer: Buffer,
    pos: usize,
    end: usize,
}

impl Reader {
    pub(super) fn new(mut pipe: impl Read + Send + 'static) -> Self {
        // Two buffers change hands: one being parsed and one filling. A detached
        // reader owns no callbacks, log, or build lease and exits on disconnect.
        let (send, ready) = mpsc::sync_channel(1);
        let (spare, receive) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut buffer = Box::new([0; 8192]);
            loop {
                let size = match pipe.read(&mut buffer[..]) {
                    Ok(0) => return,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = send.send(Err(e));
                        return;
                    }
                };
                if send.send(Ok((buffer, size))).is_err() {
                    return;
                }
                let Ok(next) = receive.recv() else { return };
                buffer = next;
            }
        });
        Self {
            ready,
            spare,
            buffer: Box::new([0; 8192]),
            pos: 0,
            end: 0,
        }
    }
}

impl BufRead for Reader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        while self.pos == self.end {
            if CANCEL.load(Ordering::Relaxed) {
                return Err(io::Error::other(super::CANCELLED));
            }
            match self.ready.recv_timeout(POLL) {
                Ok(chunk) => {
                    let (buffer, end) = chunk?;
                    let _ = self.spare.send(std::mem::replace(&mut self.buffer, buffer));
                    self.pos = 0;
                    self.end = end;
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(&[]),
                Err(RecvTimeoutError::Timeout) => continue,
            }
        }
        Ok(&self.buffer[self.pos..self.end])
    }

    fn consume(&mut self, amount: usize) {
        self.pos += amount;
    }
}

impl Read for Reader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        let n = self.fill_buf()?.read(output)?;
        self.consume(n);
        Ok(n)
    }
}
