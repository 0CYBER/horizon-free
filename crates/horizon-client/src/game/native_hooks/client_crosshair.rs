use super::*;

impl Game<'_> {
    /// The crosshair's pick is made: `block` and `entity` are what the view meets of each,
    /// `target` the game's own pick. Client-side, at a tick's pick and before a frame's outline.
    pub(in crate::game) fn native_client_crosshair(
        &mut self,
        block: Option<mod_api::CrosshairTarget>,
        entity: Option<mod_api::CrosshairTarget>,
        target: &mut Option<mod_api::CrosshairTarget>,
    ) {
        self.fire_client_crosshair(block, entity, target);
    }
}
