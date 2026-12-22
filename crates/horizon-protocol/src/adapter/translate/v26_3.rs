//! 26.4 added `Zombie.DATA_FROSTBITE_CONVERSION_ID` at 19, so 26.3's ZombieVillager reads its
//! converting, villager data and finalized entries at 19/20/21 (26.4's are 20/21/22).
use super::*;
use crate::adapter::pinned_ids::entity_type as et;

/// Keeps the entity types 26.4's entity data is read by (pinned ids): the server's own numbering is
/// mapped up as the entity is added, and forgotten when it is removed.
pub fn clientbound(
    session: &Session,
    state: State,
    id: i32,
    payload: &[u8],
) -> Result<Option<Vec<u8>>> {
    use packet_ids::play::clientbound as cb;
    Ok(match (state, id) {
        (State::Play, cb::ADD_ENTITY) => {
            let mut r = Reader::new(payload);
            let entity = r.varint()?;
            r.uuid()?;
            let kind = r.varint()?;
            if let Some(ids) = session.version.ids()
                && let Some(kind) = ids.entity_type.up(kind)
            {
                session.kinds.lock().unwrap().insert(entity, kind);
            }
            None
        }
        (State::Play, cb::REMOVE_ENTITIES) => {
            let mut r = Reader::new(payload);
            let n = r.count(r.remaining())?;
            let mut kinds = session.kinds.lock().unwrap();
            for _ in 0..n {
                kinds.remove(&r.varint()?);
            }
            None
        }
        _ => None,
    })
}

/// 26.3's ZombieVillager data as 26.4 reads it: its entries move up one index.
pub fn entity_data(session: &Session, data: &mut play::SetEntityData) {
    let Some(kind) = session.kinds.lock().unwrap().get(&data.id).copied() else {
        return;
    };
    if kind != et::ZOMBIE_VILLAGER {
        return;
    }
    for (index, _, _) in &mut data.values {
        if matches!(*index, 19..=21) {
            *index += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_data::{Value, serializer};

    fn zombie_villager_data() -> play::SetEntityData {
        play::SetEntityData {
            id: 7,
            values: vec![
                (19, serializer::BOOLEAN, Value::Bool(true)),
                (20, serializer::VILLAGER_DATA, Value::Ids(vec![0, 1, 2])),
                (21, serializer::BOOLEAN, Value::Bool(true)),
            ],
        }
    }

    #[test]
    fn zombie_villager_data_moves_up_one_index() {
        let session = Session::new(ServerVersion::V26_3);
        session.kinds.lock().unwrap().insert(7, et::ZOMBIE_VILLAGER);
        let mut data = zombie_villager_data();
        entity_data(&session, &mut data);
        assert_eq!(
            data.values
                .iter()
                .map(|(index, _, _)| *index)
                .collect::<Vec<_>>(),
            vec![20, 21, 22]
        );
    }

    #[test]
    fn a_26_3_server_s_zombie_villager_reaches_the_pinned_client_at_26_4_s_indexes() {
        let session = Session::new(ServerVersion::V26_3);
        session.kinds.lock().unwrap().insert(7, et::ZOMBIE_VILLAGER);
        let body = strip_id(play::Clientbound::SetEntityData(zombie_villager_data()).encode());
        let (id, out) = crate::adapter::translate::clientbound(
            &session,
            State::Play,
            packet_ids::play::clientbound::SET_ENTITY_DATA,
            &body,
        )
        .unwrap()
        .unwrap();
        assert_eq!(id, packet_ids::play::clientbound::SET_ENTITY_DATA);
        let out = out.expect("the data is rewritten");
        let play::Clientbound::SetEntityData(data) =
            play::Clientbound::decode(packet_ids::play::clientbound::SET_ENTITY_DATA, &out)
                .unwrap()
        else {
            panic!("not entity data")
        };
        assert_eq!(
            data.values
                .iter()
                .map(|(index, _, _)| *index)
                .collect::<Vec<_>>(),
            vec![20, 21, 22]
        );
    }

    #[test]
    fn a_26_3_add_entity_keeps_the_pinned_kind() {
        let session = Session::new(ServerVersion::V26_3);
        let kind = session
            .version
            .ids()
            .unwrap()
            .entity_type
            .down(et::ZOMBIE_VILLAGER)
            .unwrap();
        let add = play::AddEntity {
            id: 7,
            uuid: 9,
            kind,
            position: [1.5, 64.0, -3.25],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 64,
            head_yaw: 64,
            data: 0,
        };
        let body = strip_id(play::Clientbound::AddEntity(add).encode());
        crate::adapter::translate::clientbound(
            &session,
            State::Play,
            packet_ids::play::clientbound::ADD_ENTITY,
            &body,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            session.kinds.lock().unwrap().get(&7),
            Some(&et::ZOMBIE_VILLAGER)
        );
    }

    #[test]
    fn other_kinds_are_left_alone() {
        let session = Session::new(ServerVersion::V26_3);
        session.kinds.lock().unwrap().insert(7, et::ZOMBIE);
        let mut data = zombie_villager_data();
        entity_data(&session, &mut data);
        assert_eq!(
            data.values
                .iter()
                .map(|(index, _, _)| *index)
                .collect::<Vec<_>>(),
            vec![19, 20, 21]
        );
    }
}
