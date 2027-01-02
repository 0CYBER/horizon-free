//! An end crystal's construction and the blocks its tick reads.
use super::*;
use horizon_items::blocks::contact::CACTUS;

impl Crystal {
    /// `new EndCrystal(level, x, y, z)`: no beam, not invulnerable, on no
    /// ground with no fall (what `Entity`'s constructor leaves).
    pub(in crate::game) fn new(id: u32, position: Vec3, show_bottom: bool, time: i32) -> Self {
        Self {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            position,
            show_bottom,
            time,
            beam: None,
            invulnerable: false,
            fire_ticks: 0,
            fall: (false, 0.0),
            motion: Vec3::ZERO,
            rotation: [0.0, 0.0],
        }
    }
    pub(in crate::game) fn to_nbt(&self, uuid: [i32; 4], raw: Option<&Tag>) -> Tag {
        let mut tag = horizon_client::entity_nbt::vehicle_to_nbt(
            "minecraft:end_crystal",
            self.position,
            self.motion,
            self.rotation,
            self.fall,
            uuid,
            raw,
        );
        if let Tag::Compound(map) = &mut tag {
            map.insert("ShowBottom".into(), Tag::Byte(i8::from(self.show_bottom)));
            if let Some(b) = self.beam {
                map.insert("beam_target".into(), Tag::IntArray(b.to_vec()));
            }
            map.insert(
                "Invulnerable".into(),
                Tag::Byte(i8::from(self.invulnerable)),
            );
            let clamped = self
                .fire_ticks
                .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
            map.insert("Fire".into(), Tag::Short(clamped));
        }
        tag
    }
    pub(in crate::game) fn from_nbt(tag: &Tag, time: i32) -> Option<Self> {
        let (position, motion, _) = horizon_client::entity_nbt::boat_from_nbt(tag)?;
        // Entity.load's setYRot and setXRot skip a non-finite angle and keep the pitch within
        // +-90; /summon's `snapTo` takes both `% 360` (as `ominous_item_spawner.rs` does).
        let [yaw, pitch] = horizon_client::entity_nbt::rotation(tag);
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        let rotation = [
            finite(yaw) % 360.0,
            (finite(pitch) % 360.0).clamp(-90.0, 90.0),
        ];
        Some(Self {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 0,
            position,
            show_bottom: horizon_client::entity_nbt::flag_or(tag, "ShowBottom", true),
            time,
            beam: horizon_client::entity_nbt::home_block_pos(tag.get("beam_target")),
            invulnerable: horizon_client::entity_nbt::flag(tag, "Invulnerable"),
            fire_ticks: tag
                .get("Fire")
                .and_then(horizon_client::nbt_path::short_value)
                .map_or(0, i32::from),
            fall: horizon_client::entity_nbt::ground_from_nbt(tag),
            motion,
            rotation,
        })
    }
    /// `EndCrystal(EntityType, Level)`: draws `time` from the crystal's own
    /// random (`this.random.nextInt(100000)`), or under `HORIZON_STILL` from
    /// its position alone. Never draws from the level's random.
    pub(in crate::game) fn initial_time(position: Vec3, still: bool) -> i32 {
        let drawn = random_source::entity().next_int_bound(100_000).unwrap_or(0);
        Self::start_time(position, drawn, still)
    }
    /// The start of `time` (the spin and bob) for a crystal at `position`: the random draw
    /// vanilla makes, or under `HORIZON_STILL` one seeded from the position alone. Which crystal
    /// gets which draw, and a server's entity ids, follow the order chunks load in, which differs
    /// between launches; the position is the same in every copy of the world. The draw is made
    /// either way, so the random stays where it would be.
    pub(in crate::game) fn start_time(position: Vec3, drawn: i32, still: bool) -> i32 {
        if still {
            horizon_client::mobs::entity_random(0, position)
                .next_int_bound(100_000)
                .unwrap_or(0)
        } else {
            drawn
        }
    }
}

impl Game<'_> {
    /// `EntityDataAccessor.setData` on a crystal: `Entity.load` and
    /// `EndCrystal.readAdditionalSaveData` on the resident entity, whose
    /// unsaved spin stays. False when `tag` has no position.
    pub(in crate::game) fn reload_crystal(&mut self, id: u32, tag: &Tag) -> bool {
        let Some(c) = self.crystals.iter_mut().find(|c| c.id == id) else {
            return false;
        };
        let Some(mut new) = Crystal::from_nbt(tag, c.time) else {
            return false;
        };
        (new.id, new.join) = (c.id, c.join);
        new.rotation = horizon_client::entity_nbt::loaded_rotation_over(tag, c.rotation);
        horizon_client::join_seq::store_back(c, new);
        self.forget_loaded_record("minecraft:end_crystal", id);
        true
    }
    /// `EndCrystal.tick`'s `applyEffectsFromBlocks` for crystal `i`, which never
    /// moves: a cobweb or powder snow in its box (2 x 2 x 2, deflated by
    /// `1.0E-5F`) calls `makeStuckInBlock`, which resets its fall distance.
    /// Powder snow's inside shape for a fall over 2.5 is only 0.9 tall
    /// (`FALLING_COLLISION_SHAPE`). Water in its box also zeroes the fall. Each cactus hurts
    /// it (`CactusBlock.entityInside`), which blows it up. False when one did.
    pub(super) fn crystal_block_effects(&mut self, i: usize) -> bool {
        let (p, fall) = (self.crystals[i].position, self.crystals[i].fall.1);
        let e = f64::from(1.0e-5_f32);
        let lo = [p.x - 1.0 + e, p.y + e, p.z - 1.0 + e].map(|v| v.floor() as i32);
        let hi = [p.x + 1.0 - e, p.y + 2.0 - e, p.z + 1.0 - e].map(|v| v.floor() as i32);
        let facts = self.res.facts();
        let cacti = (lo[0]..=hi[0])
            .flat_map(|x| (lo[1]..=hi[1]).map(move |y| (x, y)))
            .flat_map(|(x, y)| (lo[2]..=hi[2]).map(move |z| (x, y, z)))
            .filter(|&(x, y, z)| facts.contact(self.world.block(x, y, z)) == CACTUS)
            .count();
        let stuck = (lo[0]..=hi[0]).any(|x| {
            (lo[1]..=hi[1]).any(|y| {
                (lo[2]..=hi[2]).any(|z| match &*facts.get(self.world.block(x, y, z)).name {
                    "minecraft:cobweb" => true,
                    "minecraft:powder_snow" => fall <= 2.5 || p.y + e < f64::from(y) + 0.9,
                    _ => false,
                })
            })
        });
        let id = self.crystals[i].id;
        let hurt =
            |game: &mut Self| game.command_damage_crystal(id, "minecraft:cactus", None, None, None);
        if self.remote.is_none() && (0..cacti).any(|_| hurt(self)) {
            return false;
        }
        // Even with no movement, a grounded crystal lands on its first tick
        // with a saved fall unless an inside block already reset it.
        let crystal = &self.crystals[i];
        let (id, bounds, grounded) = (crystal.id, crystal.bounds(), crystal.fall.0);
        let fall = if stuck {
            0.0
        } else {
            self.fall_after_move(
                fall,
                horizon_world::entity_move::MovementRecord {
                    from: p,
                    to: p,
                    original: None,
                },
                |_| bounds,
                false,
                false,
            )
        };
        if grounded && fall > 0.0 {
            self.non_living_fall_on(id, p, bounds, None, fall);
            self.post_non_living_landing(id, p, None, None);
        }
        self.crystals[i].fall.1 = if grounded { 0.0 } else { fall };
        // A fire-immune entity never counts as burning, so its `Fire` is reset to
        // `-getFireImmuneTicks()`, which is 0.
        self.crystals[i].fire_ticks = 0;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `EndCrystal(EntityType, Level)` draws `time` in `0..100_000` from the
    /// crystal's own random (`this.random`), never from `level.getRandom()`.
    #[test]
    fn initial_time_uses_entity_random_in_vanilla_range() {
        let pos = Vec3::new(42.5, 77.0, 0.5);
        let samples: Vec<i32> = (0..16).map(|_| Crystal::initial_time(pos, false)).collect();
        assert!(samples.iter().all(|&t| (0..100_000).contains(&t)));
        assert!(
            samples.windows(2).any(|w| w[0] != w[1]),
            "fresh entity randoms should not all produce the same start time"
        );
        assert_eq!(
            Crystal::initial_time(pos, true),
            Crystal::start_time(pos, 0, true),
            "HORIZON_STILL remains deterministic from position alone"
        );
    }
}
