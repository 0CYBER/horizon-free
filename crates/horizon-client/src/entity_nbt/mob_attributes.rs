use super::*;
use crate::mobs::Species as S;
use crate::mobs::finalize::{Attr, clear_base, default_value, set_base};

pub(super) fn write(m: &Mob, map: &mut Compound) {
    if m.extra.attributes.is_some() {
        put_attributes(map, m);
    }
    put_sulfur_attributes(map, m);
    // The instances their own construction and load make (finalize::made_at_load),
    // which AttributeMap.pack saves although the loaded tag had none.
    let made = crate::mobs::finalize::made_at_load(m);
    // AttributeMap.pack writes the list even when no instance exists.
    map.entry("attributes".into())
        .or_insert_with(|| Tag::List(Vec::new()));
    for attr in made {
        insert_missing_base(m, map, attr);
    }
}

fn insert_missing_base(m: &Mob, map: &mut Compound, attr: Attr) {
    let base = crate::mobs::finalize::made_base(m, attr);
    let mut list = match map.get_mut(&"attributes".into()) {
        Some(Tag::List(l)) => std::mem::take(l),
        _ => Vec::new(),
    };
    let attr_id = format!("minecraft:{}", attr.name());
    if !list
        .iter()
        .any(|t| text(t.get("id")).as_deref() == Some(attr_id.as_str()))
    {
        // `AttributeMap.pack`'s order for the instances construction
        // makes: in `Attr::ALL` order among the known attributes
        // (movement_speed before armor), not appended after them.
        let made = Attr::ALL
            .iter()
            .position(|a| *a == attr)
            .unwrap_or(usize::MAX);
        let at = list
            .iter()
            .position(|t| {
                let name = text(t.get("id")).unwrap_or_default();
                let name = name.strip_prefix("minecraft:").unwrap_or(&name);
                Attr::ALL
                    .iter()
                    .position(|a| a.name() == name)
                    .is_some_and(|i| i > made)
            })
            .unwrap_or(list.len());
        list.insert(
            at,
            Tag::compound([
                ("id", string(&attr_id)),
                ("base", Tag::Double(base.to_bits())),
            ]),
        );
    }
    map.insert("attributes".into(), Tag::List(list));
}

pub(super) fn read(m: &mut Mob, tag: &Tag, load: &mob_load::Load<'_>) {
    let cube = matches!(m.species(), S::Slime | S::MagmaCube);
    if cube {
        // AbstractCubeMob.readAdditionalSaveData: the size's attributes first,
        // so the saved ones replace them, the type's default too.
        let saved = number(tag.get("Size")).unwrap_or(0) as i32;
        crate::mobs::cube::set_size(m, saved.wrapping_add(1));
    }
    // LivingEntity.readAdditionalSaveData: the saved attribute bases, then
    // the health, the max health when there is none.
    if let Some(attributes @ Tag::List(attrs)) = tag.get("attributes") {
        for a in attrs {
            let (Some(id), Some(v)) = (text(a.get("id")), float(a.get("base"))) else {
                continue;
            };
            read_base(m, &id, load.base(m, &id, v), cube);
        }
        // `AttributeMap.apply`: the saved permanent modifiers of the attributes the
        // game models (the follow range bonus finalizeSpawn made among them), and
        // the other saved attributes for the live map.
        saved_attributes::read_attribute_modifiers(m, tag);
        // An attribute the type lacks is skipped (`AttributeMap.apply`).
        // The modelled store took every `Attr` above (armor included, except
        // a sulfur cube's, whose own map keeps it in the live list).
        let sulfur_cube = m.species() == S::SulfurCube;
        let kind = &m.kind;
        m.extra
            .live
            .load_from(Some(attributes), load.bases(), |id| {
                kind.attributes.contains_key(id)
                    && ((sulfur_cube && id == "minecraft:armor")
                        || !Attr::ALL.iter().any(|a| a.id() == id))
            });
    }
    if matches!(load, mob_load::Load::Reload(_)) {
        crate::mobs::finalize::refresh_resident_modifiers(m);
    }
}

fn read_base(m: &mut Mob, id: &str, v: f64, cube: bool) {
    // A mount's rolled health and speed stay attribute bases, which the server syncs.
    let equine = crate::mobs::equine::is_equine(m.species());
    match id {
        // A saved base other than the type's default is the
        // attribute's base, which `/attribute ... base get` reads.
        "minecraft:max_health"
            if equine || cube || default_value(m, Attr::MaxHealth) != Some(v) =>
        {
            set_base(m, Attr::MaxHealth, v)
        }
        "minecraft:max_health" => {
            clear_base(m, Attr::MaxHealth);
            m.attrs.max_health = v as f32
        }
        "minecraft:movement_speed"
            if equine || cube || default_value(m, Attr::MovementSpeed) != Some(v) =>
        {
            set_base(m, Attr::MovementSpeed, v)
        }
        "minecraft:movement_speed" => {
            clear_base(m, Attr::MovementSpeed);
            m.attrs.speed = v
        }
        "minecraft:attack_damage" if cube || default_value(m, Attr::AttackDamage) != Some(v) => {
            set_base(m, Attr::AttackDamage, v)
        }
        "minecraft:attack_damage" => {
            clear_base(m, Attr::AttackDamage);
            m.attrs.attack_damage = v as f32
        }
        "minecraft:attack_knockback" => m.attrs.attack_knockback = v,
        // Every modelled attribute's saved base the same way: a base
        // other than the type's default is the store's base (which
        // also refreshes the field gameplay reads); the default
        // itself needs no entry, and clears one an earlier entry for
        // the same attribute stored, so the last entry wins as
        // `AttributeMap.apply` leaves it. Armor is the store's too,
        // except a sulfur cube's, whose own map keeps it.
        "minecraft:follow_range" if default_value(m, Attr::FollowRange) != Some(v) => {
            set_base(m, Attr::FollowRange, v)
        }
        "minecraft:follow_range" => {
            clear_base(m, Attr::FollowRange);
            m.attrs.follow_range = v
        }
        "minecraft:knockback_resistance"
            if default_value(m, Attr::KnockbackResistance) != Some(v) =>
        {
            set_base(m, Attr::KnockbackResistance, v)
        }
        "minecraft:knockback_resistance" => {
            clear_base(m, Attr::KnockbackResistance);
            m.attrs.knockback_resistance = v
        }
        "minecraft:spawn_reinforcements" => match default_value(m, Attr::SpawnReinforcements) {
            Some(default) if default != v => set_base(m, Attr::SpawnReinforcements, v),
            Some(_) => {
                clear_base(m, Attr::SpawnReinforcements);
                m.attrs.spawn_reinforcements = v;
            }
            None => {}
        },
        "minecraft:jump_strength" if default_value(m, Attr::JumpStrength) != Some(v) => {
            set_base(m, Attr::JumpStrength, v)
        }
        "minecraft:jump_strength" => {
            clear_base(m, Attr::JumpStrength);
            m.attrs.jump_strength = v
        }
        "minecraft:burning_time" if default_value(m, Attr::BurningTime) != Some(v) => {
            set_base(m, Attr::BurningTime, v)
        }
        "minecraft:burning_time" => clear_base(m, Attr::BurningTime),
        "minecraft:armor"
            if cube
                || (m.species() != S::SulfurCube && default_value(m, Attr::Armor) != Some(v)) =>
        {
            set_base(m, Attr::Armor, v)
        }
        "minecraft:armor" if m.species() != S::SulfurCube => clear_base(m, Attr::Armor),
        "minecraft:flying_speed" if default_value(m, Attr::FlyingSpeed) != Some(v) => {
            set_base(m, Attr::FlyingSpeed, v)
        }
        "minecraft:flying_speed" => clear_base(m, Attr::FlyingSpeed),
        _ => {}
    }
}

pub(super) fn read_health(m: &mut Mob, tag: &Tag) {
    // Before Health: an earlier build saved the hearts of a Health Boost with it.
    saved_attributes::restore_effect_modifiers(m, tag);
    m.health = float(tag.get("Health")).map_or(m.attrs.max_health, |h| h as f32);
    // setHealth clamps it to the max health the save left, before anything
    // later in the load (a wolf's taming) changes that.
    m.health = m.health.min(crate::mobs::finalize::loaded_max_health(m));
    // LivingEntity.readAdditionalSaveData: `internalSetAbsorptionAmount`
    // stores the value as read; only `setAbsorptionAmount` clamps.
    m.absorption = float(tag.get("AbsorptionAmount")).map_or(0.0, |h| h as f32);
    // LivingEntity.setHealth clamps to the max health: a horse or llama is made
    // with the type's and saved before it drops to the one it rolled. (Only
    // the base is read here, so the clamp would cut a leader zombie's bonus.)
    if crate::mobs::equine::is_equine(m.species()) {
        m.health = m.health.min(m.attrs.max_health);
    }
    m.hurt_time = i32::from(number(tag.get("HurtTime")).unwrap_or(0) as i16);
}
