//! Validated resource identifiers, with Java hashing and path-first ordering.
use crate::java_hash_map::JavaKey;
use std::{
    cmp::Ordering,
    fmt,
    hash::{Hash, Hasher},
    sync::Arc,
};
/// Namespace and path packed as `namespace:path` in one boxed string.
/// Neither part may contain `:` (see [`valid`]), so the separator is
/// unambiguous; `ns_len` is the namespace length in bytes, and the Java
/// hash is stored alongside, as before. Packing replaces the former two
/// boxed strings with one allocation, keeping `Identifier` a single pointer.
#[derive(PartialEq, Eq)]
struct Data {
    text: Box<str>,
    ns_len: u32,
    hash: i32,
}
#[derive(Clone, PartialEq, Eq)]
pub struct Identifier(Arc<Data>);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentifierError {
    Namespace,
    Path,
}
impl fmt::Display for IdentifierError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Namespace => "invalid identifier namespace",
            Self::Path => "invalid identifier path",
        })
    }
}
impl std::error::Error for IdentifierError {}
fn valid(c: u8) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.-".contains(&c)
}
fn hash(s: &str) -> i32 {
    s.bytes()
        .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c)))
}
/// Pack `namespace:path` into one boxed string. Short-packed text goes
/// through a stack buffer so boxing it is the only allocation; longer text
/// builds an exact-capacity `String` and boxes it without reallocating.
fn packed(namespace: &str, path: &str) -> Box<str> {
    const STACK_CAPACITY: usize = 64;
    let total = namespace.len() + 1 + path.len();
    if total <= STACK_CAPACITY {
        let mut buf = [0u8; STACK_CAPACITY];
        buf[..namespace.len()].copy_from_slice(namespace.as_bytes());
        buf[namespace.len()] = b':';
        buf[namespace.len() + 1..total].copy_from_slice(path.as_bytes());
        // Both parts are whole `&str`s joined by an ASCII byte, so the
        // packed bytes are valid UTF-8.
        let text = std::str::from_utf8(&buf[..total]).expect("packed identifier parts are UTF-8");
        Box::from(text)
    } else {
        let mut text = String::with_capacity(total);
        text.push_str(namespace);
        text.push(':');
        text.push_str(path);
        text.into_boxed_str()
    }
}
impl Identifier {
    pub fn from_parts(namespace: &str, path: &str) -> Result<Self, IdentifierError> {
        if namespace == ".." || !namespace.bytes().all(valid) {
            return Err(IdentifierError::Namespace);
        }
        if !path.bytes().all(|c| valid(c) || c == b'/') {
            return Err(IdentifierError::Path);
        }
        Ok(Self(Arc::new(Data {
            text: packed(namespace, path),
            ns_len: u32::try_from(namespace.len()).expect("namespace length fits in u32"),
            hash: hash(namespace).wrapping_mul(31).wrapping_add(hash(path)),
        })))
    }
    /// A fully qualified identifier with nonempty namespace and path.
    pub fn parse_namespaced(text: &str) -> Option<Self> {
        let (namespace, path) = text.split_once(':')?;
        if namespace.is_empty() || path.is_empty() {
            return None;
        }
        Self::from_parts(namespace, path).ok()
    }
    pub fn parse(text: &str) -> Result<Self, IdentifierError> {
        let (namespace, path) = text.split_once(':').unwrap_or(("minecraft", text));
        Self::from_parts(
            if namespace.is_empty() {
                "minecraft"
            } else {
                namespace
            },
            path,
        )
    }
    pub fn namespace(&self) -> &str {
        &self.0.text[..self.0.ns_len as usize]
    }
    pub fn path(&self) -> &str {
        &self.0.text[self.0.ns_len as usize + 1..]
    }
    pub fn hash_code(&self) -> i32 {
        self.0.hash
    }
    /// Retained storage, charging the shared allocation in full for each owner.
    pub fn heap_bytes(&self) -> usize {
        // Arc's strong and weak counts, its payload and the packed string.
        2 * size_of::<usize>() + size_of::<Data>() + self.0.text.len()
    }
}
/// `Identifier.parse` on an id read from a file: one written without a
/// namespace, or with an empty one, is `minecraft`'s. Text that is not an
/// identifier is returned as written.
pub fn parse_or_keep(text: &str) -> String {
    Identifier::parse(text).map_or_else(|_| text.to_owned(), |id| id.to_string())
}
impl Ord for Identifier {
    fn cmp(&self, other: &Self) -> Ordering {
        self.path()
            .cmp(other.path())
            .then_with(|| self.namespace().cmp(other.namespace()))
    }
}
impl PartialOrd for Identifier {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
/// Debug view matching the former derived `Data` struct, so `Identifier`'s
/// `Debug` output (plain and `{:#?}` alternate) is unchanged by packing.
/// The builders honour `f.alternate()` for the pretty layout.
struct DataDebug<'a>(&'a Identifier);
impl fmt::Debug for DataDebug<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Data")
            .field("namespace", &self.0.namespace())
            .field("path", &self.0.path())
            .field("hash", &self.0.hash_code())
            .finish()
    }
}
impl fmt::Debug for Identifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Identifier").field(&DataDebug(self)).finish()
    }
}
impl Hash for Identifier {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Same field order as the previous derived impl: namespace, path, hash.
        self.namespace().hash(state);
        self.path().hash(state);
        self.hash_code().hash(state);
    }
}
impl fmt::Display for Identifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.namespace(), self.path())
    }
}
impl JavaKey for Identifier {
    fn java_hash(&self) -> i32 {
        self.hash_code()
    }
    fn comparable_compare(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
    fn tie_break(&self, other: &Self) -> std::cmp::Ordering {
        self.cmp(other)
    }
}

impl From<&Identifier> for String {
    fn from(id: &Identifier) -> Self {
        id.to_string()
    }
}

impl TryFrom<String> for Identifier {
    type Error = IdentifierError;
    fn try_from(text: String) -> Result<Self, IdentifierError> {
        Self::parse(&text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Identifier.isValidNamespace` rejects the namespace `..` and nothing else that has valid
    /// characters: `.`, `...` and `a.b` stay valid, and `..` stays valid as a path.
    #[test]
    fn only_the_namespace_dot_dot_is_refused() {
        assert_eq!(
            Identifier::from_parts("..", "x"),
            Err(IdentifierError::Namespace)
        );
        assert_eq!(Identifier::parse("..:x"), Err(IdentifierError::Namespace));
        assert_eq!(Identifier::parse_namespaced("..:x"), None);
        for namespace in [".", "...", "a.b", "..a", "a..", "minecraft"] {
            let id = Identifier::from_parts(namespace, "x").expect(namespace);
            assert_eq!(id.to_string(), format!("{namespace}:x"));
        }
        assert_eq!(
            Identifier::from_parts("a", "..").map(|id| id.to_string()),
            Ok("a:..".to_owned())
        );
    }

    /// A character outside `[a-z0-9_.-]` is refused in the namespace; `/` only in the path.
    #[test]
    fn invalid_characters_are_still_refused() {
        assert_eq!(
            Identifier::from_parts("A", "x"),
            Err(IdentifierError::Namespace)
        );
        assert_eq!(
            Identifier::from_parts("a/b", "x"),
            Err(IdentifierError::Namespace)
        );
        assert_eq!(
            Identifier::from_parts("a", "x y"),
            Err(IdentifierError::Path)
        );
        assert!(Identifier::from_parts("a", "x/y").is_ok());
    }

    /// Packed storage round-trips parts beyond the short stack buffer and
    /// empty parts, with the same text, hash code and ordering as written.
    #[test]
    fn long_and_empty_parts_round_trip() {
        let namespace = "a_long_namespace_for_packing";
        let path = "some/deeply/nested/path/that/goes/well/past/the/stack/buffer/item_name";
        let id = Identifier::from_parts(namespace, path).expect("long id");
        assert_eq!(id.namespace(), namespace);
        assert_eq!(id.path(), path);
        assert_eq!(id.to_string(), format!("{namespace}:{path}"));
        assert_eq!(
            id,
            Identifier::from_parts(namespace, path).expect("same long id")
        );

        let empty = Identifier::from_parts("", "x").expect("empty namespace");
        assert_eq!(empty.namespace(), "");
        assert_eq!(empty.path(), "x");
        assert_eq!(empty.to_string(), ":x");
    }

    /// `Debug` keeps the former derived layout in both plain and alternate
    /// (`{:#?}`) modes; 182203480 is the Java hash of `minecraft:stone`.
    #[test]
    fn debug_formats_match_derived_layout() {
        let id = Identifier::from_parts("minecraft", "stone").expect("stone id");
        assert_eq!(
            format!("{id:?}"),
            "Identifier(Data { namespace: \"minecraft\", path: \"stone\", hash: 182203480 })"
        );
        assert_eq!(
            format!("{id:#?}"),
            "Identifier(\n    Data {\n        namespace: \"minecraft\",\n        path: \"stone\",\n        hash: 182203480,\n    },\n)"
        );
    }
}
