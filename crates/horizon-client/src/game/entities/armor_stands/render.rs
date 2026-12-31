// `ArmorStandRenderer` geometry, draw caching, poses, held items, and smithing preview.

impl Game<'_> {
    /// ArmorStandRenderer: the stand with its default pose, then armor layers.
    pub(super) fn armor_stand_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&ArmorStand, &mut Vec<Vertex>) + '_ {
        // The stands' models posed on the GPU path (`mobs::skin`), when it runs this frame.
        let skinning = self.skinning();
        let epoch = skinning.then(|| self.stand_epoch());
        let hooks = self.stand_hooks();
        move |a, out| {
            if self.hides_as_camera(a.id) {
                return;
            }
            // ArmorStand.shouldRenderAtSqrDistance: 256 times the box's mean
            // edge (4 for a marker's empty box), whatever the entity distance.
            // LivingEntityRenderer grows the culling box by 0.5 for a dragon head.
            let (width, height) = a.box_size();
            let (width, height) = (f64::from(width), f64::from(height));
            let edge = (width + height + width) / 3.0 * 4.0;
            // 26.3 compares the size with RenderSystem.DEFAULT_DEPTH_CLEAR_VALUE,
            // which is 0.0 (reverse Z; the bytecode is `dconst_0`): an empty
            // marker box falls back to 4, so a visible marker stand draws.
            // Holograms stay hidden through the invisible flag instead.
            let range = if edge == 0.0 { 4.0 } else { edge } * 64.0;
            let dragon = a.equipment[5]
                .as_ref()
                .is_some_and(|i| &*i.item == "minecraft:dragon_head");
            let Some(sight) = self.standing_entity_sight(
                camera,
                super::entity_culling::at(a.previous),
                super::entity_culling::at(a.position),
                alpha,
                width,
                height,
                range,
                if dragon { 0.5 } else { 0.0 },
            ) else {
                return;
            };
            // Asked before the cull: a mod may light a stand that terrain hides. None for a
            // stand only the ray scene reaches, which has no outline on screen.
            let outline = self.stand_outline(a.id).filter(|_| sight.camera);
            let culling = self.sighted_decision(sight, || {
                if outline.is_some() {
                    super::entity_culling::EntityCullDecision::Bypass
                } else {
                    self.entity_cull_decision(a, alpha)
                }
            });
            if culling.hides_entity() {
                return;
            }
            let entity_start = out.len();
            self.mark_motion(entity_start, Self::MOTION_OBJECT | u64::from(a.id));
            // EntityRenderer: drawn between last tick's position and this one's.
            let at = a.render_position(alpha);
            let p = super::entity_culling::at(at) - camera;
            // setupRotations: 180 - body yaw, plus the wobble for 5 ticks after a hit.
            let wiggle = (self.world.game_time - a.last_hit) as f32 + alpha as f32;
            let wobble = if wiggle < 5.0 {
                (wiggle / 1.5 * std::f32::consts::PI).sin() * 3.0
            } else {
                0.0
            };
            // LivingEntityRenderer.submit scales by `state.scale` before setupRotations.
            // `setupRotations` without the position: what kept draws are posed under.
            let local = glam::Mat4::from_scale(glam::Vec3::splat(a.scale))
                * glam::Mat4::from_rotation_y(
                    (180.0 - a.render_yaw(alpha as f32) + wobble).to_radians(),
                )
                * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0));
            // `EntityRenderer.getPackedLightCoords`: the block
            // `ArmorStand.getLightProbePosition` gives - the brightest cell of a
            // marker's own box, else the stand's eye - at 15 block light while
            // it burns.
            let probe = a.light_probe(alpha, |x, y, z| self.world.light(x, y, z));
            let light = self.world.light(probe[0], probe[1], probe[2]);
            let packed = a.render_light(light);
            let at = p.as_vec3();
            // Simplify Decorations Past: past it the hands are empty.
            let far = self.distant_entities.borrow_mut().is_far(
                a.id,
                p.length_squared(),
                self.settings.horizon.simple_distant_decorations,
            );
            let frame = super::native_stand_draw::StandFrame {
                partial: alpha as f32,
                camera,
                light: packed,
                model: glam::Mat4::from_translation(at) * local,
            };
            let hidden = self.mod_stand_pre(&hooks, a, frame, out);
            let drawn = hidden.is_some();
            let _appearance = drawn
                .then(|| self.mod_stand_appearance(a, alpha as f32))
                .flatten();
            // A name no part of the model has refuses the model, as a mob's does.
            let hidden = hidden
                .as_ref()
                .filter(|hidden| hidden.is_empty() || self.stand_has_parts(a, hidden));
            // Where the body model starts and ends, among the vertices and the posed jobs.
            let body_start = out.len();
            let mut body_end = (body_start, 0);
            let skinned = if let Some(hidden) = hidden
                && let Some(epoch) = &epoch
            {
                let mut models = self.skin_models.borrow_mut();
                let mut frame = self.skin_frame.borrow_mut();
                let mark = frame.mark();
                let mut skin = horizon_client::mobs::skin::Skin::new(&mut models, &mut frame)
                    .with_bounds(self.needs_skinned_bounds());
                body_end = self.kept_armor_stand(
                    a,
                    (at, local),
                    packed,
                    far,
                    hidden,
                    epoch,
                    &mut skin,
                    out,
                );
                Some((mark, skin.bounds))
            } else {
                if let Some(hidden) = hidden {
                    body_end =
                        self.armor_stand_vertices(a, frame.model, packed, far, hidden, None, out);
                }
                None
            };
            if drawn {
                let parts = hooks
                    .reads_parts()
                    .then(|| self.stand_posed_parts(a, hidden))
                    .flatten();
                self.mod_stand_post(&hooks, a, parts, frame, out);
            }
            if let Some(rgb) = outline {
                let drawn = StandOutline {
                    entity_start,
                    body_start,
                    body_end,
                    first_job: skinned.map(|((first, _, _), _)| first),
                };
                self.mark_stand_outline(a, rgb, drawn, out);
                // LivingEntityRenderer.getRenderType: an invisible glowing body still draws
                // its outline, never its picture.
                if a.invisible
                    && !a.marker
                    && let Some(hidden) = hidden
                {
                    let mut silhouette = Vec::new();
                    self.armor_stand_silhouette(a, frame.model, packed, hidden, &mut silhouette);
                    self.mark_outline(&silhouette, rgb);
                }
            }
            if culling.rays_only() {
                self.ray_only(out, entity_start);
            } else if outline.is_none() {
                self.culled_for_rays(|| self.cull_skinned(out, entity_start, skinned));
            }
        }
    }
    /// The colour the stand's glowing outline is drawn in (`Entity.isCurrentlyGlowing`, its
    /// team's colour), then what mods made of it.
    fn stand_outline(&self, id: u32) -> Option<u32> {
        let vanilla = self
            .tracked_entity_glowing(id)
            .then(|| super::glowing::team_color(self.stand_team(id)));
        self.entity_outline(id, TYPE_ID, vanilla)
    }

    /// Copies what stand `a` drew into the outline pass: the vertices in `out` and the
    /// posed jobs. ArmorStandRenderer.getRenderType: a marker's body model affects no outline,
    /// its layers do.
    fn mark_stand_outline(&self, a: &ArmorStand, rgb: u32, drawn: StandOutline, out: &[Vertex]) {
        let StandOutline {
            entity_start,
            body_start,
            body_end,
            first_job,
        } = drawn;
        if a.marker {
            self.mark_outline(&out[entity_start..body_start], rgb);
            self.mark_outline(&out[body_end.0..], rgb);
        } else {
            self.mark_outline(&out[entity_start..], rgb);
        }
        if let Some(first) = first_job {
            let first = if a.marker { body_end.1 } else { first };
            let color = horizon_client::mobs::render::abgr(rgb);
            self.skin_frame.borrow_mut().outline_since(first, color);
        }
    }

    /// The body model of an invisible stand, for its outline.
    fn armor_stand_silhouette(
        &self,
        a: &ArmorStand,
        base: glam::Mat4,
        packed: u32,
        hidden: &HiddenParts,
        out: &mut Vec<Vertex>,
    ) {
        let (Some(model), Some(wood)) = (
            self.stand_model(a),
            self.gui.atlas.sprites.get("entity/armorstand/armorstand"),
        ) else {
            return;
        };
        let (_, drawn) = stand_poses(a, model, hidden);
        horizon_client::mobs::render::put(
            &mut None,
            model,
            base,
            &drawn,
            [wood.u0, wood.v0, wood.u1, wood.v1],
            0.0,
            0xFFFF_FFFF,
            packed,
            0,
            out,
        );
    }

    /// `ArmorStandRenderer.submit` for stand `a` under `base` (its
    /// `setupRotations`): the body, the hand and head items, the armour and
    /// the wings, at packed light `packed`. With `skin`, the stand's own models
    /// (body and armour) are posed on the GPU; items and wings stay here.
    /// Returns where the body model ends: among `out`'s vertices and `skin`'s jobs.
    fn armor_stand_vertices(
        &self,
        a: &ArmorStand,
        base: glam::Mat4,
        packed: u32,
        // Simplify Decorations Past: empty hands.
        far: bool,
        // The parts a mod's `render_living_pre` hid.
        hidden: &HiddenParts,
        mut skin: Option<&mut horizon_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) -> (usize, usize) {
        use horizon_client::mobs::render::part_matrix;
        let Some(model) = self.stand_model(a) else {
            return (
                out.len(),
                skin.as_ref().map_or(0, |skin| skin.frame.jobs.len()),
            );
        };
        let (poses, drawn) = stand_poses(a, model, hidden);
        self.armor_stand_body(a, base, &drawn, packed, &mut skin, out);
        let body_end = (
            out.len(),
            skin.as_ref().map_or(0, |skin| skin.frame.jobs.len()),
        );
        if stand_holds_items(a) {
            self.armor_stand_items(
                a,
                &|name| part_matrix(model, base, &poses, name, 0.0),
                packed,
                far,
                skin.as_deref_mut(),
                out,
            );
        }
        self.armor_stand_armor(a, base, packed, &mut skin, out);
        self.armor_stand_wings(a, base, packed, out);
        body_end
    }

    /// The stand's body model, when it and its texture are there to draw.
    fn stand_model(&self, a: &ArmorStand) -> Option<&Arc<Part>> {
        let assets = &self.armor_stand_assets;
        self.gui
            .atlas
            .sprites
            .contains_key("entity/armorstand/armorstand")
            .then_some(())?;
        (if a.small { &assets.small } else { &assets.main }).as_ref()
    }

    /// Whether the stand's model has every part `hidden` names; one it lacks is reported once.
    fn stand_has_parts(&self, a: &ArmorStand, hidden: &HiddenParts) -> bool {
        use horizon_client::mobs::render::{hide_parts, report_unknown_hidden_part};
        let Some(model) = self.stand_model(a) else {
            return true;
        };
        let mut poses = Poses::pooled();
        poses.reset(model);
        hide_parts(&mut poses, hidden, false)
            .inspect_err(|name| report_unknown_hidden_part(TYPE_ID, name))
            .is_ok()
    }

    /// The stand's humanoid parts as its model drew them, for the mods' layers and post hook: the
    /// arms of a stand without `ShowArms` keep their pose and read as not visible, as in vanilla.
    /// None when its model didn't draw (`hidden` is None).
    fn stand_posed_parts(
        &self,
        a: &ArmorStand,
        hidden: Option<&HiddenParts>,
    ) -> Option<mod_api::PosedParts> {
        let (mut poses, _) = stand_poses(a, self.stand_model(a)?, &HiddenParts::default());
        for name in hidden?.names() {
            poses.visible(name, false);
        }
        if !a.show_arms {
            poses.visible("left_arm", false);
            poses.visible("right_arm", false);
        }
        horizon_client::mobs::render::posed_parts(&poses)
    }

    /// `armor_stand_vertices` on the GPU path: the body and the armour are
    /// posed once and pushed again until something they are drawn from changes.
    /// Held and head items, and the wings, are drawn each frame.
    /// Returns where the body model ends, as `armor_stand_vertices` does.
    fn kept_armor_stand(
        &self,
        a: &ArmorStand,
        // Camera-relative position, and `setupRotations` without it.
        (at, local): (glam::Vec3, glam::Mat4),
        packed: u32,
        far: bool,
        hidden: &HiddenParts,
        epoch: &StandEpoch,
        skin: &mut horizon_client::mobs::skin::Skin,
        out: &mut Vec<Vertex>,
    ) -> (usize, usize) {
        let base = glam::Mat4::from_translation(at) * local;
        let Some(model) = self.stand_model(a) else {
            return (out.len(), skin.frame.jobs.len());
        };
        let mut draws = self.stand_draws.borrow_mut();
        let kept = match draws.entry(a.id) {
            Entry::Occupied(e) if e.get().key.matches(a, local, packed, hidden, epoch) => {
                e.into_mut()
            }
            entry => {
                let fresh = self.keep_armor_stand(a, model, local, packed, hidden, epoch, skin);
                entry.insert_entry(fresh).into_mut()
            }
        };
        // A kept draw doesn't resolve its armour again: ask here so a mod's trims stay loaded.
        if kept.key.appearance.is_some() {
            for slot in 2..=5 {
                if let Some(stack) = &a.equipment[slot] {
                    let _ = horizon_client::mobs::render::drawn_armor(5 - slot, stack);
                }
            }
        }
        // A model the GPU path cannot take draws into `out`, so is drawn anew each frame.
        let Some((body, armor)) = &kept.draws else {
            return self.armor_stand_vertices(a, base, packed, far, hidden, Some(skin), out);
        };
        skin.replay(body, at);
        let body_end = (out.len(), skin.frame.jobs.len());
        if stand_holds_items(a) {
            let place = glam::Mat4::from_translation(at);
            let anchor = |name: &str| {
                let i = STAND_ANCHORS.iter().position(|&n| n == name)?;
                kept.anchors[i].map(|m| place * m)
            };
            self.armor_stand_items(a, &anchor, packed, far, Some(&mut *skin), out);
        }
        skin.replay(armor, at);
        if kept.wings {
            self.armor_stand_wings(a, base, packed, out);
        }
        body_end
    }

    fn keep_armor_stand(
        &self,
        a: &ArmorStand,
        model: &Arc<Part>,
        local: glam::Mat4,
        packed: u32,
        hidden: &HiddenParts,
        epoch: &StandEpoch,
        skin: &mut horizon_client::mobs::skin::Skin,
    ) -> StandDraw {
        use horizon_client::mobs::render::part_matrix;
        let (poses, drawn) = stand_poses(a, model, hidden);
        let mut unposed = Vec::new();
        let body = skin.record(|skin| {
            let skin = &mut Some(skin);
            self.armor_stand_body(a, local, &drawn, packed, skin, &mut unposed);
        });
        let armor = skin.record(|skin| {
            self.armor_stand_armor(a, local, packed, &mut Some(skin), &mut unposed);
        });
        let mut wings = Vec::new();
        self.armor_stand_wings(a, local, packed, &mut wings);
        StandDraw {
            wings: !wings.is_empty(),
            key: StandKey::new(a, local, packed, hidden, epoch),
            draws: unposed.is_empty().then_some((body, armor)),
            anchors: STAND_ANCHORS.map(|name| {
                stand_holds_items(a)
                    .then(|| part_matrix(model, local, &poses, name, 0.0))
                    .flatten()
            }),
        }
    }

    /// Lets go of kept draws no frame will push again: all of them without the
    /// GPU path, the removed stands' once they pile up.
    pub(in crate::game) fn prune_stand_draws(&self) {
        let mut draws = self.stand_draws.borrow_mut();
        if !self.skinning() || self.armor_stands.is_empty() {
            *draws = Default::default();
        } else if draws.len() > self.armor_stands.len() * 2 + 16 {
            let ids: HashSet<u32> = self.armor_stands.iter().map(|a| a.id).collect();
            draws.retain(|id, _| ids.contains(id));
        }
    }

    /// What every kept stand draw was made from, besides the stand itself.
    fn stand_epoch(&self) -> StandEpoch {
        StandEpoch {
            assets: self.armor_stand_assets.generation,
            atlas: self.gui.atlas.revision,
            sprites: self.gui.atlas.sprites.len(),
            trims: self.trim_slots.generation,
            items: std::ptr::from_ref(self.res.items()) as usize,
            cit: self
                .pack
                .item_renderer
                .cit
                .as_ref()
                .map_or(0, |cit| std::ptr::from_ref(cit) as usize),
            models: self.skin_models.borrow().generation(),
        }
    }

    fn armor_stand_body(
        &self,
        a: &ArmorStand,
        base: glam::Mat4,
        poses: &Poses,
        packed: u32,
        skin: &mut Option<&mut horizon_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) {
        use horizon_client::mobs::render::put;
        let sprites = &self.gui.atlas.sprites;
        let uv_of = |name: &str| sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        // A texture's OptiFine emissive overlay. The lock is read per lookup and let go:
        // `wings_geometry` reads it too.
        let glow_of = |texture: &str| {
            let emissive = self
                .res
                .mob_data()
                .emissive
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            emissive.overlay(texture).and_then(uv_of)
        };
        let Some(wood) = uv_of("entity/armorstand/armorstand") else {
            return;
        };
        let Some(model) = self.stand_model(a) else {
            return;
        };
        // LivingEntityRenderer.submit: an invisible stand has no body render type, but its
        // layers (held items, custom head, armour) are submitted all the same.
        if !a.invisible {
            put(
                skin,
                model,
                base,
                poses,
                wood,
                0.0,
                0xFFFF_FFFF,
                packed,
                0,
                out,
            );
            if let Some(glow) = glow_of("entity/armorstand/armorstand") {
                let full = horizon_client::mobs::render::FULL_BRIGHT;
                put(
                    skin,
                    model,
                    base,
                    poses,
                    glow,
                    0.0,
                    0xFFFF_FFFF,
                    full,
                    0,
                    out,
                );
            }
        }
    }

    /// HumanoidArmorLayer: head, chest, legs, feet, and their trims.
    fn armor_stand_armor(
        &self,
        a: &ArmorStand,
        base: glam::Mat4,
        packed: u32,
        skin: &mut Option<&mut horizon_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) {
        use horizon_client::mobs::render::put;
        let assets = &self.armor_stand_assets;
        let sprites = &self.gui.atlas.sprites;
        let uv_of = |name: &str| sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        // A texture's OptiFine emissive overlay. The lock is read per lookup and let go:
        // `wings_geometry` reads it too.
        let glow_of = |texture: &str| {
            let emissive = self
                .res
                .mob_data()
                .emissive
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            emissive.overlay(texture).and_then(uv_of)
        };
        // One pose map for every layer (`reset` keeps its capacity), borrowed from the pool only when worn.
        let mut layer_poses = Option::<horizon_client::mobs::anim::PooledPoses>::None;
        for (slot, layer, worn) in [
            (5usize, "helmet", "head"),
            (4, "chestplate", "chest"),
            (3, "leggings", "legs"),
            (2, "boots", "feet"),
        ] {
            let Some(worn_stack) = &a.equipment[slot] else {
                continue;
            };
            let drawn = horizon_client::mobs::render::drawn_armor(5 - slot, worn_stack);
            let stack: &ItemStack = &drawn;
            // HumanoidArmorLayer.renderArmorPiece: the stack's own
            // `equippable`, drawn when it has an asset and is worn in its slot.
            let Some(asset) = horizon_client::item_sync::equippable(stack, self.res.items())
                .filter(|e| e.slot == worn)
                .and_then(|e| e.asset_id)
            else {
                continue;
            };
            let kind = if layer == "leggings" {
                "humanoid_leggings"
            } else {
                "humanoid"
            };
            let Some(layers) = assets.equipment.get(&asset).and_then(|k| k.get(kind)) else {
                continue;
            };
            let Some(part) = assets.layers.get(&(layer, a.small)) else {
                continue;
            };
            // ArmorStandRenderer's HumanoidArmorLayer: the armour glint when
            // `stack.hasFoil()`, gated on the trim as on a living entity.
            let item_glint = self
                .res
                .items()
                .enchantments
                .props
                .get(&stack.item)
                .and_then(|p| p.glint);
            let trim = assets
                .trim_texture(&asset, kind, stack)
                .and_then(|t| uv_of(&t.sprite()));
            // A mod's trim no pack has leaves the glint on the armour.
            let has_trim = stack.extra.as_ref().and_then(|e| e.trim.as_ref()).is_some()
                && (trim.is_some() || horizon_client::mobs::render::shown_appearance().is_none());
            let (overlay, trim_overlay) = horizon_client::mobs::render::armor_glint_overlays(
                stack.has_foil(item_glint),
                has_trim,
            );
            // ArmorStandArmorModel.setupAnim: the same pose as the stand.
            let lp = layer_poses.get_or_insert_with(Poses::pooled);
            lp.reset(part);
            apply_pose(lp, &a.pose);
            // EquipmentLayerRenderer: every layer of the asset, the leather overlay
            // too; the shader glint goes on the first layer only, and not at
            // all when the piece has a trim (renderShaderGlint).
            let cit = self.cit_worn_rule(Kind::Armor, stack);
            for (i, (texture, undyed)) in layers.iter().enumerate() {
                let Some(uv) = self.armor_layer_rect(cit, &asset, kind, texture) else {
                    continue;
                };
                let color = layer_color(*undyed, Some(stack));
                if color == 0 {
                    continue;
                }
                put(
                    skin,
                    part,
                    base,
                    lp,
                    uv,
                    0.0,
                    color,
                    packed,
                    if i == 0 { overlay } else { 0 },
                    out,
                );
                // The layer's OptiFine emissive overlay, full bright without the glint.
                if let Some(glow) = glow_of(texture) {
                    put(
                        skin,
                        part,
                        base,
                        lp,
                        glow,
                        0.0,
                        color,
                        horizon_client::mobs::render::FULL_BRIGHT,
                        0,
                        out,
                    );
                }
            }
            // EquipmentLayerRenderer: the trim layer over the armour, with
            // the glint when the stack has foil.
            if let Some(trim) = trim {
                put(
                    skin,
                    part,
                    base,
                    lp,
                    trim,
                    0.0,
                    0xFFFF_FFFF,
                    packed,
                    trim_overlay,
                    out,
                );
            }
        }
    }

    fn armor_stand_wings(
        &self,
        a: &ArmorStand,
        base: glam::Mat4,
        packed: u32,
        out: &mut Vec<Vertex>,
    ) {
        // WingsLayer: ArmorStandRenderer adds it after the armour layers. A stand
        // never crouches or glides, so its wings rest folded.
        self.wings_geometry(
            None,
            1.0,
            a.equipment[4].as_ref().map(|s| &*s.item),
            a.equipment[4].as_ref(),
            None,
            a.small,
            base,
            horizon_client::mobs::ElytraAnimation::RESTING,
            false,
            packed,
            self.wings_overlay(a.equipment[4].as_ref()),
            out,
        );
    }
    /// `SmithingScreen`'s armour stand: `updateArmorStandPreview` puts the
    /// result on a stand without its base plate and with its arms, turned to
    /// 210 degrees, and `extractEntityInInventory` draws it at scale 25 in
    /// the box (x0, y0) to (x1, y1), moved up 1 and tilted by `ARMOR_STAND_ANGLE`.
    pub(super) fn draw_smithing_armor_stand(
        &self,
        batch: &mut horizon_client::hud::HudBatch,
        result: Option<&ItemStack>,
        [x0, y0, x1, y1]: [f32; 4],
    ) {
        let mut stand = ArmorStand::new(0, Vec3::ZERO, 210.0);
        stand.no_base_plate = true;
        stand.show_arms = true;
        if let Some(stack) = result {
            let equip = self
                .res
                .items()
                .get(&stack.item)
                .and_then(|i| i.equip_slot.clone());
            stand.equipment[preview_slot(equip.as_deref())] = Some(stack.clone());
        }
        // LivingEntityRenderer: setupRotations (180 - body yaw), the flip and
        // the 1.501 drop, at full light.
        let base = glam::Mat4::from_rotation_y((180.0 - stand.yaw).to_radians())
            * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0));
        let mut verts = Vec::new();
        self.armor_stand_vertices(
            &stand,
            base,
            240 | 240 << 8,
            false,
            &HiddenParts::default(),
            None,
            &mut verts,
        );
        // ARMOR_STAND_ANGLE: rotationXYZ(0.43633232, 0, PI).
        let gui =
            glam::Mat4::from_translation(glam::Vec3::new((x0 + x1) / 2.0, (y0 + y1) / 2.0, 0.0))
                * glam::Mat4::from_scale(glam::Vec3::new(25.0, 25.0, -25.0))
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, 1.0, 0.0))
                * glam::Mat4::from_rotation_x(0.436_332_32)
                * glam::Mat4::from_rotation_z(std::f32::consts::PI);
        let glints = super::perspective::preview_glint_quads(&verts, gui, &[], self.glint_frame);
        let quads =
            super::perspective::player_preview_quads(verts, gui, None, &self.gui.atlas.sprites);
        super::perspective::emit_preview(batch, quads, glints, [x0, y0, x1, y1]);
    }
}

/// What one stand drew this frame (`Game::mark_stand_outline`).
struct StandOutline {
    /// Its first vertex, its body model's first, and where the body ends: among the vertices
    /// and the posed jobs.
    entity_start: usize,
    body_start: usize,
    body_end: (usize, usize),
    /// Its first posed job, on the GPU path.
    first_job: Option<usize>,
}

/// A stand's posed body and armour (`Game::kept_armor_stand`).
pub(in crate::game) struct StandDraw {
    key: StandKey,
    /// Body and armour; none when the GPU path could not take them.
    draws: Option<(Retained, Retained)>,
    /// `STAND_ANCHORS` under the matrix without the position.
    anchors: [Option<glam::Mat4>; 3],
    /// Whether the chest item draws wings.
    wings: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct StandEpoch {
    assets: u64,
    atlas: u64,
    sprites: usize,
    trims: u64,
    items: usize,
    cit: usize,
    models: u32,
}

/// Everything a kept draw depends on.
#[derive(PartialEq)]
struct StandKey {
    local: [u32; 16],
    pose: [[u32; 3]; 6],
    packed: u32,
    flags: [bool; 6],
    /// Feet, legs, chest, head.
    worn: [Option<ItemStack>; 4],
    /// What a mod's `render_worn_appearance` replaced in it.
    appearance: Option<std::sync::Arc<mod_api::WornAppearance>>,
    /// The parts a mod hid; none when it hid nothing.
    hidden: Option<HiddenParts>,
    epoch: StandEpoch,
}

impl StandKey {
    fn flags(a: &ArmorStand) -> [bool; 6] {
        [
            a.small,
            a.show_arms,
            a.no_base_plate,
            a.invisible,
            a.equipment[0].is_some(),
            a.equipment[1].is_some(),
        ]
    }

    fn new(
        a: &ArmorStand,
        local: glam::Mat4,
        packed: u32,
        hidden: &HiddenParts,
        epoch: &StandEpoch,
    ) -> Self {
        Self {
            local: local.to_cols_array().map(f32::to_bits),
            pose: a.pose.map(|p| p.map(f32::to_bits)),
            packed,
            flags: Self::flags(a),
            worn: std::array::from_fn(|i| a.equipment[i + 2].clone()),
            appearance: horizon_client::mobs::render::shown_appearance(),
            hidden: (!hidden.is_empty()).then_some(*hidden),
            epoch: *epoch,
        }
    }

    fn matches(
        &self,
        a: &ArmorStand,
        local: glam::Mat4,
        packed: u32,
        hidden: &HiddenParts,
        epoch: &StandEpoch,
    ) -> bool {
        self.packed == packed
            && self.epoch == *epoch
            && self
                .hidden
                .as_ref()
                .map_or(hidden.is_empty(), |kept| kept == hidden)
            && self.local == local.to_cols_array().map(f32::to_bits)
            && self.pose == a.pose.map(|p| p.map(f32::to_bits))
            && self.flags == Self::flags(a)
            && (0..4).all(|i| self.worn[i] == a.equipment[i + 2])
            && self.appearance == horizon_client::mobs::render::shown_appearance()
    }
}

/// The parts items hang from.
const STAND_ANCHORS: [&str; 3] = ["right_arm", "left_arm", "head"];

/// Whether a hand or the head holds an item.
fn stand_holds_items(a: &ArmorStand) -> bool {
    a.equipment[0].is_some() || a.equipment[1].is_some() || a.equipment[5].is_some()
}

/// `ArmorStandModel.setupAnim`: the poses items hang from, and the poses the
/// body draws with, its hidden parts scaled away (`visible` only skips drawing).
/// The parts a mod hid (`by_mod`) only leave the body: items still hang from them.
fn stand_poses(
    a: &ArmorStand,
    model: &Part,
    by_mod: &HiddenParts,
) -> (
    horizon_client::mobs::anim::PooledPoses,
    horizon_client::mobs::anim::PooledPoses,
) {
    let mut posed = Poses::pooled();
    posed.reset(model);
    apply_pose(&mut posed, &a.pose);
    let mut drawn = Poses::pooled();
    drawn.copy_from(&posed);
    let mut hide = |name: &str| {
        if drawn.has(name) {
            let pose = drawn.get(name);
            pose[6] = 0.0;
            pose[7] = 0.0;
            pose[8] = 0.0;
        }
    };
    if !a.show_arms {
        hide("left_arm");
        hide("right_arm");
    }
    if a.no_base_plate {
        hide("base_plate");
    }
    for name in by_mod.names() {
        drawn.visible(name, false);
    }
    (posed, drawn)
}

/// The stand's slot (`ArmorStand::SLOTS` order) for an item whose
/// `equippable` slot is `equip` (`SmithingScreen.updateArmorStandPreview`):
/// worn in a head, chest, legs or feet slot, else (no `equippable`, or any
/// other slot: main hand, off hand, body, saddle) held in the left hand.
fn preview_slot(equip: Option<&str>) -> usize {
    match equip {
        Some("feet") => 2,
        Some("legs") => 3,
        Some("chest") => 4,
        Some("head") => 5,
        _ => 1,
    }
}
/// The `Pose` rotations on the parts of an armor stand model or its armor
/// (`ArmorStandArmorModel.setupAnim`); the body also turns the sticks.
fn apply_pose(poses: &mut Poses, pose: &[[f32; 3]; 6]) {
    let parts: [&[&str]; 6] = [
        &["head"],
        &[
            "body",
            "right_body_stick",
            "left_body_stick",
            "shoulder_stick",
        ],
        &["left_arm"],
        &["right_arm"],
        &["left_leg"],
        &["right_leg"],
    ];
    for (names, rotation) in parts.into_iter().zip(pose) {
        for name in names {
            if poses.has(name) {
                let part = poses.get(name);
                part[3] = rotation[0].to_radians();
                part[4] = rotation[1].to_radians();
                part[5] = rotation[2].to_radians();
            }
        }
    }
}

impl Game<'_> {
    /// `ItemInHandLayer` and `CustomHeadLayer` of an armour stand: the hand
    /// items in the third-person contexts, and a non-armour head item on the
    /// head (`translateToHead`: down a quarter, turned, 0.625 scale). With
    /// `skin`, items that can are posed on the GPU with the stand.
    fn armor_stand_items(
        &self,
        a: &ArmorStand,
        // The posed matrix of a part by name (`STAND_ANCHORS`).
        anchor: &dyn Fn(&str) -> Option<glam::Mat4>,
        light: u32,
        far: bool,
        mut skin: Option<&mut horizon_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) {
        let lights = horizon_client::block_entity_render::diffuse_lights(self.nether_lighting());
        let mut submit = |state: &horizon_client::item_render::ItemRenderState,
                          pose: glam::Mat4,
                          out: &mut Vec<Vertex>| {
            let on_gpu = skin
                .as_deref_mut()
                .is_some_and(|skin| self.skin_item(state, pose, light, lights, skin));
            if !on_gpu {
                self.submit_item_world(state, pose, light, out);
            }
        };
        use horizon_assets::item_model::DisplayContext;
        let owner = super::item_draw::owner_at(
            [a.position.x, a.position.y, a.position.z],
            a.yaw,
            "minecraft:armor_stand",
        );
        // `useBabyOffset`: small stands use the baby hand offsets.
        let (ox, oy, oz) = if a.small {
            (0.0, 1.0, -4.5)
        } else {
            (1.0, 2.0, -10.0)
        };
        for (slot, left, context) in [
            (0usize, false, DisplayContext::ThirdPersonRightHand),
            (1, true, DisplayContext::ThirdPersonLeftHand),
        ] {
            let Some(stack) = a.equipment[slot].as_ref().filter(|_| !far) else {
                continue;
            };
            let arm = if left { "left_arm" } else { "right_arm" };
            let Some(hand) = anchor(arm) else {
                continue;
            };
            let pose = hand
                * glam::Mat4::from_rotation_x((-90.0f32).to_radians())
                * glam::Mat4::from_rotation_y(std::f32::consts::PI)
                * glam::Mat4::from_translation(glam::Vec3::new(
                    if left { -ox } else { ox } / 16.0,
                    oy / 16.0,
                    oz / 16.0,
                ));
            let seed = a.id as i32 + if left { 1 } else { 2 };
            // OptiFine CIT `hand=off` rules: slot 1 is the off hand.
            let state = if left {
                self.resolve_item_in_hand(stack, context, Some(&owner), seed, Hand::Off)
            } else {
                self.resolve_item(stack, context, Some(&owner), seed)
            };
            submit(&state, pose, out);
        }
        // A mod's appearance for the head slot (`render_worn_appearance`).
        let head_stack = a.equipment[5]
            .as_ref()
            .map(|stack| horizon_client::mobs::render::drawn_armor(0, stack));
        // `CustomHeadLayer`: a worn skull draws the skull model.
        if let Some(stack) = head_stack.as_deref()
            && let Some(kind) = skull_kind(&stack.item)
            && let Some(head) = anchor("head")
        {
            let pose = head * glam::Mat4::from_scale(glam::Vec3::splat(1.1875));
            let special = horizon_assets::item_model::SpecialModel {
                kind: if kind == "player" {
                    horizon_assets::item_model::SpecialKind::PlayerHead
                } else {
                    horizon_assets::item_model::SpecialKind::Head {
                        kind: kind.to_owned(),
                        texture: None,
                        animation: 0.0,
                    }
                },
            };
            let mut sink = horizon_client::item_render::WorldSink {
                out,
                light,
                lights: Some(horizon_client::block_entity_render::diffuse_lights(
                    self.nether_lighting(),
                )),
                glint: self.glint(),
                tier: 0,
                core: self.gui.atlas.core_models(),
            };
            let profile = self.worn_head_profile(kind, stack);
            self.pack.item_renderer.submit_special(
                &special,
                profile.as_deref().unwrap_or(&serde_json::Value::Null),
                false,
                pose,
                &self.gui.atlas.sprites,
                &self.item_host(),
                &mut sink,
            );
            return;
        }
        // A head item that is not worn armour.
        if let Some(stack) = head_stack.as_deref()
            && !horizon_client::item_sync::equippable(stack, self.res.items())
                .is_some_and(|e| e.asset_id.is_some() && e.slot == "head")
            && let Some(head) = anchor("head")
        {
            let pose = head
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.25, 0.0))
                * glam::Mat4::from_rotation_y(std::f32::consts::PI)
                * glam::Mat4::from_scale(glam::Vec3::new(0.625, -0.625, -0.625));
            // `updateForLiving`: seeded by the entity id plus HEAD's ordinal.
            let state =
                self.resolve_item(stack, DisplayContext::Head, Some(&owner), a.id as i32 + 5);
            submit(&state, pose, out);
        }
    }
}
/// `ArmorStand.getBbWidth` and `getBbHeight`: a marker has no box, a small stand is half size.
fn stand_box(a: &ArmorStand) -> (f32, f32) {
    a.box_size()
}
