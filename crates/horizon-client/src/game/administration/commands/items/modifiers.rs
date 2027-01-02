// Included in commands/items.rs to preserve its existing module scope.

impl Game<'_> {
    fn owner_holder(&mut self, o: &Owner) -> Holder {
        match o {
            Owner::Entity(t) => Holder {
                name: String::new(),
                text: self.where_held(*t, |g| g.target_name(*t)),
                display: None,
            },
            Owner::Block(p) => Holder {
                name: String::new(),
                text: Text::literal(format!("{}, {}, {}", p[0], p[1], p[2])),
                display: None,
            },
        }
    }
    fn stack_name(&self, s: &ItemStack) -> Text {
        self.stack_display_name(s)
    }
    fn item_from_input(&self, ctx: &Context) -> R<Option<ItemStack>> {
        let Some(Arg::Item(input)) = ctx.get("item") else {
            return Ok(None);
        };
        let count = Self::int(ctx, "count").unwrap_or(1).max(1) as u32;
        self.command_item_stack(input, count).map(Some)
    }
    /// `ItemInput.createItemStack`, shared by vanilla commands and native arguments.
    pub(in crate::game) fn command_item_stack(
        &self,
        ItemInput { id, components, .. }: &ItemInput,
        count: u32,
    ) -> R<ItemStack> {
        let (damage, extra) = match components
            .as_deref()
            .map(horizon_client::item_data::command_components)
        {
            Some(Ok(mut tag)) => {
                if let Some(value) = tag.get("minecraft:dispense_behavior")
                    && let Err(why) = self.decode_dispense_behavior(value)
                {
                    return Err(err(
                        "arguments.item.component.malformed",
                        &[&"minecraft:dispense_behavior", &why],
                    ));
                }
                // PatchedDataComponentMap.applyPatch drops values equal to the
                // prototype. In vanilla, common item components include empty
                // enchantments; a native mod can change or remove that default.
                if let Tag::Compound(patch) = &mut tag {
                    patch.retain(|key, value| {
                        if !matches!(value, Tag::Compound(levels) if levels.is_empty())
                            || !key
                                .0
                                .iter()
                                .copied()
                                .eq("minecraft:enchantments".encode_utf16())
                        {
                            return true;
                        }
                        self.items()
                            .component_defaults
                            .get(id)
                            .and_then(|prototype| prototype.get(key))
                            != Some(value)
                    });
                }
                horizon_client::item_data::decode_components_for_item(id, Some(&tag))
            }
            Some(Err(e)) => return Err(CommandError::new(Text::literal(e))),
            None => (0, None),
        };
        let mut stack = ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: id.as_str().into(),
            count,
            damage,
            extra,
        };
        // The same applyPatch rule for the decoded values: `damage=-0.5f` is the prototype's 0.
        if let Some(prototype) = self.items().component_defaults.get(id) {
            horizon_client::item_data::drop_prototype_values(&mut stack, prototype);
        }
        // ItemInput.createItemStack: a count above the stack's max (its
        // max_stack_size component, else the item's) is refused.
        let max_stack = self.stack_max_size(&stack);
        if count > max_stack {
            return Err(err("arguments.item.overstacked", &[id, &max_stack]));
        }
        // ItemInput.createItemStack validates effective components after count.
        // Materialization currently discards removals, so inspect the validated
        // command patch itself without changing the stack or its saved patch.
        let components = self.item_validation_components(id, components.as_deref())?;
        if components.get(&"minecraft:max_damage".to_owned()).is_some()
            && horizon_world::datafix::dynamic::as_int(
                components.get(&"minecraft:max_stack_size".to_owned()),
                1,
            ) > 1
        {
            return Err(err(
                "arguments.item.malformed",
                &[&"Item cannot be both damageable and stackable"],
            ));
        }
        // validateStrict: a broken stack (its clamped damage reaching the
        // effective maximum) is malformed. `isDamageableItem` also needs the
        // damage and max_damage components and no unbreakable.
        let max_damage = horizon_world::datafix::dynamic::as_int(
            components.get(&"minecraft:max_damage".to_owned()),
            0,
        );
        let unbreakable = components
            .get(&"minecraft:unbreakable".to_owned())
            .is_some()
            || stack
                .data()
                .is_some_and(|data| data.other("minecraft:unbreakable").is_some());
        if max_damage > 0
            && !unbreakable
            && components.get(&"minecraft:damage".to_owned()).is_some()
        {
            let clamped = stack.damage.min(max_damage as u32);
            if clamped >= max_damage as u32 {
                return Err(err(
                    "arguments.item.malformed",
                    &[&format!(
                        "Item stack damage {clamped} was equal to or greater than maximum: {max_damage}"
                    )],
                ));
            }
        }

        // ItemStack.validateComponents' contained-stack rules, after the
        // damageable rule: an over-size child in the container, the bundle
        // contents (or an overflowing bundle weight), or the charged
        // projectiles is malformed with that rule's message.
        if let Some(message) =
            horizon_client::item_data::strict_contained_violation(&stack, self.items())
        {
            return Err(err("arguments.item.malformed", &[&message]));
        }
        Ok(stack)
    }
    /// ItemInput.createItemStack: read-only view of the two prototype components used by this command
    /// validation, with all typed patch operations (including removals).
    fn item_validation_components(
        &self,
        id: &str,
        components: Option<&str>,
    ) -> R<horizon_world::component_patch::ComponentMap<String, Tag>> {
        use horizon_client::command::{Reader, args::read_identifier, snbt::parse_tag_argument};
        use horizon_world::component_patch::{ComponentMap, Patch, Prototype};
        let mut prototype = Vec::new();
        if let Some(item) = self.items().get(id) {
            for (key, value) in [
                ("minecraft:max_damage", item.max_damage),
                ("minecraft:max_stack_size", item.max_stack),
            ] {
                if item.components.iter().any(|component| component == key) {
                    prototype.push((key.to_owned(), Tag::Int(value as i32)));
                }
            }
        }
        let mut patch = Vec::new();
        if let Some(components) = components {
            // ItemInput has already validated IDs, values and duplicates. Reuse
            // its token/value parsers; do not derive removals from saved output.
            let mut reader = Reader::new(components);
            reader.expect('[')?;
            reader.skip_whitespace();
            while reader.can_read() && reader.peek() != ']' {
                let removed = reader.peek() == '!';
                if removed {
                    reader.skip();
                }
                let key = read_identifier(&mut reader)?;
                reader.skip_whitespace();
                let value = if removed {
                    None
                } else {
                    reader.expect('=')?;
                    reader.skip_whitespace();
                    Some(parse_tag_argument(&mut reader)?)
                };
                patch.push((key, value));
                reader.skip_whitespace();
                if reader.peek() == ']' {
                    break;
                }
                reader.expect(',')?;
                reader.skip_whitespace();
            }
            reader.expect(']')?;
        }
        Ok(ComponentMap::from_patch(
            Prototype::new(prototype),
            &Patch::new(patch),
        ))
    }
    /// `ItemCommands.applyModifier`: the source's level and position apply
    /// to every provider in the modifier, including its nested functions.
    fn command_item_modifier(
        &mut self,
        modifier: ItemModifier<'_>,
        stack: ItemStack,
        rng: &mut horizon_core::random::LegacyRandom,
        this: Option<&horizon_client::advancements::EntityView>,
        origin: [f64; 3],
    ) -> Option<ItemStack> {
        horizon_world::loot::with_native_loot_place(self.hit_place(Some(origin)), || {
            self.apply_item_modifier(modifier, Some(stack), rng, this, origin, 0)
        })
    }
    /// A modifier's number provider with every `StorageValue` in it read from the
    /// command storage (`StoredNumberAccess.getNumericTag`): the one number its path
    /// finds, else its fallback, 0 without one.
    fn read_stored_numbers(&self, v: &serde_json::Value, int: bool) -> serde_json::Value {
        use horizon_core::identifier::full;
        use serde_json::Value;
        match v {
            Value::String(id) => horizon_world::loot::number_math::named(id, int, |v| {
                self.read_stored_numbers(v, int)
            })
            .unwrap_or_else(|| v.clone()),
            Value::Array(list) => list
                .iter()
                .map(|v| self.read_stored_numbers(v, int))
                .collect(),
            Value::Object(o) => {
                let kind = full(v["type"].as_str().unwrap_or(""));
                if kind == "minecraft:storage" {
                    let stored = v["path"]
                        .as_str()
                        .and_then(|path| horizon_client::nbt_path::NbtPath::parse_prefix(path).ok())
                        .zip(v["storage"].as_str())
                        .and_then(|((path, _), id)| {
                            path.get(&self.score.storage.get(&full(id))).ok()
                        });
                    return match stored.as_deref() {
                        Some([tag]) => boxed_number(tag, int),
                        _ => None,
                    }
                    .or_else(|| Some(self.read_stored_numbers(o.get("fallback")?, int)))
                    .unwrap_or(Value::from(0));
                }
                let child = |(key, v): (&String, &Value)| {
                    let v = match (key.as_str(), &*kind) {
                        ("input", "minecraft:from_float") | ("p", "minecraft:binomial") => {
                            self.read_stored_numbers(v, false)
                        }
                        ("input", "minecraft:from_int") | ("n", "minecraft:binomial") => {
                            self.read_stored_numbers(v, true)
                        }
                        (
                            "input" | "inputs" | "left" | "right" | "base" | "exponent" | "min"
                            | "max" | "on_true" | "on_false" | "cases" | "value" | "default"
                            | "distribution" | "data" | "fallback",
                            _,
                        ) => self.read_stored_numbers(v, int),
                        _ => v.clone(),
                    };
                    (key.clone(), v)
                };
                Value::Object(o.iter().map(child).collect())
            }
            _ => v.clone(),
        }
    }
    /// One item modifier (a typed object, a list or a datapack reference)
    /// applied to a stack; `None` when the stack ends up empty.
    fn apply_item_modifier(
        &mut self,
        modifier: ItemModifier<'_>,
        stack: Option<ItemStack>,
        rng: &mut horizon_core::random::LegacyRandom,
        this: Option<&horizon_client::advancements::EntityView>,
        origin: [f64; 3],
        depth: u32,
    ) -> Option<ItemStack> {
        use horizon_core::{identifier::full, random::RandomSource};
        use serde_json::Value;
        if depth > 16 {
            return stack;
        }
        let m = modifier.json;
        match m {
            Value::Array(_) => modifier.elements().fold(stack, |s, f| {
                self.apply_item_modifier(f, s, rng, this, origin, depth + 1)
            }),
            Value::String(id) => match self.fns.store.item_modifiers.get(&*full(id)).cloned() {
                Some(f) => self.apply_item_modifier(
                    ItemModifier {
                        json: &f,
                        snbt: None,
                    },
                    stack,
                    rng,
                    this,
                    origin,
                    depth + 1,
                ),
                None => stack,
            },
            Value::Object(_) => {
                let mut stack = stack?;
                // 26.3 item modifiers: a single `condition`, dispatched on `type`.
                if !m["condition"].is_null() && !self.conditions_hold(&m["condition"], this, origin)
                {
                    return Some(stack);
                }
                match &*full(m["type"].as_str().unwrap_or("")) {
                    "minecraft:sequence" => {
                        #[allow(clippy::manual_try_fold)]
                        return modifier
                            .field("functions")
                            .elements()
                            .fold(Some(stack), |s, f| {
                                self.apply_item_modifier(f, s, rng, this, origin, depth + 1)
                            });
                    }
                    "minecraft:exploration_map" => {
                        if stack.count > 0 {
                            let map = horizon_world::loot::ExplorationMap::from_json(m);
                            // A failed command search keeps the input; pending loot's
                            // caller owns its separate filtered/drop policy.
                            self.materialize_exploration_map(&mut stack, &map, origin);
                        }
                    }
                    "minecraft:set_count" => {
                        let Some(n) = horizon_items::items::int_provider_with(
                            &self.read_stored_numbers(&m["count"], true),
                            rng,
                            |condition| self.conditions_hold(condition, this, origin),
                        ) else {
                            // Preserve the source stack when an invalid inline provider reaches
                            // this command path instead of clearing it as a zero count.
                            return Some(stack);
                        };
                        let base = if m["add"].as_bool() == Some(true) {
                            stack.count as i32
                        } else {
                            0
                        };
                        let max = self
                            .res
                            .items()
                            .get(&stack.item)
                            .map_or(64, |i| i.max_stack);
                        stack.count = (base + n).clamp(0, max as i32) as u32;
                    }
                    "minecraft:limit_count" => {
                        let mut known = true;
                        let count = horizon_world::loot::limited_count(
                            &self.read_stored_numbers(&m["limit"], true),
                            stack.count as i32,
                            |bound| {
                                horizon_items::items::int_provider_with(bound, rng, |condition| {
                                    self.conditions_hold(condition, this, origin)
                                })
                                .unwrap_or_else(|| {
                                    known = false;
                                    0
                                })
                            },
                        );
                        // As for `set_count`, a provider Horizon can't evaluate keeps the stack.
                        if !known {
                            return Some(stack);
                        }
                        stack.count = count.max(0) as u32;
                    }
                    "minecraft:set_damage" => {
                        let max = self
                            .res
                            .items()
                            .get(&stack.item)
                            .map_or(0, |i| i.max_damage);
                        if max > 0 {
                            let damage = &self.read_stored_numbers(&m["damage"], false);
                            let f = if let Some(f) = damage.as_f64() {
                                f as f32
                            } else if let (Some(lo), Some(hi)) =
                                (damage["min"].as_f64(), damage["max"].as_f64())
                                && lo < hi
                            {
                                lo as f32 + rng.next_float() * (hi as f32 - lo as f32)
                            } else {
                                // ContextFloatProvider.getFloat: an ArithmeticException or a
                                // non-finite value reads as 0.
                                self.provider_float(damage, &ComputeContext::default(), 0)
                                    .ok()
                                    .filter(|f| f.is_finite())
                                    .unwrap_or(0.)
                            };
                            let base = if m["add"].as_bool() == Some(true) {
                                1. - stack.damage as f32 / max as f32
                            } else {
                                0.
                            };
                            let frac = (base + f).clamp(0., 1.);
                            stack.damage = ((1. - frac) * max as f32).floor() as u32;
                        }
                    }
                    "minecraft:set_name" => {
                        if m["name"].is_null() {
                            return Some(stack);
                        }
                        if m["target"].as_str() == Some("item_name") {
                            let name = horizon_client::scoreboard::json_to_tag(&m["name"]);
                            edit_components(&mut stack, |c| {
                                c.insert("minecraft:item_name".into(), name);
                            });
                        } else {
                            // SetNameFunction.run preserves the component when no entity resolver is requested.
                            stack
                                .data_mut()
                                .set_loot_name("minecraft:custom_name", &m["name"]);
                        }
                    }
                    "minecraft:set_enchantments" => {
                        // SetEnchantmentsFunction transmutes a book with its
                        // component patch and count, before the command limits
                        // the result to the new stack's maximum size.
                        if &*stack.item == "minecraft:book" {
                            stack = stack.transmute("minecraft:enchanted_book", stack.count);
                        }
                        let removal = if &*stack.item == "minecraft:enchanted_book" {
                            "!minecraft:stored_enchantments"
                        } else {
                            "!minecraft:enchantments"
                        };
                        // EnchantmentHelper.updateEnchantments does not ask
                        // the providers when the component has been removed.
                        if stack.data().is_some_and(|d| d.other(removal).is_some()) {
                            return (stack.count > 0).then_some(stack);
                        }
                        let add = m["add"].as_bool() == Some(true);
                        let updates: Vec<_> = m["enchantments"]
                            .as_object()
                            .into_iter()
                            .flatten()
                            .filter_map(|(id, provider)| {
                                let provided = horizon_items::items::int_provider_with(
                                    &self.read_stored_numbers(provider, true),
                                    rng,
                                    |condition| self.conditions_hold(condition, this, origin),
                                )?;
                                let id: std::sync::Arc<str> = if id.contains(':') {
                                    id.as_str().into()
                                } else {
                                    format!("minecraft:{id}").into()
                                };
                                Some((id, provided))
                            })
                            .collect();
                        let mut levels = stack.crafting_enchantments().to_vec();
                        for (id, provided) in updates {
                            let previous = if add {
                                levels
                                    .iter()
                                    .find(|(e, _)| *e == id)
                                    .map_or(0, |(_, l)| *l as i32)
                            } else {
                                0
                            };
                            // Vanilla adds Java ints before clamping. In
                            // particular a negative provider reduces a level.
                            horizon_client::item_data::set_level(
                                &mut levels,
                                &id,
                                previous.wrapping_add(provided).clamp(0, 255) as u32,
                            );
                        }
                        stack.set_crafting_enchantments(levels);
                    }
                    "minecraft:set_potion" => {
                        if let Some(p) = m["id"].as_str() {
                            std::sync::Arc::make_mut(
                                stack.extra.get_or_insert_with(Default::default),
                            )
                            .potion = Some(full(p).into());
                        }
                    }
                    "minecraft:set_lore" => {
                        let lines: Vec<Tag> = m["lore"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(horizon_client::scoreboard::json_to_tag)
                            .collect();
                        edit_components(&mut stack, |c| {
                            let old: Vec<Tag> = match c.get(&"minecraft:lore".into()) {
                                Some(Tag::List(l)) => l.clone(),
                                _ => Vec::new(),
                            };
                            let new = list_operation(m, old, lines);
                            c.insert("minecraft:lore".into(), Tag::List(new));
                        });
                    }
                    "minecraft:set_custom_data" => {
                        set_custom_data(&mut stack, &custom_data_tag(modifier.field("tag")));
                    }
                    "minecraft:set_components" => {
                        // SetComponentsFunction.run validates before ItemCommands limits the count.
                        let components = modifier.field("components");
                        let patch = components.snbt.map_or_else(
                            || {
                                std::borrow::Cow::Owned(
                                    horizon_client::item_data::components_json_to_tag(
                                        components.json,
                                    ),
                                )
                            },
                            std::borrow::Cow::Borrowed,
                        );
                        if let Tag::Compound(patch) = patch.as_ref() {
                            horizon_client::item_data::apply_components_and_validate(
                                &mut stack,
                                patch,
                                self.items(),
                            );
                        }
                    }
                    "minecraft:toggle_tooltips" => {
                        let toggles = m["toggles"].clone();
                        edit_components(&mut stack, |c| {
                            let mut hidden: Vec<String> = c
                                .get(&"minecraft:tooltip_display".into())
                                .and_then(|d| d.get("hidden_components"))
                                .and_then(|l| match l {
                                    Tag::List(l) => Some(
                                        l.iter()
                                            .filter_map(|t| match t {
                                                Tag::String(s) => Some(s.to_string_lossy()),
                                                _ => None,
                                            })
                                            .collect(),
                                    ),
                                    _ => None,
                                })
                                .unwrap_or_default();
                            let hide_tooltip = c
                                .get(&"minecraft:tooltip_display".into())
                                .and_then(|d| d.get("hide_tooltip"))
                                .cloned();
                            for (k, shown) in toggles.as_object().into_iter().flatten() {
                                let key = if k.contains(':') {
                                    k.clone()
                                } else {
                                    format!("minecraft:{k}")
                                };
                                hidden.retain(|h| *h != key);
                                if shown.as_bool() == Some(false) {
                                    hidden.push(key);
                                }
                            }
                            let mut display: Vec<(&str, Tag)> = Vec::new();
                            if let Some(h) = hide_tooltip {
                                display.push(("hide_tooltip", h));
                            }
                            if !hidden.is_empty() {
                                display.push((
                                    "hidden_components",
                                    Tag::List(
                                        hidden
                                            .iter()
                                            .map(|h| Tag::String(h.as_str().into()))
                                            .collect(),
                                    ),
                                ));
                            }
                            c.insert("minecraft:tooltip_display".into(), Tag::compound(display));
                        });
                    }
                    "minecraft:filtered" => {
                        let pass = self.loot_item_filter(&m["item_filter"], &stack);
                        let branch = modifier.field(if pass { "on_pass" } else { "on_fail" });
                        if branch.json.is_null() {
                            return Some(stack);
                        }
                        return self.apply_item_modifier(
                            branch,
                            Some(stack),
                            rng,
                            this,
                            origin,
                            depth + 1,
                        );
                    }
                    "minecraft:discard" => stack.count = 0,
                    // Every other function is the one a loot table runs.
                    _ if stack.count > 0 => {
                        self.items()
                            .run_modifier_function(m, &mut stack, rng, &|condition| {
                                self.conditions_hold(condition, this, origin)
                            });
                        // A failed search keeps the input here too.
                        let before = stack.clone();
                        if !self.search_loot_maps(&mut stack, Some(origin)) {
                            stack = before;
                        }
                    }
                    _ => {}
                }
                (stack.count > 0).then_some(stack)
            }
            _ => stack,
        }
    }
    /// `ItemStack.getMaxStackSize`: the max_stack_size component (a removed
    /// one being vanilla's default of 1), else the item's.
    pub(in crate::game) fn stack_max_size(&self, s: &ItemStack) -> u32 {
        s.max_stack_size(self.items())
    }
    /// `ItemStack.getMaxStackSize` for an item and the components on it,
    /// without a stack to read them from (`ItemInput.createItemStack(1)`,
    /// the prototype `/give` limits and splits by).
    pub(in crate::game) fn stack_max_size_of(
        &self,
        item: &str,
        data: Option<&horizon_client::item_data::StackData>,
    ) -> u32 {
        // The prototype stack the limit and the split read their size from.
        let prototype = ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: item.into(),
            count: 1,
            damage: 0,
            extra: data.cloned().map(std::sync::Arc::new),
        };
        self.stack_max_size(&prototype)
    }
    /// `ResourceOrIdArgument.getLootModifier`: an inline modifier (SNBT) or
    /// a registered one.
    fn item_modifier_arg(&self, ctx: &Context, name: &str) -> R<(serde_json::Value, Option<Tag>)> {
        let raw = match ctx.get(name) {
            Some(Arg::Resource(s) | Arg::Str(s)) => s.clone(),
            _ => return Err(err("command.failed", &[])),
        };
        if raw.starts_with('{') || raw.starts_with('[') {
            let (tag, _) = horizon_core::nbt::parse_snbt(&raw)
                .map_err(|e| err("argument.nbt.invalid", &[&e]))?;
            return Ok((horizon_client::scoreboard::tag_to_json(&tag), Some(tag)));
        }
        let id = horizon_core::identifier::full(&raw).into_owned();
        self.fns
            .store
            .item_modifiers
            .get(&id)
            .cloned()
            .map(|json| (json, None))
            .ok_or_else(|| {
                err(
                    "argument.resource_or_id.no_such_element",
                    &[&id, &"minecraft:item_modifier"],
                )
            })
    }
}

/// `NumericTag.box`, then the `Number.intValue` or `Number.floatValue` a provider takes from it.
fn boxed_number(tag: &Tag, int: bool) -> Option<serde_json::Value> {
    let (whole, real) = match tag {
        Tag::Byte(v) => (i32::from(*v), f32::from(*v)),
        Tag::Short(v) => (i32::from(*v), f32::from(*v)),
        Tag::Int(v) => (*v, *v as f32),
        Tag::Long(v) => (*v as i32, *v as f32),
        Tag::Float(v) => (f32::from_bits(*v) as i32, f32::from_bits(*v)),
        Tag::Double(v) => (f64::from_bits(*v) as i32, f64::from_bits(*v) as f32),
        _ => return None,
    };
    Some(if int { whole.into() } else { real.into() })
}

/// Edit a stack's components as their saved compound.
fn edit_components(stack: &mut ItemStack, f: impl FnOnce(&mut horizon_core::nbt::Compound)) {
    let mut c = match horizon_client::item_data::encode_components(stack) {
        Some(Tag::Compound(c)) => c,
        _ => horizon_core::nbt::Compound::new(),
    };
    f(&mut c);
    let tag = Tag::Compound(c);
    let (damage, extra) =
        horizon_client::item_data::decode_components_for_item(&stack.item, Some(&tag));
    stack.damage = damage;
    stack.extra = extra;
    stack.tidy();
}
/// `SetCustomDataFunction.tag`: SNBT text, or the tag itself: as typed in a command, else read from
/// the modifier's JSON.
fn custom_data_tag(tag: ItemModifier<'_>) -> Tag {
    match (tag.json, tag.snbt) {
        (serde_json::Value::String(snbt), _) => horizon_core::nbt::parse_snbt(snbt)
            .map(|(t, _)| t)
            .unwrap_or(Tag::Compound(Default::default())),
        (_, Some(typed)) => typed.clone(),
        (json, None) => horizon_client::item_data::component_json_to_tag("custom_data", json),
    }
}
/// `SetCustomDataFunction.run`: `CustomData.update(stack, tag -> tag.merge(value))`.
fn set_custom_data(stack: &mut ItemStack, value: &Tag) {
    edit_components(stack, |c| {
        let mut data = match c.get(&"minecraft:custom_data".into()) {
            Some(t @ Tag::Compound(_)) => t.clone(),
            _ => Tag::Compound(Default::default()),
        };
        merge_compound(&mut data, value);
        // Vanilla CustomData.update removes the component when the result is empty.
        if matches!(&data, Tag::Compound(m) if m.is_empty()) {
            c.remove(&"minecraft:custom_data".into());
        } else {
            c.insert("minecraft:custom_data".into(), data);
        }
    });
}
/// `CompoundTag.merge`: nested compounds merge, other values replace.
fn merge_compound(into: &mut Tag, from: &Tag) {
    let (Tag::Compound(a), Tag::Compound(b)) = (into, from) else {
        return;
    };
    for (k, v) in b {
        match (a.get_mut(k), v) {
            (Some(existing @ Tag::Compound(_)), Tag::Compound(_)) => merge_compound(existing, v),
            _ => {
                a.insert(k.clone(), v.clone());
            }
        }
    }
}
/// `ListOperation.apply` (`mode`: replace_all, replace_section, insert,
/// append) with a 256-entry limit (`SetLoreFunction`'s). An append, insert or section
/// replacement that cannot be done, an offset past the end or a result over the limit, gives
/// the old list back unchanged, as vanilla does (it logs an error). `replace_all` is the new
/// list as it is in vanilla, whose `ItemLore` then refuses more than 256 lines; here it is cut.
fn list_operation(m: &serde_json::Value, old: Vec<Tag>, new: Vec<Tag>) -> Vec<Tag> {
    const LIMIT: usize = 256;
    let offset = m["offset"].as_u64().unwrap_or(0) as usize;
    match m["mode"].as_str().unwrap_or("") {
        "replace_all" => {
            let mut out = new;
            out.truncate(LIMIT);
            out
        }
        "insert" => {
            if offset > old.len() || old.len() + new.len() > LIMIT {
                return old;
            }
            let mut out = old[..offset].to_vec();
            out.extend(new);
            out.extend_from_slice(&old[offset..]);
            out
        }
        "replace_section" => {
            if offset > old.len() {
                return old;
            }
            let size = m["size"].as_u64().map_or(new.len(), |s| s as usize);
            let mut out = old[..offset].to_vec();
            out.extend(new);
            let end = offset.saturating_add(size);
            if end < old.len() {
                out.extend_from_slice(&old[end..]);
            }
            if out.len() > LIMIT {
                return old;
            }
            out
        }
        _ => {
            if old.len() + new.len() > LIMIT {
                return old;
            }
            let mut out = old;
            out.extend(new);
            out
        }
    }
}
