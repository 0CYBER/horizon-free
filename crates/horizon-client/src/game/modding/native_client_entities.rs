//! Per-client entities and data for native server mods: fake entities one client alone is shown
//! (`player_spawn_client_entity`, `_move`, `_remove`), entity data kept for one viewer
//! (`player_watch_entity_data`) and the body of a scoreboard team packet (`team_packet_body`).
use super::Game;
use horizon_protocol::{
    buf::{Codec, Writer},
    entity_data::Value,
    packets::play::{self, Clientbound as C},
};
use mod_api::{
    ClientEntityRefusal as Refusal, ClientEntitySpec, EntityDataItem, EntityRef, EntityViewData,
    EntityViewError, EquipmentSlot, PlayerRef, TeamPacketError, TeamPacketSpec,
};

/// The UUID a fake entity is shown under: its id, in a block of its own.
fn fake_uuid(id: i32) -> u128 {
    (0x636c_6965_6e74_u128 << 64) | u128::from(id as u32)
}

/// `Mth.packDegrees`: an angle as the byte `AddEntity` carries.
pub(super) fn pack_degrees(degrees: f32) -> i8 {
    (degrees * 256.0 / 360.0).floor() as i32 as i8
}

/// The entries as the client reads them, or `None` when they do not decode whole.
fn decode_items(items: &[EntityDataItem]) -> Option<Vec<(u8, i32, Value)>> {
    let mut w = Writer::new();
    w.varint(0);
    for item in items {
        if item.index == 0xFF {
            return None;
        }
        w.u8(item.index);
        w.varint(item.serializer);
        w.bytes(&item.value);
    }
    w.u8(0xFF);
    match C::decode(
        horizon_protocol::ids::play::clientbound::SET_ENTITY_DATA,
        &w.data,
    )
    .ok()?
    {
        C::SetEntityData(data) if data.values.len() == items.len() => Some(data.values),
        _ => None,
    }
}

fn fits_frame(packet: &C) -> bool {
    packet.encode().len() <= horizon_protocol::frame::MAX_FRAME
}

impl Game<'_> {
    /// The viewer, once it names a placed player with a connection.
    pub(super) fn client_entity_viewer(&mut self, viewer: PlayerRef) -> Result<u128, Refusal> {
        if !self.is_logical_server() {
            return Err(Refusal::Client);
        }
        if self.native_lifecycle.epoch() != Some(viewer.entity().epoch()) {
            return Err(Refusal::Stale);
        }
        let hub = &self.lan.as_ref().ok_or(Refusal::Stale)?.hub;
        match hub
            .guests
            .iter()
            .find(|g| g.uuid == viewer.uuid() && g.placed)
        {
            None => Err(Refusal::Stale),
            Some(g) if g.is_fake() => Err(Refusal::NoConnection),
            Some(_) => Ok(viewer.uuid()),
        }
    }

    /// Shows the viewer's client a fake entity and returns its id there.
    pub(super) fn player_spawn_client_entity(
        &mut self,
        viewer: PlayerRef,
        spec: ClientEntitySpec,
    ) -> Result<i32, Refusal> {
        let uuid = self.client_entity_viewer(viewer)?;
        let kind = spec.kind.to_string();
        if kind == "minecraft:player" || !spec.position.iter().all(|c| c.is_finite()) {
            return Err(Refusal::UnknownKind);
        }
        let host = self.lan.as_mut().ok_or(Refusal::Stale)?;
        let type_id = host.hub.entity_type_id(&kind).ok_or(Refusal::UnknownKind)?;
        let values = decode_items(&spec.data).ok_or(Refusal::InvalidData)?;
        let id = host
            .hub
            .with_viewer_tracker(uuid, |t| t.client_entity_add())
            .ok_or(Refusal::Stale)?
            .ok_or(Refusal::TooMany)?;
        let mut packets = vec![C::AddEntity(play::AddEntity {
            id,
            uuid: fake_uuid(id),
            kind: type_id,
            position: spec.position,
            velocity: [0.0; 3],
            pitch: pack_degrees(spec.pitch),
            yaw: pack_degrees(spec.yaw),
            head_yaw: pack_degrees(spec.yaw),
            data: 0,
        })];
        if !values.is_empty() {
            packets.push(C::SetEntityData(play::SetEntityData { id, values }));
        }
        if !packets.iter().all(fits_frame) {
            self.forget_client_entity(uuid, id);
            return Err(Refusal::InvalidData);
        }
        for packet in packets {
            if !self.native_send(uuid, packet) {
                self.forget_client_entity(uuid, id);
                return Err(Refusal::NoConnection);
            }
        }
        Ok(id)
    }

    fn forget_client_entity(&mut self, viewer: u128, id: i32) -> bool {
        self.lan
            .as_mut()
            .and_then(|h| {
                h.hub
                    .with_viewer_tracker(viewer, |t| t.client_entity_drop(id))
            })
            .unwrap_or(false)
    }

    /// Moves a fake entity the viewer holds.
    pub(super) fn player_move_client_entity(
        &mut self,
        viewer: PlayerRef,
        id: i32,
        position: [f64; 3],
        yaw: f32,
        pitch: f32,
    ) -> Result<(), Refusal> {
        let uuid = self.client_entity_viewer(viewer)?;
        let held = self
            .lan
            .as_mut()
            .and_then(|h| {
                h.hub
                    .with_viewer_tracker(uuid, |t| t.client_entity_held(id))
            })
            .unwrap_or(false);
        if !held {
            return Err(Refusal::UnknownEntity);
        }
        if !position.iter().all(|c| c.is_finite()) || !yaw.is_finite() || !pitch.is_finite() {
            return Err(Refusal::InvalidData);
        }
        let packet = C::TeleportEntity(play::TeleportEntity {
            id,
            position,
            delta: [0.0; 3],
            yaw,
            pitch,
            relatives: 0,
            on_ground: false,
        });
        if self.native_send(uuid, packet) {
            Ok(())
        } else {
            Err(Refusal::NoConnection)
        }
    }

    /// Shows a fake entity's client the equipment in `stacks`, one per slot of `slots`.
    pub(super) fn player_set_client_entity_equipment(
        &mut self,
        viewer: PlayerRef,
        id: i32,
        slots: Vec<EquipmentSlot>,
        stacks: Vec<Option<horizon_client::items::ItemStack>>,
    ) -> Result<(), Refusal> {
        let uuid = self.client_entity_viewer(viewer)?;
        let held = self
            .lan
            .as_mut()
            .and_then(|h| {
                h.hub
                    .with_viewer_tracker(uuid, |t| t.client_entity_held(id))
            })
            .unwrap_or(false);
        if !held {
            return Err(Refusal::UnknownEntity);
        }
        if slots.is_empty() || slots.len() != stacks.len() {
            return Err(Refusal::InvalidData);
        }
        let host = self.lan.as_mut().ok_or(Refusal::Stale)?;
        let slots = slots
            .iter()
            .zip(&stacks)
            .map(|(slot, stack)| (*slot as u8, host.hub.stack(stack)))
            .collect();
        let packet = C::SetEquipment(play::SetEquipment { id, slots });
        if !fits_frame(&packet) {
            return Err(Refusal::InvalidData);
        }
        if self.native_send(uuid, packet) {
            Ok(())
        } else {
            Err(Refusal::NoConnection)
        }
    }

    /// Turns a real entity for one viewer: a rotation and a head packet to that player alone.
    pub(super) fn entity_set_rotation_for(
        &mut self,
        entity: EntityRef,
        viewer: PlayerRef,
        yaw: f32,
        pitch: f32,
        head_yaw: f32,
    ) -> bool {
        if ![yaw, pitch, head_yaw].iter().all(|v| v.is_finite()) {
            return false;
        }
        let Ok(uuid) = self.client_entity_viewer(viewer) else {
            return false;
        };
        if self.native_entity_target(entity).is_none() {
            return false;
        }
        let id = entity.id() as i32;
        let turn = C::MoveEntityRot(play::MoveEntityRot(play::MoveEntity {
            id,
            delta: None,
            rotation: Some((pack_degrees(yaw), pack_degrees(pitch))),
            on_ground: true,
        }));
        let head = C::RotateHead(play::RotateHead {
            id,
            head_yaw: pack_degrees(head_yaw),
        });
        self.native_send(uuid, turn) && self.native_send(uuid, head)
    }

    /// Takes a fake entity off the viewer's client.
    pub(super) fn player_remove_client_entity(
        &mut self,
        viewer: PlayerRef,
        id: i32,
    ) -> Result<(), Refusal> {
        let uuid = self.client_entity_viewer(viewer)?;
        if !self.forget_client_entity(uuid, id) {
            return Err(Refusal::UnknownEntity);
        }
        let packet = C::RemoveEntities(play::RemoveEntities { ids: vec![id] });
        if self.native_send(uuid, packet) {
            Ok(())
        } else {
            Err(Refusal::NoConnection)
        }
    }

    /// Keeps (or lets go of) one viewer's data for an entity, and sends it now.
    pub(super) fn player_watch_entity_data(
        &mut self,
        viewer: PlayerRef,
        entity: EntityRef,
        data: Option<EntityViewData>,
    ) -> Result<bool, EntityViewError> {
        let values = match &data {
            Some(data) => Some(self.entity_view_values(data)?),
            None => None,
        };
        if let (Some(data), Some(_)) = (&data, &values) {
            // The same checks and the first send as a one-off.
            self.player_send_entity_data(viewer, entity, data.clone())?;
        } else {
            if !self.is_logical_server() {
                return Err(EntityViewError::Client);
            }
            if self.native_lifecycle.epoch() != Some(viewer.entity().epoch()) {
                return Err(EntityViewError::Stale);
            }
            if self.native_lifecycle.epoch() != Some(entity.epoch()) {
                return Err(EntityViewError::StaleEntity);
            }
        }
        let uuid = self
            .entity_uuid(entity)
            .ok_or(EntityViewError::StaleEntity)?;
        let host = self.lan.as_mut().ok_or(EntityViewError::Stale)?;
        host.hub
            .with_viewer_tracker(viewer.uuid(), |t| t.watch_entity_data(uuid, values))
            .ok_or(EntityViewError::NoConnection)
    }

    /// The body of a `ClientboundSetPlayerTeamPacket`, without its packet id.
    pub(super) fn team_packet_body(
        &mut self,
        team: TeamPacketSpec,
    ) -> Result<Vec<u8>, TeamPacketError> {
        if !self.is_logical_server() {
            return Err(TeamPacketError::Client);
        }
        let parameters = |game: &Self, p: &mod_api::TeamParameters| {
            let text = |t: &mod_api::Text| {
                game.text_to_nbt(t)
                    .map_err(|_| TeamPacketError::InvalidText)
            };
            Ok::<_, TeamPacketError>(play::TeamParameters {
                display_name: text(&p.display_name)?,
                prefix: text(&p.prefix)?,
                suffix: text(&p.suffix)?,
                name_tag_visibility: p.name_tag_visibility,
                collision_rule: p.collision_rule,
                color: p.color,
                options: p.options,
            })
        };
        let packet = match team {
            TeamPacketSpec::Create {
                name,
                parameters: p,
                players,
            } => play::SetPlayerTeam {
                name,
                method: 0,
                parameters: Some(parameters(self, &p)?),
                players,
            },
            TeamPacketSpec::Remove { name } => play::SetPlayerTeam {
                name,
                method: 1,
                parameters: None,
                players: Vec::new(),
            },
            TeamPacketSpec::Update {
                name,
                parameters: p,
            } => play::SetPlayerTeam {
                name,
                method: 2,
                parameters: Some(parameters(self, &p)?),
                players: Vec::new(),
            },
            TeamPacketSpec::Join { name, players } => play::SetPlayerTeam {
                name,
                method: 3,
                parameters: None,
                players,
            },
            TeamPacketSpec::Leave { name, players } => play::SetPlayerTeam {
                name,
                method: 4,
                parameters: None,
                players,
            },
            _ => return Err(TeamPacketError::InvalidName),
        };
        const LIMIT: usize = 32767;
        if packet.name.chars().count() > LIMIT
            || packet.players.iter().any(|p| p.chars().count() > LIMIT)
        {
            return Err(TeamPacketError::InvalidName);
        }
        let mut w = Writer::new();
        <play::SetPlayerTeam as Codec<play::SetPlayerTeam>>::write(&packet, &mut w);
        Ok(w.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::buf::Reader;

    fn item(index: u8, serializer: i32, value: Vec<u8>) -> EntityDataItem {
        EntityDataItem::new(index, serializer, value)
    }

    /// An entry decodes whole as its serializer, or the spawn is refused before anything is sent.
    #[test]
    fn data_entries_must_decode_as_their_serializer() {
        let byte = horizon_protocol::entity_data::serializer::BYTE;
        assert_eq!(
            decode_items(&[item(0, byte, vec![0x40])]),
            Some(vec![(0, byte, Value::Byte(0x40))])
        );
        assert_eq!(decode_items(&[]), Some(Vec::new()));
        // A byte serializer with no value, an index that is the list's end, and trailing bytes.
        assert_eq!(decode_items(&[item(0, byte, vec![])]), None);
        assert_eq!(decode_items(&[item(0xFF, byte, vec![0])]), None);
        assert_eq!(decode_items(&[item(0, byte, vec![1, 2])]), None);
        assert_eq!(decode_items(&[item(0, 9999, vec![1])]), None);
    }

    /// The id block is above what the level hands out, and a fake entity's UUID follows its id.
    #[test]
    fn fake_ids_and_uuids_are_apart_from_real_ones() {
        let uuid = fake_uuid(crate::lan::entity::CLIENT_ENTITY_BASE + 5);
        assert_ne!(uuid, fake_uuid(crate::lan::entity::CLIENT_ENTITY_BASE + 6));
        assert_eq!(pack_degrees(180.0), -128);
        assert_eq!(pack_degrees(90.0), 64);
    }

    /// A team packet body reads back as the packet it was made from.
    #[test]
    fn a_team_body_reads_back_as_its_packet() {
        let parameters = play::TeamParameters {
            display_name: horizon_core::nbt::Tag::String("t".into()),
            prefix: horizon_core::nbt::Tag::String("".into()),
            suffix: horizon_core::nbt::Tag::String("".into()),
            name_tag_visibility: 1,
            collision_rule: 0,
            color: Some(14),
            options: 0,
        };
        let packet = play::SetPlayerTeam {
            name: "csmp_glow_red".into(),
            method: 0,
            parameters: Some(parameters.clone()),
            players: vec!["Alex".into()],
        };
        let mut w = Writer::new();
        <play::SetPlayerTeam as Codec<play::SetPlayerTeam>>::write(&packet, &mut w);
        let read =
            <play::SetPlayerTeam as Codec<play::SetPlayerTeam>>::read(&mut Reader::new(&w.data))
                .unwrap();
        assert_eq!(read, packet);
    }
}
