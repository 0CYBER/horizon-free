//! Mob sounds and particles, and the game events they broadcast.
use super::super::{Game, LevelSound, RandomSource, Result, Species, Vec3, Who, full_id};
use horizon_world::registry::BlockStateId;

impl Game<'_> {
    pub(super) fn broadcast_mob_entity_event(&mut self, mob: u32, event: i8, at: [f64; 3]) {
        // Ravager.roar (event 69 ends it): with the raw mob_griefing rule (not
        // canEntityGrief), ROAR_TARGET_WITH_GRIEFING also takes the armor stands.
        if event == 69
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
            && let Some(area) = self
                .mobs
                .iter()
                .find(|m| m.id == mob && m.species() == Species::Ravager)
                .map(|m| m.bounds().inflate(Vec3::new(4.0, 4.0, 4.0)))
        {
            self.roar_pushes_armor_stands(area, at);
        }
        self.lan_entity_event(mob as i32, event, at)
    }

    pub(super) fn mob_level_particles(
        &mut self,
        kind: &'static str,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: u32,
    ) {
        if let Some(ty) = horizon_client::particles::ParticleType::from_name(kind) {
            let options = horizon_client::particles::ParticleOptions::simple(ty);
            self.particles
                .send_particles(&options, at, spread, speed, count);
            self.lan_level_particles(&options, at, spread, speed, count, None);
        }
    }

    // The LAN packet has no item for a particle yet: the host's window only.
    pub(super) fn mob_item_particles(
        &mut self,
        item: &'static str,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: u32,
    ) {
        let options = self.item_particle(&horizon_client::items::ItemStack::new(item, 1));
        self.particles
            .send_particles(&options, at, spread, speed, count);
    }

    pub(super) fn mob_level_sound(
        &mut self,
        sound: &'static str,
        at: [f64; 3],
        volume: f32,
        spread: f32,
    ) {
        // WitherBoss.customServerAiStep: the spawn roar is global
        // level event 1023 at the block position.
        if sound == "entity.wither.spawn" {
            let pos = at.map(|v| v.floor() as i32);
            self.global_level_event(1023, pos, 0);
        } else {
            // The client's own level random: nothing drawn from the server's.
            let mut r = horizon_core::random::LegacyRandom::new(
                self.world.game_time.wrapping_mul(341_873_128_712),
            );
            let pitch = (r.next_float() - r.next_float()) * spread + 1.0;
            self.audio.play(&full_id(sound), Some(at), volume, pitch)
        }
    }

    pub(super) fn mob_uniform_level_sound(
        &mut self,
        sound: &'static str,
        at: [f64; 3],
        volume: f32,
        scale: f32,
        base: f32,
    ) {
        // The client's own level random: nothing drawn from the server's.
        let mut r = horizon_core::random::LegacyRandom::new(
            self.world.game_time.wrapping_mul(341_873_128_712),
        );
        let pitch = r.next_float() * scale + base;
        self.audio.play(&full_id(sound), Some(at), volume, pitch)
    }

    pub(super) fn post_mob_game_event(
        &mut self,
        event: &'static str,
        at: [f64; 3],
        source: u32,
        state: BlockStateId,
    ) {
        let state = match event {
            "minecraft:flap"
                if self.mobs.iter().any(|m| {
                    m.id == source && matches!(m.species(), Species::Chicken | Species::Parrot)
                }) =>
            {
                None
            }
            // A mob's own `gameEvent(..)` calls: Armadillo.rollUp/rollOut's ENTITY_ACTION,
            // PRIME_FUSE, EAT, a fox's DRINK, the shulker's lid, an evoker's vexes
            // (ENTITY_PLACE), TELEPORT, EQUIP/UNEQUIP, updateFallFlying's ELYTRA_GLIDE,
            // a wandering trader's ITEM_INTERACT_START/FINISH around its drink.
            "minecraft:entity_action"
            | "minecraft:item_interact_start"
            | "minecraft:item_interact_finish"
            | "minecraft:prime_fuse"
            | "minecraft:eat"
            | "minecraft:drink"
            | "minecraft:container_open"
            | "minecraft:container_close"
            | "minecraft:entity_place"
            | "minecraft:teleport"
            | "minecraft:equip"
            | "minecraft:unequip"
            | "minecraft:elytra_glide" => None,
            "minecraft:block_place" | "minecraft:block_destroy" => Some(state),
            // The sculk layer tracks steps and bee/bat flaps itself
            // (`entity_motion_events`, `tick_mob_sculk_events`). Birds
            // above use their movement's flyDist/nextFlap threshold.
            _ => return,
        };
        let ctx = self.who_context(Some(Who::Mob(source)), state);
        self.post_game_event(event, at, ctx);
    }

    /// `Cat.hiss`: `makeSound`.
    pub(super) fn play_cat_hiss(&mut self, mob: u32) -> Result<()> {
        let mut events = Vec::new();
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            let sound = horizon_client::mobs::finalize::variant_sound(m, "hiss")
                .unwrap_or("entity.cat.hiss");
            m.voice(sound, &mut events);
        }
        self.handle_mob_events(events)
    }

    pub(super) fn mob_particle_burst(&mut self, kind: &'static str, at: [f64; 3], count: u32) {
        // Mob particle bursts (hearts, smoke, splashes) around a point.
        if let Some(ty) = horizon_client::particles::ParticleType::from_name(kind) {
            if kind.starts_with("item_") {
                self.ensure_item_particle_sprites();
            }
            let options = horizon_client::particles::ParticleOptions::simple(ty);
            if ty == horizon_client::particles::ParticleType::SonicBoom {
                self.lan_sonic_boom(&options, at);
            }
            // Count 0: one particle exactly there, at rest.
            if count == 0 {
                self.particles.add(&options, at, [0.0; 3]);
            }
            for _ in 0..count {
                let r = &mut self.world.random;
                let p = [
                    at[0] + (f64::from(r.next_float()) - 0.5),
                    at[1] + (f64::from(r.next_float()) - 0.5) * 0.5,
                    at[2] + (f64::from(r.next_float()) - 0.5),
                ];
                let v = [
                    r.next_gaussian() * 0.02,
                    r.next_gaussian() * 0.02,
                    r.next_gaussian() * 0.02,
                ];
                self.particles.add(&options, p, v);
            }
        }
    }

    pub(super) fn mob_particle_at(&mut self, kind: &'static str, at: [f64; 3], velocity: [f64; 3]) {
        if let Some(ty) = horizon_client::particles::ParticleType::from_name(kind) {
            let options = horizon_client::particles::ParticleOptions::simple(ty);
            self.particles.add(&options, at, velocity);
        }
    }

    pub(super) fn mob_block_break_effect(&mut self, pos: [i32; 3], block: [i32; 3]) {
        // Turtle.aiStep broadcasts LevelEvent 2001, not the
        // particles themselves: the event carries the particles and
        // the sand's break sound, and reaches the clients the same
        // way a broken block's does.
        let state = self.world.block(block[0], block[1], block[2]);
        self.level_event_at(2001, pos, state.0 as i32);
    }

    pub(super) fn mob_colored_particle(&mut self, at: [f64; 3], color: [f32; 3]) {
        let [r, g, b] = color;
        let options = horizon_client::particles::ParticleOptions::colored(
            horizon_client::particles::ParticleType::EntityEffect,
            [r, g, b, 1.0],
        );
        self.particles.add(&options, at, [0.0; 3]);
    }

    pub(super) fn apply_event_effect_to_mob(
        &mut self,
        target: u32,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
    ) {
        if let Some(t) = self.mobs.iter_mut().find(|m| m.id == target) {
            t.add_effect(effect, ticks, amplifier);
        }
    }

    pub(super) fn play_bound_mob_sound(
        &mut self,
        mob: u32,
        sound: &'static str,
        source: mod_api::SoundSource,
        at: [f64; 3],
        volume: f32,
        pitch: f32,
    ) {
        let name = full_id(sound);
        let sound = LevelSound::new(&name, at, volume, pitch).in_source(source);
        self.play_bound_sound(sound, mob, None);
    }

    // `FarmlandBlock.turnToBaseBlock` and `TurtleEggBlock.decreaseEggs`:
    // the landing's own block change posts its game event, from the
    // mob that landed (`Context.of(entity, state)`) unless the block
    // destroyed itself under it (`Context.of(state)`).
    pub(super) fn post_mob_landing_event(
        &mut self,
        event: &'static str,
        at: [i32; 3],
        source: Option<u32>,
        state: BlockStateId,
    ) {
        let who = source.map(Who::Mob);
        self.post_block_game_event(event, at, who, Some(state));
    }
}
