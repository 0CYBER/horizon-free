// Included in creatures/mod.rs to preserve its existing module scope.
// Mob and projectile rendering geometry, skinning, culling, and flame/item billboards.

impl Game<'_> {
    /// A beam target's centre (half its height), interpolated.
    pub(super) fn beam_target(&self, who: Option<Who>, alpha: f64) -> Option<glam::DVec3> {
        match who? {
            Who::Player => {
                let p = self.player.as_ref()?;
                let (a, b) = (self.previous_position, p.position);
                Some(glam::DVec3::new(
                    a.x + (b.x - a.x) * alpha,
                    a.y + (b.y - a.y) * alpha + f64::from(p.dimensions.height) * 0.5,
                    a.z + (b.z - a.z) * alpha,
                ))
            }
            Who::Mob(id) => {
                let m = self.mobs.iter().find(|m| m.id == id)?;
                let mut target = m.presentation_pose().feet(alpha as f32);
                target.y += f64::from(m.height()) * 0.5;
                Some(target)
            }
        }
    }
    /// `Guardian.aiStep` on a client: two bubbles a tick trailing a guardian
    /// that swims along, and bubbles up the beam to its target. The server
    /// never draws them, so the mob's own random stays untouched.
    pub(in crate::game) fn guardian_bubbles(&mut self) {
        use horizon_client::mobs::guardian;
        let mut swimming = Vec::new();
        let mut beams = Vec::new();
        for m in &self.mobs {
            if !m.alive() || !matches!(m.species(), Species::Guardian | Species::ElderGuardian) {
                continue;
            }
            let at = [m.position.x, m.position.y, m.position.z];
            if m.extra.flag2 && m.fluids.in_water {
                let (width, height, _) = m.dims();
                swimming.push((at, width, height, m.view_vector()));
            }
            if let Some((_, scale)) = guardian::beam(m, 0.0)
                && let Some(t) = self.beam_target(m.ai.target, 1.0)
            {
                beams.push(([at[0], m.eye_y(), at[2]], [t.x, t.y, t.z], f64::from(scale)));
            }
        }
        let bubble = ParticleOptions::simple(ParticleType::Bubble);
        for (at, width, height, view) in swimming {
            for _ in 0..2 {
                let (x, y, z) = {
                    let r = self.particles.random();
                    (r.next_double(), r.next_double(), r.next_double())
                };
                let p = [
                    at[0] + width * (2.0 * x - 1.0) * 0.5 - view[0] * 1.5,
                    at[1] + height * y - view[1] * 1.5,
                    at[2] + width * (2.0 * z - 1.0) * 0.5 - view[2] * 1.5,
                ];
                self.particles.add(&bubble, p, [0.0; 3]);
            }
        }
        for (eye, target, scale) in beams {
            let d = [target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]];
            let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if length <= 0.0 {
                continue;
            }
            let mut dist = self.particles.random().next_double();
            while dist < length {
                let r = self.particles.random();
                dist += 1.8 - scale + r.next_double() * (1.7 - scale);
                let f = dist / length;
                let p = [eye[0] + d[0] * f, eye[1] + d[1] * f, eye[2] + d[2] * f];
                self.particles.add(&bubble, p, [0.0; 3]);
            }
        }
    }
    /// Mob models and projectiles for the entity pass.
    /// The renderer's models for the GPU path (`mobs::skin`) this frame, if it
    /// poses entities: a new frame of draws, the store restarted when the
    /// renderer's no longer matches. Once per frame, before any entity draws.
    pub(in crate::game) fn begin_skinning(&self) {
        self.prune_stand_draws();
        let renderer = self.renderer.as_ref().filter(|r| r.skins_entities());
        match renderer.and_then(|r| r.skinned_models()) {
            Some(stored) => {
                let mut models = self.skin_models.borrow_mut();
                // Reuse helps CPU-bound crowds, but regressed TAA frame tails in
                // windowed measurements. Keep the original arithmetic with TAA on.
                models.set_rotation_cache_enabled(!self.settings.horizon.taa);
                models.begin(&mut self.skin_frame.borrow_mut(), stored);
                models.tagged = renderer.is_some_and(|r| r.skins_tagged());
                models.creeper_poses = false;
            }
            None => self.skin_frame.borrow_mut().clear_draws(),
        }
    }
    /// Whether this frame's models can be posed on the GPU (`begin_skinning`).
    pub(in crate::game) fn skinning(&self) -> bool {
        self.renderer
            .as_ref()
            .is_some_and(|r| r.skins_entities() && r.skinned_models().is_some())
    }
    /// Culls one entity's vertices from `entity_start`, counting what it drew
    /// on the GPU path by the corners of `skinned`'s bounds; a culled entity's
    /// posed draws since `skinned`'s mark are taken back.
    pub(in crate::game) fn cull_skinned(
        &self,
        out: &mut Vec<Vertex>,
        entity_start: usize,
        skinned: Skinned,
    ) {
        if !self.needs_skinned_bounds() {
            if skinned.is_some() && out.len() > entity_start {
                self.clamp_entity_spans(out.len());
            }
            return;
        }
        let corners = skinned.and_then(|(_, bounds)| bounds);
        if out.len() == entity_start {
            if let Some((lo, hi)) = corners
                && self.cull_entity_camera_bounds(lo, hi)
                && let Some((mark, _)) = skinned
            {
                if self.occlusion.shadow_casters.0 {
                    let mut frame = self.skin_frame.borrow_mut();
                    let end = frame.vertices as usize;
                    horizon_client::gfx::pack_draw::EntitySpan::hide(
                        &mut frame.spans,
                        mark.2 as usize,
                        end,
                    );
                } else {
                    self.skin_frame.borrow_mut().truncate(mark);
                }
            }
            return;
        }
        if let Some((lo, hi)) = corners {
            out.extend([lo, hi].map(|pos| Vertex {
                pos: pos.to_array(),
                ..bytemuck::Zeroable::zeroed()
            }));
        }
        let len = out.len();
        let hidden = self.cull_entity_vertices(out, entity_start);
        if out.len() < len {
            if let Some((mark, _)) = skinned {
                self.skin_frame.borrow_mut().truncate(mark);
            }
        } else if corners.is_some() {
            if let Some((mark, _)) = skinned {
                // Previous GPU-only entities can leave zero-length CPU spans at
                // this same offset. Use this query's result, not their metadata.
                if hidden {
                    let mut skin = self.skin_frame.borrow_mut();
                    let end = skin.vertices as usize;
                    EntitySpan::hide(&mut skin.spans, mark.2 as usize, end);
                }
            }
            out.truncate(len - 2);
            // The temporary bounds are not real geometry. Keep the culling end marker
            // at the true CPU end before the next entity appends a span there.
            self.clamp_entity_spans(out.len());
        }
    }
    pub(super) fn clamp_entity_spans(&self, end: usize) {
        for span in self.entity_spans.borrow_mut().iter_mut().rev() {
            if span.start as usize <= end {
                break;
            }
            span.start = end as u32;
        }
    }
    pub(in crate::game) fn mob_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&Mob, &mut Vec<Vertex>) + '_ {
        // The coarse mob bounds pay off only in dense async scenes; otherwise,
        // keep the existing exact mesh-culling path.
        let precheck = self.entity_culling_mode() == EntityCullingMode::Asynchronous
            && self
                .occlusion
                .asynchronous()
                .is_some_and(|culler| culler.camera_is_stationary())
            && self.settings.horizon.entity_culling_precheck != 0
            && self.mobs.len() >= self.settings.horizon.entity_culling_precheck as usize
            && !self.occlusion.shadow_casters.0
            && mod_api::__private::mods().is_empty();
        self.mob_geometry_inner(camera, alpha, precheck)
    }
    pub(super) fn mob_geometry_inner(
        &self,
        camera: glam::DVec3,
        alpha: f64,
        precheck: bool,
    ) -> impl FnMut(&Mob, &mut Vec<Vertex>) + '_ {
        let atlas = &self.gui.atlas;
        let lookup = move |name: &str| atlas.sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        let scale = self.view_scale();
        // Who watches (`Entity.isInvisibleTo`): the local player's team.
        let viewer = self.player_team();
        self.rendered_mobs.set(0);
        self.distant_mobs
            .borrow_mut()
            .begin(self.skin_models.borrow().generation());
        let (skinning, hooks) = (self.skinning(), self.mob_render_listened());
        let needs_bounds = self.needs_skinned_bounds();
        let separate_skins = skinning
            && self.pack_ids.is_none()
            && self.native_shaders.picked.is_empty()
            && self.renderer.as_ref().is_some_and(|r| r.skins_cutouts());
        let mob_data = self.res.mob_data();
        // Mobs the cave-culling graph proves out of sight are left out before their model is
        // built, as those out of the view frustum are: they get no render hooks either.
        let section_precheck = !self.occlusion.shadow_casters.0
            && self.entity_culling_mode() != EntityCullingMode::Off;
        let mob_packs = horizon_client::mobs::render::packs(mob_data);
        // Retained poses translate each part independently. Leave them,
        // mod hooks and packs on the ordinary matrix walk.
        self.skin_models.borrow_mut().creeper_poses = skinning
            && self.settings.horizon.simple_distant_mobs == 0
            && self.pack_ids.is_none()
            && self.native_shaders.picked.is_empty()
            && !atlas.core_models().entity
            && !mob_packs.has_cem()
            && mod_api::__private::mods().is_empty();
        // What custom entity model animations read of the frame (only when CEM packs are loaded).
        if mob_packs.has_cem() {
            horizon_client::mobs::cem_anim::set_frame(horizon_client::mobs::cem_anim::Frame {
                time: self.world.game_time as f64 + alpha,
                day_time: self.world.day_time as f64 + alpha,
                dimension: match self.dim {
                    Dim::Overworld | Dim::Extra(_) => 0.0,
                    Dim::Nether => -1.0,
                    Dim::End => 1.0,
                },
                player: self.player.as_ref().map_or(camera.to_array(), |p| {
                    [p.position.x, p.position.y, p.position.z]
                }),
                player_rot: [self.pitch, self.yaw],
                paused: self.pause,
                first_person: self.camera_type.is_first_person(),
                third_person_reversed: self.camera_type
                    == horizon_client::camera::CameraType::ThirdPersonFront,
                ..Default::default()
            });
        }
        let view = mob_bodies::View {
            camera,
            alpha,
            scale,
            viewer,
            precheck,
            section_precheck,
        };
        // An ordinary scene's bodies are posed ahead on the frame pool.
        let mut ahead = (skinning && !mob_packs.has_cem() && mod_api::__private::mods().is_empty())
            .then(|| {
                horizon_client::spans::time("eg_mob_pose", || {
                    self.pose_mob_bodies(&view, &mob_packs, needs_bounds)
                })
            })
            .flatten();
        move |mob, out| {
            let (visit, posed) = match ahead.as_mut().and_then(|ahead| ahead.take(mob.id)) {
                Some(taken) => taken,
                None => (self.mob_visit(mob, &view), None),
            };
            let Some(visit) = visit else {
                return;
            };
            let mob_bodies::Visit {
                is_player,
                beam,
                outline,
                invisible,
                seen_invisible,
                pass,
                culling,
                distant,
            } = visit;
            let layers_only = pass.layers_only;
            let illusioner_mirrors = pass.illusioner_mirrors;
            let (entity_start, posed_start) = (out.len(), self.posed_vertices());
            self.mark_motion(entity_start, (1 << 32) | u64::from(mob.id));
            self.mark_entity(entity_start, &mob.kind.id);
            if !culling.rays_only() {
                self.rendered_mobs.set(self.rendered_mobs.get() + 1);
            }
            let packed =
                posed.map_or_else(|| self.mob_packed_light(mob, alpha), |(_, light)| light);
            // The mods' pre hooks (a player's `render_player_pre`, then `render_living_pre`),
            // before any of the vanilla model's parts (a sulfur cube's swallowed block) are
            // drawn. A cancel skips the rest of the entity's drawing and its post hooks; the
            // frame's later passes (flames, name tag, shadow, leash) leave it out too.
            let who = is_player
                .then(|| self.remote_player_name(mob.id))
                .flatten()
                .map(|name| PlayerRender { name, local: false });
            let pre = self.mod_render_pre(
                mob,
                who,
                hooks,
                alpha as f32,
                camera,
                packed,
                Default::default(),
                out,
            );
            let Some(hidden) = pre else {
                // What the mods drew in its place is culled as the entity's own would be.
                if culling.rays_only() {
                    self.ray_only(out, entity_start);
                } else {
                    self.culled_for_rays(|| self.cull_entity_vertices(out, entity_start));
                }
                self.lit_posed_entity(entity_start..out.len(), posed_start);
                return;
            };
            // What it wears and holds as a mod's `render_worn_equipment` lets it be drawn, until
            // the next entity: its armour and body layers, wings, held and head items read it.
            let _equipment = self.mod_render_equipment(mob, false, alpha as f32);
            let _appearance = self.mod_render_appearance(mob, false, alpha as f32);
            // The colour of its own model as a mod's `render_living_tint` gave it.
            let _tint = self.mod_render_tint(mob, false, alpha as f32);
            let _model_posed = self.mod_model_posed_scope(false);
            let layer_plan = self.entity_layer_plan(mob);
            let _stock_layers = (!layer_plan.hidden.is_empty()).then(|| {
                horizon_client::mobs::stock_layer_mask::StockLayerScope::enter(layer_plan.hidden)
            });
            // A mod's renderer for the type (`register_entity_renderers`) draws in place of its
            // model and vanilla layers; the mods' layers and post hooks still follow.
            let modded = self.mod_living_renderer_geometry(mob, alpha as f32, camera, packed, out);
            let drew_sulfur_block = mob.species() == Species::SulfurCube
                && !modded
                && self.sulfur_cube_body_geometry(
                    mob,
                    alpha as f32,
                    horizon_client::mobs::render::base_transform(mob, alpha as f32, camera),
                    packed,
                    out,
                );
            // The sulfur cube's CustomHeadLayer (the skull it swallowed, or a head item) sits
            // inside its translucent shell, which writes depth: drawn before the body, as the
            // opaque core is.
            let worn_first = mob.species() == Species::SulfurCube
                && !modded
                && horizon_client::mobs::render::layers_shown(mob);
            if worn_first {
                self.mob_block_geometry(mob, camera, alpha, packed, !distant, None, out);
            }
            // Other players and mannequins on a server: AvatarRenderer's HumanoidArmorLayer.
            let armor = if horizon_client::mobs::render::avatar(mob) && !distant {
                self.worn_armor_layers(mob)
            } else {
                Vec::new()
            };
            // `HumanoidArmorLayer` for the mob's own equipment: each worn
            // stack's `equippable` asset in the equipment table.
            let mut worn = self.mob_armor_layers(mob);
            if distant {
                worn.armor = Default::default();
            }
            let body = out.len();
            // The GPU path: an ordinary mob (or unarmored player when improved transparency is
            // off and `SkinModels::tagged` permits `OIT_ENTITY`), no layers the CPU path changes
            // after drawing them (the HDR tiers below, the sulfur cube's shell). A glowing mob's
            // silhouette is posed too (`SkinFrame::outline_since`), unless it is invisible:
            // then only the outline draws.
            let silhouette_on_gpu = outline.is_none() || !invisible;
            let posable = skinning
                && !modded
                && !layers_only
                && !seen_invisible
                && !illusioner_mirrors
                && silhouette_on_gpu
                && armor.is_empty()
                && !matches!(
                    mob.species(),
                    Species::Blaze | Species::MagmaCube | Species::GlowSquid | Species::SulfurCube
                );
            let (mut skinned, mut parts, added) = (None, None, layer_plan.layers);
            let want_parts = hooks.any_post_for(is_player) || added.is_some();
            let mut hands = horizon_client::mobs::render::HeldTransforms::default();
            // A far mob's hands are left empty.
            let mut held_drawn = distant && horizon_client::mobs::held::only_hands(mob);
            // Between the frames a far mob is posed in, its last pose again.
            let dynamic = mob
                .skin
                .as_deref()
                .and_then(|s| self.dynamic_textures.player_skin(s));
            let dynamic_skin = dynamic.map(|(handle, _)| handle);
            // Sort faces on the GPU only for a nearest-filtered cutout.
            let posable = posable
                && dynamic.is_none_or(|(_, cutout)| cutout && outline.is_none() && separate_skins);
            let mut reuses = distant && posable && !want_parts && !mob_packs.has_cem();
            if distant && horizon_client::mobs::render::avatar(mob) {
                use distant_mobs::{Avatar, Texture};
                let texture = dynamic_skin.map(Texture::Standalone).or_else(|| {
                    let name = mob.skin.as_deref().unwrap_or(&mob.kind.texture);
                    if mob_packs.has_sprite_variants(name) {
                        return None;
                    }
                    lookup(name).map(|uv| Texture::Atlas(uv.map(f32::to_bits)))
                });
                reuses &= mob.death_time == 0
                    && !horizon_client::mobs::render::red_overlay(mob)
                    && texture.is_some()
                    && self.skin_models.borrow().tagged
                    && mob.skin_3d.is_none()
                    && mob.emote.is_none()
                    && !mob.extra.spectator
                    && hidden.is_empty()
                    && !hooks.any_pre()
                    && _stock_layers.is_none()
                    && !mod_api::__private::listened(mod_api::HookId::RenderLivingTint)
                    && !mod_api::__private::listened(mod_api::HookId::LivingModelPosed);
                let mut far = self.distant_mobs.borrow_mut();
                far.appearance(
                    mob.id,
                    texture.map(|texture| Avatar {
                        texture,
                        slim: mob.slim,
                        hidden: mob.extra.hidden_model_parts,
                        light: packed,
                    }),
                );
                if !reuses {
                    far.forget(mob.id);
                }
            } else if distant {
                // The server may reuse a despawned player's entity id.
                self.distant_mobs.borrow_mut().appearance(mob.id, None);
                reuses = reuses && mob_bodies::reuses_pose(mob);
            }
            horizon_client::mobs::render::with_dynamic_skin(dynamic_skin, || {
                if posable {
                    let mut models = self.skin_models.borrow_mut();
                    let mut frame = self.skin_frame.borrow_mut();
                    let mark = frame.mark();
                    let mut distant_mobs = self.distant_mobs.borrow_mut();
                    let base = reuses.then(|| {
                        horizon_client::mobs::render::base_transform(mob, alpha as f32, camera)
                    });
                    if let Some((draws, base)) = distant_mobs.kept(mob.id).zip(base) {
                        frame.has_cutouts |= dynamic_skin.is_some();
                        skinned =
                            Some((mark, draws.push_with_bounds(&mut frame, base, needs_bounds)));
                        return;
                    }
                    let from = out.len();
                    // Keeps a far mob's pose, when the GPU draws all of it.
                    let mut keep = |frame: &horizon_client::gfx::entity_skin::SkinFrame,
                                    out: &Vec<Vertex>,
                                    bounds| match base {
                        Some(base) if out.len() == from => {
                            distant_mobs.keep(mob.id, frame, mark, bounds, base);
                        }
                        _ => distant_mobs.forget(mob.id),
                    };
                    if let Some(body) = ahead
                        .as_mut()
                        .zip(posed)
                        .and_then(|(ahead, (i, _))| ahead.bodies.append(i, &mut frame, out))
                    {
                        hands = body.hands;
                        held_drawn |= body.held;
                        keep(&frame, out, body.bounds);
                        skinned = Some((mark, body.bounds));
                        return;
                    }
                    // A kept pose needs its bounds even if this frame does not.
                    let mut skin = horizon_client::mobs::skin::Skin::new(&mut models, &mut frame)
                        .with_bounds(needs_bounds || base.is_some());
                    horizon_client::mobs::render::render_skinned_with_packs(
                        mob,
                        alpha as f32,
                        camera,
                        &lookup,
                        packed,
                        mob_data,
                        &mob_packs,
                        &worn,
                        hidden,
                        want_parts.then_some(&mut parts),
                        out,
                        &mut skin,
                        Some(&mut hands),
                    );
                    let bounds = skin.bounds;
                    keep(&frame, out, bounds);
                    skinned = Some((mark, bounds));
                } else if !modded {
                    if seen_invisible {
                        horizon_client::mobs::render::render_seen_invisible(
                            mob,
                            alpha as f32,
                            camera,
                            &lookup,
                            packed,
                            self.res.mob_data(),
                            &worn,
                            &armor,
                            hidden,
                            want_parts.then_some(&mut parts),
                            out,
                        );
                    } else if layers_only {
                        // `RenderTypes.outline(texture)`: a glowing body's outline, never its picture.
                        if let Some(rgb) = outline {
                            let mut silhouette = Vec::new();
                            horizon_client::mobs::render::render_outline_body(
                                mob,
                                alpha as f32,
                                camera,
                                &lookup,
                                packed,
                                self.res.mob_data(),
                                &worn,
                                hidden,
                                &mut silhouette,
                            );
                            self.mark_outline(&silhouette, rgb);
                        }
                        horizon_client::mobs::render::render_layers_with_hidden(
                            mob,
                            alpha as f32,
                            camera,
                            &lookup,
                            packed,
                            self.res.mob_data(),
                            &worn,
                            &armor,
                            hidden,
                            want_parts.then_some(&mut parts),
                            out,
                        );
                    } else {
                        horizon_client::mobs::render::render_with_hidden(
                            mob,
                            alpha as f32,
                            camera,
                            &lookup,
                            packed,
                            self.res.mob_data(),
                            &worn,
                            &armor,
                            hidden,
                            want_parts.then_some(&mut parts),
                            out,
                        );
                    }
                }
            });
            horizon_client::mobs::render::mark_glow(mob, &mut out[body..]);
            // AvatarRenderer.shouldRenderLayers: a spectator draws no layers.
            let layers = horizon_client::mobs::render::layers_shown(mob);
            if is_player && layers {
                // PlayerRenderer's CapeLayer, WingsLayer, ParrotOnShoulderLayer
                // and SpinAttackEffectLayer. Only the cape hides with the body;
                // the others have no `isInvisible` check.
                let chest = mob.extra.slot_id(horizon_items::equipment::CHEST);
                // `CapeLayer` and `Deadmau5EarsLayer`: `!state.isInvisible`, whoever sees the body;
                // the cape also not when a mod's `render_player_pre` hid it.
                if !invisible && !horizon_client::mobs::render::hides_cape(mob, &hidden) {
                    self.player_cape_geometry(mob, chest, camera, alpha as f32, packed, out);
                }
                if !invisible
                    && !distant
                    && let Some(name) = self.remote_player_name(mob.id)
                {
                    self.player_ears_geometry(mob, name, camera, alpha as f32, packed, out);
                }
                self.player_elytra_geometry(mob, chest, camera, alpha as f32, packed, out);
                if !distant {
                    self.shoulder_parrots_geometry(mob, camera, alpha as f32, packed, out);
                }
                self.spin_attack_geometry(mob, camera, alpha as f32, packed, out);
                if !distant {
                    let seed = mob.id as i32;
                    self.stuck_in_body_geometry(mob, seed, camera, alpha as f32, packed, out);
                }
            } else if layers && !modded {
                // HumanoidMobRenderer's WingsLayer: no `isInvisible` check either. A mod's
                // renderer for the type replaces the vanilla layers, wings included.
                self.humanoid_mob_wings_geometry(mob, camera, alpha as f32, packed, out);
            }
            // Cosmetics (game/cosmetics.rs), posed on the GPU with the mob's own jobs: culled
            // with it.
            if !(layers_only || modded)
                && horizon_hooks::engine::any()
                && (is_player || &*mob.kind.id == "minecraft:mannequin")
            {
                let mark = self.skin_frame.borrow().mark();
                let base = horizon_client::mobs::render::base_transform(mob, alpha as f32, camera);
                let gpu = skinning;
                let bounds =
                    self.player_layers_geometry(mob, base, camera, alpha as f32, packed, gpu, out);
                // GPU cosmetics still need their draw mark for outlines without bounds.
                if bounds.is_some()
                    || (!needs_bounds && gpu && self.skin_frame.borrow().jobs.len() > mark.0)
                {
                    skinned = Some(match skinned {
                        Some((first, before)) => (
                            first,
                            match (before, bounds) {
                                (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
                                (one, other) => one.or(other),
                            },
                        ),
                        None => (mark, bounds),
                    });
                }
            }
            // CustomHeadLayer (a pumpkin, skull or head item) included.
            if layers {
                if !modded && !worn_first && !held_drawn {
                    // Held items join the GPU path's draws, their silhouette too.
                    let skin = (skinning && silhouette_on_gpu).then_some((&mut skinned, &hands));
                    self.mob_block_geometry(mob, camera, alpha, packed, !distant, skin, out);
                }
                let stock_context = crate::game::native_entity_layers::StockLayerContext {
                    hidden: layer_plan.hidden,
                    modded_renderer: modded,
                    in_world: true,
                    invisible,
                    hidden_parts: hidden,
                    first_person: None,
                    player_name: who.as_ref().map(|w| w.name),
                    local_player: false,
                    in_gui: false,
                };
                self.mod_layer_geometry(
                    mob,
                    who,
                    parts,
                    added,
                    stock_context,
                    alpha as f32,
                    camera,
                    packed,
                    out,
                );
            }
            self.mod_render_post(mob, who, parts, alpha as f32, camera, packed, out);
            if let Some(rgb) = outline {
                self.mark_outline(&out[entity_start..], rgb);
                if let Some(((first, _, _), _)) = skinned {
                    let color = horizon_client::mobs::render::abgr(rgb);
                    self.skin_frame.borrow_mut().outline_since(first, color);
                }
                // The outline of an invisible mob the loop draws whole (a mod's
                // renderer), without its picture.
                if pass.truncate_after_outline && !drew_sulfur_block {
                    out.truncate(entity_start);
                    return;
                }
            }
            // Glowing outlines and a guardian's beam remain visible independently
            // of whether the body is hidden behind terrain.
            if culling.rays_only() {
                self.ray_only(out, entity_start);
                return;
            }
            if outline.is_none() && culling.checks_vertices() && beam.is_none() {
                // What the GPU draws of the mob counts by its bounds' corners.
                self.culled_for_rays(|| self.cull_skinned(out, entity_start, skinned));
            }
            // The mob with what it holds and wears, once nothing more can drop it. Its beam,
            // next, is no surface of it: Horizon's to draw.
            self.lit_posed_entity(entity_start..out.len(), posed_start);
            // GuardianRenderer: the laser to the locked target.
            if let Some((time, scale)) = beam
                && !modded
                && let Some(target) = self.beam_target(mob.ai.target, alpha)
                && let Some(uv) = lookup("entity/guardian/guardian_beam")
            {
                let mut eye = mob.presentation_pose().feet(alpha as f32);
                eye.y += mob.eye_height();
                let eye = eye - camera;
                self.mark_motion(out.len(), 0);
                self.mark_entity(out.len(), "minecraft:guardian_beam");
                horizon_client::mobs::guardian::beam_geometry(
                    eye.as_vec3(),
                    (target - camera).as_vec3(),
                    time,
                    scale,
                    uv,
                    out,
                );
            }
        }
    }
    pub(in crate::game) fn projectile_drawer(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&Projectile, &mut Vec<Vertex>) + '_ {
        let draw = self.projectile_geometry(camera, alpha);
        move |a, out| {
            let at = [
                a.previous.x + (a.position.x - a.previous.x) * alpha,
                a.previous.y + (a.position.y - a.previous.y) * alpha,
                a.previous.z + (a.position.z - a.previous.z) * alpha,
            ];
            self.mark_object_motion(out.len(), a.id);
            if !self.mod_entity_pre(camera, out, || {
                super::native_thing_draw::Thing::new(
                    a.id,
                    a.entity_type(),
                    alpha as f32,
                    super::entity_culling::at(a.previous),
                    super::entity_culling::at(a.position),
                )
                .turned(Some([a.previous_yaw, a.previous_pitch]), [a.yaw, a.pitch])
                .aged(a.age as f32)
                .lit(self.projectile_light(a, at, alpha).1)
                .outlined(
                    (a.id != 0)
                        .then(|| self.thing_outline(a.id, a.entity_type()))
                        .flatten(),
                )
            }) {
                return;
            }
            self.mark_entity(out.len(), a.entity_type());
            draw(a, at, out);
        }
    }
    pub(in crate::game) fn pickup_arrow_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        // ItemPickupParticle: a picked-up arrow flying to its collector.
        let taken = self.pickups.live.iter().filter_map(|p| match &p.taken {
            super::pickups::Taken::Arrow(a) => Some((&**a, super::pickups::position(p, alpha))),
            _ => None,
        });
        let draw = self.projectile_geometry(camera, alpha);
        for (arrow, at) in taken {
            draw(arrow, at, out);
        }
    }
    /// The light a projectile is drawn in: the level's at its light probe, and that packed with
    /// its type's own block light.
    pub(super) fn projectile_light(&self, a: &Projectile, at: [f64; 3], alpha: f64) -> (u8, u32) {
        // EntityRenderer.getPackedLightCoords: the block its light probe
        // (the eye) is in, at the position this frame draws rather than
        // this tick's, and not the one under its feet.
        let light = self.world.light(
            at[0].floor() as i32,
            a.light_probe_y(alpha).floor() as i32,
            at[2].floor() as i32,
        );
        let mut packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
        // EntityRenderer.getBlockLightLevel: a shulker bullet and anything
        // on fire are drawn at 15 block light (the fireball renderers'
        // own override); the sky light stays the level's.
        if let Some(block) = a.block_light_override() {
            packed = (packed & 0xFF) | (u32::from(block) * 16) << 8;
        }
        (light, packed)
    }
    pub(super) fn projectile_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl Fn(&Projectile, [f64; 3], &mut Vec<Vertex>) + '_ {
        let atlas = &self.gui.atlas;
        let (right, up) = thrown_item_axes(self.camera_type, self.yaw, self.pitch);
        let fireball = self.dragon_fireball_geometry();
        let draw = move |a: &Projectile, at: [f64; 3], out: &mut Vec<Vertex>| {
            let p = glam::DVec3::from_array(at) - camera;
            let c = p.as_vec3();
            // A projectile with a model is the `[entity]` stage's (`lit_entity`); one drawn as
            // an item, and the fire on any, is Horizon's.
            let start = out.len();
            if a.kind == ProjectileKind::DragonFireball {
                fireball(p, out);
                self.lit_entity(start..out.len());
                return;
            }
            let (light, packed) = self.projectile_light(a, at, alpha);
            if a.is_arrow() {
                let Some(model) = self.arrow_model.as_ref() else {
                    return;
                };
                // SpectralArrowRenderer, and TippableArrowRenderer's `getColor() > 0`.
                let texture = if a.is_spectral_arrow() {
                    "entity/projectiles/arrow_spectral"
                } else if a.arrow.as_ref().is_some_and(|s| s.effect_color > 0) {
                    "entity/projectiles/arrow_tipped"
                } else {
                    "entity/projectiles/arrow"
                };
                let Some(r) = atlas.sprites.get(texture).copied() else {
                    return;
                };
                // ArrowRenderer: `Mth.lerp(partialTick, state.yRotO, state.yRot)`
                // and the same for the pitch, so a turning arrow is drawn
                // between the two ticks it turned over.
                let alpha32 = alpha as f32;
                let yaw = a.previous_yaw + alpha32 * (a.yaw - a.previous_yaw);
                let pitch = a.previous_pitch + alpha32 * (a.pitch - a.previous_pitch);
                let m = glam::Mat4::from_translation(c)
                    * glam::Mat4::from_rotation_y((yaw - 90.0).to_radians())
                    * glam::Mat4::from_rotation_z(pitch.to_radians());
                // ArrowRenderer: `state.shake = shakeTime - partialTicks`; ArrowModel.setupAnim
                // rolls the root while the shake timer runs.
                let shake = a
                    .arrow
                    .as_ref()
                    .map_or(0.0, |s| s.shake as f32 - alpha as f32);
                let roll = if shake > 0.0 {
                    -(shake * 3.0).msin() * shake * (std::f32::consts::PI / 180.0)
                } else {
                    0.0
                };
                let pose_for = |part: &horizon_client::mobs::Part| {
                    let mut pose = part.pose;
                    if std::ptr::eq(part, model) {
                        pose[5] += roll;
                    }
                    pose
                };
                horizon_client::mobs::render_model(
                    model,
                    m,
                    &pose_for,
                    [r.u0, r.v0, r.u1, r.v1],
                    packed,
                    0,
                    out,
                );
                self.lit_entity(start..out.len());
                if a.arrow.as_ref().is_some_and(|s| s.on_fire())
                    && !self.entity_flames_hidden(a.id, a.entity_type())
                {
                    flame_geometry(atlas, c, 0.5, 0.5, self.yaw, light, out);
                }
                return;
            }
            // ThrownTridentRenderer.
            if matches!(a.kind, ProjectileKind::Trident { .. }) {
                let Some(model) = self.trident_model.as_ref() else {
                    return;
                };
                let Some(r) = atlas.sprites.get("entity/trident/trident").copied() else {
                    return;
                };
                let m = glam::Mat4::from_translation(c)
                    * glam::Mat4::from_rotation_y((a.yaw - 90.0).to_radians())
                    * glam::Mat4::from_rotation_z((a.pitch + 90.0).to_radians());
                let mut poses = horizon_client::mobs::anim::Poses::pooled();
                poses.reset(model);
                horizon_client::mobs::render::draw(
                    model,
                    m,
                    &poses,
                    [r.u0, r.v0, r.u1, r.v1],
                    0xFFFF_FFFF,
                    packed,
                    0,
                    out,
                );
                self.lit_entity(start..out.len());
                return;
            }
            // WindChargeRenderer.
            if matches!(
                a.kind,
                ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
            ) {
                self.wind_charge_geometry(a, c, packed, alpha as f32, out);
                self.lit_entity(start..out.len());
                return;
            }
            // ShulkerBulletRenderer: the tumbling bullet model, then a larger
            // translucent copy of it (colour 0x26FFFFFF); always 15 block light.
            if matches!(a.kind, ProjectileKind::ShulkerBullet { .. }) {
                let model = &self.entity_models.shulker_bullet;
                if let (Some(model), Some(r)) =
                    (model, atlas.sprites.get("entity/shulker/spark").copied())
                {
                    use horizon_core::geometry::trig;
                    let tc = a.age as f32 + alpha as f32;
                    let mut poses = horizon_client::mobs::anim::Poses::pooled();
                    poses.reset(model);
                    poses.yrot("main", a.yaw.to_radians());
                    poses.xrot("main", a.pitch.to_radians());
                    let light = (packed & 0xFF) | ((15 * 16) << 8);
                    let base = glam::Mat4::from_translation(c)
                        * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.15, 0.0))
                        * glam::Mat4::from_rotation_y(
                            (trig::sin(f64::from(tc * 0.1)) * 180.0).to_radians(),
                        )
                        * glam::Mat4::from_rotation_x(
                            (trig::cos(f64::from(tc * 0.1)) * 180.0).to_radians(),
                        )
                        * glam::Mat4::from_rotation_z(
                            (trig::sin(f64::from(tc * 0.15)) * 360.0).to_radians(),
                        )
                        * glam::Mat4::from_scale(glam::Vec3::new(-0.5, -0.5, 0.5));
                    let uv = [r.u0, r.v0, r.u1, r.v1];
                    horizon_client::mobs::render::draw(
                        model,
                        base,
                        &poses,
                        uv,
                        0xFFFF_FFFF,
                        light,
                        0,
                        out,
                    );
                    // The translucent shell blends over the opaque core
                    // (`RenderTypes.entityTranslucent`).
                    let shell = out.len();
                    horizon_client::mobs::render::draw(
                        model,
                        base * glam::Mat4::from_scale(glam::Vec3::splat(1.5)),
                        &poses,
                        uv,
                        0x26FF_FFFF,
                        light,
                        0,
                        out,
                    );
                    horizon_client::gfx::mark_oit(&mut out[shell..]);
                }
                self.lit_entity(start..out.len());
                return;
            }
            // WitherSkullRenderer: the skull model facing its flight.
            if let Some(dangerous) = super::wither::skull_kind(a) {
                let model = &self.entity_models.wither_skull;
                let tex = if dangerous {
                    "entity/wither/wither_invulnerable"
                } else {
                    "entity/wither/wither"
                };
                if let (Some(model), Some(r)) = (model, atlas.sprites.get(tex).copied()) {
                    let mut poses = horizon_client::mobs::anim::Poses::pooled();
                    poses.reset(model);
                    poses.yrot("head", a.yaw.to_radians());
                    poses.xrot("head", a.pitch.to_radians());
                    let base = glam::Mat4::from_translation(c)
                        * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0));
                    horizon_client::mobs::render::draw(
                        model,
                        base,
                        &poses,
                        [r.u0, r.v0, r.u1, r.v1],
                        0xFFFF_FFFF,
                        packed,
                        0,
                        out,
                    );
                }
                self.lit_entity(start..out.len());
                return;
            }
            if self.thrown_item_geometry(a, alpha, at, c, packed, out) {
                return;
            }
            // `Entity.displayFireAnimation`: a thrown item that flew through a
            // fire block burns (`ThrowableProjectile.tick`'s
            // `applyEffectsFromBlocks`), and ThrownItemRenderer draws the flame
            // over its box as any other entity renderer does.
            if a.on_fire() && !self.entity_flames_hidden(a.id, a.entity_type()) {
                let size = a.kind.size() as f32;
                flame_geometry(atlas, c, size, size, self.yaw, light, out);
            }
            // `ThrownItemRenderer` for a fireball: the item `Fireball.getItem`
            // returns (a fire charge until `setItem` gave it another), its model
            // at the renderer's scale for the kind. `packed` is already 15, the
            // renderer's full bright. A snowball or an egg whose stack the
            // server sent (`ThrowableItemProjectile.getItem`: a blue egg,
            // another `item_model`) is drawn as that stack's model the same
            // way; without one, as its kind's sprite below.
            // With no stack sent, a mod's look still applies to the kind's own item. The
            // answer is kept, so that a listener is asked once a draw.
            let looked = a
                .item
                .is_none()
                .then(|| a.kind_item())
                .flatten()
                .and_then(|item| {
                    let stack = horizon_client::items::ItemStack::new(item, 1);
                    match self.drawn_stack(&stack) {
                        std::borrow::Cow::Owned(look) => Some(look),
                        std::borrow::Cow::Borrowed(_) => None,
                    }
                });
            let carried = a.item.as_ref().filter(|_| {
                a.kind.is_item_fireball()
                    || matches!(
                        a.kind,
                        ProjectileKind::Snowball | ProjectileKind::IceBall | ProjectileKind::Egg
                    )
            });
            let drawn = carried
                .map(|stack| self.drawn_stack(stack))
                .or(looked.map(std::borrow::Cow::Owned));
            if let Some(stack) = drawn {
                let owner = super::item_draw::owner_at(at, 0.0, a.kind.id());
                let state = self.resolve_drawn_item(
                    &stack,
                    DisplayContext::Ground,
                    Some(&owner),
                    0,
                    horizon_client::cit::Hand::Main,
                );
                let pose = glam::Mat4::from_translation(c)
                    * glam::Mat4::from_quat(self.camera_orientation())
                    * glam::Mat4::from_scale(glam::Vec3::splat(a.sprite_scale()));
                self.submit_item_world(&state, pose, packed, out);
                return;
            }
            let Some(name) = a.item_sprite() else {
                return;
            };
            let Some(r) = atlas.sprites.get(name).copied() else {
                return;
            };
            let lift = is_item_billboard(&a.kind);
            let quad = thrown_item_quad(c, right, up, a.sprite_scale(), lift);
            for (v, uv) in quad
                .iter()
                .zip([[r.u0, r.v1], [r.u1, r.v1], [r.u1, r.v0], [r.u0, r.v0]])
            {
                out.push(Vertex {
                    normal: [0; 4],
                    pos: v.to_array(),
                    uv,
                    layer: 0,
                    color: 0xFFFF_FFFF,
                    light: packed,

                    glint_uv: [0.0, 0.0],
                });
            }
        };
        move |a, at, out| {
            let start = out.len();
            let outline = (a.id != 0)
                .then(|| self.thing_outline(a.id, a.kind.id()))
                .flatten();
            draw(a, at, out);
            if let Some(rgb) = outline {
                self.mark_outline(&out[start..], rgb);
            }
        }
    }
}

/// `FlameFeatureRenderer`: fire quads stacked up a burning entity's box,
/// turned to the camera around Y, at full block light. `at` is the entity's
/// feet relative to the camera.
pub(super) fn flame_geometry(
    atlas: &horizon_client::hud::HudAtlas,
    at: glam::Vec3,
    width: f32,
    height: f32,
    camera_yaw: f32,
    light: u8,
    out: &mut Vec<Vertex>,
) {
    let (Some(fire0), Some(fire1)) = (
        atlas.sprites.get("block/fire_0").copied(),
        atlas.sprites.get("block/fire_1").copied(),
    ) else {
        return;
    };
    let s = width * 1.4;
    let mut h = height / s;
    // Mth.rotationAroundAxis(Y, camera.orientation): the camera's turn about Y.
    let turn = glam::Mat3::from_rotation_y(std::f32::consts::PI - camera_yaw.to_radians());
    let lift = 0.3 - (h as i32) as f32 * 0.02;
    let packed = (u32::from(light >> 4) * 16) | ((15 * 16) << 8);
    let (mut r, mut yo, mut zo, mut ss) = (0.5f32, 0.0f32, 0.0f32, 0);
    while h > 0.0 {
        let tex = if ss % 2 == 0 { fire0 } else { fire1 };
        let (mut u0, v0, mut u1, v1) = (tex.u0, tex.v0, tex.u1, tex.v1);
        if ss / 2 % 2 == 0 {
            std::mem::swap(&mut u0, &mut u1);
        }
        for (x, y, uv) in [
            (-r, -yo, [u1, v1]),
            (r, -yo, [u0, v1]),
            (r, 1.4 - yo, [u0, v0]),
            (-r, 1.4 - yo, [u1, v0]),
        ] {
            let p = at + turn * glam::Vec3::new(x, y, zo + lift) * s;
            out.push(Vertex {
                normal: [0; 4],
                pos: p.to_array(),
                uv,
                // HDR output: the flames shine like fire (entity.wgsl hdr_entity_mark).
                layer: u32::from(horizon_client::mesher::INCANDESCENT) << 16,
                color: 0xFFFF_FFFF,
                light: packed,

                glint_uv: [0.0, 0.0],
            });
        }
        h -= 0.45;
        yo -= 0.45;
        r *= 0.9;
        zo -= 0.03;
        ss += 1;
    }
}

/// `ThrownItemRenderer.submit` turns the item by `CameraRenderState.orientation`
/// (`Camera.setRotation`): the billboard's right and up axes are the camera's.
/// They stay continuous at pitch ±90, and in third-person front view they are
/// the turned-round camera's, not the player's.
pub(super) fn thrown_item_axes(
    camera_type: horizon_client::camera::CameraType,
    yaw: f32,
    pitch: f32,
) -> (glam::Vec3, glam::Vec3) {
    let orientation = super::camera_rotation(camera_type, yaw, pitch);
    (orientation * glam::Vec3::X, orientation * glam::Vec3::Y)
}

/// The four corners of the item billboard, in the order its UVs are laid out.
/// `ThrownItemRenderer` only scales and billboards it; the lift is
/// `item/generated`'s ground display transform, `translation [0, 2, 0]` of 16
/// units = 0.125 blocks, which is `0.125 * scale` == `0.5 * s`.
pub(super) fn thrown_item_quad(
    at: glam::Vec3,
    right: glam::Vec3,
    up: glam::Vec3,
    scale: f32,
    lift: bool,
) -> [glam::Vec3; 4] {
    let s = 0.25 * scale;
    let rise = if lift { 0.5 * s } else { 0.0 };
    let centre = at + up * rise;
    [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .map(|k| centre + right * k.0 * s + up * k.1 * s)
}

/// Whether vanilla draws the kind as `ThrownItemRenderer`'s item billboard; the
/// kinds are those of `ProjectileKind::is_item_billboard`.
pub(super) fn is_item_billboard(kind: &ProjectileKind) -> bool {
    kind.is_item_billboard()
}
