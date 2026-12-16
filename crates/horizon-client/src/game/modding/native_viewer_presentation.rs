//! What one viewer is shown without the server changing: a camera, a profile name, a score's
//! text and a block entity for one player, and an entity shown as another type to everyone.
use super::{
    Game,
    native_entity_view_data::{fits_frame, network_encodable},
};
use horizon_client::lan::data::component_nbt;
use horizon_client::text::Text;
use horizon_core::nbt::Tag;
use horizon_protocol::packets::play::{self, Clientbound as C};
use horizon_world::registry::BlockStateId;
use mod_api::{
    EntityDisguiseRefusal as Disguise, EntityRef, EntityTypeKey, PlayerRef, PlayerWorldRefusal,
    ViewerPresentationRefusal as View,
};

/// `BlockPos.asLong` packs x and z in 26 signed bits and y in 12: a value outside wraps.
const HORIZONTAL: std::ops::Range<i32> = -(1 << 25)..(1 << 25);
const VERTICAL: std::ops::Range<i32> = -(1 << 11)..(1 << 11);

/// `StringUtil.isValidPlayerName`: at most 16 characters, each printable ASCII past the space
/// (the client's `ExtraCodecs.PLAYER_NAME` refuses others); an empty name is no name.
fn valid_profile_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 16 && name.chars().all(|c| ('!'..='~').contains(&c))
}

fn view(refusal: PlayerWorldRefusal) -> View {
    match refusal {
        PlayerWorldRefusal::Client => View::Client,
        PlayerWorldRefusal::NoConnection => View::NoConnection,
        _ => View::Stale,
    }
}

impl Game<'_> {
    /// `ClientboundSetCameraPacket` to that player: the entity's network id, or their own.
    pub(super) fn player_set_camera_entity(
        &mut self,
        player: PlayerRef,
        entity: Option<EntityRef>,
    ) -> Result<(), View> {
        let conn = self.player_connection(player).map_err(view)?;
        let camera_id = match entity {
            Some(entity) => {
                if self.native_lifecycle.epoch() != Some(entity.epoch())
                    || self.native_entity_target(entity).is_none()
                {
                    return Err(View::StaleEntity);
                }
                i32::try_from(entity.id()).map_err(|_| View::StaleEntity)?
            }
            None => i32::try_from(player.entity().id()).map_err(|_| View::Stale)?,
        };
        if self.native_send(player.uuid(), C::SetCamera(play::SetCamera { camera_id })) {
            // Kept so a client that loses the entity (it is shown as another type) gets the camera back.
            let target = entity.and_then(|entity| self.entity_uuid(entity));
            if let Some(host) = self.lan.as_mut() {
                host.hub.update_guest(conn, |g| g.camera_target = target);
            }
            Ok(())
        } else {
            Err(View::NoConnection)
        }
    }

    /// The name other clients' player list gives the player; they see it once the player is
    /// sent to them again.
    pub(super) fn player_set_profile_name(
        &mut self,
        player: PlayerRef,
        name: Option<&str>,
    ) -> Result<(), View> {
        let conn = self.player_connection(player).map_err(view)?;
        if name.is_some_and(|name| !valid_profile_name(name)) {
            return Err(View::InvalidName);
        }
        let host = self.lan.as_mut().ok_or(View::Stale)?;
        host.hub
            .update_guest(conn, |g| g.profile_name = name.map(str::to_owned))
            .ok_or(View::Stale)
    }

    /// `ClientboundSetScorePacket` to that player for the objective shown in `slot`, with the
    /// text as a fixed number format.
    pub(super) fn player_set_display_score_text(
        &mut self,
        player: PlayerRef,
        slot: &str,
        target: &str,
        score: i32,
        text: Option<Text>,
    ) -> Result<(), View> {
        self.player_connection(player).map_err(view)?;
        if target.is_empty() {
            return Err(View::EmptyTarget);
        }
        // `SetScore.owner` is a `Str` on the wire: over 32767 UTF-16 units the client
        // could not decode the packet, so refuse before sending anything.
        if target.encode_utf16().count() > 32767 {
            return Err(View::TooLarge);
        }
        self.load_scoreboard();
        let objective = self
            .score
            .board
            .display_objective(slot)
            .map(|o| o.name.clone())
            .ok_or(View::NoObjective)?;
        let number_format = match text {
            Some(text) => {
                let tag = component_nbt(&text.component());
                if !network_encodable(&tag) {
                    return Err(View::TooLarge);
                }
                Some(play::NumberFormat::Fixed(tag))
            }
            // No text: the format the board keeps for this score comes back (none sent would
            // clear it for this client).
            None => horizon_client::lan::scoreboard::wire_number_format(
                self.score
                    .board
                    .scores
                    .get(target)
                    .and_then(|scores| scores.get(&objective))
                    .and_then(|s| s.number_format.as_ref()),
            ),
        };
        // The score keeps the display name it has: the packet would clear it otherwise.
        let display = self
            .score
            .board
            .scores
            .get(target)
            .and_then(|scores| scores.get(&objective))
            .and_then(|s| s.display.as_ref())
            .map(horizon_client::scoreboard::component_tag);
        let packet = C::SetScore(play::SetScore {
            owner: target.to_owned(),
            objective,
            score,
            display,
            number_format,
        });
        if !fits_frame(&packet) {
            return Err(View::TooLarge);
        }
        if self.native_send(player.uuid(), packet) {
            Ok(())
        } else {
            Err(View::NoConnection)
        }
    }

    /// One `BlockUpdate` and one `BlockEntityData` to that player's client, now.
    pub(super) fn player_show_block_entity(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        state: BlockStateId,
        nbt: horizon_core::nbt::Compound,
    ) -> Result<(), View> {
        self.player_connection(player).map_err(view)?;
        let [x, y, z] = pos;
        if !(HORIZONTAL.contains(&x) && VERTICAL.contains(&y) && HORIZONTAL.contains(&z)) {
            return Err(View::PositionNotSendable { pos });
        }
        if self.pack.assets.registry.state(state).is_none() {
            return Err(View::UnknownState);
        }
        let host = self.lan.as_ref().ok_or(View::Stale)?;
        let kind = host
            .hub
            .encoder
            .entity_type(state.0)
            .ok_or(View::NoBlockEntity)?;
        let tag = Tag::Compound(nbt);
        if !network_encodable(&tag) {
            return Err(View::TooLarge);
        }
        let data = C::BlockEntityData(play::BlockEntityData { pos, kind, tag });
        if !fits_frame(&data) {
            return Err(View::TooLarge);
        }
        let update = C::BlockUpdate(play::BlockUpdate {
            pos,
            state: state.0 as i32,
        });
        if self.native_send_all(player.uuid(), vec![update, data]) {
            Ok(())
        } else {
            Err(View::NoConnection)
        }
    }

    /// Shows the entity to every client as the type `kind`, or as itself with `None`.
    pub(super) fn entity_set_disguise(
        &mut self,
        entity: EntityRef,
        kind: Option<EntityTypeKey>,
    ) -> Result<(), Disguise> {
        if !self.is_logical_server() {
            return Err(Disguise::Client);
        }
        if self.native_lifecycle.epoch() != Some(entity.epoch()) {
            return Err(Disguise::StaleEntity);
        }
        let uuid = self.entity_uuid(entity).ok_or(Disguise::StaleEntity)?;
        let kind = kind.map(|key| self.entity_type_key_id(key));
        let host = self.lan.as_mut().ok_or(Disguise::StaleEntity)?;
        // A player needs a Tab list entry to be drawn, and a type of a mod is one the clients lack.
        if let Some(kind) = &kind
            && (kind == "minecraft:player" || !host.hub.entity_type_known(kind))
        {
            return Err(Disguise::Unsupported);
        }
        host.hub.set_disguise(uuid, kind.as_deref());
        Ok(())
    }
}
