use super::*;

/// `WrittenBookContent.CODEC`: the title and author as `Filterable` values,
/// the pages (each `{raw: component}`), the generation when it is not 0 and
/// the resolved flag when it is set.
pub(super) fn written_book_tag(w: &WrittenBook) -> Tag {
    // Filterable values are saved as {raw: ..}.
    let raw = |t: Tag, filtered: Option<Tag>| {
        Tag::compound(
            [("raw", t)]
                .into_iter()
                .chain(filtered.map(|f| ("filtered", f))),
        )
    };
    let text = |s: &str| Tag::String(s.into());
    let pages = w
        .pages
        .iter()
        .enumerate()
        .map(|(i, page)| {
            let tag = if w.page_tags.len() == w.pages.len() {
                w.page_tags[i].clone()
            } else {
                text(page)
            };
            raw(tag, w.pages_filtered.get(i).cloned().flatten())
        })
        .collect();
    let mut fields = vec![
        (
            "title",
            raw(text(&w.title), w.title_filtered.as_deref().map(text)),
        ),
        ("author", Tag::String(w.author.as_str().into())),
    ];
    // `optionalFieldOf("pages", List.of())`: no pages, no field.
    if !w.pages.is_empty() {
        fields.push(("pages", Tag::List(pages)));
    }
    if w.generation != 0 {
        fields.push(("generation", Tag::Int(i32::from(w.generation))));
    }
    if w.resolved {
        fields.push(("resolved", Tag::Byte(1)));
    }
    Tag::compound(fields)
}

/// `WrittenBookContent` from its component: the title and author (a
/// `Filterable`'s raw text), the generation and the pages, whose component
/// tags are kept apart from their plain text for click events.
pub(super) fn written_book_from_tag(b: &Tag) -> WrittenBook {
    let mut pages = Vec::new();
    let mut page_tags = Vec::new();
    let mut pages_filtered = Vec::new();
    if let Some(Tag::List(entries)) = b.get("pages") {
        for page in entries {
            if let Some(text) = filterable_text(page) {
                pages.push(text);
                page_tags.push(plain_component(page.get("raw").unwrap_or(page)));
                pages_filtered.push(page.get("filtered").map(plain_component));
            }
        }
    }
    if pages_filtered.iter().all(Option::is_none) {
        pages_filtered = Vec::new();
    }
    WrittenBook {
        title: b.get("title").and_then(filterable_text).unwrap_or_default(),
        title_filtered: b
            .get("title")
            .and_then(|t| t.get("filtered"))
            .and_then(string),
        author: b.get("author").and_then(string).unwrap_or_default(),
        generation: b.get("generation").and_then(int).unwrap_or(0).clamp(0, 3) as u8,
        pages,
        page_tags,
        pages_filtered,
        resolved: b.get("resolved").and_then(component_bool).unwrap_or(false),
    }
}

/// `WrittenBookContent.resolvePage`: the page's component with its selectors
/// and scores replaced by the text they name, recursing into `extra` and
/// `with`, and into a `show_text` hover's contents
/// (`ComponentUtils.resolveStyle` resolves the hover's text too).
pub(super) fn resolve_page_tag(tag: &Tag, text: &mut impl FnMut(&Tag) -> Option<String>) -> Tag {
    // A component list resolves element by element (also inside a hover).
    if let Tag::List(list) = tag {
        return Tag::List(list.iter().map(|t| resolve_page_tag(t, text)).collect());
    }
    let Tag::Compound(c) = tag else {
        return tag.clone();
    };
    // A selector/score this node resolves to its text in place: its other
    // fields (style, siblings) stay and resolve below, as
    // `ComponentUtils.resolve` keeps the resolved component's style and
    // children.
    let mut out = c.clone();
    if let Some(resolved) = text(tag) {
        for key in ["selector", "score", "nbt"] {
            out.remove(&key.into());
        }
        out.insert("text".into(), Tag::String(resolved.as_str().into()));
    }
    for key in ["extra", "with"] {
        if let Some(Tag::List(list)) = out.get(&key.into()) {
            let list = list.iter().map(|t| resolve_page_tag(t, text)).collect();
            out.insert(key.into(), Tag::List(list));
        }
    }
    if let Some(hover) = out.get(&"hover_event".into()).cloned()
        && let Tag::Compound(mut hover) = hover
        && hover
            .get(&"action".into())
            .is_some_and(|a| a == &Tag::String("show_text".into()))
    {
        for key in ["value", "contents"] {
            if let Some(value) = hover.get(&key.into()).cloned() {
                hover.insert(key.into(), resolve_page_tag(&value, text));
            }
        }
        out.insert("hover_event".into(), Tag::Compound(hover));
    }
    Tag::Compound(out)
}

impl WrittenBook {
    /// `WrittenBookContent.resolve` and `markResolved`: every page's
    /// selectors and scores become their text, and the book is marked
    /// resolved. A page whose resolved text passes `WrittenBookContent`'s
    /// 32767-character limit (`resolvePage`) cancels the resolution, and the
    /// book is only marked resolved. True when the pages were rewritten.
    pub fn resolve(&mut self, mut text: impl FnMut(&Tag) -> Option<String>) -> bool {
        if self.resolved {
            return false;
        }
        self.resolved = true;
        if self.page_tags.len() != self.pages.len() {
            return false;
        }
        let mut pages = Vec::with_capacity(self.pages.len());
        let mut tags = Vec::with_capacity(self.page_tags.len());
        let mut resolve = |tag: &Tag| {
            let resolved = resolve_page_tag(tag, &mut text);
            let plain = horizon_client_core::component::name_text(&resolved).plain();
            (plain.chars().count() <= 32767).then_some((plain, resolved))
        };
        let mut filtered = self.pages_filtered.clone();
        for (page, tag) in self.page_tags.iter().enumerate() {
            let Some((plain, resolved)) = resolve(tag) else {
                return false;
            };
            pages.push(plain);
            tags.push(resolved);
            // `Filterable.resolve`: the filtered half resolves too.
            if let Some(Some(half)) = filtered.get_mut(page) {
                let Some((_, resolved)) = resolve(half) else {
                    return false;
                };
                *half = resolved;
            }
        }
        self.pages = pages;
        self.page_tags = tags;
        self.pages_filtered = filtered;
        true
    }
}

pub(super) fn filterable_text(t: &Tag) -> Option<String> {
    match t.get("raw") {
        Some(raw) => read_text(raw),
        None => read_text(t),
    }
}
/// `WritableBookContent`'s pages from its component: every `Filterable`
/// page's raw text and its filtered variant when it has one (a plain string
/// page, or `{raw: ..}` with no `filtered`, has none). Pages with no raw
/// text are dropped, with their filtered half.
pub(super) fn writable_pages_from_tag(b: &Tag) -> (Vec<String>, Vec<Option<String>>) {
    let Some(Tag::List(pages)) = b.get("pages") else {
        return (Vec::new(), Vec::new());
    };
    let pairs: Vec<(String, Option<String>)> = pages
        .iter()
        .filter_map(|p| {
            let raw = filterable_text(p)?;
            let filtered = p.get("filtered").and_then(read_text);
            Some((raw, filtered))
        })
        .collect();
    let filtered = normalized_writable_filtered(
        pairs.iter().map(|(_, filtered)| filtered.clone()).collect(),
        pairs.len(),
    );
    (pairs.into_iter().map(|(raw, _)| raw).collect(), filtered)
}
pub(super) fn read_text(t: &Tag) -> Option<String> {
    match t {
        Tag::String(s) => Some(s.to_string_lossy()),
        // A component's root `text` may be empty with the visible words in
        // `extra` (every legacy display name ViaVersion produces looks like
        // this), so flatten the whole component instead of reading one key.
        // ComponentSerialization.CODEC also takes a list (its first element
        // styling the rest), as servers behind ViaVersion send book pages.
        Tag::Compound(_) | Tag::List(_) => {
            Some(horizon_client_core::component::name_text(t).plain())
        }
        _ => None,
    }
}

/// `Component.tryCollapseToString`: `ComponentSerialization.CODEC` writes
/// plain text with no style and no siblings as a bare string.
pub(super) fn collapsed_text(tag: Tag) -> Tag {
    if let Tag::Compound(map) = &tag
        && let Some(Tag::String(text)) = tag.get("text")
        && map
            .iter()
            .all(|(key, value)| match key.to_string_lossy().as_str() {
                "text" => true,
                "type" => matches!(value, Tag::String(s) if s.to_string_lossy() == "text"),
                "extra" => matches!(value, Tag::List(l) if l.is_empty()),
                _ => false,
            })
    {
        return Tag::String(text.clone());
    }
    tag
}

/// A `FireworkExplosion` as vanilla's codec writes it (defaults omitted).
pub(super) fn explosion_tag(e: &crate::firework::FireworkExplosion) -> Tag {
    let colors = |c: &[u32]| Tag::List(c.iter().map(|c| Tag::Int(*c as i32)).collect());
    let mut fields = vec![("shape", Tag::String(e.shape.name().into()))];
    if !e.colors.is_empty() {
        fields.push(("colors", colors(&e.colors)));
    }
    if !e.fade.is_empty() {
        fields.push(("fade_colors", colors(&e.fade)));
    }
    if e.trail {
        fields.push(("has_trail", Tag::Byte(1)));
    }
    if e.twinkle {
        fields.push(("has_twinkle", Tag::Byte(1)));
    }
    Tag::compound(fields)
}
pub(super) fn explosion_from(e: &Tag) -> crate::firework::FireworkExplosion {
    let ints = |t: Option<&Tag>| match t {
        Some(Tag::IntArray(v)) => v.iter().map(|c| *c as u32).collect(),
        Some(Tag::ByteArray(v)) => v.iter().map(|&c| i32::from(c as i8) as u32).collect(),
        Some(Tag::LongArray(v)) => v.iter().map(|&c| c as i32 as u32).collect(),
        Some(Tag::List(v)) => v
            .iter()
            .filter_map(crate::properties::component_int)
            .map(|c| c as u32)
            .collect(),
        _ => Vec::new(),
    };
    crate::firework::FireworkExplosion {
        shape: crate::firework::FireworkShape::from_name(
            e.get("shape")
                .and_then(string)
                .as_deref()
                .map_or("small_ball", |s| s.strip_prefix("minecraft:").unwrap_or(s)),
        ),
        colors: ints(e.get("colors")),
        fade: ints(e.get("fade_colors")),
        trail: e.get("has_trail").and_then(component_bool).unwrap_or(false),
        twinkle: e
            .get("has_twinkle")
            .and_then(component_bool)
            .unwrap_or(false),
    }
}
/// An `ItemStackTemplate`: `{id, count?, components?}`. A live read keeps
/// the nested stack's spellings at every depth; only a saved read puts
/// them through the saved encoder's codec canonicalization.
pub(super) fn template_tag(stack: &ItemStack, disk: bool, live: bool) -> Tag {
    let mut entries = vec![("id", Tag::String((&*stack.item).into()))];
    if stack.count != 1 {
        entries.push(("count", Tag::Int(stack.count as i32)));
    }
    let components = if live {
        components_tag_inner(stack.damage, stack.data(), true, disk, true)
    } else {
        encode_saved_components(stack, disk)
    };
    if let Some(components) = components {
        entries.push(("components", components));
    }
    crate::item_nbt::encode_stack_id(&mut entries, stack.stack_id, disk);
    Tag::compound(entries)
}
/// `stack` as `ItemStackTemplate.CODEC` saves it.
pub(crate) fn saved_template(stack: &ItemStack) -> Tag {
    template_tag(stack, false, false)
}
/// The pot prototype's decorations: a brick on every side.
pub fn all_bricks(sides: &[Option<ItemStack>; 4]) -> bool {
    sides.iter().all(|s| {
        s.as_ref()
            .is_some_and(|s| &*s.item == "minecraft:brick" && s.count == 1 && s.extra.is_none())
    })
}
/// `ItemStackTemplate.MAP_CODEC` bounds nested counts independently of the
/// outer creative stack's (possibly modded) maximum.
pub const TEMPLATE_COUNTS: std::ops::RangeInclusive<i64> = 1..=99;

/// The components whose value is a compound of any shape: vanilla reads their JSON with
/// `JsonOps.convertTo`, which gives a number its smallest type.
pub(super) const RAW_COMPONENTS: [&str; 4] = [
    "custom_data",
    "entity_data",
    "block_entity_data",
    "bucket_entity_data",
];

/// One component's JSON as the NBT its codec reads. A codec takes a number of any type, so
/// numbers are plain ints, longs and doubles, except inside [`RAW_COMPONENTS`]: there `1` is a
/// byte and `0.5` a float, as in an ingredient that asks for the item.
pub fn component_json_to_tag(id: &str, value: &serde_json::Value) -> Tag {
    match (id.strip_prefix("minecraft:").unwrap_or(id), value) {
        // `TagParser.LENIENT_CODEC`: a compound, or the SNBT text of one.
        (raw, serde_json::Value::String(_)) if RAW_COMPONENTS.contains(&raw) => {
            horizon_world::loot::nbt_predicate_tag(value)
                .filter(|tag| matches!(tag, Tag::Compound(_)))
                .unwrap_or_else(|| item_json_to_tag(value))
        }
        (raw, _) if RAW_COMPONENTS.contains(&raw) => {
            horizon_core::json_nbt::json_to_tag(value).unwrap_or_else(|_| item_json_to_tag(value))
        }
        // `BeehiveBlockEntity.Occupant` names its bee's data as the component is named.
        ("bees", serde_json::Value::Array(bees)) => {
            Tag::List(bees.iter().map(components_json_to_tag).collect())
        }
        _ => item_json_to_tag(value),
    }
}

/// What a predicate's JSON for a component may be saved as: [`component_json_to_tag`], and the
/// plain ints and doubles that items made by earlier versions hold.
pub fn component_readings(id: &str, value: &serde_json::Value) -> Vec<Tag> {
    let typed = component_json_to_tag(id, value);
    let plain = horizon_client_core::scoreboard::json_to_tag(value);
    if typed == plain {
        vec![typed]
    } else {
        vec![typed, plain]
    }
}

/// The JSON of a patch of components as NBT: each is read by [`component_json_to_tag`].
pub fn components_json_to_tag(patch: &serde_json::Value) -> Tag {
    let serde_json::Value::Object(patch) = patch else {
        return item_json_to_tag(patch);
    };
    let read = |(id, value): (&String, _)| (id.as_str().into(), component_json_to_tag(id, value));
    Tag::Compound(patch.iter().map(read).collect())
}

/// The JSON of an item (a recipe's result), or of a component that may hold items, as NBT. Its
/// `components`, and a predicate's `predicates`, are read by [`components_json_to_tag`]. No other key
/// names a component, whatever it is called: a map's decorations have names of their own.
pub fn item_json_to_tag(v: &serde_json::Value) -> Tag {
    use serde_json::Value;
    match v {
        Value::Array(a) => Tag::List(a.iter().map(item_json_to_tag).collect()),
        Value::Object(o) => {
            let read = |(key, value): (&String, _)| {
                let tag = match key.as_str() {
                    "components" | "predicates" => components_json_to_tag(value),
                    _ => item_json_to_tag(value),
                };
                (key.as_str().into(), tag)
            };
            Tag::Compound(o.iter().map(read).collect())
        }
        plain => horizon_client_core::scoreboard::json_to_tag(plain),
    }
}

/// Decodes an `ItemStackTemplate` (an id string, or `{id, count, components}`), as
/// brewing outputs and `show_item` hover events carry it; `None` when it doesn't decode.
pub fn template_from(tag: &Tag) -> Option<ItemStack> {
    decode_template(tag, false)
}

#[cfg(test)]
thread_local! {
    pub(super) static TEMPLATE_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn decode_template(tag: &Tag, disk: bool) -> Option<ItemStack> {
    use horizon_world::datafix::dynamic::namespaced;

    #[cfg(test)]
    TEMPLATE_DECODES.set(TEMPLATE_DECODES.get() + 1);

    // A removed mod's item reads as the vanilla one it named, as a stack on its own does.
    let saved_id = |id: &str| {
        let id = namespaced(id);
        horizon_world::replaced_ids::item(&id).unwrap_or(id)
    };

    match tag {
        Tag::String(id) => Some(ItemStack::new(&saved_id(&id.to_string_lossy()), 1)),
        _ => {
            let id = saved_id(&tag.get("id").and_then(string)?);
            // `ItemStackTemplate.CODEC`: `count` is `ExtraCodecs.intRange(1, 99)`, so a
            // template outside it does not decode.
            let count = tag.get("count").and_then(int).unwrap_or(1);
            if !TEMPLATE_COUNTS.contains(&count) {
                return None;
            }
            let (damage, extra) = decode_stack_components(&id, tag.get("components"), disk);
            Some(ItemStack {
                item: Arc::from(id.as_str()),
                count: count as u32,
                damage,
                extra,
                stack_id: crate::item_nbt::decode_stack_id(tag, disk),
            })
        }
    }
}
/// The stack a `show_item` hover event holds (`HoverEvent.ShowItem`): its
/// `{id, count?, components?}` object.
pub fn stack_from_hover(event: &serde_json::Value) -> Option<ItemStack> {
    template_from(&horizon_client_core::scoreboard::json_to_tag(event))
}
/// Sorted-key, type-annotated text of a tag (the differential harnesses
/// print the same form from the vanilla side).
pub fn canon_tag(tag: &Tag) -> String {
    fn list(out: &mut String, prefix: &str, items: impl Iterator<Item = String>) {
        out.push_str(prefix);
        out.push_str(&items.collect::<Vec<_>>().join(","));
        out.push(']');
    }
    fn go(tag: &Tag, out: &mut String) {
        use std::fmt::Write as _;
        match tag {
            Tag::End => {}
            Tag::Byte(v) => write!(out, "{v}b").unwrap(),
            Tag::Short(v) => write!(out, "{v}s").unwrap(),
            Tag::Int(v) => write!(out, "{v}").unwrap(),
            Tag::Long(v) => write!(out, "{v}L").unwrap(),
            Tag::Float(v) => write!(out, "{}f", f32::from_bits(*v)).unwrap(),
            Tag::Double(v) => write!(out, "{}d", f64::from_bits(*v)).unwrap(),
            Tag::String(s) => write!(
                out,
                "\"{}\"",
                s.to_string_lossy()
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
            )
            .unwrap(),
            Tag::ByteArray(v) => list(out, "[B;", v.iter().map(|b| (*b as i8).to_string())),
            Tag::IntArray(v) => list(out, "[I;", v.iter().map(i32::to_string)),
            Tag::LongArray(v) => list(out, "[L;", v.iter().map(i64::to_string)),
            Tag::List(items) => {
                out.push('[');
                for (i, t) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    go(t, out);
                }
                out.push(']');
            }
            Tag::Compound(map) => {
                let mut keys: Vec<(String, &Tag)> =
                    map.iter().map(|(k, v)| (k.to_string_lossy(), v)).collect();
                keys.sort_by(|a, b| a.0.cmp(&b.0));
                out.push('{');
                for (i, (k, v)) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&k);
                    out.push(':');
                    go(v, out);
                }
                out.push('}');
            }
        }
    }
    let mut out = String::new();
    go(tag, &mut out);
    out
}
/// `canon_tag` of a stack as `ItemStack.CODEC` writes it; "-" for none.
pub fn canon_stack(stack: Option<&ItemStack>) -> String {
    stack.map_or_else(
        || "-".to_owned(),
        |s| canon_tag(&crate::item_nbt::item_to_nbt(s)),
    )
}
/// The stack of an SNBT `ItemStack.CODEC` compound; None for "-".
pub fn parse_stack(snbt: &str) -> Result<Option<ItemStack>, String> {
    if snbt == "-" {
        return Ok(None);
    }
    let (tag, _) = horizon_core::nbt::parse_snbt(snbt)?;
    Ok(crate::item_nbt::item_from_nbt(&tag))
}
/// `parse_stack` against the owning game's item prototypes (`item_from_nbt_in`).
pub fn parse_stack_in(
    snbt: &str,
    prototypes: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> Result<Option<ItemStack>, String> {
    if snbt == "-" {
        return Ok(None);
    }
    let (tag, _) = horizon_core::nbt::parse_snbt(snbt)?;
    Ok(crate::item_nbt::item_from_nbt_in(&tag, prototypes))
}
