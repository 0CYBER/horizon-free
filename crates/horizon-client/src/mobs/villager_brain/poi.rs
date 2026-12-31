// Included in villager_brain.rs: POI scanning, ticket accounting, village sections, and home queries.
/// A remembered position and an occupied POI are distinct. Removing a
/// record frees its tickets without erasing any villager's brain memories.
pub fn ticket_current(m: &Mob, pos: [i32; 3]) -> bool {
    super::villager::ext(m).is_none_or(|e| !e.released_pois.contains(&pos))
}

pub fn release_removed_pois(m: &mut Mob, removed: &std::collections::HashSet<[i32; 3]>) {
    if m.species() != Species::Villager {
        return;
    }
    for p in [
        m.extra.home,
        m.extra.bed,
        m.extra.meeting,
        potential_job_site(m),
    ]
    .into_iter()
    .flatten()
    {
        if removed.contains(&p) && ticket_current(m, p) {
            super::villager::ext_mut(m).released_pois.push(p);
        }
    }
}

/// Tickets taken on a POI: by this villager's memories and by others'
/// (the map from [`others_tickets`], or empty when the others were counted
/// only for the candidates at hand, as in [`pois_in_range`]).
fn tickets(m: &Mob, others: &crate::fast_hash::FxHashMap<[i32; 3], usize>, p: [i32; 3]) -> usize {
    let mut n = 0;
    if let Some(mm) = mem_ref(m) {
        for s in [
            &mm.job_site,
            &mm.potential_job_site,
            &mm.home,
            &mm.meeting_point,
        ] {
            if s.get() == Some(&p) && ticket_current(m, p) {
                n += 1;
            }
        }
    }
    n + others.get(&p).copied().unwrap_or(0)
}
/// The tickets the other living villagers' POIs take, by POI.
pub(super) fn others_tickets(
    m: &Mob,
    w: &MobWorld,
) -> crate::fast_hash::FxHashMap<[i32; 3], usize> {
    let mut taken = crate::fast_hash::FxHashMap::default();
    let mut count = |o: &super::Seen| {
        if o.id != m.id && o.alive && o.species == Species::Villager {
            for q in [o.job, o.bed, o.potential_job, o.meeting]
                .into_iter()
                .flatten()
            {
                *taken.entry(q).or_insert(0) += 1;
            }
        }
    };
    match w.others_villagers {
        Some(slots) => {
            slots.iter().for_each(|&i| count(&w.others[i as usize]));
        }
        None => w.others.iter().for_each(count),
    }
    taken
}
/// The tickets taken on each POI by the living villagers among `mobs`, by
/// position: every villager's job site, potential job site, home and meeting
/// point memories count one (`PoiRecord.acquireTicket`, as [`tickets`] reads
/// them). What a POI save subtracts from its type's max to write the record's
/// live `free_tickets`.
pub fn taken_poi_tickets(mobs: &[Mob]) -> std::collections::HashMap<[i32; 3], i32> {
    let mut taken = std::collections::HashMap::new();
    for m in mobs {
        if !m.alive() || m.species() != Species::Villager {
            continue;
        }
        // A villager whose brain was never built (NoAI) still holds its
        // tickets in the memories it was loaded with, as entity_nbt writes.
        let saved = super::villager::ext(m).and_then(|e| e.saved_memories.as_deref());
        let Some(mm) = mem_ref(m).or(saved) else {
            continue;
        };
        for p in [
            mm.job_site.value(),
            mm.potential_job_site.value(),
            mm.home.value(),
            mm.meeting_point.value(),
        ]
        .into_iter()
        .flatten()
        {
            if ticket_current(m, p) {
                *taken.entry(p).or_insert(0) += 1;
            }
        }
    }
    taken
}
/// The POIs of chunk `(qx, qz)` from `y0` to `y1` (within the world), in
/// scan order: y, then z, then x. Only the indexed POI blocks of the sections
/// are visited (`PoiManager.getInChunk`).
fn chunk_pois(
    w: &MobWorld,
    (qx, qz): (i32, i32),
    y0: i32,
    y1: i32,
    lists: &mut Vec<(i32, std::sync::Arc<[(u16, Poi)]>)>,
    mut visit: impl FnMut(Poi, [i32; 3]),
) {
    let Some(chunk) = w.world.chunks.get(&(qx, qz)) else {
        return;
    };
    let kind = |state: u32| poi_of_state(w, horizon_world::registry::BlockStateId(state));
    let min = w.world.bottom_y();
    lists.clear();
    w.world.pois.column(chunk, min, (y0, y1), kind, lists);
    for (base, pois) in lists.iter() {
        for &(i, poi) in pois.iter() {
            let i = i32::from(i);
            let y = base + (i >> 8);
            if (y0..=y1).contains(&y) {
                visit(poi, [qx * 16 + (i & 15), y, qz * 16 + (i >> 4 & 15)]);
            }
        }
    }
}
/// `PoiManager.getInRange` with `HAS_SPACE`, nearest first (`distSqr` to the
/// block, ties in scan order: chunk by chunk, z then x, and y, z, x within),
/// filtered by `accept`.
fn pois_in_range(
    m: &Mob,
    w: &MobWorld,
    f: PoiFilter,
    radius: i32,
    mut accept: impl FnMut([i32; 3]) -> bool,
) -> Vec<(Poi, [i32; 3])> {
    let c = block_of(m.position);
    let mut found = Vec::new();
    let mut lists = Vec::new();
    let r2 = i64::from(radius) * i64::from(radius);
    // Exactly the chunks holding a block within `radius` on x/z (a POI
    // further out fails the distance test anyway), in scan order.
    let y0 = (c[1] - radius).max(w.world.bottom_y());
    let y1 = (c[1] + radius).min(w.world.top_y() - 1);
    for qz in (c[2] - radius) >> 4..=(c[2] + radius) >> 4 {
        for qx in (c[0] - radius) >> 4..=(c[0] + radius) >> 4 {
            chunk_pois(w, (qx, qz), y0, y1, &mut lists, |poi, p| {
                if (p[0] - c[0]).abs() > radius
                    || (p[2] - c[2]).abs() > radius
                    || dist_sqr(p, c) > r2
                    || !poi_matches(m, f, poi, w.professions)
                {
                    return;
                }
                if accept(p) {
                    found.push((poi, p));
                }
            });
        }
    }
    if !found.is_empty() {
        // How taken each candidate is, counted once over the other living
        // villagers but only for the candidates themselves (binary search
        // over their sorted positions) instead of a ticket map over every
        // villager's memories. The only caller accepts every candidate, so
        // testing `accept` before the (pure) ticket count changes nothing.
        let mut sorted: Vec<[i32; 3]> = found.iter().map(|&(_, p)| p).collect();
        sorted.sort_unstable();
        sorted.dedup();
        let mut counts = vec![0usize; sorted.len()];
        let mut count = |o: &super::Seen| {
            if o.id != m.id && o.alive && o.species == Species::Villager {
                for q in [o.job, o.bed, o.potential_job, o.meeting]
                    .into_iter()
                    .flatten()
                {
                    if let Ok(i) = sorted.binary_search(&q) {
                        counts[i] += 1;
                    }
                }
            }
        };
        match w.others_villagers {
            Some(slots) => {
                slots.iter().for_each(|&i| count(&w.others[i as usize]));
            }
            None => w.others.iter().for_each(count),
        }
        let no_others = crate::fast_hash::FxHashMap::default();
        found.retain(|&(poi, p)| {
            let idx = sorted.binary_search(&p).expect("a candidate");
            tickets(m, &no_others, p) + counts[idx] < poi.max_tickets()
        });
    }
    found.sort_by_key(|&(_, p)| dist_sqr(p, c));
    found
}
/// `PoiManager.getInRange(poiType -> true, center, radius, IS_OCCUPIED)`: the
/// POIs within `radius` of `center` that some villager holds a ticket on
/// (`taken`, from [`others_tickets`]), in scan order.
pub(super) fn occupied_pois_in_range(
    w: &MobWorld,
    taken: &crate::fast_hash::FxHashMap<[i32; 3], usize>,
    center: [i32; 3],
    radius: i32,
) -> Vec<[i32; 3]> {
    let mut found = Vec::new();
    let mut lists = Vec::new();
    let r2 = i64::from(radius) * i64::from(radius);
    let y0 = (center[1] - radius).max(w.world.bottom_y());
    let y1 = (center[1] + radius).min(w.world.top_y() - 1);
    for qz in (center[2] - radius) >> 4..=(center[2] + radius) >> 4 {
        for qx in (center[0] - radius) >> 4..=(center[0] + radius) >> 4 {
            chunk_pois(w, (qx, qz), y0, y1, &mut lists, |_, p| {
                if (p[0] - center[0]).abs() <= radius
                    && (p[2] - center[2]).abs() <= radius
                    && dist_sqr(p, center) <= r2
                    && taken.get(&p).is_some_and(|&n| n > 0)
                {
                    found.push(p);
                }
            });
        }
    }
    found
}
/// The POI blocks in the block box `lo..=hi`, in scan order (`chunk_pois`): every
/// POI block the box holds, whatever its type. The parallel mob tick's planner
/// asks which points of interest a villager could claim in one tick.
pub fn pois_in_block_box(w: &MobWorld, lo: [i32; 3], hi: [i32; 3]) -> Vec<[i32; 3]> {
    let y0 = lo[1].max(w.world.bottom_y());
    let y1 = hi[1].min(w.world.top_y() - 1);
    if lo[0] > hi[0] || y0 > y1 || lo[2] > hi[2] {
        return Vec::new();
    }
    let mut lists = Vec::new();
    let mut out = Vec::new();
    for qz in (lo[2] >> 4)..=(hi[2] >> 4) {
        for qx in (lo[0] >> 4)..=(hi[0] >> 4) {
            chunk_pois(w, (qx, qz), y0, y1, &mut lists, |_, p| {
                if (lo[0]..=hi[0]).contains(&p[0]) && (lo[2]..=hi[2]).contains(&p[2]) {
                    out.push(p);
                }
            });
        }
    }
    out
}
/// `PoiManager.exists(pos, predicate)`.
fn poi_exists(m: &Mob, w: &MobWorld, p: [i32; 3], f: PoiFilter) -> bool {
    poi_at(w, p[0], p[1], p[2]).is_some_and(|poi| poi_matches(m, f, poi, w.professions))
}
/// `BlockPos.closerToCenterThan(position, d)`.
pub(super) fn closer_to_center(p: [i32; 3], at: Vec3, d: f64) -> bool {
    let c = Vec3::new(
        f64::from(p[0]) + 0.5,
        f64::from(p[1]) + 0.5,
        f64::from(p[2]) + 0.5,
    );
    c.distance_squared(at) < d * d
}
fn manhattan(a: [i32; 3], b: [i32; 3]) -> i32 {
    super::brain::manhattan(a, b)
}
/// The village sections: sections holding a taken village POI.
pub(super) fn village_sections(m: &Mob, w: &MobWorld) -> super::village_index::Villages {
    let mut own = Vec::new();
    if let Some(mm) = mem_ref(m) {
        for s in [
            &mm.job_site,
            &mm.potential_job_site,
            &mm.home,
            &mm.meeting_point,
        ] {
            if let Some(&p) = s.get()
                && poi_at(w, p[0], p[1], p[2]).is_some()
            {
                own.push([p[0] >> 4, p[1] >> 4, p[2] >> 4]);
            }
        }
    }
    super::village_index::Villages::new(w, &own)
}
/// `PoiManager.sectionsToVillage`: the Chebyshev distance in sections to a
/// village section, at most 7.
pub(super) fn sections_to_village(villages: &super::village_index::Villages, s: [i32; 3]) -> i32 {
    villages.distance(s)
}

/// The remembered POI positions a behaviour reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PoiMem {
    Job,
    Potential,
    Home,
    Meeting,
}
impl PoiMem {
    fn get(self, m: &Mob) -> Option<[i32; 3]> {
        let mm = mem_ref(m)?;
        match self {
            PoiMem::Job => mm.job_site.value(),
            PoiMem::Potential => mm.potential_job_site.value(),
            PoiMem::Home => mm.home.value(),
            PoiMem::Meeting => mm.meeting_point.value(),
        }
    }
    fn clear(self, m: &mut Mob) {
        let mm = mem(m);
        match self {
            PoiMem::Job => mm.job_site.clear(),
            PoiMem::Potential => mm.potential_job_site.clear(),
            PoiMem::Home => mm.home.clear(),
            PoiMem::Meeting => mm.meeting_point.clear(),
        }
    }
}
fn dist_sqr(a: [i32; 3], b: [i32; 3]) -> i64 {
    manhattan_sq(a, b)
}
/// Every bed head within `radius` (`PoiManager.getInRange(HOME, ..., ANY)`),
/// in the order of a scan of the cube: y, then z, then x.
fn homes_in_range(m: &Mob, w: &MobWorld, radius: i32) -> Vec<[i32; 3]> {
    let c = block_of(m.position);
    let r2 = i64::from(radius) * i64::from(radius);
    let mut out = Vec::new();
    let mut lists = Vec::new();
    let y0 = (c[1] - radius).max(w.world.bottom_y());
    let y1 = (c[1] + radius).min(w.world.top_y() - 1);
    for qz in (c[2] - radius) >> 4..=(c[2] + radius) >> 4 {
        for qx in (c[0] - radius) >> 4..=(c[0] + radius) >> 4 {
            chunk_pois(w, (qx, qz), y0, y1, &mut lists, |poi, p| {
                if poi == Poi::Vanilla(PoiType::Home) && dist_sqr(p, c) <= r2 {
                    out.push(p);
                }
            });
        }
    }
    out.sort_unstable_by_key(|p| (p[1], p[2], p[0]));
    out
}
/// `MoveToSkySeeingSpot.hasNoBlocksAbove`.
fn no_blocks_above(m: &Mob, w: &MobWorld, p: [i32; 3]) -> bool {
    w.can_see_sky(p[0], p[1], p[2])
        && f64::from(w.motion_blocking_height(p[0], p[2])) <= m.position.y
}

/// The scan order of POI candidates (before the nearest-first sort).
fn pois_scan_order(_m: &Mob, found: &[(Poi, [i32; 3])]) -> Vec<usize> {
    (0..found.len()).collect()
}

/// `BehaviorUtils.findSectionClosestToVillage`.
pub(super) fn closest_section(
    villages: &super::village_index::Villages,
    center: [i32; 3],
    radius: i32,
) -> [i32; 3] {
    let here = sections_to_village(villages, center);
    let mut best: Option<([i32; 3], i32)> = None;
    for z in center[2] - radius..=center[2] + radius {
        for y in center[1] - radius..=center[1] + radius {
            for x in center[0] - radius..=center[0] + radius {
                let s = [x, y, z];
                let d = sections_to_village(villages, s);
                if d < here && best.is_none_or(|(_, b)| d < b) {
                    best = Some((s, d));
                }
            }
        }
    }
    best.map_or(center, |(s, _)| s)
}
