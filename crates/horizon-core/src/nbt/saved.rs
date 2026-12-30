//! A saved compound has two views. The public Tag is still a value, including
//! order-independent equality. The storage owner also keeps Java tables for
//! the fields whose order is observable. A snapshot shares only immutable
//! tables. A vanilla copy reinserts entries into fresh tables at every depth.
use super::{Compound, Error, JavaString, Limits, Tag, WriteOrder, clone_tag};
use crate::{
    java_hash_map::{JavaHashMap, JavaKey},
    random::java_string_hash,
};
use std::{cmp::Ordering, fmt, sync::Arc};

impl JavaKey for JavaString {
    fn java_hash(&self) -> i32 {
        java_string_hash(self.0.iter().copied())
    }
    fn comparable_compare(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
    fn tie_break(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }
}

/// The ordinary readers use the zero-sized implementation. Recording readers
/// see duplicate keys before the value map overwrites them.
pub(super) trait ReadOrder: Default {
    fn child_order(&self, _name: Option<&JavaString>) -> Self {
        Self::default()
    }
    fn field_read(&mut self, _name: &JavaString, _child: Self) {}
    fn element_read(&mut self, _index: usize, _child: Self) {}
    fn unwrap_list_element(&mut self) {}
}
impl ReadOrder for () {}

/// Keep only the ancestors of matching fields and the entire order below
/// each match. Unrelated compounds don't need a second map.
#[derive(Default)]
struct MatchedOrder<'a> {
    field: &'a [u16],
    recording: bool,
    order: SavedOrder,
}

impl ReadOrder for MatchedOrder<'_> {
    fn child_order(&self, name: Option<&JavaString>) -> Self {
        Self {
            field: self.field,
            recording: self.recording || name.is_some_and(|key| key.0 == self.field),
            order: SavedOrder::default(),
        }
    }
    fn field_read(&mut self, name: &JavaString, child: Self) {
        if self.recording || child.order.0.is_some() {
            self.order.field_read(name, child.order);
        } else if self.order.0.is_some() {
            // A later duplicate can replace a subtree with a scalar.
            self.order.fields_mut().remove(name);
        }
    }
    fn element_read(&mut self, index: usize, child: Self) {
        self.order.element_read(index, child.order);
    }
    fn unwrap_list_element(&mut self) {
        self.order.unwrap_list_element();
    }
}

/// Read a named record and retain Java traversal below occurrences of
/// `field`. The enclosing order is sparse and used only to find a payload.
pub fn read_named_with_field_order(
    bytes: &[u8],
    limits: Limits,
    field: &[u16],
) -> Result<(super::NamedTag, SavedOrder, usize), Error> {
    let mut matched = MatchedOrder {
        field,
        ..Default::default()
    };
    let (root, used) = super::read_named_recorded(bytes, limits, &mut matched)?;
    Ok((root, matched.order, used))
}

#[derive(Clone, Default)]
pub struct SavedOrder(Option<Arc<Node>>);
static EMPTY_ORDER: SavedOrder = SavedOrder(None);

/// An order delta sent independently of the value delta. The sparse value
/// tree records only changed lists and explicit empty-compound replacements.
#[derive(Clone, Debug)]
pub struct SavedOrderChange {
    before: SavedOrder,
    after: SavedOrder,
    targets: Option<Arc<Tag>>,
}

impl fmt::Debug for SavedOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.as_deref() {
            Some(Node::Fields(fields)) => f.debug_map().entries(fields.entries()).finish(),
            Some(Node::Items(items)) => f.debug_list().entries(items).finish(),
            None => f.write_str("[]"),
        }
    }
}

enum Node {
    Fields(JavaHashMap<JavaString, SavedOrder>),
    Items(Vec<SavedOrder>),
}

impl Clone for Node {
    fn clone(&self) -> Self {
        match self {
            Self::Fields(fields) => Self::Fields(fields.snapshot()),
            Self::Items(items) => Self::Items(items.clone()),
        }
    }
}

impl ReadOrder for SavedOrder {
    fn field_read(&mut self, name: &JavaString, child: Self) {
        self.fields_mut().put(name.clone(), child);
    }
    fn element_read(&mut self, index: usize, child: Self) {
        if child.0.is_none() {
            return;
        }
        let node = self
            .0
            .get_or_insert_with(|| Arc::new(Node::Items(Vec::new())));
        let Node::Items(items) = Arc::make_mut(node) else {
            unreachable!()
        };
        items.resize(index, Self::default());
        items.push(child);
    }
    fn unwrap_list_element(&mut self) {
        *self = self.child(&JavaString::default()).clone();
    }
}

impl SavedOrder {
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
    /// Keep a detached subtree from the matching position of its value tree.
    pub fn capture(&self, value: &Tag) -> SavedTag {
        self.capture_owned(clone_tag(value))
    }

    /// Attach an already owned subtree without cloning it a second time.
    pub fn capture_owned(&self, value: Tag) -> SavedTag {
        SavedTag {
            value,
            order: self.clone(),
        }
    }

    fn fields_mut(&mut self) -> &mut JavaHashMap<JavaString, Self> {
        let node = self
            .0
            .get_or_insert_with(|| Arc::new(Node::Fields(JavaHashMap::default())));
        let Node::Fields(fields) = Arc::make_mut(node) else {
            unreachable!()
        };
        fields
    }

    pub fn child(&self, key: &JavaString) -> &Self {
        if let Some(Node::Fields(fields)) = self.0.as_deref()
            && let Some(order) = fields.get(key)
        {
            return order;
        }
        &EMPTY_ORDER
    }

    pub fn item(&self, index: usize) -> &Self {
        if let Some(Node::Items(items)) = self.0.as_deref()
            && let Some(order) = items.get(index)
        {
            return order;
        }
        &EMPTY_ORDER
    }

    pub fn at(&self, path: &[SavedStep]) -> &Self {
        path.iter().fold(self, |order, step| match step {
            SavedStep::Field(key) => order.child(key),
            SavedStep::Index(index) => order.item(*index),
        })
    }

    fn replace(&mut self, path: &[SavedStep], source: Self) {
        let Some((head, tail)) = path.split_first() else {
            *self = source;
            return;
        };
        match head {
            SavedStep::Field(key) => {
                let mut child = self.child(key).clone();
                child.replace(tail, source);
                self.field_read(key, child);
            }
            SavedStep::Index(index) => {
                let mut child = self.item(*index).clone();
                child.replace(tail, source);
                let node = self
                    .0
                    .get_or_insert_with(|| Arc::new(Node::Items(Vec::new())));
                let Node::Items(items) = Arc::make_mut(node) else {
                    unreachable!()
                };
                if *index >= items.len() {
                    items.resize(*index + 1, Self::default());
                }
                items[*index] = child;
            }
        }
    }

    fn from_value(value: &Tag) -> Self {
        let mut order = Self::default();
        match value {
            Tag::Compound(fields) => {
                for (key, value) in fields {
                    order.field_read(key, Self::from_value(value));
                }
            }
            Tag::List(items) => {
                for (i, item) in items.iter().enumerate() {
                    order.element_read(i, Self::from_value(item));
                }
            }
            _ => {}
        }
        order
    }

    /// CompoundTag.copy on a freshly constructed record. Reinsert fields in
    /// the order the source would write them, including inside list elements.
    /// Only the history changes, so the caller can keep the original values.
    pub fn copied_from(value: &Tag, source: &dyn WriteOrder) -> Self {
        let child = |value: &Tag, order: Option<&dyn WriteOrder>| match order {
            Some(order) => Self::copied_from(value, order),
            None => Self::from_value(value),
        };
        let mut copy = Self::default();
        match value {
            Tag::Compound(fields) => {
                for (key, value) in source.entries(fields) {
                    copy.field_read(key, child(value, source.field(key)));
                }
            }
            Tag::List(items) => {
                for (i, value) in items.iter().enumerate() {
                    copy.element_read(i, child(value, source.element(i)));
                }
            }
            _ => {}
        }
        copy
    }

    /// CompoundTag.copy and ListTag.copy. The values themselves do not change.
    fn copied(&self) -> Self {
        let mut copy = Self::default();
        match self.0.as_deref() {
            Some(Node::Fields(fields)) => {
                for (key, child) in fields.entries() {
                    copy.field_read(key, child.copied());
                }
            }
            Some(Node::Items(items)) => {
                for (i, child) in items.iter().enumerate() {
                    copy.element_read(i, child.copied());
                }
            }
            None => {}
        }
        copy
    }

    /// Keep a pre-existing table across edits made through a plain Tag.
    /// No history is inferred for new fields beyond their supplied order.
    fn edited(&self, old: &Tag, new: &Tag) -> Self {
        match (old, new) {
            (Tag::Compound(old), Tag::Compound(new)) => {
                let mut next = self.clone();
                for key in old.keys().filter(|k| !new.contains_key(*k)) {
                    next.fields_mut().remove(key);
                }
                for (key, value) in new {
                    let child = match old.get(key) {
                        Some(previous) if previous == value => continue,
                        Some(previous) => self.child(key).edited(previous, value),
                        None => Self::from_value(value),
                    };
                    next.field_read(key, child);
                }
                next
            }
            (Tag::List(old), Tag::List(new)) => {
                // Inserting/removing a run shifts an unchanged suffix. Keep
                // those children with their values, not the old indices.
                let suffix = old
                    .iter()
                    .rev()
                    .zip(new.iter().rev())
                    .take_while(|(a, b)| a == b)
                    .count();
                let mut next = Self::default();
                for (i, value) in new.iter().enumerate() {
                    let child = if i >= new.len() - suffix {
                        self.item(old.len() - (new.len() - i)).clone()
                    } else if let Some(before) = old.get(i).filter(|_| i < old.len() - suffix) {
                        self.item(i).edited(before, value)
                    } else {
                        Self::from_value(value)
                    };
                    next.element_read(i, child);
                }
                next
            }
            _ => Self::from_value(new),
        }
    }

    /// Compound fields have stable names. Lists need the values the sender
    /// actually edited, and a fresh empty map needs an explicit reset marker.
    fn change_targets(&self, before: &Self, value: &Tag) -> Option<Tag> {
        if self.same_history(before) {
            return None;
        }
        match value {
            Tag::List(_) => Some(clone_tag(value)),
            Tag::Compound(fields) if fields.is_empty() => Some(Tag::Compound(Compound::new())),
            Tag::Compound(fields) => {
                let targets: Compound = fields
                    .iter()
                    .filter_map(|(key, value)| {
                        self.child(key)
                            .change_targets(before.child(key), value)
                            .map(|child| (key.clone(), child))
                    })
                    .collect();
                (!targets.is_empty()).then_some(Tag::Compound(targets))
            }
            _ => None,
        }
    }

    /// Replay the same structural edit over a region's own field changes.
    /// The value delta has already applied additions and removals. Keep any
    /// concurrent fields and child tables not touched by this edit.
    fn rebase(&self, value: &Tag, before: &Self, after: &Self, target: Option<&Tag>) -> Self {
        if before.same_history(after) {
            return self.clone();
        }
        if let Tag::List(items) = value {
            let Some(Tag::List(expected)) = target else {
                return self.clone();
            };
            // Only reuse positions when the lists still agree. After a
            // concurrent splice, follow unique surviving values. With
            // ambiguous duplicates keep the current owner's history.
            let shifted = (items != expected).then(|| {
                use std::collections::{HashMap, HashSet};
                let mut positions = HashMap::new();
                for (i, entry) in expected.iter().enumerate() {
                    positions
                        .entry(entry)
                        .and_modify(|p| *p = None)
                        .or_insert(Some(i));
                }
                let mut seen = HashSet::new();
                for entry in items {
                    if !seen.insert(entry) {
                        positions.remove(entry);
                    }
                }
                positions
            });
            let mut result = Self::default();
            for (i, item) in items.iter().enumerate() {
                let source = match &shifted {
                    None => Some(i),
                    Some(positions) => positions.get(item).copied().flatten(),
                };
                let order = match source {
                    Some(j) => {
                        self.item(i)
                            .rebase(item, before.item(j), after.item(j), Some(&expected[j]))
                    }
                    None => self.item(i).clone(),
                };
                result.element_read(i, order);
            }
            return result;
        }
        if after.is_empty()
            && matches!(target, Some(Tag::Compound(fields)) if fields.is_empty())
            && matches!(value, Tag::Compound(fields) if fields.is_empty())
        {
            return Self::default();
        }
        let (Tag::Compound(values), Some(Node::Fields(incoming))) = (value, after.0.as_deref())
        else {
            return self.clone();
        };
        let mut result = if matches!(before.0.as_deref(), Some(Node::Fields(old)) if old.same_layout(incoming))
        {
            self.clone()
        } else {
            let mut next = after.clone();
            for (key, _) in incoming.entries() {
                if !values.contains_key(key) {
                    next.fields_mut().remove(key);
                }
            }
            for (key, _) in self.entries(values) {
                if incoming.get(key).is_none() {
                    next.field_read(key, self.child(key).clone());
                }
            }
            next
        };
        for (key, child) in values {
            let target = match target {
                Some(Tag::Compound(fields)) => fields.get(key),
                _ => None,
            };
            let merged = self
                .child(key)
                .rebase(child, before.child(key), after.child(key), target);
            if !result.child(key).same_history(&merged) {
                result.field_read(key, merged);
            }
        }
        result
    }

    /// Explicit comparison for the storage synchronizer. Ordinary Tag and
    /// SavedTag equality deliberately ignore traversal order.
    pub fn same_history(&self, other: &Self) -> bool {
        let (Some(a), Some(b)) = (&self.0, &other.0) else {
            return self.0.is_none() && other.0.is_none();
        };
        if Arc::ptr_eq(a, b) {
            return true;
        }
        match (&**a, &**b) {
            (Node::Fields(a), Node::Fields(b)) => {
                a.same_layout(b)
                    && a.entries()
                        .zip(b.entries())
                        .all(|((ka, va), (kb, vb))| ka == kb && va.same_history(vb))
            }
            (Node::Items(a), Node::Items(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same_history(b))
            }
            _ => false,
        }
    }
}

impl WriteOrder for SavedOrder {
    fn entries<'a>(&self, values: &'a Compound) -> Vec<(&'a JavaString, &'a Tag)> {
        if let Some(Node::Fields(fields)) = self.0.as_deref()
            && fields.len() == values.len()
        {
            let entries: Vec<_> = fields
                .entries()
                .filter_map(|(key, _)| values.get_key_value(key))
                .collect();
            if entries.len() == values.len() {
                return entries;
            }
        }
        // A caller can use this traversal with a different tag. Never
        // discard values when the supplied key sets disagree.
        values.iter().collect()
    }
    fn field(&self, name: &JavaString) -> Option<&dyn WriteOrder> {
        let order = self.child(name);
        order.0.as_ref()?;
        Some(order)
    }
    fn element(&self, index: usize) -> Option<&dyn WriteOrder> {
        let order = self.item(index);
        order.0.as_ref()?;
        Some(order)
    }
}

/// A resolved position, including the concrete index of a list match.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SavedStep {
    Field(JavaString),
    Index(usize),
}

pub struct SavedTag {
    pub(super) value: Tag,
    pub(super) order: SavedOrder,
}

impl Clone for SavedTag {
    fn clone(&self) -> Self {
        Self {
            value: clone_tag(&self.value),
            order: self.order.clone(),
        }
    }
}
impl PartialEq for SavedTag {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}
impl fmt::Debug for SavedTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.value.fmt(f)
    }
}
impl Default for SavedTag {
    fn default() -> Self {
        Self {
            value: Tag::Compound(Compound::new()),
            order: SavedOrder::default(),
        }
    }
}

impl SavedTag {
    /// A plain tag did not carry insertion history. Start its tables from
    /// the order in which the caller supplied its fields.
    pub fn from_value(value: Tag) -> Self {
        Self {
            order: SavedOrder::from_value(&value),
            value,
        }
    }
    pub fn compound(fields: impl IntoIterator<Item = (impl Into<JavaString>, Self)>) -> Self {
        let mut tag = Self::default();
        for (key, value) in fields {
            tag.put(key.into(), value);
        }
        tag
    }
    /// A fresh list of owned elements. Moving a child into its parent
    /// preserves the child's original tables, unlike ListTag.copy.
    pub fn list(items: impl IntoIterator<Item = Self>) -> Self {
        let mut order = SavedOrder::default();
        let values = items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                order.element_read(index, item.order);
                item.value
            })
            .collect();
        Self {
            value: Tag::List(values),
            order,
        }
    }

    pub fn value(&self) -> &Tag {
        &self.value
    }
    pub fn order(&self) -> &SavedOrder {
        &self.order
    }
    pub fn into_value(self) -> Tag {
        self.value
    }
    pub fn get(&self, name: &JavaString) -> Option<Self> {
        let Tag::Compound(map) = &self.value else {
            return None;
        };
        Some(Self {
            value: clone_tag(map.get(name)?),
            order: self.order.child(name).clone(),
        })
    }
    pub fn value_at(&self, path: &[SavedStep]) -> Option<&Tag> {
        path.iter()
            .try_fold(&self.value, |value, step| match (value, step) {
                (Tag::Compound(fields), SavedStep::Field(name)) => fields.get(name),
                (Tag::List(values), SavedStep::Index(index)) => values.get(*index),
                _ => None,
            })
    }
    pub fn at(&self, path: &[SavedStep]) -> Option<Self> {
        Some(Self {
            value: clone_tag(self.value_at(path)?),
            order: self.order.at(path).clone(),
        })
    }

    /// Reproduce a path evaluator's creation of a missing field or appended
    /// element. Matching by value after the final write is ambiguous when
    /// the new element ends up equal to one of its existing siblings.
    pub fn create_at(&mut self, path: &[SavedStep], value: Self) {
        let Some((last, parent)) = path.split_last() else {
            return;
        };
        let mut node = &mut self.value;
        for step in parent {
            let child = match (node, step) {
                (Tag::Compound(fields), SavedStep::Field(name)) => fields.get_mut(name),
                (Tag::List(items), SavedStep::Index(i)) => items.get_mut(*i),
                _ => None,
            };
            let Some(child) = child else { return };
            node = child;
        }
        match (node, last) {
            (Tag::Compound(fields), SavedStep::Field(key)) if !fields.contains_key(key) => {
                fields.insert(key.clone(), value.value);
            }
            (Tag::List(items), SavedStep::Index(i)) if *i == items.len() => items.push(value.value),
            _ => return,
        }
        self.order.replace(path, value.order);
    }

    /// The regular path evaluator decides which writes succeeded. Attach the
    /// source traversal only to a value that the evaluator actually installed.
    pub fn inherit(&mut self, path: &[SavedStep], source: &Self) {
        if !self.order.at(path).same_history(&source.order)
            && self.value_at(path) == Some(&source.value)
        {
            self.order.replace(path, source.order.clone());
        }
    }

    /// Removing one of several equal list elements cannot be reconstructed
    /// from value equality: the surviving elements can have different maps.
    pub fn after_removal(&self, value: Tag, positions: Vec<Vec<SavedStep>>) -> Self {
        use std::collections::{BTreeMap, BTreeSet};
        let mut lists = BTreeMap::<_, BTreeSet<usize>>::new();
        for mut path in positions {
            if let Some(SavedStep::Index(index)) = path.pop() {
                lists.entry(path).or_default().insert(index);
            }
        }
        let mut result = self.edited(value);
        for (path, removed) in lists {
            let (Some(Tag::List(old)), Some(Tag::List(new))) =
                (self.value_at(&path), result.value_at(&path))
            else {
                continue;
            };
            let keep = old.iter().enumerate().filter(|(i, _)| !removed.contains(i));
            if !keep.clone().map(|(_, value)| value).eq(new) {
                continue;
            }
            let mut order = SavedOrder::default();
            let original = self.order.at(&path);
            for (to, (from, _)) in keep.enumerate() {
                order.element_read(to, original.item(from).clone());
            }
            result.order.replace(&path, order);
        }
        result
    }

    pub fn insert_copies(&mut self, index: usize, sources: &[Self]) {
        let Tag::List(items) = &mut self.value else {
            return;
        };
        if index > items.len() {
            return;
        }
        let old = std::mem::take(&mut self.order);
        for i in 0..index {
            self.order.element_read(i, old.item(i).clone());
        }
        for (i, source) in sources.iter().enumerate() {
            self.order.element_read(index + i, source.order.copied());
        }
        for i in index..items.len() {
            self.order
                .element_read(i + sources.len(), old.item(i).clone());
        }
        items.splice(index..index, sources.iter().map(|s| clone_tag(&s.value)));
    }
    pub fn put(&mut self, name: JavaString, value: Self) {
        if let Tag::Compound(map) = &mut self.value {
            self.order.field_read(&name, value.order);
            map.insert(name, value.value);
        }
    }
    pub fn remove(&mut self, name: &JavaString) -> Option<Self> {
        let Tag::Compound(map) = &mut self.value else {
            return None;
        };
        let value = map.remove(name)?;
        let order = self.order.fields_mut().remove(name).unwrap_or_default();
        Some(Self { value, order })
    }
    pub fn edited(&self, value: Tag) -> Self {
        Self {
            order: self.order.edited(&self.value, &value),
            value,
        }
    }
    pub fn copied(&self) -> Self {
        Self {
            value: clone_tag(&self.value),
            order: self.order.copied(),
        }
    }
    /// RegistryOps reads a CompoundTag through NbtOps once. Encoding
    /// copies the value and converts it back through RegistryOps.
    pub fn through_codec(mut self) -> Self {
        self.order = self.order.copied().copied().copied();
        self
    }
    /// Rebuild the tables inside each value, leaving this table untouched.
    pub fn copy_children(mut self) -> Self {
        if let Tag::Compound(map) = &self.value {
            for key in map.keys() {
                let order = self.order.child(key).copied();
                self.order.field_read(key, order);
            }
        }
        self
    }
    /// Capture the affected list values once. Region replays share the patch.
    pub fn order_change(&self, before: &SavedOrder) -> Option<SavedOrderChange> {
        (!before.same_history(&self.order)).then(|| SavedOrderChange {
            before: before.clone(),
            after: self.order.clone(),
            targets: self.order.change_targets(before, &self.value).map(Arc::new),
        })
    }

    pub fn apply_order_change(&mut self, change: &SavedOrderChange) {
        self.order = self.order.rebase(
            &self.value,
            &change.before,
            &change.after,
            change.targets.as_deref(),
        );
    }
    /// new HashMap<>(source) on the outer table only.
    pub fn shallow_copy(mut self) -> Self {
        if let Some(Node::Fields(fields)) = self.order.0.as_deref() {
            self.order = SavedOrder(Some(Arc::new(Node::Fields(fields.copied()))));
        }
        self
    }
    pub fn merge(&mut self, source: &Self) {
        fn merge(to: &mut Tag, order: &mut SavedOrder, from: &Tag, source: &SavedOrder) {
            let (Tag::Compound(to), Tag::Compound(from)) = (to, from) else {
                return;
            };
            for (key, value) in source.entries(from) {
                let other = source.child(key);
                let child = if let Some(previous @ Tag::Compound(_)) = to.get_mut(key)
                    && matches!(value, Tag::Compound(_))
                {
                    let mut child = order.child(key).clone();
                    merge(previous, &mut child, value, other);
                    child
                } else {
                    to.insert(key.clone(), clone_tag(value));
                    other.copied()
                };
                order.field_read(key, child);
            }
        }
        merge(
            &mut self.value,
            &mut self.order,
            &source.value,
            &source.order,
        );
    }

    /// Append the unnamed file root used by saved data.
    pub fn write(&self, limits: Limits, out: &mut Vec<u8>) -> Result<(), Error> {
        super::write_into(
            Some(&JavaString::default()),
            &self.value,
            limits,
            out,
            Some(&self.order),
        )
    }
}

pub fn read_saved_tag(bytes: &[u8], limits: Limits) -> Result<(SavedTag, usize), Error> {
    let mut order = SavedOrder::default();
    let (root, used) = super::read_named_recorded(bytes, limits, &mut order)?;
    Ok((
        SavedTag {
            value: root.tag,
            order,
        },
        used,
    ))
}

#[cfg(test)]
mod tests;
