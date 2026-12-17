#[derive(Clone, PartialEq)]
pub(super) struct MenuSlotWrite {
    pub slot: usize,
    pub stack: Option<super::ItemStack>,
}
