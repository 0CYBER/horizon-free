//! Building a content-mod `Plan` from declared blocks, items, entities, and vanilla templates.

use super::{
    ContentMod, ContentModRefused, J, KnownBlock, MAX_STATES, NewBlock, NewItem, Plan, Rename,
    ReservedBlockEntityNamespace, SkylightRule, UnknownBaseBlock, VanillaContexts, block_order,
    block_rules, combinations, component_patch, entity_types, fluids, lang_names, menu_types,
    mob_effects, potions, read_json, resolve_shapes, resolve_state_values, tab_stack_error,
    vanilla_contexts,
};
use crate::Result;
use horizon_core::{geometry::VoxelShape, nbt::Tag};
use horizon_mod_package::content::{
    Block, BlockEntityType, BlockShapes, CreativeTab, sort_creative_tabs,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::Path,
};

impl<'a> Plan<'a> {
    #[cfg(test)]
    pub(super) fn new(base: &Path, mods: &'a [ContentMod]) -> Result<Self> {
        Self::new_owned(base, mods, &mut None)
    }

    /// [`Plan::new`], with an error in one mod's declarations wrapped in a
    /// [`ContentModRefused`] naming that mod.
    pub(super) fn of_mods(base: &Path, mods: &'a [ContentMod]) -> Result<Self> {
        let mut owner = None;
        Self::new_owned(base, mods, &mut owner).map_err(|error| match owner {
            Some(id) => ContentModRefused {
                id: id.to_owned(),
                error,
            }
            .into(),
            None => error,
        })
    }

    /// `owner` is the mod whose declarations are being read when an error returns.
    pub(super) fn new_owned(
        base: &Path,
        mods: &'a [ContentMod],
        owner: &mut Option<&'a str>,
    ) -> Result<Self> {
        let any_blocks = mods.iter().any(|m| !m.content.blocks.is_empty());
        let any_block_entity_types = mods
            .iter()
            .any(|m| !m.content.block_entity_types.is_empty());
        let any_vanilla_shapes = mods.iter().any(|m| !m.content.vanilla_shapes.is_empty());
        let any_tabs = mods.iter().any(|m| !m.content.creative_tabs.is_empty());
        let item_places_block = mods
            .iter()
            .any(|m| m.content.items.iter().any(|i| i.block.is_some()));
        let needs_facts =
            any_blocks || any_block_entity_types || any_vanilla_shapes || item_places_block;
        let vanilla_items = if any_tabs {
            match base.join("items.json").exists() {
                true => match read_json(&base.join("items.json"))? {
                    J::Obj(entries) => entries.into_iter().map(|(id, _)| id).collect(),
                    _ => return Err("items.json is not an object".into()),
                },
                false => BTreeSet::new(),
            }
        } else {
            BTreeSet::new()
        };
        let rules = if any_blocks {
            block_rules::read_template_rules(base)?
        } else {
            block_rules::TemplateRules::default()
        };
        let facts_doc = if needs_facts {
            Some(read_json(&base.join("facts.json"))?)
        } else {
            None
        };
        let empty_facts = J::Obj(Vec::new());
        let facts = facts_doc.as_ref().unwrap_or(&empty_facts);
        let names: Vec<String> = if needs_facts {
            match facts.get("states") {
                Some(J::Arr(states)) => states
                    .iter()
                    .map(|s| match s {
                        J::Arr(row) => match row.first() {
                            Some(J::Str(name)) => Ok(name.clone()),
                            _ => Err("facts.json: a state without a name"),
                        },
                        _ => Err("facts.json: a state that is not a row"),
                    })
                    .collect::<std::result::Result<_, _>>()?,
                _ => return Err("facts.json: no states".into()),
            }
        } else {
            Vec::new()
        };
        let defaults: BTreeMap<String, u32> = if needs_facts {
            match facts.get("defaults") {
                Some(J::Obj(o)) => o
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_u32()?)))
                    .collect(),
                _ => return Err("facts.json: no defaults".into()),
            }
        } else {
            BTreeMap::new()
        };
        let range = |name: &str| -> Option<Range<u32>> {
            let start = names.iter().position(|n| n == name)?;
            let len = names[start..].iter().take_while(|n| *n == name).count();
            // A block's states are one run in registry order.
            (names[start + len..].iter().all(|n| n != name))
                .then_some(start as u32..(start + len) as u32)
        };
        let declared_ids: BTreeSet<&str> = mods
            .iter()
            .flat_map(|m| m.content.blocks.iter().map(|b| b.id.as_str()))
            .collect();
        let mut block_entity_types: Vec<(&str, &BlockEntityType)> = mods
            .iter()
            .flat_map(|m| {
                m.content
                    .block_entity_types
                    .iter()
                    .map(move |kind| (m.id.as_str(), kind))
            })
            .collect();
        block_entity_types.sort_by(|(_, a), (_, b)| a.id.cmp(&b.id));
        let mut block_entity_factories = BTreeMap::new();
        if !block_entity_types.is_empty() {
            let registry = read_json(&base.join("registries.json"))?;
            let Some(J::Obj(entries)) = registry
                .get("minecraft:block_entity_type")
                .and_then(|r| r.get("entries"))
            else {
                return Err("no minecraft:block_entity_type entries".into());
            };
            let mut ids: BTreeSet<&str> = entries.iter().map(|(id, _)| id.as_str()).collect();
            for (mod_id, kind) in &block_entity_types {
                *owner = Some(mod_id);
                if kind.id.starts_with("minecraft:") {
                    return Err(ReservedBlockEntityNamespace {
                        kind: kind.id.clone(),
                    }
                    .into());
                }
                if !ids.insert(&kind.id) {
                    return Err(format!("block entity type {} is already declared", kind.id).into());
                }
                for block in &kind.blocks {
                    let water_cauldron = block == crate::block_entity_types::WATER_CAULDRON
                        && crate::lan::chunks::block_entity_type(block).is_none();
                    if block.starts_with("minecraft:") && !water_cauldron {
                        return Err(format!(
                            "mod {mod_id}: block entity type {} cannot own vanilla block {block}",
                            kind.id
                        )
                        .into());
                    }
                    if !declared_ids.contains(block.as_str())
                        && !(water_cauldron && defaults.contains_key(block))
                    {
                        return Err(format!(
                            "block entity type {}: {block} is not a block",
                            kind.id
                        )
                        .into());
                    }
                    if let Some(previous) =
                        block_entity_factories.insert(block.as_str(), kind.id.as_str())
                    {
                        return Err(format!(
                            "block {block} belongs to both block entity types {previous} and {}",
                            kind.id
                        )
                        .into());
                    }
                }
            }
            *owner = None;
        }
        let mut blocks = Vec::new();
        let mut next = names.len() as u32;
        let mut sorted: Vec<&ContentMod> = mods.iter().collect();
        sorted.sort_by(|a, b| a.id.cmp(&b.id));
        let mut wanted_sounds = Vec::new();
        for m in &sorted {
            *owner = Some(&m.id);
            let mut declared: Vec<&Block> = m.content.blocks.iter().collect();
            declared.sort_by(|a, b| a.id.cmp(&b.id));
            for decl in declared {
                let base_block = match decl.base_block.as_deref() {
                    Some(base) if defaults.contains_key(base) || declared_ids.contains(base) => {
                        Some(KnownBlock(base))
                    }
                    Some(base) => {
                        return Err(UnknownBaseBlock {
                            block: decl.id.clone(),
                            base: base.to_owned(),
                        }
                        .into());
                    }
                    None => None,
                };
                if defaults.contains_key(&decl.id) {
                    return Err(format!("{}: {} is already a block", m.id, decl.id).into());
                }
                let states = range(&decl.template).ok_or_else(|| {
                    format!("{}: template {} is not a block", decl.id, decl.template)
                })?;
                let pipe_shapes = if let Some(size) = decl.thickness {
                    let Some(J::Arr(rows)) = facts.get("states") else {
                        unreachable!()
                    };
                    let shapes = states.clone().map(|id| {
                        let props = match &rows[id as usize] {
                            J::Arr(row) => row.get(4).and_then(|p| p.get("properties")),
                            _ => None,
                        };
                        let sides = ["down", "up", "north", "south", "west", "east"]
                            .map(|k| matches!(props.and_then(|p| p.get(k)), Some(J::Str(v)) if v == "true"));
                        horizon_world::collision::pipe_shape(size.into(), sides)
                    });
                    Some(shapes.collect::<std::io::Result<_>>()?)
                } else {
                    None
                };
                let mut default = *defaults.get(&decl.template).ok_or_else(|| {
                    format!(
                        "{}: template {} has no default state",
                        decl.id, decl.template
                    )
                })?;
                let Some(J::Arr(rows)) = facts.get("states") else {
                    unreachable!()
                };
                let properties = |id: u32| -> Option<&J> {
                    let J::Arr(row) = rows.get(id as usize)? else {
                        return None;
                    };
                    row.get(4)?.get("properties")
                };
                let decl_label = match m.content.block_file(&decl.id) {
                    Some(file) => format!("{file}: {}", decl.id),
                    None => decl.id.clone(),
                };
                // Its block entity publishes its shapes, so one must stand there: a block entity
                // type's, or the one a block with a menu gets.
                if decl.shapes_from_block_entity
                    && !block_entity_factories.contains_key(decl.id.as_str())
                    && decl.menu.is_none()
                {
                    return Err(format!(
                        "{decl_label}: shapes_from_block_entity needs a block entity type that \
                         owns the block"
                    )
                    .into());
                }
                for key in decl.state_properties.keys() {
                    if properties(default).is_some_and(|p| p.get(key).is_some()) {
                        return Err(format!(
                            "{decl_label}: state property {key} is already on {}",
                            decl.template
                        )
                        .into());
                    }
                }
                let declared_waterlogged =
                    block_rules::validate_waterlogged(decl, &decl_label, &states, &rules)?;
                let combos = combinations(&decl.state_properties, &decl.default_state)
                    .map_err(|e| format!("{decl_label}: {e}"))?;
                // A `default_state` key the block itself declares is its own,
                // and `combinations` already checks that value against the
                // property. Only a key the template already has narrows which
                // of the template's states is the default, and only that needs
                // the template's own properties: a template with none (`stone`
                // has a single state) can still be given a property and have
                // it defaulted.
                let on_template = decl
                    .default_state
                    .keys()
                    .any(|key| !decl.state_properties.contains_key(key));
                if on_template {
                    let mut wanted = properties(default).cloned().ok_or_else(|| {
                        format!("{decl_label}: template default has no state properties")
                    })?;
                    for (key, value) in &decl.default_state {
                        if decl.state_properties.contains_key(key) {
                            continue;
                        }
                        if wanted.get(key).is_none() {
                            return Err(format!(
                                "{decl_label}: unknown state property {key} on {}",
                                decl.template
                            )
                            .into());
                        }
                        wanted.set(key, J::Str(value.clone()));
                    }
                    let matches: Vec<u32> = states
                        .clone()
                        .filter(|id| {
                            properties(*id).is_some_and(|p| {
                                let (J::Obj(a), J::Obj(b)) = (p, &wanted) else {
                                    return false;
                                };
                                a.len() == b.len() && b.iter().all(|(k, v)| p.get(k) == Some(v))
                            })
                        })
                        .collect();
                    if matches.len() != 1 {
                        return Err(format!(
                            "{decl_label}: default_state {:?} matches {} states of {}",
                            decl.default_state,
                            matches.len(),
                            decl.template
                        )
                        .into());
                    }
                    default = matches[0];
                }
                // The game reads a state table as vanilla's `StateDefinition` does: every
                // property, the template's and the declared ones, sorted by name, the first
                // name slowest. A declared name that sorts before the template's has to
                // interleave with them, so the states are laid out in that order.
                let declared: Vec<(String, u32)> = decl
                    .state_properties
                    .iter()
                    .map(|(name, property)| (name.clone(), property.values().len() as u32))
                    .collect();
                let order = block_order(&states, properties, &declared, combos.len() as u32);
                let resolve = |spec: &BlockShapes| {
                    resolve_shapes(spec, &decl.id, &states, &order, &combos, properties)
                };
                let shapes = if let Some(spec) = &decl.shapes {
                    Some(resolve(spec)?)
                } else {
                    pipe_shapes.map(|shapes: Vec<VoxelShape>| {
                        order
                            .iter()
                            .map(|&(state, _)| shapes[state as usize].clone())
                            .collect()
                    })
                };
                let collision_shapes = decl.collision_shapes.as_ref().map(resolve).transpose()?;
                let mut has_fluid = Vec::new();
                if shapes.is_some() {
                    for &(state, combo) in &order {
                        let J::Arr(row) = &rows[(states.start + state) as usize] else {
                            unreachable!()
                        };
                        // facts.json exports !BlockState.getFluidState().isEmpty(),
                        // including water in bubble columns and aquatic plants.
                        let Some(J::Bool(fluid)) = row.get(2) else {
                            return Err("facts.json: a state without a fluid flag".into());
                        };
                        has_fluid.push(
                            *fluid
                                || combos[combo as usize]
                                    .iter()
                                    .any(|(name, value)| name == "waterlogged" && value == "true"),
                        );
                    }
                }
                let mut context_shapes = BTreeMap::new();
                for (channel, specs) in [
                    ("outline", &decl.outline_context_shapes),
                    ("collision", &decl.collision_context_shapes),
                ] {
                    for (kind, spec) in specs {
                        context_shapes.insert(format!("{channel}_{}", kind.name()), resolve(spec)?);
                    }
                }
                // A shulker box's outline follows its lid, but one the mod gives stays as given.
                if let (Some(_), Some(shapes)) = (&decl.shapes, &shapes)
                    && decl.template.ends_with("shulker_box")
                {
                    for kind in ["item", "player", "living", "other"] {
                        context_shapes
                            .entry(format!("outline_{kind}"))
                            .or_insert_with(|| shapes.clone());
                    }
                }
                if let Some(spec) = &decl.interaction_shapes {
                    context_shapes.insert("interaction".into(), resolve(spec)?);
                }
                let state_light = decl
                    .state_light
                    .as_ref()
                    .map(|spec| {
                        resolve_state_values(spec, &decl.id, &states, &order, &combos, properties)
                            .map(|values| values.into_iter().copied().collect())
                    })
                    .transpose()?;
                // The lookup from (template state, combination) to the state's row.
                let mut rows = vec![0; order.len()];
                for (position, &(state, combo)) in order.iter().enumerate() {
                    rows[state as usize * combos.len() + combo as usize] = position as u32;
                }
                let mut rename = Rename::new(&decl.template, &decl.id);
                rename.first = next;
                rename.fanout = combos.len() as u32;
                rename.rows = rows;
                let count =
                    u32::try_from(states.len() as u64 * combos.len() as u64).unwrap_or(u32::MAX);
                next = next.saturating_add(count);
                rename.states = states;
                if let Some(s) = &decl.properties.sounds {
                    if !defaults.contains_key(s) {
                        return Err(format!("{}: sounds {s} is not a block", decl.id).into());
                    }
                    wanted_sounds.push(s.clone());
                }
                let (force_solid_on, force_solid_off) = rules
                    .solid_flags
                    .get(&decl.template)
                    .copied()
                    .unwrap_or((false, false));
                blocks.push(NewBlock {
                    decl,
                    base_block,
                    rename,
                    item: None,
                    shapes,
                    collision_shapes,
                    has_fluid,
                    skylight: rules
                        .skylight_rules
                        .get(&decl.template)
                        .copied()
                        .unwrap_or(SkylightRule::Shape),
                    custom_dampening: rules.custom_dampening.contains(&decl.template),
                    context_shapes,
                    state_light,
                    default,
                    combos,
                    order,
                    wall_of: None,
                    force_solid_on,
                    force_solid_off,
                    declared_waterlogged,
                });
            }
        }
        *owner = None;
        // Wall forms inherit the paired block's item, even when their template has no item.
        // `Content` already checked that the blocks belong to the same mod.
        let pairs: Vec<_> = blocks
            .iter()
            .filter_map(|b| Some((b.decl.wall_block.clone()?, b.decl.id.clone())))
            .collect();
        for (wall, primary) in pairs {
            if let Some(block) = blocks.iter_mut().find(|b| b.decl.id == wall) {
                block.wall_of = Some(primary);
            }
        }
        if next > MAX_STATES {
            let mut by_mod: BTreeMap<&str, u32> = BTreeMap::new();
            for b in &blocks {
                *by_mod
                    .entry(&b.decl.id[..b.decl.id.find(':').unwrap_or(0)])
                    .or_default() += (b.rename.states.len() as u32).saturating_mul(b.rename.fanout);
            }
            let list: Vec<String> = by_mod.iter().map(|(m, n)| format!("{m} {n}")).collect();
            return Err(format!(
                "{next} block states, more than the {MAX_STATES} a world can hold ({} in the game; \
                 the mods: {})",
                names.len(),
                list.join(", ")
            )
            .into());
        }
        // Block items copy the template block's item.
        let gameplay = if blocks.is_empty() {
            None
        } else {
            Some(read_json(&base.join("gameplay-facts.json"))?)
        };
        let rows: &[J] = match &gameplay {
            Some(gameplay) => match gameplay.get("states") {
                Some(J::Arr(rows)) if rows.len() == names.len() => rows,
                _ => return Err("gameplay-facts.json does not match facts.json".into()),
            },
            None => &[],
        };
        let mut sounds = BTreeMap::new();
        for s in wanted_sounds {
            let row = &rows[defaults[&s] as usize];
            sounds.insert(s, row.get("sound").cloned().unwrap_or(J::Null));
        }
        let mut items = Vec::new();
        for b in &mut blocks {
            let row = &rows[b.rename.states.start as usize];
            b.item = match row.get("item") {
                Some(J::Str(i)) if i != "minecraft:air" => Some(i.clone()),
                _ => None,
            };
            if b.decl.item {
                let item = b.item.as_deref().ok_or_else(|| {
                    format!("{}: template {} has no item", b.decl.id, b.decl.template)
                })?;
                items.push(NewItem {
                    rename: Rename::new(item, &b.decl.id),
                    own_item_name: b.decl.own_item_name,
                    max_stack_size: None,
                    rarity: None,
                    components: component_patch(&b.decl.id, &b.decl.components)?,
                    crafting_remainder: None,
                    block: None,
                    arm_pose: None,
                    shrink_after_ticks: None,
                    wall_pair: b.decl.wall_block.as_ref().map(|wall| {
                        let hanging_sign = b.decl.template.ends_with("_hanging_sign");
                        let attachment = if hanging_sign
                            || b.decl.attachment_direction.as_deref() == Some("up")
                        {
                            "UP"
                        } else {
                            "DOWN"
                        };
                        (wall.clone(), attachment, hanging_sign)
                    }),
                    generated_block: Some(b.decl.id.clone()),
                    template: None,
                });
            }
        }
        for m in &sorted {
            *owner = Some(&m.id);
            for i in &m.content.items {
                if let Some(block) = &i.block
                    && !defaults.contains_key(block)
                    && !blocks.iter().any(|b| b.decl.id == *block)
                {
                    return Err(format!("{}: block {block:?} is not a block", i.id).into());
                }
                items.push(NewItem {
                    rename: Rename::new(&i.template, &i.id),
                    own_item_name: false,
                    max_stack_size: i.max_stack_size,
                    rarity: i.rarity,
                    components: component_patch(&i.id, &i.components)?,
                    crafting_remainder: i.crafting_remainder.clone(),
                    block: i.block.clone(),
                    arm_pose: i.arm_pose,
                    shrink_after_ticks: i.shrink_after_ticks,
                    wall_pair: None,
                    generated_block: None,
                    template: i.block.is_none().then(|| i.template.clone()),
                });
            }
        }
        *owner = None;
        // Block items and standalone items share the same registry. Sort
        // them together by mod ID and entry name before assigning IDs.
        items.sort_by(|a, b| a.rename.to.cmp(&b.rename.to));
        let mut tabs: Vec<_> = sorted
            .iter()
            .flat_map(|m| &m.content.creative_tabs)
            .collect();
        sort_creative_tabs(&mut tabs)?;
        let mut tabs: Vec<CreativeTab> = tabs.into_iter().cloned().collect();
        let mut tab_warnings = Vec::new();
        for tab in &mut tabs {
            let owner = (sorted.iter())
                .find(|m| m.content.creative_tabs.iter().any(|t| t.id == tab.id))
                .map_or("", |m| m.id.as_str());
            let error = |id: &str, components: &Option<Tag>| {
                let timed =
                    (items.iter()).any(|i| i.rename.to == id && i.shrink_after_ticks.is_some());
                tab_stack_error(components.as_ref(), timed)
            };
            if let Some(e) = error(&tab.icon, &tab.icon_components) {
                tab_warnings.push(format!(
                    "mod {owner}: creative tab {}: icon {} shown without its components: {e}",
                    tab.id, tab.icon
                ));
                tab.icon_components = None;
            }
            let mut index = 0;
            tab.items.retain(|item| {
                let e = error(&item.id, &item.components);
                if let Some(e) = &e {
                    tab_warnings.push(format!(
                        "mod {owner}: creative tab {}: items[{index}] {} left out: {e}",
                        tab.id, item.id
                    ));
                }
                index += 1;
                e.is_none()
            });
        }
        let effects = mob_effects(mods);
        let mut stew_effects = BTreeMap::new();
        if blocks
            .iter()
            .any(|b| !b.decl.suspicious_stew_effects.is_empty())
        {
            let mut known_effects: BTreeSet<String> =
                effects.iter().map(|e| e.id.clone()).collect();
            if base.join("registries.json").exists() {
                let registry = read_json(&base.join("registries.json"))?;
                if let Some(J::Obj(entries)) = registry
                    .get("minecraft:mob_effect")
                    .and_then(|r| r.get("entries"))
                {
                    known_effects.extend(entries.iter().map(|(id, _)| id.clone()));
                }
            }
            for b in &blocks {
                if b.decl.suspicious_stew_effects.is_empty() {
                    continue;
                }
                let mut resolved = Vec::with_capacity(b.decl.suspicious_stew_effects.len());
                for entry in &b.decl.suspicious_stew_effects {
                    let id = if entry.id.contains(':') {
                        entry.id.clone()
                    } else {
                        format!("minecraft:{}", entry.id)
                    };
                    if !known_effects.contains(&id) {
                        return Err(format!(
                            "{}: suspicious_stew_effects references unknown mob effect {:?}",
                            b.decl.id, entry.id
                        )
                        .into());
                    }
                    resolved.push((id, entry.duration));
                }
                stew_effects.insert(b.decl.id.clone(), resolved);
            }
        }
        let lang = lang_names::for_mods(&sorted);
        let (vanilla_contexts, mut warnings) = if any_vanilla_shapes {
            vanilla_contexts(base, &sorted, facts, &range)?
        } else {
            (VanillaContexts::new(), Vec::new())
        };
        warnings.extend(tab_warnings);
        Ok(Plan {
            blocks,
            items,
            vanilla_items,
            effects,
            potions: potions(mods),
            fluids: fluids(mods),
            entity_types: entity_types(mods),
            block_entity_types: block_entity_types
                .into_iter()
                .map(|(_, kind)| kind)
                .collect(),
            block_entity_factories,
            menu_types: menu_types(mods),
            vanilla_contexts,
            warnings,
            states: names.len(),
            defaults,
            sounds,
            tabs,
            names: lang,
            stew_effects,
        })
    }
}
