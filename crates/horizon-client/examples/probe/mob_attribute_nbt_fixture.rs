//! Loads, equips and saves entities in the format of `VanillaMobAttributeNbtOracle`
//! (tools/test_mob_attribute_nbt_parity.py): the attribute values and bases asked
//! for, and the saved `attributes` list as exact double bits. A bee case instead
//! settles a legacy `AngerTime` at the case's game time and prints the saved bee
//! and anger numbers. An effect case gives, reloads and removes status effects
//! after the equipment pass.
//!
//! usage: mob_attribute_nbt_fixture RESOURCES CASES OUTPUT
use horizon_client::{
    entity_nbt,
    items::{ItemStack, Items},
    living_attributes::LivingAttributes,
    mobs::MobTypes,
};
use horizon_items::equipment::{Equipment, SLOT_NAMES};
use serde_json::Value;
use std::{fmt::Write as _, fs, path::Path, sync::Arc};
use {
    horizon_core::nbt::Tag,
    horizon_world::{attribute_map::ValueKind, attributes::entity::Catalog, loot::PackOverlay},
};

fn slot(name: &str) -> usize {
    SLOT_NAMES.iter().position(|n| *n == name).unwrap()
}

fn text(tag: Option<&Tag>) -> String {
    match tag {
        Some(Tag::String(s)) => s.to_string_lossy(),
        _ => "?".into(),
    }
}

fn bits(tag: Option<&Tag>) -> String {
    match tag {
        Some(Tag::Double(b)) => format!("{b:x}"),
        _ => "?".into(),
    }
}

/// `saved id base ... mod id amount operation ...` per attribute, sorted by id.
fn saved(tag: &Tag) -> String {
    let Some(Tag::List(list)) = tag.get("attributes") else {
        return String::new();
    };
    let mut rows: Vec<(String, String)> = list
        .iter()
        .map(|a| {
            let mut row = format!("base {}", bits(a.get("base")));
            if let Some(Tag::List(mods)) = a.get("modifiers") {
                for m in mods {
                    let _ = write!(
                        row,
                        " mod {} {} {}",
                        text(m.get("id")),
                        bits(m.get("amount")),
                        text(m.get("operation"))
                    );
                }
            }
            (text(a.get("id")), row)
        })
        .collect();
    rows.sort();
    rows.iter().fold(String::new(), |out, (id, row)| {
        format!("{out}\tsaved {id} {row}")
    })
}

fn num(tag: Option<&Tag>) -> i64 {
    match tag {
        Some(Tag::Byte(v)) => i64::from(*v),
        Some(Tag::Short(v)) => i64::from(*v),
        Some(Tag::Int(v)) => i64::from(*v),
        Some(Tag::Long(v)) => *v,
        Some(Tag::Float(b)) => f32::from_bits(*b) as i64,
        Some(Tag::Double(b)) => f64::from_bits(*b) as i64,
        _ => 0,
    }
}

/// The saved bee and anger numbers, as `bee <key> <value>` fields.
fn bee_saved(tag: &Tag) -> String {
    format!(
        "\tbee HasNectar {}\tbee HasStung {}\tbee TicksSincePollination {}\tbee CannotEnterHiveTicks {}\tbee CropsGrownSincePollination {}\tbee anger_end_time {}",
        num(tag.get("HasNectar")),
        num(tag.get("HasStung")),
        num(tag.get("TicksSincePollination")),
        num(tag.get("CannotEnterHiveTicks")),
        num(tag.get("CropsGrownSincePollination")),
        num(tag.get("anger_end_time")),
    )
}

fn stack(item: &Value, items: &Items) -> Option<ItemStack> {
    match item {
        Value::String(s) if !s.is_empty() => Some(ItemStack::new(s, 1)),
        Value::Object(o) => {
            let id = o.get("item")?.as_str()?;
            let mut stack = ItemStack::new(id, 1);
            match o.get("damage") {
                Some(Value::String(s)) if s == "max" => {
                    stack.damage = items.get(id).map_or(0, |i| i.max_damage);
                }
                Some(Value::Number(n)) => stack.damage = u32::try_from(n.as_u64()?).ok()?,
                Some(_) => return None,
                None => {}
            }
            Some(stack)
        }
        _ => None,
    }
}

pub fn main() -> horizon_client::Result<()> {
    let args: Vec<String> = crate::args().collect();
    let usage = "usage: mob_attribute_nbt_fixture RESOURCES CASES OUTPUT";
    let root = Path::new(args.get(1).ok_or(usage)?);
    let cases = fs::read_to_string(args.get(2).ok_or(usage)?)?;
    let defaults = horizon_world::item_defaults::read(root)?;
    let items = Items::catalog(root, &PackOverlay::NONE, &defaults)?;
    let types = MobTypes::load(root)?;
    let mobs: std::collections::HashMap<_, _> = types
        .types
        .iter()
        .map(|(k, v)| (k.clone(), Arc::new(v.clone())))
        .collect();
    let catalog = Arc::new(Catalog::from_json(&serde_json::from_slice(&fs::read(
        root.join("attributes.json"),
    )?)?)?);
    let mut out = String::new();
    for line in cases.lines().filter(|l| !l.trim().is_empty()) {
        let case: Value = serde_json::from_str(line)?;
        let name = case["name"].as_str().unwrap_or_default();
        let entity = case["entity"].as_str().unwrap_or_default();
        let (tag, _) = horizon_core::nbt::parse_snbt(case["snbt"].as_str().unwrap_or_default())?;
        let passes = [&case["equip"], &case["then"]];
        let mut row = name.to_owned();
        // Equips the slots a pass names, then runs the equipment pass on `live`.
        let run = |live: &mut LivingAttributes,
                   equipment: &mut Equipment,
                   seed: &dyn Fn() -> Vec<Tag>| {
            for pass in passes {
                for (slot_name, item) in pass.as_object().into_iter().flatten() {
                    equipment.set(slot(slot_name), stack(item, &items));
                }
                // The cases' stacks carry no enchantments.
                live.collect_equipment_changes(
                    &catalog,
                    entity,
                    equipment,
                    &items,
                    &horizon_items::enchant::Enchantments::default(),
                    seed,
                )
                .unwrap();
            }
        };
        let (reads, saved_tag) = if entity == "minecraft:armor_stand" {
            let mut stand = entity_nbt::armor_stand_from_nbt(&tag, 1).ok_or("stand")?;
            let mut live = std::mem::take(&mut stand.live);
            run(&mut live, &mut stand.equipment, &Vec::new);
            stand.live = live;
            let reads: Vec<Option<(f64, f64)>> = case["read"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|n| read(&stand.live, &catalog, entity, n, Vec::new()))
                .collect();
            (reads, entity_nbt::armor_stand_to_nbt(&stand, [0; 4], None))
        } else {
            let mut mob = entity_nbt::mob_from_nbt(&tag, &mobs, 1, None).ok_or("mob")?;
            let mut live = std::mem::take(&mut mob.extra.live);
            let mut equipment = std::mem::take(&mut mob.extra.equipment);
            let seed = |mob: &horizon_client::mobs::Mob| -> Vec<Tag> {
                entity_nbt::attribute_entries(mob)
                    .into_iter()
                    .map(|(_, e)| e)
                    .collect()
            };
            if entity != "minecraft:bee" {
                run(&mut live, &mut equipment, &|| seed(&mob));
            }
            mob.extra.live = live;
            mob.extra.equipment = equipment;
            if entity == "minecraft:bee" {
                // A legacy `AngerTime` anchors at the level's game time
                // (`NeutralMob.setTimeToRemainAngry` in vanilla's load).
                let game_time = case["game_time"].as_i64().unwrap_or(0);
                horizon_client::mobs::bee::finish_load(&mut mob, game_time);
            }
            for step in case["effects"].as_array().into_iter().flatten() {
                let id = step["id"].as_str().unwrap_or_default();
                let number = |key: &str| step[key].as_i64().unwrap_or(0) as i32;
                match step["op"].as_str() {
                    Some("add") => {
                        let id = Box::leak(id.to_owned().into_boxed_str());
                        mob.add_effect(id, number("duration"), number("amplifier"));
                    }
                    Some("remove") => {
                        mob.retain_effects(|e| e.id != id);
                    }
                    _ => {
                        let kept = entity_nbt::mob_to_nbt(&mob, [0; 4], None, None, |_| None);
                        mob = entity_nbt::mob_from_nbt(&kept, &mobs, 1, None).ok_or("mob")?;
                    }
                }
            }
            if matches!(entity, "minecraft:slime" | "minecraft:magma_cube") {
                let _ = write!(row, "\tcube size {}", mob.extra.size);
            }
            let reads: Vec<Option<(f64, f64)>> = case["read"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|n| {
                    let (value, base) = read(&mob.extra.live, &catalog, entity, n, seed(&mob))?;
                    // The speed the mob walks at, which is computed apart from the attribute map.
                    let walks = case["walk"] == true && n == "minecraft:movement_speed";
                    Some((if walks { mob.movement_speed() } else { value }, base))
                })
                .collect();
            (
                reads,
                entity_nbt::mob_to_nbt(&mob, [0; 4], None, None, |_| None),
            )
        };
        for (n, r) in case["read"].as_array().into_iter().flatten().zip(reads) {
            let n = n.as_str().unwrap_or_default();
            match r {
                Some((v, b)) => {
                    let _ = write!(row, "\tread {n} {:x} {:x}", v.to_bits(), b.to_bits());
                }
                None => {
                    let _ = write!(row, "\tread {n} none");
                }
            }
        }
        if let Some(Tag::Int(size)) = saved_tag.get("Size") {
            let _ = write!(row, "\tsaved Size {size}");
        }
        if entity == "minecraft:bee" {
            row.push_str(&bee_saved(&saved_tag));
        } else {
            row.push_str(&saved(&saved_tag));
        }
        out.push_str(&row);
        out.push('\n');
    }
    fs::write(args.get(3).ok_or(usage)?, out)?;
    Ok(())
}

fn read(
    live: &LivingAttributes,
    catalog: &Arc<Catalog>,
    entity: &str,
    name: &Value,
    seed: Vec<Tag>,
) -> Option<(f64, f64)> {
    let name = name.as_str()?;
    let value = live.read(catalog, entity, name, ValueKind::Computed, || seed.clone())?;
    let base = live.read(catalog, entity, name, ValueKind::Base, || seed)?;
    Some((value, base))
}
