//! UTF-8 / UTF-16 cursor helpers matching Brigadier's Java string indexing.

/// `cursor` moved back to the start of the character it falls in, and kept inside `input`.
pub(crate) fn char_floor(input: &str, cursor: usize) -> usize {
    let mut end = cursor.min(input.len());
    while !input.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// A byte `cursor` into `input` as a Java `String` index: the UTF-16 units before it, which
/// is how Brigadier counts the positions it reports.
pub fn java_index(input: &str, cursor: usize) -> usize {
    input[..char_floor(input, cursor)].encode_utf16().count()
}

/// The byte where the context of an error at `cursor` starts: ten Java chars (UTF-16 units)
/// back, as Brigadier's `substring(Math.max(0, cursor - 10), cursor)`. Where that falls inside
/// a surrogate pair, the half character is left out instead of shown broken.
pub fn context_start(input: &str, cursor: usize) -> usize {
    let target = java_index(input, cursor).saturating_sub(10);
    let mut units = 0;
    for (i, c) in input.char_indices() {
        if units >= target {
            return i;
        }
        units += c.len_utf16();
    }
    input.len()
}
