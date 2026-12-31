//! Villager job validation, acquisition and POI classification.
use super::*;
/// The POI a block state is (`PoiTypes`): job site blocks, bed heads, bells.
pub fn poi_at(w: &MobWorld, x: i32, y: i32, z: i32) -> Option<Poi> {
    poi_of_state(w, w.world.block(x, y, z))
}
/// Cache only vanilla classification. Mod additions are process-wide and replaced
/// on reload, so every live resource set consults the current extension table.
pub fn poi_of_state(w: &MobWorld, state: horizon_world::registry::BlockStateId) -> Option<Poi> {
    let table = w.data.pois.get_or_init(|| {
        (0..w.registry.len())
            .map(|i| vanilla_state_poi(w, horizon_world::registry::BlockStateId(i as u32)))
            .collect()
    });
    let vanilla = table
        .get(state.0 as usize)
        .copied()
        .unwrap_or_else(|| vanilla_state_poi(w, state));
    vanilla
        .or_else(|| horizon_world::poi::extension(w.registry.state(state)?))
        .map(Poi::Vanilla)
        .or_else(|| {
            w.professions
                .workstation_pois
                .get(state.0 as usize)
                .copied()
                .flatten()
        })
}
/// Vanilla's job sites, bed heads and bells, without reloadable mod additions.
pub(super) fn vanilla_state_poi(
    w: &MobWorld,
    state: horizon_world::registry::BlockStateId,
) -> Option<PoiType> {
    let name = &*w.facts.get(state).name;
    if name == "minecraft:bell" {
        return Some(PoiType::Meeting);
    }
    let state = w.registry.state(state)?;
    let part = state.properties.get("part").map(String::as_str);
    if let Some(home) = runtime_bed_poi(name, part) {
        return Some(home);
    }
    horizon_world::poi::vanilla_poi(state).filter(|p| p.is_job())
}
pub(super) fn runtime_bed_poi(name: &str, part: Option<&str>) -> Option<PoiType> {
    // PoiTypes.BEDS contains the colored Blocks.BED collection, not STRAW_BED.
    (name.ends_with("_bed") && name != "minecraft:straw_bed" && part == Some("head"))
        .then_some(PoiType::Home)
}

/// Which POI types a predicate accepts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum PoiFilter {
    /// `VillagerProfession.heldJobSite` of the current profession.
    Held,
    /// `acquirableJobSite` of the current profession.
    Acquirable,
    Home,
    Meeting,
}
pub(super) fn poi_matches(
    m: &Mob,
    f: PoiFilter,
    p: Poi,
    table: &crate::mobs::villager::ResolvedProfessions,
) -> bool {
    if matches!(f, PoiFilter::Held | PoiFilter::Acquirable)
        && table.state_index(&m.extra.profession).is_none()
    {
        return false;
    }
    let profession = table.state_index(&m.extra.profession).unwrap_or(0);
    let employed = profession != usize::from(crate::mobs::villager::NONE)
        && profession != usize::from(crate::mobs::villager::NITWIT);
    match (f, p) {
        (PoiFilter::Held, p) if p.is_job() => employed && table.accepts(profession, p, true),
        (PoiFilter::Acquirable, p) => table.accepts(profession, p, false),
        (PoiFilter::Home, Poi::Vanilla(PoiType::Home))
        | (PoiFilter::Meeting, Poi::Vanilla(PoiType::Meeting)) => true,
        _ => false,
    }
}

pub(super) fn can_reset_profession(
    m: &Mob,
    table: &crate::mobs::villager::ResolvedProfessions,
) -> bool {
    table.state_index(&m.extra.profession).is_some_and(|prof| {
        prof != usize::from(crate::mobs::villager::NONE)
            && prof != usize::from(crate::mobs::villager::NITWIT)
            && crate::mobs::villager::xp(m) == 0
            && m.extra.villager_level <= 1
    })
}

fn seen_profession(
    seen: &crate::mobs::Seen,
    table: &crate::mobs::villager::ResolvedProfessions,
) -> Option<usize> {
    seen.profession.map(usize::from).or_else(|| {
        seen.custom_profession
            .as_deref()
            .and_then(|id| table.resolve(id))
    })
}

pub(super) fn scan_job_competitors(m: &mut Mob, cx: &mut Bx) -> bool {
    if cx.w.professions.state_index(&m.extra.profession).is_none() {
        return false;
    }
    let mm = mem(m);
    let (Some(site), true) = (mm.job_site.value(), mm.mobs.present()) else {
        return false;
    };
    if poi_at(cx.w, site[0], site[1], site[2]).is_some() {
        // By index over the living list instead of cloning it (the scan
        // below may clear this villager's job site); same order, same winner.
        let n = mem(m).mobs.get().map_or(0, |l| l.len());
        let my_xp = crate::mobs::villager::xp(m);
        let mut winner_xp = my_xp;
        let mut me_winner = true;
        for i in 0..n {
            let Some(who) = mem_ref(m).and_then(|mm| mm.mobs.get()).map(|l| l[i]) else {
                break;
            };
            let Who::Mob(id) = who else { continue };
            let Some(s) = cx.w.seen(id) else { continue };
            if s.species != Species::Villager || !s.alive || s.job != Some(site) {
                continue;
            }
            if cx.w.professions.state_index(&m.extra.profession)
                != seen_profession(s, cx.w.professions)
            {
                continue;
            }
            // selectWinner(first, second): the second wins ties.
            if winner_xp > s.xp {
                // The other villager loses its site (it finds out itself).
            } else {
                if me_winner {
                    mem(m).job_site.clear();
                    crate::mobs::villager::clear_memory_dimension(m, "minecraft:job_site");
                }
                me_winner = false;
                winner_xp = s.xp;
            }
        }
    }
    true
}

/// `YieldJobSite.create` (`YieldJobSite.nearbyWantsJobsite`): an unemployed
/// adult holding `POTENTIAL_JOB_SITE` yields it to the first nearby alive
/// villager of the matching held profession that already owns `site` or is
/// jobless and can path to `site` (`canReachPos`).
pub(super) fn yield_job_site(m: &mut Mob, cx: &mut Bx) -> bool {
    let mm = mem(m);
    let Some(site) = mm.potential_job_site.value() else {
        return false;
    };
    if mm.job_site.present() || !mm.mobs.present() {
        return false;
    }
    if m.is_baby() || m.extra.profession.index() != Some(crate::mobs::villager::NONE) {
        return false;
    }
    let Some(poi) = poi_at(cx.w, site[0], site[1], site[2]) else {
        return true;
    };
    // By index over the living list instead of cloning it; same order.
    let n = mem(m).mobs.get().map_or(0, |l| l.len());
    let mut candidates = Vec::new();
    for i in 0..n {
        let Some(who) = mem_ref(m).and_then(|mm| mm.mobs.get()).map(|l| l[i]) else {
            break;
        };
        let Who::Mob(id) = who else { continue };
        if id == m.id {
            continue;
        }
        let Some(s) = cx.w.seen(id) else { continue };
        if s.species != Species::Villager || !s.alive || s.potential_job.is_some() {
            continue;
        }
        let Some(prof) = seen_profession(s, cx.w.professions) else {
            continue;
        };
        if prof == usize::from(crate::mobs::villager::NONE)
            || prof == usize::from(crate::mobs::villager::NITWIT)
            || !cx.w.professions.accepts(prof, poi, true)
        {
            continue;
        }
        if s.job == Some(site) {
            if candidates.is_empty() {
                // First matching nearby villager already owns `site`: vanilla erases
                // ours without checking reachability or touching its memories.
                let mm = mem(m);
                mm.walk_target.clear();
                mm.look_target.clear();
                mm.potential_job_site.clear();
                crate::mobs::villager::clear_memory_dimension(m, "minecraft:potential_job_site");
                return true;
            }
            candidates.push(id);
            break;
        }
        if s.job.is_none() {
            candidates.push(id);
        }
    }
    if !candidates.is_empty() {
        cx.events.push(MobEvent::VillagerYieldJobSite {
            from: m.id,
            pos: site,
            speed: 0.5,
            candidates,
        });
    }
    true
}

/// Host-side half of `YieldJobSite` (`YieldJobSite.canReachPos`): walks
/// `candidates` in `NEAREST_LIVING_ENTITIES` order, checks reachability against
/// `pos` (`createPath(poiPos, type.validRange())` + `canReach()`) for jobless
/// candidates, clears `from`'s claim on a match, and hands `POTENTIAL_JOB_SITE`
/// plus walk/look targets (`BehaviorUtils.setWalkAndLookTargetMemories`) to a
/// jobless winner.
pub fn apply_yield_job_site(
    mobs: &mut crate::join_seq::JoinList<Mob>,
    w: &MobWorld,
    from: u32,
    pos: [i32; 3],
    speed: f32,
    candidates: &[u32],
) -> bool {
    let Some(from_idx) = mobs
        .iter()
        .position(|m| m.id == from && m.species() == Species::Villager && m.alive())
    else {
        return false;
    };
    let still_yielding = mem_ref(&mobs[from_idx])
        .is_some_and(|mm| mm.potential_job_site.value() == Some(pos) && !mm.job_site.present());
    if !still_yielding {
        return false;
    }
    let Some(poi) = poi_at(w, pos[0], pos[1], pos[2]) else {
        return false;
    };
    let valid_range = poi.valid_range();
    let mut winner: Option<(usize, bool)> = None;
    for &id in candidates {
        if id == from {
            continue;
        }
        let Some(to_idx) = mobs
            .iter()
            .position(|m| m.id == id && m.species() == Species::Villager && m.alive())
        else {
            continue;
        };
        let to = &mut mobs[to_idx];
        if has_potential_job_site(to) {
            continue;
        }
        let Some(prof) = w.professions.state_index(&to.extra.profession) else {
            continue;
        };
        if prof == usize::from(crate::mobs::villager::NONE)
            || prof == usize::from(crate::mobs::villager::NITWIT)
            || !w.professions.accepts(prof, poi, true)
        {
            continue;
        }
        let job_site = match mem_ref(to) {
            Some(mm) => mm.job_site.value(),
            None => crate::mobs::villager::ext(to)
                .and_then(|e| e.saved_memories.as_deref())
                .map_or(to.extra.home, |saved| saved.job_site.value()),
        };
        match job_site {
            Some(existing) if existing == pos => {
                winner = Some((to_idx, false));
                break;
            }
            Some(_) => continue,
            None => {
                if to
                    .create_path_to(w, pos, valid_range)
                    .is_some_and(|p| p.reached)
                {
                    winner = Some((to_idx, true));
                    break;
                }
            }
        }
    }
    let Some((to_idx, hand_over)) = winner else {
        return false;
    };
    {
        let mm = mem(&mut mobs[from_idx]);
        mm.walk_target.clear();
        mm.look_target.clear();
        mm.potential_job_site.clear();
    }
    crate::mobs::villager::clear_memory_dimension(
        &mut mobs[from_idx],
        "minecraft:potential_job_site",
    );
    if hand_over {
        let to = &mut mobs[to_idx];
        if brain(to).is_none() {
            let seed = i64::from(to.id);
            init(to, w.game_time, w.day_time, seed);
        }
        let mm = mem(to);
        mm.walk_target.set(WalkTarget::block(pos, speed, 1));
        mm.look_target.set(Tracker::Block(pos));
        mm.potential_job_site.set(pos);
        crate::mobs::villager::clear_memory_dimension(to, "minecraft:potential_job_site");
    }
    true
}

pub(super) fn reset_profession(m: &mut Mob, cx: &mut Bx) -> bool {
    if mem(m).job_site.present() {
        return false;
    }
    if can_reset_profession(m, cx.w.professions) {
        crate::mobs::villager::set_profession(
            m,
            cx.w.professions,
            usize::from(crate::mobs::villager::NONE),
        );
        cx.refresh = true;
        true
    } else {
        false
    }
}

pub(super) fn assign_profession(m: &mut Mob, cx: &mut Bx, r: &mut bool) -> bool {
    if cx.w.professions.state_index(&m.extra.profession).is_none() {
        return false;
    }
    let Some(p) = mem(m).potential_job_site.value() else {
        return false;
    };
    if !closer_to_center(p, m.position, 2.0) {
        return false;
    }
    let dimension = crate::mobs::villager::memory_dimension(m, "minecraft:potential_job_site");
    let mm = mem(m);
    mm.potential_job_site.clear();
    mm.job_site.set(p);
    crate::mobs::villager::set_memory_dimension(m, "minecraft:job_site", dimension);
    crate::mobs::villager::clear_memory_dimension(m, "minecraft:potential_job_site");
    happy_particles(m, cx);
    *r = true;
    if m.extra.profession.index() != Some(crate::mobs::villager::NONE) {
        return true;
    }
    if let Some(j) = poi_at(cx.w, p[0], p[1], p[2]).and_then(|p| cx.w.professions.job(p)) {
        crate::mobs::villager::set_profession(m, cx.w.professions, j);
        cx.refresh = true;
    }
    true
}

pub(super) fn validate_poi(
    m: &mut Mob,
    cx: &mut Bx,
    filter: PoiFilter,
    which: &mut PoiMem,
    running: &mut bool,
) -> bool {
    let Some(p) = which.get(m) else { return false };
    if !closer_to_center(p, m.position, 16.0) {
        return false;
    }
    if !poi_exists(m, cx.w, p, filter) {
        which.clear(m);
    } else if cx.w.has_tag(
        "minecraft:villagers_can_sleep_on_bed",
        cx.w.block_name(p[0], p[1], p[2]),
    ) && cx.w.prop(p[0], p[1], p[2], "occupied") == Some("true")
        && !crate::mobs::villager::sleeping(m)
    {
        // ValidateNearbyPoi.bedIsOccupied: someone else sleeps there.
        which.clear(m);
    }
    *running = true;
    true
}

#[cfg(test)]
mod yield_job_site_tests {
    use super::*;

    fn drain_yield_events(
        mobs: &mut crate::join_seq::JoinList<Mob>,
        w: &MobWorld,
        events: &mut Vec<MobEvent>,
    ) -> usize {
        let mut yielded = 0;
        for event in events.drain(..) {
            if let MobEvent::VillagerYieldJobSite {
                from,
                pos,
                speed,
                candidates,
            } = event
                && apply_yield_job_site(mobs, w, from, pos, speed, &candidates)
            {
                yielded += 1;
            }
        }
        yielded
    }

    #[test]
    fn unemployed_villager_does_not_yield_to_unreachable_trapped_villager() {
        let mut fx = test_world::Fixture::new();
        fx.set(1, 64, 0, "minecraft:lectern");
        // Trapped jobless traded librarian in a sealed 1x1 stone cell 4 blocks away (within 16-block sensor).
        fx.build_cell(0, 4);
        let mut lent = crate::health::LentLevel::take(&mut fx.world);

        let unemployed = test_world::villager(1, Vec3::new(0.5, 64.0, 0.5));
        let mut trapped = test_world::villager(2, Vec3::new(0.5, 64.0, 4.5));
        trapped.extra.profession =
            crate::mobs::villager::ProfessionState::from_id("minecraft:librarian");
        trapped.extra.villager_level = 2;
        trapped.extra.trade = Some(Box::new(crate::merchant::Trader {
            xp: 5,
            ..Default::default()
        }));

        let mut mobs: crate::join_seq::JoinList<Mob> = [unemployed, trapped].into_iter().collect();
        // Explicitly test YieldJobSite when the unemployed villager holds potential_job_site and sees trapped.
        init(&mut mobs[0], 1, 3_000, 1);
        mem(&mut mobs[0]).potential_job_site.set([1, 64, 0]);
        mem(&mut mobs[0]).mobs.set(vec![Who::Mob(2)]);
        let others = [
            mobs[0].seen(None, fx.items()),
            mobs[1].seen(None, fx.items()),
        ];
        let w = fx.mob_world(&others, 1, 3_000);
        let mut events = Vec::new();
        {
            let mut lr = fx.damage_level(&mut lent);
            let mut cx = Bx {
                w: &w,
                level: &mut lr,
                events: &mut events,
                now: 1,
                delta: 1,
                refresh: false,
            };
            assert!(yield_job_site(&mut mobs[0], &mut cx));
        }
        assert_eq!(
            drain_yield_events(&mut mobs, &w, &mut events),
            0,
            "unreachable trapped librarian must not take the workstation"
        );
        assert_eq!(
            mem_ref(&mobs[0]).and_then(|mm| mm.potential_job_site.value()),
            Some([1, 64, 0]),
            "unemployed villager keeps its potential_job_site"
        );
        assert_eq!(
            potential_job_site(&mobs[1]),
            None,
            "trapped villager does not receive potential_job_site"
        );

        // Running the brain completes job acquisition instead of looping forever.
        for t in 2..=120 {
            let others = [
                mobs[0].seen(None, fx.items()),
                mobs[1].seen(None, fx.items()),
            ];
            let w = fx.mob_world(&others, t, 3_000);
            let mut events = Vec::new();
            {
                let mut lr = fx.damage_level(&mut lent);
                tick(&mut mobs[0], &w, &mut lr, &mut events);
            }
            drain_yield_events(&mut mobs, &w, &mut events);
            if mobs[0].extra.profession
                == crate::mobs::villager::ProfessionState::from_id("minecraft:librarian")
            {
                break;
            }
        }
        assert_eq!(
            mobs[0].extra.profession,
            crate::mobs::villager::ProfessionState::from_id("minecraft:librarian"),
            "unemployed villager must claim the lectern despite the trapped librarian nearby"
        );
    }

    #[test]
    fn unemployed_villager_hands_over_workstation_to_reachable_jobless_villager() {
        let mut fx = test_world::Fixture::new();
        fx.set(1, 64, 0, "minecraft:lectern");
        let mut lent = crate::health::LentLevel::take(&mut fx.world);

        // Unemployed villager further away holding potential_job_site; reachable jobless librarian nearby.
        let unemployed = test_world::villager(1, Vec3::new(5.5, 64.0, 0.5));
        let mut nearby = test_world::villager(2, Vec3::new(0.5, 64.0, 4.5));
        nearby.extra.profession =
            crate::mobs::villager::ProfessionState::from_id("minecraft:librarian");
        nearby.extra.villager_level = 2;
        nearby.extra.trade = Some(Box::new(crate::merchant::Trader {
            xp: 5,
            ..Default::default()
        }));

        let mut mobs: crate::join_seq::JoinList<Mob> = [unemployed, nearby].into_iter().collect();
        init(&mut mobs[0], 1, 3_000, 1);
        mem(&mut mobs[0]).potential_job_site.set([1, 64, 0]);
        mem(&mut mobs[0])
            .walk_target
            .set(WalkTarget::block([1, 64, 0], 0.5, 1));
        mem(&mut mobs[0])
            .look_target
            .set(Tracker::Block([1, 64, 0]));
        mem(&mut mobs[0]).mobs.set(vec![Who::Mob(2)]);

        let others = [
            mobs[0].seen(None, fx.items()),
            mobs[1].seen(None, fx.items()),
        ];
        let w = fx.mob_world(&others, 1, 3_000);
        let mut events = Vec::new();
        {
            let mut lr = fx.damage_level(&mut lent);
            let mut cx = Bx {
                w: &w,
                level: &mut lr,
                events: &mut events,
                now: 1,
                delta: 1,
                refresh: false,
            };
            assert!(yield_job_site(&mut mobs[0], &mut cx));
        }
        assert_eq!(
            drain_yield_events(&mut mobs, &w, &mut events),
            1,
            "reachable jobless librarian should receive the workstation"
        );
        let from_mm = mem_ref(&mobs[0]).unwrap();
        assert_eq!(from_mm.potential_job_site.value(), None);
        assert_eq!(from_mm.walk_target.value(), None);
        assert_eq!(from_mm.look_target.value(), None);

        let to_mm = mem_ref(&mobs[1]).unwrap();
        assert_eq!(to_mm.potential_job_site.value(), Some([1, 64, 0]));
        assert_eq!(
            to_mm.walk_target.value(),
            Some(WalkTarget::block([1, 64, 0], 0.5, 1))
        );
        assert_eq!(to_mm.look_target.value(), Some(Tracker::Block([1, 64, 0])));
    }
}
