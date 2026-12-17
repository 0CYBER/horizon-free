//! Per-item, per-enchantment boolean answers resolved when mod parts install
//! (`ItemPart::supports_enchantment` and `ItemPart::is_primary_item_for`), held by the
//! enchantment registry and loot snapshots they were resolved for.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

/// Per item id, the resolved answers keyed by enchantment.
pub type EnchantmentAnswers = HashMap<Arc<str>, HashMap<Arc<str>, bool>>;

/// One registry or loot snapshot's resolved answers: written when parts install, read on the
/// hot path with one atomic load when empty.
#[derive(Default)]
pub struct EnchantmentAnswerTable {
    answers: RwLock<EnchantmentAnswers>,
    /// Whether `answers` holds any answer: one atomic check when none does.
    any: AtomicBool,
}

impl Clone for EnchantmentAnswerTable {
    fn clone(&self) -> Self {
        let answers = self.read().clone();
        let any = AtomicBool::new(!answers.is_empty());
        Self {
            answers: RwLock::new(answers),
            any,
        }
    }
}

impl EnchantmentAnswerTable {
    fn read(&self) -> std::sync::RwLockReadGuard<'_, EnchantmentAnswers> {
        self.answers.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replace the stored answers with `answers`. An empty table retires them.
    pub fn install(&self, mut answers: EnchantmentAnswers) {
        answers.retain(|_, by_enchantment| !by_enchantment.is_empty());
        let any = !answers.is_empty();
        let mut stored = self.answers.write().unwrap_or_else(PoisonError::into_inner);
        *stored = answers;
        self.any.store(any, Ordering::Release);
    }

    /// Copy the stored answers for installing onto another snapshot.
    pub fn snapshot(&self) -> EnchantmentAnswers {
        if self.is_empty() {
            return EnchantmentAnswers::new();
        }
        self.read().clone()
    }

    /// Retire every stored answer.
    pub fn clear(&self) {
        self.install(EnchantmentAnswers::new());
    }

    /// Whether any answer is stored.
    pub fn is_empty(&self) -> bool {
        !self.any.load(Ordering::Acquire)
    }

    /// The stored answer for `item` and `enchantment`, if any.
    pub fn answer(&self, item: &str, enchantment: &str) -> Option<bool> {
        if self.is_empty() {
            return None;
        }
        self.read().get(item)?.get(enchantment).copied()
    }
}

/// Qualify short holder or tag IDs (`diamond_sword` -> `minecraft:diamond_sword`,
/// `#enchantable/sword` -> `#minecraft:enchantable/sword`) at load time so hot-path
/// enchantment rolls compare canonical IDs directly.
pub(crate) fn qualify_holder_set(v: &mut serde_json::Value) {
    let qualify = |s: &mut String| {
        if let Some(tag) = s.strip_prefix('#') {
            if !tag.contains(':') || tag.starts_with(':') {
                let path = tag.strip_prefix(':').unwrap_or(tag);
                *s = format!("#minecraft:{path}");
            }
        } else if !s.contains(':') || s.starts_with(':') {
            let path = s.strip_prefix(':').unwrap_or(s);
            *s = format!("minecraft:{path}");
        }
    };
    match v {
        serde_json::Value::String(s) => qualify(s),
        serde_json::Value::Array(a) => {
            for entry in a {
                qualify_holder_set(entry);
            }
        }
        serde_json::Value::Object(map) => {
            if let Some(val) = map.get_mut("value") {
                qualify_holder_set(val);
            }
            if let Some(vals) = map.get_mut("values") {
                qualify_holder_set(vals);
            }
        }
        _ => {}
    }
}
