use super::*;

thread_local! {
    static PROJECT_VIEW: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
pub(in crate::game) struct ProjectionFrame(usize);
impl Drop for ProjectionFrame {
    fn drop(&mut self) {
        PROJECT_VIEW.set(self.0);
    }
}

/// Helpers for native mods, kept as stable as the hook points.
// Native mods use these; nothing in Horizon does.
#[allow(dead_code)]
impl Game<'_> {
    pub(in crate::game) fn activate_projection_frame(&self) -> ProjectionFrame {
        ProjectionFrame(PROJECT_VIEW.replace(self as *const Self as usize))
    }
    pub(in crate::game) fn extract_native_camera_frame(
        &mut self,
        world_camera_active: bool,
        camera: glam::DVec3,
        yaw: f32,
        pitch: f32,
        fov_degrees: f32,
        depth_far: f32,
        size: [u32; 2],
        partial: f32,
        view_effects: glam::Mat4,
    ) {
        let mods_read_camera = !mod_api::__private::mods().is_empty();
        self.native_camera_frame =
            (mods_read_camera && world_camera_active).then(|| mod_api::Camera {
                position: camera.to_array(),
                eye_height: self.view.eye_height_old
                    + (self.view.eye_height - self.view.eye_height_old) * partial,
                partial_tick: partial,
                yaw,
                pitch,
                fov_degrees,
                near: 0.05,
                far: depth_far,
                view: (view_effects * horizon_client::camera::view_matrix(yaw, pitch))
                    .to_cols_array(),
                projection: glam::Mat4::perspective_rh(
                    fov_degrees.to_radians(),
                    size[0] as f32 / size[1].max(1) as f32,
                    depth_far,
                    0.05,
                )
                .to_cols_array(),
                dimension: self.dim.id().to_string(),
            });
    }
    fn native_camera(&self) -> Option<&mod_api::Camera> {
        if !self.native_window() || self.title.is_some() {
            return None;
        }
        self.player.as_ref()?;
        self.native_camera_frame.as_ref()
    }
    /// The most recently extracted world frame's camera, if one exists.
    /// During GUI rendering this is the current frame, including bob/spin and FOV.
    pub(in crate::game) fn camera(&self) -> Option<mod_api::Camera> {
        self.native_camera().cloned()
    }
    /// `GameRenderer.projectPointToScreen` against this frame's camera; None behind the camera,
    /// for a non-finite point, outside a world and before the first frame.
    pub(in crate::game) fn project(&self, at: [f64; 3]) -> Option<[f32; 3]> {
        if PROJECT_VIEW.get() != self as *const Self as usize {
            return None;
        }
        let camera = self.native_camera()?;
        horizon_client::camera::project_point(
            &camera.projection,
            camera.position,
            camera.yaw,
            camera.pitch,
            self.posed_roll,
            at,
        )
    }
    /// The entity the view follows (`Minecraft.getCameraEntity`): the entity a server attached
    /// the camera to, else the local player. One that has left the level keeps the view, and its
    /// handle its id. None outside a client world.
    pub(in crate::game) fn camera_entity(&self) -> Option<EntityRef> {
        if !self.native_window() || self.title.is_some() {
            return None;
        }
        self.player.as_ref()?;
        let camera = self.remote.as_ref().and_then(|r| r.camera);
        let id = camera.map_or_else(|| self.own_entity_id(), |camera| camera.id());
        Some(EntityRef::new(self.native_lifecycle.epoch()?, id as u32))
    }
    /// `Minecraft.setCameraEntity`: the view follows the local player or a mob the server shows
    /// this window. False, with the camera untouched, for anything else.
    pub(in crate::game) fn set_camera_entity(&mut self, entity: EntityRef) -> bool {
        use crate::game::commands::Target;
        let id = match self.native_client_entity_target(entity) {
            Some(Target::Player | Target::Mob(_)) => entity.id() as i32,
            _ => return false,
        };
        self.remote_set_camera(id);
        true
    }
    /// Collision boxes in block-local coordinates with an empty collision context.
    pub(in crate::game) fn block_collision(&self, pos: [i32; 3]) -> Vec<[f64; 6]> {
        self.native_block_collision_in(&self.world, pos)
    }
}

#[cfg(test)]
mod camera_read_tests {
    use super::*;
    use mod_api::{ClientHost, Hooks, ModEntry};
    use mod_platform::testing::with_mods;

    struct ReaderMod;
    #[mod_api::__subscriptions]
    impl Hooks for ReaderMod {}

    fn extract_at(game: &mut Game<'_>, pos: glam::DVec3) {
        let active = !game.shows_panorama() && game.player.is_some();
        game.extract_native_camera_frame(
            active,
            pos,
            0.0,
            0.0,
            70.0,
            256.0,
            [1280, 720],
            1.0,
            glam::Mat4::IDENTITY,
        );
    }

    #[test]
    #[ignore = "daily"]
    fn camera_and_project_clear_when_leaving_a_world_and_refresh_in_a_new_world() {
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;

        let mods: mod_api::Mods = vec![ModEntry::new("camera-reader", Box::new(ReaderMod))].into();
        with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                // World 1: player loaded, camera frame extracted.
                let pos1 = glam::DVec3::new(10.0, 65.62, 20.0);
                game.title = None;
                game.player =
                    Some(PlayerMotion::new(game.motion, Vec3::new(10.0, 64.0, 20.0)).unwrap());
                extract_at(game, pos1);

                let ahead1 = [10.0, 65.62, 30.0];
                {
                    let _frame = game.activate_projection_frame();
                    let host: &dyn ClientHost = game;
                    let cam = host.camera().expect("camera present in world");
                    assert_eq!(cam.position, pos1.to_array());
                    assert!(
                        host.project(ahead1).is_some(),
                        "project succeeds in world while projection frame is active"
                    );
                }

                // In-world GUI screens still have a loaded player, so camera/project remain available.
                game.set_screen(Screen::Paused);
                {
                    let _frame = game.activate_projection_frame();
                    let host: &dyn ClientHost = game;
                    assert!(host.camera().is_some());
                    assert!(host.project(ahead1).is_some());
                }

                // Leave world to title: native_camera_frame clears and both reads return None.
                let stale = game.native_camera_frame.clone().unwrap();
                game.finish_close_world().unwrap();
                assert!(game.native_camera_frame.is_none());
                assert!(game.title.is_some());
                assert!(game.player.is_none());
                {
                    let _frame = game.activate_projection_frame();
                    let host: &dyn ClientHost = game;
                    assert!(host.camera().is_none());
                    assert!(host.project(ahead1).is_none());
                }

                // Even if a stale snapshot were present without a loaded player or on title,
                // both camera() and project() refuse to expose it.
                game.native_camera_frame = Some(stale);
                {
                    let _frame = game.activate_projection_frame();
                    let host: &dyn ClientHost = game;
                    assert!(host.camera().is_none());
                    assert!(host.project(ahead1).is_none());
                }
                game.native_camera_frame = None;

                // World 2: before first frame extraction, camera/project stay None;
                // once extracted, they reflect the new world's camera.
                let pos2 = glam::DVec3::new(-40.0, 73.62, 15.0);
                game.title = None;
                game.player =
                    Some(PlayerMotion::new(game.motion, Vec3::new(-40.0, 72.0, 15.0)).unwrap());
                {
                    let _frame = game.activate_projection_frame();
                    let host: &dyn ClientHost = game;
                    assert!(host.camera().is_none());
                    assert!(host.project([-40.0, 73.62, 25.0]).is_none());
                }
                extract_at(game, pos2);
                {
                    let _frame = game.activate_projection_frame();
                    let host: &dyn ClientHost = game;
                    let cam = host.camera().expect("fresh camera in new world");
                    assert_eq!(cam.position, pos2.to_array());
                    assert!(host.project([-40.0, 73.62, 25.0]).is_some());
                }
            });
        });
    }
}
