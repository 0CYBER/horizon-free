use super::{ConnReader, ConnWriter, Framed, Framing, IoSlice, Result};
use crate::buf::write_varint;

/// Reusable buffers for one post-login relay direction. Only keep compressed
/// input when the destination can actually use it.
pub struct ForwardScratch {
    reuse: Option<Framing>,
    body: Vec<u8>,
    contents: Vec<u8>,
    wire: Vec<u8>,
    /// Insert the borrowed contents of packet `i` after byte offset `end` in `wire`.
    retained: Vec<(usize, usize)>,
}

impl ForwardScratch {
    pub fn new(reader: &ConnReader, writer: &ConnWriter) -> Self {
        let source = reader.framing();
        Self {
            reuse: writer.can_forward(source).then_some(source),
            body: Vec::new(),
            contents: Vec::new(),
            wire: Vec::new(),
            retained: Vec::new(),
        }
    }

    pub fn recv(&self, reader: &mut ConnReader) -> Result<Framed> {
        reader
            .recv_with(self.reuse == Some(reader.framing()), &mut Vec::new())
            .map(Framed::from)
    }

    pub fn buffered(&self, reader: &mut ConnReader) -> Result<Option<Framed>> {
        Ok(reader
            .buffered_with(self.reuse == Some(reader.framing()))?
            .map(Framed::from))
    }

    /// Release a large burst outside the destination writer lock.
    pub fn release_large_buffers(&mut self) {
        for buf in [&mut self.body, &mut self.contents, &mut self.wire] {
            if buf.capacity() > 256 << 10 {
                buf.clear();
                buf.shrink_to(64 << 10);
            }
        }
    }
}

impl ConnWriter {
    fn can_forward(&self, source: Framing) -> bool {
        matches!(source, Framing::Network(Some(_)))
            && self.framing() == source
            && self.for_client_is_plain()
            && self.adapter.is_none()
    }

    /// Forward packets read through `scratch`, in order and without modifying them.
    pub fn forward_batch(&mut self, items: &[Framed], scratch: &mut ForwardScratch) -> Result<()> {
        let reuse = scratch.reuse.is_some_and(|source| self.can_forward(source));
        let ForwardScratch {
            body,
            contents,
            wire,
            retained,
            ..
        } = scratch;
        wire.clear();
        retained.clear();
        for (i, packet) in items.iter().enumerate() {
            if reuse && let Some(frame) = &packet.compressed {
                if self.encrypted() {
                    // The cipher needs writable bytes and advances in packet order.
                    self.frame_into(frame, wire);
                } else {
                    let start = wire.len();
                    write_varint(wire, frame.len() as i32);
                    retained.push((wire.len(), i));
                    self.count_frames(1, (wire.len() - start + frame.len()) as i64);
                }
            } else {
                body.clear();
                write_varint(body, packet.id);
                body.extend_from_slice(&packet.payload);
                self.frame_body_into(body, contents, wire)?;
            }
        }
        if retained.is_empty() {
            if !wire.is_empty() {
                self.write_framed(wire)?;
            }
            return Ok(());
        }

        // Interleave runs of ordinary packets and length prefixes with the original
        // zlib streams. Bound stack space even for a batch of many tiny packets.
        let mut start = 0;
        for chunk in retained.chunks(32) {
            let mut slices = [IoSlice::new(&[]); 65];
            let mut n = 0;
            for &(end, i) in chunk {
                slices[n] = IoSlice::new(&wire[start..end]);
                slices[n + 1] = IoSlice::new(items[i].compressed.as_deref().unwrap());
                n += 2;
                start = end;
            }
            if chunk.last() == retained.last() && start < wire.len() {
                slices[n] = IoSlice::new(&wire[start..]);
                n += 1;
            }
            self.write_frame(&mut slices[..n])?;
        }
        Ok(())
    }
}
