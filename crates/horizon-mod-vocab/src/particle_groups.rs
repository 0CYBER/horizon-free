//! The render groups a client mod's particles draw in, as it registers them in
//! `register_particle_groups` (NeoForge's `RegisterParticleGroupsEvent` and vanilla's
//! `ParticleRenderType`).

/// A render group a native mod registers: vanilla's `ParticleRenderType` and the `ParticleGroup`
/// the engine keeps for it. The particles of a group are counted, admitted, ticked and removed
/// apart from every other group's (each has vanilla's own 16384-particle limit), and drawn after
/// the built-in particles, in registration order.
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: a mod builds it with a literal
#[derive(horizon_mod_api_macros::Wire)]
pub struct ParticleGroup {
    /// `ParticleRenderType.name`: `<namespace>:<path>` in a namespace other than vanilla's, like
    /// `mymod:glow`.
    pub id: String,
    /// How the group's particles blend, whatever their own sprites hold.
    pub blend: ParticleBlend,
    /// The particle types that draw in this group, named as `ParticleOptions::named` names them
    /// (`mymod:spark`). Each is a type a `particles/<path>.json` gives a sprite set, with or
    /// without a `register_particle_providers` provider; a type another group lists already, or
    /// no sprite set matches, is logged and left out.
    pub particles: Vec<String>,
}

/// How a [`ParticleGroup`]'s particles blend: the layer they draw on, which decides their order
/// against the translucent terrain (`SingleQuadParticle.Layer`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ParticleBlend {
    /// `SingleQuadParticle.Layer.OPAQUE`: drawn with the terrain, writing depth; the sprite's
    /// transparent texels are cut out.
    Opaque,
    /// `SingleQuadParticle.Layer.TRANSLUCENT`: drawn after the translucent terrain, blended by
    /// each particle's alpha.
    Translucent,
    /// Additive glow (`BlendFunction.LIGHTNING`: `SrcAlpha`, `One`, `Add` on colour and alpha):
    /// drawn after the translucent particle layer, depth-tested without writing depth.
    Additive,
}

#[cfg(test)]
mod tests {
    use super::ParticleBlend;
    use crate::wire::{Reader, Record, Writer};

    #[test]
    fn particle_blend_wire_round_trip_and_discriminants() {
        for (blend, expected_tag) in [
            (ParticleBlend::Opaque, 0u32),
            (ParticleBlend::Translucent, 1u32),
            (ParticleBlend::Additive, 2u32),
        ] {
            let mut w = Writer::new();
            blend.encode(&mut w);
            let bytes = w.into_bytes();
            assert_eq!(bytes, expected_tag.to_le_bytes());
            let decoded: ParticleBlend = Reader::decode(&bytes).unwrap();
            assert_eq!(decoded, blend);
        }
    }
}
