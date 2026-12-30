use super::*;

impl Game<'_> {
    /// An entity the server showed this client is leaving the client's level
    /// (`ClientLevel.removeEntity`), with its state still in place. Client-side.
    pub(in crate::game) fn native_client_entity_leave(
        &mut self,
        entity: EntityRef,
        kind: &str,
        uuid: mod_api::EntityUuid,
        position: [f64; 3],
        reason: mod_api::ClientEntityLeaveReason,
    ) {
        self.fire_client_entity_leave(entity, kind, uuid, position, reason);
    }
}
