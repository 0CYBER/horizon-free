//! `RuntimeLevels::unload_world`: a vanilla, startup or data-pack level saved and closed while the server runs
//! (docs/modding/src/how-to/world/runtime-levels.md, horizon-rust/horizon#18870).
//!
//! A request is checked when the mod makes it and queued with the runtime levels' requests; it is applied after the
//! server tick's level loop (`apply_runtime_levels`), never inside a level's tick. The mod has a runtime level of its
//! own open to hold the place of the level in use. The level is saved and dropped from memory with its files kept;
//! it opens again from them the next time somebody enters it.
use super::{Dim, Game};
use mod_api::LevelUnloadError;

impl Game<'_> {
    /// `RuntimeLevels::unload_world`: check the request now, queue it for after the level loop.
    pub(in crate::game) fn queue_world_unload(&mut self, id: &str) -> Result<(), LevelUnloadError> {
        let owner = mod_api::content::crash::current_native_mod();
        // An unidentified caller is granted nothing, whatever the bundles declare.
        let permitted =
            owner.is_some() && self.native_grant(|native| native.level_unload).is_some();
        let result = self.check_world_unload(owner, id, permitted);
        if let Err(error) = &result {
            log::warn!(
                "mod {}: runtime_levels unload_world {id}: refused ({error:?})",
                owner.unwrap_or("?"),
            );
        }
        result
    }

    /// The rules of a request: `owner` is the calling mod (None: nobody identified) and `permitted` whether its
    /// manifest declares `level_unload`.
    pub(in crate::game) fn check_world_unload(
        &mut self,
        owner: Option<&'static str>,
        id: &str,
        permitted: bool,
    ) -> Result<(), LevelUnloadError> {
        if !self.is_logical_server() || self.native_lifecycle.epoch().is_none() {
            return Err(LevelUnloadError::Unavailable);
        }
        let owner = owner
            .filter(|_| permitted)
            .ok_or(LevelUnloadError::NotPermitted)?;
        if !Dim::exists(id) || self.levels.runtime.holds(id) {
            return Err(LevelUnloadError::NotWorldLevel);
        }
        if self.level_has_players(Dim::from_id(id)) {
            return Err(LevelUnloadError::PlayersInside);
        }
        if self.levels.runtime.holding_level_of(owner).is_none() {
            return Err(LevelUnloadError::NoHoldingLevel);
        }
        self.levels.runtime.queue_world_unload(owner, id)
    }

    /// Apply a queued world level unload. A request that cannot be applied is logged, and the mod can ask again.
    pub(in crate::game) fn apply_world_unload(&mut self, owner: &'static str, id: &str) {
        if let Err(why) = self.unload_world_level(owner, id) {
            log::warn!("mod {owner}: unload_world {id} was not completed: {why}");
        }
    }

    fn unload_world_level(&mut self, owner: &'static str, id: &str) -> horizon_client::Result<()> {
        if !Dim::exists(id) || self.levels.runtime.holds(id) {
            return Err("not a level the world had at startup".into());
        }
        let dim = Dim::from_id(id);
        if self.level_has_players(dim) {
            return Err("a player came in".into());
        }
        let hold = self
            .levels
            .runtime
            .holding_level_of(owner)
            .and_then(|id| Dim::extra(&id))
            .ok_or("the mod has no runtime level open")?;
        if self.dim == dim {
            self.enter_level(hold)?;
        }
        // A level the idle close already saved and dropped is already unloaded.
        if self.levels.parked.contains_key(&dim) {
            self.close_parked_level(dim)?;
        }
        // The close saved this level. A queued save would otherwise open it again next tick.
        self.levels.cancel_requested_save(dim);
        Ok(())
    }
}
