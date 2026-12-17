//! The mods' `supportsEnchantment` and `isPrimaryItemFor` answers
//! (`ItemPart::supports_enchantment`, `ItemPart::is_primary_item_for`), held by the
//! enchantment registry snapshot they were resolved for and read by enchantment support and
//! selection ([`Enchantments::can_enchant`](crate::enchant::Enchantments::can_enchant),
//! [`Enchantments::available_results`](crate::enchant::Enchantments::available_results)).
//!
//! Selection runs inside the loot, trade and spawn-gear rolls, which hold the level's random,
//! so it can't ask a part there. The game asks each item's parts once per registered
//! enchantment when parts install and stores explicit support answers and primary overrides on the
//! [`Enchantments`](crate::enchant::Enchantments) and [`LootData`](horizon_world::loot::LootData)
//! snapshots. Each snapshot keeps its own answers; closing the world retires them. Hot paths
//! read them with one atomic check when there are none.
pub use horizon_world::enchantment_answers::{
    EnchantmentAnswerTable, EnchantmentAnswerTable as PrimaryAnswerTable, EnchantmentAnswers,
    EnchantmentAnswers as PrimaryAnswers,
};

pub(crate) fn holder_spec_list(v: &serde_json::Value) -> Vec<String> {
    let raw: Vec<&str> = match v {
        serde_json::Value::String(s) => vec![s.as_str()],
        serde_json::Value::Array(a) => a.iter().filter_map(serde_json::Value::as_str).collect(),
        _ => Vec::new(),
    };
    raw.into_iter()
        .map(|spec| match spec.strip_prefix('#') {
            Some(tag) => format!("#{}", crate::recipe_sources::qualified(tag)),
            None => crate::recipe_sources::qualified(spec),
        })
        .collect()
}

impl crate::enchant::Enchantments {
    /// The `supportsEnchantment` answers resolved for this snapshot when its parts installed
    /// (`ItemPart::supports_enchantment`).
    pub fn support_answers(&self) -> &EnchantmentAnswerTable {
        &self.support_answers
    }
    /// The `isPrimaryItemFor` answers the server resolved for this snapshot when its parts
    /// installed (`ItemPart::is_primary_item_for`).
    pub fn primary_answers(&self) -> &PrimaryAnswerTable {
        &self.primary_answers
    }
    /// Whether `e` can go on `item`: the resolved `ItemPart::supports_enchantment` answer
    /// when a part gave one, otherwise `supported_items`.
    fn supports_item(
        &self,
        items: &crate::items::Items,
        e: &crate::enchant::Enchantment,
        item: &str,
    ) -> bool {
        self.support_answers
            .answer(item, &e.id)
            .unwrap_or_else(|| Self::item_in(items, &e.supported, item))
    }
    /// Stock `Enchantment.isSupportedItem`: `supported_items` membership without part answers.
    pub fn is_supported_item(&self, items: &crate::items::Items, id: &str, item: &str) -> bool {
        self.get(id)
            .is_some_and(|e| Self::item_in(items, &e.supported, item))
    }
    /// `Enchantment.canEnchant` / `IItemExtension.supportsEnchantment`.
    pub fn can_enchant(&self, items: &crate::items::Items, id: &str, item: &str) -> bool {
        self.get(id)
            .is_some_and(|e| self.supports_item(items, e, item))
    }
    /// `Enchantment.isPrimaryItem`: support checked before `primary_items`.
    pub fn is_primary(
        &self,
        items: &crate::items::Items,
        e: &crate::enchant::Enchantment,
        item: &str,
    ) -> bool {
        self.supports_item(items, e, item)
            && e.primary
                .as_ref()
                .is_none_or(|p| Self::item_in(items, p, item))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enchant::tests::{sample, sample_items};
    use std::collections::HashMap;
    use std::sync::Arc;

    fn answers(sharpness: &Arc<str>, item: &str, primary: bool) -> PrimaryAnswers {
        HashMap::from([(item.into(), HashMap::from([(sharpness.clone(), primary)]))])
    }

    #[test]
    fn selection_reads_the_snapshots_own_answers() {
        const PROBE: &str = "test:primary_probe";
        const SWORD: &str = "minecraft:iron_sword";
        let (e, items) = (sample(), sample_items());
        let sharpness: Arc<str> = "minecraft:sharpness".into();
        let at_30 = |e: &crate::enchant::Enchantments, item: &str| {
            e.available_results(&items, 30, item, std::slice::from_ref(&sharpness))
        };
        let level_3 = [(sharpness.clone(), 3)];
        // Vanilla: the probe item isn't primary for sharpness; an iron sword gets level 3,
        // the highest whose window (23 to 43) holds 30.
        assert!(at_30(&e, PROBE).is_empty());
        assert_eq!(at_30(&e, SWORD), level_3);
        e.primary_answers()
            .install(answers(&sharpness, PROBE, true));
        assert_eq!(at_30(&e, PROBE), level_3);
        assert_eq!(at_30(&e, SWORD), level_3);
        // A reload installs the new answers in place of the old.
        e.primary_answers()
            .install(answers(&sharpness, SWORD, false));
        assert!(at_30(&e, SWORD).is_empty());
        assert!(at_30(&e, PROBE).is_empty());
        // Retired: vanilla again.
        e.primary_answers().clear();
        assert_eq!(at_30(&e, SWORD), level_3);
        assert!(e.primary_answers().is_empty());
    }

    #[test]
    fn two_snapshots_keep_their_own_answers() {
        let items = sample_items();
        let (a, b) = (sample(), sample());
        let sharpness: Arc<str> = "minecraft:sharpness".into();
        let at_30 = |e: &crate::enchant::Enchantments| {
            e.available_results(
                &items,
                30,
                "minecraft:iron_sword",
                std::slice::from_ref(&sharpness),
            )
        };
        a.primary_answers()
            .install(answers(&sharpness, "minecraft:iron_sword", false));
        // b never resolved: vanilla. Installing into b leaves a's answer alone.
        assert!(at_30(&a).is_empty());
        assert_eq!(at_30(&b), [(sharpness.clone(), 3)]);
        b.primary_answers().install(PrimaryAnswers::new());
        assert!(at_30(&a).is_empty());
        // A clone carries the answers it was copied with, and is its own table after.
        let copy = a.clone();
        a.primary_answers().clear();
        assert!(at_30(&copy).is_empty());
        assert_eq!(at_30(&a), [(sharpness.clone(), 3)]);
    }

    #[test]
    fn support_answers_govern_can_enchant_and_is_primary_and_books_can_be_refused() {
        const PROBE: &str = "test:support_probe";
        const SWORD: &str = "minecraft:iron_sword";
        const BOOK: &str = "minecraft:book";
        let (e, items) = (sample(), sample_items());
        let sharpness: Arc<str> = "minecraft:sharpness".into();
        let unbreaking: Arc<str> = "minecraft:unbreaking".into();
        let at_30 = |item: &str, ench: &Arc<str>| {
            e.available_results(&items, 30, item, std::slice::from_ref(ench))
        };
        // Baseline: stock support and primary rules.
        assert!(e.can_enchant(&items, &sharpness, SWORD));
        assert!(!e.can_enchant(&items, &sharpness, PROBE));
        assert!(!e.can_enchant(&items, &unbreaking, PROBE));
        assert!(!at_30(BOOK, &sharpness).is_empty());
        // Admit (PROBE, sharpness) & (PROBE, unbreaking), refuse (SWORD, sharpness).
        e.support_answers().install(HashMap::from([
            (
                PROBE.into(),
                HashMap::from([(sharpness.clone(), true), (unbreaking.clone(), true)]),
            ),
            (SWORD.into(), HashMap::from([(sharpness.clone(), false)])),
        ]));
        // can_enchant reads support_answers; is_supported_item keeps stock membership.
        assert!(e.can_enchant(&items, &sharpness, PROBE));
        assert!(!e.is_supported_item(&items, &sharpness, PROBE));
        assert!(!e.can_enchant(&items, &sharpness, SWORD));
        assert!(e.is_supported_item(&items, &sharpness, SWORD));
        // is_primary checks support before primary_items:
        // - SWORD lost support -> no longer primary even though in primary_items.
        assert!(at_30(SWORD, &sharpness).is_empty());
        // - PROBE gained support for unbreaking (no primary_items) -> primary.
        assert!(!at_30(PROBE, &unbreaking).is_empty());
        // - PROBE gained support for sharpness (has primary_items) -> still not primary.
        assert!(at_30(PROBE, &sharpness).is_empty());
        // A plain book defaults to eligible, but primary_answers can refuse it.
        e.primary_answers()
            .install(answers(&sharpness, BOOK, false));
        assert!(at_30(BOOK, &sharpness).is_empty());
        assert!(!at_30(BOOK, &unbreaking).is_empty());
    }
}
