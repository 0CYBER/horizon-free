//! The saved permanent attribute modifiers a mob loads (`LivingEntity.readAdditionalSaveData`).

use super::{Mob, Tag, float, string, text};
use crate::mobs::finalize::Attr;
use std::borrow::Cow;

/// The id of an `attributes` entry or modifier in full, when it is not written that way.
fn full_id(entry: &Tag) -> Option<Tag> {
    let id = text(entry.get("id"))?;
    let full = horizon_world::datafix::dynamic::namespaced(&id);
    (full != id).then(|| string(&full))
}

fn name_id(entry: &mut Tag) {
    if let Some(id) = full_id(entry)
        && let Tag::Compound(fields) = entry
    {
        fields.insert("id".into(), id);
    }
}

/// `Identifier.parse`: an attribute or modifier id without a namespace is a `minecraft` one.
pub fn name_attribute_ids(tag: &mut Tag) {
    let Some(Tag::List(entries)) = tag.get_mut("attributes") else {
        return;
    };
    for entry in entries {
        name_id(entry);
        if let Some(Tag::List(modifiers)) = entry.get_mut("modifiers") {
            modifiers.iter_mut().for_each(name_id);
        }
    }
}

/// `tag` as [`name_attribute_ids`] leaves it, copied only when an id needs its namespace.
pub fn with_attribute_ids(tag: &Tag) -> Cow<'_, Tag> {
    let short = |entry: &Tag| {
        full_id(entry).is_some()
            || matches!(entry.get("modifiers"), Some(Tag::List(modifiers))
                if modifiers.iter().any(|modifier| full_id(modifier).is_some()))
    };
    match tag.get("attributes") {
        Some(Tag::List(entries)) if entries.iter().any(short) => {
            let mut tag = tag.clone();
            name_attribute_ids(&mut tag);
            Cow::Owned(tag)
        }
        _ => Cow::Borrowed(tag),
    }
}

/// The save keeps the entry the mob was loaded with, so its modifier list is
/// stale where the mob holds none now (a saved `minecraft:baby` that `setBaby`
/// removed). A sulfur cube's armor is not read into the store (its own map
/// keeps it), so its list is kept.
pub(super) fn forget_stale_modifiers(list: &mut [Tag], attr: Attr, sulfur_cube: bool) {
    let id = format!("minecraft:{}", attr.name());
    if !(attr == Attr::Armor && sulfur_cube) {
        // Every entry for the attribute, not the first: a saved list with
        // duplicate entries would otherwise resurrect the later one's
        // modifiers on the next load.
        for t in list.iter_mut() {
            if text(t.get("id")).as_deref() == Some(id.as_str())
                && let Tag::Compound(entry) = t
            {
                entry.remove(&"modifiers".into());
            }
        }
    }
}
/// `AttributeInstance.apply` for the saved permanent modifiers of the attributes
/// the mob's store models (`LivingEntity.readAdditionalSaveData`, after the
/// bases): each lands under its id, replacing one it already holds. A malformed
/// entry is skipped; vanilla drops the whole list for one.
pub(super) fn read_attribute_modifiers(m: &mut Mob, tag: &Tag) {
    use crate::mobs::finalize::{Op, apply_modifier};
    let Some(Tag::List(attrs)) = tag.get("attributes") else {
        return;
    };
    for a in attrs {
        let Some(attr) = text(a.get("id"))
            .and_then(|id| id.strip_prefix("minecraft:").map(str::to_owned))
            .and_then(|name| Attr::ALL.into_iter().find(|x| x.name() == name))
        else {
            continue;
        };
        let Some(Tag::List(modifiers)) = a.get("modifiers") else {
            continue;
        };
        // A sulfur cube's armor lives in its own map, not this store.
        if attr == Attr::Armor && m.species() == crate::mobs::Species::SulfurCube {
            continue;
        }
        for x in modifiers {
            let (Some(id), Some(amount)) = (text(x.get("id")), float(x.get("amount"))) else {
                continue;
            };
            let op = match text(x.get("operation")).as_deref() {
                Some("add_value") => Op::AddValue,
                Some("add_multiplied_base") => Op::AddMultipliedBase,
                Some("add_multiplied_total") => Op::AddMultipliedTotal,
                _ => continue,
            };
            apply_modifier(m, attr, id, amount, op);
        }
    }
}
/// On a mob's tag: an earlier build saved it, with its effects and without their modifiers.
pub const EFFECTS_WITHOUT_MODIFIERS: &str = "horizon:effects_without_modifiers";
/// Version 1 of the record marker already covered all other modifiers.
const ABSORPTION_ONLY: i8 = 2;

pub(crate) fn mark_legacy_absorption(tag: &mut Tag) {
    mark_missing_modifiers(tag, true);
}

/// Marks the mobs with effects in `tag` and riding it, read from an entity record
/// of an earlier build. Armor stands and mannequins keep their effects in another store.
pub fn mark_effects_without_modifiers(tag: &mut Tag) {
    mark_missing_modifiers(tag, false);
}

fn mark_missing_modifiers(tag: &mut Tag, absorption_only: bool) {
    let other = matches!(
        text(tag.get("id")).as_deref(),
        Some("minecraft:armor_stand" | "minecraft:mannequin")
    );
    let Tag::Compound(map) = tag else {
        return;
    };
    if !other && let Some(Tag::List(effects)) = map.get(&"active_effects".into()) {
        if !absorption_only {
            map.insert(EFFECTS_WITHOUT_MODIFIERS.into(), Tag::Byte(1));
        } else if effects.iter().any(|effect| {
            matches!(
                text(effect.get("id")).as_deref(),
                Some("minecraft:absorption" | "absorption")
            )
        }) && !map.contains_key(&EFFECTS_WITHOUT_MODIFIERS.into())
        {
            // A previous record edit might already have marked all effects.
            map.insert(EFFECTS_WITHOUT_MODIFIERS.into(), Tag::Byte(ABSORPTION_ONLY));
        }
    }
    super::for_each_rider(tag, |rider| mark_missing_modifiers(rider, absorption_only));
}
/// Gives a marked mob the modifiers of its saved effects that have none.
pub(super) fn restore_effect_modifiers(m: &mut Mob, tag: &Tag) {
    use crate::mobs::finalize::{add_effect_modifiers, has_effect_modifier};
    let (Some(marker), Some(Tag::List(effects))) = (
        tag.get(EFFECTS_WITHOUT_MODIFIERS),
        tag.get("active_effects"),
    ) else {
        return;
    };
    // The last entry of an effect wins, as in the load of the effects.
    for e in effects.iter().rev() {
        let Some(def) = text(e.get("id")).and_then(|id| crate::brewing::effect(&id)) else {
            continue;
        };
        let effect = crate::brewing::namespaced(def.id);
        if matches!(marker, Tag::Byte(ABSORPTION_ONLY)) && effect != "minecraft:absorption" {
            continue;
        }
        if !has_effect_modifier(m, effect) {
            add_effect_modifiers(m, effect, super::saved_amplifier(e));
        }
    }
}

/// `LivingEntity.readAdditionalSaveData` applies the saved permanent attribute
/// modifiers (`AttributeInstance.apply`), then Zombie/Piglin `setBaby(IsBaby)`
/// removes a saved `minecraft:baby`. Expected values come from the vanilla
/// formula (`AttributeInstance.calculateValue`) worked by hand.
#[cfg(test)]
mod saved_attribute_modifier_tests {
    use crate::entity_nbt::*;
    use crate::mobs::{
        Species,
        finalize::{self, Attr, Op},
        sensor_scan_tests::kind,
    };
    fn types() -> HashMap<String, Arc<MobType>> {
        let mut zombie = (*kind()).clone();
        zombie.id = "minecraft:zombie".into();
        zombie.species = Species::Zombie;
        zombie.speed = 0.23;
        // The zombie's registered defaults.
        zombie.attributes = Arc::new(
            [
                ("minecraft:max_health".to_owned(), 20.0),
                ("minecraft:movement_speed".to_owned(), 0.23),
                ("minecraft:attack_damage".to_owned(), 3.0),
                ("minecraft:follow_range".to_owned(), 40.0),
                ("minecraft:knockback_resistance".to_owned(), 0.0),
                ("minecraft:spawn_reinforcements".to_owned(), 0.0),
                ("minecraft:jump_strength".to_owned(), 0.42),
                ("minecraft:burning_time".to_owned(), 1.0),
                ("minecraft:armor".to_owned(), 0.0),
            ]
            .into_iter()
            .collect(),
        );
        HashMap::from([("minecraft:zombie".to_owned(), Arc::new(zombie))])
    }
    fn load(attributes: &str, extra: &str) -> Mob {
        let snbt = format!(
            r#"{{id:"minecraft:zombie",Pos:[0.5d,64d,0.5d],{extra}attributes:{attributes}}}"#
        );
        let tag = horizon_core::nbt::parse_snbt(&snbt).unwrap().0;
        mob_from_nbt(&tag, &types(), 1, None).unwrap()
    }
    #[test]
    fn attribute_ids_without_a_namespace_are_minecraft_ones() {
        for namespace in ["", ":", "minecraft:"] {
            let attributes = format!(
                r#"[{{id:"{namespace}max_health",base:40d}},{{id:"{namespace}attack_damage",base:4d,
                modifiers:[{{id:"{namespace}foo",amount:8d,operation:"add_value"}}]}}]"#
            );
            let m = load(&attributes, "Health:40f,");
            assert_eq!(m.health, 40.0, "{namespace:?}");
            assert_eq!(finalize::value(&m, Attr::AttackDamage), 12.0);
            assert_eq!(
                finalize::modifier_amount(&m, Attr::AttackDamage, "minecraft:foo"),
                Some(8.0)
            );
            let stand = format!(
                r#"{{Pos:[0.5d,64d,0.5d],attributes:[{{id:"{namespace}scale",base:2d}}]}}"#
            );
            let stand = horizon_core::nbt::parse_snbt(&stand).unwrap().0;
            let stand = armor_stand_from_nbt(&stand, 1).unwrap();
            assert!(stand.live.has_instance("minecraft:scale"), "{namespace:?}");
        }
    }
    /// #13783: `LivingEntity.onEffectAdded` stores an effect's modifier, a loaded
    /// `active_effects` adds none, and the instance stays after the effect. The numbers
    /// are vanilla 26.4.1's answers to `/attribute` and `/data get entity`.
    #[test]
    fn a_given_effect_stores_its_modifier_and_a_loaded_one_does_not() {
        let speed = |m: &Mob| finalize::value(m, Attr::MovementSpeed);
        let saved = |m: &Mob| {
            let tag = mob_to_nbt(m, [1, 2, 3, 4], None, None, |_| None);
            let Some(Tag::List(list)) = tag.get("attributes") else {
                panic!("no attributes");
            };
            list.iter()
                .find(|t| text(t.get("id")).as_deref() == Some("minecraft:movement_speed"))
                .and_then(|t| t.get("modifiers"))
                .cloned()
        };
        let loaded = load(
            "[]",
            r#"active_effects:[{id:"minecraft:speed",amplifier:1b,duration:-1}],"#,
        );
        assert_eq!((speed(&loaded), loaded.movement_speed()), (0.23, 0.23));
        assert_eq!(saved(&loaded), None);

        let mut given = load("[]", "");
        given.add_effect("minecraft:speed", -1, 1);
        assert_eq!(
            finalize::modifier_amount(&given, Attr::MovementSpeed, "minecraft:effect.speed"),
            Some(0.4000000059604645)
        );
        assert_eq!(speed(&given), 0.23 * 1.4000000059604645);
        assert_eq!(given.movement_speed(), speed(&given));
        let modifiers = horizon_core::nbt::parse_snbt(
            r#"[{amount:0.4000000059604645d,id:"minecraft:effect.speed",operation:"add_multiplied_total"}]"#,
        )
        .unwrap()
        .0;
        assert_eq!(saved(&given), Some(modifiers));

        // The saved modifier and the saved effect count once after a load.
        let tag = mob_to_nbt(&given, [1, 2, 3, 4], None, None, |_| None);
        let mut back = mob_from_nbt(&tag, &types(), 1, None).unwrap();
        assert_eq!(back.movement_speed(), 0.23 * 1.4000000059604645);
        back.retain_effects(|_| false);
        assert_eq!((speed(&back), back.movement_speed()), (0.23, 0.23));
        // `AttributeMap.getInstance` made the instance: it stays, with its base alone.
        let tag = mob_to_nbt(&back, [1, 2, 3, 4], None, None, |_| None);
        let entry =
            horizon_core::nbt::parse_snbt(r#"[{id:"minecraft:movement_speed",base:0.23d}]"#);
        assert_eq!(tag.get("attributes"), Some(&entry.unwrap().0));
    }
    /// Earlier builds saved an effect without its modifier. The numbers are vanilla
    /// 26.4.1's for the same effects given by `/effect`.
    #[test]
    fn effects_an_earlier_build_saved_get_their_modifiers_once() {
        let tag = |attributes: &str| {
            let snbt = format!(
                r#"{{id:"minecraft:zombie",Pos:[0.5d,64d,0.5d],Health:35f,active_effects:[
                {{id:"minecraft:speed",amplifier:1b,duration:-1}},
                {{id:"minecraft:health_boost",amplifier:4b,duration:-1}}],attributes:{attributes}}}"#
            );
            horizon_core::nbt::parse_snbt(&snbt).unwrap().0
        };
        let read = |tag: &Tag| mob_from_nbt(tag, &types(), 1, None).unwrap();
        let mut old = tag("[]");
        mark_effects_without_modifiers(&mut old);
        let mut m = read(&old);
        assert_eq!(m.movement_speed(), 0.23 * 1.4000000059604645);
        assert_eq!(
            (finalize::value(&m, Attr::MaxHealth), m.health),
            (40.0, 35.0)
        );
        m.retain_effects(|_| false);
        assert_eq!((m.movement_speed(), m.attrs.max_health), (0.23, 20.0));

        // A modifier the save has stays as it is.
        let mut stored = tag(r#"[{id:"minecraft:movement_speed",base:0.23d,modifiers:[
            {id:"minecraft:effect.speed",amount:0.5d,operation:"add_multiplied_total"}]}]"#);
        mark_effects_without_modifiers(&mut stored);
        assert_eq!(read(&stored).movement_speed(), 0.23 * 1.5);
    }
    #[test]
    fn saved_modifiers_apply_by_operation_and_raise_the_loaded_health() {
        // attack_damage: 4 + 8 = 12; 12 + 12 * 0.5 = 18; 18 * (1 + 1) = 36.
        let m = load(
            r#"[{id:"minecraft:attack_damage",base:4d,modifiers:[
                {id:"t:total",amount:1d,operation:"add_multiplied_total"},
                {id:"t:base",amount:0.5d,operation:"add_multiplied_base"},
                {id:"t:flat",amount:8d,operation:"add_value"}]},
              {id:"minecraft:max_health",base:20d,modifiers:[
                {id:"minecraft:leader_zombie_bonus",amount:2d,operation:"add_value"}]}]"#,
            "",
        );
        assert_eq!(finalize::value(&m, Attr::AttackDamage), 36.0);
        assert_eq!(finalize::value(&m, Attr::MaxHealth), 22.0);
        // No saved Health: the max health, which now counts the modifier.
        assert_eq!(m.health, 22.0);
        assert!(finalize::has_modifier(
            &m,
            Attr::MaxHealth,
            "minecraft:leader_zombie_bonus"
        ));
        // And it is saved again.
        let saved = mob_to_nbt(&m, [1, 0, 0, 1], None, None, |_| None);
        let Some(Tag::List(list)) = saved.get("attributes") else {
            panic!("no attributes");
        };
        let health = list
            .iter()
            .find(|a| text(a.get("id")).as_deref() == Some("minecraft:max_health"))
            .unwrap();
        let Some(Tag::List(modifiers)) = health.get("modifiers") else {
            panic!("no modifiers");
        };
        assert_eq!(modifiers.len(), 1);
        assert_eq!(float(modifiers[0].get("amount")), Some(2.0));
    }
    #[test]
    fn a_saved_health_above_the_max_health_is_clamped_to_it() {
        let boost = r#"active_effects:[{id:"minecraft:health_boost",amplifier:4b,duration:1000}],"#;
        let leader = r#"[{id:"minecraft:max_health",base:20d,modifiers:[
            {id:"minecraft:leader_zombie_bonus",amount:50d,operation:"add_value"}]}]"#;
        for (attributes, extra, health) in [
            ("[]", "Health:100f,".to_owned(), 20.0),
            ("[]", "Health:15.5f,".to_owned(), 15.5),
            // The saved base and the saved modifiers are the bound.
            (
                r#"[{id:"minecraft:max_health",base:100d}]"#,
                "Health:100f,".to_owned(),
                100.0,
            ),
            (leader, "Health:100f,".to_owned(), 70.0),
            // A saved Health Boost is not: vanilla reads Health before its
            // modifier is back.
            ("[]", format!("Health:40f,{boost}"), 20.0),
        ] {
            assert_eq!(load(attributes, &extra).health, health, "{extra}");
        }
    }
    #[test]
    fn a_modifier_replaces_its_id_and_an_unreadable_one_is_skipped() {
        let m = load(
            r#"[{id:"minecraft:movement_speed",base:0.23d,modifiers:[
                {id:"slow",amount:-0.2d,operation:"add_multiplied_total"},
                {id:"minecraft:slow",amount:-0.5d,operation:"add_multiplied_total"},
                {id:"t:bad_op",amount:9d,operation:"multiply"},
                {id:"t:no_amount",operation:"add_value"}]},
              {id:"minecraft:unknown_attribute",base:1d,modifiers:[
                {id:"t:x",amount:1d,operation:"add_value"}]}]"#,
            "",
        );
        // The unnamespaced id is `minecraft:slow`: the later entry wins.
        assert_eq!(
            finalize::modifier_amount(&m, Attr::MovementSpeed, "minecraft:slow"),
            Some(-0.5)
        );
        assert!(!finalize::has_modifier(&m, Attr::MovementSpeed, "t:bad_op"));
        assert!(!finalize::has_modifier(
            &m,
            Attr::MovementSpeed,
            "t:no_amount"
        ));
        // 0.23 * (1 - 0.5).
        assert_eq!(finalize::value(&m, Attr::MovementSpeed), 0.115);
        assert_eq!(m.attrs.speed, 0.115);
    }
    #[test]
    fn the_save_does_not_echo_a_modifier_the_load_removed() {
        let saved = r#"[{id:"minecraft:movement_speed",base:0.23d,modifiers:[
            {id:"minecraft:baby",amount:0.125d,operation:"add_value"}]},
          {id:"minecraft:armor",base:0d,modifiers:[
            {id:"t:armor",amount:2d,operation:"add_value"}]}]"#;
        let snbt = format!(
            r#"{{id:"minecraft:zombie",Pos:[0.5d,64d,0.5d],IsBaby:0b,attributes:{saved}}}"#
        );
        let raw = horizon_core::nbt::parse_snbt(&snbt).unwrap().0;
        let m = mob_from_nbt(&raw, &types(), 1, None).unwrap();
        let out = mob_to_nbt(&m, [1, 0, 0, 1], Some(&raw), None, |_| None);
        let Some(Tag::List(list)) = out.get("attributes") else {
            panic!("no attributes");
        };
        let entry = |id: &str| {
            list.iter()
                .find(|a| text(a.get("id")).as_deref() == Some(id))
                .unwrap()
        };
        // The speed entry stays with its base and no modifiers, as vanilla
        // packs it; the armor entry is written from the store the load read
        // it into, modifiers kept.
        let speed = entry("minecraft:movement_speed");
        assert_eq!(float(speed.get("base")), Some(0.23));
        assert!(speed.get("modifiers").is_none());
        assert!(entry("minecraft:armor").get("modifiers").is_some());
    }
    #[test]
    fn a_saved_baby_modifier_is_removed_by_set_baby_for_either_age() {
        let saved = r#"[{id:"minecraft:movement_speed",base:0.23d,modifiers:[
            {id:"minecraft:baby",amount:0.5d,operation:"add_multiplied_base"},
            {id:"t:keep",amount:0.1d,operation:"add_value"}]}]"#;
        for (extra, baby) in [("", false), ("IsBaby:0b,", false), ("IsBaby:1b,", true)] {
            let m = load(saved, extra);
            assert!(
                !finalize::has_modifier(&m, Attr::MovementSpeed, "minecraft:baby"),
                "{extra}"
            );
            assert!(finalize::has_modifier(&m, Attr::MovementSpeed, "t:keep"));
            assert_eq!(m.is_baby(), baby, "{extra}");
            // A baby holds the transient modifier instead, an adult none.
            assert_eq!(
                finalize::transient(&m, Attr::MovementSpeed),
                baby.then_some((0.5, Op::AddMultipliedBase)),
                "{extra}"
            );
            // The permanent modifier is not saved again either.
            let out = mob_to_nbt(&m, [1, 0, 0, 1], None, None, |_| None);
            let text = format!("{out:?}");
            assert!(!text.contains("minecraft:baby"), "{extra}: {text}");
        }
    }

    /// `readAdditionalSaveData` stores `AbsorptionAmount` through
    /// `internalSetAbsorptionAmount`, which does not clamp (only
    /// `setAbsorptionAmount` does), and `addAdditionalSaveData` writes it back
    /// as it is: a negative amount, or one above `max_absorption` (0 without
    /// the Absorption effect), survives a load and a save.
    /// `AttributeMap.apply` takes every modelled attribute's saved base and
    /// permanent modifiers (`LivingEntity.readAdditionalSaveData`): the
    /// follow range, knockback resistance, spawn reinforcements, jump
    /// strength and burning time bases land in the store (and the fields
    /// gameplay reads), and armor's base with its permanent modifier answers
    /// a hit's armor without any live map. All of it saves again.
    #[test]
    fn saved_bases_and_armor_modifiers_load_for_every_modelled_attribute() {
        let m = load(
            r#"[{id:"minecraft:follow_range",base:99d},
              {id:"minecraft:knockback_resistance",base:0.5d},
              {id:"minecraft:spawn_reinforcements",base:0.75d},
              {id:"minecraft:jump_strength",base:0.9d},
              {id:"minecraft:burning_time",base:3d},
              {id:"minecraft:armor",base:5d,modifiers:[
                {id:"t:plate",amount:2d,operation:"add_value"}]}]"#,
            "",
        );
        assert_eq!(finalize::value(&m, Attr::FollowRange), 99.0);
        assert_eq!(m.attrs.follow_range, 99.0);
        assert_eq!(finalize::value(&m, Attr::KnockbackResistance), 0.5);
        assert_eq!(m.attrs.knockback_resistance, 0.5);
        assert_eq!(finalize::value(&m, Attr::SpawnReinforcements), 0.75);
        assert_eq!(m.attrs.spawn_reinforcements, 0.75);
        assert_eq!(finalize::value(&m, Attr::JumpStrength), 0.9);
        assert_eq!(m.attrs.jump_strength, 0.9);
        assert_eq!(finalize::value(&m, Attr::BurningTime), 3.0);
        // Base 5 with the permanent +2: the armor a hit meets.
        assert_eq!(crate::mobs::armor::values(&m), (7.0, 0.0));
        assert!(m.extra.live.built().is_none());
        let saved = mob_to_nbt(&m, [1, 0, 0, 1], None, None, |_| None);
        let Some(Tag::List(list)) = saved.get("attributes") else {
            panic!("no attributes");
        };
        let entry = |id: &str| {
            list.iter()
                .find(|a| text(a.get("id")).as_deref() == Some(id))
                .unwrap_or_else(|| panic!("no {id} entry in {list:?}"))
        };
        for (id, base) in [
            ("minecraft:follow_range", 99.0),
            ("minecraft:knockback_resistance", 0.5),
            ("minecraft:spawn_reinforcements", 0.75),
            ("minecraft:jump_strength", 0.9),
            ("minecraft:burning_time", 3.0),
            ("minecraft:armor", 5.0),
        ] {
            assert_eq!(float(entry(id).get("base")), Some(base), "{id}");
        }
        let Some(Tag::List(modifiers)) = entry("minecraft:armor").get("modifiers") else {
            panic!("no armor modifiers");
        };
        assert_eq!(modifiers.len(), 1);
        assert_eq!(text(modifiers[0].get("id")).as_deref(), Some("t:plate"));
        assert_eq!(float(modifiers[0].get("amount")), Some(2.0));
    }

    /// A saved list with two entries for one attribute leaves the last
    /// one's base: a default-valued last entry clears the base an earlier
    /// non-default entry stored (and stores none itself), so the save
    /// writes no entry for it.
    #[test]
    fn a_default_valued_last_entry_clears_an_earlier_stored_base() {
        let m = load(
            r#"[{id:"minecraft:follow_range",base:99d},
              {id:"minecraft:follow_range",base:40d},
              {id:"minecraft:knockback_resistance",base:0.5d},
              {id:"minecraft:knockback_resistance",base:0d},
              {id:"minecraft:jump_strength",base:0.9d},
              {id:"minecraft:jump_strength",base:0.42d},
              {id:"minecraft:spawn_reinforcements",base:0.75d},
              {id:"minecraft:spawn_reinforcements",base:0d},
              {id:"minecraft:burning_time",base:3d},
              {id:"minecraft:burning_time",base:1d},
              {id:"minecraft:armor",base:5d},
              {id:"minecraft:armor",base:0d}]"#,
            "",
        );
        assert_eq!(finalize::value(&m, Attr::FollowRange), 40.0);
        assert_eq!(m.attrs.follow_range, 40.0);
        assert_eq!(finalize::value(&m, Attr::KnockbackResistance), 0.0);
        assert_eq!(m.attrs.knockback_resistance, 0.0);
        assert_eq!(finalize::value(&m, Attr::JumpStrength), 0.42);
        assert_eq!(m.attrs.jump_strength, 0.42);
        assert_eq!(finalize::value(&m, Attr::SpawnReinforcements), 0.0);
        assert_eq!(m.attrs.spawn_reinforcements, 0.0);
        assert_eq!(finalize::value(&m, Attr::BurningTime), 1.0);
        assert_eq!(crate::mobs::armor::values(&m), (0.0, 0.0));
        let saved = mob_to_nbt(&m, [1, 0, 0, 1], None, None, |_| None);
        let text = format!("{saved:?}");
        for id in [
            "minecraft:follow_range",
            "minecraft:knockback_resistance",
            "minecraft:jump_strength",
            "minecraft:spawn_reinforcements",
            "minecraft:burning_time",
            "minecraft:armor",
        ] {
            assert!(!text.contains(id), "{id} in {text}");
        }
    }

    /// With the production raw tag, duplicate saved entries for one
    /// attribute save as the single stored entry: the stale first entry
    /// (99) must not survive to overwrite the stored base (50) on the next
    /// load, which takes the last entry.
    #[test]
    fn duplicate_saved_entries_save_as_the_one_stored_entry() {
        let snbt = r#"{id:"minecraft:zombie",Pos:[0.5d,64d,0.5d],attributes:[
            {id:"minecraft:follow_range",base:99d},
            {id:"minecraft:follow_range",base:50d}]}"#;
        let raw = horizon_core::nbt::parse_snbt(snbt).unwrap().0;
        let m = mob_from_nbt(&raw, &types(), 1, None).unwrap();
        assert_eq!(finalize::value(&m, Attr::FollowRange), 50.0);
        let out = mob_to_nbt(&m, [1, 0, 0, 1], Some(&raw), None, |_| None);
        let Some(Tag::List(list)) = out.get("attributes") else {
            panic!("no attributes");
        };
        let entries: Vec<_> = list
            .iter()
            .filter(|a| text(a.get("id")).as_deref() == Some("minecraft:follow_range"))
            .collect();
        assert_eq!(entries.len(), 1, "{list:?}");
        assert_eq!(float(entries[0].get("base")), Some(50.0));
    }

    #[test]
    fn absorption_amount_loads_and_saves_unclamped() {
        for (saved, expected) in [
            ("", 0.0_f32),
            ("AbsorptionAmount:-1.0f,", -1.0),
            ("AbsorptionAmount:0.0f,", 0.0),
            ("AbsorptionAmount:3.5f,", 3.5),
            ("AbsorptionAmount:1.0E30f,", 1.0e30),
        ] {
            let m = load("[]", saved);
            assert_eq!(m.absorption, expected, "{saved}");
            let out = mob_to_nbt(&m, [1, 0, 0, 1], None, None, |_| None);
            assert_eq!(
                out.get("AbsorptionAmount"),
                Some(&Tag::Float(expected.to_bits())),
                "{saved}"
            );
        }
    }
}
