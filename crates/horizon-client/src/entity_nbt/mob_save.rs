use super::*;

/// `AngerManagement.SUSPECT_ANGER_PAIR`: one suspect's UUID and how angry the
/// warden is at it.
pub(super) fn suspect_anger(uuid: [i32; 4], anger: i32) -> Tag {
    Tag::compound([
        ("uuid", Tag::IntArray(uuid.to_vec())),
        ("anger", Tag::Int(anger)),
    ])
}
/// `AngerManagement.codec`: `SUSPECT_ANGER_PAIR.listOf()` under `suspects`, in
/// the order `createUuidAngerPairs` builds it - the suspects that are in the
/// level, by the UUID each entity has, then the ones that are not, which are
/// already UUIDs. Nothing else is stored: the highest anger, the conversion
/// delay and the `NeutralMob` anger times are runtime only. An anger with no
/// suspect at all writes no `suspects` key, `lenientOptionalFieldOf`'s default.
pub(super) fn warden_anger_to_nbt(
    anger: &crate::mobs::warden::AngerManagement,
    uuid_of: &mut impl FnMut(u32) -> Option<[i32; 4]>,
) -> Tag {
    let loaded = anger.suspects().iter().filter_map(|who| {
        let player = (*who == Who::Player).then(|| anger.player()).flatten();
        let uuid = player.or_else(|| who_uuid(*who, uuid_of))?;
        Some(suspect_anger(uuid, anger.anger_of(*who)))
    });
    let away = anger
        .unloaded()
        .map(|(uuid, anger)| suspect_anger(uuid, anger));
    let pairs: Vec<Tag> = loaded.chain(away).collect();
    if pairs.is_empty() {
        Tag::compound(Vec::<(&str, Tag)>::new())
    } else {
        Tag::compound([("suspects", Tag::List(pairs))])
    }
}
/// [`warden_anger_to_nbt`] read back: every pair goes into the UUID map, where
/// the anger ticks resolve the ones whose entity is in the level again. A pair
/// with no four-int UUID or a negative anger drops the whole list, as
/// `lenientOptionalFieldOf` does with a value that does not decode.
pub(super) fn warden_anger_from_nbt(tag: &Tag) -> Vec<([i32; 4], i32)> {
    let Some(Tag::List(pairs)) = tag.get("suspects") else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let (Some(uuid), Some(anger)) =
            (uuid_from_tag(pair.get("uuid")), number(pair.get("anger")))
        else {
            return Vec::new();
        };
        let Ok(anger) = i32::try_from(anger) else {
            return Vec::new();
        };
        if anger < 0 {
            return Vec::new();
        }
        out.push((uuid, anger));
    }
    out
}
/// `ResolvableProfile.CODEC`: the name, id and properties of a profile, then the
/// skin's texture ids and model (`PlayerSkin.Patch`: "texture", "cape", "elytra", "model").
pub fn profile_nbt(p: &horizon_protocol::entity_data::Profile) -> Tag {
    let mut entries: Vec<(&'static str, Tag)> = Vec::new();
    if let Some(name) = &p.name {
        entries.push(("name", string(name)));
    }
    if let Some(id) = p.uuid {
        entries.push((
            "id",
            Tag::IntArray(vec![
                (id >> 96) as i32,
                (id >> 64) as i32,
                (id >> 32) as i32,
                id as i32,
            ]),
        ));
    }
    if !p.properties.is_empty() {
        let properties = p
            .properties
            .iter()
            .map(|property| {
                let mut entries: Vec<(&'static str, Tag)> = vec![
                    ("name", string(&property.name)),
                    ("value", string(&property.value)),
                ];
                if let Some(signature) = &property.signature {
                    entries.push(("signature", string(signature)));
                }
                Tag::compound(entries)
            })
            .collect();
        entries.push(("properties", Tag::List(properties)));
    }
    for (key, texture) in [
        ("texture", &p.body),
        ("cape", &p.cape),
        ("elytra", &p.elytra),
    ] {
        if let Some(texture) = texture {
            entries.push((key, string(texture)));
        }
    }
    if let Some(slim) = p.slim {
        entries.push(("model", string(if slim { "slim" } else { "wide" })));
    }
    Tag::compound(entries)
}
/// `ResolvableProfile.CODEC` read back: the compound `profile_nbt` writes, or a
/// bare player name (`Codec.withAlternative(FULL_CODEC, PLAYER_NAME, ...)`).
pub(crate) fn profile_from_nbt(tag: &Tag) -> Option<horizon_protocol::entity_data::Profile> {
    if let Tag::String(name) = tag {
        return Some(horizon_protocol::entity_data::Profile {
            name: Some(name.to_string_lossy()),
            uuid: None,
            properties: Vec::new(),
            body: None,
            cape: None,
            elytra: None,
            slim: None,
        });
    }
    let property = |name: String, value: &Tag, signature: Option<String>| match value {
        Tag::String(v) => Some(horizon_protocol::packets::login::Property {
            name,
            value: v.to_string_lossy(),
            signature,
        }),
        _ => None,
    };
    let properties: Vec<horizon_protocol::packets::login::Property> = match tag.get("properties") {
        // `ExtraCodecs.PROPERTY_MAP`: a list of properties ...
        Some(Tag::List(list)) => list
            .iter()
            .filter_map(|p| {
                let name = match p.get("name")? {
                    Tag::String(s) => s.to_string_lossy(),
                    _ => return None,
                };
                let signature = match p.get("signature") {
                    Some(Tag::String(s)) => Some(s.to_string_lossy()),
                    _ => None,
                };
                property(name, p.get("value")?, signature)
            })
            .collect(),
        // ... or a map from a name to its values.
        Some(Tag::Compound(map)) => map
            .iter()
            .flat_map(|(name, values)| match values {
                Tag::List(values) => values
                    .iter()
                    .filter_map(|v| property(name.to_string_lossy(), v, None))
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect(),
        _ => Vec::new(),
    };
    let text = |key: &str| match tag.get(key) {
        Some(Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    };
    Some(horizon_protocol::entity_data::Profile {
        name: text("name"),
        uuid: uuid_from_tag(tag.get("id")).map(|a| {
            a.iter()
                .fold(0u128, |u, &x| (u << 32) | u128::from(x as u32))
        }),
        properties,
        body: text("texture"),
        cape: text("cape"),
        elytra: text("elytra"),
        slim: text("model").map(|model| model == "slim"),
    })
}
/// `ConversionTracker.addAdditionalSaveData`: vanilla's conversion time, -1
/// while the mob is not converting. `counter2` is that time plus one while it
/// converts and 0 when it does not (see `mobs/undead.rs`).
pub(super) fn conversion_time(m: &Mob) -> i32 {
    if m.extra.counter2 > 0 {
        m.extra.counter2 - 1
    } else {
        -1
    }
}
/// The freezing tracker's conversion time, same shape as [`conversion_time`].
/// `ConversionTracker.addAdditionalSaveData`: the affliction time only while
/// afflicted (`isInPowderSnow`, which a mob loaded and not yet ticked is not),
/// else -1. Freeze-immune wear already holds the live counter at -1.
pub(super) fn freezing_time(m: &Mob) -> i32 {
    if m.in_powder_snow {
        m.extra.frostbite_time
    } else {
        -1
    }
}

pub(super) fn freezing_conversion_time(m: &Mob) -> i32 {
    if m.extra.frostbite_conversion > 0 {
        m.extra.frostbite_conversion - 1
    } else {
        -1
    }
}
/// Both `ConversionTracker` tag pairs, for the zombie species that convert
/// neither in water nor when freezing and so save neither tracker.
pub(super) fn remove_zombie_tracker_tags(map: &mut Compound) {
    for key in [
        "DrownedConversionTime",
        "InWaterTime",
        "FrostbiteConversionTime",
        "FreezingTime",
    ] {
        map.remove(&key.into());
    }
}

/// Whether a saved villager's gossips show it was cured from a zombie villager.
pub fn was_cured(tag: &Tag) -> bool {
    tag.get("Gossips").is_some_and(|gossips| {
        crate::gossip::Gossips::from_nbt(gossips)
            .entries()
            .any(|(_, kind, value)| kind == crate::gossip::GossipType::MajorPositive && value > 0)
    })
}

/// The mob's entity compound. `registry` is what writes a field holding a block
/// state (an enderman's `carriedBlockState`): without one, a caller that has no
/// resources (unit tests, structure templates) keeps whatever the loaded
/// compound had for it.
///
/// `uuid_of` is how a field that names another entity by UUID (a mob's
/// `angry_at`) is written: it answers the UUID of a mob by its id, from the game
/// layer's map, and `None` for one the level no longer has. A caller with no
/// such map passes `|_| None` and writes no reference.
pub fn mob_to_nbt(
    m: &Mob,
    uuid: [i32; 4],
    raw: Option<&Tag>,
    registry: Option<&BlockRegistry>,
    mut uuid_of: impl FnMut(u32) -> Option<[i32; 4]>,
) -> Tag {
    use crate::mobs::Species as S;
    let base = Base {
        id: &m.kind.id,
        uuid,
        position: m.position,
        motion: m.velocity,
        rotation: [m.yaw, m.head_pitch],
        on_ground: m.on_ground,
        fall_distance: m.fall_distance,
    };
    let mut tag = base.tag(raw);
    mob_fields::write_base(m, &mut tag);
    mob_fields::write_anger(m, &mut tag, &mut uuid_of);
    if m.species() == S::Mannequin {
        mannequin::write(m, &mut tag);
    }
    mob_fields::write_name(m, &mut tag);
    let Tag::Compound(map) = &mut tag else {
        return tag;
    };
    mob_fields::write_living(m, map);
    mob_species::write(m, map, registry, &mut uuid_of);
    mob_attributes::write(m, map);
    mob_fields::write_drop_chances(m, map);
    mob_species::write_raiders_and_riders(m, map);
    mob_fields::write_equipment(m, map);
    put_live_attributes(map, &m.extra.live);
    if m.species() == S::Mannequin {
        mannequin::strip_mob_fields(map);
    }
    // Only a cured villager needs telling apart from one an older build saved with pickup off
    // (`repair_legacy_villager_pickup`); any other is written as vanilla writes it.
    if m.species() == S::Villager {
        if !m.can_pick_up_loot() && was_cured(&tag) {
            put_tag(&mut tag, "horizon:pickup_off", Tag::Byte(1));
        } else if let Tag::Compound(map) = &mut tag {
            map.remove(&"horizon:pickup_off".into());
        }
    }
    tag
}
pub(super) const MODEL_PARTS: [&str; 7] = [
    "cape",
    "jacket",
    "left_sleeve",
    "right_sleeve",
    "left_pants_leg",
    "right_pants_leg",
    "hat",
];
pub(super) const MOB_ONLY_KEYS: [&str; 10] = [
    "NoAI",
    "PersistenceRequired",
    "CanPickUpLoot",
    "LeftHanded",
    "drop_chances",
    "leash",
    "home_radius",
    "home_pos",
    "DeathLootTable",
    "DeathLootTableSeed",
];
/// The live map's instances and the loaded attributes nothing else models,
/// over the saved `attributes` list (`AttributeMap.pack`).
pub fn put_live_attributes(map: &mut Compound, live: &crate::living_attributes::LivingAttributes) {
    let mut list = match get_map(map, "attributes") {
        Some(Tag::List(l)) => l.clone(),
        _ => Vec::new(),
    };
    let before = list.clone();
    live.save_into(&mut list);
    if list != before {
        put_map(map, "attributes", Tag::List(list));
    }
}
/// `AttributeInstance.Packed` of the attributes with a base or permanent
/// modifier finalizeSpawn set (or a command, a load or an effect did), with their ids.
pub fn attribute_entries(m: &Mob) -> Vec<(String, Tag)> {
    use crate::mobs::finalize::{self, Attr, Op};
    let Some(a) = m.extra.attributes.as_deref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for attr in Attr::ALL {
        let modifiers: Vec<Tag> = a
            .modifiers
            .iter()
            .filter(|x| x.attr == attr)
            .map(|x| {
                let op = match x.op {
                    Op::AddValue => "add_value",
                    Op::AddMultipliedBase => "add_multiplied_base",
                    Op::AddMultipliedTotal => "add_multiplied_total",
                };
                Tag::compound([
                    ("id", string(&x.id)),
                    ("amount", Tag::Double(x.amount.to_bits())),
                    ("operation", string(op)),
                ])
            })
            .collect();
        if modifiers.is_empty()
            && !a.bases.iter().any(|(b, _)| *b == attr)
            && !a.made.contains(&attr)
        {
            continue;
        }
        let id = format!("minecraft:{}", attr.name());
        let mut entry = vec![
            ("id", string(&id)),
            ("base", Tag::Double(finalize::made_base(m, attr).to_bits())),
        ];
        if !modifiers.is_empty() {
            entry.push(("modifiers", Tag::List(modifiers)));
        }
        out.push((id, Tag::compound(entry)));
    }
    out
}
/// `AttributeMap.pack` for the attributes with a base or permanent modifier
/// finalizeSpawn set, over the saved list.
pub(super) fn put_attributes(map: &mut Compound, m: &Mob) {
    let mut list = match map.get(&"attributes".into()) {
        Some(Tag::List(l)) => l.clone(),
        _ => Vec::new(),
    };
    if let Some(attributes) = m.extra.attributes.as_deref() {
        for attr in crate::mobs::finalize::Attr::ALL {
            if !attributes
                .modifiers
                .iter()
                .any(|modifier| modifier.attr == attr)
            {
                saved_attributes::forget_stale_modifiers(
                    &mut list,
                    attr,
                    m.species() == crate::mobs::Species::SulfurCube,
                );
            }
        }
    }
    for (id, entry) in attribute_entries(m) {
        // Every saved entry for the attribute goes, not just the first: a
        // duplicate left behind would overwrite this one on the next load
        // (the load takes the last entry). One entry is written, from the
        // store, as vanilla's pack writes one per attribute.
        list.retain(|t| text(t.get("id")).as_deref() != Some(id.as_str()));
        list.push(entry);
    }
    map.insert("attributes".into(), Tag::List(list));
}
/// `AttributeMap.pack` of a sulfur cube's body archetype attributes: the
/// base and permanent modifiers of each instance its own map holds (the
/// archetype's transient modifiers are not saved).
pub(super) fn put_sulfur_attributes(map: &mut Compound, m: &Mob) {
    use horizon_world::attributes::Operation;
    if m.species() != crate::mobs::Species::SulfurCube {
        return;
    }
    let Some(attributes) = m.extra.armor_attributes.as_deref() else {
        return;
    };
    let mut list = match map.get(&"attributes".into()) {
        Some(Tag::List(l)) => l.clone(),
        _ => Vec::new(),
    };
    let mut changed = false;
    for id in crate::mobs::sulfur_cube::ARCHETYPE_ATTRIBUTES {
        let Some(instance) = attributes
            .catalog()
            .id(id)
            .and_then(|k| attributes.instance(k))
        else {
            continue;
        };
        let packed = instance.pack();
        let mut entry = vec![
            ("id", string(id)),
            ("base", Tag::Double(packed.base.to_bits())),
        ];
        if !packed.modifiers.is_empty() {
            let modifiers = packed
                .modifiers
                .iter()
                .map(|x| {
                    let op = match x.operation() {
                        Operation::AddValue => "add_value",
                        Operation::AddMultipliedBase => "add_multiplied_base",
                        Operation::AddMultipliedTotal => "add_multiplied_total",
                    };
                    Tag::compound([
                        ("id", string(x.id())),
                        ("amount", Tag::Double(x.amount().to_bits())),
                        ("operation", string(op)),
                    ])
                })
                .collect();
            entry.push(("modifiers", Tag::List(modifiers)));
        }
        let entry = Tag::compound(entry);
        // As in `put_attributes`: duplicate saved entries for the id all
        // go, so a stale later one cannot overwrite this pack on reload.
        list.retain(|t| text(t.get("id")).as_deref() != Some(id));
        list.push(entry);
        changed = true;
    }
    if changed {
        map.insert("attributes".into(), Tag::List(list));
    }
}
/// `Brain.Packed`: the memories finalizeSpawn set, over the saved ones.
/// `CustomName`: a text component saved as a string, a compound or a list,
/// flattened as `Component.getString` does (`translate`, `extra`).
pub(super) fn custom_name(tag: &Tag) -> Option<String> {
    match tag.get("CustomName")? {
        Tag::String(s) => Some(s.to_string_lossy()),
        t @ (Tag::Compound(_) | Tag::List(_)) => Some(name_text(t).plain()),
        _ => None,
    }
}

/// `Mob.readAdditionalSaveData`: negative radii retain the live homePosition.
/// Used after the command adapter restores runtime AI, as well as fresh load.
pub fn read_mob_home(m: &mut Mob, tag: &Tag) {
    let radius = match tag.get("home_radius") {
        Some(Tag::Float(v)) => Some(f32::from_bits(*v).floor() as i32),
        Some(Tag::Double(v)) => Some(f64::from_bits(*v).floor() as i32),
        other => number(other).map(|v| v as i32),
    }
    .unwrap_or(-1);
    let pos = if radius >= 0 {
        home_block_pos(tag.get("home_pos")).unwrap_or([0; 3])
    } else {
        m.ai.home_position()
    };
    m.ai.restore_home(pos, radius);
}
/// `BlockPos.CODEC` through NbtOps.getIntStream: numeric collection entries
/// use Java Number's int conversion (floating entries truncate, unlike getIntOr above).
pub fn home_block_pos(tag: Option<&Tag>) -> Option<[i32; 3]> {
    match tag? {
        Tag::IntArray(v) => v.as_slice().try_into().ok(),
        Tag::ByteArray(v) if v.len() == 3 => Some([
            i32::from(v[0] as i8),
            i32::from(v[1] as i8),
            i32::from(v[2] as i8),
        ]),
        Tag::LongArray(v) if v.len() == 3 => Some([v[0] as i32, v[1] as i32, v[2] as i32]),
        Tag::List(v) if v.len() == 3 => {
            let int = |t: &Tag| match t {
                Tag::Float(v) => Some(f32::from_bits(*v) as i32),
                Tag::Double(v) => Some(f64::from_bits(*v) as i32),
                other => number(Some(other)).map(|v| v as i32),
            };
            Some([int(&v[0])?, int(&v[1])?, int(&v[2])?])
        }
        _ => None,
    }
}

pub(super) fn mob_from_nbt_at(
    tag: &Tag,
    types: &HashMap<String, Arc<MobType>>,
    id: u32,
    registry: Option<&BlockRegistry>,
    random: horizon_core::random::EntityRandom,
    position: Vec3,
    load: mob_load::Load<'_>,
) -> Option<Mob> {
    let kind = types.get(&self::kind(tag)?)?.clone();
    let tag = &*with_attribute_ids(tag);
    let [yaw, pitch] = loaded_rotation(tag);
    let mut m = if matches!(load, mob_load::Load::Remote) {
        Mob::remote_with_random(id, kind, position, yaw, random)
    } else {
        Mob::with_random(id, kind, position, yaw, random)
    };
    // `Entity.load` runs after the constructor, so the saved yaw wins over
    // what a type's register does to it (a shulker's register zeroes it).
    m.yaw = yaw;
    m.velocity = loaded_motion(tag);
    m.head_pitch = pitch;
    // LivingEntity.readAdditionalSaveData: `setSharedFlag(7, getBooleanOr(FallFlying, false))`.
    m.extra.fall_flying = flag(tag, "FallFlying");
    read_mob_home(&mut m, tag);
    m.on_ground = flag(tag, "OnGround");
    m.fall_distance = float(tag.get("fall_distance")).unwrap_or(0.0);
    if let mob_load::Load::Reload(resident) = load {
        crate::mobs::finalize::resume_attributes(&mut m, resident);
    }
    mob_attributes::read(&mut m, tag, &load);
    mob_attributes::read_health(&mut m, tag);
    mob_fields::read_equipment(&mut m, tag);
    mob_fields::read_damage_and_loot(&mut m, tag);
    mob_fields::read_anger(&mut m, tag);
    if m.species() == crate::mobs::Species::Mannequin {
        mannequin::read(&mut m, tag);
    }
    mob_fields::read_name_and_loot_flags(&mut m, tag);
    mob_fields::read_drop_chances(&mut m, tag);
    mob_fields::read_age_and_love(&mut m, tag);
    mob_fields::read_living_flags(&mut m, tag);
    mob_species::read(&mut m, tag, registry, &load);
    mob_species::read_raiders_and_riders(&mut m, tag);
    if m.species() == crate::mobs::Species::Mannequin {
        mannequin::clear_mob_flags(&mut m);
    }
    // setHealth clamps a negative health to 0; a dead mob keeps its body (tickDeath).
    if m.health < 0.0 {
        m.health = 0.0;
    }
    Some(m)
}
