//! Leads on the game side: putting them on and taking them off mobs
//! (`Entity.interact`'s leash part), fence knots (`LeadItem.useOn` and
//! `LeashFenceKnotEntity.interact`), loading and saving who holds what,
//! breaking, and drawing the rope (`LeashFeatureRenderer`) and the knot.
use super::{Game, boats::Boat, commands::Target};
use horizon_client::actions::Action;
use horizon_client::mobs::{Mob, MobEvent};
use horizon_client::{
    fast_hash::{FxHashMap, FxHashSet},
    items::ItemStack,
    mesher::Vertex,
    mobs::leash::{self, Holder, Pending},
    pose::Pose,
};
use horizon_core::nbt::Tag;
use mod_api::LootDrops;

/// Natural fence knot: the fence is its authoritative position, not a render cache.
/// Its JoinList carries the common residency binding and journal.
pub(super) struct Knot {
    /// Entity-owned registration metadata; content clones are detached.
    pub(super) attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    pub id: u32,
    pub join: horizon_client::join_seq::JoinSeq,
    pub fence: [i32; 3],
    pub(in crate::game) base: super::native_entity_base::EntityBaseState,
}
horizon_client::impl_joined!(Knot);
horizon_mod_runtime::impl_attachment_lifetime!(Knot);

/// The item context of a leash success (`InteractionResult.Success`): tying
/// held mobs to this one and the holder's detach are `withoutItem`, so item
/// criteria see an empty hand; shears and a new lead keep the used item.
#[derive(PartialEq, Eq)]
pub(super) enum LeashInteraction {
    WithItem,
    WithoutItem,
}

/// `Vec3.yRot(angle)`.
/// `LocalPlayer.getRopeHoldPosition`'s `Mth.lerp(partialTick * 0.5F, getYRot(),
/// yRotO)` and the same for the pitch, in radians.
fn rope_hold_angles(now: (f32, f32), old: (f32, f32), alpha: f32) -> (f64, f64) {
    let t = alpha * 0.5;
    let lerp = |a: f32, b: f32| a + t * (b - a);
    (
        f64::from(lerp(now.0, old.0) * (std::f32::consts::PI / 180.0)),
        f64::from(lerp(now.1, old.1) * (std::f32::consts::PI / 180.0)),
    )
}
fn rot_y(v: glam::DVec3, angle: f64) -> glam::DVec3 {
    let (s, c) = (angle.sin(), angle.cos());
    glam::DVec3::new(v.x * c + v.z * s, v.y, v.z * c - v.x * s)
}
/// `Entity.getRopeHoldPosition` of a boat: 0.7 of its eye height (0.5625) up.
fn boat_hold() -> glam::DVec3 {
    glam::DVec3::new(0.0, f64::from(0.5625_f32) * 0.7, 0.0)
}
fn pack_light(light: u8) -> u32 {
    (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8)
}
fn abgr(r: f32, g: f32, b: f32) -> u32 {
    let c = |v: f32| (v * 255.0) as u32 & 255;
    0xFF00_0000 | c(b) << 16 | c(g) << 8 | c(r)
}
/// One leashed entity's rope, as `EntityRenderer.extractRenderState` reads it.
struct Rope {
    holder: Holder,
    /// `getPosition(partialTicks)`.
    here: glam::DVec3,
    /// `getPreciseBodyRotation` in radians.
    body: f64,
    /// `getLeashOffset`.
    offset: [f64; 3],
    /// `getQuadLeashOffsets`, when the entity supports a quad lead.
    quad: Option<[[f64; 3]; 4]>,
}

/// One leashed entity's rope ends, resolved: the one lead, or the four of a quad lead.
enum RopeEnds {
    /// Start, end, and whether the lead hangs slack (curved) or is straight.
    Single(glam::DVec3, glam::DVec3, bool),
    /// `getQuadLeashHolderOffsets` to `getQuadLeashOffsets`, all straight.
    Quad([(glam::DVec3, glam::DVec3); 4]),
}

impl RopeEnds {
    /// The pair the rope's light is averaged over (`ends[0]` before).
    fn first(&self) -> (glam::DVec3, glam::DVec3) {
        match self {
            Self::Single(start, end, _) => (*start, *end),
            Self::Quad(pairs) => pairs[0],
        }
    }

    /// Each lead: start, end, slack.
    fn for_each(&self, mut f: impl FnMut(glam::DVec3, glam::DVec3, bool)) {
        match self {
            Self::Single(start, end, slack) => f(*start, *end, *slack),
            Self::Quad(pairs) => pairs.iter().for_each(|&(start, end)| f(start, end, false)),
        }
    }
}

/// How many distinct holder ids are checked from a stack array before
/// spilling into a map.
const HOLDER_SMALL: usize = 8;

/// The holder ids one frame's ropes name, with the index of each once found.
/// One scan of the list resolves all of them, misses included: a farm's
/// ropes often share a few holders, and many may name one that is gone.
struct HolderIndex {
    small: [(u32, Option<usize>); HOLDER_SMALL],
    len: usize,
    spilled: Option<FxHashMap<u32, Option<usize>>>,
    missing: usize,
}

impl HolderIndex {
    fn from_ids(ids: impl Iterator<Item = u32>) -> Self {
        let mut index = Self {
            small: [(0, None); HOLDER_SMALL],
            len: 0,
            spilled: None,
            missing: 0,
        };
        for id in ids {
            index.want(id);
        }
        index
    }

    fn want(&mut self, id: u32) {
        if let Some(map) = &mut self.spilled {
            if let std::collections::hash_map::Entry::Vacant(e) = map.entry(id) {
                e.insert(None);
                self.missing += 1;
            }
            return;
        }
        if self.small[..self.len]
            .iter()
            .any(|&(wanted, _)| wanted == id)
        {
            return;
        }
        if self.len < HOLDER_SMALL {
            self.small[self.len] = (id, None);
            self.len += 1;
            self.missing += 1;
            return;
        }
        let mut map: FxHashMap<u32, Option<usize>> =
            self.small[..self.len].iter().copied().collect();
        map.entry(id).or_insert(None);
        self.spilled = Some(map);
        self.missing += 1;
    }

    /// One scan of `items`, stopping once every wanted id is found. The first
    /// item with an id wins, as `iter().find` does.
    fn resolve<T>(&mut self, items: &[T], id_of: impl Fn(&T) -> u32) {
        if self.missing == 0 {
            return;
        }
        for (index, item) in items.iter().enumerate() {
            let id = id_of(item);
            if let Some(map) = &mut self.spilled {
                if let Some(slot) = map.get_mut(&id)
                    && slot.is_none()
                {
                    *slot = Some(index);
                    self.missing -= 1;
                }
            } else {
                for slot in &mut self.small[..self.len] {
                    if slot.1.is_none() && slot.0 == id {
                        slot.1 = Some(index);
                        self.missing -= 1;
                        break;
                    }
                }
            }
            if self.missing == 0 {
                return;
            }
        }
    }

    fn get(&self, id: u32) -> Option<usize> {
        if let Some(map) = &self.spilled {
            return map.get(&id).copied().flatten();
        }
        self.small[..self.len]
            .iter()
            .find(|&&(wanted, _)| wanted == id)
            .and_then(|&(_, index)| index)
    }
}

/// Resolves one frame's leashed mobs and boats into the rope ends to draw and
/// the fence knots they hang on. `canceled` is `Game::render_canceled` and
/// `player_hold` is `player_rope_hold`, asked only when the player holds a rope.
fn leash_ends(
    mobs: &[Mob],
    boats: &[Boat],
    alpha: f64,
    canceled: impl Fn(u32) -> bool,
    player_hold: &mut dyn FnMut() -> Option<glam::DVec3>,
) -> (Vec<RopeEnds>, Vec<[i32; 3]>) {
    let lerp3 = |a: horizon_core::geometry::Vec3, b: horizon_core::geometry::Vec3| {
        glam::DVec3::new(
            a.x + (b.x - a.x) * alpha,
            a.y + (b.y - a.y) * alpha,
            a.z + (b.z - a.z) * alpha,
        )
    };
    let body_of = |previous: f32, current: f32| {
        f64::from(previous + horizon_client::mobs::living::wrap(current - previous) * alpha as f32)
            .to_radians()
    };
    let mut knots: Vec<[i32; 3]> = Vec::new();
    let mut knot_set: FxHashSet<[i32; 3]> = FxHashSet::default();
    let mut ropes: Vec<Rope> = Vec::new();
    // EntityRenderer.extractRenderState: a leashed mob or boat (an
    // `AbstractBoat` is `Leashable` too) with where it hangs.
    for m in mobs {
        let Some(holder) = m.extra.leash else {
            continue;
        };
        // A mob a mod's pre hook canceled draws no lead (it is part of the mob's own
        // render), but the fence knot it hangs from is an entity of its own.
        if canceled(m.id) {
            if let Holder::Knot(p) = holder
                && knot_set.insert(p)
            {
                knots.push(p);
            }
            continue;
        }
        ropes.push(Rope {
            holder,
            here: m.presentation_pose().feet(alpha as f32),
            body: body_of(m.previous_body_yaw, m.body_yaw),
            offset: leash::leash_offset(m),
            quad: leash::supports_quad_leash(m.species()).then(|| leash::quad_leash_offsets(m)),
        });
    }
    for b in boats {
        if let Some(holder) = b.leash {
            if canceled(b.id) {
                if let Holder::Knot(p) = holder
                    && knot_set.insert(p)
                {
                    knots.push(p);
                }
                continue;
            }
            ropes.push(Rope {
                holder,
                here: lerp3(b.previous, b.position),
                // Entity.getPreciseBodyRotation: the boat's yaw.
                body: body_of(b.previous_yaw, b.yaw),
                offset: leash::boat_leash_offset(),
                quad: Some(leash::boat_quad_leash_offsets()),
            });
        }
    }
    let mut mob_index = HolderIndex::from_ids(ropes.iter().filter_map(|r| match r.holder {
        Holder::Mob(id) => Some(id),
        _ => None,
    }));
    let mut boat_index = HolderIndex::from_ids(ropes.iter().filter_map(|r| match r.holder {
        Holder::Boat(id) => Some(id),
        _ => None,
    }));
    mob_index.resolve(mobs, |m| m.id);
    boat_index.resolve(boats, |b| b.id);
    let mut ends: Vec<RopeEnds> = Vec::new();
    for Rope {
        holder,
        here,
        body,
        offset,
        quad,
    } in ropes
    {
        // One lead from the leash offset to the holder's rope hold
        // position, or, when the holder is a happy ghast and the leashee
        // supports a quad lead, four from `getQuadLeashOffsets` to
        // `getQuadLeashHolderOffsets`.
        let offset = rot_y(glam::DVec3::from_array(offset), -body);
        let start = here + offset;
        let end = match holder {
            Holder::Knot(p) => {
                if knot_set.insert(p) {
                    knots.push(p);
                }
                glam::DVec3::new(
                    f64::from(p[0]) + 0.5,
                    f64::from(p[1]) + 0.375 + 0.2,
                    f64::from(p[2]) + 0.5,
                )
            }
            Holder::Mob(id) => {
                let Some(o) = mob_index.get(id).map(|i| &mobs[i]) else {
                    continue;
                };
                if let Some(offsets) = quad
                    && let Some(holder_points) = leash::quad_holder_offsets(o)
                {
                    let roper_body = body_of(o.previous_body_yaw, o.body_yaw);
                    let holder_pos = o.presentation_pose().feet(alpha as f32);
                    let mut pairs = [(glam::DVec3::ZERO, glam::DVec3::ZERO); 4];
                    for (pair, (mine, theirs)) in
                        pairs.iter_mut().zip(offsets.into_iter().zip(holder_points))
                    {
                        let start = here + rot_y(glam::DVec3::from_array(mine), -body);
                        let end = holder_pos + rot_y(glam::DVec3::from_array(theirs), -roper_body);
                        *pair = (start, end);
                    }
                    ends.push(RopeEnds::Quad(pairs));
                    continue;
                }
                o.presentation_pose().feet(alpha as f32) + glam::DVec3::Y * (o.eye_height() * 0.7)
            }
            Holder::Boat(id) => {
                let Some(o) = boat_index.get(id).map(|i| &boats[i]) else {
                    continue;
                };
                lerp3(o.previous, o.position) + boat_hold()
            }
            Holder::Player => {
                let Some(hold) = player_hold() else {
                    continue;
                };
                hold
            }
        };
        ends.push(RopeEnds::Single(start, end, true));
    }
    (ends, knots)
}
/// Whether a mob's lead is held by `acting` (`getLeashHolder() == player`).
fn held_by_acting_player(
    leash: Option<Holder>,
    leash_player: Option<[i32; 4]>,
    acting: [i32; 4],
) -> bool {
    leash == Some(Holder::Player) && leash_player.is_none_or(|p| p == acting)
}

/// Resolve a `Pending` leash holder loaded from NBT.
fn resolve_pending_leash(
    pending: Pending,
    player_uuid: [i32; 4],
    owner_uuid: Option<[i32; 4]>,
    is_guest: impl FnOnce([i32; 4]) -> bool,
    mob_by_uuid: impl FnOnce([i32; 4]) -> Option<u32>,
    boat_by_uuid: impl FnOnce([i32; 4]) -> Option<u32>,
    knot_by_uuid: impl FnOnce([i32; 4]) -> Option<[i32; 3]>,
) -> Option<(Holder, Option<[i32; 4]>)> {
    match pending {
        Pending::Knot(p) => Some((Holder::Knot(p), None)),
        Pending::Uuid(u) if is_guest(u) || owner_uuid == Some(u) => Some((Holder::Player, Some(u))),
        // Old integrated worlds wrote offline_uuid("Player") for every holder.
        // Only that known sentinel can be mapped to the integrated owner; a
        // different level player UUID may belong to somebody else. Old guest
        // leashes lost their real UUID, so this owner recovery is best effort.
        Pending::Uuid(u)
            if u == player_uuid
                && u == horizon_client::lan::playerdata::uuid_ints(
                    horizon_protocol::crypto::offline_uuid("Player"),
                )
                && owner_uuid.is_some() =>
        {
            Some((Holder::Player, owner_uuid))
        }
        // `Leashable.restoreLeashFromSave`: `ServerLevel.getEntity(uuid)`, a
        // leash knot included.
        Pending::Uuid(u) => mob_by_uuid(u)
            .map(|id| (Holder::Mob(id), None))
            .or_else(|| boat_by_uuid(u).map(|id| (Holder::Boat(id), None)))
            .or_else(|| knot_by_uuid(u).map(|p| (Holder::Knot(p), None))),
    }
}

/// Write a mob's lead into `tag` under `key` ([`leash::saved_key`]).
fn write_mob_leash_tag(
    tag: &mut Tag,
    key: &str,
    holder: Option<Holder>,
    pending: Option<Pending>,
    leash_player: Option<[i32; 4]>,
    level_player_uuid: Option<[i32; 4]>,
    mob_uuid: impl FnOnce(u32) -> [i32; 4],
) {
    let Tag::Compound(map) = tag else { return };
    map.remove(&key.into());
    let value = horizon_gameplay::leads::saved_leash(
        holder,
        pending,
        leash_player,
        level_player_uuid,
        mob_uuid,
    );
    if let Some(v) = value {
        map.insert(key.into(), v);
    }
}

impl Game<'_> {
    /// The fences the live leads of the level in place hang on, as a set.
    fn lead_fences(&self) -> FxHashSet<[i32; 3]> {
        let mut fences = FxHashSet::default();
        let mobs = self
            .mobs
            .iter()
            .filter(|m| !m.removed)
            .map(|m| m.extra.leash);
        for holder in mobs.chain(self.boats.iter().map(|b| b.leash)) {
            if let Some(Holder::Knot(p)) = holder {
                fences.insert(p);
            }
        }
        fences
    }
    /// `LeashFenceKnotEntity.notifyLeasheeRemoved`: a fence no lead hangs on
    /// any more has lost its knot, with its id. Its UUID goes with the rest
    /// of the dead entities' memory (`prune_entity_memory`).
    pub(super) fn forget_untied_knots(&mut self) {
        // Most levels have no knots: don't walk every mob and boat for nothing.
        if self.knot_ids.is_empty() && self.resident_entities.knots.is_empty() {
            return;
        }
        let fences = self.lead_fences();
        self.knot_ids.retain(|p, _| fences.contains(p));
        self.resident_entities
            .knots
            .retain(|knot| fences.contains(&knot.fence));
    }
    /// `LeashFenceKnotEntity.notifyLeasheeRemoved`: only a knot losing a
    /// holder asks whether it still has another one. The departing entity may
    /// be ticked through a copy, so its old stored payload must not count.
    pub(super) fn notify_knot_leashee_removed(&mut self, holder: Option<Holder>, departing: u32) {
        let Some(Holder::Knot(fence)) = holder else {
            return;
        };
        if self
            .mobs
            .iter()
            .any(|m| m.id != departing && !m.removed && m.extra.leash == Some(Holder::Knot(fence)))
            || self
                .boats
                .iter()
                .any(|b| b.id != departing && b.leash == Some(Holder::Knot(fence)))
        {
            return;
        }
        let knot = self.knot_ids.remove(&fence);
        self.resident_entities
            .knots
            .retain(|knot| knot.fence != fence);
        if let Some(id) = knot {
            self.discard_summoned_knot(fence, id);
        }
    }
    /// The fences that the leads on the entities in `ids` hang on.
    pub(super) fn lead_fences_of(&self, ids: &[u32]) -> Vec<Holder> {
        let mobs = self.mobs.iter().filter(|m| ids.contains(&m.id));
        let boats = self.boats.iter().filter(|b| ids.contains(&b.id));
        mobs.map(|m| m.extra.leash)
            .chain(boats.map(|b| b.leash))
            .flatten()
            .filter(|holder| matches!(holder, Holder::Knot(_)))
            .collect()
    }
    /// Removes the knot `id` on `fence`, which lost its last lead, if it is a summoned one. One
    /// whose fence is gone waits for its own check, which plays the sound.
    fn discard_summoned_knot(&mut self, fence: [i32; 3], id: u32) {
        if self.is_fence(fence) && self.summoned_knots().any(|(summoned, _)| summoned == id) {
            self.others.retain(|o| o.id != id);
            self.forget_destroyed_entity(id);
        }
    }
    /// Whether the block at `pos` holds a leash knot (`LeashFenceKnotEntity.survives`).
    pub(super) fn is_fence(&self, pos: [i32; 3]) -> bool {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let name = self.res.facts().get(state);
        let fences = self.res.items().block_tags.get("minecraft:fences");
        fences.is_some_and(|f| f.contains(&*name.name))
    }
    /// The summoned and loaded knots of the level, with their fences.
    pub(super) fn summoned_knots(&self) -> impl Iterator<Item = (u32, [i32; 3])> + '_ {
        let summoned = self.others.iter().filter(|o| o.knot_check.is_some());
        summoned.map(|o| (o.id, o.position.components().map(|v| v.floor() as i32)))
    }
    /// `Leashable.tickLeash`: the leads on the summoned knot `id`, which was just killed or
    /// discarded, fall, or are gone without the `entity_drops` rule.
    pub(super) fn summoned_knot_removed(&mut self, id: u32) {
        let Some(fence) = self
            .knot_ids
            .iter()
            .find_map(|(&fence, &knot)| (knot == id).then_some(fence))
        else {
            return;
        };
        self.knot_ids.remove(&fence);
        let holder = Some(Holder::Knot(fence));
        let drop = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS);
        let on_knot = self
            .mobs
            .iter()
            .filter(|m| !m.removed && m.extra.leash == holder);
        for mob in on_knot.map(|m| m.id).collect::<Vec<_>>() {
            self.break_leash(mob, drop, false);
        }
        let boats = self.boats_on(Holder::Knot(fence));
        self.drop_boat_leashes(&boats, drop);
    }
    /// A summoned knot is not saved with its chunk. The leads on the `unloaded` ones that are still
    /// in the level go on to a knot of the lead's own.
    pub(super) fn replace_unloaded_knots(&mut self, unloaded: &[u32]) {
        let lost = self.knot_ids.iter().filter(|(_, id)| unloaded.contains(id));
        let lost: Vec<_> = lost.map(|(&fence, _)| fence).collect();
        if lost.is_empty() {
            return;
        }
        let fences = self.lead_fences();
        for fence in lost {
            self.knot_ids.remove(&fence);
            if fences.contains(&fence) {
                self.tie_knot(fence);
            }
        }
    }
    /// `BlockAttachedEntity.setPos`: the summoned knot `id`, which stood at `from`, rests on the
    /// block it was moved to, and the leads on it go along.
    pub(super) fn summoned_knot_moved(&mut self, id: u32, from: [i32; 3]) {
        let Some(i) = self
            .others
            .iter()
            .position(|o| o.id == id && o.knot_check.is_some())
        else {
            return;
        };
        let to = self.others[i]
            .position
            .components()
            .map(|v| v.floor() as i32);
        self.others
            .update(i, |o| o.position = leash::knot_state(to).position);
        if to != from && self.knot_ids.get(&from) == Some(&id) {
            self.move_knots(vec![from], [0, 1, 2].map(|axis| to[axis] - from[axis]));
        }
    }
    /// `LeashFenceKnotEntity.getOrCreateKnot` → `createKnot`: the first lead
    /// tied to a fence makes its knot, a real entity with its own id (the
    /// shared `Entity.id` counter) and UUID, whether or not anyone tracks
    /// it. A fence that already has one, a summoned one included, keeps it. Call
    /// [`Self::forget_untied_knots`] before the tie.
    pub(super) fn tie_knot(&mut self, fence: [i32; 3]) {
        if self.knot_ids.contains_key(&fence) {
            return;
        }
        // `LeashFenceKnotEntity.getKnot`.
        let summoned = self.summoned_knots().find(|&(_, at)| at == fence);
        if let Some((id, _)) = summoned {
            self.knot_ids.insert(fence, id);
            return;
        }
        self.next_entity += 1;
        let id = self.next_entity;
        self.knot_ids.insert(fence, id);
        self.resident_entities.knots.push(Knot {
            attachment_lifetime: Default::default(),
            id,
            join: Default::default(),
            fence,
            base: Default::default(),
        });
        self.uuid_for(id);
    }
    /// The authoritative fence of an active natural knot, until a last-holder
    /// notification or the tracking cleanup retires its physical owner.
    pub(super) fn natural_knot(&self, id: u32) -> Option<[i32; 3]> {
        self.natural_knot_ref(id).map(|knot| knot.fence)
    }
    pub(super) fn natural_knot_ref(&self, id: u32) -> Option<&Knot> {
        use horizon_client::join_seq::residency::table::EntityLookup;
        let EntityLookup::Found {
            location,
            value: Target::Knot(_),
        } = self.server_resident_entity(id)
        else {
            return None;
        };
        if location.owner.dimension != self.dim.key() {
            return None;
        }
        let index = self.resident_entities.knots.locate(location.join)?;
        Some(&self.resident_entities.knots[index])
    }
    pub(super) fn natural_knot_mut(&mut self, id: u32) -> Option<&mut Knot> {
        use horizon_client::join_seq::residency::table::EntityLookup;
        let EntityLookup::Found {
            location,
            value: Target::Knot(_),
        } = self.server_resident_entity(id)
        else {
            return None;
        };
        if location.owner.dimension != self.dim.key() {
            return None;
        }
        let index = self.resident_entities.knots.locate(location.join)?;
        Some(&mut self.resident_entities.knots[index])
    }
    /// Actual natural knot owners, without allocating or inferring membership from leashes.
    pub(super) fn natural_knot_id_iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.resident_entities.knots.iter().map(|knot| knot.id)
    }
    /// The ids of the level's natural knots that a lead still holds, in the
    /// order they were made.
    pub(super) fn natural_knot_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.natural_knot_id_iter().collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
    /// BlockAttachedEntity.tick / LeashFenceKnotEntity.survives for explicitly loaded knots.
    pub(super) fn tick_explicit_knots(&mut self) {
        let ticking = self.entity_ticking_area();
        let world = &self.world;
        let facts = self.res.facts();
        let fences = self.res.items().block_tags.get("minecraft:fences");
        let mut untied = Vec::new();
        self.others.retain_mut(|knot| {
            let Some(check) = knot.knot_check.as_mut() else {
                return true;
            };
            let at = horizon_core::position::BlockPos::containing(knot.position);
            if !ticking(at.x, at.z) || !world.chunks.contains_key(&(at.x >> 4, at.z >> 4)) {
                return true;
            }
            // Vanilla compares the old postincrement value: first check is tick 101.
            if *check >= 100 {
                *check = 0;
                let state = facts.get(world.block(at.x, at.y, at.z));
                if !fences.is_some_and(|f| f.contains(&*state.name)) {
                    untied.push(knot.position.components());
                    return false;
                }
            } else {
                *check += 1;
            }
            true
        });
        // LeashFenceKnotEntity.dropItem plays LEAD_UNTIED; it drops no lead item.
        for at in untied {
            self.lead_sound("untied", at);
        }
    }
    /// The lead sounds of a boat, a knot and a lead that snaps are on NEUTRAL.
    pub(super) fn lead_sound(&mut self, sound: &str, at: [f64; 3]) {
        let source = mod_api::SoundSource::Neutral.index();
        let sound = format!("minecraft:item.lead.{sound}");
        self.audio.play_on(source, &sound, Some(at), 1.0, 1.0);
    }
    /// `Entity.playSound(LEAD_TIED)` and `LEAD_UNTIED` of the mob at `index`:
    /// at its feet on its own source, nothing from a silent one.
    fn mob_lead_sound(&mut self, index: usize, sound: &str) {
        let m = &self.mobs[index];
        if !m.silent {
            let feet = [m.position.x, m.position.y, m.position.z];
            let source = m.sound_source().index();
            let sound = format!("minecraft:item.lead.{sound}");
            self.audio.play_on(source, &sound, Some(feet), 1.0, 1.0);
        }
    }
    /// `Leashable.canHaveALeashAttachedTo` for the mob at `index` and a
    /// holder whose box centre is `center`: within the species' snapping
    /// range and leashable.
    pub(super) fn can_attach_lead(&self, index: usize, center: glam::DVec3) -> bool {
        leash::can_have_a_leash_attached(
            &self.mobs[index],
            horizon_core::geometry::Vec3::new(center.x, center.y, center.z),
        )
    }
    /// `Entity.gameEvent(event, player)` for a lead: the acting player is the source.
    pub(super) fn lead_game_event(&mut self, event: &'static str, at: [f64; 3]) {
        let ctx = self.player_context(None);
        self.post_game_event(event, at, ctx);
    }
    /// `Entity.interact`'s sneak branch: the mobs and boats on the player's
    /// lead within reach of `center` that `canHaveALeashAttachedTo` the
    /// entity (`skip` is the entity itself) are re-tied to `to`. Whether any
    /// was.
    pub(super) fn tie_player_leads(
        &mut self,
        center: glam::DVec3,
        to: Holder,
        skip: Option<usize>,
    ) -> bool {
        let mut any = false;
        for j in self.player_leashed(center) {
            if Some(j) != skip && self.can_attach_lead(j, center) {
                let id = self.mobs[j].id;
                self.mobs[j].extra.leash = Some(to);
                // `Leashable.setLeashedTo` ends `if (isPassenger) stopRiding()`.
                self.dismount_mob(id);
                any = true;
            }
        }
        // The boats on the player's lead too (game/entities/boat_leads.rs).
        any | self.tie_player_boats(center, to)
    }
    pub(super) fn player_center(&self) -> glam::DVec3 {
        self.player.as_ref().map_or(glam::DVec3::ZERO, |p| {
            glam::DVec3::new(
                p.position.x,
                p.position.y + f64::from(p.dimensions.height) / 2.0,
                p.position.z,
            )
        })
    }
    /// The mobs on the acting player's lead within 32 blocks of a point
    /// (`Leashable.leashableInArea` with `getLeashHolder() == player`).
    pub(super) fn player_leashed(&self, around: glam::DVec3) -> Vec<usize> {
        let acting = self.acting_uuid();
        (0..self.mobs.len())
            .filter(|&i| {
                let m = &self.mobs[i];
                held_by_acting_player(m.extra.leash, m.extra.leash_player, acting)
                    && (m.position.x - around.x).abs() <= 16.0
                    && (m.position.y - around.y).abs() <= 16.0
                    && (m.position.z - around.z).abs() <= 16.0
            })
            .collect()
    }
    /// `Entity.spawnAtLocation(level, Items.LEAD)`: the item entity draws its
    /// motion from its own random, not the level's.
    pub(super) fn drop_lead_item(&mut self, at: [f64; 3]) {
        self.spawn_item_own(ItemStack::new("minecraft:lead", 1), at, 10);
    }
    /// `Leashable.dropLeash` / `removeLeash`: the lead falls as an item.
    pub(super) fn break_leash(&mut self, id: u32, drop: bool, sound: bool) {
        self.drop_leash(id, drop, sound, false, None);
    }
    /// `SulfurCube.tickFuse`'s `dropLeash` for a cube the fuse discard
    /// already took from the level: the corpse clone carries the place and
    /// holder the standing lookup in `drop_leash` would read, and the lead
    /// falls there with no break sound, as `dropLeash` plays none.
    pub(super) fn drop_fuse_discarded_leash(
        &mut self,
        id: u32,
        holder: horizon_client::mobs::leash::Holder,
        at: [f64; 3],
        kind: &str,
    ) {
        self.notify_knot_leashee_removed(Some(holder), id);
        self.native_entity_unleash(id, kind);
        self.drop_lead_item(at);
    }
    /// A mob's `MobEvent::LeashBreak`: the lead drops where the event says
    /// (`Mob.startRiding` drops it before the rider is seated), else at the mob.
    pub(super) fn leash_break_event(&mut self, event: MobEvent) {
        if let MobEvent::LeashBreak {
            mob,
            drop,
            sound,
            at,
        } = event
        {
            self.drop_leash(mob, drop, sound, false, at);
        }
    }
    /// `Leashable.tickLeash` ending a lead: a dying mob's falls as an item only under
    /// `entity_drops`, else it is `removeLeash`.
    pub(super) fn tick_break_leash(&mut self, id: u32, drop: bool, sound: bool) {
        let dying = self.mobs.iter().any(|m| m.id == id && !m.alive());
        let drop = drop
            && (!dying
                || self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS));
        self.break_leash(id, drop, sound);
    }
    /// `Entity.dropAllLeashConnections`: every mob and boat leashed to the
    /// acting player, inside the 32-block box around the player's centre,
    /// drops its lead. Then `GameEvent.SHEAR`. Whether anything dropped.
    /// The player is not `Leashable`, so there is no lead of their own.
    pub(super) fn drop_all_leash_connections(&mut self) -> bool {
        let center = self.player_center();
        let mobs: Vec<u32> = self
            .player_leashed(center)
            .into_iter()
            .map(|i| self.mobs[i].id)
            .collect();
        let boats = self.player_led_boats(center);
        if mobs.is_empty() && boats.is_empty() {
            return false;
        }
        for id in mobs {
            // One snap is played by the caller (`SoundEvents.LEAD_BREAK`),
            // not a break sound on each leashed entity.
            self.break_leash(id, true, false);
        }
        self.drop_boat_leashes(&boats, true);
        let at = self
            .player
            .as_ref()
            .map_or([center.x, center.y, center.z], |p| {
                [p.position.x, p.position.y, p.position.z]
            });
        // `gameEvent(GameEvent.SHEAR, null)`: the player is the position, not the source.
        let ctx = self.who_context(None, None);
        self.post_game_event("minecraft:shear", at, ctx);
        true
    }
    /// `Leashable.setLeashedTo` on the mob or boat `target`: its lead goes to `holder` whatever
    /// held it, or was still waiting for a saved holder, and a passenger mob gets off its
    /// vehicle (`setLeashedTo` ends with `stopRiding()`). `player` is a player holder's UUID.
    /// Taking the lead over is no removal, so no unleash hook hears it. False for anything else.
    pub(super) fn set_leash(
        &mut self,
        target: Target,
        holder: Holder,
        player: Option<[i32; 4]>,
    ) -> bool {
        match target {
            Target::Mob(id) => {
                let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
                    return false;
                };
                let old = m.extra.leash;
                m.extra.leash = Some(holder);
                m.extra.leash_player = player;
                m.extra.leash_pending = None;
                if old != Some(holder) {
                    self.notify_knot_leashee_removed(old, id);
                }
                // `Leashable.setLeashedTo`: `if (entity.isPassenger()) entity.stopRiding()`.
                self.dismount_mob(id);
                true
            }
            Target::Boat(id) => {
                let Some(i) = self.boats.iter().position(|b| b.id == id) else {
                    return false;
                };
                let old = self.boats[i].leash;
                self.boats.update(i, |b| {
                    b.leash = Some(holder);
                    b.leash_player = player;
                    b.leash_pending = None;
                });
                if old != Some(holder) {
                    self.notify_knot_leashee_removed(old, id);
                }
                true
            }
            _ => false,
        }
    }
    /// `Leashable.dropLeash` (`drop`) or `removeLeash` on the mob or boat `target`. False when no
    /// holder has the lead: a holder still unresolved from a save stays, as in `dropLeash`.
    pub(super) fn detach_leash(&mut self, target: Target, drop: bool) -> bool {
        match target {
            Target::Mob(id) => {
                let held = self
                    .mobs
                    .iter()
                    .any(|m| m.id == id && m.extra.leash.is_some());
                if held {
                    self.break_leash(id, drop, false);
                }
                held
            }
            Target::Boat(id) => {
                let Some(i) = self.boats.iter().position(|b| b.id == id) else {
                    return false;
                };
                let held = self.boats[i].leash.is_some();
                self.release_stored_boat_leash(i, drop);
                held
            }
            _ => false,
        }
    }
    /// `break_leash` by the acting player's use (untying it, shears).
    fn break_leash_used(&mut self, id: u32, drop: bool) {
        self.drop_leash(id, drop, false, true, None);
    }
    /// `Leashable.dropLeash`; `from` is where the mob stood when it let go,
    /// when that is not where it is now.
    fn drop_leash(&mut self, id: u32, drop: bool, sound: bool, used: bool, from: Option<[f64; 3]>) {
        let killer = self.lead_killers.remove(&id).map(|(killer, _)| killer);
        let Some(i) = self.mobs.iter().position(|m| m.id == id) else {
            return;
        };
        let m = &mut self.mobs[i];
        let holder = m.extra.leash;
        if horizon_client::mobs::leash::remove(m).is_none() {
            return;
        }
        let at = from.unwrap_or([m.position.x, m.position.y, m.position.z]);
        let kind = super::native_hooks::mob_kind(m);
        self.notify_knot_leashee_removed(holder, id);
        self.native_entity_unleash(id, &kind);
        if used
            && let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
        {
            self.native_player_unleash_entity(player, &name, id);
        }
        if sound {
            self.lead_sound("break", at);
        }
        if !drop {
            return;
        }
        // The mods' say when a player is behind it: the user, else the
        // killer of a mob that died leashed.
        let player = if used {
            Some(self.native_acting_id())
        } else {
            killer
        };
        let Some(player) = player else {
            self.drop_lead_item(at);
            return;
        };
        let mut drops = vec![ItemStack::new("minecraft:lead", 1)];
        let context = LootDrops::from(mod_api::__private::built::LootDrops {
            weapon: None,
            damage_source: None,
            table: "",
            dimension: self.dim.id(),
            origin: at,
            block: None,
            entity: Some((id, &kind)),
            player: Some(player),
            tool: None,
            explosion: None,
            used,
        });
        self.native_loot_drops(&context, &mut drops);
        for stack in drops {
            if stack.count > 0 && &*stack.item != "minecraft:air" {
                self.spawn_item_own(stack, at, 10);
            }
        }
    }
    pub(super) fn saved_leash_holder(
        &self,
        pending: Pending,
    ) -> Option<(Holder, Option<[i32; 4]>)> {
        let player_uuid = self.level.player_uuid.unwrap_or([0, 0, 0, 1]);
        let is_guest = |u| {
            self.lan.as_ref().is_some_and(|h| {
                h.hub
                    .guests
                    .iter()
                    .any(|g| horizon_client::lan::playerdata::uuid_ints(g.uuid) == u)
            })
        };
        // The server knows its owner's UUID before the player joins. Keep
        // both their real and legacy leashes pending until the body exists.
        let owner_uuid = self
            .serving
            .as_ref()
            .map(|s| s.owner)
            .or_else(|| self.lan.as_ref().and_then(|h| h.hub.singleplayer_owner))
            .map(horizon_client::lan::playerdata::uuid_ints)
            .filter(|&u| is_guest(u));
        resolve_pending_leash(
            pending,
            player_uuid,
            owner_uuid,
            is_guest,
            |u| self.mob_by_uuid(u),
            |u| self.boat_by_uuid(u),
            |u| self.knot_by_uuid(u),
        )
    }

    /// Holders read from a save become real once the entity is found; a
    /// holder that never shows up drops the lead after 100 ticks.
    pub(super) fn tick_leads(&mut self) {
        // A corpse gone without dropping its lead takes its killer along.
        // Only this level's: the others' mobs aren't in place.
        if !self.lead_killers.is_empty() {
            let (mobs, dim) = (&self.mobs, self.dim);
            self.lead_killers
                .retain(|id, (_, at)| *at != dim || mobs.iter().any(|m| m.id == *id && !m.removed));
        }
        for i in 0..self.mobs.len() {
            let Some(pending) = self.mobs[i].extra.leash_pending else {
                continue;
            };
            let holder = self.saved_leash_holder(pending);
            if let Some((Holder::Knot(_), _)) = holder {
                self.forget_untied_knots();
            }
            let restored = holder.is_some();
            // A holder in another region: its region is asked where it stands (region_entities.rs).
            let far = self.far_leash_waits(self.mobs[i].id);
            let m = &mut self.mobs[i];
            if let Some((h, player)) = holder {
                if h == Holder::Player {
                    m.extra.leash_player = player;
                }
                m.extra.leash = Some(h);
                m.extra.leash_pending = None;
                if let Holder::Knot(fence) = h {
                    self.tie_knot(fence);
                }
            } else if m.age > 100 && !far {
                m.extra.leash_pending = None;
                let at = [m.position.x, m.position.y, m.position.z];
                self.drop_lead_item(at);
            }
            if restored {
                // `restoreLeashFromSave` attaches through `setLeashedTo`, so a
                // passenger mob the save also rode on something gets off it.
                let id = self.mobs[i].id;
                self.dismount_mob(id);
            }
        }
    }
    /// The `leash` tag of a mob about to be saved.
    pub(super) fn write_leash(&mut self, tag: &mut Tag, id: u32) {
        let Some(m) = self.mob_object(id) else {
            return;
        };
        let key = leash::saved_key(m.species());
        let (holder, pending, leash_player) =
            (m.extra.leash, m.extra.leash_pending, m.extra.leash_player);
        let level_player_uuid = self.level.player_uuid;
        write_mob_leash_tag(
            tag,
            key,
            holder,
            pending,
            leash_player,
            level_player_uuid,
            |id| self.mob_uuid(id),
        );
    }
    /// The lead of `m` in the compound an `nbt` condition reads: the lead it has now, not the one it
    /// was loaded with.
    pub(super) fn put_leash(&self, m: &horizon_client::mobs::Mob, tag: &mut Tag) {
        write_mob_leash_tag(
            tag,
            leash::saved_key(m.species()),
            m.extra.leash,
            m.extra.leash_pending,
            m.extra.leash_player,
            self.level.player_uuid,
            |id| self.persist.uuid_of(id).unwrap_or_default(),
        );
    }
    #[cfg(test)]
    pub(super) fn interact_leash(&mut self, index: usize, item: &str) -> bool {
        self.interact_leash_with_item_context(index, item).is_some()
    }
    /// `Entity.interact`: retain the holder-detach success's item context.
    pub(super) fn interact_leash_with_item_context(
        &mut self,
        index: usize,
        item: &str,
    ) -> Option<LeashInteraction> {
        let sneaking = self.keys.held(Action::Sneak);
        let id = self.mobs[index].id;
        let p = self.mobs[index].position;
        let at = [p.x, p.y, p.z];
        // `Vec3.atCenterOf(blockPosition())`.
        let block = at.map(|v| v.floor() + 0.5);
        if !self.mobs[index].alive() {
            return None;
        }
        // Entity.interact: the lead-attach branch excludes a leash already
        // held by any player (getLeashHolder() instanceof Player), not just
        // by the acting one. Mirrors boat_leads.rs's taken_by_player guard.
        let taken_by_player = self.mobs[index].extra.leash == Some(Holder::Player);
        // Sneaking with mobs in hand: tie them to this one.
        if sneaking && leash::can_be_leashed(&self.mobs[index]) && !self.mobs[index].is_baby() {
            let b = self.mobs[index].bounds();
            let (lo, hi) = (b.min_position(), b.max_position());
            let center = glam::DVec3::new(
                (lo.x + hi.x) / 2.0,
                (lo.y + hi.y) / 2.0,
                (lo.z + hi.z) / 2.0,
            );
            if self.tie_player_leads(center, Holder::Mob(id), Some(index)) {
                self.lead_game_event("minecraft:entity_action", block);
                self.mob_lead_sound(index, "tied");
                return Some(LeashInteraction::WithoutItem);
            }
        }
        if self.held_shears(super::item_abilities::ability::SHEARS_HARVEST) {
            let mut dropped = false;
            if self.mobs[index].extra.leash.is_some() {
                self.break_leash_used(id, true);
                dropped = true;
            }
            let others: Vec<u32> = self
                .mobs
                .iter()
                .filter(|m| m.extra.leash == Some(Holder::Mob(id)))
                .map(|m| m.id)
                .collect();
            for o in others {
                self.break_leash_used(o, true);
                dropped = true;
            }
            let boats = self.boats_on(Holder::Mob(id));
            dropped |= !boats.is_empty();
            self.drop_boat_leashes(&boats, true);
            if dropped {
                self.lead_game_event("minecraft:shear", at);
                self.audio
                    .play("minecraft:item.shears.snip", Some(block), 1.0, 1.0);
                self.damage_held_tool();
                return Some(LeashInteraction::WithItem);
            }
        }
        // Mob.checkAndHandleImportantInteractions: only the player the lead
        // is tied to unties it (`getLeashHolder() == player`).
        let acting = self.acting_player_uuid();
        if held_by_acting_player(
            self.mobs[index].extra.leash,
            self.mobs[index].extra.leash_player,
            acting,
        ) {
            let creative = self.creative;
            self.break_leash_used(id, !creative);
            self.lead_game_event("minecraft:entity_interact", at);
            self.mob_lead_sound(index, "untied");
            return Some(LeashInteraction::WithoutItem);
        }
        if item == "minecraft:lead" && !taken_by_player {
            let center = self.player_center();
            if self.can_attach_lead(index, center) {
                if self.mobs[index].extra.leash.is_some() {
                    self.break_leash_used(id, true);
                }
                let holder = self.acting_player_uuid();
                // LeashData.setLeashHolder: a holder still waiting in the save
                // is forgotten, so it can neither take over nor drop a lead.
                let extra = &mut self.mobs[index].extra;
                extra.leash = Some(Holder::Player);
                extra.leash_pending = None;
                extra.leash_player = Some(holder);
                // The slot the lead came from, captured before the dismount:
                // a mount listener run by it may change the selected slot,
                // and the spend is still this hand's lead, not the new slot's.
                let hand = self.held_slot();
                // `Leashable.setLeashedTo`: a passenger mob gets off its vehicle.
                self.dismount_mob(id);
                self.mob_lead_sound(index, "tied");
                // `Player.interactOn` restores the count of a player with
                // infinite materials (creative); others spend the lead.
                if !self.creative
                    && let Some(stack) = self.stack_in_mut(hand).as_mut()
                {
                    stack.count -= 1;
                    if stack.count == 0 {
                        *self.stack_in_mut(hand) = None;
                    }
                }
                return Some(LeashInteraction::WithItem);
            }
        }
        None
    }
    /// `LeadItem.useOn` on the fence the crosshair hits.
    pub(super) fn interact_knot(&mut self) -> bool {
        let Some(hit) = self.pick() else {
            return false;
        };
        if !self.is_fence(hit.pos) {
            return false;
        }
        // `FenceBlock.useWithoutItem` / `LeadItem.useOn` only tie the player's own mobs
        // (`LeadItem.bindPlayerMobs`). A client whose crosshair met the knot sends Interact with
        // the knot's id instead. Taking a mob back here would undo a tie: the client sends the
        // click once for each hand.
        self.use_knot(hit.pos, false)
    }
    /// A click at the fence at `knot_pos`: `knot_hit` for `LeashFenceKnotEntity.interact`,
    /// otherwise `LeadItem.useOn`. Returns whether it was used.
    pub(super) fn use_knot(&mut self, knot_pos: [i32; 3], knot_hit: bool) -> bool {
        let clicked = knot_hit.then(|| self.knot_id(knot_pos));
        self.use_knot_entity(knot_pos, clicked)
    }
    /// `LeashFenceKnotEntity.interact` on the summoned knot with the entity id `named`.
    pub(super) fn interact_summoned_knot(&mut self, named: Option<i32>) -> bool {
        let Some((id, fence)) = self
            .summoned_knots()
            .find(|&(id, _)| named == Some(id as i32))
        else {
            return false;
        };
        self.use_knot_entity(fence, Some(id))
    }
    /// [`Self::use_knot`], on the knot with the entity id `clicked` when it is the knot's click.
    pub(super) fn use_knot_entity(&mut self, knot_pos: [i32; 3], clicked: Option<u32>) -> bool {
        let knot_hit = clicked.is_some();
        // The fence's leads hang on its first knot. Another one summoned there holds none.
        let holds_leads = clicked.is_none_or(|id| {
            let holding = self.knot_ids.get(&knot_pos);
            holding.is_none_or(|&knot| knot == id)
        });
        let knot = leash::knot_state(knot_pos).center;
        let center = glam::DVec3::new(knot.x, knot.y, knot.z);
        let at = [center.x, center.y, center.z];
        let existing: Vec<usize> = (0..self.mobs.len())
            .filter(|&i| holds_leads && self.mobs[i].extra.leash == Some(Holder::Knot(knot_pos)))
            .collect();
        let existing_boats = if holds_leads {
            self.boats_on(Holder::Knot(knot_pos))
        } else {
            Vec::new()
        };
        let used = self.held().cloned();
        let held_item = used.as_ref().map(|s| s.item.to_string());
        // For PlayerInteractTrigger below: the click may take the knot away.
        let target = clicked
            .and_then(|id| self.level_entity(id as i32))
            .map(|knot| self.clicked_view(knot));
        let sneaking = self.keys.held(Action::Sneak);
        // `Entity.shearOffAllLeashConnections`: shears snip every lead on the knot. A knot with
        // none drops nothing, so `dropAllLeashConnections` is false: no event, snip or wear, and
        // the click goes on to the knot's own tie and take-back.
        if knot_hit
            && self.held_shears(super::item_abilities::ability::SHEARS_HARVEST)
            && (!existing.is_empty() || !existing_boats.is_empty())
        {
            for i in existing {
                let id = self.mobs[i].id;
                self.break_leash_used(id, true);
            }
            self.drop_boat_leashes(&existing_boats, true);
            // `this.gameEvent(GameEvent.SHEAR, player)`: at the knot's position, from the player.
            self.lead_game_event("minecraft:shear", [knot.x, knot.y - 0.25, knot.z]);
            self.audio
                .play("minecraft:item.shears.snip", Some(at), 1.0, 1.0);
            self.damage_held_tool();
            if let Some(target) = &target {
                self.trigger_taken_click(used.as_ref(), target);
            }
            return true;
        }
        let in_hand = self.player_leashed(center);
        let boats_in_hand = self.player_led_boats(center);
        // The knot is only made for the lead item, or when mobs already hang on it.
        if held_item.as_deref() != Some("minecraft:lead")
            && existing.is_empty()
            && existing_boats.is_empty()
            && in_hand.is_empty()
            && boats_in_hand.is_empty()
        {
            return false;
        }
        // A knot is made when a lead is tied to a fence that has none.
        if !knot_hit
            && existing.is_empty()
            && existing_boats.is_empty()
            && !self.summoned_knots().any(|(_, at)| at == knot_pos)
            && (!in_hand.is_empty() || !boats_in_hand.is_empty())
            && self.hanging_place_cancelled("minecraft:leash_knot", knot_pos)
        {
            return true;
        }
        self.forget_untied_knots();
        let mut attached = self.tie_player_boats(center, Holder::Knot(knot_pos));
        for j in in_hand {
            if self.can_attach_lead(j, center) {
                let id = self.mobs[j].id;
                self.mobs[j].extra.leash = Some(Holder::Knot(knot_pos));
                // `Leashable.setLeashedTo`: a passenger mob gets off its vehicle.
                self.dismount_mob(id);
                attached = true;
            }
        }
        if attached {
            // `LeashFenceKnotEntity.interact` ties to the clicked knot itself. Leads are kept by
            // fence here, so a fence whose leads hang on another knot keeps that one.
            if let Some(id) = clicked
                && self.summoned_knots().any(|(summoned, _)| summoned == id)
            {
                self.knot_ids.entry(knot_pos).or_insert(id);
            }
            self.tie_knot(knot_pos);
        }
        if !attached && !sneaking && knot_hit {
            let player = self.player_center();
            let holder = self.acting_player_uuid();
            for i in existing {
                if self.can_attach_lead(i, player) {
                    let id = self.mobs[i].id;
                    self.mobs[i].extra.leash = Some(Holder::Player);
                    self.mobs[i].extra.leash_player = Some(holder);
                    // `Leashable.setLeashedTo`: a passenger mob gets off its vehicle.
                    self.dismount_mob(id);
                    attached = true;
                }
            }
            if holds_leads {
                attached |= self.take_knot_boats(knot_pos);
            }
        }
        if attached {
            let event_at = if knot_hit {
                [knot.x, knot.y - 0.25, knot.z]
            } else {
                knot_pos.map(|v| f64::from(v) + 0.5)
            };
            self.lead_game_event("minecraft:block_attach", event_at);
            self.lead_sound("tied", at);
            if let Some(target) = &target {
                self.trigger_taken_click(used.as_ref(), target);
            }
            self.swing_arm();
        }
        attached
    }
    /// Adds the fences of the level's knots that no drawn lead hangs on.
    fn add_loose_knots(&self, knots: &mut Vec<[i32; 3]>) {
        let mut seen: FxHashSet<[i32; 3]> = knots.iter().copied().collect();
        let loose = self.loose_knots().map(|(_, fence)| fence);
        knots.extend(loose.filter(|p| seen.insert(*p)));
    }
    /// The knots that are entities whether or not a lead hangs on them, with their fences:
    /// summoned and loaded ones, and a server's.
    fn loose_knots(&self) -> impl Iterator<Item = (u32, [i32; 3])> + '_ {
        self.summoned_knots()
            .chain(self.remote_knots.iter().map(|(&id, &fence)| (id, fence)))
    }
    /// `LeashFeatureRenderer` for every lead and `LeashKnotRenderer` for the knots.
    pub(super) fn leash_geometry(&self, camera: glam::DVec3, alpha: f64, out: &mut Vec<Vertex>) {
        // The player's rope hold is the same for every rope this frame: ask it once.
        let mut player_hold: Option<Option<glam::DVec3>> = None;
        let mut hold = || {
            *player_hold.get_or_insert_with(|| {
                self.player
                    .as_ref()
                    .map(|p| self.player_rope_hold(p, alpha))
            })
        };
        let (ropes, mut knots) = leash_ends(
            &self.mobs,
            &self.boats,
            alpha,
            |id| self.render_canceled(id),
            &mut hold,
        );
        self.add_loose_knots(&mut knots);
        // LeashFenceKnotEntity.shouldRenderAtSqrDistance: within 32 blocks at any view scale.
        knots.retain(|&p| {
            glam::DVec3::from(leash::knot_state(p).position.components()).distance_squared(camera)
                < 1024.0
        });
        if ropes.is_empty() && knots.is_empty() {
            return;
        }
        let atlas = &self.gui.atlas;
        let white = atlas.font.white();
        let uv = [
            [white.u0, white.v1],
            [white.u1, white.v1],
            [white.u1, white.v0],
            [white.u0, white.v0],
        ];
        // A Polytone pack's `entity/lead.png`: each of the 24 segments, from the leashed end,
        // takes its row of the texture, unshaded (measured on the real mod).
        let lead = atlas.sprites.get("entity/lead").copied();
        for ends in ropes {
            let light = |p: glam::DVec3| {
                self.world
                    .light(p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32)
            };
            // Block and sky light averaged between the two ends.
            let first = ends.first();
            let (a, b) = (light(first.0), light(first.1));
            let packed = pack_light((((a >> 4) + (b >> 4)) / 2) << 4 | (((a & 15) + (b & 15)) / 2));
            ends.for_each(|start, end, slack| {
                let d = end - start;
                let k = 1.0 / (d.x * d.x + d.z * d.z).sqrt().max(1e-6) * 0.05 / 2.0;
                let (dx_off, dz_off) = (d.z * k, d.x * k);
                let point = |step: i32, fudge: f64| {
                    let progress = f64::from(step) / 24.0;
                    // LeashFeatureRenderer.addVertexPair: a quad lead is straight.
                    let y = if !slack {
                        d.y * progress
                    } else if d.y > 0.0 {
                        d.y * progress * progress
                    } else {
                        d.y - d.y * (1.0 - progress) * (1.0 - progress)
                    };
                    let base = start + glam::DVec3::new(d.x * progress, y, d.z * progress);
                    (
                        base + glam::DVec3::new(-dx_off, fudge, dz_off),
                        base + glam::DVec3::new(dx_off, 0.05 - fudge, -dz_off),
                    )
                };
                for (fudge, backwards) in [(0.05, false), (0.0, true)] {
                    for step in 0..24 {
                        let shade = |s: i32| {
                            let dark = s % 2 == i32::from(backwards);
                            let f = if dark { 0.7 } else { 1.0 };
                            abgr(0.5 * f, 0.4 * f, 0.3 * f)
                        };
                        let (a0, b0) = point(step, fudge);
                        let (a1, b1) = point(step + 1, fudge);
                        let (color, rows) = match lead {
                            Some(r) => {
                                let v = |s: i32| r.v0 + (r.v1 - r.v0) * s as f32 / 24.0;
                                let (top, bottom) = (v(step), v(step + 1));
                                let near =
                                    [[r.u0, top], [r.u1, top], [r.u1, bottom], [r.u0, bottom]];
                                let far =
                                    [[r.u0, bottom], [r.u1, bottom], [r.u1, top], [r.u0, top]];
                                (0xFFFF_FFFF, [near, far])
                            }
                            None => (shade(step), [uv; 2]),
                        };
                        // Both faces: the leash is not culled.
                        for (quad, uv) in [[a0, b0, b1, a1], [a1, b1, b0, a0]].into_iter().zip(rows)
                        {
                            for (v, uv) in quad.iter().zip(uv) {
                                out.push(Vertex {
                                    normal: [0; 4],
                                    pos: (*v - camera).as_vec3().to_array(),
                                    uv,
                                    layer: 0,
                                    color,
                                    light: packed,

                                    glint_uv: [0.0, 0.0],
                                });
                            }
                        }
                    }
                }
            });
        }
        // The knots: a 6 by 8 by 6 pixel block on the fence post.
        if knots.is_empty() {
            return;
        }
        let Some(model) = self.entity_models.leash_knot.as_ref() else {
            return;
        };
        let Some(r) = atlas.sprites.get("entity/lead_knot/lead_knot").copied() else {
            return;
        };
        // The knots are entities' models; the ropes above are flat-coloured strips, Horizon's.
        let poses = horizon_client::mobs::anim::Poses::new(model);
        for p in knots {
            let state = leash::knot_state(p);
            let at =
                glam::DVec3::new(state.position.x, state.position.y, state.position.z) - camera;
            let base = glam::Mat4::from_translation(at.as_vec3())
                * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0));
            let light = pack_light(self.world.light(p[0], p[1], p[2]));
            if !self.mod_entity_pre(camera, out, || {
                let at = super::entity_culling::at(state.position);
                super::native_thing_draw::Thing::new(
                    self.knot_id(p),
                    "minecraft:leash_knot",
                    alpha as f32,
                    at,
                    at,
                )
                .lit(light)
            }) {
                continue;
            }
            let start = out.len();
            horizon_client::mobs::render::draw(
                model,
                base,
                &poses,
                [r.u0, r.v0, r.u1, r.v1],
                0xFFFF_FFFF,
                light,
                0,
                out,
            );
            self.lit_entity(start..out.len());
            self.mod_entity_post(camera, out);
        }
    }
    /// The entity id of the knot on `fence`, or 0.
    fn knot_id(&self, fence: [i32; 3]) -> u32 {
        let own = self.knot_ids.get(&fence).copied();
        own.or_else(|| {
            self.loose_knots()
                .find(|&(_, at)| at == fence)
                .map(|(id, _)| id)
        })
        .unwrap_or(0)
    }
    /// `Player.getRopeHoldPosition` (and `LocalPlayer`'s in first person).
    fn player_rope_hold(
        &self,
        p: &horizon_client::motion::PlayerMotion,
        alpha: f64,
    ) -> glam::DVec3 {
        // Player.getRopeHoldPosition: `0.22 * (RIGHT ? -1 : 1)`.
        let hand_dir = if self.settings.main_hand_left {
            1.0
        } else {
            -1.0
        };
        if self.camera_type.is_first_person() {
            let (yaw, pitch) =
                rope_hold_angles((self.yaw, self.pitch), self.rope_rot_old, alpha as f32);
            let v = glam::DVec3::new(0.39 * hand_dir, -0.6, 0.3);
            // Vec3.xRot(-pitch) then yRot(-yaw).
            let (s, c) = ((-pitch).sin(), (-pitch).cos());
            let v = glam::DVec3::new(v.x, v.y * c + v.z * s, v.z * c - v.y * s);
            // Entity.getEyePosition(partialTick).
            let feet = self.previous_position.lerp(p.position, alpha);
            let eye = glam::DVec3::new(feet.x, feet.y + f64::from(p.dimensions.eye_height), feet.z);
            return rot_y(v, -yaw) + eye;
        }
        // Player.getRopeHoldPosition: the view's pitch eased toward `xRotO`,
        // the body's yaw between `yBodyRotO` and `yBodyRot`, from
        // `getPosition(partialTick)`.
        let (_, x_rot) = rope_hold_angles((self.yaw, self.pitch), self.rope_rot_old, alpha as f32);
        let t = alpha as f32;
        let y_rot = self.player_model.as_ref().map_or(
            f64::from(self.yaw * (std::f32::consts::PI / 180.0)),
            |m| {
                f64::from(
                    (m.previous_body_yaw + t * (m.body_yaw - m.previous_body_yaw))
                        * (std::f32::consts::PI / 180.0),
                )
            },
        );
        let feet = self.previous_position.lerp(p.position, alpha);
        let pos = glam::DVec3::new(feet.x, feet.y, feet.z);
        let x_rotated = |v: glam::DVec3| {
            // Vec3.xRot(-xRot).
            let (s, c) = ((-x_rot).sin(), (-x_rot).cos());
            glam::DVec3::new(v.x, v.y * c + v.z * s, v.z * c - v.y * s)
        };
        if p.fall_flying || p.auto_spin_attack_ticks > 0 {
            // getViewVector(partialTick) against getDeltaMovement, flat.
            let look = horizon_world::view_direction::view_vector(
                self.rope_rot_old.1 + t * (self.pitch - self.rope_rot_old.1),
                self.rope_rot_old.0 + t * (self.yaw - self.rope_rot_old.0),
            );
            let v = horizon_client_gameplay::leads::flight_offset(hand_dir, p.velocity, look);
            return pos + rot_y(x_rotated(v), -y_rot);
        }
        // LivingEntity.isVisuallySwimming.
        if p.pose == Pose::Swimming || (!p.fall_flying && p.pose == Pose::FallFlying) {
            let v = glam::DVec3::new(0.22 * hand_dir, 0.2, -0.15);
            return pos + rot_y(x_rotated(v), -y_rot);
        }
        let crouching = self.keys.held(Action::Sneak);
        let v = glam::DVec3::new(
            0.22 * hand_dir,
            f64::from(p.dimensions.height) - 1.0,
            if crouching { -0.2 } else { 0.07 },
        );
        pos + rot_y(v, -y_rot)
    }
}

#[cfg(test)]
#[path = "leads/rope_hold_tests.rs"]
mod rope_hold_tests;

#[cfg(test)]
#[path = "leads/attach_tests.rs"]
mod attach_tests;

#[cfg(test)]
#[path = "tests/leash_knot_uuid_tests.rs"]
mod leash_knot_uuid_tests;

#[cfg(test)]
#[path = "leads/loose_knot_tests.rs"]
mod loose_knot_tests;

#[cfg(test)]
#[path = "leads/holder_index_tests.rs"]
mod holder_index_tests;
