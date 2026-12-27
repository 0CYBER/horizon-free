//! Microsoft's "Sign in with Microsoft" button, as Microsoft publishes it for apps that sign in
//! with Microsoft accounts (learn.microsoft.com/en-us/entra/identity-platform/howto-add-branding-in-apps):
//! 41 pixels tall, the four-square symbol (21 pixels) 12 pixels from the edge and from the text,
//! the text semibold at 15 pixels; dark: `#2F2F2F` with white text, light: white with `#5E5E5E`
//! text and a `#8C8C8C` border. The symbol is drawn from the official `ms-symbollockup_mssymbol_19.svg`
//! (its squares, places and colours as they are there), never recoloured or reshaped; see
//! THIRD_PARTY_NOTICES.md. Square corners, as Microsoft's own: not the launcher's cut plates.
use super::*;

/// The symbol's squares in its 21-pixel box: left, top, colour.
const SQUARES: [(f32, f32, u32); 4] = [
    (1., 1., 0xf25022),
    (11., 1., 0x7fba00),
    (1., 11., 0x00a4ef),
    (11., 11., 0xffb900),
];

/// Microsoft's four-square symbol, 21 pixels square.
pub(super) fn symbol() -> Div {
    div()
        .relative()
        .flex_none()
        .size(px(21.))
        .children(SQUARES.map(|(x, y, colour)| {
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .size(px(9.))
                .bg(gpui::rgb(colour))
        }))
}

/// The symbol at `size` pixels square (the glass top bar's button draws it at 16).
pub(super) fn logo(size: f32) -> Div {
    let u = size / 21.;
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .children(SQUARES.map(|(x, y, colour)| {
            div()
                .absolute()
                .left(px(x * u))
                .top(px(y * u))
                .size(px(9. * u))
                .bg(gpui::rgb(colour))
        }))
}

/// The button, in the dark or light form the launcher's look calls for.
pub(super) fn sign_in_button(id: &'static str, t: &Theme) -> Stateful<Div> {
    let (fill, ink) = if t.dark {
        (0x2f2f2f, 0xffffff)
    } else {
        (0xffffff, 0x5e5e5e)
    };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(12.))
        .h(px(41.))
        .px(px(12.))
        .bg(gpui::rgb(fill))
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .child(symbol())
        .child(
            div()
                // Microsoft's face where the system has it; the launcher's elsewhere.
                .when(cfg!(windows), |d| d.font_family("Segoe UI"))
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(gpui::rgb(ink))
                .whitespace_nowrap()
                .child(tr("Sign in with Microsoft").to_string()),
        )
}

/// Even a browser that started may not have shown the page. Always offer the manual path.
pub(super) fn account_hint() -> &'static str {
    tr("For another account, open this link in a private window, a different browser or on another device.")
}

pub(super) fn has_private_window() -> bool {
    horizon_launcher::private_window::detected().is_some()
}

/// The only parts of a device code that belong in the browser or clipboard.
#[derive(Clone, Copy)]
struct Verification<'a> {
    uri: &'a str,
    user_code: &'a str,
    expires_at: u64,
}

#[derive(Clone, Copy)]
pub(super) enum CodeAction {
    Open,
    Private,
    CopyLink,
    CopyCode,
}

#[derive(Debug, PartialEq)]
enum Response<'a> {
    Open(&'a str),
    Copy(&'a str),
    PrivateFailed,
    None,
}

impl CodeAction {
    /// Resolve at click time, not when the panel was drawn. A cancelled, expired or completed
    /// sign-in must never send a page or code to the desktop.
    fn apply<'a>(
        self,
        page: Option<Verification<'a>>,
        now: u64,
        private: impl FnOnce(&str) -> std::io::Result<()>,
    ) -> Response<'a> {
        let Some(page) = page.filter(|p| now < p.expires_at) else {
            return Response::None;
        };
        match self {
            Self::Open => Response::Open(page.uri),
            Self::Private => match private(page.uri) {
                Ok(()) => Response::None,
                Err(_) => Response::PrivateFailed,
            },
            Self::CopyLink => Response::Copy(page.uri),
            Self::CopyCode => Response::Copy(page.user_code),
        }
    }

    pub(super) fn click(
        self,
        cx: &mut Context<Launcher>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let launcher = cx.entity().downgrade();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let _ = launcher.update(cx, |this, cx| {
                let current = this.sign_in.as_ref().map(SignIn::state);
                let page = match &current {
                    Some(SignInState::Code(code)) if current == this.sign_in_state => {
                        Some(Verification {
                            uri: &code.verification_uri,
                            user_code: &code.user_code,
                            expires_at: code.expires_at,
                        })
                    }
                    _ => None,
                };
                match self.apply(
                    page,
                    account::session::now_secs(),
                    horizon_launcher::private_window::open,
                ) {
                    Response::Open(uri) => cx.open_url(uri),
                    // GPUI doesn't confirm clipboard writes. Don't announce success or echo the code.
                    Response::Copy(text) => copy_to_clipboard_quietly(
                        cx,
                        gpui::ClipboardItem::new_string(text.to_owned()),
                    ),
                    Response::PrivateFailed => {
                        glass_toast::say(tr("Could not open a private window."))
                    }
                    Response::None => {}
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CodeAction::*, Response, Verification};

    const PAGE: Verification<'static> = Verification {
        uri: "https://example.invalid/verify?lang=fr&flow=2",
        user_code: "Q7ZX-1234",
        expires_at: 300,
    };

    #[test]
    fn only_a_deliberate_normal_open_uses_the_signed_in_browser() {
        use horizon_launcher::private_window::{launch, Browser, Detected, Target};

        let browser = Detected {
            browser: Browser::Firefox,
            target: Target::Program("firefox".into()),
        };
        let mut command = None;
        let result = Private.apply(Some(PAGE), 299, |uri| {
            command = Some(launch(&browser, uri));
            Ok(())
        });
        assert_eq!(
            command.unwrap().args,
            [
                "--private-window",
                "https://example.invalid/verify?lang=fr&flow=2"
            ]
        );
        assert_eq!(result, Response::None);
        assert_eq!(
            Open.apply(Some(PAGE), 299, |_| panic!("unexpected private browser")),
            Response::Open(PAGE.uri)
        );
    }

    #[test]
    fn private_failure_leaves_the_current_link_and_code_for_manual_entry() {
        for kind in [
            std::io::ErrorKind::NotFound,
            std::io::ErrorKind::PermissionDenied,
        ] {
            assert_eq!(
                Private.apply(Some(PAGE), 299, |_| Err(kind.into())),
                Response::PrivateFailed
            );
        }
        let no_private = |_: &str| panic!("copy opened a browser");
        assert_eq!(
            CopyLink.apply(Some(PAGE), 299, no_private),
            Response::Copy(PAGE.uri)
        );
        assert_eq!(
            CopyCode.apply(Some(PAGE), 299, no_private),
            Response::Copy("Q7ZX-1234")
        );
    }

    #[test]
    fn cancellation_and_expiry_revoke_every_code_action() {
        for action in [Open, Private, CopyLink, CopyCode] {
            for (page, now) in [(None, 299), (Some(PAGE), 300)] {
                assert_eq!(
                    action.apply(page, now, |_| panic!("opened stale page")),
                    Response::None
                );
            }
        }
    }
}
