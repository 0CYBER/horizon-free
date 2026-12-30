//! Loot item modifiers (`Context::modify`, `Context::run`) and enchantment helpers.
use super::*;

/// A generated stack as an `ItemStackTemplate` tag, for the container
/// components `set_contents`/`modify_contents` carry: the modelled fields
/// in their saved component forms, then the stack's component patch in
/// order over them ([`LootStack::patch`]).
pub(super) fn loot_stack_template(stack: &LootStack) -> Tag {
    let components = stack.patch();
    let mut fields = vec![("id", Tag::String(stack.item.as_str().into()))];
    if stack.count != 1 {
        fields.push(("count", Tag::Int(stack.count)));
    }
    if !components.is_empty() {
        fields.push(("components", Tag::Compound(components)));
    }
    Tag::compound(fields)
}

/// The container component tag for `contents` under `component`: slot
/// entries for `container`, bare templates for the bundle and charged
/// projectiles.
pub(super) fn container_contents_tag(
    component: &str,
    contents: &[LootStack],
    template: impl Fn(&LootStack) -> Tag,
) -> Tag {
    if component == "minecraft:container" {
        Tag::List(
            contents
                .iter()
                .enumerate()
                .map(|(i, s)| Tag::compound([("slot", Tag::Int(i as i32)), ("item", template(s))]))
                .collect(),
        )
    } else {
        Tag::List(contents.iter().map(template).collect())
    }
}

/// A JSON number read by an int codec (`Number.intValue`): `3.0`, which
/// 1.21.1 mods write for rolls and counts, is 3.
pub(super) fn int_value(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
}

/// `MobEffect.isInstantaneous`.
pub(super) fn is_instantaneous(effect: &str) -> bool {
    matches!(
        effect,
        "minecraft:saturation" | "minecraft:instant_health" | "minecraft:instant_damage"
    )
}
/// The level of one enchantment on a stack (its `enchantments` component).
pub(super) fn item_level(stack: &LootStack, enchantment: &str) -> i32 {
    stack
        .enchantments
        .iter()
        .find(|(n, _)| n == enchantment)
        .map_or(0, |(_, l)| *l)
}

/// EnchantmentHelper's weighted selection over the eligible registry
/// entries (`WeightedRandom.getRandomItem`): the long total is checked
/// before any draw -- over `i32::MAX` `getTotalWeight` throws, and a
/// negative total throws in `getRandomItem`. Horizon has no exception to
/// propagate, so those cases return `Err(InvalidBound)` with zero draws
/// consumed and the caller aborts the roll (see `Context::thrown`).
pub(super) fn weighted_enchantment(
    data: &LootData,
    random: &mut impl RandomSource,
    list: &[(usize, i32)],
) -> Result<Option<(usize, i32)>, InvalidBound> {
    let total: i64 = list
        .iter()
        .map(|&(i, _)| i64::from(data.enchantments[i].weight))
        .sum();
    if total < 0 || total > i64::from(i32::MAX) {
        return Err(InvalidBound);
    }
    if total == 0 {
        return Ok(None);
    }
    let mut selection = i64::from(random.next_int_bound(total as i32)?);
    for &entry in list {
        selection -= i64::from(data.enchantments[entry.0].weight);
        if selection < 0 {
            return Ok(Some(entry));
        }
    }
    Ok(None)
}

impl<'a, R: RandomSource> Context<'a, '_, R> {
    /// An item modifier (typed object, inline list or registry reference).
    /// Once the roll has thrown (`Context::thrown`), no further modifier
    /// in the chain draws: vanilla's exception unwinds straight out, so
    /// the random stays exactly where the throw left it.
    pub(super) fn modify(&mut self, m: &Value, stack: LootStack) -> LootStack {
        // A skipped modifier leaves the stack as it came.
        let Some(_level) = nesting::enter() else {
            return stack;
        };
        if self.thrown {
            return stack;
        }
        let data = self.data;
        match m {
            Value::Null => stack,
            Value::Array(list) => list.iter().fold(stack, |s, f| self.modify(f, s)),
            // `HolderSet`: a tag, one function or a list.
            Value::String(_) => {
                let mut stack = stack;
                for (id, f) in data.named_modifiers(m) {
                    if let Some(_active) = nesting::follow("modifier", &id) {
                        stack = self.modify(f, stack);
                    }
                }
                stack
            }
            Value::Object(_) => {
                if !m["condition"].is_null() && !self.condition(&m["condition"]) {
                    return stack;
                }
                self.run(m, stack)
            }
            _ => stack,
        }
    }
    pub(super) fn run(&mut self, f: &Value, mut stack: LootStack) -> LootStack {
        let data = self.data;
        match &*full(f["type"].as_str().unwrap_or("")) {
            "minecraft:sequence" => stack = self.modify(&f["functions"], stack),
            "minecraft:set_count" => {
                let base = if f["add"].as_bool() == Some(true) {
                    stack.get_count()
                } else {
                    0
                };
                stack.count = base + self.int(&f["count"]);
            }
            "minecraft:limit_count" => {
                stack.count = limited_count(&f["limit"], stack.get_count(), |v| self.int(v));
            }
            "minecraft:set_damage" => {
                let read = |id| data.component(&stack, id);
                let number = |id| read(id).as_ref().and_then(int_of).map(|n| n as i32);
                // `ItemStack.isDamageableItem`
                if let (Some(max), Some(damage), None) = (
                    number("minecraft:max_damage").filter(|max| *max > 0),
                    number("minecraft:damage"),
                    read("minecraft:unbreakable"),
                ) {
                    let base = if f["add"].as_bool() == Some(true) {
                        1. - damage.clamp(0, max) as f32 / max as f32
                    } else {
                        0.
                    };
                    let pct = 1. - (self.float(&f["damage"]) + base).clamp(0., 1.);
                    let damage = (pct * max as f32).floor() as i32;
                    data.set_number(&mut stack, "minecraft:damage", damage);
                }
            }
            "minecraft:enchant_randomly" => {
                let book = stack.is("minecraft:book");
                let check = !book && f["only_compatible"].as_bool().unwrap_or(true);
                let options: Vec<usize> = match f.get("options") {
                    Some(o) => data
                        .holder_set("enchantment", o)
                        .iter()
                        .filter_map(|n| data.enchantments.iter().position(|e| &e.name == n))
                        .collect(),
                    None => (0..data.enchantments.len()).collect(),
                };
                let options: Vec<usize> = options
                    .into_iter()
                    .filter(|&i| {
                        !check || data.supports_enchantment(stack.item(), &data.enchantments[i])
                    })
                    .collect();
                if !options.is_empty() {
                    let pick = self
                        .random
                        .next_int_bound(options.len() as i32)
                        .unwrap_or(0) as usize;
                    let e = &data.enchantments[options[pick]];
                    let level = next_int(self.random, 1, e.max_level);
                    // A new book: the count and components don't carry over.
                    if book {
                        stack = LootStack::new("minecraft:enchanted_book");
                    }
                    if stack.own_enchantments() {
                        upgrade(&mut stack, &e.name, level);
                    }
                }
            }
            "minecraft:enchant_with_levels" => {
                let cost = self.int(&f["levels"]);
                let source: Vec<usize> = match f.get("options") {
                    Some(o) => data
                        .holder_set("enchantment", o)
                        .iter()
                        .filter_map(|n| data.enchantments.iter().position(|e| &e.name == n))
                        .collect(),
                    None => (0..data.enchantments.len()).collect(),
                };
                let chosen = self.select_enchantments(stack.item(), cost, &source);
                if stack.is("minecraft:book") {
                    stack = LootStack::new("minecraft:enchanted_book");
                }
                if stack.own_enchantments() {
                    for (i, level) in chosen {
                        upgrade(&mut stack, &data.enchantments[i].name, level);
                    }
                }
            }
            "minecraft:set_enchantments" => {
                // Without the field the codec's map is empty, but a book still turns.
                if stack.is("minecraft:book") {
                    data.transmute(&mut stack, "minecraft:enchanted_book");
                }
                let none = serde_json::Map::new();
                set_enchantments(
                    &mut stack,
                    f["enchantments"].as_object().unwrap_or(&none),
                    f["add"].as_bool().unwrap_or(false),
                    |value| self.int(value),
                );
            }
            "minecraft:set_potion" => {
                if let Some(id) = f["id"].as_str() {
                    stack.set_potion(loot_id(id));
                }
            }
            "minecraft:set_stew_effect" => {
                let effects = f["effects"].as_array().cloned().unwrap_or_default();
                if stack.is("minecraft:suspicious_stew") && !effects.is_empty() {
                    let pick = self
                        .random
                        .next_int_bound(effects.len() as i32)
                        .unwrap_or(0) as usize;
                    let effect = &loot_id(effects[pick]["type"].as_str().unwrap_or(""));
                    let mut duration = self.int(&effects[pick]["duration"]);
                    // Seconds, unless the effect is instantaneous.
                    if !is_instantaneous(effect) {
                        duration *= 20;
                    }
                    // SuspiciousStewEffects.withEffectAdded
                    stack.own_stew_effects();
                    stack.stew_effects.push((effect.to_owned(), duration));
                }
            }
            "minecraft:set_ominous_bottle_amplifier" => {
                let amplifier = self.int(&f["amplifier"]).clamp(0, 4);
                data.set_number(&mut stack, "minecraft:ominous_bottle_amplifier", amplifier);
            }
            // SetInstrumentFunction: `options.getRandomElement(random)` becomes the item's
            // `instrument` component (a goat horn's tune).
            "minecraft:set_instrument" => {
                let options = data.holder_set("instrument", &f["options"]);
                if !options.is_empty() {
                    let pick = self
                        .random
                        .next_int_bound(options.len() as i32)
                        .unwrap_or(0) as usize;
                    let instrument = Tag::String(options[pick].as_str().into());
                    data.set_component(&mut stack, "minecraft:instrument", instrument);
                }
            }
            // ToggleTooltips: each named component keeps or loses its tooltip
            // line; the `minecraft:tooltip_display` component carries the
            // hidden ids (and a `hide_tooltip` an earlier function set). The
            // item layer reads the component for its tooltip
            // (`item_tooltip::TooltipDisplay`), so the ids are kept as given.
            "minecraft:toggle_tooltips" => {
                let id = "minecraft:tooltip_display";
                let mut display = data.compound(&stack, id);
                let mut hidden = match display.remove(&"hidden_components".into()) {
                    Some(Tag::List(values)) => values,
                    _ => Vec::new(),
                };
                for (component, shown) in f["toggles"].as_object().into_iter().flatten() {
                    let component = loot_id(component);
                    hidden.retain(|h| !tag_str(h).is_some_and(|h| loot_id(&h) == component));
                    if shown.as_bool() == Some(false) {
                        hidden.push(Tag::String(component.as_str().into()));
                    }
                }
                if !hidden.is_empty() {
                    display.insert("hidden_components".into(), Tag::List(hidden));
                }
                data.set_component(&mut stack, id, Tag::Compound(display));
            }
            "minecraft:set_item" => {
                if let Some(item) = f["item"].as_str() {
                    data.transmute(&mut stack, &loot_id(item));
                }
            }
            // ExplorationMapFunction needs an origin; with one, the map is
            // taken as found here and the game runs the structure search
            // (it drops the map when nothing is found, as the filtered
            // map_id check after it would).
            "minecraft:exploration_map" => {
                stack.map = self.biome.is_some() && !stack.is_empty();
                if stack.map {
                    stack.exploration = Some(Box::new(ExplorationMap::from_json(f)));
                }
            }
            "minecraft:filtered" => {
                let branch = data.filtered_branch(f, &mut stack);
                stack = self.modify(branch, stack);
            }
            "minecraft:discard" => stack = LootStack::empty(),
            // SetCustomDataFunction: the function's compound merges into the
            // `minecraft:custom_data` component the stack already has, a
            // nested compound key by key and any other value replaced. The
            // item layer keeps the component in `other`, where the spawn egg,
            // bucket and block entity code read it.
            "minecraft:set_custom_data" => {
                let id = "minecraft:custom_data";
                // `TagParser.LENIENT_CODEC`: a compound or its SNBT text ("tag": "{a:1b}").
                let Some(Tag::Compound(tag)) = nbt_predicate_tag(&f["tag"]) else {
                    return stack;
                };
                let mut merged = data.compound(&stack, id);
                tag_merge_into(&mut merged, &tag);
                // `CustomData.update` removes a component it leaves empty.
                if merged.is_empty() {
                    data.remove_component(&mut stack, id);
                } else {
                    data.set_component(&mut stack, id, Tag::Compound(merged));
                }
            }
            "minecraft:enchanted_count_increase" => {
                let level = self.attacker_level(f["enchantment"].as_str().unwrap_or(""));
                if level != 0 {
                    let addition = level as f32 * self.float(&f["count"]);
                    // ItemStack.grow(Math.round(addition)): an int sum, so a mod's
                    // huge level wraps as in Java, and the stack is empty.
                    stack.count = stack
                        .get_count()
                        .wrapping_add((addition + 0.5).floor() as i32);
                    let limit = int_value(&f["limit"]).unwrap_or(0) as i32;
                    if limit > 0 && !stack.is_empty() && stack.count > limit {
                        stack.count = limit;
                    }
                }
            }
            "minecraft:furnace_smelt" => {
                if !stack.is_empty()
                    && let Some((_, result, count)) = data
                        .smelting
                        .iter()
                        .find(|(ingredient, _, _)| data.item_in(&stack.item, ingredient))
                {
                    let input = if f["use_input_count"].as_bool().unwrap_or(true) {
                        stack.count
                    } else {
                        1
                    };
                    let mut smelted = LootStack::new(result);
                    smelted.count = (input * count).min(data.facts(result).max_stack);
                    stack = smelted;
                }
            }
            // SetLoreFunction: the lines, each a text component, go through
            // the function's `ListOperation` over the `minecraft:lore`
            // component the stack already has. The item layer reads that
            // component back for the tooltip (`item_tooltip::lore_texts`), so
            // the lines are kept as written; the `resolutionContext` selectors
            // are not modelled.
            "minecraft:set_lore" => {
                let id = "minecraft:lore";
                let old = data.list(&stack, id);
                let mut spec = f.clone();
                spec["values"] = f["lore"].clone();
                // `ItemLore.MAX_LINES`
                let lines = list_operation_capped(&spec, old, 256, |v| {
                    horizon_core::json_nbt::json_to_tag(v).unwrap_or(Tag::String("".into()))
                });
                data.set_component(&mut stack, id, Tag::List(lines));
            }
            // SetNameFunction: the component the target names (custom_name by
            // default). The entity-resolved selectors and scores are not
            // modelled; no table uses `entity`.
            "minecraft:set_name" if !f["name"].is_null() => {
                let target = f["target"].as_str().unwrap_or("custom_name");
                let id = format!("minecraft:{target}");
                stack.unpatch(&id);
                let name = json_tag(&f["name"]);
                if !name.is_some_and(|name| data.is_default(&stack.item, &id, &name)) {
                    stack.names.push((id, f["name"].clone()));
                }
            }
            // SetCustomModelDataFunction: the model data's four lists, each
            // by a `ListOperation` over the component the stack already has.
            // Floats and colours come from number providers (drawn with the
            // loot random), flags and strings as they are written.
            "minecraft:set_custom_model_data" => {
                let id = "minecraft:custom_model_data";
                let mut content = data.compound(&stack, id);
                for key in ["floats", "flags", "strings", "colors"] {
                    if !f[key].is_object() {
                        continue;
                    }
                    // NbtOps.getStream also reads numeric arrays from saved components.
                    let old = crate::datafix::dynamic::stream(content.get(&key.into()))
                        .into_iter()
                        .map(
                            |value| match (key, crate::datafix::dynamic::as_number(&value)) {
                                ("floats", Some(v)) => Tag::Float(v.float_value().to_bits()),
                                ("flags", Some(v)) => Tag::Byte(i8::from(v.byte_value() != 0)),
                                ("colors", Some(v)) => Tag::Int(v.int_value()),
                                _ => value,
                            },
                        )
                        .collect();
                    let list = list_operation(&f[key], old, |v| match key {
                        "floats" => Tag::Float(self.float(v).to_bits()),
                        "flags" => Tag::Byte(i8::from(v.as_bool().unwrap_or(false))),
                        "strings" => Tag::String(v.as_str().unwrap_or_default().into()),
                        // COLOR_PROVIDER_CODEC accepts an RGB triple as well as an int provider.
                        _ if v.is_array() => Tag::Int(
                            json_tag(v)
                                .and_then(|v| horizon_core::color::rgb_color_from_tag(&v))
                                .unwrap_or(0),
                        ),
                        _ => Tag::Int(self.int(v)),
                    });
                    content.insert(key.into(), Tag::List(list));
                }
                data.set_component(&mut stack, id, Tag::Compound(content));
            }
            // SetBannerPatternFunction: the layers a banner or shield gets,
            // replacing the component's own list or added to its end
            // (`BannerPatternLayers.Builder.addAll` twice). A layer is a
            // pattern id and a dye name, so the list is kept as it came.
            "minecraft:set_banner_pattern" => {
                let id = "minecraft:banner_patterns";
                let Ok(Tag::List(layers)) = horizon_core::json_nbt::json_to_tag(&f["patterns"])
                else {
                    return stack;
                };
                let layers = if f["append"].as_bool() == Some(true) {
                    data.list(&stack, id).into_iter().chain(layers).collect()
                } else {
                    layers
                };
                data.set_component(&mut stack, id, Tag::List(layers));
            }
            // SetBookCoverFunction: the written book's title, author and
            // generation, kept over the component the stack already carries (an
            // earlier function's) with its pages and resolved flag. The title is
            // a `Filterable` (raw text, filtered when a server filtered it), so
            // it is kept as it came; a non-book item takes the component too, as
            // any component may sit on any stack. A stack without the component
            // starts from `WrittenBookContent.EMPTY`: a blank title and author,
            // already resolved.
            "minecraft:set_book_cover" => {
                let id = "minecraft:written_book_content";
                let mut content = data.compound(&stack, id);
                if data.component(&stack, id).is_none() {
                    let blank = Tag::String("".into());
                    content.insert("title".into(), Tag::compound([("raw", blank.clone())]));
                    content.insert("author".into(), blank);
                    content.insert("resolved".into(), Tag::Byte(1));
                }
                {
                    let map = &mut content;
                    for field in ["title", "author"] {
                        if let Some(value) = f.get(field)
                            && let Ok(tag) = horizon_core::json_nbt::json_to_tag(value)
                        {
                            map.insert(field.into(), tag);
                        }
                    }
                    // `WrittenBookContent`'s generation is 0 to 3; the codec
                    // refuses the rest, so a table that asks for more is clamped
                    // as the item's own parse does.
                    if let Some(generation) = f["generation"].as_i64() {
                        map.insert("generation".into(), Tag::Int(generation.clamp(0, 3) as i32));
                    }
                }
                data.set_component(&mut stack, id, Tag::Compound(content));
            }
            // SetWrittenBookPagesFunction: the pages go through the function's
            // `ListOperation` over the written book content the stack already
            // has, keeping its title, author and generation. The item layer
            // reads the content into the book's fields
            // (`item_data::written_book_from_tag`).
            "minecraft:set_written_book_pages" => {
                let id = "minecraft:written_book_content";
                let mut content = data.compound(&stack, id);
                let old = match content.remove(&"pages".into()) {
                    Some(Tag::List(values)) => values,
                    _ => Vec::new(),
                };
                let mut spec = f.clone();
                spec["values"] = f["pages"].clone();
                let pages = list_operation(&spec, old, |v| {
                    horizon_core::json_nbt::json_to_tag(v).unwrap_or(Tag::String("".into()))
                });
                // WrittenBookContent.withReplacedPages resolves the new pages on first read.
                content.remove(&"resolved".into());
                content.insert("pages".into(), Tag::List(pages));
                data.set_component(&mut stack, id, Tag::Compound(content));
            }
            // SetWritableBookPagesFunction: the pages go through the
            // function's `ListOperation` over the writable book content the
            // stack already has (`WritableBookContent.EMPTY` when it has
            // none), keeping the stack's other components. The item layer
            // reads the content into the book's editable pages
            // (`item_data::decode_components` -> `writable_pages`).
            "minecraft:set_writable_book_pages" => {
                let id = "minecraft:writable_book_content";
                let mut content = data.compound(&stack, id);
                let old = match content.remove(&"pages".into()) {
                    Some(Tag::List(values)) => values,
                    _ => Vec::new(),
                };
                let mut spec = f.clone();
                spec["values"] = f["pages"].clone();
                // `WritableBookContent.MAX_PAGES`: the page codec limits the
                // replacement list, and append or insert past 100 is ignored.
                let pages = list_operation_capped(&spec, old, 100, |v| {
                    horizon_core::json_nbt::json_to_tag(v).unwrap_or(Tag::String("".into()))
                });
                content.insert("pages".into(), Tag::List(pages));
                data.set_component(&mut stack, id, Tag::Compound(content));
            }
            // SetAttributesFunction: each modifier's slot is picked from
            // its groups, then its amount drawn, in order
            // (`updateModifiers`); `replace` (default true) starts from
            // no modifiers, otherwise from the stack's effective ones
            // (its own component, else its item type's defaults).
            "minecraft:set_attributes" => {
                let mut additions: Vec<AttributeAddition> = Vec::new();
                for m in f["modifiers"].as_array().into_iter().flatten() {
                    let slots: Vec<String> = match &m["slot"] {
                        Value::String(s) => vec![s.clone()],
                        Value::Array(list) => list
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect(),
                        _ => vec!["any".to_owned()],
                    };
                    if slots.is_empty() {
                        continue;
                    }
                    let slot = slots
                        [self.random.next_int_bound(slots.len() as i32).unwrap_or(0) as usize]
                        .clone();
                    let amount = self.float(&m["amount"]);
                    additions.push((
                        loot_id(m["id"].as_str().unwrap_or("")),
                        loot_id(m["attribute"].as_str().unwrap_or("")),
                        m["operation"].as_str().unwrap_or("add_value").to_owned(),
                        f64::from(amount),
                        slot,
                    ));
                }
                let id = "minecraft:attribute_modifiers";
                let seed = data.component(&stack, id);
                let tag = attribute_modifiers_tag(
                    &seed.as_ref().map_or_else(Vec::new, attribute_rows_from_tag),
                    f["replace"].as_bool().unwrap_or(true),
                    &additions,
                );
                data.set_component(&mut stack, id, tag);
            }
            // CopyNameFunction: the source Nameable's custom name becomes
            // the stack's `custom_name` (an unnamed source clears it, as
            // `ItemStack.set(type, null)` does); a source the context does
            // not carry leaves the stack alone.
            "minecraft:copy_name" => {
                let source = f["source"].as_str().unwrap_or("");
                let name: Option<Option<Tag>> = if source == "block_entity" {
                    current_native_loot_place().and_then(|place| {
                        let named =
                            place.block_entity.is_some() || place.block_entity_components.is_some();
                        named.then(|| {
                            place
                                .block_entity_components
                                .as_ref()
                                .and_then(|c| c.get("minecraft:custom_name").cloned())
                                .or_else(|| {
                                    place
                                        .block_entity
                                        .as_ref()
                                        .and_then(|be| be.get("CustomName").cloned())
                                })
                        })
                    })
                } else {
                    self.target(source).map(|e| e.custom_name.clone())
                };
                if let Some(name) = name {
                    match name {
                        Some(name) => data.set_component(&mut stack, "minecraft:custom_name", name),
                        None => data.remove_component(&mut stack, "minecraft:custom_name"),
                    }
                }
            }
            // CopyCustomDataFunction: the provider's tag (the block
            // entity's saved tag, or the entity's carried save) copied
            // into `custom_data` by the operations. Command storage is
            // not carried into loot contexts, so that provider reads as
            // absent here.
            "minecraft:copy_custom_data" => {
                let provider = &f["source"];
                let target = provider["target"].as_str().unwrap_or("");
                let source_tag: Option<Tag> = match provider["type"].as_str().unwrap_or("") {
                    "minecraft:context" | "context" => {
                        if target == "block_entity" {
                            current_native_loot_place().and_then(|p| p.block_entity.clone())
                        } else {
                            self.target(target).and_then(|e| e.nbt.clone())
                        }
                    }
                    _ => None,
                };
                if let Some(source_tag) = source_tag {
                    let id = "minecraft:custom_data";
                    let mut copied = data.compound(&stack, id);
                    if apply_copy_ops(&mut copied, &source_tag, &f["ops"]) {
                        data.set_component(&mut stack, id, Tag::Compound(copied));
                    }
                }
            }
            // SetContainerContents: the entries roll into the named
            // container component of the output stack, replacing what it
            // held (`ContainerComponentManipulator.setContents`).
            "minecraft:set_contents" => {
                let component = loot_id(f["component"].as_str().unwrap_or(""));
                if !stack.is_empty()
                    && matches!(
                        component.as_str(),
                        "minecraft:container"
                            | "minecraft:bundle_contents"
                            | "minecraft:charged_projectiles"
                    )
                {
                    let mut contents: Vec<LootStack> = Vec::new();
                    for entry in f["entries"].as_array().into_iter().flatten() {
                        self.contents_entry(entry, &mut contents);
                        if self.thrown {
                            break;
                        }
                    }
                    contents.retain(|s| !s.is_empty());
                    let tag = container_contents_tag(&component, &contents, loot_stack_template);
                    data.set_component(&mut stack, &component, tag);
                }
            }
            // ModifyContainerContents: the modifier runs over each stack
            // the named container component already holds
            // (`ContainerComponentManipulator.modifyItems`): no component,
            // no work; empty contents skip the modifier, each result is
            // limited to its max stack size, and container slots keep
            // their indices (`ItemContainerContents.fromItems`: empties
            // are holes, only the trailing end is trimmed).
            "minecraft:modify_contents" => {
                let component = loot_id(f["component"].as_str().unwrap_or(""));
                if !stack.is_empty()
                    && matches!(
                        component.as_str(),
                        "minecraft:container"
                            | "minecraft:bundle_contents"
                            | "minecraft:charged_projectiles"
                    )
                {
                    let existing = data.component(&stack, &component);
                    if let Some(Tag::List(entries)) = &existing {
                        let mut slots: Vec<(Option<i32>, LootStack)> = Vec::new();
                        for entry in entries {
                            let (slot, template) = if component == "minecraft:container" {
                                (
                                    match entry.get("slot") {
                                        Some(Tag::Int(slot)) => Some(*slot),
                                        Some(Tag::Short(slot)) => Some(i32::from(*slot)),
                                        Some(Tag::Byte(slot)) => Some(i32::from(*slot)),
                                        Some(Tag::Long(slot)) => Some(*slot as i32),
                                        _ => None,
                                    },
                                    entry.get("item"),
                                )
                            } else {
                                (None, Some(entry))
                            };
                            if let Some(inner) = template.and_then(|t| data.stack_from_template(t))
                            {
                                slots.push((slot, inner));
                            }
                        }
                        if component == "minecraft:container" {
                            slots.sort_by_key(|(slot, _)| slot.unwrap_or(i32::MAX));
                        }
                        let mut contents: Vec<LootStack> = Vec::new();
                        let mut tagged: Vec<Tag> = Vec::new();
                        for (slot, mut inner) in slots {
                            if inner.is_empty() {
                                continue;
                            }
                            inner = self.modify(&f["modifier"], inner);
                            if inner.is_empty() {
                                continue;
                            }
                            let max = data.stack_max(&inner);
                            if inner.count > max {
                                inner.count = max;
                            }
                            if component == "minecraft:container" {
                                tagged.push(Tag::compound([
                                    ("slot", Tag::Int(slot.unwrap_or(tagged.len() as i32))),
                                    ("item", loot_stack_template(&inner)),
                                ]));
                            }
                            contents.push(inner);
                        }
                        let tag = if component == "minecraft:container" {
                            Tag::List(tagged)
                        } else {
                            container_contents_tag(&component, &contents, loot_stack_template)
                        };
                        data.set_component(&mut stack, &component, tag);
                    }
                }
            }
            // SetContainerLootTable: the `container_loot` component (the
            // table id and its seed, omitted at zero as its codec omits it).
            "minecraft:set_loot_table" => {
                if !stack.is_empty() {
                    let mut fields = vec![(
                        "loot_table",
                        Tag::String(
                            loot_id(f["loot_table_id"].as_str().unwrap_or(""))
                                .as_str()
                                .into(),
                        ),
                    )];
                    if let Some(seed) = f["seed"].as_i64().filter(|s| *s != 0) {
                        fields.push(("seed", Tag::Long(seed)));
                    }
                    let id = "minecraft:container_loot";
                    data.set_component(&mut stack, id, Tag::compound(fields));
                }
            }
            // FillPlayerHead: a player head takes the target player's
            // profile (`ResolvableProfile.createResolved`).
            "minecraft:fill_player_head" => {
                if stack.is("minecraft:player_head") {
                    let name = f["entity"].as_str().unwrap_or("this");
                    if let Some(profile) = self.target(name).and_then(|e| e.profile.clone()) {
                        data.set_component(&mut stack, "minecraft:profile", profile);
                    }
                }
            }
            // SetFireworksFunction: the flight duration and the explosions
            // list operation over the `fireworks` component the stack
            // already has (the empty default when it has none).
            "minecraft:set_fireworks" => {
                let id = "minecraft:fireworks";
                let existing = data.component(&stack, id);
                let mut flight = 0i32;
                let mut explosions: Vec<Tag> = Vec::new();
                if let Some(tag) = &existing {
                    // `flight_duration` is an unsigned byte in vanilla's
                    // codec: a saved byte reads back through & 0xFF.
                    let duration = tag.get("flight_duration").and_then(unsigned_byte_of);
                    flight = duration.map_or(0, i32::from);
                    if let Some(Tag::List(list)) = tag.get("explosions") {
                        explosions = list.clone();
                    }
                }
                if let Some(duration) = f["flight_duration"].as_i64() {
                    flight = (duration & 0xFF) as i32;
                }
                if !f["explosions"].is_null() {
                    let spec = match &f["explosions"] {
                        Value::Array(_) => {
                            let mut map = serde_json::Map::new();
                            map.insert("values".to_owned(), f["explosions"].clone());
                            Value::Object(map)
                        }
                        other => other.clone(),
                    };
                    explosions = list_operation_capped(&spec, explosions, 256, |v| {
                        explosion_tag(&explosion_from_json(v))
                    });
                }
                let mut fields = Vec::new();
                if flight != 0 {
                    fields.push(("flight_duration", Tag::Byte(flight as i8)));
                }
                if !explosions.is_empty() {
                    fields.push(("explosions", Tag::List(explosions)));
                }
                data.set_component(&mut stack, id, Tag::compound(fields));
            }
            // SetFireworkExplosionFunction: the fields it names over the
            // `firework_explosion` component the stack already has (the
            // small-ball default when it has none).
            "minecraft:set_firework_explosion" => {
                let id = "minecraft:firework_explosion";
                let old = data.component(&stack, id);
                let mut parts = old.as_ref().map(explosion_parts).unwrap_or_default();
                if let Some(shape) = f["shape"].as_str() {
                    parts.shape = shape.to_owned();
                }
                let ints = |key: &str| {
                    f[key].as_array().map(|list| {
                        list.iter()
                            .filter_map(Value::as_i64)
                            .map(|n| n as i32)
                            .collect::<Vec<i32>>()
                    })
                };
                if let Some(colors) = ints("colors") {
                    parts.colors = colors;
                }
                if let Some(fade) = ints("fade_colors") {
                    parts.fade_colors = fade;
                }
                if let Some(trail) = f["trail"].as_bool() {
                    parts.trail = trail;
                }
                if let Some(twinkle) = f["twinkle"].as_bool() {
                    parts.twinkle = twinkle;
                }
                data.set_component(&mut stack, id, explosion_tag(&parts));
            }
            // CopyComponentsFunction: the source getter's components,
            // filtered by `include`/`exclude`, applied over the stack's
            // own. The block entity's collected components are carried;
            // an entity contributes the ones `LootEntity::components` names.
            "minecraft:copy_components" => {
                let source = f["source"].as_str().unwrap_or("");
                let map: Vec<(String, Tag)> = if source == "block_entity" {
                    current_native_loot_place()
                        .and_then(|p| p.block_entity_components.clone())
                        .map(|c| match c {
                            Tag::Compound(map) => map
                                .into_iter()
                                .map(|(k, v)| (k.to_string_lossy(), v))
                                .collect(),
                            _ => Vec::new(),
                        })
                        .unwrap_or_default()
                } else {
                    self.target(source)
                        .map(LootEntity::components)
                        .unwrap_or_default()
                };
                let listed = |key: &str| -> Option<Vec<String>> {
                    f[key]
                        .as_array()
                        .map(|list| list.iter().filter_map(Value::as_str).map(loot_id).collect())
                };
                let include = listed("include");
                let exclude = listed("exclude");
                for (id, tag) in map {
                    let included = include.as_ref().is_none_or(|l| l.contains(&id));
                    let excluded = exclude.as_ref().is_some_and(|l| l.contains(&id));
                    if included && !excluded {
                        data.set_component(&mut stack, &id, tag);
                    }
                }
            }
            // SetRandomDyesFunction: that many dye colours picked at
            // random and mixed in (`DyedItemColor.applyDyes` also takes
            // the stack down to one).
            "minecraft:set_random_dyes" => {
                let rolls = self.int(&f["number_of_dyes"]);
                if rolls > 0 {
                    let dyes: Vec<usize> = (0..rolls)
                        .map(|_| self.random.next_int_bound(16).unwrap_or(0) as usize)
                        .collect();
                    // `copyWithCount` of an empty stack is the empty stack.
                    if stack.is_empty() {
                        return LootStack::empty();
                    }
                    let id = "minecraft:dyed_color";
                    let current = data.component(&stack, id).as_ref().and_then(int_of);
                    let color = apply_dyes(current.map(|rgb| rgb as i32), &dyes);
                    stack.count = 1;
                    data.set_component(&mut stack, id, Tag::Int(color));
                }
            }
            // SetRandomPotionFunction: one potion from `options` (or the
            // whole registry when it names none) becomes the stack's
            // `potion_contents` potion.
            "minecraft:set_random_potion" => {
                let pick: Option<String> = if f["options"].is_null() {
                    let pick = self
                        .random
                        .next_int_bound(VANILLA_POTIONS.len() as i32)
                        .unwrap_or(0) as usize;
                    Some(VANILLA_POTIONS[pick].to_owned())
                } else {
                    let options = data.holder_set("potion", &f["options"]);
                    if options.is_empty() {
                        None
                    } else {
                        let pick = self
                            .random
                            .next_int_bound(options.len() as i32)
                            .unwrap_or(0) as usize;
                        Some(loot_id(&options[pick]))
                    }
                };
                if let Some(id) = pick {
                    stack.set_potion(id);
                }
            }
            // SetComponentsFunction: the patch's components, applied when the
            // stack becomes an item (trim on worn armour, see `mobs::finalize`).
            "minecraft:set_components" => {
                for (id, value) in f["components"].as_object().into_iter().flatten() {
                    if let Some(removed) = id.strip_prefix('!') {
                        data.remove_component(&mut stack, &loot_id(removed));
                        continue;
                    }
                    let id = loot_id(id);
                    let tag = if value.is_null() {
                        None
                    } else {
                        // CustomData uses TagParser's lenient codec: an SNBT
                        // string is a compound, not a literal string tag.
                        let decoded = if id == "minecraft:custom_data" && value.is_string() {
                            nbt_predicate_tag(value)
                        } else {
                            horizon_core::json_nbt::json_to_tag(value).ok()
                        };
                        let Some(tag) = decoded else {
                            continue;
                        };
                        Some(tag)
                    };
                    match tag {
                        Some(tag) if data.is_default(&stack.item, &id, &tag) => stack.unpatch(&id),
                        tag => {
                            stack.forget(&id);
                            stack.components.push((id, tag));
                        }
                    }
                }
            }
            // A mod's own kind: the hook changes the stack.
            k if k.contains(':') && !k.starts_with("minecraft:") => {
                let tags = self.data;
                native_invoke_loot_function(k, f, &self.native_ctx(), &mut stack, tags);
            }
            // Lore and other data without random draws.
            _ => {}
        }
        stack
    }
    /// EnchantmentHelper.selectEnchantment.
    pub(super) fn select_enchantments(
        &mut self,
        item: &str,
        mut cost: i32,
        source: &[usize],
    ) -> Vec<(usize, i32)> {
        let data = self.data;
        let mut results = Vec::new();
        let Some(value) = data.facts(item).enchantable else {
            return results;
        };
        cost += 1
            + self.random.next_int_bound(value / 4 + 1).unwrap_or(0)
            + self.random.next_int_bound(value / 4 + 1).unwrap_or(0);
        let span = (self.random.next_float() + self.random.next_float() - 1.) * 0.15;
        cost = ((cost as f32 + cost as f32 * span + 0.5).floor() as i32).max(1);
        let book = item == "minecraft:book";
        let mut available: Vec<(usize, i32)> = Vec::new();
        for &i in source {
            let e = &data.enchantments[i];
            if !data.is_primary_enchantment(item, e, book) {
                continue;
            }
            for level in (1..=e.max_level).rev() {
                if cost >= e.min_cost(level) && cost <= e.max_cost(level) {
                    available.push((i, level));
                    break;
                }
            }
        }
        if available.is_empty() {
            return results;
        }
        let pick = |random: &mut R, list: &[(usize, i32)]| weighted_enchantment(data, random, list);
        // A `WeightedRandom` throw discards the picks made so far and
        // propagates out of the roll (see `Context::thrown`).
        match pick(self.random, &available) {
            Ok(one) => results.extend(one),
            Err(_) => {
                self.thrown = true;
                return Vec::new();
            }
        }
        while self.random.next_int_bound(50).unwrap_or(0) <= cost {
            if let Some(&(last, _)) = results.last() {
                available.retain(|&(i, _)| data.compatible_enchantments(last, i));
            }
            if available.is_empty() {
                break;
            }
            match pick(self.random, &available) {
                Ok(one) => results.extend(one),
                Err(_) => {
                    self.thrown = true;
                    return Vec::new();
                }
            }
            cost /= 2;
        }
        results
    }
}

/// `SetEnchantmentsFunction.run`: set each enchantment in `map` to its level
/// clamped to 0..=255 (`add` adds it to the level already there first) and
/// keep the others.
pub(super) fn set_enchantments(
    stack: &mut LootStack,
    map: &serde_json::Map<String, serde_json::Value>,
    add: bool,
    mut level: impl FnMut(&serde_json::Value) -> i32,
) {
    // `updateEnchantments` returns before it asks for a level.
    if !stack.own_enchantments() {
        return;
    }
    for (name, value) in map {
        let name = &loot_id(name);
        let provided = level(value);
        let target = if add {
            let existing = stack
                .enchantments
                .iter()
                .find(|(n, _)| n == name)
                .map_or(0, |(_, l)| *l);
            // Java adds two ints before Math.clamp.
            existing.wrapping_add(provided).clamp(0, 255)
        } else {
            provided.clamp(0, 255)
        };
        enchant(stack, name, target);
    }
}

/// `ItemStack.enchant` (`ItemEnchantments.Mutable.upgrade`): the higher of the
/// new level and the one already there.
pub(super) fn upgrade(stack: &mut LootStack, name: &str, level: i32) {
    if item_level(stack, name) < level {
        enchant(stack, name, level);
    }
}

/// `ItemEnchantments.Mutable.set`: a level of 0 or below takes the entry
/// away, any other is capped at 255 — the only clamp `set_enchantments`
/// ever sees, whatever the enchantment's own maximum.
pub(super) fn enchant(stack: &mut LootStack, name: &str, level: i32) {
    match stack.enchantments.iter().position(|(n, _)| n == name) {
        Some(slot) if level <= 0 => {
            stack.enchantments.remove(slot);
        }
        Some(slot) => stack.enchantments[slot].1 = level.min(255),
        None if level > 0 => stack.enchantments.push((name.to_owned(), level.min(255))),
        None => {}
    }
}
