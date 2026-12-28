//! Simple Distant Mobs (`simpleDistantMobs`): a mob past the chosen distance is
//! drawn without its armour and held items, and posed once in [`EVERY`] frames.
//! In between its last pose is pushed again where it now stands and faces.

use horizon_client::gfx::entity_skin::SkinFrame;
use horizon_client::mobs::skin::Retained;
use std::collections::HashMap;

/// A far mob is posed this often, in frames; its id says in which, so a frame
/// poses an even share of them.
const EVERY: u64 = 4;

/// A far mob is near again only this many blocks inside the distance, so one
/// standing at the edge doesn't flicker.
const MARGIN: f64 = 4.0;

#[derive(Default)]
pub(in crate::game) struct DistantMobs {
    frame: u64,
    /// The model store's, when the kept draws were taken.
    store: u32,
    /// The far mobs of the last frame.
    mobs: HashMap<u32, Far>,
}

#[derive(Default)]
struct Far {
    seen: u64,
    kept: bool,
    draws: Retained,
    avatar: Option<Avatar>,
}

/// A retained body includes its UVs, visible layers, arm width and light.
/// An atlas slot can be evicted and assigned again between two poses.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Avatar {
    pub texture: Texture,
    pub slim: bool,
    pub hidden: u8,
    pub light: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Texture {
    Atlas([u32; 4]),
    Standalone(u32),
}

impl DistantMobs {
    /// Starts a frame: forgets the mobs the last one didn't look at, and every
    /// pose when the model store restarted.
    pub fn begin(&mut self, store: u32) {
        self.mobs.retain(|_, far| far.seen == self.frame);
        self.frame += 1;
        if self.store != store {
            self.store = store;
            self.mobs.values_mut().for_each(|far| far.kept = false);
        }
    }

    /// Whether the mob `id`, `squared` blocks squared from the camera, is past
    /// `from` blocks. A near one is forgotten.
    pub fn far(&mut self, id: u32, squared: f64, from: u32) -> bool {
        let was = self.mobs.contains_key(&id);
        let edge = f64::from(from) - if was { MARGIN } else { 0.0 };
        let far = from > 0 && squared > edge * edge;
        if far {
            self.mobs.entry(id).or_default().seen = self.frame;
        } else if was {
            self.mobs.remove(&id);
        }
        far
    }

    /// Never replay a pose made for a different skin or player model.
    pub(super) fn appearance(&mut self, id: u32, avatar: Option<Avatar>) {
        if let Some(far) = self.mobs.get_mut(&id)
            && far.avatar != avatar
        {
            far.kept = false;
            far.avatar = avatar;
        }
    }

    /// The kept pose of a far mob that isn't to be posed this frame.
    pub fn kept(&self, id: u32) -> Option<&Retained> {
        let far = self.mobs.get(&id)?;
        let due = self.frame.wrapping_add(u64::from(id)).is_multiple_of(EVERY);
        (far.kept && !due).then_some(&far.draws)
    }

    /// Keeps what was just posed for a far mob, under its transform `base`.
    pub fn keep(
        &mut self,
        id: u32,
        frame: &SkinFrame,
        mark: (usize, usize, u32),
        bounds: Option<(glam::Vec3, glam::Vec3)>,
        base: glam::Mat4,
    ) {
        if let Some(far) = self.mobs.get_mut(&id) {
            far.draws.copy(frame, mark, bounds, base);
            far.kept = true;
        }
    }

    /// Drops the mob's kept pose: it was drawn another way.
    pub fn forget(&mut self, id: u32) {
        if let Some(far) = self.mobs.get_mut(&id) {
            far.kept = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_skin_or_model_does_not_wait_for_the_next_pose() {
        let mut far = DistantMobs::default();
        far.begin(0);
        assert!(far.far(1, 1600., 32));
        let mut skin = Avatar {
            texture: Texture::Atlas([0; 4]),
            slim: false,
            hidden: 0,
            light: 240,
        };
        for change in 0..5 {
            far.appearance(1, Some(skin));
            far.keep(
                1,
                &SkinFrame::default(),
                (0, 0, 0),
                None,
                glam::Mat4::IDENTITY,
            );
            far.appearance(1, Some(skin));
            assert!(far.kept(1).is_some());
            match change {
                0 => skin.texture = Texture::Atlas([1; 4]),
                1 => skin.slim = true,
                2 => skin.hidden = 32,
                3 => skin.light = 0,
                _ => skin.texture = Texture::Standalone(1),
            }
            far.appearance(1, Some(skin));
            assert!(far.kept(1).is_none());
        }
        far.keep(
            1,
            &SkinFrame::default(),
            (0, 0, 0),
            None,
            glam::Mat4::IDENTITY,
        );
        far.appearance(1, None);
        assert!(far.kept(1).is_none());
    }

    #[test]
    fn a_far_mob_is_posed_one_frame_in_four_and_forgotten_when_near_or_gone() {
        let mut far = DistantMobs::default();
        far.begin(0);
        // 40 blocks is past 32; 30 is not, unless it was already far.
        assert!(!far.far(7, 30.0 * 30.0, 32));
        assert!(far.far(7, 40.0 * 40.0, 32));
        assert!(far.kept(7).is_none(), "nothing posed yet");
        far.keep(
            7,
            &SkinFrame::default(),
            (0, 0, 0),
            None,
            glam::Mat4::IDENTITY,
        );
        let mut posed = 0;
        for _ in 0..8 {
            far.begin(0);
            assert!(far.far(7, 30.0 * 30.0, 32), "inside the margin");
            posed += u32::from(far.kept(7).is_none());
        }
        assert_eq!(posed, 2);
        assert!(!far.far(7, 27.0 * 27.0, 32));
        assert!(far.far(7, 40.0 * 40.0, 32));
        assert!(far.kept(7).is_none(), "a near mob's pose is dropped");
        far.begin(0);
        far.begin(0);
        assert!(far.mobs.is_empty(), "a mob that left is dropped");
    }
}
