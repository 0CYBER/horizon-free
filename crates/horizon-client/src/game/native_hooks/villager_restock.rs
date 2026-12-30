use super::*;

impl Game<'_> {
    /// `Villager.restock` is about to run for `merchant`. Server-side.
    pub(in crate::game) fn native_villager_restock(
        &mut self,
        merchant: mod_api::MerchantRef,
        restocks_today: i32,
        canceled: &mut bool,
    ) {
        self.fire_villager_restock(merchant, restocks_today, canceled);
    }
}
