use super::*;

/// `ThrownEnderpearl.isAllowedToTeleportOwner` in the pearl's own
/// dimension: only a living, awake owner takes the pearl. Vanilla's
/// `onHit` discards the pearl (and skips the 5 damage) otherwise.
#[test]
fn a_dead_or_sleeping_owner_cannot_take_its_pearl() {
    assert!(owner_can_take_pearl(true, false), "alive and awake");
    assert!(!owner_can_take_pearl(false, false), "a dead owner");
    assert!(!owner_can_take_pearl(true, true), "a sleeping owner");
    assert!(!owner_can_take_pearl(false, true), "dead in bed");
}
