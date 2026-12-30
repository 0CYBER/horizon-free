/// What the screens of menu type `menu` show beside their `Screen`, while its mod is on.
pub fn menu_screen_extras(menu: &str) -> crate::ScreenExtras {
    crate::parts::installed()
        .as_ref()
        .and_then(|installed| installed.keys.menu_screen_extras.get(menu))
        .filter(|(index, _)| crate::mod_index_on(*index))
        .map(|(_, extras)| extras.clone())
        .unwrap_or_default()
}
