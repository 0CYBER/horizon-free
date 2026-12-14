//! A packet body on its way to a client: its own bytes, bytes several clients share, or a
//! range of one tick's shared packet buffer held by many clients at once.

use std::sync::Arc;

/// The most bytes one shared run buffer (chunk) holds before the next packet starts a new
/// one. A range of a chunk keeps the chunk's whole allocation alive, and [`Body::retained`]
/// charges for all of it, so the cap bounds what one queued range can pin beyond its own
/// bytes: a 1 KiB range of a tick whose other packets are megabytes still charges at most a
/// chunk (plus, for a single packet larger than the cap, that packet alone in its chunk).
pub const RUN_MAX_BYTES: usize = 64 << 10;

/// A packet body (VarInt id and payload) on its way to one client. Entity tracking sends the
/// same bodies to every client tracking an entity: those hold one shared copy, where a
/// body sent to one client keeps its own bytes without copying them again. A [`Body::Run`]
/// is several packets of one tick back to back in a bounded [`RunBuf`] chunk, framed packet
/// by packet when it is written. Either goes on the wire the same way.
#[derive(Clone)]
pub enum Body {
    Owned(Vec<u8>),
    Shared(Arc<[u8]>),
    /// Owned bytes sent to one player while a mod's hook was running ([`Self::from_mod`]).
    FromMod(Vec<u8>),
    /// Several packets of a tick that every client tracking a run of entities is sent: a
    /// range of one shared chunk, the packets in it framed one by one when it is written.
    Run(Run),
}

/// One body, or several, or none: the common one goes by without allocating (a `Vec` for
/// every single packet sent, chunks and chat included, was the alternative). Several only
/// when a body comes back as its packets (see `conn`'s projection and ruling).
pub enum OneOrMany {
    /// The one body, or none when there is nothing to send.
    One(Option<Body>),
    /// Several bodies, each its own packet.
    Many(std::vec::IntoIter<Body>),
}

impl Iterator for OneOrMany {
    type Item = Body;

    fn next(&mut self) -> Option<Body> {
        match self {
            Self::One(one) => one.take(),
            Self::Many(many) => many.next(),
        }
    }
}

impl From<Body> for OneOrMany {
    fn from(body: Body) -> Self {
        Self::One(Some(body))
    }
}

/// One chunk of a tick's tracked entities' changes: the packets back to back, with where
/// each ends. Bounded by [`RUN_MAX_BYTES`] when built through [`RunBuilder`] (a single
/// packet past the cap sits alone in its chunk). Several clients hold ranges of the same
/// chunk at once. Per client only its last run into a chunk pays for the whole chunk
/// ([`Run::set_charges_buffer`], set by the send pass): earlier runs pay for their own
/// range only, so a client tracking scattered entities in one chunk is charged the chunk
/// (plus its ranges' bytes, disjoint parts of it) once, not once per run. Outbox frames
/// are dropped in order, so that last run is dropped last: the chunk stays charged from
/// the first queued run to the last, and a slow client's charges bound the memory its
/// queue keeps alive.
#[derive(Default)]
pub struct RunBuf {
    bytes: Vec<u8>,
    ends: Vec<u32>,
}

impl RunBuf {
    /// Adds a packet.
    pub fn push(&mut self, packet: &[u8]) {
        self.bytes.extend_from_slice(packet);
        self.ends.push(self.bytes.len() as u32);
    }
    /// Packet `i`.
    pub fn packet(&self, i: u32) -> &[u8] {
        &self.bytes[self.start_of(i)..self.start_of(i + 1)]
    }
    fn start_of(&self, packet: u32) -> usize {
        match packet {
            0 => 0,
            n => self.ends[n as usize - 1] as usize,
        }
    }
    /// The number of packets so far: where the next one will be.
    pub fn mark(&self) -> u32 {
        self.ends.len() as u32
    }
    /// The bytes and ends this chunk's storage holds, capacity included: what one range
    /// of it keeps alive.
    pub fn retained(&self) -> usize {
        self.bytes.capacity() + self.ends.capacity() * std::mem::size_of::<u32>()
    }
    /// Drops spare capacity: charges count capacity, not length.
    fn shrink_to_fit(&mut self) {
        self.bytes.shrink_to_fit();
        self.ends.shrink_to_fit();
    }
    fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }
}

/// Where a [`RunBuilder`] stands: a chunk index and a packet index within it. The chunk
/// being built counts as the next finished one, so marks taken before and after a flush
/// still name the packets between them.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct RunMark {
    pub chunk: usize,
    pub packet: u32,
}

/// Builds one tick's packet chunks (see [`RunBuf`]), flushing a chunk when the next packet
/// would take it past [`RUN_MAX_BYTES`].
#[derive(Default)]
pub struct RunBuilder {
    chunks: Vec<Arc<RunBuf>>,
    cur: RunBuf,
}

impl RunBuilder {
    /// Adds a packet, starting a new chunk first when it would not fit in the current one
    /// (a packet past the cap is alone in its chunk).
    pub fn push(&mut self, packet: &[u8]) {
        if !self.cur.is_empty() && self.cur.bytes.len() + packet.len() > RUN_MAX_BYTES {
            self.flush();
        }
        self.cur.push(packet);
        if packet.len() > RUN_MAX_BYTES {
            self.flush();
        }
    }
    /// Where the next packet will go.
    pub fn mark(&self) -> RunMark {
        RunMark {
            chunk: self.chunks.len(),
            packet: self.cur.mark(),
        }
    }
    fn flush(&mut self) {
        if !self.cur.is_empty() {
            let mut done = std::mem::take(&mut self.cur);
            done.shrink_to_fit();
            self.chunks.push(Arc::new(done));
        }
    }
    /// The chunks built, in order.
    pub fn finish(mut self) -> Vec<Arc<RunBuf>> {
        self.flush();
        self.chunks
    }
}

/// Packets `from..to` of a [`RunBuf`].
#[derive(Clone)]
pub struct Run {
    buf: Arc<RunBuf>,
    from: u32,
    to: u32,
    /// Whether `retained` pays for the whole chunk: set only on one client's last run
    /// into the chunk (see [`RunBuf`]); every other run pays for its range.
    charges_buffer: bool,
}

impl Run {
    /// The packets `from..to` of `buf`, paying for the whole chunk until
    /// [`Self::set_charges_buffer`] says a later run of the same client pays instead.
    pub fn new(buf: &Arc<RunBuf>, from: u32, to: u32) -> Self {
        Self {
            buf: Arc::clone(buf),
            from,
            to,
            charges_buffer: true,
        }
    }
    /// Whether this run pays for its whole chunk in [`Self::retained`]: the send pass
    /// clears it on every run into a chunk but the client's last (see [`RunBuf`]).
    pub fn set_charges_buffer(&mut self, charges_buffer: bool) {
        self.charges_buffer = charges_buffer;
    }
    /// Adds the packets `from..to` of `buf` to this run when they come right after it in the
    /// same buffer: whether they did.
    pub fn extend(&mut self, buf: &Arc<RunBuf>, from: u32, to: u32) -> bool {
        if Arc::ptr_eq(&self.buf, buf) && self.to == from {
            self.to = to;
            return true;
        }
        false
    }
    /// The buffer and the packets `from..to` of it.
    pub fn parts(&self) -> (&Arc<RunBuf>, u32, u32) {
        (&self.buf, self.from, self.to)
    }
    /// The packets in order.
    pub fn packets(&self) -> impl Iterator<Item = &[u8]> {
        (self.from..self.to).map(|i| self.buf.packet(i))
    }
    /// How many packets the run holds.
    pub fn packet_count(&self) -> u32 {
        self.to - self.from
    }
    /// The bytes of the packets, back to back.
    fn range(&self) -> &[u8] {
        &self.buf.bytes[self.buf.start_of(self.from)..self.buf.start_of(self.to)]
    }
    /// What this run is charged: the whole chunk it keeps alive when it is the run that
    /// pays for it (see [`RunBuf`]), otherwise only its own range's bytes.
    pub fn retained(&self) -> usize {
        if self.charges_buffer {
            self.buf.retained()
        } else {
            self.range().len()
        }
    }
    /// This run as a body.
    pub fn into_body(self) -> Body {
        Body::Run(self)
    }
}

impl Body {
    /// Bytes several clients will be sent.
    pub fn shared(bytes: Vec<u8>) -> Self {
        Self::Shared(bytes.into())
    }
    /// This body, marked as sent while a mod ran when `from_mod` (a shared body is copied to take
    /// the mark: only a send to one player is marked; a run is left as it is, and the sender
    /// unpacks it instead when a ruling could reach it).
    pub fn marked(self, from_mod: bool) -> Self {
        match self {
            Self::Owned(bytes) if from_mod => Self::FromMod(bytes),
            Self::Shared(bytes) if from_mod => Self::FromMod(bytes.to_vec()),
            body => body,
        }
    }
    /// Whether it was sent while a mod's hook was running ([`Self::marked`]).
    pub fn is_from_mod(&self) -> bool {
        matches!(self, Self::FromMod(_))
    }
    /// The bytes this body keeps alive: an owned vector's capacity, a shared copy's length,
    /// a run's whole chunk when it pays for it and only its range's bytes when a later run
    /// into the same chunk pays (see [`RunBuf`]).
    pub fn retained(&self) -> usize {
        match self {
            Self::Owned(bytes) | Self::FromMod(bytes) => bytes.capacity(),
            Self::Shared(bytes) => bytes.len(),
            Self::Run(run) => run.retained(),
        }
    }
    /// The packets this body is: itself, or those of a run.
    pub fn packets(&self) -> Vec<&[u8]> {
        match self {
            Self::Run(run) => run.packets().collect(),
            one => vec![&**one],
        }
    }
    /// This body as the packets it holds, each its own bytes.
    pub fn into_packets(self) -> Vec<Vec<u8>> {
        match self {
            Self::Run(run) => run.packets().map(<[u8]>::to_vec).collect(),
            one => vec![one.into_vec()],
        }
    }
    /// This body as bodies: itself, or each packet of a run as its own.
    pub fn unpack(self) -> Vec<Body> {
        match self {
            Self::Run(run) => run.packets().map(|p| Body::Owned(p.to_vec())).collect(),
            one => vec![one],
        }
    }
    /// `bodies` as the packets they hold, each its own bytes.
    pub fn flatten(bodies: &[Body]) -> Vec<Vec<u8>> {
        bodies
            .iter()
            .flat_map(|b| b.packets().into_iter().map(<[u8]>::to_vec))
            .collect()
    }
    /// The bytes as a vector of their own (copied when shared; a run's packets back to
    /// back, which is every packet's bytes and no packet's framing).
    pub fn into_vec(self) -> Vec<u8> {
        match self {
            Self::Owned(bytes) | Self::FromMod(bytes) => bytes,
            Self::Shared(bytes) => bytes.to_vec(),
            Self::Run(run) => run.range().to_vec(),
        }
    }
}

impl std::ops::Deref for Body {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Owned(bytes) | Self::FromMod(bytes) => bytes,
            Self::Shared(bytes) => bytes,
            Self::Run(run) => run.range(),
        }
    }
}

impl From<Vec<u8>> for Body {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Owned(bytes)
    }
}

/// Bodies are equal when their bytes are, shared or not.
impl PartialEq for Body {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}
impl Eq for Body {}
impl PartialEq<Vec<u8>> for Body {
    fn eq(&self, other: &Vec<u8>) -> bool {
        **self == other[..]
    }
}

impl std::fmt::Debug for Body {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&**self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf_with(packets: &[&[u8]]) -> Arc<RunBuf> {
        let mut buf = RunBuf::default();
        for p in packets {
            buf.push(p);
        }
        Arc::new(buf)
    }

    #[test]
    fn a_run_is_its_packets_in_order() {
        let packets: [&[u8]; 4] = [b"one", b"", b"three!", b"four four"];
        let buf = buf_with(&packets);
        let body = Run::new(&buf, 1, 4).into_body();
        assert_eq!(body.packets(), packets[1..].to_vec());
        assert_eq!(
            Body::flatten(std::slice::from_ref(&body)),
            packets[1..].to_vec()
        );
        assert_eq!(body.clone().into_packets(), packets[1..].to_vec());
        assert_eq!(&*body, b"three!four four".as_slice());
        assert_eq!(body.clone().into_vec(), b"three!four four".to_vec());
        assert_eq!(
            body.unpack()
                .into_iter()
                .map(|b| b.into_vec())
                .collect::<Vec<_>>(),
            packets[1..].to_vec()
        );
    }

    #[test]
    fn a_run_extends_only_contiguously_in_the_same_buffer() {
        let buf = buf_with(&[b"a", b"b", b"c"]);
        let other = buf_with(&[b"x", b"y"]);
        let mut run = Run::new(&buf, 0, 1);
        assert!(run.extend(&buf, 1, 3));
        assert_eq!(run.packet_count(), 3);
        assert!(!run.extend(&buf, 0, 1), "a gap is not contiguous");
        assert!(
            !run.extend(&other, 3, 4),
            "another buffer is not contiguous"
        );
        assert_eq!(
            run.packets().collect::<Vec<_>>(),
            [b"a".as_slice(), b"b", b"c"]
        );
    }

    /// The case that blocked the first version of runs: a 1 KiB range of a buffer that also
    /// holds a 10 MiB packet keeps the whole buffer alive, so it is charged the whole buffer.
    #[test]
    fn a_small_range_is_charged_the_buffer_it_keeps_alive() {
        let small = vec![7u8; 1024];
        let huge = vec![9u8; 10 << 20];
        let buf = buf_with(&[&small, &huge]);
        let body = Run::new(&buf, 0, 1).into_body();
        assert_eq!(body.len(), 1024);
        assert!(
            body.retained() >= (10 << 20) + 1024,
            "retained {} charges the whole buffer, not the range",
            body.retained()
        );
        // Two disjoint ranges of the same buffer charge it between them: the charges of
        // one client's queued ranges cover its unique pinned memory.
        let other = Run::new(&buf, 1, 2).into_body();
        assert!(body.retained() + other.retained() >= buf.retained());
    }

    /// Through the builder the same two packets never share a chunk: the cap flushes before
    /// the huge packet, which then sits alone past the cap.
    #[test]
    fn the_builder_caps_chunks_so_a_small_range_pins_at_most_a_chunk() {
        let mut builder = RunBuilder::default();
        builder.push(&vec![7u8; 1024]);
        let after_small = builder.mark();
        builder.push(&vec![9u8; 10 << 20]);
        builder.push(b"after");
        let chunks = builder.finish();
        assert_eq!(chunks.len(), 3, "small, huge alone, after");
        assert_eq!(
            after_small,
            RunMark {
                chunk: 0,
                packet: 1
            }
        );
        let small_run = Run::new(&chunks[0], 0, 1).into_body();
        assert!(
            small_run.retained() < (10 << 20),
            "the 1 KiB packet does not pin the 10 MiB one (retained {})",
            small_run.retained()
        );
        assert!(small_run.retained() <= RUN_MAX_BYTES * 2 + 4096);
        let huge_run = Run::new(&chunks[1], 0, 1).into_body();
        assert!(huge_run.retained() >= 10 << 20);
        assert_eq!(huge_run.packets(), [vec![9u8; 10 << 20].as_slice()]);
    }

    #[test]
    fn the_builder_never_takes_a_chunk_past_the_cap_with_whole_packets() {
        let mut builder = RunBuilder::default();
        let packet = vec![3u8; 100];
        for _ in 0..5_000 {
            builder.push(&packet);
        }
        let chunks = builder.finish();
        assert!(
            chunks.len() > 1,
            "5000 packets were split ({} chunks)",
            chunks.len()
        );
        let mut total = 0u32;
        for chunk in &chunks {
            total += chunk.mark();
            let bytes: usize = (0..chunk.mark()).map(|i| chunk.packet(i).len()).sum();
            assert!(bytes <= RUN_MAX_BYTES, "a chunk of {bytes} bytes");
            assert!(
                chunk.retained() <= RUN_MAX_BYTES * 2 + 4096,
                "a chunk charges at most about twice the cap ({})",
                chunk.retained()
            );
        }
        assert_eq!(total, 5_000);
    }

    /// A queued run's charge covers what it pins even when the packet is past the cap:
    /// retained is the packet's own chunk.
    #[test]
    fn an_oversized_packet_is_charged_its_own_chunk() {
        let mut builder = RunBuilder::default();
        builder.push(&vec![5u8; RUN_MAX_BYTES + 1]);
        let chunks = builder.finish();
        assert_eq!(chunks.len(), 1);
        let body = Run::new(&chunks[0], 0, 1).into_body();
        assert!(body.retained() > RUN_MAX_BYTES);
        assert!(body.retained() <= (RUN_MAX_BYTES + 1) * 2);
    }
}
