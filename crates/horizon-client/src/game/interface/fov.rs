//! Field of view (`Camera.tickFov`, `calculateFov`,
//! `AbstractClientPlayer.getFieldOfViewModifier`), view and hurt bobbing
//! (`GameRenderer.bobHurt`, `bobView`), the portal and Nausea spin
//! (`GameRenderer.renderLevel`) and the spyglass (`SpyglassItem`,
//! `Hud.extractSpyglassOverlay`). The arithmetic is `horizon_client::camera`.
use super::Game;
use horizon_core::position::BlockPos;

pub(super) fn camera_effects_enabled(title: bool, studio_freecam: bool) -> bool {
    !title && !studio_freecam
}

pub(super) fn studio_draws_hand(studio_freecam: bool, ordinary_hand_visible: bool) -> bool {
    !studio_freecam && ordinary_hand_visible
}
use horizon_client::{
    camera::{
        BobState, CameraFluid, FovPlayer, HurtBob, UseItem, bob_matrix, field_of_view_modifier,
        spinning_effect_matrix,
    },
    fog::{FogType, fog_type},
    hud::HudBatch,
    hud_layout, hud_overlays,
    living_attributes::Live,
};
use horizon_world::attribute_map::ValueKind;

fn valid_fov_modifier(modifier: f32, fallback: f32) -> f32 {
    if modifier.is_finite() && (0.01..=10.0).contains(&modifier) {
        modifier
    } else {
        fallback
    }
}

/// The movement speed `AbstractClientPlayer.getFieldOfViewModifier` reads:
/// `getAttributeValue(MOVEMENT_SPEED)` of the player's `attributes` as they
/// are now. `kept` is `speed`, the copy `Player.aiStep` takes, which only the
/// on-foot movement step refreshes here: a passenger's is stale, and a player
/// made anew in its boat by a dimension change keeps 0, half the field of view
/// (#19117). It stands in only for a map without the attribute.
/// `Abilities.DEFAULT_WALKING_SPEED`: the server never sends a remote
/// player's abilities (`RemotePlayer.abilities` keeps the constructed
/// defaults), so a spectated player's field of view divides by this.
const REMOTE_PLAYER_WALKING_SPEED: f32 = 0.1;

/// `AbstractClientPlayer.getFieldOfViewModifier` for a spectated player.
fn spectated_player_fov(
    m: &horizon_client::mobs::Mob,
    is_spyglass: impl Fn(&horizon_client::items::ItemStack) -> bool,
) -> Option<FovPlayer> {
    if &*m.kind.id != "minecraft:player" {
        return None;
    }
    let using = (m.extra.using_item > 0).then(|| {
        let slot = if m.extra.using_off_hand {
            horizon_items::equipment::OFFHAND
        } else {
            horizon_items::equipment::MAINHAND
        };
        let item = m.extra.slot_stack(slot).map_or(UseItem::Other, |stack| {
            if is_spyglass(stack) {
                UseItem::Spyglass
            } else if &*stack.item == "minecraft:bow" {
                UseItem::Bow
            } else {
                UseItem::Other
            }
        });
        (item, m.extra.using_item)
    });
    Some(FovPlayer {
        flying: false,
        walking_speed: REMOTE_PLAYER_WALKING_SPEED,
        movement_speed: m.movement_speed(),
        using,
    })
}

fn fov_movement_speed(attributes: &Live, kept: f32) -> f64 {
    attributes
        .key("minecraft:movement_speed")
        .and_then(|key| attributes.value(Some(key), ValueKind::Computed).ok())
        .unwrap_or(f64::from(kept))
}

impl Game<'_> {
    /// `Player.isScoping`: using a spyglass (or a stack with `spyglass_scope`).
    pub(super) fn scoping(&self) -> bool {
        self.using
            .and_then(|(slot, _)| self.stack_in(slot))
            .is_some_and(|s| {
                self.stack_can_perform(
                    s,
                    super::item_abilities::ability::SPYGLASS_SCOPE,
                    &*s.item == "minecraft:spyglass",
                )
            })
    }
    /// `options.fovEffectScale`.
    pub(super) fn fov_effect_scale(&self) -> f32 {
        self.settings.file.double("fovEffectScale") as f32
    }
    /// `options.screenEffectScale` (Distortion Effects).
    pub(super) fn screen_effect_scale(&self) -> f32 {
        self.settings.file.double("screenEffectScale") as f32
    }
    /// `LocalPlayer.getEffectBlendFactor(NAUSEA, partial)`: 0 without the effect.
    pub(super) fn nausea_blend(&self, partial: f32) -> f32 {
        if self.potions.effects.get("nausea").is_none() {
            return 0.0;
        }
        let fx = &self.screen_fx;
        fx.o_nausea + partial * (fx.nausea - fx.o_nausea)
    }
    /// The spin `GameRenderer.renderLevel` multiplies into the level's
    /// projection: the larger of the portal and Nausea intensities, scaled by
    /// Distortion Effects squared, turning by `LocalPlayer.getSpinningEffectAngle`.
    pub(super) fn spinning_matrix(&self, partial: f32) -> glam::Mat4 {
        let fx = &self.screen_fx;
        let portal = fx.o_portal + partial * (fx.portal - fx.o_portal);
        let scale = self.screen_effect_scale();
        let intensity = portal.max(self.nausea_blend(partial)) * (scale * scale);
        spinning_effect_matrix(intensity, fx.spinning_time + partial * fx.spinning_speed)
    }
    /// What `AbstractClientPlayer.getFieldOfViewModifier` reads.
    fn fov_player(&self) -> Option<FovPlayer> {
        let p = self.player.as_ref()?;
        let using = self.using.and_then(|(slot, ticks)| {
            let stack = self.stack_in(slot)?;
            let item = if self.stack_can_perform(
                stack,
                super::item_abilities::ability::SPYGLASS_SCOPE,
                &*stack.item == "minecraft:spyglass",
            ) {
                UseItem::Spyglass
            } else if self
                .items()
                .get(&stack.item)
                .is_some_and(|i| i.is("minecraft:bow"))
            {
                UseItem::Bow
            } else {
                UseItem::Other
            };
            Some((item, ticks as i32))
        });
        Some(FovPlayer {
            flying: p.flying,
            walking_speed: self.remote_walking_speed(),
            movement_speed: fov_movement_speed(&p.attributes, p.speed),
            using,
        })
    }
    /// `Camera.tick`: the eye height and the field-of-view modifier ease
    /// halfway toward the player's each tick.
    pub(super) fn tick_fov(&mut self) {
        let first_person = self.camera_type.is_first_person();
        let effect = self.fov_effect_scale();
        let target = self.fov_player().map_or(1.0, |player| {
            let base = field_of_view_modifier(&player, first_person, effect);
            let mut modifier = base;
            self.native_compute_fov_modifier(&player, base, &mut modifier);
            valid_fov_modifier(modifier, base)
        });
        let target = self.zoomed_fov_target(target);
        let snap_eye_height =
            cfg!(feature = "horizon-extras") && self.settings.extras.pvp.tweaks.sneak_snap;
        horizon_client::mobs::anim::set_legacy_crouch_pose(
            cfg!(feature = "horizon-extras") && self.settings.extras.pvp.tweaks.legacy_crouch_pose,
        );
        // A server's spectator camera on another entity: its eye height,
        // and its own field-of-view modifier when it is a player (vanilla's
        // `AbstractClientPlayer` branch), else 1; the zoom extra still
        // narrows it.
        if let Some(e) = self.spectated_camera_snapshot() {
            let player = self.camera_mob().and_then(|m| {
                spectated_player_fov(m, |s| {
                    self.stack_can_perform(
                        s,
                        super::item_abilities::ability::SPYGLASS_SCOPE,
                        &*s.item == "minecraft:spyglass",
                    )
                })
                .map(|mut player| {
                    // A content mod's bow (templated on `minecraft:bow`) narrows
                    // the spectated view like a vanilla bow's draw.
                    if m.extra.using_item > 0
                        && m.extra
                            .slot_stack(if m.extra.using_off_hand {
                                horizon_items::equipment::OFFHAND
                            } else {
                                horizon_items::equipment::MAINHAND
                            })
                            .is_some_and(|s| {
                                self.items()
                                    .get(&s.item)
                                    .is_some_and(|i| i.is("minecraft:bow"))
                            })
                        && let Some((item, _)) = &mut player.using
                    {
                        *item = UseItem::Bow;
                    }
                    player
                })
            });
            let target = player.map_or(1.0, |player| {
                field_of_view_modifier(&player, first_person, effect)
            });
            self.view.tick_with_eye_height(
                Some(e.eye_height),
                self.zoomed_fov_target(target),
                snap_eye_height,
            );
            return;
        }
        let eye = self.player.as_ref().map(|p| {
            if self.sleeping.is_some() {
                0.2
            } else {
                p.dimensions.eye_height
            }
        });
        self.view.tick_with_eye_height(eye, target, snap_eye_height);
    }
    /// The player's `deathTime` while dead or dying: whole ticks counted by
    /// `LivingEntity.tickDeath`, so `deathTime + partialTicks` in
    /// `Camera.extractRenderState` rises smoothly across frames.
    pub(super) fn death_time(&self) -> Option<i32> {
        let p = self.player.as_ref()?;
        p.health
            .dead_or_dying()
            .then(|| self.ui.death_time.min(i32::MAX as u32) as i32)
    }
    /// `Camera.getFluidInCamera` for the camera at `camera`, where the parts of each block it
    /// reads may answer the state the camera sees there (`state_at_viewpoint`). Both paths go
    /// through the replaceable `fog_type`.
    pub(super) fn camera_fog_type(&self, camera: [f64; 3]) -> FogType {
        let (world, facts, near) = (&self.world, self.res.facts(), self.near_plane());
        if !mod_api::__private::has_scoped_hook(mod_api::HookId::StateAtViewpoint) {
            return fog_type(world, facts, camera, &near, &|state, _| state);
        }
        let seen = |state, [x, y, z]: [i32; 3]| {
            if !super::api_values::block_state::block_listens(
                mod_api::HookId::StateAtViewpoint,
                state,
            ) {
                return state;
            }
            let mut seen = state;
            self.native_state_at_viewpoint(state, BlockPos::new(x, y, z), camera, &mut seen);
            seen
        };
        fog_type(world, facts, camera, &near, &seen)
    }
    /// The fluid at the camera, as `Camera.getFluidInCamera` reports it.
    pub(super) fn camera_fluid(&self, camera: [f64; 3]) -> CameraFluid {
        match self.camera_submersion(camera) {
            FogType::Water => CameraFluid::Water,
            FogType::Lava => CameraFluid::Lava,
            FogType::PowderSnow => CameraFluid::PowderSnow,
            FogType::Atmospheric => CameraFluid::None,
        }
    }
    /// `Camera.calculateFov` with `modifyFovBasedOnDeathOrFluid`.
    pub(super) fn fov_degrees(&self, partial: f32, camera: [f64; 3]) -> f32 {
        if self.studio.flying() {
            return self.studio.freecam.fov.clamp(1.0, 179.0);
        }
        if let Some(fov) = self.control_camera.and_then(|camera| camera.fov) {
            return fov.clamp(1.0, 179.0);
        }
        let fov = self.view.calculate_fov(
            partial,
            self.settings.fov as i32,
            self.fov_effect_scale(),
            self.death_time(),
            self.camera_fluid(camera),
            false,
        );
        let vanilla = self.zoomed_fov_degrees(fov);
        let mut degrees = vanilla;
        self.native_compute_fov(partial, camera, &mut degrees);
        if degrees.is_finite() && (1.0..=179.0).contains(&degrees) {
            degrees
        } else {
            vanilla
        }
    }
    /// How many times the view is magnified right now: the player's field of
    /// view over the one actually in use, and 1 when nothing is zooming.
    ///
    /// Reads the result rather than any one zoom, so it covers all three:
    /// the spyglass (`AbstractClientPlayer.getFieldOfViewModifier`'s tenth
    /// while `isScoping`), the zoom mod (`native_zoom`) and any mod that
    /// narrows the field of view through `native_compute_fov`.
    pub(super) fn zoom_magnification(&self, camera: [f64; 3]) -> f32 {
        let now = self.fov_degrees(1.0, camera);
        let base = self.settings.fov.clamp(1.0, 179.0);
        if now.is_finite() && now > 0.5 {
            (base / now).max(1.0)
        } else {
            1.0
        }
    }
    /// What far terrain should plan for a zoomed view, or `None` when the
    /// `lodZoomDetail` extra is off or nothing is zooming (`lod::ZoomAim`).
    pub(super) fn lod_aim(&self, camera: [f64; 3]) -> Option<horizon_client::lod::ZoomAim> {
        if !self.settings.extras.lod_zoom_detail {
            return None;
        }
        horizon_client::lod::ZoomAim::new(
            self.yaw,
            self.fov_degrees(1.0, camera),
            self.zoom_magnification(camera),
        )
    }
    /// `Camera.calculateHudFov`: the first-person hand's field of view.
    pub(super) fn hud_fov_degrees(&self, partial: f32, camera: [f64; 3]) -> f32 {
        self.view.calculate_hud_fov(
            partial,
            self.fov_effect_scale(),
            self.death_time(),
            self.camera_fluid(camera),
        )
    }
    /// The pose `GameRenderer.renderLevel` multiplies into the projection:
    /// `bobHurt`, then `bobView` with the View Bobbing option.
    pub(super) fn bob_matrix(&self, partial: f32) -> glam::Mat4 {
        let Some(p) = self.player.as_ref() else {
            return glam::Mat4::IDENTITY;
        };
        let mut hurt = HurtBob {
            hurt_time: p.health.hurt_animation_time as f32 - partial,
            hurt_duration: p.health.hurt.hurt_duration,
            hurt_dir: p.health.hurt_dir,
            death_time: self.death_time().map(|t| t as f32 + partial),
        };
        let vanilla_strength = self.settings.file.double("damageTiltStrength");
        let mut strength = vanilla_strength;
        let mut canceled = false;
        if (hurt.hurt_time > 0.0 || hurt.death_time.is_some())
            && mod_api::__private::enabled_listened(mod_api::HookId::HurtCamera)
        {
            let mut hurt_dir = hurt.hurt_dir;
            self.native_hurt_camera(mod_api::__private::HurtCameraCall {
                partial_tick: partial,
                strength: &mut strength,
                hurt_dir: &mut hurt_dir,
                canceled: &mut canceled,
            });
            // Vanilla's damage waveform can scale strength by up to 14 before narrowing to f32.
            if !strength.is_finite() || strength.abs() > f64::from(f32::MAX) / 14.0 {
                strength = vanilla_strength;
            }
            if hurt_dir.is_finite() && hurt_dir != hurt.hurt_dir {
                hurt.hurt_dir = hurt_dir % 360.0;
            }
        }
        let state = BobState {
            // Omitting the living state skips all of bobHurt, including the death twist.
            living: (!canceled).then_some(hurt),
            player: Some((
                self.avatar.backwards_interpolated_walk_distance(partial),
                self.avatar.interpolated_bob(partial),
            )),
        };
        glam::Mat4::from_cols_array(&bob_matrix(&state, strength, self.settings.view_bobbing).m)
            * self.native_shake_matrix(partial)
    }
    /// `AbstractClientPlayer.tick` and `aiStep` (`ClientAvatarState.tick`,
    /// `updateBob`), `rideTick`'s `resetBob` and `LocalPlayer.move`'s walked
    /// distance, after the player's movement this tick. `before` is the
    /// ground state, velocity and position at the start of the tick.
    pub(super) fn tick_avatar(&mut self, before: (bool, [f64; 3], [f64; 3]), riding: bool) {
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let (ground, velocity, start) = before;
        let swimming = p.pose == horizon_client::pose::Pose::Swimming;
        let alive = !p.health.dead_or_dying();
        let (dx, dz) = (
            (p.position.x - start[0]) as f32,
            (p.position.z - start[2]) as f32,
        );
        self.avatar.tick(start);
        self.avatar
            .update_bob(ground && alive && !swimming, velocity);
        if riding {
            self.avatar.reset_bob();
        } else {
            self.avatar.add_walked(dx, dz);
        }
    }
    /// `SpyglassItem.use`: the sound, then start scoping (a mod's `Start`
    /// may refuse that, not the sound).
    pub(super) fn use_spyglass(&mut self) {
        // Player.playSound: at the feet (getY), not the eyes.
        let at = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        self.audio.play("minecraft:item.spyglass.use", at, 1.0, 1.0);
        self.award_stat("used", "minecraft:spyglass", 1);
        self.start_using_item();
    }
    /// `SpyglassItem.releaseUsing` / `finishUsingItem` (after 1200 ticks).
    pub(super) fn stop_spyglass(&mut self) {
        // Entity.playSound: at the feet, like use_spyglass above.
        let at = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        self.audio
            .play("minecraft:item.spyglass.stop_using", at, 1.0, 1.0);
    }
    /// `Hud.extractCameraOverlays`: the spyglass scope, its size easing
    /// towards 1.125 by half the frame's `DeltaTracker.getGameTimeDeltaTicks`
    /// (the clock's tickrate-aware advance, not the frame's raw length) and
    /// reset to 0.5 while not scoping in first person.
    pub(super) fn advance_spyglass(&mut self) -> bool {
        self.scope_scale += 0.5 * self.clock.game_time_delta_ticks() * (1.125 - self.scope_scale);
        if !self.camera_type.is_first_person() {
            return false;
        }
        if !self.scoping() {
            self.scope_scale = 0.5;
            return false;
        }
        true
    }

    pub(super) fn draw_spyglass(&mut self, batch: &mut HudBatch) {
        if !self.advance_spyglass() {
            return;
        }
        let draws =
            hud_overlays::spyglass(batch.width as i32, batch.height as i32, self.scope_scale);
        hud_layout::paint(batch, &self.gui.atlas, &draws);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FovPlayer, camera_effects_enabled, field_of_view_modifier, fov_movement_speed,
        spectated_player_fov, studio_draws_hand, valid_fov_modifier,
    };

    /// A mob of `kind`: the player type the game itself builds, renamed
    /// (`minecraft:player` gets no loaded type).
    fn mob(kind: &str) -> horizon_client::mobs::Mob {
        use std::sync::Arc;
        let mut t = (*super::super::perspective::server_player_type()).clone();
        t.id = kind.to_owned();
        horizon_client::mobs::Mob::new(9, Arc::new(t), horizon_core::geometry::Vec3::ZERO, 0.0)
    }

    /// `Camera.tickFov` on a spectated player: the modifier is the
    /// spectated player's own (`AbstractClientPlayer.getFieldOfViewModifier`
    /// over a `RemotePlayer`'s default abilities), not the local player's
    /// and not 1: sprinting at twice the walking speed is
    /// (0.2 × 1.3 / 0.1 + 1) / 2 = 1.8. A mob is never a player: no modifier.
    #[test]
    fn a_spectated_players_own_modifier_drives_the_field_of_view() {
        let mut player = mob("minecraft:player");
        player.attrs.speed = 0.2;
        player.extra.sprinting = true;
        let fov =
            spectated_player_fov(&player, |s| &*s.item == "minecraft:spyglass").expect("a player");
        assert!(!fov.flying);
        assert_eq!(fov.walking_speed, 0.1);
        let modifier = field_of_view_modifier(&fov, true, 1.0);
        assert!((modifier - 1.8).abs() < 1e-6, "{modifier}");

        let zombie = mob("minecraft:zombie");
        assert!(spectated_player_fov(&zombie, |s| &*s.item == "minecraft:spyglass").is_none());
    }

    /// The spectated player's spyglass narrows the view in first person
    /// (0.1, as the local player's does) and not in third, where its
    /// movement speed alone counts.
    #[test]
    fn a_spectated_players_spyglass_narrows_only_in_first_person() {
        let mut player = mob("minecraft:player");
        player.attrs.speed = 0.1;
        player.extra.using_item = 5;
        player.extra.set_slot_stack(
            horizon_items::equipment::MAINHAND,
            Some(horizon_client::items::ItemStack::new(
                "minecraft:spyglass",
                1,
            )),
        );
        let fov =
            spectated_player_fov(&player, |s| &*s.item == "minecraft:spyglass").expect("a player");
        assert_eq!(field_of_view_modifier(&fov, true, 1.0), 0.1);
        assert_eq!(field_of_view_modifier(&fov, false, 1.0), 1.0);
    }
    #[test]
    fn a_player_made_anew_in_its_boat_keeps_its_field_of_view() {
        // A dimension change makes the player anew in its boat: its movement speed attribute is
        // the walking speed, 0.1, but no on-foot step has copied it into `speed`, still 0.
        // Vanilla reads the attribute: (0.1 / 0.1 + 1) / 2 = 1, the view unchanged. Read from
        // `speed` it was (0 / 0.1 + 1) / 2 = 0.5, half the field of view (#19117).
        let bits = |v: f64| format!("{:016x}", v.to_bits());
        // Attributes.MOVEMENT_SPEED (0.7 in [0, 1024]) and Player.createAttributes' 0.1.
        let catalog = horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION,
            "attributes": [{
                "id": "minecraft:movement_speed",
                "default": bits(0.7),
                "min": bits(0.0),
                "max": bits(1024.0),
                "syncable": true,
            }],
            "entities": {"minecraft:player": {"minecraft:movement_speed": bits(0.1)}},
        }))
        .unwrap();
        let attributes = horizon_client::living_attributes::new_live(
            &std::sync::Arc::new(catalog),
            "minecraft:player",
        )
        .unwrap();
        let player = FovPlayer {
            flying: false,
            walking_speed: 0.1,
            movement_speed: fov_movement_speed(&attributes, 0.0),
            using: None,
        };
        assert_eq!(field_of_view_modifier(&player, true, 1.0), 1.0);
    }

    /// #19117 through the client: a portal's `ClientboundRespawnPacket` makes the window's
    /// player anew once its position comes, its `speed` 0 until an on-foot step copies the
    /// movement speed attribute, a step a passenger in its boat never takes. `Camera.tickFov`
    /// eases toward `getFieldOfViewModifier`, which reads the attribute, 0.1: the target stays
    /// 1 and the view as the portal found it. Read from `speed` the target was 0.5, and the view
    /// narrowed to 0.75 in a tick.
    #[test]
    #[ignore = "daily"]
    fn the_field_of_view_holds_through_a_portal() {
        use horizon_protocol::packets::play::{self, Clientbound as C};
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(pipe, "Steve").unwrap();
        let spawn = |dimension: &str| play::SpawnInfo {
            dimension_type: 0,
            dimension: dimension.into(),
            seed: 1,
            game_type: 0,
            previous_game_type: None,
            debug: false,
            flat: false,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 63,
        };
        game.handle_packet(C::Login(play::Login {
            player_id: 7,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: spawn("minecraft:overworld"),
            online_mode: false,
            enforces_secure_chat: false,
        }))
        .unwrap();
        let position = |teleport| {
            C::PlayerPosition(play::PlayerPosition {
                teleport,
                position: [0.5, 65.0, 0.5],
                delta: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
                relatives: 0,
            })
        };
        game.handle_packet(position(1)).unwrap();
        // Through a Nether portal: the Respawn keeps all data, the position makes the player.
        game.handle_packet(C::Respawn(play::Respawn {
            spawn: spawn("minecraft:the_nether"),
            keep: 3,
        }))
        .unwrap();
        game.handle_packet(position(2)).unwrap();
        // The view as it was before the portal, settled at 1.
        game.view.fov_modifier = 1.0;
        game.tick_fov();
        assert_eq!(game.view.fov_modifier, 1.0);
    }

    /// `Hud.extractCameraOverlays`: the spyglass scope eases by
    /// `DeltaTracker.getGameTimeDeltaTicks`, so at `/tick rate 10` a 100 ms
    /// frame eases by one game tick (100 ms over the 100 ms tick target),
    /// whatever the frame's raw length in twentieths was.
    #[test]
    #[ignore = "daily"]
    fn spyglass_easing_uses_game_time_delta_ticks() {
        use horizon_client::{hud::HudBatch, items::ItemStack};
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:spyglass", 1));
            game.using = Some((game.selected, 0));
            assert!(game.scoping(), "holding the use button on a spyglass");
            game.clock.set_rate(10.0);
            let target = game.tick_target_millis();
            game.clock
                .advance(std::time::Duration::from_millis(100), target);
            assert_eq!(game.clock.game_time_delta_ticks(), 1.0);
            game.frame_ticks = 999.0;
            game.scope_scale = 0.5;
            let mut batch = HudBatch::scratch([640, 480]);
            game.draw_spyglass(&mut batch);
            // 0.5 + 0.5 * 1.0 * (1.125 - 0.5), as `Mth.lerp(0.5 * delta, ...)`.
            assert_eq!(game.scope_scale, 0.8125);
        });
    }

    #[test]
    fn modifier_validation() {
        assert_eq!(valid_fov_modifier(0.5, 1.0), 0.5);
        for value in [f32::NAN, f32::INFINITY, 0.0, 10.1] {
            assert_eq!(valid_fov_modifier(value, 1.0), 1.0);
        }
    }

    #[test]
    fn freecam_uses_unshaken_camera_and_player_view_keeps_hands() {
        assert!(!camera_effects_enabled(false, true));
        assert!(camera_effects_enabled(false, false));
        assert!(!camera_effects_enabled(true, false));
        assert!(studio_draws_hand(false, true));
        assert!(!studio_draws_hand(true, true));
        assert!(!studio_draws_hand(false, false));
    }
}
