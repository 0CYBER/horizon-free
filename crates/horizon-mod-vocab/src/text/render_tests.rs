use super::*;
use crate::ServerHost;
use crate::prelude::ConfigServerHost;

struct Lang;
impl crate::Host for Lang {}
mod_api::impl_host_areas!(Lang);
impl ServerHost for Lang {}
mod_api::impl_server_host_areas!(Lang, except(config));
impl ConfigServerHost for Lang {
    fn translate(&self, key: &str) -> Option<String> {
        match key {
            "t.death" => Some("%1$s fell from %2$s".into()),
            "t.plain" => Some("%s and %s, 100%%".into()),
            _ => None,
        }
    }
}

fn render(text: &Text) -> String {
    text.render(&Lang)
}

#[test]
fn positional_and_sequential_arguments_fill_in() {
    let death = Text::translate("t.death", vec![Text::literal("A"), Text::literal("B")]);
    assert_eq!(render(&death), "A fell from B");
    let plain = Text::translate("t.plain", vec![Text::literal("x"), Text::literal("y")]);
    assert_eq!(render(&plain), "x and y, 100%");
}

#[test]
fn unknown_key_uses_the_fallback_then_the_key() {
    let with_fallback =
        Text::translate_with_fallback("t.missing", "fb %s", vec![Text::literal("A")]);
    assert_eq!(render(&with_fallback), "fb A");
    assert_eq!(render(&Text::translate("t.missing", vec![])), "t.missing");
}

#[test]
fn known_key_beats_fallback_while_missing_key_formats_fallback() {
    let known = Text::translate_with_fallback(
        "t.death",
        "ignored %1$s %2$s",
        vec![Text::literal("A"), Text::literal("B")],
    );
    assert_eq!(render(&known), "A fell from B");
    let missing = Text::translate_with_fallback(
        "t.missing",
        "%2$s before %1$s",
        vec![Text::literal("A"), Text::literal("B")],
    );
    assert_eq!(render(&missing), "B before A");
}

#[test]
fn nested_translations_and_children_render_in_order() {
    let inner = Text::translate("t.death", vec![Text::literal("1"), Text::literal("2")]);
    let outer =
        Text::translate("t.plain", vec![inner, Text::literal("z")]).append(Text::literal("!"));
    assert_eq!(render(&outer), "1 fell from 2 and z, 100%!");
}

#[test]
fn missing_argument_is_empty_and_stray_percent_stays() {
    let short = Text::translate("t.death", vec![Text::literal("A")]);
    assert_eq!(render(&short), "A fell from ");
    let stray = Text::translate_with_fallback("t.none", "50% done %d", vec![]);
    assert_eq!(render(&stray), "50% done %d");
}
