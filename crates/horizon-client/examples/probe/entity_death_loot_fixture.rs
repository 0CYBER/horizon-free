//! Entity death drops for differential tests against vanilla
//! (tools/test_entity_death_loot_parity.py): reads the cases of
//! `VanillaEntityDeathLootOracle` and prints what `mobs::drops::die` drops.
//!
//! usage: entity_death_loot_fixture RESOURCES INPUT OUTPUT
use horizon_client::{
    assets::Assets,
    blocks::BlockFacts,
    items::Items,
    mobs::{
        Mob, MobTypes, Species, cube, drops, enderman, gear, raider, render::DYE_NAMES,
        species::can_be_a_baby, sulfur_cube,
    },
    random_sequences::RandomSequences,
};
use horizon_core::{
    geometry::Vec3,
    nbt::Tag,
    random::{LegacyRandom, RandomSource},
};
use horizon_world::item_predicate::{ItemLookup, int_of};
use horizon_world::loot::{LootDamage, LootData, LootEntity, LootStack, PackOverlay};
use std::{collections::BTreeMap, fmt::Write as _, fs, path::Path, sync::Arc};

/// `id[;enchantment:level...]`, plus the component patches the death-loot
/// damage roll reads: `+minecraft:max_damage=10`, `+minecraft:damage=0` or
/// `+minecraft:unbreakable` set that component on the worn stack, and
/// `-minecraft:damage` (either of the three) removes it. The parsed patches
/// ride in `components` (a removal as the `!id` entry the game keeps) for
/// the equipment setup to put on the whole stack; `VanillaEntityDeathLootOracle`
/// parses the same tokens.
fn stack(spec: &str) -> LootStack {
    let mut parts = spec.split(';');
    let mut s = LootStack {
        item: parts.next().unwrap_or("minecraft:air").to_owned(),
        count: 1,
        damage: 0,
        enchantments: Vec::new(),
        potion: None,
        map: false,
        exploration: None,
        ominous_amplifier: None,
        stew_effects: Vec::new(),
        names: Vec::new(),
        components: Vec::new(),
    };
    for e in parts {
        if let Some(rest) = e.strip_prefix('+') {
            let (name, int) = match rest.split_once('=') {
                Some((name, value)) => (name, Some(value.parse().unwrap_or(0))),
                None => (rest, None),
            };
            let name = if name.contains(':') {
                name.to_owned()
            } else {
                format!("minecraft:{name}")
            };
            let tag = if name == "minecraft:unbreakable" {
                Tag::Compound(Default::default())
            } else {
                Tag::Int(int.unwrap_or(0))
            };
            s.components.push((name, Some(tag)));
            continue;
        }
        if let Some(rest) = e.strip_prefix('-') {
            let name = if rest.contains(':') {
                rest.to_owned()
            } else {
                format!("minecraft:{rest}")
            };
            s.components
                .push((format!("!{name}"), Some(Tag::Compound(Default::default()))));
            continue;
        }
        let (name, level) = e.rsplit_once(':').unwrap_or((e, "1"));
        let name = if name.contains(':') {
            name.to_owned()
        } else {
            format!("minecraft:{name}")
        };
        s.enchantments.push((name, level.parse().unwrap_or(1)));
    }
    s
}

/// A kept whole stack's drop line, in the oracle's `stack(...)` shape.
fn stack_line(s: &horizon_client::items::ItemStack) -> String {
    let mut out = format!("drop {} {}", s.item, s.count);
    if s.damage != 0 {
        let _ = write!(out, " damage={}", s.damage);
    }
    for (e, l) in s.enchantments() {
        let _ = write!(out, " ench={e}:{l}");
    }
    out
}

fn line(loot: &LootData, s: &LootStack) -> String {
    let mut out = format!("drop {} {}", s.item, s.count);
    if s.damage != 0 {
        let _ = write!(out, " damage={}", s.damage);
    }
    for (e, l) in &s.enchantments {
        let _ = write!(out, " ench={e}:{l}");
    }
    if let Some(p) = &s.potion {
        let _ = write!(out, " potion={p}");
    }
    // `ItemStack.get`, which also reads the item's default.
    let amplifier = loot.component(s, "minecraft:ominous_bottle_amplifier");
    if let Some(a) = amplifier.and_then(|tag| int_of(&tag)) {
        let _ = write!(out, " ominous={a}");
    }
    out
}

pub fn main() -> horizon_client::Result<()> {
    let args: Vec<String> = crate::args().collect();
    let root = Path::new(
        args.get(1)
            .ok_or("usage: entity_death_loot_fixture RESOURCES INPUT OUTPUT")?,
    );
    let input = fs::read_to_string(args.get(2).ok_or("missing INPUT")?)?;
    let types = MobTypes::load(root)?;
    let defaults = horizon_world::item_defaults::read(root)?;
    let loot = LootData::load(root, &PackOverlay::NONE, &defaults)?;
    // Block loot for an enderman's carried block (BlockState.getDrops).
    let assets = Assets::load(root)?;
    let registry = &assets.registry;
    let facts = BlockFacts::load(root, registry)?;
    let block_items = Items::load(root, registry, &facts, &PackOverlay::NONE, &defaults)?;
    // The stand-in level's random (RandomSource.create(0)), never reset.
    let mut level_random = LegacyRandom::new(0);
    let mut out = String::new();
    for raw in input.lines() {
        if raw.trim().is_empty() || raw.starts_with('#') {
            continue;
        }
        let mut c = BTreeMap::new();
        let mut name = "";
        for token in raw.split_whitespace() {
            match token.split_once('=') {
                Some((k, v)) => {
                    c.insert(k, v);
                }
                None => name = token,
            }
        }
        let get =
            |k: &str, d: &'static str| -> String { c.get(k).copied().unwrap_or(d).to_owned() };
        let _ = writeln!(out, "== {name}");
        let Some(kind) = types.types.get(c["type"]) else {
            let _ = writeln!(out, "error unsupported {}", c["type"]);
            continue;
        };
        let kind = Arc::new(kind.clone());
        let world_seed: i64 = get("seed", "0").parse()?;
        let kills: i64 = get("kills", "1").parse()?;
        let rand: i64 = get("rand", "0").parse()?;
        let mut sequences = RandomSequences::default();
        for k in 0..kills {
            let _ = writeln!(out, "kill {k}");
            let mut m = Mob::new(1, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            // EntityType.create(LOAD) gives no equipment.
            for slot in drops::SLOTS {
                drops::clear_slot(&mut m, slot);
            }
            if get("baby", "0") == "1" && can_be_a_baby(m.species()) {
                m.extra.age = -24000;
            }
            if get("fire", "0") == "1" {
                m.fire_ticks = 100;
            }
            // A cube made with EntityType.create(LOAD) was never sized.
            if matches!(m.species(), Species::Slime | Species::MagmaCube) {
                m.extra.size = 0;
            }
            if let Some(size) = c.get("size") {
                let size: i32 = size.parse()?;
                if m.species() == Species::SulfurCube {
                    sulfur_cube::set_size(&mut m, size, true);
                } else {
                    cube::set_size(&mut m, size);
                }
            }
            if let Some(color) = c.get("color") {
                m.extra.color = DYE_NAMES.iter().position(|d| d == color).unwrap_or(0) as u8;
            }
            m.extra.sheared = get("sheared", "0") == "1";
            if let Some(block) = c.get("carried") {
                m.extra.carried = Some(
                    registry
                        .default_state(block)
                        .ok_or_else(|| format!("unknown block {block}"))?,
                );
            }
            if get("leader", "0") == "1" {
                raider::state_mut(&mut m).patrol_leader = true;
            }
            if get("captain", "0") == "1" {
                // The oracle equips `Raid.getOminousBannerInstance`: the head
                // stack, not a plain banner id, is what `is_captain` reads.
                m.extra.set_slot_stack(
                    horizon_items::equipment::HEAD,
                    Some(raider::ominous_banner()),
                );
            }
            let mut chances = [drops::DEFAULT_DROP_CHANCE; 8];
            for (i, slot) in drops::SLOTS.iter().enumerate() {
                if let Some(spec) = c.get(slot) {
                    let s = stack(spec);
                    let item: Option<Arc<str>> = Some(Arc::from(s.item.as_str()));
                    let index = match *slot {
                        "mainhand" => {
                            m.extra.set_main_hand(item);
                            Some(gear::MAIN)
                        }
                        "offhand" => {
                            m.extra.set_slot_id(horizon_items::equipment::OFFHAND, item);
                            Some(gear::OFF)
                        }
                        "head" => {
                            m.extra.set_slot_id(horizon_items::equipment::HEAD, item);
                            Some(gear::HEAD)
                        }
                        "body" => {
                            m.extra.set_body(item);
                            None
                        }
                        "saddle" => {
                            m.set_saddle(Some(horizon_client::items::ItemStack::new(&s.item, 1)));
                            None
                        }
                        "chest" => {
                            m.extra.set_slot_id(horizon_items::equipment::CHEST, item);
                            Some(gear::CHEST)
                        }
                        "legs" => {
                            m.extra.set_slot_id(horizon_items::equipment::LEGS, item);
                            Some(gear::LEGS)
                        }
                        "feet" => {
                            m.extra.set_slot_id(horizon_items::equipment::FEET, item);
                            Some(gear::FEET)
                        }
                        _ => None,
                    };
                    // A component patch needs the whole stack kept in the
                    // slot (the id-only setters above keep a plain one): the
                    // death roll reads the worn stack's patch, as vanilla's
                    // `ItemStack.isDamageableItem` reads the worn stack.
                    if !s.components.is_empty() {
                        let mut whole = horizon_client::items::ItemStack::new(&s.item, 1);
                        for (id, value) in &s.components {
                            whole.data_mut().set_other(id, value.clone());
                        }
                        match *slot {
                            "mainhand" => m.extra.set_main_hand_stack(Some(whole)),
                            "offhand" => m
                                .extra
                                .set_slot_stack(horizon_items::equipment::OFFHAND, Some(whole)),
                            "head" => m
                                .extra
                                .set_slot_stack(horizon_items::equipment::HEAD, Some(whole)),
                            "body" => m.extra.set_body_stack(Some(whole)),
                            "saddle" => m.set_saddle(Some(whole)),
                            "chest" => m
                                .extra
                                .set_slot_stack(horizon_items::equipment::CHEST, Some(whole)),
                            "legs" => m
                                .extra
                                .set_slot_stack(horizon_items::equipment::LEGS, Some(whole)),
                            "feet" => m
                                .extra
                                .set_slot_stack(horizon_items::equipment::FEET, Some(whole)),
                            _ => {}
                        }
                    }
                    if let Some(index) = index
                        && !s.enchantments.is_empty()
                    {
                        let levels = s
                            .enchantments
                            .iter()
                            .map(|(e, l)| (Arc::from(e.as_str()), *l as u32))
                            .collect();
                        gear::set(&mut m, index, levels);
                    }
                }
                if let Some(chance) = c.get(format!("chance_{slot}").as_str()) {
                    chances[i] = chance.parse()?;
                }
            }
            m.extra.drop_chances = Some(Box::new(chances));
            m.random.set_seed(rand + k);
            // The killer, the last player to hurt the victim and the damage source.
            let killer_id = get("killer", "none");
            let weapon = c.get("weapon").map(|w| stack(w));
            let armed = |kind: &str| {
                let mut e = LootEntity::new(kind);
                if let Some(w) = &weapon {
                    e.equipment.push(("mainhand".into(), w.clone()));
                }
                e
            };
            let player = (killer_id == "player" || get("pkill", "0") == "1").then(|| {
                if killer_id == "player" {
                    armed("minecraft:player")
                } else {
                    LootEntity::new("minecraft:player")
                }
            });
            let killer = match killer_id.as_str() {
                "player" => player.clone(),
                "none" => None,
                id => {
                    let mut e = armed(id);
                    e.frog_variant = c.get("frog").map(|f| f.to_string());
                    e.powered = get("charged", "0") == "1";
                    Some(e)
                }
            };
            let pkill = get("pkill", if killer_id == "player" { "1" } else { "0" }) == "1";
            let projectile = |kind: &str| LootEntity {
                kind: kind.to_owned(),
                ..LootEntity::default()
            };
            let mode = get("source", "attack");
            let is_direct = !matches!(mode.as_str(), "distinct" | "arrow" | "fireball");
            let damage =
                |kind: &str, source: Option<LootEntity>, direct: Option<LootEntity>| LootDamage {
                    kind: kind.to_owned(),
                    source,
                    direct,
                    is_direct: Some(is_direct),
                };
            let source = match mode.as_str() {
                "distinct" => damage("minecraft:mob_attack", killer.clone(), killer.clone()),
                "attack" => match &killer {
                    None => damage("minecraft:generic", None, None),
                    Some(k) if k.kind == "minecraft:player" => {
                        damage("minecraft:player_attack", Some(k.clone()), Some(k.clone()))
                    }
                    Some(k) => damage("minecraft:mob_attack", Some(k.clone()), Some(k.clone())),
                },
                "arrow" => damage(
                    "minecraft:arrow",
                    killer.clone(),
                    Some(projectile("minecraft:arrow")),
                ),
                "fireball" => match &killer {
                    Some(k) => damage(
                        "minecraft:fireball",
                        Some(k.clone()),
                        Some(projectile("minecraft:fireball")),
                    ),
                    None => damage(
                        "minecraft:unattributed_fireball",
                        Some(projectile("minecraft:fireball")),
                        Some(projectile("minecraft:fireball")),
                    ),
                },
                "explosion" => match &killer {
                    Some(k) => damage(
                        "minecraft:player_explosion",
                        Some(k.clone()),
                        Some(k.clone()),
                    ),
                    None => damage("minecraft:explosion", None, None),
                },
                "lightning" => damage("minecraft:lightning_bolt", None, None),
                "fire" => damage("minecraft:on_fire", None, None),
                _ => damage("minecraft:generic", None, None),
            };
            let _ = writeln!(out, "direct {}", source.is_direct.unwrap());
            let death = drops::Death {
                loot: &loot,
                damage: Some(source),
                player: player.filter(|_| pkill),
                player_killed: pkill,
                luck: get("luck", "0").parse()?,
                vehicle: c.get("vehicle").map(|v| LootEntity::new(v)),
                mob_drops: true,
                world_seed,
                raid_at: false,
                custom_data: None,
                scores: Default::default(),
                nbt: None,
            };
            // Vanilla's entity tables all name a random sequence: no level random.
            let mut level = horizon_core::random::LevelRandom::for_level(LegacyRandom::new(0));
            let (items, _) = drops::die(&mut m, &death, &mut sequences, &mut level);
            for d in items {
                let _ = match d {
                    drops::Drop::Item(s) => writeln!(out, "{}", line(&loot, &s)),
                    drops::Drop::Stack(s) => writeln!(out, "{}", stack_line(&s)),
                    drops::Drop::CarriedBlock(state) => {
                        // The oracle uses NORMAL at day zero with no inhabited time.
                        let tool = enderman::carried_block_tool(
                            &block_items.enchantments,
                            &block_items,
                            &mut m.random,
                            0.0,
                        );
                        let stacks = block_items.block_drops(
                            registry,
                            state,
                            enderman::carried_block_roll(&tool),
                            &mut level_random,
                            Some((&mut sequences, world_seed)),
                        );
                        let stacks = block_items.split_stacks(stacks);
                        for s in stacks
                            .iter()
                            .filter(|s| enderman::carried_block_drop_kept(s))
                        {
                            let _ = write!(out, "drop {} {}", s.item, s.count);
                            if s.damage != 0 {
                                let _ = write!(out, " damage={}", s.damage);
                            }
                            let _ = writeln!(out);
                        }
                        Ok(())
                    }
                    drops::Drop::Aged(s, _) => writeln!(out, "{}", line(&loot, &s)),
                    drops::Drop::Experience(amount) => {
                        let mut left = amount.max(0) as u32;
                        while left > 0 {
                            let v = horizon_world::level::removal::orb_value(left);
                            left -= v;
                            let _ = writeln!(out, "orb {v}");
                        }
                        Ok(())
                    }
                };
            }
        }
    }
    fs::write(args.get(3).ok_or("missing OUTPUT")?, out)?;
    Ok(())
}
