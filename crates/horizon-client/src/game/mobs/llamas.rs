//! Llamas on the game side: `AbstractChestedHorse.mobInteract` and
//! `Llama.handleEating` (wheat and hay), chests, carpets, shearing a carpet
//! off and riding.
use super::Game;
use horizon_client::actions::Action;
use horizon_client::mobs::{equine, llama};
use horizon_core::random::RandomSource;

impl Game<'_> {
    /// A sound at the llama's feet, unless it is silent, its pitch from two
    /// floats of the llama's own random.
    fn llama_sound(&mut self, index: usize, sound: &str) {
        let m = &mut self.mobs[index];
        let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
        if !m.silent {
            let feet = [m.position.x, m.position.y, m.position.z];
            self.audio.play(sound, Some(feet), 1.0, pitch);
        }
    }
    /// `Llama.handleEating`: wheat and hay bales heal, age up a baby, raise
    /// the temper and, from a hay bale, put a tame adult in love.
    fn feed_llama(&mut self, index: usize, item: &str) -> bool {
        let (age_up, temper, heal) = match item {
            "minecraft:wheat" => (10, 3, 2.0),
            "minecraft:hay_block" => (90, 6, 10.0),
            _ => return false,
        };
        let m = &self.mobs[index];
        let eligible = item == "minecraft:hay_block"
            && m.extra.tame
            && m.extra.age == 0
            && m.extra.in_love <= 0;
        let Some((mut index, loved)) = self.animal_love_decision(index, eligible) else {
            return true;
        };
        let cause = self.acting_player_uuid();
        let m = &mut self.mobs[index];
        let loved = loved && m.extra.tame;
        let mut used = eligible;
        if loved {
            m.extra.in_love = 600;
            m.extra.love_player = true;
            // Animal.setInLove: the feeder, saved as LoveCause.
            m.extra.love_cause = Some(cause);
        }
        if m.health < m.attrs.max_health {
            m.heal(&self.loop_context, heal);
            used = true;
        }
        if m.is_baby() && !m.extra.age_locked {
            // `Llama.handleEating`: the HAPPY_VILLAGER's `getRandomX(1.0)`,
            // `getRandomY() + 0.5` and `getRandomZ(1.0)` each draw a double
            // from the llama's own random. The discards advance its stream
            // as on a server (whose `Level.addParticle` shows nothing); the
            // sparkle shown here is drawn by the particle system, as
            // `feed_mount` leaves its own to the client's copy.
            let (feet, width, height) = (
                [m.position.x, m.position.y, m.position.z],
                f64::from(m.width()),
                f64::from(m.height()),
            );
            horizon_client::particles::around_self(
                &mut m.random,
                feet,
                width,
                height,
                horizon_client::particles::Burst::HORSE_EATING,
                |_, _| {},
            );
            let id = m.id;
            self.particles_around_mob(
                id,
                "happy_villager",
                horizon_client::particles::Burst::HORSE_EATING,
            );
            let Some(grown) = self.age_up_fed_mount(index, age_up) else {
                self.consume_held();
                return true;
            };
            index = grown;
            used = true;
        }
        let m = &mut self.mobs[index];
        if (used || !m.extra.tame) && equine::temper(m) < llama::MAX_TEMPER {
            equine::modify_temper(m, temper);
            used = true;
        }
        if !used {
            return false;
        }
        // Animal.setInLove: entity event 18.
        let sound_index = if loved {
            let id = self.mobs[index].id;
            self.love_cause.insert(id, self.lan_acting);
            let kind = self.mobs[index].kind.id.clone();
            self.native_entity_enter_love_mode(id, &kind, self.lan_acting_uuid);
            let current = self.feeding_animal_index(index, id);
            if current.is_some() {
                self.mob_event_particles(id, 18);
            }
            current
        } else {
            Some(index)
        };
        if let Some(index) = sound_index {
            // A silent llama's mouthful draws no pitch, a chest's does.
            if !self.mobs[index].silent {
                self.llama_sound(index, "minecraft:entity.llama.eat");
            }
        }
        self.consume_held();
        true
    }
    /// `AbstractChestedHorse.mobInteract` and `AbstractHorse.mobInteract` for
    /// llamas and trader llamas. Returns whether the click was used.
    pub(super) fn interact_llama(&mut self, index: usize, item: &str) -> bool {
        let m = &self.mobs[index];
        if !m.alive() || Some(m.id) == self.riding {
            return false;
        }
        let sneaking = self.keys.held(Action::Sneak);
        let vehicle = m.rider.is_some() || self.mount_passenger_count(m.id) > 0;
        let (baby, tamed) = (m.is_baby(), m.extra.tame);
        // Entity.interact, before mobInteract: shears take a carpet off
        // (`Equippable.canBeSheared`), not from a ridden llama
        // (`canShearEquipment`) nor by a sneaking player.
        if self.held_shears(super::item_abilities::ability::SHEARS_REMOVE_ARMOR)
            && !vehicle
            && !sneaking
            && let Some(carpet) = m.extra.body_stack()
            && carpet.item.starts_with("minecraft:")
            && carpet.item.ends_with("_carpet")
            && !self.kept_on(carpet)
        {
            self.shear_equipment(
                index,
                horizon_items::equipment::BODY,
                "minecraft:item.llama_carpet.unequip",
            );
            return true;
        }
        let open_inventory = !baby && tamed && sneaking;
        // AbstractChestedHorse.mobInteract's prologue: a baby while the
        // player holds a golden dandelion in either hand
        // (`LivingEntity.isHolding`, both hands) goes straight to
        // `AbstractHorse.mobInteract` -- no `fedFood`, anger or chest.
        // A baby fed there still ages through `Animal.mobInteract` below.
        let holding_dandelion = item == "minecraft:golden_dandelion"
            || self
                .inventory
                .get(self.selected)
                .and_then(|s| s.as_ref())
                .is_some_and(|s| &*s.item == "minecraft:golden_dandelion")
            || self
                .offhand
                .as_ref()
                .is_some_and(|s| &*s.item == "minecraft:golden_dandelion");
        if !vehicle && !open_inventory && !(baby && holding_dandelion) && !item.is_empty() {
            if self.mobs[index].kind.food.iter().any(|f| f == item) {
                return self.feed_llama(index, item);
            }
            if !tamed {
                let mut events = Vec::new();
                equine::make_mad(&mut self.mobs[index], &mut events);
                let _ = self.handle_mob_events(events);
                return true;
            }
            if !self.mobs[index].extra.chested && item == "minecraft:chest" {
                self.mobs[index].extra.chested = true;
                self.llama_sound(index, "minecraft:entity.llama.chest");
                self.consume_held();
                return true;
            }
        }
        // AbstractHorse.mobInteract: a vehicle or a baby goes to
        // `Animal.mobInteract`. A baby that can still age up, clicked with
        // its food in the acting hand, is fed there: the item is used up
        // and `ageUp` adds a tenth of the time left (`forced`), with no
        // temper, heal, particles or sound -- those are `fedFood`'s alone,
        // and a llama's eating sound is `Animal`'s empty one. The guarded
        // baby and a ridden baby both reach `Animal` this way; anything
        // else passes.
        if vehicle || baby {
            if baby
                && horizon_client::mobs::ai::can_age_up(m)
                && m.kind.food.iter().any(|f| f == item)
            {
                let secs = (-m.extra.age / 20) as f32 * 0.1;
                horizon_client::mobs::ai::age_up(&mut self.mobs[index], secs as i32, true);
                self.consume_held();
                return true;
            }
            return false;
        }
        if tamed && sneaking {
            // AbstractHorse.openCustomInventoryScreen.
            self.open_mount_menu(index);
            return true;
        }
        let m = &self.mobs[index];
        if let Some(held) = self.held()
            && self.body_armor_fits(m.species(), &m.kind.id, held)
            && m.extra.body_id().is_none()
        {
            self.equip_mount_body(index, held.clone());
            return true;
        }
        // TraderLlama.doPlayerRide: not while a wandering trader leads it.
        if self.is_led_by_trader(index) {
            return true;
        }
        // doPlayerRide; mounting drops a lead.
        let id = self.mobs[index].id;
        let species = self.mobs[index].species();
        if self.mount_passenger_count(id) >= Self::mount_capacity(species) {
            return false;
        }
        if !self.native_may_board(id) {
            return true;
        }
        self.break_leash(id, true, false);
        let m = &mut self.mobs[index];
        m.extra.flag = false;
        m.extra.counter = 0;
        self.yaw = m.yaw;
        self.mount.reset_jump();
        self.start_riding(id);
        true
    }
    fn is_led_by_trader(&self, index: usize) -> bool {
        let m = &self.mobs[index];
        m.species() == horizon_client::mobs::Species::TraderLlama
            && matches!(
                m.extra.leash,
                Some(horizon_client::mobs::leash::Holder::Mob(id))
                    if self.mobs.iter().any(|o| o.id == id
                        && o.species() == horizon_client::mobs::Species::WanderingTrader)
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::random::LegacyRandom;

    /// `Llama.handleEating`: feeding a baby draws the happy particle's
    /// position from the llama's own random (`getRandomX`, `getRandomY`,
    /// `getRandomZ` — three doubles), as `feed_mount` discards for a horse,
    /// even though no particle is shown from the shared copy, then the eating
    /// sound's pitch (two floats).
    #[test]
    #[ignore = "daily"]
    fn feeding_a_baby_llama_draws_from_its_own_random() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        let id = game
            .spawn_mob_raw("minecraft:llama", [8.5, 64.0, 8.5], false)
            .unwrap();
        let index = game.mobs.iter().position(|m| m.id == id).unwrap();
        let mut expected = LegacyRandom::new(777);
        {
            let m = &mut game.mobs[index];
            m.extra.age = -1000;
            assert!(m.is_baby());
            m.random = horizon_core::random::EntityRandom::own(expected.clone());
        }
        assert!(game.feed_llama(index, "minecraft:wheat"));
        for _ in 0..3 {
            expected.next_double();
        }
        for _ in 0..2 {
            expected.next_float();
        }
        assert_eq!(game.mobs[index].random.next_long(), expected.next_long());
    }
}
