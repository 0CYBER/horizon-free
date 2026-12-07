//! `--safeMode` (`Main.main`): the world loads with only the vanilla data pack, and the selection
//! that loaded is saved (`access.saveDataTag`), as `MinecraftServer.configurePackRepository`'s
//! safe-mode branch makes it.
use super::{Game, Result, log_from};
use crate::game::pack_finders;
use std::path::{Path, PathBuf};

/// The world's pack selection while a safe-mode load runs. Dropped before `keep`, the load
/// failed and vanilla saves nothing, so the file goes back to what it was; so it does when
/// `keep` cannot save.
pub(super) struct SafeMode {
    world: PathBuf,
    before: Option<Option<Vec<u8>>>,
}

impl Game<'_> {
    /// `Main.main`'s warning, then `configurePackRepository(.., safeMode = true)`'s selection for
    /// every reader of the world's packs (levels, worldgen, functions, tables).
    pub(super) fn begin_safe_mode(&self, world: &Path) -> Result<SafeMode> {
        log_from(
            "main",
            "WARN",
            "Safe mode active, only vanilla datapack will be loaded",
        );
        let additional = pack_finders::data_packs(&self.mods);
        let packs = pack_finders::data_repository(world, &self.options.resources, &additional);
        let before = horizon_client::datapack::select_safe_mode(world, &packs)?;
        Ok(SafeMode {
            world: world.to_owned(),
            before: Some(before),
        })
    }
}

impl SafeMode {
    /// The load succeeded: save the selection it used (`enabled`, `vanilla` left out as Horizon's
    /// file always leaves it) the way vanilla's level.dat holds it.
    pub(super) fn keep(mut self, enabled: &[String]) {
        match horizon_client::datapack::save_safe_mode_selection(&self.world, enabled) {
            Ok(()) => self.before = None,
            // `Drop` puts the world's own selection back rather than leave the safe one.
            Err(e) => log_from(
                "main",
                "WARN",
                &format!("Horizon: couldn't save the safe-mode data pack selection: {e}"),
            ),
        }
    }
}

impl Drop for SafeMode {
    fn drop(&mut self) {
        let Some(before) = self.before.take() else {
            return;
        };
        let file = self.world.join("datapacks.json");
        let _ = match before {
            Some(bytes) => std::fs::write(&file, bytes),
            None => std::fs::remove_file(&file),
        };
    }
}
