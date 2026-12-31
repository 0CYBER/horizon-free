//! Particles a server sends its players and its clients draw: thin host wrapper
//! over [`horizon_gameplay::lan::particles`].
use super::{Game, explosion_settings::BlastEffects, lan::LanHost, level_sounds::LevelSound};
use horizon_client::particles::{ExplosionParticle, ParticleOptions, ParticleType};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use horizon_gameplay::lan::particles as gp;
use horizon_protocol::{
    entity_data::{
        MOD_PARTICLE_DATA_ID, MOD_PARTICLE_ID, Particle, ParticleData,
        PositionSource as NetworkPositionSource,
    },
    packets::play,
};
use horizon_world::registry::BlockStateId;
use mod_api::SoundSource;

pub(super) use horizon_gameplay::lan::particles::{
    QueuedParticle, mod_particle_options, particle_position_source, powder_snow_velocity,
    send_hub_level_particles,
};

/// An explosion packet a guest's turn put off (`lan_explode`).
pub(super) struct LanExplosion {
    center: [f64; 3],
    small: bool,
    radius: f32,
    block_count: usize,
    pushed: Vec<(u32, [f64; 3])>,
    effects: BlastEffects,
}

/// `ServerLevel.sendParticles` of one soul particle moving by `velocity`.
pub(super) fn send_soul_particle(host: &LanHost, at: [f64; 3], velocity: [f64; 3]) {
    gp::send_hub_soul_particle(&host.hub, at, velocity);
}

/// `PowderSnowBlock.entityInside`'s `ServerLevel.sendParticles` of one snowflake.
pub(super) fn send_snowflake_particle(host: &LanHost, at: [f64; 3], velocity: [f64; 3]) {
    gp::send_hub_snowflake_particle(&host.hub, at, velocity);
}

/// The rows of the guests in the level within 64 blocks of `center`.
#[cfg(test)]
pub(super) fn explosion_audience(host: &LanHost, center: [f64; 3]) -> Vec<usize> {
    gp::explosion_audience(&host.hub, center)
}

/// [`explosion_audience`] from a walk over every guest: the reference the box index is compared with.
#[cfg(test)]
pub(super) fn explosion_audience_walk(host: &LanHost, center: [f64; 3]) -> Vec<usize> {
    gp::explosion_audience_walk(&host.hub, center)
}

impl Game<'_> {
    /// A snowflake from a vehicle (`PowderSnowBlock.entityInside`), to every player around.
    pub(super) fn lan_snowflake(&self, at: [f64; 3], velocity: [f64; 3]) {
        if let Some(host) = self.lan.as_ref() {
            send_snowflake_particle(host, at, velocity);
        }
    }

    /// `SonicBoom.tick` uses `ServerLevel.sendParticles` for each ray point.
    pub(super) fn lan_sonic_boom(&self, options: &ParticleOptions, at: [f64; 3]) {
        if let Some(host) = self.lan.as_ref() {
            gp::send_hub_sonic_boom(&host.hub, options, at);
        }
    }

    /// `ServerLevel.sendParticles` of a mob's particles: a packet to each player within 32 blocks.
    pub(super) fn lan_level_particles(
        &self,
        options: &ParticleOptions,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: u32,
        state: Option<BlockStateId>,
    ) {
        let Some(hub) = self.lan.as_ref().map(|h| &h.hub) else {
            return;
        };
        send_hub_level_particles(hub, options, at, spread, speed, count, state);
    }

    /// `LivingEntity.checkFallDamage`'s `ServerLevel.sendParticles` of landing block crumbs.
    pub(super) fn landing_dust(&mut self, state: BlockStateId, at: Vec3, count: i32, speed: f64) {
        let at = [at.x, at.y, at.z];
        if self.serving.is_none() && self.options.dedicated.is_none() {
            let block = [
                at[0].floor() as i32,
                (at[1] - 0.2).floor() as i32,
                at[2].floor() as i32,
            ];
            if let Some((sprite, tint)) = self.particle_sprite(state, block) {
                self.particles.send_particles(
                    &ParticleOptions::block(ParticleType::Block, sprite, tint)
                        .with_source(&self.res.facts().get(state).name),
                    at,
                    [0.0; 3],
                    speed,
                    count as u32,
                );
            }
        }
        if let Some(hub) = self.lan.as_ref().map(|h| &h.hub) {
            gp::send_hub_landing_dust(hub, state, at, count, speed);
        }
    }

    /// Shared block callback for any entity family that applies block effects.
    pub(super) fn entity_powder_snow_particles(
        &mut self,
        previous: Vec3,
        position: Vec3,
        bounds: Aabb,
        known_movement: Vec3,
        living: bool,
    ) {
        if self.remote.is_some() {
            return;
        }
        let snow = gp::powder_snow_contacts(
            &self.world,
            self.res.facts(),
            self.collision,
            gp::PowderSnowMotion {
                previous,
                position,
                bounds,
                known_movement,
                living,
            },
        );
        for block in snow {
            self.powder_snow_particle(block, position, known_movement);
        }
    }

    /// `PowderSnowBlock.entityInside` for an entity with known movement.
    pub(super) fn powder_snow_particle(
        &mut self,
        block: BlockPos,
        position: Vec3,
        known_movement: Vec3,
    ) {
        if self.remote.is_some() {
            return;
        }
        let Some(velocity) = powder_snow_velocity(known_movement, &mut self.world.random) else {
            return;
        };
        self.snowflake_particle([position.x, f64::from(block.y + 1), position.z], velocity);
    }

    /// Locally draw the level's own particle, then send it to LAN players.
    pub(super) fn snowflake_particle(&mut self, at: [f64; 3], velocity: [f64; 3]) {
        let options = ParticleOptions::simple(ParticleType::Snowflake);
        if self.options.execution_role.is_client() {
            self.particles.add(&options, at, velocity);
        }
        self.lan_send_particles(QueuedParticle {
            dimension: self.dim.id(),
            options: options.into(),
            state: None,
            at,
            spread: [0.0; 3],
            speed: velocity,
            count: 1,
            randomization: 1,
            force: false,
        });
    }

    /// `ParticleTypes.STREAM_CODEC`'s value for `options`.
    pub(super) fn network_particle(
        &self,
        options: &ParticleOptions,
        state: Option<BlockStateId>,
    ) -> Option<Particle> {
        self.lan.as_ref()?.hub.particle(options, state)
    }

    /// A potion's break on an older release's server, whose splash event carried its sound.
    pub(super) fn splash_sound(&mut self, id: i32, pos: [i32; 3]) -> bool {
        if !self.older_server() {
            return true;
        }
        let Some(remote) = self.remote.as_mut() else {
            return true;
        };
        let answer = remote.splash_sound.event(id, pos);
        if let Some(sound) = answer.sound {
            self.level_event_at(sound, pos, 0);
        }
        answer.apply
    }

    fn older_server(&self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|r| !r.session.server_version().is_pinned_layout())
    }

    /// The options a server's particle stands for (None for a type or data
    /// this client doesn't draw).
    pub(super) fn received_particle(
        &mut self,
        p: &Particle,
        at: [f64; 3],
    ) -> Option<ParticleOptions> {
        if let Some(options) = gp::legacy_effect_options(p).filter(|_| self.older_server()) {
            return Some(options);
        }
        if matches!(p.id, MOD_PARTICLE_ID | MOD_PARTICLE_DATA_ID) {
            return mod_particle_options(p);
        }
        let name = self
            .remote
            .as_ref()?
            .builtin
            .get("minecraft:particle_type")?
            .name(p.id)?
            .to_owned();
        let ty = ParticleType::from_name(&name)?;
        match &p.data {
            Some(ParticleData::Item(stack)) => {
                let remote = self.remote.as_ref()?;
                let stack = horizon_client::item_sync::from_network(
                    stack,
                    &remote.builtin,
                    &remote.registries,
                );
                self.item_particle_options(&stack)
            }
            Some(ParticleData::State(s)) => {
                let pos = at.map(|v| v.floor() as i32);
                let state = BlockStateId(*s as u32);
                let (sprite, tint) = self
                    .particle_sprite(state, pos)
                    .unwrap_or_else(|| ("block/stone".into(), 0xFFFFFF));
                Some(
                    ParticleOptions::block(ty, sprite, tint)
                        .with_source(&self.res.facts().get(state).name),
                )
            }
            Some(ParticleData::Vibration { source, ticks }) => Some(ParticleOptions::vibration(
                particle_position_source(source),
                self.vibration_destination(source)?,
                *ticks,
            )),
            _ => gp::decode_plain_particle(p, ty, self.older_server()),
        }
    }

    fn vibration_destination(&self, source: &NetworkPositionSource) -> Option<[f64; 3]> {
        match source {
            NetworkPositionSource::Block([x, y, z]) => Some([
                f64::from(*x) + 0.5,
                f64::from(*y) + 0.5,
                f64::from(*z) + 0.5,
            ]),
            NetworkPositionSource::Entity { id, y_offset } => {
                let id = super::wire_entity_id_to_u32(*id);
                self.mobs
                    .iter()
                    .find(|m| m.id == id && !m.removed)
                    .map(|m| {
                        [
                            m.position.x,
                            m.position.y + f64::from(*y_offset),
                            m.position.z,
                        ]
                    })
            }
        }
    }

    /// `ClientPacketListener.handleParticleEvent`.
    pub(super) fn remote_level_particles(&mut self, p: &play::LevelParticles) {
        let Some(options) = self.received_particle(&p.particle, p.pos) else {
            return;
        };
        if self.pvp_hides_particle(options.ty) {
            return;
        }
        let (d, s) = (p.dist.map(f64::from), p.max_speed.map(f64::from));
        let add = |particles: &mut horizon_client::particles::ParticleEngine, at, v| {
            particles.add_with(&options, at, v, p.override_limiter, p.always_show);
        };
        if p.count == 0 {
            add(
                &mut self.particles,
                p.pos,
                [s[0] * d[0], s[1] * d[1], s[2] * d[2]],
            );
            return;
        }
        for _ in 0..gp::packet_particle_count(p.count) {
            let (at, v) = gp::spread(self.particles.random(), p.randomization, p.pos, d, s);
            add(&mut self.particles, at, v);
        }
    }

    /// `ClientPacketListener.handleExplosion`.
    pub(super) fn remote_explode(&mut self, p: &play::Explode) {
        if let Some(player) = &self.player {
            let d = [
                player.position.x - p.center[0],
                player.position.y - p.center[1],
                player.position.z - p.center[2],
            ];
            let distance = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            self.input_feedback(horizon_client::input_source::Feedback::Explosion {
                distance,
                radius: p.radius,
            });
        }
        if let Some(sound) = &p.sound {
            let pitch = (1.0
                + (self.particles.random().next_float() - self.particles.random().next_float())
                    * 0.2)
                * 0.7;
            let sound = self
                .remote_sound_name(sound)
                .unwrap_or_else(|| "minecraft:entity.generic.explode".to_owned());
            self.audio.play_on(
                SoundSource::Blocks as usize,
                &sound,
                Some(p.center),
                4.0,
                pitch,
            );
        }
        if let Some(particle) = &p.particle
            && let Some(options) = self.received_particle(particle, p.center)
        {
            self.particles.add(&options, p.center, [1.0, 0.0, 0.0]);
        }
        let block_particles: Vec<_> = p
            .block_particles
            .iter()
            .filter_map(|b| {
                Some(ExplosionParticle {
                    options: self.received_particle(&b.particle, p.center)?,
                    scaling: b.scaling,
                    speed: b.speed,
                    weight: u32::try_from(b.weight).ok()?,
                })
            })
            .collect();
        self.particles.track_explosion(
            p.center,
            p.radius,
            p.block_count.max(0) as usize,
            &block_particles,
        );
    }

    /// `ServerLevel.sendParticles` for the players a server serves.
    pub(super) fn lan_send_particles(&mut self, request: QueuedParticle) {
        let Some(host) = self.lan.as_ref() else {
            if self.serving.is_some() || self.options.dedicated.is_some() {
                self.creatures.lan_particles.push(request);
            }
            return;
        };
        gp::send_hub_queued_particle(&host.hub, request);
    }

    /// Native sounds wait until the server host is available.
    pub(super) fn flush_native_sounds(&mut self) {
        if self.lan.is_none() {
            return;
        }
        for sound in std::mem::take(&mut self.creatures.lan_sounds) {
            let emitter = sound.entity.map(super::wire_entity_id_to_u32);
            let mut asked = LevelSound::new(&sound.sound, sound.at, sound.volume, sound.pitch)
                .in_source(
                    SoundSource::ALL
                        .get(sound.source as usize)
                        .copied()
                        .unwrap_or(SoundSource::Master),
                );
            asked.emitter = emitter;
            let Some(heard) = self.ask_level_sound(sound.dimension, asked) else {
                continue;
            };
            let Some(host) = &self.lan else { return };
            gp::send_hub_sound(
                &host.hub,
                gp::HubSoundBroadcast {
                    dimension: sound.dimension,
                    name: &heard.name,
                    at: sound.at,
                    volume: heard.volume,
                    pitch: heard.pitch,
                    source: heard.source as i32,
                    seed: sound.seed,
                    entity: sound.entity,
                    except: sound.except,
                },
            );
        }
    }

    /// `BucketItem.emptyContents` where water evaporates.
    pub(super) fn evaporation_smoke(&mut self, pos: [i32; 3]) {
        let options = ParticleOptions::simple(ParticleType::LargeSmoke);
        let at = pos.map(f64::from);
        for _ in 0..8 {
            let r = self.particles.random();
            let p = [
                at[0] + r.next_double(),
                at[1] + r.next_double(),
                at[2] + r.next_double(),
            ];
            self.particles.add(&options, p, [0.0; 3]);
        }
        self.lan_send_particles(QueuedParticle {
            dimension: self.dim.id(),
            options: options.into(),
            state: None,
            at,
            spread: [1.0; 3],
            speed: [0.0; 3],
            count: 8,
            randomization: 1,
            force: false,
        });
    }

    /// The particles guests' turns put off.
    pub(super) fn flush_lan_particles(&mut self) {
        for request in std::mem::take(&mut self.creatures.lan_particles) {
            self.lan_send_particles(request);
        }
    }

    /// `ServerLevel.explode`'s packet to each player within 64 blocks.
    pub(super) fn lan_explode(
        &mut self,
        center: [f64; 3],
        small: bool,
        radius: f32,
        block_count: usize,
        pushed: Vec<(u32, [f64; 3])>,
        effects: BlastEffects,
    ) {
        if self.lan_acting.is_some() && self.lan.is_none() {
            self.creatures.lan_explosions.push(LanExplosion {
                center,
                small,
                radius,
                block_count,
                pushed,
                effects,
            });
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        if let Some(packet) = gp::explosion_packet(
            &host.hub,
            center,
            radius,
            block_count,
            effects.emitter(small),
            &effects.block_particles,
        ) {
            self.send_explosion(packet, &pushed);
        }
    }

    /// The explosions guests' turns put off.
    pub(super) fn flush_lan_explosions(&mut self) {
        for e in std::mem::take(&mut self.creatures.lan_explosions) {
            self.lan_explode(
                e.center,
                e.small,
                e.radius,
                e.block_count,
                e.pushed,
                e.effects,
            );
        }
    }

    /// A wind charge's burst (`AbstractWindCharge.explode`).
    pub(super) fn lan_wind_burst(
        &self,
        center: [f64; 3],
        radius: f32,
        block_count: usize,
        pushed: &[(u32, [f64; 3])],
    ) {
        let emitter = ParticleOptions::simple(if radius < 2.0 {
            ParticleType::GustEmitterSmall
        } else {
            ParticleType::GustEmitterLarge
        });
        let packet = self.lan.as_ref().and_then(|host| {
            gp::explosion_packet(&host.hub, center, radius, block_count, &emitter, &[])
        });
        if let Some(packet) = packet {
            self.send_explosion(packet, pushed);
        }
    }

    /// `packet` to each player within 64 blocks of its centre, with the push
    /// `pushed` holds for them sent ahead of it.
    fn send_explosion(&self, packet: play::Explode, pushed: &[(u32, [f64; 3])]) {
        if let Some(host) = self.lan.as_ref() {
            gp::send_hub_explosion(&host.hub, packet, pushed);
        }
    }
}

#[cfg(test)]
pub(in crate::game) mod tests {
    use horizon_client::lan::{
        Joined, Lan, NetConfig, Out, PlayerSender,
        chunks::ChunkEncoder,
        data,
        guest::Guest,
        hub::{Hub, HubConfig},
    };
    use horizon_protocol::entity_data::PositionSource as NetworkPositionSource;

    /// A hub whose `minecraft:particle_type` registry holds `particle_names`
    /// in registry order, plus a near guest at (5, 64, 5) and a far one at
    /// (100, 64, 100).
    pub(in crate::game) fn test_hub(
        label: &str,
        particle_names: Vec<String>,
        supplied_sync: Option<std::sync::Arc<data::SyncData>>,
    ) -> (
        Hub,
        std::sync::mpsc::Receiver<Out>,
        std::sync::mpsc::Receiver<Out>,
    ) {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, label.into(), 2)
        };
        let mut sync = data::SyncData::empty();
        sync.builtin.registries.insert(
            "minecraft:particle_type".to_string(),
            horizon_protocol::registry::Ids::from_names(particle_names),
        );
        let sync = supplied_sync.unwrap_or_else(|| std::sync::Arc::new(sync));
        let lan = Lan::start_with(sync.clone(), config).unwrap();
        let encoder = ChunkEncoder::new(
            [] as [(std::sync::Arc<str>, bool); 0],
            &horizon_protocol::registry::Builtin::default(),
            &[],
            &[],
        );
        let hub_config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 10,
            simulation_distance: 10,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 20,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        let mut hub = Hub::new(
            lan,
            sync,
            encoder,
            hub_config,
            std::sync::Arc::new(
                crate::game::test_server_load()
                    .loop_context(horizon_world::native_load_context::LoopSide::Server, []),
            ),
        );

        let guest = |conn, uuid, name: &str, at, tx| {
            let mut g = Guest::new(
                Joined {
                    conn,
                    uuid,
                    name: name.into(),
                    properties: Vec::new(),
                    info: horizon_protocol::packets::configuration::ClientInformation::new(8),
                    brand: "vanilla".into(),
                    sender: PlayerSender::new(tx, std::sync::Arc::default()),
                    latency: std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0)),
                    address: format!("127.0.0.1:{}", 25565 + conn).parse().unwrap(),
                    expected: false,
                },
                1,
                at,
                8,
            );
            g.placed = true;
            g.dimension = "minecraft:overworld".into();
            g
        };
        let (tx_near, rx_near) = std::sync::mpsc::channel();
        hub.guests
            .push(guest(1, 1, "NearPlayer", [5.0, 64.0, 5.0], tx_near));
        let (tx_far, rx_far) = std::sync::mpsc::channel();
        hub.guests
            .push(guest(2, 2, "FarPlayer", [100.0, 64.0, 100.0], tx_far));
        (hub, rx_near, rx_far)
    }

    #[test]
    #[ignore = "daily"]
    fn vibration_destination_resolves_high_bit_entity_id() {
        use horizon_client::mobs::Mob;
        use horizon_core::geometry::Vec3;

        super::super::native_entity_refs::tests::with_game(|game| {
            let high_bit_id: u32 = 0x8000_0015;
            let wire_id = super::super::entity_id_to_wire(high_bit_id);
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            game.mobs
                .push(Mob::new(high_bit_id, pig, Vec3::new(3.0, 64.0, -2.0), 0.0));

            let source = NetworkPositionSource::Entity {
                id: wire_id,
                y_offset: 0.75,
            };
            assert_eq!(
                game.vibration_destination(&source),
                Some([3.0, 64.75, -2.0])
            );
        });
    }
}
