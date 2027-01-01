//! Accessible names, roles and values for the launcher's controls.
//!
//! GPUI Fast, the launcher's UI toolkit, builds an AccessKit tree for every window
//! and hands it to the platform's accessibility layer (NSAccessibility on macOS,
//! UI Automation on Windows, AT-SPI on Linux). Nothing reaches a screen reader
//! unless an element has both an id and a role, and a control with a role but no
//! name is announced as a bare "button" or "switch". The launcher's controls
//! already have ids; this module gives them the rest, as each control is built:
//!
//! - [`control`] sets a role and an accessible name.
//! - [`switch`], [`tab`], [`radio`] and [`text_input`] add the state a control of that
//!   kind exposes (on/off, selected, value).
//! - [`list`] and [`dialog`] name containers.
//! - [`A11yName`] names a control whose label is only known at the call site (an
//!   icon button has no text of its own).
//!
//! The names are logged only in tests: [`tests::every_control_in_a_sample_screen_has_a_name`]
//! reads the log and fails on a control with no name. Release builds compile the
//! log out, so drawing a frame costs nothing.
//!
//! What remains: popovers and context menus built by pages still need roles and
//! names, larger inline buttons and checkboxes need them too, the tree should be
//! checked with a real screen reader on each platform, and headings and the
//! remaining lists and popovers still need their structure. Sliders, steppers,
//! dropdown triggers and disclosure toggles are covered where they exist. See
//! `docs/launcher-accessibility.md`.

use gpui::{prelude::*, Div, Role, SharedString, Stateful};

/// One control built in this thread, for the audit test.
#[cfg(test)]
#[derive(Clone, Debug)]
pub(crate) struct Named {
    pub id: String,
    pub role: Role,
    pub name: String,
}

#[cfg(test)]
thread_local! {
    static CONTROLS: std::cell::RefCell<Vec<Named>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Keeps `id` for the audit test; a no-op outside tests.
fn record(id: &str, role: Role, name: &str) {
    #[cfg(test)]
    CONTROLS.with(|controls| {
        controls.borrow_mut().push(Named {
            id: id.to_string(),
            role,
            name: name.to_string(),
        })
    });
    #[cfg(not(test))]
    let _ = (id, role, name);
}

/// `el` as a control of `role` named `name`: what a screen reader announces for it.
pub(crate) fn control(
    id: impl Into<SharedString>,
    el: Stateful<Div>,
    role: Role,
    name: impl Into<SharedString>,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let name: SharedString = name.into();
    record(&id, role, &name);
    el.role(role).aria_label(name)
}

/// `el` as a control of `role` whose name is set later with [`A11yName`].
pub(crate) fn role(id: impl Into<SharedString>, el: Stateful<Div>, role: Role) -> Stateful<Div> {
    let id: SharedString = id.into();
    record(&id, role, "");
    el.role(role)
}

/// `el` as an on/off switch in its `on` state.
pub(crate) fn switch(id: impl Into<SharedString>, el: Stateful<Div>, on: bool) -> Stateful<Div> {
    role(id, el, Role::Switch).aria_toggled(on.into())
}

/// `el` as a tab named `name`, the open one when `selected`.
pub(crate) fn tab(
    id: impl Into<SharedString>,
    el: Stateful<Div>,
    name: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    control(id, el, Role::Tab, name).aria_selected(selected)
}

/// `el` as one choice of a set, named `name`, chosen when `selected`.
pub(crate) fn radio(
    id: impl Into<SharedString>,
    el: Stateful<Div>,
    name: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    control(id, el, Role::RadioButton, name)
        .aria_selected(selected)
        .aria_toggled(selected.into())
}

/// `el` as a text field named `name` holding `value`.
pub(crate) fn text_input(
    id: impl Into<SharedString>,
    el: Stateful<Div>,
    name: impl Into<SharedString>,
    value: impl Into<SharedString>,
) -> Stateful<Div> {
    control(id, el, Role::TextInput, name).aria_value(value)
}

/// `el` as a slider named later, showing `value`.
pub(crate) fn slider(
    id: impl Into<SharedString>,
    el: Stateful<Div>,
    value: impl Into<SharedString>,
) -> Stateful<Div> {
    role(id, el, Role::Slider).aria_value(value)
}

/// `el` as a disclosure or expand/collapse toggle named later, open when `expanded`.
pub(crate) fn disclosure(
    id: impl Into<SharedString>,
    el: Stateful<Div>,
    expanded: bool,
) -> Stateful<Div> {
    role(id, el, Role::Button).aria_expanded(expanded)
}

/// `el` as a list named `name`, whose rows are `ListItem`s or other choices.
pub(crate) fn list(
    id: impl Into<SharedString>,
    el: Stateful<Div>,
    name: impl Into<SharedString>,
) -> Stateful<Div> {
    control(id, el, Role::List, name)
}

/// `el` as a dialog window named `name`.
pub(crate) fn dialog(
    id: impl Into<SharedString>,
    el: Stateful<Div>,
    name: impl Into<SharedString>,
) -> Stateful<Div> {
    control(id, el, Role::Dialog, name)
}

/// Names a control whose name is set after it is built, right after [`role`].
pub(crate) trait A11yName {
    fn a11y_name(self, name: impl Into<SharedString>) -> Self;
}

impl A11yName for Stateful<Div> {
    fn a11y_name(self, name: impl Into<SharedString>) -> Self {
        let name: SharedString = name.into();
        #[cfg(test)]
        CONTROLS.with(|controls| {
            if let Some(last) = controls.borrow_mut().last_mut() {
                last.name = name.to_string();
            }
        });
        self.aria_label(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass_ui as ui;
    use crate::{tr, Kind};
    use gpui::{Role, WindowAppearance};
    use horizon_launcher::backend::Appearance;
    use horizon_launcher::themes::Accent;

    fn theme() -> crate::theme::Theme {
        crate::theme::Theme::for_appearance(
            Appearance::Dark,
            Accent::VIOLET,
            WindowAppearance::Dark,
        )
    }

    /// Everything controls built since the last call recorded.
    fn recorded() -> Vec<Named> {
        CONTROLS.with(|controls| std::mem::take(&mut *controls.borrow_mut()))
    }

    /// A screen made of one of each kind of shared control the launcher draws. Its
    /// elements are only built, not laid out: what a control is named is decided
    /// when it is built.
    #[test]
    fn every_control_in_a_sample_screen_has_a_name() {
        // Another test on this thread may have built controls already.
        let _ = recorded();
        let t = theme();
        let _screen = gpui::div()
            .flex()
            .flex_col()
            .child(ui::button(
                "sample-play".into(),
                tr("Play").into(),
                Kind::Primary,
                &t,
            ))
            .child(ui::solid("sample-more", tr("More"), 36., 14., &t))
            .child(ui::quiet("sample-close", tr("Close"), 36., &t))
            .child(ui::link("sample-notes", tr("Patch notes"), &t))
            .child(ui::nav_tab("sample-home", tr("Home"), true, &t))
            .child(ui::pill_tab(
                "sample-mods",
                tr("Installed mods"),
                true,
                38.,
                &t,
            ))
            .child(ui::toggle(
                "sample-auto",
                tr("Update automatically"),
                true,
                0x8b5cf6,
                0xffffff,
                &t,
            ))
            .child(ui::icon_button(
                "sample-add",
                tr("Add instance"),
                "plus",
                32.,
                16.,
                10.,
                false,
                &t,
            ))
            .child(ui::list_row("sample-world", false, |_, _, _| {}, &t).a11y_name("World 1"))
            .child(text_input(
                "sample-search",
                gpui::div().id("sample-search"),
                "Search",
                "horizon",
            ))
            .child(
                slider("sample-slider", gpui::div().id("sample-slider"), "50")
                    .a11y_name(tr("Glass")),
            )
            .child(
                disclosure(
                    "sample-disclosure",
                    gpui::div().id("sample-disclosure"),
                    false,
                )
                .a11y_name(tr("Filters")),
            )
            .child(control(
                "sample-inline-icon",
                gpui::div().id("sample-inline-icon"),
                Role::Button,
                tr("Close"),
            ))
            .child(control(
                "sample-chip",
                gpui::div().id("sample-chip"),
                Role::Button,
                tr("Add instance"),
            ))
            .child(radio(
                "sample-swatch",
                gpui::div().id("sample-swatch"),
                tr("Automatic"),
                true,
            ))
            .child(list(
                "sample-list",
                gpui::div().id("sample-list"),
                tr("Worlds"),
            ))
            .child(dialog(
                "sample-dialog",
                gpui::div().id("sample-dialog"),
                tr("Settings"),
            ));
        let controls = recorded();
        assert!(
            controls.len() >= 16,
            "each sample control records one: {controls:?}"
        );
        for (id, role) in [("sample-list", Role::List), ("sample-dialog", Role::Dialog)] {
            assert!(
                controls.iter().any(|c| c.id == id && c.role == role),
                "{id} records as {role:?}: {controls:?}"
            );
        }
        for control in controls {
            assert!(
                !control.name.trim().is_empty(),
                "{} ({:?}) has no accessible name",
                control.id,
                control.role
            );
            assert_ne!(
                control.role,
                Role::GenericContainer,
                "{} is filtered out of the tree",
                control.id
            );
        }
    }
}
