//! A level's name as a player holds it (`ServerPlayer.level().dimension()`), interned: equal names
//! share one small id and one copy of the text, so comparing two names compares two integers and
//! reading a name touches memory every holder shares.
//!
//! Unlike [`crate::LevelKey`] a name is kept exactly as written (no namespace is added, nothing is
//! validated): it stands in for a `String` field without changing what any reader sees.

use std::collections::HashMap;
use std::fmt;
use std::sync::{LazyLock, RwLock};

/// The interned names: `names[id]` is the text of id `id`, `ids` the way back.
struct Table {
    names: Vec<&'static str>,
    ids: HashMap<&'static str, u32>,
}

const VANILLA: [&str; 3] = [
    "minecraft:overworld",
    "minecraft:the_nether",
    "minecraft:the_end",
];

static TABLE: LazyLock<RwLock<Table>> = LazyLock::new(|| {
    RwLock::new(Table {
        names: VANILLA.to_vec(),
        ids: VANILLA
            .iter()
            .enumerate()
            .map(|(id, name)| (*name, id as u32))
            .collect(),
    })
});

/// A level name, cheap to copy and compare: two names are equal exactly when their texts are.
/// Reads go through `Deref<Target = str>`; it compares with `str`, `&str` and `String` both ways.
#[derive(Clone, Copy)]
pub struct LevelName {
    id: u32,
    name: &'static str,
}

impl LevelName {
    /// `minecraft:overworld`.
    pub const OVERWORLD: Self = Self {
        id: 0,
        name: VANILLA[0],
    };
    /// `minecraft:the_nether`.
    pub const NETHER: Self = Self {
        id: 1,
        name: VANILLA[1],
    };
    /// `minecraft:the_end`.
    pub const END: Self = Self {
        id: 2,
        name: VANILLA[2],
    };

    /// The name `name`, interned the first time it is met. The three vanilla names take no lock.
    pub fn new(name: &str) -> Self {
        match name {
            "minecraft:overworld" => return Self::OVERWORLD,
            "minecraft:the_nether" => return Self::NETHER,
            "minecraft:the_end" => return Self::END,
            _ => {}
        }
        let read = TABLE.read().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = read.ids.get(name) {
            return Self {
                id,
                name: read.names[id as usize],
            };
        }
        drop(read);
        let mut table = TABLE.write().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = table.ids.get(name) {
            return Self {
                id,
                name: table.names[id as usize],
            };
        }
        let id = u32::try_from(table.names.len()).expect("fewer than 2^32 level names");
        let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
        table.names.push(leaked);
        table.ids.insert(leaked, id);
        Self { id, name: leaked }
    }

    /// The name's id: the same for every copy of the same text in this process, and 0, 1 and 2
    /// for the overworld, the nether and the end.
    pub fn index(self) -> u32 {
        self.id
    }

    /// 0, 1 or 2 for vanilla's overworld, nether and end; None for any other name.
    pub fn vanilla_index(self) -> Option<u8> {
        (self.id < 3).then_some(self.id as u8)
    }

    /// The name's text, shared by every copy of the name.
    pub fn as_str(&self) -> &'static str {
        self.name
    }

    /// Whether the text is `other`: at once when `other` is this name's own interned text.
    fn is(&self, other: &str) -> bool {
        std::ptr::eq(self.name, other) || self.name == other
    }
}

impl std::ops::Deref for LevelName {
    type Target = str;
    fn deref(&self) -> &str {
        self.name
    }
}

impl AsRef<str> for LevelName {
    fn as_ref(&self) -> &str {
        self.name
    }
}

/// `String::default()`: the empty name.
impl Default for LevelName {
    fn default() -> Self {
        Self::new("")
    }
}

impl From<&str> for LevelName {
    fn from(name: &str) -> Self {
        Self::new(name)
    }
}
impl From<&mut str> for LevelName {
    fn from(name: &mut str) -> Self {
        Self::new(name)
    }
}
impl From<String> for LevelName {
    fn from(name: String) -> Self {
        Self::new(&name)
    }
}
impl From<&String> for LevelName {
    fn from(name: &String) -> Self {
        Self::new(name)
    }
}
impl From<&LevelName> for LevelName {
    fn from(name: &LevelName) -> Self {
        *name
    }
}
impl From<LevelName> for String {
    fn from(name: LevelName) -> Self {
        name.name.to_owned()
    }
}
impl From<&LevelName> for String {
    fn from(name: &LevelName) -> Self {
        name.name.to_owned()
    }
}

impl PartialEq for LevelName {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for LevelName {}

impl PartialEq<str> for LevelName {
    fn eq(&self, other: &str) -> bool {
        self.is(other)
    }
}
impl PartialEq<&str> for LevelName {
    fn eq(&self, other: &&str) -> bool {
        self.is(other)
    }
}
impl PartialEq<String> for LevelName {
    fn eq(&self, other: &String) -> bool {
        self.is(other)
    }
}
impl PartialEq<&String> for LevelName {
    fn eq(&self, other: &&String) -> bool {
        self.is(other)
    }
}
impl PartialEq<LevelName> for str {
    fn eq(&self, other: &LevelName) -> bool {
        other.is(self)
    }
}
impl PartialEq<LevelName> for &str {
    fn eq(&self, other: &LevelName) -> bool {
        other.is(self)
    }
}
impl PartialEq<LevelName> for String {
    fn eq(&self, other: &LevelName) -> bool {
        other.is(self)
    }
}
impl PartialEq<LevelName> for &String {
    fn eq(&self, other: &LevelName) -> bool {
        other.is(self)
    }
}

/// By id: equal names hash alike, as [`Eq`] needs. (No `Borrow<str>`, so no map mixes it with `str`'s hash.)
impl std::hash::Hash for LevelName {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

/// By text, as `String` orders.
impl PartialOrd for LevelName {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for LevelName {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        if self.id == other.id {
            std::cmp::Ordering::Equal
        } else {
            self.name.cmp(other.name)
        }
    }
}

/// As `String` prints.
impl fmt::Debug for LevelName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.name, f)
    }
}
impl fmt::Display for LevelName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.name, f)
    }
}

/// As a string, as `String` serializes.
impl serde::Serialize for LevelName {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name)
    }
}
impl<'de> serde::Deserialize<'de> for LevelName {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_names_share_an_id_and_differ_otherwise() {
        let names = [
            "minecraft:overworld",
            "minecraft:the_nether",
            "minecraft:the_end",
            "test:pocket",
            "test:pocket2",
            "",
            "overworld",
            "minecraft:overworld ",
        ];
        for a in names {
            for b in names {
                let (x, y) = (LevelName::new(a), LevelName::from(b.to_owned()));
                assert_eq!(x == y, a == b, "{a:?} {b:?}");
                assert_eq!(x.index() == y.index(), a == b, "{a:?} {b:?}");
                assert_eq!(x.cmp(&y), a.cmp(b), "{a:?} {b:?}");
                assert_eq!(x == b, a == b);
                assert_eq!(b == x, a == b);
                let (owned_right, owned_left) = (b.to_owned(), b.to_owned());
                assert_eq!(x == owned_right, a == b);
                assert_eq!(owned_left == x, a == b);
            }
            let x = LevelName::new(a);
            assert_eq!(x.as_str(), a);
            assert_eq!(&*x, a);
            assert_eq!(x.to_string(), a);
            assert_eq!(format!("{x:?}"), format!("{:?}", a.to_owned()));
            assert_eq!(String::from(x), a);
        }
    }

    #[test]
    fn vanilla_names_have_fixed_ids() {
        assert_eq!(LevelName::new("minecraft:overworld"), LevelName::OVERWORLD);
        assert_eq!(LevelName::new("minecraft:the_nether"), LevelName::NETHER);
        assert_eq!(LevelName::new("minecraft:the_end"), LevelName::END);
        assert_eq!(LevelName::OVERWORLD.index(), 0);
        assert_eq!(LevelName::NETHER.index(), 1);
        assert_eq!(LevelName::END.index(), 2);
        assert_eq!(LevelName::END.vanilla_index(), Some(2));
        assert_eq!(LevelName::new("test:x").vanilla_index(), None);
        assert_eq!(LevelName::OVERWORLD.as_str(), "minecraft:overworld");
        assert_eq!(LevelName::default(), "");
    }

    /// Every way a holder writes a name (assignment from text, `clone_from`, `mem::replace`, a copy
    /// of another holder's) leaves id and text in step: the id is the one the text interns to.
    #[test]
    fn every_write_keeps_id_and_text_in_step() {
        fn consistent(name: LevelName) {
            assert_eq!(LevelName::new(name.as_str()).index(), name.index());
        }
        let mut held = LevelName::from("minecraft:overworld");
        consistent(held);
        held = "test:a".into();
        consistent(held);
        assert_eq!(held, "test:a");
        held = String::from("test:b").into();
        consistent(held);
        held.clone_from(&LevelName::new("minecraft:the_end"));
        consistent(held);
        assert_eq!(held, LevelName::END);
        let old = std::mem::replace(&mut held, LevelName::from(&String::from("test:c")));
        consistent(old);
        consistent(held);
        assert_eq!(
            (old.as_str(), held.as_str()),
            ("minecraft:the_end", "test:c")
        );
        let other = LevelName::new("test:d");
        held = other;
        consistent(held);
        assert_eq!(held, other);
        let json = serde_json::to_string(&held).unwrap();
        assert_eq!(json, "\"test:d\"");
        let back: LevelName = serde_json::from_str(&json).unwrap();
        assert_eq!(back, held);
        consistent(back);
    }

    #[test]
    fn names_interned_on_many_threads_agree() {
        let ids: Vec<Vec<u32>> = (0..8)
            .map(|_| {
                std::thread::spawn(|| {
                    (0..64)
                        .map(|i| LevelName::new(&format!("race:{i}")).index())
                        .collect()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        for other in &ids[1..] {
            assert_eq!(other, &ids[0]);
        }
    }
}
