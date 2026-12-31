use super::*;
use crate::game::native_guest_turn_tests::with_guests;
use horizon_core::provenance::{Alert, Census, Flush, Minted, Policy, Sink, Transaction, Verdict};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Mints(Arc<Mutex<Vec<(String, u32)>>>);
impl Sink for Mints {
    fn policy(&self) -> Policy {
        // Dirt mints are recorded (as the antidupe ledger's policy does
        // for its mint items); untracked stackables prepare no event.
        let mut policy = Policy::default();
        policy.mint_items = ["minecraft:dirt".into()].into();
        policy
    }
    fn reserve(&self, count: u32) -> std::ops::Range<u64> {
        1..1 + u64::from(count)
    }
    fn transaction(&self, _: &Transaction<'_>) -> Verdict {
        Verdict::Allow
    }
    fn census(&self, _: &Census<'_>) {}
    fn alerts(&self, _: &mut Vec<Alert>) {}
    fn flush(&self, _: Flush) {}
    fn minted(&self, m: &Minted) {
        self.0.lock().unwrap().push((m.item.to_string(), m.count));
    }
}

#[test]
#[ignore = "daily"]
fn a_hopper_command_mint_records_the_capped_count() {
    check_block_mint(HOPPER_SLOTS);
}

#[test]
#[ignore = "daily"]
fn a_chest_command_mint_records_the_capped_count() {
    check_block_mint(27);
}

#[test]
#[ignore = "daily"]
fn ignored_bookshelf_write_succeeds_without_a_mint() {
    with_guests(|game| {
        let mints = Arc::new(Mutex::new(Vec::new()));
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(Arc::new(Mints(mints.clone()))));
        game.world
            .block_entities
            .insert((4, 200, 4), BlockEntity::ChiseledBookshelf(Box::default()));
        let slot = Slot::Block([4, 200, 4], 0);
        assert!(game.slot_set_minted_by_command(
            &slot,
            Some(ItemStack::new("minecraft:dirt", 1)),
            None
        ));
        assert!(game.slot_get(&slot).is_none());
        assert!(mints.lock().unwrap().is_empty());
    });
}

fn check_block_mint(slots: usize) {
    with_guests(|game| {
        let mints = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(Mints(mints.clone()));
        game.lan.as_mut().unwrap().hub.set_provenance(Some(sink));
        game.world
            .block_entities
            .insert((4, 200, 4), BlockEntity::Chest(vec![None; slots]));
        let slot = Slot::Block([4, 200, 4], 0);
        assert!(game.slot_set_minted_by_command(
            &slot,
            Some(ItemStack::new("minecraft:dirt", 99)),
            None,
        ));
        assert_eq!(*mints.lock().unwrap(), vec![("minecraft:dirt".into(), 64)]);
        assert_eq!(game.slot_get(&slot).unwrap().count, 64);
    });
}

/// `Fireball.setItem` keeps one of the stack, so one is what was made.
#[test]
#[ignore = "daily"]
fn a_command_mint_for_a_fireball_records_the_one_it_keeps() {
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    with_guests(|game| {
        let mints = Arc::new(Mutex::new(Vec::new()));
        let sink: Arc<Mints> = Arc::new(Mints(mints.clone()));
        game.lan.as_mut().unwrap().hub.set_provenance(Some(sink));
        let at = horizon_core::geometry::Vec3::new(4.5, 70.0, 4.5);
        let mut fireball = Projectile::new(ProjectileKind::SmallFireball, at, None);
        fireball.id = 900;
        game.creatures.projectiles.push(fireball);
        assert!(game.slot_set_minted_by_command(
            &Slot::Projectile(900),
            Some(ItemStack::new("minecraft:dirt", 3)),
            None,
        ));
        assert_eq!(*mints.lock().unwrap(), vec![("minecraft:dirt".into(), 1)]);
    });
}

/// The mint a command write records is the count the container accepted:
/// 100 dirt written to an empty ender slot store 64 and record 64, never
/// the requested 100 (`slot_set_minted_by_command` limits before it
/// prepares the mint).
#[test]
#[ignore = "daily"]
fn a_command_mint_for_an_over_max_ender_write_records_the_stored_count() {
    with_guests(|game| {
        let mints = Arc::new(Mutex::new(Vec::new()));
        let sink: Arc<Mints> = Arc::new(Mints(mints.clone()));
        game.lan.as_mut().unwrap().hub.set_provenance(Some(sink));
        game.ender_items = vec![None; 27];
        assert!(game.slot_set_minted_by_command(
            &Slot::Ender(0),
            Some(ItemStack::new("minecraft:dirt", 100)),
            None,
        ));
        assert_eq!(game.ender_items[0].as_ref().map(|s| s.count), Some(64));
        assert_eq!(
            *mints.lock().unwrap(),
            vec![("minecraft:dirt".to_string(), 64)]
        );
    });
}
