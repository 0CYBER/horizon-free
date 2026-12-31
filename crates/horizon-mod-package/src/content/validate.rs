// Included in content.rs to preserve its existing module scope.

impl Content {
    /// Where content may go, and the declarations.
    fn check(&mut self, manifest: &Manifest, declared: &[String]) -> Result<(), String> {
        let id = manifest.id.as_str();
        let mut blocks = Vec::new();
        let mut items = Vec::new();
        let mut effects = Vec::new();
        let mut potions = Vec::new();
        let mut tabs = Vec::new();
        let mut fluids = Vec::new();
        let mut fluid_interactions = Vec::new();
        let mut types = Vec::new();
        let mut menus = Vec::new();
        let mut machines = Vec::new();
        let mut vanilla_shapes = Vec::new();
        for name in &self.files {
            let mut parts = name.splitn(3, '/');
            let (top, namespace, rest) = (
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
            );
            let owned = manifest.owned_namespaces().any(|owned| owned == namespace);
            check_namespace(name, manifest)?;
            let Some(decl) = (owned && top == "data")
                .then(|| rest.strip_prefix("horizon/"))
                .flatten()
            else {
                continue;
            };
            // A server or both_optional package's registry declaration refuses the whole package
            // by name (`server_only_refusal`), so it is not parsed: a malformed one must not turn
            // that refusal into a skipped content error.
            if matches!(
                manifest.side,
                crate::manifest::Side::Server | crate::manifest::Side::BothOptional
            ) {
                continue;
            }
            let parse = |kind: &str| -> Option<String> {
                let path = decl
                    .strip_prefix(kind)?
                    .strip_prefix('/')?
                    .strip_suffix(".json")?;
                Some(format!("{namespace}:{path}"))
            };
            if let Some(block) = parse("block") {
                blocks.push((block, name.clone()));
            } else if let Some(item) = parse("item") {
                items.push((item, name.clone()));
            } else if let Some(effect) = parse("mob_effect") {
                effects.push((effect, name.clone()));
            } else if let Some(potion) = parse("potion") {
                potions.push((potion, name.clone()));
            } else if let Some(tab) = parse("creative_tab") {
                tabs.push((tab, name.clone()));
            } else if let Some(fluid) = parse("fluid") {
                fluids.push((fluid, name.clone()));
            } else if parse("fluid_interaction").is_some() {
                fluid_interactions.push(name.clone());
            } else if let Some(kind) = parse("entity_type") {
                types.push((kind, name.clone()));
            } else if let Some(menu) = parse("menu") {
                menus.push((menu, name.clone()));
            } else if let Some(machine) = parse("machine") {
                machines.push((machine, name.clone()));
            } else if parse("vanilla_block_shapes").is_some() {
                vanilla_shapes.push(name.clone());
            } else {
                return Err(format!(
                    "{name}: data/{id}/horizon/ holds block/, item/, mob_effect/, potion/, creative_tab/, fluid/, fluid_interaction/, entity_type/, menu/, machine/ and vanilla_block_shapes/*.json only"
                ));
            }
        }
        // One reader for every declaration: opening a packaged mod reads its
        // whole index, so a reader per file made loading a big mod quadratic.
        let source = self.source.clone();
        let mut reader = reader_of(&source)?;
        for name in vanilla_shapes {
            let file: VanillaBlockShapes =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            file.check().map_err(|e| format!("{name}: {e}"))?;
            self.vanilla_shapes.push(file);
        }
        for name in fluid_interactions {
            let rule: FluidInteraction =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            rule.check().map_err(|e| format!("{name}: {e}"))?;
            if let Some(e) = (self.fluid_interactions.iter()).find_map(|other| rule.clash(other)) {
                return Err(format!("{name}: {e}"));
            }
            self.fluid_interactions.push(rule);
        }
        let mut ids = BTreeSet::new();
        for (block, name) in blocks {
            let file: BlockFile =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if file
                .connects_to
                .as_ref()
                .is_some_and(|t| !t.starts_with('#'))
            {
                return Err(format!(
                    "{name}: connects_to is a block tag, #namespace:path"
                ));
            }
            let block = Block {
                id: block,
                template: file.template,
                growing_plant: file.growing_plant,
                properties: file.properties,
                shapes: file.shapes,
                collision_shapes: file.collision_shapes,
                outline_context_shapes: file.outline_context_shapes,
                collision_context_shapes: file.collision_context_shapes,
                interaction_shapes: file.interaction_shapes,
                state_light: file.state_light,
                state_properties: file.state_properties,
                default_state: file.default_state,
                item: file.item,
                own_item_name: !file.use_block_description_prefix,
                open_sound: file.open_sound,
                close_sound: file.close_sound,
                block_item: file.block_item,
                pick_item: file.pick_item,
                components: file.components,
                menu: file.menu,
                connects_to: file
                    .connects_to
                    .map(|t| t.trim_start_matches('#').to_owned()),
                thickness: file.thickness,
                wood_type: file.wood_type,
                wall_block: file.wall_block,
                attachment_direction: file.attachment_direction,
                sign_text_color: file.sign_text_color,
                sign_text_glow: file.sign_text_glow,
                base_block: file.base_block,
                scaffolding_collision: file.scaffolding_collision,
                shapes_from_block_entity: file.shapes_from_block_entity,
                suspicious_stew_effects: file.suspicious_stew_effects,
            };
            check_block(&block).map_err(|e| format!("{name}: {e}"))?;
            if let Some(without) = file.without_mod {
                check_without_mod(&without).map_err(|e| format!("{name}: {e}"))?;
                self.blocks_without_mod.insert(block.id.clone(), without);
            }
            if block.item {
                ids.insert(block.id.clone());
            }
            self.block_files.insert(block.id.clone(), name);
            self.blocks.push(block);
        }
        check_growing_plant_pairs(&self.blocks.iter().collect::<Vec<_>>(), &self.namespaces)?;
        // After every block, so a wall form may be declared in a later file.
        check_wall_pairs(&self.blocks.iter().collect::<Vec<_>>())?;
        let mut remainders = Vec::new();
        for (item, name) in items {
            let file: ItemFile =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            let item = Item {
                id: item,
                template: file.template,
                max_stack_size: file.max_stack_size,
                rarity: file.rarity,
                components: file.components,
                crafting_remainder: file.crafting_remainder,
                block: file.block,
                arm_pose: file.arm_pose,
                shrink_after_ticks: file.shrink_after_ticks,
            };
            check_item(&item).map_err(|e| format!("{name}: {e}"))?;
            if let Some(without) = file.without_mod {
                check_without_mod(&without).map_err(|e| format!("{name}: {e}"))?;
                self.items_without_mod.insert(item.id.clone(), without);
            }
            if !ids.insert(item.id.clone()) {
                return Err(format!("{name}: {} is also a block's item", item.id));
            }
            if let Some(rest) = &item.crafting_remainder {
                remainders.push((name, rest.clone()));
            }
            self.items.push(item);
        }
        for (effect, name) in effects {
            let file: MobEffect =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if file.color > 0xFF_FFFF {
                return Err(format!("{name}: color is RGB, 0 to 16777215 (0xFFFFFF)"));
            }
            let mut seen_modifier_ids = BTreeSet::new();
            for m in &file.attribute_modifiers {
                if !namespaced_id(&m.attribute) {
                    return Err(format!(
                        "{name}: attribute_modifiers attribute {:?} must be a namespaced id",
                        m.attribute
                    ));
                }
                if !namespaced_id(&m.id) {
                    return Err(format!(
                        "{name}: attribute_modifiers id {:?} must be a namespaced id",
                        m.id
                    ));
                }
                if !m.amount.is_finite() {
                    return Err(format!(
                        "{name}: attribute_modifiers {:?} amount must be finite",
                        m.id
                    ));
                }
                if !ATTRIBUTE_MODIFIER_OPERATIONS.contains(&m.operation.as_str()) {
                    return Err(format!(
                        "{name}: attribute_modifiers {:?} unknown operation {:?} (expected one of add_value, add_multiplied_base, add_multiplied_total)",
                        m.id, m.operation
                    ));
                }
                if !seen_modifier_ids.insert(m.id.as_str()) {
                    return Err(format!(
                        "{name}: duplicate attribute_modifiers id {:?}",
                        m.id
                    ));
                }
            }
            self.effects.push(MobEffect { id: effect, ..file });
        }
        for (potion, name) in potions {
            let mut file: Potion =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            for e in &file.effects {
                if !namespaced_id(&e.id) {
                    return Err(format!(
                        "{name}: effects id {:?} must be a namespaced id",
                        e.id
                    ));
                }
                if e.duration < -1 {
                    return Err(format!(
                        "{name}: effects duration is in ticks, -1 for ever, not {}",
                        e.duration
                    ));
                }
            }
            if file.name.is_empty() {
                file.name = potion
                    .split_once(':')
                    .map_or(potion.as_str(), |(_, path)| path)
                    .to_owned();
            }
            self.potions.push(Potion { id: potion, ..file });
        }
        // After every item, so a remainder may be declared in a later file.
        for (name, rest) in remainders {
            if rest == "minecraft:air" {
                return Err(format!(
                    "{name}: crafting_remainder {rest:?} is no remainder (leave it out)"
                ));
            }
            if !vanilla_id(&rest) && !ids.contains(&rest) && !declared.contains(&rest) {
                return Err(format!(
                    "{name}: crafting_remainder {rest:?} is not a vanilla item (minecraft:...) or one of this mod's"
                ));
            }
        }
        for (tab, name) in tabs {
            let file: CreativeTabFile =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if !namespaced_id(&tab) {
                return Err(format!(
                    "{name}: expected a valid creative tab id (namespace:path)"
                ));
            }
            let (icon, icon_components) =
                creative_tab_entry(&name, file.icon, CreativeTabSlot::Icon)?;
            let mut items = Vec::with_capacity(file.items.len());
            for (index, entry) in file.items.into_iter().enumerate() {
                let (id, components) =
                    creative_tab_entry(&name, entry, CreativeTabSlot::Item(index))?;
                items.push(CreativeTabItem { id, components });
            }
            for (field, anchor) in [("before", &file.before), ("after", &file.after)] {
                if let Some(anchor) = anchor
                    && (!namespaced_id(anchor) || anchor.starts_with("minecraft:"))
                {
                    return Err(format!(
                        "{name}: {field} must name a custom tab (namespace:path)"
                    ));
                }
            }
            self.creative_tabs.push(CreativeTab {
                id: tab,
                title: file.title,
                icon,
                icon_components,
                items,
                before: file.before,
                after: file.after,
            });
        }
        if self
            .creative_tabs
            .iter()
            .any(|t| t.before.is_some() || t.after.is_some())
        {
            let mut tabs: Vec<_> = self.creative_tabs.iter().collect();
            let ids: BTreeSet<_> = tabs.iter().map(|t| t.id.as_str()).collect();
            for tab in &tabs {
                for (field, anchor) in [("before", &tab.before), ("after", &tab.after)] {
                    if let Some(anchor) = anchor
                        && let Some((namespace, _)) = anchor.split_once(':')
                        && manifest.owned_namespaces().any(|owned| owned == namespace)
                        && !ids.contains(anchor.as_str())
                    {
                        return Err(format!(
                            "{}: {field} names undeclared creative tab {anchor:?}",
                            tab.id
                        ));
                    }
                }
            }
            sort_creative_tabs(&mut tabs)?;
        }
        let mut fluid_names = BTreeSet::new();
        let mut block_ids: BTreeSet<String> = self.blocks.iter().map(|b| b.id.clone()).collect();
        let mut item_ids: BTreeSet<String> = self.items.iter().map(|i| i.id.clone()).collect();
        for (fluid, name) in fluids {
            let file: FluidFile =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if file.sprite.as_deref().is_some_and(|s| !namespaced_id(s)) {
                return Err(format!(
                    "{name}: sprite is an atlas sprite id (namespace:path)"
                ));
            }
            let light_level = file.light_level.unwrap_or(0);
            if light_level > 15 {
                return Err(format!("{name}: light_level is 0 to 15"));
            }
            let fluid_namespace = fluid.split_once(':').map(|(ns, _)| ns).unwrap_or("");
            if let Some(bucket_item) = &file.bucket_item {
                if !namespaced_id(bucket_item) {
                    return Err(format!(
                        "{name}: bucket_item is a namespaced identifier (namespace:path)"
                    ));
                }
                if file.world.as_ref().is_some_and(|w| w.bucket)
                    && bucket_item.split_once(':').map(|(ns, _)| ns) != Some(fluid_namespace)
                {
                    return Err(format!(
                        "{name}: bucket_item {bucket_item:?} must be in namespace {fluid_namespace:?} when world.bucket is true"
                    ));
                }
            }
            if let Some(world) = &file.world {
                world.check().map_err(|e| format!("{name}: world: {e}"))?;
                if let Some(flowing) = &world.flowing {
                    if flowing.split_once(':').map(|(ns, _)| ns) != Some(fluid_namespace) {
                        return Err(format!(
                            "{name}: world.flowing {flowing:?} must be in namespace {fluid_namespace:?}"
                        ));
                    }
                    if flowing == &fluid {
                        return Err(format!(
                            "{name}: world.flowing cannot be the fluid's own id {fluid:?}"
                        ));
                    }
                }
            }
            let look = FluidLook {
                id: fluid,
                sprite: file.sprite,
                tint: file.tint,
                bucket_item: file.bucket_item,
                light_level,
                world: file.world,
            };
            // Every registry name a fluid takes: its id, and its flowing form if it flows.
            if fluid_names.contains(&look.id)
                || (look.world.is_some() && fluid_names.contains(&look.flowing_id()))
            {
                return Err(format!("{name}: fluid name declared twice"));
            }
            if let Some(block) = look.world_block() {
                if !block_ids.insert(block.id.clone()) {
                    return Err(format!("{name}: block {} is declared twice", block.id));
                }
                self.blocks.push(block);
            }
            if let Some(item) = look.world_bucket() {
                if !item_ids.insert(item.id.clone()) {
                    return Err(format!("{name}: item {} is declared twice", item.id));
                }
                self.items.push(item);
            }
            fluid_names.insert(look.id.clone());
            if look.world.is_some() {
                fluid_names.insert(look.flowing_id());
            }
            self.fluids.push(look);
        }
        for (kind, name) in types {
            let file: EntityType =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            file.sounds.validate(&kind)?;
            if !ENTITY_TEMPLATES.contains(&file.template.as_str()) {
                return Err(format!(
                    "{name}: template {:?} is not one of {ENTITY_TEMPLATES:?}",
                    file.template
                ));
            }
            file.validate_raid_waves(&name)?;
            if file.is_living() {
                // a mob is spawned, not thrown: nothing throws it, and its
                // attack is its `minecraft:attack_damage`.
                if file.item.is_some() || file.damage != 0.0 {
                    return Err(format!(
                        "{name}: a living type has no item or damage (its template is {})",
                        file.template
                    ));
                }
                for (attribute, value) in &file.attributes {
                    let id_like = attribute
                        .split_once(':')
                        .is_some_and(|(n, p)| !n.is_empty() && !p.is_empty());
                    if !id_like {
                        return Err(format!(
                            "{name}: attribute {attribute:?} is an attribute id (namespace:path)"
                        ));
                    }
                    if !value.is_finite() {
                        return Err(format!("{name}: attribute {attribute} is a finite number"));
                    }
                }
                for pt in &file.passenger_attachments {
                    if !pt.iter().all(|f| f.is_finite()) {
                        return Err(format!("{name}: passenger attachments are finite numbers"));
                    }
                }
                file.validate_box(&name)?;
                file.validate_baby_and_experience(&name)?;
                self.entity_types.push(EntityType { id: kind, ..file });
                continue;
            }
            if !file.attributes.is_empty() {
                return Err(format!(
                    "{name}: only a living type has attributes (its template is {})",
                    file.template
                ));
            }
            file.validate_thrown_attachments_and_sounds(&name)?;
            let Some(item) = &file.item else {
                return Err(format!(
                    "{name}: a thrown type names the item that throws it"
                ));
            };
            // its own item, so no vanilla item loses its use to it.
            if !ids.contains(item) {
                return Err(format!(
                    "{name}: item {item:?} is not one of this mod's items"
                ));
            }
            if self
                .entity_types
                .iter()
                .any(|t| t.item.as_ref() == Some(item))
            {
                return Err(format!(
                    "{name}: item {item:?} already throws another entity type"
                ));
            }
            if !(file.damage.is_finite() && file.damage >= 0.0) {
                return Err(format!("{name}: damage is 0 or more"));
            }
            self.entity_types.push(EntityType { id: kind, ..file });
        }
        for (menu, name) in menus {
            let file: MenuType =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if !(1..=MAX_MENU_SLOTS).contains(&file.slots) || file.data_slots > MAX_MENU_SLOTS {
                return Err(format!(
                    "{name}: slots is 1 to {MAX_MENU_SLOTS}, data_slots 0 to {MAX_MENU_SLOTS}"
                ));
            }
            let mut seen = BTreeSet::new();
            for &r in &file.results {
                if r >= file.slots {
                    return Err(format!(
                        "{name}: result {r} is past the last slot, {}",
                        file.slots - 1
                    ));
                }
                if !seen.insert(r) {
                    return Err(format!("{name}: result {r} is listed twice"));
                }
            }
            let mut seen_inputs = BTreeSet::new();
            for &i in &file.inputs {
                if i >= file.slots {
                    return Err(format!(
                        "{name}: input {i} is past the last slot, {}",
                        file.slots - 1
                    ));
                }
                if !seen_inputs.insert(i) {
                    return Err(format!("{name}: input {i} is listed twice"));
                }
                if seen.contains(&i) {
                    return Err(format!("{name}: input {i} is also a result"));
                }
            }
            if let Some(c) = file.crafting {
                let end = u32::from(c.grid) + u32::from(c.size) * u32::from(c.size);
                if !matches!(c.size, 2 | 3) {
                    return Err(format!("{name}: crafting size is 2 or 3"));
                }
                if end > u32::from(file.slots) || c.result >= file.slots {
                    return Err(format!(
                        "{name}: the crafting grid and result are slots below {}",
                        file.slots
                    ));
                }
                if (u32::from(c.grid)..end).contains(&u32::from(c.result)) {
                    return Err(format!("{name}: the crafting result is in its grid"));
                }
                if file
                    .results
                    .iter()
                    .any(|&r| r == c.result || (u32::from(c.grid)..end).contains(&u32::from(r)))
                {
                    return Err(format!(
                        "{name}: results lists a crafting slot (the result is take-only already)"
                    ));
                }
                if file
                    .inputs
                    .iter()
                    .any(|&i| i == c.result || (u32::from(c.grid)..end).contains(&u32::from(i)))
                {
                    return Err(format!("{name}: inputs lists a crafting slot"));
                }
            }
            if let Some(l) = file.links {
                let linked = l.range();
                if l.count == 0 || linked.end > u32::from(file.slots) {
                    return Err(format!(
                        "{name}: links are 1 or more slots below {}",
                        file.slots
                    ));
                }
                if file.results.iter().any(|&r| linked.contains(&u32::from(r))) {
                    return Err(format!("{name}: results lists a linked slot"));
                }
                if let Some(c) = file.crafting {
                    let end = u32::from(c.grid) + u32::from(c.size) * u32::from(c.size);
                    if linked.contains(&u32::from(c.result))
                        || (u32::from(c.grid)..end).any(|s| linked.contains(&s))
                    {
                        return Err(format!("{name}: links overlap the crafting slots"));
                    }
                }
            }
            self.menu_types.push(MenuType { id: menu, ..file });
        }
        for (machine, name) in machines {
            let file: Machine =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            file.check().map_err(|e| format!("{name}: {e}"))?;
            self.machines.push(Machine {
                id: machine,
                ..file
            });
        }
        // After every menu, so a block may name one declared in a later file.
        let menu_ids: BTreeSet<&str> = self.menu_types.iter().map(|m| m.id.as_str()).collect();
        for block in &self.blocks {
            if let Some(menu) = &block.menu
                && !menu_ids.contains(menu.as_str())
            {
                return Err(format!(
                    "{}: menu {menu:?} is not one of this mod's menu/ declarations",
                    block.id
                ));
            }
        }
        Ok(())
    }
}

/// Namespaced component types, removals as `{}`, and none of `fields`,
/// which the file sets with its own keys.
fn check_components(
    components: &BTreeMap<String, serde_json::Value>,
    fields: &[&str],
) -> Result<(), String> {
    for (key, value) in components {
        let (removed, kind) = match key.strip_prefix('!') {
            Some(kind) => (true, kind),
            None => (false, key.as_str()),
        };
        if !namespaced_id(kind) {
            return Err(format!("component {key:?} must be namespaced and valid"));
        }
        if let Some(own) = kind
            .strip_prefix("minecraft:")
            .filter(|k| fields.contains(k))
        {
            return Err(format!("component {key:?}: set {own} instead"));
        }
        if removed && !value.as_object().is_some_and(|o| o.is_empty()) {
            return Err(format!("component {key:?}: a removal's value is {{}}"));
        }
    }
    Ok(())
}

/// A `without_mod` field names a vanilla block or item: the only ones there are without the mod.
fn check_without_mod(id: &str) -> Result<(), String> {
    if vanilla_id(id) {
        return Ok(());
    }
    Err(format!(
        "without_mod {id:?} is not a vanilla id (minecraft:...)"
    ))
}

/// An item's fields, as a file or code gives them.
fn check_item(item: &Item) -> Result<(), String> {
    if !vanilla_id(&item.template) {
        return Err(format!(
            "template {:?} is not a vanilla item (minecraft:...)",
            item.template
        ));
    }
    if item.block.as_ref().is_some_and(|id| !namespaced_id(id)) {
        return Err("block must be a namespaced block id".into());
    }
    if item.max_stack_size.is_some_and(|n| !(1..=99).contains(&n)) {
        return Err("max_stack_size is 1 to 99".into());
    }
    if let Some(block) = &item.block
        && (!namespaced_id(block)
            || block.split_once(':').map(|(ns, _)| ns) != item.id.split_once(':').map(|(ns, _)| ns)
                && !vanilla_id(block))
    {
        return Err("block is a vanilla block or a block in this item's namespace".into());
    }
    // Carry emits the action on an inert template. Inheriting a consumable
    // or adding another use component would give the item two finish paths.
    if item.shrink_after_ticks.is_some()
        && (item.template != "minecraft:stick"
            || item.block.is_some()
            || !item.components.is_empty())
    {
        return Err(
            "shrink_after_ticks requires minecraft:stick without a block or component patch".into(),
        );
    }
    check_components(&item.components, &["max_stack_size", "rarity"])
}

/// A block's fields, as a file or code gives them (`connects_to` without
/// its `#`).
fn check_block(file: &Block) -> Result<(), String> {
    if !vanilla_id(&file.template) {
        return Err(format!(
            "template {:?} is not a vanilla block (minecraft:...)",
            file.template
        ));
    }
    for shapes in file
        .shapes
        .iter()
        .chain(file.collision_shapes.iter())
        .chain(file.outline_context_shapes.values())
        .chain(file.collision_context_shapes.values())
        .chain(file.interaction_shapes.iter())
    {
        shapes.check()?;
    }
    if let Some(light) = &file.state_light {
        light.check()?;
    }
    for (name, property) in &file.state_properties {
        if !state_name(name) {
            return Err(format!(
                "state property {name:?} is lower case letters, digits and underscores"
            ));
        }
        if name == "waterlogged" && !matches!(property, StateProperty::Boolean) {
            return Err("state property \"waterlogged\" must be boolean".into());
        }
        let values = property.values();
        if values.is_empty() {
            return Err(format!("state property {name:?} needs a value"));
        }
        let mut seen = BTreeSet::new();
        for value in values {
            if !state_name(value) {
                return Err(format!(
                    "state property {name:?}: value {value:?} is lower case letters, digits and underscores"
                ));
            }
            if !seen.insert(value) {
                return Err(format!("state property {name:?}: value {value:?} repeats"));
            }
        }
    }
    for key in file.default_state.keys() {
        if !state_name(key) {
            return Err(format!(
                "default_state key {key:?} is lower case letters, digits and underscores"
            ));
        }
    }
    let p = &file.properties;
    if let Some(RandomTicks::States { property, values }) = &p.random_ticks {
        let declared = file
            .state_properties
            .get(property)
            .map(StateProperty::values);
        if declared.is_none_or(|all| {
            values.is_empty() || values.iter().any(|v| !all.contains(&v.as_str()))
        }) {
            return Err(format!(
                "random_ticks needs values of the block's own state property {property:?} (state_properties)"
            ));
        }
    }
    let finite = |v: Option<f32>| v.is_none_or(f32::is_finite);
    if !finite(p.hardness) || !finite(p.explosion_resistance) || !finite(p.friction) {
        return Err("hardness, explosion_resistance and friction are numbers".into());
    }
    if p.hardness.is_some_and(|h| h < 0.0 && h != -1.0) {
        return Err("hardness is 0 or more, or -1 (unbreakable)".into());
    }
    if p.explosion_resistance.is_some_and(|r| r < 0.0) {
        return Err("explosion_resistance is 0 or more".into());
    }
    if p.friction.is_some_and(|f| !(0.0..=2.0).contains(&f)) {
        return Err("friction is 0 to 2".into());
    }
    if p.light.is_some_and(|l| l > 15) {
        return Err("light is 0 to 15".into());
    }
    if p.map_color.is_some_and(|c| c > 61) {
        return Err("map_color is a MapColor id, 0 to 61".into());
    }
    if p.sounds.as_deref().is_some_and(|s| !vanilla_id(s)) {
        return Err("sounds names a vanilla block (minecraft:...)".into());
    }
    if !file.item && !file.components.is_empty() {
        return Err("item is false, so the block has no item to take components".into());
    }
    if !file.item && file.own_item_name {
        return Err("item is false, so the block has no item to name".into());
    }
    check_components(&file.components, &[])?;
    // A block file has no `max_stack_size` / `rarity` keys, so those two take the same checks here.
    if let Some(n) = file.components.get("minecraft:max_stack_size")
        && !n.as_u64().is_some_and(|n| (1..=99).contains(&n))
    {
        return Err("component \"minecraft:max_stack_size\" is an integer 1 to 99".into());
    }
    if let Some(r) = file.components.get("minecraft:rarity")
        && serde_json::from_value::<Rarity>(r.clone()).is_err()
    {
        return Err("component \"minecraft:rarity\" is common, uncommon, rare or epic".into());
    }
    if let Some(tag) = &file.connects_to {
        if file.template != "minecraft:chorus_plant" {
            return Err("connects_to needs template minecraft:chorus_plant (a PipeBlock)".into());
        }
        let id = tag.as_str();
        let valid = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-./".contains(c))
        };
        if !id
            .split_once(':')
            .is_some_and(|(ns, path)| valid(ns) && valid(path))
        {
            return Err("connects_to is a block tag, #namespace:path".into());
        }
    }
    match file.thickness {
        Some(_) if file.connects_to.is_none() => {
            return Err("thickness is a connecting block's (connects_to)".into());
        }
        Some(t) if !(2.0..=14.0).contains(&t) => return Err("thickness is 2 to 14 pixels".into()),
        Some(_) if file.shapes.is_some() => {
            return Err("thickness sets the shapes, so a block has one or the other".into());
        }
        _ => {}
    }
    if let Some(base) = &file.base_block {
        if file.template != "minecraft:farmland" {
            return Err("base_block needs template minecraft:farmland".into());
        }
        if !namespaced_id(base) {
            return Err("base_block is a block id, namespace:path".into());
        }
    }
    if let Some(family) = &file.growing_plant {
        if file.id != family.head {
            return Err("growing_plant must be declared on its head block".into());
        }
        if !namespaced_id(&family.head) || !namespaced_id(&family.body) {
            return Err("growing_plant head and body are namespaced block ids".into());
        }
        if family.head == family.body {
            return Err("growing_plant head and body must be different blocks".into());
        }
        if growing_plant_body_template(&file.template).is_none() {
            return Err("growing_plant needs a vanilla growing-plant head template".into());
        }
    }
    // Every vanilla `SignBlock`'s id ends in `_sign`, and no other block's does.
    let sign = file.template.ends_with("_sign");
    if let Some(wood) = &file.wood_type {
        if !sign {
            return Err("wood_type needs a vanilla sign template".into());
        }
        let (namespace, path) = wood.split_once(':').unwrap_or(("minecraft", wood));
        if !namespaced_id(&format!("{namespace}:{path}"))
            || check_path(&format!("assets/{namespace}/{path}")).is_err()
        {
            return Err("wood_type is a name, or namespace:path, in lower case".into());
        }
    }
    if let Some(color) = &file.sign_text_color {
        if !sign {
            return Err("sign_text_color needs a vanilla sign template".into());
        }
        if !DYE_COLORS.contains(&color.as_str()) {
            return Err("sign_text_color is a DyeColor name, such as white or light_blue".into());
        }
    }
    if file.sign_text_glow.is_some() && !sign {
        return Err("sign_text_glow needs a vanilla sign template".into());
    }
    for effect in &file.suspicious_stew_effects {
        if effect.duration <= 0 {
            return Err(format!(
                "suspicious_stew_effects duration for {:?} must be positive",
                effect.id
            ));
        }
        let qualified = if effect.id.contains(':') {
            std::borrow::Cow::Borrowed(effect.id.as_str())
        } else {
            std::borrow::Cow::Owned(format!("minecraft:{}", effect.id))
        };
        if !namespaced_id(&qualified) {
            return Err(format!(
                "suspicious_stew_effects id {:?} is a mob effect id, namespace:path",
                effect.id
            ));
        }
    }
    for (key, sound) in [
        ("open_sound", &file.open_sound),
        ("close_sound", &file.close_sound),
    ] {
        let Some(sound) = sound else { continue };
        if !file.template.ends_with("_fence_gate") {
            return Err(format!(
                "{key} needs a fence gate template (minecraft:*_fence_gate), not {}",
                file.template
            ));
        }
        if !namespaced_id(sound) {
            return Err(format!(
                "{key} {sound:?} is a sound event id, namespace:path"
            ));
        }
    }
    if let Some(item) = &file.block_item {
        if item == "none" {
            return Err("block_item is an item id; a block with no item is \"item\": false".into());
        }
        if file.item {
            return Err(
                "block_item is the item this block yields instead of its own, and item is true"
                    .into(),
            );
        }
        if !namespaced_id(item) {
            return Err("block_item is an item id, namespace:path".into());
        }
    }
    if let Some(item) = &file.pick_item
        && !namespaced_id(item)
    {
        return Err("pick_item is an item id, namespace:path".into());
    }
    if let Some(wall) = &file.wall_block {
        if sign && file.template.contains("_wall_") {
            return Err("wall_block needs a standing or ceiling sign, not a wall sign".into());
        }
        if !file.item {
            return Err("wall_block is where the item places the block, and item is false".into());
        }
        if !namespaced_id(wall) {
            return Err("wall_block is a block id, namespace:path".into());
        }
    }
    if let Some(direction) = file.attachment_direction.as_deref() {
        if file.wall_block.is_none() || !matches!(direction, "down" | "up") {
            return Err(
                "attachment_direction needs wall_block and must be \"down\" or \"up\"".into(),
            );
        }
        if sign && (direction == "up") != file.template.ends_with("_hanging_sign") {
            return Err("attachment_direction must match the sign template".into());
        }
    }
    Ok(())
}

fn growing_plant_body_template(head_template: &str) -> Option<&'static str> {
    match head_template {
        "minecraft:kelp" => Some("minecraft:kelp_plant"),
        "minecraft:cave_vines" => Some("minecraft:cave_vines_plant"),
        "minecraft:twisting_vines" => Some("minecraft:twisting_vines_plant"),
        "minecraft:weeping_vines" => Some("minecraft:weeping_vines_plant"),
        _ => None,
    }
}

fn check_growing_plant_pairs(blocks: &[&Block], namespaces: &[String]) -> Result<(), String> {
    let mut body_owners = BTreeMap::new();
    for head in blocks {
        let Some(family) = &head.growing_plant else {
            continue;
        };
        let body_is_owned = family
            .body
            .split_once(':')
            .is_some_and(|(namespace, _)| namespaces.iter().any(|owned| owned == namespace));
        if !body_is_owned {
            return Err(format!(
                "{}: growing_plant body {} must be one of this mod's blocks",
                head.id, family.body
            ));
        }
        if let Some(previous_head) = body_owners.insert(family.body.as_str(), head.id.as_str()) {
            return Err(format!(
                "{}: growing_plant body {} is already assigned to {previous_head}",
                head.id, family.body
            ));
        }
        let body = blocks
            .iter()
            .find(|block| block.id == family.body)
            .ok_or_else(|| {
                format!(
                    "{}: growing_plant body {} is not declared",
                    head.id, family.body
                )
            })?;
        let expected_template = growing_plant_body_template(&head.template)
            .expect("check_block validates growing_plant head templates");
        if body.template != expected_template {
            return Err(format!(
                "{}: growing_plant body {} must use template {expected_template}",
                head.id, family.body
            ));
        }
        if body.item || body.block_item.is_some() || body.pick_item.is_some() {
            return Err(format!(
                "{}: growing_plant body {} has no item, so it sets \"item\": false and no block_item or pick_item",
                head.id, family.body
            ));
        }
    }
    Ok(())
}

/// A wall form is owned by exactly one block item in the same mod. A wall form
/// cannot itself be a primary form, so chains and cycles are invalid.
fn check_wall_pairs(blocks: &[&Block]) -> Result<(), String> {
    // First block of each id, as `iter().find` would return it.
    let mut by_id: BTreeMap<&str, &Block> = BTreeMap::new();
    for block in blocks {
        by_id.entry(block.id.as_str()).or_insert(*block);
    }
    let mut paired = BTreeMap::new();
    for primary in blocks {
        let Some(wall) = &primary.wall_block else {
            continue;
        };
        let id = &primary.id;
        if id == wall {
            return Err(format!("{id}: wall_block must be a distinct block"));
        }
        let Some(block) = by_id.get(wall.as_str()).copied() else {
            return Err(format!(
                "{id}: wall_block {wall} is not one of this mod's blocks"
            ));
        };
        let form = if primary.template.ends_with("_hanging_sign") {
            Some("_wall_hanging_sign")
        } else {
            primary.template.ends_with("_sign").then_some("_wall_sign")
        };
        if let Some(form) = form
            && !block.template.ends_with(form)
        {
            return Err(format!(
                "{id}: wall_block {wall} needs a template ending in {form}"
            ));
        }
        if block.wall_block.is_some() {
            return Err(format!(
                "{id}: wall_block {wall} cannot itself declare wall_block"
            ));
        }
        if block.block_item.is_some() {
            return Err(format!(
                "{id}: wall_block {wall} shares the primary block's item, so it declares no block_item"
            ));
        }
        if block.pick_item.is_some() {
            return Err(format!(
                "{id}: wall_block {wall} picks the primary block's item, so it declares no pick_item"
            ));
        }
        if block.item {
            return Err(format!(
                "{id}: wall_block {wall} shares the primary block's item, so its own \"item\" is false"
            ));
        }
        fn text(b: &Block) -> (&str, bool) {
            (
                b.sign_text_color.as_deref().unwrap_or("black"),
                b.sign_text_glow.unwrap_or(false),
            )
        }
        if form.is_some() && text(primary) != text(block) {
            return Err(format!(
                "{id}: wall_block {wall} declares a different sign_text_color or sign_text_glow"
            ));
        }
        if let Some(other) = paired.insert(wall, id) {
            return Err(format!(
                "{id}: wall_block {wall} is already paired with {other}"
            ));
        }
    }
    Ok(())
}
