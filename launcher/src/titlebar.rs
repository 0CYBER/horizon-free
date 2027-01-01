//! Window chrome: Windows and Linux client-side decorations are custom drawn; macOS and Linux
//! server-side decorations use the platform's native chrome.
use crate::theme::Theme;
use gpui::{Div, TitlebarOptions, Window};
use horizon_launcher::backend::Appearance;

/// Whether the launcher draws its own title bar and needs the native chrome to be transparent.
#[cfg(not(target_os = "linux"))]
pub const DRAWN: bool = cfg!(target_os = "windows");

pub fn draws_brand(window: &Window) -> bool {
    #[cfg(target_os = "linux")]
    return matches!(
        window.window_decorations(),
        gpui::Decorations::Client { .. }
    );
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        DRAWN
    }
}

pub fn options() -> TitlebarOptions {
    TitlebarOptions {
        title: Some("Horizon Launcher".into()),
        // macOS and Windows place the GPUI content under the native title bar. Linux uses
        // client-side decorations below, so its title bar is transparent by construction.
        appears_transparent: cfg!(any(target_os = "macos", target_os = "windows")),
        ..Default::default()
    }
}

/// Draw the macOS title bar under the native traffic lights: glass, or the side colour without
/// it. The native title bar is transparent either way, so the bar is always drawn: without it the
/// page would start under the traffic lights. AppKit keeps its controls and window interactions.
#[cfg(target_os = "macos")]
pub fn render(theme: &Theme, _window: &Window) -> Option<Div> {
    use crate::glass::{self, Kind};
    use gpui::{div, prelude::*, px};

    Some(
        div()
            .relative()
            .flex_none()
            .h(px(32.))
            .when(theme.glass, |bar| {
                bar.child(glass::backdrop(Kind::Glass, 0.))
            })
            .when(!theme.glass, |bar| bar.bg(theme.side))
            .text_color(theme.muted),
    )
}

#[cfg(all(
    not(target_os = "windows"),
    not(target_os = "linux"),
    not(target_os = "macos")
))]
pub fn render(_theme: &Theme, _window: &Window) -> Option<Div> {
    None
}

/// Draw the launcher's Linux title bar when the platform uses client-side decorations.
#[cfg(target_os = "linux")]
pub fn render(theme: &Theme, window: &Window) -> Option<Div> {
    use crate::glass::{self, Kind};
    use crate::{blocks, mark};
    use gpui::{div, prelude::*, px, Decorations, FontWeight, MouseButton};

    if matches!(window.window_decorations(), Decorations::Server) {
        return None;
    }

    let controls = window.window_controls();
    let drag = div()
        .id("window-drag")
        .flex()
        .flex_1()
        .h_full()
        .items_center()
        .gap(px(8.))
        .px(px(12.))
        .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
        .child(mark(16., theme))
        .child(
            blocks::pixel(13., FontWeight::MEDIUM)
                .child(horizon_launcher::i18n::tr("Horizon Launcher")),
        );

    let mut bar = div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .h(px(32.))
        .when(theme.glass, |bar| {
            bar.child(glass::backdrop(Kind::Glass, 0.))
        })
        .when(!theme.glass, |bar| bar.bg(theme.side))
        .text_color(theme.muted)
        .child(drag);

    if controls.minimize {
        let color = theme.ink_soft;
        let hover = theme.raised;
        bar = bar.child(crate::a11y::control(
            "window-minimize",
            div()
                .id("window-minimize")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(46.))
                .h_full()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(div().w(px(10.)).h(px(1.)).bg(color))
                .on_click(|_, window, _| window.minimize_window()),
            gpui::Role::Button,
            horizon_launcher::i18n::tr("Minimize window"),
        ));
    }

    if controls.maximize {
        let color = theme.ink_soft;
        let hover = theme.raised;
        let maximized = window.is_maximized();
        let square = || {
            div()
                .absolute()
                .size(px(10.))
                .border_1()
                .border_color(color)
        };
        let icon = div().relative().size(px(14.));
        let icon = if maximized {
            icon.child(
                div()
                    .absolute()
                    .left(px(4.))
                    .top_0()
                    .size(px(10.))
                    .border_t_1()
                    .border_r_1()
                    .border_color(color),
            )
            .child(square().left(px(1.)).top(px(3.)))
        } else {
            icon.child(square().left(px(2.)).top(px(2.)))
        };
        let maximize_label = if maximized {
            horizon_launcher::i18n::tr("Restore window")
        } else {
            horizon_launcher::i18n::tr("Maximize window")
        };
        bar = bar.child(crate::a11y::control(
            "window-maximize",
            div()
                .id("window-maximize")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(46.))
                .h_full()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(icon)
                .on_click(|_, window, _| window.zoom_window()),
            gpui::Role::Button,
            maximize_label,
        ));
    }

    let close_hover = theme.page;
    let close_bg = theme.danger;
    Some(
        bar.child(crate::a11y::control(
            "window-close",
            div()
                .id("window-close")
                .group("linux-window-close")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(46.))
                .h_full()
                .cursor_pointer()
                .hover(move |style| style.bg(close_bg).text_color(close_hover))
                .child(
                    blocks::icon("close", 14., theme.ink_soft)
                        .group_hover("linux-window-close", move |style| {
                            style.text_color(close_hover)
                        }),
                )
                .on_click(|_, window, _| window.remove_window()),
            gpui::Role::Button,
            horizon_launcher::i18n::tr("Close window"),
        )),
    )
}

#[cfg(target_os = "linux")]
pub fn resize_handles(window: &Window) -> Option<Div> {
    use gpui::Decorations;

    if matches!(window.window_decorations(), Decorations::Server) || window.is_maximized() {
        return None;
    }

    Some(resize_edges())
}

#[cfg(target_os = "linux")]
fn resize_edges() -> Div {
    use gpui::{div, prelude::*, px, CursorStyle, MouseButton, ResizeEdge};

    let handle = |id: &'static str, edge, cursor| {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .absolute()
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, move |_, window, _| {
                window.start_window_resize(edge)
            })
    };

    div()
        .absolute()
        .inset_0()
        .child(
            handle("resize-top", ResizeEdge::Top, CursorStyle::ResizeUp)
                .top_0()
                .left(px(8.))
                .right(px(8.))
                .h(px(5.)),
        )
        .child(
            handle("resize-left", ResizeEdge::Left, CursorStyle::ResizeLeft)
                .left_0()
                .top(px(8.))
                .bottom(px(8.))
                .w(px(5.)),
        )
        .child(
            handle("resize-right", ResizeEdge::Right, CursorStyle::ResizeRight)
                .right_0()
                .top(px(8.))
                .bottom(px(8.))
                .w(px(5.)),
        )
        .child(
            handle("resize-bottom", ResizeEdge::Bottom, CursorStyle::ResizeDown)
                .bottom_0()
                .left(px(8.))
                .right(px(8.))
                .h(px(5.)),
        )
        .child(
            handle(
                "resize-top-left",
                ResizeEdge::TopLeft,
                CursorStyle::ResizeUpLeftDownRight,
            )
            .left_0()
            .top_0()
            .size(px(8.)),
        )
        .child(
            handle(
                "resize-top-right",
                ResizeEdge::TopRight,
                CursorStyle::ResizeUpRightDownLeft,
            )
            .right_0()
            .top_0()
            .size(px(8.)),
        )
        .child(
            handle(
                "resize-bottom-left",
                ResizeEdge::BottomLeft,
                CursorStyle::ResizeUpRightDownLeft,
            )
            .left_0()
            .bottom_0()
            .size(px(8.)),
        )
        .child(
            handle(
                "resize-bottom-right",
                ResizeEdge::BottomRight,
                CursorStyle::ResizeUpLeftDownRight,
            )
            .right_0()
            .bottom_0()
            .size(px(8.)),
        )
}

#[cfg(not(target_os = "linux"))]
pub fn resize_handles(_: &Window) -> Option<Div> {
    None
}

/// macOS keeps the window's appearance on the system setting, so a launcher set to Dark still
/// draws a light title bar on a light desktop. Pin the NSWindow's appearance to the choice
/// instead (`theme::pinned_dark`: `System` clears the pin, handing the chrome back to the
/// system). Windows uses custom chrome; Linux draws it only when the compositor requests it.
#[cfg(target_os = "macos")]
pub fn apply_appearance(window: &Window, choice: Appearance) {
    use objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceName, NSAppearanceNameAqua,
        NSAppearanceNameDarkAqua, NSView,
    };
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    // AppKit's name constants are extern statics: reading them is `unsafe` to rustc only.
    let name: Option<&'static NSAppearanceName> = match crate::theme::pinned_dark(choice) {
        Some(true) => Some(unsafe { NSAppearanceNameDarkAqua }),
        Some(false) => Some(unsafe { NSAppearanceNameAqua }),
        None => None,
    };
    // The trait, not `Window::window_handle` (which is gpui's own `AnyWindowHandle`).
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    // The handle is the window's content view; its `window` is the NSWindow itself. Both outlive
    // this call.
    let view = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
    let Some(native) = view.window() else {
        return;
    };
    let appearance = name.and_then(NSAppearance::appearanceNamed);
    native.setAppearance(appearance.as_deref());
}

#[cfg(not(target_os = "macos"))]
pub fn apply_appearance(_: &Window, _: Appearance) {}

#[cfg(target_os = "windows")]
mod windows {
    use super::*;
    use crate::glass::{self, Kind};
    use crate::glass_ui::{color, hover_edge, white};
    use crate::{blocks, mark};
    use gpui::{div, prelude::*, px, FontWeight, Hsla, SharedString, Stateful, WindowControlArea};

    const HEIGHT: f32 = 32.;
    const BUTTON_WIDTH: f32 = 30.;
    const BUTTON_HEIGHT: f32 = 26.;
    const RADIUS: f32 = 8.;
    const RESIZE_INSET: f32 = 5.;

    #[derive(Clone, Copy)]
    enum Control {
        Minimize,
        Maximize,
        Close,
    }

    impl Control {
        fn area(self) -> WindowControlArea {
            match self {
                Self::Minimize => WindowControlArea::Min,
                Self::Maximize => WindowControlArea::Max,
                Self::Close => WindowControlArea::Close,
            }
        }

        fn invoke(self, window: &mut Window) {
            match self {
                Self::Minimize => window.minimize_window(),
                Self::Maximize => window.zoom_window(),
                Self::Close => window.remove_window(),
            }
        }

        fn name(self) -> &'static str {
            match self {
                Self::Minimize => "window-minimize",
                Self::Maximize => "window-maximize",
                Self::Close => "window-close",
            }
        }

        fn label(self, maximized: bool) -> &'static str {
            match self {
                Self::Minimize => horizon_launcher::i18n::tr("Minimize window"),
                Self::Maximize if maximized => horizon_launcher::i18n::tr("Restore window"),
                Self::Maximize => horizon_launcher::i18n::tr("Maximize window"),
                Self::Close => horizon_launcher::i18n::tr("Close window"),
            }
        }
    }

    fn control_icon(control: Control, maximized: bool, rest: Hsla, hover: Hsla) -> Div {
        let name = control.name();
        let square = move || {
            div()
                .absolute()
                .size(px(9.))
                .rounded(px(1.5))
                .border_1()
                .border_color(rest)
                .group_hover(name, move |s| s.border_color(hover))
        };
        let icon = div().relative().size(px(14.));
        match control {
            Control::Minimize => icon.child(
                div()
                    .absolute()
                    .left(px(2.))
                    .top(px(7.))
                    .w(px(10.))
                    .h(px(1.))
                    .bg(rest)
                    .group_hover(name, move |s| s.bg(hover)),
            ),
            Control::Maximize if maximized => icon
                .child(
                    div()
                        .absolute()
                        .left(px(4.))
                        .top(px(1.))
                        .size(px(9.))
                        .rounded(px(1.5))
                        .border_t_1()
                        .border_r_1()
                        .border_color(rest)
                        .group_hover(name, move |s| s.border_color(hover)),
                )
                .child(square().left(px(1.)).top(px(4.))),
            Control::Maximize => icon.child(square().left(px(2.5)).top(px(2.5))),
            Control::Close => icon.child(
                blocks::icon("close", 14., rest).group_hover(name, move |s| s.text_color(hover)),
            ),
        }
    }

    fn control_button(control: Control, maximized: bool) -> Stateful<Div> {
        let id: SharedString = control.name().into();
        let close = matches!(control, Control::Close);
        let rest = white(0.65);
        let hover = if close { gpui::white() } else { white(1.) };
        // The eased hover layer: the close button goes red, the others take the glass fill and edge.
        let layer = if close {
            crate::hover_fade(
                &id,
                || {
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .rounded(px(RADIUS))
                },
                |d, t| d.bg(color(0xe5484d).opacity(0.85 * t)),
            )
        } else {
            hover_edge(&id, RADIUS, 0.10)
        };
        let el = div()
            .id(id.clone())
            .group(control.name())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(BUTTON_WIDTH))
            .h(px(BUTTON_HEIGHT))
            .rounded(px(RADIUS))
            // Pressed: darker. Native hit tests may not report the press.
            .active(|s| s.bg(gpui::black().opacity(0.25)))
            // GPUI maps these to native non-client hit tests, retaining Snap Layouts,
            // Alt+Space and close handling. Keep pointer handling native; accessibility
            // activation uses its own handler.
            .window_control_area(control.area())
            .on_a11y_action(gpui::AccessibleAction::Click, move |_, window, _| {
                control.invoke(window);
            })
            .child(layer)
            .child(control_icon(control, maximized, rest, hover).relative());
        let a11y_id = id.clone();
        let el = crate::track_hover(el, id);
        crate::a11y::control(a11y_id, el, gpui::Role::Button, control.label(maximized))
    }

    pub fn render(theme: &Theme, window: &Window) -> Option<Div> {
        let drag = div()
            .id("window-drag")
            .flex()
            .flex_1()
            .h_full()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .window_control_area(WindowControlArea::Drag)
            .child(mark(16., theme))
            .child(
                blocks::pixel(13., FontWeight::MEDIUM)
                    .child(horizon_launcher::i18n::tr("Horizon Launcher")),
            );
        Some(
            div()
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .h(px(HEIGHT))
                // Control hit tests run before native edge resizing in GPUI 0.2.2.
                .when(!window.is_maximized(), |bar| {
                    bar.pt(px(RESIZE_INSET)).px(px(RESIZE_INSET))
                })
                .when(theme.glass, |bar| {
                    bar.child(glass::backdrop(Kind::Glass, 0.))
                })
                .when(!theme.glass, |bar| bar.bg(theme.side))
                .text_color(theme.muted)
                .child(drag)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(4.))
                        .mr(px(6.))
                        .children(
                            [Control::Minimize, Control::Maximize, Control::Close]
                                .map(|control| control_button(control, window.is_maximized())),
                        ),
                ),
        )
    }
}

#[cfg(target_os = "windows")]
pub use windows::render;

#[cfg(all(test, target_os = "linux", debug_assertions))]
mod tests {
    use super::resize_edges;
    use gpui::{div, prelude::*, px, Context, IntoElement, Render, TestAppContext, Window};

    struct GripHost {
        flex_col: bool,
    }

    impl Render for GripHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let root = div()
                .debug_selector(|| "window-root".into())
                .relative()
                .size_full();
            let root = if self.flex_col {
                root.flex().flex_col()
            } else {
                root
            };
            root.child(div().size_full()).child(resize_edges())
        }
    }

    #[gpui::test]
    async fn linux_resize_grips_cover_every_edge_and_corner_inside_window(cx: &mut TestAppContext) {
        for flex_col in [false, true] {
            let (_, window) = cx.add_window_view(|_, _| GripHost { flex_col });
            let root = window.debug_bounds("window-root").unwrap();
            assert!(root.size.width > px(16.) && root.size.height > px(16.));

            let top = window.debug_bounds("resize-top").unwrap();
            let bottom = window.debug_bounds("resize-bottom").unwrap();
            let left = window.debug_bounds("resize-left").unwrap();
            let right = window.debug_bounds("resize-right").unwrap();
            let top_left = window.debug_bounds("resize-top-left").unwrap();
            let top_right = window.debug_bounds("resize-top-right").unwrap();
            let bottom_left = window.debug_bounds("resize-bottom-left").unwrap();
            let bottom_right = window.debug_bounds("resize-bottom-right").unwrap();

            for (name, bounds) in [
                ("resize-top", top),
                ("resize-bottom", bottom),
                ("resize-left", left),
                ("resize-right", right),
                ("resize-top-left", top_left),
                ("resize-top-right", top_right),
                ("resize-bottom-left", bottom_left),
                ("resize-bottom-right", bottom_right),
            ] {
                assert!(
                    bounds.left() >= root.left()
                        && bounds.top() >= root.top()
                        && bounds.right() <= root.right()
                        && bounds.bottom() <= root.bottom(),
                    "{name} ({bounds:?}) escaped window box ({root:?}) when flex_col={flex_col}"
                );
            }

            // Full top strip between the two 8 px top corners.
            assert_eq!(top.top(), root.top());
            assert_eq!(top.left(), root.left() + px(8.));
            assert_eq!(top.right(), root.right() - px(8.));
            assert_eq!(top.size.height, px(5.));

            // Remaining edge strips.
            assert_eq!(bottom.bottom(), root.bottom());
            assert_eq!(bottom.left(), root.left() + px(8.));
            assert_eq!(bottom.right(), root.right() - px(8.));
            assert_eq!(bottom.size.height, px(5.));

            assert_eq!(left.left(), root.left());
            assert_eq!(left.top(), root.top() + px(8.));
            assert_eq!(left.bottom(), root.bottom() - px(8.));
            assert_eq!(left.size.width, px(5.));

            assert_eq!(right.right(), root.right());
            assert_eq!(right.top(), root.top() + px(8.));
            assert_eq!(right.bottom(), root.bottom() - px(8.));
            assert_eq!(right.size.width, px(5.));

            // Four 8x8 corners.
            assert_eq!(top_left.origin, root.origin);
            assert_eq!(top_left.size, gpui::size(px(8.), px(8.)));

            assert_eq!(top_right.top(), root.top());
            assert_eq!(top_right.right(), root.right());
            assert_eq!(top_right.size, gpui::size(px(8.), px(8.)));

            assert_eq!(bottom_left.left(), root.left());
            assert_eq!(bottom_left.bottom(), root.bottom());
            assert_eq!(bottom_left.size, gpui::size(px(8.), px(8.)));

            assert_eq!(bottom_right.right(), root.right());
            assert_eq!(bottom_right.bottom(), root.bottom());
            assert_eq!(bottom_right.size, gpui::size(px(8.), px(8.)));
        }
    }
}
