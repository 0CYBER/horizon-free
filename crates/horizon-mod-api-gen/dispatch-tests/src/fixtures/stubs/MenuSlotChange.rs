#[derive(Clone, PartialEq)]
pub(super) struct MenuSlotChange {
    pub slot: usize,
    pub before: Option<super::ItemStack>,
    pub after: Option<super::ItemStack>,
}
