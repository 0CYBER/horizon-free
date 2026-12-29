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
    fn field_read(&mut self, _name: &JavaString, _child: Self) {}
    fn element_read(&mut self, _index: usize, _child: Self) {}
    fn unwrap_list_element(&mut self) {}
}
impl ReadOrder for () {}

#[derive(Clone, Default)]
pub struct SavedOrder(Option<Arc<Node>>);
static EMPTY_ORDER: SavedOrder = SavedOrder(None);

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

    /// Replay the same structural edit over a region's own field changes.
    /// The value delta has already applied additions and removals. Keep any
    /// concurrent fields and child tables not touched by this edit.
    fn rebase(&self, value: &Tag, before: &Self, after: &Self) -> Self {
        if before.same_history(after) {
            return self.clone();
        }
        if let Tag::List(items) = value {
            let mut result = Self::default();
            for (i, item) in items.iter().enumerate() {
                result.element_read(i, self.item(i).rebase(item, before.item(i), after.item(i)));
            }
            return result;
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
            let merged = self
                .child(key)
                .rebase(child, before.child(key), after.child(key));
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
    pub fn apply_order_change(&mut self, before: &SavedOrder, after: &SavedOrder) {
        self.order = self.order.rebase(&self.value, before, after);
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
