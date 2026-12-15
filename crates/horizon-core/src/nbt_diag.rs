//! Diagnostics for network NBT that a peer refuses: where in the bytes a read failed, and which
//! parts of a tag take its bytes. Only run once something is already wrong (a read error, or a
//! value written past a size worth reporting), so neither is on a hot path.
use super::{JavaString, Tag};

/// How deep [`path_at`] follows containers: the readers' own depth limit.
const MAX_DEPTH: usize = 512;

/// The path (`a.b[3].c`, `<root>` for the root itself) of the tag whose bytes hold `offset` in
/// `bytes`, a nameless network root (type byte, then payload) as `read_network` reads it. This
/// is the tag a reader was in when it failed at `offset` (`Error::offset`). Bytes that end or
/// turn malformed before `offset` give the path reached so far.
pub fn path_at(bytes: &[u8], offset: usize) -> String {
    let mut walk = Walk {
        bytes,
        pos: 1,
        target: offset,
        path: Vec::new(),
    };
    if let Some(&id) = bytes.first()
        && offset >= 1
    {
        let _ = walk.payload(id, 0, false);
    }
    render(&walk.path)
}

enum Step {
    Key(String),
    Index(usize),
}

fn render(path: &[Step]) -> String {
    if path.is_empty() {
        return "<root>".into();
    }
    let mut out = String::new();
    for step in path {
        match step {
            Step::Key(key) => {
                let plain = !key.is_empty()
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '/'));
                if !out.is_empty() {
                    out.push('.');
                }
                if plain {
                    out.push_str(key);
                } else {
                    out.push_str(&format!("{key:?}"));
                }
            }
            Step::Index(i) => out.push_str(&format!("[{i}]")),
        }
    }
    out
}

struct Walk<'a> {
    bytes: &'a [u8],
    pos: usize,
    target: usize,
    path: Vec<Step>,
}

/// `Err(())`: the target was reached (or the bytes ended); `path` is where.
type Found = Result<(), ()>;

impl Walk<'_> {
    /// Steps over `len` bytes; the target is found when they hold it or run out.
    fn skip(&mut self, len: usize) -> Found {
        let end = self.pos.saturating_add(len);
        if end > self.target || end > self.bytes.len() {
            return Err(());
        }
        self.pos = end;
        Ok(())
    }
    fn int(&mut self) -> Result<usize, ()> {
        let at = self.pos;
        self.skip(4)?;
        let n = i32::from_be_bytes(self.bytes[at..at + 4].try_into().unwrap());
        usize::try_from(n).map_err(|_| ())
    }
    fn string(&mut self) -> Result<String, ()> {
        let at = self.pos;
        self.skip(2)?;
        let len = u16::from_be_bytes([self.bytes[at], self.bytes[at + 1]]) as usize;
        let start = self.pos;
        self.skip(len)?;
        Ok(String::from_utf8_lossy(&self.bytes[start..start + len]).into_owned())
    }
    /// `as_list_element`: this payload is a mixed-list element, whose synthetic
    /// `""`-keyed wrapper compound the reader strips (`list_payload`), so that
    /// wrapper contributes no path step.
    fn payload(&mut self, id: u8, depth: usize, as_list_element: bool) -> Found {
        if depth > MAX_DEPTH {
            return Err(());
        }
        match id {
            0 => Ok(()),
            1 => self.skip(1),
            2 => self.skip(2),
            3 | 5 => self.skip(4),
            4 | 6 => self.skip(8),
            7 => {
                let n = self.int()?;
                self.skip(n)
            }
            8 => self.string().map(drop),
            9 => {
                let at = self.pos;
                self.skip(1)?;
                let element = self.bytes[at];
                let n = self.int()?;
                // The readers refuse a non-empty list of End ("invalid list element
                // type"); End payloads consume no bytes, so looping would spin
                // `n` times on a handful of crafted bytes. Stop here, as they do.
                if element == 0 && n > 0 {
                    return Err(());
                }
                for i in 0..n {
                    self.path.push(Step::Index(i));
                    self.payload(element, depth + 1, element == 10)?;
                    self.path.pop();
                }
                Ok(())
            }
            10 => loop {
                let at = self.pos;
                self.skip(1)?;
                let element = self.bytes[at];
                if element == 0 {
                    return Ok(());
                }
                let key = self.string()?;
                // A mixed-list element's synthetic wrapper has the empty key the
                // reader strips, so it is not part of the logical tag's path.
                if as_list_element && key.is_empty() {
                    self.payload(element, depth + 1, false)?;
                } else {
                    self.path.push(Step::Key(key));
                    self.payload(element, depth + 1, false)?;
                    self.path.pop();
                }
            },
            11 => {
                let n = self.int()?;
                self.skip(n.saturating_mul(4))
            }
            12 => {
                let n = self.int()?;
                self.skip(n.saturating_mul(8))
            }
            _ => Err(()),
        }
    }
}

/// Modified UTF-8 length of a Java string (`DataOutput.writeUTF`).
fn utf_len(s: &JavaString) -> usize {
    s.0.iter()
        .map(|&u| match u {
            0x0001..=0x007f => 1,
            0x0000 | 0x0080..=0x07ff => 2,
            _ => 3,
        })
        .sum()
}

/// The `n` largest parts of `tag` as (path, encoded payload bytes), largest first: a part is
/// listed rather than its container when it holds at least 90% of the container's bytes, so a
/// value buried under single-entry wrappers shows at its own path. Sizes are those of the
/// network encoding without mixed-list wrappers, close enough to find what fills a packet.
pub fn largest_parts(tag: &Tag, n: usize) -> Vec<(String, usize)> {
    let mut parts = Vec::new();
    let mut path = Vec::new();
    sized(tag, &mut path, &mut parts, 0);
    parts.sort_by_key(|part| std::cmp::Reverse(part.1));
    parts.truncate(n);
    parts
}

/// The payload size of `tag`; pushes `tag` itself to `parts` (unless it is a container root,
/// whose parts are its children) when no child takes 90% of it, and below a depth worth
/// reporting only the size is computed.
fn sized(tag: &Tag, path: &mut Vec<Step>, parts: &mut Vec<(String, usize)>, depth: usize) -> usize {
    let report = depth <= 64;
    let mut largest_child = 0;
    let size = match tag {
        Tag::End => 0,
        Tag::Byte(_) => 1,
        Tag::Short(_) => 2,
        Tag::Int(_) | Tag::Float(_) => 4,
        Tag::Long(_) | Tag::Double(_) => 8,
        Tag::ByteArray(v) => 4 + v.len(),
        Tag::String(s) => 2 + utf_len(s),
        Tag::IntArray(v) => 4 + 4 * v.len(),
        Tag::LongArray(v) => 8 * v.len() + 4,
        Tag::List(items) => {
            let mut total = 5;
            for (i, item) in items.iter().enumerate() {
                path.push(Step::Index(i));
                let child = sized(item, path, parts, depth + 1);
                path.pop();
                largest_child = largest_child.max(child);
                total += child;
            }
            total
        }
        Tag::Compound(map) => {
            let mut total = 1;
            for (key, value) in map {
                path.push(Step::Key(key.to_string_lossy()));
                let child = sized(value, path, parts, depth + 1);
                path.pop();
                largest_child = largest_child.max(child);
                total += 3 + utf_len(key) + child;
            }
            total
        }
    };
    // A root scalar has no children to name, so it is its own largest part.
    let root_scalar = depth == 0 && !matches!(tag, Tag::List(_) | Tag::Compound(_));
    if report && (depth > 0 || root_scalar) && largest_child * 10 < size * 9 {
        parts.push((render(path), size));
        // Keep the list small on huge trees: only the largest few can be reported.
        if parts.len() > 4096 {
            parts.sort_by_key(|part| std::cmp::Reverse(part.1));
            parts.truncate(64);
        }
    }
    size
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nbt::{Limits, write_network};

    fn big() -> Tag {
        Tag::compound([
            ("small", Tag::Int(1)),
            (
                "recipes",
                Tag::List(vec![
                    Tag::compound([("id", Tag::String("a:b".into()))]),
                    Tag::compound([("data", Tag::ByteArray(vec![0; 5000]))]),
                ]),
            ),
        ])
    }

    #[test]
    fn path_at_names_the_tag_holding_the_failing_byte() {
        let bytes = write_network(&big(), Limits::default()).unwrap();
        // The middle of the byte array.
        let inside = bytes.len() - 2500;
        assert_eq!(path_at(&bytes, inside), "recipes[1].data");
        assert_eq!(path_at(&bytes, 0), "<root>");
        // A truncated value still gives where the bytes ended.
        assert_eq!(
            path_at(&bytes[..bytes.len() - 3000], inside),
            "recipes[1].data"
        );
    }

    #[test]
    fn largest_parts_show_what_fills_a_tag() {
        let parts = largest_parts(&big(), 5);
        assert_eq!(parts[0], ("recipes[1].data".to_owned(), 5004));
        assert!(parts.iter().all(|(path, _)| path != "recipes"), "{parts:?}");
        // A root scalar is itself the largest part, not an empty report.
        assert_eq!(
            largest_parts(&Tag::ByteArray(vec![0; 5000]), 5),
            [("<root>".to_owned(), 5004)]
        );
    }

    #[test]
    fn path_at_stops_on_a_non_empty_end_element_list() {
        // The reader refuses this header at once; the walker must too, instead of
        // looping `i32::MAX` times over zero-byte End payloads. (This test hangs
        // if the bail before the loop goes.)
        let crafted = [9, 0, 0x7f, 0xff, 0xff, 0xff];
        assert_eq!(path_at(&crafted, 6), "<root>");
        // A valid empty End list still walks whole.
        assert_eq!(path_at(&[9, 0, 0, 0, 0, 0], 6), "<root>");
    }

    #[test]
    fn path_at_skips_a_mixed_list_synthetic_wrapper() {
        // A heterogeneous list writes every element in a synthetic compound under
        // the empty key, which the reader strips: the logical path has no `""`.
        let mixed = Tag::compound([(
            "items",
            Tag::List(vec![
                Tag::Int(1),
                Tag::compound([("big", Tag::ByteArray(vec![0; 5000]))]),
            ]),
        )]);
        let bytes = write_network(&mixed, Limits::default()).unwrap();
        assert_eq!(path_at(&bytes, bytes.len() - 2500), "items[1].big");
    }
}
