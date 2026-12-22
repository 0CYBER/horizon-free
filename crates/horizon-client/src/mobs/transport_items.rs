//! `TransportItemsBetweenContainers` as the copper golem's brain runs it
//! (`CopperGolemAi`): find the nearest wanted chest (a copper chest with
//! nothing in hand, a chest or trapped chest holding something), walk to it,
//! queue while another golem has it open, open it for 60 ticks and take up
//! to 16 items or put the carried stack down, remembering visited and
//! unreachable chests.
//!
//! The chests are read from the world; what changes them comes out as
//! [`MobEvent::ChestOpen`] and [`MobEvent::ChestSlot`] for the host to apply
//! before the next mob ticks.
use super::{
    Mob, MobEvent, MobWorld,
    animal_brain::{Bx, Tracker, WalkTarget, mem, mem_ref},
    copper_golem as cg,
};
use crate::{containers::BlockEntity, items::ItemStack};
use horizon_core::java_hash_map::{JavaHashMap, JavaKey};
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::RandomSource,
};

/// `TransportItemState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Travelling,
    Queuing,
    Interacting,
}
/// `ContainerInteractionState`.
#[allow(clippy::enum_variant_names)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Interaction {
    PickupItem,
    PickupNoItem,
    PlaceItem,
    PlaceNoItem,
}

/// `TransportItemTarget`: the chest and its block state when it was chosen.
#[derive(Clone, Debug)]
struct Target {
    pos: [i32; 3],
    name: String,
}

#[derive(Clone, Debug)]
pub(super) struct Transport {
    pub(super) running: bool,
    end: i64,
    target: Option<Target>,
    state: State,
    interaction: Option<Interaction>,
    ticks: i32,
}
impl Default for Transport {
    fn default() -> Self {
        Self {
            running: false,
            end: 0,
            target: None,
            state: State::Travelling,
            interaction: None,
            ticks: 0,
        }
    }
}

/// The golem's held stack (`getMainHandItem`).
pub fn held(m: &Mob) -> Option<&ItemStack> {
    m.extra.items.first().and_then(Option::as_ref)
}
/// `setItemSlot(MAINHAND, ..)`, keeping the rendered copy in step.
pub fn set_held(m: &mut Mob, stack: Option<ItemStack>) {
    let stack = stack.filter(|s| s.count > 0);
    m.extra.set_main_hand_stack(stack.clone());
    m.extra.ints[1] = stack.as_ref().map_or(0, |s| s.count as i32);
    if m.extra.items.is_empty() {
        m.extra.items.push(None);
    }
    m.extra.items[0] = stack;
}

fn name_at(w: &MobWorld, p: [i32; 3]) -> String {
    w.facts
        .get(w.world.block(p[0], p[1], p[2]))
        .name
        .to_string()
}
/// `ChestBlock.getOpenChestSound` / `getCloseChestSound` of a chest block:
/// a copper chest's comes from `CopperChestBlock.getHingeSound`, by its
/// weather state (a waxed chest's is its state's).
pub fn chest_hinge_sound(block: &str, open: bool) -> &'static str {
    let base = block
        .trim_start_matches("minecraft:")
        .trim_start_matches("waxed_");
    match (base.ends_with("copper_chest"), base.split('_').next(), open) {
        (false, _, true) => "minecraft:block.chest.open",
        (false, _, false) => "minecraft:block.chest.close",
        (true, Some("weathered"), true) => "minecraft:block.copper_chest_weathered.open",
        (true, Some("weathered"), false) => "minecraft:block.copper_chest_weathered.close",
        (true, Some("oxidized"), true) => "minecraft:block.copper_chest_oxidized.open",
        (true, Some("oxidized"), false) => "minecraft:block.copper_chest_oxidized.close",
        (true, _, true) => "minecraft:block.copper_chest.open",
        (true, _, false) => "minecraft:block.copper_chest.close",
    }
}
fn is_chest_block(name: &str) -> bool {
    crate::containers::is_chest_block(name)
}
/// `CopperGolemAi.TRANSPORT_ITEM_SOURCE_BLOCK` / `_DESTINATION_BLOCK`.
fn wanted(w: &MobWorld, m: &Mob, name: &str) -> bool {
    if held(m).is_none() {
        w.has_tag("minecraft:copper_chests", name) || w.has_tag("copper_chests", name)
    } else {
        matches!(name, "minecraft:chest" | "minecraft:trapped_chest")
    }
}
/// `ChestBlock.getConnectedBlockPos`: the other half of a double chest.
fn connected(w: &MobWorld, p: [i32; 3]) -> Option<[i32; 3]> {
    let kind = w.prop(p[0], p[1], p[2], "type")?;
    if kind == "single" {
        return None;
    }
    let facing = w.prop(p[0], p[1], p[2], "facing")?;
    // LEFT: facing.getClockWise(), else getCounterClockWise().
    let order = ["north", "east", "south", "west"];
    let i = order.iter().position(|f| *f == facing)?;
    let dir = order[if kind == "left" {
        (i + 1) % 4
    } else {
        (i + 3) % 4
    }];
    let (dx, dz) = match dir {
        "north" => (0, -1),
        "south" => (0, 1),
        "east" => (1, 0),
        _ => (-1, 0),
    };
    Some([p[0] + dx, p[1], p[2] + dz])
}
/// `ChestBlock.isChestBlockedAt`: a redstone conductor above, or a cat in
/// the sitting pose whose box meets the block above it
/// (`ChestBlock.isCatSittingOnChest`).
fn blocked(w: &MobWorld, p: [i32; 3]) -> bool {
    let above = w.world.block(p[0], p[1] + 1, p[2]);
    if w.data.state(above).flags & super::data::REDSTONE_CONDUCTOR != 0 {
        return true;
    }
    let area = Aabb::new(
        Vec3::new(f64::from(p[0]), f64::from(p[1] + 1), f64::from(p[2])),
        Vec3::new(
            f64::from(p[0] + 1),
            f64::from(p[1] + 2),
            f64::from(p[2] + 1),
        ),
    );
    w.others_near(area).any(|o| {
        o.species == super::Species::Cat && o.alive && o.sitting_pose && o.bounds.intersects(area)
    })
}
/// `ChestBlock.getContainer(.., false)`: the chest's halves in slot order,
/// none when either half is blocked.
fn container(w: &MobWorld, p: [i32; 3]) -> Option<Vec<[i32; 3]>> {
    if blocked(w, p) {
        return None;
    }
    let mut halves = vec![p];
    if let Some(other) = connected(w, p) {
        let same = w.world.block(other[0], other[1], other[2]) == w.world.block(p[0], p[1], p[2])
            || name_at(w, other) == name_at(w, p)
                && w.prop(other[0], other[1], other[2], "facing")
                    == w.prop(p[0], p[1], p[2], "facing")
                && w.prop(other[0], other[1], other[2], "type")
                    .is_some_and(|t| t != "single")
                && w.prop(other[0], other[1], other[2], "type") != w.prop(p[0], p[1], p[2], "type");
        if same
            && matches!(
                w.world.block_entities.get(&(other[0], other[1], other[2])),
                Some(BlockEntity::Chest(_))
            )
        {
            if blocked(w, other) {
                return None;
            }
            if w.prop(p[0], p[1], p[2], "type") == Some("right") {
                halves.push(other);
            } else {
                halves.insert(0, other);
            }
        }
    }
    Some(halves)
}
/// Live slots of `halves`, each paired with its verified `(half_pos, local_slot)`.
fn slots(w: &MobWorld, halves: &[[i32; 3]]) -> Vec<([i32; 3], usize, Option<ItemStack>)> {
    halves
        .iter()
        .filter_map(|&h| {
            if !is_chest_block(&name_at(w, h)) {
                return None;
            }
            match w.world.block_entities.get(&(h[0], h[1], h[2])) {
                Some(BlockEntity::Chest(items)) => Some((h, items)),
                _ => None,
            }
        })
        .flat_map(|(h, items)| {
            items
                .iter()
                .enumerate()
                .map(move |(slot, stack)| (h, slot, stack.clone()))
        })
        .collect()
}
fn max_stack(w: &MobWorld, s: &ItemStack) -> u32 {
    w.items
        .and_then(|i| i.get(&s.item))
        .map_or(64, |i| i.max_stack)
        .max(1)
}

/// `BlockPos` keys in a chunk's block entity map.
#[derive(PartialEq, Eq)]
struct PosKey([i32; 3]);
impl JavaKey for PosKey {
    fn java_hash(&self) -> i32 {
        // Vec3i.hashCode.
        (self.0[1].wrapping_add(self.0[2].wrapping_mul(31)))
            .wrapping_mul(31)
            .wrapping_add(self.0[0])
    }
    fn tie_break(&self, _: &Self) -> std::cmp::Ordering {
        std::cmp::Ordering::Less
    }
}

/// `AABB.ofSize(center, ..)` of the mob's box, and whether the chest's
/// collision box grown by `distance` (and 0.5 up and down) reaches it.
fn within(w: &MobWorld, m: &Mob, distance: f64, t: &Target, from: [f64; 3]) -> bool {
    let size = m.bounds().size();
    let moved = Aabb::new(
        Vec3::new(
            from[0] - size.x / 2.0,
            from[1] - size.y / 2.0,
            from[2] - size.z / 2.0,
        ),
        Vec3::new(
            from[0] + size.x / 2.0,
            from[1] + size.y / 2.0,
            from[2] + size.z / 2.0,
        ),
    );
    // getCollisionShape of the state the target was chosen with: the block
    // there now (the target is dropped once it changes).
    let Some(shape) = w.collision_bounds(t.pos) else {
        return false;
    };
    let p = Vec3::new(
        f64::from(t.pos[0]),
        f64::from(t.pos[1]),
        f64::from(t.pos[2]),
    );
    shape
        .inflate(Vec3::new(distance, 0.5, distance))
        .move_by(p)
        .intersects(moved)
}
fn center(m: &Mob) -> [f64; 3] {
    [
        m.position.x,
        m.position.y + m.bounds().size().y / 2.0,
        m.position.z,
    ]
}
fn finished_path(m: &Mob) -> bool {
    m.ai.nav.path.as_ref().is_some_and(|p| p.is_done())
}
/// `getInteractionRange`.
fn range(m: &Mob) -> f64 {
    if finished_path(m) { 1.0 } else { 0.5 }
}
/// `stopInPlace`.
fn stop_in_place(m: &mut Mob) {
    m.nav_stop();
    m.ai.xxa = 0.0;
    m.ai.yya = 0.0;
    m.ai.speed = 0.0;
    m.velocity.x = 0.0;
    m.velocity.z = 0.0;
}
/// `ContainerOpenersCounter.getEntitiesWithContainerOpen`: the golems with
/// either half of the chest open, within the counter's interaction range
/// plus 4.
fn openers(w: &MobWorld, m: &Mob, p: [i32; 3]) -> usize {
    let area = opener_area(w, p);
    let me = usize::from(has_open(w, m, p));
    me + w
        .others
        .iter()
        .filter(|s| {
            s.id != m.id && s.alive && holds(w, s.opened_chest, p) && s.bounds.intersects(area)
        })
        .count()
}
/// `CopperGolem.hasContainerOpen`: its opened chest is `p` or `p`'s other half.
fn holds(w: &MobWorld, opened: Option<[i32; 3]>, p: [i32; 3]) -> bool {
    opened.is_some_and(|o| o == p || connected(w, o) == Some(p))
}
/// Whether the counter at `p` lists this golem.
fn has_open(w: &MobWorld, m: &Mob, p: [i32; 3]) -> bool {
    holds(w, m.extra.opened_chest, p) && m.bounds().intersects(opener_area(w, p))
}
fn opener_area(w: &MobWorld, p: [i32; 3]) -> Aabb {
    let range = w
        .world
        .chest_openers
        .get(&(p[0], p[1], p[2]))
        .map_or(0.0, |o| o.1)
        + 4.0;
    Aabb::new(
        Vec3::new(
            f64::from(p[0]) - range,
            f64::from(p[1]) - range,
            f64::from(p[2]) - range,
        ),
        Vec3::new(
            f64::from(p[0]) + 1.0 + range,
            f64::from(p[1]) + 1.0 + range,
            f64::from(p[2]) + 1.0 + range,
        ),
    )
}
/// `ChestBlockEntity.startOpen` / `stopOpen` by a golem (interaction range
/// 3): the opener count changes and the first opener or the last closer
/// plays the chest's sound (`ChestBlockEntity.playSound`, at the middle of
/// a double chest from its right half, none from its left).
fn open_or_close(cx: &mut Bx, p: [i32; 3], open: bool, mob: u32) {
    let w = cx.w;
    let count = w
        .world
        .chest_openers
        .get(&(p[0], p[1], p[2]))
        .map_or(0, |o| o.0);
    let sounds = if open { count == 0 } else { count == 1 };
    if sounds
        && let Some(kind) = w.prop(p[0], p[1], p[2], "type")
        && kind != "left"
    {
        let mut at = [
            f64::from(p[0]) + 0.5,
            f64::from(p[1]) + 0.5,
            f64::from(p[2]) + 0.5,
        ];
        if kind == "right"
            && let Some(o) = connected(w, p)
        {
            at[0] += f64::from(o[0] - p[0]) * 0.5;
            at[2] += f64::from(o[2] - p[2]) * 0.5;
        }
        let sound = chest_hinge_sound(&name_at(w, p), open).trim_start_matches("minecraft:");
        let pitch = cx.level.random().next_float() * 0.1 + 0.9;
        cx.events.push(MobEvent::Sound(sound, at, 0.5, pitch));
    }
    cx.events.push(MobEvent::ChestOpen {
        chest: p,
        open,
        mob,
    });
}

impl Transport {
    /// Whether the golem is actively targeting, queuing at, or interacting with a container.
    pub(super) fn is_active(&self) -> bool {
        self.running && (self.target.is_some() || self.state != State::Travelling)
    }
    /// `Behavior.tryStart`: no transport cooldown, not panicking, not
    /// leashed; the duration draw, then `start`.
    pub(super) fn try_start(&mut self, m: &mut Mob, cx: &mut Bx) -> bool {
        let mm = mem(m);
        if mm.transport_items_cooldown_ticks.present() || mm.is_panicking.present() {
            return false;
        }
        if m.extra.leash.is_some() {
            return false;
        }
        self.running = true;
        self.end = cx.now + i64::from(cx.level.random().next_int_bound(1).unwrap_or(0)) + 60;
        m.ai.nav.below_surface = true;
        true
    }
    pub(super) fn tick_or_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        let mm = mem(m);
        let can_still = !mm.transport_items_cooldown_ticks.present()
            && !mm.is_panicking.present()
            && m.extra.leash.is_none();
        if !can_still {
            self.do_stop(m, cx);
            return;
        }
        self.tick(m, cx);
    }
    pub(super) fn do_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        self.running = false;
        self.on_start_travelling(m, cx);
        m.ai.nav.below_surface = false;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Bx) {
        let updated = self.update_invalid_target(m, cx);
        let Some(target) = self.target.clone() else {
            // `this.stop(..)`: the stop effects, the behaviour still running.
            self.on_start_travelling(m, cx);
            m.ai.nav.below_surface = false;
            return;
        };
        if updated {
            return;
        }
        if self.state == State::Queuing && !self.another_interacting(m, cx.w, &target) {
            self.state = State::Travelling;
            self.walk_towards(m);
        }
        if self.state == State::Travelling {
            let c = center(m);
            if within(cx.w, m, 3.0, &target, c) && self.another_interacting(m, cx.w, &target) {
                stop_in_place(m);
                self.state = State::Queuing;
            } else if within(cx.w, m, range(m), &target, c) {
                let Some(halves) = container(cx.w, target.pos) else {
                    self.stop_targeting(m);
                    self.on_start_travelling(m, cx);
                    return;
                };
                self.interaction = Some(reached_interaction(m, cx.w, &halves));
                self.state = State::Interacting;
            } else {
                self.walk_towards(m);
            }
        }
        if self.state == State::Interacting {
            self.on_reached(m, cx, &target);
        }
    }
    fn update_invalid_target(&mut self, m: &mut Mob, cx: &mut Bx) -> bool {
        if self.has_valid_target(m, cx) {
            return false;
        }
        self.stop_targeting(m);
        match self.find_target(m, cx.w) {
            Some(t) => {
                let pos = t.pos;
                self.target = Some(t);
                self.on_start_travelling(m, cx);
                self.set_visited(m, pos);
            }
            None => self.enter_cooldown(m),
        }
        true
    }
    fn has_valid_target(&mut self, m: &mut Mob, cx: &mut Bx) -> bool {
        let Some(t) = self.target.clone() else {
            return false;
        };
        let w = cx.w;
        let current_name = name_at(w, t.pos);
        let unchanged = matches!(
            w.world.block_entities.get(&(t.pos[0], t.pos[1], t.pos[2])),
            Some(BlockEntity::Chest(_))
        ) && is_chest_block(&current_name);
        if !(wanted(w, m, &t.name) && wanted(w, m, &current_name) && unchanged)
            || container(w, t.pos).is_none()
        {
            return false;
        }
        if self.state != State::Travelling {
            return true;
        }
        if self.valid_travelling_path(m, w, &t) {
            return true;
        }
        self.mark_unreachable(m, t.pos);
        false
    }
    fn valid_travelling_path(&mut self, m: &mut Mob, w: &MobWorld, t: &Target) -> bool {
        let path = match &m.ai.nav.path {
            Some(p) => Some(p.clone()),
            None => m.create_path_to(w, t.pos, 0),
        };
        let from = match path.as_ref().and_then(|p| p.end()) {
            Some(n) => [f64::from(n.x) + 0.5, f64::from(n.y), f64::from(n.z) + 0.5],
            None => [m.position.x, m.position.y, m.position.z],
        };
        let from = [from[0], from[1] + m.bounds().size().y / 2.0, from[2]];
        let reach = within(w, m, range(m), t, from);
        (path.is_none() && !reach) || reach && sees_a_side(w, t.pos, from)
    }
    fn find_target(&self, m: &Mob, w: &MobWorld) -> Option<Target> {
        let bx = m.position.x.floor() as i32;
        let by = m.position.y.floor() as i32;
        let bz = m.position.z.floor() as i32;
        let (h, v): (i32, i32) = if m.extra.mount.is_some() {
            (1, 1)
        } else {
            (32, 8)
        };
        let visited = mem_list(m, false);
        let unreachable = mem_list(m, true);
        let (cx, cz) = (bx >> 4, bz >> 4);
        let r = h.div_euclid(16) + 1;
        // Each chunk's block entities in their HashMap's order.
        let mut by_chunk: std::collections::HashMap<(i32, i32), Vec<[i32; 3]>> = Default::default();
        for (k, e) in &w.world.block_entities {
            if matches!(e, BlockEntity::Chest(_)) {
                by_chunk
                    .entry((k.0 >> 4, k.2 >> 4))
                    .or_default()
                    .push([k.0, k.1, k.2]);
            }
        }
        let mut best: Option<(f64, Target)> = None;
        for z in cz - r..=cz + r {
            for x in cx - r..=cx + r {
                let Some(list) = by_chunk.get_mut(&(x, z)) else {
                    continue;
                };
                list.sort();
                let mut map: JavaHashMap<PosKey, ()> = JavaHashMap::default();
                for p in list.iter() {
                    map.put(PosKey(*p), ());
                }
                for (key, _) in map.entries() {
                    let p = key.0;
                    let d = (f64::from(p[0]) + 0.5 - m.position.x).powi(2)
                        + (f64::from(p[1]) + 0.5 - m.position.y).powi(2)
                        + (f64::from(p[2]) + 0.5 - m.position.z).powi(2);
                    if best.as_ref().map_or(f64::from(f32::MAX), |b| b.0) <= d {
                        continue;
                    }
                    // The search box: the mob's block grown by h, v, h.
                    let inside = (bx - h..bx + 1 + h).contains(&p[0])
                        && (by - v..by + 1 + v).contains(&p[1])
                        && (bz - h..bz + 1 + h).contains(&p[2]);
                    if !inside {
                        continue;
                    }
                    if container(w, p).is_none() {
                        continue;
                    }
                    let name = name_at(w, p);
                    let seen =
                        std::iter::once(p)
                            .chain(connected(w, p).filter(|o| {
                                w.world.block_entities.contains_key(&(o[0], o[1], o[2]))
                            }))
                            .any(|q| visited.contains(&q) || unreachable.contains(&q));
                    if wanted(w, m, &name) && !seen {
                        best = Some((d, Target { pos: p, name }));
                    }
                }
            }
        }
        best.map(|b| b.1)
    }
    /// `isAnotherMobInteractingWithTarget`: either half has an opener.
    fn another_interacting(&self, m: &Mob, w: &MobWorld, t: &Target) -> bool {
        let mut chests = vec![t.pos];
        if let Some(o) = connected(w, t.pos)
            && w.world.block_entities.contains_key(&(o[0], o[1], o[2]))
        {
            chests.push(o);
        }
        chests.iter().any(|p| openers(w, m, *p) > 0)
    }
    fn walk_towards(&self, m: &mut Mob) {
        if let Some(t) = &self.target {
            // BehaviorUtils.setWalkAndLookTargetMemories(body, pos, 1, 0).
            let mm = mem(m);
            mm.look_target.set(Tracker::Block(t.pos));
            mm.walk_target.set(WalkTarget {
                target: Tracker::Block(t.pos),
                speed: 1.0,
                close: 0,
            });
        }
    }
    fn on_reached(&mut self, m: &mut Mob, cx: &mut Bx, t: &Target) {
        if !within(cx.w, m, 2.0, t, center(m)) {
            self.on_start_travelling(m, cx);
            return;
        }
        let Some(halves) = container(cx.w, t.pos) else {
            self.stop_targeting(m);
            self.on_start_travelling(m, cx);
            return;
        };
        self.ticks += 1;
        // onTargetInteraction.
        mem(m).look_target.set(Tracker::Block(t.pos));
        stop_in_place(m);
        if let Some(i) = self.interaction {
            let (state, sound) = match i {
                Interaction::PickupItem => (cg::GETTING_ITEM, "entity.copper_golem.no_item_get"),
                Interaction::PickupNoItem => {
                    (cg::GETTING_NO_ITEM, "entity.copper_golem.no_item_no_get")
                }
                Interaction::PlaceItem => (cg::DROPPING_ITEM, "entity.copper_golem.item_drop"),
                Interaction::PlaceNoItem => {
                    (cg::DROPPING_NO_ITEM, "entity.copper_golem.item_no_drop")
                }
            };
            if self.ticks == 1 {
                // container.startOpen, before setOpenedChestPos.
                for h in &halves {
                    open_or_close(cx, *h, true, m.id);
                }
                m.extra.opened_chest = Some(t.pos);
                m.extra.variant3 = state;
            }
            if self.ticks == 9 && !m.silent {
                let at = [m.position.x, m.position.y, m.position.z];
                cx.events.push(MobEvent::Sound(sound, at, 1.0, 1.0));
            }
            if self.ticks == 60 {
                // container.getEntitiesWithContainerOpen().contains(body):
                // only a single chest lists its openers (CompoundContainer
                // keeps Container's empty list, so a double chest is left
                // to the openers recheck).
                if halves.len() == 1 && has_open(cx.w, m, t.pos) {
                    open_or_close(cx, t.pos, false, m.id);
                }
                m.extra.opened_chest = None;
            }
        }
        if self.ticks >= 60 {
            let items = slots(cx.w, &halves);
            if held(m).is_none() {
                if items.iter().any(|(_, _, s)| s.is_some()) {
                    self.pick_up(m, cx, &items);
                } else {
                    self.stop_targeting(m);
                }
            } else if leaving_ok(m, &items) {
                self.put_down(m, cx, items);
            } else {
                self.stop_targeting(m);
            }
            self.on_start_travelling(m, cx);
        }
    }
    /// `pickUpItems`: up to 16 of the first non-empty slot.
    fn pick_up(
        &mut self,
        m: &mut Mob,
        cx: &mut Bx,
        items: &[([i32; 3], usize, Option<ItemStack>)],
    ) {
        if let Some((h, slot, s)) = items
            .iter()
            .find_map(|(h, slot, s)| s.as_ref().map(|s| (*h, *slot, s.clone())))
        {
            let take = s.count.min(16);
            let mut left = s.clone();
            left.count -= take;
            let mut got = s;
            got.count = take;
            cx.events.push(MobEvent::ChestSlot {
                chest: h,
                slot,
                stack: (left.count > 0).then_some(left),
            });
            set_held(m, Some(got));
            // `pickUpItems`: `body.setGuaranteedDrop(MAINHAND)`.
            super::finalize::set_drop_chance(m, horizon_items::equipment::MAINHAND, 2.0);
        }
        self.clear_memories(m);
    }
    /// `putDownItem` (`addItemsToContainer`, which takes from the carried
    /// stack all the room a slot had, not what it put there).
    fn put_down(
        &mut self,
        m: &mut Mob,
        cx: &mut Bx,
        items: Vec<([i32; 3], usize, Option<ItemStack>)>,
    ) {
        let mut carried = held(m).cloned();
        for (h, s, slot) in items {
            let Some(stack) = carried.clone() else { break };
            match slot {
                None => {
                    cx.events.push(MobEvent::ChestSlot {
                        chest: h,
                        slot: s,
                        stack: Some(stack),
                    });
                    carried = None;
                    break;
                }
                Some(mut there) => {
                    let max = max_stack(cx.w, &there);
                    if there.item == stack.item
                        && there.extra == stack.extra
                        && there.damage == stack.damage
                        && there.count < max
                    {
                        let room = max - there.count;
                        let add = room.min(stack.count);
                        there.count += add;
                        cx.events.push(MobEvent::ChestSlot {
                            chest: h,
                            slot: s,
                            stack: Some(there),
                        });
                        let left = i64::from(stack.count) - i64::from(room);
                        if left <= 0 {
                            carried = None;
                            break;
                        }
                        let mut rest = stack;
                        rest.count = left as u32;
                        carried = Some(rest);
                    }
                }
            }
        }
        let emptied = carried.is_none();
        set_held(m, carried);
        if emptied {
            self.clear_memories(m);
        } else {
            self.stop_targeting(m);
        }
    }
    fn on_start_travelling(&mut self, m: &mut Mob, _: &mut Bx) {
        // CopperGolemAi.onTravelling: clearOpenedChestPos, IDLE.
        m.extra.opened_chest = None;
        m.extra.variant3 = cg::IDLE;
        self.state = State::Travelling;
        self.interaction = None;
        self.ticks = 0;
    }
    fn stop_targeting(&mut self, m: &mut Mob) {
        self.ticks = 0;
        self.target = None;
        m.nav_stop();
        mem(m).walk_target.clear();
    }
    fn clear_memories(&mut self, m: &mut Mob) {
        self.stop_targeting(m);
        let mm = mem(m);
        mm.visited_block_positions.clear();
        mm.unreachable_transport_block_positions.clear();
    }
    fn enter_cooldown(&mut self, m: &mut Mob) {
        self.stop_targeting(m);
        let mm = mem(m);
        mm.transport_items_cooldown_ticks.set(140);
        mm.visited_block_positions.clear();
        mm.unreachable_transport_block_positions.clear();
    }
    fn set_visited(&mut self, m: &mut Mob, p: [i32; 3]) {
        let mut list = mem_list(m, false);
        if !list.contains(&p) {
            list.push(p);
        }
        if list.len() > 10 {
            self.enter_cooldown(m);
        } else {
            mem(m).visited_block_positions.set_ttl(list, 6000);
        }
    }
    fn mark_unreachable(&mut self, m: &mut Mob, p: [i32; 3]) {
        let mut visited = mem_list(m, false);
        visited.retain(|q| *q != p);
        let mut unreachable = mem_list(m, true);
        if !unreachable.contains(&p) {
            unreachable.push(p);
        }
        if unreachable.len() > 50 {
            self.enter_cooldown(m);
        } else {
            let mm = mem(m);
            mm.visited_block_positions.set_ttl(visited, 6000);
            mm.unreachable_transport_block_positions
                .set_ttl(unreachable, 6000);
        }
    }
}
fn mem_list(m: &Mob, unreachable: bool) -> Vec<[i32; 3]> {
    let Some(mm) = mem_ref(m) else {
        return Vec::new();
    };
    let slot = if unreachable {
        &mm.unreachable_transport_block_positions
    } else {
        &mm.visited_block_positions
    };
    slot.get().cloned().unwrap_or_default()
}
/// `matchesLeavingItemsRequirement`: an empty container, or one holding the
/// carried item.
fn leaving_ok(m: &Mob, items: &[([i32; 3], usize, Option<ItemStack>)]) -> bool {
    let carried = held(m);
    (!items.is_empty() && items.iter().all(|(_, _, s)| s.is_none()))
        || items
            .iter()
            .filter_map(|(_, _, s)| s.as_ref())
            .any(|s| carried.is_some_and(|c| c.item == s.item))
}
fn reached_interaction(m: &Mob, w: &MobWorld, halves: &[[i32; 3]]) -> Interaction {
    let items = slots(w, halves);
    if held(m).is_none() {
        if items.iter().any(|(_, _, s)| s.is_some()) {
            Interaction::PickupItem
        } else {
            Interaction::PickupNoItem
        }
    } else if leaving_ok(m, &items) {
        Interaction::PlaceItem
    } else {
        Interaction::PlaceNoItem
    }
}
/// `canSeeAnyTargetSide`: a clip from `eye` to the middle of any face of the
/// chest's block hits that block.
fn sees_a_side(w: &MobWorld, p: [i32; 3], eye: [f64; 3]) -> bool {
    let c = Vec3::new(
        f64::from(p[0]) + 0.5,
        f64::from(p[1]) + 0.5,
        f64::from(p[2]) + 0.5,
    );
    // Direction order: down, up, north, south, west, east.
    let steps = [
        [0, -1, 0],
        [0, 1, 0],
        [0, 0, -1],
        [0, 0, 1],
        [-1, 0, 0],
        [1, 0, 0],
    ];
    let from = Vec3::new(eye[0], eye[1], eye[2]);
    steps.iter().any(|s| {
        let to = Vec3::new(
            c.x + 0.5 * f64::from(s[0]),
            c.y + 0.5 * f64::from(s[1]),
            c.z + 0.5 * f64::from(s[2]),
        );
        w.clip_block_at(from, to) == Some(p)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::world::with_built_test_world;
    use std::sync::Arc;

    /// A cat at `(0.5, 65, 0.5)` -- on the chest at `(0, 64, 0)` -- in (or
    /// out of) the sitting pose, as other mobs see it this tick.
    fn cat(sitting_pose: bool) -> crate::mobs::Seen {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:cat".into();
        k.species = crate::mobs::Species::Cat;
        let mut m = Mob::new(9, kind, Vec3::new(0.5, 65.0, 0.5), 0.0);
        m.extra.sitting_pose = sitting_pose;
        let mut seen = m.seen(None, &crate::items::Items::empty());
        seen.bounds = Aabb::new(Vec3::new(0.2, 65.0, 0.2), Vec3::new(0.8, 65.6, 0.8));
        seen
    }

    /// `ChestBlock.isChestBlockedAt`: a cat in the sitting pose on the chest
    /// leaves no container for the golem to target; a standing cat does not.
    #[test]
    #[ignore = "daily"]
    fn a_sitting_cat_leaves_no_container_for_the_golem() {
        fn chest_at(
            world: &mut crate::world::World,
            registry: &horizon_world::registry::BlockRegistry,
        ) {
            let chest = registry.default_state("minecraft:chest").unwrap();
            world.set(0, 64, 0, chest).unwrap();
        }
        let mut sitting = None;
        if !with_built_test_world(&[cat(true)], chest_at, |w, _| {
            sitting = Some((blocked(w, [0, 64, 0]), container(w, [0, 64, 0])));
        }) {
            eprintln!("skipped: no extracted vanilla data");
            return;
        }
        assert_eq!(
            sitting,
            Some((true, None)),
            "the sitting cat blocks the chest"
        );

        let mut standing = None;
        if !with_built_test_world(&[cat(false)], chest_at, |w, _| {
            standing = Some((blocked(w, [0, 64, 0]), container(w, [0, 64, 0])));
        }) {
            eprintln!("skipped: no extracted vanilla data");
            return;
        }
        assert_eq!(
            standing,
            Some((false, Some(vec![[0, 64, 0]]))),
            "a standing cat blocks nothing"
        );
    }

    struct TransportResources {
        facts: crate::blocks::BlockFacts,
        collision: Arc<horizon_world::block_collision::BlockCollisionRegistry<'static>>,
        suffocation: horizon_world::suffocation::SuffocationRegistry<'static>,
        fluids: crate::motion::FluidResources,
        attributes: Arc<horizon_world::attributes::entity::Catalog>,
        movement: horizon_world::movement_properties::BoundMovementProperties,
        landing: horizon_world::block_landing::BlockLandingRegistry,
        climbing: horizon_world::climbing::ClimbingRegistry<'static>,
        data: crate::mobs::MobData,
        biomes: crate::biome::Biomes,
        block_tags: std::collections::HashMap<String, std::collections::HashSet<String>>,
        lid_openers: std::collections::HashMap<(i32, i32, i32), i32>,
    }

    struct TransportHarness {
        registry: &'static horizon_world::registry::BlockRegistry,
        res: &'static TransportResources,
        world: crate::world::World,
        air: horizon_world::registry::BlockStateId,
        copper_left: horizon_world::registry::BlockStateId,
        copper_right: horizon_world::registry::BlockStateId,
        chest_left: horizon_world::registry::BlockStateId,
        chest_right: horizon_world::registry::BlockStateId,
        barrel: horizon_world::registry::BlockStateId,
        hopper: horizon_world::registry::BlockStateId,
    }

    impl TransportHarness {
        fn new() -> Self {
            use horizon_core::geometry::{Axis, VoxelShape};
            use horizon_core::nbt::Tag;
            use horizon_world::{
                block_collision::BlockCollisionRegistry,
                block_landing::{BlockLandingRegistry, FallDefinition, LandingDefinition},
                collision::CachedCollisionRegistry,
                movement_properties::MovementProperties,
                registry::{BlockRegistry, BlockStateId},
            };
            use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
            use std::sync::OnceLock;

            let chest_state = |id: &str, kind: &str| {
                Tag::compound([
                    ("id", Tag::String(id.into())),
                    (
                        "properties",
                        Tag::compound([
                            ("facing", Tag::String("north".into())),
                            ("type", Tag::String(kind.into())),
                        ]),
                    ),
                ])
            };
            let specs: Vec<(&str, Tag, bool)> = vec![
                (
                    "minecraft:air",
                    Tag::compound([("id", Tag::String("minecraft:air".into()))]),
                    false,
                ),
                (
                    "minecraft:copper_chest",
                    chest_state("minecraft:copper_chest", "single"),
                    true,
                ),
                (
                    "minecraft:copper_chest",
                    chest_state("minecraft:copper_chest", "left"),
                    true,
                ),
                (
                    "minecraft:copper_chest",
                    chest_state("minecraft:copper_chest", "right"),
                    true,
                ),
                (
                    "minecraft:chest",
                    chest_state("minecraft:chest", "single"),
                    true,
                ),
                (
                    "minecraft:chest",
                    chest_state("minecraft:chest", "left"),
                    true,
                ),
                (
                    "minecraft:chest",
                    chest_state("minecraft:chest", "right"),
                    true,
                ),
                (
                    "minecraft:barrel",
                    Tag::compound([("id", Tag::String("minecraft:barrel".into()))]),
                    true,
                ),
                (
                    "minecraft:hopper",
                    Tag::compound([("id", Tag::String("minecraft:hopper".into()))]),
                    true,
                ),
            ];
            let states: Vec<Tag> = specs.iter().map(|(_, t, _)| t.clone()).collect();

            static REGISTRY: OnceLock<BlockRegistry> = OnceLock::new();
            let registry = REGISTRY.get_or_init(|| {
                BlockRegistry::from_nbt(&Tag::compound([
                    ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                    ("states", Tag::List(states.clone())),
                    (
                        "defaults",
                        Tag::compound([
                            ("minecraft:air", Tag::Int(0)),
                            ("minecraft:copper_chest", Tag::Int(1)),
                            ("minecraft:chest", Tag::Int(4)),
                            ("minecraft:barrel", Tag::Int(7)),
                            ("minecraft:hopper", Tag::Int(8)),
                        ]),
                    ),
                ]))
                .unwrap()
            });

            static RESOURCES: OnceLock<TransportResources> = OnceLock::new();
            let res = RESOURCES.get_or_init(|| {
                let sound: Arc<str> = Arc::from("");
                let fact_states = specs
                    .iter()
                    .map(|(name, _, solid)| crate::blocks::StateFacts {
                        name: Arc::from(*name),
                        emission: 0,
                        dynamic_light: false,
                        dampening: 0,
                        skylight_down: !*solid,
                        shape_occlusion: false,
                        can_occlude: false,
                        solid_render: *solid,
                        hardness: 0.0,
                        requires_tool: false,
                        replaceable: !*solid,
                        random_ticks: false,
                        block_entity: *solid,
                        render_shape: crate::blocks::RenderShape::Model,
                        destroy_overlay: false,
                        full_collision: *solid,
                        friction: 0.6,
                        explosion_resistance: 0.0,
                        item: Arc::from(*name),
                        pick_item: Arc::from(*name),
                        sounds: crate::blocks::Sounds {
                            volume: 1.0,
                            pitch: 1.0,
                            break_sound: sound.clone(),
                            step: sound.clone(),
                            place: sound.clone(),
                            hit: sound.clone(),
                            fall: sound.clone(),
                        },
                        fluid: crate::blocks::Fluid::None,
                        fluid_level: 0,
                        fluid_falling: false,
                        waterlogged: false,
                        random_offset: false,
                        outline_offset: false,
                        spawn_terrain_particles: true,
                        legacy_solid: *solid,
                        sturdy_full: 0,
                        classes: Arc::from([]),
                        outline: Arc::from([]),
                        outline_edges: Arc::from([]),
                        map_color: 0,
                    })
                    .collect();
                let facts = crate::blocks::BlockFacts {
                    states: fact_states,
                    air: BlockStateId(0),
                    woods: Default::default(),
                    sign_texts: Default::default(),
                    experience: Default::default(),
                    contacts: Default::default(),
                };

                let encode_shape = |shape: &VoxelShape| {
                    let (min, max) = shape.discrete_bounds();
                    let coords = |axis| {
                        Tag::LongArray(
                            shape
                                .coordinates(axis)
                                .iter()
                                .map(|v| v.to_bits() as i64)
                                .collect(),
                        )
                    };
                    let occupied = if shape.is_empty() {
                        Vec::new()
                    } else {
                        vec![1u8]
                    };
                    Tag::compound([
                        ("occupied", Tag::ByteArray(occupied)),
                        ("cube", Tag::Byte(i8::from(shape.is_cube()))),
                        ("cube_axes", Tag::Byte(if shape.is_cube() { 7 } else { 0 })),
                        ("discrete_min", Tag::IntArray(min.to_vec())),
                        ("discrete_max", Tag::IntArray(max.to_vec())),
                        ("x", coords(Axis::X)),
                        ("y", coords(Axis::Y)),
                        ("z", coords(Axis::Z)),
                    ])
                };
                let empty_shape = encode_shape(&VoxelShape::empty());
                let cube_shape = encode_shape(&VoxelShape::from_cube([1, 1, 1], &[true]).unwrap());
                let cached_shapes: Vec<i32> = specs.iter().map(|(_, _, s)| i32::from(*s)).collect();
                let collision = Arc::new(
                    BlockCollisionRegistry::new(Arc::new(
                        CachedCollisionRegistry::from_nbt(
                            &Tag::compound([
                                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                                ("states", Tag::List(states.clone())),
                                ("shapes", Tag::List(vec![empty_shape, cube_shape])),
                                ("cached_shapes", Tag::IntArray(cached_shapes)),
                            ]),
                            registry,
                        )
                        .unwrap(),
                    ))
                    .unwrap(),
                );
                let suffocation =
                    crate::mobs::suffocation::bind(collision.clone(), &BTreeSet::new()).unwrap();
                let fluids = crate::motion::FluidResources::from_registry(
                    registry,
                    &facts,
                    &BTreeSet::new(),
                )
                .unwrap();
                let attributes = Arc::new(
                    horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
                        "data_version": horizon_world::DATA_VERSION,
                        "attributes": [],
                        "entities": {},
                    }))
                    .unwrap(),
                );
                let float = |v: f32| Tag::Float(v.to_bits());
                let block_move = || {
                    Tag::compound([
                        ("friction", float(0.6)),
                        ("speedFactor", float(1.0)),
                        ("jumpFactor", float(1.0)),
                        ("bounceRestitution", float(0.0)),
                        ("fallDistanceReduction", float(0.0)),
                        ("fenceGate", Tag::Byte(0)),
                    ])
                };
                let block_names = [
                    "minecraft:air",
                    "minecraft:copper_chest",
                    "minecraft:chest",
                    "minecraft:barrel",
                    "minecraft:hopper",
                ];
                let properties = MovementProperties::from_nbt(
                    &Tag::compound([
                        ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                        ("states", Tag::List(states)),
                        (
                            "blocks",
                            Tag::compound(block_names.iter().map(|n| (*n, block_move()))),
                        ),
                    ]),
                    registry,
                )
                .unwrap();
                let movement = properties.bind(&Default::default()).unwrap();
                let landing = BlockLandingRegistry::new(
                    &properties,
                    &BTreeMap::from_iter(block_names.iter().map(|n| {
                        (
                            (*n).to_owned(),
                            LandingDefinition {
                                fall: FallDefinition::Default,
                                shelf_mushroom_bounce: false,
                            },
                        )
                    })),
                )
                .unwrap();
                let data = crate::mobs::MobData::fallback(&facts);
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let root = std::env::temp_dir().join(format!(
                    "horizon-transport-items-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                ));
                std::fs::create_dir_all(root.join("data/minecraft/worldgen/biome")).unwrap();
                let biomes = crate::biome::Biomes::load_for_server(
                    &horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
                )
                .unwrap();
                std::fs::remove_dir_all(&root).unwrap();
                let mut block_tags = HashMap::new();
                block_tags.insert(
                    "minecraft:copper_chests".to_owned(),
                    HashSet::from(["minecraft:copper_chest".to_owned()]),
                );
                let no_climbing = BTreeSet::new();
                let climbing = horizon_world::climbing::ClimbingRegistry::new(
                    registry,
                    &no_climbing,
                    &no_climbing,
                    &no_climbing,
                )
                .unwrap();
                TransportResources {
                    facts,
                    collision,
                    suffocation,
                    fluids,
                    attributes,
                    movement,
                    landing,
                    climbing,
                    data,
                    biomes,
                    block_tags,
                    lid_openers: HashMap::new(),
                }
            });

            let mut world = crate::world::World::new(BlockStateId(0), 0);
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            Self {
                registry,
                res,
                world,
                air: BlockStateId(0),
                copper_left: BlockStateId(2),
                copper_right: BlockStateId(3),
                chest_left: BlockStateId(5),
                chest_right: BlockStateId(6),
                barrel: BlockStateId(7),
                hopper: BlockStateId(8),
            }
        }

        fn mob_world(&self, game_time: i64) -> MobWorld<'_> {
            let r = self.res;
            MobWorld {
                mob_maps: crate::neoforge_mob_maps::NeoForgeMobMaps::vanilla(),
                goal_host: None,
                teams: Default::default(),
                professions: crate::mobs::villager::profession_table(),
                loop_context: crate::test_resources::server_loop_context(),
                world: &self.world,
                registry: self.registry,
                facts: &r.facts,
                fluid_tables: &r.fluids,
                attributes: &r.attributes,
                movement: &r.movement,
                climbing: &r.climbing,
                collision: &r.collision,
                suffocation: &r.suffocation,
                data: &r.data,
                player: None,
                player_identity: None,
                player_selection: None,
                controlling_player_movement: None,
                nearest_player: None,
                others: &[],
                live_mobs: None,
                dragon: None,
                armor_stands: &[],
                leash_boats: &[],
                who_lookup: None,
                foreign: None,
                others_grid: None,
                others_index: None,
                passenger_objects: &[],
                others_villagers: None,
                village: None,
                species_slots: None,
                others_solid: None,
                daylight: true,
                monsters_burn: false,
                entity_tags: None,
                game_time,
                day_time: 1000,
                raining: false,
                thundering: false,
                level: horizon_core::LevelKey::OVERWORLD,
                block_tags: &r.block_tags,
                landing: &r.landing,
                biomes: &r.biomes,
                behaviours: None,
                block_registries: None,
                enabled_features: None,
                api_level: None,
                mob_griefing: true,
                universal_anger: false,
                pvp: false,
                mob_drops: true,
                max_entity_cramming: 24,
                difficulty: crate::mobs::spawning::LocalDifficulty::new(2, 1000, 0, 0.0),
                dimension_type: horizon_world::dimension_type::DimensionFacts::overworld(),
                world_seed: 0,
                sea_level: 63,
                items: None,
                lid_openers: &r.lid_openers,
                mod_effects: None,
                mob_hooks: None,
                asks_animal_tame: false,
                asks_living_destroy_block: false,
                asks_baby_spawn: false,
                asks_is_ladder: false,
                border: None,
                section_writer: None,
            }
        }

        fn step(&mut self, transport: &mut Transport, golem: &mut Mob, now: i64) -> Vec<MobEvent> {
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(now);
            {
                let w = self.mob_world(now);
                let mut level = test_level.level();
                let mut cx = Bx {
                    w: &w,
                    level: &mut level,
                    events: &mut events,
                    now,
                };
                transport.tick(golem, &mut cx);
            }
            // Apply chest slot writes exactly as the host does (only to chest blocks).
            for event in &events {
                if let MobEvent::ChestSlot { chest, slot, stack } = event {
                    let name = &self
                        .res
                        .facts
                        .get(self.world.block(chest[0], chest[1], chest[2]))
                        .name;
                    if is_chest_block(name)
                        && let Some(BlockEntity::Chest(items)) = self
                            .world
                            .block_entities
                            .get_mut(&(chest[0], chest[1], chest[2]))
                        && let Some(cell) = items.get_mut(*slot)
                    {
                        *cell = stack.clone();
                    }
                }
            }
            events
        }

        fn count_in_be(&self, pos: [i32; 3], item: &str) -> u32 {
            match self.world.block_entities.get(&(pos[0], pos[1], pos[2])) {
                Some(BlockEntity::Chest(items)) => items
                    .iter()
                    .flatten()
                    .filter(|s| s.item.as_ref() == item)
                    .map(|s| s.count)
                    .sum(),
                _ => 0,
            }
        }
    }

    fn copper_golem_at(pos: Vec3) -> Mob {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:copper_golem".into();
        k.species = crate::mobs::Species::CopperGolem;
        k.width = 0.49;
        k.height = 0.98;
        let mut m = Mob::new(1, kind, pos, 0.0);
        super::super::animal_brain::init(&mut m, 1);
        m
    }

    #[test]
    fn breaking_right_half_mid_pickup_does_not_duplicate_item() {
        let mut h = TransportHarness::new();
        // Facing north: left half at (0, 64, 0) connects east to right half at (1, 64, 0).
        let left = [0, 64, 0];
        let right = [1, 64, 0];
        h.world
            .set(left[0], left[1], left[2], h.copper_left)
            .unwrap();
        h.world
            .set(right[0], right[1], right[2], h.copper_right)
            .unwrap();
        let mut left_slots = vec![None; 27];
        left_slots[0] = Some(ItemStack::new("minecraft:diamond", 1));
        h.world
            .block_entities
            .insert((left[0], left[1], left[2]), BlockEntity::Chest(left_slots));
        h.world.block_entities.insert(
            (right[0], right[1], right[2]),
            BlockEntity::Chest(vec![None; 27]),
        );

        let mut golem = copper_golem_at(Vec3::new(0.5, 64.0, 1.3));
        let mut transport = Transport::default();

        // Tick 1: find_target selects `left` (closer than `right`).
        h.step(&mut transport, &mut golem, 1);
        assert_eq!(transport.target.as_ref().map(|t| t.pos), Some(left));

        // Ticks 2..=31: reach `left` and run 30 interaction ticks.
        for t in 2..=31 {
            h.step(&mut transport, &mut golem, t);
        }
        assert_eq!(transport.state, State::Interacting);
        assert_eq!(transport.ticks, 30);

        // Break the right half mid-interaction.
        h.world.set(right[0], right[1], right[2], h.air).unwrap();
        h.world
            .block_entities
            .remove(&(right[0], right[1], right[2]));

        // Finish the remaining 30 interaction ticks.
        for t in 32..=61 {
            h.step(&mut transport, &mut golem, t);
        }

        let in_hand = held(&golem)
            .filter(|s| s.item.as_ref() == "minecraft:diamond")
            .map_or(0, |s| s.count);
        let in_left = h.count_in_be(left, "minecraft:diamond");
        let in_right = h.count_in_be(right, "minecraft:diamond");
        assert_eq!(
            in_hand + in_left + in_right,
            1,
            "item must not duplicate when right half breaks mid-pickup (hand={in_hand}, left={in_left}, right={in_right})"
        );
        assert_eq!(
            in_hand, 1,
            "golem should cleanly pick up from the remaining left half"
        );
        assert_eq!(in_left, 0, "left half slot must be cleared when picked up");
    }

    #[test]
    fn breaking_right_half_mid_put_down_does_not_lose_carried_item() {
        let mut h = TransportHarness::new();
        let left = [0, 64, 0];
        let right = [1, 64, 0];
        h.world
            .set(left[0], left[1], left[2], h.chest_left)
            .unwrap();
        h.world
            .set(right[0], right[1], right[2], h.chest_right)
            .unwrap();
        h.world.block_entities.insert(
            (left[0], left[1], left[2]),
            BlockEntity::Chest(vec![None; 27]),
        );
        h.world.block_entities.insert(
            (right[0], right[1], right[2]),
            BlockEntity::Chest(vec![None; 27]),
        );

        let mut golem = copper_golem_at(Vec3::new(0.5, 64.0, 1.3));
        set_held(&mut golem, Some(ItemStack::new("minecraft:diamond", 5)));
        let mut transport = Transport::default();

        h.step(&mut transport, &mut golem, 1);
        assert_eq!(transport.target.as_ref().map(|t| t.pos), Some(left));

        for t in 2..=31 {
            h.step(&mut transport, &mut golem, t);
        }
        assert_eq!(transport.state, State::Interacting);
        assert_eq!(transport.ticks, 30);

        // Break the right half mid-interaction.
        h.world.set(right[0], right[1], right[2], h.air).unwrap();
        h.world
            .block_entities
            .remove(&(right[0], right[1], right[2]));

        for t in 32..=61 {
            h.step(&mut transport, &mut golem, t);
        }

        let in_hand = held(&golem)
            .filter(|s| s.item.as_ref() == "minecraft:diamond")
            .map_or(0, |s| s.count);
        let in_left = h.count_in_be(left, "minecraft:diamond");
        let in_right = h.count_in_be(right, "minecraft:diamond");
        assert_eq!(
            in_hand + in_left + in_right,
            5,
            "carried stack must not be deleted when right half breaks mid-put_down (hand={in_hand}, left={in_left}, right={in_right})"
        );
        assert_eq!(
            in_left, 5,
            "carried stack should be deposited into the remaining left half"
        );
        assert_eq!(in_hand, 0);
    }

    #[test]
    fn replacing_right_half_with_non_chest_never_reads_or_writes_it() {
        // Pickup case: replace right half with a barrel containing emeralds.
        {
            let mut h = TransportHarness::new();
            let left = [0, 64, 0];
            let right = [1, 64, 0];
            h.world
                .set(left[0], left[1], left[2], h.copper_left)
                .unwrap();
            h.world
                .set(right[0], right[1], right[2], h.copper_right)
                .unwrap();
            h.world.block_entities.insert(
                (left[0], left[1], left[2]),
                BlockEntity::Chest(vec![None; 27]),
            );
            h.world.block_entities.insert(
                (right[0], right[1], right[2]),
                BlockEntity::Chest(vec![None; 27]),
            );

            let mut golem = copper_golem_at(Vec3::new(0.5, 64.0, 1.3));
            let mut transport = Transport::default();

            h.step(&mut transport, &mut golem, 1);
            assert_eq!(transport.target.as_ref().map(|t| t.pos), Some(left));
            for t in 2..=31 {
                h.step(&mut transport, &mut golem, t);
            }
            assert_eq!(transport.state, State::Interacting);

            // Replace right half with a barrel holding 10 emeralds.
            h.world.set(right[0], right[1], right[2], h.barrel).unwrap();
            let mut barrel_slots = vec![None; 27];
            barrel_slots[0] = Some(ItemStack::new("minecraft:emerald", 10));
            h.world.block_entities.insert(
                (right[0], right[1], right[2]),
                BlockEntity::Chest(barrel_slots),
            );

            let mut touched_right = false;
            for t in 32..=61 {
                for ev in h.step(&mut transport, &mut golem, t) {
                    if matches!(ev, MobEvent::ChestSlot { chest, .. } if chest == right) {
                        touched_right = true;
                    }
                }
            }

            assert!(
                !touched_right,
                "golem must never write to a replaced non-chest block entity"
            );
            assert!(
                held(&golem).is_none(),
                "golem must never read items from a barrel at the old right half"
            );
            assert_eq!(h.count_in_be(right, "minecraft:emerald"), 10);
        }

        // Put-down case: replace right half with an empty hopper.
        {
            let mut h = TransportHarness::new();
            let left = [0, 64, 0];
            let right = [1, 64, 0];
            h.world
                .set(left[0], left[1], left[2], h.chest_left)
                .unwrap();
            h.world
                .set(right[0], right[1], right[2], h.chest_right)
                .unwrap();
            h.world.block_entities.insert(
                (left[0], left[1], left[2]),
                BlockEntity::Chest(vec![None; 27]),
            );
            h.world.block_entities.insert(
                (right[0], right[1], right[2]),
                BlockEntity::Chest(vec![None; 27]),
            );

            let mut golem = copper_golem_at(Vec3::new(0.5, 64.0, 1.3));
            set_held(&mut golem, Some(ItemStack::new("minecraft:gold_ingot", 4)));
            let mut transport = Transport::default();

            h.step(&mut transport, &mut golem, 1);
            assert_eq!(transport.target.as_ref().map(|t| t.pos), Some(left));
            for t in 2..=31 {
                h.step(&mut transport, &mut golem, t);
            }
            assert_eq!(transport.state, State::Interacting);

            // Replace right half with an empty hopper.
            h.world.set(right[0], right[1], right[2], h.hopper).unwrap();
            h.world.block_entities.insert(
                (right[0], right[1], right[2]),
                BlockEntity::Chest(vec![None; 5]),
            );

            let mut touched_right = false;
            for t in 32..=61 {
                for ev in h.step(&mut transport, &mut golem, t) {
                    if matches!(ev, MobEvent::ChestSlot { chest, .. } if chest == right) {
                        touched_right = true;
                    }
                }
            }

            assert!(
                !touched_right,
                "golem must never emit ChestSlot for a replaced hopper"
            );
            assert_eq!(h.count_in_be(right, "minecraft:gold_ingot"), 0);
            assert_eq!(h.count_in_be(left, "minecraft:gold_ingot"), 4);
            assert!(held(&golem).is_none());
        }
    }
}
