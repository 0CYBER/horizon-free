//! PURPOSE: ticks items, experience orbs, primed TNT and falling blocks in the order
//! they joined the level, between the other kinds' batches.
//! WHY: `ServerLevel.tick` ticks every entity in join order, one kind among
//! the rest. A fixed item batch between the carts and the mobs split a
//! cart from its rider (#31029), just as a fixed TNT batch let a boat move
//! before an earlier TNT blew up (#6509).
//! REFS: vanilla `ServerLevel.tick` (`entityTickList.forEach`),
//! `EntityTickList`; `join_seq.rs`; `tools/test_tick_order_parity.py`.
//! LOGS: none. READS-BY: `Game::tick_world`, `tick_mobs`.
//! ENDS-WHEN: every kind ticks from the join-order walk.

use super::{Game, Result};
use horizon_client::join_seq::JoinSeq;
use horizon_client::random_source;
use horizon_core::geometry::Vec3;
use horizon_core::random::RandomSource as _;

/// Progress through this level's ordered entity turns.
#[derive(Default, Clone)]
pub(super) struct OrderedTicks {
    /// Joins at or above this started after the tick began; they tick next tick.
    /// The general rows' pass (`general/tick.rs`) shares the same cutoff.
    pub(in crate::game) born: JoinSeq,
    /// The last join number ticked, if any: later ones are still to come.
    pub(super) done: Option<JoinSeq>,
    /// Joins below this have had their spawn packet; the ones above joined
    /// since (a summoned falling block, a lit TNT) and tick after it goes out.
    pub(super) announced: JoinSeq,
    /// For each batch of another kind, in tick order (see [`Batch`]): the
    /// lowest join number among it and every batch after it.
    suffix_min: [JoinSeq; Batch::COUNT],
    /// The earliest waiting armor stand's join this tick, or [`JoinSeq::MAX`]
    /// when none waits. Projectiles at or after it tick after those stands.
    late_stand_cut: Option<JoinSeq>,
    /// Adjacent item turns share the level's merge index and movements.
    pub(super) items: super::item_entities::ItemTurns,
    /// The orbs' lava random, made on first use.
    lava_random: Option<horizon_core::random::LegacyRandom>,
    unsimulated: Option<super::native_ticks::TickRound>,
    /// Scratch schedule reused by each ordered pass in a level tick. The
    /// entity lists can change between passes, so this only retains capacity;
    /// entries are rebuilt from the live lists every time: the place in the
    /// tick order, the kind and the join number.
    pending_buf: Vec<(JoinSeq, Pending, JoinSeq)>,
    /// The level's entities out of the tick order or back in it at its end:
    /// each level keeps its own (`levels.rs` swaps it in with the lists).
    pub(super) restarts: TickRestarts,
    /// The falling blocks (id, join) that ended a tick still falling with a part listening to
    /// `falling_tick`, delivered after the pass.
    pub(super) falling_ticked: Vec<(u32, JoinSeq)>,
    /// Unridden minecarts that joined after an entity of a later batch. They
    /// tick after that batch, with the ordered entities before their turn.
    pub(super) deferred_carts: Vec<(JoinSeq, u32)>,
}

/// Changes to one level's `EntityTickList` after the entities join.
#[derive(Default, Clone)]
pub(super) struct TickRestarts {
    /// The entities (by join number) in chunks that do not tick entities,
    /// with when they were first found there: they are out of the tick list
    /// until their chunk ticks (`onTickingEnd`).
    idle: horizon_client::fast_hash::FxHashMap<JoinSeq, u64>,
    /// Counts the entities found idle, in the order they were.
    idle_clock: u64,
    /// The entities that started ticking again since they joined, by join
    /// number: `EntityTickList.add` put them at the end of the tick order,
    /// at this number.
    restarted: horizon_client::fast_hash::FxHashMap<JoinSeq, JoinSeq>,
}

impl OrderedTicks {
    /// Where the entity that joined as `join` is in the tick order: where it
    /// joined, or where it last started ticking again.
    pub(super) fn tick_key(&self, join: JoinSeq) -> JoinSeq {
        self.restarts.restarted.get(&join).copied().unwrap_or(join)
    }

    /// The stands an earlier shulker reaches tick after the mobs. They take
    /// the projectile batch's place in the join-order suffix: an orb, TNT,
    /// falling block or projectile that joined after one waits for the stand's
    /// late tick.
    pub(in crate::game) fn hold_after_late_stands(
        &mut self,
        joins: &std::collections::HashSet<JoinSeq>,
    ) {
        if let Some(join) = joins.iter().copied().min() {
            self.late_stand_cut = Some(join);
            let slot = &mut self.suffix_min[Batch::Projectiles as usize];
            *slot = (*slot).min(join);
        }
    }

    /// The earliest waiting armor stand's join this tick, or [`JoinSeq::MAX`].
    pub(in crate::game) fn late_stand_cut(&self) -> JoinSeq {
        self.late_stand_cut.unwrap_or(JoinSeq::MAX)
    }

    /// The earliest general row's join, or [`JoinSeq::MAX`] when none is due.
    pub(in crate::game) fn general_min(&self) -> JoinSeq {
        self.suffix_min[Batch::General as usize]
    }

    /// Treat every entity that has joined so far as already announced, so
    /// the early ordered passes include them (tests of the join-order walk).
    #[cfg(test)]
    pub(in crate::game) fn announce_through(&mut self, join: JoinSeq) {
        self.announced = self.announced.max(join);
    }
}

/// The batches of the other kinds, in the order they tick.
#[derive(Clone, Copy)]
pub(super) enum Batch {
    /// The stands tick at this batch, except the ones an earlier shulker
    /// can reach, which tick after the mobs instead, behind its lid push
    /// (`late_armor_stand_joins` in `tick_world`).
    ArmorStands,
    Boats,
    Carts,
    Tridents,
    Rockets,
    Mobs,
    Projectiles,
    /// The general rows tick last of the kinds (`general/tick.rs`): a slot
    /// of its own keeps every earlier batch's `ordered_before` draining the
    /// orbs, TNT and falling blocks that joined before the earliest general
    /// row, so the mobile kinds keep their join order against them.
    General,
}

impl Batch {
    const COUNT: usize = 8;
}

#[derive(Clone, Copy)]
enum Pending {
    Orb,
    Tnt,
    Falling,
    Unsimulated,
}

/// Whether an `OtherEntity` is kept without simulation (displays, markers,
/// interactions) rather than ticked by its own pass or quarantined.
fn is_unsimulated_other(o: &super::commands::OtherEntity) -> bool {
    o.knot_check.is_none() && o.eye.is_none() && !super::general::quarantined_kind(&o.kind)
}

impl Game<'_> {
    /// `PersistentEntitySectionManager.startTicking`: an idle orb, primed TNT
    /// or falling block whose chunk now ticks entities (a piston pushed it into
    /// one, or the chunk's tickets changed) goes to the end of the tick order
    /// (`EntityTickList.add`), behind everything that ticked meanwhile. Those
    /// that start together keep the order they went idle in: the order they
    /// came into their section, which `getEntities` (the piston's push, the
    /// chunk's status change) walks.
    fn restart_woken_entities(&mut self) {
        if self.ordered.restarts.idle.is_empty() && self.ordered.restarts.restarted.is_empty() {
            return;
        }
        let entity_ticking = self.entity_ticking_area();
        let position = |game: &Self, join: JoinSeq| {
            game.tnts
                .locate(join)
                .map(|i| game.tnts[i].position)
                .or_else(|| game.falling.locate(join).map(|i| game.falling[i].position))
                .or_else(|| game.orbs.locate(join).map(|i| game.orbs[i].position))
                .or_else(|| game.dropped.locate(join).map(|i| game.dropped[i].position))
                .or_else(|| game.others.locate(join).map(|i| game.others[i].position))
        };
        let idle = std::mem::take(&mut self.ordered.restarts.idle);
        let mut woken = Vec::new();
        for (join, since) in idle {
            match position(self, join) {
                Some(at) if entity_ticking(at.x.floor() as i32, at.z.floor() as i32) => {
                    woken.push((since, join));
                }
                Some(_) => {
                    self.ordered.restarts.idle.insert(join, since);
                }
                None => {}
            }
        }
        woken.sort_unstable();
        for (_, join) in woken {
            self.ordered
                .restarts
                .restarted
                .insert(join, JoinSeq::restart());
        }
        let gone: Vec<JoinSeq> = self
            .ordered
            .restarts
            .restarted
            .keys()
            .copied()
            .filter(|&join| position(self, join).is_none())
            .collect();
        for join in gone {
            self.ordered.restarts.restarted.remove(&join);
        }
    }

    /// `onTickingEnd`: the entity that joined as `join` is in a chunk that
    /// does not tick entities, out of the tick order until it ticks again.
    pub(super) fn went_idle(&mut self, join: JoinSeq) {
        let restarts = &mut self.ordered.restarts;
        if !restarts.idle.contains_key(&join) {
            restarts.idle_clock += 1;
            restarts.idle.insert(join, restarts.idle_clock);
        }
    }

    /// `ServerLevel.tickPassenger` runs the riders at their root's turn.
    /// Counting a passenger's own join here can hold an earlier item behind
    /// its vehicle, or let a later one between the vehicle and its rider.
    fn first_mob_turn(&self) -> Option<JoinSeq> {
        if self.dropped.is_empty() {
            return self.mobs.min_join();
        }
        // Only a ride needs the parent and join lookups. Keep the lists in
        // their original order for the actual vehicle and mob ticks.
        let mut rides = None;
        self.mobs
            .iter()
            .map(|mob| {
                let Some(parent) = mob.extra.mount else {
                    return mob.join;
                };
                let turns = rides.get_or_insert_with(|| {
                    self.carts
                        .iter()
                        .map(|c| (c.id, (c.join, None)))
                        .chain(self.boats.iter().map(|b| (b.id, (b.join, None))))
                        .chain(self.mobs.iter().map(|m| (m.id, (m.join, m.extra.mount))))
                        .collect::<horizon_client::fast_hash::FxHashMap<_, _>>()
                });
                let root = super::pick_entity::root_with_parents(parent, &|id| turns.get(&id)?.1);
                turns.get(&root).map_or(mob.join, |&(join, _)| join)
            })
            .min()
    }

    /// A level tick starts: what has joined so far ticks this tick.
    pub(super) fn begin_ordered_ticks(&mut self) {
        let _span = horizon_client::spans::guard("ordered_ticks");
        self.clear_pre_ticked_mobs();
        self.restart_woken_entities();
        let pending_buf = std::mem::take(&mut self.ordered.pending_buf);
        let mut falling_ticked = std::mem::take(&mut self.ordered.falling_ticked);
        falling_ticked.clear();
        let firsts = [
            self.armor_stands.min_join(),
            self.boats.min_join(),
            self.carts.min_join(),
            self.tridents.min_join(),
            self.rockets.min_join(),
            self.first_mob_turn(),
            self.creatures.projectiles.min_join(),
            self.resident_entities.general.rows.min_join(),
        ];
        // A batch ticks whole, so an ordered entity goes after the
        // last batch that holds anything that joined before it.
        let mut suffix_min = [JoinSeq::MAX; Batch::COUNT];
        let mut lowest = JoinSeq::MAX;
        for (slot, first) in suffix_min.iter_mut().zip(firsts).rev() {
            lowest = lowest.min(first.unwrap_or(JoinSeq::MAX));
            *slot = lowest;
        }
        let born = JoinSeq::upcoming();
        let mut items = std::mem::take(&mut self.ordered.items);
        items.start(self, born, suffix_min[Batch::Mobs as usize]);
        self.ordered = OrderedTicks {
            announced: self.ordered.announced,
            born,
            items,
            done: None,
            suffix_min,
            late_stand_cut: None,
            lava_random: None,
            unsimulated: None,
            pending_buf,
            restarts: std::mem::take(&mut self.ordered.restarts),
            falling_ticked,
            deferred_carts: Vec::new(),
        };
    }

    /// A later batch holds an entity that joined before `join`, so this
    /// vehicle must wait until that batch has ticked.
    pub(super) fn blocked_by_later(&self, next: Batch, join: JoinSeq) -> bool {
        self.ordered.born != JoinSeq::UNJOINED && self.ordered.suffix_min[next as usize] < join
    }

    /// Whether an ordered entity joined before `join` and has not ticked yet.
    pub(super) fn ordered_pending_before(&self, join: JoinSeq) -> bool {
        let ordered = &self.ordered;
        if ordered.items.due_before(join) {
            return true;
        }
        let done = ordered.done;
        let due = |entity_join: JoinSeq| {
            let key = ordered.tick_key(entity_join);
            key < join && key < ordered.born && done.is_none_or(|d| key > d)
        };
        (self.orbs.min_join().is_some_and(|j| j < join) && self.orbs.iter().any(|o| due(o.join)))
            || (self.tnts.min_join().is_some_and(|j| j < join)
                && self.tnts.iter().any(|t| due(t.join)))
            || (self.falling.min_join().is_some_and(|j| j < join)
                && self.falling.iter().any(|f| due(f.join)))
            || (self.others.min_join().is_some_and(|j| j < join)
                && self
                    .others
                    .iter()
                    .any(|o| is_unsimulated_other(o) && due(o.join)))
    }

    pub(super) fn defer_cart(&mut self, join: JoinSeq, id: u32) {
        self.ordered.deferred_carts.push((join, id));
    }

    /// Tick the ordered entities that joined before `cut` and have not yet
    /// ticked this tick, in join order.
    pub(super) fn run_ordered_ticks(&mut self, cut: JoinSeq, late: bool) -> Result<()> {
        let _span = horizon_client::spans::guard("ordered_ticks");
        // A landing falling block sends each player tracking it a packet: they reach a player's
        // network thread together at the pass's end, not one wake at a time.
        let holding = horizon_client::lan::Holding::start();
        let result = self.tick_in_join_order(cut, late);
        drop(holding);
        if let Some(host) = &self.lan {
            horizon_client::lan::flush_all(host.hub.guests.iter().map(|g| &g.sender));
        }
        result
    }

    fn tick_in_join_order(&mut self, cut: JoinSeq, late: bool) -> Result<()> {
        self.native_ordered_entity_sizes();
        let mut first_error = None;
        let mut followed = None;
        let mut events = false;
        let entity_ticking = self.entity_ticking_area();
        // Who ticks in this run, sorted once: entities that join meanwhile are
        // at or above `born`, so the set cannot grow, only lose the removed.
        let (done, born, announced) =
            (self.ordered.done, self.ordered.born, self.ordered.announced);
        // The late pass holds only TNT and falling blocks the early passes left
        // for it, however far those went on in the join order: an orb that
        // joined after them ticked there already (#17269).
        let wanted = |j: JoinSeq| (late || done.is_none_or(|d| j > d)) && j < cut && j < born;
        if !late && !self.others.is_empty() && self.ordered.unsimulated.is_none() {
            self.ordered.unsimulated = Some(self.native_tick_round());
        }
        let mut unsimulated_round = self.ordered.unsimulated.take();
        let mut pending = std::mem::take(&mut self.ordered.pending_buf);
        pending.clear();
        let ordered = &self.ordered;
        let mut offer = |join: JoinSeq, kind: Pending| {
            let j = ordered.tick_key(join);
            // Orbs and unsimulated entities are announced/told on the main pass;
            // TNT and falling blocks that joined since the last packets wait for them.
            let right_pass = match kind {
                Pending::Orb | Pending::Unsimulated => !late,
                _ => late == (j >= announced),
            };
            if right_pass && wanted(j) {
                pending.push((j, kind, join));
            }
        };
        self.orbs.iter().for_each(|e| offer(e.join, Pending::Orb));
        self.tnts.iter().for_each(|e| offer(e.join, Pending::Tnt));
        self.falling
            .iter()
            .for_each(|e| offer(e.join, Pending::Falling));
        if let Some(round) = unsimulated_round.as_ref().filter(|r| r.has_each()) {
            for o in self.others.iter() {
                if is_unsimulated_other(o) && round.each(&o.kind) {
                    offer(o.join, Pending::Unsimulated);
                }
            }
        }
        pending.sort_unstable_by_key(|&(j, _, _)| j);
        let has_tnt_or_falling = pending
            .iter()
            .any(|&(_, kind, _)| matches!(kind, Pending::Tnt | Pending::Falling));
        let mut round = has_tnt_or_falling.then(|| self.native_tick_round());
        // EntityGetter.getEntityCollisions: the boxes that stop these moves (a
        // boat, a shulker, a happy ghast held still), gathered once for the
        // run and again after an explosion, which can move or remove them.
        let mut obstacles: Option<horizon_client::entities::ObstacleGrid> = None;
        let mut nearby = Vec::new();
        // Where the next falling block stands: they tick in join order.
        let mut next_falling = 0;
        for (key, kind, join) in pending.drain(..) {
            if !late {
                self.tick_items_before(key, &mut obstacles);
            }
            // The furthest join ticked: the late pass's earlier joins do not
            // move it back over an orb that ticked before them.
            self.ordered.done = Some(self.ordered.done.map_or(key, |d| d.max(key)));
            // ServerLevel.tick: only entities in entity-ticking chunks tick.
            match kind {
                Pending::Tnt => {
                    let Some(i) = self.tnts.locate(join) else {
                        continue;
                    };
                    let at = self.tnts[i].position;
                    if entity_ticking(at.x.floor() as i32, at.z.floor() as i32) {
                        let id = self.tnts[i].id;
                        let ticks = match round.as_mut() {
                            Some(r) => {
                                let listening = r.listening();
                                let ok = self.native_tick_pre_one(r, id, "minecraft:tnt");
                                if listening {
                                    obstacles = None;
                                }
                                ok
                            }
                            None => true,
                        };
                        if !ticks || self.target_removed(&super::commands::Target::Tnt(id)) {
                            continue;
                        }
                        let Some(i) = self.tnts.locate(join) else {
                            continue;
                        };
                        #[cfg(feature = "state-digest")]
                        self.trace_dispatch(&self.tnts[i], false);
                        let t = &self.tnts[i];
                        let area = t.bounds().expand_towards(t.velocity);
                        obstacles
                            .get_or_insert_with(|| {
                                horizon_client::entities::ObstacleGrid::new(
                                    self.item_entity_collisions(),
                                )
                            })
                            .near(area.inflate(Vec3::new(1.0, 1.0, 1.0)), &mut nearby);
                        let count = self.tnts.len();
                        if let Err(e) = self.tick_one_tnt(i, &nearby) {
                            first_error.get_or_insert(e);
                        }
                        if self.tnts.len() < count {
                            obstacles = None;
                        }
                        if let Some(r) = round.as_ref() {
                            self.native_tick_post_one(r, id, "minecraft:tnt");
                            if r.listening() {
                                obstacles = None;
                            }
                        }
                    } else {
                        self.went_idle(join);
                    }
                }
                Pending::Falling => {
                    let Some(i) = self.falling.locate_hinted(join, next_falling) else {
                        continue;
                    };
                    next_falling = i + 1;
                    let at = self.falling[i].position;
                    if entity_ticking(at.x.floor() as i32, at.z.floor() as i32) {
                        let id = self.falling[i].id;
                        let ticks = match round.as_mut() {
                            Some(r) => {
                                let listening = r.listening();
                                let ok = self.native_tick_pre_one(r, id, "minecraft:falling_block");
                                if listening {
                                    obstacles = None;
                                }
                                ok
                            }
                            None => true,
                        };
                        if !ticks || self.target_removed(&super::commands::Target::Falling(id)) {
                            continue;
                        }
                        let Some(i) = self.falling.locate_hinted(join, i) else {
                            continue;
                        };
                        events = true;
                        #[cfg(feature = "state-digest")]
                        self.trace_dispatch(&self.falling[i], false);
                        let f = &self.falling[i];
                        let area = f.bounds().expand_towards(f.velocity);
                        obstacles
                            .get_or_insert_with(|| {
                                horizon_client::entities::ObstacleGrid::new(
                                    self.item_entity_collisions(),
                                )
                            })
                            .near(area.inflate(Vec3::new(1.0, 1.0, 1.0)), &mut nearby);
                        if let Err(e) = self.tick_one_falling(i, &nearby) {
                            first_error.get_or_insert(e);
                        }
                        if let Some(r) = round.as_ref() {
                            self.native_tick_post_one(r, id, "minecraft:falling_block");
                            if r.listening() {
                                obstacles = None;
                            }
                        }
                    } else {
                        self.went_idle(join);
                    }
                }
                Pending::Orb => {
                    let Some(i) = self.orbs.locate(join) else {
                        continue;
                    };
                    let at = self.orbs[i].position;
                    if !entity_ticking(at.x.floor() as i32, at.z.floor() as i32) {
                        self.went_idle(join);
                        continue;
                    }
                    #[cfg(feature = "state-digest")]
                    self.trace_dispatch(&self.orbs[i], false);
                    // ExperienceOrb.tick runs scanForMerges before it moves.
                    // An orb absorbed here is gone before its own turn's
                    // lookup finds it.
                    if self.remote.is_none() {
                        self.merge_orb(i);
                    }
                    // Merges and targeting hooks may remove or shift this orb.
                    let Some(i) = self.orbs.locate_hinted(join, i) else {
                        continue;
                    };
                    let followed = followed.get_or_insert_with(|| self.orb_followed());
                    let target = self.orb_target(i, followed);
                    let Some(i) = self.orbs.locate_hinted(join, i) else {
                        continue;
                    };
                    // A block of slack around the move: gravity and the pull
                    // towards a player change it before it is made.
                    let o = &self.orbs[i];
                    let area = o.bounds().expand_towards(o.velocity);
                    obstacles
                        .get_or_insert_with(|| {
                            horizon_client::entities::ObstacleGrid::new(
                                self.item_entity_collisions(),
                            )
                        })
                        .near(area.inflate(Vec3::new(1.0, 1.0, 1.0)), &mut nearby);
                    let orb_id = self.orbs[i].id;
                    // The orb's saved `Invulnerable` refuses lava and its burn alike.
                    let refuses = [
                        self.saved_refuses_damage(orb_id, "minecraft:lava", false),
                        self.saved_refuses_damage(orb_id, "minecraft:on_fire", false),
                    ];
                    let silent = self
                        .persist
                        .raw
                        .get(&orb_id)
                        .is_some_and(|tag| horizon_client::entity_nbt::flag(tag, "Silent"));
                    let registry = &self.pack.assets.registry;
                    let tags = world_items!(self);
                    let block_registries = &self.pack.block_registries;
                    let hooks = &self.damage_hooks;
                    let o = &mut self.orbs[i];
                    // An orb has no random of its own here: lava draws from one
                    // made on first use, apart from the level stream.
                    let random = &mut self.ordered.lava_random;
                    let mut next_float = || {
                        random
                            .get_or_insert_with(random_source::entity)
                            .next_float()
                    };
                    let (stays, step) = {
                        let audio = &mut self.audio;
                        let mut on_sound = |pos: [f64; 3], pitch: f32| {
                            audio.play("minecraft:entity.generic.burn", Some(pos), 0.4, pitch);
                        };
                        o.tick_among_with_hook(
                            &mut self.world,
                            self.res.facts(),
                            self.collision,
                            target,
                            self.remote.is_none(),
                            &mut next_float,
                            Some(self.border.geometry()),
                            &self.res.motion().fluids,
                            &self.loop_context,
                            if silent { None } else { Some(&mut on_sound) },
                            &nearby,
                            Some(world_movement!(self)),
                            &mut |world, damage| {
                                let (damage_type, vanilla) = if damage == "minecraft:on_fire" {
                                    ("minecraft:on_fire", refuses[1])
                                } else {
                                    ("minecraft:lava", refuses[0])
                                };
                                let source = horizon_client::health::HurtSource {
                                    damage_type,
                                    causing: 0,
                                    direct: 0,
                                    position: None,
                                };
                                horizon_client::health::DamageLevel::of(
                                    world,
                                    registry,
                                    Some(tags),
                                    Some(block_registries),
                                    hooks,
                                )
                                .invulnerability_check(
                                    horizon_client::health::Hurting::Entity(
                                        orb_id as i32,
                                        "minecraft:experience_orb",
                                        source,
                                    ),
                                    vanilla,
                                )
                            },
                        )
                    };
                    // PowderSnowBlock.entityInside during the move, before an
                    // orb that is done is removed.
                    let snow = (o.previous, o.position, o.bounds(), o.velocity);
                    if step.clear_freeze {
                        if let Some(horizon_core::nbt::Tag::Compound(raw)) =
                            self.persist.raw.get_mut(&orb_id)
                        {
                            raw.remove(&"TicksFrozen".into());
                        }
                        // Entity.applyEffectsFromBlocks checks rain at the new
                        // position after all the cauldron hits, before next baseTick.
                        if self.in_rain(snow.1, snow.2.max_position().y) {
                            self.orbs[i].fire_ticks = 0;
                        }
                    }
                    self.entity_powder_snow_particles(snow.0, snow.1, snow.2, snow.3, false);
                    // Its move is filed at once, also for an orb about to go.
                    let (from, to) = (snow.0, snow.1);
                    self.entity_section_step(orb_id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
                    self.orb_moved(i, step);
                    // `ExperienceOrb.tick`'s `applyEffectsFromBlocks`: a cactus pricks it.
                    if !stays || self.orb_cactus_hits(i) {
                        self.orbs.remove(i);
                    }
                }
                Pending::Unsimulated => {
                    let Some(i) = self.others.locate(join) else {
                        continue;
                    };
                    let at = self.others[i].position;
                    if !entity_ticking(at.x.floor() as i32, at.z.floor() as i32) {
                        self.went_idle(join);
                        continue;
                    }
                    let (id, kind) = (self.others[i].id, self.others[i].kind.clone());
                    if let Some(round) = unsimulated_round.as_mut()
                        && self.native_tick_pre_one(round, id, &kind)
                    {
                        self.native_tick_post_one(round, id, &kind);
                    }
                    // Even a canceling Pre can move a boat.
                    obstacles = None;
                }
            }
        }
        if !late {
            self.tick_items_before(cut, &mut obstacles);
            self.flush_ordered_item_removals();
        }
        self.ordered.unsimulated = unsimulated_round;
        if let Some(r) = round {
            self.native_tick_post_batch(r);
        }
        self.ordered.pending_buf = pending;
        self.deliver_falling_ticks();
        if events && let Err(e) = self.process_level_events() {
            first_error.get_or_insert(e);
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Before a batch of another kind ticks: the ordered entities that
    /// joined before everything still to tick in the batches from this one on.
    pub(super) fn ordered_before(&mut self, batch: Batch) -> Result<()> {
        let cut = self.ordered.suffix_min[batch as usize];
        if cut == JoinSeq::MAX {
            return Ok(());
        }
        self.run_ordered_ticks(cut, false)
    }

    /// An item between two independent vehicles must get its turn before
    /// the second one can collect it. Stop at any still waiting batch, which
    /// includes a mob passenger at its vehicle's join. A vehicle that rides
    /// another entity does not introduce a new root turn.
    pub(super) fn advance_items_before_vehicle(
        &mut self,
        next: Batch,
        id: u32,
        join: JoinSeq,
    ) -> Result<bool> {
        let cut = join.min(self.ordered.suffix_min[next as usize]);
        if !self.ordered.items.due_before(cut) || self.vehicle_rides(id) {
            return Ok(false);
        }
        // Use the whole ordered walk: advancing items alone could skip an
        // earlier explosion or landing. Either can remove or move vehicles.
        self.run_ordered_ticks(cut, false)?;
        self.vehicles_ticking(true);
        Ok(true)
    }

    /// Drains the ordered entities that joined before `cut` and have not
    /// ticked this tick.
    pub(in crate::game) fn ordered_before_cut(&mut self, cut: JoinSeq) -> Result<()> {
        if cut == JoinSeq::MAX {
            return Ok(());
        }
        self.run_ordered_ticks(cut, false)
    }

    /// The ordinary pickup point. If no other batch remains, finish the
    /// items here, even when the next batch's cut would skip the walk.
    pub(super) fn items_before_mobs(&mut self) -> Result<()> {
        let cut = self.ordered.suffix_min[Batch::Mobs as usize];
        if cut != JoinSeq::MAX || self.ordered.items.due_before(cut) {
            self.run_ordered_ticks(cut, false)?;
        }
        self.finish_item_turns(false);
        Ok(())
    }

    /// Drains the remaining ordered ticks and fires batch hooks for unnamed unsimulated entities.
    pub(super) fn finish_ordered_ticks(&mut self) -> Result<()> {
        self.run_ordered_ticks(JoinSeq::MAX, false)?;
        self.finish_item_turns(true);
        self.tick_unsimulated_others();
        Ok(())
    }

    /// Batch `entity_tick_pre`/`entity_tick_post` for unsimulated entities
    /// (displays, markers, interactions) whose types were not requested via
    /// `entity_tick_each` (named types are delivered in join order inside
    /// `run_ordered_ticks`). Nothing simulates between Pre and Post.
    pub(super) fn tick_unsimulated_others(&mut self) {
        let Some(mut round) = self.ordered.unsimulated.take() else {
            return;
        };
        if !round.is_listening() {
            return;
        }
        let born = self.ordered.born;
        let entity_ticking = self.entity_ticking_area();
        let due: Vec<(JoinSeq, u32, String)> = self
            .others
            .iter()
            .filter(|o| {
                o.join < born
                    && is_unsimulated_other(o)
                    && !round.each(&o.kind)
                    && entity_ticking(o.position.x.floor() as i32, o.position.z.floor() as i32)
            })
            .map(|o| (o.join, o.id, o.kind.clone()))
            .collect();
        for (join, id, kind) in due {
            if self.others.locate(join).is_none() {
                continue;
            }
            self.native_tick_pre_batch(
                &mut round,
                id,
                super::native_ticks::TickKind::Owned(kind.into_boxed_str()),
            );
        }
        self.native_tick_post_batch(round);
    }
}

impl Game<'_> {
    /// `ExperienceOrb.tick`: the move's block effects precede the fall
    /// check. Only a fall left after them runs `fallOn` and posts HIT_GROUND.
    pub(super) fn orb_moved(&mut self, i: usize, step: horizon_client::entities::OrbMove) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        if step.skipped {
            // Canceling Entity.move skips the landing, but not the fluid
            // contact already sampled in baseTick (isInLava skips tick one).
            let orb = &mut self.orbs[i];
            if step.in_water {
                orb.fall_distance = 0.0;
            } else if step.in_lava && orb.ticks > 1 {
                orb.fall_distance *= 0.5;
            }
            return;
        }
        let o = &self.orbs[i];
        let dims = horizon_client::pose::Dimensions::from_array(o.dims());
        let mut fall = self.fall_after_move(
            if step.reset_fall {
                0.0
            } else {
                o.fall_distance
            },
            horizon_world::entity_move::MovementRecord {
                from: step.from,
                to: o.position,
                original: step.original,
            },
            |at| dims.bounds(at),
            step.in_water,
            step.in_lava,
        );
        if o.on_ground {
            if fall > 0.0 {
                // Entity.checkFallDamage: the block's fallOn, then HIT_GROUND.
                let (id, position, bounds) = (o.id, o.position, o.bounds());
                let support = o.support.supporting_block;
                self.non_living_fall_on(id, position, bounds, support, fall);
                self.post_landing_event(position, support, false);
            }
            fall = 0.0;
        }
        self.orbs[i].fall_distance = fall;
    }
}

#[cfg(test)]
mod tests {
    use horizon_client::chunk::Chunk;
    use horizon_client::join_seq::{JoinList, JoinSeq, Joined as _};
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;

    /// In vanilla the first item reaches age 6000 and is discarded, the
    /// hopper minecart runs, then the second item would reach age 6000.
    /// The cart has already taken it by then.
    #[test]
    #[ignore = "daily"]
    fn a_hopper_cart_gets_only_the_expiring_item_that_joined_after_it() {
        check_hopper_order(false, false, false, false, false);
    }

    #[test]
    #[ignore = "daily"]
    fn a_hopper_waits_for_an_item_that_joined_between_carts() {
        check_hopper_order(false, true, false, false, false);
    }

    #[test]
    #[ignore = "daily"]
    fn a_hopper_cart_can_take_an_item_before_its_gateway_turn() {
        check_hopper_order(true, false, false, false, false);
    }

    #[test]
    #[ignore = "daily"]
    fn an_earlier_mob_does_not_hold_an_expiring_item_behind_a_hopper() {
        check_hopper_order(false, false, true, false, false);
    }

    #[test]
    #[ignore = "daily"]
    fn an_earlier_mob_and_cart_keep_hopper_item_order() {
        check_hopper_order(false, true, true, false, false);
    }

    #[test]
    #[ignore = "daily"]
    fn an_earlier_mob_does_not_hold_the_later_expiring_item_behind_a_hopper() {
        check_hopper_order(false, false, true, true, false);
    }

    #[test]
    #[ignore = "daily"]
    fn an_earlier_mob_leaves_a_later_item_for_its_hopper_before_a_projectile() {
        check_hopper_order(false, false, true, false, true);
    }

    fn check_hopper_order(
        gateway: bool,
        earlier_cart: bool,
        earlier_mob: bool,
        reverse_items: bool,
        later_projectile: bool,
    ) {
        use super::super::minecarts::{CartKind, Minecart};
        use horizon_client::entities::ItemEntity;
        use horizon_client::items::ItemStack;
        use horizon_client::mobs::Mob;
        use horizon_core::geometry::Vec3;

        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world_root = game.save.root.clone();
            game.build_registries();
            super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                ChunkPos::new(0, 0),
            );
            game.streaming.forced.insert((0, 0));
            let rail = game
                .pack
                .assets
                .registry
                .default_state("minecraft:rail")
                .unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(8, 63, 8, stone).unwrap();
            game.world.set(8, 64, 8, rail).unwrap();
            let item_at_cart = |id, name| {
                let mut item = ItemEntity::new(
                    id,
                    ItemStack::new(name, 1),
                    Vec3::new(8.5, 65.0, 8.5),
                    Vec3::ZERO,
                    0.0,
                );
                item.age = if gateway { 0 } else { 5999 };
                item.no_gravity = true;
                item
            };
            let mut pig_id = None;
            if earlier_mob {
                game.next_entity += 1;
                let kind = game.res.mob_types()["minecraft:pig"].clone();
                let mut pig = Mob::new(game.next_entity, kind, Vec3::new(12.5, 64.0, 8.5), 0.0);
                pig.no_gravity = true;
                pig.no_ai = true;
                pig_id = Some(pig.id);
                game.mobs.push(pig);
            }
            if earlier_cart {
                // A cart elsewhere in this chunk ticks before the apple, but
                // the hopper must still wait for the apple to expire.
                game.next_entity += 1;
                game.carts.push(Minecart::new(
                    game.next_entity,
                    CartKind::Rideable,
                    Vec3::new(2.5, 64.0625, 8.5),
                ));
            }
            let (first_item, second_item) = if reverse_items {
                ("minecraft:diamond", "minecraft:apple")
            } else {
                ("minecraft:apple", "minecraft:diamond")
            };
            game.next_entity += 3;
            game.dropped
                .push(item_at_cart(game.next_entity - 2, first_item));
            let mut cart = Minecart::new(
                game.next_entity - 1,
                CartKind::Hopper,
                Vec3::new(8.5, 64.0625, 8.5),
            );
            cart.enabled = true;
            game.carts.push(cart);
            game.dropped
                .push(item_at_cart(game.next_entity, second_item));
            if later_projectile {
                use horizon_client::projectiles::{Projectile, ProjectileKind};
                game.next_entity += 1;
                let mut arrow = Projectile::new(
                    ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    Vec3::new(4.0, 70.0, 4.0),
                    None,
                );
                arrow.id = game.next_entity;
                game.creatures.projectiles.push(arrow);
            }

            if gateway {
                use horizon_client::containers::{BlockEntity, EndGateway};
                use horizon_core::position::BlockPos;

                // Both travellers have a loaded exit. The apple leaves first,
                // then the cart takes the diamond before its turn.
                let state = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:end_gateway")
                    .unwrap();
                game.world.set(8, 65, 8, state).unwrap();
                game.world.block_entities.insert(
                    (8, 65, 8),
                    BlockEntity::EndGateway(EndGateway {
                        exit_portal: Some([12, 65, 8]),
                        exact_teleport: true,
                        ..Default::default()
                    }),
                );
                for id in [game.next_entity - 2, game.next_entity] {
                    game.end
                        .travel
                        .travellers
                        .entry(id)
                        .or_default()
                        .enter(BlockPos::new(8, 65, 8));
                }
            }

            game.tick_world(true).unwrap();

            if let Some(id) = pig_id {
                let pig = game.mobs.iter().find(|m| m.id == id).unwrap();
                assert_eq!(pig.age, 1);
            }
            let cargo: Vec<_> = game
                .carts
                .iter()
                .find(|cart| cart.kind == CartKind::Hopper)
                .unwrap()
                .items
                .iter()
                .flatten()
                .map(|stack| (&*stack.item, stack.count))
                .collect();
            let expected = if reverse_items {
                "minecraft:apple"
            } else {
                "minecraft:diamond"
            };
            assert_eq!(cargo, [(expected, 1)]);
            if gateway {
                assert_eq!(game.dropped.len(), 1);
                assert_eq!(&*game.dropped[0].stack.item, "minecraft:apple");
                assert_eq!(game.dropped[0].position.x, 12.5);
            } else {
                assert!(game.dropped.is_empty());
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn items_and_orbs_before_a_mob_vehicle_tick_before_its_earlier_rider() {
        use horizon_client::{
            entities::{ExperienceOrb, ItemEntity},
            items::ItemStack,
            mobs::Mob,
        };
        use horizon_core::geometry::Vec3;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                ChunkPos::new(0, 0),
            );
            game.tickets.update(None);
            let at = Vec3::new(8.5, 65., 8.5);
            let kind = game.res.mob_types()["minecraft:zombie"].clone();
            game.next_entity += 2;
            let root = game.next_entity;
            let mut rider = Mob::new(root - 1, kind.clone(), at, 0.);
            rider.extra.mount = Some(root);
            game.mobs.push(rider);
            for age in [5999, 7, 5999] {
                game.next_entity += 1;
                let mut item = ItemEntity::new(
                    game.next_entity,
                    ItemStack::new("minecraft:apple", 1),
                    at,
                    Vec3::ZERO,
                    0.,
                );
                item.age = age;
                item.no_gravity = true;
                game.dropped.push(item);
                game.next_entity += 1;
                game.orbs.push(ExperienceOrb::new(
                    game.next_entity,
                    Vec3::new(5., 65., 5.),
                    Vec3::ZERO,
                    1,
                ));
            }
            let mut vehicle = Mob::new(root, kind, at, 0.);
            vehicle.extra.rider = Some(root - 1);
            game.mobs.push(vehicle);
            game.ticked_entities_through = game.next_entity;
            game.begin_ordered_ticks();
            game.ordered_before(super::Batch::Mobs).unwrap();

            assert_eq!(game.dropped.len(), 1);
            assert_eq!(game.dropped[0].age, 8);
            assert_eq!(game.orbs.len(), 3);
            assert!(game.orbs.iter().all(|orb| orb.age == 1));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn expiring_items_between_falling_sand_and_tnt_are_gone_by_pass_end() {
        use horizon_client::{entities::ItemEntity, items::ItemStack};
        use horizon_core::geometry::Vec3;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                ChunkPos::new(0, 0),
            );
            game.tickets.update(None);
            for (x, age) in [(4, 5999), (8, 7), (12, 5999)] {
                game.next_entity += 1;
                let mut item = ItemEntity::new(
                    game.next_entity,
                    ItemStack::new("minecraft:apple", 1),
                    Vec3::new(f64::from(x), 65., 8.),
                    Vec3::ZERO,
                    0.,
                );
                item.age = age;
                item.no_gravity = true;
                game.dropped.push(item);
                assert!(game.run_command(&format!(
                    "summon falling_block {x} 70 8 {{BlockState:{{Name:\"minecraft:sand\"}},Time:1}}"
                )));
                assert!(game.run_command(&format!("summon tnt {x} 70 4 {{fuse:80}}")));
            }
            game.ticked_entities_through = game.next_entity;
            game.ordered.announced = JoinSeq::MAX;
            game.begin_ordered_ticks();
            game.run_ordered_ticks(JoinSeq::MAX, false).unwrap();
            assert_eq!(game.dropped.len(), 1);
            assert_eq!(game.dropped[0].age, 8);
            assert_eq!(
                game.falling.iter().map(|f| f.age).collect::<Vec<_>>(),
                [2; 3]
            );
            assert_eq!(
                game.tnts.iter().map(|t| t.fuse).collect::<Vec<_>>(),
                [79; 3]
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn dispatch_ticks_both_owners_of_each_located_kind() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            for x in [4, 12] {
                assert!(game.run_command(&format!("summon tnt {x} 70 4 {{fuse:80}}")));
                assert!(game.run_command(&format!(
                    "summon falling_block {x} 70 8 {{BlockState:{{Name:\"minecraft:sand\"}},Time:1}}"
                )));
                assert!(game.run_command(&format!("summon experience_orb {x} 70 12 {{Value:1}}")));
            }
            // Existing residents whose spawn packets were already announced.
            game.ordered.announced = horizon_client::join_seq::JoinSeq::MAX;
            game.tickets.update(None);
            game.begin_ordered_ticks();
            game.run_ordered_ticks(horizon_client::join_seq::JoinSeq::MAX, false)
                .unwrap();
            assert_eq!(
                game.tnts.iter().map(|t| t.fuse).collect::<Vec<_>>(),
                [79, 79]
            );
            assert_eq!(
                game.falling.iter().map(|f| f.age).collect::<Vec<_>>(),
                [2, 2]
            );
            assert_eq!(game.orbs.iter().map(|o| o.age).collect::<Vec<_>>(), [1, 1]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn lava_cauldron_entity_fixture() {
        use crate::game::commands::Target;
        use std::fmt::Write as _;
        let path = std::env::var_os("HORIZON_CAULDRON_OUTPUT");
        let mut output = String::new();
        super::super::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            game.tickets.update(None);
            let block = |name| game.pack.assets.registry.default_state(name).unwrap();
            let lava = block("minecraft:lava_cauldron");
            let empty = block("minecraft:cauldron");
            let air = block("minecraft:air");
            game.install_live_features();
            let plains = u32::from(game.res.biomes().id("minecraft:plains"));
            let chunk = Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap());
            for section in &mut chunk.sections {
                let section = Arc::make_mut(section);
                for i in 0..64 {
                    section.biomes.set(i, plains);
                }
            }
            // The daily run checks the same cases without requiring the Java
            // harness. Only the differential run requests a copy of the results.
            let mut check = |kind: &str, mode: &str, x: f64, y: f64, expected, sounds| {
                let line = format!("{kind}\t{mode}\t{x}\t{y}");
                let x = 8.0 + x;
                let y = 64.0 + y;
                game.world.weather.raining = mode == "rain";
                game.world.weather.rain_level = if mode == "rain" {
                    (1.0, 1.0)
                } else {
                    (0.0, 0.0)
                };
                game.world
                    .set(8, 64, 8, if mode == "empty" { empty } else { lava })
                    .unwrap();
                game.world
                    .set(9, 64, 8, if mode == "pair" { lava } else { air })
                    .unwrap();
                let flags = match mode {
                    "rain" if matches!(kind, "oak_boat" | "minecart") => ",Invulnerable:1b",
                    "immune" => ",Invulnerable:1b",
                    "long" => ",Invulnerable:1b,Fire:420s",
                    "silent" => ",Silent:1b",
                    _ => "",
                };
                assert!(game.run_command(&format!(
                    "summon {kind} {x} {y} 8.5 {{NoGravity:1b,TicksFrozen:33,Value:1,Time:1,BlockState:{{Name:\"minecraft:sand\"}}{flags}}}"
                )), "{line}");
                game.audio.capture = Some(Vec::new());
                game.ordered.announced = JoinSeq::MAX;
                game.begin_ordered_ticks();
                game.run_ordered_ticks(JoinSeq::MAX, false).unwrap();
                if mode == "rain" && kind == "experience_orb" {
                    assert_eq!(game.orbs[0].fire_ticks, 0);
                    game.world.set(8, 64, 8, air).unwrap();
                }
                if mode == "afterburn" || (mode == "rain" && kind == "experience_orb") {
                    game.begin_ordered_ticks();
                    game.run_ordered_ticks(JoinSeq::MAX, false).unwrap();
                }
                game.tick_boats();
                game.tick_carts();
                let burns = game
                    .audio
                    .capture
                    .take()
                    .unwrap()
                    .iter()
                    .filter(|s| s.event == "minecraft:entity.generic.burn")
                    .count();
                let result = match kind {
                    "experience_orb" => game.orbs.first().map(|o| (Target::Orb(o.id), o.health)),
                    "falling_block" => game.falling.first().map(|f| (Target::Falling(f.id), 0)),
                    "oak_boat" => game
                        .boats
                        .first()
                        .map(|b| (Target::Boat(b.id), b.damage as i32)),
                    "minecart" => game
                        .carts
                        .first()
                        .map(|c| (Target::Cart(c.id), c.damage as i32)),
                    _ => panic!("{line}"),
                };
                let state = result.map(|(target, value)| {
                    let tag = game.command_target_nbt(target).unwrap();
                    let fire = horizon_client::save::number(tag.get("Fire")).unwrap_or(0);
                    let frozen = horizon_client::save::number(tag.get("TicksFrozen")).unwrap_or(0);
                    (value, fire, frozen)
                });
                assert_eq!((state, burns), (expected, sounds), "{line}");
                if path.is_some() {
                    if let Some((value, fire, frozen)) = state {
                        writeln!(output, "{line}\t{value},{fire},{frozen}\t{burns}").unwrap();
                    } else {
                        writeln!(output, "{line}\tremoved\t{burns}").unwrap();
                    }
                }
                if mode == "landing" {
                    game.falling.update(0, |f| f.no_gravity = false);
                    game.tick_one_falling(0, &[]).unwrap();
                    assert!(game.falling.is_empty());
                    assert!(game.dropped.is_empty());
                    assert_eq!(game.world.block(8, 64, 8), lava);
                    assert_eq!(
                        game.world.block(8, 65, 8),
                        game.pack
                            .assets
                            .registry
                            .default_state("minecraft:sand")
                            .unwrap()
                    );
                }
                game.orbs.clear();
                game.falling.clear();
                game.boats.clear();
                game.carts.clear();
                game.dropped.clear();
            };

            // (orb health or vehicle damage, fire ticks, frozen ticks), or removed.
            let burned = Some((1, 300, 0));
            let lit = Some((0, 300, 0));
            for (kind, hit, sounds, initial) in [
                ("experience_orb", burned, 1, 5),
                ("falling_block", lit, 0, 0),
                ("oak_boat", None, 2, 0),
                ("minecart", None, 2, 0),
            ] {
                let untouched = Some((initial, 0, 33));
                check(kind, "lava", 0.5, 0.5, hit, sounds);
                check(kind, "empty", 0.5, 0.5, untouched, 0);
                check(kind, "immune", 0.5, 0.5, Some((initial, 300, 0)), 0);
                check(kind, "silent", 0.5, 0.5, hit, 0);
                check(kind, "above", 0.5, 1.0, untouched, 0);
                check(kind, "outside", 2.0, 0.5, untouched, 0);
                // The top of the box is exposed, the feet are in the basin.
                if kind == "experience_orb" {
                    check(kind, "rain", 0.5, 0.75, Some((1, 0, 0)), 1);
                } else {
                    check(kind, "rain", 0.5, 0.75, Some((0, 0, 0)), 0);
                }
                if matches!(kind, "falling_block" | "minecart") {
                    check(kind, "long", 0.5, 0.5, Some((0, 420, 0)), 0);
                }
            }
            check(
                "experience_orb",
                "surface",
                0.5,
                0.9375,
                Some((5, 0, 33)),
                0,
            );
            check("experience_orb", "below_surface", 0.5, 0.93749, burned, 1);
            check("experience_orb", "pair", 0.9, 0.5, None, 2);
            check("falling_block", "rim", 0.5, 0.96, lit, 0);
            check("falling_block", "landing", 0.5, 1.0, Some((0, 0, 33)), 0);
            check("experience_orb", "afterburn", 0.5, 0.5, None, 1);
        });
        if let Some(path) = path {
            std::fs::write(path, output).unwrap();
        }
    }

    #[test]
    fn first_join_uses_join_sequence_when_storage_is_reordered() {
        struct E {
            join: JoinSeq,
        }
        impl horizon_client::join_seq::Joined for E {
            fn join_seq(&self) -> JoinSeq {
                self.join
            }
            fn set_join_seq(&mut self, join: JoinSeq) {
                self.join = join;
            }
        }
        let mut list: JoinList<E> = JoinList::default();
        for _ in 0..3 {
            list.push(E {
                join: JoinSeq::UNJOINED,
            });
        }
        let first = list[0].join_seq();
        list.swap(0, 2);
        assert_eq!(list.min_join(), Some(first));
    }

    #[test]
    fn tnt_and_falling_block_fire_entity_tick_pre_and_post_and_honor_cancel() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        use mod_api::{
            EntityTickListenedEvent, EntityTickPostEvent, EntityTickPreEvent, Flow, Hooks,
            ModEntry, Mods, ServerHost,
        };
        use std::sync::Mutex;

        struct TickLog {
            cancel_ids: Vec<u32>,
            events: Arc<Mutex<Vec<(u32, String, &'static str)>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for TickLog {
            fn entity_tick_listened(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickListenedEvent,
            ) {
                event.listened = true;
            }
            fn entity_tick_pre(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPreEvent<'_>,
            ) -> Flow {
                self.events
                    .lock()
                    .unwrap()
                    .push((event.entity, event.kind.to_owned(), "pre"));
                if self.cancel_ids.contains(&event.entity) {
                    event.cancelled = true;
                }
                Flow::Continue
            }
            fn entity_tick_post(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPostEvent<'_>,
            ) {
                self.events
                    .lock()
                    .unwrap()
                    .push((event.entity, event.kind.to_owned(), "post"));
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        let sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sand")
            .unwrap();
        game.add_primed_tnt(
            horizon_core::position::BlockPos::new(4, 70, 4),
            0.0,
            80,
            None,
            None,
        );
        let tnt_ok = game.tnts[0].id;
        game.add_primed_tnt(
            horizon_core::position::BlockPos::new(8, 70, 4),
            0.0,
            80,
            None,
            None,
        );
        let tnt_cancel = game.tnts[1].id;
        assert!(game.spawn_falling_block(
            game.dim.id(),
            sand,
            [4.5, 70.0, 8.5],
            [0.0; 3],
            mod_api::Falling::default(),
        ));
        let fall_ok = game.falling[0].id;
        assert!(game.spawn_falling_block(
            game.dim.id(),
            sand,
            [8.5, 70.0, 8.5],
            [0.0; 3],
            mod_api::Falling::default(),
        ));
        let fall_cancel = game.falling[1].id;
        game.ordered.announced = JoinSeq::MAX;
        game.tickets.update(None);

        let mods: Mods = vec![ModEntry::new(
            "tnt_falling_tick_test",
            Box::new(TickLog {
                cancel_ids: vec![tnt_cancel, fall_cancel],
                events: events.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            game.begin_ordered_ticks();
            game.run_ordered_ticks(JoinSeq::MAX, false).unwrap();
        });

        assert_eq!(game.tnts[0].fuse, 79);
        assert_eq!(game.tnts[1].fuse, 80);
        assert_eq!(game.falling[0].age, 1);
        assert_eq!(game.falling[1].age, 0);
        assert_eq!(
            *events.lock().unwrap(),
            vec![
                (tnt_ok, "minecraft:tnt".to_owned(), "pre"),
                (tnt_ok, "minecraft:tnt".to_owned(), "post"),
                (tnt_cancel, "minecraft:tnt".to_owned(), "pre"),
                (fall_ok, "minecraft:falling_block".to_owned(), "pre"),
                (fall_ok, "minecraft:falling_block".to_owned(), "post"),
                (fall_cancel, "minecraft:falling_block".to_owned(), "pre"),
            ]
        );
    }
}
