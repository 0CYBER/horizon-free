//! Sculk, a server host that sponsors Horizon (Ludovic, 2026-10-26): its wide banner on the Servers
//! page. The picture is in the binary, never fetched; a click opens Sculk's page in the browser.
//! A "Partner" label above it says it is an ad. After `SEEN_BEFORE_HIDE` seconds on screen a "Hide"
//! appears, and hiding it puts it away for good.
use crate::theme::Theme;
use gpui::{div, img, prelude::*, px, ClickEvent, Div, Image, ImageFormat, Stateful};
use std::sync::{Arc, LazyLock};

pub const URL: &str = horizon_addresses::HOSTING_PARTNER;

/// How long the launcher runs, counted over every start, before a "Hide" shows beside the partner
/// banner's label: long enough to be seen, then the player may put it away for good.
pub const SEEN_BEFORE_HIDE: u64 = 180;

/// The small "Hide" beside a banner's label, top right of whatever holds it (which must be
/// `relative`). The caller adds the click: it sets `Settings::partner_hidden`, which hides the
/// partner banner for good.
pub fn hide_button(id: &'static str, t: &Theme) -> Stateful<Div> {
    let t = *t;
    let hide = div()
        .id(id)
        .absolute()
        .top(px(0.))
        .right(px(0.))
        .cursor_pointer()
        .child(
            crate::text(crate::theme::MICRO)
                .text_color(t.muted)
                .hover(move |s| s.text_color(t.ink))
                .child(horizon_launcher::i18n::tr("HIDE")),
        );
    crate::keyboard(hide, &t)
}

/// 1200×441: twice the widest it is shown at, for Retina screens. Its transparent edges let the
/// characters stand out of the card.
const WIDTH: f32 = 1200.;
const HEIGHT: f32 = 441.;
static BANNER: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Webp,
        include_bytes!("../assets/sculk-banner.webp").to_vec(),
    ))
});

/// The banner `width` logical pixels wide, under its label. Hovering lifts it a little and turns the
/// label to ink. The narrowest window (960) leaves the page 648 pixels, so the Servers one always fits.
pub fn banner(id: &'static str, width: f32, t: &Theme) -> Stateful<Div> {
    let t = *t;
    let el = div()
        .id(id)
        .group(id)
        .flex()
        .flex_col()
        .gap(px(8.))
        .w(px(width))
        .cursor_pointer()
        .child(
            crate::text(crate::theme::MICRO)
                .text_color(t.muted)
                .group_hover(id, move |s| s.text_color(t.ink))
                .child(horizon_launcher::i18n::tr("PARTNER")),
        )
        .child(
            div().relative().group_hover(id, |s| s.top(px(-2.))).child(
                img(BANNER.clone())
                    .w(px(width))
                    .h(px(width * HEIGHT / WIDTH)),
            ),
        )
        .on_click(|_: &ClickEvent, _, cx| cx.open_url(URL));
    crate::keyboard(el, &t)
}

/// The banner alone, `width` logical pixels wide, for a card that says "Partner" itself (the
/// glass Servers page). Hovering lifts it a little.
pub fn banner_image(id: &'static str, width: f32, t: &Theme) -> Stateful<Div> {
    let el = div()
        .id(id)
        .group(id)
        .w(px(width))
        .cursor_pointer()
        .child(
            div().relative().group_hover(id, |s| s.top(px(-2.))).child(
                img(BANNER.clone())
                    .w(px(width))
                    .h(px(width * HEIGHT / WIDTH)),
            ),
        )
        .on_click(|_: &ClickEvent, _, cx| cx.open_url(URL));
    crate::keyboard(el, t)
}

#[cfg(test)]
mod tests {
    use super::{HEIGHT, WIDTH};

    #[test]
    fn the_bundled_banner_decodes() {
        let bytes = include_bytes!("../assets/sculk-banner.webp");
        let banner = image::load_from_memory_with_format(bytes, image::ImageFormat::WebP)
            .expect("the banner is a WebP");
        assert_eq!(
            (banner.width(), banner.height()),
            (WIDTH as u32, HEIGHT as u32)
        );
    }
}
