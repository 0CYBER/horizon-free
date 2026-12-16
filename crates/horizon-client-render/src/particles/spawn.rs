//! Particle creation and server particle-event admission.
use super::*;

impl ParticleEngine {
    /// `ClientPacketListener.handleParticleEvent` for `ServerLevel.sendParticles`.
    pub fn send_particles(
        &mut self,
        options: &ParticleOptions,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: u32,
    ) {
        if count == 0 {
            let v = [speed * spread[0], speed * spread[1], speed * spread[2]];
            self.add(options, at, v);
            return;
        }
        for _ in 0..count {
            let r = &mut self.random;
            let p = [
                at[0] + r.next_gaussian() * spread[0],
                at[1] + r.next_gaussian() * spread[1],
                at[2] + r.next_gaussian() * spread[2],
            ];
            let v = [
                r.next_gaussian() * speed,
                r.next_gaussian() * speed,
                r.next_gaussian() * speed,
            ];
            self.add(options, p, v);
        }
    }
    /// `ParticleEngine.createParticle`: always spawned, but `ParticleEngine.add`
    /// drops a spore blossom air particle once `ParticleLimit.SPORE_BLOSSOM` is full.
    pub fn create(&mut self, options: &ParticleOptions, p: [f64; 3], v: [f64; 3]) {
        if let Some(requests) = &mut self.created_requests {
            requests.push((options.clone(), p, v));
            return;
        }
        // `client_particle_added` then `client_particle_options`: a mod may
        // cancel the particle, or recolour or resize it through its
        // options, before it is made; without a listener this costs one
        // check.
        let Some(options) = self.particle_added(options, p, v) else {
            return;
        };
        let options = &*options;
        let seed = self.seeds.next_long();
        let pending_before = self.pending.len();
        if let Some(mut particle) = self.make(options, p, v, seed) {
            *self.made.entry(options.ty.name()).or_default() += 1;
            // Resource packs' Polytone particle modifiers (#11486), once as it spawns.
            if let Some(registry) = &self.polytone
                && registry.modifies_particles()
            {
                let id = match &options.mod_particle {
                    Some(name) => name.clone(),
                    None => format!("minecraft:{}", options.ty.name()).into(),
                };
                polytone::modify(registry, &id, options.source.as_deref(), &mut particle);
            }
            // The provider has drawn, so rejecting here keeps vanilla's RNG order.
            // shortcut: counts live plus queued particles by scanning instead of
            // vanilla's counted map; use a counter if spore spawning shows in profiles.
            if particle.ty == ParticleType::SporeBlossomAir
                && self.particles.len() + self.pending.len() >= SPORE_BLOSSOM_LIMIT
                && self
                    .particles
                    .iter()
                    .chain(self.pending.iter().filter_map(PendingParticle::ordinary))
                    .filter(|q| q.ty == ParticleType::SporeBlossomAir)
                    .count()
                    >= SPORE_BLOSSOM_LIMIT
            {
                return;
            }
            self.pending.push(PendingParticle::Ordinary(particle));
        } else if self.pending.len() > pending_before {
            // `make` queued a non-quad particle instead of returning one
            // (the elder guardian apparition): it was still made.
            *self.made.entry(options.ty.name()).or_default() += 1;
        }
    }
}

/// `Mth.nextDouble(random, min, max)`.
pub(super) fn next_double_between(random: &mut impl RandomSource, min: f64, max: f64) -> f64 {
    if min >= max {
        min
    } else {
        random.next_double() * (max - min) + min
    }
}
