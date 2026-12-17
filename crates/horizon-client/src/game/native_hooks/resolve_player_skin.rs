use super::*;

/// A frame-local `resolve_player_skin` override active on `Game::player_model`, plus the
/// profile skin it replaced. `update_remote_skins` rewrites `player_model` from the resolved
/// profile before HUD previews and world/hand extraction each frame, so the override is
/// re-applied there (`reapply_local_player_skin_override`, called at the end of
/// `update_remote_skins_body`) and the saved profile state refreshed to the values that
/// rewrite just landed; `restore_local_player_skin` then puts that refreshed profile back.
pub(in crate::game) struct ActiveLocalPlayerSkin {
    saved_skin: Option<String>,
    saved_slim: bool,
    saved_skin_3d: Option<Arc<horizon_client::mobs::Part>>,
    texture: String,
    slim: bool,
}

impl Game<'_> {
    /// Ask client mods for a frame-local skin texture and model override for the local player.
    pub(in crate::game) fn native_resolve_player_skin(
        &self,
        selection: &mut Option<mod_api::PlayerSkinOverride>,
    ) {
        self.fire_resolve_player_skin(selection);
    }

    /// Resolve the hook once for this frame and apply the chosen override on
    /// `self.player_model`, remembering the profile state it replaced (refreshed later by
    /// `reapply_local_player_skin_override` when the HUD resolves skins). Returns whether an
    /// override is now active. Re-applying while one is already active is a no-op: the hook
    /// is asked once per frame.
    pub(in crate::game) fn apply_local_player_skin_override(&mut self) -> bool {
        if self.local_player_skin_override.is_some() {
            return true;
        }
        if !mod_api::__private::listened(mod_api::HookId::ResolvePlayerSkin)
            || !self.native_window()
            || self.player_model.is_none()
        {
            return false;
        }
        let mut selection = None;
        self.native_resolve_player_skin(&mut selection);
        let Some(chosen) = selection else {
            return false;
        };
        let name = chosen.texture.to_string();
        if self
            .dynamic_textures
            .live_sprite(&self.gui.atlas, &name, [64, 64])
            .is_none()
        {
            return false;
        }
        let slim = chosen.model == mod_api::PlayerModel::Slim;
        let (saved_skin, saved_slim, saved_skin_3d) = {
            let Some(mob) = self.player_model.as_mut() else {
                return false;
            };
            (
                mob.skin.replace(name.clone()),
                mob.slim,
                mob.skin_3d.take(),
            )
        };
        self.local_player_skin_override = Some(ActiveLocalPlayerSkin {
            saved_skin,
            saved_slim,
            saved_skin_3d,
            texture: name,
            slim,
        });
        if let Some(mob) = self.player_model.as_mut() {
            mob.slim = slim;
        }
        true
    }

    /// Re-apply the active override after `update_remote_skins_body` has rewritten
    /// `self.player_model` from the resolved profile. The values that rewrite landed become
    /// the new saved profile state, so restoring later brings back the refreshed profile,
    /// not the snapshot from before the HUD ran. A second call in the same frame (the skin
    /// resolution can run more than once) sees the override already in place and is a no-op.
    pub(in crate::game) fn reapply_local_player_skin_override(&mut self) {
        let Some(active) = self.local_player_skin_override.as_ref() else {
            return;
        };
        let (texture, slim) = (active.texture.clone(), active.slim);
        let profile = {
            let Some(mob) = self.player_model.as_mut() else {
                return;
            };
            if mob.skin.as_deref() == Some(texture.as_str())
                && mob.slim == slim
                && mob.skin_3d.is_none()
            {
                return;
            }
            // `mob` currently holds the just-resolved profile skin.
            let profile_skin = mob.skin.replace(texture);
            let profile_slim = mob.slim;
            let profile_skin_3d = mob.skin_3d.take();
            mob.slim = slim;
            (profile_skin, profile_slim, profile_skin_3d)
        };
        if let Some(active) = self.local_player_skin_override.as_mut() {
            active.saved_skin = profile.0;
            active.saved_slim = profile.1;
            active.saved_skin_3d = profile.2;
        }
    }

    /// Restore the local player's profile skin state (as last refreshed by the HUD's skin
    /// resolution) once frame geometry has been extracted.
    pub(in crate::game) fn restore_local_player_skin(&mut self) {
        let Some(active) = self.local_player_skin_override.take() else {
            return;
        };
        if let Some(mob) = self.player_model.as_mut() {
            mob.skin = active.saved_skin;
            mob.slim = active.saved_slim;
            mob.skin_3d = active.saved_skin_3d;
        }
    }
}

#[cfg(test)]
mod resolve_player_skin_tests {
    use super::*;
    use horizon_client::hud::{HudBatch, Rect};
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    use mod_api::{
        ClientHost, Hooks, Identifier, ModEntry, PlayerModel, PlayerSkinOverride,
        ResolvePlayerSkinEvent,
        content::crash::{ModCall, ModGuard},
    };
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    const GREEN: [u8; 4] = [0, 255, 0, 255];

    struct SkinPicker {
        selection: Arc<Mutex<Option<PlayerSkinOverride>>>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for SkinPicker {
        fn resolve_player_skin(
            &self,
            _host: &dyn ClientHost,
            event: &mut ResolvePlayerSkinEvent<'_>,
        ) {
            *event.selection = self.selection.lock().unwrap().clone();
        }
    }

    fn in_mod(id: &'static str) -> ModGuard {
        mod_platform::content::crash::enter_native_mod(ModCall {
            id,
            hook: "client_tick_post",
            part: None,
        })
    }

    fn uv_in_rect(uv: [f32; 2], rect: Rect) -> bool {
        let eps = 1e-5;
        uv[0] >= rect.u0 - eps
            && uv[0] <= rect.u1 + eps
            && uv[1] >= rect.v0 - eps
            && uv[1] <= rect.v1 + eps
    }

    #[test]
    #[ignore = "daily"]
    fn live_skin_selection_updates_model_arm_and_preview_and_ignores_invalid() {
        let selection = Arc::new(Mutex::new(None));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "skin-picker",
            Box::new(SkinPicker {
                selection: selection.clone(),
            }),
        )]
        .into();

        with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
                game.title = None;
                game.camera_type = CameraType::FirstPerson;
                game.tick_player_model();
                assert!(game.player_model.is_some());

                // `original_skin`/`original_slim` below name the refreshed profile the
                // restore in step 1 lands; steps after it compare against that.
                let (vanilla_hand, _) = game.hand_geometry(1.0);
                assert!(!vanilla_hand.is_empty());

                let slim_id = Identifier::parse("skin-picker:skins/slim").unwrap();
                let wide_id = Identifier::parse("skin-picker:skins/wide").unwrap();
                let wrong_size_id = Identifier::parse("skin-picker:skins/small").unwrap();
                let missing_id = Identifier::parse("skin-picker:skins/missing").unwrap();

                {
                    let _call = in_mod("skin-picker");
                    game.create_dynamic_texture(&slim_id, 64, 64, &GREEN.repeat(64 * 64))
                        .unwrap();
                    game.create_dynamic_texture(&wide_id, 64, 64, &GREEN.repeat(64 * 64))
                        .unwrap();
                    game.create_dynamic_texture(&wrong_size_id, 16, 16, &GREEN.repeat(16 * 16))
                        .unwrap();
                }

                let (slim_handle, _) = game
                    .dynamic_textures
                    .lookup(&slim_id.to_string())
                    .expect("slim dynamic texture registered");
                let (wide_handle, _) = game
                    .dynamic_textures
                    .lookup(&wide_id.to_string())
                    .expect("wide dynamic texture registered");
                let unit_rect = Rect {
                    u0: 0.0,
                    v0: 0.0,
                    u1: 1.0,
                    v1: 1.0,
                    w: 64,
                    h: 64,
                };

                // 1. Valid slim override updates body, first-person arm, local_player_arm_skin,
                //    and inventory preview, then restores cleanly.
                *selection.lock().unwrap() = Some(PlayerSkinOverride {
                    texture: slim_id.clone(),
                    model: PlayerModel::Slim,
                });
                assert!(game.apply_local_player_skin_override());
                assert_eq!(
                    game.local_player_arm_skin(),
                    Some((slim_id.to_string().as_str(), true))
                );

                // The HUD resolves skins inside the frame, after this apply and before
                // previews/world/hand extraction: `update_remote_skins_body` rewrites
                // `player_model` from the resolved profile (simulated here by writing a
                // refreshed profile skin), and its reapply must put the override back.
                // Without the reapply the assertions below see the profile skin instead.
                {
                    let mob = game.player_model.as_mut().unwrap();
                    mob.skin = Some("entity/player/wide/steve".to_owned());
                    mob.slim = false;
                    mob.skin_3d = None;
                }
                game.reapply_local_player_skin_override();
                assert_eq!(
                    game.local_player_arm_skin(),
                    Some((slim_id.to_string().as_str(), true))
                );

                game.camera_type = CameraType::FirstPerson;
                let (slim_hand, _) = game.hand_geometry(1.0);
                assert!(!slim_hand.is_empty());
                assert!(slim_hand.iter().all(|v| {
                    horizon_client::gfx::is_dynamic_overlay(v.layer)
                        && horizon_client::gfx::dynamic_texture_handle(v) == slim_handle
                        && uv_in_rect(v.uv, unit_rect)
                }));

                game.camera_type = CameraType::ThirdPersonBack;
                // The fixture never computes the camera view, so say the detached
                // (third-person) view is active: `player_model_geometry` gates the
                // local body on it.
                game.view.detached = true;
                let mut body_verts = Vec::new();
                game.player_model_geometry(glam::DVec3::ZERO, 1.0, None, &mut body_verts);
                game.view.detached = false;
                assert!(!body_verts.is_empty());
                assert!(body_verts.iter().any(|v| {
                    horizon_client::gfx::is_dynamic_overlay(v.layer)
                        && horizon_client::gfx::dynamic_texture_handle(v) == slim_handle
                        && uv_in_rect(v.uv, unit_rect)
                }));
                game.camera_type = CameraType::FirstPerson;

                let mut preview = HudBatch::scratch([320, 240]);
                game.draw_player_preview(&mut preview, 26.0, 8.0, 75.0, 78.0, 30.0, 0.0625);
                assert!(!preview.vertices.is_empty());
                assert!(preview.blends.iter().any(|(_, b)| matches!(
                    b,
                    horizon_client::hud::Blend::DepthDynamicTexture(_, h, _) if *h == slim_handle
                )));

                game.restore_local_player_skin();
                // Restore brings back the refreshed profile the HUD landed, not the
                // pre-HUD snapshot.
                assert_eq!(
                    game.player_model.as_ref().unwrap().skin.as_deref(),
                    Some("entity/player/wide/steve")
                );
                assert!(!game.player_model.as_ref().unwrap().slim);
                assert_eq!(
                    game.local_player_arm_skin().map(|(_, slim)| slim),
                    Some(false)
                );
                let original_skin = Some("entity/player/wide/steve".to_owned());
                let original_slim = false;

                // 2. Valid wide override updates model width and texture distinctly from slim.
                *selection.lock().unwrap() = Some(PlayerSkinOverride {
                    texture: wide_id.clone(),
                    model: PlayerModel::Wide,
                });
                assert!(game.apply_local_player_skin_override());
                assert_eq!(
                    game.local_player_arm_skin(),
                    Some((wide_id.to_string().as_str(), false))
                );
                let (wide_hand, _) = game.hand_geometry(1.0);
                assert!(!wide_hand.is_empty());
                assert!(wide_hand.iter().all(|v| {
                    horizon_client::gfx::is_dynamic_overlay(v.layer)
                        && horizon_client::gfx::dynamic_texture_handle(v) == wide_handle
                        && uv_in_rect(v.uv, unit_rect)
                }));
                assert_ne!(
                    slim_hand.iter().map(|v| v.pos).collect::<Vec<_>>(),
                    wide_hand.iter().map(|v| v.pos).collect::<Vec<_>>(),
                    "slim and wide arms should emit different geometry"
                );
                game.restore_local_player_skin();

                // 3. Cleared, missing, wrongly sized, and freed selections leave the original
                //    skin and model intact.
                for bad in [
                    None,
                    Some(PlayerSkinOverride {
                        texture: missing_id,
                        model: PlayerModel::Slim,
                    }),
                    Some(PlayerSkinOverride {
                        texture: wrong_size_id,
                        model: PlayerModel::Slim,
                    }),
                ] {
                    *selection.lock().unwrap() = bad;
                    assert!(!game.apply_local_player_skin_override());
                    assert_eq!(game.player_model.as_ref().unwrap().skin, original_skin);
                    assert_eq!(game.player_model.as_ref().unwrap().slim, original_slim);
                }

                {
                    let _call = in_mod("skin-picker");
                    game.free_dynamic_texture(&slim_id).unwrap();
                }
                *selection.lock().unwrap() = Some(PlayerSkinOverride {
                    texture: slim_id,
                    model: PlayerModel::Slim,
                });
                assert!(!game.apply_local_player_skin_override());
                assert_eq!(game.player_model.as_ref().unwrap().skin, original_skin);
                assert_eq!(game.player_model.as_ref().unwrap().slim, original_slim);
            });
        });
    }
}
