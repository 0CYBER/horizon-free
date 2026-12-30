//! Client-side table of tracked general entities (`horizon:general_entity`).
//!
//! A row enters the table when the server sends a `horizon:general_entity`
//! `Spawn`, is recorded in `Remote::entities` so vanilla id-keyed movement,
//! velocity, teleport and removal packets apply, and becomes shown only once
//! both its spawn and its first `replace = true` attachment snapshot have
//! arrived (in either order). The spawn, not the snapshot, sets its draw order.
use super::*;
use horizon_client::fast_hash::{FxHashMap, FxHashSet};
use horizon_client::join_seq::{JoinList, JoinSeq};
use horizon_protocol::general_entity::{self, Message, Spawn};

/// One general entity row tracked by the client.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::game) struct RemoteGeneralEntity {
    join: JoinSeq,
    pub id: i32,
    pub uuid: u128,
    pub type_slot: usize,
    pub kind: String,
    pub position: [f64; 3],
    pub previous_position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub previous_yaw: f32,
    pub previous_pitch: f32,
    pub velocity: [f64; 3],
    pub on_ground: bool,
    /// The server's per-instance crosshair-pickable override; `None` uses the type's value.
    pub pickable: Option<bool>,
    /// True once the initial `replace = true` attachment snapshot has arrived.
    pub ready: bool,
}

horizon_client::impl_joined!(RemoteGeneralEntity);

/// All general entity rows currently tracked by the client connection.
#[derive(Default)]
pub(in crate::game) struct RemoteGeneralEntities {
    // Keep the interpolated poses in ClientLevel insertion order. Packet lookups
    // use stable stamps, so removal need not renumber the remaining entities.
    rows: JoinList<RemoteGeneralEntity>,
    by_id: FxHashMap<i32, JoinSeq>,
    /// Entity ids whose first `replace = true` attachment snapshot arrived
    /// before their `horizon:general_entity` `Spawn`.
    pending_snapshots: FxHashSet<i32>,
    warned_unknown_keys: FxHashSet<String>,
    warned_duplicate_ids: FxHashSet<i32>,
}

impl RemoteGeneralEntities {
    pub(in crate::game) fn joined(&self) -> &[RemoteGeneralEntity] {
        &self.rows
    }

    fn index(&self, id: i32) -> Option<usize> {
        self.rows.locate(*self.by_id.get(&id)?)
    }

    fn get_mut(&mut self, id: i32) -> Option<&mut RemoteGeneralEntity> {
        let index = self.index(id)?;
        Some(&mut self.rows[index])
    }

    /// Whether `id` is present in the table (whether or not its first
    /// attachment snapshot has arrived yet).
    #[cfg(test)]
    pub(in crate::game) fn contains(&self, id: i32) -> bool {
        self.by_id.contains_key(&id)
    }

    /// The row for `id` if it is shown (both spawn and first attachment
    /// snapshot have arrived).
    pub(in crate::game) fn shown(&self, id: i32) -> Option<&RemoteGeneralEntity> {
        let row = &self.rows[self.index(id)?];
        row.ready.then_some(row)
    }

    /// All shown rows (those whose spawn and first attachment snapshot have
    /// both arrived).
    pub(in crate::game) fn shown_iter(&self) -> impl Iterator<Item = &RemoteGeneralEntity> {
        self.rows.iter().filter(|row| row.ready)
    }

    /// Record that a `replace = true` attachment snapshot arrived for entity `id`.
    pub(in crate::game) fn note_attachment_snapshot(&mut self, id: i32) {
        if let Some(row) = self.get_mut(id) {
            row.ready = true;
        } else {
            self.pending_snapshots.insert(id);
        }
    }

    /// Insert a newly spawned general entity row. Returns `true` if accepted, or
    /// `false` (logging once) if the id is already occupied or the type key is
    /// not in the client's frozen catalog.
    pub(in crate::game) fn spawn(&mut self, spawn: Spawn, id_occupied: bool) -> bool {
        if id_occupied || self.by_id.contains_key(&spawn.id) {
            if self.warned_duplicate_ids.insert(spawn.id) {
                log::warn!(
                    "Horizon: ignoring duplicate general entity id {} ({})",
                    spawn.id,
                    spawn.kind
                );
            }
            return false;
        }
        let Some(type_slot) = crate::game::general::general_type_catalog().slot(&spawn.kind) else {
            if self.warned_unknown_keys.insert(spawn.kind.clone()) {
                log::warn!(
                    "Horizon: ignoring general entity spawn with unknown type key {:?}",
                    spawn.kind
                );
            }
            return false;
        };
        let ready = self.pending_snapshots.remove(&spawn.id);
        let join = JoinSeq::next();
        self.by_id.insert(spawn.id, join);
        self.rows.push(RemoteGeneralEntity {
            join,
            id: spawn.id,
            uuid: spawn.uuid,
            type_slot,
            kind: spawn.kind,
            position: spawn.position,
            previous_position: spawn.position,
            yaw: spawn.yaw,
            pitch: spawn.pitch,
            previous_yaw: spawn.yaw,
            previous_pitch: spawn.pitch,
            velocity: spawn.velocity,
            on_ground: false,
            pickable: None,
            ready,
        });
        true
    }

    /// Update the row's velocity from `SetEntityMotion`.
    pub(in crate::game) fn set_motion(&mut self, id: i32, velocity: [f64; 3]) -> bool {
        let Some(row) = self.get_mut(id) else {
            return false;
        };
        row.velocity = velocity;
        true
    }

    /// Update the row's crosshair-pickable override from `SetEntityData`.
    pub(in crate::game) fn set_pickable(&mut self, id: i32, pickable: bool) {
        if let Some(row) = self.get_mut(id) {
            row.pickable = Some(pickable);
        }
    }

    /// Update the row's `on_ground` flag from a move/sync/teleport packet.
    pub(in crate::game) fn set_on_ground(&mut self, id: i32, on_ground: bool) {
        if let Some(row) = self.get_mut(id) {
            row.on_ground = on_ground;
        }
    }

    /// Remove a row when `RemoveEntities` drops it or `AddEntity` reuses its id.
    pub(in crate::game) fn remove(&mut self, id: i32) -> bool {
        self.pending_snapshots.remove(&id);
        let Some(join) = self.by_id.remove(&id) else {
            return false;
        };
        let index = self.rows.locate(join).expect("tracked general entity");
        self.rows.remove(index);
        true
    }

    /// Drop a packet's ids from the index first, then compact the join list
    /// once. In particular, a chunk unload need not shift one tail per row.
    pub(in crate::game) fn remove_all(&mut self, ids: &[i32]) {
        if self.rows.is_empty() && self.pending_snapshots.is_empty() {
            return;
        }
        if let [id] = ids {
            self.remove(*id);
            return;
        }
        for id in ids {
            self.pending_snapshots.remove(id);
            self.by_id.remove(id);
        }
        if self.rows.len() != self.by_id.len() {
            self.rows.retain(|row| self.by_id.contains_key(&row.id));
        }
    }

    /// Clear all rows on world change, login, or reconfiguration.
    pub(in crate::game) fn clear(&mut self) {
        self.rows.clear();
        self.by_id.clear();
        self.pending_snapshots.clear();
        self.warned_unknown_keys.clear();
        self.warned_duplicate_ids.clear();
    }

    /// Advance one client tick: snapshot the previous pose for partial-tick
    /// rendering, then step the 3-step non-living interpolation (`lerps`).
    pub(in crate::game) fn tick(&mut self, lerps: &mut HashMap<i32, Lerp>) {
        for row in &mut self.rows {
            row.previous_position = row.position;
            row.previous_yaw = row.yaw;
            row.previous_pitch = row.pitch;
            if let Some(lerp) = lerps.get_mut(&row.id)
                && lerp.steps > 0
            {
                let steps = lerp.steps;
                let n = f64::from(steps);
                row.position = [
                    row.position[0] + (lerp.target[0] - row.position[0]) / n,
                    row.position[1] + (lerp.target[1] - row.position[1]) / n,
                    row.position[2] + (lerp.target[2] - row.position[2]) / n,
                ];
                if let Some((target_yaw, target_pitch)) = lerp.rotation {
                    row.yaw =
                        super::super::remote_objects::lerp_yaw_step(row.yaw, target_yaw, steps);
                    row.pitch += (target_pitch - row.pitch) / steps as f32;
                }
                lerp.steps -= 1;
            }
        }
    }
}

impl Game<'_> {
    /// Client vehicle poses are interpolated, while a passenger receives no
    /// position packets. Follow the packet's actual seat, not seat zero or
    /// the last position sent before boarding. Handles both spawn routes.
    fn remote_general_pose(&self, id: u32) -> Option<([f64; 3], f64)> {
        let remote = self.remote.as_ref()?;
        if let Some(row) = remote.general_entities.shown(id as i32) {
            let height = crate::game::general::general_type_catalog()
                .dimensions(row.type_slot)
                .1;
            return Some((row.position, height));
        }
        let row = self.general_row(id)?;
        Some((row.position.components(), row.effective_dimensions().1))
    }

    fn remote_general_rider_position(
        &self,
        vehicle: u32,
        index: usize,
        count: usize,
    ) -> Option<[f64; 3]> {
        if let Some((mut position, height)) = self.remote_general_pose(vehicle) {
            position[1] += height;
            return Some(position);
        }
        Some(
            self.general_passenger_seat(vehicle, index, count)?
                .components(),
        )
    }

    /// Seat the client's mixed passenger graph from its roots out, after
    /// specialized vehicle passes (boat rotation deltas apply only once).
    /// Returns false when the ordinary mob-only walk should run instead.
    pub(in crate::game) fn position_remote_general_riders(
        &mut self,
        mobs: &HashMap<u32, usize>,
    ) -> bool {
        let Some(remote) = self.remote.as_ref() else {
            return false;
        };
        let links = &remote.passenger_vehicles;
        if (remote.general_entities.rows.is_empty()
            && self.resident_entities.general.rows.is_empty())
            || !links
                .keys()
                .any(|&id| self.remote_general_pose(id).is_some())
        {
            return false;
        }
        // SetPassengers rejects cycles. Rebuild dense seat indices from
        // packet order in case a sibling was removed or boarded elsewhere.
        let mut children = FxHashMap::<u32, Vec<(usize, u32)>>::default();
        for (&id, seat) in links {
            children
                .entry(seat.vehicle)
                .or_default()
                .push((seat.index, id));
        }
        let mut vehicles: Vec<u32> = children
            .keys()
            .filter(|v| !links.contains_key(*v))
            .copied()
            .collect();
        while let Some(vehicle) = vehicles.pop() {
            let mut seats = children.remove(&vehicle).unwrap();
            seats.sort_unstable();
            let count = seats.len();
            for (index, (_, id)) in seats.into_iter().enumerate() {
                if let Some(&j) = mobs.get(&id) {
                    self.position_mob_rider(j, mobs);
                } else if self.remote_general_pose(id).is_some()
                    && let Some(at) = self.remote_general_rider_position(vehicle, index, count)
                {
                    self.place_remote_general_rider(id, at);
                }
                if children.contains_key(&id) {
                    vehicles.push(id);
                }
            }
        }
        true
    }

    fn place_remote_general_rider(&mut self, id: u32, at: [f64; 3]) {
        let remote = self.remote.as_mut().unwrap();
        if let Some(row) = remote.general_entities.get_mut(id as i32) {
            row.position = at;
            row.velocity = [0.0; 3];
        } else if let Some(row) = self
            .resident_entities
            .general
            .rows
            .iter_mut()
            .find(|r| r.id == id)
        {
            row.position = Vec3::new(at[0], at[1], at[2]);
            row.velocity = Vec3::ZERO;
        }
        // Preserve codec_base for future relative packets.
        if let Some(tracked) = remote.entities.get_mut(&(id as i32)) {
            tracked.position = at;
        }
    }

    /// Handle a `horizon:general_entity` play payload from the server.
    pub(super) fn remote_general_entity(&mut self, data: &[u8]) {
        let message = match general_entity::decode(data) {
            Ok(message) => message,
            Err(e) => {
                log::debug!("Horizon: a bad general entity payload: {e}");
                return;
            }
        };
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        match message {
            Message::Spawn(spawn) => {
                let id = spawn.id;
                let uuid = spawn.uuid;
                let position = spawn.position;
                let kind = spawn.kind.clone();
                let occupied = r.entities.contains_key(&id);
                if r.uuid_taken(id, uuid) || !r.general_entities.spawn(spawn, occupied) {
                    return;
                }
                r.lerps.remove(&id);
                r.stepped.remove(&id);
                r.glowing.remove(&id);
                r.entity_uuids.insert(uuid, id);
                r.entities_left = false;
                r.entities.insert(
                    id,
                    Tracked {
                        kind,
                        uuid,
                        position,
                        codec_base: position,
                        silent: false,
                        spawn_data: 0,
                        vehicle: None,
                        pose: mod_api::Pose::Standing,
                        size_answer: None,
                        tick_count: 0,
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{
        GeneralEntityCategory, GeneralSavePolicy, Hooks, ModEntry, Mods, Registrar,
        RegistrationContext,
    };

    struct DeclareTypes(&'static str);

    #[mod_api::__subscriptions]
    impl Hooks for DeclareTypes {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let mut declare = |path: &str, height| {
                r.declare_general_entity(
                    path,
                    GeneralEntityCategory::Misc,
                    0.8,
                    height,
                    GeneralSavePolicy::Save,
                    true,
                    8,
                    3,
                    1,
                    &[],
                )
                .unwrap();
            };
            declare(self.0, 1.2);
            if self.0 == "wall" {
                declare("ghost", 1.2);
                declare("flat", 0.0);
                r.set_general_entity_collidable("wall", true).unwrap();
                r.set_general_entity_collidable("flat", true).unwrap();
            }
        }
    }

    fn with_declared_type<R>(path: &'static str, f: impl FnOnce() -> R) -> R {
        with_declared("testmod", Box::new(DeclareTypes(path)), f)
    }

    fn with_declared<R>(id: &'static str, hooks: Box<dyn Hooks>, f: impl FnOnce() -> R) -> R {
        mod_platform::__private::initialize().expect("test registration requires mod API runtime");
        let _phase =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
        let mods: Mods = vec![ModEntry::new(id, hooks)].into();
        mod_platform::testing::with_mods(mods, || {
            let schema = mod_api::__private::RuleSchema {
                category: &|_| false,
                position: &|_| None,
                rule_count: 0,
            };
            mod_platform::__private::install_parts(mod_api::__private::mods(), &schema, |_| true)
                .expect("install test general entity declaration");
            f()
        })
    }

    fn spawn_msg(id: i32, kind: &str, position: [f64; 3]) -> Spawn {
        Spawn {
            id,
            uuid: id as u128,
            kind: kind.into(),
            position,
            yaw: 10.0,
            pitch: 5.0,
            velocity: [0.0; 3],
        }
    }

    #[test]
    fn shown_only_after_both_spawn_and_snapshot_in_either_order() {
        with_declared_type("widget", || {
            let mut table = RemoteGeneralEntities::default();

            // Order 1: spawn arrives first, then attachment snapshot.
            assert!(table.spawn(spawn_msg(1, "testmod:widget", [1.0, 64.0, 2.0]), false));
            assert!(table.contains(1));
            assert!(table.shown(1).is_none());
            table.note_attachment_snapshot(1);
            assert!(table.shown(1).is_some());

            // Order 2: attachment snapshot arrives before spawn.
            table.note_attachment_snapshot(2);
            assert!(table.shown(2).is_none());
            assert!(table.spawn(spawn_msg(2, "testmod:widget", [3.0, 64.0, 4.0]), false));
            assert!(table.shown(2).is_some());
            assert_eq!(table.shown_iter().count(), 2);
        });
    }

    #[test]
    fn unknown_key_and_duplicate_id_are_ignored() {
        with_declared_type("widget", || {
            let mut table = RemoteGeneralEntities::default();
            assert!(!table.spawn(spawn_msg(1, "testmod:unknown", [0.0; 3]), false));
            assert!(!table.contains(1));

            assert!(table.spawn(spawn_msg(1, "testmod:widget", [1.0, 64.0, 2.0]), false));
            // Duplicate id in general table or already occupied in r.entities.
            assert!(!table.spawn(spawn_msg(1, "testmod:widget", [9.0, 64.0, 9.0]), false));
            assert!(!table.spawn(spawn_msg(2, "testmod:widget", [9.0, 64.0, 9.0]), true));
            assert!(!table.contains(2));
        });
    }

    fn with_boat_and_widgets(test: impl FnOnce(&mut Game<'_>)) {
        use horizon_protocol::packets::play::{self, Clientbound as C};
        with_declared_type("widget", || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                let (client, _server) = horizon_protocol::connection::Pipe::pair();
                game.connect_local(client, "Seats").unwrap();
                let kind = game
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:entity_type")
                    .unwrap()
                    .id("minecraft:oak_boat")
                    .unwrap();
                game.handle_packet(C::AddEntity(play::AddEntity {
                    id: 44,
                    uuid: 44,
                    kind,
                    position: [6.5, 65.0, 3.5],
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }))
                .unwrap();
                for id in [7, 8, 9] {
                    let spawn = Message::Spawn(spawn_msg(id, "testmod:widget", [0.0; 3]));
                    game.remote_general_entity(&general_entity::encode(&spawn).unwrap());
                    game.remote
                        .as_mut()
                        .unwrap()
                        .general_entities
                        .note_attachment_snapshot(id);
                }
                test(game);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn tracked_general_chain_uses_the_moving_boats_second_seat() {
        use horizon_protocol::packets::play::{self, Clientbound as C};
        with_boat_and_widgets(|game| {
            for (vehicle, passengers) in [(7, vec![9]), (44, vec![8, 7])] {
                game.handle_packet(C::SetPassengers(play::SetPassengers {
                    vehicle,
                    passengers,
                }))
                .unwrap();
            }
            for x in [6.5, 8.5] {
                game.boats.update(0, |boat| boat.position.x = x);
                game.position_riders();
                let rows = &game.remote.as_ref().unwrap().general_entities;
                // A zero-yaw oak boat seats at +0.2 and -0.6 along Z,
                // 3/16 of a block up. The top widget adds its parent's 1.2.
                for (id, y, z) in [(8, 65.1875, 3.7), (7, 65.1875, 2.9), (9, 66.3875, 2.9)] {
                    let at = rows.shown(id).unwrap().position;
                    assert_eq!(at[0], x);
                    assert!((at[1] - y).abs() < 1e-6, "rider {id}: {at:?}");
                    assert!((at[2] - z).abs() < 1e-6, "rider {id}: {at:?}");
                }
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn observing_client_seats_mixed_mob_and_general_chains_on_the_same_tick() {
        use horizon_protocol::packets::play::{self, Clientbound as C};
        with_boat_and_widgets(|game| {
            let kind = game
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:entity_type")
                .unwrap()
                .id("minecraft:pig")
                .unwrap();
            for id in [38, 37, 36] {
                game.handle_packet(C::AddEntity(play::AddEntity {
                    id,
                    uuid: id as u128,
                    kind,
                    position: [1.0, 62.0, 1.0],
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }))
                .unwrap();
            }
            // Both directions on one boat, with the leaves paired first.
            // Front seat: widget 7, pig 37, widget 8. Rear: pig 36, widget 9, pig 38.
            for (vehicle, passengers) in [
                (9, vec![38]),
                (37, vec![8]),
                (7, vec![37]),
                (36, vec![9]),
                (44, vec![7, 36]),
            ] {
                game.handle_packet(C::SetPassengers(play::SetPassengers {
                    vehicle,
                    passengers,
                }))
                .unwrap();
            }
            for x in [6.5, 8.5] {
                game.boats.update(0, |boat| boat.position.x = x);
                game.position_riders();
                // The pig's attachment is 0.86875 up, the widget's is 1.2.
                // An animal's rear seat is 0.2 forward of the normal seat.
                for (id, y, z) in [
                    (7, 65.1875, 3.7),
                    (37, 66.3875, 3.7),
                    (8, 67.25625, 3.7),
                    (36, 65.1875, 3.1),
                    (9, 66.05625, 3.1),
                    (38, 67.25625, 3.1),
                ] {
                    let at = if let Some(mob) = game.mob_object(id) {
                        mob.position.components()
                    } else {
                        game.remote
                            .as_ref()
                            .unwrap()
                            .general_entities
                            .shown(id as i32)
                            .unwrap()
                            .position
                    };
                    assert_eq!(at[0], x, "rider {id}: {at:?}");
                    assert!((at[1] - y).abs() < 1e-6, "rider {id}: {at:?}");
                    assert!((at[2] - z).abs() < 1e-6, "rider {id}: {at:?}");
                }
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn add_entity_replaces_a_general_row_and_routes_motion_to_the_new_eye() {
        use horizon_protocol::packets::play::{self, Clientbound as C};

        with_declared_type("widget", || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                let (client, _server) = horizon_protocol::connection::Pipe::pair();
                game.connect_local(client, "ReplaceTest").unwrap();
                let position = [0.0, 64.0, 0.0];
                let spawn = Message::Spawn(spawn_msg(7, "testmod:widget", position));
                game.remote_general_entity(&general_entity::encode(&spawn).unwrap());
                let remote = game.remote.as_ref().unwrap();
                assert!(remote.general_entities.contains(7));
                let kind = remote
                    .builtin
                    .get("minecraft:entity_type")
                    .unwrap()
                    .id("minecraft:eye_of_ender")
                    .unwrap();
                game.handle_packet(C::AddEntity(play::AddEntity {
                    id: 7,
                    uuid: 8,
                    kind,
                    position,
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }))
                .unwrap();
                game.handle_packet(C::SetEntityMotion(play::SetEntityMotion {
                    id: 7,
                    velocity: [0.5, 0.0, 0.0],
                }))
                .unwrap();
                game.end.step_remote_eyes();
                assert_eq!(game.end.eye_motions().next().unwrap().2.x, 0.5);
                assert!(!game.remote.as_ref().unwrap().general_entities.contains(7));
                // The eye now owns UUID 8. A general spawn cannot claim it,
                // but the replaced row's UUID 7 is available again.
                let mut next = spawn_msg(8, "testmod:widget", position);
                let send = |game: &mut Game<'_>, row| {
                    game.remote_general_entity(
                        &general_entity::encode(&Message::Spawn(row)).unwrap(),
                    );
                };
                send(game, next.clone());
                let remote = game.remote.as_ref().unwrap();
                assert!(!remote.general_entities.contains(8));
                assert_eq!(remote.entity_id_by_uuid(8), Some(7));
                next.uuid = 7;
                send(game, next);
                assert!(game.remote.as_ref().unwrap().general_entities.contains(8));
            });
        });
    }

    /// `client_entity_leave` hears a mod's general entity too, and one that came alone into a new
    /// level leaves with that one.
    #[test]
    #[ignore = "daily"]
    fn a_general_entity_alone_in_a_new_level_is_told_to_leave() {
        use mod_api::{ClientEntityLeaveEvent, ClientEntityLeaveReason, ClientHost};
        type Told = std::sync::Arc<std::sync::Mutex<Vec<(u32, String, bool)>>>;
        struct Heard(DeclareTypes, Told);
        #[mod_api::__subscriptions]
        impl Hooks for Heard {
            fn register(&self, r: &mut dyn Registrar, context: &RegistrationContext) {
                self.0.register(r, context);
            }
            fn client_entity_leave(
                &self,
                host: &mut dyn ClientHost,
                event: &mut ClientEntityLeaveEvent<'_>,
            ) {
                assert_eq!(event.reason, ClientEntityLeaveReason::LevelClosed);
                let reads = event.entity.position(host) == Some(event.position);
                let told = (event.entity.id(), event.kind.to_string(), reads);
                self.1.lock().unwrap().push(told);
            }
        }
        let told = Told::default();
        let heard = Heard(DeclareTypes("widget"), told.clone());
        with_declared("testmod", Box::new(heard), || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                let (client, _server) = horizon_protocol::connection::Pipe::pair();
                game.connect_local(client, "LeaveTest").unwrap();
                // The declaration above holds the registration phase, which has no world to read.
                let _world =
                    mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
                game.remote.as_mut().unwrap().logged_in = true;
                for id in [7, 8] {
                    let row = spawn_msg(id, "testmod:widget", [0.0, 64.0, 0.0]);
                    let spawn = Message::Spawn(row);
                    game.remote_general_entity(&general_entity::encode(&spawn).unwrap());
                    let rows = &mut game.remote.as_mut().unwrap().general_entities;
                    rows.note_attachment_snapshot(id);
                    // Asked at each step of a close, told once.
                    game.tell_client_level_entities_leave();
                    game.tell_client_level_entities_leave();
                    let leaves = (id as u32, "testmod:widget".to_owned(), true);
                    assert_eq!(std::mem::take(&mut *told.lock().unwrap()), [leaves]);
                    game.drop_remote_entities(&[id]);
                }
            });
        });
    }

    #[test]
    fn a_batch_despawn_keeps_survivors_in_motion_and_retires_early_snapshots() {
        with_declared_type("widget", || {
            let mut table = RemoteGeneralEntities::default();
            let spawn = |id| spawn_msg(id, "testmod:widget", [0.0, 64.0, 0.0]);
            for id in [33, 4, 91, 9, 47] {
                assert!(table.spawn(spawn(id), false));
                table.note_attachment_snapshot(id);
            }
            table.note_attachment_snapshot(6);
            let mut lerps = HashMap::from([(
                91,
                Lerp {
                    target: [6.0, 64.0, 0.0],
                    rotation: None,
                    steps: 3,
                },
            )]);
            table.tick(&mut lerps);
            table.remove_all(&[9, 6, 4]);
            table.tick(&mut lerps);
            let survivor = table.shown(91).unwrap();
            assert_eq!(survivor.previous_position[0], 2.0);
            assert_eq!(survivor.position[0], 4.0);
            for id in [6, 4] {
                assert!(table.spawn(spawn(id), false));
                assert!(table.shown(id).is_none());
                table.note_attachment_snapshot(id);
            }
            assert_eq!(
                table.shown_iter().map(|row| row.id).collect::<Vec<_>>(),
                [33, 91, 47, 6, 4]
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mod_boxes_stop_local_travel_and_choose_an_exit_but_boats_do_not_push_out() {
        use crate::game::{boats::Boat, native_entity_refs::tests::with_client_game};

        with_declared_type("wall", || {
            with_client_game(|game| {
                let (client, _server) = horizon_protocol::connection::Pipe::pair();
                game.connect_local(client, "SolidTest").unwrap();
                let remote = game.remote.as_mut().unwrap();
                remote.level_load.finish();
                remote.entity_id = 7;
                game.screen = Screen::Playing;
                game.streaming
                    .insert_remote(&mut game.world, Chunk::empty(0, 0));
                let at = Vec3::new(3.5, 64.0, 5.5);
                let walk = |game: &mut Game<'_>, push: Vec3| {
                    game.player = Some(PlayerMotion::new(game.motion, at).unwrap());
                    let vanilla = game.player_vanilla_collisions();
                    game.tick_local_player(vanilla, push, 7, None).unwrap();
                    game.player.as_ref().unwrap().position
                };
                // The boat reaches the center, west, north and south columns. If it counted
                // as a wall the player would move east.
                game.boats
                    .push(Boat::new(9, "oak".into(), Vec3::new(3.3, 64.0, 5.5), 0.0));
                assert_eq!(walk(game, Vec3::ZERO).x, at.x);
                game.boats.clear();

                // Both overlap the player's column. The ghost did not opt in and the
                // flat row has no volume, even though its plane cuts the body.
                for (id, kind, y) in [(99, "testmod:ghost", 64.0), (100, "testmod:flat", 65.0)] {
                    let msg = Message::Spawn(spawn_msg(id, kind, [3.5, y, 5.5]));
                    game.remote_general_entity(&general_entity::encode(&msg).unwrap());
                    let rows = &mut game.remote.as_mut().unwrap().general_entities;
                    rows.note_attachment_snapshot(id);
                    assert!(rows.shown(id).is_some());
                }
                for (id, x, z) in [
                    (101, 3.5, 5.5),
                    (102, 2.5, 5.5),
                    (103, 3.5, 4.5),
                    (104, 3.5, 6.5),
                    (105, 4.5, 5.5),
                    (106, 9.5, 9.5),
                ] {
                    let msg = Message::Spawn(spawn_msg(id, "testmod:wall", [x, 64.0, z]));
                    game.remote_general_entity(&general_entity::encode(&msg).unwrap());
                    if id != 101 {
                        game.remote
                            .as_mut()
                            .unwrap()
                            .general_entities
                            .note_attachment_snapshot(id);
                    }
                }
                // Each walk seats 105 on 106, away from the east exit. Start
                // each probe with the wall back in place, just like the player.
                let walk_boxed = |game: &mut Game<'_>| {
                    game.place_remote_general_rider(105, [4.5, 64.0, 5.5]);
                    walk(game, Vec3::ZERO).x
                };
                // East is occupied only by an indirect passenger of this player.
                game.remote_set_passengers(7, &[106]);
                game.remote_set_passengers(106, &[105]);
                assert_eq!(walk_boxed(game), at.x, "center not shown yet");
                game.remote
                    .as_mut()
                    .unwrap()
                    .general_entities
                    .note_attachment_snapshot(101);
                assert_eq!(walk_boxed(game), 3.6, "indirect passenger");
                game.riding = Some(999);
                assert_eq!(walk_boxed(game), 3.6, "seat gone this tick");
                assert_eq!(game.riding, None);
                game.remote_set_passengers(7, &[]);
                assert_eq!(walk_boxed(game), at.x, "no free side");
                game.handle_packet(C::RemoveEntities(play::RemoveEntities { ids: vec![101] }))
                    .unwrap();
                let end = walk(game, Vec3::new(0.0, 0.0, 0.8));
                assert_eq!(end.x, at.x);
                assert!((end.z - 5.8).abs() < 1.0e-6, "south wall: {end:?}");
                assert!(game.player.as_ref().unwrap().collision.horizontal);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mod_boxes_push_and_clip_bots_and_the_same_guest_replay() {
        use horizon_client::lan::prediction::record::Record;
        use mod_api::{EntitySpawn, PlayerInput, SpawnBody};

        with_declared_type("wall", || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                game.native_level_opened(crate::game::Dim::Overworld);
                game.build_registries();
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let _world =
                    mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
                let mut config = horizon_anticheat::Config::default();
                config.log.clear();
                config.prediction.enabled = true;
                config.budget.max_tick_budget_us = 0;
                game.lan.as_mut().unwrap().hub.set_anticheat(config);
                let start = Vec3::new(3.5, 64.0, 5.5);
                let body = PlayerMotion::new(game.motion, start).unwrap();
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(12, |g| {
                    g.position = start.components();
                    g.motion = Some(Box::new(body));
                    g.loaded = true;
                    g.loading = false;
                    g.load_timeout = 0;
                    let mut record = Record::default();
                    record.teleported(g.position, false);
                    g.record = Some(Box::new(record));
                    g.sent_chunks.insert((0, 0));
                })
                .unwrap();
                game.next_entity = 1000;
                let level = game.level(game.dim.id()).unwrap();
                let spawn = EntitySpawn::new(SpawnBody::General);
                let ids =
                    [(3.5, 5.5), (2.5, 5.5), (3.5, 4.5), (3.5, 6.5), (4.5, 5.5)].map(|(x, z)| {
                        game.level_spawn_entity(level, "testmod:wall", [x, 64.0, z], &spawn)
                            .unwrap()
                            .id()
                    });
                let player = game.player(12).unwrap();
                let idle = PlayerInput::default();
                let boxed = game.player_simulate_move(player, idle).unwrap();
                assert_eq!(boxed.position, start.components());
                // Only this guest carries the box on the east. A passenger of someone
                // else still blocks the north side.
                let rows = &mut game.resident_entities.general.rows;
                rows[4].mount = Some(player.entity().id());
                rows[2].mount = Some(13);
                let escaped = game.player_simulate_move(player, idle).unwrap();
                assert_eq!(escaped.position, [3.6, 64.0, 5.5]);
                let mut moving = idle;
                moving.velocity = Some([0.0, 0.0, 0.8]);
                let clipped = game.player_simulate_move(player, moving).unwrap();
                assert!(clipped.horizontal_collision);
                assert!((clipped.position[2] - 5.8).abs() < 1.0e-6);
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(12, |g| {
                    let record = g.record.as_deref_mut().unwrap();
                    record.pong(1, 1);
                    record.moved(Some(escaped.position), Some((0.0, 0.0)), 0);
                    record.tick_end(0, false);
                    g.previous_position = g.position;
                    g.position = escaped.position;
                })
                .unwrap();
                game.guest_replay(12);
                let g = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                let played = g.replay.as_deref().unwrap().ticks.back().unwrap();
                assert!(played.offset < 1.0e-7, "guest diverged: {played:?}");

                // The center never blocks its owner or a rider of that owner.
                // Neither exemption may swallow the passenger of an unrelated player.
                let mut obstacles = Vec::new();
                let center = g.motion.as_deref().unwrap().bounds();
                let north = center.move_by(Vec3::new(0.0, 0.0, -1.0));
                let east = center.move_by(Vec3::new(1.0, 0.0, 0.0));
                for (id, vehicle) in [(ids[0], None), (12, Some(ids[0]))] {
                    obstacles.clear();
                    game.add_player_mod_boxes(&mut obstacles, id, vehicle);
                    assert!(!obstacles.iter().any(|b| b.intersects(center)));
                    assert!(obstacles.iter().any(|b| b.intersects(north)));
                    assert_eq!(obstacles.iter().any(|b| b.intersects(east)), id != 12);
                }
            });
        });
    }

    #[test]
    fn ticks_three_step_interpolation_and_tracks_previous_pose() {
        with_declared_type("widget", || {
            let mut table = RemoteGeneralEntities::default();
            assert!(table.spawn(spawn_msg(7, "testmod:widget", [0.0, 64.0, 0.0]), false));
            table.note_attachment_snapshot(7);

            let mut lerps = HashMap::new();
            lerps.insert(
                7,
                Lerp {
                    target: [3.0, 67.0, -6.0],
                    rotation: Some((40.0, 20.0)),
                    steps: 3,
                },
            );

            table.tick(&mut lerps);
            let row = table.shown(7).unwrap();
            assert_eq!(row.previous_position, [0.0, 64.0, 0.0]);
            assert!((row.position[0] - 1.0).abs() < 1e-9);
            assert!((row.position[1] - 65.0).abs() < 1e-9);
            assert!((row.position[2] - -2.0).abs() < 1e-9);
            assert!((row.yaw - 20.0).abs() < 1e-5);
            assert!((row.pitch - 10.0).abs() < 1e-5);

            table.tick(&mut lerps);
            table.tick(&mut lerps);
            let row = table.shown(7).unwrap();
            assert!((row.position[0] - 3.0).abs() < 1e-9);
            assert!((row.position[1] - 67.0).abs() < 1e-9);
            assert!((row.position[2] - -6.0).abs() < 1e-9);
            assert!((row.yaw - 40.0).abs() < 1e-5);
            assert!((row.pitch - 20.0).abs() < 1e-5);
            assert_eq!(lerps[&7].steps, 0);

            assert!(table.remove(7));
            assert!(!table.contains(7));
        });
    }
}
