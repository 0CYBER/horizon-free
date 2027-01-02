//! Geometry the frame builds on the CPU each time it draws: the breaking cracks (`cracks`), the sun,
//! moon and stars (`celestial_geometry`), the first-person hand and arm (`hand_geometry`,
//! `first_person_arm`) and the rain and snow around the camera (`weather_geometry`).
use super::*;
use horizon_client::breaking::CrackSprite;

/// `FishingRodCast.get`: a hand renderer can show an older copy of a stack during an equip
/// animation. The active hook belongs to the current rod's hand (main first),
/// and only its matching drawn stack has the cast model.
fn fishing_cast_for_drawn_hand(
    hand: Hand,
    drawn: &ItemStack,
    cast_rod: Option<&ItemStack>,
    main_hand_rod: bool,
) -> bool {
    main_hand_rod == (hand == Hand::Main) && cast_rod == Some(drawn)
}

impl Game<'_> {
    /// The cracks to draw and their stage sprites: our own mining and the other players'
    /// (`renderBlockDestroyAnimation`: within 32 blocks of the camera, the furthest progress on
    /// each block).
    pub(in crate::game) fn cracks(&self, camera: glam::DVec3) -> Vec<([i32; 3], CrackSprite)> {
        if self.mining.is_none() && self.destroying.is_empty() {
            return Vec::new();
        }
        // Only a renderer drawing the transparency path draws a translucent crack with its set.
        let transparent = self
            .renderer
            .as_ref()
            .is_some_and(|r| r.translucent_cracks_transparent());
        let mut stages: Vec<([i32; 3], u32)> = Vec::new();
        let mut add = |pos: [i32; 3], stage: u32| match stages.iter_mut().find(|c| c.0 == pos) {
            Some(c) => c.1 = c.1.max(stage),
            None => stages.push((pos, stage)),
        };
        if let Some(m) = &self.mining
            && let Some(stage) = m.stage()
        {
            add(m.pos, u32::from(stage));
        }
        // Every crack in the map is drawn: `ClientLevel.removeBlockBreakingProgress`'s
        // every-20-ticks sweep is the only expiry, so a crack past 400 ticks
        // stays drawn until the sweep drops it. No age filter here.
        for (pos, stage, _at) in self.destroying.values() {
            add(*pos, u32::from(*stage));
        }
        stages
            .into_iter()
            .filter(|(pos, _)| {
                let d = glam::DVec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2]))
                    + 0.5
                    - camera;
                d.length_squared() <= 1024.0
            })
            .filter(|(pos, _)| {
                let state = self.world.block(pos[0], pos[1], pos[2]);
                self.res.facts().get(state).destroy_overlay
            })
            .filter_map(|(pos, stage)| {
                Some((
                    pos,
                    crack_sprite(&self.gui.atlas.sprites, stage, transparent)?,
                ))
            })
            .collect()
    }
    /// SkyRenderer.renderSunMoonAndStars: bodies on a frame rotated Y -90 then X by angle.
    /// Returns the sun and moon quads, and the stars' frame and brightness
    /// (the renderer keeps their geometry, built once). The bodies fade with
    /// the rain (`rainBrightness = 1 - rainLevel`, their colour's alpha).
    pub(super) fn celestial_geometry(
        &self,
        sky: &horizon_client::environment::Sky,
        rain: f32,
    ) -> (Vec<Vertex>, Option<(glam::Mat4, f32)>) {
        const MOON_PHASES: [&str; 8] = [
            "environment/celestial/moon/full_moon",
            "environment/celestial/moon/waning_gibbous",
            "environment/celestial/moon/third_quarter",
            "environment/celestial/moon/waning_crescent",
            "environment/celestial/moon/new_moon",
            "environment/celestial/moon/waxing_crescent",
            "environment/celestial/moon/first_quarter",
            "environment/celestial/moon/waxing_gibbous",
        ];
        let body_color =
            0x00FF_FFFF | (((1.0 - rain).clamp(0.0, 1.0) * 255.0).round() as u32) << 24;
        let mut out = Vec::with_capacity(8);
        let atlas = &self.gui.atlas;
        let frame = |angle: f32| {
            glam::Mat4::from_rotation_y((-90.0f32).to_radians())
                * glam::Mat4::from_rotation_x(angle.to_radians())
        };
        let mut body = |name: &str, angle: f32, size: f32, moon: bool| {
            let Some(r) = atlas.sprites.get(name).copied() else {
                return;
            };
            // How brightly HDR output lets the body shine (mesher::hdr_tier):
            // the moon at the low tier, not the sun's.
            let tier = if moon {
                horizon_client::mesher::LOW
            } else {
                horizon_client::mesher::VERY_BRIGHT
            };
            let m = frame(angle);
            let corners = [(-size, -size), (size, -size), (size, size), (-size, size)];
            // buildCelestialQuad (sun) vs buildMoonPhases: the moon's UVs run
            // the other way round.
            let uv = if moon {
                [[r.u1, r.v1], [r.u0, r.v1], [r.u0, r.v0], [r.u1, r.v0]]
            } else {
                [[r.u0, r.v0], [r.u1, r.v0], [r.u1, r.v1], [r.u0, r.v1]]
            };
            for ((x, z), uv) in corners.iter().zip(uv) {
                let p = m.transform_point3(glam::Vec3::new(*x, 100.0, *z));
                out.push(Vertex {
                    normal: [0; 4],
                    pos: p.to_array(),
                    uv,
                    layer: 2 | u32::from(tier) << 16,
                    color: body_color,
                    light: 0,

                    glint_uv: [0.0, 0.0],
                });
            }
        };
        body("environment/celestial/sun", sky.sun_angle, 30.0, false);
        body(
            MOON_PHASES[sky.moon_phase as usize],
            sky.moon_angle,
            20.0,
            true,
        );
        // SkyRenderer.renderStars: the static star buffer on the same frame.
        let stars =
            (sky.star_brightness > 0.0).then(|| (frame(sky.star_angle), sky.star_brightness));
        (out, stars)
    }
    /// The texture, UV region, optional standalone dynamic handle, and model width that the
    /// first-person arms use, including the fallback when the player's skin has not reached the
    /// atlas.
    fn first_person_arm_skin(
        &self,
    ) -> Option<(&str, horizon_client::hud::Rect, Option<u32>, bool)> {
        let model = self.player_model.as_ref();
        let slim = model.is_some_and(|m| m.slim);
        if let Some(skin) = model.and_then(|m| m.skin.as_deref())
            && let Some((handle, [w, h])) = self.dynamic_textures.lookup(skin)
        {
            return Some((
                skin,
                horizon_client::hud::Rect {
                    u0: 0.0,
                    v0: 0.0,
                    u1: 1.0,
                    v1: 1.0,
                    w,
                    h,
                },
                Some(handle),
                slim,
            ));
        }
        let sprites = &self.gui.atlas.sprites;
        let (sprite, rect) = model
            .and_then(|m| m.skin.as_deref())
            .and_then(|skin| sprites.get_key_value(skin))
            .or_else(|| sprites.get_key_value("entity/player/wide/steve"))?;
        Some((sprite.as_str(), *rect, None, slim))
    }

    pub(in crate::game) fn local_player_arm_skin(&self) -> Option<(&str, bool)> {
        if !self.native_window() || self.player.is_none() {
            return None;
        }
        self.first_person_arm_skin()
            .map(|(sprite, _, _, slim)| (sprite, slim))
    }

    /// `renderPlayerHand` (`AvatarRenderer.renderHand`): the player's own
    /// `left` or right arm with its skin at pose `m`, in its rest pose
    /// turned 0.1 radians outwards. Mods are asked first (`RenderArmEvent`)
    /// and may draw at `m` or leave the arm out.
    pub(super) fn first_person_arm(
        &self,
        left: bool,
        m: glam::Mat4,
        light: u32,
        partial: f32,
        out: &mut Vec<Vertex>,
    ) {
        if mod_api::__private::listened(mod_api::HookId::RenderArm) {
            let eye = self.eye_position().unwrap_or_default();
            let mut draw = BlockEntityDraw::posed(
                partial,
                self.world.game_time,
                light,
                eye.map(|c| c.floor() as i32),
                m,
                horizon_client::block_entity_render::diffuse_lights(self.dim == Dim::Nether),
                std::mem::take(out),
            )
            .animated(self.animation_time());
            let mut canceled = false;
            self.native_render_arm(
                self.own_uuid(),
                self.own_entity_id(),
                left,
                &mut draw,
                &mut canceled,
            );
            *out = draw.into_vertices();
            if canceled {
                return;
            }
        }
        let Some((_, r, dynamic_handle, slim)) = self.first_person_arm_skin() else {
            return;
        };
        let Some(arm) = self.res.player_arm(slim, left).as_ref() else {
            return;
        };
        let z_rot = if left { -0.1 } else { 0.1 };
        let pose = |p: &horizon_client::mobs::Part| {
            let mut pose = p.pose;
            pose[3] = 0.0;
            pose[4] = 0.0;
            pose[5] = if p.name == arm.name { z_rot } else { 0.0 };
            pose
        };
        let arm_start = out.len();
        horizon_client::mobs::render_model(arm, m, &pose, [r.u0, r.v0, r.u1, r.v1], light, 0, out);
        if let Some(handle) = dynamic_handle {
            let glint_uv = horizon_client::gfx::encode_dynamic_texture_handle(handle);
            for v in &mut out[arm_start..] {
                v.layer = (v.layer & !0xffff) | horizon_client::gfx::DYNAMIC_OPAQUE_OVERLAY;
                v.glint_uv = glint_uv;
            }
        }
    }
    /// The hand's vertices from `start` on are item `name` (an arm or a mod's drawing with
    /// `None`) for the `[entity]` stage, up to the next mark: its `[[entity_materials]]` id, or 0.
    pub(in crate::game) fn mark_hand_material(&self, start: usize, name: Option<&str>) {
        let Some(r) = self.renderer.as_ref().filter(|r| r.draws_entity_stage()) else {
            return;
        };
        let id = name.map_or(0, |name| {
            r.native_entity_material(name, horizon_client::gfx::native_entity::EntityKind::Item)
        });
        self.native_shaders
            .hand_materials
            .borrow_mut()
            .push((start as u32, id));
    }

    /// FirstPersonHandsAndItemsRenderer: the right arm or the held items of
    /// both hands in view space, converted to camera-relative world space,
    /// and where the arm and each item start, with the `currentRenderedItemId`
    /// a shader pack reads for them.
    pub(super) fn hand_geometry(&mut self, alpha: f64) -> (Vec<Vertex>, Vec<(u32, i32)>) {
        let mut out = Vec::new();
        let mut runs = Vec::new();
        self.native_shaders.hand_materials.borrow_mut().clear();
        self.hand_shading.clear();
        // Where the hand a mod's pipeline shades starts, and its slot.
        let mut shading: Option<(usize, u32)> = None;
        let shaded = |from: &mut Option<(usize, u32)>, out: &[Vertex]| {
            from.take()
                .filter(|&(start, _)| out.len() > start)
                .map(|(start, slot)| (start as u32..out.len() as u32, slot))
        };
        // F1 hides both; a native HUD mode may keep the hands visible. The
        // replay player's hands remain visible in first person.
        if !self.ui.hands_drawn(
            self.spectator(),
            self.sleeping.is_some(),
            self.camera_type.is_first_person(),
            self.player
                .as_ref()
                .is_some_and(|p| !p.health.dead_or_dying()),
            self.screen == Screen::Dead,
        ) {
            return (out, runs);
        }
        let a = alpha as f32;
        let interpolated_pitch = self.player_model.as_ref().map_or(self.pitch, |model| {
            model.previous_head_pitch + a * (self.pitch - model.previous_head_pitch)
        });
        // FirstPersonHandsAndItemsRenderer: the swing goes to the hand that
        // swings; each hand has its inverse arm height (the swap scale is 1
        // for every item but spears).
        let drawn = *self.first_person_swing();
        let swing = drawn.animation(a);
        let attacks = Hand::BOTH.map(|h| if drawn.attack_hand() == h { swing } else { 0.0 });
        let heights = self.heights.interpolated(a);
        // The hand sway: both hands turn by a tenth of the bobs' lag.
        let to_world = self.hand_under_posed_view(self.sway.to_world(a, &self.view));
        let eye = self.eye_position().unwrap_or_default();
        let light = self.world.light(
            eye[0].floor() as i32,
            eye[1].floor() as i32,
            eye[2].floor() as i32,
        );
        let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
        let shown = self.hands_shown();
        let used_hand = self.used_hand();
        let spinning = self
            .player
            .as_ref()
            .is_some_and(|p| p.auto_spin_attack_ticks > 0);
        let items = self.visible_hand_items();
        let off_hand_empty = items[1].is_none();
        // Combat feel Legacy: a sword is held up while use is held, as 1.8.9's block looked.
        // Only the picture changes: the clicks and what they send stay 26.3's.
        let legacy_block = self.legacy_sword_blocking(items[0].as_ref(), items[1].as_ref());
        for (i, (hand, item)) in Hand::BOTH.into_iter().zip(items).enumerate() {
            self.hand_shading.extend(shaded(&mut shading, &out));
            if !shown[i] {
                continue;
            }
            let scale = item.as_ref().map_or(1.0, |stack| {
                self.pack
                    .item_renderer
                    .models
                    .swap_animation_scale(&horizon_client::item_render::stack_view_shared(stack))
            });
            let attack = attacks[i];
            let inverse_height =
                horizon_client::first_person::equip_displacement(heights[i], scale);
            let snapshot = if mod_api::__private::listened(mod_api::HookId::RenderHand) {
                item.as_ref()
                    .filter(|stack| stack.count > 0)
                    .try_into_api()
                    .ok()
            } else {
                None
            };
            let mut render = mod_api::HandRender {
                player: self.own_uuid(),
                player_entity_id: self.own_entity_id(),
                hand,
                stack: snapshot.as_ref().and_then(Option::as_ref),
                partial: a,
                interpolated_pitch,
                swing: attack,
                equip: inverse_height,
                // LightCoordsUtil.pack(block, sky), as RenderHandEvent
                // gives it, not the vertex's encoding.
                packed_light: u32::from(light & 15) << 4 | u32::from(light >> 4) << 20,
                translation: [0.0; 3],
                rotation: [0.0; 3],
                scale: 1.0,
            };
            // RenderHandEvent: the mods pose the hand, draw in it or leave vanilla's out.
            if snapshot.is_some() {
                let (canceled, shade) =
                    self.render_hand_cancelled(&mut render, to_world, packed, &mut out, &mut runs);
                if canceled {
                    continue;
                }
                shading = shade.map(|slot| (out.len(), slot));
            }
            // No mod moved the hand (always so without one): no matrices to build.
            let [x, y, z] = render.translation;
            let [pitch, yaw, roll] = render.rotation;
            let pose = [x, y, z, pitch, yaw, roll, render.scale];
            let to_world = if pose == [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0] {
                to_world
            } else {
                to_world * native_hooks::hand_pose_matrix(pose)
            };
            // SwingAnimationType.NONE: the hand stays where it is.
            let none = (drawn.current).is_some_and(|c| c.animation.kind == 0);
            let progress = attack;
            let attack = if none { 0.0 } else { attack };
            // SwingAnimationType.STAB: a swing of this hand jabs, whatever it holds now.
            let stab = (drawn.current).is_some_and(|c| c.hand == hand && c.animation.kind == 2);
            // The main hand on its arm, the off hand on the other one.
            let left = self.settings.main_hand_left != (hand == Hand::Off);
            // A Legacy sword held up hides the off hand's shield.
            if hand == Hand::Off && legacy_block {
                continue;
            }
            let Some(stack) = item else {
                // renderArmWithItem: only the main hand's empty arm shows,
                // on the main arm (the left one with the main hand set to
                // left), and not while the player is invisible.
                if hand == Hand::Off || self.own_invisible() {
                    continue;
                }
                // renderPlayerArm
                let m = to_world
                    * horizon_client::first_person::player_arm_pose(
                        left,
                        inverse_height,
                        attack,
                        stab,
                    );
                runs.push((out.len() as u32, 0));
                self.mark_hand_material(out.len(), None);
                self.first_person_arm(left, m, packed, a, &mut out);
                continue;
            };
            let item_id = self.rendered_item_id(&stack.item);
            if let Some(id) = maps::map_id(&stack) {
                use horizon_client::first_person::{
                    MapHold, map_arm_poses, one_handed_map_pose, two_handed_map_base,
                };
                let hold = MapHold::of(hand, off_hand_empty);
                // renderOneHandedMap and renderTwoHandedMap: the arms under
                // the map, unless the player is invisible.
                if !self.own_invisible() {
                    runs.push((out.len() as u32, 0));
                    self.mark_hand_material(out.len(), None);
                    for (arm, pose) in
                        map_arm_poses(hold, left, self.pitch, inverse_height, attack, stab)
                    {
                        self.first_person_arm(arm, to_world * pose, packed, a, &mut out);
                    }
                }
                runs.push((out.len() as u32, item_id));
                self.mark_hand_material(out.len(), Some(&stack.item));
                match hold {
                    MapHold::TwoHanded => self.two_handed_map_geometry(
                        to_world * two_handed_map_base(self.pitch, inverse_height, attack, stab),
                        attack,
                        id,
                        packed,
                        &mut out,
                    ),
                    MapHold::OneHanded => self.held_map(
                        to_world * one_handed_map_pose(left, inverse_height, attack, stab),
                        id,
                        packed,
                        &mut out,
                    ),
                }
                continue;
            }
            let mut owner = self.player_owner(Some(&stack));
            // The other hand may hold an equal stack: only the used
            // hand's item is in use, only the main hand's selected.
            owner.using_this_item &= used_hand == Some(hand);
            if hand == Hand::Off {
                owner.is_selected = false;
                owner.is_carried = false;
            }
            owner.fishing_cast_with_this_item =
                fishing_cast_for_drawn_hand(hand, &stack, self.cast_rod(), self.main_hand_rod());
            let using = owner.using_this_item && owner.use_item_remaining_ticks > 0;
            let ticks_used =
                owner.use_duration as f32 - (owner.use_item_remaining_ticks as f32 - a + 1.0);
            use horizon_client::first_person::ItemPose;
            use item_use::ItemUseState;
            let state = using.then(|| self.item_use_state(&stack));
            use horizon_core::use_animation::UseAnimation;
            let pose = match state {
                Some(ItemUseState::Spear(timing)) => ItemPose::Spear {
                    timing,
                    time_held: ticks_used,
                    ticks_since_hit: self.kinetic_hit_ticks(a),
                },
                Some(ItemUseState::Other(UseAnimation::Bow)) => ItemPose::Bow { ticks_used },
                Some(ItemUseState::Other(UseAnimation::Crossbow)) | None
                    if &*stack.item == "minecraft:crossbow"
                        || state.map(ItemUseState::animation) == Some(UseAnimation::Crossbow) =>
                {
                    let charged = stack.data().is_some_and(|d| !d.charged.is_empty());
                    ItemPose::Crossbow {
                        ticks_used: (using && !charged).then_some(ticks_used),
                        charge_duration: owner.crossbow_charge_duration as f32,
                        // Only the main hand turns a charged crossbow aside, and only while
                        // nothing swings, whatever the swing's type.
                        charged: charged && hand == Hand::Main && progress < 0.001,
                    }
                }
                Some(ItemUseState::Other(UseAnimation::Trident)) => {
                    ItemPose::Trident { ticks_used }
                }
                // ItemUseAnimation.BRUSH: applyBrushTransform.
                Some(ItemUseState::Other(UseAnimation::Brush)) => ItemPose::Brush {
                    remaining: owner.use_item_remaining_ticks as f32,
                    partial: a,
                },
                Some(ItemUseState::Other(animation)) => item_use::held_use_pose(
                    animation,
                    &*stack.item == "minecraft:shield",
                    owner.use_item_remaining_ticks as f32,
                    owner.use_duration as f32,
                    a,
                ),
                _ if spinning => ItemPose::SpinAttack,
                _ if stab => ItemPose::Stab,
                _ => ItemPose::Swing,
            };
            let mut m = to_world
                * horizon_client::first_person::item_pose(left, inverse_height, attack, pose);
            // PvP & HUD's shield size (100% is vanilla's), toward the hand holding it.
            let shield_size = self.pvp_shield_size();
            if shield_size != 100 && &*stack.item == "minecraft:shield" {
                m *= glam::Mat4::from_scale(glam::Vec3::splat(f32::from(shield_size) / 100.0));
            }
            // Seeded by the player id plus the context ordinal.
            let (context, seed) = if left {
                (
                    horizon_assets::item_model::DisplayContext::FirstPersonLeftHand,
                    3,
                )
            } else {
                (
                    horizon_assets::item_model::DisplayContext::FirstPersonRightHand,
                    4,
                )
            };
            let cit_hand = if hand == Hand::Off {
                horizon_client::cit::Hand::Off
            } else {
                horizon_client::cit::Hand::Main
            };
            let drawn = self.drawn_stack(&stack);
            let cached = self.static_item_for_draw(&drawn, context);
            let resolved;
            let (state, hdr) = if let Some((model, hdr)) = &cached {
                (&model.state, *hdr)
            } else {
                resolved = self.resolve_drawn_into(
                    &drawn,
                    context,
                    Some(&owner),
                    seed,
                    cit_hand,
                    Vec::new(),
                );
                (&resolved, (resolved.hdr_tier, resolved.hdr_light))
            };
            // Combat feel Legacy: 1.8.9's pose for a flat item drawn with vanilla's display.
            if self.pvp_legacy_look()
                && !state.layers.is_empty()
                && state
                    .layers
                    .iter()
                    .all(|l| horizon_client::first_person::is_modern_flat_display(&l.matrix, left))
                && let Some(legacy) = horizon_client::first_person::legacy_item_pose(
                    left,
                    inverse_height,
                    attack,
                    pose,
                    hand == Hand::Main && legacy_block,
                )
            {
                m = to_world * legacy;
            }
            runs.push((out.len() as u32, item_id));
            self.mark_hand_material(out.len(), Some(&stack.item));
            let light = self.world.light(
                eye[0].floor() as i32,
                eye[1].floor() as i32,
                eye[2].floor() as i32,
            );
            self.submit_item_world_hdr(
                state,
                hdr,
                m,
                block_entity_render::vertex_light(light),
                &mut out,
            );
        }
        self.hand_shading.extend(shaded(&mut shading, &out));
        // The hand has its own submit storage, which never uses improved
        // transparency (`LevelRenderer` alone calls `setUseImprovedTransparency`):
        // a held player head stays classic.
        for vertex in &mut out {
            vertex.layer &= !horizon_client::gfx::OIT_ENTITY;
        }
        (out, runs)
    }
    /// Whether a held sword is shown in the Legacy 1.8.9 blocking pose for this frame/tick.
    /// Only changes the visual pose (first-person and third-person); gameplay and packets stay
    /// 26.3's.
    pub(in crate::game) fn legacy_sword_blocking(
        &self,
        main: Option<&ItemStack>,
        off: Option<&ItemStack>,
    ) -> bool {
        let pending_use = self.hand_input.use_item.count() > 0
            || self
                .remote
                .as_ref()
                .is_some_and(|r| r.input.queued()[1] > 0);
        self.pvp_legacy_look()
            && self.right
            && !pending_use
            && (self.legacy_block_suppressed != Some(self.selected)
                || self.is_using_offhand_shield())
            && self.screen == Screen::Playing
            && self.sleeping.is_none()
            && !self.spectator()
            && self
                .player
                .as_ref()
                .is_some_and(|p| !p.health.dead_or_dying())
            && main.is_some_and(|s| s.item.ends_with("_sword"))
            && match self.used_hand() {
                None => true,
                Some(Hand::Off) => off.is_some_and(|s| &*s.item == "minecraft:shield"),
                Some(Hand::Main) => false,
            }
    }

    /// Whether the player is actively raising an off-hand shield (which Legacy sword blocking
    /// visually replaces with the main-hand sword block pose).
    pub(in crate::game) fn is_using_offhand_shield(&self) -> bool {
        self.used_hand() == Some(Hand::Off)
            && self
                .offhand
                .as_ref()
                .is_some_and(|s| &*s.item == "minecraft:shield")
    }

    /// Suppress the Legacy 1.8.9 sword-blocking pose for the rest of the current `key.use` hold
    /// on the selected hotbar slot (e.g. after a block, entity, or non-shield item interaction
    /// consumed the click).
    pub(in crate::game) fn suppress_legacy_block(&mut self) {
        self.legacy_block_suppressed = Some(self.selected);
    }

    /// The frame's rain and snow columns: none where the level can't have weather; otherwise
    /// `render_weather` is asked first (even with Horizon's Weather option off), and a cancel or the
    /// option skips them.
    pub(in crate::game) fn frame_weather(
        &mut self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> Vec<horizon_client::weather::Vertex> {
        if !self.can_have_weather() {
            return Vec::new();
        }
        let mut canceled = false;
        if mod_api::__private::listened(mod_api::HookId::RenderWeather) {
            let (rain, _) = self.view_weather(alpha as f32);
            let dimension = self.remote.as_ref().and_then(|r| r.heard_level.clone());
            let dimension = dimension.as_deref().unwrap_or_else(|| self.dim.id());
            let dimension = dimension.to_owned();
            self.native_render_weather(
                &dimension,
                camera.to_array(),
                alpha as f32,
                rain,
                &mut canceled,
            );
        }
        if canceled || !self.settings.horizon.weather {
            return Vec::new();
        }
        horizon_client::spans::time("weather", || self.weather_geometry(camera, alpha))
    }
    /// WeatherEffectRenderer: rain and snow columns within the weather radius.
    pub(super) fn weather_geometry(
        &mut self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> Vec<horizon_client::weather::Vertex> {
        use horizon_client::weather;
        let (intensity, _) = self.view_weather(alpha as f32);
        if intensity <= 0.0 {
            return Vec::new();
        }
        let atlas = &self.gui.atlas;
        let (Some(rain_tex), Some(snow_tex)) = (
            atlas.sprites.get("environment/rain").copied(),
            atlas.sprites.get("environment/snow").copied(),
        ) else {
            return Vec::new();
        };
        let (cx, cy, cz) = (
            camera.x.floor() as i32,
            camera.y.floor() as i32,
            camera.z.floor() as i32,
        );
        // The 32x32 direction table supports at most a 15-block radius.
        let radius = self.settings.weather_radius.clamp(0, 15);
        let eye = camera.to_array();
        let view = self
            .view_frustum
            .as_ref()
            .filter(|_| self.pack_ids.is_none() && self.native_shaders.picked.is_empty());
        let mut rain = Vec::new();
        let mut snow_vertices = Vec::new();
        // Saturation keeps extreme camera coordinates from overflowing the loop.
        for z in cz.saturating_sub(radius)..=cz.saturating_add(radius) {
            for x in cx.saturating_sub(radius)..=cx.saturating_add(radius) {
                let top = self.rain_height(x, z);
                let y0 = cy.saturating_sub(radius).max(top);
                let y1 = cy.saturating_add(radius).max(top);
                if y1 == y0 {
                    continue;
                }
                if let Some(view) = view {
                    let (lo, hi) = weather::column_bounds(x, y0, y1, z, eye);
                    if !view.intersects(glam::Vec3::from_array(lo), glam::Vec3::from_array(hi)) {
                        continue;
                    }
                }
                let Some(snow) = self.precipitation(x, cy, z) else {
                    continue;
                };
                let parameters = self.weather_parameters.get(x, z);
                let light = self.world.light(x, top.max(cy), z);
                let coords = i32::from(light & 15) << 4 | i32::from(light >> 4) << 20;
                // Only light brightening is needed here; UV phases stay zero.
                let lc = if snow {
                    let (block, sky) = (coords >> 4 & 15, coords >> 20 & 15);
                    ((block * 3 + 15) / 4) << 4 | ((sky * 3 + 15) / 4) << 20
                } else {
                    coords
                };
                let column = weather::Column {
                    x,
                    z,
                    bottom_y: y0,
                    top_y: y1,
                    u_offset: 0.0,
                    v_offset: 0.0,
                    light_coords: lc,
                };
                let r = if snow { snow_tex } else { rain_tex };
                let vertices = weather::vertices(
                    &column,
                    parameters,
                    snow,
                    eye,
                    radius,
                    intensity,
                    [r.u0, r.v0, r.u1 - r.u0, r.v1 - r.v0],
                );
                if snow {
                    snow_vertices.extend(vertices);
                } else {
                    rain.extend(vertices);
                }
            }
        }
        // Vanilla draws every rain column before the snow ones.
        rain.extend(snow_vertices);
        rain
    }

    /// Burning/blazing mob flame overlays: submitted regardless of render pre-hook cancellation
    /// (`EntityRenderDispatcher` submits flames outside `RenderLivingEvent.Pre`).
    pub(in crate::game) fn mob_flame_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
        fire_yaw: f32,
        fire_view: Option<&horizon_client::gfx::JoinedFrusta>,
        out: &mut Vec<Vertex>,
    ) {
        for m in &self.mobs {
            if m.is_on_fire_by_type() && !m.removed {
                let frame = m.render_pose(alpha as f32);
                let at = frame.feet;
                let origin = frame.origin(camera).to_array();
                let (width, height, _) = m.dims();
                let (width, height) = (width as f32, height as f32);
                if !fire_view.is_none_or(|view| {
                    horizon_client::fire_render::in_view(
                        view,
                        glam::DVec3::ZERO,
                        origin,
                        width,
                        height,
                    )
                }) {
                    continue;
                }
                if self.entity_flames_hidden(m.id, &m.kind.id) {
                    continue;
                }
                self.mark_entity(out.len(), &m.kind.id);
                horizon_client::fire_render::flames(
                    origin,
                    width,
                    height,
                    glam::DVec3::ZERO,
                    fire_yaw,
                    &self.gui.atlas.sprites,
                    self.world.light(
                        at.x.floor() as i32,
                        at.y.floor() as i32,
                        at.z.floor() as i32,
                    ),
                    out,
                );
            }
        }
    }

    /// Local player's third-person flame overlay: submitted regardless of render pre-hook
    /// cancellation, while still excluding spectators.
    pub(in crate::game) fn own_player_flame_geometry(
        &self,
        camera: glam::DVec3,
        fire_yaw: f32,
        fire_view: Option<&horizon_client::gfx::JoinedFrusta>,
        out: &mut Vec<Vertex>,
    ) {
        if self.own_body_in_view()
            && let Some(p) = &self.player
            && p.fire_ticks > 0
            && !p.spectator
        {
            let feet = self
                .previous_position
                .lerp(p.position, self.clock.camera_fraction());
            if fire_view.is_none_or(|view| {
                horizon_client::fire_render::in_view(
                    view,
                    camera,
                    [feet.x, feet.y, feet.z],
                    p.dimensions.width,
                    p.dimensions.height,
                )
            }) && !self.own_flames_hidden()
            {
                horizon_client::fire_render::flames(
                    [feet.x, feet.y, feet.z],
                    p.dimensions.width,
                    p.dimensions.height,
                    camera,
                    fire_yaw,
                    &self.gui.atlas.sprites,
                    self.world.light(
                        feet.x.floor() as i32,
                        feet.y.floor() as i32,
                        feet.z.floor() as i32,
                    ),
                    out,
                );
            }
        }
    }
}

// `destroy_stage_0` .. `destroy_stage_9`: the sprite name by stage, so the
// lookup does not format a string per crack.
const DESTROY_STAGES: [&str; 10] = [
    "block/destroy_stage_0",
    "block/destroy_stage_1",
    "block/destroy_stage_2",
    "block/destroy_stage_3",
    "block/destroy_stage_4",
    "block/destroy_stage_5",
    "block/destroy_stage_6",
    "block/destroy_stage_7",
    "block/destroy_stage_8",
    "block/destroy_stage_9",
];
// `ModelBakery.DESTROY_STAGES_OIT`: with improved transparency a translucent block's crack is an
// ordinary translucent quad (`OIT_CRUMBLING`) and uses its own sprites.
const DESTROY_STAGES_OIT: [&str; 10] = [
    "block/destroy_oit_stage_0",
    "block/destroy_oit_stage_1",
    "block/destroy_oit_stage_2",
    "block/destroy_oit_stage_3",
    "block/destroy_oit_stage_4",
    "block/destroy_oit_stage_5",
    "block/destroy_oit_stage_6",
    "block/destroy_oit_stage_7",
    "block/destroy_oit_stage_8",
    "block/destroy_oit_stage_9",
];

type Sprites = std::collections::HashMap<String, horizon_client::hud::Rect>;

/// A stage sprite as `[u0, v0, width, height]`: each crack carries its own size, as a resource
/// pack may replace one set and not the other (a 32x pack's `destroy_stage_*` beside vanilla's 16x
/// `destroy_oit_stage_*`, #11164).
fn stage_sprite(sprites: &Sprites, name: &str) -> Option<[f32; 4]> {
    let r = sprites.get(name)?;
    Some([r.u0, r.v0, r.u1 - r.u0, r.v1 - r.v0])
}

/// Stage `stage`'s sprites. A solid block's crack is always classic; a translucent block's takes
/// the transparency set only when the renderer draws it `transparent` (`OIT_CRUMBLING`), as the
/// classic multiply would darken that set's black lines and double its white ones.
fn crack_sprite(sprites: &Sprites, stage: u32, transparent: bool) -> Option<CrackSprite> {
    let solid = stage_sprite(sprites, DESTROY_STAGES.get(stage as usize)?)?;
    let translucent = DESTROY_STAGES_OIT
        .get(stage as usize)
        .filter(|_| transparent)
        .and_then(|name| stage_sprite(sprites, name));
    Some(CrackSprite {
        solid,
        translucent: translucent.unwrap_or(solid),
    })
}

/// Stage 0's classic sprite, for a shader pack's cracks (`project_cracks`), which are all classic.
pub(super) fn crumbling_sprite(sprites: &Sprites) -> [f32; 4] {
    stage_sprite(sprites, DESTROY_STAGES[0]).unwrap_or([0.0; 4])
}

#[cfg(test)]
mod crack_sprite_tests {
    use super::*;

    #[test]
    fn only_a_translucent_crack_drawn_transparent_takes_the_transparency_set() {
        let rect = |u0: f32, size: f32| horizon_client::hud::Rect {
            u0,
            v0: 0.0,
            u1: u0 + size,
            v1: size,
            w: 16,
            h: 16,
        };
        // A pack's 32x destroy stages beside vanilla's 16x transparency stages, in a 1024-wide atlas.
        let mut sprites = Sprites::from([
            ("block/destroy_stage_3".to_owned(), rect(0.0, 32.0 / 1024.0)),
            (
                "block/destroy_oit_stage_3".to_owned(),
                rect(0.5, 16.0 / 1024.0),
            ),
        ]);
        let classic = [0.0, 0.0, 32.0 / 1024.0, 32.0 / 1024.0];
        let transparency = [0.5, 0.0, 16.0 / 1024.0, 16.0 / 1024.0];
        assert_eq!(
            crack_sprite(&sprites, 3, true),
            Some(CrackSprite {
                solid: classic,
                translucent: transparency
            })
        );
        assert_eq!(
            crack_sprite(&sprites, 3, false),
            Some(CrackSprite {
                solid: classic,
                translucent: classic
            })
        );
        // Without a transparency sprite the crack still draws, classic.
        let classic_only = Sprites::from([sprites.remove_entry("block/destroy_stage_3").unwrap()]);
        assert_eq!(
            crack_sprite(&classic_only, 3, true),
            Some(CrackSprite {
                solid: classic,
                translucent: classic
            })
        );
    }

    #[test]
    fn weather_column_bounds_strictly_enclose_column_quad() {
        let camera = [0.0, 70.0, 0.0];
        let (lo, hi) = horizon_client::weather::column_bounds(5, 60, 80, -10, camera);
        assert_eq!(lo, [4.5, -10.0, -10.5]);
        assert_eq!(hi, [6.5, 10.0, -8.5]);
    }
}

#[cfg(test)]
mod none_swing_tests {
    use super::*;
    use horizon_client::first_person::{SwingAnimation, SwingDescription, SwingState};

    /// `SwingAnimationType.NONE` moves neither the hand nor the item. A charged crossbow is turned
    /// aside only while nothing swings, and there this swing counts like any other.
    #[test]
    #[ignore = "daily"]
    fn a_none_swing_only_straightens_a_charged_crossbow() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            super::legacy_block_tests::setup_sword_player(game);
            let mut moves = |stack: ItemStack| {
                game.inventory[0] = Some(stack.clone());
                game.visible_hands[0] = (0, Some(stack));
                let none = SwingDescription {
                    hand: Hand::Main,
                    animation: SwingAnimation {
                        kind: 0,
                        duration: 6,
                    },
                    duration_ticks: 6,
                };
                let halfway = SwingState {
                    current: Some(none),
                    ticks: 4,
                    old_animation: 0.5,
                    animation: 0.5,
                };
                let [rest, swung] = [SwingState::default(), halfway].map(|swing| {
                    game.swing = swing;
                    let (vertices, _) = game.hand_geometry(0.0);
                    vertices.iter().map(|v| v.pos).collect::<Vec<_>>()
                });
                assert!(!rest.is_empty());
                rest != swung
            };
            assert!(!moves(ItemStack::new("minecraft:iron_sword", 1)));
            let mut crossbow = ItemStack::new("minecraft:crossbow", 1);
            let arrow = ItemStack::new("minecraft:arrow", 1);
            crossbow.data_mut().charged.push(arrow);
            assert!(moves(crossbow));
        });
    }
}

#[cfg(test)]
mod legacy_block_tests {
    use super::*;
    use horizon_client::mobs::anim;
    use horizon_core::arm_pose::ArmPose;

    struct LegacyLookGuard;
    impl LegacyLookGuard {
        fn set(on: bool) -> Self {
            horizon_hooks::look::update(|look| look.legacy_pose = on);
            Self
        }
    }
    impl Drop for LegacyLookGuard {
        fn drop(&mut self) {
            horizon_hooks::look::update(|look| look.legacy_pose = false);
        }
    }

    pub(super) fn setup_sword_player(game: &mut Game<'_>) {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(4.5, 64.0, 4.5),
            )
            .unwrap(),
        );
        game.yaw = 0.0;
        game.pitch = 0.0;
        game.screen = Screen::Playing;
        let sword = horizon_client::items::ItemStack::new("minecraft:iron_sword", 1);
        game.inventory[0] = Some(sword.clone());
        game.inventory[1] = Some(sword.clone());
        game.selected = 0;
        game.visible_hands[0] = (0, Some(sword));
    }

    fn own_main_arm_pose(game: &mut Game<'_>) -> ArmPose {
        game.tick_player_model();
        let m = game.player_model.as_ref().unwrap();
        anim::humanoid_arm_poses(m, m.extra.held_arm_pose, 0.0)[0]
    }

    #[test]
    #[ignore = "daily"]
    fn block_interaction_suppresses_legacy_sword_blocking_until_release() {
        let _look = LegacyLookGuard::set(true);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            setup_sword_player(game);
            let door = game
                .pack
                .assets
                .registry
                .default_state("minecraft:oak_door")
                .unwrap();
            // Player at (4.5, 64.0, 4.5), yaw 0 faces +Z; eye height is ~65.62.
            // Place a door at (4, 65, 6) so right-clicking ahead interacts with it.
            game.world.set(4, 65, 6, door).unwrap();

            // 1. Right-click while aiming at air (look up) -> legacy sword block activates in
            //    both first-person and third-person.
            game.pitch = -60.0;
            let (idle_geo, _) = game.hand_geometry(0.0);
            assert_eq!(own_main_arm_pose(game), ArmPose::Item);

            game.play_mouse(winit::event::MouseButton::Right, true)
                .unwrap();
            game.tick_local_hand().unwrap();
            assert!(
                game.legacy_sword_blocking(
                    game.inventory[game.selected].as_ref(),
                    game.offhand.as_ref(),
                ),
                "right-clicking air with a sword in Legacy mode must enable legacy_block"
            );
            let (blocking_geo, _) = game.hand_geometry(0.0);
            assert!(!blocking_geo.is_empty());
            assert!(
                blocking_geo
                    .iter()
                    .zip(&idle_geo)
                    .any(|(a, b)| a.pos != b.pos),
                "first-person sword geometry must change while legacy blocking"
            );
            assert_eq!(
                own_main_arm_pose(game),
                ArmPose::Block,
                "third-person local player arm must enter ArmPose::Block while legacy blocking"
            );

            // Release right-click -> both first-person and third-person return to idle.
            game.play_mouse(winit::event::MouseButton::Right, false)
                .unwrap();
            assert!(!game.legacy_sword_blocking(
                game.inventory[game.selected].as_ref(),
                game.offhand.as_ref(),
            ));
            assert_eq!(own_main_arm_pose(game), ArmPose::Item);

            // 2. Aim at the oak door and right-click (and hold) -> click is consumed by the door,
            //    so legacy_block stays suppressed while right-click is held.
            game.pitch = 0.0;
            let before_door = game.world.block(4, 65, 6);
            game.play_mouse(winit::event::MouseButton::Right, true)
                .unwrap();
            game.tick_local_hand().unwrap();
            assert_ne!(
                game.world.block(4, 65, 6),
                before_door,
                "right-clicking the oak door should toggle it"
            );
            assert!(game.right, "right-click is still held after interacting");
            assert!(
                !game.legacy_sword_blocking(
                    game.inventory[game.selected].as_ref(),
                    game.offhand.as_ref(),
                ),
                "holding right-click from a door interaction must not trigger legacy_block"
            );
            assert_eq!(
                own_main_arm_pose(game),
                ArmPose::Item,
                "third-person local player arm must not block when suppressed by door interaction"
            );

            // Looking away into air while still holding the same press keeps it suppressed.
            game.pitch = -60.0;
            assert!(!game.legacy_sword_blocking(
                game.inventory[game.selected].as_ref(),
                game.offhand.as_ref(),
            ));

            // A raised off-hand shield still transitions into Legacy sword blocking even if an
            // earlier interaction in the same hold set suppression.
            game.offhand = Some(ItemStack::new("minecraft:shield", 1));
            game.using = Some((crate::game::shield::OFFHAND_SLOT, 1));
            assert!(
                game.legacy_sword_blocking(
                    game.inventory[game.selected].as_ref(),
                    game.offhand.as_ref(),
                ),
                "an active off-hand shield must override earlier hold suppression"
            );
            game.using = None;
            game.offhand = None;

            // Scrolling to slot 1 and back to slot 0 before the next hand tick clears suppression.
            game.hotbar_step(true);
            assert_eq!(game.selected, 1);
            game.hotbar_step(false);
            assert_eq!(game.selected, 0);
            assert!(
                game.legacy_sword_blocking(
                    game.inventory[game.selected].as_ref(),
                    game.offhand.as_ref(),
                ),
                "changing hotbar slots and returning before the next hand tick must clear suppression"
            );
            assert_eq!(own_main_arm_pose(game), ArmPose::Block);

            // Disabling Legacy mode disables legacy blocking in third-person too.
            horizon_hooks::look::update(|look| look.legacy_pose = false);
            assert!(!game.legacy_sword_blocking(
                game.inventory[game.selected].as_ref(),
                game.offhand.as_ref(),
            ));
            assert_eq!(own_main_arm_pose(game), ArmPose::Item);

            // Re-enable Legacy mode, release, and press on air -> works cleanly again.
            horizon_hooks::look::update(|look| look.legacy_pose = true);
            game.play_mouse(winit::event::MouseButton::Right, false)
                .unwrap();
            game.play_mouse(winit::event::MouseButton::Right, true)
                .unwrap();
            game.tick_local_hand().unwrap();
            assert!(game.legacy_sword_blocking(
                game.inventory[game.selected].as_ref(),
                game.offhand.as_ref(),
            ));
            assert_eq!(own_main_arm_pose(game), ArmPose::Block);
        });
    }
}

#[cfg(test)]
mod fishing_cast_tests {
    use super::*;

    #[test]
    fn only_the_cast_rods_matching_drawn_hand_uses_the_cast_model() {
        let rod = ItemStack::new("minecraft:fishing_rod", 1);
        let old_stack = ItemStack::new("minecraft:stick", 1);
        // An equal rod in the other hand is never the one that cast.
        for main in [false, true] {
            for hand in Hand::BOTH {
                assert_eq!(
                    fishing_cast_for_drawn_hand(hand, &rod, Some(&rod), main),
                    main == (hand == Hand::Main)
                );
                assert!(!fishing_cast_for_drawn_hand(hand, &rod, None, main));
                assert!(!fishing_cast_for_drawn_hand(
                    hand,
                    &old_stack,
                    Some(&rod),
                    main
                ));
            }
        }
    }
}
