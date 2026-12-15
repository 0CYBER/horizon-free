//! World-border writes for native server mods through a `LevelRef`, as `/worldborder` makes
//! them: `WorldBorder.setCenter`, `setSize` / `lerpSizeBetween`, `setDamagePerBlock`,
//! `setSafeZone`, `setWarningBlocks` and `setWarningTime`. Each level keeps its own border,
//! and a write through a handle moves that level's border. Players are told on the next
//! host sync, as for the command.
use super::Game;
use crate::game::level_control_hooks::LevelControl;
use horizon_client::worldborder::{MAX_CENTER, MAX_SIZE};
use mod_api::LevelRef;

impl Game<'_> {
    /// `WorldBorder.setCenter(x, z)`; the border-center hook hears it. The centre it already
    /// has is true with nothing heard, as `/worldborder center` changes nothing. False for a
    /// centre that isn't finite or lies past 2.9999984E7 on x or z, inside the border-center
    /// hook, and for a stale handle, a level the server has not opened or a client.
    pub(super) fn level_set_world_border_center(
        &mut self,
        level: LevelRef,
        center: [f64; 2],
    ) -> bool {
        if self.native_level_world(level).is_none()
            || !center
                .iter()
                .all(|v| v.is_finite() && v.abs() <= MAX_CENTER)
            || LevelControl::BorderCenter.is_heard()
        {
            return false;
        }
        let dim = super::Dim::from_id(level.dimension_id());
        let Some(border) = (if dim == self.dim {
            Some(&mut self.border)
        } else {
            self.levels.parked_border_mut(dim)
        }) else {
            return false;
        };
        if border.center() == center {
            return true;
        }
        border.set_center(center);
        self.native_world_border_center_changed();
        true
    }
    /// `setSize(size)` when `ticks` is 0, otherwise `lerpSizeBetween(current, size, ticks)`; the
    /// border-bounds hook hears it. A still border set to the size it has is true with nothing
    /// heard. False for a size outside 1 to 5.9999968E7, a negative `ticks`, inside the
    /// border-bounds hook, a stale handle, a level the server has not opened or a client.
    pub(super) fn level_set_world_border_size(
        &mut self,
        level: LevelRef,
        size: f64,
        ticks: i64,
    ) -> bool {
        if self.native_level_world(level).is_none()
            || !(1.0..=MAX_SIZE).contains(&size)
            || ticks < 0
            || LevelControl::BorderBounds.is_heard()
        {
            return false;
        }
        let dim = super::Dim::from_id(level.dimension_id());
        let Some(border) = (if dim == self.dim {
            Some(&mut self.border)
        } else {
            self.levels.parked_border_mut(dim)
        }) else {
            return false;
        };
        if ticks == 0 && border.remaining_ticks() == 0 && border.size() == size {
            return true;
        }
        border.lerp_to(size, ticks);
        self.native_world_border_bounds_changed();
        true
    }
    /// `setDamagePerBlock` and `setSafeZone`: the damage a player outside takes per block past
    /// the safe zone, and how far outside they are safe. False for a value that is negative
    /// or not finite, a stale handle, a level the server has not opened or a client.
    pub(super) fn level_set_world_border_damage(
        &mut self,
        level: LevelRef,
        per_block: f64,
        safe_zone: f64,
    ) -> bool {
        let ok = |v: f64| v.is_finite() && v >= 0.0;
        if self.native_level_world(level).is_none() || !ok(per_block) || !ok(safe_zone) {
            return false;
        }
        let dim = super::Dim::from_id(level.dimension_id());
        let Some(border) = (if dim == self.dim {
            Some(&mut self.border)
        } else {
            self.levels.parked_border_mut(dim)
        }) else {
            return false;
        };
        border.damage_per_block = per_block;
        border.safe_zone = safe_zone;
        true
    }
    /// `setWarningBlocks` and `setWarningTime`: how near the border, in blocks, and how soon a
    /// shrinking border reaches the player, in ticks, before their screen tints red. False
    /// for a negative value, a stale handle, a level the server has not opened or a client.
    pub(super) fn level_set_world_border_warning(
        &mut self,
        level: LevelRef,
        distance: i32,
        ticks: i32,
    ) -> bool {
        if self.native_level_world(level).is_none() || distance < 0 || ticks < 0 {
            return false;
        }
        let dim = super::Dim::from_id(level.dimension_id());
        let Some(border) = (if dim == self.dim {
            Some(&mut self.border)
        } else {
            self.levels.parked_border_mut(dim)
        }) else {
            return false;
        };
        border.warning_distance = distance;
        border.warning_time = ticks;
        true
    }
}

#[cfg(test)]
mod tests {
    use mod_api::{LevelRef, WorldEpoch};

    #[test]
    #[ignore = "daily"]
    fn border_writes_move_the_level_border_and_refuse_bad_values() {
        super::super::native_entity_refs::tests::with_game(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());

            assert!(level.set_world_border_center(game, [100.0, -50.0]));
            assert_eq!(game.border.center(), [100.0, -50.0]);
            assert!(!level.set_world_border_center(game, [f64::NAN, 0.0]));
            assert!(
                !level.set_world_border_center(game, [0.0, 3.0e7]),
                "past the limit"
            );
            assert!(!stale.set_world_border_center(game, [0.0, 0.0]));
            assert_eq!(
                game.border.center(),
                [100.0, -50.0],
                "refusals change nothing"
            );

            assert!(level.set_world_border_size(game, 200.0, 0));
            assert_eq!(level.world_border(game), Some([0.0, -150.0, 200.0, 50.0]));
            assert!(level.set_world_border_size(game, 100.0, 20));
            assert_eq!(game.border.remaining_ticks(), 20, "a timed size lerps");
            assert_eq!(game.border.target_size(), 100.0);
            assert!(!level.set_world_border_size(game, 0.5, 0));
            assert!(!level.set_world_border_size(game, 100.0, -1));

            assert!(level.set_world_border_damage(game, 0.5, 3.0));
            assert_eq!(
                (game.border.damage_per_block, game.border.safe_zone),
                (0.5, 3.0)
            );
            assert_eq!(
                level.world_border_damage(game),
                Some((0.5, 3.0)),
                "damage read after write"
            );
            assert!(!level.set_world_border_damage(game, -1.0, 3.0));
            assert_eq!(
                level.world_border_damage(game),
                Some((0.5, 3.0)),
                "refused write leaves read unchanged"
            );
            let orig_damage: Option<(f64, f64)> = level.world_border_damage(game);
            assert!(level.set_world_border_damage(game, 1.5, 6.0));
            assert_eq!(
                level.world_border_damage(game),
                Some((1.5, 6.0)),
                "damage write works"
            );
            level.set_world_border_damage(game, orig_damage.unwrap().0, orig_damage.unwrap().1);
            assert_eq!(
                level.world_border_damage(game),
                orig_damage,
                "round-trip read equals original"
            );
            assert!(level.set_world_border_warning(game, 8, 100));
            assert_eq!(
                (game.border.warning_distance, game.border.warning_time),
                (8, 100)
            );
            assert_eq!(
                level.world_border_warning(game),
                Some((8, 100)),
                "warning read after write"
            );
            let orig_warning: Option<(i32, i32)> = level.world_border_warning(game);
            assert!(!level.set_world_border_warning(game, -1, 100));
            assert_eq!(
                level.world_border_warning(game),
                Some((8, 100)),
                "refused write leaves read unchanged"
            );
            let _ = level.set_world_border_warning(game, 5, 200);
            level.set_world_border_warning(game, orig_warning.unwrap().0, orig_warning.unwrap().1);
            assert_eq!(
                level.world_border_warning(game),
                orig_warning,
                "round-trip read equals original"
            );
            assert!(!stale.set_world_border_warning(game, 1, 1));
        });
    }
    /// Two open levels hold different world-border settings; each level's
    /// own border is independent. Reads through one handle reflect that
    /// level's settings even when the other dimension is active.
    #[test]
    #[ignore = "daily"]
    fn level_borders_are_independent() {
        use crate::game::Dim;
        super::super::native_entity_refs::tests::with_game(|game| {
            let overworld_id = game.dim.id();
            let ow_level = game.level(overworld_id).unwrap();

            // Set Overworld damage and warning through the Overworld handle.
            assert!(ow_level.set_world_border_damage(game, 0.5, 3.0));
            assert_eq!(
                (game.border.damage_per_block, game.border.safe_zone),
                (0.5, 3.0)
            );
            assert!(ow_level.set_world_border_warning(game, 8, 100));
            assert_eq!(
                (game.border.warning_distance, game.border.warning_time),
                (8, 100)
            );

            // Set Overworld center [0.0, 0.0] and size 200.0 for per-level bounds.
            assert!(ow_level.set_world_border_center(game, [0.0, 0.0]));
            assert!(ow_level.set_world_border_size(game, 200.0, 0));

            // Enter the Nether and get its handle.
            game.enter_level(Dim::Nether).unwrap();
            let nether_level = game.level(Dim::Nether.id()).unwrap();

            // Set Nether center [0.0, 0.0] and size 100.0 for per-level bounds.
            assert!(nether_level.set_world_border_center(game, [0.0, 0.0]));
            assert!(nether_level.set_world_border_size(game, 100.0, 0));

            // Set Nether damage and warning through the Nether handle.
            assert!(nether_level.set_world_border_damage(game, 1.5, 6.0));
            assert_eq!(
                (game.border.damage_per_block, game.border.safe_zone),
                (1.5, 6.0)
            );
            assert!(nether_level.set_world_border_warning(game, 5, 200));
            assert_eq!(
                (game.border.warning_distance, game.border.warning_time),
                (5, 200)
            );

            // While Nether is active, read damage/warning through the retained
            // Overworld handle and assert the Overworld values.
            assert_eq!(
                ow_level.world_border_damage(game),
                Some((0.5, 3.0)),
                "Overworld damage read while Nether is active"
            );
            assert_eq!(
                ow_level.world_border_warning(game),
                Some((8, 100)),
                "Overworld warning read while Nether is active"
            );

            // And through the Nether handle assert Nether values.
            assert_eq!(
                nether_level.world_border_damage(game),
                Some((1.5, 6.0)),
                "Nether damage read while Nether is active"
            );
            assert_eq!(
                nether_level.world_border_warning(game),
                Some((5, 200)),
                "Nether warning read while Nether is active"
            );

            // While Nether is active, assert world-border shapes per level.
            assert_eq!(
                ow_level.world_border(game),
                Some([-100.0, -100.0, 100.0, 100.0]),
                "Overworld world-border shape while Nether is active"
            );
            assert_eq!(
                nether_level.world_border(game),
                Some([-50.0, -50.0, 50.0, 50.0]),
                "Nether world-border shape while Nether is active"
            );

            // A write through the parked Overworld handle lands on the parked
            // Overworld level and does not change the active Nether values.
            let orig_nether_damage = game.border.damage_per_block;
            let orig_nether_warning = game.border.warning_distance;
            assert!(
                ow_level.set_world_border_damage(game, 99.0, 999.0)
            );
            assert_eq!(
                ow_level.world_border_damage(game),
                Some((99.0, 999.0)),
                "parked Overworld damage write lands on parked level"
            );
            assert_eq!(
                game.border.damage_per_block, orig_nether_damage,
                "parked Overworld damage write does not change active Nether"
            );
            assert!(
                ow_level.set_world_border_warning(game, 999, 99999)
            );
            assert_eq!(
                ow_level.world_border_warning(game),
                Some((999, 99999)),
                "parked Overworld warning write lands on parked level"
            );
            assert_eq!(
                game.border.warning_distance, orig_nether_warning,
                "parked Overworld warning write does not change active Nether"
            );

            // Read both back: Overworld handle shows the parked write values,
            // Nether handle should still show original Nether values.
            assert_eq!(
                ow_level.world_border_damage(game),
                Some((99.0, 999.0)),
                "Overworld damage read after parked write reflects parked level"
            );
            assert_eq!(
                ow_level.world_border_warning(game),
                Some((999, 99999)),
                "Overworld warning read after parked write reflects parked level"
            );
            assert_eq!(
                nether_level.world_border_damage(game),
                Some((1.5, 6.0)),
                "Nether damage read after parked write is unchanged"
            );
            assert_eq!(
                nether_level.world_border_warning(game),
                Some((5, 200)),
                "Nether warning read after parked write is unchanged"
            );
        });
    }
}
