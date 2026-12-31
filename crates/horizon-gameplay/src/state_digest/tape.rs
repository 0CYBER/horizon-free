//! RNG tape replay (`HORIZON_RNG_TAPE`, `docs/rng-tape.md`): parses a tape derived from a
//! vanilla state dump, checks each tick's draws against it, resyncs the taped sources to their
//! taped end states, and writes the report horizon was asked for.
use horizon_core::random::LegacyRandom;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// Most primitive LCG steps searched when naming a divergent draw index. Past this the stream
/// is reported unreachable (a reseed, or draws the tape does not cover) instead of a wrong index.
const TAPE_MAX_STEPS: u64 = 1_000_000;
/// Set once a report write has failed, so the loss is reported once, not per tick.
static TAPE_REPORT_FAILED: AtomicBool = AtomicBool::new(false);

/// One taped tick of one source: the generator at the previous tick's end (`from`, `None` on the
/// source's first appearance), at this tick's end (`to`), and the primitive draw steps between.
#[derive(Debug)]
pub struct TapeSegment {
    pub from: Option<(u64, Option<u64>)>,
    pub to: (u64, Option<u64>),
    pub steps: Option<u64>,
    pub cum_before: Option<u64>,
}

#[derive(Debug)]
pub struct TapeReplay {
    pub dimension: String,
    pub base: i64,
    pub segments: HashMap<(i64, String), TapeSegment>,
    pub sources: HashSet<String>,
    pub max_tick: i64,
    pub last_processed: i64,
    pub exhausted_recorded: bool,
    pub missing_uuid_recorded: bool,
    pub mismatches: Vec<String>,
    pub unavailable: Vec<String>,
    /// Sources already reported unavailable, so a source missing for many ticks is named once,
    /// at its first tick, not once per tick.
    pub unavailable_recorded: HashSet<String>,
}

pub fn tape_cell() -> &'static Mutex<Option<TapeReplay>> {
    static CELL: OnceLock<Mutex<Option<TapeReplay>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(None))
}

pub fn tape_active() -> bool {
    tape_cell().lock().unwrap().is_some()
}

/// Parse `digest-sync UNIQUIFIER ENTITY_ID LEVEL_SEED`.
pub fn parse_digest_sync_args(args: &[&str]) -> Result<(i64, u32, i64), String> {
    let [u, e, s] = args else {
        return Err("digest-sync UNIQUIFIER ENTITY_ID LEVEL_SEED".into());
    };
    let num = |v: &str| v.parse::<i64>().map_err(|err| format!("{v}: {err}"));
    let (u, e, s) = (num(u)?, num(e)?, num(s)?);
    let e = u32::try_from(e).map_err(|err| err.to_string())?;
    Ok((u, e, s))
}

/// Read and parse `HORIZON_RNG_TAPE`, ensuring no tape is already loaded.
pub fn load_tape_from_env() -> Result<TapeReplay, String> {
    if tape_cell().lock().unwrap().is_some() {
        return Err("an RNG tape is already loaded".into());
    }
    let path = std::env::var_os("HORIZON_RNG_TAPE")
        .ok_or_else(|| "HORIZON_RNG_TAPE is not set".to_string())?;
    let text = std::fs::read_to_string(&path).map_err(|err| {
        format!(
            "cannot read {}: {err}",
            std::path::Path::new(&path).display()
        )
    })?;
    parse_tape(&text)
}

/// Record tick-0 unserved sources, write the initial report, and install `tape`.
pub fn finish_tape_load(
    mut tape: TapeReplay,
    restored: &HashSet<String>,
    no_random: &HashSet<String>,
) {
    for (source, line) in tick0_unserved(&tape, restored, no_random) {
        tape.unavailable_recorded.insert(format!("absent:{source}"));
        tape.unavailable.push(line);
    }
    let mut cell = tape_cell().lock().unwrap();
    tape_write_report(&tape);
    *cell = Some(tape);
}

/// Check this tick's collected RNG words against the active tape, updating mismatches/report,
/// and return the `(source, target_state)` pairs to resync.
pub fn replay_tape_check_tick(
    dim_id: &str,
    game_time: i64,
    level_actual: (u64, Option<u64>),
    mut entity_words: Vec<(String, Option<(u64, Option<u64>)>)>,
    missing_uuid: bool,
) -> Option<Vec<(String, (u64, Option<u64>))>> {
    entity_words.sort();
    entity_words.dedup_by(|a, b| a.0 == b.0);

    let mut cell = tape_cell().lock().unwrap();
    let tape = cell.as_mut()?;
    if tape.dimension != dim_id {
        return None;
    }
    let rel_tick = game_time - tape.base;
    if rel_tick <= 0 || rel_tick <= tape.last_processed {
        return None;
    }
    tape.last_processed = rel_tick;
    let mut present: HashSet<String> = HashSet::new();
    let mut resync: Vec<(String, (u64, Option<u64>))> = Vec::new();
    if rel_tick > tape.max_tick {
        if !tape.exhausted_recorded {
            tape.exhausted_recorded = true;
            tape.unavailable.push(format!(
                "tick={rel_tick} source=- tape exhausted: the tape ends at tick {} but horizon kept ticking",
                tape.max_tick
            ));
        }
    } else {
        present.insert("level".to_string());
        tape_check_source(tape, rel_tick, "level", Some(level_actual), &mut resync);
        for (source, words) in &entity_words {
            present.insert(source.clone());
            tape_check_source(tape, rel_tick, source, *words, &mut resync);
        }
        if missing_uuid && !tape.missing_uuid_recorded {
            tape.missing_uuid_recorded = true;
            tape.unavailable.push(format!(
                "tick={rel_tick} source=- an entity with no UUID has no tape source to serve it"
            ));
        }
        // Taped sources with a segment this tick that horizon does not hold cannot be served.
        let mut seg_sources: Vec<String> = tape
            .segments
            .keys()
            .filter(|(tick, _)| *tick == rel_tick)
            .map(|(_, source)| source.clone())
            .collect();
        seg_sources.sort();
        for source in seg_sources {
            if !present.contains(&source)
                && tape.unavailable_recorded.insert(format!("absent:{source}"))
            {
                tape.unavailable.push(format!(
                    "tick={rel_tick} source={source} taped segment cannot be served: horizon holds no such source this tick"
                ));
            }
        }
        // Horizon sources the tape never records draw untaped.
        for source in &present {
            if !tape.sources.contains(source)
                && tape
                    .unavailable_recorded
                    .insert(format!("untaped:{source}"))
            {
                tape.unavailable.push(format!(
                    "tick={rel_tick} source={source} horizon source has no tape segment: its draws are untaped"
                ));
            }
        }
    }
    tape_write_report(tape);
    Some(resync)
}

fn tape_state_json(value: &serde_json::Value, what: &str) -> Result<(u64, Option<u64>), String> {
    let state = value
        .get("state")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| format!("tape {what} has no numeric state"))?;
    if state > (1u64 << 48) - 1 {
        return Err(format!(
            "tape {what} state {state} is above the 48-bit maximum {}",
            (1u64 << 48) - 1
        ));
    }
    let gaussian = match value.get("cached_gaussian_bits") {
        Some(serde_json::Value::Null) | None => None,
        Some(other) => Some(
            other
                .as_u64()
                .ok_or_else(|| format!("tape {what} has a non-numeric cached_gaussian_bits"))?,
        ),
    };
    Ok((state, gaussian))
}

/// Parse a tape (docs/rng-tape.md): one dimension only, segments keyed by (relative tick, source).
pub fn parse_tape(text: &str) -> Result<TapeReplay, String> {
    let mut dimension: Option<String> = None;
    let mut segments: HashMap<(i64, String), TapeSegment> = HashMap::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let where_ = || format!("tape line {}", index + 1);
        let row: serde_json::Value =
            serde_json::from_str(line).map_err(|err| format!("{}: {err}", where_()))?;
        if row.get("version").and_then(serde_json::Value::as_i64) != Some(1) {
            return Err(format!("{}: version is not 1", where_()));
        }
        let dim = row
            .get("dimension")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| format!("{}: no dimension", where_()))?
            .to_string();
        if let Some(known) = &dimension
            && known.as_str() != dim.as_str()
        {
            return Err(format!(
                "{}: dimension {dim} differs from the tape's {known} (one dimension per tape)",
                where_()
            ));
        }
        dimension = Some(dim);
        match row.get("type").and_then(serde_json::Value::as_str) {
            Some("header") => {}
            Some("segment") => {
                let tick = row
                    .get("tick")
                    .and_then(serde_json::Value::as_i64)
                    .ok_or_else(|| format!("{}: no tick", where_()))?;
                let source = row
                    .get("source")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| format!("{}: no source", where_()))?
                    .to_string();
                let from = match row.get("from") {
                    Some(serde_json::Value::Null) | None => None,
                    Some(other) => Some(tape_state_json(other, "segment from")?),
                };
                let to = tape_state_json(
                    row.get("to")
                        .ok_or_else(|| format!("{}: no to", where_()))?,
                    "segment to",
                )?;
                let steps = match row.get("steps") {
                    Some(serde_json::Value::Null) | None => None,
                    Some(other) => Some(
                        other
                            .as_u64()
                            .ok_or_else(|| format!("{}: steps is not a number", where_()))?,
                    ),
                };
                let segment = TapeSegment {
                    from,
                    to,
                    steps,
                    cum_before: None,
                };
                if segments.insert((tick, source), segment).is_some() {
                    return Err(format!("{}: duplicate segment", where_()));
                }
            }
            other => return Err(format!("{}: unknown type {other:?}", where_())),
        }
    }
    let dimension = dimension.ok_or_else(|| "tape has no header or segments".to_string())?;
    let mut sources: HashSet<String> = HashSet::new();
    let mut max_tick = i64::MIN;
    let mut by_source: HashMap<String, Vec<i64>> = HashMap::new();
    for (tick, source) in segments.keys() {
        sources.insert(source.clone());
        max_tick = max_tick.max(*tick);
        by_source.entry(source.clone()).or_default().push(*tick);
    }
    for (source, ticks) in &mut by_source {
        ticks.sort_unstable();
        // Draw indices count from the source's first taped state; a segment whose step count is
        // unknown (a reseed) makes later cumulative indices unknown until the source reappears.
        let mut cum: Option<u64> = None;
        for tick in ticks {
            let segment = segments.get_mut(&(*tick, source.clone())).unwrap();
            if segment.from.is_none() {
                segment.cum_before = Some(0);
                cum = Some(0);
            } else {
                segment.cum_before = cum;
                cum = match (cum, segment.steps) {
                    (Some(done), Some(steps)) => Some(done + steps),
                    _ => None,
                };
            }
        }
    }
    Ok(TapeReplay {
        dimension,
        base: 0,
        segments,
        sources,
        max_tick,
        last_processed: 0,
        exhausted_recorded: false,
        missing_uuid_recorded: false,
        mismatches: Vec::new(),
        unavailable: Vec::new(),
        unavailable_recorded: HashSet::new(),
    })
}

/// Primitive LCG steps from `from` to `to` (each `bits()` call is one step), searching at most
/// `cap` steps. `None` when `to` is not reached within the cap.
pub fn lcg_steps(from: u64, to: u64, cap: u64) -> Option<u64> {
    use horizon_core::random::RandomSource as _;
    let mut random = LegacyRandom::from_state(from);
    for steps in 0..=cap {
        if random.state() == to {
            return Some(steps);
        }
        random.next_int();
    }
    None
}

fn tape_index_text(cum_before: Option<u64>, within: u64) -> String {
    match cum_before {
        Some(cum) => format!("draw index {}", cum + within),
        None => format!(
            "draw index unknown (cumulative steps unknown before this tick), within-tick draw {within}"
        ),
    }
}

/// Name where a source's stream first diverges from its segment: the draw index within the
/// source's whole taped session when it can be computed, else why it cannot.
pub fn tape_divergence(segment: &TapeSegment, actual: (u64, Option<u64>)) -> String {
    let Some((from_state, _)) = segment.from else {
        return "draw index unknown (the source first appears this tick, so there is no segment start to count from)"
            .to_string();
    };
    let actual_steps = lcg_steps(from_state, actual.0, TAPE_MAX_STEPS);
    let reseeded_note = if segment.steps.is_none() {
        "; this segment is reseeded, so its taped step count is unknown"
    } else {
        ""
    };
    match (actual_steps, segment.steps) {
        (Some(actual), Some(expected)) if actual < expected => format!(
            "first divergent {}: horizon drew {actual} of the {expected} primitive steps taped for this tick",
            tape_index_text(segment.cum_before, actual)
        ),
        (Some(actual), Some(expected)) if actual > expected => format!(
            "first divergent {}: the tape has {expected} primitive steps this tick, horizon drew {actual}",
            tape_index_text(segment.cum_before, expected)
        ),
        (Some(steps), _) if actual.0 == segment.to.0 => format!(
            "the LCG state matches after {steps} steps; the cached gaussian differs (taped {:?}, horizon {:?})",
            segment.to.1, actual.1
        ),
        (Some(steps), _) => format!(
            "first divergent {}: horizon state after {steps} primitive steps differs from the taped end state (taped {}, horizon {}){reseeded_note}",
            tape_index_text(segment.cum_before, steps),
            tape_state_text(segment.to),
            tape_state_text(actual),
        ),
        (None, _) => format!(
            "draw index unknown: horizon state {:012x} is unreachable from the segment start {:012x} within {TAPE_MAX_STEPS} LCG steps (a reseed, or a stream the tape does not cover)",
            actual.0, from_state
        ),
    }
}

pub fn restore_random(random: &mut LegacyRandom, dumped: (u64, Option<u64>)) {
    random.restore(dumped.0, dumped.1.map(f64::from_bits));
}

fn tape_state_text(state: (u64, Option<u64>)) -> String {
    format!(
        "{:012x}/{}",
        state.0,
        state
            .1
            .map_or_else(|| "-".to_string(), |bits| bits.to_string())
    )
}

/// Check one source at `rel_tick` against the tape and queue its resync to the taped end state.
/// `actual` is `None` when horizon keeps no own random for the source (it cannot be served).
fn tape_check_source(
    tape: &mut TapeReplay,
    rel_tick: i64,
    source: &str,
    actual: Option<(u64, Option<u64>)>,
    resync: &mut Vec<(String, (u64, Option<u64>))>,
) {
    let Some(segment) = tape.segments.get(&(rel_tick, source.to_string())) else {
        return;
    };
    let Some(actual) = actual else {
        if tape
            .unavailable_recorded
            .insert(format!("no-random:{source}"))
        {
            tape.unavailable.push(format!(
                "tick={rel_tick} source={source} taped segment cannot be served: horizon keeps no own random for it"
            ));
        }
        return;
    };
    if actual != segment.to {
        let divergence = tape_divergence(segment, actual);
        let line = format!(
            "tick={rel_tick} source={source} expected_steps={} expected_state={} actual_state={} {divergence}",
            segment
                .steps
                .map_or_else(|| "unknown".to_string(), |steps| steps.to_string()),
            tape_state_text(segment.to),
            tape_state_text(actual),
        );
        eprintln!("RNG-TAPE-MISMATCH {line}");
        tape.mismatches.push(line);
    }
    resync.push((source.to_string(), segment.to));
}

/// Tick-0 entity sources the load did not restore (Horizon holds none, or it keeps no mutable
/// random of its own), as (source, report line). Replay only checks segments at later ticks, so
/// a source taped only at tick 0 would otherwise vanish from the report unserved.
pub fn tick0_unserved(
    tape: &TapeReplay,
    restored: &HashSet<String>,
    no_random: &HashSet<String>,
) -> Vec<(String, String)> {
    let mut unserved: Vec<(String, String)> = tape
        .segments
        .keys()
        .filter(|(tick, source)| *tick == 0 && source != "level" && !restored.contains(source))
        .map(|(_, source)| {
            let reason = if no_random.contains(source) {
                "horizon keeps no own random for it"
            } else {
                "horizon holds no such source at load"
            };
            (
                source.clone(),
                format!("tick=0 source={source} taped segment cannot be served: {reason}"),
            )
        })
        .collect();
    unserved.sort();
    unserved
}

/// Rewrite the report at `HORIZON_RNG_TAPE_REPORT` (when set) from the tape's current state.
pub fn tape_write_report(tape: &TapeReplay) {
    let Some(path) = std::env::var_os("HORIZON_RNG_TAPE_REPORT") else {
        return;
    };
    let mut text = String::from("# RNG tape replay report (docs/rng-tape.md)\n");
    text.push_str(&format!(
        "dimension={} base_tick={} segments={} sources={} processed_through_tick={}\n",
        tape.dimension,
        tape.base,
        tape.segments.len(),
        tape.sources.len(),
        tape.last_processed,
    ));
    for line in &tape.mismatches {
        text.push_str(&format!("mismatch {line}\n"));
    }
    for line in &tape.unavailable {
        text.push_str(&format!("unavailable {line}\n"));
    }
    text.push_str(
        if tape.mismatches.is_empty() && tape.unavailable.is_empty() {
            "result=clean\n"
        } else {
            "result=diverged\n"
        },
    );
    if let Err(err) = std::fs::write(&path, text)
        && !TAPE_REPORT_FAILED.swap(true, Ordering::Relaxed)
    {
        eprintln!("HORIZON_RNG_TAPE_REPORT: writing the report failed: {err}");
    }
}
