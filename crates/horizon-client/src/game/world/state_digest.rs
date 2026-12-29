#![cfg(feature = "state-digest")]
//! Per-level-tick state digest to `HORIZON_STATE_DIGEST` (`_DETAIL=1` adds per-entity lines), and the
//! shared state dump to `HORIZON_STATE_DUMP`: JSONL in the format vanilla's StateDumpAgent writes
//! (docs/shared-state-dump.md), so the two engines' ticks can be diffed field by field.
use super::{
    Dim, FallingBlock, Game, boats,
    entity::{Entity as _, EntityHandle, entity_lists_of, with_entity, with_entity_mut},
    fireworks, general, minecarts,
    persist::{OffLevel, PassengerSlot, RemovedVehicle},
    tnt, trident,
};
use horizon_client::join_seq::JoinSeq;
use horizon_core::{geometry::Vec3, nbt::Tag, random::LegacyRandom};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

struct Sink {
    out: std::io::BufWriter<std::fs::File>,
    detail: bool,
    nanos: u128,
    lines: u64,
}

fn sink() -> Option<&'static Mutex<Sink>> {
    static SINK: OnceLock<Option<Mutex<Sink>>> = OnceLock::new();
    SINK.get_or_init(|| {
        let path = std::env::var_os("HORIZON_STATE_DIGEST")?;
        let file = std::fs::File::create(&path).ok()?;
        Some(Mutex::new(Sink {
            out: std::io::BufWriter::new(file),
            detail: std::env::var("HORIZON_STATE_DIGEST_DETAIL").is_ok_and(|v| v == "1"),
            nanos: 0,
            lines: 0,
        }))
    })
    .as_ref()
}

fn dump_sink() -> Option<&'static Mutex<std::io::BufWriter<std::fs::File>>> {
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

/// `JoinSeq::upcoming()` at `digest-sync`: join numbers are hashed relative to it, as the counter is process-wide.
static JOIN_BASE: AtomicU64 = AtomicU64::new(0);

fn relative(seq: u64) -> u64 {
    seq.wrapping_sub(JOIN_BASE.load(Ordering::Relaxed))
}

/// Set by `digest-sync` on the integrated server. The join counter is one per process, and the window's own
/// client world joins entities into it between the server thread's joins, so its numbers are not
/// reproducible there. The digest then hashes the entity's place in the join-order walk instead, which keeps the order.
static RANKED_JOINS: AtomicBool = AtomicBool::new(false);

/// What the digest records of a join number: the number relative to the sync, or the entity's rank in the walk.
fn join_key(seq: u64, rank: u64) -> u64 {
    if RANKED_JOINS.load(Ordering::Relaxed) {
        rank
    } else {
        relative(seq)
    }
}

fn hasher() -> DefaultHasher {
    DefaultHasher::new()
}

fn vec3(h: &mut impl Hasher, v: Vec3) {
    v.x.to_bits().hash(h);
    v.y.to_bits().hash(h);
    v.z.to_bits().hash(h);
}

fn random_words(r: &LegacyRandom) -> (u64, Option<u64>) {
    (r.state(), r.cached_gaussian().map(f64::to_bits))
}

/// Health, own random and kind fields the `Entity` trait does not expose.
trait DigestParts {
    fn health_bits(&self) -> Option<u64> {
        None
    }
    fn own_random(&self) -> Option<&LegacyRandom> {
        None
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        None
    }
    fn extra(&self) -> i64 {
        0
    }
}

impl DigestParts for horizon_client::mobs::Mob {
    fn health_bits(&self) -> Option<u64> {
        Some(u64::from(self.health.to_bits()))
    }
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
}
impl DigestParts for horizon_client::entities::ItemEntity {
    fn health_bits(&self) -> Option<u64> {
        Some(self.health as u64)
    }
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
    fn extra(&self) -> i64 {
        (i64::from(self.stack.count) << 32) | i64::from(self.age as u32)
    }
}
impl DigestParts for boats::Boat {
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
}
impl DigestParts for minecarts::Minecart {
    fn health_bits(&self) -> Option<u64> {
        Some(u64::from(self.damage.to_bits()))
    }
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
}
impl DigestParts for horizon_client::entities::ArmorStand {
    fn health_bits(&self) -> Option<u64> {
        Some(u64::from(self.health.to_bits()))
    }
}
impl DigestParts for tnt::PrimedTnt {
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
    fn extra(&self) -> i64 {
        i64::from(self.fuse)
    }
}
impl DigestParts for FallingBlock {
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
}
impl DigestParts for horizon_client::entities::ExperienceOrb {
    fn health_bits(&self) -> Option<u64> {
        Some(self.health as u64)
    }
    fn extra(&self) -> i64 {
        i64::from(self.value)
    }
}
impl DigestParts for horizon_client::projectiles::Projectile {
    fn own_random(&self) -> Option<&LegacyRandom> {
        self.arrow.as_ref().map(|_| &*self.random.0)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        self.arrow.as_mut().map(|_| &mut *self.random.0)
    }
}
impl DigestParts for fireworks::Rocket {}
impl DigestParts for general::GeneralRow {}
impl DigestParts for trident::ThrownTrident {
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
}

impl Game<'_> {
    pub(super) fn begin_state_dispatch(&mut self, server: bool) {
        static ENABLED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
            std::env::var("HORIZON_STATE_DUMP_DISPATCH").is_ok_and(|v| v == "1")
                && dump_sink().is_some()
        });
        self.state_dispatch = (server && *ENABLED).then(Default::default);
    }

    /// Record the family's dispatch after its eligibility checks. The Java
    /// agent instruments both root and passenger tick entry points for comparison.
    /// The mob pass has lent out its list, so read the live row before rejoining it.
    pub(super) fn trace_dispatch(&self, entity: &impl super::entity::Entity, passenger: bool) {
        if let Some(dispatch) = &self.state_dispatch {
            dispatch.borrow_mut().push(serde_json::json!({
                // Some riders, including boats, carts and TNT, have only a saved passenger slot.
                "passenger": passenger || self.vehicle_rides(entity.id()),
                "type": entity.native_type(),
                "uuid": self.persist.uuid_of(entity.id()).map(uuid_string),
            }));
        }
    }

    /// The end of one level's tick: append its digest line.
    pub(super) fn state_digest_tick(&mut self, dim: Dim, running: Option<bool>, local_dim: Dim) {
        // The digest and the dump are independent sinks: either env var alone turns its half on.
        let dumping = dump_sink().is_some();
        let tape_on = tape_active();
        let mut sink = sink().map(|sink| sink.lock().unwrap());
        if sink.is_none() && !dumping && !tape_on {
            return;
        }
        let start = Instant::now();
        let detail = sink.as_ref().is_some_and(|sink| sink.detail);
        // The walk's accumulators in one bundle, passed to `visit` explicitly so the
        // join-order fallback below can drop a partial walk and replay it (a closure
        // capturing them mutably could not be reset while still callable).
        struct Walk {
            entities: DefaultHasher,
            randoms: DefaultHasher,
            count: u64,
            with_random: u64,
            dump_entities: Vec<serde_json::Value>,
            details: String,
            // (handle, uuid) per visited entity, for the tape replay's resync pass after the dump.
            tape_handles: Vec<(EntityHandle, Option<String>)>,
        }
        let mut walk_state = Walk {
            entities: hasher(),
            randoms: hasher(),
            count: 0,
            with_random: 0,
            dump_entities: Vec::new(),
            details: String::new(),
            tape_handles: Vec::new(),
        };
        let visit = |state: &mut Walk, handle: EntityHandle, seq: JoinSeq| {
            with_entity!(self, handle, e => {
                let mut one = hasher();
                std::mem::discriminant(&handle).hash(&mut one);
                e.native_type().hash(&mut one);
                e.id().hash(&mut one);
                join_key(seq.get(), state.count).hash(&mut one);
                vec3(&mut one, e.position());
                vec3(&mut one, e.velocity());
                let [yaw, pitch] = e.rotation();
                yaw.to_bits().hash(&mut one);
                pitch.to_bits().hash(&mut one);
                e.health_bits().hash(&mut one);
                e.is_removed().hash(&mut one);
                e.extra().hash(&mut one);
                let one = one.finish();
                one.hash(&mut state.entities);
                state.count += 1;
                let random = e.own_random().map(random_words);
                if tape_on {
                    state
                        .tape_handles
                        .push((handle, self.persist.uuid_of(e.id()).map(uuid_string)));
                }
                if dumping {
                    let (p, v) = (e.position(), e.velocity());
                    let health = if e.is_living() {
                        e.health_bits().map(|bits| num(f64::from(f32::from_bits(bits as u32))))
                    } else {
                        None
                    };
                    state.dump_entities.push(serde_json::json!({
                        "health": health.unwrap_or(serde_json::Value::Null),
                        "id": e.id(),
                        "motion": [num(v.x), num(v.y), num(v.z)],
                        "pos": [num(p.x), num(p.y), num(p.z)],
                        "random": e.own_random().map_or(serde_json::Value::Null, random_json),
                        "rotation": [num(f64::from(e.rotation()[0])), num(f64::from(e.rotation()[1]))],
                        "type": e.native_type().into_owned(),
                        "uuid": self.persist.uuid_of(e.id()).map(uuid_string),
                    }));
                }
                if let Some(words) = random {
                    e.id().hash(&mut state.randoms);
                    words.hash(&mut state.randoms);
                    state.with_random += 1;
                }
                if detail {
                    let (p, v) = (e.position(), e.velocity());
                    state.details.push_str(&format!(
                        "  e {} {} id={} join={} pos={:?} vel={:?} rot={:?} health={:?} removed={} extra={} random={:?}\n",
                        state.count - 1,
                        e.native_type(),
                        e.id(),
                        join_key(seq.get(), state.count - 1),
                        [p.x, p.y, p.z],
                        [v.x, v.y, v.z],
                        e.rotation(),
                        e.health_bits(),
                        e.is_removed(),
                        e.extra(),
                        random,
                    ));
                }
            })
        };
        let walk = entity_lists_of!(self)
            .walk_in_join_order(|handle, seq| visit(&mut walk_state, handle, seq));
        let walk_error = walk.err().map(|e| format!("{e:?}"));
        if walk_error.is_some() {
            // The join-order walk refused the lists after visiting some entities; hash them list
            // by list instead. Drop the partial walk first, or every entity it reached would be
            // counted, hashed and dumped twice in the fallback.
            walk_state.dump_entities.clear();
            walk_state.details.clear();
            walk_state.tape_handles.clear();
            walk_state.entities = hasher();
            walk_state.randoms = hasher();
            walk_state.count = 0;
            walk_state.with_random = 0;
            for handle in self.entity_handles() {
                visit(&mut walk_state, handle, JoinSeq::UNJOINED);
            }
        }
        let Walk {
            entities,
            randoms,
            count,
            with_random,
            dump_entities,
            mut details,
            tape_handles,
        } = walk_state;

        let mut block_entities = hasher();
        let tickers = self.world.block_entities.ticker_slots();
        let mut be_count = 0u64;
        for &(pos, slot) in tickers.iter() {
            let Some(e) = self.world.block_entities.get(&pos) else {
                continue;
            };
            let name = self.data_block_name([pos.0, pos.1, pos.2]);
            let tag = horizon_client::save::block_entity_encode::encode(pos, e, &name);
            let mut one = hasher();
            pos.hash(&mut one);
            slot.hash(&mut one);
            name.hash(&mut one);
            tag.hash(&mut one);
            let one = one.finish();
            one.hash(&mut block_entities);
            be_count += 1;
            if detail {
                details.push_str(&format!("  be {pos:?} slot={slot} {name} {one:016x}\n"));
            }
        }

        let mut player_entries = self.collect_player_digest_entries(dim, dim == local_dim);
        let (player_count, players_hash) = hash_players(&mut player_entries, detail, &mut details);

        let mut seat_entries = self.collect_seat_digest_entries(dim, dim == local_dim);
        let (seat_count, seats_hash) = hash_seats(&mut seat_entries, detail, &mut details);

        let mut retained_entries = self.collect_retained_digest_entries();
        let (retained_count, retained_hash) =
            hash_retained(&mut retained_entries, detail, &mut details);

        let level_random = random_words(&self.world.random);
        let next_join = join_key(JoinSeq::upcoming().get(), count);
        let mut ticks = hasher();
        let block_ticks = sorted_ticks(&self.block_ticks.blocks);
        let fluid_ticks = sorted_ticks(&self.block_ticks.fluids);
        block_ticks.hash(&mut ticks);
        fluid_ticks.hash(&mut ticks);

        let line = format!(
            "tick={} dim={} run={} entities={count}:{:016x} randoms={with_random}:{:016x} \
             block_entities={be_count}:{:016x} players={player_count}:{players_hash:016x} \
             seats={seat_count}:{seats_hash:016x} retained={retained_count}:{retained_hash:016x} \
             level_random={:012x}/{:?}/{} counters={}/{} \
             scheduled={}/{}:{:016x}{}\n",
            self.world.game_time,
            dim.id(),
            match running {
                Some(true) => "1",
                Some(false) => "0",
                None => "-",
            },
            entities.finish(),
            randoms.finish(),
            block_entities.finish(),
            level_random.0,
            level_random.1,
            self.block_ticks.random_tick_value,
            self.next_entity,
            next_join,
            block_ticks.len(),
            fluid_ticks.len(),
            ticks.finish(),
            walk_error.map_or(String::new(), |e| format!(" walk_error={e}")),
        );
        if let Some(sink) = &mut sink {
            sink.nanos += start.elapsed().as_nanos();
            sink.lines += 1;
            let (nanos, lines) = (sink.nanos, sink.lines);
            let _ = sink.out.write_all(line.as_bytes());
            let _ = sink.out.write_all(details.as_bytes());
            let _ = writeln!(sink.out, "  cost_total_ns={nanos} lines={lines}");
            let _ = sink.out.flush();
        }
        drop(sink);

        if dumping {
            let bes: Vec<_> = self.world.block_entities.entries().collect();
            let modelled: std::collections::HashSet<(i32, i32, i32)> =
                bes.iter().map(|(pos, _)| **pos).collect();
            let table = &self.res.behaviours().table;
            let block_ticks = dump_ticks(&block_ticks, |kind| {
                if (kind as usize) < table.block_count() && kind <= u32::from(u16::MAX) {
                    table
                        .info(horizon_world::level::states::BlockId(kind as u16))
                        .name
                        .to_string()
                } else {
                    format!("block#{kind}")
                }
            });
            let fluid_ticks = dump_ticks(&fluid_ticks, |kind| {
                horizon_world::fluid::FluidKind::from_tick_id(kind)
                    .map(|fluid| fluid.name().to_string())
                    .unwrap_or_else(|| format!("fluid#{kind}"))
            });
            let mut be_rows: Vec<((i32, i32, i32), serde_json::Value)> = bes
                .iter()
                .map(|(pos, e)| {
                    let name = self.data_block_name([pos.0, pos.1, pos.2]);
                    let mut tag =
                        horizon_client::save::block_entity_encode::encode(**pos, e, &name);
                    // Transient machine state a save overlays on the encode (world/persist.rs):
                    // the hopper's transfer cooldown and the comparator's output signal.
                    if let horizon_core::nbt::Tag::Compound(c) = &mut tag {
                        if name == "minecraft:hopper"
                            && let Some(state) = self.hoppers.get(pos)
                        {
                            c.insert(
                                "TransferCooldown".into(),
                                horizon_core::nbt::Tag::Int(state.cooldown),
                            );
                        }
                        if name == "minecraft:comparator"
                            && let Some(output) = self.block_ticks.comparator_outputs.get(
                                &horizon_core::position::BlockPos {
                                    x: pos.0,
                                    y: pos.1,
                                    z: pos.2,
                                },
                            )
                        {
                            c.insert("OutputSignal".into(), horizon_core::nbt::Tag::Int(*output));
                        }
                    }
                    let (id, data) = be_bookkeeping(&tag);
                    (
                        **pos,
                        serde_json::json!({"data": data, "pos": [pos.0, pos.1, pos.2], "type": id}),
                    )
                })
                .collect();
            // A loaded comparator may have no modelled block entity: its saved compound stays in
            // the chunk's extras and only its signal is loaded (into `comparator_outputs`), which
            // save prep (`attach_save_data`) merges back. Mirror that here or the dump omits it.
            for (pos, output) in &self.block_ticks.comparator_outputs {
                let at = (pos.x, pos.y, pos.z);
                if modelled.contains(&at)
                    || self.data_block_name([pos.x, pos.y, pos.z]) != "minecraft:comparator"
                {
                    continue;
                }
                let mut tag = self
                    .world
                    .chunks
                    .get_chunk(pos.x >> 4, pos.z >> 4)
                    .and_then(|chunk| chunk.saved.as_deref())
                    .and_then(|saved| {
                        saved.block_entities.iter().find(|tag| {
                            let tagged = [tag.get("x"), tag.get("y"), tag.get("z")]
                                .map(|v| horizon_client::save::number(v).unwrap_or(0) as i32);
                            tagged == [pos.x, pos.y, pos.z]
                                && be_bookkeeping(tag).0 == "minecraft:comparator"
                        })
                    })
                    .cloned()
                    .unwrap_or_else(|| {
                        horizon_core::nbt::Tag::compound([
                            (
                                "id",
                                horizon_core::nbt::Tag::String("minecraft:comparator".into()),
                            ),
                            ("x", horizon_core::nbt::Tag::Int(pos.x)),
                            ("y", horizon_core::nbt::Tag::Int(pos.y)),
                            ("z", horizon_core::nbt::Tag::Int(pos.z)),
                        ])
                    });
                if let horizon_core::nbt::Tag::Compound(c) = &mut tag {
                    c.insert("OutputSignal".into(), horizon_core::nbt::Tag::Int(*output));
                }
                let (id, data) = be_bookkeeping(&tag);
                be_rows.push((
                    at,
                    serde_json::json!({"data": data, "pos": [pos.x, pos.y, pos.z], "type": id}),
                ));
            }
            be_rows.sort_by_key(|(pos, _)| *pos);
            let mut line = serde_json::json!({
                "block_entities": be_rows.into_iter().map(|(_, row)| row).collect::<Vec<_>>(),
                // `next_entity` holds the last assigned id (allocation increments then assigns);
                // the dump's counter is the next value, as vanilla's `ENTITY_COUNTER + 1` is.
                "counters": {"next_entity": self.next_entity.wrapping_add(1)},
                "dimension": dim.id(),
                "entities": dump_entities,
                "level_random": random_json(&self.world.random),
                "rand_value": self.block_ticks.random_tick_value,
                "scheduled_ticks": {"block": block_ticks, "fluid": fluid_ticks},
                "tick": self.world.game_time,
                "version": 1,
            });
            if let Some(dispatch) = self.state_dispatch.take() {
                let events = dispatch.into_inner();
                // A frozen repeat must not erase the running pass at the same game time.
                line["dispatch"] = if running == Some(true) || !events.is_empty() {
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
        // After the dump: the replay checks this tick's draws against the tape, then resyncs
        // every taped source to its taped end state so the next tick starts on vanilla's stream.
        if tape_on {
            self.tape_replay_tick(dim, &tape_handles);
        }
    }

    /// The integrated server's `digest-sync` calls this: see `RANKED_JOINS`.
    pub(super) fn state_digest_rank_joins(&self) {
        RANKED_JOINS.store(true, Ordering::Relaxed);
    }

    /// `digest-sync U E S`: the command harness's `sync_randoms`, from a dedicated server's console or the integrated server's owner console (`horizon-ctl command`).
    pub(super) fn state_digest_sync(&mut self, args: &[&str]) -> Result<(), String> {
        let [u, e, s] = args else {
            return Err("digest-sync UNIQUIFIER ENTITY_ID LEVEL_SEED".into());
        };
        let num = |v: &str| v.parse::<i64>().map_err(|err| format!("{v}: {err}"));
        let (u, e, s) = (num(u)?, num(e)?, num(s)?);
        horizon_client::random_source::set_thread_uniquifier(u)?;
        self.next_entity = u32::try_from(e).map_err(|err| err.to_string())?;
        horizon_core::random::RandomSource::set_seed(&mut self.world.random, s);
        JOIN_BASE.store(JoinSeq::upcoming().get(), Ordering::Relaxed);
        Ok(())
    }

    /// `rng-tape-load`: load the tape at `HORIZON_RNG_TAPE` (derived by `tools/rng_tape.py` from a
    /// vanilla state dump), take the current game time as tick 0, and resync the level and the
    /// entities already present to their taped states at tick 0. Issue it after the scene's setup
    /// while frozen, before stepping, so the summoned entities exist to resync.
    pub(super) fn state_digest_tape_load(&mut self) -> Result<(), String> {
        // Checked before any resync: a second load must not move any random before failing.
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
        let mut tape = parse_tape(&text)?;
        // Load in the tape's recorded dimension: the console wrapper put the overworld in place,
        // and a nether tape's tick 0 is that level's random and entities, not the overworld's.
        let dim = Dim::from_id(&tape.dimension);
        if dim.id() != tape.dimension {
            return Err(format!(
                "tape dimension {} is not a known dimension",
                tape.dimension
            ));
        }
        let back = if dim != self.dim {
            match self.enter_command_level(dim) {
                Some(back) => Some(back),
                None if self.dim == dim => None,
                None => {
                    return Err(format!(
                        "cannot open the tape's dimension {}",
                        tape.dimension
                    ));
                }
            }
        } else {
            None
        };
        tape.base = self.world.game_time;
        let mut restored: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut no_random: std::collections::HashSet<String> = std::collections::HashSet::new();
        if let Some(initial) = tape.segments.get(&(0, "level".to_string())) {
            restore_random(&mut self.world.random, initial.to);
            restored.insert("level".to_string());
        }
        for handle in self.entity_handles() {
            let uuid =
                with_entity!(self, handle, e => self.persist.uuid_of(e.id()).map(uuid_string));
            let Some(uuid) = uuid else { continue };
            let source = format!("entity:{uuid}");
            let Some(initial) = tape.segments.get(&(0, source.clone())) else {
                continue;
            };
            let has_random = with_entity!(self, handle, e => e.own_random().is_some());
            if has_random {
                with_entity_mut!(self, handle, e => {
                    if let Some(random) = e.own_random_mut() {
                        restore_random(random, initial.to);
                    }
                });
                restored.insert(source);
            } else {
                no_random.insert(source);
            }
        }
        for (source, line) in tick0_unserved(&tape, &restored, &no_random) {
            tape.unavailable_recorded.insert(format!("absent:{source}"));
            tape.unavailable.push(line);
        }
        let mut cell = tape_cell().lock().unwrap();
        tape_write_report(&tape);
        *cell = Some(tape);
        drop(cell);
        if let Some(back) = back {
            self.enter_command_level(back);
        }
        Ok(())
    }

    /// The end of one tick under a loaded tape: check each taped source's state against its
    /// segment for this tick (naming the first divergent draw on a mismatch), then resync it to
    /// the taped end state. Frozen repeats of tick 0 and of an already-processed tick do nothing.
    fn tape_replay_tick(&mut self, dim: Dim, handles: &[(EntityHandle, Option<String>)]) {
        // Phase A: read every visited entity's own random (shared) before mutating any.
        let mut entity_words: Vec<(String, Option<(u64, Option<u64>)>)> = Vec::new();
        let mut missing_uuid = false;
        for &(handle, ref uuid) in handles {
            let Some(uuid) = uuid else {
                missing_uuid = true;
                continue;
            };
            let words = with_entity!(self, handle, e => e.own_random().map(random_words));
            entity_words.push((format!("entity:{uuid}"), words));
        }
        entity_words.sort();
        entity_words.dedup_by(|a, b| a.0 == b.0);

        let mut cell = tape_cell().lock().unwrap();
        let Some(tape) = cell.as_mut() else { return };
        if tape.dimension != dim.id() {
            return;
        }
        let rel_tick = self.world.game_time - tape.base;
        if rel_tick <= 0 || rel_tick <= tape.last_processed {
            return;
        }
        tape.last_processed = rel_tick;
        let mut present: std::collections::HashSet<String> = std::collections::HashSet::new();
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
            let level_actual = random_words(&self.world.random);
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
        drop(cell);

        // Phase C: resync. The level first, then each entity by its collected handle.
        if let Some((_, to)) = resync.iter().find(|(source, _)| source == "level") {
            let to = *to;
            restore_random(&mut self.world.random, to);
        }
        let by_source: std::collections::HashMap<&str, (u64, Option<u64>)> =
            resync.iter().map(|(s, to)| (s.as_str(), *to)).collect();
        for &(handle, ref uuid) in handles {
            let Some(uuid) = uuid else { continue };
            let source = format!("entity:{uuid}");
            let Some(&to) = by_source.get(source.as_str()) else {
                continue;
            };
            with_entity_mut!(self, handle, e => {
                if let Some(random) = e.own_random_mut() {
                    restore_random(random, to);
                }
            });
        }
    }
}

// ---- RNG tape replay: the tape is derived from a vanilla state dump by tools/rng_tape.py
// (docs/rng-tape.md); this half parses it, checks each tick's draws against it, resyncs the
// taped sources to their taped end states, and writes the report horizon was asked for.

/// Most primitive LCG steps searched when naming a divergent draw index. Past this the stream
/// is reported unreachable (a reseed, or draws the tape does not cover) instead of a wrong index.
const TAPE_MAX_STEPS: u64 = 1_000_000;
/// Set once a report write has failed, so the loss is reported once, not per tick.
static TAPE_REPORT_FAILED: AtomicBool = AtomicBool::new(false);

/// One taped tick of one source: the generator at the previous tick's end (`from`, `None` on the
/// source's first appearance), at this tick's end (`to`), and the primitive draw steps between.
#[derive(Debug)]
struct TapeSegment {
    from: Option<(u64, Option<u64>)>,
    to: (u64, Option<u64>),
    steps: Option<u64>,
    cum_before: Option<u64>,
}

#[derive(Debug)]
struct TapeReplay {
    dimension: String,
    base: i64,
    segments: std::collections::HashMap<(i64, String), TapeSegment>,
    sources: std::collections::HashSet<String>,
    max_tick: i64,
    last_processed: i64,
    exhausted_recorded: bool,
    missing_uuid_recorded: bool,
    mismatches: Vec<String>,
    unavailable: Vec<String>,
    /// Sources already reported unavailable, so a source missing for many ticks is named once,
    /// at its first tick, not once per tick.
    unavailable_recorded: std::collections::HashSet<String>,
}

fn tape_cell() -> &'static Mutex<Option<TapeReplay>> {
    static CELL: OnceLock<Mutex<Option<TapeReplay>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(None))
}

fn tape_active() -> bool {
    tape_cell().lock().unwrap().is_some()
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
fn parse_tape(text: &str) -> Result<TapeReplay, String> {
    let mut dimension: Option<String> = None;
    let mut segments: std::collections::HashMap<(i64, String), TapeSegment> =
        std::collections::HashMap::new();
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
    let mut sources: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut max_tick = i64::MIN;
    let mut by_source: std::collections::HashMap<String, Vec<i64>> =
        std::collections::HashMap::new();
    for ((tick, source), _) in &segments {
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
        unavailable_recorded: std::collections::HashSet::new(),
    })
}

/// Primitive LCG steps from `from` to `to` (each `bits()` call is one step), searching at most
/// `cap` steps. `None` when `to` is not reached within the cap.
fn lcg_steps(from: u64, to: u64, cap: u64) -> Option<u64> {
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
fn tape_divergence(segment: &TapeSegment, actual: (u64, Option<u64>)) -> String {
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

fn restore_random(random: &mut LegacyRandom, dumped: (u64, Option<u64>)) {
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
fn tick0_unserved(
    tape: &TapeReplay,
    restored: &std::collections::HashSet<String>,
    no_random: &std::collections::HashSet<String>,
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
fn tape_write_report(tape: &TapeReplay) {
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

impl Game<'_> {
    fn collect_player_digest_entries(&self, dim: Dim, local: bool) -> Vec<PlayerDigestEntry> {
        let mut entries = Vec::new();
        if let Some(p) = self.player.as_ref().filter(|_| local) {
            entries.push(PlayerDigestEntry {
                sort_key: (0, 0, 0, 0),
                label: "local".to_owned(),
                name: String::new(),
                entity_id: self.own_entity_id(),
                placed: true,
                dead: p.health.health() <= 0.0,
                death_time: 0,
                game_mode: self.mode_id(),
                ticks: p.health.tick_count as u64,
                pos: [p.position.x, p.position.y, p.position.z],
                vel: [p.velocity.x, p.velocity.y, p.velocity.z],
                rot: [self.yaw, self.pitch, p.head_yaw],
                on_ground: p.ground.on_ground,
                is_passenger: p.is_passenger,
                flags: u8::from(p.swimming)
                    | (u8::from(p.flying) << 1)
                    | (u8::from(p.spectator) << 2),
                fire_ticks: p.fire_ticks,
                air: p.air,
                fall_distance: p.fall_distance,
                health: p.health.health(),
                absorption: p.health.absorption(),
                food: p.health.food.food,
                saturation: p.health.food.saturation,
                xp_level: self.experience.level,
                xp_total: self.experience.total,
                score: self.experience.score,
                vehicle: self.riding,
                vehicle_order: 0,
                random: Some(random_words(&p.random)),
            });
        }
        if let Some(host) = &self.lan {
            for g in host.hub.guests.as_slice() {
                if g.dimension != dim.id() {
                    continue;
                }
                let motion = g.motion.as_deref();
                entries.push(PlayerDigestEntry {
                    sort_key: (1, g.uuid, g.entity_id, g.conn),
                    label: format!("guest:{:032x}", g.uuid),
                    name: g.name.clone(),
                    entity_id: g.entity_id,
                    placed: g.placed,
                    dead: g.dead,
                    death_time: g.death_time,
                    game_mode: g.game_mode,
                    ticks: g.ticks,
                    pos: g.position,
                    vel: motion.map_or([0.0; 3], |m| [m.velocity.x, m.velocity.y, m.velocity.z]),
                    rot: [g.yaw, g.pitch, g.head_yaw],
                    on_ground: g.on_ground,
                    is_passenger: motion.is_some_and(|m| m.is_passenger),
                    flags: u8::from(g.sneaking)
                        | (u8::from(g.sprinting) << 1)
                        | (u8::from(g.fall_flying) << 2)
                        | (u8::from(g.sleeping) << 3),
                    fire_ticks: motion.map_or(0, |m| m.fire_ticks),
                    air: motion.map_or(0, |m| m.air),
                    fall_distance: motion.map_or(0.0, |m| m.fall_distance),
                    health: g.health,
                    absorption: motion
                        .map(|m| m.health.absorption())
                        .or(g.saved_absorption)
                        .unwrap_or(0.0),
                    food: g.food,
                    saturation: g.saturation,
                    xp_level: g.xp_level,
                    xp_total: g.xp_total,
                    score: g.score,
                    vehicle: g.vehicle,
                    vehicle_order: g.vehicle_order,
                    random: motion.map(|m| random_words(&m.random)),
                });
            }
        }
        entries
    }

    fn collect_seat_digest_entries(&self, dim: Dim, local: bool) -> Vec<SeatDigestEntry> {
        let mut entries = Vec::new();
        for (&vehicle, slots) in self.persist.passenger_slots.iter() {
            let slot_hashes: Vec<SeatSlotDigest> = slots
                .iter()
                .map(|slot| match slot {
                    PassengerSlot::Live(id) => SeatSlotDigest::Live(*id),
                    PassengerSlot::Saved(tag) => SeatSlotDigest::Saved(hash_tag(tag)),
                })
                .collect();
            entries.push(SeatDigestEntry::PassengerSlots {
                vehicle,
                slots: slot_hashes,
            });
        }
        for m in self.mobs.iter() {
            if m.extra.mount.is_some() || m.extra.rider.is_some() {
                entries.push(SeatDigestEntry::MobSeat {
                    id: m.id,
                    mount: m.extra.mount,
                    order: m.extra.vehicle_order,
                    rider: m.extra.rider,
                });
            }
            if let Some(owner) = m.extra.owner {
                entries.push(SeatDigestEntry::MobOwner { id: m.id, owner });
            }
        }
        if let Some(vehicle) = self.riding.filter(|_| local) {
            entries.push(SeatDigestEntry::PlayerSeat {
                player: "local".to_owned(),
                vehicle,
                order: 0,
            });
        }
        if let Some(host) = &self.lan {
            for g in host.hub.guests.as_slice() {
                if g.dimension == dim.id()
                    && let Some(vehicle) = g.vehicle
                {
                    entries.push(SeatDigestEntry::PlayerSeat {
                        player: format!("guest:{:032x}", g.uuid),
                        vehicle,
                        order: g.vehicle_order,
                    });
                }
            }
        }
        for (&id, obj) in &self.persist.off_level {
            if let OffLevel::Mob(m) = obj
                && let Some(owner) = m.extra.owner
            {
                entries.push(SeatDigestEntry::MobOwner { id, owner });
            }
        }
        for p in self.tridents.iter() {
            if p.owner_uuid.is_some() || p.guest.is_some() {
                entries.push(SeatDigestEntry::ProjectileOwner {
                    id: p.id,
                    owner: None,
                    owner_vehicle: None,
                    owner_uuid: p.owner_uuid,
                    guest: p.guest,
                });
            }
        }
        for p in self.rockets.iter() {
            if p.owner.is_some() || p.owner_uuid.is_some() || p.guest.is_some() {
                entries.push(SeatDigestEntry::ProjectileOwner {
                    id: p.id,
                    owner: p.owner,
                    owner_vehicle: None,
                    owner_uuid: p.owner_uuid,
                    guest: p.guest,
                });
            }
        }
        for p in self.creatures.projectiles.iter() {
            if p.owner.is_some()
                || p.owner_vehicle.is_some()
                || p.owner_uuid.is_some()
                || p.guest.is_some()
            {
                entries.push(SeatDigestEntry::ProjectileOwner {
                    id: p.id,
                    owner: p.owner,
                    owner_vehicle: p.owner_vehicle,
                    owner_uuid: p.owner_uuid,
                    guest: p.guest,
                });
            }
        }
        entries
    }

    fn collect_retained_digest_entries(&self) -> Vec<RetainedDigestEntry> {
        let mut entries = Vec::new();
        for (&id, obj) in &self.persist.off_level {
            let entry = match obj {
                OffLevel::Mob(m) => RetainedDigestEntry::OffLevel {
                    id,
                    kind: "mob",
                    native_type: m.native_type().into_owned(),
                    pos: [m.position.x, m.position.y, m.position.z],
                    vel: [m.velocity.x, m.velocity.y, m.velocity.z],
                    rot: m.rotation(),
                    health_bits: m.health_bits(),
                    removed: m.is_removed(),
                    mount: m.extra.mount,
                    vehicle_order: m.extra.vehicle_order,
                    random: m.own_random().map(random_words),
                },
                OffLevel::Boat(b) => RetainedDigestEntry::OffLevel {
                    id,
                    kind: "boat",
                    native_type: b.native_type().into_owned(),
                    pos: [b.position.x, b.position.y, b.position.z],
                    vel: [b.velocity.x, b.velocity.y, b.velocity.z],
                    rot: b.rotation(),
                    health_bits: b.health_bits(),
                    removed: b.is_removed(),
                    mount: None,
                    vehicle_order: 0,
                    random: b.own_random().map(random_words),
                },
                OffLevel::Cart(c) => RetainedDigestEntry::OffLevel {
                    id,
                    kind: "cart",
                    native_type: c.native_type().into_owned(),
                    pos: [c.position.x, c.position.y, c.position.z],
                    vel: [c.velocity.x, c.velocity.y, c.velocity.z],
                    rot: c.rotation(),
                    health_bits: c.health_bits(),
                    removed: c.is_removed(),
                    mount: None,
                    vehicle_order: 0,
                    random: c.own_random().map(random_words),
                },
            };
            entries.push(entry);
        }
        for (&id, vehicle) in &self.persist.removed_vehicles {
            let (kind, native_type, pos, vel, rot) = match vehicle {
                RemovedVehicle::Boat(b) => (
                    "boat",
                    b.native_type().into_owned(),
                    [b.position.x, b.position.y, b.position.z],
                    [b.velocity.x, b.velocity.y, b.velocity.z],
                    b.rotation(),
                ),
                RemovedVehicle::Cart(c) => (
                    "cart",
                    c.native_type().into_owned(),
                    [c.position.x, c.position.y, c.position.z],
                    [c.velocity.x, c.velocity.y, c.velocity.z],
                    c.rotation(),
                ),
            };
            entries.push(RetainedDigestEntry::RemovedVehicle {
                id,
                kind,
                native_type,
                pos,
                vel,
                rot,
            });
        }
        for target in &self.persist.removals {
            entries.push(RetainedDigestEntry::PendingRemoval(format!("{target:?}")));
        }
        for target in &self.persist.destroying_vehicles {
            entries.push(RetainedDigestEntry::DestroyingVehicle(format!(
                "{target:?}"
            )));
        }
        entries
    }
}

struct PlayerDigestEntry {
    sort_key: (u8, u128, i32, u32),
    label: String,
    name: String,
    entity_id: i32,
    placed: bool,
    dead: bool,
    death_time: u32,
    game_mode: i32,
    ticks: u64,
    pos: [f64; 3],
    vel: [f64; 3],
    rot: [f32; 3],
    on_ground: bool,
    is_passenger: bool,
    flags: u8,
    fire_ticks: i32,
    air: i32,
    fall_distance: f64,
    health: f32,
    absorption: f32,
    food: i32,
    saturation: f32,
    xp_level: i32,
    xp_total: i32,
    score: i32,
    vehicle: Option<u32>,
    vehicle_order: i64,
    random: Option<(u64, Option<u64>)>,
}

fn hash_players(
    entries: &mut [PlayerDigestEntry],
    detail: bool,
    details: &mut String,
) -> (u64, u64) {
    entries.sort_by_key(|e| e.sort_key);
    let mut group = hasher();
    for entry in entries.iter() {
        let mut one = hasher();
        entry.label.hash(&mut one);
        entry.name.hash(&mut one);
        entry.entity_id.hash(&mut one);
        entry.placed.hash(&mut one);
        entry.dead.hash(&mut one);
        entry.death_time.hash(&mut one);
        entry.game_mode.hash(&mut one);
        entry.ticks.hash(&mut one);
        for v in entry.pos {
            v.to_bits().hash(&mut one);
        }
        for v in entry.vel {
            v.to_bits().hash(&mut one);
        }
        for v in entry.rot {
            v.to_bits().hash(&mut one);
        }
        entry.on_ground.hash(&mut one);
        entry.is_passenger.hash(&mut one);
        entry.flags.hash(&mut one);
        entry.fire_ticks.hash(&mut one);
        entry.air.hash(&mut one);
        entry.fall_distance.to_bits().hash(&mut one);
        entry.health.to_bits().hash(&mut one);
        entry.absorption.to_bits().hash(&mut one);
        entry.food.hash(&mut one);
        entry.saturation.to_bits().hash(&mut one);
        entry.xp_level.hash(&mut one);
        entry.xp_total.hash(&mut one);
        entry.score.hash(&mut one);
        entry.vehicle.hash(&mut one);
        entry.vehicle_order.hash(&mut one);
        entry.random.hash(&mut one);
        one.finish().hash(&mut group);
        if detail {
            details.push_str(&format!(
                "  p {} name={} id={} placed={} dead={} death_time={} mode={} ticks={} \
                 pos={:?} vel={:?} rot={:?} ground={} passenger={} flags={} fire={} air={} \
                 fall={} health={} absorption={} food={} sat={} xp={}/{} score={} \
                 vehicle={:?} order={} random={:?}\n",
                entry.label,
                entry.name,
                entry.entity_id,
                entry.placed,
                entry.dead,
                entry.death_time,
                entry.game_mode,
                entry.ticks,
                entry.pos,
                entry.vel,
                entry.rot,
                entry.on_ground,
                entry.is_passenger,
                entry.flags,
                entry.fire_ticks,
                entry.air,
                entry.fall_distance,
                entry.health,
                entry.absorption,
                entry.food,
                entry.saturation,
                entry.xp_level,
                entry.xp_total,
                entry.score,
                entry.vehicle,
                entry.vehicle_order,
                entry.random,
            ));
        }
    }
    (entries.len() as u64, group.finish())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum SeatSlotDigest {
    Live(u32),
    Saved(u64),
}

enum SeatDigestEntry {
    PassengerSlots {
        vehicle: u32,
        slots: Vec<SeatSlotDigest>,
    },
    MobSeat {
        id: u32,
        mount: Option<u32>,
        order: i64,
        rider: Option<u32>,
    },
    PlayerSeat {
        player: String,
        vehicle: u32,
        order: i64,
    },
    ProjectileOwner {
        id: u32,
        owner: Option<horizon_client_core::who::Who>,
        owner_vehicle: Option<u32>,
        owner_uuid: Option<[i32; 4]>,
        guest: Option<u32>,
    },
    MobOwner {
        id: u32,
        owner: [i32; 4],
    },
}

impl SeatDigestEntry {
    fn sort_key(&self) -> (u8, u32, &str) {
        match self {
            Self::PassengerSlots { vehicle, .. } => (0, *vehicle, ""),
            Self::MobSeat { id, .. } => (1, *id, ""),
            Self::PlayerSeat {
                player, vehicle, ..
            } => (2, *vehicle, player.as_str()),
            Self::ProjectileOwner { id, .. } => (3, *id, ""),
            Self::MobOwner { id, .. } => (4, *id, ""),
        }
    }
}

fn hash_tag(tag: &Tag) -> u64 {
    let mut h = hasher();
    tag.hash(&mut h);
    h.finish()
}

fn hash_seats(entries: &mut [SeatDigestEntry], detail: bool, details: &mut String) -> (u64, u64) {
    entries.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    let mut group = hasher();
    for entry in entries.iter() {
        let mut one = hasher();
        match entry {
            SeatDigestEntry::PassengerSlots { vehicle, slots } => {
                0u8.hash(&mut one);
                vehicle.hash(&mut one);
                slots.hash(&mut one);
                if detail {
                    let rendered: Vec<String> = slots
                        .iter()
                        .map(|s| match s {
                            SeatSlotDigest::Live(id) => format!("live:{id}"),
                            SeatSlotDigest::Saved(h) => format!("saved:{h:016x}"),
                        })
                        .collect();
                    details.push_str(&format!(
                        "  s slot:{vehicle} count={} entries=[{}]\n",
                        slots.len(),
                        rendered.join(","),
                    ));
                }
            }
            SeatDigestEntry::MobSeat {
                id,
                mount,
                order,
                rider,
            } => {
                1u8.hash(&mut one);
                id.hash(&mut one);
                mount.hash(&mut one);
                order.hash(&mut one);
                rider.hash(&mut one);
                if detail {
                    details.push_str(&format!(
                        "  s mob_seat:{id} mount={mount:?} order={order} rider={rider:?}\n",
                    ));
                }
            }
            SeatDigestEntry::PlayerSeat {
                player,
                vehicle,
                order,
            } => {
                2u8.hash(&mut one);
                player.hash(&mut one);
                vehicle.hash(&mut one);
                order.hash(&mut one);
                if detail {
                    details.push_str(&format!(
                        "  s player_seat:{player} vehicle={vehicle} order={order}\n",
                    ));
                }
            }
            SeatDigestEntry::ProjectileOwner {
                id,
                owner,
                owner_vehicle,
                owner_uuid,
                guest,
            } => {
                3u8.hash(&mut one);
                id.hash(&mut one);
                owner.hash(&mut one);
                owner_vehicle.hash(&mut one);
                owner_uuid.hash(&mut one);
                guest.hash(&mut one);
                if detail {
                    details.push_str(&format!(
                        "  s proj_owner:{id} owner={owner:?} owner_vehicle={owner_vehicle:?} \
                         owner_uuid={:?} guest={guest:?}\n",
                        owner_uuid.map(uuid_string),
                    ));
                }
            }
            SeatDigestEntry::MobOwner { id, owner } => {
                4u8.hash(&mut one);
                id.hash(&mut one);
                owner.hash(&mut one);
                if detail {
                    details.push_str(&format!(
                        "  s mob_owner:{id} owner={}\n",
                        uuid_string(*owner),
                    ));
                }
            }
        }
        one.finish().hash(&mut group);
    }
    (entries.len() as u64, group.finish())
}

enum RetainedDigestEntry {
    OffLevel {
        id: u32,
        kind: &'static str,
        native_type: String,
        pos: [f64; 3],
        vel: [f64; 3],
        rot: [f32; 2],
        health_bits: Option<u64>,
        removed: bool,
        mount: Option<u32>,
        vehicle_order: i64,
        random: Option<(u64, Option<u64>)>,
    },
    RemovedVehicle {
        id: u32,
        kind: &'static str,
        native_type: String,
        pos: [f64; 3],
        vel: [f64; 3],
        rot: [f32; 2],
    },
    PendingRemoval(String),
    DestroyingVehicle(String),
}

impl RetainedDigestEntry {
    fn sort_key(&self) -> (u8, u32, &str) {
        match self {
            Self::OffLevel { id, kind, .. } => (0, *id, kind),
            Self::RemovedVehicle { id, kind, .. } => (1, *id, kind),
            Self::PendingRemoval(target) => (2, 0, target.as_str()),
            Self::DestroyingVehicle(target) => (3, 0, target.as_str()),
        }
    }
}

fn hash_retained(
    entries: &mut [RetainedDigestEntry],
    detail: bool,
    details: &mut String,
) -> (u64, u64) {
    entries.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    let mut group = hasher();
    for entry in entries.iter() {
        let mut one = hasher();
        match entry {
            RetainedDigestEntry::OffLevel {
                id,
                kind,
                native_type,
                pos,
                vel,
                rot,
                health_bits,
                removed,
                mount,
                vehicle_order,
                random,
            } => {
                0u8.hash(&mut one);
                id.hash(&mut one);
                kind.hash(&mut one);
                native_type.hash(&mut one);
                for v in *pos {
                    v.to_bits().hash(&mut one);
                }
                for v in *vel {
                    v.to_bits().hash(&mut one);
                }
                for v in *rot {
                    v.to_bits().hash(&mut one);
                }
                health_bits.hash(&mut one);
                removed.hash(&mut one);
                mount.hash(&mut one);
                vehicle_order.hash(&mut one);
                random.hash(&mut one);
                if detail {
                    details.push_str(&format!(
                        "  r off_level:{id} kind={kind} type={native_type} pos={pos:?} \
                         vel={vel:?} rot={rot:?} health={health_bits:?} removed={removed} \
                         mount={mount:?} order={vehicle_order} random={random:?}\n",
                    ));
                }
            }
            RetainedDigestEntry::RemovedVehicle {
                id,
                kind,
                native_type,
                pos,
                vel,
                rot,
            } => {
                1u8.hash(&mut one);
                id.hash(&mut one);
                kind.hash(&mut one);
                native_type.hash(&mut one);
                for v in *pos {
                    v.to_bits().hash(&mut one);
                }
                for v in *vel {
                    v.to_bits().hash(&mut one);
                }
                for v in *rot {
                    v.to_bits().hash(&mut one);
                }
                if detail {
                    details.push_str(&format!(
                        "  r removed_vehicle:{id} kind={kind} type={native_type} pos={pos:?} \
                         vel={vel:?} rot={rot:?}\n",
                    ));
                }
            }
            RetainedDigestEntry::PendingRemoval(target) => {
                2u8.hash(&mut one);
                target.hash(&mut one);
                if detail {
                    details.push_str(&format!("  r pending_removal:{target}\n"));
                }
            }
            RetainedDigestEntry::DestroyingVehicle(target) => {
                3u8.hash(&mut one);
                target.hash(&mut one);
                if detail {
                    details.push_str(&format!("  r destroying_vehicle:{target}\n"));
                }
            }
        }
        one.finish().hash(&mut group);
    }
    (entries.len() as u64, group.finish())
}

fn num(value: f64) -> serde_json::Value {
    serde_json::Number::from_f64(value).map_or(serde_json::Value::Null, serde_json::Value::Number)
}

/// A legacy random's state, as vanilla's LegacyRandomSource exposes it: the scrambled seed and the pending gaussian's bits.
fn random_json(random: &LegacyRandom) -> serde_json::Value {
    serde_json::json!({
        "cached_gaussian_bits": random.cached_gaussian().map(f64::to_bits),
        "state": random.state(),
    })
}

/// A saved UUID's four ints (`UUIDUtil.uuidFromIntArray`) as a UUID string.
fn uuid_string(words: [i32; 4]) -> String {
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

/// A block entity's saved payload without the `id`/`x`/`y`/`z` bookkeeping (vanilla's `saveWithoutMetadata`):
/// the type, and the payload as shared-dump JSON. `keepPacked` is Horizon's chunk-save bookkeeping, not state.
fn be_bookkeeping(tag: &horizon_core::nbt::Tag) -> (String, serde_json::Value) {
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
fn tag_json(tag: &horizon_core::nbt::Tag) -> serde_json::Value {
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
fn dump_ticks(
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

/// Every queued tick of `ticks`, in a fixed order.
fn sorted_ticks(ticks: &horizon_core::ticks::LevelTicks) -> Vec<(i64, u32, [i32; 3], i8, i64)> {
    let mut all: Vec<_> = ticks
        .all_queued()
        .map(|t| {
            (
                t.trigger_tick,
                t.kind.0,
                [t.pos.x, t.pos.y, t.pos.z],
                t.priority as i8,
                t.sub_tick_order,
            )
        })
        .collect();
    all.sort_unstable();
    all
}

#[cfg(test)]
mod tests {
    use super::{
        PlayerDigestEntry, RetainedDigestEntry, SeatDigestEntry, SeatSlotDigest, TapeReplay,
        TapeSegment, be_bookkeeping, hash_players, hash_retained, hash_seats, lcg_steps,
        parse_tape, tag_json, tape_divergence, tick0_unserved,
    };
    use horizon_client_core::who::Who;
    use horizon_core::nbt::{Compound, Tag};
    use horizon_core::random::{LegacyRandom, RandomSource as _};

    fn advanced(seed: i64, steps: usize) -> u64 {
        let mut random = LegacyRandom::new(seed);
        for _ in 0..steps {
            random.next_int();
        }
        random.state()
    }

    fn segment(from: u64, to: u64, steps: u64, cum_before: u64) -> TapeSegment {
        TapeSegment {
            from: Some((from, None)),
            to: (to, None),
            steps: Some(steps),
            cum_before: Some(cum_before),
        }
    }

    #[test]
    fn lcg_steps_counts_primitive_draws() {
        let start = LegacyRandom::new(42).state();
        assert_eq!(lcg_steps(start, start, 10), Some(0));
        assert_eq!(lcg_steps(start, advanced(42, 3), 10), Some(3));
        assert_eq!(lcg_steps(start, advanced(42, 3), 2), None);
        assert_eq!(lcg_steps(start, LegacyRandom::new(43).state(), 5), None);
    }

    #[test]
    fn tape_divergence_names_the_first_divergent_draw() {
        let start = LegacyRandom::new(42).state();
        let seg = segment(start, advanced(42, 5), 5, 100);
        // Horizon stopped two draws early: the first missing draw is index 100 + 3.
        assert!(tape_divergence(&seg, (advanced(42, 3), None)).contains("draw index 103"));
        // Horizon drew one extra: the first extra draw is index 100 + 5.
        assert!(tape_divergence(&seg, (advanced(42, 6), None)).contains("draw index 105"));
        // Same LCG walk, only the cached gaussian differs.
        let mut seg = seg;
        seg.to = (seg.to.0, Some(7));
        assert!(tape_divergence(&seg, (seg.to.0, None)).contains("cached gaussian differs"));
    }

    #[test]
    fn reseeded_segment_names_state_divergence_not_gaussian() {
        let start = LegacyRandom::new(42).state();
        // A reseeded segment: taped end state is 5 steps on, but its step count is unknown.
        let mut seg = segment(start, advanced(42, 5), 5, 100);
        seg.steps = None;
        // Horizon reached a different state in 3 steps: a state divergence, not a gaussian one.
        let text = tape_divergence(&seg, (advanced(42, 3), None));
        assert!(
            text.contains("horizon state after 3 primitive steps differs"),
            "{text}"
        );
        assert!(text.contains("reseeded"), "{text}");
        assert!(!text.contains("cached gaussian differs"), "{text}");
        // Same end state, only the cached gaussian differs: that is the gaussian divergence.
        let mut seg = seg;
        seg.to = (seg.to.0, Some(7));
        let text = tape_divergence(&seg, (seg.to.0, None));
        assert!(text.contains("cached gaussian differs"), "{text}");
        assert!(!text.contains("differs from the taped end state"), "{text}");
    }

    #[test]
    fn parse_tape_keys_segments_and_cumulates_steps() {
        let start = LegacyRandom::new(42).state();
        let mid = advanced(42, 2);
        let end = advanced(42, 5);
        let text = format!(
            "{{\"base_tick\":9,\"dimension\":\"minecraft:overworld\",\"type\":\"header\",\"version\":1}}\n\
             {{\"dimension\":\"minecraft:overworld\",\"from\":null,\"source\":\"level\",\"steps\":null,\"tick\":0,\"to\":{{\"cached_gaussian_bits\":null,\"state\":{start}}},\"type\":\"segment\",\"version\":1}}\n\
             {{\"dimension\":\"minecraft:overworld\",\"from\":{{\"cached_gaussian_bits\":null,\"state\":{start}}},\"source\":\"level\",\"steps\":2,\"tick\":1,\"to\":{{\"cached_gaussian_bits\":null,\"state\":{mid}}},\"type\":\"segment\",\"version\":1}}\n\
             {{\"dimension\":\"minecraft:overworld\",\"from\":{{\"cached_gaussian_bits\":null,\"state\":{mid}}},\"source\":\"level\",\"steps\":3,\"tick\":2,\"to\":{{\"cached_gaussian_bits\":9,\"state\":{end}}},\"type\":\"segment\",\"version\":1}}\n"
        );
        let tape = parse_tape(&text).unwrap();
        assert_eq!(tape.dimension, "minecraft:overworld");
        assert_eq!(tape.max_tick, 2);
        assert_eq!(tape.segments[&(1, "level".to_string())].steps, Some(2));
        assert_eq!(tape.segments[&(2, "level".to_string())].cum_before, Some(2));
        assert_eq!(tape.segments[&(2, "level".to_string())].to, (end, Some(9)));
        assert!(parse_tape("{\"version\":2}\n").is_err());
        let two_dims = format!(
            "{text}{{\"dimension\":\"minecraft:the_nether\",\"from\":null,\"source\":\"level\",\"steps\":null,\"tick\":0,\"to\":{{\"cached_gaussian_bits\":null,\"state\":{start}}},\"type\":\"segment\",\"version\":1}}\n"
        );
        assert!(
            parse_tape(&two_dims)
                .unwrap_err()
                .contains("one dimension per tape")
        );
        // A state above the 48-bit maximum is rejected, not masked by restore.
        let too_big = format!(
            "{{\"dimension\":\"minecraft:overworld\",\"from\":null,\"source\":\"level\",\"steps\":null,\"tick\":0,\"to\":{{\"cached_gaussian_bits\":null,\"state\":{}}},\"type\":\"segment\",\"version\":1}}\n",
            1u64 << 48
        );
        assert!(
            parse_tape(&too_big).unwrap_err().contains("48-bit"),
            "{}",
            parse_tape(&too_big).unwrap_err()
        );
    }

    #[test]
    fn tick0_unserved_names_sources_the_load_did_not_restore() {
        let start = LegacyRandom::new(42).state();
        let mut tape = TapeReplay {
            dimension: "minecraft:overworld".to_string(),
            base: 0,
            segments: [
                ((0, "level".to_string()), segment(start, start, 0, 0)),
                ((0, "entity:a".to_string()), segment(start, start, 0, 0)),
                ((0, "entity:b".to_string()), segment(start, start, 0, 0)),
                ((0, "entity:c".to_string()), segment(start, start, 0, 0)),
                ((1, "entity:d".to_string()), segment(start, start, 0, 0)),
            ]
            .into_iter()
            .collect(),
            sources: Default::default(),
            max_tick: 1,
            last_processed: 0,
            exhausted_recorded: false,
            missing_uuid_recorded: false,
            mismatches: Vec::new(),
            unavailable: Vec::new(),
            unavailable_recorded: Default::default(),
        };
        tape.sources = tape.segments.keys().map(|(_, s)| s.clone()).collect();
        let restored: std::collections::HashSet<String> =
            ["level".to_string(), "entity:a".to_string()]
                .into_iter()
                .collect();
        let no_random: std::collections::HashSet<String> =
            ["entity:b".to_string()].into_iter().collect();
        let unserved = tick0_unserved(&tape, &restored, &no_random);
        // entity:b keeps no own random and entity:c is not held; the tick-1 source is not tick 0's.
        assert_eq!(unserved.len(), 2, "{unserved:?}");
        assert!(unserved[0].1.contains("source=entity:b"), "{unserved:?}");
        assert!(unserved[0].1.contains("no own random"), "{unserved:?}");
        assert!(unserved[1].1.contains("source=entity:c"), "{unserved:?}");
        assert!(
            unserved[1].1.contains("holds no such source"),
            "{unserved:?}"
        );
    }

    fn sample_player(uuid: u128, name: &str, vehicle: Option<u32>) -> PlayerDigestEntry {
        PlayerDigestEntry {
            sort_key: (1, uuid, uuid as i32, 1),
            label: format!("guest:{uuid:032x}"),
            name: name.to_owned(),
            entity_id: uuid as i32,
            placed: true,
            dead: false,
            death_time: 0,
            game_mode: 0,
            ticks: 10,
            pos: [1.0, 64.0, 2.0],
            vel: [0.0, 0.0, 0.0],
            rot: [90.0, 0.0, 90.0],
            on_ground: true,
            is_passenger: vehicle.is_some(),
            flags: 0,
            fire_ticks: -20,
            air: 300,
            fall_distance: 0.0,
            health: 20.0,
            absorption: 0.0,
            food: 20,
            saturation: 5.0,
            xp_level: 0,
            xp_total: 0,
            score: 0,
            vehicle,
            vehicle_order: 1,
            random: Some((42, None)),
        }
    }

    #[test]
    fn players_digest_is_order_independent_and_localizes_changes() {
        let mut a = vec![
            sample_player(2, "Bob0", None),
            sample_player(1, "Alice0", Some(10)),
        ];
        let mut b = vec![
            sample_player(1, "Alice0", Some(10)),
            sample_player(2, "Bob0", None),
        ];
        let (mut det_a, mut det_b) = (String::new(), String::new());
        assert_eq!(
            hash_players(&mut a, true, &mut det_a),
            hash_players(&mut b, true, &mut det_b)
        );
        assert_eq!(det_a, det_b);
        assert!(det_a.contains("  p guest:00000000000000000000000000000001 "));

        // Changing one player's ticks changes the hash and only that player's detail line.
        b[1].ticks = 11;
        let mut det_changed = String::new();
        let before = hash_players(&mut a, false, &mut String::new());
        let after = hash_players(&mut b, true, &mut det_changed);
        assert_ne!(before, after);
        let lines_a: Vec<&str> = det_a.lines().collect();
        let lines_c: Vec<&str> = det_changed.lines().collect();
        assert_eq!(lines_a[0], lines_c[0]);
        assert_ne!(lines_a[1], lines_c[1]);
        assert!(lines_c[1].contains("ticks=11"));
    }

    #[test]
    fn seats_digest_is_order_independent_and_localizes_seat_and_owner_changes() {
        let make = |owner_vehicle: Option<u32>, seat_order: i64| {
            vec![
                SeatDigestEntry::ProjectileOwner {
                    id: 50,
                    owner: Some(Who::Player),
                    owner_vehicle,
                    owner_uuid: None,
                    guest: Some(1),
                },
                SeatDigestEntry::PlayerSeat {
                    player: "guest:00000000000000000000000000000001".to_owned(),
                    vehicle: 20,
                    order: seat_order,
                },
                SeatDigestEntry::PassengerSlots {
                    vehicle: 20,
                    slots: vec![SeatSlotDigest::Live(30), SeatSlotDigest::Saved(0x1234)],
                },
                SeatDigestEntry::MobSeat {
                    id: 30,
                    mount: Some(20),
                    order: 1,
                    rider: None,
                },
                SeatDigestEntry::MobOwner {
                    id: 30,
                    owner: [1, 2, 3, 4],
                },
            ]
        };
        let mut a = make(Some(20), 2);
        let mut b = make(Some(20), 2);
        b.reverse();
        let (mut det_a, mut det_b) = (String::new(), String::new());
        assert_eq!(
            hash_seats(&mut a, true, &mut det_a),
            hash_seats(&mut b, true, &mut det_b)
        );
        assert_eq!(det_a, det_b);

        let mut changed_order = make(Some(20), 1);
        assert_ne!(
            hash_seats(&mut a, false, &mut String::new()),
            hash_seats(&mut changed_order, false, &mut String::new())
        );
        let mut changed_owner = make(Some(21), 2);
        let mut det_owner = String::new();
        assert_ne!(
            hash_seats(&mut a, false, &mut String::new()),
            hash_seats(&mut changed_owner, true, &mut det_owner)
        );
        assert!(det_owner.contains("s proj_owner:50"));
        assert!(det_owner.contains("owner_vehicle=Some(21)"));

        // A retained/live mob owner change (the MobOwner entry the collector
        // builds from `mobs` and from `persist.off_level`) must also diverge.
        let mut changed_mob_owner = make(Some(20), 2);
        for entry in changed_mob_owner.iter_mut() {
            if let SeatDigestEntry::MobOwner { owner, .. } = entry {
                *owner = [5, 6, 7, 8];
            }
        }
        let mut det_mob_owner = String::new();
        assert_ne!(
            hash_seats(&mut a, false, &mut String::new()),
            hash_seats(&mut changed_mob_owner, true, &mut det_mob_owner)
        );
        assert!(det_mob_owner.contains("s mob_owner:30"));
    }

    #[test]
    fn retained_digest_is_order_independent_and_detects_off_level_changes() {
        let make = |removed: bool| {
            vec![
                RetainedDigestEntry::PendingRemoval("Mob(9)".to_owned()),
                RetainedDigestEntry::RemovedVehicle {
                    id: 7,
                    kind: "boat",
                    native_type: "minecraft:oak_boat".to_owned(),
                    pos: [3.0, 64.0, 4.0],
                    vel: [0.0; 3],
                    rot: [0.0; 2],
                },
                RetainedDigestEntry::OffLevel {
                    id: 8,
                    kind: "mob",
                    native_type: "minecraft:zombie".to_owned(),
                    pos: [3.0, 64.5, 4.0],
                    vel: [0.0; 3],
                    rot: [0.0; 2],
                    health_bits: Some(u64::from(20.0f32.to_bits())),
                    removed,
                    mount: Some(7),
                    vehicle_order: 1,
                    random: Some((99, None)),
                },
            ]
        };
        let mut a = make(false);
        let mut b = make(false);
        b.reverse();
        let (mut det_a, mut det_b) = (String::new(), String::new());
        assert_eq!(
            hash_retained(&mut a, true, &mut det_a),
            hash_retained(&mut b, true, &mut det_b)
        );
        assert_eq!(det_a, det_b);

        let mut changed = make(true);
        let mut det_c = String::new();
        assert_ne!(
            hash_retained(&mut a, false, &mut String::new()),
            hash_retained(&mut changed, true, &mut det_c)
        );
        assert!(det_c.contains("r off_level:8"));
        assert!(det_c.contains("removed=true"));
    }

    #[test]
    fn tag_json_keeps_each_numeric_type() {
        let tag = Tag::Compound(Compound::from_iter([
            ("b".into(), Tag::Byte(-2)),
            ("s".into(), Tag::Short(300)),
            ("i".into(), Tag::Int(-70000)),
            ("l".into(), Tag::Long(5_000_000_000)),
            ("f".into(), Tag::Float(1.5f32.to_bits())),
            ("d".into(), Tag::Double(2.5f64.to_bits())),
            ("nan".into(), Tag::Double(f64::NAN.to_bits())),
            ("text".into(), Tag::String("stone".into())),
            ("list".into(), Tag::List(vec![Tag::Int(1), Tag::Int(2)])),
            ("bytes".into(), Tag::ByteArray(vec![1, 0xff])),
            ("ints".into(), Tag::IntArray(vec![3])),
            ("longs".into(), Tag::LongArray(vec![4])),
        ]));
        assert_eq!(
            serde_json::to_string(&tag_json(&tag)).unwrap(),
            "{\"$c\":{\"b\":{\"$b\":-2},\"bytes\":{\"$ba\":[1,-1]},\"d\":{\"$d\":2.5},\"f\":{\"$f\":1.5},\
             \"i\":{\"$i\":-70000},\"ints\":{\"$ia\":[3]},\"l\":{\"$l\":5000000000},\"list\":{\"$list\":[{\"$i\":1},{\"$i\":2}]},\
             \"longs\":{\"$la\":[4]},\"nan\":{\"$d\":null},\"s\":{\"$s\":300},\"text\":{\"$str\":\"stone\"}}}"
        );
    }

    #[test]
    fn block_entity_bookkeeping_is_stripped() {
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:chest".into())),
            ("x", Tag::Int(1)),
            ("y", Tag::Int(2)),
            ("z", Tag::Int(3)),
            ("keepPacked", Tag::Byte(0)),
            ("Items", Tag::List(vec![])),
        ]);
        let (id, data) = be_bookkeeping(&tag);
        assert_eq!(id, "minecraft:chest");
        assert_eq!(
            serde_json::to_string(&data).unwrap(),
            "{\"$c\":{\"Items\":{\"$list\":[]}}}"
        );
    }
}
