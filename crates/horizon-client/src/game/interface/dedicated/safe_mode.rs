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
    /// The world's saved selection before the safe one, put back in the level
    /// data when `keep` cannot save (the file goes back in `Drop`).
    before_selection: Option<horizon_client::datapack::Selection>,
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
            before_selection: horizon_client::save::data_pack_selection(world),
        })
    }
}

impl SafeMode {
    /// The load succeeded: save the selection it used (`vanilla` left out of the legacy
    /// file, as that file always leaves it; the level data gets the whole
    /// `getSelectedPacks(.., false)`, nothing disabled) the way vanilla's level.dat
    /// holds it, so the next save writes it there instead of the safe load's
    /// "everything else disabled".
    pub(super) fn keep(mut self, game: &mut Game<'_>) {
        match horizon_client::datapack::save_safe_mode_selection(&self.world, game.fns.enabled()) {
            Ok(()) => {
                self.before = None;
                game.record_safe_mode_selection();
            }
            // `Drop` puts the world's own selection file back rather than leave the safe
            // one; the level data goes back with it.
            Err(e) => {
                game.level.data_packs = self.before_selection.clone();
                log_from(
                    "main",
                    "WARN",
                    &format!("Horizon: couldn't save the safe-mode data pack selection: {e}"),
                );
            }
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
