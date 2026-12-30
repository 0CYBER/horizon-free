use super::*;

/// `FallingBlockEntity`: BlockState, Time, DropItem, HurtEntities.
pub fn falling_block_to_nbt(
    state: Tag,
    position: Vec3,
    motion: Vec3,
    time: i32,
    drop_item: bool,
    damage: crate::falling_block::Damage,
    fall_distance: f64,
    on_ground: bool,
    rotation: [f32; 2],
    uuid: [i32; 4],
) -> Tag {
    let base = Base {
        id: "minecraft:falling_block",
        uuid,
        position,
        motion,
        rotation,
        on_ground,
        fall_distance,
    };
    let mut tag = base.tag(None);
    for (key, value) in [
        ("BlockState", state),
        ("Time", Tag::Int(time)),
        ("DropItem", Tag::Byte(i8::from(drop_item))),
    ] {
        put(&mut tag, key, value);
    }
    damage.save(&mut tag);
    tag
}
/// (block state tag, position, motion, time, fall distance)
pub fn falling_block_from_nbt(tag: &Tag) -> Option<(Tag, Vec3, Vec3, i32, f64)> {
    Some((
        tag.get("BlockState")
            .cloned()
            .unwrap_or_else(|| string("minecraft:sand")),
        position(tag)?,
        loaded_motion(tag),
        number(tag.get("Time")).unwrap_or(0) as i32,
        float(tag.get("fall_distance")).unwrap_or(0.0),
    ))
}

/// `FallingBlockEntity.readAdditionalSaveData` uses the modern state codec,
/// resolved with [`BlockRegistry::tolerant_state_id`] after normalizing the
/// block name as an identifier. Sand is kept only for a missing or
/// unparseable state or one naming an unknown block.
pub fn falling_state_from_nbt(registry: &BlockRegistry, tag: &Tag) -> Option<BlockStateId> {
    modern_name_properties(tag)
        .and_then(|(name, properties)| {
            let name = horizon_core::identifier::Identifier::parse(&name)
                .ok()?
                .to_string();
            let properties: Vec<(&str, &str)> = properties
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect();
            registry.tolerant_state_id(&name, &properties)
        })
        .or_else(|| registry.default_state("minecraft:sand"))
}

/// `NoGravity` and `DropItem` (true when absent) of a saved falling block.
pub fn falling_block_flags(tag: &Tag) -> (bool, bool) {
    (flag(tag, "NoGravity"), flag_or(tag, "DropItem", true))
}

/// `Cushion.addAdditionalSaveData`: the block it sits on and its colour.
pub fn cushion_to_nbt(c: &Cushion, uuid: [i32; 4], raw: Option<&Tag>) -> Tag {
    // A block-attached cushion does not update these: they stay as loaded.
    let (on_ground, fall_distance) = raw.map_or((false, 0.0), ground_from_nbt);
    let base = Base {
        id: "minecraft:cushion",
        uuid,
        position: c.position,
        // `BlockAttachedEntity.tick` leaves the loaded motion and pitch alone.
        motion: raw.map_or(Vec3::ZERO, loaded_motion),
        rotation: [c.yaw, raw.map_or(0.0, |t| loaded_rotation(t)[1])],
        on_ground,
        fall_distance,
    };
    let mut tag = base.tag(raw);
    put(&mut tag, "block_pos", Tag::IntArray(c.pos.to_vec()));
    put(&mut tag, "color", string(c.color_name()));
    if let Some(name) = &c.custom_name {
        put(&mut tag, "CustomName", name.clone());
    }
    tag
}
/// The position, block position, yaw and colour of a saved cushion.
pub fn cushion_from_nbt(tag: &Tag, id: u32) -> Option<Cushion> {
    let position = position(tag)?;
    let pos = match tag.get("block_pos") {
        Some(Tag::IntArray(v)) if v.len() == 3 => [v[0], v[1], v[2]],
        _ => [
            position.x.floor() as i32,
            position.y.floor() as i32,
            position.z.floor() as i32,
        ],
    };
    // `Entity.load`: the yaw `% 360` (a cushion keeps no pitch of its own: the saved one is read as loaded).
    let yaw = loaded_rotation(tag)[0];
    let color =
        crate::entities::dye_index(&text(tag.get("color")).unwrap_or_else(|| "white".into()));
    Some(Cushion {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id,
        position,
        pos,
        yaw,
        color,
        check_interval: 0,
        custom_name: tag.get("CustomName").cloned(),
        size_answer: None,
    })
}

/// `ItemFrame.setDirection`: a frame on a wall turns to face away from it
/// (`yRot` = the 2D data value times 90, `xRot` 0); one on a floor or a
/// ceiling looks straight down or up (`xRot` = -90 times the axis step).
/// `facing` is the 3D data value (down, up, north, south, west, east).
pub fn frame_rotation(facing: u8) -> [f32; 2] {
    match facing {
        0 => [0.0, 90.0],
        1 => [0.0, -90.0],
        2 => [180.0, 0.0],
        3 => [0.0, 0.0],
        4 => [90.0, 0.0],
        _ => [270.0, 0.0],
    }
}

/// ItemFrame.addAdditionalSaveData.
pub fn item_frame_to_nbt(f: &ItemFrame, uuid: [i32; 4], raw: Option<&Tag>) -> Tag {
    let (lo, hi) = f.bounds();
    let base = Base {
        id: f.kind(),
        uuid,
        position: Vec3::new(
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        ),
        motion: raw.map_or(Vec3::ZERO, loaded_motion),
        rotation: frame_rotation(f.facing),
        on_ground: raw.is_some_and(|raw| flag(raw, "OnGround")),
        fall_distance: raw.map_or(0.0, |raw| ground_from_nbt(raw).1),
    };
    let mut tag = base.tag(raw);
    // `Entity.saveWithoutId`: `CustomName` before the frame's own fields.
    if let Some(name) = &f.custom_name {
        put(&mut tag, "CustomName", name.clone());
    } else if let Tag::Compound(map) = &mut tag {
        map.remove(&"CustomName".into());
    }
    put(&mut tag, "Facing", Tag::Byte(f.facing as i8));
    put(&mut tag, "block_pos", Tag::IntArray(f.pos.to_vec()));
    put(&mut tag, "ItemRotation", Tag::Byte(f.rotation));
    put(
        &mut tag,
        "ItemDropChance",
        Tag::Float(f.drop_chance.to_bits()),
    );
    put(&mut tag, "Invisible", Tag::Byte(i8::from(f.invisible)));
    put(&mut tag, "Fixed", Tag::Byte(i8::from(f.fixed)));
    if let Tag::Compound(map) = &mut tag {
        map.remove(&horizon_core::nbt::JavaString::from("Item"));
    }
    if let Some(item) = &f.item {
        put(&mut tag, "Item", item_to_nbt(item));
    }
    tag
}
/// `ItemFrame.readAdditionalSaveData`: an absent Facing defaults to Direction.DOWN.
pub fn item_frame_from_nbt(tag: &Tag, id: u32) -> Option<ItemFrame> {
    let pos = hanging::attached_block_pos(tag)?;
    Some(ItemFrame {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id,
        pos,
        facing: hanging::wrap_data_value(number(tag.get("Facing")).unwrap_or(0), 6),
        glow: kind(tag).as_deref() == Some("minecraft:glow_item_frame"),
        item: tag.get("Item").and_then(item_from_nbt),
        // `TagValueInput.getByteOr` narrows before `ItemFrame.setRotation`'s remainder.
        rotation: (tag.get("ItemRotation").and_then(int_value).unwrap_or(0) as i8) % 8,
        drop_chance: float(tag.get("ItemDropChance")).map_or(1.0, |v| v as f32),
        fixed: flag(tag, "Fixed"),
        invisible: flag(tag, "Invisible"),
        check_interval: 0,
        custom_name: tag.get("CustomName").cloned(),
        random: horizon_core::random::EntityRandom::own(crate::random_source::entity()),
        size_answer: None,
    })
}
/// ArmorStand.addAdditionalSaveData with LivingEntity's `equipment`.
pub fn armor_stand_to_nbt(a: &ArmorStand, uuid: [i32; 4], raw: Option<&Tag>) -> Tag {
    let base = Base {
        id: "minecraft:armor_stand",
        uuid,
        position: a.position,
        motion: a.velocity,
        rotation: [a.yaw, a.pitch],
        on_ground: a.on_ground,
        fall_distance: a.enchantment_fall_distance,
    };
    let mut tag = base.tag(raw);
    // `equipment` is saved only when something is worn, `Marker` only when set.
    if let Tag::Compound(map) = &mut tag {
        // Entity.saveWithoutId omits a thawed stand's counter even if the
        // loaded tag explicitly stored zero. Keep the live raw tag untouched.
        let frozen = number(get_map(map, "TicksFrozen")).unwrap_or(0) as i32;
        if frozen > 0 {
            put_map(map, "TicksFrozen", Tag::Int(frozen));
        } else {
            remove_map(map, "TicksFrozen");
        }
        a.equipment.store(map);
    }
    put(&mut tag, "DisabledSlots", Tag::Int(a.disabled_slots));
    for (key, value) in [
        ("Small", a.small),
        ("ShowArms", a.show_arms),
        ("NoBasePlate", a.no_base_plate),
        ("Invisible", a.invisible),
    ] {
        put(&mut tag, key, Tag::Byte(i8::from(value)));
    }
    if a.marker {
        put(&mut tag, "Marker", Tag::Byte(1));
    } else if let Tag::Compound(map) = &mut tag {
        map.remove(&"Marker".into());
    }
    // Entity.saveWithoutId writes NoGravity only when set.
    if a.no_gravity {
        put(&mut tag, "NoGravity", Tag::Byte(1));
    } else if let Tag::Compound(map) = &mut tag {
        map.remove(&"NoGravity".into());
    }
    if a.name_visible {
        put(&mut tag, "CustomNameVisible", Tag::Byte(1));
    } else if let Tag::Compound(map) = &mut tag {
        map.remove(&"CustomNameVisible".into());
    }
    // A name from the save keeps its own shape unless it changed.
    if let Some(name) = &a.custom_name
        && !tag.get("CustomName").is_some_and(|t| name_text(t) == *name)
    {
        put(
            &mut tag,
            "CustomName",
            crate::scoreboard::component_tag(&name.component()),
        );
    }
    put(&mut tag, "Health", Tag::Float(a.health.to_bits()));
    // LivingEntity.addAdditionalSaveData and Entity.saveWithoutId: the live
    // counters, `(short)` casts, over whatever the loaded compound held.
    put(&mut tag, "DeathTime", Tag::Short(a.death_time as i16));
    put(&mut tag, "HurtTime", Tag::Short(a.hurt_time as i16));
    put(
        &mut tag,
        "AbsorptionAmount",
        Tag::Float(a.absorption_amount.to_bits()),
    );
    put(&mut tag, "FallFlying", Tag::Byte(i8::from(a.fall_flying)));
    put(&mut tag, "Air", Tag::Short(a.air_supply as i16));
    // PortalCooldown is not written here: the game layer's portal state
    // (`Game::portals`) owns it and overwrites it at save (`save_portal_cooldown`).
    put(&mut tag, "Fire", Tag::Short(a.fire_ticks as i16));
    // ArmorStand.addAdditionalSaveData: the `Pose` parts that are not default.
    let pose: Vec<(&str, Tag)> = ArmorStand::POSE_KEYS
        .into_iter()
        .zip(a.pose)
        .zip(ArmorStand::DEFAULT_POSE)
        .filter(|((_, rotation), default)| rotation != default)
        .map(|((key, rotation), _)| (key, floats(&rotation)))
        .collect();
    put(&mut tag, "Pose", Tag::compound(pose));
    // LivingEntity.addAdditionalSaveData and ArmorStand's own fields.
    if let Tag::Compound(map) = &mut tag {
        for (key, value) in [
            ("current_impulse_context_reset_grace_time", Tag::Int(0)),
            ("attributes", Tag::List(Vec::new())),
            (
                "Brain",
                Tag::compound([("memories", Tag::Compound(Compound::new()))]),
            ),
            ("DisabledSlots", Tag::Int(0)),
            ("Pose", Tag::Compound(Compound::new())),
        ] {
            map.entry(key.into()).or_insert(value);
        }
        // `removeFrost`'s first-tick movement_speed, over a saved list without it.
        if a.speed_instance
            && let Some(Tag::List(list)) = map.get_mut(&"attributes".into())
            && !list
                .iter()
                .any(|t| text(t.get("id")).as_deref() == Some(SPEED_ATTRIBUTE))
        {
            list.push(Tag::compound([
                ("id", string(SPEED_ATTRIBUTE)),
                ("base", Tag::Double(0.7f64.to_bits())),
            ]));
        }
        put_live_attributes(map, &a.live);
        // LivingEntity.addAdditionalSaveData (through ArmorStand's): the
        // stand's active effects, only when there are any.
        if a.effects.is_empty() {
            map.remove(&horizon_core::nbt::JavaString::from("active_effects"));
        } else {
            map.insert(
                "active_effects".into(),
                Tag::List(effects_nbt(
                    &a.effects,
                    &a.effect_chains,
                    &a.hidden_effects,
                    &a.ambient_effects,
                )),
            );
        }
    }
    tag
}
/// The attribute every living entity's first tick makes (`removeFrost`).
pub(super) const SPEED_ATTRIBUTE: &str = "minecraft:movement_speed";
/// Vanilla 26.3 `Entity.setXRot`: finite pitch is clamped after modulo 360,
/// non-finite pitch resets to 0.0.
pub(super) fn normalize_pitch(pitch: f32) -> f32 {
    if pitch.is_finite() {
        (pitch % 360.0).clamp(-90.0, 90.0)
    } else {
        0.0
    }
}

pub fn armor_stand_from_nbt(tag: &Tag, id: u32) -> Option<ArmorStand> {
    let rot = rotation(tag);
    let mut a = ArmorStand::new(id, position(tag)?, rot[0]);
    // Entity.load sets yaw/head yaw from Rotation without writing yBodyRot,
    // so a freshly loaded stand starts with zero current body yaw.
    a.body_yaw = 0.0;
    a.previous_body_yaw = 0.0;
    a.pitch = normalize_pitch(rot[1]);
    a.previous_pitch = a.pitch;
    a.enchantment_fall_distance = float(tag.get("fall_distance")).unwrap_or(0.0);
    // AttributeMap.load makes an instance for each saved attribute.
    a.speed_instance = matches!(tag.get("attributes"), Some(Tag::List(list))
        if list.iter().any(|attr| text(attr.get("id")).as_deref() == Some(SPEED_ATTRIBUTE)));
    a.velocity = loaded_motion(tag);
    // LivingEntity.setHealth clamps at 0: a negative saved health loads as 0.
    let health = float(tag.get("Health")).unwrap_or(20.0) as f32;
    a.health = if health < 0.0 { 0.0 } else { health };
    // LivingEntity.readAdditionalSaveData: `(short)` counters, unclamped absorption.
    a.death_time = i32::from(number(tag.get("DeathTime")).unwrap_or(0) as i16);
    a.hurt_time = i32::from(number(tag.get("HurtTime")).unwrap_or(0) as i16);
    a.absorption_amount = float(tag.get("AbsorptionAmount")).unwrap_or(0.0) as f32;
    // Entity.load: `getIntOr("Air", getMaxAirSupply())`. PortalCooldown is
    // restored by the game layer's portal state (`restore_portal_cooldown`),
    // not by the stand.
    a.air_supply = number(tag.get("Air")).map_or(300, |air| air as i32);
    a.fall_flying = flag(tag, "FallFlying");
    a.fire_ticks = i32::from(number(tag.get("Fire")).unwrap_or(0) as i16);
    a.custom_name = tag.get("CustomName").map(name_text);
    a.name_visible = flag(tag, "CustomNameVisible");
    if let Some(eq) = tag.get("equipment") {
        a.equipment = horizon_items::equipment::Equipment::read(eq);
    }
    a.live.load(tag.get("attributes"), |_| true);
    // LivingEntity.readAdditionalSaveData: the saved `active_effects`, the
    // last entry of an effect winning (as the mob load reads them).
    if let Some(Tag::List(effects)) = tag.get("active_effects") {
        for e in effects {
            if let Some(stored) = read_stored_effect(
                e,
                &mut a.ambient_effects,
                &mut a.hidden_effects,
                &mut a.effect_chains,
            ) {
                a.effects.retain(|x| x.id != stored.id);
                a.effects.push(stored);
            }
        }
    }
    a.small = flag(tag, "Small");
    a.show_arms = flag(tag, "ShowArms");
    a.disabled_slots = number(tag.get("DisabledSlots")).unwrap_or(0) as i32;
    a.no_base_plate = flag(tag, "NoBasePlate");
    a.invisible = flag(tag, "Invisible");
    a.marker = flag(tag, "Marker");
    a.no_gravity = flag(tag, "NoGravity");
    a.on_ground = flag(tag, "OnGround");
    // ArmorStand.readAdditionalSaveData: each part of `Pose` that is a list of
    // three numbers, the others staying at their defaults.
    if let Some(pose) = tag.get("Pose") {
        for (rotation, key) in a.pose.iter_mut().zip(ArmorStand::POSE_KEYS) {
            if let Some(Tag::List(values)) = pose.get(key)
                && values.len() == 3
            {
                for (r, v) in rotation.iter_mut().zip(values) {
                    *r = float(Some(v)).unwrap_or(0.0) as f32;
                }
            }
        }
    }
    // The permanent modifiers the loaded effects own: a clear or an expiry before the first
    // reconcile must still find (and remove) the ids a mod effect declared.
    a.effect_modifiers = a
        .effects
        .iter()
        .flat_map(|e| {
            crate::effects::effect_modifiers(e.id)
                .map(|(attribute, id, _, _)| (attribute, id.to_owned()))
        })
        .collect();
    Some(a)
}
/// `AbstractBoat.addAdditionalSaveData` / `ContainerEntity.addChestVehicleSaveData`:
/// only chest boats own container fields; a pending table replaces `Items`.
/// Ordinary slots use `ContainerHelper.saveAllItems` through the existing item encoder.
/// `ground` is the live `OnGround` and `fall_distance` (`Entity.saveWithoutId`).
pub fn boat_to_nbt(
    id: &str,
    position: Vec3,
    motion: Vec3,
    rotation: [f32; 2],
    ground: (bool, f64),
    uuid: [i32; 4],
    raw: Option<&Tag>,
    items: Option<&[Option<crate::items::ItemStack>]>,
) -> Tag {
    let mut tag = Base {
        id,
        uuid,
        position,
        motion,
        rotation,
        on_ground: ground.0,
        fall_distance: ground.1,
    }
    .tag(raw);
    let pending = crate::save::PendingContainerLoot::from_tag(&tag);
    if let Tag::Compound(map) = &mut tag {
        map.remove(&"Items".into());
        crate::save::PendingContainerLoot::clear_tags(map);
        if let Some(items) = items {
            map.insert("Items".into(), crate::save::encode_items(items));
            match pending {
                Some(pending) if items.iter().any(Option::is_some) => {
                    pending.write_beside_items(map);
                }
                Some(pending) => pending.write_tags(map),
                None => {}
            }
        }
    }
    tag
}
/// A vehicle's base entity tag (minecarts, the dragon and end crystals), with
/// the live `OnGround` and `fall_distance` in `ground`.
pub fn vehicle_to_nbt(
    id: &str,
    position: Vec3,
    motion: Vec3,
    rotation: [f32; 2],
    ground: (bool, f64),
    uuid: [i32; 4],
    raw: Option<&Tag>,
) -> Tag {
    Base {
        id,
        uuid,
        position,
        motion,
        rotation,
        on_ground: ground.0,
        fall_distance: ground.1,
    }
    .tag(raw)
}
/// `Entity.load`'s `OnGround` (`getBooleanOr`: `byteValue() != 0`) and
/// `fall_distance` (`getDoubleOr`: any number's `doubleValue`), defaulting to
/// false and 0.
pub fn ground_from_nbt(tag: &Tag) -> (bool, f64) {
    (
        flag(tag, "OnGround"),
        float(tag.get("fall_distance")).unwrap_or(0.0),
    )
}
