//! The pinned (26.4) clientbound packets a client through 26.3 reads in another layout: 26.4 dropped the
//! hashed biome seed and `isDebug` from the spawn info, sends a biome per block where 26.3 sent one per
//! quart cell, and dropped the explode packet's knockback and sound flag (the push is a separate
//! ClientboundAddEntityMotionPacket, which older clients handle as they are sent it).
use crate::{
    Result, State,
    adapter::pinned_ids::particle_type,
    buf::{Codec, Opt, Reader, Vec3d, Writer},
    chunk::{self, Paletted, Section, Strategy},
    entity_data::Particle,
    ids as packet_ids,
    packets::play::{self, SoundHolder},
};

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
