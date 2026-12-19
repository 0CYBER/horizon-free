//! Stable binary payloads inside the CRC-framed storage files.
use super::{BATCH_VERSION, Batch, RecordKind, VERSION, invalid};
use crate::ledger::{
    ActiveEntry, LocationKey, PendingCollision, PlaceKey, SealedState, State, VehicleCounts,
    WatchedCounts,
};
use crate::shards::Shards;
use horizon_core::provenance::{Actor, Cause, Destroy, MintSource, Minted, StackId};
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::Arc,
};

/// A snapshot's format: 1 wrote each place's watched totals with their item names, 2 indexes
/// them into a table of item names and one of distinct totals (see [`snapshot`]). Both read.
pub(super) const SNAPSHOT_VERSION: u8 = 2;

#[derive(Default)]
struct Encode(Vec<u8>);
struct Decode<'a>(&'a [u8]);

macro_rules! integer {
    ($ty:ident) => {
        impl Encode {
            fn $ty(&mut self, n: $ty) {
                self.0.extend_from_slice(&n.to_le_bytes());
            }
        }

        impl Decode<'_> {
            fn $ty(&mut self) -> io::Result<$ty> {
                Ok(<$ty>::from_le_bytes(
                    self.take(size_of::<$ty>())?.try_into().unwrap(),
                ))
            }
        }
    };
}

integer!(u8);
integer!(u16);
integer!(u32);
integer!(u64);
integer!(u128);
integer!(i32);

impl Encode {
    fn len(&mut self, len: usize) -> io::Result<()> {
        self.u32(
            u32::try_from(len).map_err(|_| invalid("anti-dupe storage collection is too large"))?,
        );
        Ok(())
    }

    fn string(&mut self, string: &str) -> io::Result<()> {
        self.len(string.len())?;
        self.0.extend_from_slice(string.as_bytes());
        Ok(())
    }

    fn loc(&mut self, loc: LocationKey) {
        match loc {
            LocationKey::PlayerSlot(player, slot) => {
                self.u8(0);
                self.u128(player);
                self.u16(slot);
            }
            LocationKey::EnderChest(player, slot) => {
                self.u8(1);
                self.u128(player);
                self.u16(slot);
            }
            LocationKey::Block(dim, pos, slot) => {
                self.u8(2);
                self.u32(dim);
                for point in pos {
                    self.i32(point);
                }
                self.u16(slot);
            }
            LocationKey::Entity(uuid, slot) => {
                self.u8(3);
                self.u128(uuid);
                self.u16(slot);
            }
            LocationKey::Nested(parent, index) => {
                self.u8(4);
                self.u64(parent);
                self.u16(index);
            }
        }
    }

    fn place(&mut self, place: &PlaceKey) -> io::Result<()> {
        match place {
            PlaceKey::Player(player) => {
                self.u8(0);
                self.u128(*player);
            }
            PlaceKey::Chunk(dim, x, z) | PlaceKey::EntityChunk(dim, x, z) => {
                self.u8(if matches!(place, PlaceKey::Chunk(..)) {
                    1
                } else {
                    2
                });
                self.u32(*dim);
                self.i32(*x);
                self.i32(*z);
            }
            PlaceKey::Mod(name) => {
                self.u8(3);
                self.string(name)?;
            }
            PlaceKey::Entity(uuid) => {
                self.u8(4);
                self.u128(*uuid);
            }
            PlaceKey::Nested(parent) => {
                self.u8(5);
                self.u64(*parent);
            }
        }
        Ok(())
    }

    fn actor(&mut self, actor: Option<Actor>) -> io::Result<()> {
        match actor {
            None => self.u8(0),
            Some(Actor::Server) => self.u8(1),
            Some(Actor::Mod) => self.u8(2),
            Some(Actor::Player { uuid, creative, op }) => {
                self.u8(3);
                self.u128(uuid);
                self.u8(creative.into());
                self.u8(op);
            }
            Some(Actor::Command { by: None }) => self.u8(4),
            Some(Actor::Command { by: Some(uuid) }) => {
                self.u8(5);
                self.u128(uuid);
            }
            _ => return Err(invalid("unsupported anti-dupe actor")),
        }
        Ok(())
    }

    fn source(&mut self, source: MintSource) -> io::Result<()> {
        self.u8(match source {
            MintSource::Unattributed => 0,
            MintSource::Adopted => 1,
            MintSource::Creative => 2,
            MintSource::Command => 3,
            MintSource::Copy => 4,
            MintSource::Mod => 5,
            MintSource::Menu(_) => 6,
            MintSource::BlockBreak => 7,
            MintSource::Craft => 8,
            MintSource::Smelt => 9,
            MintSource::MobDrop => 10,
            MintSource::LootChest => 11,
            MintSource::Trade => 12,
            MintSource::Fishing => 13,
            _ => return Err(invalid("unsupported anti-dupe mint source")),
        });
        if let MintSource::Menu(menu) = source {
            self.i32(menu);
        }
        Ok(())
    }

    fn minted(&mut self, m: &Minted) -> io::Result<()> {
        self.u64(m.tick);
        self.u64(m.id.raw());
        self.string(&m.item)?;
        self.u32(m.count);
        self.source(m.source)?;
        self.actor(Some(m.actor))?;
        self.loc(
            LocationKey::from_location(m.at).ok_or_else(|| invalid("unsupported mint location"))?,
        );
        Ok(())
    }

    fn cause(&mut self, cause: Option<Cause>) -> io::Result<()> {
        let tag = match cause {
            None => 0,
            Some(Cause::Click { .. }) => 1,
            Some(Cause::CreativeSlot) => 2,
            Some(Cause::Pickup) => 3,
            Some(Cause::Drop) => 4,
            Some(Cause::Command) => 5,
            Some(Cause::ModWrite) => 6,
            Some(Cause::Destroy(_)) => 7,
            Some(Cause::Place) => 8,
            Some(Cause::Tick) => 9,
            _ => return Err(invalid("unsupported anti-dupe cause")),
        };
        self.u8(tag);
        match cause {
            Some(Cause::Click { menu, mode }) => {
                self.i32(menu);
                self.u8(mode);
            }
            Some(Cause::Destroy(reason)) => self.u8(match reason {
                Destroy::Despawn => 0,
                Destroy::Burn => 1,
                Destroy::Void => 2,
                Destroy::Damage => 3,
                Destroy::Explosion => 4,
                Destroy::Used => 5,
                Destroy::Broke => 6,
                Destroy::Command => 7,
                _ => return Err(invalid("unsupported anti-dupe destruction")),
            }),
            _ => {}
        }
        Ok(())
    }

    fn entry(&mut self, entry: &ActiveEntry) -> io::Result<()> {
        self.u32(entry.count);
        self.loc(entry.home);
        let derived = entry.home.place() == entry.place;
        let flags = u8::from(!derived)
            | (u8::from(entry.parent != 0) << 1)
            | (u8::from(entry.missing_since_tick.is_some()) << 2);
        self.u8(flags);
        if !derived {
            self.place(&entry.place)?;
        }
        if entry.parent != 0 {
            self.u64(entry.parent);
        }
        if let Some(tick) = entry.missing_since_tick {
            self.u64(tick);
        }
        Ok(())
    }

    fn ids(&mut self, ids: &HashSet<u64>) -> io::Result<()> {
        self.len(ids.len())?;
        for id in ids {
            self.u64(*id);
        }
        Ok(())
    }

    fn watched(&mut self, counts: &WatchedCounts, vehicles: &VehicleCounts) -> io::Result<()> {
        self.counts(counts)?;
        self.len(vehicles.len())?;
        for (&uuid, counts) in vehicles {
            self.u128(uuid);
            self.counts(counts)?;
        }
        Ok(())
    }

    /// The version 1 watched section: each place's totals with their item names.
    fn watched_places_v1(
        &mut self,
        places: &[(&PlaceKey, &Arc<WatchedCounts>, &VehicleCounts)],
    ) -> io::Result<()> {
        self.len(places.len())?;
        for &(place, counts, vehicles) in places {
            self.place(place)?;
            self.watched(counts, vehicles)?;
        }
        Ok(())
    }

    fn counts(&mut self, counts: &WatchedCounts) -> io::Result<()> {
        self.len(counts.len())?;
        for (item, &count) in counts {
            self.string(item)?;
            self.u64(count);
        }
        Ok(())
    }

    fn sight(&mut self, sight: &PendingCollision) -> io::Result<()> {
        self.string(&sight.candidate.item)?;
        self.entry(&sight.candidate)?;
        self.actor(sight.actor)
    }
}

impl<'a> Decode<'a> {
    fn watched(&mut self) -> io::Result<(WatchedCounts, VehicleCounts)> {
        let counts = self.counts()?;
        let vehicles = (0..self.count(20)?)
            .map(|_| Ok((self.u128()?, self.counts()?)))
            .collect::<io::Result<_>>()?;
        Ok((counts, vehicles))
    }

    fn counts(&mut self) -> io::Result<WatchedCounts> {
        (0..self.count(12)?)
            .map(|_| Ok((self.string()?, self.u64()?)))
            .collect()
    }

    /// [`Self::counts`] with each item name allocated once for the whole snapshot.
    fn counts_named(&mut self, names: &mut HashSet<Arc<str>>) -> io::Result<WatchedCounts> {
        (0..self.count(12)?)
            .map(|_| {
                let len = self.count(1)?;
                let text = std::str::from_utf8(self.take(len)?).map_err(invalid_utf8)?;
                let name = match names.get(text) {
                    Some(name) => name.clone(),
                    None => {
                        let name = Arc::<str>::from(text);
                        names.insert(name.clone());
                        name
                    }
                };
                Ok((name, self.u64()?))
            })
            .collect()
    }

    /// A version 1 snapshot's watched section, into the places it names.
    fn watched_places_v1(&mut self, state: &mut State) -> io::Result<()> {
        let mut names = HashSet::new();
        for _ in 0..self.count(9)? {
            let place = self.place()?;
            let counts = self.counts_named(&mut names)?;
            let vehicles = (0..self.count(20)?)
                .map(|_| Ok((self.u128()?, self.counts_named(&mut names)?)))
                .collect::<io::Result<_>>()?;
            let counts = state.share(Arc::new(counts));
            let saved = (state.sealed_places.get_mut(&place))
                .ok_or_else(|| invalid("watched totals refer to an unknown place"))?;
            saved.watched = Some(counts);
            saved.vehicles = vehicles;
        }
        Ok(())
    }

    /// A version 2 snapshot's watched section (see `WatchedRows`).
    fn watched_places(&mut self, state: &mut State) -> io::Result<()> {
        let names = (0..self.count(4)?)
            .map(|_| self.string())
            .collect::<io::Result<Vec<_>>>()?;
        let mut maps = Vec::new();
        for _ in 0..self.count(4)? {
            let mut counts = WatchedCounts::new();
            for _ in 0..self.count(12)? {
                let name = (names.get(self.u32()? as usize))
                    .ok_or_else(|| invalid("watched totals name an unknown item"))?;
                counts.insert(name.clone(), self.u64()?);
            }
            maps.push(state.share(Arc::new(counts)));
        }
        let map = |at: u32| {
            maps.get(at as usize)
                .ok_or_else(|| invalid("watched totals index is out of bounds"))
        };
        for _ in 0..self.count(9)? {
            let place = self.place()?;
            let counts = map(self.u32()?)?.clone();
            let vehicles = (0..self.count(20)?)
                .map(|_| Ok((self.u128()?, WatchedCounts::clone(map(self.u32()?)?))))
                .collect::<io::Result<_>>()?;
            let saved = (state.sealed_places.get_mut(&place))
                .ok_or_else(|| invalid("watched totals refer to an unknown place"))?;
            saved.watched = Some(counts);
            saved.vehicles = vehicles;
        }
        Ok(())
    }

    fn take(&mut self, len: usize) -> io::Result<&'a [u8]> {
        let (result, rest) = self
            .0
            .split_at_checked(len)
            .ok_or_else(|| invalid("truncated anti-dupe payload"))?;
        self.0 = rest;
        Ok(result)
    }

    fn count(&mut self, min_bytes: usize) -> io::Result<usize> {
        let count = self.u32()? as usize;
        if count > self.0.len() / min_bytes {
            return Err(invalid("anti-dupe collection exceeds remaining payload"));
        }
        Ok(count)
    }

    fn done(self) -> io::Result<()> {
        if !self.0.is_empty() {
            return Err(invalid("extra bytes in anti-dupe payload"));
        }
        Ok(())
    }

    fn bool(&mut self) -> io::Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(invalid("invalid anti-dupe boolean")),
        }
    }

    fn string(&mut self) -> io::Result<Arc<str>> {
        let len = self.count(1)?;
        let text = std::str::from_utf8(self.take(len)?).map_err(invalid_utf8)?;
        Ok(Arc::from(text))
    }

    fn loc(&mut self) -> io::Result<LocationKey> {
        Ok(match self.u8()? {
            0 => LocationKey::PlayerSlot(self.u128()?, self.u16()?),
            1 => LocationKey::EnderChest(self.u128()?, self.u16()?),
            2 => LocationKey::Block(
                self.u32()?,
                [self.i32()?, self.i32()?, self.i32()?],
                self.u16()?,
            ),
            3 => LocationKey::Entity(self.u128()?, self.u16()?),
            4 => LocationKey::Nested(self.u64()?, self.u16()?),
            _ => return Err(invalid("unsupported anti-dupe location")),
        })
    }

    fn place(&mut self) -> io::Result<PlaceKey> {
        Ok(match self.u8()? {
            0 => PlaceKey::Player(self.u128()?),
            1 => PlaceKey::Chunk(self.u32()?, self.i32()?, self.i32()?),
            2 => PlaceKey::EntityChunk(self.u32()?, self.i32()?, self.i32()?),
            3 => PlaceKey::Mod(self.string()?),
            4 => PlaceKey::Entity(self.u128()?),
            5 => PlaceKey::Nested(self.u64()?),
            _ => return Err(invalid("unsupported anti-dupe place")),
        })
    }

    fn actor(&mut self) -> io::Result<Option<Actor>> {
        Ok(Some(match self.u8()? {
            0 => return Ok(None),
            1 => Actor::Server,
            2 => Actor::Mod,
            3 => Actor::Player {
                uuid: self.u128()?,
                creative: self.bool()?,
                op: self.u8()?,
            },
            4 => Actor::Command { by: None },
            5 => Actor::Command {
                by: Some(self.u128()?),
            },
            _ => return Err(invalid("unsupported anti-dupe actor")),
        }))
    }

    fn source(&mut self) -> io::Result<MintSource> {
        Ok(match self.u8()? {
            0 => MintSource::Unattributed,
            1 => MintSource::Adopted,
            2 => MintSource::Creative,
            3 => MintSource::Command,
            4 => MintSource::Copy,
            5 => MintSource::Mod,
            6 => MintSource::Menu(self.i32()?),
            7 => MintSource::BlockBreak,
            8 => MintSource::Craft,
            9 => MintSource::Smelt,
            10 => MintSource::MobDrop,
            11 => MintSource::LootChest,
            12 => MintSource::Trade,
            13 => MintSource::Fishing,
            _ => return Err(invalid("unsupported anti-dupe mint source")),
        })
    }

    fn minted(&mut self) -> io::Result<Minted> {
        Ok(Minted {
            tick: self.u64()?,
            id: StackId::from_raw(self.u64()?),
            item: self.string()?,
            count: self.u32()?,
            source: self.source()?,
            actor: self.actor()?.ok_or_else(|| invalid("missing mint actor"))?,
            at: self.loc()?.location(),
        })
    }

    fn cause(&mut self) -> io::Result<Option<Cause>> {
        Ok(Some(match self.u8()? {
            0 => return Ok(None),
            1 => Cause::Click {
                menu: self.i32()?,
                mode: self.u8()?,
            },
            2 => Cause::CreativeSlot,
            3 => Cause::Pickup,
            4 => Cause::Drop,
            5 => Cause::Command,
            6 => Cause::ModWrite,
            7 => Cause::Destroy(match self.u8()? {
                0 => Destroy::Despawn,
                1 => Destroy::Burn,
                2 => Destroy::Void,
                3 => Destroy::Damage,
                4 => Destroy::Explosion,
                5 => Destroy::Used,
                6 => Destroy::Broke,
                7 => Destroy::Command,
                _ => return Err(invalid("unsupported anti-dupe destruction")),
            }),
            8 => Cause::Place,
            9 => Cause::Tick,
            _ => return Err(invalid("unsupported anti-dupe cause")),
        }))
    }

    fn entry(&mut self, item: Arc<str>) -> io::Result<ActiveEntry> {
        let count = self.u32()?;
        let home = self.loc()?;
        let flags = self.u8()?;
        if flags & !7 != 0 {
            return Err(invalid("unsupported anti-dupe entry flags"));
        }
        Ok(ActiveEntry {
            item,
            count,
            home,
            place: if flags & 1 == 0 {
                home.place()
            } else {
                self.place()?
            },
            parent: if flags & 2 == 0 { 0 } else { self.u64()? },
            missing_since_tick: if flags & 4 == 0 {
                None
            } else {
                Some(self.u64()?)
            },
        })
    }

    fn inline_entry(&mut self) -> io::Result<ActiveEntry> {
        let item = self.string()?;
        self.entry(item)
    }

    fn ids(&mut self) -> io::Result<HashSet<u64>> {
        let count = self.count(8)?;
        (0..count).map(|_| self.u64()).collect()
    }

    fn sight(&mut self) -> io::Result<PendingCollision> {
        Ok(PendingCollision {
            candidate: self.inline_entry()?,
            actor: self.actor()?,
            live: false,
        })
    }
}

fn invalid_utf8(err: std::str::Utf8Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, err)
}

pub(super) fn marker(generation: u64) -> Vec<u8> {
    let mut writer = Encode(vec![255]);
    writer.u64(generation);
    writer.0
}

pub(super) fn read_marker(bytes: &[u8]) -> io::Result<u64> {
    let mut reader = Decode(bytes);
    if reader.u8()? != 255 {
        return Err(invalid("missing anti-dupe WAL generation marker"));
    }
    let generation = reader.u64()?;
    reader.done()?;
    Ok(generation)
}

fn encode_record(out: &mut Encode, record: &RecordKind) -> io::Result<()> {
    match record {
        RecordKind::Taint(id) | RecordKind::Release(id) => {
            out.u8(if matches!(record, RecordKind::Taint(_)) {
                13
            } else {
                14
            });
            out.u64(*id);
        }
        RecordKind::Minted(minted) => {
            out.u8(12);
            out.minted(minted)?;
        }
        RecordKind::Mint {
            id,
            entry,
            source,
            actor,
        }
        | RecordKind::Split {
            id,
            entry,
            source,
            actor,
        } => {
            out.u8(u8::from(matches!(record, RecordKind::Split { .. })));
            out.u64(*id);
            out.string(&entry.item)?;
            out.entry(entry)?;
            out.source(*source)?;
            out.actor(*actor)?;
        }
        RecordKind::Merge { id, into } => {
            out.u8(2);
            out.u64(*id);
            out.u64(*into);
        }
        RecordKind::Move { id, entry } => {
            out.u8(3);
            out.u64(*id);
            out.string(&entry.item)?;
            out.entry(entry)?;
        }
        RecordKind::Consume { id } => {
            out.u8(4);
            out.u64(*id);
        }
        RecordKind::Load {
            place,
            ids,
            unloaded,
        } => {
            out.u8(5);
            out.place(place)?;
            out.ids(ids)?;
            out.u8((*unloaded).into());
        }
        RecordKind::Seal {
            place,
            ids,
            watched,
            vehicles,
        } => {
            out.u8(if watched.is_some() { 11 } else { 6 });
            out.place(place)?;
            out.ids(ids)?;
            if let Some(counts) = watched {
                out.watched(counts, vehicles)?;
            }
        }
        RecordKind::Retire { id } => {
            out.u8(7);
            out.u64(*id);
        }
        RecordKind::Pending { id, sight } => {
            out.u8(8);
            out.u64(*id);
            out.sight(sight)?;
        }
        RecordKind::ClearPending { id } => {
            out.u8(9);
            out.u64(*id);
        }
        RecordKind::ClearCandidate { id, place } => {
            out.u8(10);
            out.u64(*id);
            out.place(place)?;
        }
    }
    Ok(())
}

pub(super) fn read_record(bytes: &[u8]) -> io::Result<(u64, RecordKind)> {
    let mut reader = Decode(bytes);
    let tick = reader.u64()?;
    let _wall_ms = reader.u64()?;
    let record = decode_record(&mut reader)?;
    reader.done()?;
    Ok((tick, record))
}

fn decode_record(reader: &mut Decode<'_>) -> io::Result<RecordKind> {
    let tag = reader.u8()?;
    let record = match tag {
        0 | 1 => {
            let id = reader.u64()?;
            let entry = reader.inline_entry()?;
            let source = reader.source()?;
            let actor = reader.actor()?;
            if tag == 0 {
                RecordKind::Mint {
                    id,
                    entry,
                    source,
                    actor,
                }
            } else {
                RecordKind::Split {
                    id,
                    entry,
                    source,
                    actor,
                }
            }
        }
        2 => RecordKind::Merge {
            id: reader.u64()?,
            into: reader.u64()?,
        },
        3 => RecordKind::Move {
            id: reader.u64()?,
            entry: reader.inline_entry()?,
        },
        4 => RecordKind::Consume { id: reader.u64()? },
        5 => RecordKind::Load {
            place: reader.place()?,
            ids: reader.ids()?,
            unloaded: reader.bool()?,
        },
        6 | 11 => {
            let place = reader.place()?;
            let ids = reader.ids()?;
            let (watched, vehicles) = if tag == 11 {
                let (counts, vehicles) = reader.watched()?;
                (Some(Arc::new(counts)), vehicles)
            } else {
                (None, VehicleCounts::new())
            };
            RecordKind::Seal {
                place,
                ids,
                watched,
                vehicles,
            }
        }
        12 => RecordKind::Minted(reader.minted()?),
        13 => RecordKind::Taint(reader.u64()?),
        14 => RecordKind::Release(reader.u64()?),
        7 => RecordKind::Retire { id: reader.u64()? },
        8 => RecordKind::Pending {
            id: reader.u64()?,
            sight: reader.sight()?,
        },
        9 => RecordKind::ClearPending { id: reader.u64()? },
        10 => RecordKind::ClearCandidate {
            id: reader.u64()?,
            place: reader.place()?,
        },
        _ => return Err(invalid("unsupported anti-dupe WAL record")),
    };
    Ok(record)
}

pub(super) fn batch(batch: Batch, wall_ms: u64, records: &[RecordKind]) -> io::Result<Vec<u8>> {
    let mut out = Encode(Vec::new());
    out.u64(batch.tick);
    out.u64(wall_ms);
    out.actor(batch.actor)?;
    out.cause(batch.cause)?;
    out.source(batch.mint)?;
    out.len(records.len())?;
    for record in records {
        encode_record(&mut out, record)?;
    }
    Ok(out.0)
}

pub(super) fn read_batch(version: u8, bytes: &[u8]) -> io::Result<(Batch, Vec<RecordKind>)> {
    let mut input = Decode(bytes);
    let tick = input.u64()?;
    let _wall_ms = input.u64()?;
    let mut batch = Batch::census(tick);
    if version == BATCH_VERSION {
        batch.actor = input.actor()?;
        batch.cause = input.cause()?;
        batch.mint = input.source()?;
    }
    let count = input.count(9)?;
    let records = (0..count)
        .map(|_| decode_record(&mut input))
        .collect::<io::Result<Vec<_>>>()?;
    input.done()?;
    Ok((batch, records))
}

/// Version 2 puts the dictionaries before their rows. Encode each row while its place
/// is hot, so the writer never walks millions of sealed places a second time.
#[derive(Default)]
struct WatchedRows<'a> {
    rows: Encode,
    len: usize,
    maps: Vec<&'a WatchedCounts>,
    by_value: HashMap<&'a WatchedCounts, u32>,
    by_ptr: HashMap<*const WatchedCounts, u32>,
    last: Option<(&'a Arc<WatchedCounts>, u32)>,
}

impl<'a> WatchedRows<'a> {
    fn index(&mut self, counts: &'a WatchedCounts) -> io::Result<u32> {
        if let Some(&at) = self.by_value.get(counts) {
            return Ok(at);
        }
        let at = u32::try_from(self.maps.len())
            .map_err(|_| invalid("anti-dupe storage collection is too large"))?;
        self.maps.push(counts);
        self.by_value.insert(counts, at);
        Ok(at)
    }

    fn push(
        &mut self,
        place_bytes: &[u8],
        counts: &'a Arc<WatchedCounts>,
        vehicles: &'a VehicleCounts,
    ) -> io::Result<()> {
        // Almost all consecutive places share the same all-zero map.
        let at = match self.last {
            Some((previous, at)) if Arc::ptr_eq(previous, counts) => at,
            _ => {
                // The input Arcs stay borrowed for 'a, so their addresses cannot be reused.
                let ptr = Arc::as_ptr(counts);
                let at = if let Some(&at) = self.by_ptr.get(&ptr) {
                    at
                } else {
                    let at = self.index(counts)?;
                    self.by_ptr.insert(ptr, at);
                    at
                };
                self.last = Some((counts, at));
                at
            }
        };
        self.len += 1;
        self.rows.0.extend_from_slice(place_bytes);
        self.rows.u32(at);
        self.rows.len(vehicles.len())?;
        for (&uuid, totals) in vehicles {
            let at = self.index(totals)?;
            self.rows.u128(uuid);
            self.rows.u32(at);
        }
        Ok(())
    }

    fn write(self, out: &mut Encode) -> io::Result<()> {
        let mut names = HashMap::<&str, u32>::new();
        let mut name_list = Vec::<&str>::new();
        for counts in &self.maps {
            for item in counts.keys() {
                if !names.contains_key(&**item) {
                    names.insert(item, name_list.len() as u32);
                    name_list.push(item);
                }
            }
        }
        out.len(name_list.len())?;
        for name in name_list {
            out.string(name)?;
        }
        out.len(self.maps.len())?;
        for counts in self.maps {
            out.len(counts.len())?;
            for (item, &total) in counts {
                out.u32(names[&**item]);
                out.u64(total);
            }
        }
        out.len(self.len)?;
        out.0.extend_from_slice(&self.rows.0);
        Ok(())
    }
}

/// Encode directly into the framed file so the writer never holds a second
/// snapshot-sized allocation to prepend the header.
pub(super) fn snapshot(
    state: &State,
    sealed_places: &Shards<PlaceKey, SealedState>,
    version: u8,
    generation: u64,
    capacity: usize,
) -> io::Result<Vec<u8>> {
    let mut out = Encode(Vec::with_capacity(
        capacity.max(state.active.len().saturating_mul(40)),
    ));
    out.u8(version);
    out.u64(generation);
    out.u16(state.instance);
    out.u64(state.high_water_seq);
    let mut items = HashMap::<&str, usize>::new();
    let mut names = Vec::new();
    for entry in state.active.values() {
        items.entry(&entry.item).or_insert_with(|| {
            names.push(&entry.item);
            names.len() - 1
        });
    }
    out.len(names.len())?;
    for item in names {
        out.string(item)?;
    }
    out.len(state.active.len())?;
    for (&id, entry) in &state.active {
        out.u64(id);
        out.len(items[entry.item.as_ref()])?;
        out.entry(entry)?;
    }
    out.len(sealed_places.len())?;
    let mut watched = WatchedRows::default();
    let mut legacy = Vec::new();
    for (place, saved) in sealed_places {
        let start = out.0.len();
        out.place(place)?;
        if let Some(counts) = &saved.watched {
            if version == VERSION {
                legacy.push((place, counts, &saved.vehicles));
            } else {
                watched.push(&out.0[start..], counts, &saved.vehicles)?;
            }
        }
        out.u8(saved.sealed.into());
        out.ids(&saved.ids)?;
    }
    out.len(state.pending_collisions.len())?;
    for (&id, sights) in &state.pending_collisions {
        out.u64(id);
        out.len(sights.len())?;
        for sight in sights {
            out.sight(sight)?;
        }
    }
    let foreign: HashSet<_> = state
        .terminal
        .keys()
        .copied()
        .filter(|&id| horizon_core::provenance::StackId::from_raw(id).instance() != state.instance)
        .collect();
    out.ids(&foreign)?;
    out.len(state.departed.len())?;
    for (&id, place) in &state.departed {
        out.u64(id);
        out.place(place)?;
    }
    let provenance =
        !state.minted.is_empty() || !state.sources.is_empty() || !state.held.is_empty();
    if watched.len != 0 || !legacy.is_empty() || provenance {
        if version == VERSION {
            out.watched_places_v1(&legacy)?;
        } else {
            watched.write(&mut out)?;
        }
    }
    if provenance {
        out.len(state.minted.len())?;
        for minted in state.minted.values() {
            out.minted(minted)?;
        }
        out.len(state.sources.len())?;
        for (&id, &source) in &state.sources {
            out.u64(id);
            out.source(source)?;
        }
    }
    if !state.held.is_empty() {
        out.ids(&state.held)?;
    }
    Ok(out.0)
}

pub(super) fn read_snapshot(bytes: &[u8], instance: u16) -> io::Result<(State, u64)> {
    let mut reader = Decode(bytes);
    let version = reader.u8()?;
    if version != VERSION && version != SNAPSHOT_VERSION {
        return Err(invalid("unsupported anti-dupe snapshot version"));
    }
    let generation = reader.u64()?;
    if reader.u16()? != instance {
        return Err(invalid(
            "anti-dupe snapshot belongs to a different instance",
        ));
    }
    let mut state = State::new(instance);
    let high_water_seq = reader.u64()?;
    state.high_water_seq = high_water_seq;
    let count = reader.count(4)?;
    let items = (0..count)
        .map(|_| reader.string())
        .collect::<io::Result<Vec<_>>>()?;
    let count = reader.count(8 + 4 + 4 + 11 + 1)?;
    for _ in 0..count {
        let id = reader.u64()?;
        let item = items
            .get(reader.u32()? as usize)
            .ok_or_else(|| invalid("anti-dupe snapshot item index is out of bounds"))?;
        state.set_active(id, reader.entry(item.clone())?);
    }
    if state.high_water_seq != high_water_seq {
        return Err(invalid("anti-dupe snapshot has an invalid high-water mark"));
    }
    let count = reader.count(6)?;
    for _ in 0..count {
        let place = reader.place()?;
        let saved = SealedState {
            sealed: reader.bool()?,
            ids: reader.ids()?,
            watched: None,
            vehicles: VehicleCounts::new(),
        };
        state.sealed_places.insert(place, saved);
    }
    let count = reader.count(12)?;
    for _ in 0..count {
        let id = reader.u64()?;
        let count = reader.count(21)?;
        if count == 0 || !state.active.contains_key(&id) {
            return Err(invalid(
                "anti-dupe snapshot has an invalid pending collision",
            ));
        }
        let sights = (0..count)
            .map(|_| reader.sight())
            .collect::<io::Result<Vec<_>>>()?;
        for sight in sights {
            state.add_pending(id, sight);
        }
    }
    // Version 1 snapshots written before foreign tombstones had no extension.
    if !reader.0.is_empty() {
        for id in reader.ids()? {
            state
                .terminal
                .insert(id, crate::ledger::TerminalState::Retired);
        }
        for _ in 0..reader.count(9)? {
            state.departed.insert(reader.u64()?, reader.place()?);
        }
    }
    if !reader.0.is_empty() {
        if version == VERSION {
            reader.watched_places_v1(&mut state)?;
        } else {
            reader.watched_places(&mut state)?;
        }
    }
    if !reader.0.is_empty() {
        for _ in 0..reader.count(30)? {
            let minted = reader.minted()?;
            state.apply(minted.tick, &RecordKind::Minted(minted));
        }
        for _ in 0..reader.count(9)? {
            let id = reader.u64()?;
            state.sources.insert(id, reader.source()?);
        }
    }
    if !reader.0.is_empty() {
        state.held = reader.ids()?;
    }
    state
        .sealed_places
        .retain(|_, saved| !saved.ids.is_empty() || saved.watched.is_some());
    reader.done()?;
    Ok((state, generation))
}

/// What a crash still leaves in doubt at a clean shutdown: see `wal::write_crash_doubt`.
/// The crash state's own version: 1 had no [`super::Binding`] and 2 bound it by CRC, both read as
/// unreadable; 3 (rc8) had one binding without a count, read as that one.
const CRASH_VERSION: u8 = 4;
const CRASH_VERSION_ONE_BINDING: u8 = 3;

pub(super) fn crash_doubt<'a>(
    bound: u64,
    bindings: &[super::Binding],
    count: usize,
    places: impl Iterator<Item = &'a PlaceKey>,
) -> io::Result<Vec<u8>> {
    let mut out = Encode(vec![CRASH_VERSION]);
    out.u64(bound);
    out.u8(u8::try_from(bindings.len()).map_err(|_| invalid("too many crash doubt bindings"))?);
    for binding in bindings {
        for part in binding.0 {
            match part {
                Some((len, digest)) => {
                    out.u8(1);
                    out.u64(len);
                    for byte in digest {
                        out.u8(byte);
                    }
                }
                None => out.u8(0),
            }
        }
    }
    out.len(count)?;
    for place in places {
        out.place(place)?;
    }
    Ok(out.0)
}

pub(super) fn read_crash_doubt(bytes: &[u8]) -> io::Result<super::CrashDoubt> {
    let mut reader = Decode(bytes);
    let version = reader.u8()?;
    if version != CRASH_VERSION && version != CRASH_VERSION_ONE_BINDING {
        return Err(invalid("unsupported anti-dupe crash doubt version"));
    }
    let bound = reader.u64()?;
    let count = match version {
        CRASH_VERSION_ONE_BINDING => 1,
        _ => reader.u8()?,
    };
    let bindings = (0..count)
        .map(|_| {
            let mut binding = super::Binding([None; 3]);
            for part in &mut binding.0 {
                *part = match reader.u8()? {
                    0 => None,
                    1 => {
                        let len = reader.u64()?;
                        let mut digest = [0; 32];
                        for byte in &mut digest {
                            *byte = reader.u8()?;
                        }
                        Some((len, digest))
                    }
                    _ => return Err(invalid("invalid anti-dupe crash doubt binding")),
                };
            }
            Ok(binding)
        })
        .collect::<io::Result<Vec<_>>>()?;
    let count = reader.count(1)?;
    let places = (0..count)
        .map(|_| reader.place())
        .collect::<io::Result<HashSet<_>>>()?;
    reader.done()?;
    Ok(super::CrashDoubt {
        bound,
        bindings,
        places,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A snapshot keeps each place's watched totals and its vehicles' in the current format, and
    /// a store an earlier server wrote in format 1 opens with the same totals.
    #[test]
    fn watched_totals_survive_both_snapshot_formats() {
        let zeros: WatchedCounts = [
            ("minecraft:diamond".into(), 0),
            ("minecraft:emerald".into(), 0),
        ]
        .into();
        let held: WatchedCounts = [
            ("minecraft:diamond".into(), 6),
            ("minecraft:emerald".into(), 0),
        ]
        .into();
        let places = [
            (
                PlaceKey::Chunk(0, 0, 0),
                zeros.clone(),
                VehicleCounts::new(),
            ),
            (
                PlaceKey::Chunk(0, 1, 0),
                zeros.clone(),
                VehicleCounts::new(),
            ),
            (
                PlaceKey::Player(7),
                held.clone(),
                [(9u128, held.clone())].into(),
            ),
        ];
        let mut state = State::new(1);
        for (place, counts, vehicles) in &places {
            state.apply(
                1,
                &RecordKind::Seal {
                    place: place.clone(),
                    ids: HashSet::new(),
                    watched: Some(Arc::new(counts.clone())),
                    vehicles: vehicles.clone(),
                },
            );
        }
        for version in [VERSION, SNAPSHOT_VERSION] {
            let bytes = snapshot(&state, &state.sealed_places, version, 5, 0).unwrap();
            let (read, generation) = read_snapshot(&bytes, 1).unwrap();
            assert_eq!(generation, 5);
            assert_eq!(read.sealed_places.len(), places.len());
            for (place, counts, vehicles) in &places {
                let saved = read.sealed_places.get(place).unwrap();
                assert_eq!(
                    saved.watched.as_deref(),
                    Some(counts),
                    "{version} {place:?}"
                );
                assert_eq!(&saved.vehicles, vehicles, "{version} {place:?}");
            }
        }
    }
}
