use super::*;

impl Game<'_> {
    /// Connected textures a mod picks per position (Create's `ConnectedTextureBehaviour`):
    /// `register(picker, blocks, sprites)`, and the chunk mesher asks `picker` for the sprite of
    /// each face of `blocks` that draws one of `sprites`, on its worker threads. Asked once at
    /// start on the client, before resources load.
    pub(in crate::game) fn native_register_face_sprite_pickers(
        context: &mod_api::RegistrationContext,
        pickers: &mut dyn mod_api::FaceSpritePickers,
    ) {
        Self::fire_register_face_sprite_pickers(context, pickers);
    }
}
