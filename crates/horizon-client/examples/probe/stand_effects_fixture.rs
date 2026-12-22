//! Armor-stand active effects through the client stand path
//! (`tools/test_active_effects_parity.py`): `ArmorStand::add_effect_with` /
//! `tick_effects` / `retain_effects` (entities.rs, the client
//! `EffectInstance::update` / `tick_down`) and the `active_effects` save/load
//! (`entity_nbt::armor_stand_to_nbt` / `armor_stand_from_nbt`), against the
//! vanilla oracle's real `ArmorStand` (`addEffect`, `tickEffects`,
//! `saveWithoutId` / load). Both sides print the same fixed scenario as
//! sorted live and saved tuples: id, duration, amplifier, ambient,
//! show_particles, show_icon, and the hidden chain as nested tuples.
//!
//! Usage: `stand_effects_fixture OUTPUT`
use horizon_client::{effects::EffectInstance, entities::ArmorStand, entity_nbt};
use horizon_core::{geometry::Vec3, nbt::Tag};
use std::{fs, io::Write, path::Path};

fn b(v: bool) -> i32 {
    i32::from(v)
}

/// One effect tuple: `duration,amplifier,ambient,particles,icon`, with the
/// hidden chain appended as `>tuple>tuple`.
fn chain(e: &EffectInstance) -> String {
    let mut s = format!(
        "{},{},{},{},{}",
        e.duration,
        e.amplifier,
        b(e.ambient),
        b(e.visible),
        b(e.show_icon)
    );
    if let Some(h) = &e.hidden {
        s.push('>');
        s.push_str(&chain(h));
    }
    s
}

fn live_lines(stand: &ArmorStand) -> Vec<String> {
    let mut rows: Vec<(String, String)> = stand
        .effects
        .iter()
        .map(|e| {
            let hidden = match stand.effect_chains.iter().find(|h| h.id == e.id) {
                Some(h) => chain(h),
                None => "-".to_string(),
            };
            (
                e.id.to_string(),
                format!(
                    "{} {} {} {} {} {} {}",
                    e.id,
                    e.duration,
                    e.amplifier,
                    b(stand.ambient_effects.contains(&e.id)),
                    b(!stand.hidden_effects.contains(&e.id)),
                    b(e.show_icon),
                    hidden
                ),
            )
        })
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.into_iter().map(|(_, line)| line).collect()
}

/// The saved tuple of one `active_effects` entry (or its `hidden_effect`,
/// which carries no id): `id dur amp amb part icon chain-or--`.
fn saved_chain(tag: &Tag) -> String {
    let duration = num(tag.get("duration")).unwrap_or(0);
    let amplifier = num(tag.get("amplifier")).unwrap_or(0) & 0xff;
    let ambient = flag(tag, "ambient", false);
    let particles = flag(tag, "show_particles", true);
    let icon = flag(tag, "show_icon", particles);
    let mut s = format!(
        "{duration},{amplifier},{},{},{}",
        b(ambient),
        b(particles),
        b(icon)
    );
    if let Some(h) = tag.get("hidden_effect") {
        s.push('>');
        s.push_str(&saved_chain(h));
    }
    s
}

fn saved_tuple(tag: &Tag) -> String {
    let id = match tag.get("id") {
        Some(Tag::String(s)) => s.to_string_lossy(),
        _ => String::new(),
    };
    let duration = num(tag.get("duration")).unwrap_or(0);
    let amplifier = num(tag.get("amplifier")).unwrap_or(0) & 0xff;
    let ambient = flag(tag, "ambient", false);
    let particles = flag(tag, "show_particles", true);
    let icon = flag(tag, "show_icon", particles);
    let hidden = match tag.get("hidden_effect") {
        Some(h) => saved_chain(h),
        None => "-".to_string(),
    };
    format!(
        "{id} {duration} {amplifier} {} {} {} {hidden}",
        b(ambient),
        b(particles),
        b(icon)
    )
}

fn num(tag: Option<&Tag>) -> Option<i64> {
    match tag {
        Some(Tag::Byte(v)) => Some(i64::from(*v)),
        Some(Tag::Short(v)) => Some(i64::from(*v)),
        Some(Tag::Int(v)) => Some(i64::from(*v)),
        Some(Tag::Long(v)) => Some(*v),
        _ => None,
    }
}

fn flag(tag: &Tag, key: &str, default: bool) -> bool {
    // Details.CODEC defaults, as the stand load reads them.
    num(tag.get(key)).map_or(default, |v| v != 0)
}

fn saved_lines(stand: &ArmorStand) -> Vec<String> {
    let tag = entity_nbt::armor_stand_to_nbt(stand, [0; 4], None);
    let mut rows = Vec::new();
    if let Some(Tag::List(effects)) = tag.get("active_effects") {
        for e in effects {
            rows.push(saved_tuple(e));
        }
    }
    rows.sort();
    rows
}

fn snap(out: &mut String, stand: &ArmorStand, label: &str) {
    out.push_str(&format!("case {label}\n"));
    for line in live_lines(stand) {
        out.push_str(&format!("live {line}\n"));
    }
    out.push_str("saved\n");
    for line in saved_lines(stand) {
        out.push_str(&format!("saved {line}\n"));
    }
}

fn add(
    out: &mut String,
    stand: &mut ArmorStand,
    id: &'static str,
    ticks: i32,
    amp: i32,
    amb: bool,
    part: bool,
) {
    let changed = stand.add_effect_with(id, ticks, amp, amb, part);
    out.push_str(&format!("add {id} {changed}\n"));
}

fn ticks(stand: &mut ArmorStand, n: i32) {
    for _ in 0..n {
        stand.tick_effects(20.0);
    }
}

pub fn main() {
    let path = crate::args().nth(1).expect("OUTPUT");
    let mut out = String::new();
    let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);

    add(&mut out, &mut stand, "minecraft:speed", 200, 1, false, true);
    snap(&mut out, &stand, "strong");
    add(&mut out, &mut stand, "minecraft:speed", 600, 0, true, false);
    snap(&mut out, &stand, "weaker-hidden");
    ticks(&mut stand, 10);
    snap(&mut out, &stand, "ticked-10");
    add(&mut out, &mut stand, "minecraft:unluck", -1, 0, false, true);
    snap(&mut out, &stand, "infinite");
    ticks(&mut stand, 190);
    snap(&mut out, &stand, "promoted");

    let saved = entity_nbt::armor_stand_to_nbt(&stand, [0; 4], None);
    let mut loaded = entity_nbt::armor_stand_from_nbt(&saved, 2).expect("stand reloads");
    out.push_str("reload ok\n");
    snap(&mut out, &loaded, "reloaded");
    ticks(&mut loaded, 5);
    snap(&mut out, &loaded, "reloaded-ticked");
    let removed = loaded.retain_effects(|e| e.id != "minecraft:speed");
    out.push_str(&format!("remove minecraft:speed {removed}\n"));
    snap(&mut out, &loaded, "cleared-speed");
    let cleared = loaded.retain_effects(|_| false);
    out.push_str(&format!("clear {cleared}\n"));
    snap(&mut out, &loaded, "cleared-all");

    add(
        &mut out,
        &mut loaded,
        "minecraft:glowing",
        30,
        0,
        false,
        true,
    );
    ticks(&mut loaded, 30);
    snap(&mut out, &loaded, "expired");

    add(
        &mut out,
        &mut loaded,
        "minecraft:resistance",
        100,
        0,
        false,
        true,
    );
    add(
        &mut out,
        &mut loaded,
        "minecraft:resistance",
        50,
        2,
        false,
        true,
    );
    snap(&mut out, &loaded, "stronger-hidden");
    ticks(&mut loaded, 50);
    snap(&mut out, &loaded, "stronger-promoted");
    add(
        &mut out,
        &mut loaded,
        "minecraft:resistance",
        80,
        0,
        true,
        false,
    );
    snap(&mut out, &loaded, "weaker-again");
    ticks(&mut loaded, 50);
    snap(&mut out, &loaded, "weaker-promoted");
    let cleared = loaded.retain_effects(|_| false);
    out.push_str(&format!("clear {cleared}\n"));
    snap(&mut out, &loaded, "final-cleared");

    let mut file = fs::File::create(Path::new(&path)).unwrap();
    file.write_all(out.as_bytes()).unwrap();
}
