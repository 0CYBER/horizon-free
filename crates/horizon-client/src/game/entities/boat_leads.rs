//! Leads on boats and rafts (`AbstractBoat implements Leashable`): putting a
//! lead on one, taking it off, `Leashable.tickLeash` (the pull of the rope,
//! the lead snapping past twelve blocks), saving who holds it, and dropping
//! the lead when the boat breaks. The rope is drawn by `leads.rs`
//! (`LeashFeatureRenderer`, four ropes from a boat to a happy ghast).
//! A boat is also a holder (`Holder::Boat`): `Entity.interact`'s sneak click
//! ties the player's mobs and boats to it.
//!
//! The elastic pull of a ridden boat: `Leashable.tickLeash` runs on the
//! server only, and the server's boat that its rider's client drives takes
//! that client's position back (`handleMoveVehicle`), so vanilla never moves
//! it by the rope either. Here the pull lands on the server's copy and the
//! rider's client overwrites it the same way (`tick_boats`).
use super::{Game, boats::Boat, leads::LeashInteraction};
use horizon_client::actions::Action;
use horizon_client::mobs::leash::{self, Holder, HolderState, Pending};
use horizon_core::geometry::Vec3;
use horizon_core::nbt::Tag;
use horizon_core::position::BlockPos;

/// `AbstractBoat`'s `getBbWidth` and `getBbHeight`.
const WIDTH: f32 = 1.375;
const HEIGHT: f32 = 0.5625;

/// Where the other end of a boat's lead is.
enum Held {
    /// The holder is gone: the lead comes off (`canInteractWithLevel`).
    Gone,
    /// In another level or not loaded: nothing happens (`level() ==`).
    Elsewhere,
    /// Its state, and whether it holds a quad lead.
    At(HolderState, bool),
}

fn center(b: &Boat) -> Vec3 {
    b.bounds().center()
}
/// A boat as a lead's holder (`HolderState`), with its id.
pub(super) fn boat_state(b: &Boat) -> (u32, HolderState) {
    (
        b.id,
        HolderState {
            position: b.position,
            center: center(b),
            width: f64::from(WIDTH),
            height: f64::from(HEIGHT),
            yaw: b.yaw,
            velocity: b.velocity,
        },
    )
}
fn distance(a: Vec3, b: Vec3) -> f64 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2)).sqrt()
}

impl Game<'_> {
    /// The player whose lead this is: the lead's `leash_player`, else the
    /// local player.
    pub(super) fn boat_leash_player(&self, b: &Boat) -> Option<[i32; 4]> {
        b.leash_player.or(self.level.player_uuid)
    }
    fn boat_holder(&self, holder: Holder, player: Option<[i32; 4]>) -> Held {
        match holder {
            Holder::Player => {
                let want = player.or(self.level.player_uuid);
                // A server's guest (single player's window included) first.
                let guest = self.lan.as_ref().and_then(|host| {
                    let g = host.hub.guests.iter().find(|g| {
                        Some(horizon_client::lan::playerdata::uuid_ints(g.uuid)) == want
                    })?;
                    Some((host, g))
                });
                if let Some((host, g)) = guest {
                    if !host.hub.here(g) || !g.loaded {
                        return Held::Elsewhere;
                    }
                    if g.dead || g.spectator() {
                        return Held::Gone;
                    }
                    let bounds = g.bounds();
                    let (lo, hi) = (bounds.min_position(), bounds.max_position());
                    let moved = g.known_movement;
                    return Held::At(
                        HolderState {
                            position: Vec3::new(g.position[0], g.position[1], g.position[2]),
                            center: Vec3::new(
                                (lo.x + hi.x) / 2.0,
                                (lo.y + hi.y) / 2.0,
                                (lo.z + hi.z) / 2.0,
                            ),
                            width: hi.x - lo.x,
                            height: hi.y - lo.y,
                            yaw: g.yaw,
                            velocity: Vec3::new(moved[0], moved[1], moved[2]),
                        },
                        false,
                    );
                }
                if want != self.level.player_uuid {
                    // A player who left: Entity.remove drops what they led.
                    return Held::Gone;
                }
                let Some(v) = self.player_view() else {
                    return Held::Elsewhere;
                };
                if !v.alive || v.spectator {
                    return Held::Gone;
                }
                let lo = v.bounds.min_position();
                let size = v.bounds.max_position().subtract(lo);
                Held::At(
                    HolderState {
                        position: v.position,
                        center: Vec3::new(v.position.x, lo.y + size.y / 2.0, v.position.z),
                        width: size.x,
                        height: size.y,
                        yaw: v.yaw,
                        velocity: v.velocity,
                    },
                    false,
                )
            }
            Holder::Mob(id) => {
                let Some(m) = self.mobs.iter().find(|m| m.id == id && m.alive()) else {
                    return Held::Gone;
                };
                let (lo, hi) = (m.bounds().min_position(), m.bounds().max_position());
                // `Leashable.getHolderMovement`: a NoAI holder contributes no
                // movement, and a player-controlled mount its driver's.
                let velocity = if m.no_ai {
                    Vec3::ZERO
                } else if horizon_client::mobs::equine::controlled(m) {
                    self.controller_movement(id).unwrap_or(m.velocity)
                } else {
                    m.velocity
                };
                Held::At(
                    HolderState {
                        position: m.position,
                        center: Vec3::new(
                            (lo.x + hi.x) / 2.0,
                            (lo.y + hi.y) / 2.0,
                            (lo.z + hi.z) / 2.0,
                        ),
                        width: hi.x - lo.x,
                        height: hi.y - lo.y,
                        yaw: m.yaw,
                        velocity,
                    },
                    leash::quad_holder_offsets(m).is_some(),
                )
            }
            Holder::Boat(id) => match self.boats.iter().find(|o| o.id == id) {
                // supportQuadLeashAsHolder is the ghasts' alone. A boat a
                // player drives contributes that player's movement
                // (`Entity.getKnownMovement` through the controlling
                // passenger), as a ridden mount holder does.
                Some(o) => {
                    let mut state = boat_state(o).1;
                    if let Some(moved) = self.controller_movement(id) {
                        state.velocity = moved;
                    }
                    Held::At(state, false)
                }
                None => Held::Gone,
            },
            Holder::Knot(pos) => {
                let name = self
                    .res
                    .facts()
                    .get(self.world.block(pos[0], pos[1], pos[2]));
                let fence = self
                    .res
                    .items()
                    .block_tags
                    .get("minecraft:fences")
                    .is_some_and(|s| s.contains(&*name.name));
                if fence {
                    Held::At(leash::knot_state(pos), false)
                } else {
                    Held::Gone
                }
            }
        }
    }

    /// `Entity.getKnownMovement` of a vehicle a player drives: the driving
    /// player's movement — the window player's when it rides, else the first
    /// guest aboard's (`vehicle_driver`'s order). `None` when no player
    /// drives it, so the vehicle's own delta movement stands.
    pub(super) fn controller_movement(&self, vehicle: u32) -> Option<Vec3> {
        if let Some(p) = self
            .player_view()
            .filter(|p| p.riding_vehicle == Some(vehicle))
        {
            return Some(p.velocity);
        }
        let host = self.lan.as_ref()?;
        let g = host
            .hub
            .guests
            .iter()
            .filter(|g| g.vehicle == Some(vehicle))
            .min_by_key(|g| g.vehicle_order)?;
        Some(Vec3::new(
            g.known_movement[0],
            g.known_movement[1],
            g.known_movement[2],
        ))
    }

    /// `Leashable.dropLeash` / `removeLeash` on a boat: the lead falls as an
    /// item (`drop`). The change reaches clients through the entity tracker.
    fn take_boat_leash(b: &mut Boat, drop: bool) -> Option<[f64; 3]> {
        b.leash.take()?;
        b.leash_player = None;
        drop.then_some([b.position.x, b.position.y, b.position.z])
    }

    fn release_boat_leash(&mut self, b: &mut Boat, drop: bool) {
        let holder = b.leash;
        let at = Self::take_boat_leash(b, drop);
        self.notify_knot_leashee_removed(holder, b.id);
        if let Some(at) = at {
            self.drop_lead_item(at);
        }
    }

    pub(super) fn release_stored_boat_leash(&mut self, i: usize, drop: bool) {
        let (holder, id) = (self.boats[i].leash, self.boats[i].id);
        let at = self.boats.update(i, |b| Self::take_boat_leash(b, drop));
        self.notify_knot_leashee_removed(holder, id);
        if let Some(at) = at {
            self.drop_lead_item(at);
        }
    }

    /// `AbstractBoat.remove`: a boat that is destroyed drops its lead.
    pub(super) fn boat_removed(&mut self, b: &Boat) {
        self.notify_knot_leashee_removed(b.leash, b.id);
        let mut b = b.clone();
        let pending = b.leash_pending.take().is_some();
        if b.leash.is_some() || pending {
            let at = [b.position.x, b.position.y, b.position.z];
            b.leash = None;
            self.drop_lead_item(at);
        }
    }

    /// `Leashable.tickLeash` for a boat, at the end of `Entity.baseTick`.
    pub(super) fn tick_boat_leash(&mut self, b: &mut Boat) {
        b.age += 1;
        if let Some(pending) = b.leash_pending {
            self.restore_boat_leash(b, pending);
        }
        let Some(holder) = b.leash else {
            return;
        };
        let (state, quad) = match self.boat_holder(holder, b.leash_player) {
            Held::Elsewhere => return,
            // !leashHolder.canInteractWithLevel(): dropLeash with entity_drops
            // on, else removeLeash.
            Held::Gone => {
                let drops = self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS);
                self.release_boat_leash(b, drops);
                return;
            }
            Held::At(state, quad) => (state, quad),
        };
        // Leashable.whenLeashedTo: `leashHolder.notifyLeashHolder(this)`; a
        // boat supports a quad lead.
        if let Holder::Mob(id) = holder
            && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
        {
            horizon_client::mobs::happy_ghast::notify_leash_holder(m);
        }
        let away = distance(state.center, center(b));
        if away > b.leash_distances.snap {
            let p = state.position;
            self.lead_sound("break", [p.x, p.y, p.z]);
            self.release_boat_leash(b, true);
            return;
        }
        // `Entity.getKnownMovement` of the boat: its driving player's
        // movement when a player rows it, else its own delta movement.
        let own_known = self.controller_movement(b.id).unwrap_or(b.velocity);
        let elastic = b.leash_distances.elastic;
        if away > elastic - state.width - f64::from(WIDTH)
            && let Some((force, torque)) = leash::elastic_pull(
                b.position,
                b.yaw,
                (f64::from(WIDTH), f64::from(HEIGHT)),
                &state,
                own_known,
                quad,
                elastic,
            )
        {
            b.leash_spin += 10.0 * torque;
            let relative = Vec3::new(
                state.velocity.x - own_known.x,
                state.velocity.y - own_known.y,
                state.velocity.z - own_known.z,
            );
            b.velocity = Vec3::new(
                b.velocity.x + force[0] * 0.8 + relative.x * 0.11,
                b.velocity.y + force[1] * 0.2 + relative.y * 0.11,
                b.velocity.z + force[2] * 0.8 + relative.z * 0.11,
            );
        }
        b.yaw = (f64::from(b.yaw) - b.leash_spin) as f32;
        b.leash_spin *= f64::from(self.boat_angular_friction(b));
    }

    /// `Leashable.angularFriction`.
    fn boat_angular_friction(&self, b: &Boat) -> f32 {
        if b.on_ground {
            let (x, z) = (b.position.x.floor() as i32, b.position.z.floor() as i32);
            let y = (b.position.y - 0.500_001).floor() as i32;
            let state = self.world.block(x, y, z);
            let own = self.res.facts().get(state).friction;
            self.boat_friction(b, BlockPos::new(x, y, z), state, own) * 0.91
        } else if b.in_liquid() || self.in_lava(b.bounds()) {
            // The liquid arm is `Entity.isInLiquid` (in water or in lava);
            // the boat's water `Status` knows no lava, so lava is read from
            // the world here. `Boat::in_liquid` keeps the water sense the
            // sculk swim event reads.
            0.8
        } else {
            0.91
        }
    }

    /// `Leashable.restoreLeashFromSave`: a holder read from a save becomes
    /// real once its entity is found; one that never shows up in 100 ticks
    /// drops the lead.
    fn restore_boat_leash(&mut self, b: &mut Boat, pending: Pending) {
        let found = self.saved_leash_holder(pending).or_else(|| match pending {
            // A standalone local player has no integrated server owner.
            Pending::Uuid(u) if self.level.player_uuid == Some(u) && self.player.is_some() => {
                Some((Holder::Player, Some(u)))
            }
            _ => None,
        });
        if let Some((holder, player)) = found {
            // The boat is out of the list while it ticks: its own knot is
            // made here, not found by `lead_fences`.
            if let Holder::Knot(fence) = holder {
                self.forget_untied_knots();
                self.tie_knot(fence);
            }
            b.leash = Some(holder);
            b.leash_player = player;
            b.leash_pending = None;
        } else if b.age > 100 && !self.far_leash_waits(b.id) {
            b.leash_pending = None;
            self.drop_lead_item([b.position.x, b.position.y, b.position.z]);
        }
    }

    /// `AbstractBoat.addAdditionalSaveData` for player saves and transfers.
    /// Passenger links can retain a boat that has no resident index.
    pub(super) fn boat_object_nbt(&mut self, id: u32) -> Option<Tag> {
        let uuid = self.uuid_for(id);
        let b = self.boat_object(id)?;
        let mut tag = b.to_nbt(uuid, self.persist.raw.get(&id));
        self.write_boat_leash_data(
            &mut tag,
            b.leash,
            b.leash_pending,
            self.boat_leash_player(b),
        );
        Some(tag)
    }

    /// The `leash` tag of a resident boat about to be saved.
    pub(super) fn write_boat_leash(&mut self, tag: &mut Tag, index: usize) {
        let b = &self.boats[index];
        self.write_boat_leash_data(tag, b.leash, b.leash_pending, self.boat_leash_player(b));
    }

    /// `Leashable.writeLeashData` stores the current holder or its pending reference.
    fn write_boat_leash_data(
        &mut self,
        tag: &mut Tag,
        holder: Option<Holder>,
        pending: Option<Pending>,
        player: Option<[i32; 4]>,
    ) {
        let Tag::Compound(map) = tag else { return };
        map.remove(&"leash".into());
        let value = match (holder, pending) {
            (Some(Holder::Mob(id)), _) => {
                let uuid = self.mob_uuid(id);
                leash::to_nbt(Holder::Mob(id), Some(uuid))
            }
            (Some(Holder::Boat(id)), _) => {
                let uuid = self.uuid_for(id);
                leash::to_nbt(Holder::Boat(id), Some(uuid))
            }
            (Some(h), _) => leash::to_nbt(h, player),
            (None, Some(Pending::Knot(p))) => leash::to_nbt(Holder::Knot(p), None),
            (None, Some(Pending::Uuid(u))) => leash::to_nbt(Holder::Player, Some(u)),
            _ => None,
        };
        if let Some(v) = value {
            map.insert("leash".into(), v);
        }
    }

    /// Whether the player acting holds this boat's lead.
    fn boat_led_by_player(&mut self, i: usize) -> bool {
        let me = self.acting_player_uuid();
        let b = &self.boats[i];
        b.leash == Some(Holder::Player) && self.boat_leash_player(b) == Some(me)
    }

    /// The boat with this UUID (`ServerLevel.getEntity`).
    pub(super) fn boat_by_uuid(&self, uuid: [i32; 4]) -> Option<u32> {
        self.persist
            .uuids
            .iter()
            .find(|(id, u)| {
                **u == uuid
                    && self.boats.iter().any(|b| b.id == **id)
                    && self.resident_source_target_visible(
                        self.dim.key(),
                        super::commands::Target::Boat(**id),
                    )
            })
            .map(|(id, _)| *id)
    }

    /// The fence post of the leash knot with this UUID (`ServerLevel.getEntity`):
    /// a summoned or loaded `minecraft:leash_knot`, which sits on its block.
    pub(super) fn knot_by_uuid(&self, uuid: [i32; 4]) -> Option<[i32; 3]> {
        self.others
            .iter()
            .find(|o| o.kind == "minecraft:leash_knot" && self.persist.uuid_of(o.id) == Some(uuid))
            .map(|o| {
                let block = horizon_core::position::BlockPos::containing(o.position);
                [block.x, block.y, block.z]
            })
    }

    /// The boats on the acting player's lead within 32 blocks of a point
    /// (`Leashable.leashableInArea`).
    pub(super) fn player_led_boats(&mut self, around: glam::DVec3) -> Vec<usize> {
        (0..self.boats.len())
            .filter(|&i| {
                let c = center(&self.boats[i]);
                self.boat_led_by_player(i)
                    && (c.x - around.x).abs() <= 16.0 + f64::from(WIDTH) / 2.0
                    && (c.y - around.y).abs() <= 16.0
                    && (c.z - around.z).abs() <= 16.0 + f64::from(WIDTH) / 2.0
            })
            .collect()
    }

    /// The boats whose lead hangs on `holder`.
    pub(super) fn boats_on(&self, holder: Holder) -> Vec<usize> {
        (0..self.boats.len())
            .filter(|&i| self.boats[i].leash == Some(holder))
            .collect()
    }

    /// `Leashable.canHaveALeashAttachedTo` for the boat at `i` and an entity
    /// whose box centre is `at`.
    fn boat_can_attach(&self, i: usize, at: glam::DVec3) -> bool {
        let c = center(&self.boats[i]);
        distance(Vec3::new(at.x, at.y, at.z), c) <= self.boats[i].leash_distances.snap
    }

    /// The acting player's boats on a lead go to `to` (`Entity.interact` of a
    /// sneak click on a mob, `LeadItem.bindPlayerMobs`, the knot's
    /// `interact`), the ones in reach of `at`. Whether any did.
    pub(super) fn tie_player_boats(&mut self, at: glam::DVec3, to: Holder) -> bool {
        let mut any = false;
        for i in self.player_led_boats(at) {
            // Leashable.setLeashedTo: `this != holder`.
            if to == Holder::Boat(self.boats[i].id) {
                continue;
            }
            if self.boat_can_attach(i, at) {
                self.boats.update(i, |b| b.leash = Some(to));
                self.boats.update(i, |b| b.leash_player = None);
                any = true;
            }
        }
        any
    }

    /// `LeashFenceKnotEntity.interact`: the boats on the knot go back on the
    /// acting player's lead. Whether any did.
    pub(super) fn take_knot_boats(&mut self, knot: [i32; 3]) -> bool {
        let me = self.acting_player_uuid();
        let player = self.player_center();
        let mut any = false;
        for i in self.boats_on(Holder::Knot(knot)) {
            if self.boat_can_attach(i, player) {
                self.boats.update(i, |b| b.leash = Some(Holder::Player));
                self.boats.update(i, |b| b.leash_player = Some(me));
                any = true;
            }
        }
        self.notify_knot_leashee_removed(Some(Holder::Knot(knot)), 0);
        any
    }

    /// `Leashable.dropLeash` for each boat in `list`.
    pub(super) fn drop_boat_leashes(&mut self, list: &[usize]) {
        let ids: Vec<_> = list.iter().map(|&i| self.boats[i].id).collect();
        for id in ids {
            if let Some(i) = self.boats.iter().position(|boat| boat.id == id) {
                self.release_stored_boat_leash(i, true);
            }
        }
    }

    /// `Entity.interact`'s lead part for the boat at `i`: the item context when
    /// it took the click.
    pub(super) fn interact_boat_leash(&mut self, i: usize) -> Option<LeashInteraction> {
        let item = self.held().map(|s| s.item.to_string());
        let c = center(&self.boats[i]);
        let at = [c.x, c.y, c.z];
        let id = self.boats[i].id;
        // The sneak branch: the player's mobs and boats on leads are re-tied
        // to this boat.
        let sneaking = self.keys.held(Action::Sneak);
        if sneaking
            && self.tie_player_leads(glam::DVec3::new(c.x, c.y, c.z), Holder::Boat(id), None)
        {
            self.lead_game_event("minecraft:entity_action", at);
            self.lead_sound("tied", at);
            return Some(LeashInteraction::WithoutItem);
        }
        // Entity.shearOffAllLeashConnections: its own lead and every one
        // hanging on it.
        if self.held_shears(super::item_abilities::ability::SHEARS_HARVEST) {
            let held_mobs: Vec<u32> = self
                .mobs
                .iter()
                .filter(|m| m.extra.leash == Some(Holder::Boat(id)))
                .map(|m| m.id)
                .collect();
            let mut held_boats = self.boats_on(Holder::Boat(id));
            if self.boats[i].leash.is_some() {
                held_boats.push(i);
            }
            if !held_mobs.is_empty() || !held_boats.is_empty() {
                for m in held_mobs {
                    self.break_leash(m, true, false);
                }
                self.drop_boat_leashes(&held_boats);
                self.lead_game_event("minecraft:shear", at);
                self.audio
                    .play("minecraft:item.shears.snip", Some(at), 1.0, 1.0);
                self.damage_held_tool();
                return Some(LeashInteraction::WithItem);
            }
        }
        if self.boat_led_by_player(i) {
            // hasInfiniteMaterials: removeLeash, else dropLeash.
            let drop = !self.creative;
            self.release_stored_boat_leash(i, drop);
            self.lead_game_event("minecraft:entity_interact", at);
            self.lead_sound("untied", at);
            return Some(LeashInteraction::WithoutItem);
        }
        let taken_by_player = self.boats[i].leash == Some(Holder::Player);
        if item.as_deref() == Some("minecraft:lead") && !taken_by_player {
            let player = self.player_center();
            if self.boat_can_attach(i, player) {
                self.release_stored_boat_leash(i, true);
                let Some(i) = self.boats.iter().position(|boat| boat.id == id) else {
                    return Some(LeashInteraction::WithItem);
                };
                let player_uuid = self.acting_player_uuid();
                self.boats.update(i, |b| {
                    // LeashData.setLeashHolder forgets a holder still waiting in the save.
                    b.leash = Some(Holder::Player);
                    b.leash_pending = None;
                    b.leash_player = Some(player_uuid);
                });
                self.lead_sound("tied", at);
                // `Player.interactOn` restores the count of a player with
                // infinite materials (creative); others spend the lead.
                if !self.creative
                    && let Some(stack) = self.held_mut().as_mut()
                {
                    stack.count -= 1;
                    if stack.count == 0 {
                        *self.held_mut() = None;
                    }
                }
                return Some(LeashInteraction::WithItem);
            }
        }
        None
    }

    /// The leads on boats that hang on a player or a mob, for the entity
    /// tracker: the holder's entity id (`ClientboundSetEntityLinkPacket`).
    pub(super) fn boat_leash_link(&self, b: &Boat, guests: &[(u128, i32)]) -> Option<i32> {
        match b.leash? {
            Holder::Player => {
                let uuid = self.boat_leash_player(b);
                guests
                    .iter()
                    .find(|(u, _)| Some(horizon_client::lan::playerdata::uuid_ints(*u)) == uuid)
                    .map(|&(_, id)| id)
            }
            Holder::Mob(id) | Holder::Boat(id) => Some(id as i32),
            Holder::Knot(p) => self.knot_ids.get(&p).map(|&id| id as i32),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn legacy_boat_lead_recovers_only_the_integrated_owner() {
        use horizon_client::lan::playerdata::uuid_ints;
        use horizon_protocol::crypto::offline_uuid;
        super::super::native_guest_turn_tests::with_guests(|game| {
            let legacy = uuid_ints(offline_uuid("Player"));
            game.level.player_uuid = Some(legacy);
            game.lan.as_mut().unwrap().hub.singleplayer_owner = Some(12);
            let mut owner = game.lan.as_mut().unwrap().hub.guests.remove(0);
            let mut boat = Boat::new(1, "oak".into(), Vec3::new(3.0, 64.0, 4.5), 0.0);
            let absent = Pending::Uuid(uuid_ints(offline_uuid("Absent")));
            boat.leash_pending = Some(absent);
            game.tick_boat_leash(&mut boat);
            assert_eq!(boat.leash_pending, Some(absent));
            // The configured profile can differ from an imported world's player.
            let mut canonical = Boat::new(2, "oak".into(), Vec3::new(3.0, 64.0, 5.5), 0.0);
            let actual = Pending::Uuid(uuid_ints(12));
            canonical.leash_pending = Some(actual);
            game.tick_boat_leash(&mut canonical);
            assert_eq!(canonical.leash_pending, Some(actual));
            boat.leash_pending = Some(Pending::Uuid(legacy));
            game.tick_boat_leash(&mut boat);
            assert_eq!(boat.leash_pending, Some(Pending::Uuid(legacy)));
            assert!(game.dropped.is_empty());
            owner.loaded = true;
            owner.load_timeout = 0;
            game.lan.as_mut().unwrap().hub.guests.push(owner);
            for restored in [&mut boat, &mut canonical] {
                game.tick_boat_leash(restored);
                assert_eq!(restored.leash, Some(Holder::Player));
                assert_eq!(restored.leash_player, Some(uuid_ints(12)));
                assert_eq!(restored.leash_pending, None);
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn command_view_uses_live_and_pending_boat_leashes_not_raw_tags() {
        use crate::game::commands::Target;
        super::super::native_entity_refs::tests::with_game(|game| {
            let (id, uuid, actual_holder, unknown) =
                (1, [326, 1, 0, 1], [326, 2, 0, 1], [111, 222, 333, 444]);
            game.boats
                .push(Boat::new(id, "oak".into(), Vec3::new(6.5, 100.0, 4.5), 0.0));
            game.persist.uuids.insert(id, uuid);
            game.level.player_uuid = Some([326, 3, 0, 1]);
            let read = |game: &mut Game<'_>| game.command_target_nbt(Target::Boat(id)).unwrap();
            assert!(!game.persist.raw.contains_key(&id));
            assert_eq!(read(game).get("UUID"), Some(&Tag::IntArray(uuid.to_vec())));
            assert!(read(game).get("leash").is_none());
            game.boats
                .update(0, |boat| boat.leash = Some(Holder::Player));
            game.boats
                .update(0, |boat| boat.leash_player = Some(actual_holder));
            let expected = Tag::compound([("UUID", Tag::IntArray(actual_holder.to_vec()))]);
            assert_eq!(read(game).get("leash"), Some(&expected));
            assert_eq!(read(game).get("leash"), Some(&expected));
            let delayed = Tag::compound([("UUID", Tag::IntArray(unknown.to_vec()))]);
            game.persist
                .raw
                .insert(id, Tag::compound([("leash", delayed.clone())]));
            assert_eq!(read(game).get("leash"), Some(&expected));
            game.boats.update(0, |boat| boat.leash = None);
            game.boats.update(0, |boat| boat.leash_player = None);
            game.boats
                .update(0, |boat| boat.leash_pending = Some(Pending::Uuid(unknown)));
            assert_eq!(read(game).get("leash"), Some(&delayed));
            game.boats.update(0, |boat| boat.leash_pending = None);
            assert!(read(game).get("leash").is_none());
        });
    }

    /// `Leashable.angularFriction`: a boat not on the ground spins down at
    /// 0.91 in the air but at the liquid rate 0.8 when its box reaches lava,
    /// though lava is no water `Status` for the boat.
    #[test]
    #[ignore = "daily"]
    fn a_boat_touching_lava_decays_leash_spin_like_liquid() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        let b = Boat::new(1, "oak".into(), Vec3::new(6.5, 100.0, 4.5), 0.0);
        assert_eq!(game.boat_angular_friction(&b), 0.91);
        assert!(game.run_command("setblock 6 100 4 lava"));
        assert!(!b.in_liquid(), "lava is not the boat's water status");
        assert_eq!(game.boat_angular_friction(&b), 0.8);
    }

    #[test]
    fn a_boat_is_centred_half_its_height_up() {
        let b = Boat::new(1, "oak".into(), Vec3::new(1.0, 64.0, 2.0), 0.0);
        let c = center(&b);
        assert_eq!((c.x, c.z), (1.0, 2.0));
        assert!((c.y - 64.28125).abs() < 1e-9);
    }
    #[test]
    fn a_boat_holds_a_lead_from_its_centre() {
        let mut b = Boat::new(7, "oak".into(), Vec3::new(1.0, 64.0, 2.0), 90.0);
        b.velocity = Vec3::new(0.1, 0.0, 0.0);
        let (id, s) = boat_state(&b);
        assert_eq!(id, 7);
        assert!((s.center.y - 64.28125).abs() < 1e-9);
        assert!((s.width - 1.375).abs() < 1e-9 && (s.height - 0.5625).abs() < 1e-9);
        assert_eq!((s.yaw, s.velocity.x), (90.0, 0.1));
    }
    #[test]
    fn a_boat_holder_is_an_entity_not_a_player() {
        assert_eq!(Holder::Boat(7).who(), None);
    }
    #[test]
    fn distances_are_euclidean() {
        let d = distance(Vec3::new(0.0, 0.0, 0.0), Vec3::new(3.0, 4.0, 0.0));
        assert!((d - 5.0).abs() < 1e-12);
    }
    #[test]
    #[ignore = "daily"]
    fn non_guest_holder_branches_use_their_known_movement_sources() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command("summon oak_boat 6.5 100 4.5 {UUID:[I;327,1,0,1]}"));
        let (id, expected) = game.boats.update(0, |boat| {
            boat.velocity = Vec3::new(0.25, -0.125, 0.5);
            (boat.id, boat.velocity)
        });
        let Held::At(state, quad) = game.boat_holder(Holder::Boat(id), None) else {
            panic!("actual boat holder must resolve");
        };
        assert_eq!(state.velocity, expected);
        assert!(!quad);
        assert!(game.run_command("summon pig 4.5 100 4.5 {UUID:[I;327,2,0,1],NoAI:1b}"));
        let mob = &mut game.mobs[0];
        mob.velocity = Vec3::new(-0.5, 0.25, 0.125);
        let id = mob.id;
        let Held::At(state, quad) = game.boat_holder(Holder::Mob(id), None) else {
            panic!("actual mob holder must resolve");
        };
        // `Leashable.getHolderMovement` zeroes a NoAI mob holder: its delta
        // movement never enters the boat's relative-velocity term.
        assert_eq!(state.velocity, Vec3::ZERO);
        assert!(!quad);
        assert!(matches!(
            game.boat_holder(Holder::Player, Some([327, 3, 0, 1])),
            Held::Gone
        ));
        assert!(matches!(
            game.boat_holder(Holder::Boat(u32::MAX), None),
            Held::Gone
        ));
        assert!(matches!(
            game.boat_holder(Holder::Knot([0, 100, 0]), None),
            Held::Gone
        ));
    }
}
