use super::*;
use mod_api::ClientEntityLeaveReason;

impl Game<'_> {
    pub(super) fn apply_add_entity_packet(&mut self, p: &play::AddEntity) {
        let kind = self
            .remote
            .as_ref()
            .and_then(|r| {
                r.builtin
                    .get("minecraft:entity_type")?
                    .name(p.kind)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        // ClientPacketListener.createEntityFromPacket: a player
        // whose UUID has no player-info entry yet is refused before
        // anything is removed, sounded or spawned. The gate is the
        // roster entry alone (`tab_players`, vanilla's
        // `playerInfoMap`): a known-but-unlisted player still spawns.
        // A recording strips other profiles and randomizes the spawn UUID.
        // Only its own synthetic session can use that UUID alone: the
        // nameless level player below wears its default skin, off the list.
        if kind == "minecraft:player"
            && !self.replay.owns_session()
            && self
                .remote
                .as_ref()
                .is_some_and(|r| !r.tab_players.contains_key(&p.uuid))
        {
            log::warn!(
                "Server attempted to add player prior to sending player info (Player id {})",
                horizon_protocol::crypto::uuid_string(p.uuid)
            );
            return;
        }
        // EntityLookup.add: an entity whose UUID another one holds never gets its id,
        // so no later packet finds it (SetPassengers seats the others without it).
        // ClientLevel.addEntity has removed the id's old entity by then.
        // shortcut: vanilla's copy still ticks and collides in its section, unseen;
        // keep it apart from `entities` if a server ever relies on that.
        if self
            .remote
            .as_ref()
            .is_some_and(|r| r.uuid_taken(p.id, p.uuid))
        {
            log::warn!(
                "Duplicate entity UUID {}: {kind} {}",
                horizon_protocol::crypto::uuid_string(p.uuid),
                p.id
            );
            if self.tracks_remote_entity(p.id) {
                let reason = ClientEntityLeaveReason::Replaced;
                self.tell_client_entities_leave(&[p.id], reason);
                self.drop_remote_entities(&[p.id]);
            }
            return;
        }
        // ClientLevel.addEntity removes the entity that had the id.
        self.tell_client_entities_leave(&[p.id], ClientEntityLeaveReason::Replaced);
        self.audio.remove_sound_entity(p.id as u32);
        // Retire the old holder before overwriting its player mapping. Repeating
        // the same spawn packet does not start another entity lifetime.
        if self
            .remote
            .as_ref()
            .and_then(|r| r.entities.get(&p.id))
            .is_some_and(|old| old.uuid != p.uuid || old.kind != kind)
        {
            self.forget_remote_holder(p.id);
        }
        let rotation = [p.yaw, p.pitch, p.head_yaw].map(horizon_protocol::buf::unpack_degrees);
        if let Some(r) = self.remote.as_mut() {
            r.entity_mirror.apply(&C::AddEntity(p.clone()));
            // ClientLevel.addEntity: an id it holds already is removed
            // and added again, after the player.
            r.ticked_before_player.remove(&(p.id as u32));
            // A new entity looks its PlayerInfo up afresh, taking a
            // snapshot right away so same-frame PlayerInfoRemove (NPCs)
            // does not drop its skin before rendering.
            if kind == "minecraft:player" {
                match r.skin_textures.get(&p.uuid) {
                    Some(textures) => {
                        r.level_player_textures.insert(p.id, textures.clone());
                    }
                    None => {
                        r.level_player_textures.remove(&p.id);
                    }
                }
                r.level_players.insert(p.id, p.uuid);
                // ClientLevel.addEntity: a player entity whose
                // PlayerInfo the client holds is a seen player.
                if let Some(info) = r.tab_players.get(&p.uuid) {
                    r.seen_players.insert(p.uuid, info.clone());
                }
                // createEntityFromPacket: the player takes the profile of its list entry.
                match r.players.get(&p.uuid) {
                    Some(name) => r.level_player_names.insert(p.id, name.clone()),
                    None => r.level_player_names.remove(&p.id),
                };
            } else {
                r.level_players.remove(&p.id);
                r.level_player_names.remove(&p.id);
                r.level_player_textures.remove(&p.id);
            }
        }
        // Entity.getTeam: a mob is on a team by its UUID, a player by
        // its profile name (`Game::scoreboard_name`).
        self.persist.uuids.insert(
            p.id as u32,
            horizon_client::lan::playerdata::uuid_ints(p.uuid),
        );
        let holder = if kind == "minecraft:player" {
            Holder::Player(p.uuid)
        } else {
            Holder::Entity(p.id as u32)
        };
        // An accepted AddEntity can replace an id without RemoveEntities.
        // Retire the old general row before binding the new entity's data.
        if let Some(r) = self.remote.as_mut()
            && r.general_entities.remove(p.id)
        {
            r.attachments.remove(&Holder::Entity(p.id as u32));
        }
        let previous_kind = self
            .entity_initialization
            .constructing_kind
            .replace((p.id as u32, kind.clone()));
        // Entity constructor fires EntityEvent.Size before EntityConstructing.
        let constructed_size = self.native_client_entity_constructing_size(p.id, &kind);
        self.initialize_entity(holder, &kind);
        let replace = self.tracks_remote_entity(p.id);
        self.spawn_entity(p.id, p.uuid, &kind, p.position, rotation);
        if let Some(r) = self.remote.as_mut() {
            if let Some(tracked) = r.entities.get_mut(&p.id) {
                tracked.spawn_data = p.data;
            }
            r.cart_lerps.remove(&p.id);
            r.lerps.remove(&p.id);
        }
        if !self.spawn_remote_object(
            p.id,
            &kind,
            p.position,
            (rotation[0], rotation[1], rotation[2]),
            p.data,
        ) {
            self.spawn_added_projectile(p, &kind, (rotation[0], rotation[1]), replace);
        }
        self.store_client_entity_size(p.id, constructed_size);
        // Entity.recreateFromPacket: objects must exist before applying motion.
        self.remote_motion(p.id, p.velocity);
        if self.minecart_improvements()
            && self.carts.iter().any(|c| c.id == p.id as u32)
            && let Some(r) = self.remote.as_mut()
        {
            r.cart_lerps.insert(p.id, CartLerp::new());
        }
        let turned = Some((rotation[0], rotation[1]));
        self.move_remote_text_display(p.id, Some(p.position), turned);
        self.move_remote_interaction(p.id, p.position);
        self.entity_initialization.constructing_kind = previous_kind;
    }

    pub(super) fn apply_remove_entities_packet(&mut self, p: &play::RemoveEntities) {
        self.tell_client_entities_leave(&p.ids, ClientEntityLeaveReason::Removed);
        self.drop_remote_entities(&p.ids);
    }

    pub(super) fn apply_move_entity_packet(&mut self, m: &play::MoveEntity) {
        // handleMoveEntity: the delta counts from the position codec's
        // base, which then moves to the delta's end.
        let base = self
            .remote
            .as_ref()
            .and_then(|r| r.entities.get(&m.id))
            .map(|t| t.codec_base);
        let Some(base) = base else { return };
        // VecDeltaCodec.decode: each step's position from the last.
        let path = m.delta.as_ref().map(|d| match d {
            play::VecDelta::Linear(_) => Path::Linear(d.end(base)),
            play::VecDelta::Stepped(steps, start_immediately) => {
                let mut at = base;
                Path::Stepped(
                    steps
                        .iter()
                        .map(|(delta, ticks)| {
                            at = play::VecDelta::apply(at, *delta);
                            (at, *ticks)
                        })
                        .collect(),
                    *start_immediately,
                )
            }
        });
        let rotation = m.rotation.map(|(y, x)| {
            (
                horizon_protocol::buf::unpack_degrees(y),
                horizon_protocol::buf::unpack_degrees(x),
            )
        });
        if let (Some(path), Some(t)) = (
            &path,
            self.remote.as_mut().and_then(|r| r.entities.get_mut(&m.id)),
        ) {
            t.codec_base = path.end();
        }
        self.remote_move_entity_and_file(m.id, path, rotation, m.on_ground);
    }

    pub(super) fn apply_entity_position_sync_packet(&mut self, p: play::EntityPositionSync) {
        let path = match p.path {
            play::PositionPath::Linear(at) => Path::Linear(at),
            play::PositionPath::Stepped(steps, immediate) => Path::Stepped(steps, immediate),
        };
        // handleEntityPositionSync: the position codec's base is set.
        if let Some(t) = self.remote.as_mut().and_then(|r| r.entities.get_mut(&p.id)) {
            t.codec_base = path.end();
        }
        if let Some(r) = self.remote.as_mut() {
            r.head_lerps.insert(p.id, (p.head_yaw, 3));
        }
        self.remote_position_sync_and_file(p.id, path, p.yaw, p.pitch, p.on_ground);
    }

    pub(super) fn apply_teleport_entity_packet(&mut self, p: &play::TeleportEntity) {
        let base = self
            .remote
            .as_ref()
            .and_then(|r| r.entities.get(&p.id))
            .map_or([0.0; 3], |t| t.position);
        let rel = |bit: i32, i: usize| {
            if p.relatives & bit != 0 {
                base[i] + p.position[i]
            } else {
                p.position[i]
            }
        };
        let position = [
            rel(play::relative::X, 0),
            rel(play::relative::Y, 1),
            rel(play::relative::Z, 2),
        ];
        // setValuesFromPositionPacket: interpolated, unless too far.
        self.move_entity(
            p.id,
            Some(Path::Linear(position)),
            Some((p.yaw, p.pitch)),
            p.on_ground,
            MovePacket::Teleport,
        );
        self.entity_section_moved_id(p.id as u32);
    }

    pub(super) fn apply_set_entity_link_packet(&mut self, p: &play::SetEntityLink) {
        let me = self.remote.as_ref().map(|r| r.entity_id);
        use horizon_client::mobs::leash::Holder;
        let holder = match p.dest {
            0 => None,
            d if Some(d) == me => Some(Holder::Player),
            d => match self.remote_knots.get(&(d as u32)) {
                Some(&block) => Some(Holder::Knot(block)),
                // Not a known knot yet: kept by id until the knot
                // arrives (game/network/remote_objects.rs).
                None if self.boats.iter().any(|b| b.id == d as u32) => Some(Holder::Boat(d as u32)),
                None => Some(Holder::Mob(d as u32)),
            },
        };
        if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.source as u32) {
            m.extra.leash = holder;
        } else if let Some(i) = self.boats.iter().position(|b| b.id == p.source as u32) {
            self.boats.update(i, |b| {
                // A leashed boat or raft (AbstractBoat is Leashable).
                b.leash = holder;
            });
        }
    }
}
