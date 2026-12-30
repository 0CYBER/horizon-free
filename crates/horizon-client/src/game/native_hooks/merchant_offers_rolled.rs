use super::*;

impl Game<'_> {
    /// `AbstractVillager.updateTrades` rolled `offers` for `merchant` at `level`. Server-side.
    pub(in crate::game) fn native_merchant_offers_rolled(
        &mut self,
        merchant: mod_api::MerchantRef,
        level: i32,
        offers: &mut Vec<MerchantOffer>,
    ) {
        self.fire_merchant_offers_rolled(merchant, level, offers);
    }
}
