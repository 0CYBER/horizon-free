//! Allays on the game side: the hand-over interaction (`Allay.mobInteract`)
//! and its client prediction. Their tick runs in `horizon_gameplay::allays`, and
//! reaches the delivery and the liked player through [`AllayLevel`].
use super::Game;
use super::level_sounds::LevelSound;
use horizon_client::{
    first_person::Hand,
    items::ItemStack,
    mobs::{Species, allay},
};
use horizon_gameplay::allays::AllayLevel;
use mod_api::SoundSource;

impl Game<'_> {
    /// `Allay.mobInteract`'s `level().playSound(player, this, sound, NEUTRAL,
    /// 2, 1)`, bound to allay `allay`: for every player but the one acting,
    /// whose client played it as it predicted the interaction
    /// (`predict_allay_interaction`).
    fn play_allay_sound(&mut self, sound: &str, at: [f64; 3], allay: u32) {
        let sound = LevelSound::new(sound, at, 2.0, 1.0).in_source(SoundSource::Neutral);
        self.play_bound_sound(sound, allay, self.lan_acting);
    }
    /// The client's `Allay.mobInteract` runs before the server's response.
    /// Whether `predict_allay_interaction` would act, on a copy of the allay.
    pub(super) fn allay_would_take(
        &self,
        index: usize,
        hand: Hand,
        offered: Option<ItemStack>,
    ) -> bool {
        let duplicates = offered.as_ref().is_some_and(|s| {
            self.items()
                .item_tags
                .get("minecraft:duplicates_allays")
                .is_some_and(|tag| tag.contains(&*s.item))
        });
        allay::interaction::predict(
            &mut self.mobs[index].clone(),
            offered.as_ref(),
            hand == Hand::Main,
            duplicates,
            self.acting_uuid(),
        )
        .is_some()
    }

    pub(super) fn predict_allay_interaction(
        &mut self,
        index: usize,
        hand: Hand,
        offered: Option<ItemStack>,
    ) -> bool {
        use allay::interaction::{Interaction, predict};
        let duplicates = offered.as_ref().is_some_and(|s| {
            self.items()
                .item_tags
                .get("minecraft:duplicates_allays")
                .is_some_and(|tag| tag.contains(&*s.item))
        });
        let actor = self.acting_uuid();
        let Some(result) = predict(
            &mut self.mobs[index],
            offered.as_ref(),
            hand == Hand::Main,
            duplicates,
            actor,
        ) else {
            return false;
        };
        self.play_mob_bound_sound(index, result.sound(), 6, 2.0, 1.0, false);
        match result {
            Interaction::Duplicate | Interaction::Give => {
                self.with_hand(hand, Self::consume_held);
            }
            Interaction::Take(stack) => {
                // Player.addItem returns leftovers on the client without
                // spawning an item entity; the server owns any dropped stack.
                let _ = self.add_stack_to_inventory(stack);
            }
        }
        true
    }

    /// `Allay.aiStep`'s looting and the brain's item behaviours, once a tick.
    pub(super) fn tick_allays(&mut self) {
        horizon_gameplay::allays::tick_allays(self);
    }
    /// The UUID of the player an allay likes (`LIKED_PLAYER`).
    fn allay_liked_uuid(&self, i: usize) -> [i32; 4] {
        horizon_gameplay::allays::liked_uuid(self, i)
    }
    /// `AllayAi.getLikedPlayer`: the player the allay was given an item by,
    /// found by UUID among the host and the guests of the level (the window
    /// is a guest on the server thread), in survival or creative and
    /// within 64 blocks.
    fn allay_liked_player(&self, i: usize) -> Option<horizon_core::geometry::Vec3> {
        horizon_gameplay::allays::liked_player(self, i)
    }
    /// `GoAndGiveItemsToTarget` / `AllayAi.throwItem`: within 3 blocks of
    /// the deposit, one item a tick, each restarting the three-second pause
    /// before it picks anything up again.
    fn allay_deliver(&mut self, i: usize) {
        horizon_gameplay::allays::deliver(self, i);
    }
    /// `Allay.mobInteract`: duplicate when dancing with an amethyst shard,
    /// take the held item, or hand back what it holds.
    pub(super) fn interact_allay(&mut self, index: usize, item: Option<&ItemStack>) -> bool {
        let m = &self.mobs[index];
        if m.species() != Species::Allay || !m.alive() {
            return false;
        }
        let at = [m.position.x, m.position.y, m.position.z];
        let shard = item.is_some_and(|s| {
            self.items()
                .item_tags
                .get("minecraft:duplicates_allays")
                .is_some_and(|tag| tag.contains(&*s.item))
        });
        if m.extra.flag && shard && m.extra.egg_time == 0 {
            let pos = at;
            self.mobs[index].extra.egg_time = 6000;
            if let Some(id) = self.spawn_mob_raw("minecraft:allay", pos, true)
                && let Some(c) = self.mobs.iter_mut().find(|m| m.id == id)
            {
                c.extra.egg_time = 6000;
            }
            // Allay.duplicateAllay: entity event 18, three spawnHeartParticle.
            let id = self.mobs[index].id;
            self.mob_event_particles(id, 18);
            self.play_allay_sound("minecraft:block.amethyst_block.chime", at, id);
            self.consume_held();
            return true;
        }
        let acting = self.acting_uuid();
        let holds = m.extra.main_hand_id().is_some();
        if !holds && let Some(mut given) = item.cloned() {
            // `Allay.mobInteract` hands over one item, its components and all.
            // In creative the hand keeps its stack, so the allay's item is a
            // copy even when the hand holds only one.
            if self.creative || given.count > 1 {
                self.provenance_rekey_copy(&mut given);
            }
            let m = &mut self.mobs[index];
            given.count = 1;
            m.extra.set_main_hand_stack(Some(given));
            // `Allay.mobInteract` remembers LIKED_PLAYER by UUID.
            allay::like_player(m, acting);
            let id = m.id;
            self.play_allay_sound("minecraft:entity.allay.item_given", at, id);

            self.consume_held_for_transfer();
            return true;
        }
        // Allay.mobInteract takes the item back only through an empty main hand.
        if holds && item.is_none() && self.hand == Hand::Main {
            let m = &mut self.mobs[index];
            // The hand's stack keeps the components (a potion) the items came with.
            let held = m
                .extra
                .main_hand_stack()
                .cloned()
                .unwrap_or_else(|| ItemStack::new("minecraft:air", 1));
            m.extra.set_main_hand(None);
            let carried = m.extra.allay.as_mut().and_then(|st| st.inventory.take());
            allay::forget_liked_player(m);
            let id = m.id;
            self.play_allay_sound("minecraft:entity.allay.item_taken", at, id);

            // Allay.mobInteract ends with swing(MAIN_HAND, ...).
            self.mobs[index].swing();
            if let Some(stack) = carried {
                // BehaviorUtils.throwItem(this, stack, this.position()): from
                // 0.3 below the eyes; the vector to its own position is zero,
                // which normalizes to zero velocity, with the default delay.
                let from = [at[0], self.mobs[index].eye_y() - f64::from(0.3f32), at[2]];
                if let Some(thrown_id) = self.spawn_item(stack, from, [0.0; 3], 10) {
                    // BehaviorUtils.throwItem: ItemEntity.setThrower(this).
                    let allay = self.mob_uuid(id);
                    if let Some(thrown) = self.dropped_item_mut(thrown_id) {
                        thrown.thrower = Some(allay);
                    }
                }
            }
            if let Some(rest) = self.add_stack_to_inventory(ItemStack { count: 1, ..held })
                && let Some(eye) = self.eye_position()
            {
                self.spawn_item(rest, eye, [0.0; 3], 0);
            }
            return true;
        }
        false
    }
}

impl AllayLevel for Game<'_> {
    fn allay_deliver(&mut self, i: usize) {
        Game::allay_deliver(self, i);
    }
    fn allay_liked_player(&self, i: usize) -> Option<horizon_core::geometry::Vec3> {
        Game::allay_liked_player(self, i)
    }
    fn allay_liked_uuid(&self, i: usize) -> [i32; 4] {
        Game::allay_liked_uuid(self, i)
    }
}

#[cfg(test)]
mod tests {
    use super::super::lan::LanSettings;
    use super::super::native_entity_refs::tests::with_game;
    use super::super::native_sound_refs::tests::{guest, packets};
    use horizon_client::items::ItemStack;
    use horizon_client::lan::{NetConfig, hub::HubConfig};
    use horizon_client::mobs::Mob;
    use horizon_core::geometry::Vec3;
    use horizon_protocol::packets::play::Clientbound;

    /// `Allay.mobInteract` plays its sound with the player as `except`: the
    /// giver's client played its own copy, so the server's goes only to the
    /// others. Giving an item, then taking it back.
    #[test]
    #[ignore = "daily"]
    fn an_allay_sound_reaches_the_others_but_not_the_actor() {
        with_game(|game| {
            let net = NetConfig {
                listen: false,
                announce: false,
                lod_distance: 0,
                ..NetConfig::lan(0, String::new(), 3)
            };
            let config = HubConfig {
                default_game_mode: 0,
                guest_commands: false,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                dimension: game.dim.id().to_owned(),
                allow_flight: true,
                seed: 0,
                max_players: 3,
                integrated: true,
                levels: game.level_shapes.clone(),
                level_seeds: game.levels.runtime.seeds(),
            };
            let settings = LanSettings {
                port: 0,
                guest_commands: false,
                force_game_mode: false,
            };
            game.lan_host(settings, net, config).unwrap();
            let (actor, rx_actor) = guest(21, 21, [1.0, 64.0, 2.0]);
            let (other, rx_other) = guest(22, 22, [4.0, 64.0, 2.0]);
            game.lan.as_mut().unwrap().hub.guests.extend([actor, other]);
            let kind = game.res.mob_types().get("minecraft:allay").unwrap().clone();
            game.mobs
                .push(Mob::new(50, kind, Vec3::new(2.0, 64.0, 3.0), 0.0));
            let allay = game.mobs.len() - 1;
            let sounds = |rx| {
                packets(rx)
                    .iter()
                    .filter(|p| matches!(p, Clientbound::Sound(_) | Clientbound::SoundEntity(_)))
                    .count()
            };
            let stone = ItemStack::new("minecraft:stone", 1);
            for offered in [Some(&stone), None] {
                packets(&rx_actor);
                packets(&rx_other);
                let acted = game.as_guest(21, |game| game.interact_allay(allay, offered));
                assert_eq!(acted, Some(true), "offered {offered:?}");
                game.lan_broadcast_effects();
                let heard = (sounds(&rx_actor), sounds(&rx_other));
                assert_eq!(heard, (0, 1), "offered {offered:?}");
            }
        });
    }
}
