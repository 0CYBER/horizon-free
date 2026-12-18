//! The rules a server of this game plays by, set from above (docs/layers.md): what a PvP & HUD
//! option turns on in a world this game hosts, or what a dedicated server's `server.toml` says.
//! One server runs per process (single player's, a LAN host's or a dedicated server's), so one
//! set serves it: the window that owns it writes, the server thread reads.
use std::sync::atomic::{AtomicBool, Ordering};

/// 1.8.9's melee rules: no attack cooldown or sweep, 1.8.9 weapon damage, effects,
/// enchantments and critical hits (`horizon_client::legacy_combat`). Off is 26.3's, vanilla's.
static LEGACY_COMBAT: AtomicBool = AtomicBool::new(false);

/// Whether melee hits follow 1.8.9's rules.
pub fn legacy_combat() -> bool {
    LEGACY_COMBAT.load(Ordering::Relaxed)
}

/// Sets [`legacy_combat`]: the PvP & HUD option in a world this game hosts, or `[combat]`
/// `legacy` in a dedicated server's `server.toml` (docs/pvp.md).
pub fn set_legacy_combat(on: bool) {
    LEGACY_COMBAT.store(on, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rule is the process's and tests run in parallel: one at a time, each restored.
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn legacy_combat_is_off_until_set() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let before = legacy_combat();
        set_legacy_combat(false);
        assert!(!legacy_combat(), "26.3's rules are vanilla's");
        set_legacy_combat(true);
        assert!(legacy_combat());
        set_legacy_combat(before);
    }
}
