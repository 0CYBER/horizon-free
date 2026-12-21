use super::*;

/// A non-ASCII id, a modified-UTF NUL and an astral character survive `JavaString` and a
/// compound key lookup: the ASCII widening is a shortcut for ASCII, not a replacement.
#[test]
fn non_ascii_nul_and_astral_strings_round_trip_through_keys() {
    for id in [
        "caf\u{e9}",
        "minecraft:\u{1F600}",
        "\u{4e16}\u{754c}",
        "a\u{0}b",
        "",
    ] {
        let string = JavaString::from(id);
        assert_eq!(string.to_string().unwrap(), id);

        // A compound keyed by the id answers to it, and to nothing else.
        let mut tag = Tag::compound([(string.clone(), Tag::Int(7))]);
        assert_eq!(tag.get(id), Some(&Tag::Int(7)), "{id}");
        assert_eq!(tag.get_mut(id), Some(&mut Tag::Int(7)), "{id}");
        assert_eq!(tag.get("minecraft:stone"), None);
    }
    // The NUL a modified-UTF stream writes as two bytes is one unit, as Java reads it.
    assert_eq!(modified_utf8(&[0xc0, 0x80]), Some(JavaString(vec![0])));
    // An unpaired surrogate is kept as the unit it is.
    let lone = JavaString(vec![0xd800]);
    assert!(lone.to_string().is_err());
    assert_eq!(lone.to_string_lossy(), "\u{fffd}");
}
