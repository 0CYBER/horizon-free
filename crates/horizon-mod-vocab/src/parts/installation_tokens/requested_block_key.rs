//! Narrow identity reads for API-owned fixtures.
/// Look up only the requested identity, without exposing its owning table.
#[cfg(any(test, feature = "testing"))]
pub fn requested_block_key(id: &str) -> Option<crate::BlockKey> {
    crate::parts::requested_keys()
        .blocks
        .slot(id)
        .map(crate::BlockKey)
}
