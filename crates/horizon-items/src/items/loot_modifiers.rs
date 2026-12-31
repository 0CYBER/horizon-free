use super::*;

impl<R: RandomSource> LootContext<'_, R> {
    /// Apply a modifier chain to `stack`. Returns true when vanilla would
    /// have thrown out of the roll mid-chain (an enchantment selection's
    /// `WeightedRandom` throw): the chain stops immediately with no
    /// further draws, the throwing stack is discarded by the caller (it
    /// was never accepted), and the roll aborts. A legitimately empty
    /// selection (`Ok(None)` from `weighted`) does not abort.
    /// `map` is the exploration map the stack waits for ([`Self::modify`]).
    pub(super) fn modifiers(
        &self,
        m: &Value,
        stack: &mut ItemStack,
        map: &mut Option<horizon_world::loot::ExplorationMap>,
        random: &mut R,
    ) -> bool {
        let Some(_level) = horizon_world::loot::nesting::enter() else {
            return false;
        };
        let list: Vec<&Value> = match m {
            Value::Array(a) => a.iter().collect(),
            Value::Object(_) | Value::String(_) => vec![m],
            _ => return false,
        };
        for f in list {
            if f.is_string() {
                if self.run_named(f, stack, map, random) {
                    return true;
                }
                continue;
            }
            if !self.conditions(f, random) {
                continue;
            }
            match &*full(f["type"].as_str().or(f["function"].as_str()).unwrap_or("")) {
                // These read the tool, the block or the attacker, which a command
                // doesn't have: vanilla refuses them.
                "minecraft:apply_bonus"
                | "minecraft:copy_state"
                | "minecraft:enchanted_count_increase"
                    if self.command.is_some() => {}
                "minecraft:set_count" => {
                    let n = Self::int_number(&f["count"], random);
                    let base = if f["add"].as_bool() == Some(true) {
                        stack.count as i32
                    } else {
                        0
                    };
                    let total = base.saturating_add(n).max(0);
                    // `ItemStack.getCount` of a discarded stack stays 0.
                    if &*stack.item != "minecraft:air" {
                        stack.count = total as u32;
                    }
                }
                // SetItemDamageFunction.run: check damageability before the
                // float provider, so ineligible stacks do not draw randomness.
                "minecraft:set_damage" => {
                    let component = |id| stack.data().and_then(|data| data.other(id));
                    if stack.count == 0
                        || component("minecraft:unbreakable").is_some()
                        || component("!minecraft:max_damage").is_some()
                        || component("!minecraft:damage").is_some()
                    {
                        continue;
                    }
                    let max = match component("minecraft:max_damage") {
                        Some(horizon_core::nbt::Tag::Int(value)) => {
                            u32::try_from(*value).unwrap_or(0)
                        }
                        _ => self
                            .items
                            .get(&stack.item)
                            .map_or(0, |info| info.max_damage),
                    };
                    if max == 0 {
                        continue;
                    }
                    let base = if f["add"].as_bool() == Some(true) {
                        1.0 - stack.damage as f32 / max as f32
                    } else {
                        0.0
                    };
                    let remaining = (Self::number(&f["damage"], random) + base).clamp(0.0, 1.0);
                    stack.damage = ((1.0 - remaining) * max as f32).floor() as u32;
                }
                "minecraft:apply_bonus" => {
                    let level = self.bonus_level(f["enchantment"].as_str().unwrap_or(""), random);
                    let count = stack.count as i32;
                    let params = &f["parameters"];
                    stack.count = match &*full(f["formula"].as_str().unwrap_or("")) {
                        "minecraft:ore_drops" if level > 0 => {
                            let bound = level.saturating_add(2);
                            let bonus = (random.next_int_bound(bound).unwrap_or(0) - 1).max(0);
                            count.saturating_mul(bonus + 1)
                        }
                        "minecraft:uniform_bonus_count" => {
                            let multiplier = params["bonusMultiplier"].as_i64().unwrap_or(1) as i32;
                            let bound = multiplier.saturating_mul(level).saturating_add(1).max(1);
                            count.saturating_add(random.next_int_bound(bound).unwrap_or(0))
                        }
                        "minecraft:binomial_with_bonus_count" => {
                            let (extra, p) = (
                                params["extra"].as_i64().unwrap_or(0) as i32,
                                params["probability"].as_f64().unwrap_or(0.0) as f32,
                            );
                            let mut n = count;
                            for _ in 0..level.saturating_add(extra) {
                                if random.next_float() < p {
                                    n = n.saturating_add(1);
                                }
                            }
                            n
                        }
                        _ => count,
                    }
                    .max(0) as u32;
                }
                "minecraft:enchanted_count_increase" => {
                    // Attacker's level x count, rounded (looting).
                    let level =
                        self.attacker_level(f["enchantment"].as_str().unwrap_or(""), random);
                    if level > 0 {
                        let add = level as f32 * Self::number(&f["count"], random);
                        // ItemStack.grow: an int sum, which wraps as in Java.
                        // Math.round(float): ties go up, so -1.5 adds -1.
                        let add = horizon_core::jmath::round_f32(add);
                        let count = (stack.count as i32).wrapping_add(add);
                        stack.count = count.max(0) as u32;
                        if let Some(limit) = f["limit"].as_i64().filter(|l| *l > 0) {
                            stack.count = stack.count.min(limit as u32);
                        }
                    }
                }
                // CopyBlockState: the listed properties of the broken block
                // become the item's `block_state` component.
                "minecraft:copy_state" => {
                    use horizon_core::nbt::Tag;
                    let mut copied = match stack.data().and_then(|d| d.other(BLOCK_STATE)) {
                        Some(Tag::Compound(c)) => c.clone(),
                        _ => Default::default(),
                    };
                    for name in f["properties"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        if let Some(value) = self.properties.get(name) {
                            copied.insert(name.into(), Tag::String(value.as_str().into()));
                        }
                    }
                    if !copied.is_empty() {
                        stack
                            .data_mut()
                            .set_other(BLOCK_STATE, Some(Tag::Compound(copied)));
                    }
                }
                // ApplyExplosionDecay: each item survives with 1 / radius.
                "minecraft:explosion_decay" => {
                    if let Some(radius) = self.explosion_radius {
                        let probability = 1.0 / radius;
                        stack.count = (0..stack.count)
                            .filter(|_| random.next_float() <= probability)
                            .count() as u32;
                    }
                }
                // SetPotionFunction (the barter's fire resistance potions).
                "minecraft:set_potion" => {
                    if let Some(id) = f["id"].as_str() {
                        *stack = std::mem::replace(stack, ItemStack::new("minecraft:air", 0))
                            .with_potion(&full(id));
                    }
                }
                // EnchantWithLevelsFunction: EnchantmentHelper.enchantItem on
                // the context's random (the End cities' gear).
                "minecraft:enchant_with_levels" => {
                    let cost = Self::int_number(&f["levels"], random);
                    let e = &self.items.enchantments;
                    let pool = Self::enchant_pool(e, &f["options"]);
                    let chosen = match e.select_aborting(self.items, random, stack, cost, &pool) {
                        Ok(chosen) => chosen,
                        Err(_) => return true,
                    };
                    // EnchantmentHelper.enchantItem: a book becomes one
                    // enchanted book (the fresh stack's count).
                    if &*stack.item == "minecraft:book" {
                        *stack = ItemStack::new("minecraft:enchanted_book", 1);
                    }
                    for (id, level) in chosen {
                        stack.enchant(&id, level);
                    }
                }
                // EnchantRandomlyFunction: one enchantment the item accepts,
                // at a level between its min and max.
                "minecraft:enchant_randomly" => {
                    let e = &self.items.enchantments;
                    let book = &*stack.item == "minecraft:book";
                    let only_compatible = f["only_compatible"].as_bool().unwrap_or(true);
                    let options: Vec<_> = Self::enchant_pool(e, &f["options"])
                        .into_iter()
                        .filter_map(|id| e.get(&id))
                        .filter(|entry| {
                            book || !only_compatible
                                || e.can_enchant(self.items, &entry.id, &stack.item)
                        })
                        .collect();
                    if options.is_empty() {
                        continue;
                    }
                    let entry =
                        options[random.next_int_bound(options.len() as i32).unwrap_or(0) as usize];
                    let max = entry.max_level.max(1);
                    // `Mth.nextInt(random, 1, max)`: a single-level
                    // enchantment (Mending) returns 1 without drawing, so the
                    // rolls after this one keep vanilla's sequence.
                    let level = if max <= 1 {
                        1
                    } else {
                        1 + random.next_int_bound(max as i32).unwrap_or(0) as u32
                    };
                    if book {
                        *stack = ItemStack::new("minecraft:enchanted_book", 1);
                    }
                    stack.enchant(&entry.id, level);
                }
                "minecraft:limit_count" => {
                    let count =
                        horizon_world::loot::limited_count(&f["limit"], stack.count as i32, |v| {
                            Self::int_number(v, random)
                        });
                    stack.count = count.max(0) as u32;
                }
                // SetNameFunction.run: the component the target names
                // (custom_name by default), set as a chest's roll sets it. As in
                // the main loot engine, an `entity` resolver is not modelled.
                "minecraft:set_name" if !f["name"].is_null() => {
                    let target = f["target"].as_str().unwrap_or("custom_name");
                    let id = format!("minecraft:{target}");
                    stack.data_mut().set_loot_name(&id, &f["name"]);
                    stack.tidy();
                }
                // SetAttributesFunction: each modifier's slot is picked
                // from its groups, then its amount drawn, in order
                // (`updateModifiers`); `replace` (default true) starts
                // from no modifiers, otherwise from the stack's effective
                // ones (its own component, else its item type's defaults).
                "minecraft:set_attributes" => {
                    let mut additions: Vec<horizon_world::loot::AttributeAddition> = Vec::new();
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
                            [random.next_int_bound(slots.len() as i32).unwrap_or(0) as usize]
                            .clone();
                        let amount = Self::number(&m["amount"], random);
                        additions.push((
                            loot_namespaced(m["id"].as_str().unwrap_or("")),
                            loot_namespaced(m["attribute"].as_str().unwrap_or("")),
                            m["operation"].as_str().unwrap_or("add_value").to_owned(),
                            f64::from(amount),
                            slot,
                        ));
                    }
                    let seed: Vec<horizon_world::loot::AttributeAddition> = stack
                        .default_attribute_modifiers(self.items)
                        .iter()
                        .map(|r| {
                            (
                                r.id.clone(),
                                r.attribute.clone(),
                                r.operation.clone(),
                                r.amount,
                                r.slot.clone(),
                            )
                        })
                        .collect();
                    let tag = horizon_world::loot::attribute_modifiers_tag(
                        &seed,
                        f["replace"].as_bool().unwrap_or(true),
                        &additions,
                    );
                    stack
                        .data_mut()
                        .set_other("minecraft:attribute_modifiers", Some(tag));
                }
                // CopyNameFunction: the source Nameable's custom name
                // becomes the stack's `custom_name` (an unnamed source
                // clears it); a source the context does not carry leaves
                // the stack alone.
                "minecraft:copy_name" => {
                    use horizon_core::nbt::Tag;
                    let source = f["source"].as_str().unwrap_or("");
                    let name: Option<Option<Tag>> = if source == "block_entity" {
                        horizon_world::loot::current_native_loot_place().and_then(|place| {
                            let named = place.block_entity.is_some()
                                || place.block_entity_components.is_some();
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
                        self.source_entity(source).map(|e| e.custom_name.clone())
                    };
                    if let Some(name) = name {
                        stack.data_mut().set_other("minecraft:custom_name", name);
                    }
                }
                // CopyCustomDataFunction: the provider's tag (the block
                // entity's saved tag, or the entity's carried save) copied
                // into `custom_data` by the operations. Command storage
                // is not carried into loot contexts, so that provider
                // reads as absent here.
                "minecraft:copy_custom_data" => {
                    use horizon_core::nbt::Tag;
                    let provider = &f["source"];
                    // NbtProviders.CODEC accepts the context target inline, too.
                    let target = match provider["type"].as_str() {
                        Some(kind) if full(kind) == "minecraft:context" => {
                            provider["target"].as_str()
                        }
                        _ => provider.as_str(),
                    };
                    let place;
                    let live;
                    let source_tag = match (target, self.target_nbt) {
                        (Some("this"), Some(read)) => {
                            live = read();
                            live.as_ref()
                        }
                        (Some("block_entity"), _) => {
                            place = horizon_world::loot::current_native_loot_place();
                            place.as_ref().and_then(|p| p.block_entity.as_ref())
                        }
                        (Some(target), _) => {
                            self.source_entity(target).and_then(|e| e.nbt.as_ref())
                        }
                        (None, _) => None,
                    };
                    if let Some(source_tag) = source_tag {
                        let mut data =
                            match stack.data().and_then(|d| d.other("minecraft:custom_data")) {
                                Some(Tag::Compound(map)) => map.clone(),
                                _ => horizon_core::nbt::Compound::new(),
                            };
                        if horizon_world::loot::apply_copy_ops(&mut data, source_tag, &f["ops"]) {
                            stack
                                .data_mut()
                                .set_other("minecraft:custom_data", Some(Tag::Compound(data)));
                        }
                    }
                }
                // SetContainerContents: the entries roll into the named
                // container component of the output stack, replacing what
                // it held (`ContainerComponentManipulator.setContents`).
                "minecraft:set_contents" => {
                    let component = loot_namespaced(f["component"].as_str().unwrap_or(""));
                    if stack.count > 0
                        && &*stack.item != "minecraft:air"
                        && matches!(
                            component.as_str(),
                            "minecraft:container"
                                | "minecraft:bundle_contents"
                                | "minecraft:charged_projectiles"
                        )
                    {
                        let mut contents: Vec<ItemStack> = Vec::new();
                        for entry in f["entries"].as_array().into_iter().flatten() {
                            if self.contents_entry(entry, random, &mut contents).is_err() {
                                return true;
                            }
                        }
                        contents.retain(|s| s.count > 0 && &*s.item != "minecraft:air");
                        match component.as_str() {
                            "minecraft:container" => {
                                stack.data_mut().container = contents
                                    .into_iter()
                                    .enumerate()
                                    .filter_map(|(i, s)| u8::try_from(i).ok().map(|slot| (slot, s)))
                                    .collect();
                            }
                            "minecraft:bundle_contents" => {
                                let data = stack.data_mut();
                                data.bundle_contents = contents;
                                data.bundle_selected = Default::default();
                            }
                            _ => stack.data_mut().charged = contents,
                        }
                    }
                }
                // ModifyContainerContents: the modifier runs over each
                // stack the named container component already holds
                // (`ContainerComponentManipulator.modifyItems`): no
                // component, no work; empty contents skip the modifier,
                // each result is limited to its max stack size, and
                // container slots keep their indices
                // (`ItemContainerContents.fromItems`: empties are holes,
                // only the trailing end is trimmed).
                "minecraft:modify_contents" => {
                    let component = loot_namespaced(f["component"].as_str().unwrap_or(""));
                    if stack.count > 0
                        && &*stack.item != "minecraft:air"
                        && matches!(
                            component.as_str(),
                            "minecraft:container"
                                | "minecraft:bundle_contents"
                                | "minecraft:charged_projectiles"
                        )
                        && stack.data().is_some_and(|d| d.sets_component(&component))
                    {
                        let held: Vec<(Option<u8>, ItemStack)> = match component.as_str() {
                            "minecraft:container" => {
                                let mut held = stack
                                    .data()
                                    .map(|d| d.container.clone())
                                    .unwrap_or_default();
                                held.sort_by_key(|(slot, _)| *slot);
                                held.into_iter()
                                    .map(|(s, stack)| (Some(s), stack))
                                    .collect()
                            }
                            "minecraft:bundle_contents" => stack
                                .data()
                                .map(|d| d.bundle_contents.clone())
                                .unwrap_or_default()
                                .into_iter()
                                .map(|s| (None, s))
                                .collect(),
                            _ => stack
                                .data()
                                .map(|d| d.charged.clone())
                                .unwrap_or_default()
                                .into_iter()
                                .map(|s| (None, s))
                                .collect(),
                        };
                        let mut modified: Vec<(Option<u8>, ItemStack)> = Vec::new();
                        for (slot, mut inner) in held {
                            if inner.count == 0 || &*inner.item == "minecraft:air" {
                                continue;
                            }
                            if self.modify(&f["modifier"], &mut inner, random) {
                                return true;
                            }
                            if inner.count == 0 || &*inner.item == "minecraft:air" {
                                continue;
                            }
                            let max = inner.max_stack_size(self.items);
                            inner.count = inner.count.min(max);
                            modified.push((slot, inner));
                        }
                        match component.as_str() {
                            "minecraft:container" => {
                                stack.data_mut().container = modified
                                    .into_iter()
                                    .filter_map(|(slot, s)| slot.map(|slot| (slot, s)))
                                    .collect();
                            }
                            "minecraft:bundle_contents" => {
                                let data = stack.data_mut();
                                data.bundle_contents =
                                    modified.into_iter().map(|(_, s)| s).collect();
                                data.bundle_selected = Default::default();
                            }
                            _ => {
                                stack.data_mut().charged =
                                    modified.into_iter().map(|(_, s)| s).collect();
                            }
                        }
                    }
                }
                // SetContainerLootTable: the `container_loot` component.
                "minecraft:set_loot_table" => {
                    use horizon_core::nbt::Tag;
                    if stack.count > 0 && &*stack.item != "minecraft:air" {
                        let mut fields = vec![(
                            "loot_table",
                            Tag::String(
                                loot_namespaced(f["loot_table_id"].as_str().unwrap_or(""))
                                    .as_str()
                                    .into(),
                            ),
                        )];
                        if let Some(seed) = f["seed"].as_i64().filter(|s| *s != 0) {
                            fields.push(("seed", Tag::Long(seed)));
                        }
                        stack
                            .data_mut()
                            .set_other("minecraft:container_loot", Some(Tag::compound(fields)));
                    }
                }
                // FillPlayerHeadFunction: a player head takes the target
                // player's profile.
                "minecraft:fill_player_head" => {
                    if &*stack.item == "minecraft:player_head" {
                        let name = f["entity"].as_str().unwrap_or("this");
                        if let Some(profile) =
                            self.source_entity(name).and_then(|e| e.profile.clone())
                        {
                            stack
                                .data_mut()
                                .set_other("minecraft:profile", Some(profile));
                        }
                    }
                }
                // SetFireworksFunction: the flight duration and the
                // explosions list operation over the `fireworks` component
                // the stack already has.
                "minecraft:set_fireworks" => {
                    let (mut flight, mut explosions) = stack
                        .data()
                        .and_then(|d| d.fireworks.clone())
                        .unwrap_or((0, Vec::new()));
                    if let Some(duration) = f["flight_duration"].as_i64() {
                        flight = (duration & 0xFF) as u8;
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
                        explosions = horizon_world::loot::list_operation_capped(
                            &spec,
                            explosions,
                            256,
                            |v| {
                                let p = horizon_world::loot::explosion_from_json(v);
                                crate::firework::FireworkExplosion {
                                    shape: crate::firework::FireworkShape::from_name(&p.shape),
                                    colors: p.colors.iter().map(|c| *c as u32).collect(),
                                    fade: p.fade_colors.iter().map(|c| *c as u32).collect(),
                                    trail: p.trail,
                                    twinkle: p.twinkle,
                                }
                            },
                        );
                    }
                    stack.data_mut().fireworks = Some((flight, explosions));
                }
                // SetFireworkExplosionFunction: the fields it names over
                // the `firework_explosion` component the stack already has.
                "minecraft:set_firework_explosion" => {
                    let ints = |key: &str| {
                        f[key].as_array().map(|list| {
                            list.iter()
                                .filter_map(Value::as_i64)
                                .map(|n| n as u32)
                                .collect::<Vec<u32>>()
                        })
                    };
                    let data = stack.data_mut();
                    let explosion = data.firework_explosion.get_or_insert_default();
                    if let Some(shape) = f["shape"].as_str() {
                        explosion.shape = crate::firework::FireworkShape::from_name(shape);
                    }
                    if let Some(colors) = ints("colors") {
                        explosion.colors = colors;
                    }
                    if let Some(fade) = ints("fade_colors") {
                        explosion.fade = fade;
                    }
                    if let Some(trail) = f["has_trail"].as_bool() {
                        explosion.trail = trail;
                    }
                    if let Some(twinkle) = f["has_twinkle"].as_bool() {
                        explosion.twinkle = twinkle;
                    }
                }
                // CopyComponentsFunction: the source getter's components,
                // filtered by `include`/`exclude`, applied over the
                // stack's own. The block entity's collected components
                // are carried; an entity contributes the ones
                // `LootEntity::components` names.
                "minecraft:copy_components" => {
                    use horizon_core::nbt::Tag;
                    let source = f["source"].as_str().unwrap_or("");
                    let map: Vec<(String, Tag)> = if source == "block_entity" {
                        horizon_world::loot::current_native_loot_place()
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
                        self.source_entity(source)
                            .map(horizon_world::loot::LootEntity::components)
                            .unwrap_or_default()
                    };
                    let listed = |key: &str| -> Option<Vec<String>> {
                        f[key].as_array().map(|list| {
                            list.iter()
                                .filter_map(Value::as_str)
                                .map(loot_namespaced)
                                .collect()
                        })
                    };
                    let include = listed("include");
                    let exclude = listed("exclude");
                    for (id, tag) in map {
                        let included = include.as_ref().is_none_or(|l| l.contains(&id));
                        let excluded = exclude.as_ref().is_some_and(|l| l.contains(&id));
                        if included && !excluded {
                            // `ItemStack.set` drops a value equal to the item's own
                            // default: an empty container copied from the block
                            // entity leaves no component, and clears one an earlier
                            // function set.
                            if matches!(
                                id.as_str(),
                                "minecraft:container"
                                    | "minecraft:bees"
                                    | "minecraft:banner_patterns"
                            ) && matches!(&tag, Tag::List(l) if l.is_empty())
                            {
                                if stack.data().is_some() {
                                    stack.data_mut().set_loot_component(&id, &None);
                                }
                                continue;
                            }
                            stack.data_mut().set_loot_component(&id, &Some(tag));
                        }
                    }
                    // A temperate chicken's variant is an egg's own.
                    crate::item_data::clean_stack(stack, &self.items.component_defaults);
                }
                // SetRandomDyesFunction: that many dye colours picked at
                // random and mixed in (`DyedItemColor.applyDyes` also
                // takes the stack down to one).
                "minecraft:set_random_dyes" => {
                    let rolls = Self::int_number(&f["number_of_dyes"], random);
                    if rolls > 0 {
                        let dyes: Vec<usize> = (0..rolls)
                            .map(|_| random.next_int_bound(16).unwrap_or(0) as usize)
                            .collect();
                        let current = stack.data().and_then(|d| d.dyed_color);
                        stack.count = 1;
                        stack.data_mut().dyed_color =
                            Some(horizon_world::loot::apply_dyes(current, &dyes));
                    }
                }
                // SetRandomPotionFunction: one potion from `options`
                // (or the whole registry when it names none) becomes the
                // stack's `potion_contents` potion, its custom fields kept.
                "minecraft:set_random_potion" => {
                    let pick: Option<String> = if f["options"].is_null() {
                        let pick = random
                            .next_int_bound(horizon_world::loot::VANILLA_POTIONS.len() as i32)
                            .unwrap_or(0) as usize;
                        Some(horizon_world::loot::VANILLA_POTIONS[pick].to_owned())
                    } else {
                        let options: Vec<String> = match &f["options"] {
                            Value::String(s) if s.starts_with('#') => {
                                let tag = horizon_world::datafix::dynamic::namespaced(
                                    s.trim_start_matches('#'),
                                );
                                self.items
                                    .potion_tag_order
                                    .get(&tag)
                                    .cloned()
                                    .unwrap_or_default()
                            }
                            Value::String(s) => vec![s.clone()],
                            Value::Array(a) => a
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect(),
                            _ => Vec::new(),
                        };
                        if options.is_empty() {
                            None
                        } else {
                            let pick =
                                random.next_int_bound(options.len() as i32).unwrap_or(0) as usize;
                            Some(loot_namespaced(&options[pick]))
                        }
                    };
                    if let Some(id) = pick {
                        *stack = std::mem::replace(stack, ItemStack::new("minecraft:air", 0))
                            .with_potion(&id);
                    }
                }
                "minecraft:set_components" => {
                    let applied = apply_components(stack, &f["components"], self.items);
                    // The patch replaces or removes the `map_id` the search would set.
                    if applied
                        && f["components"]
                            .as_object()
                            .into_iter()
                            .flatten()
                            .any(|(key, _)| {
                                loot_namespaced(key.trim_start_matches('!')) == "minecraft:map_id"
                            })
                    {
                        *map = None;
                    }
                }
                "minecraft:sequence" => {
                    if self.modifiers(&f["functions"], stack, map, random) {
                        return true;
                    }
                }
                "minecraft:filtered" => {
                    if self.filtered(f, stack, map, random) {
                        return true;
                    }
                }
                "minecraft:discard" => {
                    *stack = ItemStack::new("minecraft:air", 0);
                    *map = None;
                }
                "minecraft:exploration_map" => {
                    if !stack.is_empty() {
                        *map = Some(horizon_world::loot::ExplorationMap::from_json(f));
                    }
                }
                // A mod's own kind: the function hook changes the stack, as it
                // does in the main loot engine.
                k if k.contains(':') && !k.starts_with("minecraft:") => {
                    let ctx = self.native_loot_context(random);
                    mod_function(k, f, &ctx, stack, |kind, data, ctx, stack| {
                        horizon_world::loot::native_invoke_loot_function(
                            kind, data, ctx, stack, self.items,
                        );
                    });
                }
                // Every other vanilla function is the world's loot engine's.
                _ => self.shared_function(f, stack, map, random),
            }
        }
        false
    }
}

/// An id as written in a table, with the `minecraft` namespace its codecs
/// default a bare or empty-namespace name to.
pub(super) fn loot_namespaced(id: &str) -> String {
    horizon_world::datafix::dynamic::namespaced(id)
}

/// `value` as `OptionalFieldCodec` reads it: a field written as `null` is absent.
pub(super) fn without_nulls(value: &Value) -> Value {
    match value {
        Value::Object(fields) => fields
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| (k.clone(), without_nulls(v)))
            .collect(),
        Value::Array(values) => values.iter().map(without_nulls).collect(),
        _ => value.clone(),
    }
}

/// `SetComponentsFunction.run`: `ItemStack.applyComponentsAndValidate` with
/// the patch (`!id` removes a component), so a patch whose result fails
/// `validateStrict` — count over a lowered max stack size, max damage beside
/// stackability, an over-size or overweight contained stack — reverts to the
/// pre-patch stack whole, as vanilla's `restorePatch` does. The validating
/// port is the one `/item modify` uses; modelled components (a potion's
/// contents, a book's pages) land in their fields through it too.
pub(super) fn apply_components(stack: &mut ItemStack, patch: &Value, items: &Items) -> bool {
    use horizon_core::nbt::Tag;
    let mut compound = horizon_core::nbt::Compound::new();
    for (key, value) in patch.as_object().into_iter().flatten() {
        let (removed, id) = key
            .strip_prefix('!')
            .map_or((false, &**key), |id| (true, id));
        let id = if id.contains(':') {
            id.to_owned()
        } else {
            format!("minecraft:{id}")
        };
        let value = if removed {
            Tag::compound(Vec::<(&str, Tag)>::new())
        } else {
            crate::item_data::component_json_to_tag(&id, value)
        };
        let key = if removed { format!("!{id}") } else { id };
        compound.insert(key.as_str().into(), value);
    }
    crate::item_data::apply_components_and_validate(stack, &compound, items)
}

/// The items engine's stack as the loot engine's (`LootStack`), for a mod's
/// function hook: the parts of it the hook can change and the engine takes
/// back. Saved components retain their exact NBT types.
pub(super) fn loot_of(stack: &ItemStack) -> horizon_world::loot::LootStack {
    let mut components: Vec<(String, Option<horizon_core::nbt::Tag>)> = Vec::new();
    if let Some(data) = stack.data() {
        for (id, value) in &data.other {
            components.push((id.clone(), Some(value.clone())));
        }
        if let Some(name) = &data.custom_name {
            components.push(("minecraft:custom_name".to_owned(), Some(name.clone())));
        }
        if let Some(trim) = &data.trim {
            components.push((
                "minecraft:trim".to_owned(),
                Some(crate::item_data::trim::to_nbt(trim)),
            ));
        }
    }
    horizon_world::loot::LootStack {
        item: stack.item.to_string(),
        count: stack.count as i32,
        damage: stack.damage as i32,
        enchantments: stack
            .crafting_enchantments()
            .iter()
            .map(|(id, level)| (id.to_string(), *level as i32))
            .collect(),
        potion: stack.potion().map(str::to_owned),
        map: false,
        exploration: None,
        ominous_amplifier: stack
            .data()
            .and_then(|d| d.ominous_amplifier)
            .map(i32::from),
        stew_effects: stack
            .data()
            .map(|d| {
                d.stew_effects
                    .iter()
                    .map(|(effect, ticks)| (effect.to_string(), *ticks))
                    .collect()
            })
            .unwrap_or_default(),
        names: Vec::new(),
        components,
    }
}

/// What a mod's loot function left in its stack, applied to the engine's.
/// Only what changed is written, so a field the hook did not touch keeps the
/// engine's own form of it.
pub(super) fn apply_loot(
    before: &horizon_world::loot::LootStack,
    after: &horizon_world::loot::LootStack,
    stack: &mut ItemStack,
) {
    if after.item != before.item {
        stack.item = Arc::from(after.item.as_str());
    }
    if after.count != before.count {
        stack.count = after.count.max(0) as u32;
    }
    if after.damage != before.damage {
        stack.damage = after.damage.max(0) as u32;
    }
    if after.enchantments != before.enchantments {
        let levels = after
            .enchantments
            .iter()
            .filter(|(_, level)| *level > 0)
            .map(|(id, level)| (Arc::from(id.as_str()), *level as u32))
            .collect();
        stack.set_crafting_enchantments(levels);
    }
    if after.potion != before.potion {
        stack.data_mut().potion = after.potion.as_deref().map(Arc::from);
    }
    if after.ominous_amplifier != before.ominous_amplifier {
        stack.data_mut().ominous_amplifier = after.ominous_amplifier.map(|a| a.clamp(0, 255) as u8);
    }
    if after.stew_effects != before.stew_effects {
        stack.data_mut().stew_effects = after
            .stew_effects
            .iter()
            .map(|(effect, ticks)| (Arc::from(effect.as_str()), *ticks))
            .collect();
    }
    // `SetNameFunction`'s components: the names the hook set.
    for (id, text) in &after.names {
        if !before.names.iter().any(|(i, t)| i == id && t == text) {
            stack.data_mut().set_loot_name(id, text);
        }
    }
    // `SetComponentsFunction`'s patch: the components the hook changed or
    // added are set, and the ones it dropped (gone from the stack) removed.
    for (id, value) in &after.components {
        // Replay changed per-ID sequences in order, not unchanged captured values:
        // an unrelated patch must not undo a separately edited loot name.
        let unchanged = before
            .components
            .iter()
            .filter(|(key, _)| key == id)
            .map(|(_, value)| value)
            .eq(after
                .components
                .iter()
                .filter(|(key, _)| key == id)
                .map(|(_, value)| value));
        if !unchanged {
            stack.data_mut().set_loot_component(id, value);
        }
    }
    for (id, _) in &before.components {
        if !after.components.iter().any(|(i, _)| i == id) {
            stack.data_mut().set_loot_component(id, &None);
        }
    }
    stack.tidy();
}

/// `native_invoke_loot_function` with the items engine's stack: the stack as the
/// loot engine's, the hook, and back what it changed. `hook` is the hook
/// point (`horizon_world::loot::native_invoke_loot_function`); a test passes its own.
pub(super) fn mod_function(
    kind: &str,
    data: &Value,
    ctx: &horizon_world::loot::LootContext<'_>,
    stack: &mut ItemStack,
    hook: impl FnOnce(
        &str,
        &Value,
        &horizon_world::loot::LootContext<'_>,
        &mut horizon_world::loot::LootStack,
    ),
) {
    let before = loot_of(stack);
    let mut after = before.clone();
    hook(kind, data, ctx, &mut after);
    apply_loot(&before, &after, stack);
}
