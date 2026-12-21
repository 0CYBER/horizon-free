//! Mod particle data: a capability channel, never a payload body.
//!
//! A native mod particle may carry four numbers of its own (`ParticleOptions::data`, the
//! provider's `ModParticle::state` at spawn). They travel in the particle entry
//! `ParticleData::ModData` (`MOD_PARTICLE_DATA_ID`), a layout older Horizon builds cannot read.
//! A server therefore sends that entry only to a peer that offers this channel at [`VERSION`]
//! in the negotiated payload table (`raw_payloads::engine`); every other Horizon peer is sent
//! the unchanged name-only entry (`MOD_PARTICLE_ID`) and draws the particle with zero state,
//! and a vanilla client is sent neither. No message is ever sent on the channel itself.

/// The channel name in the negotiated payload table, clientbound only in play.
pub const CHANNEL: &str = "horizon:mod_particle_data";
/// The channel's exact declaration version.
pub const VERSION: &str = "1";
