//! Bytes last written to a GPU buffer, so unchanged per-frame data is not uploaded again.

/// Remembers the last bytes written to one destination buffer. A compare-before-write cache
/// for per-frame `queue.write_buffer` calls whose input can stay the same across frames.
#[derive(Clone, Default)]
pub(super) struct UploadCache {
    bytes: Vec<u8>,
    valid: bool,
}

impl UploadCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns true when `data` differs from what was last recorded, then records it.
    /// Returns false when the destination already holds `data`.
    pub fn changed(&mut self, data: &[u8]) -> bool {
        if self.valid && self.bytes == data {
            return false;
        }
        self.bytes.clear();
        self.bytes.extend_from_slice(data);
        self.valid = true;
        true
    }

    /// Makes the next `changed` return true, after the destination buffer was recreated.
    pub fn invalidate(&mut self) {
        self.valid = false;
    }
}

#[cfg(test)]
mod tests {
    use super::UploadCache;

    #[test]
    fn unchanged_bytes_are_not_uploaded_again() {
        let mut cache = UploadCache::new();
        assert!(cache.changed(b"first"), "no upload recorded yet");
        assert!(!cache.changed(b"first"), "same bytes are skipped");
        assert!(cache.changed(b"second"), "changed bytes upload");
        assert!(
            cache.changed(b"first"),
            "bytes before the last upload upload"
        );
        assert!(cache.changed(b"first "), "a different length uploads");
        assert!(cache.changed(b""));
        assert!(!cache.changed(b""));
    }

    #[test]
    fn recreating_the_buffer_forces_one_upload() {
        let mut cache = UploadCache::new();
        assert!(cache.changed(b"block"));
        assert!(!cache.changed(b"block"));
        cache.invalidate();
        assert!(cache.changed(b"block"), "a new buffer starts empty");
        assert!(!cache.changed(b"block"));
    }
}
