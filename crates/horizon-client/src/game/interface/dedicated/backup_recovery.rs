use super::Result;
use std::path::Path;

/// Dedicated startup's pre-open level data preparation:
/// - A genuinely new world (neither `level.dat` nor `level.dat_old`) writes fresh generator
///   settings from `server.properties`.
/// - An existing world (including one with only `level.dat_old`) runs its read-only checks
///   first (e.g. missing mods), then recovers/validates `level.dat_old` before any startup write.
///
/// Returns whether the world is newly created.
pub(super) fn prepare_dedicated_level_data<C>(
    ctx: &mut C,
    world_dir: &Path,
    level_name: &str,
    write_new_world_gen: impl FnOnce(&mut C) -> Result<()>,
    check_existing: impl FnOnce(&mut C) -> Result<()>,
) -> Result<bool> {
    let new_world = !horizon_client::save::has_level_data(world_dir);
    if new_world {
        write_new_world_gen(ctx)?;
    } else {
        // Before anything writes the world: a refusal leaves it as it was saved.
        check_existing(ctx)?;
        // Recover and validate backup level data before any startup writes
        // (force upgrade, safe mode, biome regions, etc.).
        recover_dedicated_level_data(world_dir, level_name)?;
    }
    Ok(new_world)
}

/// Recover `level.dat_old` for a dedicated server before any startup write,
/// refusing to start (without writing) when neither level file reads.
fn recover_dedicated_level_data(world_dir: &Path, level_name: &str) -> Result<()> {
    if horizon_client::save::fall_back_to_level_dat_old(world_dir) {
        ::log::warn!(
            "Horizon: level.dat of \"{}\" did not read; level.dat_old took its place",
            world_dir.display()
        );
    }
    if let Some(issue) = horizon_client::save::level_data_needs_recovery(world_dir) {
        let why = match issue {
            horizon_client::save::DatIssue::Missing => "level.dat is missing".to_owned(),
            horizon_client::save::DatIssue::Unreadable(why) => why,
        };
        return Err(format!(
            "Failed to load world \"{level_name}\": its level data does not read ({why}). \
             Open it from the world list to try restoring level.dat_old."
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::prepare_dedicated_level_data;
    use horizon_client::save::{WorldGen, WorldPreset, world_gen_seed, world_gen_settings};
    use horizon_core::nbt::Tag;
    use std::cell::Cell;

    fn valid_level_tag(name: &str) -> Tag {
        Tag::compound([(
            "Data",
            Tag::compound([
                ("LevelName", Tag::String(name.into())),
                ("version", Tag::Int(19133)),
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
            ]),
        )])
    }

    #[test]
    fn backup_only_world_preserves_generator_settings_and_restores_level_dat() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-dedicated-backup-recovery-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Only level.dat_old and saved flat generator settings (seed 12345) exist.
        horizon_client::save::write_dat(&dir.join("level.dat_old"), valid_level_tag("SavedWorld"))
            .unwrap();
        horizon_client::save::write_world_gen_settings(
            &dir,
            12345,
            WorldGen {
                preset: WorldPreset::Flat,
                structures: false,
                bonus_chest: false,
            },
        )
        .unwrap();

        let wrote_new = Cell::new(false);
        let checked_before_restore = Cell::new(false);
        let mut ctx = ();
        let new_world = prepare_dedicated_level_data(
            &mut ctx,
            &dir,
            "SavedWorld",
            |_| {
                wrote_new.set(true);
                // Would overwrite saved settings with server.properties seed 54321 / Normal.
                horizon_client::save::write_world_gen_settings(&dir, 54321, WorldGen::default())
            },
            |_| {
                // Missing-mods check must run before backup recovery writes level.dat.
                checked_before_restore.set(!dir.join("level.dat").exists());
                Ok(())
            },
        )
        .unwrap();

        assert!(
            !new_world,
            "level.dat_old alone must count as an existing world"
        );
        assert!(
            !wrote_new.get(),
            "fresh generator settings must not be written"
        );
        assert!(
            checked_before_restore.get(),
            "existing-world checks must run before recovery writes"
        );
        assert!(
            dir.join("level.dat").exists(),
            "level.dat_old must be restored to level.dat"
        );
        let saved = world_gen_settings(&dir).expect("saved generator settings");
        assert_eq!(world_gen_seed(&saved), Some(12345));
        assert_eq!(WorldGen::from_settings(&saved).preset, WorldPreset::Flat);

        // Unreadable level.dat and level.dat_old: refuse without overwriting settings.
        std::fs::write(dir.join("level.dat"), b"corrupt main").unwrap();
        std::fs::write(dir.join("level.dat_old"), b"corrupt backup").unwrap();
        let err = prepare_dedicated_level_data(
            &mut ctx,
            &dir,
            "SavedWorld",
            |_| horizon_client::save::write_world_gen_settings(&dir, 99999, WorldGen::default()),
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("its level data does not read"),
            "unexpected error: {err}"
        );
        assert_eq!(
            std::fs::read(dir.join("level.dat")).unwrap(),
            b"corrupt main"
        );
        assert_eq!(
            std::fs::read(dir.join("level.dat_old")).unwrap(),
            b"corrupt backup"
        );
        let still_saved = world_gen_settings(&dir).expect("saved settings unchanged");
        assert_eq!(world_gen_seed(&still_saved), Some(12345));
        assert_eq!(
            WorldGen::from_settings(&still_saved).preset,
            WorldPreset::Flat
        );

        // Missing level.dat with unreadable level.dat_old: also refuse without writing.
        std::fs::remove_file(dir.join("level.dat")).unwrap();
        let err = prepare_dedicated_level_data(
            &mut ctx,
            &dir,
            "SavedWorld",
            |_| horizon_client::save::write_world_gen_settings(&dir, 99999, WorldGen::default()),
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("its level data does not read"),
            "unexpected error: {err}"
        );
        assert!(!dir.join("level.dat").exists());
        let still_saved = world_gen_settings(&dir).expect("saved settings still unchanged");
        assert_eq!(world_gen_seed(&still_saved), Some(12345));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
