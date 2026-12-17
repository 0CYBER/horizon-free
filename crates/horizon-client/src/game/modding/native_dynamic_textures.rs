//! `ClientRenderClientHost::create_dynamic_texture`, `update_dynamic_texture`,
//! `update_dynamic_texture_region`, `free_dynamic_texture` and `dynamic_texture_budget` (#11138,
//! #19396): a client mod's dynamic textures (vanilla's `DynamicTexture` in the `TextureManager`),
//! each owning a standalone `Rgba8Unorm` GPU texture keyed by id with no atlas slot budget.
//! `game.dynamic_textures` queues commands on the client thread and shares its GPU store across
//! resource reloads and renderer rebuilds on the same device until released.
use super::Game;
use mod_api::{DynamicTextureBudget, DynamicTextureError, Identifier};

impl Game<'_> {
    /// Creates the calling mod's standalone GPU dynamic texture `id` from `rgba` (`width * height`
    /// pixels of four bytes), uploaded on the next frame.
    pub(in crate::game) fn create_dynamic_texture(
        &mut self,
        id: &Identifier,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), DynamicTextureError> {
        if self.is_logical_server() {
            return Err(DynamicTextureError::Unavailable);
        }
        let owner = mod_api::content::crash::current_native_mod();
        self.dynamic_textures
            .create(&self.gui.atlas, owner, id, [width, height], rgba)?;
        let name = id.to_string();
        let (handle, _) = self.dynamic_textures.lookup(&name).expect("just created");
        self.gui.atlas.dynamic_sprites.insert(name, handle);
        Ok(())
    }

    /// Replaces the pixels (and optionally size) of the calling mod's live dynamic texture `id`.
    pub(in crate::game) fn update_dynamic_texture(
        &mut self,
        id: &Identifier,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), DynamicTextureError> {
        if self.is_logical_server() {
            return Err(DynamicTextureError::Unavailable);
        }
        let owner = mod_api::content::crash::current_native_mod();
        self.dynamic_textures
            .update(owner, id, [width, height], rgba)
    }

    /// Uploads a sub-rectangle `[origin, origin + size)` into the calling mod's live dynamic
    /// texture `id`.
    pub(in crate::game) fn update_dynamic_texture_region(
        &mut self,
        id: &Identifier,
        origin: [u32; 2],
        size: [u32; 2],
        rgba: &[u8],
    ) -> Result<(), DynamicTextureError> {
        if self.is_logical_server() {
            return Err(DynamicTextureError::Unavailable);
        }
        let owner = mod_api::content::crash::current_native_mod();
        self.dynamic_textures
            .update_region(owner, id, origin, size, rgba)
    }

    /// Frees the calling mod's live dynamic texture `id` and queues GPU release.
    pub(in crate::game) fn free_dynamic_texture(
        &mut self,
        id: &Identifier,
    ) -> Result<(), DynamicTextureError> {
        if self.is_logical_server() {
            return Err(DynamicTextureError::Unavailable);
        }
        let owner = mod_api::content::crash::current_native_mod();
        self.dynamic_textures.free(owner, id)?;
        self.gui.atlas.dynamic_sprites.remove(&id.to_string());
        Ok(())
    }

    /// Remaining budget for the calling mod (unbounded for standalone GPU dynamic textures).
    pub(in crate::game) fn dynamic_texture_budget(
        &self,
    ) -> Result<DynamicTextureBudget, DynamicTextureError> {
        if self.is_logical_server() {
            return Err(DynamicTextureError::Unavailable);
        }
        let owner = mod_api::content::crash::current_native_mod();
        self.dynamic_textures.budget(owner)
    }
}
