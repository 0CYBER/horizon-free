//! The `DataComponentPredicate`s of an item predicate, tested on an
//! [`ItemView`] by the evaluator the commands and loot tables use.
use super::{ItemView, World, full, same_component};
use horizon_core::nbt::Tag;
use horizon_world::item_predicate::{ItemLookup, eval_json_sub_predicate};
use serde_json::Value;

/// `DataComponentPredicate.matches` of the predicate `id`.
pub(super) fn matches(id: &str, predicate: &Value, it: &ItemView, w: &dyn World) -> bool {
    let typed = crate::item_data::component_json_to_tag(id, predicate);
    let plain = crate::scoreboard::json_to_tag(predicate);
    eval_json_sub_predicate(&Views(w), it, id, &typed, &plain)
}

struct Views<'a>(&'a dyn World);
impl ItemLookup for Views<'_> {
    type Stack = ItemView;
    fn item<'a>(&self, it: &'a ItemView) -> &'a str {
        &it.id
    }
    fn count(&self, it: &ItemView) -> i64 {
        i64::from(it.count)
    }
    fn component(&self, it: &ItemView, id: &str) -> Option<Tag> {
        let own = it.component(id).cloned();
        // A view without its components still knows its damage.
        own.or_else(|| {
            (id == "minecraft:damage" && it.damage > 0).then_some(Tag::Int(it.damage as i32))
        })
    }
    fn stack(&self, template: &Tag) -> Option<ItemView> {
        let stack = horizon_items::item_nbt::item_from_nbt(template)?;
        let prototype = self.0.item_prototype(&stack.item);
        Some(ItemView::of(&stack, prototype))
    }
    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
        self.0.in_tag(registry, &full(tag), id)
    }
    fn snbt(&self, text: &str) -> Option<Tag> {
        crate::command::snbt::parse_fully(text).ok()
    }
    fn component_equals(&self, id: &str, have: &Tag, want: &Tag, _depth: usize) -> bool {
        same_component(id, want, have)
    }
    fn text_equals(&self, a: &Tag, b: &Tag) -> bool {
        horizon_world::loot::same_text(a, b)
    }
}
