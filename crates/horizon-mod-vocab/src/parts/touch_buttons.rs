use super::*;
/// Touch buttons installed mods registered, in registration order.
pub fn touch_buttons() -> impl std::ops::Deref<Target = [(&'static str, crate::TouchButtonSpec)]> {
    installed_field(&[][..], |installed| &installed.keys.touch_buttons)
}

/// Registrar operations for touch buttons.
pub trait TouchButtonsRegistrar {
    /// Register a touch button the game draws in the touch layout, beside the
    /// player's own buttons (`Hooks::register`; client only). A button
    /// [`TouchButtonSpec::check`](crate::TouchButtonSpec::check) refuses, or an
    /// id the mod registered already, is not registered and comes back as the
    /// error. A bare `key` must name a key mapping this mod registered, so the
    /// button fires the player's current binding for it; a `key.keyboard.*` or
    /// `action:*` token is taken as given, and the layout's sanitize is the
    /// backstop for a token that names nothing. Two buttons firing the same
    /// mapping, or the same literal token, refuse startup: the later one is
    /// not installed. A collision that only appears once buttons resolve to
    /// the player's current bindings does not refuse startup; the merge keeps
    /// the first button and drops the later one.
    fn register_touch_button(
        &mut self,
        button: crate::TouchButtonSpec,
    ) -> Result<(), crate::TouchButtonError>;
}
