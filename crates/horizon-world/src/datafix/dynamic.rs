//! What DataFixerUpper's `Dynamic` over `NbtOps` does with values: number and
//! string views, maps and lists, field edits. Fixes use these to stay close to
//! the Java they port.
use horizon_core::nbt::{Compound, JavaString, Tag};

pub fn key(s: &str) -> JavaString {
    JavaString::from(s)
}
pub fn string(s: &str) -> Tag {
    Tag::String(JavaString::from(s))
}
pub fn empty_map() -> Tag {
    Tag::Compound(Compound::new())
}
pub fn boolean(b: bool) -> Tag {
    Tag::Byte(i8::from(b))
}
pub fn int_list(values: &[i32]) -> Tag {
    Tag::IntArray(values.to_vec())
}

/// A Java `Number` from a numeric tag (`Tag.asNumber`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Number {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
}
impl Number {
    pub fn int_value(self) -> i32 {
        match self {
            Self::Byte(v) => i32::from(v),
            Self::Short(v) => i32::from(v),
            Self::Int(v) => v,
            Self::Long(v) => v as i32,
            Self::Float(v) => v as i32,
            Self::Double(v) => v as i32,
        }
    }
    pub fn long_value(self) -> i64 {
        match self {
            Self::Byte(v) => i64::from(v),
            Self::Short(v) => i64::from(v),
            Self::Int(v) => i64::from(v),
            Self::Long(v) => v,
            Self::Float(v) => v as i64,
            Self::Double(v) => v as i64,
        }
    }
    pub fn double_value(self) -> f64 {
        match self {
            Self::Byte(v) => f64::from(v),
            Self::Short(v) => f64::from(v),
            Self::Int(v) => f64::from(v),
            Self::Long(v) => v as f64,
            Self::Float(v) => f64::from(v),
            Self::Double(v) => v,
        }
    }
    pub fn float_value(self) -> f32 {
        match self {
            Self::Double(v) => v as f32,
            Self::Long(v) => v as f32,
            other => other.double_value() as f32,
        }
    }
    pub fn byte_value(self) -> i8 {
        match self {
            Self::Byte(v) => v,
            Self::Short(v) => v as i8,
            Self::Int(v) => v as i8,
            Self::Long(v) => v as i8,
            Self::Float(v) => (v as i32) as i8,
            Self::Double(v) => (v as i32) as i8,
        }
    }
    /// `Number.toString` of the boxed value.
    pub fn java_string(self) -> String {
        match self {
            Self::Byte(v) => v.to_string(),
            Self::Short(v) => v.to_string(),
            Self::Int(v) => v.to_string(),
            Self::Long(v) => v.to_string(),
            Self::Float(v) => horizon_core::java_number::float_to_string(v),
            Self::Double(v) => horizon_core::java_number::double_to_string(v),
        }
    }
}

pub fn as_number(tag: &Tag) -> Option<Number> {
    Some(match tag {
        Tag::Byte(v) => Number::Byte(*v),
        Tag::Short(v) => Number::Short(*v),
        Tag::Int(v) => Number::Int(*v),
        Tag::Long(v) => Number::Long(*v),
        Tag::Float(v) => Number::Float(f32::from_bits(*v)),
        Tag::Double(v) => Number::Double(f64::from_bits(*v)),
        _ => return None,
    })
}
pub fn as_int(tag: Option<&Tag>, default: i32) -> i32 {
    tag.and_then(as_number).map_or(default, Number::int_value)
}
pub fn as_long(tag: Option<&Tag>, default: i64) -> i64 {
    tag.and_then(as_number).map_or(default, Number::long_value)
}
pub fn as_double(tag: Option<&Tag>, default: f64) -> f64 {
    tag.and_then(as_number)
        .map_or(default, Number::double_value)
}
pub fn as_float(tag: Option<&Tag>, default: f32) -> f32 {
    tag.and_then(as_number).map_or(default, Number::float_value)
}
/// `NbtOps.getBooleanValue`: a number that is not zero.
pub fn as_bool_opt(tag: Option<&Tag>) -> Option<bool> {
    tag.and_then(as_number).map(|n| n.double_value() != 0.0)
}
pub fn as_bool(tag: Option<&Tag>, default: bool) -> bool {
    as_bool_opt(tag).unwrap_or(default)
}
pub fn as_str(tag: Option<&Tag>) -> Option<String> {
    match tag {
        Some(Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    }
}
pub fn as_string(tag: Option<&Tag>, default: &str) -> String {
    as_str(tag).unwrap_or_else(|| default.to_owned())
}

/// `NbtOps.getStream`: the elements of a list or of a number array.
pub fn stream(tag: Option<&Tag>) -> Vec<Tag> {
    match tag {
        Some(Tag::List(v)) => v.clone(),
        Some(Tag::ByteArray(v)) => v.iter().map(|b| Tag::Byte(*b as i8)).collect(),
        Some(Tag::IntArray(v)) => v.iter().map(|i| Tag::Int(*i)).collect(),
        Some(Tag::LongArray(v)) => v.iter().map(|l| Tag::Long(*l)).collect(),
        _ => Vec::new(),
    }
}
pub fn is_list(tag: Option<&Tag>) -> bool {
    matches!(
        tag,
        Some(Tag::List(_) | Tag::ByteArray(_) | Tag::IntArray(_) | Tag::LongArray(_))
    )
}

pub fn get<'a>(tag: &'a Tag, field: &str) -> Option<&'a Tag> {
    tag.get(field)
}
pub fn map(tag: &Tag) -> Option<&Compound> {
    match tag {
        Tag::Compound(c) => Some(c),
        _ => None,
    }
}
/// `Dynamic.set`: only maps change.
pub fn set(tag: &mut Tag, field: &str, value: Tag) {
    if let Tag::End = tag {
        *tag = empty_map();
    }
    if let Tag::Compound(c) = tag {
        c.insert(key(field), value);
    }
}
pub fn remove(tag: &mut Tag, field: &str) -> Option<Tag> {
    match tag {
        Tag::Compound(c) => c.remove(&key(field)),
        _ => None,
    }
}
pub fn has(tag: &Tag, field: &str) -> bool {
    tag.get(field).is_some()
}
/// `Dynamic.renameField`.
pub fn rename(tag: &mut Tag, from: &str, to: &str) {
    if let Some(v) = remove(tag, from) {
        set(tag, to, v);
    }
}
/// `Dynamic.update`: apply `f` to a field that is present.
pub fn update(tag: &mut Tag, field: &str, f: impl FnOnce(Tag) -> Tag) {
    if let Some(v) = remove(tag, field) {
        set(tag, field, f(v));
    }
}
/// `Dynamic.renameAndFixField`: the fixed value under the new name, removed when
/// the fix gives nothing.
pub fn rename_and_fix(tag: &mut Tag, from: &str, to: &str, f: impl FnOnce(Tag) -> Option<Tag>) {
    if let Some(v) = remove(tag, from)
        && let Some(v) = f(v)
    {
        set(tag, to, v);
    }
}
/// `Dynamic.copyField`.
pub fn copy_field(from: &Tag, field: &str, to: &mut Tag, to_field: &str) {
    if let Some(v) = from.get(field) {
        set(to, to_field, v.clone());
    }
}
/// `Dynamic.equals(emptyMap())`: the map a record remembers it was read from
/// (see `datafix::mark_read`) is not part of the value.
pub fn is_empty_map(tag: &Tag) -> bool {
    matches!(tag, Tag::Compound(c) if c.keys().all(|k| *k == key(super::LAST_READ)))
}
/// `Dynamic.orElseEmptyMap` of an optional field.
pub fn or_empty_map(tag: Option<&Tag>) -> Tag {
    tag.cloned().unwrap_or_else(empty_map)
}
/// The `Identifier.tryParse` character classes of
/// [`crate::datafix::identifier`], checked without allocating.
fn ns_ok(ns: &str) -> bool {
    ns.bytes()
        .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
}
fn path_ok(path: &str) -> bool {
    path.bytes()
        .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b'/'))
}

/// `NamespacedSchema.ensureNamespaced`.
pub fn namespaced(id: &str) -> String {
    // Fast path (the common case): already a valid namespaced id, so the
    // result is the input itself; `identifier` would allocate both parts
    // and `format!` a third string.
    if let Some((ns, path)) = id.split_once(':')
        && !ns.is_empty()
        && ns_ok(ns)
        && path_ok(path)
    {
        return id.to_owned();
    }
    match crate::datafix::identifier(id) {
        Some((ns, path)) => format!("{ns}:{path}"),
        None => id.to_owned(),
    }
}

/// `NamespacedSchema.ensureNamespaced` of 26.4, which no longer validates the
/// characters: `mobSpell` becomes `minecraft:mobSpell` where [`namespaced`]
/// keeps it. For ids of data newer than 1.13; legacy ids go through [`namespaced`].
pub fn ensure_namespaced(id: &str) -> String {
    if id == "DUMMY" {
        return id.to_owned();
    }
    match id.find(':') {
        Some(0) => format!("minecraft{id}"),
        Some(_) => id.to_owned(),
        None => format!("minecraft:{id}"),
    }
}

/// Whether `ensureNamespaced(id) == target`, without allocating (`id_is` and
/// the renamer tables check this for every entity of every fix).
pub fn namespaced_eq(id: &str, target: &str) -> bool {
    let (ns, path) = match id.split_once(':') {
        Some((given, rest)) => {
            if !ns_ok(given) || !path_ok(rest) {
                return id == target;
            }
            (if given.is_empty() { "minecraft" } else { given }, rest)
        }
        None => {
            if !path_ok(id) {
                return id == target;
            }
            ("minecraft", id)
        }
    };
    match target.split_once(':') {
        Some((tns, tpath)) => ns == tns && path == tpath,
        None => false,
    }
}

/// `Dynamic.asLongStreamOpt` over `NbtOps`: a long array, or a list or array
/// whose elements are all numbers.
pub fn as_long_stream(tag: Option<&Tag>) -> Option<Vec<i64>> {
    match tag? {
        Tag::LongArray(v) => Some(v.clone()),
        t if is_list(Some(t)) => stream(Some(t))
            .iter()
            .map(|e| as_number(e).map(Number::long_value))
            .collect(),
        _ => None,
    }
}
/// `Dynamic.asIntStreamOpt` over `NbtOps`.
pub fn as_int_stream(tag: Option<&Tag>) -> Option<Vec<i32>> {
    match tag? {
        Tag::IntArray(v) => Some(v.clone()),
        t if is_list(Some(t)) => stream(Some(t))
            .iter()
            .map(|e| as_number(e).map(Number::int_value))
            .collect(),
        _ => None,
    }
}
/// `Dynamic.asByteBufferOpt` over `NbtOps`.
pub fn as_byte_buffer(tag: Option<&Tag>) -> Option<Vec<u8>> {
    match tag? {
        Tag::ByteArray(v) => Some(v.clone()),
        t if is_list(Some(t)) => stream(Some(t))
            .iter()
            .map(|e| as_number(e).map(|n| n.byte_value() as u8))
            .collect(),
        _ => None,
    }
}
/// `ChunkHeightAndBiomeFix.ceillog2` (`Math.ceil(Math.log(n) / Math.log(2))`,
/// which is exact for every palette size).
pub fn ceillog2(n: usize) -> u32 {
    if n <= 1 {
        0
    } else {
        usize::BITS - (n - 1).leading_zeros()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `namespaced_eq` must agree with `namespaced` (the allocation-light
    /// check `id_is` uses instead of building the namespaced string).
    #[test]
    fn namespaced_eq_matches_namespaced() {
        let ids = [
            "minecraft:villager",
            "villager",
            ":villager",
            "minecraft:",
            "minecraft:UPPER",
            "MineCraft:villager",
            "mod:path/to",
            "no colon UPPER",
            "a:b:c",
            "",
            "minecraft:stone_bricks",
        ];
        let targets = [
            "minecraft:villager",
            "villager",
            "minecraft:",
            "minecraft:UPPER",
            "mod:path/to",
            "a:b:c",
            "",
            "minecraft:stone_bricks",
        ];
        for id in ids {
            for target in targets {
                assert_eq!(
                    namespaced_eq(id, target),
                    namespaced(id) == target,
                    "{id:?} vs {target:?}"
                );
            }
        }
    }
}
