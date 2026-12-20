//! 1.21.10's packets in 1.21.8's layout for a 1.21.8 client (and 1.21.7, protocol 772): the mirror of `translate`'s
//! `mod v1_21_8` (1.21.8 to 1.21.10). Six packets change layout: add_entity, set_entity_motion and add_entity_motion (the LpVec3
//! velocity becomes three shorts), set_default_spawn_position (the dimension name and the pitch go),
//! player_rotation (the relative flags go) and explode (the radius, the block count and the block particles go).
//! Entity data: a player's main hand and skin parts move back to 18 and 17, its hearts and score to 15 and 16, and
//! the shoulder data (19, 20), which 1.21.8 sends as a compound tag, moves to the markers `EntityData::write` writes
//! as those compounds.
//!
//! The 1.21.10 entity data steps come before this one ([`entity_data`] reads 1.21.10's indexes and types). The
//! debug packets 1.21.10 added and the serverbound debug subscription have no 1.21.8 counterpart the id tables
//! pair them with, so they are dropped there, and nothing here touches serverbound packets.
use crate::{
    Result, State,
    adapter::translate::{v1_21_8::VELOCITY_UNIT, v1_21_10::PLAYER},
    buf::{Codec, LpVec3, Opt, Reader, Vec3d, Writer},
    entity_data::{SHOULDER_LEFT_MARK, SHOULDER_RIGHT_MARK},
    ids as packet_ids,
    packets::play::{self, SoundHolder},
};

/// The pinned clientbound packet `id` (`payload` in 1.21.10's layout) in 1.21.8's layout; `None` when laid out
/// alike.
pub(super) fn clientbound(state: State, id: i32, payload: &[u8]) -> Result<Option<Vec<u8>>> {
    use packet_ids::play::clientbound as cb;
    if state != State::Play {
        return Ok(None);
    }
    Ok(match id {
        cb::ADD_ENTITY => Some(add_entity(payload)?),
        cb::SET_ENTITY_MOTION | cb::ADD_ENTITY_MOTION => Some(set_entity_motion(payload)?),
        cb::SET_DEFAULT_SPAWN_POSITION => Some(spawn_position(payload)?),
        cb::PLAYER_ROTATION => Some(player_rotation(payload)?),
        cb::EXPLODE => Some(explode(payload)?),
        _ => None,
    })
}

/// A velocity component as 1.21.8's short: 1/8000 of a block per tick, clamped to the short's range.
fn to_short(v: f64) -> i16 {
    (v * VELOCITY_UNIT)
        .round()
        .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

/// add_entity: the LpVec3 after the position becomes three shorts after the data.
fn add_entity(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let mut w = Writer::new();
    w.varint(r.varint()?);
    w.uuid(r.uuid()?);
    w.varint(r.varint()?);
    for _ in 0..3 {
        w.f64(r.f64()?);
    }
    let velocity = LpVec3::read(&mut r)?;
    let angles = [r.u8()?, r.u8()?, r.u8()?];
    let data = r.varint()?;
    w.bytes(&angles);
    w.varint(data);
    for v in velocity {
        w.i16(to_short(v));
    }
    Ok(w.data)
}

/// set_entity_motion: the LpVec3 becomes three shorts.
fn set_entity_motion(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let mut w = Writer::new();
    w.varint(r.varint()?);
    for v in LpVec3::read(&mut r)? {
        w.i16(to_short(v));
    }
    Ok(w.data)
}

/// set_default_spawn_position: the dimension name goes, and the pitch; the yaw is the one angle.
fn spawn_position(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let _dimension = r.string(32767)?;
    let position = r.i64()?;
    let yaw = r.f32()?;
    let _pitch = r.f32()?;
    let mut w = Writer::new();
    w.i64(position);
    w.f32(yaw);
    Ok(w.data)
}

/// player_rotation: the relative flags go. 1.21.8 has no relative rotation, so a relative one is sent as the
/// absolute angle it names, which is wrong.
// TODO(step1.21.8): a relative rotation (flag set) is read as absolute; 1.21.8 has no way to send one.
fn player_rotation(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let yaw = r.f32()?;
    r.bool()?;
    let pitch = r.f32()?;
    r.bool()?;
    let mut w = Writer::new();
    w.f32(yaw);
    w.f32(pitch);
    Ok(w.data)
}

/// explode: the centre, the knockback, the particle and the sound stay; the radius, the block count and the block
/// particles go. The payload is in 26.3's layout (26.2's from `world`, the steps above having
/// converted 26.4's to it): a non-optional particle and sound, the block particles and the
/// sound flag after them, all dropped here but the particle and sound.
fn explode(payload: &[u8]) -> Result<Vec<u8>> {
    let (center, knockback, mut particle, mut sound) = super::read_in_client_ids(|| {
        let mut r = Reader::new(payload);
        let center = Vec3d::read(&mut r)?;
        r.f32()?;
        r.i32()?;
        let knockback = <Opt<Vec3d>>::read(&mut r)?;
        Ok((
            center,
            knockback,
            crate::entity_data::Particle::read(&mut r)?,
            SoundHolder::read(&mut r)?,
        ))
    })?;
    // The particle and sound were read back as pinned ids; the client reads its own. Unmapped
    // ids keep the pinned ones here: in production `world::explode` drops/silences those first.
    if let Some(ids) = super::CLIENT_IDS.get() {
        let _ = super::explode_renumber(ids, &mut particle, &mut sound);
    }
    Ok(super::write_in_client_ids(|w| {
        Vec3d::write(&center, w);
        <Opt<Vec3d>>::write(&knockback, w);
        particle.write(w);
        SoundHolder::write(&sound, w);
    }))
}

/// Entity data of a player, 1.21.10's layout to 1.21.8's (translate's `v1_21_8::entity_data`, reversed), after
/// [`super::step_1_21_10::entity_data`]. `kind` is the entity's type in the pinned ids, `None` when the caller
/// doesn't know it, which leaves the data as it is.
pub(super) fn entity_data(kind: Option<i32>, data: &mut play::SetEntityData) {
    let Some(kind) = kind else {
        return;
    };
    if kind != PLAYER {
        return;
    }
    // The shoulder data is a compound tag in 1.21.8: it keeps its value under a marker index, and EntityData::write
    // writes it as the compound (a parrot with its variant, or an empty one).
    for (index, _, _) in &mut data.values {
        *index = match *index {
            15 => 18,
            16 => 17,
            17 => 15,
            18 => 16,
            19 => SHOULDER_LEFT_MARK,
            20 => SHOULDER_RIGHT_MARK,
            other => other,
        };
    }
}

#[cfg(test)]
mod tests {
    //! Each change written here is read back with `translate`'s 1.21.8 reader: the full chain, 1.21.8's layout
    //! to 1.21.10's and back again, byte for byte where the layouts carry the same information.
    use super::*;
    use crate::{
        adapter::{ServerVersion, session::Session, translate},
        entity_data::{Value, serializer as ser},
    };

    /// 1.21.8's packet, read by translate's 1.21.8 reader, then written back by this step.
    fn round_trip(session: &Session, id: i32, body: &[u8]) -> Vec<u8> {
        let up = translate::client_layout_v1_21_8::clientbound(session, State::Play, id, body)
            .unwrap()
            .expect("1.21.8 packet has a 1.21.10 layout");
        clientbound(State::Play, id, &up)
            .unwrap()
            .expect("1.21.10 packet has a 1.21.8 layout")
    }

    fn short_velocity_body(entity: i32) -> Vec<u8> {
        let mut w = Writer::new();
        w.varint(entity);
        w.uuid(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        w.varint(5);
        w.f64(1.5);
        w.f64(-64.25);
        w.f64(3.0);
        w.u8(10);
        w.u8(200);
        w.u8(7);
        w.varint(9);
        w.i16(1343);
        w.i16(-2000);
        w.i16(0);
        w.data
    }

    #[test]
    fn add_entity_round_trips_through_an_lpvec3() {
        let session = Session::new(ServerVersion::V1_21_8);
        let body = short_velocity_body(0);
        assert_eq!(
            round_trip(&session, packet_ids::play::clientbound::ADD_ENTITY, &body),
            body
        );
    }

    #[test]
    fn set_entity_motion_round_trips_through_an_lpvec3() {
        let session = Session::new(ServerVersion::V1_21_8);
        let mut w = Writer::new();
        w.varint(42);
        w.i16(-1343);
        w.i16(8000);
        w.i16(12);
        let body = w.data;
        let id = packet_ids::play::clientbound::SET_ENTITY_MOTION;
        assert_eq!(round_trip(&session, id, &body), body);
    }

    #[test]
    fn spawn_position_and_rotation_round_trip() {
        let session = Session::new(ServerVersion::V1_21_8);
        let mut w = Writer::new();
        w.i64(0x1234_5678);
        w.f32(90.0);
        let spawn = w.data;
        let id = packet_ids::play::clientbound::SET_DEFAULT_SPAWN_POSITION;
        assert_eq!(round_trip(&session, id, &spawn), spawn);

        let mut w = Writer::new();
        w.f32(-45.5);
        w.f32(12.25);
        let rotation = w.data;
        let id = packet_ids::play::clientbound::PLAYER_ROTATION;
        assert_eq!(round_trip(&session, id, &rotation), rotation);
    }

    #[test]
    fn explode_particle_and_sound_take_1_21_8_ids() {
        let session = Session::new(ServerVersion::V1_21_8);
        let _ids =
            super::super::ClientIds(super::super::CLIENT_IDS.replace(ServerVersion::V1_21_8.ids()));
        // 1.21.8's own bytes: the block-crack particle (28 there, 36 pinned) with its
        // block state (901 there, 1000 pinned), and generic.explode (615 there, 703 pinned).
        let mut w = Writer::new();
        w.f64(10.0);
        w.f64(64.0);
        w.f64(-3.0);
        w.bool(false); // no knockback
        w.varint(28);
        w.varint(901);
        w.varint(616); // the sound, by id + 1
        let body = w.data;
        let id = packet_ids::play::clientbound::EXPLODE;
        assert_eq!(round_trip(&session, id, &body), body);
    }

    #[test]
    fn explode_drops_what_1_21_8_never_sent() {
        let session = Session::new(ServerVersion::V1_21_8);
        let mut w = Writer::new();
        w.f64(10.0);
        w.f64(64.0);
        w.f64(-3.0);
        w.bool(true); // a knockback
        w.f64(0.5);
        w.f64(0.0);
        w.f64(-0.25);
        w.varint(0); // the particle (no data)
        w.varint(5); // the sound, by id + 1
        let body = w.data;
        let id = packet_ids::play::clientbound::EXPLODE;
        assert_eq!(round_trip(&session, id, &body), body);

        // And the 1.21.10 side: the radius and count it was given, the knockback still there.
        let up = translate::client_layout_v1_21_8::clientbound(&session, State::Play, id, &body)
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&up);
        assert_eq!(Vec3d::read(&mut r).unwrap(), [10.0, 64.0, -3.0]);
        assert_eq!(r.f32().unwrap(), 3.0);
        assert_eq!(r.i32().unwrap(), 0);
        assert_eq!(<Opt<Vec3d>>::read(&mut r).unwrap(), Some([0.5, 0.0, -0.25]));
    }

    #[test]
    fn a_player_s_main_hand_and_hearts_move_back_to_1_21_8_s_indexes() {
        let session = Session::new(ServerVersion::V1_21_8);
        session.kinds.lock().unwrap().insert(2, PLAYER);
        // 1.21.10's order: main hand, skin parts, hearts and score (the shoulders are in the test below).
        let player = play::SetEntityData {
            id: 2,
            values: vec![
                (15, ser::BYTE, Value::Byte(1)),
                (16, ser::BYTE, Value::Byte(0x7f)),
                (17, ser::FLOAT, Value::Float(4.0)),
                (18, ser::INT, Value::Int(3)),
            ],
        };
        let mut d = player.clone();
        entity_data(Some(PLAYER), &mut d);
        assert_eq!(
            d.values,
            vec![
                (18, ser::BYTE, Value::Byte(1)),
                (17, ser::BYTE, Value::Byte(0x7f)),
                (15, ser::FLOAT, Value::Float(4.0)),
                (16, ser::INT, Value::Int(3)),
            ]
        );
        // The way back, by translate's reader, gives 1.21.10's order again.
        let mut back = d.clone();
        translate::client_layout_v1_21_8::entity_data(&session, &mut back);
        assert_eq!(
            back.values,
            vec![
                (15, ser::BYTE, Value::Byte(1)),
                (16, ser::BYTE, Value::Byte(0x7f)),
                (17, ser::FLOAT, Value::Float(4.0)),
                (18, ser::INT, Value::Int(3)),
            ]
        );
    }

    #[test]
    fn a_player_s_shoulders_are_kept_under_their_markers_for_the_writer() {
        let mut d = play::SetEntityData {
            id: 2,
            values: vec![
                (19, ser::OPTIONAL_UNSIGNED_INT, Value::Id(2)),
                (20, ser::OPTIONAL_UNSIGNED_INT, Value::Id(0)),
            ],
        };
        entity_data(Some(PLAYER), &mut d);
        assert_eq!(
            d.values,
            vec![
                (SHOULDER_LEFT_MARK, ser::OPTIONAL_UNSIGNED_INT, Value::Id(2)),
                (
                    SHOULDER_RIGHT_MARK,
                    ser::OPTIONAL_UNSIGNED_INT,
                    Value::Id(0)
                ),
            ]
        );
    }

    #[test]
    fn an_unknown_kind_is_left_alone() {
        let mut d = play::SetEntityData {
            id: 4,
            values: vec![(18, ser::INT, Value::Int(9))],
        };
        entity_data(None, &mut d);
        assert_eq!(d.values, vec![(18, ser::INT, Value::Int(9))]);
    }
}
