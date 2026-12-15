use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// A dying mob or player `entity` of `kind` is about to drop `original`
    /// points of experience; the vanilla conditions have been checked.
    /// `attacking_player` is the player who last hurt it, if any. Change
    /// `amount` (0 or less drops nothing), or set `cancel` to drop none. A
    /// sculk catalyst that takes the experience does not call this. Fires
    /// before `living_drops`; item entities still spawn before the orbs from
    /// the resulting amount.
    /// Server-side.
    pub(in crate::game) fn native_living_experience_drop(
        &mut self,
        entity: u32,
        kind: &str,
        attacking_player: Option<u128>,
        original: i32,
        amount: &mut i32,
        cancel: &mut bool,
    ) {
        self.fire_living_experience_drop(entity, kind, attacking_player, original, amount, cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::native_entity_refs::tests::with_game;
    use super::*;
    use horizon_client::mobs::{DamageKind, Mob};
    use horizon_core::geometry::Vec3;
    use mod_api::{Flow, Hooks, LivingDropsEvent, LivingExperienceDropEvent, ModEntry, ServerHost};
    use std::sync::{Arc, Mutex};

    struct OrderObserver {
        events: Arc<Mutex<Vec<&'static str>>>,
        xp_amount: Arc<Mutex<Option<i32>>>,
        drop_count: Arc<Mutex<Option<usize>>>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for OrderObserver {
        fn living_experience_drop(
            &self,
            _: &mut dyn ServerHost,
            event: &mut LivingExperienceDropEvent,
        ) -> Flow {
            self.events.lock().unwrap().push("xp");
            *self.xp_amount.lock().unwrap() = Some(event.amount);
            Flow::Continue
        }

        fn living_drops(&self, _: &mut dyn ServerHost, event: &mut LivingDropsEvent<'_>) -> Flow {
            self.events.lock().unwrap().push("drops");
            *self.drop_count.lock().unwrap() = Some(event.drops.len());
            Flow::Continue
        }
    }

    /// On both mob and player death, `living_experience_drop` fires before
    /// `living_drops`, while item entities still spawn before experience orbs
    /// with unchanged drop and orb results.
    #[test]
    #[ignore = "daily"]
    fn experience_drop_event_precedes_item_drops_while_items_spawn_before_orbs() {
        use crate::game::native_player_death::tests::add_guest;

        let events = Arc::new(Mutex::new(Vec::new()));
        let xp_amount = Arc::new(Mutex::new(None));
        let drop_count = Arc::new(Mutex::new(None));
        let mods = vec![ModEntry::new(
            "death-xp-order",
            Box::new(OrderObserver {
                events: events.clone(),
                xp_amount: xp_amount.clone(),
                drop_count: drop_count.clone(),
            }),
        )]
        .into();

        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.load_server_loot();

                // Mob death (player-killed sheep drops mutton/wool + XP).
                game.next_entity += 1;
                let kind = game.res.mob_types().get("minecraft:sheep").unwrap().clone();
                let mut mob = Mob::new(game.next_entity, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                mob.health = 0.0;
                mob.last_damage = Some((
                    Damage {
                        kind: DamageKind::PlayerAttack,
                        attacker: Some(Who::Player),
                        from: Some([0.0; 3]),
                        attacker_species: None,
                        direct: false,
                        direct_on_fire: false,
                    },
                    0,
                ));
                mob.ai.last_hurt_by_player = 100;
                game.mobs.push(mob.clone());

                game.mob_died(&mob);

                assert_eq!(*events.lock().unwrap(), ["xp", "drops"]);
                let mob_xp = xp_amount.lock().unwrap().expect("mob xp hook fired");
                assert!(mob_xp > 0, "player-killed sheep drops positive experience");
                let mob_drops = drop_count.lock().unwrap().expect("mob drops hook fired");
                assert!(mob_drops > 0, "sheep drops items");
                assert_eq!(game.dropped.len(), mob_drops);
                let total_orb_xp: i32 = game.orbs.iter().map(|o| o.value * o.count as i32).sum();
                assert_eq!(total_orb_xp, mob_xp);
                let max_item_id = game.dropped.iter().map(|d| d.id).max().unwrap();
                let min_orb_id = game.orbs.iter().map(|o| o.id).min().unwrap();
                assert!(
                    max_item_id < min_orb_id,
                    "item drops spawn before experience orbs"
                );

                // Player death (guest with inventory + XP level).
                events.lock().unwrap().clear();
                *xp_amount.lock().unwrap() = None;
                *drop_count.lock().unwrap() = None;
                game.dropped.clear();
                game.orbs.clear();

                add_guest(game);
                game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                    guest.health = 0.0;
                    guest.xp_level = 5;
                    guest.inventory[0] =
                        Some(horizon_client::items::ItemStack::new("minecraft:stone", 2));
                });

                game.guest_die(0, 1);

                assert_eq!(*events.lock().unwrap(), ["xp", "drops"]);
                let player_xp = xp_amount.lock().unwrap().expect("player xp hook fired");
                assert_eq!(player_xp, 35, "level 5 player drops 5 * 7 = 35 experience");
                let player_drops = drop_count.lock().unwrap().expect("player drops hook fired");
                assert_eq!(player_drops, 1);
                assert_eq!(game.dropped.len(), 1);
                assert_eq!(&*game.dropped[0].stack.item, "minecraft:stone");
                let total_player_orb_xp: i32 =
                    game.orbs.iter().map(|o| o.value * o.count as i32).sum();
                assert_eq!(total_player_orb_xp, 35);
                let max_item_id = game.dropped.iter().map(|d| d.id).max().unwrap();
                let min_orb_id = game.orbs.iter().map(|o| o.id).min().unwrap();
                assert!(
                    max_item_id < min_orb_id,
                    "player item drops spawn before experience orbs"
                );
            });
        });
    }
}
