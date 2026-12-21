use super::*;

/// The ASCII widening and the modified-UTF decoder agree with Java's `readUTF` on the shapes
/// that are not plain ASCII: a two-byte NUL, a two-byte Latin-1 unit and a three-byte pair.
#[test]
fn non_ascii_modified_utf8_text_decodes_as_java_reads_it() {
    // NUL is written as two bytes, and is one unit.
    assert_eq!(modified_utf8(&[0xc0, 0x80]), Some(JavaString(vec![0])));
    // 'é' (U+00E9) as UTF-8 and as Java's modified UTF-8 are the same two bytes.
    assert_eq!(modified_utf8(&[0xc3, 0xa9]), Some(JavaString(vec![0xe9])));
    // U+1F600 is a surrogate pair, each unit written as three bytes.
    assert_eq!(
        modified_utf8(&[0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80]),
        Some(JavaString(vec![0xd83d, 0xde00]))
    );
    // Mixed ASCII and wide units keep their order.
    assert_eq!(
        modified_utf8(&[b'a', 0xc3, 0xa9, 0xc0, 0x80]),
        Some(JavaString(vec![0x61, 0xe9, 0]))
    );
    // A truncated sequence is not modified UTF-8, as `readUTF` refuses it.
    assert_eq!(modified_utf8(&[0xc3]), None);
    assert_eq!(modified_utf8(&[0xed, 0xa0]), None);
}
