use super::{Enchantment, LootData};
use crate::enchantment_answers::{EnchantmentAnswerTable, qualify_holder_set};

impl LootData {
    /// Qualify short holder or tag IDs on loaded enchantments so hot-path rolls compare
    /// canonical IDs directly.
    pub(super) fn qualify_enchantments(&mut self) {
        for e in &mut self.enchantments {
            qualify_holder_set(&mut e.supported);
            if let Some(p) = &mut e.primary {
                qualify_holder_set(p);
            }
        }
    }

    /// This snapshot's resolved `ItemPart::supports_enchantment` answers.
    pub fn support_answers(&self) -> &EnchantmentAnswerTable {
        &self.support_answers
    }

    /// This snapshot's resolved `ItemPart::is_primary_item_for` answers.
    pub fn primary_answers(&self) -> &EnchantmentAnswerTable {
        &self.primary_answers
    }

    pub(super) fn supports_enchantment(&self, item: &str, e: &Enchantment) -> bool {
        self.support_answers
            .answer(item, &e.name)
            .unwrap_or_else(|| self.item_in(item, &e.supported))
    }

    pub(super) fn is_primary_enchantment(&self, item: &str, e: &Enchantment, book: bool) -> bool {
        self.primary_answers
            .answer(item, &e.name)
            .unwrap_or_else(|| {
                book || (self.supports_enchantment(item, e)
                    && e.primary.as_ref().is_none_or(|p| self.item_in(item, p)))
            })
    }

    pub(super) fn compatible_enchantments(&self, a: usize, b: usize) -> bool {
        let (ea, eb) = (&self.enchantments[a], &self.enchantments[b]);
        a != b
            && !self
                .holder_set("enchantment", &ea.exclusive)
                .contains(&eb.name)
            && !self
                .holder_set("enchantment", &eb.exclusive)
                .contains(&ea.name)
    }
}

#[cfg(test)]
#[path = "enchantment_answers_tests.rs"]
mod tests;
