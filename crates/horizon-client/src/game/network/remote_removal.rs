//! Removing entities a server dropped (`RemoveEntities`), out of remote.rs,
//! which may not grow.
use super::Game;
use horizon_mod_runtime::attachments::Holder;
use mod_api::{ClientEntityLeaveReason, EntityUuid};

impl Game<'_> {
    /// Tells `client_entity_leave` of the entities this client has among `ids`, each once, with
    /// all of its state still here. Not of the client's own player.
    pub(super) fn tell_client_entities_leave(
        &mut self,
        ids: &[i32],
        reason: ClientEntityLeaveReason,
    ) {
        if self.is_logical_server()
            || !mod_api::__private::listened(mod_api::HookId::ClientEntityLeave)
        {
            return;
        }
        let mut told = horizon_client::fast_hash::FxHashSet::default();
        for &id in ids {
            let Some(remote) = self.remote.as_ref().filter(|r| r.entity_id != id) else {
                continue;
            };
            let Some(tracked) = remote.entities.get(&id).filter(|_| told.insert(id)) else {
                continue;
            };
            let (kind, uuid) = (tracked.kind.clone(), EntityUuid(tracked.uuid));
            let last = tracked.position;
            let Some(entity) = self.entity(id as u32) else {
                continue;
            };
            let position = self.entity_position(entity).unwrap_or(last);
            self.native_client_entity_leave(entity, &kind, uuid, position, reason);
        }
    }

    /// `tell_client_entities_leave` for every entity of the level that is closing, by id. Told
    /// before anything of the level goes, so a close that has further steps asks more than once;
    /// only the first is told.
    pub(super) fn tell_client_level_entities_leave(&mut self) {
        if !mod_api::__private::listened(mod_api::HookId::ClientEntityLeave) {
            return;
        }
        let Some(remote) = self.remote.as_mut().filter(|r| !r.entities_left) else {
            return;
        };
        remote.entities_left = true;
        let mut ids: Vec<i32> = remote.entities.keys().copied().collect();
        ids.sort_unstable();
        self.tell_client_entities_leave(&ids, ClientEntityLeaveReason::LevelClosed);
    }

    pub(super) fn forget_remote_holder(&mut self, id: i32) {
        self.forget_remote_entity_construction(id);
        if let Some(r) = self.remote.as_mut() {
            if let Some(uuid) = r.level_players.remove(&id) {
                r.attachments.remove(&Holder::Player(uuid));
            }
            r.level_player_names.remove(&id);
            r.level_player_textures.remove(&id);
            r.attachments.remove(&Holder::Entity(id as u32));
        }
    }

    /// `ClientPacketListener.handleRemoveEntities`.
    pub(super) fn drop_remote_entities(&mut self, ids: &[i32]) {
        if let Some(r) = self.remote.as_mut() {
            r.entity_mirror.remove(ids);
        }
        for &id in ids {
            // ClientLevel.removeEntity: ClientDebugSubscriber.dropEntity.
            self.debug_subscriber.drop_entity(id);
            self.forget_remote_holder(id);
        }
        self.remove_entities(ids);
    }

    pub(super) fn remove_entity(&mut self, id: i32) {
        self.remove_entities(&[id]);
    }

    /// `ClientboundRemoveEntitiesPacket`: a packet's ids go together, the big
    /// entity lists filtered once (#13007), each id's own cleanup in order.
    pub(super) fn remove_entities(&mut self, ids: &[i32]) {
        let removed: horizon_client::fast_hash::FxHashSet<u32> =
            ids.iter().map(|&id| id as u32).collect();
        if let Some(camera) = self.remote_camera_id()
            && removed.contains(&camera)
        {
            self.keep_leaving_camera(camera as i32);
        }
        if let Some(remote) = &mut self.remote {
            remote.general_entities.remove_all(ids);
        }
        let mut vehicles = horizon_client::fast_hash::FxHashSet::default();
        let mut include = |id| {
            if removed.contains(&id) {
                vehicles.insert(id);
            }
        };
        if let Some(r) = &self.remote {
            for seat in r.passenger_vehicles.values() {
                include(seat.vehicle);
            }
        }
        // Shared/server riding paths can also set these links without a
        // SetPassengers entry. Preserve their cleanup, scanning once per packet.
        for m in &self.mobs {
            if let Some(id) = m.extra.mount {
                include(id);
            }
            if m.extra.rider.is_some() {
                include(m.id);
            }
        }
        for id in self
            .text_displays
            .values()
            .filter_map(|d| d.vehicle)
            .chain(self.armor_stands.iter().filter_map(|a| a.vehicle))
            .chain(self.interactions.values().filter_map(|i| i.vehicle))
            .chain(
                self.boats
                    .iter()
                    .filter(|b| b.paddle_controller)
                    .map(|b| b.id),
            )
            .chain(self.riding)
        {
            include(id);
        }
        // A landing sand fill removes most tracked entities in one packet. One pass
        // over the map then beats a random look-up per id (60 ms for 65,536 ids).
        // With nothing riding, no step below reads another removed entity's entry.
        let sweep = vehicles.is_empty()
            && self
                .remote
                .as_ref()
                .is_some_and(|r| ids.len().saturating_mul(8) >= r.entities.capacity());
        // Snapshot before removing passenger keys: a removed passenger can
        // precede its vehicle, whose other seat state still needs clearing.
        for &id in ids {
            self.detach_remote_tracking_entity(id);
            self.audio.remove_sound_entity(id as u32);
            // Entity.setRemoved detaches every passenger, even when no empty
            // SetPassengers packet preceded the vehicle's removal. Otherwise
            // mobs and other players keep their passenger pose after it is gone.
            if vehicles.contains(&(id as u32)) {
                self.remote_set_passengers(id, &[]);
            }
            // Before the crystals go: the dragon's beam index follows them.
            self.remove_remote_dragon(id);
            self.crystals.retain(|c| c.id != id as u32);
            self.remove_remote_vanilla_object(id as u32);
            self.remove_remote_small_projectiles(id as u32);
            self.persist.uuids.remove(&(id as u32));
            if let Some(r) = self.remote.as_mut() {
                r.glowing.remove(&id);
                if !sweep {
                    if let Some(t) = r.entities.remove(&id)
                        && r.entity_uuids.get(&t.uuid) == Some(&id)
                    {
                        r.entity_uuids.remove(&t.uuid);
                    }
                    r.forget_interpolation(id);
                }
                r.passenger_vehicles.remove(&(id as u32));
                r.cart_lerps.remove(&id);
                r.head_lerps.remove(&id);
                r.pending_items.remove(&id);
                r.discarded.remove(&id);
            }
        }
        let keep = |id: u32| {
            if ids.len() > 1 {
                !removed.contains(&id)
            } else {
                ids.first().is_none_or(|&removed| id != removed as u32)
            }
        };
        let rows = &mut self.resident_entities.general.rows;
        if !rows.is_empty() {
            rows.retain(|row| keep(row.id));
        }
        self.mobs.retain(|m| keep(m.id));
        self.orbs.retain(|o| keep(o.id));
        self.dropped.retain(|d| keep(d.id));
        self.falling.retain(|f| keep(f.id));
        self.tnts.retain(|t| keep(t.id));
        if let Some(r) = self.remote.as_mut() {
            r.passenger_vehicles.retain(|_, seat| keep(seat.vehicle));
            r.refresh_passenger_index();
            if sweep {
                r.entities.retain(|&id, _| keep(id as u32));
                r.entity_uuids.retain(|_, id| keep(*id as u32));
                r.retain_interpolation(|id| keep(id as u32));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "daily"]
    fn remove_entities_detaches_only_removed_vehicles() {
        use crate::game::{
            Audio, Game, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
        };
        use horizon_protocol::packets::play::{self, Clientbound as C};
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = ExecutionRole::Client;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "PassengerRemovalTest").unwrap();
        for (id, name) in [
            (40, "minecart"),
            (41, "minecart"),
            (42, "armor_stand"),
            (43, "zombie"),
            (44, "falling_block"),
            (45, "falling_block"),
            (46, "falling_block"),
        ] {
            let kind = game
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:entity_type")
                .unwrap()
                .id(&format!("minecraft:{name}"))
                .unwrap();
            game.handle_packet(C::AddEntity(play::AddEntity {
                id,
                uuid: id as u128,
                kind,
                position: [0.0, 64.0, 0.0],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }))
            .unwrap();
        }
        game.remote_set_passengers(40, &[42]);
        game.remote_set_passengers(41, &[43]);
        assert_eq!(game.armor_stands[0].vehicle, Some(40));
        assert_eq!(game.mobs[0].extra.mount, Some(41));
        game.handle_packet(C::RemoveEntities(play::RemoveEntities {
            ids: vec![44, 40, 46],
        }))
        .unwrap();
        let r = game.remote.as_ref().unwrap();
        assert_eq!(r.entities[&42].vehicle, None);
        assert_eq!(game.armor_stands[0].vehicle, None);
        assert_eq!(r.entities[&43].vehicle, Some(41));
        assert_eq!(game.mobs[0].extra.mount, Some(41));
        assert!(game.mobs[0].extra.passenger);
        assert_eq!(r.passenger_vehicles.get(&42), None);
        assert_eq!(
            r.passenger_vehicles.get(&43).map(|seat| seat.vehicle),
            Some(41)
        );
        assert_eq!(game.falling.iter().map(|e| e.id).collect::<Vec<_>>(), [45]);
    }

    #[test]
    #[ignore = "daily"]
    fn add_entity_replaces_falling_block_without_removing_other_ids() {
        use crate::game::{
            Audio, Game, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
        };
        use horizon_protocol::packets::play::{self, Clientbound as C};

        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            ExecutionRole::Client,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = ExecutionRole::Client;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "SpawnTest").unwrap();
        let kind = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id("minecraft:falling_block")
            .unwrap();
        for (id, position) in [
            (40, [1.0, 64.0, 2.0]),
            (41, [3.0, 65.0, 4.0]),
            (40, [5.0, 66.0, 6.0]),
            (42, [7.0, 67.0, 8.0]),
        ] {
            game.handle_packet(C::AddEntity(play::AddEntity {
                id,
                uuid: id as u128,
                kind,
                position,
                velocity: [0.0, -0.1, 0.0],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }))
            .unwrap();
            assert_eq!(game.falling.iter().filter(|f| f.id == id as u32).count(), 1);
            let block = game.falling.iter().find(|f| f.id == id as u32).unwrap();
            assert_eq!(
                [block.position.x, block.position.y, block.position.z],
                position
            );
            assert_eq!(block.velocity.y, -0.1);
        }
        let blocks: Vec<_> = game
            .falling
            .iter()
            .map(|f| (f.id, [f.position.x, f.position.y, f.position.z]))
            .collect();
        assert_eq!(
            blocks,
            [
                (41, [3.0, 65.0, 4.0]),
                (40, [5.0, 66.0, 6.0]),
                (42, [7.0, 67.0, 8.0]),
            ]
        );
    }

    #[test]
    #[ignore = "daily"]
    fn remove_entities_filters_mixed_entity_lists() {
        use crate::game::{
            Audio, Game, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
        };
        use horizon_protocol::packets::play::{self, Clientbound as C};

        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = ExecutionRole::Client;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "RemovalTest").unwrap();
        for (id, kind) in [
            (40, "minecraft:falling_block"),
            (41, "minecraft:falling_block"),
            (42, "minecraft:falling_block"),
            (43, "minecraft:tnt"),
            (44, "minecraft:tnt"),
            (45, "minecraft:experience_orb"),
            (46, "minecraft:experience_orb"),
            (47, "minecraft:zombie"),
            (48, "minecraft:zombie"),
        ] {
            if matches!(kind, "minecraft:falling_block" | "minecraft:tnt") {
                assert!(game.spawn_remote_projectile(
                    kind,
                    &horizon_protocol::packets::play::AddEntity {
                        id,
                        uuid: id as u128,
                        kind: 0,
                        position: [0.0, 64.0, 0.0],
                        velocity: [0.0; 3],
                        pitch: 0,
                        yaw: 0,
                        head_yaw: 0,
                        data: 0,
                    },
                    (0.0, 0.0),
                ));
            } else {
                game.spawn_entity(id, u128::from(id as u32), kind, [0.0, 64.0, 0.0], [0.0; 3]);
            }
        }
        for id in [49, 50] {
            game.dropped.push(horizon_client::entities::ItemEntity::new(
                id,
                horizon_client::items::ItemStack::new("minecraft:sand", 1),
                horizon_core::geometry::Vec3::new(0.0, 64.0, 0.0),
                horizon_core::geometry::Vec3::ZERO,
                0.0,
            ));
        }
        game.handle_packet(C::RemoveEntities(play::RemoveEntities {
            ids: vec![40, 42, 43, 45, 47, 49],
        }))
        .unwrap();
        assert_eq!(game.falling.iter().map(|e| e.id).collect::<Vec<_>>(), [41]);
        assert_eq!(game.tnts.iter().map(|e| e.id).collect::<Vec<_>>(), [44]);
        assert_eq!(game.orbs.iter().map(|e| e.id).collect::<Vec<_>>(), [46]);
        assert_eq!(game.mobs.iter().map(|e| e.id).collect::<Vec<_>>(), [48]);
        assert_eq!(game.dropped.iter().map(|e| e.id).collect::<Vec<_>>(), [50]);
    }

    /// A packet that removes most of the map sweeps it once; it must leave what one
    /// packet per id leaves. The level's answer for block entities is the other half
    /// of a landing fill: the client makes most without building the level.
    #[test]
    #[ignore = "daily"]
    fn landing_packets_applied_in_bulk_match_one_by_one() {
        use crate::game::{
            Audio, Game, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
        };
        use horizon_protocol::packets::play::{self, Clientbound as C};
        use horizon_world::registry::BlockStateId;

        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = ExecutionRole::Client;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root,
            )),
            None,
        )
        .unwrap();
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "BulkRemovalTest").unwrap();
        let types = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type")
            .unwrap();
        // A falling block moves at once, an orb eases and a mob walks its path,
        // so both interpolation maps hold entries the removals must drop.
        let kinds = ["falling_block", "experience_orb", "zombie"]
            .map(|name| types.id(&format!("minecraft:{name}")).unwrap());
        for id in (0..300).chain(1000..1300) {
            game.handle_packet(C::AddEntity(play::AddEntity {
                id,
                uuid: id as u128,
                kind: kinds[(id % 1000 % 3) as usize],
                position: [0.0, 64.0, 0.0],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }))
            .unwrap();
            let to = [1.0, 64.0, 0.0];
            game.handle_packet(C::EntityPositionSync(play::EntityPositionSync {
                id,
                path: if id % 1000 % 3 == 2 {
                    play::PositionPath::Stepped(vec![(to, 3)], false)
                } else {
                    play::PositionPath::Linear(to)
                },
                yaw: 0.0,
                pitch: 0.0,
                head_yaw: 0.0,
                on_ground: true,
            }))
            .unwrap();
        }
        let removed = |from: i32| (from..from + 300).filter(|id| id % 10 != 0);
        game.handle_packet(C::RemoveEntities(play::RemoveEntities {
            ids: removed(0).collect(),
        }))
        .unwrap();
        for id in removed(1000) {
            game.handle_packet(C::RemoveEntities(play::RemoveEntities { ids: vec![id] }))
                .unwrap();
        }
        let r = game.remote.as_ref().unwrap();
        let left = |ids: Vec<i32>, from: i32| {
            let mut ids: Vec<i32> = ids
                .into_iter()
                .filter(|id| (from..from + 300).contains(id))
                .map(|id| id - from)
                .collect();
            ids.sort_unstable();
            ids
        };
        let kept: Vec<i32> = (0..300).step_by(10).collect();
        for from in [0, 1000] {
            let of = |kind: i32| -> Vec<i32> {
                kept.iter().copied().filter(|id| id % 3 == kind).collect()
            };
            assert_eq!(left(r.entities.keys().copied().collect(), from), kept);
            let falling = game.falling.iter().map(|e| e.id as i32).collect();
            assert_eq!(left(falling, from), of(0));
            assert_eq!(left(r.lerps.keys().copied().collect(), from), of(1));
            assert_eq!(left(r.stepped.keys().copied().collect(), from), of(2));
        }

        for state in 0..game.pack.assets.registry.len() as u32 {
            let state = BlockStateId(state);
            let level = game.with_level(|_, level, _| level.new_block_entity_for_state(state));
            assert_eq!(
                format!("{:?}", game.new_block_entity_for_state(state)),
                format!("{level:?}"),
                "{state:?}"
            );
        }
    }
}
