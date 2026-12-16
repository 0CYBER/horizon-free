use super::*;

impl Game<'_> {
    /// Whether a menu owner accepts a button id before `menu_button` runs, on
    /// the server. Owners choose their own ids; there is no shared numeric
    /// range. Set `cancel` to refuse the press.
    pub(in crate::game) fn native_menu_button_valid(
        &mut self,
        context: &mod_api::item::menu::MenuButtonContext,
        entity: &mut ModBlockEntity,
        cancel: &mut bool,
    ) {
        self.fire_menu_button_valid(context, entity, cancel);
    }
}
