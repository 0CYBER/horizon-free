//! The pinned (26.4) clientbound packets a client through 26.3 reads in another layout: 26.4 dropped the
//! hashed biome seed and `isDebug` from the spawn info, sends a biome per block where 26.3 sent one per
//! quart cell, and dropped the explode packet's knockback and sound flag (the push is a separate
//! ClientboundAddEntityMotionPacket, which older clients handle as they are sent it).
//!
//! Entity data: 26.4 added `Zombie.DATA_FROSTBITE_CONVERSION_ID` at 19, so 26.3 drops
//! that field for the zombie types and reads ZombieVillager's converting/villager data/
//! finalized one index lower.
use crate::{
    Result, State,
    adapter::pinned_ids::particle_type,
    buf::{Codec, Opt, Reader, Vec3d, Writer},
    chunk::{self, Paletted, Section, Strategy},
    entity_data::Particle,
    ids as packet_ids,
    packets::play::{self, SoundHolder},
};

/// 26.4 put `DATA_FROSTBITE_CONVERSION_ID` at 19 and moved ZombieVillager's
/// converting, villager data and finalized entries to 20/21/22. 26.3 has no
/// frostbite field: drop 19 for the zombie types, and move ZombieVillager's
/// entries back to 19/20/21. `kind` is the entity's type in the pinned ids,
/// `None` when the caller does not know it, which leaves the data as it is.
pub(super) fn entity_data(kind: Option<i32>, data: &mut play::SetEntityData) {
    use crate::adapter::pinned_ids::entity_type as et;
    match kind {
        Some(et::ZOMBIE | et::HUSK | et::DROWNED | et::FROSTBITE | et::ZOMBIFIED_PIGLIN) => {
            data.values.retain(|(index, _, _)| *index != 19);
        }
        Some(et::ZOMBIE_VILLAGER) => {
            data.values.retain(|(index, _, _)| *index != 19);
            for (index, _, _) in &mut data.values {
                if matches!(*index, 20..=22) {
                    *index -= 1;
                }
            }
        }
        _ => {}
    }
}

/// The pinned clientbound packet `id` in 26.3's layout; `None` when 26.3 lays it out alike. `spawn_info`
/// is false when the login or respawn is already in an older layout (`layout_26_2` wrote it), and
/// `explode` when an explode payload is still in 26.4's (a 26.3 client's, which `world`'s 26.2
/// conversion is skipped for).
pub(super) fn clientbound(
    state: State,
    id: i32,
    payload: &[u8],
    spawn_info: bool,
    biome_bits: u8,
    explode: bool,
) -> Result<Option<Vec<u8>>> {
    use packet_ids::play::clientbound as cb;
    if state != State::Play {
        return Ok(None);
    }
    Ok(match id {
        cb::LOGIN if spawn_info => Some(spawn_info_down(payload, true)?),
        cb::RESPAWN if spawn_info => Some(spawn_info_down(payload, false)?),
        cb::LEVEL_CHUNK_WITH_LIGHT => Some(level_chunk(payload, biome_bits)?),
        cb::CHUNKS_BIOMES => Some(chunks_biomes(payload, biome_bits)?),
        cb::EXPLODE if explode => Some(explode_down(payload)?),
        _ => None,
    })
}

/// 26.4's explode in 26.3's layout (still in the pinned ids where it starts): the knockback is
/// empty here, as 26.4 sends the push as its own packet; a missing particle or sound takes the
/// explosion particle and the empty sound 26.3's packet always carries, with its flag saying
/// whether the sound plays.
fn explode_down(payload: &[u8]) -> Result<Vec<u8>> {
    let e = play::Explode::read(&mut Reader::new(payload))?;
    let plays = e.sound.is_some();
    Ok(super::write_in_client_ids(|w| {
        Vec3d::write(&e.center, w);
        w.f32(e.radius);
        w.i32(e.block_count);
        <Opt<Vec3d>>::write(&None, w);
        e.particle
            .unwrap_or(Particle {
                id: particle_type::EXPLOSION,
                data: None,
            })
            .write(w);
        SoundHolder::write(
            &e.sound
                .unwrap_or((-1, Some(("minecraft:intentionally_empty".into(), None)))),
            w,
        );
        w.varint(e.block_particles.len() as i32);
        for b in &e.block_particles {
            b.particle.write(w);
            w.f32(b.scaling);
            w.f32(b.speed);
            w.varint(b.weight);
        }
        w.bool(plays);
    }))
}

/// 26.3's CommonPlayerSpawnInfo carries the hashed seed after the dimension and `isDebug` after the previous
/// game type. Through 26.3 the client zooms its biomes with that seed; the server zoomed these (26.4), and
/// the quart cells they are cut back to ([`chunk::noise_biomes_of`]) zoom with any seed alike, so 0. 26.4
/// no longer tells a client it is in a debug world, so neither does this.
fn spawn_info_down(payload: &[u8], login: bool) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    if login {
        r.i32()?;
        r.bool()?;
        let n = r.count(r.remaining())?;
        for _ in 0..n {
            r.string(32767)?;
        }
        for _ in 0..3 {
            r.varint()?;
        }
        for _ in 0..3 {
            r.bool()?;
        }
    }
    r.varint()?;
    r.string(32767)?;
    let seed_at = r.position();
    r.varint()?;
    crate::buf::OptVarInt::read(&mut r)?;
    let debug_at = r.position();
    let mut w = Writer::new();
    w.bytes(&payload[..seed_at]);
    w.i64(0);
    w.bytes(&payload[seed_at..debug_at]);
    w.bool(false);
    w.bytes(&payload[debug_at..]);
    Ok(w.data)
}

fn level_chunk(payload: &[u8], biome_bits: u8) -> Result<Vec<u8>> {
    let mut p = play::LevelChunkWithLight::read(&mut Reader::new(payload))?;
    let mut r = Reader::new(&p.chunk.buffer);
    let mut sections = Vec::new();
    while r.remaining() > 0 {
        let mut s = Section::read(&mut r, 0, 0)?;
        s.biomes = chunk::noise_biomes_of(&s.biomes, biome_bits);
        sections.push(s);
    }
    p.chunk.buffer = chunk::ChunkData::from_sections(&sections);
    let mut w = Writer::new();
    play::LevelChunkWithLight::write(&p, &mut w);
    Ok(w.data)
}

fn chunks_biomes(payload: &[u8], biome_bits: u8) -> Result<Vec<u8>> {
    let mut p = play::ChunksBiomes::read(&mut Reader::new(payload))?;
    for c in &mut p.chunks {
        let mut r = Reader::new(&c.buffer);
        let mut biomes = Vec::new();
        while r.remaining() > 0 {
            let blocks = Paletted::read(&mut r, Strategy::BlockBiomes, 0)?;
            biomes.push(chunk::noise_biomes_of(&blocks, biome_bits));
        }
        *c = play::ChunkBiomeData::from_biomes(c.pos, &biomes);
    }
    let mut w = Writer::new();
    play::ChunksBiomes::write(&p, &mut w);
    Ok(w.data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{ServerVersion, translate};

    /// ZombieVillager.DATA_CONVERTING_ID, DATA_VILLAGER_DATA and the finalized
    /// flag sit one index higher in 26.4; a 26.3 client reads 19/20/21.
    #[test]
    fn zombie_villager_data_goes_back_one_index() {
        use crate::adapter::pinned_ids::entity_type as et;
        use crate::entity_data::{Value, serializer};
        let mut d = play::SetEntityData {
            id: 1,
            values: vec![
                (20, serializer::BOOLEAN, Value::Bool(true)),
                (21, serializer::VILLAGER_DATA, Value::Ids(vec![0, 1, 2])),
                (22, serializer::BOOLEAN, Value::Bool(true)),
            ],
        };
        entity_data(Some(et::ZOMBIE_VILLAGER), &mut d);
        assert_eq!(
            d.values.iter().map(|(i, _, _)| *i).collect::<Vec<_>>(),
            vec![19, 20, 21]
        );

        // Any other entity keeps its indexes.
        let mut villager = play::SetEntityData {
            id: 2,
            values: vec![(19, serializer::VILLAGER_DATA, Value::Ids(vec![0, 1, 2]))],
        };
        entity_data(Some(et::VILLAGER), &mut villager);
        assert_eq!(villager.values[0].0, 19);
    }

    /// 26.3 has no Zombie.DATA_FROSTBITE_CONVERSION_ID (19): the zombie types
    /// drop it, and ZombieVillager moves its own entries down.
    #[test]
    fn zombie_frostbite_is_dropped_for_26_3() {
        use crate::adapter::pinned_ids::entity_type as et;
        use crate::entity_data::{Value, serializer};
        for kind in [
            et::ZOMBIE,
            et::HUSK,
            et::DROWNED,
            et::FROSTBITE,
            et::ZOMBIFIED_PIGLIN,
        ] {
            let mut d = play::SetEntityData {
                id: 1,
                values: vec![
                    (18, serializer::BOOLEAN, Value::Bool(true)),
                    (19, serializer::BOOLEAN, Value::Bool(true)),
                ],
            };
            entity_data(Some(kind), &mut d);
            assert_eq!(
                d.values,
                vec![(18, serializer::BOOLEAN, Value::Bool(true))],
                "kind {kind}"
            );
        }
        let mut zv = play::SetEntityData {
            id: 2,
            values: vec![
                (19, serializer::BOOLEAN, Value::Bool(true)),
                (20, serializer::BOOLEAN, Value::Bool(true)),
                (21, serializer::VILLAGER_DATA, Value::Ids(vec![0, 1, 2])),
                (22, serializer::BOOLEAN, Value::Bool(true)),
            ],
        };
        entity_data(Some(et::ZOMBIE_VILLAGER), &mut zv);
        assert_eq!(
            zv.values
                .iter()
                .map(|(index, _, _)| *index)
                .collect::<Vec<_>>(),
            vec![19, 20, 21]
        );
    }

    /// A 26.4 respawn reads back with the reader of a 26.3 server's spawn info (translate's).
    #[test]
    fn a_26_3_client_gets_its_spawn_info_back() {
        use packet_ids::play::clientbound as cb;
        let spawn = play::SpawnInfo {
            dimension_type: 2,
            dimension: "minecraft:the_nether".into(),
            game_type: 1,
            previous_game_type: Some(3),
            flat: true,
            last_death: None,
            portal_cooldown: 4,
            sea_level: 32,
        };
        let mut w = Writer::new();
        play::Respawn::write(
            &play::Respawn {
                spawn: spawn.clone(),
                keep: 3,
            },
            &mut w,
        );
        let down = clientbound(State::Play, cb::RESPAWN, &w.data, true, 7, false)
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&down);
        let (back, seed) = translate::spawn_info(&mut r, ServerVersion::V26_3).unwrap();
        assert_eq!((back, seed), (spawn, 0));
        assert_eq!(r.rest(), [3]);
    }
}
