//! Developer-only, synthetic offline play fixtures. See `tools/wire_fixture.py`
//! for the independent reader. Not the binary replay format (`net_replay`).
use crate::ids::play::clientbound as cb;
use sha2::{Digest, Sha256, digest::Output};
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    path::Path,
};

/// One file per connection, numbered in script join order. Never record the
/// login exchange, addresses, player names or arbitrary packet contents.
pub struct Transcript {
    out: BufWriter<File>,
    conn: u64,
    packets: u64,
    bytes: u64,
    hash: Output<Sha256>,
}

impl Transcript {
    pub fn create(path: &Path, conn: u64) -> io::Result<Self> {
        let mut out = BufWriter::new(File::create_new(path)?);
        writeln!(out, "{{\"wire\":1}}")?;
        Ok(Self {
            out,
            conn,
            packets: 0,
            bytes: 0,
            hash: Output::<Sha256>::default(),
        })
    }

    /// Clientbound play only. `tick` counts ClientTickEnd boundaries.
    pub fn record(&mut self, tick: u64, id: i32, payload: &[u8]) -> io::Result<()> {
        if id == cb::LOGIN {
            return Ok(());
        }
        let digest = Sha256::digest(payload);
        // Delivery timing can vary even for the same script. The chain
        // describes the ordered bodies; ticks only select a diff window.
        self.hash = Sha256::new()
            .chain_update(self.hash)
            .chain_update(id.to_be_bytes())
            .chain_update((payload.len() as u32).to_be_bytes())
            .chain_update(digest)
            .finalize();
        write!(
            self.out,
            "{{\"conn\":{},\"index\":{},\"tick\":{tick},\"id\":{id},\"size\":{},\"digest\":\"{digest:x}\",\"hash\":\"{:x}\"",
            self.conn,
            self.packets,
            payload.len(),
            self.hash
        )?;
        // Only typed fields needed by named masks and the End return oracle.
        if matches!(
            id,
            cb::PLAYER_POSITION
                | cb::RESPAWN
                | cb::LEVEL_EVENT
                | cb::GAME_EVENT
                | cb::KEEP_ALIVE
                | cb::PING
        ) {
            self.out.write_all(b",\"data\":\"")?;
            for b in payload {
                write!(self.out, "{b:02x}")?;
            }
            self.out.write_all(b"\"")?;
        }
        writeln!(self.out, "}}")?;
        self.packets += 1;
        self.bytes += payload.len() as u64;
        Ok(())
    }

    /// Never called from Drop. Interrupted recordings remain unsealed.
    pub fn finish(mut self, tick: u64, dropped: u64) -> io::Result<()> {
        if dropped != 0 {
            writeln!(
                self.out,
                "{{\"conn\":{},\"complete\":false,\"dropped\":{dropped}}}",
                self.conn
            )?;
        } else {
            writeln!(
                self.out,
                "{{\"conn\":{},\"packets\":{},\"bytes\":{},\"end_tick\":{tick},\"hash\":\"{:x}\",\"complete\":true,\"dropped\":0}}",
                self.conn, self.packets, self.bytes, self.hash
            )?;
            writeln!(self.out, "{{\"connections\":1}}")?;
        }
        self.out.flush()
    }
}
