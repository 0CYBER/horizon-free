//! Per-level-tick state digest (`HORIZON_STATE_DIGEST`), shared state dump
//! (`HORIZON_STATE_DUMP`), and RNG tape replay (`HORIZON_RNG_TAPE`).
pub mod dump;
pub mod hashing;
pub mod tape;

#[cfg(test)]
mod tests;

use horizon_core::random::LegacyRandom;

/// Health, own random and kind fields the client's `Entity` trait does not expose.
pub trait DigestParts {
    fn health_bits(&self) -> Option<u64> {
        None
    }
    fn own_random(&self) -> Option<&LegacyRandom> {
        None
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        None
    }
    fn extra(&self) -> i64 {
        0
    }
}

impl DigestParts for horizon_client::mobs::Mob {
    fn health_bits(&self) -> Option<u64> {
        Some(u64::from(self.health.to_bits()))
    }
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
}

impl DigestParts for horizon_client::entities::ItemEntity {
    fn health_bits(&self) -> Option<u64> {
        Some(self.health as u64)
    }
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
    fn extra(&self) -> i64 {
        (i64::from(self.stack.count) << 32) | i64::from(self.age as u32)
    }
}

impl DigestParts for crate::boats::Boat {
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
}

impl DigestParts for crate::minecarts::Minecart {
    fn health_bits(&self) -> Option<u64> {
        Some(u64::from(self.damage.to_bits()))
    }
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
}

impl DigestParts for horizon_client::entities::ArmorStand {
    fn health_bits(&self) -> Option<u64> {
        Some(u64::from(self.health.to_bits()))
    }
}

impl DigestParts for crate::tnt::PrimedTnt {
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
    fn extra(&self) -> i64 {
        i64::from(self.fuse)
    }
}

impl DigestParts for horizon_client::entities::ExperienceOrb {
    fn health_bits(&self) -> Option<u64> {
        Some(self.health as u64)
    }
    fn extra(&self) -> i64 {
        i64::from(self.value)
    }
}

impl DigestParts for horizon_client::projectiles::Projectile {
    fn own_random(&self) -> Option<&LegacyRandom> {
        self.arrow.as_ref().map(|_| &*self.random.0)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        self.arrow.as_mut().map(|_| &mut *self.random.0)
    }
}

impl DigestParts for crate::fireworks::Rocket {}

impl DigestParts for crate::trident::ThrownTrident {
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
}
