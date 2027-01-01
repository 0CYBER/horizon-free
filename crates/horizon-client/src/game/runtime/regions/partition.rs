//! Partitioning a level's chunks, entities, and block entities across region parts.

use super::*;

pub(super) fn split<T>(
    v: &mut Vec<T>,
    regions: &Lending<'_>,
    at: impl Fn(&T) -> (f64, f64),
) -> Vec<Vec<T>> {
    let places: Vec<Option<usize>> = v
        .iter()
        .map(|item| {
            let (x, z) = at(item);
            regions.of_block(x, z)
        })
        .collect();
    let mut sizes = vec![0usize; regions.parts()];
    for r in places.iter().flatten() {
        sizes[*r] += 1;
    }
    let mut out: Vec<Vec<T>> = sizes.iter().map(|&n| Vec::with_capacity(n)).collect();
    let mut kept = Vec::new();
    for (item, place) in v.drain(..).zip(places) {
        match place {
            Some(r) => out[r].push(item),
            None => kept.push(item),
        }
    }
    *v = kept;
    out
}

/// What a split lends of `layout`: each region's part of the level, but for the chunks the server's streaming has
/// not finished (`held`: not lit, or not post-processed yet) and what stands or is kept in them, which stay with the
/// level. A region game neither lights nor post-processes chunks, and its hub sends its players only finished ones:
/// a chunk lent unfinished was never sent while its region stayed resident, and a player teleported to new ground
/// waited for it for ever. A held chunk goes to its region with the region's next relend once it is finished.
pub(in crate::game) struct Lending<'a> {
    pub(super) layout: &'a Regions,
    pub(super) held: &'a FxHashSet<(i32, i32)>,
}

/// Where a split sends what it splits: how many parts it makes, and the part an item at a block goes to (None: it
/// stays). A level split goes by its layout ([`Lending`]); entities that left their region's ground by the region
/// that owns it now (region_entities.rs).
pub(in crate::game) trait Route {
    fn parts(&self) -> usize;
    fn of_block(&self, x: f64, z: f64) -> Option<usize>;
}

impl Route for Lending<'_> {
    fn parts(&self) -> usize {
        self.layout.parts()
    }

    fn of_block(&self, x: f64, z: f64) -> Option<usize> {
        self.of_chunk(((x.floor() as i32) >> 4, (z.floor() as i32) >> 4))
    }
}

impl Lending<'_> {
    fn parts(&self) -> usize {
        self.layout.parts()
    }

    fn only_region(&self) -> Option<usize> {
        self.layout.only_region()
    }

    /// The region chunk `key` and what is in it are lent to, if any.
    fn of_chunk(&self, key: (i32, i32)) -> Option<usize> {
        if self.held.contains(&key) {
            return None;
        }
        self.layout.of_chunk(key)
    }

    fn of_block(&self, x: f64, z: f64) -> Option<usize> {
        self.of_chunk(((x.floor() as i32) >> 4, (z.floor() as i32) >> 4))
    }
}

/// What goes to each region from the items `take` removes: `at` an item's place, `lend` takes the items
/// whose place a region owns out of the list (in its order) and says which region each went to.
pub(in crate::game) fn by_region<T>(
    regions: &impl Route,
    at: impl Fn(&T) -> (f64, f64),
    lend: impl FnOnce(&mut dyn FnMut(&T) -> bool) -> Vec<T>,
) -> Vec<Vec<T>> {
    let mut places: Vec<usize> = Vec::new();
    let taken = lend(&mut |item| {
        let (x, z) = at(item);
        match regions.of_block(x, z) {
            Some(r) => {
                places.push(r);
                true
            }
            None => false,
        }
    });
    let mut out: Vec<Vec<T>> = (0..regions.parts()).map(|_| Vec::new()).collect();
    for (item, r) in taken.into_iter().zip(places) {
        out[r].push(item);
    }
    out
}

/// Split a joined list without replacing the list's residency binding. Only the items that move are touched:
/// the ones that stay keep their place and their membership.
pub(in crate::game) fn split_list<T: Joined, const DIRECT: bool>(
    list: &mut JoinList<T, DIRECT>,
    regions: &impl Route,
    at: impl Fn(&T) -> (f64, f64),
) -> Vec<Vec<T>> {
    by_region(regions, at, |take| list.extract_if(take).collect())
}

pub(in crate::game) fn split_resident<T: Joined>(
    list: &mut ResidentList<T>,
    regions: &impl Route,
    at: impl Fn(&T) -> (f64, f64),
) -> Vec<Vec<T>> {
    by_region(regions, at, |take| list.extract_if(take).collect())
}

/// A map's entries whose block a region owns, moved into that region's map.
pub(super) fn split_map<K: std::hash::Hash + Eq + Copy, V>(
    m: &mut HashMap<K, V>,
    regions: &Lending<'_>,
    at: impl Fn(&K) -> (i32, i32),
) -> Vec<HashMap<K, V>> {
    let mut out: Vec<HashMap<K, V>> = (0..regions.parts()).map(|_| HashMap::new()).collect();
    for (k, v) in m.extract_if(|k, _| regions.of_chunk(at(k)).is_some()) {
        let r = regions.of_chunk(at(&k)).expect("filtered");
        out[r].insert(k, v);
    }
    out
}

pub(super) fn fx_split<K: std::hash::Hash + Eq + Copy, V>(
    m: &mut FxHashMap<K, V>,
    regions: &Lending<'_>,
    at: impl Fn(&K) -> (i32, i32),
) -> Vec<FxHashMap<K, V>> {
    let mut out: Vec<FxHashMap<K, V>> = (0..regions.parts()).map(|_| Default::default()).collect();
    for (k, v) in m.extract_if(|k, _| regions.of_chunk(at(k)).is_some()) {
        let r = regions.of_chunk(at(&k)).expect("filtered");
        out[r].insert(k, v);
    }
    out
}

pub(super) fn block_chunk(p: (i32, i32, i32)) -> (i32, i32) {
    (p.0 >> 4, p.2 >> 4)
}
pub(super) fn array_chunk(p: &[i32; 3]) -> (i32, i32) {
    (p[0] >> 4, p[2] >> 4)
}

/// One region's part of a level, split out of the server's game ([`Game::split_level`]).
pub(in crate::game) struct RegionPart {
    /// The chunks of the part already scanned for creaking hearts.
    pub(in crate::game) scanned: horizon_client::fast_hash::FxHashSet<(i32, i32)>,
    pub(in crate::game) world: horizon_client::world::World,
    pub(in crate::game) ticks: horizon_world::level::Ticks,
    pub(in crate::game) sections: horizon_client::random_tick_sections::RandomTickSections,
    pub(in crate::game) sequences: horizon_client::random_sequences::RandomSequences,
    pub(in crate::game) mobs: Vec<Mob>,
    pub(in crate::game) dropped: Vec<crate::game::ItemEntity>,
    pub(in crate::game) orbs: Vec<crate::game::ExperienceOrb>,
    pub(in crate::game) projectiles: Vec<horizon_client::projectiles::Projectile>,
    #[expect(
        clippy::vec_box,
        reason = "split_list moves already-boxed rows; reboxing would allocate again"
    )]
    pub(in crate::game) falling: Vec<Box<crate::game::FallingBlock>>,
    pub(in crate::game) paintings: Vec<horizon_client::entities::Painting>,
    pub(in crate::game) item_frames: Vec<horizon_client::entities::ItemFrame>,
    pub(in crate::game) armor_stands: Vec<horizon_client::entities::ArmorStand>,
    pub(in crate::game) cushions: Vec<horizon_client::entities::Cushion>,
    pub(in crate::game) others: Vec<crate::game::commands::OtherEntity>,
    pub(in crate::game) general: Vec<crate::game::general::GeneralRow>,
    pub(in crate::game) boats: Vec<crate::game::boats::Boat>,
    pub(in crate::game) carts: Vec<crate::game::minecarts::Minecart>,
    pub(in crate::game) bolts: Vec<crate::game::lightning::Bolt>,
    pub(in crate::game) crystals: Vec<crate::game::dragon::Crystal>,
    /// Without the End fight's own, which goes with the fight.
    pub(in crate::game) dragons: Vec<crate::game::dragon::Dragon>,
    pub(in crate::game) breath_clouds: Vec<crate::game::dragon::Breath>,
    pub(in crate::game) tridents: Vec<crate::game::trident::ThrownTrident>,
    pub(in crate::game) rockets: Vec<crate::game::fireworks::Rocket>,
    pub(in crate::game) ominous_spawners:
        Vec<crate::game::ominous_item_spawner::OminousItemSpawner>,
    pub(in crate::game) tnts: Vec<crate::game::tnt::PrimedTnt>,
    pub(in crate::game) block_activity: crate::game::BlockActivity,
    pub(in crate::game) jukebox_sounds: HashMap<(i32, i32, i32), crate::game::jukebox::PlayingSong>,
    pub(in crate::game) knot_ids: HashMap<[i32; 3], u32>,
    pub(in crate::game) anims: horizon_client::block_entity_anim::BlockEntityAnims,
}

/// A level split into its regions' parts, and the chunks each region holds (for the block ticks' return).
pub(in crate::game) struct LevelSplit {
    pub parts: Vec<RegionPart>,
    pub chunks: Vec<Vec<ChunkPos>>,
}

impl Game<'_> {
    /// The level in place split into `layout`'s parts: each region's chunks, block entities, ticks and
    /// entities moved out of this game's level; what no region owns stays, and so do the chunks the streaming has
    /// not finished, with what is in them ([`Lending`]).
    ///
    /// `hold_unfinished`: the streaming of this game's level has chunks it has not finished (the server's game).
    /// A region game's chunks are all finished: a part split out of one moves every chunk it owns.
    pub(in crate::game) fn split_level(
        &mut self,
        layout: &Regions,
        hold_unfinished: bool,
    ) -> LevelSplit {
        // A split restricted to one region reads the chunks of its sections alone, not the level's every chunk: the
        // cost of a relend follows the region, not the level.
        let scope: Option<Vec<(i32, i32)>> = layout.only_region().map(|k| layout.chunk_keys(k));
        let unfinished = |c: &horizon_client::chunk::Chunk| !c.lit || !c.postprocess.is_empty();
        let held: FxHashSet<(i32, i32)> = match &scope {
            _ if !hold_unfinished => FxHashSet::default(),
            Some(keys) => keys
                .iter()
                .filter(|key| self.world.chunks.get(key).is_some_and(|c| unfinished(c)))
                .copied()
                .collect(),
            None => self
                .world
                .chunks
                .iter()
                .filter(|(_, c)| unfinished(c))
                .map(|(&key, _)| key)
                .collect(),
        };
        let regions = &Lending {
            layout,
            held: &held,
        };
        let n = regions.parts();
        let first = layout.band + regions.only_region().unwrap_or(0);
        let of_chunk = |key: (i32, i32)| regions.of_chunk(key);
        // Entities read from chunk files still wait in the world: they join the level first (the step a tick
        // takes), or they would be added to chunks this game no longer holds once those went to a region.
        self.spawn_loaded_entities();
        // The fight names its own dragon, which `lend_level_owned` moves with it.
        if self.dimension_type().has_ender_dragon_fight && self.holds_fight() {
            self.load_fight();
        }
        let fight_dragon = self.fight_dragon_id();
        let mut chunks: Vec<Vec<ChunkPos>> = vec![Vec::new(); n];
        match &scope {
            Some(keys) => {
                for &(x, z) in keys {
                    if self.world.chunks.contains_key(&(x, z))
                        && let Some(r) = of_chunk((x, z))
                    {
                        chunks[r].push(ChunkPos::new(x, z));
                    }
                }
            }
            None => {
                for &(x, z) in self.world.chunks.keys() {
                    if let Some(r) = of_chunk((x, z)) {
                        chunks[r].push(ChunkPos::new(x, z));
                    }
                }
            }
        }
        let seeds: Vec<i64> = (0..n)
            .map(|_| horizon_core::random::RandomSource::next_long(&mut self.world.random))
            .collect();
        let tick_seeds: Vec<i32> = seeds.iter().map(|s| *s as i32).collect();
        // The world's chunks, the scheduled ticks and the random-tick sections move on threads of their own at
        // once (each touches only its own part of the level), the entities are sorted meanwhile on this one.
        // `sequences` below is split after: it reads no entity.
        let (world, block_ticks, sections_of) = (
            &mut self.world,
            &mut self.block_ticks,
            &mut self.random_tick_sections,
        );
        let (chunks_ref, seeds_ref, tick_seeds_ref) = (&chunks, &seeds, &tick_seeds);
        let scope_ref = scope.as_deref();
        let parts = std::thread::scope(|scope| {
            let worlds =
                Transfer::start(scope, move || world.lend(n, of_chunk, seeds_ref, scope_ref));
            let ticks = Transfer::start(scope, move || {
                block_ticks.lend(chunks_ref, tick_seeds_ref, first)
            });
            let sections = Transfer::start(scope, move || sections_of.lend(n, of_chunk, scope_ref));
            let v3 = |p: &horizon_core::geometry::Vec3| (p.x, p.z);
            let a3 = |p: &[f64; 3]| (p[0], p[2]);
            let b3 = |p: &[i32; 3]| (f64::from(p[0]), f64::from(p[2]));
            let mut mobs = split_list(&mut self.mobs, regions, |m| v3(&m.position));
            let mut dropped = split_list(&mut self.dropped, regions, |d| v3(&d.position));
            let mut orbs = split_list(&mut self.orbs, regions, |o| v3(&o.position));
            let mut projectiles =
                split_list(
                    &mut self.creatures.projectiles,
                    regions,
                    |p| v3(&p.position),
                );
            let mut falling = split_list(&mut self.falling, regions, |f| v3(&f.position));
            let mut paintings = split_list(&mut self.paintings, regions, |p| b3(&p.pos));
            let mut item_frames = split_list(&mut self.item_frames, regions, |f| b3(&f.pos));
            let mut armor_stands = split_list(&mut self.armor_stands, regions, |s| v3(&s.position));
            let mut cushions = split_list(&mut self.cushions, regions, |c| v3(&c.position));
            let mut others = split_resident(&mut self.others, regions, |o| v3(&o.position));
            let mut general = split_list(&mut self.resident_entities.general.rows, regions, |g| {
                v3(&g.position)
            });
            let mut boats = split_list(&mut self.boats, regions, |b| v3(&b.position));
            let mut carts = split_list(&mut self.carts, regions, |c| v3(&c.position));
            let mut bolts = split(&mut self.bolts, regions, |b| a3(&b.at));
            let mut crystals = split_list(&mut self.crystals, regions, |c| v3(&c.position));
            let mut dragons = by_region(
                regions,
                |d: &crate::game::dragon::Dragon| v3(&d.position),
                |take| {
                    self.dragon
                        .extract_if(|d| Some(d.id) != fight_dragon && take(d))
                },
            );
            let mut breath_clouds = split_resident(&mut self.breath_clouds, regions, |b| a3(&b.at));
            let mut tridents = split_list(&mut self.tridents, regions, |t| v3(&t.position));
            let mut rockets = split_list(&mut self.rockets, regions, |r| v3(&r.position));
            let mut ominous_spawners =
                split_resident(&mut self.ominous_spawners, regions, |o| a3(&o.position));
            let mut tnts = split_list(&mut self.tnts, regions, |t| v3(&t.position));
            let mut hoppers = fx_split(&mut self.block_activity.hoppers, regions, |p| {
                block_chunk(*p)
            });
            let mut jukebox_sounds =
                split_map(&mut self.jukebox_sounds, regions, |p| block_chunk(*p));
            let mut lid_openers = split_map(&mut self.block_activity.lid_openers, regions, |p| {
                block_chunk(*p)
            });
            let mut knot_ids = split_map(&mut self.knot_ids, regions, array_chunk);
            let mut scanned =
                self.creaking
                    .split_scanned(n, |key| regions.of_chunk(key), scope_ref);
            let mut lectern_pulses: Vec<Vec<((i32, i32, i32), i32)>> =
                (0..n).map(|_| Vec::new()).collect();
            self.block_activity.lectern_pulses.retain(|&(p, t)| {
                match regions.of_chunk(block_chunk(p)) {
                    Some(r) => {
                        lectern_pulses[r].push((p, t));
                        false
                    }
                    None => true,
                }
            });
            let mut animations = animations::split(&mut self.be_anims, regions);
            let (worlds, ticks, sections) = match (worlds.join(), ticks.join(), sections.join()) {
                (Ok(w), Ok(t), Ok(s)) => (w, t, s),
                (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => std::panic::resume_unwind(e),
            };
            let mut sequences = self.rand_sequences.split(n + 1);
            // The level's own sequences stay with the level (the first of the split).
            self.rand_sequences = sequences.remove(0);
            let mut parts = Vec::with_capacity(n);
            for (r, ((world, ticks), sections)) in
                worlds.into_iter().zip(ticks).zip(sections).enumerate()
            {
                parts.push(RegionPart {
                    world,
                    ticks,
                    sections,
                    sequences: sequences.remove(0),
                    mobs: std::mem::take(&mut mobs[r]),
                    dropped: std::mem::take(&mut dropped[r]),
                    orbs: std::mem::take(&mut orbs[r]),
                    projectiles: std::mem::take(&mut projectiles[r]),
                    falling: std::mem::take(&mut falling[r]),
                    paintings: std::mem::take(&mut paintings[r]),
                    item_frames: std::mem::take(&mut item_frames[r]),
                    armor_stands: std::mem::take(&mut armor_stands[r]),
                    cushions: std::mem::take(&mut cushions[r]),
                    others: std::mem::take(&mut others[r]),
                    general: std::mem::take(&mut general[r]),
                    boats: std::mem::take(&mut boats[r]),
                    carts: std::mem::take(&mut carts[r]),
                    bolts: std::mem::take(&mut bolts[r]),
                    crystals: std::mem::take(&mut crystals[r]),
                    dragons: std::mem::take(&mut dragons[r]),
                    breath_clouds: std::mem::take(&mut breath_clouds[r]),
                    tridents: std::mem::take(&mut tridents[r]),
                    rockets: std::mem::take(&mut rockets[r]),
                    ominous_spawners: std::mem::take(&mut ominous_spawners[r]),
                    tnts: std::mem::take(&mut tnts[r]),
                    block_activity: crate::game::BlockActivity {
                        hoppers: std::mem::take(&mut hoppers[r]),
                        lid_openers: std::mem::take(&mut lid_openers[r]),
                        lectern_pulses: std::mem::take(&mut lectern_pulses[r]),
                    },
                    jukebox_sounds: std::mem::take(&mut jukebox_sounds[r]),
                    knot_ids: std::mem::take(&mut knot_ids[r]),
                    scanned: std::mem::take(&mut scanned[r]),
                    anims: animations(r),
                });
            }
            parts
        });
        LevelSplit { parts, chunks }
    }
}

/// Pure ownership check behind [`Game::chunk_owned_elsewhere`].
pub(super) fn is_chunk_owned_elsewhere(
    link: Option<&RegionLink>,
    leaving: &FxHashSet<crate::game::region_map::Section>,
    resident: Option<&ResidentSet>,
    chunk: (i32, i32),
) -> bool {
    if leaving.contains(&(chunk.0 >> SECTION_SHIFT, chunk.1 >> SECTION_SHIFT)) {
        return true;
    }
    if let Some(link) = link
        && (link
            .shared
            .map
            .owner_of_chunk(chunk)
            .is_some_and(|o| o.id != link.id)
            || link.shared.server_holds(chunk))
    {
        return true;
    }
    if let Some(set) = resident
        && (set.shared.map.owner_of_chunk(chunk).is_some() || set.lent.contains(&chunk))
    {
        return true;
    }
    false
}
