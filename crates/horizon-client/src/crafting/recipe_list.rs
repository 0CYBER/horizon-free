//! File order determines both grid matches and which duplicate ID wins.
use super::{Cooking, Recipe};
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::sync::OnceLock;

pub struct RecipeList<T> {
    entries: Vec<T>,
    first: OnceLock<HashMap<Box<str>, usize>>,
}

impl<T> From<Vec<T>> for RecipeList<T> {
    fn from(entries: Vec<T>) -> Self {
        Self {
            entries,
            first: OnceLock::new(),
        }
    }
}

impl<T> Deref for RecipeList<T> {
    type Target = Vec<T>;

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl<T> DerefMut for RecipeList<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // Even a same-length edit can rename or reorder recipes.
        self.first.take();
        &mut self.entries
    }
}

impl<'a, T> IntoIterator for &'a RecipeList<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<T> RecipeList<T> {
    fn index(&self, id: fn(&T) -> &str) -> &HashMap<Box<str>, usize> {
        self.first.get_or_init(|| {
            let mut first = HashMap::with_capacity(self.len());
            for (i, entry) in self.iter().enumerate() {
                first.entry(id(entry).into()).or_insert(i);
            }
            first
        })
    }
}

impl RecipeList<(String, Recipe)> {
    pub(super) fn exact(&self, name: &str) -> Option<&Recipe> {
        let i = self.index(|entry| &entry.0).get(name)?;
        Some(&self[*i].1)
    }

    pub(super) fn hinted(&self, name: &str) -> Option<&(String, Recipe)> {
        let index = self.index(|entry| &entry.0);
        // A qualified hint accepts either spelling, whichever occurs first.
        let bare = name.strip_prefix("minecraft:").and_then(|id| index.get(id));
        let i = index.get(name).into_iter().chain(bare).min()?;
        Some(&self[*i])
    }
}

impl RecipeList<Cooking> {
    pub(crate) fn exact(&self, name: &str) -> Option<&Cooking> {
        let i = self.index(|recipe| &recipe.id).get(name)?;
        Some(&self[*i])
    }
}
