//! Placing the local player in a world it opened: at its saved position once the chunks around it
//! are lit, or at the world spawn, then capturing the mouse.
use super::*;

impl Game<'_> {
    pub(super) fn spawn_player(&mut self) -> Result<()> {
        if self.player.is_some() || self.remote.is_some() {
            return Ok(());
        }
        let saved = self.level.position.map(|p| Vec3::new(p[0], p[1], p[2]));
        if self.spawn.is_none() {
            self.spawn = self
                .level
                .spawn
                .map(|s| Vec3::new(s[0] + 0.5, s[1], s[2] + 0.5));
        }
        let feet = if let Some(p) = saved {
            let (cx, cz) = ((p.x.floor() as i32) >> 4, (p.z.floor() as i32) >> 4);
            self.streaming.center = (cx, cz);
            if !(-1..=1).all(|dz| (-1..=1).all(|dx| self.streaming.is_lit(cx + dx, cz + dz))) {
                return Ok(());
            }
            self.level.position = None;
            p
        } else if self.spawn.is_none() || self.player_spawn.is_some() {
            // A new world: its spawn, then the first player around it.
            if self.spawn.is_none() {
                let Some([x, y, z]) = self.find_world_spawn()? else {
                    return Ok(());
                };
                self.spawn = Some(Vec3::new(
                    f64::from(x) + 0.5,
                    f64::from(y),
                    f64::from(z) + 0.5,
                ));
                self.level.spawn = Some([f64::from(x), f64::from(y), f64::from(z)]);
                // The world's spawn from the start, not only once saved: a bed set
                // before the first save must not become it.
                self.level.world_spawn.get_or_insert([x, y, z]);
                // The "Bonus Chest" create-world option, placed once with the spawn.
                if !self.spawn_hook_cancelled
                    && self
                        .level
                        .world_gen(&self.world_root)
                        .is_some_and(|g| g.bonus_chest)
                {
                    self.place_bonus_chest([x, y, z])?;
                }
            }
            let s = self
                .level
                .spawn
                .unwrap_or_default()
                .map(|v| v.floor() as i32);
            let Some(feet) = self.find_player_spawn(s)? else {
                return Ok(());
            };
            feet
        } else {
            let s = self.spawn.unwrap_or_default();
            let (cx, cz) = ((s.x.floor() as i32) >> 4, (s.z.floor() as i32) >> 4);
            self.streaming.center = (cx, cz);
            if !(-1..=1).all(|dz| (-1..=1).all(|dx| self.streaming.is_lit(cx + dx, cz + dz))) {
                return Ok(());
            }
            let column = [s.x.floor() as i32, s.y.floor() as i32, s.z.floor() as i32];
            if self.level.world_spawn == Some(column) {
                // TeleportTransition.missingRespawnBlock: PlayerSpawnFinder
                // around the world spawn, not its exact column; its candidates'
                // chunks load first.
                let Some(feet) = self.find_player_spawn(column)? else {
                    return Ok(());
                };
                feet
            } else {
                // A spawnpoint: the stored column, lifted onto its current surface.
                let y = self
                    .land_column(column[0], column[2])
                    .map_or(s.y, f64::from);
                Vec3::new(s.x, y.max(s.y), s.z)
            }
        };
        let mut player = PlayerMotion::new(self.motion, feet)?;
        player.yaw = self.yaw;
        let entering = self.restore_player_state;
        player.load_saved_state_once(&mut self.restore_player_state, &self.level)?;
        restore_loaded_enchantment_seed(entering, &mut self.level, &mut player.random);
        let spectator = self.mode == horizon_client::command::args::GameMode::Spectator;
        player.may_fly = self.creative || spectator;
        player.invulnerable = self.creative || spectator;
        player.spectator = spectator;
        if spectator {
            player.flying = true;
        } else if !player.may_fly {
            player.flying = false;
        }
        player.respiration = self.armor[0]
            .as_ref()
            .map_or(0, |s| s.enchantment_level("minecraft:respiration") as i32);
        player.pitch = self.pitch;
        player.glider = self.glider_worn();
        // A saved death already dropped inventory/XP and counted the death.
        if player.health.dead_or_dying() {
            self.set_screen(Screen::Dead);
            self.death_focus = None;
            self.ui.died_at = Some(Instant::now());
            self.ui.death_text = None;
            self.ui.death_confirm = None;
            self.capture(false);
        }
        self.previous_position = feet;
        if entering {
            // The world's first player: a server's client gets it with its
            // level (Minecraft.setLevel), which stops every sound.
            self.stop_sounds_for_new_level();
        }
        self.hook.discard();
        self.player_state.attachments.retire();
        self.resident_entities.local_player.renew();
        self.player = Some(player);
        self.bind_local_player_residency();
        self.input_player_replaced();
        self.sway = Default::default();
        self.apply_equipment();
        self.eye = 1.62;
        self.previous_eye = 1.62;
        self.clock.reset();
        self.capture_loaded_world();
        Ok(())
    }

    /// `Player.enchantmentSeed` redraw: draw from the player's own `Entity.random`.
    pub(super) fn next_enchantment_seed(&mut self) -> i32 {
        draw_enchantment_seed(self.player.as_mut().map(|p| &mut p.random))
    }
}

/// `Player.readAdditionalSaveData`: a saved player loaded with a zero `XpSeed`
/// draws its enchanting seed from its own `Entity.random`.
fn restore_loaded_enchantment_seed(
    entering: bool,
    level: &mut horizon_client::save::Level,
    random: &mut horizon_core::random::EntityRandom,
) {
    if entering && level.player_extra.is_some() && level.xp_seed == 0 {
        level.xp_seed = random.next_int();
    }
}

/// `Player.onEnchantmentPerformed`: redraw `enchantmentSeed` from the player's
/// own `Entity.random`.
fn draw_enchantment_seed(random: Option<&mut horizon_core::random::EntityRandom>) -> i32 {
    random.map_or_else(
        || random_source::entity().next_int(),
        horizon_core::random::RandomSource::next_int,
    )
}

#[cfg(test)]
mod tests {
    use super::{draw_enchantment_seed, restore_loaded_enchantment_seed};
    use horizon_client::save::Level;
    use horizon_core::{
        nbt::Tag,
        random::{EntityRandom, LegacyRandom, RandomSource},
    };

    #[test]
    fn saved_zero_xp_seed_draws_from_players_random_at_load() {
        let mut player_rng = EntityRandom::own(LegacyRandom::new(12345));
        let mut expected_rng = player_rng.clone();
        let expected_seed = expected_rng.next_int();
        let mut level = Level {
            xp_seed: 0,
            player_extra: Some(Tag::compound([("XpSeed", Tag::Int(0))])),
            ..Default::default()
        };

        restore_loaded_enchantment_seed(true, &mut level, &mut player_rng);

        assert_eq!(level.xp_seed, expected_seed);
        assert_eq!(player_rng.next_int(), expected_rng.next_int());
    }

    #[test]
    fn nonzero_unsaved_or_respawn_load_does_not_redraw_xp_seed() {
        // Non-zero saved seed is preserved without advancing player random.
        let mut player_rng = EntityRandom::own(LegacyRandom::new(12345));
        let mut untouched = player_rng.clone();
        let mut level = Level {
            xp_seed: 42,
            player_extra: Some(Tag::compound([("XpSeed", Tag::Int(42))])),
            ..Default::default()
        };
        restore_loaded_enchantment_seed(true, &mut level, &mut player_rng);
        assert_eq!(level.xp_seed, 42);
        assert_eq!(player_rng.next_int(), untouched.next_int());

        // Fresh player with no saved data keeps 0 without advancing player random.
        let mut player_rng = EntityRandom::own(LegacyRandom::new(12345));
        let mut untouched = player_rng.clone();
        let mut level = Level {
            xp_seed: 0,
            player_extra: None,
            ..Default::default()
        };
        restore_loaded_enchantment_seed(true, &mut level, &mut player_rng);
        assert_eq!(level.xp_seed, 0);
        assert_eq!(player_rng.next_int(), untouched.next_int());

        // Respawn (entering == false) does not redraw even if seed is 0.
        let mut player_rng = EntityRandom::own(LegacyRandom::new(12345));
        let mut untouched = player_rng.clone();
        let mut level = Level {
            xp_seed: 0,
            player_extra: Some(Tag::compound([("XpSeed", Tag::Int(0))])),
            ..Default::default()
        };
        restore_loaded_enchantment_seed(false, &mut level, &mut player_rng);
        assert_eq!(level.xp_seed, 0);
        assert_eq!(player_rng.next_int(), untouched.next_int());
    }

    #[test]
    fn post_enchant_seed_draws_from_players_random() {
        let mut player_rng = EntityRandom::own(LegacyRandom::new(98765));
        let mut expected_rng = player_rng.clone();
        let first_expected = expected_rng.next_int();
        let second_expected = expected_rng.next_int();

        assert_eq!(draw_enchantment_seed(Some(&mut player_rng)), first_expected);
        assert_eq!(
            draw_enchantment_seed(Some(&mut player_rng)),
            second_expected
        );
        assert_eq!(player_rng.next_int(), expected_rng.next_int());
    }
}
