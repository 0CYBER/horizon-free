//! `ItemPredicateArgument` evaluation: exact component tests (`=`), all 15
//! vanilla 26.3 `DataComponentPredicates` (`~`), component existence (`comp`
//! and `comp~{}`), `count` pseudo-component/predicate, and nested
//! `ItemPredicate` matching (`container~`, `bundle_contents~`).

mod exact;
mod text;

use exact::exact_component_equals;
use horizon_client::{
    command::{args::ItemInput, snbt::parse_fully},
    item_data::{components_tag, effective_components},
    items::{ItemStack, Items},
};
use horizon_client_core::registries::Registries;
use horizon_core::nbt::{Compound, JavaString, Tag};
use horizon_items::item_nbt::item_from_nbt;
use horizon_world::item_predicate::{
    ItemLookup, canonical_id, eval_sub_predicate, matches_int_bounds,
};
use std::cell::OnceCell;
use text::text_component_equal;

/// Split at a separator outside brackets, braces and quotes.
pub fn split_top_level(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut quote, mut escaped, mut start) = (0i32, None::<char>, false, 0);
    for (i, ch) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(&s[start..i]);
                start = i + ch.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// Borrowed item catalog, command registries, and tag resolver for evaluating
/// item predicates.
pub struct PredicateEnv<'a> {
    pub(super) items: &'a Items,
    pub(super) registries: &'a Registries,
    tag_lookup: &'a dyn Fn(&str, &str) -> Vec<String>,
}

impl<'a> PredicateEnv<'a> {
    pub fn new(
        items: &'a Items,
        registries: &'a Registries,
        tag_lookup: &'a dyn Fn(&str, &str) -> Vec<String>,
    ) -> Self {
        Self {
            items,
            registries,
            tag_lookup,
        }
    }

    fn item_matches(&self, predicate: &ItemInput, item: &str) -> bool {
        if predicate.any {
            return true;
        }
        if predicate.tag {
            let tag = predicate.id.trim_start_matches("minecraft:");
            return self
                .items
                .item_tags
                .get(tag)
                .or_else(|| self.items.item_tags.get(&predicate.id))
                .is_some_and(|s| {
                    s.contains(item) || s.contains(item.trim_start_matches("minecraft:"))
                });
        }
        predicate.id == item
    }
}

/// A missing field is valid. A present field must decode.
pub(super) fn optional_field<T>(
    c: &Compound,
    key: &str,
    decode: impl FnOnce(&Tag) -> Option<T>,
) -> Option<Option<T>> {
    match c.get(&JavaString::from(key)) {
        Some(v) => decode(v).map(Some),
        None => Some(None),
    }
}

/// Java `Number.floatValue` conversion used by `Codec.FLOAT` via `NbtOps`.
pub(super) fn float_of(tag: &Tag) -> Option<f32> {
    Some(match tag {
        Tag::Byte(v) => f32::from(*v),
        Tag::Short(v) => f32::from(*v),
        Tag::Int(v) => *v as f32,
        Tag::Long(v) => *v as f32,
        Tag::Float(bits) => f32::from_bits(*bits),
        Tag::Double(bits) => f64::from_bits(*bits) as f32,
        _ => return None,
    })
}

pub(super) fn f32_bits_key(v: f32) -> u32 {
    if v.is_nan() { 0x7fc0_0000 } else { v.to_bits() }
}

pub(super) fn f64_bits_key(v: f64) -> u64 {
    if v.is_nan() {
        0x7ff8_0000_0000_0000
    } else {
        v.to_bits()
    }
}

fn parse_snbt_arg(raw: &str) -> Option<Tag> {
    parse_fully(raw)
        .ok()
        .or_else(|| horizon_core::nbt::parse_snbt(raw).ok().map(|(t, _)| t))
}

/// A stack with its effective components, read when a test first asks for one.
pub struct ViewedStack {
    stack: ItemStack,
    components: OnceCell<Compound>,
}

impl PredicateEnv<'_> {
    fn view(&self, stack: ItemStack) -> ViewedStack {
        ViewedStack {
            stack,
            components: OnceCell::new(),
        }
    }
}

impl ItemLookup for PredicateEnv<'_> {
    type Stack = ViewedStack;
    fn item<'a>(&self, viewed: &'a ViewedStack) -> &'a str {
        &viewed.stack.item
    }
    fn count(&self, viewed: &ViewedStack) -> i64 {
        i64::from(viewed.stack.count)
    }
    fn component(&self, viewed: &ViewedStack, id: &str) -> Option<Tag> {
        let stack = &viewed.stack;
        let components = viewed.components.get_or_init(|| {
            effective_components(stack, self.items.component_defaults.get(&*stack.item))
        });
        effective_value(self, stack, components, id)
    }
    fn has_component(&self, viewed: &ViewedStack, id: &str) -> bool {
        component_present_in(self, &viewed.stack, id)
    }
    fn stack(&self, template: &Tag) -> Option<ViewedStack> {
        item_from_nbt(template).map(|stack| self.view(stack))
    }
    fn in_tag(&self, registry: &str, tag: &str, candidate: &str) -> bool {
        let cand_short = candidate.strip_prefix("minecraft:").unwrap_or(candidate);
        if registry == "item" {
            let short_tag = tag.strip_prefix("minecraft:").unwrap_or(tag);
            let full_tag = canonical_id(tag);
            if self
                .items
                .item_tags
                .get(short_tag)
                .or_else(|| self.items.item_tags.get(&full_tag))
                .is_some_and(|set| set.contains(candidate) || set.contains(cand_short))
            {
                return true;
            }
        }
        (self.tag_lookup)(registry, tag)
            .iter()
            .any(|entry| canonical_id(entry) == candidate)
    }
    fn snbt(&self, text: &str) -> Option<Tag> {
        parse_fully(text).ok()
    }
    fn component_equals(&self, id: &str, have: &Tag, want: &Tag, depth: usize) -> bool {
        exact_component_equals(self, id, have, want, depth)
    }
    fn text_equals(&self, a: &Tag, b: &Tag) -> bool {
        text_component_equal(a, b)
    }
}

/// One inventory scan or items condition. Only syntax is reusable. The tag
/// resolver, effective components and match result belong to the current stack.
pub struct StackPredicate<'a> {
    input: &'a ItemInput,
    groups: OnceCell<Vec<Vec<Alternative<'a>>>>,
}

struct Alternative<'a> {
    raw: &'a str,
    test: OnceCell<Option<ComponentTest>>,
}

enum Check {
    Present,
    Equal(Tag),
    Predicate(Tag),
    Unbounded,
}

struct ComponentTest {
    negated: bool,
    id: String,
    check: Check,
}

impl ComponentTest {
    fn parse(term: &str) -> Option<Self> {
        let term = term.trim();
        let (negated, term) = match term.strip_prefix('!') {
            Some(t) => (true, t.trim()),
            None => (false, term),
        };
        let split = term.find(['=', '~']).unwrap_or(term.len());
        let id = canonical_id(term[..split].trim());
        let check = match term[split..].chars().next() {
            Some('=') => Check::Equal(parse_snbt_arg(term[split + 1..].trim())?),
            Some('~') => {
                let raw = term[split + 1..].trim();
                // A bare ~ imposes no bound.
                if raw.is_empty() {
                    Check::Unbounded
                } else {
                    Check::Predicate(parse_snbt_arg(raw)?)
                }
            }
            _ => Check::Present,
        };
        Some(Self { negated, id, check })
    }

    fn matches(&self, env: &PredicateEnv<'_>, viewed: &ViewedStack) -> bool {
        let stack = &viewed.stack;
        let id = self.id.as_str();
        let result = match &self.check {
            Check::Equal(want) if id == "minecraft:count" => {
                matches_int_bounds(stack.count.into(), want)
            }
            Check::Equal(want) => env
                .component(viewed, id)
                .is_some_and(|have| exact_component_equals(env, id, &have, want, 0)),
            Check::Predicate(pred) => eval_sub_predicate(env, viewed, id, pred, 0),
            Check::Unbounded => true,
            // ItemPredicateArgument.PSEUDO_COMPONENTS: count is always present.
            Check::Present => id == "minecraft:count" || component_present_in(env, stack, id),
        };
        result != self.negated
    }
}

impl<'a> StackPredicate<'a> {
    pub fn new(input: &'a ItemInput) -> Self {
        Self {
            input,
            groups: OnceCell::new(),
        }
    }

    pub fn matches_in(&self, env: &PredicateEnv<'_>, stack: &ItemStack) -> bool {
        if !env.item_matches(self.input, &stack.item) {
            return false;
        }
        let Some(tests) = self.input.components.as_deref() else {
            return true;
        };
        let groups = self.groups.get_or_init(|| {
            let inner = tests
                .trim()
                .strip_prefix('[')
                .and_then(|t| t.strip_suffix(']'))
                .unwrap_or("");
            split_top_level(inner, ',')
                .into_iter()
                .filter(|t| !t.trim().is_empty())
                .map(|term| {
                    split_top_level(term, '|')
                        .into_iter()
                        .map(|raw| Alternative {
                            raw,
                            test: OnceCell::new(),
                        })
                        .collect()
                })
                .collect()
        });
        let viewed = env.view(stack.clone());
        groups.iter().all(|group| {
            group.iter().any(|alt| {
                // Preserve short-circuiting. A failed parse never matches, even negated.
                alt.test
                    .get_or_init(|| ComponentTest::parse(alt.raw))
                    .as_ref()
                    .is_some_and(|test| test.matches(env, &viewed))
            })
        })
    }
}

pub fn stack_matches_in(env: &PredicateEnv<'_>, predicate: &ItemInput, stack: &ItemStack) -> bool {
    StackPredicate::new(predicate).matches_in(env, stack)
}

pub fn component_present_in(env: &PredicateEnv<'_>, stack: &ItemStack, id: &str) -> bool {
    if let Some(patch) = components_tag(stack.damage, stack.data()) {
        if patch.get(&format!("!{id}")).is_some() {
            return false;
        }
        if patch.get(id).is_some() {
            return true;
        }
    }
    if env
        .items
        .component_defaults
        .get(&*stack.item)
        .is_some_and(|proto| proto.contains_key(&JavaString::from(id)))
    {
        return true;
    }
    env.items
        .get(&stack.item)
        .is_some_and(|item| item.components.iter().any(|key| key == id))
}

fn effective_value(
    env: &PredicateEnv<'_>,
    stack: &ItemStack,
    components: &Compound,
    id: &str,
) -> Option<Tag> {
    if let Some(v) = components.get(&JavaString::from(id)) {
        return Some(v.clone());
    }
    // Minimal test harnesses without `component_defaults` may still know
    // `minecraft:damage` via `item.components`.
    if id == "minecraft:damage" && component_present_in(env, stack, id) {
        return Some(Tag::Int(stack.damage as i32));
    }
    if id == "minecraft:max_damage" && component_present_in(env, stack, id) {
        return env
            .items
            .get(&stack.item)
            .map(|item| Tag::Int(item.max_damage as i32));
    }
    None
}

#[cfg(test)]
mod tests;
