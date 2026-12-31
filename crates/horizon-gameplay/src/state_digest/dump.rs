//! Shared JSONL state dump (`HORIZON_STATE_DUMP`, `docs/shared-state-dump.md`).
use horizon_core::{geometry::Vec3, nbt::Tag, random::LegacyRandom};
use std::{
    io::Write,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

pub fn dump_sink() -> Option<&'static Mutex<std::io::BufWriter<std::fs::File>>> {
    static SINK: OnceLock<Option<Mutex<std::io::BufWriter<std::fs::File>>>> = OnceLock::new();
    SINK.get_or_init(|| {
        let path = std::env::var_os("HORIZON_STATE_DUMP")?;
        match std::fs::File::create(&path) {
            Ok(file) => Some(Mutex::new(std::io::BufWriter::new(file))),
            Err(err) => {
                eprintln!(
                    "HORIZON_STATE_DUMP: cannot open {}: {err}",
                    std::path::Path::new(&path).display()
                );
                None
            }
        }
    })
    .as_ref()
}

/// Set once a dump write or flush has failed, so the loss is reported once, not per tick.
static DUMP_FAILED: AtomicBool = AtomicBool::new(false);

pub fn num(value: f64) -> serde_json::Value {
    serde_json::Number::from_f64(value).map_or(serde_json::Value::Null, serde_json::Value::Number)
}

/// A legacy random's state, as vanilla's LegacyRandomSource exposes it: the scrambled seed and the pending gaussian's bits.
pub fn random_json(random: &LegacyRandom) -> serde_json::Value {
    serde_json::json!({
        "cached_gaussian_bits": random.cached_gaussian().map(f64::to_bits),
        "state": random.state(),
    })
}

/// A saved UUID's four ints (`UUIDUtil.uuidFromIntArray`) as a UUID string.
pub fn uuid_string(words: [i32; 4]) -> String {
    let uuid = words
        .iter()
        .fold(0u128, |uuid, w| (uuid << 32) | u128::from(*w as u32));
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        (uuid >> 96) as u32,
        (uuid >> 80) as u16,
        (uuid >> 64) as u16,
        (uuid >> 48) as u16,
        uuid & 0xffff_ffff_ffff
    )
}

/// Input fields for one entity row in the shared state dump.
pub struct EntityDumpRow<'a> {
    pub id: u32,
    pub native_type: &'a str,
    pub position: Vec3,
    pub velocity: Vec3,
    pub rotation: [f32; 2],
    pub is_living: bool,
    pub health_bits: Option<u64>,
    pub own_random: Option<&'a LegacyRandom>,
    pub uuid: Option<[i32; 4]>,
}

/// Build one entity row for the shared state dump.
pub fn build_entity_dump_row(row: &EntityDumpRow<'_>) -> serde_json::Value {
    let health = if row.is_living {
        row.health_bits
            .map(|bits| num(f64::from(f32::from_bits(bits as u32))))
    } else {
        None
    };
    let (p, v) = (row.position, row.velocity);
    serde_json::json!({
        "health": health.unwrap_or(serde_json::Value::Null),
        "id": row.id,
        "motion": [num(v.x), num(v.y), num(v.z)],
        "pos": [num(p.x), num(p.y), num(p.z)],
        "random": row.own_random.map_or(serde_json::Value::Null, random_json),
        "rotation": [num(f64::from(row.rotation[0])), num(f64::from(row.rotation[1]))],
        "type": row.native_type,
        "uuid": row.uuid.map(uuid_string),
    })
}

/// A block entity's saved payload without the `id`/`x`/`y`/`z` bookkeeping (vanilla's `saveWithoutMetadata`):
/// the type, and the payload as shared-dump JSON. `keepPacked` is Horizon's chunk-save bookkeeping, not state.
pub fn be_bookkeeping(tag: &horizon_core::nbt::Tag) -> (String, serde_json::Value) {
    let id = match tag.get("id") {
        Some(Tag::String(id)) => id.to_string_lossy(),
        _ => String::new(),
    };
    let data = match tag {
        Tag::Compound(map) => {
            let kept: horizon_core::nbt::Compound = map
                .iter()
                .filter(|(key, _)| {
                    !matches!(
                        key.to_string_lossy().as_str(),
                        "id" | "x" | "y" | "z" | "keepPacked"
                    )
                })
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            tag_json(&Tag::Compound(kept))
        }
        other => tag_json(other),
    };
    (id, data)
}

/// A saved tag as shared-dump JSON (docs/shared-state-dump.md): the numeric type survives as a `$`-key.
pub fn tag_json(tag: &horizon_core::nbt::Tag) -> serde_json::Value {
    match tag {
        Tag::End => serde_json::json!({"$end": null}),
        Tag::Byte(value) => serde_json::json!({"$b": value}),
        Tag::Short(value) => serde_json::json!({"$s": value}),
        Tag::Int(value) => serde_json::json!({"$i": value}),
        Tag::Long(value) => serde_json::json!({"$l": value}),
        Tag::Float(bits) => serde_json::json!({"$f": num(f64::from(f32::from_bits(*bits)))}),
        Tag::Double(bits) => serde_json::json!({"$d": num(f64::from_bits(*bits))}),
        Tag::String(value) => serde_json::json!({"$str": value.to_string_lossy()}),
        Tag::List(values) => {
            serde_json::json!({"$list": values.iter().map(tag_json).collect::<Vec<_>>()})
        }
        Tag::Compound(map) => serde_json::json!({
            "$c": map.iter().map(|(key, value)| (key.to_string_lossy(), tag_json(value))).collect::<serde_json::Map<String, serde_json::Value>>()
        }),
        // The bytes are signed on the wire (vanilla's byte[]); the tag holds their bits.
        Tag::ByteArray(values) => {
            serde_json::json!({"$ba": values.iter().map(|v| *v as i8).collect::<Vec<_>>()})
        }
        Tag::IntArray(values) => serde_json::json!({"$ia": values}),
        Tag::LongArray(values) => serde_json::json!({"$la": values}),
    }
}

/// Queued ticks as dump JSON, sorted by `(trigger_tick, type, pos, priority, sub_tick_order)`: the order the
/// vanilla agent writes, so the lists compare element by element.
pub fn dump_ticks(
    rows: &[(i64, u32, [i32; 3], i8, i64)],
    name: impl Fn(u32) -> String,
) -> Vec<serde_json::Value> {
    let mut named: Vec<(i64, String, [i32; 3], i8, i64)> = rows
        .iter()
        .map(|&(trigger, kind, pos, priority, sub)| (trigger, name(kind), pos, priority, sub))
        .collect();
    named.sort();
    named
        .iter()
        .map(|(trigger, kind, pos, priority, sub)| {
            serde_json::json!({
                "pos": pos,
                "priority": priority,
                "sub_tick_order": sub,
                "trigger_tick": trigger,
                "type": kind,
            })
        })
        .collect()
}

pub fn build_block_entity_dump_row(pos: (i32, i32, i32), tag: &Tag) -> serde_json::Value {
    let (id, data) = be_bookkeeping(tag);
    serde_json::json!({"data": data, "pos": [pos.0, pos.1, pos.2], "type": id})
}

pub struct DumpLineInput<'a> {
    pub block_entities: Vec<serde_json::Value>,
    pub next_entity: u32,
    pub dim_id: &'a str,
    pub entities: Vec<serde_json::Value>,
    pub level_random: &'a LegacyRandom,
    pub rand_value: i32,
    pub block_ticks: Vec<serde_json::Value>,
    pub fluid_ticks: Vec<serde_json::Value>,
    pub game_time: i64,
    pub running: Option<bool>,
    pub dispatch_events: Option<Vec<serde_json::Value>>,
}

pub fn write_dump_line(input: DumpLineInput<'_>) {
    let mut line = serde_json::json!({
        "block_entities": input.block_entities,
        // `next_entity` holds the last assigned id (allocation increments then assigns);
        // the dump's counter is the next value, as vanilla's `ENTITY_COUNTER + 1` is.
        "counters": {"next_entity": input.next_entity.wrapping_add(1)},
        "dimension": input.dim_id,
        "entities": input.entities,
        "level_random": random_json(input.level_random),
        "rand_value": input.rand_value,
        "scheduled_ticks": {"block": input.block_ticks, "fluid": input.fluid_ticks},
        "tick": input.game_time,
        "version": 1,
    });
    if let Some(events) = input.dispatch_events {
        // A frozen repeat must not erase the running pass at the same game time.
        line["dispatch"] = if input.running == Some(true) || !events.is_empty() {
            serde_json::Value::Array(events)
        } else {
            serde_json::Value::Null
        };
    }
    if let Some(sink) = dump_sink() {
        let mut sink = sink.lock().unwrap();
        let result = sink
            .write_all(format!("{line}\n").as_bytes())
            .and_then(|()| sink.flush());
        if let Err(err) = result
            && !DUMP_FAILED.swap(true, Ordering::Relaxed)
        {
            eprintln!("HORIZON_STATE_DUMP: writing the dump failed: {err}");
        }
    }
}
