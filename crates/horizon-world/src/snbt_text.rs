//! `StringTagVisitor` (compact SNBT, `Tag.toString`) and Java's number
//! formatting, below the text-component layer so that the protocol can hash
//! a tag's string form.
use horizon_core::nbt::Tag;

use horizon_core::java_number::{double_to_string, float_to_string};

/// `SnbtGrammar.escapeControlCharacters`: the named escapes, and for any
/// other character below a space, `x` plus two uppercase hex digits.
fn escape_control(c: char) -> Option<String> {
    Some(match c {
        '\u{8}' => "b".to_owned(),
        '\u{c}' => "f".to_owned(),
        '\n' => "n".to_owned(),
        '\r' => "r".to_owned(),
        '\t' => "t".to_owned(),
        c if c < ' ' => format!("x{:02X}", c as u32),
        _ => return None,
    })
}
/// `StringTag.quoteAndEscape`.
pub fn quote_and_escape(input: &str) -> String {
    let mut out = String::from(" ");
    let mut quote = '\0';
    for c in input.chars() {
        if c == '\\' {
            out.push_str("\\\\");
        } else if c != '"' && c != '\'' {
            match escape_control(c) {
                Some(e) => {
                    out.push('\\');
                    out.push_str(&e);
                }
                None => out.push(c),
            }
        } else {
            if quote == '\0' {
                quote = if c == '"' { '\'' } else { '"' };
            }
            if quote == c {
                out.push('\\');
            }
            out.push(c);
        }
    }
    if quote == '\0' {
        quote = '"';
    }
    out.replace_range(0..1, &quote.to_string());
    out.push(quote);
    out
}
fn unquoted_key(key: &str) -> bool {
    if key.eq_ignore_ascii_case("true") || key.eq_ignore_ascii_case("false") {
        return false;
    }
    let mut chars = key.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '.' || c == '_');
    // `[A-Za-z._]+[A-Za-z0-9._+-]*`
    first_ok && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}
pub fn string_of(t: &horizon_core::nbt::JavaString) -> String {
    t.to_string_lossy()
}

/// `Tag.toString` (StringTagVisitor).
pub fn to_snbt(tag: &Tag) -> String {
    let mut out = String::new();
    visit(tag, &mut out);
    out
}
fn visit(tag: &Tag, out: &mut String) {
    match tag {
        Tag::End => out.push_str("END"),
        Tag::Byte(v) => out.push_str(&format!("{v}b")),
        Tag::Short(v) => out.push_str(&format!("{v}s")),
        Tag::Int(v) => out.push_str(&v.to_string()),
        Tag::Long(v) => out.push_str(&format!("{v}L")),
        Tag::Float(v) => {
            out.push_str(&float_to_string(f32::from_bits(*v)));
            out.push('f');
        }
        Tag::Double(v) => {
            out.push_str(&double_to_string(f64::from_bits(*v)));
            out.push('d');
        }
        Tag::String(s) => out.push_str(&quote_and_escape(&string_of(s))),
        Tag::ByteArray(a) => {
            out.push_str("[B;");
            out.push_str(
                &a.iter()
                    .map(|v| format!("{}B", *v as i8))
                    .collect::<Vec<_>>()
                    .join(","),
            );
            out.push(']');
        }
        Tag::IntArray(a) => {
            out.push_str("[I;");
            out.push_str(&a.iter().map(i32::to_string).collect::<Vec<_>>().join(","));
            out.push(']');
        }
        Tag::LongArray(a) => {
            out.push_str("[L;");
            out.push_str(
                &a.iter()
                    .map(|v| format!("{v}L"))
                    .collect::<Vec<_>>()
                    .join(","),
            );
            out.push(']');
        }
        Tag::List(l) => {
            out.push('[');
            for (i, t) in l.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                visit(t, out);
            }
            out.push(']');
        }
        Tag::Compound(c) => {
            out.push('{');
            // JavaString keys already follow StringTagVisitor's UTF-16 order.
            // Sorting converted Rust strings would put supplementary keys last.
            for (i, (k, v)) in c.iter().enumerate() {
                let k = string_of(k);
                if i > 0 {
                    out.push(',');
                }
                if unquoted_key(&k) {
                    out.push_str(&k);
                } else {
                    out.push_str(&quote_and_escape(&k));
                }
                out.push(':');
                visit(v, out);
            }
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_escape_named_or_as_hex() {
        // `SnbtGrammar.escapeControlCharacters`: b/t/n/f/r by name, any
        // other character below a space as `\x` plus two uppercase hex
        // digits (`HexFormat.of().withUpperCase()`).
        assert_eq!(
            quote_and_escape("\u{8}\t\n\u{c}\r\u{1}\u{b}\u{1f}"),
            "\"\\b\\t\\n\\f\\r\\x01\\x0B\\x1F\""
        );
        assert_eq!(to_snbt(&Tag::String("\u{0}end".into())), "\"\\x00end\"");
    }

    #[test]
    fn scientific_text_selects_the_closest_two_digit_decimal() {
        for (bits, expected) in [
            (1, "1.4E-45"),
            (2, "2.8E-45"),
            (7, "9.8E-45"),
            (71, "9.9E-44"),
            (100, "1.4E-43"),
        ] {
            for (sign, prefix) in [(0, ""), (1 << 31, "-")] {
                let bits = bits | sign;
                assert_eq!(
                    float_to_string(f32::from_bits(bits)),
                    format!("{prefix}{expected}")
                );
                assert_eq!(to_snbt(&Tag::Float(bits)), format!("{prefix}{expected}f"));
            }
        }
        for (bits, expected) in [
            (1, "4.9E-324"),
            (2, "9.9E-324"),
            (12, "5.9E-323"),
            (100, "4.94E-322"),
        ] {
            for (sign, prefix) in [(0, ""), (1 << 63, "-")] {
                let bits = bits | sign;
                assert_eq!(
                    double_to_string(f64::from_bits(bits)),
                    format!("{prefix}{expected}")
                );
                assert_eq!(to_snbt(&Tag::Double(bits)), format!("{prefix}{expected}d"));
            }
        }
    }
}
