//! Rewriting vanilla JSON and NBT block/item/shape/creative-tab tables from a `Plan`.

use super::{
    J, NewBlock, Plan, Rename, SkylightRule, block_rules, component_types, encode_shape,
    light_rows, patch_components, set_nbt_properties, set_state_properties, shape_edges, shape_key,
};
use crate::{Result, blocks::MAP_COLORS};
use horizon_core::{
    geometry::{Axis, ShapeOp, VoxelShape},
    nbt::{Compound, JavaString, Tag},
};
use horizon_mod_package::content::Rarity;
use std::collections::{BTreeMap, BTreeSet};

impl<'a> Plan<'a> {
    /// What moves in a new block's copies of its template's rows: the
    /// block, and the template's item when it has another name.
    pub(super) fn renames(&self, b: &NewBlock) -> Vec<Rename> {
        let mut out = vec![b.rename.clone()];
        let own = b.decl.item.then_some(b.decl.id.as_str());
        if let Some(item) = b.item.as_deref().filter(|i| *i != b.decl.template)
            && let Some(to) = own.or(b.wall_of.as_deref())
        {
            out.push(Rename::new(item, to));
        }
        out
    }

    /// Appends each new block's copies of the template's states to `list`;
    /// `gameplay` rows get their index and the declared overrides.
    pub(super) fn states(&self, list: &mut Vec<J>, ids: bool, gameplay: bool) -> Result<()> {
        if list.len() != self.states {
            return Err(format!("{} states, not {}", list.len(), self.states).into());
        }
        for b in &self.blocks {
            let renames = self.renames(b);
            // One row per template state per combination the block declares,
            // so its states stay one run in registry order.
            for (next, (id, combo)) in (b.rename.first..).zip(b.state_combinations()) {
                let state_index = (next - b.rename.first) as usize;
                let mut row = list[id as usize].clone();
                for r in &renames {
                    row.rename(r, ids);
                }
                if !combo.is_empty() {
                    set_state_properties(&mut row, combo);
                }
                if gameplay {
                    row.set("id", J::Num(next.into()));
                    if let Some(item) = b.item_row() {
                        row.set("item", J::Str(item.into()));
                    }
                    if let Some(item) = &b.decl.pick_item {
                        row.set("pick_item", J::Str(item.clone()));
                    }
                    self.override_gameplay(b, state_index, combo, &mut row);
                    if let Some(shapes) = &b.shapes {
                        let shape = &shapes[state_index];
                        let boxes = shape
                            .boxes()
                            .iter()
                            .map(|b| {
                                J::Arr(
                                    [
                                        b.min(Axis::X),
                                        b.min(Axis::Y),
                                        b.min(Axis::Z),
                                        b.max(Axis::X),
                                        b.max(Axis::Y),
                                        b.max(Axis::Z),
                                    ]
                                    .into_iter()
                                    .map(J::f64)
                                    .collect(),
                                )
                            })
                            .collect();
                        // BlockState.initCache and BlockBehaviour.getLightDampening:
                        // the declared outline is the block's occlusion shape.
                        let full = !shape.join_is_not_empty(&VoxelShape::block(), ShapeOp::XOR)?;
                        let can_occlude = matches!(row.get("can_occlude"), Some(J::Bool(true)));
                        let solid = can_occlude && full;
                        let down = match b.skylight {
                            SkylightRule::Shape => !full && !b.has_fluid[state_index],
                            SkylightRule::Fluid => !b.has_fluid[state_index],
                            SkylightRule::Template => {
                                matches!(row.get("skylight_down"), Some(J::Bool(true)))
                            }
                        };
                        // A partial outline needs directional light occlusion even
                        // when its full-cube template bypasses shape checks. Keep
                        // the template's participation for special full shapes.
                        let shape_occlusion = can_occlude
                            && (!full || matches!(row.get("shape_occlusion"), Some(J::Bool(true))));
                        row.set("shape_occlusion", J::Bool(shape_occlusion));
                        row.set("solid_render", J::Bool(solid));
                        row.set("skylight_down", J::Bool(down));
                        if !b.custom_dampening {
                            row.set(
                                "dampening",
                                J::Num(
                                    (if solid {
                                        15
                                    } else if down {
                                        0
                                    } else {
                                        1
                                    })
                                    .into(),
                                ),
                            );
                        }
                        row.set("outline", J::Arr(boxes));
                        row.set("outline_edges", J::Arr(shape_edges(shape)));
                    }
                    if b.decl.collides_as_scaffolding() {
                        row.set("full_collision", J::Bool(false));
                    } else if let Some(shapes) = b.collision_shapes.as_ref().or(b.shapes.as_ref()) {
                        let shape = &shapes[state_index];
                        row.set(
                            "full_collision",
                            J::Bool(!shape.join_is_not_empty(&VoxelShape::block(), ShapeOp::XOR)?),
                        );
                    }
                }
                list.push(row);
            }
        }
        Ok(())
    }

    /// The declared properties, on a gameplay row.
    pub(super) fn override_gameplay(
        &self,
        b: &NewBlock,
        state_index: usize,
        combo: &[(String, String)],
        row: &mut J,
    ) {
        let p = &b.decl.properties;
        if let Some(ticks) = &p.random_ticks {
            row.set("random_ticks", J::Bool(ticks.applies(combo)));
        }
        if p.destroy_overlay == Some(false) {
            row.set("no_destroy_overlay", J::Bool(true));
        }
        if let Some(v) = p.ignited_by_lava {
            row.set("ignited_by_lava", J::Bool(v));
        }
        if let Some(v) = p.replaceable {
            row.set("replaceable", J::Bool(v));
        }
        if let Some(shape) = p.render_shape {
            row.set("render_shape", J::Str(shape.name().into()));
        }
        if let Some(reaction) = p.push_reaction {
            row.set("push", J::Str(reaction.name().into()));
        }
        // `noOcclusion`: a block that can't occlude is never a solid render either, and a solid
        // render's full light dampening becomes a non-solid block's (`getLightDampening`: 0 when
        // skylight passes down, else 1, as for leaves and spawners).
        if p.occludes == Some(false) {
            let solid = matches!(row.get("solid_render"), Some(J::Bool(true)));
            if solid {
                let down = matches!(row.get("skylight_down"), Some(J::Bool(true)));
                row.set("dampening", J::Num(i64::from(!down).into()));
            }
            row.set("can_occlude", J::Bool(false));
            row.set("solid_render", J::Bool(false));
        }
        if let Some(v) = p.hardness {
            row.set("hardness", J::f64(v as f64));
        }
        if let Some(v) = p.explosion_resistance {
            row.set("explosion_resistance", J::f64(v as f64));
        }
        light_rows::override_light(b, state_index, row);
        if let Some(v) = p.requires_tool {
            row.set("requires_tool", J::Bool(v));
        }
        if let Some(v) = p.friction {
            row.set("friction", J::f64(v as f64));
        }
        if let Some(v) = p.map_color {
            let col = if v == 0 { 0 } else { MAP_COLORS[v as usize] };
            row.set("map_color", J::Num(col.into()));
        }
        if let Some(s) = &p.sounds {
            row.set("sound", self.sounds[s].clone());
        }
    }

    /// Adds each new block's copy of the template's entry to a map by name.
    pub(super) fn names(&self, map: &mut J, ids: bool) {
        for b in &self.blocks {
            if let Some(v) = map.get(&b.decl.template) {
                let mut v = v.clone();
                for r in &self.renames(b) {
                    v.rename(r, ids);
                }
                map.set(&b.decl.id, v);
            }
        }
    }

    /// Adds each new item's copy of its template's entry to a map by name;
    /// `components` applies the overrides (items.json).
    pub(super) fn items(&self, map: &mut J, components: bool) -> Result<()> {
        let known = if components {
            component_types(map)
        } else {
            BTreeSet::new()
        };
        for i in &self.items {
            if !components && let Some(block) = &i.block {
                map.set(
                    &i.rename.to,
                    J::Obj(vec![
                        (
                            "class".into(),
                            J::Arr(vec![J::Str("BlockItem".into()), J::Str("Item".into())]),
                        ),
                        (
                            "fields".into(),
                            J::Obj(vec![("block".into(), J::Str(block.clone()))]),
                        ),
                    ]),
                );
                continue;
            }
            if !components && let Some((wall, attachment, hanging_sign)) = &i.wall_pair {
                let mut classes = vec![
                    J::Str("StandingAndWallBlockItem".into()),
                    J::Str("BlockItem".into()),
                    J::Str("Item".into()),
                ];
                if *hanging_sign {
                    classes.insert(0, J::Str("HangingSignItem".into()));
                }
                if let Some(J::Arr(template_classes)) =
                    map.get(&i.rename.from).and_then(|v| v.get("class"))
                    && template_classes
                        .iter()
                        .any(|v| matches!(v, J::Str(name) if name == "GameMasterBlockItem"))
                {
                    classes.insert(0, J::Str("GameMasterBlockItem".into()));
                }
                map.set(
                    &i.rename.to,
                    J::Obj(vec![
                        ("class".into(), J::Arr(classes)),
                        (
                            "fields".into(),
                            J::Obj(vec![
                                ("block".into(), J::Str(i.rename.to.clone())),
                                ("wallBlock".into(), J::Str(wall.clone())),
                                ("attachmentDirection".into(), J::Str((*attachment).into())),
                            ]),
                        ),
                    ]),
                );
                continue;
            }
            let Some(v) = map.get(&i.rename.from) else {
                continue;
            };
            let mut v = v.clone();
            // A template and its dispense behavior may share an id (e.g. TNT).
            // The holder names a separate registry, so renaming the item must leave it alone.
            let behavior = v.get("minecraft:dispense_behavior").cloned();
            v.rename(&i.rename, false);
            if let Some(mut behavior) = behavior {
                // A mod's ordinary BlockItem does not inherit the special placement
                // of a shulker box. An explicit component patch below still wins.
                if matches!(&behavior, J::Str(id) if id == "minecraft:shulker_box") {
                    behavior = J::Str("minecraft:default".into());
                }
                v.set("minecraft:dispense_behavior", behavior);
            }
            // A generated `BlockItem` points at its own mod block in `block-behaviours.json`,
            // even when its template shares an item whose `fields.block` named another block.
            if !components
                && let Some(block) = &i.generated_block
                && matches!(v.get("class"), Some(J::Arr(classes)) if classes.iter().any(|c| matches!(c, J::Str(name) if name == "BlockItem")))
            {
                let mut fields = v
                    .get("fields")
                    .cloned()
                    .unwrap_or(J::Obj(Default::default()));
                fields.set("block", J::Str(block.clone()));
                v.set("fields", fields);
            }
            if components {
                if i.own_item_name {
                    let key = i.rename.to.replacen(':', ".", 1).replace('/', ".");
                    v.set(
                        "minecraft:item_name",
                        J::Obj(vec![("translate".into(), J::Str(format!("item.{key}")))]),
                    );
                }
                if let Some(n) = i.max_stack_size {
                    v.set("minecraft:max_stack_size", J::Num(n.into()));
                }
                if let Some(r) = i.rarity {
                    let r = match r {
                        Rarity::Common => "common",
                        Rarity::Uncommon => "uncommon",
                        Rarity::Rare => "rare",
                        Rarity::Epic => "epic",
                    };
                    v.set("minecraft:rarity", J::Str(r.into()));
                }
                patch_components(&mut v, &i.components, &known)
                    .map_err(|e| format!("{}: {e}", i.rename.to))?;
            }
            map.set(&i.rename.to, v);
        }
        if components {
            for b in &self.blocks {
                for (key, item) in [
                    ("block_item", &b.decl.block_item),
                    ("pick_item", &b.decl.pick_item),
                ] {
                    if let Some(item) = item
                        && map.get(item).is_none()
                    {
                        return Err(format!("{}: {key} {item:?} is not an item", b.decl.id).into());
                    }
                }
            }
            for i in &self.items {
                if let Some(rest) = &i.crafting_remainder
                    && map.get(rest).is_none()
                {
                    return Err(format!(
                        "{}: crafting_remainder {rest:?} is not an item",
                        i.rename.to
                    )
                    .into());
                }
            }
        }
        Ok(())
    }

    /// One JSON table, rewritten.
    pub(super) fn json(&self, name: &str, doc: &mut J) -> Result<()> {
        let states = |doc: &mut J, path: &str, ids: bool, gameplay: bool| -> Result<()> {
            match doc.at(path) {
                Some(J::Arr(a)) => self.states(a, ids, gameplay),
                _ => Err(format!("no list at /{path}").into()),
            }
        };
        match name {
            "attributes.json" => self.entity_attribute_rows(doc)?,
            "facts.json" => {
                states(doc, "states", false, false)?;
                block_rules::patch_facts(&self.blocks, doc);
                let defaults = doc.at("defaults").ok_or("no defaults")?;
                for b in &self.blocks {
                    let default = b.default;
                    let id = b.rename.id(default).ok_or("a default outside its block")?;
                    defaults.set(&b.decl.id, J::Num(id.into()));
                }
                let template = |b: &NewBlock| (b.decl.id.clone(), J::Str(b.decl.template.clone()));
                let templates = self.blocks.iter().map(template).collect();
                doc.set("templates", J::Obj(templates));
            }
            "gameplay-facts.json" => states(doc, "states", false, true)?,
            "creative-inventory.json" => self.creative_tabs(doc)?,
            "block-behaviours.json" => {
                // Item-only copies rewrite items without adding blocks; their plan did not load
                // facts (states == 0), so base state rows are neither checked nor rewritten.
                if !self.blocks.is_empty() || self.states != 0 {
                    states(doc, "states", false, false)?;
                }
                block_rules::patch_behaviours_states(&self.blocks, doc)?;
                if let Some(J::Arr(state_rows)) = doc.at("states") {
                    for b in &self.blocks {
                        let Some(instrument) = b.decl.properties.instrument else {
                            continue;
                        };
                        let first = b.rename.first as usize;
                        for row in &mut state_rows[first..first + b.order.len()] {
                            let J::Arr(cols) = row else {
                                return Err("behaviour state row is not an array".into());
                            };
                            if cols.len() <= 8 {
                                cols.resize(9, J::Null);
                            }
                            cols[8] = J::Str(instrument.name().into());
                        }
                    }
                }
                let Some(J::Arr(blocks)) = doc.at("blocks") else {
                    return Err("no blocks".into());
                };
                for b in &self.blocks {
                    let template = blocks.iter().find(
                        |x| matches!(x.get("name"), Some(J::Str(n)) if *n == b.decl.template),
                    );
                    if let Some(mut v) = template.cloned() {
                        for r in &self.renames(b) {
                            v.rename(r, false);
                        }
                        if let Some(item) = b.item_row() {
                            v.set("item", J::Str(item.into()));
                        }
                        // `SignBlock.getWoodType`: the wood's name is what
                        // the editor reads of it.
                        if let Some(wood) = &b.decl.wood_type
                            && let Some(name) = v.at("fields/type/name")
                        {
                            *name = J::Str(wood.clone());
                        }
                        // `new FenceGateBlock(woodType, ..)`: the gate's own sounds replace its wood's.
                        if let Some(fields) = v.at("fields/type") {
                            if let Some(sound) = &b.decl.open_sound {
                                fields.set("fenceGateOpen", J::Str(sound.clone()));
                            }
                            if let Some(sound) = &b.decl.close_sound {
                                fields.set("fenceGateClose", J::Str(sound.clone()));
                            }
                        }
                        // `createDefaultSignText`: the colour and glow a new sign's text starts with.
                        if (b.decl.sign_text_color.is_some() || b.decl.sign_text_glow.is_some())
                            && let Some(fields) = v.at("fields")
                        {
                            let color = b.decl.sign_text_color.as_deref().unwrap_or("black");
                            let id = horizon_mod_package::content::DYE_COLORS
                                .iter()
                                .position(|name| *name == color)
                                .unwrap_or_default();
                            fields.set("sign_text_color", J::Num((id as u64).into()));
                            fields.set(
                                "sign_text_glow",
                                J::Bool(b.decl.sign_text_glow.unwrap_or(false)),
                            );
                        }
                        if let Some(base) = &b.base_block {
                            let field = v
                                .at("fields/baseBlock")
                                .ok_or("farmland template has no base block")?;
                            *field = J::Str(base.0.to_owned());
                        }
                        // A connecting block: the chorus plant's PipeBlock
                        // without its rules, joining the declared tag.
                        if let Some(tag) = &b.decl.connects_to {
                            let classes = ["PipeBlock", "Block"].map(|c| J::Str(c.into()));
                            v.set("class", J::Arr(classes.into()));
                            let mut fields = v
                                .get("fields")
                                .cloned()
                                .unwrap_or(J::Obj(Default::default()));
                            fields.set("connectsTo", J::Str(tag.clone()));
                            v.set("fields", fields);
                        }
                        block_rules::patch_behaviours_block(b, &mut v);
                        blocks.push(v);
                    }
                }
                for head in &self.blocks {
                    let Some(family) = &head.decl.growing_plant else {
                        continue;
                    };
                    for id in [&family.head, &family.body] {
                        let row = blocks
                            .iter_mut()
                            .find(|row| matches!(row.get("name"), Some(J::Str(name)) if name == id))
                            .ok_or("growing-plant family has no block-behaviour row")?;
                        let mut fields = row
                            .get("fields")
                            .cloned()
                            .unwrap_or(J::Obj(Default::default()));
                        fields.set("growingPlantHead", J::Str(family.head.clone()));
                        fields.set("growingPlantBody", J::Str(family.body.clone()));
                        fields.set("growingPlantKelp", J::Bool(family.kelp));
                        fields.set(
                            "growthDirection",
                            J::Str(family.direction_name().to_ascii_uppercase()),
                        );
                        row.set("fields", fields);
                    }
                }
                self.items(doc.at("items").ok_or("no items")?, false)?;
                for odds in ["fire/burnOdds", "fire/igniteOdds"] {
                    if let Some(map) = doc.at(odds) {
                        self.names(map, false);
                    }
                }
            }
            "model-states.json" | "render-definitions.json" => {
                let model = name == "model-states.json";
                self.names(doc, !model);
                for b in &self.blocks {
                    let Some(entry) = doc.get_mut(&b.decl.id) else {
                        continue;
                    };
                    // Faces beside a block that occludes nothing are drawn (`Block.shouldRenderFace`).
                    if !model {
                        if b.decl.properties.occludes == Some(false) {
                            entry.set("can_occlude", J::Bool(false));
                        }
                        if let Some(skip) = b.decl.properties.skip_same_block_faces {
                            entry.set(
                                "rule",
                                J::Str(if skip { "same_block" } else { "never" }.into()),
                            );
                        }
                    }
                    if model && let Some(schema) = entry.get_mut("schema") {
                        for (property_name, property) in &b.decl.state_properties {
                            schema.set(
                                property_name,
                                J::Obj(vec![(
                                    "named".into(),
                                    J::Arr(
                                        property
                                            .values()
                                            .into_iter()
                                            .map(|v| J::Str(v.into()))
                                            .collect(),
                                    ),
                                )]),
                            );
                        }
                    }
                    if let Some(J::Arr(states)) = entry.get_mut("states") {
                        let template = states.clone();
                        let mut expanded = Vec::new();
                        for (index, (id, combo)) in b.state_combinations().enumerate() {
                            if model {
                                let mut state = template
                                    .get((id - b.rename.states.start) as usize)
                                    .ok_or("model states do not match the template")?
                                    .clone();
                                for (name, value) in combo {
                                    state.set(name, J::Str(value.clone()));
                                }
                                expanded.push(state);
                            } else {
                                expanded.push(J::Num((b.rename.first + index as u32).into()));
                            }
                        }
                        *states = expanded;
                    }
                }
            }
            "landing-definitions.json" => {
                self.names(doc, false);
                for b in &self.blocks {
                    if let Some(base) = &b.base_block {
                        let entry = doc
                            .get_mut(&b.decl.id)
                            .ok_or("farmland template has no landing definition")?;
                        entry.set("base", J::Str(base.0.to_owned()));
                    }
                }
            }
            "worldgen/blocks/survival-rules.json" => {
                self.names(doc, false);
                for block in &self.blocks {
                    let Some(family) = &block.decl.growing_plant else {
                        continue;
                    };
                    let rule = J::Obj(vec![
                        ("head".into(), J::Str(family.head.clone())),
                        ("body".into(), J::Str(family.body.clone())),
                        ("direction".into(), J::Str(family.direction_name().into())),
                        ("kelp".into(), J::Bool(family.kelp)),
                    ]);
                    doc.set(&family.head, rule.clone());
                    doc.set(&family.body, rule);
                }
            }
            "worldgen/blocks/placement-definitions.json" => {
                // `SimpleBlockFeature.place` dispatches by block class to
                // `DoublePlantBlock.placeAt` or `MossyCarpetBlock.placeAt`.
                // Content blocks inherit that dispatch from their template.
                for key in ["double_plants", "mossy_carpets"] {
                    if let Some(J::Arr(names)) = doc.get_mut(key) {
                        let vanilla_count = names.len();
                        for b in &self.blocks {
                            if names[..vanilla_count]
                                .iter()
                                .any(|name| name.as_str() == Some(b.decl.template.as_str()))
                            {
                                names.push(J::Str(b.decl.id.clone()));
                            }
                        }
                    }
                }
            }
            "worldgen/blocks/survival-extra-definitions.json" => {
                if let Some(map) = doc.at("ignition_odds") {
                    self.names(map, false);
                }
            }
            "items.json" => self.items(doc, true)?,
            "registries.json" => {
                // Network ids: the game and its server map items, blocks, mob
                // effects and entity types through this report, so new ones get
                // the ids after vanilla's, in plan order. Chunk packets carry
                // the declared block entity type, not its block's id.
                let new_items = self.items.iter().map(|i| i.rename.to.clone());
                let new_blocks = self.blocks.iter().map(|b| b.decl.id.clone());
                let mut registries = vec![
                    ("minecraft:item", new_items.collect::<Vec<_>>()),
                    ("minecraft:block", new_blocks.collect()),
                ];
                if !self.block_entity_types.is_empty() {
                    let new_types = self.block_entity_types.iter().map(|t| t.id.clone());
                    registries.push(("minecraft:block_entity_type", new_types.collect()));
                }
                if !self.effects.is_empty() {
                    let new_effects = self.effects.iter().map(|e| e.id.clone());
                    registries.push(("minecraft:mob_effect", new_effects.collect()));
                }
                if !self.potions.is_empty() {
                    let new_potions = self.potions.iter().map(|p| p.id.clone());
                    registries.push(("minecraft:potion", new_potions.collect()));
                }
                // Fluid tags go by these ids: a mod fluid's source, then its flowing form.
                if !self.fluids.is_empty() {
                    let new_fluids = self
                        .fluids
                        .iter()
                        .flat_map(|f| [f.id.clone(), f.flowing_id()]);
                    registries.push(("minecraft:fluid", new_fluids.collect()));
                }
                if !self.entity_types.is_empty() {
                    let new_types = self.entity_types.iter().map(|t| t.id.clone());
                    registries.push(("minecraft:entity_type", new_types.collect()));
                }
                // `ClientboundOpenScreenPacket` carries a menu type's id.
                if !self.menu_types.is_empty() {
                    let new_menus = self.menu_types.iter().map(|m| m.id.clone());
                    registries.push(("minecraft:menu", new_menus.collect()));
                }
                for (registry, names) in registries {
                    let Some(J::Obj(entries)) =
                        doc.get_mut(registry).and_then(|r| r.get_mut("entries"))
                    else {
                        return Err(format!("no {registry} entries").into());
                    };
                    let next = entries
                        .iter()
                        .filter_map(|(_, e)| match e {
                            J::Obj(o) => o.iter().find(|(k, _)| k == "protocol_id")?.1.as_u32(),
                            _ => None,
                        })
                        .max()
                        .map_or(0, |m| m + 1);
                    for (i, name) in names.into_iter().enumerate() {
                        if entries.iter().any(|(k, _)| *k == name) {
                            continue;
                        }
                        let id = J::Num((next + i as u32).into());
                        entries.push((name, J::Obj(vec![("protocol_id".into(), id)])));
                    }
                }
            }
            "command-registries.json" => {
                self.names(doc.at("blocks").ok_or("no blocks")?, false);
                let new_items = || self.items.iter().map(|i| J::Str(i.rename.to.clone()));
                let new_blocks = || self.blocks.iter().map(|b| J::Str(b.decl.id.clone()));
                let Some(J::Arr(items)) = doc.at("items") else {
                    return Err("no items".into());
                };
                items.extend(new_items());
                // The registries commands check ids against.
                if let Some(J::Arr(ids)) = doc.at("by_registry/minecraft:item/ids") {
                    ids.extend(new_items());
                }
                if let Some(J::Arr(ids)) = doc.at("by_registry/minecraft:block/ids") {
                    ids.extend(new_blocks());
                }
                // `/effect` and the mob_effect resource arguments.
                let new_effects = || self.effects.iter().map(|e| J::Str(e.id.clone()));
                if let Some(J::Arr(ids)) = doc.at("effects") {
                    ids.extend(new_effects());
                }
                if let Some(J::Arr(ids)) = doc.at("by_registry/minecraft:mob_effect/ids") {
                    ids.extend(new_effects());
                }
                // `potion_contents` in commands, and potion tags.
                if let Some(J::Arr(ids)) = doc.at("by_registry/minecraft:potion/ids") {
                    ids.extend(self.potions.iter().map(|p| J::Str(p.id.clone())));
                }
                // Fluid tag files and fluid arguments.
                if let Some(J::Arr(ids)) = doc.at("by_registry/minecraft:fluid/ids") {
                    ids.extend(
                        self.fluids
                            .iter()
                            .flat_map(|f| [J::Str(f.id.clone()), J::Str(f.flowing_id())]),
                    );
                }
                // entity type arguments and `type=` in selectors.
                let new_types = || self.entity_types.iter().map(|t| J::Str(t.id.clone()));
                if let Some(J::Arr(ids)) = doc.at("entity_types") {
                    ids.extend(new_types());
                }
                if let Some(J::Arr(ids)) = doc.at("by_registry/minecraft:entity_type/ids") {
                    ids.extend(new_types());
                }
            }
            "mob-data.json" => {
                states(doc, "states", false, false)?;
                block_rules::patch_mob_data(&self.blocks, doc);
            }
            "worldgen/block_flags.json" => {
                states(doc, "", false, false)?;
                block_rules::patch_block_flags(&self.blocks, doc);
            }
            "worldgen/blocks/structure-blocks.json" => {
                for key in ["rotate", "mirror", "full_block"] {
                    states(doc, key, true, false)?;
                }
                let added: usize = self
                    .blocks
                    .iter()
                    .map(|b| b.rename.states.len() * b.combos.len())
                    .sum();
                doc.set("states", J::Num(((self.states + added) as u64).into()));
            }
            _ => return Err("no rule for this table".into()),
        }
        Ok(())
    }

    pub(super) fn declared_shapes(&self, tag: &mut Tag, collision: bool) -> Result<()> {
        let Tag::Compound(root) = tag else {
            return Err("collision table is not a compound".into());
        };
        let mut indices = Vec::new();
        let Some(Tag::List(entries)) = root.get_mut(&JavaString::from("shapes")) else {
            return Err("collision table has no shapes".into());
        };
        for block in &self.blocks {
            let shapes = if collision {
                block.collision_shapes.as_ref().or(block.shapes.as_ref())
            } else {
                block.shapes.as_ref()
            };
            if let Some(shapes) = shapes {
                let mut encoded = BTreeMap::new();
                for (offset, shape) in shapes.iter().enumerate() {
                    let id = *encoded.entry(shape_key(shape)).or_insert_with(|| {
                        entries.push(encode_shape(shape));
                        entries.len() as i32 - 1
                    });
                    indices.push((block.rename.first as usize + offset, id));
                }
            }
        }
        // Variant references live in the same checked per-state table as the defaults.
        // No runtime content scan, callback, or world-dependent registration is needed.
        let mut contexts = Vec::new();
        for block in &self.blocks {
            if block.context_shapes.is_empty() {
                continue;
            }
            let mut encoded = BTreeMap::new();
            for offset in 0..block.order.len() {
                let mut row = Compound::new();
                row.insert(
                    "state".into(),
                    Tag::Int((block.rename.first as usize + offset) as i32),
                );
                for (channel, variants) in &block.context_shapes {
                    let shape = &variants[offset];
                    let id = *encoded.entry(shape_key(shape)).or_insert_with(|| {
                        entries.push(encode_shape(shape));
                        entries.len() as i32 - 1
                    });
                    row.insert(channel.as_str().into(), Tag::Int(id));
                }
                contexts.push(Tag::Compound(row));
            }
        }
        // Vanilla states the mods give entity-context shapes (`vanilla_block_shapes`).
        let mut encoded = BTreeMap::new();
        for (state, channels) in &self.vanilla_contexts {
            let mut row = Compound::new();
            row.insert("state".into(), Tag::Int(*state as i32));
            for (channel, shape) in channels {
                let id = *encoded.entry(shape_key(shape)).or_insert_with(|| {
                    entries.push(encode_shape(shape));
                    entries.len() as i32 - 1
                });
                row.insert(channel.as_str().into(), Tag::Int(id));
            }
            contexts.push(Tag::Compound(row));
        }
        if !contexts.is_empty() {
            root.insert("context_shapes".into(), Tag::List(contexts));
        }
        if collision {
            let mut scaffolding = Vec::new();
            for block in &self.blocks {
                if block.decl.collides_as_scaffolding() {
                    for offset in 0..block.order.len() {
                        scaffolding.push((block.rename.first as usize + offset) as i32);
                    }
                }
            }
            if !scaffolding.is_empty() {
                root.insert("scaffolding_collision".into(), Tag::IntArray(scaffolding));
            }
            let mut published = Vec::new();
            for block in &self.blocks {
                if block.decl.shapes_from_block_entity {
                    for offset in 0..block.order.len() {
                        published.push((block.rename.first as usize + offset) as i32);
                    }
                }
            }
            if !published.is_empty() {
                root.insert("block_entity_shapes".into(), Tag::IntArray(published));
            }
        }
        let Some(Tag::IntArray(mapping)) = root.get_mut(&JavaString::from("cached_shapes")) else {
            return Err("collision table has no mapping".into());
        };
        for (state, id) in indices {
            mapping[state] = id;
        }
        Ok(())
    }

    /// The creative inventory (`creative-inventory.json`): each mod tab after
    /// vanilla's, ten to a page (the top row's first
    /// five columns, then the bottom row's), with only the items the game has;
    /// keep the new items in registry order for the search fallback.
    pub(super) fn creative_tabs(&self, doc: &mut J) -> Result<()> {
        let Some(J::Arr(tabs)) = doc.at("tabs") else {
            return Err("no tabs".into());
        };
        let stack = |id: &str| J::Str(format!("{{count:1,id:\"{id}\"}}"));
        let stack_entry = |id: &str, components: Option<&Tag>| match components {
            None => stack(id),
            Some(components) => J::Str(format!(
                "{{count:1,id:\"{id}\",components:{}}}",
                horizon_world::snbt_text::to_snbt(components)
            )),
        };
        // Blocks' items are among `items` already.
        let new: Vec<&str> = self.items.iter().map(|i| i.rename.to.as_str()).collect();
        let known = |id: &str| new.contains(&id) || self.vanilla_items.contains(id);
        for (i, tab) in self.tabs.iter().enumerate() {
            let slot = i % 10;
            let mut row = J::Obj(Vec::new());
            row.set("id", J::Str(tab.id.clone()));
            row.set("type", J::Str("CATEGORY".into()));
            row.set(
                "row",
                J::Str(if slot < 5 { "TOP" } else { "BOTTOM" }.into()),
            );
            row.set("column", J::Num((slot % 5).into()));
            row.set("page", J::Num((1 + i / 10).into()));
            row.set("title", J::Str(tab.title.clone()));
            row.set("icon", stack_entry(&tab.icon, tab.icon_components.as_ref()));
            row.set("visible", J::Bool(true));
            let items = tab
                .items
                .iter()
                .filter(|item| known(&item.id))
                .map(|item| stack_entry(&item.id, item.components.as_ref()))
                .collect();
            row.set("items", J::Arr(items));
            tabs.push(row);
        }
        if !new.is_empty() {
            let name = |id: &str| {
                let (ns, path) = id.split_once(':').unwrap_or(("", id));
                ["item", "block"]
                    .iter()
                    .find_map(|kind| self.names.get(&format!("{kind}.{ns}.{path}")))
                    .cloned()
                    .unwrap_or_else(|| path.to_owned())
            };
            // Keep these separate from vanilla's permission-indexed Search export.
            // Only the built tabs tell us which items still need a bare stack.
            doc.set(
                "mod_items",
                J::Arr(
                    new.into_iter()
                        .map(|id| J::Arr(vec![J::Str(id.to_owned()), J::Str(name(id))]))
                        .collect(),
                ),
            );
        }
        Ok(())
    }
    /// One NBT table: `states` lists, `cached_shapes` arrays and `blocks`
    /// compounds, wherever they are.
    pub(super) fn nbt(&self, tag: &mut Tag) {
        let Tag::Compound(c) = tag else {
            return;
        };
        for (key, value) in c.iter_mut() {
            match (key.to_string_lossy().as_str(), value) {
                ("states", Tag::List(list)) if list.len() == self.states => {
                    for b in &self.blocks {
                        // One row per template state per combination, the same
                        // order `states` numbers them in (`Rename::id`): a
                        // template state's combinations are one run, and the
                        // first of the run is where the template state maps.
                        for (id, combo) in b.state_combinations() {
                            let mut state = list[id as usize].clone();
                            if let Some(slot) = state.get_mut("id") {
                                *slot = Tag::String(b.decl.id.as_str().into());
                            }
                            set_nbt_properties(&mut state, combo);
                            list.push(state);
                        }
                    }
                }
                ("cached_shapes", Tag::IntArray(a)) if a.len() == self.states => {
                    for b in &self.blocks {
                        // Parallel to `states`: every combination of a template
                        // state keeps that state's shape.
                        let mut copy = vec![0; b.order.len()];
                        for (at, id) in b.rename.states.clone().enumerate() {
                            for combination in 0..b.rename.fanout {
                                copy[b.rename.row(at as u32, combination) as usize] =
                                    a[id as usize];
                            }
                        }
                        a.extend(copy);
                    }
                }
                ("blocks", Tag::Compound(map)) => {
                    for b in &self.blocks {
                        let Some(mut v) = map
                            .get(&JavaString::from(b.decl.template.as_str()))
                            .cloned()
                        else {
                            continue;
                        };
                        if let Tag::Byte(flags) = &mut v {
                            if b.decl.properties.occludes == Some(false) {
                                *flags &= !16;
                            }
                            if let Some(replaceable) = b.decl.properties.replaceable {
                                if replaceable {
                                    *flags |= 4;
                                } else {
                                    *flags &= !4;
                                }
                            }
                        }
                        if let (Some(f), Some(slot)) =
                            (b.decl.properties.friction, v.get_mut("friction"))
                        {
                            *slot = Tag::Float(f.to_bits());
                        }
                        map.insert(b.decl.id.as_str().into(), v);
                    }
                }
                (_, inner @ Tag::Compound(_)) => self.nbt(inner),
                _ => {}
            }
        }
    }
}
