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

    struct DeclareOne(&'static str);

    #[mod_api::__subscriptions]
    impl Hooks for DeclareOne {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            r.declare_general_entity(
                self.0,
                GeneralEntityCategory::Misc,
                0.8,
                1.2,
                GeneralSavePolicy::Save,
                true,
                8,
                3,
                1,
                &[],
            )
            .unwrap();
        }
    }

    fn with_declared_type<R>(path: &'static str, f: impl FnOnce() -> R) -> R {
        mod_platform::__private::initialize().expect("test registration requires mod API runtime");
        let _phase =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
        let mods: Mods = vec![ModEntry::new("testmod", Box::new(DeclareOne(path)))].into();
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
