//! Particles a server sends its players and its clients decode:
//! `ClientboundLevelParticlesPacket` (`ServerLevel.sendParticles`) and
//! `ClientboundExplodePacket` (`ServerLevel.explode`).
use horizon_client::lan::Body;
use horizon_client::lan::containers::within_range;
use horizon_client::lan::guest::Guest;
use horizon_client::lan::hub::Hub;
use horizon_client::particles::{ExplosionParticle, ParticleOptions, ParticleType};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use horizon_protocol::{
    entity_data::{
        LEGACY_AMBIENT_ENTITY_EFFECT_PARTICLE_ID, LEGACY_ENTITY_EFFECT_PARTICLE_ID,
        MOD_PARTICLE_DATA_ID, MOD_PARTICLE_ID, Particle, ParticleData,
        PositionSource as NetworkPositionSource,
    },
    packets::play::{self, Clientbound as C},
};
use horizon_world::registry::BlockStateId;
use mod_api::client::particles::PositionSource;

/// A particle request awaiting delivery to players in its level.
pub struct QueuedParticle {
    pub dimension: &'static str,
    pub options: std::sync::Arc<ParticleOptions>,
    pub state: Option<BlockStateId>,
    pub at: [f64; 3],
    pub spread: [f64; 3],
    /// Per-axis maximum speed used by the packet's ALTERNATIVE randomization.
    pub speed: [f64; 3],
    pub count: i32,
    /// The packet's `RandomizationType` (0 DEFAULT, 1 ALTERNATIVE).
    pub randomization: i32,
    /// `ServerLevel.sendParticles` with `force`: sent to the players within 512 blocks, not 32,
    /// and drawn whatever their particle setting (the packet's `overrideLimiter`).
    pub force: bool,
}

/// `PowderSnowBlock.entityInside`'s server roll. The branch and both float
/// draws follow Java's `getKnownMovement`/`randomBetween` order.
pub fn powder_snow_velocity(known: Vec3, random: &mut impl RandomSource) -> Option<[f64; 3]> {
    horizon_client::powder_snow::particle_velocity(known, random)
}

/// Movement parameters for checking powder-snow particle contacts.
pub struct PowderSnowMotion {
    pub previous: Vec3,
    pub position: Vec3,
    pub bounds: Aabb,
    pub known_movement: Vec3,
    pub living: bool,
}

/// Powder snow blocks contacted along an entity's move, skipping horizontal stillness.
pub fn powder_snow_contacts(
    world: &horizon_client::world::World,
    facts: &horizon_items::blocks::BlockFacts,
    collision: &horizon_world::block_collision::BlockCollisionRegistry,
    motion: PowderSnowMotion,
) -> Vec<BlockPos> {
    if motion.known_movement.x == 0.0 && motion.known_movement.z == 0.0 {
        return Vec::new();
    }
    let near = horizon_client::block_contact::contacts_moving(
        world,
        facts,
        motion
            .bounds
            .move_by(motion.previous.subtract(motion.position)),
        motion.bounds,
    );
    if near & horizon_items::blocks::contact::POWDER_SNOW == 0 {
        return Vec::new();
    }
    horizon_client::powder_snow::contacts(
        motion.previous,
        motion.position,
        motion.bounds,
        motion.living,
        |p| {
            let state = world.block(p.x, p.y, p.z);
            collision.has_context_rule(state) && &*facts.get(state).name == "minecraft:powder_snow"
        },
    )
}

/// Sends a pre-encoded packet (and optional `mod_particle_data` variant) to guests
/// placed in `dimension` whose position matches `in_range`.
pub fn send_hub_nearby(
    hub: &Hub,
    dimension: &str,
    packet: Vec<u8>,
    data_packet: Option<Vec<u8>>,
    horizon_only: bool,
    except: Option<u32>,
    in_range: impl Fn([f64; 3]) -> bool,
) {
    for guest in hub.guests.iter().filter(|g| {
        g.placed && g.dimension == dimension && Some(g.conn) != except && in_range(g.position)
    }) {
        // A vanilla client cannot decode a native mod's particle id; see
        // `Particle::horizon_only`.
        if horizon_only && !guest.is_horizon() {
            continue;
        }
        // A mod particle's own numbers go only to a guest that negotiated them; an older
        // Horizon build is sent the name-only entry it can read.
        match &data_packet {
            Some(data) if guest.negotiated_mod_particle_data() => guest.sender.send(data.clone()),
            _ => guest.sender.send(packet.clone()),
        }
    }
}

/// The options a native mod's particle entry stands for: None when it is not one, and when a
/// number it carries is not finite. A number off the wire is never trusted: a NaN or an
/// infinity would reach the provider as its state, so the particle is dropped.
pub fn mod_particle_options(p: &Particle) -> Option<ParticleOptions> {
    match (p.id, &p.data) {
        (MOD_PARTICLE_ID, Some(ParticleData::Mod(name))) => {
            Some(ParticleOptions::named(name.clone()))
        }
        (MOD_PARTICLE_DATA_ID, Some(ParticleData::ModData(name, data)))
            if data.iter().all(|v| v.is_finite()) =>
        {
            Some(ParticleOptions {
                data: *data,
                ..ParticleOptions::named(name.clone())
            })
        }
        _ => None,
    }
}

/// A native mod particle that carries numbers of its own, as the entry only a guest that
/// negotiated `horizon:mod_particle_data` can read (`MOD_PARTICLE_DATA_ID`). None for any
/// other particle, and for a mod particle whose numbers are all zero (the name-only entry
/// says that).
pub fn mod_particle_with_data(options: &ParticleOptions) -> Option<Particle> {
    let name = options.mod_particle.as_deref()?;
    (options.data != [0.0; 4]).then(|| Particle {
        id: MOD_PARTICLE_DATA_ID,
        data: Some(ParticleData::ModData(name.to_owned(), options.data)),
    })
}

/// One of a packet's `count` particles (`handleParticleEvent`): its position
/// and speed. DEFAULT (0) draws both from a Gaussian; ALTERNATIVE (1) and
/// ALTERNATIVE_WITH_SPEED (2) spread over `[0, dist)`, the first keeping
/// the speeds as they are, the second scaling each by `nextDouble`.
pub fn spread(
    r: &mut impl RandomSource,
    randomization: i32,
    pos: [f64; 3],
    dist: [f64; 3],
    speed: [f64; 3],
) -> ([f64; 3], [f64; 3]) {
    if matches!(randomization, 1 | 2) {
        let at = [0, 1, 2].map(|k| pos[k] + r.next_double() * dist[k]);
        let v = if randomization == 2 {
            [0, 1, 2].map(|k| speed[k] * r.next_double())
        } else {
            speed
        };
        (at, v)
    } else {
        let at = [0, 1, 2].map(|k| pos[k] + r.next_gaussian() * dist[k]);
        (at, [0, 1, 2].map(|k| r.next_gaussian() * speed[k]))
    }
}

/// A protocol or mob-event listener as the API's plain particle data.
pub fn particle_position_source(source: &NetworkPositionSource) -> PositionSource {
    match source {
        NetworkPositionSource::Block(pos) => PositionSource::Block(*pos),
        NetworkPositionSource::Entity { id, y_offset } => PositionSource::Entity {
            id: *id,
            y_offset: *y_offset,
        },
    }
}

/// An ARGB colour as the options' RGBA.
pub fn rgba(argb: i32) -> [f32; 4] {
    let c = |shift: i32| ((argb >> shift) & 255) as f32 / 255.0;
    [c(16), c(8), c(0), c(24)]
}

pub fn rgb(c: [f32; 4]) -> [f32; 3] {
    [c[0], c[1], c[2]]
}

pub fn legacy_effect_options(particle: &Particle) -> Option<ParticleOptions> {
    let ambient = match particle.id {
        LEGACY_ENTITY_EFFECT_PARTICLE_ID => false,
        LEGACY_AMBIENT_ENTITY_EFFECT_PARTICLE_ID => true,
        _ => return None,
    };
    Some(ParticleOptions {
        legacy_entity_effect: Some(ambient),
        ..ParticleOptions::simple(ParticleType::EntityEffect)
    })
}

/// Decode a wire particle's options (other than `Item`, `State`, and `Vibration`,
/// which require client-side item/sprite/entity lookups).
pub fn decode_plain_particle(
    p: &Particle,
    ty: ParticleType,
    older_server: bool,
) -> Option<ParticleOptions> {
    Some(match &p.data {
        None => ParticleOptions::simple(ty),
        Some(ParticleData::ColorScale(c, scale)) => ParticleOptions::dust(rgb(rgba(*c)), *scale),
        Some(ParticleData::ColorScale2(from, to, scale)) => {
            ParticleOptions::dust_transition(rgb(rgba(*from)), rgb(rgba(*to)), *scale)
        }
        Some(ParticleData::ColorPower(c, power)) => ParticleOptions {
            scale: *power,
            ..ParticleOptions::colored(ty, [rgba(*c)[0], rgba(*c)[1], rgba(*c)[2], 1.0])
        },
        Some(ParticleData::Color(c)) => ParticleOptions::colored(ty, rgba(*c)),
        Some(ParticleData::Scalar(v)) if ty == ParticleType::SculkCharge => {
            ParticleOptions::sculk_charge(*v)
        }
        Some(ParticleData::Scalar(v)) => ParticleOptions {
            scale: *v,
            ..ParticleOptions::simple(ty)
        },
        Some(ParticleData::Delay(d)) => ParticleOptions::shriek(*d),
        Some(ParticleData::Geyser(water_blocks)) => ParticleOptions::geyser(ty, *water_blocks),
        Some(ParticleData::GeyserBase(water_blocks, burst_impulse_base)) => {
            ParticleOptions::geyser_base(ty, *water_blocks, *burst_impulse_base)
        }
        Some(ParticleData::Trail(target, color, duration)) => ParticleOptions {
            legacy_trail_lifetime: *duration == -1 && older_server,
            ..ParticleOptions::trail(*target, *color as u32 & 0xFF_FFFF, *duration)
        },
        Some(_) => return None,
    })
}

/// `ServerLevel.sendParticles` of one soul particle moving by `velocity`
/// (Soul Speed's `spawn_particles`): sent to the players within 32 blocks.
pub fn send_hub_soul_particle(hub: &Hub, at: [f64; 3], velocity: [f64; 3]) {
    let Some(id) = hub.registry_id("minecraft:particle_type", "minecraft:soul") else {
        return;
    };
    let packet = C::LevelParticles(play::LevelParticles {
        particle: Particle { id, data: None },
        override_limiter: false,
        always_show: false,
        pos: at,
        dist: velocity.map(|v| v as f32),
        max_speed: [1.0; 3],
        count: 0,
        randomization: 0,
    });
    send_within_32_blocks(hub, at, &packet);
}

/// `PowderSnowBlock.entityInside`'s `ServerLevel.sendParticles` of one
/// snowflake (`count` 1, no spread, `RandomizationType.ALTERNATIVE`).
pub fn send_hub_snowflake_particle(hub: &Hub, at: [f64; 3], velocity: [f64; 3]) {
    let Some(id) = hub.registry_id("minecraft:particle_type", "minecraft:snowflake") else {
        return;
    };
    let packet = C::LevelParticles(play::LevelParticles {
        particle: Particle { id, data: None },
        override_limiter: false,
        always_show: false,
        pos: at,
        dist: [0.0; 3],
        max_speed: velocity.map(|v| v as f32),
        count: 1,
        randomization: 1,
    });
    send_within_32_blocks(hub, at, &packet);
}

/// `SonicBoom.tick` uses `ServerLevel.sendParticles` for each ray point.
pub fn send_hub_sonic_boom(hub: &Hub, options: &ParticleOptions, at: [f64; 3]) {
    let Some(particle) = hub.particle(options, None) else {
        return;
    };
    let packet = C::LevelParticles(play::LevelParticles {
        particle,
        override_limiter: false,
        always_show: false,
        pos: at,
        dist: [0.0; 3],
        max_speed: [0.0; 3],
        count: 0,
        randomization: 0,
    });
    send_within_32_blocks(hub, at, &packet);
}

/// `LivingEntity.checkFallDamage`'s `ServerLevel.sendParticles` of landing dust to nearby players.
pub fn send_hub_landing_dust(hub: &Hub, state: BlockStateId, at: [f64; 3], count: i32, speed: f64) {
    let Some(particle) = hub.particle(&ParticleOptions::simple(ParticleType::Block), Some(state))
    else {
        return;
    };
    let packet = C::LevelParticles(play::LevelParticles {
        particle,
        override_limiter: false,
        always_show: false,
        pos: at,
        dist: [0.0; 3],
        max_speed: [speed as f32; 3],
        count,
        randomization: 0,
    });
    send_within_32_blocks(hub, at, &packet);
}

fn send_within_32_blocks(hub: &Hub, at: [f64; 3], packet: &C) {
    for g in hub.guests.iter().filter(|g| hub.here(g)) {
        // ServerLevel compares the player's block centre, strictly within 32.
        let distance: f64 = (0..3)
            .map(|k| (g.position[k].floor() + 0.5 - at[k]).powi(2))
            .sum();
        if distance < 32.0 * 32.0 {
            g.send(packet);
        }
    }
}

/// `ServerLevel.sendParticles`: sends a `ClientboundLevelParticlesPacket` to each player within 32 blocks.
pub fn send_hub_level_particles(
    hub: &Hub,
    options: &ParticleOptions,
    at: [f64; 3],
    spread: [f64; 3],
    speed: f64,
    count: u32,
    state: Option<BlockStateId>,
) {
    let Some(particle) = hub.particle(options, state) else {
        return;
    };
    let horizon_only = particle.horizon_only();
    let level_particles = |particle| {
        C::LevelParticles(play::LevelParticles {
            particle,
            override_limiter: false,
            always_show: false,
            pos: at,
            dist: spread.map(|d| d as f32),
            max_speed: [speed as f32; 3],
            count: count as i32,
            randomization: 0,
        })
    };
    let data_packet = mod_particle_with_data(options).map(level_particles);
    let packet = level_particles(particle);
    for g in hub.guests.iter().filter(|g| hub.here(g)) {
        if horizon_only && !g.is_horizon() {
            continue;
        }
        let packet = match &data_packet {
            Some(data) if g.negotiated_mod_particle_data() => data,
            _ => &packet,
        };
        // ServerLevel compares the player's block centre, strictly within 32.
        let distance: f64 = (0..3)
            .map(|k| (g.position[k].floor() + 0.5 - at[k]).powi(2))
            .sum();
        if distance < 32.0 * 32.0 {
            g.send(packet);
        }
    }
}

/// Send one `QueuedParticle` to nearby guests in its dimension.
pub fn send_hub_queued_particle(hub: &Hub, request: QueuedParticle) {
    let QueuedParticle {
        dimension,
        options,
        state,
        at,
        spread,
        speed,
        count,
        randomization,
        force,
    } = request;
    let Some(particle) = hub.particle(&options, state) else {
        return;
    };
    let horizon_only = particle.horizon_only();
    let level_particles = |particle| {
        C::LevelParticles(play::LevelParticles {
            particle,
            override_limiter: force,
            always_show: false,
            pos: at,
            dist: spread.map(|d| d as f32),
            max_speed: speed.map(|v| v as f32),
            count,
            randomization,
        })
        .encode()
    };
    let data_body = mod_particle_with_data(&options).map(level_particles);
    let body = level_particles(particle);
    // BlockPos.closerToCenterThan(at, 32), or 512 with `force`: from the centre of the
    // player's block.
    let reach = if force { 512.0 } else { 32.0 };
    send_hub_nearby(
        hub,
        dimension,
        body,
        data_body,
        horizon_only,
        None,
        |position| {
            let d: f64 = (0..3)
                .map(|k| (position[k].floor() + 0.5 - at[k]).powi(2))
                .sum();
            d < reach * reach
        },
    );
}

/// Parameters for broadcasting a native sound packet over a `Hub`.
pub struct HubSoundBroadcast<'a> {
    pub dimension: &'a str,
    pub name: &'a str,
    pub at: [f64; 3],
    pub volume: f32,
    pub pitch: f32,
    pub source: i32,
    pub seed: i64,
    pub entity: Option<i32>,
    pub except: Option<u32>,
}

/// Broadcast a sound (position or entity-bound) to nearby guests and level viewers.
pub fn send_hub_sound(hub: &Hub, sound: HubSoundBroadcast<'_>) {
    if sound.name.starts_with("minecraft:")
        && hub
            .registry_id("minecraft:sound_event", sound.name)
            .is_none()
    {
        return;
    }
    let packet = hub.sound_packet(
        sound.name,
        sound.at,
        sound.volume,
        sound.pitch,
        sound.source,
        sound.seed,
    );
    // `Level.playSound(except, entity, ...)`: the same sound and seed, bound to the entity.
    let packet = match (packet, sound.entity) {
        (C::Sound(s), Some(id)) => C::SoundEntity(play::SoundEntity {
            sound: s.sound,
            source: s.source,
            id,
            volume: s.volume,
            pitch: s.pitch,
            seed: s.seed,
        }),
        (packet, _) => packet,
    }
    .encode();
    let range = f64::from(sound.volume.max(1.0)) * 16.0;
    hub.send_viewed_sound(
        sound.dimension,
        sound.at,
        range,
        sound.entity,
        sound.except,
        || packet.clone(),
    );
    send_hub_nearby(
        hub,
        sound.dimension,
        packet,
        None,
        false,
        sound.except,
        |position| within_range(sound.at, position, range),
    );
}

/// A push a blast gives what a player's own client moves (`ServerExplosion.hurtEntities`'
/// `ClientboundAddEntityMotionPacket`): the player, or the vehicle the player drives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExplosionPush {
    /// The player's connection.
    pub conn: u32,
    /// The driven vehicle's entity id; `None` is the player.
    pub vehicle: Option<u32>,
    pub push: [f64; 3],
}

/// Sends each pushed player their pushes wherever they are (`ServerExplosion.hurtEntities`), then
/// the blast to the players within 64 blocks (`ServerLevel.explode`). A push a mod made infinite
/// or not a number is left out.
pub fn send_hub_explosion(
    hub: &Hub,
    center: [f64; 3],
    radius: f32,
    block_count: usize,
    emitter: &ParticleOptions,
    block_particles: &[ExplosionParticle],
    pushed: &[ExplosionPush],
) {
    for push in pushed
        .iter()
        .filter(|p| p.push.iter().all(|v| v.is_finite()))
    {
        if let Some(g) = hub.guests.iter().find(|g| g.conn == push.conn) {
            g.send(&C::AddEntityMotion(play::AddEntityMotion {
                id: push.vehicle.map_or(g.entity_id, |id| id as i32),
                impulse: push.push,
            }));
        }
    }
    // The blast already ran. Only convert its debris if a guest will see it.
    let audience = explosion_audience(hub, center);
    if audience.is_empty() {
        return;
    }
    let Some(packet) = explosion_packet(hub, center, radius, block_count, emitter, block_particles)
    else {
        return;
    };
    let packet = C::Explode(packet);
    let shared = (audience.len() > 1).then(|| Body::shared(packet.encode()));
    for i in audience {
        let g = &hub.guests[i];
        match &shared {
            Some(body) => g.send_shared(&packet, body),
            None => g.send(&packet),
        }
    }
}

/// A wind charge's burst (`AbstractWindCharge.explode`) to nearby guests.
pub fn send_hub_wind_burst(
    hub: &Hub,
    center: [f64; 3],
    radius: f32,
    block_count: usize,
    pushed: &[ExplosionPush],
) {
    let emitter = wind_burst_emitter(radius);
    send_hub_explosion(hub, center, radius, block_count, &emitter, &[], pushed);
}

/// `AbstractWindCharge.explode` uses the small gust for a radius below two.
pub fn wind_burst_emitter(radius: f32) -> ParticleOptions {
    ParticleOptions::simple(if radius < 2.0 {
        ParticleType::GustEmitterSmall
    } else {
        ParticleType::GustEmitterLarge
    })
}

/// The rows of the guests in the level within 64 blocks of `center` (their feet's squared distance not 4096 or more,
/// as the packet's loop tested it), in row order: whom an explosion's packet reaches.
pub fn explosion_audience(hub: &Hub, center: [f64; 3]) -> Vec<usize> {
    let reach = 64.0 + 1.0;
    let area = Aabb::new(
        Vec3::new(center[0] - reach, center[1] - reach, center[2] - reach),
        Vec3::new(center[0] + reach, center[1] + reach, center[2] + reach),
    );
    let mut rows = Vec::new();
    hub.guests.each_meeting(area, |i, _| rows.push(i));
    rows.sort_unstable();
    rows.dedup();
    rows.retain(|&i| explosion_near(hub, &hub.guests[i], center));
    rows
}

/// [`explosion_audience`] from a walk over every guest: the reference the box index is compared with.
pub fn explosion_audience_walk(hub: &Hub, center: [f64; 3]) -> Vec<usize> {
    hub.guests
        .iter()
        .enumerate()
        .filter(|(_, g)| explosion_near(hub, g, center))
        .map(|(i, _)| i)
        .collect()
}

fn explosion_near(hub: &Hub, g: &Guest, center: [f64; 3]) -> bool {
    let d: f64 = (0..3).map(|k| (g.position[k] - center[k]).powi(2)).sum();
    hub.here(g) && d < 4096.0
}

/// `ClientboundExplodePacket`, or None while not serving. The sound is the
/// level's, which the players hear already, so the packet carries none
/// (26.4's empty sound); the push is sent separately (see `send_hub_explosion`).
pub fn explosion_packet(
    hub: &Hub,
    center: [f64; 3],
    radius: f32,
    block_count: usize,
    emitter: &ParticleOptions,
    block_particles: &[ExplosionParticle],
) -> Option<play::Explode> {
    let block_particles = block_particles
        .iter()
        .map(|p| {
            Some(play::ExplosionParticle {
                particle: hub.particle(&p.options, None)?,
                scaling: p.scaling,
                speed: p.speed,
                weight: i32::try_from(p.weight).ok()?,
            })
        })
        .collect::<Option<_>>()?;
    Some(play::Explode {
        center,
        radius,
        block_count: block_count as i32,
        particle: Some(hub.particle(emitter, None)?),
        sound: None,
        block_particles,
    })
}

/// How many particles `handleParticleEvent` makes of a packet's `count`. Its
/// particles share one group, which keeps no more than
/// `ParticleGroup.MAX_PARTICLES` alive, so a larger count from a server only
/// costs the client time (a loop of up to 2^31 draws); none below 1.
pub fn packet_particle_count(count: i32) -> usize {
    usize::try_from(count)
        .unwrap_or(0)
        .min(horizon_client::particles::MAX_PARTICLES)
}

#[cfg(test)]
mod tests;
