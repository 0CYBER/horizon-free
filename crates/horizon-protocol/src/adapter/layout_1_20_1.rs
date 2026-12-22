//! Protocol 763 has no configuration state. Split its play login before the 764
//! adapter sees it. This does not enable protocol 763 in server negotiation.
use crate::{
    Error, Result,
    buf::{Codec, Ident, Reader, Writer},
};

/// Packet bodies without ids. Deliver registry data in configuration, finish
/// configuration, then deliver login in play (all in the 1.20.2 layout).
#[derive(Debug)]
pub struct JoinGame {
    pub registry_data: Vec<u8>,
    pub login: Vec<u8>,
}

/// Convert a 1.20 or 1.20.1 ClientboundLoginPacket to 1.20.2.
pub fn split_join_game(payload: &[u8]) -> Result<JoinGame> {
    let mut r = Reader::new(payload);
    let mut login = Writer::new();
    login.i32(r.i32()?);
    login.bool(r.bool()?);
    let modes = r.bytes(2)?;
    let levels = r.position();
    for _ in 0..r.count(r.remaining())? {
        Ident::read(&mut r)?;
    }
    login.bytes(r.since(levels));

    // 763 still writes the root name. Remove just that field and let the
    // network NBT reader locate the end under its usual quota and depth limit.
    if r.u8()? != 10 {
        return Err(Error::new("expected a registry compound in 1.20.1 login"));
    }
    let name_len = r.u16()?;
    r.bytes(usize::from(name_len))?;
    let mut registry_data = Vec::with_capacity(1 + r.remaining());
    registry_data.push(10);
    registry_data.extend_from_slice(r.rest());
    let mut r = Reader::new(&registry_data);
    r.nbt()?;
    let registry_end = r.position();

    let spawn = r.position();
    Ident::read(&mut r)?; // dimension type
    Ident::read(&mut r)?; // dimension
    r.i64()?; // hashed seed
    let spawn = r.since(spawn);
    login.varint(r.varint()?); // max players
    login.varint(r.varint()?); // view distance
    login.varint(r.varint()?); // simulation distance
    login.bool(r.bool()?);
    login.bool(r.bool()?);
    login.bool(false); // no limited crafting flag until 764
    login.bytes(spawn);
    login.bytes(modes);
    login.bool(r.bool()?); // debug
    login.bool(r.bool()?); // flat
    let death = r.bool()?;
    login.bool(death);
    if death {
        login.string(&Ident::read(&mut r)?);
        login.i64(r.i64()?);
    }
    login.varint(r.varint()?); // portal cooldown
    if r.remaining() != 0 {
        return Err(Error::new("trailing bytes in 1.20.1 login"));
    }
    registry_data.truncate(registry_end);
    Ok(JoinGame {
        registry_data,
        login: login.data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        adapter::{ServerVersion, Session},
        packets::play,
    };
    use horizon_core::nbt::Tag;

    #[test]
    fn splits_named_root_and_moves_modes_without_a_death_location() {
        let packet = b"\0\0\0\x07\x01\x02\xff\x01\x03a:b\x0a\0\x01x\0\x03a:c\x03a:b12345678\x80\x01\x09\x08\x01\0\x01\0\0\xff\x01";
        let split = split_join_game(packet).unwrap();
        assert_eq!(split.registry_data, [10, 0]);
        assert_eq!(split.login, b"\0\0\0\x07\x01\x01\x03a:b\x80\x01\x09\x08\x01\0\0\x03a:c\x03a:b12345678\x02\xff\x01\0\0\xff\x01");
        for n in 0..packet.len() {
            assert!(split_join_game(&packet[..n]).is_err(), "prefix {n}");
        }
        let mut invalid = packet.to_vec();
        invalid.push(0);
        assert!(split_join_game(&invalid).is_err());
    }

    #[test]
    fn rejects_invalid_dimension_names_and_non_compound_registries() {
        let header = b"\0\0\0\x07\0\x02\xff\x01";
        let spawn = b"\x03a:c\x03a:b12345678\x14\x09\x08\x01\0\x01\0\0\x01";
        let join = |level: &[u8], registry: &[u8]| {
            split_join_game(&[&header[..], level, registry, &spawn[..]].concat())
        };
        let compound = b"\x0a\0\0\0";
        assert!(join(b"\x03a:b", compound).is_ok());
        assert!(join(b"\x03A:b", compound).is_err());
        // A named byte tag would parse as valid NBT, but cannot describe a registry.
        assert!(join(b"\x03a:b", b"\x01\0\0\0").is_err());
    }

    #[test]
    fn custom_dimension_and_death_reach_the_pinned_login() {
        let mut packet = Writer::new();
        packet.bytes(b"\0\0\0\x2a\0\x01\x03\x02");
        packet.string("minecraft:overworld");
        packet.string("test:world");
        let entry = |name: &str, id| {
            Tag::compound([
                ("name", Tag::String(name.into())),
                ("id", Tag::Int(id)),
                ("element", Tag::compound([] as [(&str, Tag); 0])),
            ])
        };
        let registry = Tag::compound([(
            "minecraft:dimension_type",
            Tag::compound([
                ("type", Tag::String("minecraft:dimension_type".into())),
                (
                    "value",
                    Tag::List(vec![entry("test:type", 1), entry("minecraft:overworld", 0)]),
                ),
            ]),
        )]);
        packet.bytes(&[10, 0, 0]);
        packet.bytes(&registry.to_network_bytes().unwrap()[1..]);
        packet.string("test:type");
        packet.string("test:world");
        packet.i64(123);
        packet.bytes(&[20, 8, 6, 0, 1, 0, 1, 1]);
        packet.string("minecraft:the_nether");
        packet.i64(0x0000007fffffd040);
        packet.varint(300);
        let split = split_join_game(&packet.data).unwrap();

        // 764 still carries the hashed seed. The 26.4 login no longer does.
        let mut prefix = Writer::new();
        prefix.bytes(&[0, 0, 0, 42, 0, 2]);
        prefix.string("minecraft:overworld");
        prefix.string("test:world");
        prefix.bytes(&[20, 8, 6, 0, 1, 0]);
        prefix.string("test:type");
        prefix.string("test:world");
        prefix.i64(123);
        assert!(split.login.starts_with(&prefix.data));

        let session = Session::new(ServerVersion::V1_20_2);
        let mut handshake = Writer::new();
        handshake.varint(0);
        handshake.varint(crate::PROTOCOL_VERSION);
        handshake.string("localhost");
        handshake.u16(25565);
        handshake.varint(2);
        session.serverbound(&handshake.data).unwrap();
        let mut profile = Writer::new();
        profile.uuid(1);
        profile.string("Player");
        profile.varint(0);
        session.clientbound(2, profile.data).unwrap();
        session.clientbound(5, split.registry_data).unwrap();
        session.clientbound(2, vec![]).unwrap();
        while session.next_incoming().is_some() {}
        let (id, body) = session.clientbound(0x29, split.login).unwrap().unwrap();
        let play::Clientbound::Login(login) = play::Clientbound::decode(id, &body).unwrap() else {
            panic!("expected login")
        };
        assert_eq!(login.player_id, 42);
        assert_eq!(login.spawn.dimension_type, 1);
        assert_eq!(login.spawn.dimension, "test:world");
        assert!(!login.limited_crafting && login.show_death_screen);
        assert_eq!(login.spawn.portal_cooldown, 300);
        let death = login.spawn.last_death.unwrap();
        assert_eq!(death.dimension, "minecraft:the_nether");
        assert_eq!(death.pos, [1, 64, -3]);
    }
}
