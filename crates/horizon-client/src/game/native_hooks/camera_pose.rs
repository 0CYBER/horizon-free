use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// The camera this frame is drawn from, `partial` ticks past the last tick, after vanilla
    /// placed it (`Camera.update`): its position, and its yaw and pitch in degrees. Set them to
    /// draw the world from anywhere: a cinematic or replay camera. Only the picture, the sound's
    /// listener and the billboards facing the camera follow it; the player, where they aim, the
    /// first-person hand and which chunks load stay the player's
    /// (`PlayerRef::set_view_center` moves the chunks). Values that aren't finite keep
    /// vanilla's. Not called on the title screen's panorama. API 402.
    /// `camera_roll`, asked right after, rolls it.
    pub(in crate::game) fn native_camera_pose(
        &self,
        partial: f32,
        position: &mut [f64; 3],
        yaw: &mut f32,
        pitch: &mut f32,
    ) {
        self.fire_camera_pose(partial, position, yaw, pitch);
    }
}

/// What the camera calls of the host read and set.
impl Game<'_> {
    pub(in crate::game) fn camera_placement(&self) -> Option<mod_api::CameraPlacement> {
        self.player.as_ref()?;
        let view = &self.view;
        // Not `view.detached`, which a mod may report as it likes.
        let distance = if self.view_first_person {
            0.0
        } else {
            glam::DVec3::from_array(view.position).distance(glam::DVec3::from_array(view.eye))
                as f32
        };
        Some(mod_api::CameraPlacement::new(view.eye, distance))
    }
    pub(in crate::game) fn set_hand_follows_camera(&self, follows: bool) {
        self.hand_follows_camera.set(follows);
    }
    /// `to_world`, the hand's pose under vanilla's view, carried over to the posed one when a
    /// mod asked for that: the hand then lands where vanilla shows it.
    pub(in crate::game) fn hand_under_posed_view(&self, to_world: glam::Mat4) -> glam::Mat4 {
        match self.posed_rotation {
            Some((yaw, pitch)) if self.hand_follows_camera.get() => {
                horizon_client::camera::view_matrix(yaw, pitch).inverse()
                    * horizon_client::camera::view_matrix(self.view.y_rot, self.view.x_rot)
                    * to_world
            }
            _ => to_world,
        }
    }
}

/// The pose a native mod asks for the first-person hand, each out-of-range
/// or non-finite component replaced by its identity.
pub(in crate::game) fn hand_pose_matrix(values: [f32; 7]) -> glam::Mat4 {
    let valid = |value: f32, min: f32, max: f32, default: f32| {
        if value.is_finite() && (min..=max).contains(&value) {
            value
        } else {
            default
        }
    };
    let [x, y, z, pitch, yaw, roll, scale] = values;
    glam::Mat4::from_translation(glam::Vec3::new(
        valid(x, -16.0, 16.0, 0.0),
        valid(y, -16.0, 16.0, 0.0),
        valid(z, -16.0, 16.0, 0.0),
    )) * glam::Mat4::from_rotation_x(valid(pitch, -3600.0, 3600.0, 0.0).to_radians())
        * glam::Mat4::from_rotation_y(valid(yaw, -3600.0, 3600.0, 0.0).to_radians())
        * glam::Mat4::from_rotation_z(valid(roll, -3600.0, 3600.0, 0.0).to_radians())
        * glam::Mat4::from_scale(glam::Vec3::splat(valid(scale, 0.01, 100.0, 1.0)))
}

/// `shake` scaled by `scale` (Distortion Effects) and bounded on each axis;
/// a value that isn't finite counts as none.
pub(super) fn bounded_shake(shake: Shake, scale: f32) -> Shake {
    let scale = if scale.is_finite() {
        scale.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let turn = |v: f32| {
        if v.is_finite() {
            (v * scale).clamp(-SHAKE_MAX_DEGREES, SHAKE_MAX_DEGREES)
        } else {
            0.0
        }
    };
    let shift = |v: f32| {
        if v.is_finite() {
            (v * scale).clamp(-SHAKE_MAX_OFFSET, SHAKE_MAX_OFFSET)
        } else {
            0.0
        }
    };
    Shake {
        pitch: turn(shake.pitch),
        yaw: turn(shake.yaw),
        roll: turn(shake.roll),
        offset: shake.offset.map(shift),
    }
}

#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::{camera::view_matrix, motion::PlayerMotion};
    use horizon_core::geometry::Vec3;
    use mod_api::{CameraType, ClientHost, Hooks, ModEntry};
    use mod_platform::testing::with_mods;

    struct Turned(bool);
    #[mod_api::__subscriptions]
    impl Hooks for Turned {
        fn camera_pose(&self, host: &dyn ClientHost, event: &mut mod_api::CameraPoseEvent<'_>) {
            event.yaw += 40.0;
            event.pitch -= 10.0;
            host.set_hand_follows_camera(self.0);
        }
    }

    /// Where the hand lands before the projection: its vertices under the drawn view.
    fn seen(follows: bool) -> (Vec<glam::Vec3>, Vec<glam::Vec3>) {
        let mods: mod_api::Mods = vec![ModEntry::new("turned", Box::new(Turned(follows)))].into();
        let mut out = Default::default();
        with_mods(mods, || {
            with_client_game(|game| {
                game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
                game.tick_player_model();
                let vanilla = game.camera_view(1.0).unwrap();
                let under = |game: &mut crate::game::Game<'_>, yaw, pitch| {
                    let view = view_matrix(yaw, pitch);
                    let (hand, _) = game.hand_geometry(1.0);
                    hand.iter()
                        .map(|v| view.transform_point3(v.pos.into()))
                        .collect::<Vec<glam::Vec3>>()
                };
                let unposed = under(game, vanilla.1, vanilla.2);
                let posed = game.native_camera_pose_now(1.0, vanilla);
                game.posed_rotation = Some((posed.1, posed.2));
                out = (unposed, under(game, posed.1, posed.2));
            });
        });
        out
    }

    /// The hand stays where vanilla shows it under a turned view when the mod asks, and swings
    /// with vanilla's angle when it doesn't.
    #[test]
    #[ignore = "daily"]
    fn a_hand_asked_to_follow_stays_put_under_a_turned_view() {
        let (vanilla, followed) = seen(true);
        assert!(!vanilla.is_empty());
        assert_eq!(vanilla.len(), followed.len());
        assert!(
            vanilla
                .iter()
                .zip(&followed)
                .all(|(a, b)| a.abs_diff_eq(*b, 1e-4))
        );
        let (vanilla, left) = seen(false);
        assert!(
            !vanilla
                .iter()
                .zip(&left)
                .all(|(a, b)| a.abs_diff_eq(*b, 1e-2))
        );
    }

    /// The eyes and the pulled-back distance: none in first person, vanilla's 4 in the open.
    #[test]
    #[ignore = "daily"]
    fn camera_placement_gives_the_eyes_and_the_distance() {
        with_client_game(|game| {
            assert_eq!(game.camera_placement(), None);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(1.0, 64.0, 2.0)).unwrap());
            for (kind, distance) in [
                (CameraType::FirstPerson, 0.0),
                (CameraType::ThirdPersonBack, 4.0),
            ] {
                game.apply_camera_type(kind);
                // The eased eye height settles over the ticks.
                for _ in 0..20 {
                    game.view.tick(Some(1.62), 1.0);
                }
                game.camera_view(1.0).unwrap();
                let placement = game.camera_placement().unwrap();
                assert!(
                    (placement.distance - distance).abs() < 1e-4,
                    "{placement:?}"
                );
                assert!((placement.eye[0] - 1.0).abs() < 1e-9, "{placement:?}");
                assert!((placement.eye[1] - 65.62).abs() < 1e-4, "{placement:?}");
                assert!((placement.eye[2] - 2.0).abs() < 1e-9, "{placement:?}");
            }
            // The type changes before the next view: the last one's distance stands.
            game.apply_camera_type(CameraType::FirstPerson);
            let placement = game.camera_placement().unwrap();
            assert!((placement.distance - 4.0).abs() < 1e-4, "{placement:?}");
        });
    }
}
