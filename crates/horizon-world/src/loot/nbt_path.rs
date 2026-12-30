//! NBT path parsing, querying, editing and custom-data predicate matching.
use super::*;

/// `CustomDataPredicate` (`NbtPredicate.matches`): `pattern` is a typed
/// subset of the stack's custom data (`CustomData.matchedBy`,
/// `NbtUtils.compareNbt(pattern, data, true)`), and a stack without custom
/// data has `{}`. The pattern is SNBT, as data packs write it, or a JSON
/// object (`TagParser.LENIENT_CODEC`); one that is not a compound matches
/// nothing, where vanilla refuses to load the table.
pub fn custom_data_matches(pattern: &Value, data: Option<&horizon_core::nbt::Compound>) -> bool {
    let Some(Tag::Compound(pattern)) = nbt_predicate_tag(pattern) else {
        return false;
    };
    let empty = horizon_core::nbt::Compound::new();
    let data = data.unwrap_or(&empty);
    pattern
        .iter()
        .all(|(k, v)| horizon_core::nbt::compare_nbt(v, data.get(k)))
}
/// A tag written in a data pack's JSON: SNBT text read whole, or JSON as
/// DataFixerUpper's `JsonOps.convertTo(NbtOps)` turns it into NBT (whole
/// numbers in the smallest of byte, short, int and long; others a float
/// when exact, else a double; booleans as bytes).
pub fn nbt_predicate_tag(value: &Value) -> Option<Tag> {
    match value {
        Value::String(text) => {
            let (tag, used) = horizon_core::nbt::parse_snbt(text).ok()?;
            text[used..].trim().is_empty().then_some(tag)
        }
        _ => json_tag(value),
    }
}
pub(super) fn json_tag(value: &Value) -> Option<Tag> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(b) => Tag::Byte(i8::from(*b)),
        Value::String(s) => Tag::String(s.as_str().into()),
        Value::Number(n) => {
            let whole = n.as_i64().or_else(|| {
                let d = n.as_f64()?;
                (d.fract() == 0.0 && d >= i64::MIN as f64 && d < i64::MAX as f64)
                    .then_some(d as i64)
            });
            match whole {
                Some(l) if i8::try_from(l).is_ok() => Tag::Byte(l as i8),
                Some(l) if i16::try_from(l).is_ok() => Tag::Short(l as i16),
                Some(l) if i32::try_from(l).is_ok() => Tag::Int(l as i32),
                Some(l) => Tag::Long(l),
                None => {
                    let d = n.as_f64()?;
                    if f64::from(d as f32) == d {
                        Tag::Float((d as f32).to_bits())
                    } else {
                        Tag::Double(d.to_bits())
                    }
                }
            }
        }
        Value::Array(items) => Tag::List(items.iter().map(json_tag).collect::<Option<_>>()?),
        Value::Object(map) => Tag::Compound(
            map.iter()
                .map(|(k, v)| Some((k.as_str().into(), json_tag(v)?)))
                .collect::<Option<_>>()?,
        ),
    })
}

/// One element of an `NbtPathArgument.NbtPath`: a compound key, a list
/// index (negative counts from the end), the all-elements selector (`[]`),
/// or a compound filter over list elements (an element matches when it
/// matches any of the patterns).
enum PathSeg {
    Key(String),
    Index(i32),
    AllElements,
    Filter(Vec<Tag>),
}
/// `NbtPathArgument`'s path syntax, as far as copy operations read and
/// write it: dotted keys (`"quoted"` keys included), `[index]`, `[]` and
/// `[{compound}]` filters. An unparseable path reads as the root itself.
fn parse_nbt_path(path: &str) -> Vec<PathSeg> {
    let chars: Vec<char> = path.chars().collect();
    let mut segs = Vec::new();
    let mut i = 0;
    let mut key = String::new();
    let flush = |key: &mut String, segs: &mut Vec<PathSeg>| {
        if !key.is_empty() {
            segs.push(PathSeg::Key(std::mem::take(key)));
        }
    };
    while i < chars.len() {
        match chars[i] {
            '.' => {
                flush(&mut key, &mut segs);
                i += 1;
            }
            '[' => {
                flush(&mut key, &mut segs);
                // Find the matching ']', minding nested brackets and quotes.
                let mut depth = 0;
                let mut j = i;
                let mut quoted = false;
                while j < chars.len() {
                    match chars[j] {
                        '"' | '\'' => quoted = !quoted,
                        _ if !quoted && chars[j] == '[' => depth += 1,
                        _ if !quoted && chars[j] == ']' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                let inner: String = chars[i + 1..j.min(chars.len())].iter().collect();
                let inner = inner.trim();
                if inner.is_empty() {
                    segs.push(PathSeg::AllElements);
                } else if let Ok(index) = inner.parse::<i32>() {
                    segs.push(PathSeg::Index(index));
                } else if inner.starts_with('{') {
                    // One or more `{...}` patterns, comma separated at depth 0.
                    let mut patterns = Vec::new();
                    let mut depth = 0;
                    let mut start = 0;
                    let bytes: Vec<char> = inner.chars().collect();
                    let mut k = 0;
                    let mut quoted = false;
                    while k <= bytes.len() {
                        if k == bytes.len() || (bytes[k] == ',' && depth == 0 && !quoted) {
                            let part: String = bytes[start..k].iter().collect();
                            if let Ok((tag, _)) = horizon_core::nbt::parse_snbt(part.trim()) {
                                patterns.push(tag);
                            }
                            start = k + 1;
                        } else {
                            match bytes[k] {
                                '"' | '\'' => quoted = !quoted,
                                '{' | '[' if !quoted => depth += 1,
                                '}' | ']' if !quoted => depth -= 1,
                                _ => {}
                            }
                        }
                        k += 1;
                    }
                    if !patterns.is_empty() {
                        segs.push(PathSeg::Filter(patterns));
                    }
                }
                i = j + 1;
            }
            '"' | '\'' => {
                let quote = chars[i];
                i += 1;
                while i < chars.len() && chars[i] != quote {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        i += 1;
                    }
                    key.push(chars[i]);
                    i += 1;
                }
                i += 1;
            }
            c => {
                key.push(c);
                i += 1;
            }
        }
    }
    flush(&mut key, &mut segs);
    segs
}
/// `NbtPath.get`: every tag the path selects under `root`.
fn nbt_path_get(root: &Tag, segs: &[PathSeg]) -> Vec<Tag> {
    match segs.first() {
        None => vec![root.clone()],
        Some(PathSeg::Key(key)) => match root.get(key) {
            Some(child) => nbt_path_get(child, &segs[1..]),
            None => Vec::new(),
        },
        Some(PathSeg::Index(index)) => match root {
            Tag::List(values) => {
                let at = if *index < 0 {
                    values.len() as i32 + index
                } else {
                    *index
                };
                match values.get(at.max(0) as usize).filter(|_| at >= 0) {
                    Some(child) => nbt_path_get(child, &segs[1..]),
                    None => Vec::new(),
                }
            }
            _ => Vec::new(),
        },
        Some(PathSeg::AllElements) => match root {
            Tag::List(values) => values
                .iter()
                .flat_map(|e| nbt_path_get(e, &segs[1..]))
                .collect(),
            _ => Vec::new(),
        },
        Some(PathSeg::Filter(patterns)) => match root {
            Tag::List(values) => values
                .iter()
                .filter(|e| {
                    patterns
                        .iter()
                        .any(|p| horizon_core::nbt::compare_nbt(p, Some(e)))
                })
                .flat_map(|e| nbt_path_get(e, &segs[1..]))
                .collect(),
            _ => Vec::new(),
        },
    }
}
/// `NbtPath.getOrCreate`/`set` walking: intermediate compounds and lists
/// are created as the segments demand, a filter with no match gains an
/// empty compound element, and `leaf` runs at every selected location.
/// Returns whether the leaf applied or APPEND created a list parent. An existing
/// value of the wrong type is never coerced here (a freshly created
/// `End` placeholder may become the compound or list the next segment
/// needs); a segment that cannot be reached makes the walk fail without
/// having committed the leaf, and the caller restores its snapshot.
fn nbt_path_edit(
    node: &mut Tag,
    segs: &[PathSeg],
    append: bool,
    leaf: &mut dyn FnMut(&mut Tag) -> bool,
) -> bool {
    match segs.first() {
        None => leaf(node),
        Some(PathSeg::Key(key)) => {
            if matches!(node, Tag::End) {
                *node = Tag::Compound(Default::default());
            }
            let Tag::Compound(map) = node else {
                return false;
            };
            let child = map.entry(key.as_str().into()).or_insert(Tag::End);
            nbt_path_edit(child, &segs[1..], append, leaf)
        }
        Some(PathSeg::Index(index)) => {
            if matches!(node, Tag::End) {
                *node = Tag::List(Vec::new());
                // APPEND calls NbtPath.getOrCreate. The parent list is
                // created even though IndexedElementNode finds no element.
                if append {
                    return true;
                }
            }
            let Tag::List(values) = node else {
                return false;
            };
            let at = if *index < 0 {
                values.len() as i32 + index
            } else {
                *index
            };
            if at < 0 {
                return false;
            }
            let at = at as usize;
            if !append && at == values.len() {
                values.push(Tag::End);
            }
            values
                .get_mut(at)
                .is_some_and(|child| nbt_path_edit(child, &segs[1..], append, leaf))
        }
        Some(PathSeg::AllElements) => {
            if append && matches!(node, Tag::End) {
                *node = Tag::List(Vec::new());
            }
            let Tag::List(values) = node else {
                return false;
            };
            // AllElementsNode.getOrCreateTag supplies one child for an
            // empty list. The next node (or APPEND itself) chooses its type.
            if append && values.is_empty() {
                values.push(Tag::End);
            }
            let mut applied = false;
            for value in values.iter_mut() {
                applied |= nbt_path_edit(value, &segs[1..], append, leaf);
            }
            applied
        }
        Some(PathSeg::Filter(patterns)) => {
            if matches!(node, Tag::End) {
                *node = Tag::List(Vec::new());
            }
            let Tag::List(values) = node else {
                return false;
            };
            let mut matched: Vec<usize> = values
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    patterns
                        .iter()
                        .any(|p| horizon_core::nbt::compare_nbt(p, Some(e)))
                })
                .map(|(i, _)| i)
                .collect();
            if matched.is_empty() {
                values.push(Tag::compound(Vec::<(&str, Tag)>::new()));
                matched.push(values.len() - 1);
            }
            let mut applied = false;
            for at in matched {
                applied |= nbt_path_edit(&mut values[at], &segs[1..], append, leaf);
            }
            applied
        }
    }
}

/// `CompoundTag.merge` on tags: a nested compound on both sides merges key
/// by key, any other value replaces the one the target had.
pub(super) fn tag_merge_into(
    target: &mut horizon_core::nbt::Compound,
    source: &horizon_core::nbt::Compound,
) {
    for (key, value) in source {
        match (target.get_mut(key), value) {
            (Some(Tag::Compound(dst)), Tag::Compound(src)) => tag_merge_into(dst, src),
            _ => {
                target.insert(key.clone(), value.clone());
            }
        }
    }
}

/// `CopyCustomDataFunction`'s operations over a target compound:
/// `source`/`target` NBT paths with `replace` (the last source tag wins),
/// `append` (each match becomes one element of the target list,
/// including a list matched as a whole) or `merge` (each source compound merges
/// into the target compound). Returns whether any operation found a
/// source tag, which is when vanilla writes the component at all.
pub fn apply_copy_ops(target: &mut horizon_core::nbt::Compound, source: &Tag, ops: &Value) -> bool {
    let mut root = Tag::Compound(target.clone());
    let mut touched = false;
    for op in ops.as_array().into_iter().flatten() {
        let found = nbt_path_get(source, &parse_nbt_path(op["source"].as_str().unwrap_or("")));
        if found.is_empty() {
            continue;
        }
        let segs = parse_nbt_path(op["target"].as_str().unwrap_or(""));
        // Roll back a refused edit. APPEND can create a list parent even
        // when an index selects no element in it.
        let before = root.clone();
        let applied = match op["op"].as_str().unwrap_or("") {
            "replace" => {
                let value = found.last().cloned().unwrap_or(Tag::End);
                nbt_path_edit(&mut root, &segs, false, &mut |node| {
                    *node = value.clone();
                    true
                })
            }
            "append" => nbt_path_edit(&mut root, &segs, true, &mut |node| {
                if matches!(node, Tag::End) {
                    *node = Tag::List(Vec::new());
                }
                let Tag::List(values) = node else {
                    return false;
                };
                values.extend_from_slice(&found);
                true
            }),
            "merge" => nbt_path_edit(&mut root, &segs, false, &mut |node| {
                if matches!(node, Tag::End) {
                    *node = Tag::Compound(Default::default());
                }
                let Tag::Compound(dst) = node else {
                    return false;
                };
                for tag in &found {
                    if let Tag::Compound(src) = tag {
                        tag_merge_into(dst, src);
                    }
                }
                true
            }),
            _ => false,
        };
        if applied {
            touched = true;
        } else {
            root = before;
        }
    }
    if touched && let Tag::Compound(map) = root {
        *target = map;
    }
    touched
}
