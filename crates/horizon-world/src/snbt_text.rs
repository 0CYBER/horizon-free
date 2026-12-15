//! `StringTagVisitor` (compact SNBT, `Tag.toString`) and Java's number
//! formatting, below the text-component layer so that the protocol can hash
//! a tag's string form.
use horizon_core::java_number::{double_to_string, float_to_string};
use horizon_core::nbt::{JavaString, Tag};
use std::fmt::Write as _;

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
/// Java can append a lone surrogate directly. UTF-8 text must use an SNBT
/// escape instead; hashing that escape would give a different Java string.
enum Output<'a> {
    Text(&'a mut String),
    Units(&'a mut Vec<u16>),
}
impl Output<'_> {
    fn push(&mut self, c: char) {
        match self {
            Self::Text(text) => text.push(c),
            Self::Units(units) => units.extend_from_slice(c.encode_utf16(&mut [0; 2])),
        }
    }

    fn push_str(&mut self, s: &str) {
        match self {
            Self::Text(text) => text.push_str(s),
            Self::Units(units) => units.extend(s.encode_utf16()),
        }
    }

    /// `StringTag.quoteAndEscape`: choose the delimiter opposite the first quote.
    fn quoted(&mut self, input: impl Iterator<Item = Result<char, std::char::DecodeUtf16Error>>) {
        let start = match self {
            Self::Text(text) => text.len(),
            Self::Units(units) => units.len(),
        };
        self.push('"');
        let mut quote = None;
        for c in input {
            match c {
                Ok(c @ ('"' | '\'')) => {
                    let delimiter = quote.get_or_insert(if c == '"' { '\'' } else { '"' });
                    if c == *delimiter {
                        self.push('\\');
                    }
                    self.push(c);
                }
                Ok('\\') => self.push_str("\\\\"),
                Ok(c) => match escape_control(c) {
                    Some(e) => {
                        self.push('\\');
                        self.push_str(&e);
                    }
                    None => self.push(c),
                },
                Err(error) => {
                    let unit = error.unpaired_surrogate();
                    match self {
                        Self::Units(units) => units.push(unit),
                        Self::Text(text) => write!(text, "\\u{unit:04X}").unwrap(),
                    }
                }
            }
        }
        if quote == Some('\'') {
            match self {
                Self::Text(text) => text.replace_range(start..start + 1, "'"),
                Self::Units(units) => units[start] = u16::from(b'\''),
            }
        }
        self.push(quote.unwrap_or('"'));
    }

    /// `StringTagVisitor.handleKeyEscape`: only plain ASCII names can go unquoted.
    fn key(&mut self, key: &JavaString) {
        if unquoted_key(key) {
            for &unit in &key.0 {
                self.push(char::from(unit as u8));
            }
        } else {
            self.quoted(char::decode_utf16(key.0.iter().copied()));
        }
    }
}

/// `StringTag.quoteAndEscape`.
pub fn quote_and_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    Output::Text(&mut out).quoted(input.chars().map(Ok));
    out
}

/// `StringTag.quoteAndEscape` for an NBT key or value, including isolated UTF-16 units.
pub fn quote_java_string(input: &JavaString) -> String {
    let mut out = String::with_capacity(input.0.len() + 2);
    Output::Text(&mut out).quoted(char::decode_utf16(input.0.iter().copied()));
    out
}

/// `[A-Za-z._]+[A-Za-z0-9._+-]*`, except booleans.
fn unquoted_key(key: &JavaString) -> bool {
    if key.0.is_empty() {
        return false;
    }
    for (i, &unit) in key.0.iter().enumerate() {
        match u8::try_from(unit) {
            Ok(b'A'..=b'Z' | b'a'..=b'z' | b'.' | b'_') => {}
            Ok(b'0'..=b'9' | b'+' | b'-') if i > 0 => {}
            _ => return false,
        }
    }
    let lower = key.0.iter().map(|&u| (u as u8).to_ascii_lowercase());
    match key.0.len() {
        4 => !lower.eq(b"true".iter().copied()),
        5 => !lower.eq(b"false".iter().copied()),
        _ => true,
    }
}
pub fn string_of(t: &horizon_core::nbt::JavaString) -> String {
    t.to_string_lossy()
}

/// `Tag.toString` (StringTagVisitor).
pub fn to_snbt(tag: &Tag) -> String {
    let mut out = String::new();
    visit(tag, &mut Output::Text(&mut out));
    out
}

/// `StringTagVisitor`'s exact Java string, for codecs hashing UTF-16 rather than UTF-8 text.
pub fn to_snbt_utf16(tag: &Tag) -> Vec<u16> {
    let mut out = Vec::new();
    visit(tag, &mut Output::Units(&mut out));
    out
}

/// `StringTagVisitor.visitCompound`, `visitString` and the other tag visits.
fn visit(tag: &Tag, out: &mut Output<'_>) {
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
        Tag::String(s) => out.quoted(char::decode_utf16(s.0.iter().copied())),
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
                if i > 0 {
                    out.push(',');
                }
                out.key(k);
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
