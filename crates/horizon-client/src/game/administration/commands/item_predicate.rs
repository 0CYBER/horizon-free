//! `ItemPredicateArgument` evaluation: exact component tests (`=`), all 15
//! vanilla 26.3 `DataComponentPredicates` (`~`), component existence (`comp`
//! and `comp~{}`), `count` pseudo-component/predicate, and nested
//! `ItemPredicate` matching (`container~`, `bundle_contents~`).

use super::{Game, split_top_level};
use horizon_client::{
    command::{
        args::ItemInput,
        item::{DECODED_COMPONENTS, decoded_component_value},
        snbt::parse_fully,
    },
    item_data::{
        component_bool, components_tag, decode_components, effective_components,
        ingredient_components::component_equal, same_component_value,
    },
    items::{ItemStack, Items},
    nbt_path::compare_nbt,
};
use horizon_client_core::registries::Registries;
use horizon_core::nbt::{Compound, JavaString, Tag};
use horizon_items::{item_nbt::item_from_nbt, properties::swing_animation::SwingAnimation};
use horizon_world::item_predicate::{
    ItemLookup, MAX_NESTING_DEPTH, canonical_id, double_of, eval_sub_predicate, int_of, list_slice,
    tag_str, unsigned_byte_of,
};
use std::cell::OnceCell;

/// Borrowed item catalog, command registries, and tag resolver for evaluating
/// item predicates.
pub(super) struct PredicateEnv<'a> {
    items: &'a Items,
    registries: &'a Registries,
    tag_lookup: &'a dyn Fn(&str, &str) -> Vec<String>,
}

impl<'a> PredicateEnv<'a> {
    fn from_game(game: &'a Game<'_>, tag_lookup: &'a dyn Fn(&str, &str) -> Vec<String>) -> Self {
        Self {
            items: game.items(),
            registries: &game.ui.registries,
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
fn optional_field<T>(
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
fn float_of(tag: &Tag) -> Option<f32> {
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

fn f32_bits_key(v: f32) -> u32 {
    if v.is_nan() { 0x7fc0_0000 } else { v.to_bits() }
}

fn f64_bits_key(v: f64) -> u64 {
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
pub(super) struct ViewedStack {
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

/// Evaluate `ItemPredicateArgument` on a live `ItemStack`.
pub(super) fn stack_matches(game: &Game<'_>, predicate: &ItemInput, stack: &ItemStack) -> bool {
    let lookup = |reg: &str, tag: &str| game.tag_entries(reg, tag);
    let env = PredicateEnv::from_game(game, &lookup);
    stack_matches_in(&env, predicate, stack)
}

pub(super) fn stack_component_present(game: &Game<'_>, stack: &ItemStack, id: &str) -> bool {
    let lookup = |reg: &str, tag: &str| game.tag_entries(reg, tag);
    let env = PredicateEnv::from_game(game, &lookup);
    component_present_in(&env, stack, id)
}

/// One inventory scan or items condition. Only syntax is reusable. The tag
/// resolver, effective components and match result belong to the current stack.
pub(super) struct StackPredicate<'a> {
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
                super::item_count::matches(stack.count, want)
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
    pub(super) fn new(input: &'a ItemInput) -> Self {
        Self {
            input,
            groups: OnceCell::new(),
        }
    }

    pub(super) fn matches(&self, game: &Game<'_>, stack: &ItemStack) -> bool {
        let lookup = |reg: &str, tag: &str| game.tag_entries(reg, tag);
        self.matches_in(&PredicateEnv::from_game(game, &lookup), stack)
    }

    fn matches_in(&self, env: &PredicateEnv<'_>, stack: &ItemStack) -> bool {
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

fn stack_matches_in(env: &PredicateEnv<'_>, predicate: &ItemInput, stack: &ItemStack) -> bool {
    StackPredicate::new(predicate).matches_in(env, stack)
}

fn component_present_in(env: &PredicateEnv<'_>, stack: &ItemStack, id: &str) -> bool {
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

// ---- Exact component equality (`=`, vanilla Objects.equals on decoded values) ----

fn exact_component_equals(
    env: &PredicateEnv<'_>,
    id: &str,
    have: &Tag,
    want: &Tag,
    depth: usize,
) -> bool {
    if depth > MAX_NESTING_DEPTH {
        return false;
    }
    match id {
        // Raw NBT components: `CustomData.equals` compares `CompoundTag.equals`.
        "minecraft:custom_data" | "minecraft:bucket_entity_data" => {
            let norm = |tag: &Tag| match tag {
                Tag::Compound(_) => Some(tag.clone()),
                Tag::String(s) => match parse_fully(&s.to_string_lossy()) {
                    Ok(c @ Tag::Compound(_)) => Some(c),
                    _ => None,
                },
                _ => None,
            };
            matches!((norm(have), norm(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:entity_data" | "minecraft:block_entity_data" => {
            typed_entity_data_equal(have, want)
        }
        "minecraft:enchantments" | "minecraft:stored_enchantments" => {
            let norm = |tag: &Tag| -> Option<std::collections::BTreeMap<String, i32>> {
                let Tag::Compound(c) = tag else {
                    return None;
                };
                c.iter()
                    .map(|(k, v)| Some((canonical_id(&k.to_string_lossy()), int_of(v)? as i32)))
                    .collect()
            };
            matches!((norm(have), norm(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:custom_name" | "minecraft:item_name" => text_component_equal(have, want),
        "minecraft:lore" => {
            let (Some(a), Some(b)) = (list_slice(have), list_slice(want)) else {
                return false;
            };
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| text_component_equal(x, y))
        }
        "minecraft:fireworks" => {
            matches!((norm_fireworks(have), norm_fireworks(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:firework_explosion" => {
            matches!((norm_firework_explosion(have), norm_firework_explosion(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:writable_book_content" => {
            matches!((norm_writable_book(have), norm_writable_book(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:written_book_content" => written_book_equal(have, want),
        "minecraft:attribute_modifiers" => {
            matches!((norm_attribute_modifiers(have), norm_attribute_modifiers(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:death_protection" => death_protection_equal(have, want),
        "minecraft:consumable" => consumable_equal(have, want),
        "minecraft:equippable" => equippable_equal(have, want),
        "minecraft:tool" => tool_equal(have, want),
        "minecraft:potion_contents" => potion_contents_equal(have, want),
        "minecraft:suspicious_stew_effects" => {
            matches!((norm_stew_effects(have), norm_stew_effects(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:banner_patterns" => {
            matches!((norm_banner_patterns(have), norm_banner_patterns(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:pot_decorations" => pot_decorations_equal(env, have, want, depth + 1),
        "minecraft:trim" => trim_equal(have, want),
        "minecraft:break_sound" => sound_event_equal(have, want),
        "minecraft:jukebox_playable" => {
            matches!((tag_str(have), tag_str(want)), (Some(a), Some(b)) if canonical_id(&a) == canonical_id(&b))
        }
        "minecraft:instrument" => instrument_equal(have, want),
        "minecraft:map_color" => {
            matches!((int_of(have), int_of(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:interact_animation" => {
            matches!((SwingAnimation::decode(have), SwingAnimation::decode(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:repairable" => {
            matches!(
                (repairable_items(have), repairable_items(want)),
                (Some(a), Some(b)) if holder_set_equal(a, b)
            )
        }
        "minecraft:use_remainder" => item_template_equal(env, have, want, depth + 1),
        "minecraft:container" => container_equal(env, have, want, depth + 1),
        "minecraft:bundle_contents" | "minecraft:charged_projectiles" => {
            let (Some(a), Some(b)) = (list_slice(have), list_slice(want)) else {
                return false;
            };
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(x, y)| item_template_equal(env, x, y, depth + 1))
        }
        "minecraft:bees" => bees_equal(have, want),
        _ => {
            // Shared decoded component codecs (covers all `DECODED_COMPONENTS`:
            // food, weapon, use_effects, use_cooldown, tooltip_display,
            // lodestone_tracker, container_loot, custom_model_data, damage,
            // max_damage, max_stack_size, repair_cost, dyed_color, etc.).
            if DECODED_COMPONENTS.contains(&id)
                && let (Ok(a), Ok(b)) = (
                    decoded_component_value(id, have, env.registries),
                    decoded_component_value(id, want, env.registries),
                )
            {
                if a == b {
                    return true;
                }
                let mk = |v: Tag| {
                    let mut c = Compound::new();
                    c.insert(JavaString::from(id), v);
                    let (damage, extra) = decode_components(Some(&Tag::Compound(c)));
                    ItemStack {
                        stack_id: horizon_core::provenance::StackId::NONE,
                        item: "minecraft:air".into(),
                        count: 1,
                        damage,
                        extra,
                    }
                };
                return component_equal(id, &mk(a), &mk(b));
            }
            (compare_nbt(want, Some(have)) && compare_nbt(have, Some(want)))
                || same_component_value(id, have, want)
        }
    }
}

fn repairable_items(tag: &Tag) -> Option<&Tag> {
    match tag {
        Tag::Compound(c) => c.get(&"items".into()),
        _ => None,
    }
}

fn parse_text_color(raw: &str) -> Option<u32> {
    if let Some(hex) = raw.strip_prefix('#') {
        let digits = hex.strip_prefix(['+', '-']).unwrap_or(hex);
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let value = i64::from_str_radix(hex, 16).ok()?;
        (0..=0xFF_FFFF).contains(&value).then_some(value as u32)
    } else {
        horizon_client_core::text::named_color(raw)
    }
}

fn parse_shadow_color(tag: &Tag) -> Option<u32> {
    if let Some(packed) = int_of(tag) {
        return i32::try_from(packed).ok().map(|n| n as u32);
    }
    let items = list_slice(tag)?;
    if items.len() != 4 {
        return None;
    }
    let mut rgba = [0u32; 4];
    for (slot, item) in rgba.iter_mut().zip(items) {
        let f = float_of(item)?;
        if !f.is_finite() {
            return None;
        }
        *slot = (f.clamp(0.0, 1.0) * 255.0).floor() as u32;
    }
    Some((rgba[3] << 24) | (rgba[0] << 16) | (rgba[1] << 8) | rgba[2])
}

#[derive(PartialEq, Eq)]
enum NormArg {
    String(String),
    Component(NormComponent),
    Primitive(Tag),
}

#[derive(PartialEq, Eq)]
enum NormContents {
    Plain(String),
    Translatable {
        key: String,
        fallback: Option<String>,
        args: Vec<NormArg>,
    },
    Keybind(String),
    Score {
        name: String,
        objective: String,
    },
    Selector {
        pattern: String,
        separator: Option<Box<NormComponent>>,
    },
    Nbt {
        path: String,
        interpret: bool,
        separator: Option<Box<NormComponent>>,
        source_kind: &'static str,
        source: String,
    },
    Object {
        kind: &'static str,
        primary: Tag,
        secondary: Option<String>,
        hat: bool,
        fallback: Option<Box<NormComponent>>,
    },
}

#[derive(PartialEq, Eq)]
enum NormHover {
    ShowText(Box<NormComponent>),
    Other(Tag),
}

#[derive(Default, PartialEq, Eq)]
struct NormStyle {
    color: Option<u32>,
    shadow_color: Option<u32>,
    bold: Option<bool>,
    italic: Option<bool>,
    underlined: Option<bool>,
    strikethrough: Option<bool>,
    obfuscated: Option<bool>,
    font: Option<String>,
    insertion: Option<String>,
    click_event: Option<Tag>,
    hover_event: Option<NormHover>,
}

#[derive(PartialEq, Eq)]
struct NormComponent {
    contents: NormContents,
    siblings: Vec<NormComponent>,
    style: NormStyle,
}

fn norm_click_event(tag: &Tag) -> Option<Tag> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let action = tag_str(c.get(&"action".into())?)?;
    let mut out = Compound::new();
    out.insert("action".into(), Tag::String(action.as_str().into()));
    match action.as_str() {
        "open_url" => {
            let url = tag_str(c.get(&"url".into())?)?;
            out.insert("url".into(), Tag::String(url.as_str().into()));
        }
        "open_file" => {
            let path = tag_str(c.get(&"path".into())?)?;
            out.insert("path".into(), Tag::String(path.as_str().into()));
        }
        "run_command" | "suggest_command" => {
            let cmd = tag_str(c.get(&"command".into())?)?;
            out.insert("command".into(), Tag::String(cmd.as_str().into()));
        }
        "change_page" => {
            let page = int_of(c.get(&"page".into())?)? as i32;
            out.insert("page".into(), Tag::Int(page));
        }
        "copy_to_clipboard" => {
            let value = tag_str(c.get(&"value".into())?)?;
            out.insert("value".into(), Tag::String(value.as_str().into()));
        }
        "show_dialog" => {
            let dialog = c.get(&"dialog".into())?;
            out.insert("dialog".into(), dialog.clone());
        }
        "custom" => {
            let id = canonical_id(&tag_str(c.get(&"id".into())?)?);
            out.insert("id".into(), Tag::String(id.as_str().into()));
            if let Some(payload) = c.get(&"payload".into()) {
                out.insert("payload".into(), payload.clone());
            }
        }
        _ => return None,
    }
    Some(Tag::Compound(out))
}

fn norm_hover_event(tag: &Tag, depth: usize) -> Option<NormHover> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let action = tag_str(c.get(&"action".into())?)?;
    match action.as_str() {
        "show_text" => {
            let value = norm_text_component(c.get(&"value".into())?, depth + 1)?;
            Some(NormHover::ShowText(Box::new(value)))
        }
        "show_item" | "show_entity" => {
            let mut out = c.clone();
            let id = canonical_id(&tag_str(c.get(&"id".into())?)?);
            out.insert("id".into(), Tag::String(id.as_str().into()));
            Some(NormHover::Other(Tag::Compound(out)))
        }
        _ => None,
    }
}

fn norm_text_contents(c: &Compound, depth: usize) -> Option<NormContents> {
    let kind = optional_field(c, "type", tag_str)?;
    let kind_name = match kind.as_deref() {
        Some(
            k @ ("text" | "translatable" | "keybind" | "score" | "selector" | "nbt" | "object"),
        ) => k,
        Some(_) => return None,
        None => {
            if c.contains_key(&"text".into()) {
                "text"
            } else if c.contains_key(&"translate".into()) {
                "translatable"
            } else if c.contains_key(&"keybind".into()) {
                "keybind"
            } else if c.contains_key(&"score".into()) {
                "score"
            } else if c.contains_key(&"selector".into()) {
                "selector"
            } else if c.contains_key(&"nbt".into()) {
                "nbt"
            } else if c.contains_key(&"sprite".into())
                || c.contains_key(&"player".into())
                || c.contains_key(&"object".into())
            {
                "object"
            } else {
                return None;
            }
        }
    };
    match kind_name {
        "text" => Some(NormContents::Plain(tag_str(c.get(&"text".into())?)?)),
        "translatable" => {
            let key = tag_str(c.get(&"translate".into())?)?;
            let fallback = optional_field(c, "fallback", tag_str)?;
            let args = match c.get(&"with".into()) {
                Some(v) => list_slice(v)?
                    .iter()
                    .map(|arg| match arg {
                        Tag::String(s) => Some(NormArg::String(s.to_string_lossy())),
                        Tag::Compound(_) | Tag::List(_) => {
                            Some(NormArg::Component(norm_text_component(arg, depth + 1)?))
                        }
                        other => Some(NormArg::Primitive(other.clone())),
                    })
                    .collect::<Option<Vec<_>>>()?,
                None => Vec::new(),
            };
            Some(NormContents::Translatable {
                key,
                fallback,
                args,
            })
        }
        "keybind" => Some(NormContents::Keybind(tag_str(c.get(&"keybind".into())?)?)),
        "score" => {
            let Tag::Compound(sc) = c.get(&"score".into())? else {
                return None;
            };
            Some(NormContents::Score {
                name: tag_str(sc.get(&"name".into())?)?,
                objective: tag_str(sc.get(&"objective".into())?)?,
            })
        }
        "selector" => {
            let pattern = tag_str(c.get(&"selector".into())?)?;
            let separator = optional_field(c, "separator", |v| {
                norm_text_component(v, depth + 1).map(Box::new)
            })?;
            Some(NormContents::Selector { pattern, separator })
        }
        "nbt" => {
            let path = tag_str(c.get(&"nbt".into())?)?;
            let interpret = match c.get(&"interpret".into()) {
                Some(v) => component_bool(v)?,
                None => false,
            };
            let separator = optional_field(c, "separator", |v| {
                norm_text_component(v, depth + 1).map(Box::new)
            })?;
            let (source_kind, source) = if let Some(v) = c.get(&"block".into()) {
                ("block", tag_str(v)?)
            } else if let Some(v) = c.get(&"entity".into()) {
                ("entity", tag_str(v)?)
            } else {
                let v = c.get(&"storage".into())?;
                ("storage", canonical_id(&tag_str(v)?))
            };
            Some(NormContents::Nbt {
                path,
                interpret,
                separator,
                source_kind,
                source,
            })
        }
        "object" => {
            let obj_kind = optional_field(c, "object", tag_str)?;
            let fallback = optional_field(c, "fallback", |v| {
                norm_text_component(v, depth + 1).map(Box::new)
            })?;
            match obj_kind.as_deref() {
                Some("atlas") | None if c.contains_key(&"sprite".into()) => {
                    let sprite = canonical_id(&tag_str(c.get(&"sprite".into())?)?);
                    let atlas = match c.get(&"atlas".into()) {
                        Some(v) => canonical_id(&tag_str(v)?),
                        None => "minecraft:blocks".to_owned(),
                    };
                    Some(NormContents::Object {
                        kind: "atlas",
                        primary: Tag::String(sprite.as_str().into()),
                        secondary: Some(atlas),
                        hat: false,
                        fallback,
                    })
                }
                Some("player") | None if c.contains_key(&"player".into()) => {
                    let profile = c.get(&"player".into())?.clone();
                    let hat = match c.get(&"hat".into()) {
                        Some(v) => component_bool(v)?,
                        None => true,
                    };
                    Some(NormContents::Object {
                        kind: "player",
                        primary: profile,
                        secondary: None,
                        hat,
                        fallback,
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Normalize any `ComponentSerialization.CODEC` NBT form (bare string, non-empty
/// list `[first, sib...]`, or full compound `{...}`) into vanilla's decoded
/// `MutableComponent(contents, siblings, style)` representation.
fn norm_text_component(tag: &Tag, depth: usize) -> Option<NormComponent> {
    if depth > MAX_NESTING_DEPTH {
        return None;
    }
    match tag {
        Tag::String(s) => Some(NormComponent {
            contents: NormContents::Plain(s.to_string_lossy()),
            siblings: Vec::new(),
            style: NormStyle::default(),
        }),
        Tag::List(items) => {
            let (first, rest) = items.split_first()?;
            let mut base = norm_text_component(first, depth + 1)?;
            for sib in rest {
                base.siblings.push(norm_text_component(sib, depth + 1)?);
            }
            Some(base)
        }
        Tag::Compound(c) => {
            let contents = norm_text_contents(c, depth)?;
            let siblings = match c.get(&"extra".into()) {
                Some(v) => list_slice(v)?
                    .iter()
                    .map(|child| norm_text_component(child, depth + 1))
                    .collect::<Option<Vec<_>>>()?,
                None => Vec::new(),
            };
            let color = optional_field(c, "color", |v| parse_text_color(&tag_str(v)?))?;
            let shadow_color = optional_field(c, "shadow_color", parse_shadow_color)?;
            let opt_bool = |key| optional_field(c, key, component_bool);
            let font = optional_field(c, "font", tag_str)?.map(|id| canonical_id(&id));
            let insertion = optional_field(c, "insertion", tag_str)?;
            let click_event = optional_field(c, "click_event", norm_click_event)?;
            let hover_event = optional_field(c, "hover_event", |v| norm_hover_event(v, depth))?;
            Some(NormComponent {
                contents,
                siblings,
                style: NormStyle {
                    color,
                    shadow_color,
                    bold: opt_bool("bold")?,
                    italic: opt_bool("italic")?,
                    underlined: opt_bool("underlined")?,
                    strikethrough: opt_bool("strikethrough")?,
                    obfuscated: opt_bool("obfuscated")?,
                    font,
                    insertion,
                    click_event,
                    hover_event,
                },
            })
        }
        _ => None,
    }
}

fn text_component_equal(a: &Tag, b: &Tag) -> bool {
    matches!(
        (norm_text_component(a, 0), norm_text_component(b, 0)),
        (Some(x), Some(y)) if x == y
    )
}

#[derive(PartialEq, Eq)]
struct NormSoundEvent {
    id: String,
    range_bits: Option<u32>,
}

fn norm_sound_event(tag: &Tag) -> Option<NormSoundEvent> {
    match tag {
        Tag::String(s) => Some(NormSoundEvent {
            id: canonical_id(&s.to_string_lossy()),
            range_bits: None,
        }),
        Tag::Compound(c) => {
            let id = canonical_id(&tag_str(c.get(&"sound_id".into())?)?);
            let range_bits = match c.get(&"range".into()) {
                Some(v) => {
                    let f = float_of(v)?;
                    if !f.is_finite() {
                        return None;
                    }
                    Some(f32_bits_key(f))
                }
                None => None,
            };
            Some(NormSoundEvent { id, range_bits })
        }
        _ => None,
    }
}

fn sound_event_equal(a: &Tag, b: &Tag) -> bool {
    matches!((norm_sound_event(a), norm_sound_event(b)), (Some(x), Some(y)) if x == y)
}

fn instrument_equal(a: &Tag, b: &Tag) -> bool {
    match (a, b) {
        (Tag::String(sa), Tag::String(sb)) => {
            canonical_id(&sa.to_string_lossy()) == canonical_id(&sb.to_string_lossy())
        }
        (Tag::Compound(ca), Tag::Compound(cb)) => {
            let sound_ok = match (ca.get(&"sound_event".into()), cb.get(&"sound_event".into())) {
                (Some(sa), Some(sb)) => sound_event_equal(sa, sb),
                _ => false,
            };
            let dur_ok = match (
                ca.get(&"use_duration".into()).and_then(float_of),
                cb.get(&"use_duration".into()).and_then(float_of),
            ) {
                (Some(da), Some(db))
                    if da.is_finite() && da > 0.0 && db.is_finite() && db > 0.0 =>
                {
                    f32_bits_key(da) == f32_bits_key(db)
                }
                _ => false,
            };
            let range_ok = match (
                ca.get(&"range".into()).and_then(float_of),
                cb.get(&"range".into()).and_then(float_of),
            ) {
                (Some(ra), Some(rb))
                    if ra.is_finite() && ra > 0.0 && rb.is_finite() && rb > 0.0 =>
                {
                    f32_bits_key(ra) == f32_bits_key(rb)
                }
                _ => false,
            };
            let desc_ok = match (ca.get(&"description".into()), cb.get(&"description".into())) {
                (Some(da), Some(db)) => text_component_equal(da, db),
                _ => false,
            };
            sound_ok && dur_ok && range_ok && desc_ok
        }
        _ => false,
    }
}

fn typed_entity_data_equal(a: &Tag, b: &Tag) -> bool {
    let (Tag::Compound(ca), Tag::Compound(cb)) = (a, b) else {
        return false;
    };
    let norm = |c: &Compound| -> Option<Compound> {
        let id = tag_str(c.get(&"id".into())?)?;
        let mut out = c.clone();
        out.insert("id".into(), Tag::String(canonical_id(&id).as_str().into()));
        Some(out)
    };
    matches!((norm(ca), norm(cb)), (Some(x), Some(y)) if x == y)
}

#[derive(PartialEq, Eq)]
struct NormExplosion {
    shape: String,
    colors: Vec<i32>,
    fade_colors: Vec<i32>,
    has_trail: bool,
    has_twinkle: bool,
}

fn int_list(tag: &Tag) -> Option<Vec<i32>> {
    Some(match tag {
        Tag::IntArray(v) => v.clone(),
        Tag::ByteArray(v) => v.iter().map(|&b| i32::from(b as i8)).collect(),
        Tag::LongArray(v) => v.iter().map(|&l| l as i32).collect(),
        Tag::List(items) => items
            .iter()
            .map(|t| int_of(t).map(|n| n as i32))
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    })
}

fn norm_firework_explosion(tag: &Tag) -> Option<NormExplosion> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let shape = c.get(&"shape".into()).and_then(tag_str)?;
    if !matches!(
        shape.as_str(),
        "small_ball" | "large_ball" | "star" | "creeper" | "burst"
    ) {
        return None;
    }
    let colors = match c.get(&"colors".into()) {
        Some(v) => int_list(v)?,
        None => Vec::new(),
    };
    let fade_colors = match c.get(&"fade_colors".into()) {
        Some(v) => int_list(v)?,
        None => Vec::new(),
    };
    let has_trail = match c.get(&"has_trail".into()) {
        Some(v) => component_bool(v)?,
        None => false,
    };
    let has_twinkle = match c.get(&"has_twinkle".into()) {
        Some(v) => component_bool(v)?,
        None => false,
    };
    Some(NormExplosion {
        shape,
        colors,
        fade_colors,
        has_trail,
        has_twinkle,
    })
}

fn norm_fireworks(tag: &Tag) -> Option<(u8, Vec<NormExplosion>)> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let flight = match c.get(&"flight_duration".into()) {
        Some(v) => unsigned_byte_of(v)?,
        None => 0,
    };
    let explosions = match c.get(&"explosions".into()) {
        Some(v) => list_slice(v)?
            .iter()
            .map(norm_firework_explosion)
            .collect::<Option<Vec<_>>>()?,
        None => Vec::new(),
    };
    Some((flight, explosions))
}

fn norm_filterable_str(tag: &Tag) -> Option<(String, Option<String>)> {
    match tag {
        Tag::String(s) => Some((s.to_string_lossy(), None)),
        Tag::Compound(c) => {
            let raw = c.get(&"raw".into()).and_then(tag_str)?;
            let filtered = optional_field(c, "filtered", tag_str)?;
            Some((raw, filtered))
        }
        _ => None,
    }
}

fn norm_writable_book(tag: &Tag) -> Option<Vec<(String, Option<String>)>> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    match c.get(&"pages".into()) {
        Some(v) => list_slice(v)?
            .iter()
            .map(norm_filterable_str)
            .collect::<Option<Vec<_>>>(),
        None => Some(Vec::new()),
    }
}

#[derive(PartialEq, Eq)]
struct NormWrittenBook {
    title: (String, Option<String>),
    author: String,
    generation: i64,
    resolved: bool,
    pages: Vec<(NormComponent, Option<NormComponent>)>,
}

fn norm_written_book(tag: &Tag) -> Option<NormWrittenBook> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let title = norm_filterable_str(c.get(&"title".into())?)?;
    let author = tag_str(c.get(&"author".into())?)?;
    let generation = match c.get(&"generation".into()) {
        Some(v) => {
            let n = int_of(v)?;
            (0..=3).contains(&n).then_some(n)?
        }
        None => 0,
    };
    let resolved = match c.get(&"resolved".into()) {
        Some(v) => component_bool(v)?,
        None => false,
    };
    let pages = match c.get(&"pages".into()) {
        Some(v) => list_slice(v)?
            .iter()
            .map(|p| {
                if let Tag::Compound(pc) = p
                    && let Some(raw) = pc.get(&"raw".into())
                {
                    let raw_c = norm_text_component(raw, 0)?;
                    let filt_c = optional_field(pc, "filtered", |v| norm_text_component(v, 0))?;
                    Some((raw_c, filt_c))
                } else {
                    Some((norm_text_component(p, 0)?, None))
                }
            })
            .collect::<Option<Vec<_>>>()?,
        None => Vec::new(),
    };
    Some(NormWrittenBook {
        title,
        author,
        generation,
        resolved,
        pages,
    })
}

fn written_book_equal(a: &Tag, b: &Tag) -> bool {
    matches!((norm_written_book(a), norm_written_book(b)), (Some(x), Some(y)) if x == y)
}

#[derive(PartialEq, Eq)]
enum NormAttrDisplay {
    Default,
    Hidden,
    Override(Box<NormComponent>),
}

#[derive(PartialEq, Eq)]
struct NormAttrEntry {
    attr: String,
    id: String,
    amount_bits: u64,
    operation: String,
    slot: String,
    display: NormAttrDisplay,
}

fn norm_attribute_modifiers(tag: &Tag) -> Option<Vec<NormAttrEntry>> {
    let entries = match tag {
        Tag::Compound(c) => list_slice(c.get(&"modifiers".into())?)?,
        _ => list_slice(tag)?,
    };
    entries
        .iter()
        .map(|entry| {
            let Tag::Compound(c) = entry else {
                return None;
            };
            let attr = canonical_id(&c.get(&"type".into()).and_then(tag_str)?);
            let id = canonical_id(&c.get(&"id".into()).and_then(tag_str)?);
            let amount_bits = f64_bits_key(double_of(c.get(&"amount".into())?)?);
            let operation = c.get(&"operation".into()).and_then(tag_str)?;
            if !matches!(
                operation.as_str(),
                "add_value" | "add_multiplied_base" | "add_multiplied_total"
            ) {
                return None;
            }
            let slot = match c.get(&"slot".into()) {
                Some(v) => {
                    let s = tag_str(v)?;
                    if !matches!(
                        s.as_str(),
                        "any"
                            | "mainhand"
                            | "offhand"
                            | "hand"
                            | "feet"
                            | "legs"
                            | "chest"
                            | "head"
                            | "armor"
                            | "body"
                            | "saddle"
                    ) {
                        return None;
                    }
                    s
                }
                None => "any".to_owned(),
            };
            let display = match c.get(&"display".into()) {
                Some(Tag::Compound(dc)) => match tag_str(dc.get(&"type".into())?)?.as_str() {
                    "default" => NormAttrDisplay::Default,
                    "hidden" => NormAttrDisplay::Hidden,
                    "override" => NormAttrDisplay::Override(Box::new(norm_text_component(
                        dc.get(&"value".into())?,
                        0,
                    )?)),
                    _ => return None,
                },
                Some(_) => return None,
                None => NormAttrDisplay::Default,
            };
            Some(NormAttrEntry {
                attr,
                id,
                amount_bits,
                operation,
                slot,
                display,
            })
        })
        .collect()
}

#[derive(PartialEq, Eq)]
enum NormConsumeEffect {
    ApplyEffects {
        effects: Vec<NormMobEffect>,
        probability_bits: u32,
    },
    RemoveEffects(Vec<String>),
    ClearAllEffects,
    TeleportRandomly(u32),
    PlaySound(NormSoundEvent),
}

fn norm_consume_effect(tag: &Tag) -> Option<NormConsumeEffect> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let ty = canonical_id(&tag_str(c.get(&"type".into())?)?);
    match ty.as_str() {
        "minecraft:apply_effects" => {
            let effects = list_slice(c.get(&"effects".into())?)?
                .iter()
                .map(norm_mob_effect)
                .collect::<Option<Vec<_>>>()?;
            let prob = match c.get(&"probability".into()) {
                Some(v) => {
                    let p = float_of(v)?;
                    if p.is_sign_negative() || !(0.0..=1.0).contains(&p) {
                        return None;
                    }
                    p
                }
                None => 1.0_f32,
            };
            Some(NormConsumeEffect::ApplyEffects {
                effects,
                probability_bits: f32_bits_key(prob),
            })
        }
        "minecraft:remove_effects" => {
            let effects = norm_holder_set(c.get(&"effects".into())?)?;
            Some(NormConsumeEffect::RemoveEffects(effects))
        }
        "minecraft:clear_all_effects" => Some(NormConsumeEffect::ClearAllEffects),
        "minecraft:teleport_randomly" => {
            let diam = match c.get(&"diameter".into()) {
                Some(v) => {
                    let d = float_of(v)?;
                    if !d.is_finite() || d <= 0.0 {
                        return None;
                    }
                    d
                }
                None => 16.0_f32,
            };
            Some(NormConsumeEffect::TeleportRandomly(f32_bits_key(diam)))
        }
        "minecraft:play_sound" => {
            let sound = norm_sound_event(c.get(&"sound".into())?)?;
            Some(NormConsumeEffect::PlaySound(sound))
        }
        _ => None,
    }
}

fn death_protection_equal(a: &Tag, b: &Tag) -> bool {
    let norm = |tag: &Tag| -> Option<Vec<NormConsumeEffect>> {
        let Tag::Compound(c) = tag else {
            return None;
        };
        match c.get(&"death_effects".into()) {
            Some(v) => list_slice(v)?
                .iter()
                .map(norm_consume_effect)
                .collect::<Option<Vec<_>>>(),
            None => Some(Vec::new()),
        }
    };
    matches!((norm(a), norm(b)), (Some(x), Some(y)) if x == y)
}

#[derive(PartialEq, Eq)]
struct NormConsumable {
    seconds_bits: u32,
    animation: String,
    sound: NormSoundEvent,
    has_particles: bool,
    effects: Vec<NormConsumeEffect>,
}

fn norm_consumable(tag: &Tag) -> Option<NormConsumable> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let seconds = match c.get(&"consume_seconds".into()) {
        Some(v) => {
            let s = float_of(v)?;
            if !s.is_finite() || s.is_sign_negative() {
                return None;
            }
            s
        }
        None => 1.6_f32,
    };
    let animation = match c.get(&"animation".into()) {
        Some(v) => {
            let anim = tag_str(v)?;
            if !matches!(
                anim.as_str(),
                "none"
                    | "eat"
                    | "drink"
                    | "block"
                    | "bow"
                    | "trident"
                    | "crossbow"
                    | "spyglass"
                    | "toot_horn"
                    | "brush"
                    | "bundle"
                    | "spear"
            ) {
                return None;
            }
            anim
        }
        None => "eat".to_owned(),
    };
    let sound = match c.get(&"sound".into()) {
        Some(v) => norm_sound_event(v)?,
        None => NormSoundEvent {
            id: "minecraft:entity.generic.eat".to_owned(),
            range_bits: None,
        },
    };
    let has_particles = match c.get(&"has_consume_particles".into()) {
        Some(v) => component_bool(v)?,
        None => true,
    };
    let effects = match c.get(&"on_consume_effects".into()) {
        Some(v) => list_slice(v)?
            .iter()
            .map(norm_consume_effect)
            .collect::<Option<Vec<_>>>()?,
        None => Vec::new(),
    };
    Some(NormConsumable {
        seconds_bits: f32_bits_key(seconds),
        animation,
        sound,
        has_particles,
        effects,
    })
}

fn consumable_equal(a: &Tag, b: &Tag) -> bool {
    matches!((norm_consumable(a), norm_consumable(b)), (Some(x), Some(y)) if x == y)
}

#[derive(PartialEq, Eq)]
struct NormEquippable {
    slot: String,
    equip_sound: NormSoundEvent,
    shearing_sound: NormSoundEvent,
    asset_id: Option<String>,
    camera_overlay: Option<String>,
    allowed_entities: Option<Vec<String>>,
    flags: [bool; 5],
}

fn norm_equippable(tag: &Tag) -> Option<NormEquippable> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let slot = tag_str(c.get(&"slot".into())?)?;
    if !matches!(
        slot.as_str(),
        "mainhand" | "offhand" | "feet" | "legs" | "chest" | "head" | "body" | "saddle"
    ) {
        return None;
    }
    let equip_sound = match c.get(&"equip_sound".into()) {
        Some(v) => norm_sound_event(v)?,
        None => NormSoundEvent {
            id: "minecraft:item.armor.equip_generic".to_owned(),
            range_bits: None,
        },
    };
    let shearing_sound = match c.get(&"shearing_sound".into()) {
        Some(v) => norm_sound_event(v)?,
        None => NormSoundEvent {
            id: "minecraft:item.shears.snip".to_owned(),
            range_bits: None,
        },
    };
    let asset_id = optional_field(c, "asset_id", tag_str)?.map(|id| canonical_id(&id));
    let camera_overlay = optional_field(c, "camera_overlay", tag_str)?.map(|id| canonical_id(&id));
    let allowed_entities = optional_field(c, "allowed_entities", norm_holder_set)?;
    let mut flags = [true, true, true, false, false];
    for (slot_flag, (key, default)) in flags.iter_mut().zip([
        ("dispensable", true),
        ("swappable", true),
        ("damage_on_hurt", true),
        ("equip_on_interact", false),
        ("can_be_sheared", false),
    ]) {
        *slot_flag = match c.get(&JavaString::from(key)) {
            Some(v) => component_bool(v)?,
            None => default,
        };
    }
    Some(NormEquippable {
        slot,
        equip_sound,
        shearing_sound,
        asset_id,
        camera_overlay,
        allowed_entities,
        flags,
    })
}

fn equippable_equal(a: &Tag, b: &Tag) -> bool {
    matches!((norm_equippable(a), norm_equippable(b)), (Some(x), Some(y)) if x == y)
}

#[derive(PartialEq, Eq)]
struct NormToolRule {
    blocks: Vec<String>,
    speed_bits: Option<u32>,
    correct_for_drops: Option<bool>,
}

#[derive(PartialEq, Eq)]
struct NormTool {
    default_mining_speed_bits: u32,
    damage_per_block: i64,
    can_destroy_in_creative: bool,
    rules: Vec<NormToolRule>,
}

fn norm_tool(tag: &Tag) -> Option<NormTool> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let default_speed = match c.get(&"default_mining_speed".into()) {
        Some(v) => {
            let s = float_of(v)?;
            if !s.is_finite() {
                return None;
            }
            s
        }
        None => 1.0_f32,
    };
    let damage_per_block = match c.get(&"damage_per_block".into()) {
        Some(v) => {
            let n = int_of(v)?;
            (n >= 0).then_some(n)?
        }
        None => 1,
    };
    let can_destroy_in_creative = match c.get(&"can_destroy_blocks_in_creative".into()) {
        Some(v) => component_bool(v)?,
        None => true,
    };
    let rules = list_slice(c.get(&"rules".into())?)?
        .iter()
        .map(|entry| {
            let Tag::Compound(rc) = entry else {
                return None;
            };
            let blocks = norm_holder_set(rc.get(&"blocks".into())?)?;
            let speed_bits = match rc.get(&"speed".into()) {
                Some(v) => {
                    let s = float_of(v)?;
                    if !s.is_finite() || s <= 0.0 {
                        return None;
                    }
                    Some(f32_bits_key(s))
                }
                None => None,
            };
            let correct_for_drops = optional_field(rc, "correct_for_drops", component_bool)?;
            Some(NormToolRule {
                blocks,
                speed_bits,
                correct_for_drops,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(NormTool {
        default_mining_speed_bits: f32_bits_key(default_speed),
        damage_per_block,
        can_destroy_in_creative,
        rules,
    })
}

fn tool_equal(a: &Tag, b: &Tag) -> bool {
    matches!((norm_tool(a), norm_tool(b)), (Some(x), Some(y)) if x == y)
}

/// Vanilla `MobEffectInstance.equals`: compares effect, amplifier, duration,
/// ambient, visible (`show_particles`), and `show_icon` (which defaults to
/// `show_particles`), while ignoring `hidden_effect`.
#[derive(PartialEq, Eq)]
struct NormMobEffect {
    id: String,
    amplifier: u8,
    duration: i32,
    ambient: bool,
    show_particles: bool,
    show_icon: bool,
}

fn validate_mob_effect_details(tag: &Tag, depth: usize) -> Option<(u8, i32, bool, bool, bool)> {
    if depth > MAX_NESTING_DEPTH {
        return None;
    }
    let Tag::Compound(c) = tag else {
        return None;
    };
    let amplifier = match c.get(&"amplifier".into()) {
        Some(v) => unsigned_byte_of(v)?,
        None => 0,
    };
    let duration = match c.get(&"duration".into()) {
        Some(v) => int_of(v)? as i32,
        None => 0,
    };
    let ambient = match c.get(&"ambient".into()) {
        Some(v) => component_bool(v)?,
        None => false,
    };
    let show_particles = match c.get(&"show_particles".into()) {
        Some(v) => component_bool(v)?,
        None => true,
    };
    let show_icon = match c.get(&"show_icon".into()) {
        Some(v) => component_bool(v)?,
        None => show_particles,
    };
    if let Some(hidden) = c.get(&"hidden_effect".into()) {
        validate_mob_effect_details(hidden, depth + 1)?;
    }
    Some((amplifier, duration, ambient, show_particles, show_icon))
}

fn norm_mob_effect(tag: &Tag) -> Option<NormMobEffect> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let id = canonical_id(&tag_str(c.get(&"id".into())?)?);
    let (amplifier, duration, ambient, show_particles, show_icon) =
        validate_mob_effect_details(tag, 0)?;
    Some(NormMobEffect {
        id,
        amplifier,
        duration,
        ambient,
        show_particles,
        show_icon,
    })
}

#[derive(PartialEq, Eq)]
struct NormPotionContents {
    potion: Option<String>,
    custom_color: Option<i32>,
    custom_effects: Vec<NormMobEffect>,
    custom_name: Option<String>,
}

fn norm_potion_contents(tag: &Tag) -> Option<NormPotionContents> {
    match tag {
        Tag::String(s) => Some(NormPotionContents {
            potion: Some(canonical_id(&s.to_string_lossy())),
            custom_color: None,
            custom_effects: Vec::new(),
            custom_name: None,
        }),
        Tag::Compound(c) => {
            let potion = optional_field(c, "potion", tag_str)?.map(|id| canonical_id(&id));
            let custom_color = optional_field(c, "custom_color", int_of)?.map(|n| n as i32);
            let custom_effects = match c.get(&"custom_effects".into()) {
                Some(v) => list_slice(v)?
                    .iter()
                    .map(norm_mob_effect)
                    .collect::<Option<Vec<_>>>()?,
                None => Vec::new(),
            };
            let custom_name = optional_field(c, "custom_name", tag_str)?;
            Some(NormPotionContents {
                potion,
                custom_color,
                custom_effects,
                custom_name,
            })
        }
        _ => None,
    }
}

fn potion_contents_equal(a: &Tag, b: &Tag) -> bool {
    matches!(
        (norm_potion_contents(a), norm_potion_contents(b)),
        (Some(x), Some(y)) if x == y
    )
}

fn norm_stew_effects(tag: &Tag) -> Option<Vec<(String, i32)>> {
    list_slice(tag)?
        .iter()
        .map(|entry| {
            let Tag::Compound(c) = entry else {
                return None;
            };
            let id = canonical_id(&c.get(&"id".into()).and_then(tag_str)?);
            let dur = match c.get(&"duration".into()) {
                Some(v) => int_of(v)? as i32,
                None => 160,
            };
            Some((id, dur))
        })
        .collect()
}

fn norm_banner_patterns(tag: &Tag) -> Option<Vec<(Tag, String)>> {
    list_slice(tag)?
        .iter()
        .map(|entry| {
            let Tag::Compound(c) = entry else {
                return None;
            };
            let pattern = match c.get(&"pattern".into())? {
                Tag::String(s) => Tag::String(canonical_id(&s.to_string_lossy()).as_str().into()),
                Tag::Compound(pc) => Tag::compound([
                    (
                        "asset_id",
                        Tag::String(
                            canonical_id(&tag_str(pc.get(&"asset_id".into())?)?)
                                .as_str()
                                .into(),
                        ),
                    ),
                    (
                        "translation_key",
                        Tag::String(tag_str(pc.get(&"translation_key".into())?)?.as_str().into()),
                    ),
                ]),
                _ => return None,
            };
            let color = c.get(&"color".into()).and_then(tag_str)?;
            if !horizon_items::firework::DYE_FIREWORK_COLORS
                .iter()
                .any(|(name, _)| *name == color)
            {
                return None;
            }
            Some((pattern, color))
        })
        .collect()
}

#[derive(PartialEq, Eq)]
enum NormTrimMaterial {
    Named(String),
    Direct {
        palette_id: String,
        description: NormComponent,
    },
}

#[derive(PartialEq, Eq)]
enum NormTrimPattern {
    Named(String),
    Direct {
        asset_id: String,
        description: NormComponent,
        decal: bool,
    },
}

fn norm_trim_material(tag: &Tag) -> Option<NormTrimMaterial> {
    match tag {
        Tag::String(s) => Some(NormTrimMaterial::Named(canonical_id(&s.to_string_lossy()))),
        Tag::Compound(c) => Some(NormTrimMaterial::Direct {
            palette_id: canonical_id(&tag_str(c.get(&"palette_id".into())?)?),
            description: norm_text_component(c.get(&"description".into())?, 0)?,
        }),
        _ => None,
    }
}

fn norm_trim_pattern(tag: &Tag) -> Option<NormTrimPattern> {
    match tag {
        Tag::String(s) => Some(NormTrimPattern::Named(canonical_id(&s.to_string_lossy()))),
        Tag::Compound(c) => {
            let decal = match c.get(&"decal".into()) {
                Some(v) => component_bool(v)?,
                None => false,
            };
            Some(NormTrimPattern::Direct {
                asset_id: canonical_id(&tag_str(c.get(&"asset_id".into())?)?),
                description: norm_text_component(c.get(&"description".into())?, 0)?,
                decal,
            })
        }
        _ => None,
    }
}

fn trim_equal(a: &Tag, b: &Tag) -> bool {
    let norm = |tag: &Tag| -> Option<(NormTrimMaterial, NormTrimPattern)> {
        let Tag::Compound(c) = tag else {
            return None;
        };
        Some((
            norm_trim_material(c.get(&"material".into())?)?,
            norm_trim_pattern(c.get(&"pattern".into())?)?,
        ))
    };
    matches!((norm(a), norm(b)), (Some(x), Some(y)) if x == y)
}

fn pot_decorations_equal(env: &PredicateEnv<'_>, a: &Tag, b: &Tag, depth: usize) -> bool {
    let (Tag::Compound(ca), Tag::Compound(cb)) = (a, b) else {
        return false;
    };
    ["back", "left", "right", "front"].iter().all(|side| {
        let key = JavaString::from(*side);
        match (ca.get(&key), cb.get(&key)) {
            (None, None) => true,
            (Some(sa), Some(sb)) => item_template_equal(env, sa, sb, depth + 1),
            _ => false,
        }
    })
}

fn norm_holder_set(tag: &Tag) -> Option<Vec<String>> {
    match tag {
        Tag::String(s) => {
            let raw = s.to_string_lossy();
            if let Some(t) = raw.strip_prefix('#') {
                Some(vec![format!("#{}", canonical_id(t))])
            } else {
                Some(vec![canonical_id(&raw)])
            }
        }
        _ => list_slice(tag)?
            .iter()
            .map(|t| tag_str(t).map(|s| canonical_id(&s)))
            .collect::<Option<Vec<_>>>(),
    }
}

fn holder_set_equal(a: &Tag, b: &Tag) -> bool {
    matches!((norm_holder_set(a), norm_holder_set(b)), (Some(x), Some(y)) if x == y)
}

fn item_template_equal(env: &PredicateEnv<'_>, a: &Tag, b: &Tag, depth: usize) -> bool {
    let (Tag::Compound(ca), Tag::Compound(cb)) = (a, b) else {
        return false;
    };
    let (Some(id_a), Some(id_b)) = (
        ca.get(&"id".into())
            .and_then(tag_str)
            .map(|s| canonical_id(&s)),
        cb.get(&"id".into())
            .and_then(tag_str)
            .map(|s| canonical_id(&s)),
    ) else {
        return false;
    };
    if id_a != id_b {
        return false;
    }
    let read_count = |c: &Compound| -> Option<i64> {
        match c.get(&"count".into()) {
            Some(v) => {
                let n = int_of(v)?;
                (1..=99).contains(&n).then_some(n)
            }
            None => Some(1),
        }
    };
    let (Some(count_a), Some(count_b)) = (read_count(ca), read_count(cb)) else {
        return false;
    };
    if count_a != count_b {
        return false;
    }
    let proto = env.items.component_defaults.get(&id_a);
    let build_eff = |c: &Compound| -> Option<Compound> {
        let mut eff = proto.cloned().unwrap_or_default();
        if let Some(comps) = c.get(&"components".into()) {
            let Tag::Compound(patch) = comps else {
                return None;
            };
            for (k, v) in patch {
                let ks = k.to_string_lossy();
                if let Some(rem) = ks.strip_prefix('!') {
                    eff.remove(&JavaString::from(canonical_id(rem).as_str()));
                } else {
                    eff.insert(JavaString::from(canonical_id(&ks).as_str()), v.clone());
                }
            }
        }
        Some(eff)
    };
    let (Some(eff_a), Some(eff_b)) = (build_eff(ca), build_eff(cb)) else {
        return false;
    };
    if eff_a.len() != eff_b.len() {
        return false;
    }
    eff_a.iter().all(|(k, va)| {
        let ks = k.to_string_lossy();
        eff_b
            .get(k)
            .is_some_and(|vb| exact_component_equals(env, &ks, va, vb, depth + 1))
    })
}

fn extract_container_slots(list: &[Tag]) -> Option<std::collections::BTreeMap<i64, &Tag>> {
    let mut map = std::collections::BTreeMap::new();
    for entry in list {
        let Tag::Compound(c) = entry else {
            return None;
        };
        let slot = int_of(c.get(&"slot".into())?)?;
        if !(0..=255).contains(&slot) {
            return None;
        }
        let item = c.get(&"item".into())?;
        map.insert(slot, item);
    }
    Some(map)
}

fn container_equal(env: &PredicateEnv<'_>, a: &Tag, b: &Tag, depth: usize) -> bool {
    let (Some(la), Some(lb)) = (list_slice(a), list_slice(b)) else {
        return false;
    };
    let (Some(ma), Some(mb)) = (extract_container_slots(la), extract_container_slots(lb)) else {
        return false;
    };
    ma.len() == mb.len()
        && ma.iter().all(|(slot, ia)| {
            mb.get(slot)
                .is_some_and(|ib| item_template_equal(env, ia, ib, depth + 1))
        })
}

fn bees_equal(a: &Tag, b: &Tag) -> bool {
    let (Some(la), Some(lb)) = (list_slice(a), list_slice(b)) else {
        return false;
    };
    if la.len() != lb.len() {
        return false;
    }
    la.iter().zip(lb).all(|(x, y)| {
        let (Tag::Compound(cx), Tag::Compound(cy)) = (x, y) else {
            return false;
        };
        let entity_ok = match (cx.get(&"entity_data".into()), cy.get(&"entity_data".into())) {
            (Some(ex), Some(ey)) => typed_entity_data_equal(ex, ey),
            _ => false,
        };
        let ticks_ok = matches!(
            (
                cx.get(&"ticks_in_hive".into()).and_then(int_of),
                cy.get(&"ticks_in_hive".into()).and_then(int_of),
            ),
            (Some(ta), Some(tb)) if ta == tb
        );
        let min_ok = matches!(
            (
                cx.get(&"min_ticks_in_hive".into()).and_then(int_of),
                cy.get(&"min_ticks_in_hive".into()).and_then(int_of),
            ),
            (Some(ma), Some(mb)) if ma == mb
        );
        entity_ok && ticks_ok && min_ok
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn snbt(s: &str) -> Tag {
        parse_fully(s).unwrap_or_else(|e| panic!("bad snbt {s}: {}", e.message.plain()))
    }

    fn compound(s: &str) -> Compound {
        match snbt(s) {
            Tag::Compound(c) => c,
            other => panic!("expected compound: {other:?}"),
        }
    }

    fn test_items() -> Items {
        let common = r#"{
            "minecraft:max_stack_size": 64,
            "minecraft:lore": [],
            "minecraft:enchantments": {},
            "minecraft:repair_cost": 0,
            "minecraft:attribute_modifiers": [],
            "minecraft:rarity": "common",
            "minecraft:tooltip_display": {},
            "minecraft:use_effects": {}
        }"#;
        let with_extra = |extra: &str| {
            let mut base = compound(common);
            for (k, v) in compound(extra) {
                base.insert(k, v);
            }
            base
        };
        let mut defaults: HashMap<String, Compound> = HashMap::new();
        defaults.insert("minecraft:stone".into(), compound(common));
        defaults.insert(
            "minecraft:firework_rocket".into(),
            with_extra(r#"{"minecraft:fireworks": {flight_duration: 1b}}"#),
        );
        defaults.insert(
            "minecraft:diamond_sword".into(),
            with_extra(
                r#"{
                    "minecraft:max_stack_size": 1,
                    "minecraft:damage": 0,
                    "minecraft:max_damage": 1561,
                    "minecraft:attribute_modifiers": [
                        {type: "minecraft:attack_damage", id: "minecraft:base_attack_damage", amount: 6.0d, operation: "add_value", slot: "mainhand"}
                    ]
                }"#,
            ),
        );
        defaults.insert(
            "minecraft:shulker_box".into(),
            with_extra(r#"{"minecraft:max_stack_size": 1, "minecraft:container": []}"#),
        );
        defaults.insert(
            "minecraft:bundle".into(),
            with_extra(r#"{"minecraft:max_stack_size": 1, "minecraft:bundle_contents": []}"#),
        );
        defaults.insert(
            "minecraft:writable_book".into(),
            with_extra(r#"{"minecraft:max_stack_size": 1, "minecraft:writable_book_content": {}}"#),
        );
        defaults.insert(
            "minecraft:enchanted_book".into(),
            with_extra(r#"{"minecraft:max_stack_size": 1, "minecraft:stored_enchantments": {}}"#),
        );
        defaults.insert(
            "minecraft:music_disc_cat".into(),
            with_extra(
                r#"{"minecraft:max_stack_size": 1, "minecraft:jukebox_playable": "minecraft:cat"}"#,
            ),
        );
        defaults.insert(
            "minecraft:potion".into(),
            with_extra(r#"{"minecraft:max_stack_size": 1, "minecraft:potion_contents": {}}"#),
        );
        let mut items = Items::empty();
        items.component_defaults = Arc::new(defaults);
        items
    }

    fn stack_with(item: &str, count: u32, patch_snbt: Option<&str>) -> ItemStack {
        let (damage, extra) = match patch_snbt {
            Some(p) => {
                let tag = snbt(p);
                horizon_items::item_data::decode_components_for_item(item, Some(&tag))
            }
            None => (0, None),
        };
        ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: Arc::from(item),
            count,
            damage,
            extra,
        }
    }

    fn pred(components: &str) -> ItemInput {
        ItemInput {
            id: "*".into(),
            tag: false,
            any: true,
            components: Some(components.into()),
        }
    }

    #[test]
    fn reused_tests_follow_each_stack_and_current_item_tags() {
        let mut items = test_items();
        let registries = Registries::default();
        let no_tags = |_: &str, _: &str| Vec::new();
        let plain = stack_with("minecraft:stone", 1, None);
        let pair = stack_with("minecraft:stone", 2, None);
        let patched = stack_with(
            "minecraft:stone",
            2,
            Some(r#"{"minecraft:custom_data":{s:"a,|b",extra:1}}"#),
        );
        let stacks = [&plain, &pair, &patched, &plain];
        for (text, expected) in [
            (
                r#"[count=1|custom_data~{s:"a,|b"},!count=3]"#,
                [true, false, true, true],
            ),
            (
                r#"[count~{min:2},!custom_data]"#,
                [false, true, false, false],
            ),
            (
                r#"[custom_data={s:"a,|b",extra:1}]"#,
                [false, false, true, false],
            ),
            ("[!count=]", [false; 4]),
        ] {
            let input = ItemInput {
                id: "example:rocks".into(),
                tag: true,
                any: false,
                components: Some(text.into()),
            };
            let matcher = StackPredicate::new(&input);
            for present in [true, false, true] {
                items.item_tags.clear();
                if present {
                    items
                        .item_tags
                        .insert(input.id.clone(), ["minecraft:stone".to_owned()].into());
                }
                let env = PredicateEnv {
                    items: &items,
                    registries: &registries,
                    tag_lookup: &no_tags,
                };
                let actual = stacks.map(|stack| matcher.matches_in(&env, stack));
                assert_eq!(
                    actual,
                    if present { expected } else { [false; 4] },
                    "{text}"
                );
                assert_eq!(
                    actual,
                    stacks.map(|stack| stack_matches_in(&env, &input, stack)),
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn sub_predicates_on_plain_and_patched_stacks_match_vanilla_26_3() {
        let items = test_items();
        let registries = Registries::default();
        let no_tags = |_: &str, _: &str| Vec::new();
        let env = PredicateEnv {
            items: &items,
            registries: &registries,
            tag_lookup: &no_tags,
        };

        // 1. custom_data~{}: CustomDataPredicate defaults absent component to CustomData.EMPTY.
        let plain_stone = stack_with("minecraft:stone", 1, None);
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:custom_data~{}]"),
            &plain_stone
        ));
        assert!(stack_matches_in(
            &env,
            &pred(r#"[minecraft:custom_data~"{}"]"#),
            &plain_stone
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:custom_data~{a:1b}]"),
            &plain_stone
        ));
        let tagged_stone = stack_with(
            "minecraft:stone",
            1,
            Some(r#"{"minecraft:custom_data":{a:1b,b:2}}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:custom_data~{a:1b}]"),
            &tagged_stone
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:custom_data~{a:1}]"),
            &tagged_stone
        ));

        // 2. enchantments~[] and stored_enchantments~[]: plain stack has prototype enchantments={}.
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:enchantments~[]]"),
            &plain_stone
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:stored_enchantments~[]]"),
            &plain_stone
        ));
        let plain_ench_book = stack_with("minecraft:enchanted_book", 1, None);
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:stored_enchantments~[]]"),
            &plain_ench_book
        ));
        let no_ench_stone = stack_with(
            "minecraft:stone",
            1,
            Some(r#"{"!minecraft:enchantments":{}}"#),
        );
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:enchantments~[]]"),
            &no_ench_stone
        ));
        let sharp_sword = stack_with(
            "minecraft:diamond_sword",
            1,
            Some(r#"{"minecraft:enchantments":{"minecraft:sharpness":3}}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:enchantments~[{enchantments:"minecraft:sharpness",levels:{min:2}}]]"#
            ),
            &sharp_sword
        ));
        assert!(!stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:enchantments~[{enchantments:"minecraft:sharpness",levels:{min:4}}]]"#
            ),
            &sharp_sword
        ));
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:enchantments~[{}]]"),
            &sharp_sword
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:enchantments~[{}]]"),
            &plain_stone
        ));

        // 3. damage~: both damage and durability bounds, respecting prototype and !damage removal.
        let plain_sword = stack_with("minecraft:diamond_sword", 1, None);
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:damage~{damage:0}]"),
            &plain_sword
        ));
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:damage~{durability:1561}]"),
            &plain_sword
        ));
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:damage~{durability:{min:1000}}]"),
            &plain_sword
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:damage~{damage:0}]"),
            &plain_stone
        ));
        let worn_sword = stack_with(
            "minecraft:diamond_sword",
            1,
            Some(r#"{"minecraft:damage":100,"minecraft:max_damage":250}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:damage~{damage:100,durability:150}]"),
            &worn_sword
        ));
        let no_dmg_sword = stack_with(
            "minecraft:diamond_sword",
            1,
            Some(r#"{"!minecraft:damage":{}}"#),
        );
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:damage~{}]"),
            &no_dmg_sword
        ));

        // 4. fireworks~ and firework_explosion~: prototype rocket has flight_duration=1, explosions=[].
        let plain_rocket = stack_with("minecraft:firework_rocket", 1, None);
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:fireworks~{flight_duration:1}]"),
            &plain_rocket
        ));
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:fireworks~{explosions:{size:0}}]"),
            &plain_rocket
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:fireworks~{flight_duration:2}]"),
            &plain_rocket
        ));
        let star_rocket = stack_with(
            "minecraft:firework_rocket",
            1,
            Some(
                r#"{"minecraft:fireworks":{flight_duration:2b,explosions:[{shape:"star",has_twinkle:1b}]}}"#,
            ),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:fireworks~{flight_duration:2,explosions:{contains:[{shape:"star",has_twinkle:true,has_trail:false}]}}]"#
            ),
            &star_rocket
        ));
        let star = stack_with(
            "minecraft:firework_star",
            1,
            Some(r#"{"minecraft:firework_explosion":{shape:"creeper",has_trail:1b}}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:firework_explosion~{shape:"creeper",has_trail:true,has_twinkle:false}]"#
            ),
            &star
        ));

        // 5. container~ and bundle_contents~: empty prototypes & nested ItemPredicates.
        let plain_shulker = stack_with("minecraft:shulker_box", 1, None);
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:container~{items:{size:0}}]"),
            &plain_shulker
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:container~{items:{size:{min:1}}}]"),
            &plain_shulker
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:container~{items:{size:0}}]"),
            &plain_stone
        ));
        let filled_shulker = stack_with(
            "minecraft:shulker_box",
            1,
            Some(r#"{"minecraft:container":[{slot:0,item:{id:"minecraft:stone",count:3}}]}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:container~{items:{size:1,contains:[{items:"minecraft:stone",count:3}]}}]"#
            ),
            &filled_shulker
        ));
        let filled_bundle = stack_with(
            "minecraft:bundle",
            1,
            Some(r#"{"minecraft:bundle_contents":[{id:"minecraft:stone",count:2}]}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:bundle_contents~{items:{count:[{test:{items:"minecraft:stone"},count:1}]}}]"#
            ),
            &filled_bundle
        ));

        // 6. attribute_modifiers~: plain stacks have prototype []; diamond_sword has attack_damage.
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:attribute_modifiers~{modifiers:{size:0}}]"),
            &plain_stone
        ));
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:attribute_modifiers~{modifiers:{size:{min:1},contains:[{attribute:"minecraft:attack_damage",amount:6.0d,operation:"add_value",slot:"mainhand"}]}}]"#
            ),
            &plain_sword
        ));

        // 7. writable_book_content~ and written_book_content~.
        let plain_book = stack_with("minecraft:writable_book", 1, None);
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:writable_book_content~{pages:{size:0}}]"),
            &plain_book
        ));
        let draft_book = stack_with(
            "minecraft:writable_book",
            1,
            Some(r#"{"minecraft:writable_book_content":{pages:["hello"]}}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred(r#"[minecraft:writable_book_content~{pages:{contains:["hello"]}}]"#),
            &draft_book
        ));
        let written = stack_with(
            "minecraft:written_book",
            1,
            Some(
                r#"{"minecraft:written_book_content":{title:"Tales",author:"Alex",pages:["Page 1"]}}"#,
            ),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:written_book_content~{author:"Alex",title:"Tales",generation:0,resolved:false,pages:{contains:["Page 1"]}}]"#
            ),
            &written
        ));

        // 8. potion_contents~ (26.3 `{potions, effects}`), trim~, jukebox_playable~, villager/variant~.
        let swift_potion = stack_with(
            "minecraft:potion",
            1,
            Some(r#"{"minecraft:potion_contents":{potion:"minecraft:swiftness"}}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:potion_contents~{potions:"minecraft:swiftness",effects:{contains:[{"minecraft:speed":{amplifier:0}}]}}]"#
            ),
            &swift_potion
        ));
        let trimmed = stack_with(
            "minecraft:diamond_sword",
            1,
            Some(r#"{"minecraft:trim":{material:"minecraft:iron",pattern:"minecraft:coast"}}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred(r#"[minecraft:trim~{material:"minecraft:iron",pattern:"minecraft:coast"}]"#),
            &trimmed
        ));
        let disc = stack_with("minecraft:music_disc_cat", 1, None);
        assert!(stack_matches_in(
            &env,
            &pred(r#"[minecraft:jukebox_playable~{song:"minecraft:cat"}]"#),
            &disc
        ));
        let egg = stack_with(
            "minecraft:stone",
            1,
            Some(r#"{"minecraft:villager/variant":"minecraft:plains"}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred(r#"[minecraft:villager/variant~"minecraft:plains"]"#),
            &egg
        ));

        // 9. Existence predicates (`comp~{}`) and `count` pseudo-component presence.
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:max_stack_size~{}]"),
            &plain_stone
        ));
        assert!(stack_matches_in(&env, &pred("[count]"), &plain_stone));
        assert!(!stack_matches_in(&env, &pred("[!count]"), &plain_stone));
        assert!(stack_matches_in(&env, &pred("[count=1b]"), &plain_stone));
        let removed_use_effects = stack_with(
            "minecraft:stone",
            1,
            Some(r#"{"!minecraft:use_effects":{}}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred("[!minecraft:use_effects]"),
            &removed_use_effects
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:use_effects~{}]"),
            &removed_use_effects
        ));
    }

    #[test]
    fn exact_component_predicates_compare_decoded_effective_values() {
        let items = test_items();
        let registries = Registries::default();
        let no_tags = |_: &str, _: &str| Vec::new();
        let env = PredicateEnv {
            items: &items,
            registries: &registries,
            tag_lookup: &no_tags,
        };

        // Plain firework rocket vs explicit default explosions & Int flight_duration.
        let plain_rocket = stack_with("minecraft:firework_rocket", 1, None);
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:fireworks={flight_duration:1,explosions:[]}]"),
            &plain_rocket
        ));
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:fireworks={flight_duration:1b}]"),
            &plain_rocket
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:fireworks={flight_duration:2,explosions:[]}]"),
            &plain_rocket
        ));

        // Plain writable_book prototype `{}` equals `{pages:[]}`.
        let plain_book = stack_with("minecraft:writable_book", 1, None);
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:writable_book_content={pages:[]}]"),
            &plain_book
        ));

        // Attribute modifiers: Int amount vs Double amount and omitted slot vs slot:"any".
        let armor_item = stack_with(
            "minecraft:stone",
            1,
            Some(
                r#"{"minecraft:attribute_modifiers":[{type:"minecraft:armor",amount:1.0d,id:"minecraft:fz",operation:"add_value"}]}"#,
            ),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:attribute_modifiers=[{type:"armor",amount:1,id:"fz",operation:"add_value",slot:"any"}]]"#
            ),
            &armor_item
        ));

        // Death protection `{}` equals `{death_effects:[]}`.
        let dp = stack_with(
            "minecraft:stone",
            1,
            Some(r#"{"minecraft:death_protection":{}}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:death_protection={death_effects:[]}]"),
            &dp
        ));

        // Food, consumable, potion_contents, suspicious_stew_effects defaults.
        let food = stack_with(
            "minecraft:stone",
            1,
            Some(r#"{"minecraft:food":{nutrition:2,saturation:0.5f}}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:food={nutrition:2,saturation:0.5d,can_always_eat:false}]"),
            &food
        ));
        let potion = stack_with(
            "minecraft:potion",
            1,
            Some(r#"{"minecraft:potion_contents":"minecraft:swiftness"}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred(r#"[minecraft:potion_contents={potion:"swiftness",custom_effects:[]}]"#),
            &potion
        ));

        // Raw custom_data stays tag-type strict (`1b != 1`).
        let custom = stack_with(
            "minecraft:stone",
            1,
            Some(r#"{"minecraft:custom_data":{a:1b}}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:custom_data={a:1b}]"),
            &custom
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:custom_data={a:1}]"),
            &custom
        ));

        // Fireworks flight_duration 128..=255 survives Horizon's signed Tag::Byte serialization
        // in both `~` and `=`.
        let high_flight = stack_with(
            "minecraft:firework_rocket",
            1,
            Some(r#"{"minecraft:fireworks":{flight_duration:200}}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:fireworks~{flight_duration:200}]"),
            &high_flight
        ));
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:fireworks={flight_duration:200,explosions:[]}]"),
            &high_flight
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:fireworks~{flight_duration:-56}]"),
            &high_flight
        ));

        // Flattened SNBT string custom_data patches match `custom_data~`.
        let flattened_custom = stack_with(
            "minecraft:stone",
            1,
            Some(r#"{"minecraft:custom_data":"{a:1b,b:2}"}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:custom_data~{a:1b}]"),
            &flattened_custom
        ));
        assert!(stack_matches_in(
            &env,
            &pred(r#"[minecraft:custom_data~"{a:1b}"]"#),
            &flattened_custom
        ));
        assert!(stack_matches_in(
            &env,
            &pred("[minecraft:custom_data~{}]"),
            &flattened_custom
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:custom_data~{a:1}]"),
            &flattened_custom
        ));

        // MobEffectInstance: show_icon defaults to show_particles; hidden_effect is Details
        // (no id required) and ignored by MobEffectInstance.equals.
        let hidden_fx = stack_with(
            "minecraft:potion",
            1,
            Some(
                r#"{"minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",duration:200,show_particles:false,hidden_effect:{amplifier:1b,duration:100}}]}}"#,
            ),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:potion_contents={custom_effects:[{id:"speed",duration:200,show_particles:false,show_icon:false}]}]"#
            ),
            &hidden_fx
        ));
        assert!(!stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:potion_contents={custom_effects:[{id:"speed",duration:200,show_particles:false,show_icon:true}]}]"#
            ),
            &hidden_fx
        ));
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:potion_contents={custom_effects:[{id:"speed",duration:200,show_particles:false,hidden_effect:{amplifier:3b,duration:50}}]}]"#
            ),
            &hidden_fx
        ));

        // Unknown record fields are ignored, while malformed known fields fail equality.
        let cons = stack_with("minecraft:stone", 1, Some(r#"{"minecraft:consumable":{}}"#));
        assert!(stack_matches_in(
            &env,
            &pred(r#"[minecraft:consumable={animation:"eat",unknown:1}]"#),
            &cons
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:consumable={animation:1}]"),
            &cons
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:potion_contents={potion:1}]"),
            &potion
        ));

        // Decoded text component equality across string, object, and list forms on
        // written_book_content pages, custom_name, item_name, and lore.
        let book_list_page = stack_with(
            "minecraft:written_book",
            1,
            Some(
                r#"{"minecraft:written_book_content":{title:"Tales",author:"Alex",pages:[["Page 1"],[{text:"Hi",color:"red",bold:true},"!"]]}}"#,
            ),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r##"[minecraft:written_book_content~{pages:{contains:["Page 1",{text:"Hi",color:"#ff5555",bold:1b,extra:["!"]}]}}]"##
            ),
            &book_list_page
        ));
        assert!(stack_matches_in(
            &env,
            &pred(r#"[minecraft:written_book_content~{pages:{contains:[["Page 1"]]}}]"#),
            &book_list_page
        ));
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:written_book_content={title:"Tales",author:"Alex",pages:[{type:"text",text:"Page 1",extra:[]},{text:"Hi",color:"red",bold:true,extra:["!"]}]}]"#
            ),
            &book_list_page
        ));
        let named = stack_with(
            "minecraft:stone",
            1,
            Some(
                r#"{"minecraft:custom_name":["Page 1"],"minecraft:item_name":["Blade"],"minecraft:lore":[["Line 1"],[{text:"A",italic:false},"B"]]}"#,
            ),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:custom_name="Page 1",minecraft:item_name={text:"Blade"},minecraft:lore=["Line 1",{text:"A",italic:0b,extra:["B"]}]]"#
            ),
            &named
        ));

        // Inline armor trim holders (vanilla 26.3) match identically across decoded forms.
        let inline_trim = stack_with(
            "minecraft:diamond_sword",
            1,
            Some(
                r#"{"minecraft:trim":{material:{palette_id:"minecraft:gold",description:"Inline material"},pattern:{asset_id:"minecraft:coast",description:"Inline pattern",decal:0b}}}"#,
            ),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:trim={material:{palette_id:"gold",description:["Inline material"]},pattern:{asset_id:"coast",description:{text:"Inline pattern"}}}]"#
            ),
            &inline_trim
        ));
        assert!(!stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:trim={material:{palette_id:"gold",description:"Inline material"},pattern:{asset_id:"coast",description:"Inline pattern",decal:true}}]"#
            ),
            &inline_trim
        ));
        let inline_trim_num_decal = stack_with(
            "minecraft:diamond_sword",
            1,
            Some(
                r#"{"minecraft:trim":{material:{palette_id:"minecraft:gold",description:"Inline material"},pattern:{asset_id:"minecraft:coast",description:"Inline pattern",decal:1}}}"#,
            ),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:trim={material:{palette_id:"gold",description:"Inline material"},pattern:{asset_id:"coast",description:"Inline pattern",decal:true}}]"#
            ),
            &inline_trim_num_decal
        ));
        assert!(!stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:trim={material:{palette_id:"gold",description:"Inline material"},pattern:{asset_id:"coast",description:"Inline pattern",decal:false}}]"#
            ),
            &inline_trim_num_decal
        ));

        // 26.3 compound pot_decorations with ItemStackTemplate sides.
        let pot = stack_with(
            "minecraft:stone",
            1,
            Some(r#"{"minecraft:pot_decorations":{back:{id:"minecraft:brick"}}}"#),
        );
        assert!(stack_matches_in(
            &env,
            &pred(r#"[minecraft:pot_decorations={back:{id:"brick",count:1}}]"#),
            &pot
        ));
        assert!(!stack_matches_in(
            &env,
            &pred("[minecraft:pot_decorations={}]"),
            &pot
        ));

        // Firework explosion color byte/long arrays survive stack decode and match `=`.
        let byte_array_star = stack_with(
            "minecraft:firework_star",
            1,
            Some(
                r#"{"minecraft:firework_explosion":{shape:"star",colors:[B;1b,-1b],fade_colors:[L;2L]}}"#,
            ),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:firework_explosion={shape:"star",colors:[B;1b,-1b],fade_colors:[L;2L]}]"#
            ),
            &byte_array_star
        ));
        assert!(stack_matches_in(
            &env,
            &pred(r#"[minecraft:firework_explosion={shape:"star",colors:[1,-1],fade_colors:[2]}]"#),
            &byte_array_star
        ));

        // Firework explosion numeric list colors (`[1.0f]`) and float boolean flags (`has_trail:1.0f`).
        let float_star = stack_with(
            "minecraft:firework_star",
            1,
            Some(
                r#"{"minecraft:firework_explosion":{shape:"star",colors:[1.0f],fade_colors:[2.0d],has_trail:1.0f,has_twinkle:1}}"#,
            ),
        );
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:firework_explosion={shape:"star",colors:[1],fade_colors:[2],has_trail:true,has_twinkle:true}]"#
            ),
            &float_star
        ));
        assert!(stack_matches_in(
            &env,
            &pred(
                r#"[minecraft:firework_explosion~{shape:"star",has_trail:true,has_twinkle:true}]"#
            ),
            &float_star
        ));
    }

    #[test]
    fn bare_tilde_sub_predicates_match_any_stack() {
        let items = test_items();
        let registries = Registries::default();
        let no_tags = |_: &str, _: &str| Vec::new();
        let env = PredicateEnv {
            items: &items,
            registries: &registries,
            tag_lookup: &no_tags,
        };
        let plain_stone = stack_with("minecraft:stone", 1, None);
        let plain_sword = stack_with("minecraft:diamond_sword", 1, None);
        let plain_rocket = stack_with("minecraft:firework_rocket", 1, None);
        for (p, stack) in [
            ("[minecraft:custom_data~]", &plain_stone),
            ("[minecraft:enchantments~]", &plain_stone),
            ("[minecraft:damage~]", &plain_sword),
            ("[minecraft:damage~]", &plain_stone),
            ("[minecraft:container~]", &plain_stone),
            ("[minecraft:fireworks~]", &plain_stone),
            ("[minecraft:fireworks~]", &plain_rocket),
        ] {
            assert!(stack_matches_in(&env, &pred(p), stack), "{p}");
        }
        assert!(!stack_matches_in(
            &env,
            &pred("[!minecraft:damage~]"),
            &plain_sword
        ));
    }
}
