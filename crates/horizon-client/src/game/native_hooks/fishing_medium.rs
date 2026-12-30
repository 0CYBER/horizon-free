use super::*;

impl Game<'_> {
    /// Asks where a bobber out of water floats: `FishingHook.tick`'s water test, for
    /// mods' media.
    pub(in crate::game) fn native_fishing_medium(
        &self,
        call: mod_api::__private::FishingMediumCall<'_>,
    ) {
        self.fire_fishing_medium(call);
    }
}
