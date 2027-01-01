// `/attribute` command execution.
/// `AttributeModifier.Operation` by its name in `/attribute … modifier add`.
fn operation_named(op: &str) -> horizon_world::attributes::Operation {
    use horizon_world::attributes::Operation;
    match op {
        "add_multiplied_base" => Operation::AddMultipliedBase,
        "add_multiplied_total" => Operation::AddMultipliedTotal,
        _ => Operation::AddValue,
    }
}

/// The operation `/attribute … modifier add` names last.
fn command_operation(ctx: &Context) -> horizon_world::attributes::Operation {
    operation_named(ctx.literals.last().map_or("add_value", String::as_str))
}

/// `attribute.name.<path>` for a vanilla attribute, `attribute.name.<ns>.<path>`
/// for a mod's (`Registrar::declare_attribute`).
fn attribute_translation_key(attribute: &str) -> String {
    let short = attribute.trim_start_matches("minecraft:");
    format!("attribute.name.{}", short.replace(':', "."))
}

impl Game<'_> {
    // ---- /attribute ---------------------------------------------------------------------

    fn attribute_description(attribute: &str) -> Text {
        Text::translate(&attribute_translation_key(attribute), &[])
    }
    /// Read arms follow `AttributeCommand.getAttributeValue` and
    /// `AttributeCommand.getAttributeModifier`: effective values include modeled
    /// transient modifiers; base reads still use the unmodified base.
    pub(super) fn cmd_attribute(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let targets = self.entities(ctx, "target", false)?;
        let Some(target) = targets.first().copied() else {
            return Ok(0);
        };
        let Some(Arg::Resource(attribute)) = ctx.get("attribute").cloned() else {
            return Ok(0);
        };
        // An unbounded selector reaches every loaded level, so the target may
        // be in another one than the command's (EntitySelector.findEntities,
        // AttributeCommand acting on the entity itself).
        let reply = if matches!(target, Target::Guest(_)) {
            self.for_player(target, |g| {
                g.attribute_in_level(id, ctx, Target::Player, &attribute)
            })
        } else {
            self.in_target_level(target, |g| {
                g.with_left_body(target, |g| {
                    g.attribute_in_level(id, ctx, target, &attribute)
                })
            })
        }
        .unwrap_or(Ok(None))?;
        // Command success belongs to the issuer, after the actual target's
        // body/level is restored. Internal system messages still use for_player.
        let Some((value, message)) = reply else {
            return Ok(0);
        };
        self.feedback(message);
        Ok(value)
    }
    /// `/attribute` on a target, with the target's own level in place.
    fn attribute_in_level(
        &mut self,
        id: &str,
        ctx: &Context,
        target: Target,
        attribute: &str,
    ) -> R<Option<(i32, Text)>> {
        let name = self.target_name(target);
        let description = Self::attribute_description(attribute);
        let short = attribute.trim_start_matches("minecraft:").to_owned();
        let no_attribute = |name: &Text, d: &Text| {
            text_error(
                "commands.attribute.failed.no_attribute",
                &[name.clone(), d.clone()],
            )
        };
        let scale = match ctx.get("scale") {
            Some(Arg::Double(s)) => *s,
            _ => 1.0,
        };
        let value_arg = match ctx.get("value") {
            Some(Arg::Double(v)) => *v,
            _ => 0.0,
        };
        let modifier_id = match ctx.get("id") {
            Some(Arg::Resource(m)) => m.clone(),
            _ => String::new(),
        };
        match target {
            Target::Player => {
                let Some(player) = self.player.as_mut() else {
                    return Ok(None);
                };
                let Some(key) = player.attributes.key(attribute) else {
                    return Err(no_attribute(&name, &description));
                };
                // Every arm below starts from an instance or a supplier value,
                // and vanilla's `getAttributeInstance` (modifier add/remove,
                // base set), `getEntityWithAttribute` (the gets) and
                // `resetBaseValue` all throw `no_attribute` when the supplier
                // creates none: a player has no `minecraft:follow_range`.
                if !player
                    .attributes
                    .has_attribute(Some(key.clone()))
                    .unwrap_or(false)
                {
                    return Err(no_attribute(&name, &description));
                }
                let unavailable = |_| no_attribute(&name, &description);
                match id {
                    "attribute.get" | "attribute.base.get" => {
                        let kind = if id == "attribute.get" {
                            ValueKind::Computed
                        } else {
                            ValueKind::Base
                        };
                        let v = player
                            .attributes
                            .value(Some(key), kind)
                            .map_err(unavailable)?;
                        let k = if id == "attribute.get" {
                            "commands.attribute.value.get.success"
                        } else {
                            "commands.attribute.base_value.get.success"
                        };
                        Ok(Some((
                            (v * scale) as i32,
                            Text::translate(k, &[description, name, java_double_text(v)]),
                        )))
                    }
                    "attribute.base.set" => {
                        self.write_attribute(target, attribute, AttributeWrite::Base(value_arg))
                            .ok_or_else(|| no_attribute(&name, &description))?;
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.base_value.set.success",
                                &[description, name, java_double_text(value_arg)],
                            ),
                        )))
                    }
                    "attribute.base.reset" => {
                        self.write_attribute(target, attribute, AttributeWrite::ResetBase)
                            .ok_or_else(|| no_attribute(&name, &description))?;
                        let v = self
                            .player
                            .as_mut()
                            .and_then(|p| p.attributes.value(Some(key), ValueKind::Base).ok())
                            .unwrap_or(0.0);
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.base_value.reset.success",
                                &[description, name, java_double_text(v)],
                            ),
                        )))
                    }
                    "attribute.modifier.add" => {
                        let added = AttributeWrite::add(
                            &modifier_id,
                            value_arg,
                            command_operation(ctx),
                            true,
                            false,
                        )
                        .and_then(|write| self.write_attribute(target, attribute, write))
                        .ok_or_else(|| no_attribute(&name, &description))?;
                        if !added {
                            return Err(text_error(
                                "commands.attribute.failed.modifier_already_present",
                                &[
                                    Text::literal(modifier_id.clone()),
                                    description.clone(),
                                    name.clone(),
                                ],
                            ));
                        }
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.modifier.add.success",
                                &[Text::literal(modifier_id), description, name],
                            ),
                        )))
                    }
                    "attribute.modifier.remove" => {
                        let removed = self.write_attribute(
                            target,
                            attribute,
                            AttributeWrite::Remove(modifier_id.clone()),
                        );
                        if removed != Some(true) {
                            // `getAttributeInstance` creates the instance before
                            // the remove fails: materialize it so a save packs it.
                            if removed == Some(false)
                                && let Some(base) = self.player.as_mut().and_then(|p| {
                                    p.attributes.value(Some(key.clone()), ValueKind::Base).ok()
                                })
                            {
                                let _ = self.write_attribute(
                                    target,
                                    attribute,
                                    AttributeWrite::Base(base),
                                );
                            }
                            return Err(text_error(
                                "commands.attribute.failed.no_modifier",
                                &[
                                    description.clone(),
                                    name.clone(),
                                    Text::literal(modifier_id.clone()),
                                ],
                            ));
                        }
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.modifier.remove.success",
                                &[Text::literal(modifier_id), description, name],
                            ),
                        )))
                    }
                    _ => {
                        // getAttributeModifier: getEntityWithAttribute checks
                        // hasAttribute, then hasModifier and getModifierValue read
                        // the cached instance or the type's supplier. None of
                        // them calls getInstance, so a failed lookup leaves the
                        // attribute map (and the `attributes` list a save packs)
                        // untouched.
                        if !player
                            .attributes
                            .has_attribute(Some(key.clone()))
                            .map_err(unavailable)?
                        {
                            return Err(no_attribute(&name, &description));
                        }
                        let Some(v) = player
                            .attributes
                            .modifier_value(Some(key), &modifier_id)
                            .ok()
                        else {
                            return Err(text_error(
                                "commands.attribute.failed.no_modifier",
                                &[
                                    description.clone(),
                                    name.clone(),
                                    Text::literal(modifier_id.clone()),
                                ],
                            ));
                        };
                        Ok(Some((
                            (v * scale) as i32,
                            Text::translate(
                                "commands.attribute.modifier.value.get.success",
                                &[
                                    Text::literal(modifier_id),
                                    description,
                                    name,
                                    java_double_text(v),
                                ],
                            ),
                        )))
                    }
                }
            }
            Target::Mob(_) | Target::Stand(_)
                if self.sulfur_archetype_attribute(target, attribute)
                    || !(matches!(target, Target::Mob(_))
                        && finalize::command_attr(short.as_str()).is_some()) =>
            {
                let op = ctx
                    .literals
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "add_value".into());
                self.generic_attribute(
                    target,
                    id,
                    attribute,
                    (&name, &description),
                    (value_arg, scale, &modifier_id, &op),
                )
                .map(Some)
            }
            Target::Mob(mob_id) => {
                let Some(m) = self.mobs.iter().find(|m| m.id == mob_id) else {
                    return Ok(None);
                };
                // The attributes the mob's gameplay reads live in `finalize`;
                // the command edits that store, never a copy of it.
                let Some(attr) = finalize::command_attr(short.as_str())
                    .filter(|a| finalize::default_value(m, *a).is_some())
                else {
                    return Err(no_attribute(&name, &description));
                };
                // `LivingEntity.collectEquipmentChanges` puts the gear's
                // modifiers in the same map, so reads see them too.
                let gear = finalize::equipment_modifiers(
                    m,
                    attr.id(),
                    world_items!(self),
                    &self.stations().enchantments,
                );
                let current = if id == "attribute.base.get" {
                    finalize::base_value(m, attr)
                } else {
                    finalize::value_with_gear(m, attr, &gear)
                };
                let no_modifier = text_error(
                    "commands.attribute.failed.no_modifier",
                    &[
                        description.clone(),
                        name.clone(),
                        Text::literal(modifier_id.clone()),
                    ],
                );
                match id {
                    "attribute.get" | "attribute.base.get" => {
                        let k = if id == "attribute.get" {
                            "commands.attribute.value.get.success"
                        } else {
                            "commands.attribute.base_value.get.success"
                        };
                        Ok(Some((
                            (current * scale) as i32,
                            Text::translate(k, &[description, name, java_double_text(current)]),
                        )))
                    }
                    "attribute.base.set" => {
                        // AttributeInstance keeps the raw base and clamps only the
                        // effective value; the tick's refreshDirtyAttributes clamps Health.
                        self.write_attribute(target, attribute, AttributeWrite::Base(value_arg));
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.base_value.set.success",
                                &[description, name, java_double_text(value_arg)],
                            ),
                        )))
                    }
                    "attribute.base.reset" => {
                        self.write_attribute(target, attribute, AttributeWrite::ResetBase);
                        let v = self
                            .mobs
                            .iter()
                            .find(|m| m.id == mob_id)
                            .map_or(0.0, |m| finalize::base_value(m, attr));
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.base_value.reset.success",
                                &[description, name, java_double_text(v)],
                            ),
                        )))
                    }
                    "attribute.modifier.add" => {
                        // AttributeInstance.hasModifier: the gear's modifiers are in the
                        // map too (collectEquipmentChanges); the write refuses the other
                        // ids taken, the modeled transient minecraft:baby included.
                        let added = if gear.iter().any(|(id, _, _)| id == &modifier_id) {
                            Some(false)
                        } else {
                            AttributeWrite::add(
                                &modifier_id,
                                value_arg,
                                command_operation(ctx),
                                true,
                                false,
                            )
                            .and_then(|write| self.write_attribute(target, attribute, write))
                        };
                        if added != Some(true) {
                            return Err(text_error(
                                "commands.attribute.failed.modifier_already_present",
                                &[Text::literal(modifier_id.clone()), description, name],
                            ));
                        }
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.modifier.add.success",
                                &[Text::literal(modifier_id.clone()), description, name],
                            ),
                        )))
                    }
                    "attribute.modifier.remove" => {
                        let removed = self.write_attribute(
                            target,
                            attribute,
                            AttributeWrite::Remove(modifier_id.clone()),
                        );
                        if removed != Some(true) {
                            if removed == Some(false) {
                                let base = self
                                    .mobs
                                    .iter()
                                    .find(|m| m.id == mob_id)
                                    .map_or(0.0, |m| finalize::made_base(m, attr));
                                let _ = self.write_attribute(
                                    target,
                                    attribute,
                                    AttributeWrite::Base(base),
                                );
                            }
                            return Err(no_modifier);
                        }
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.modifier.remove.success",
                                &[Text::literal(modifier_id.clone()), description, name],
                            ),
                        )))
                    }
                    _ => {
                        // The gear's modifier replaced a permanent one of its id
                        // (collectEquipmentChanges). The modeled baby modifier is
                        // transient and absent from the saved store.
                        let amount = gear
                            .iter()
                            .find(|(id, _, _)| id == &modifier_id)
                            .map(|(_, amount, _)| *amount)
                            .or_else(|| finalize::modifier_amount(m, attr, &modifier_id))
                            .or_else(|| {
                                finalize::transient(m, attr)
                                    .filter(|_| modifier_id == "minecraft:baby")
                                    .map(|(amount, _)| amount)
                            });
                        let Some(v) = amount else {
                            return Err(no_modifier);
                        };
                        Ok(Some((
                            (v * scale) as i32,
                            Text::translate(
                                "commands.attribute.modifier.value.get.success",
                                &[
                                    Text::literal(modifier_id.clone()),
                                    description,
                                    name,
                                    java_double_text(v),
                                ],
                            ),
                        )))
                    }
                }
            }
            _ => Err(text_error(
                "commands.attribute.failed.entity",
                std::slice::from_ref(&name),
            )),
        }
    }

    /// The map for commands and mod writes on attributes outside `finalize`.
    pub(in crate::game) fn generic_attributes(
        &mut self,
        t: Target,
        attribute: &str,
    ) -> Option<&mut horizon_world::attributes::entity::EntityAttributes> {
        if let Target::Mob(id) = t
            && (horizon_client::mobs::armor::ATTRIBUTES.contains(&attribute)
                || self.sulfur_archetype_attribute(t, attribute))
        {
            let mob = self.mobs.iter_mut().find(|m| m.id == id)?;
            return horizon_client::mobs::armor::ensure_map(mob, &self.motion.attributes);
        }
        if !self.cmds.attributes.contains_key(&t) {
            let ty = self.target_type(t);
            let map = self.motion.attributes.create(&ty)?;
            self.cmds.attributes.insert(t, map);
        }
        // A summon, a save or /data can supply an instance without passing
        // through the command map. Take just this attribute from the mob on
        // each access, including before admitting a modifier add or remove.
        if let Target::Mob(id) = t {
            let mob = self.mobs.iter().find(|m| m.id == id && !m.removed)?;
            let live = &mob.extra.live;
            if live.built().is_none() && live.unbuilt_names(attribute) {
                self.live_attribute_base(t, attribute)?;
            }
            let source = live.built().and_then(|map| {
                let handle = map.lookup(Some(&map.key(attribute)?))?;
                map.instance(&handle).ok()
            });
            let key = self.motion.attributes.id(attribute)?;
            self.cmds
                .attributes
                .get_mut(&t)?
                .cache_instance(key, source);
        }
        self.cmds.attributes.get_mut(&t)
    }
    /// A sulfur cube's body archetype attributes live on its own map, beside
    /// the archetype's transient modifiers.
    pub(in crate::game) fn sulfur_archetype_attribute(&self, t: Target, attribute: &str) -> bool {
        let Target::Mob(id) = t else {
            return false;
        };
        horizon_client::mobs::sulfur_cube::ARCHETYPE_ATTRIBUTES.contains(&attribute)
            && self
                .mobs
                .iter()
                .any(|m| m.id == id && m.species() == horizon_client::mobs::Species::SulfurCube)
    }
    /// The base of `attribute` on the target's live map (the record the
    /// save packs), for a mob or an armor stand: a loaded base there beats
    /// the command map's supplier default. None for other targets, or when
    /// the type has no such attribute.
    fn live_attribute_base(&self, target: Target, attribute: &str) -> Option<f64> {
        let catalog = self.motion.attributes.clone();
        match target {
            Target::Mob(id) => {
                let m = self.mobs.iter().find(|m| m.id == id && !m.removed)?;
                m.extra
                    .live
                    .read(&catalog, &m.kind.id, attribute, ValueKind::Base, || {
                        crate::entity_nbt::attribute_entries(m)
                            .into_iter()
                            .map(|(_, entry)| entry)
                            .collect()
                    })
            }
            Target::Stand(id) => {
                let a = self.armor_stands.iter().find(|a| a.id == id)?;
                a.live.read(
                    &catalog,
                    "minecraft:armor_stand",
                    attribute,
                    ValueKind::Base,
                    Vec::new,
                )
            }
            _ => None,
        }
    }
    /// AttributeCommand on a living entity through its generic attribute map.
    fn generic_attribute(
        &mut self,
        target: Target,
        id: &str,
        attribute: &str,
        (name, description): (&Text, &Text),
        (value_arg, scale, modifier_id, op): (f64, f64, &str, &str),
    ) -> R<(i32, Text)> {
        let no_attribute = || {
            text_error(
                "commands.attribute.failed.no_attribute",
                &[name.clone(), description.clone()],
            )
        };
        let no_modifier = || {
            text_error(
                "commands.attribute.failed.no_modifier",
                &[
                    description.clone(),
                    name.clone(),
                    Text::literal(modifier_id),
                ],
            )
        };
        let catalog = self.motion.attributes.clone();
        let key = catalog.id(attribute).ok_or_else(no_attribute)?;
        let gear = match target {
            Target::Mob(mob) => self.mobs.iter().find(|m| m.id == mob).map(|m| {
                let enchantments = &self.stations().enchantments;
                finalize::equipment_modifiers(m, attribute, world_items!(self), enchantments)
            }),
            _ => None,
        };
        // `AttributeCommand.getAttributeInstance` (the base-set and modifier
        // add/remove arms) creates the instance before the write is even
        // tried, so a stand's save packs it (`AttributeMap.pack`) from then
        // on — a failed modifier remove included. The get arms and base
        // reset create none (the map's cached reads; `resetBaseValue` on an
        // absent instance is a no-op). A stand's live map is the one the
        // save packs, so it is the one that registers the instance here.
        if let Target::Stand(stand_id) = target
            && matches!(
                id,
                "attribute.base.set" | "attribute.modifier.add" | "attribute.modifier.remove"
            )
            && catalog.default_base("minecraft:armor_stand", key).is_some()
            && let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == stand_id)
        {
            a.live
                .ensure_instance(&catalog, "minecraft:armor_stand", attribute, Vec::new);
        }
        // A stand's effects put their modifiers on its live map only, so reads
        // and modifier admission take that one.
        let stand = match target {
            Target::Stand(stand_id) => self.armor_stands.iter().find(|a| a.id == stand_id),
            _ => None,
        };
        let live_read = |kind| {
            stand.and_then(|a| {
                a.live
                    .read(&catalog, "minecraft:armor_stand", attribute, kind, Vec::new)
            })
        };
        let live_value = live_read(ValueKind::Computed);
        let live_base = live_read(ValueKind::Base);
        let full_id = if modifier_id.contains(':') {
            modifier_id.to_owned()
        } else {
            format!("minecraft:{modifier_id}")
        };
        let live_modifier = stand
            .and_then(|a| {
                a.live
                    .modifiers(&catalog, "minecraft:armor_stand", attribute, Vec::new)
            })
            .and_then(|list| list.into_iter().find(|m| m.id() == full_id))
            .map(|m| m.amount());
        let map = self
            .generic_attributes(target, attribute)
            .ok_or_else(no_attribute)?;
        if !map.has(key) {
            return Err(no_attribute());
        }
        // LivingEntity.collectEquipmentChanges: reads see the gear's modifiers.
        let mut worn = attribute_gear::with_gear(map, key, gear);
        let (message, args, result) = match id {
            "attribute.get" | "attribute.base.get" => {
                let seen = worn.as_mut().unwrap_or(map);
                let v = if let Some(v) = if id == "attribute.get" {
                    live_value
                } else {
                    live_base
                } {
                    v
                } else if id == "attribute.get" {
                    seen.value(key).map_err(|_| no_attribute())?
                } else {
                    map.base_value(key).map_err(|_| no_attribute())?
                };
                let k = if id == "attribute.get" {
                    "commands.attribute.value.get.success"
                } else {
                    "commands.attribute.base_value.get.success"
                };
                (
                    k,
                    vec![description.clone(), name.clone(), java_double_text(v)],
                    (v * scale) as i32,
                )
            }
            "attribute.base.set" => {
                self.write_attribute(target, attribute, AttributeWrite::Base(value_arg))
                    .ok_or_else(no_attribute)?;
                (
                    "commands.attribute.base_value.set.success",
                    vec![
                        description.clone(),
                        name.clone(),
                        java_double_text(value_arg),
                    ],
                    1,
                )
            }
            "attribute.base.reset" => {
                self.write_attribute(target, attribute, AttributeWrite::ResetBase)
                    .ok_or_else(no_attribute)?;
                let v = self
                    .generic_attributes(target, attribute)
                    .and_then(|map| map.base_value(key).ok())
                    .unwrap_or(0.0);
                (
                    "commands.attribute.base_value.reset.success",
                    vec![description.clone(), name.clone(), java_double_text(v)],
                    1,
                )
            }
            "attribute.modifier.add" => {
                // LivingEntity.collectEquipmentChanges: the gear's modifiers are in the map too.
                let taken_by_gear = worn
                    .as_ref()
                    .is_some_and(|w| w.has_modifier(key, modifier_id));
                let write =
                    AttributeWrite::add(modifier_id, value_arg, operation_named(op), true, false)
                        .ok_or_else(no_attribute)?;
                if taken_by_gear
                    || live_modifier.is_some()
                    || !self
                        .write_attribute(target, attribute, write)
                        .ok_or_else(no_attribute)?
                {
                    return Err(text_error(
                        "commands.attribute.failed.modifier_already_present",
                        &[
                            Text::literal(modifier_id),
                            description.clone(),
                            name.clone(),
                        ],
                    ));
                }
                (
                    "commands.attribute.modifier.add.success",
                    vec![
                        Text::literal(modifier_id),
                        description.clone(),
                        name.clone(),
                    ],
                    1,
                )
            }
            "attribute.modifier.remove" => {
                // The command map starts from supplier defaults; a loaded
                // non-default base lives on the live map the save packs, so
                // the materialized instance takes its base from there.
                let cmd_base = map.base_value(key).unwrap_or(0.0);
                let base = self
                    .live_attribute_base(target, attribute)
                    .unwrap_or(cmd_base);
                let write = AttributeWrite::Remove(modifier_id.to_owned());
                let mut removed = self.write_attribute(target, attribute, write.clone());
                // An effect's modifier, on the stand's live map alone.
                if removed == Some(false) && live_modifier.is_some() {
                    self.write_live_attributes(target, attribute, write, 0.0);
                    removed = Some(true);
                }
                if removed != Some(true) {
                    if removed == Some(false) {
                        let _ = self.write_attribute(target, attribute, AttributeWrite::Base(base));
                    }
                    return Err(no_modifier());
                }
                (
                    "commands.attribute.modifier.remove.success",
                    vec![
                        Text::literal(modifier_id),
                        description.clone(),
                        name.clone(),
                    ],
                    1,
                )
            }
            _ => {
                let v = match live_modifier {
                    Some(v) => v,
                    None => worn
                        .as_ref()
                        .unwrap_or(map)
                        .modifier_value(key, modifier_id)
                        .map_err(|_| no_modifier())?,
                };
                (
                    "commands.attribute.modifier.value.get.success",
                    vec![
                        Text::literal(modifier_id),
                        description.clone(),
                        name.clone(),
                        java_double_text(v),
                    ],
                    (v * scale) as i32,
                )
            }
        };
        Ok((result, Text::translate(message, &args)))
    }
}
