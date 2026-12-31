use super::*;

/// `render_with` without the body, for a mob the viewer can't see:
/// `LivingEntityRenderer.submit` gets no render type for an invisible body
/// (`isBodyVisible`, `isInvisibleTo`), but its layers still draw
/// (`HumanoidArmorLayer`: the armour in `extra` and `worn`; the eyes, saddles and the others
/// [`layers`] keeps on an invisible body). `parts` as for [`render_with_hidden`], posed as the
/// layers draw over the unseen body.
pub fn render_layers(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    extra: &[(&std::sync::Arc<Part>, [f32; 4], u32, u32, bool)],
    parts: Option<&mut Option<mod_api::PosedParts>>,
    out: &mut Vec<Vertex>,
) {
    render_layers_with_hidden(
        m,
        alpha,
        camera,
        atlas,
        light,
        data,
        worn,
        extra,
        Default::default(),
        parts,
        out,
    );
}
/// [`render_layers`] with the parts a mod's render hook hid (`mod_render_pre`) left out.
pub fn render_layers_with_hidden(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    extra: &[(&std::sync::Arc<Part>, [f32; 4], u32, u32, bool)],
    hidden: mod_api::HiddenParts,
    parts: Option<&mut Option<mod_api::PosedParts>>,
    out: &mut Vec<Vertex>,
) {
    let base = base_transform(m, alpha, camera);
    render_visible(
        m, alpha, base, atlas, light, data, worn, extra, None, hidden, parts, out, None,
    );
}
/// Draws only the worn armour layers of `m` (`extra` for players, `worn` for humanoid mobs),
/// respecting the active `EquipmentScope` and `StockLayerScope`. Used by
/// `StockLayerDraw::draw_stock_layer` to redraw a hidden armour pass without redrawing the body
/// or other stock layers.
pub fn render_armor_only(
    m: &Mob,
    (alpha, camera, light): (f32, glam::DVec3, u32),
    atlas: Atlas,
    data: &MobData,
    worn: &WornArmor,
    extra: &[(&std::sync::Arc<Part>, [f32; 4], u32, u32, bool)],
    out: &mut Vec<Vertex>,
) {
    let base = base_transform(m, alpha, camera);
    render_visible_with_packs(
        m,
        alpha,
        base,
        atlas,
        light,
        data,
        &packs(data),
        worn,
        extra,
        None,
        Default::default(),
        None,
        out,
        None,
        true,
        None,
    );
}
/// `LivingEntityRenderer.getRenderType` for a body no one sees (`isBodyVisible` false, invisible
/// to the viewer) that appears glowing: `RenderTypes.outline(texture)`, the body drawn into the
/// outline only. The caller hands `out` to the outline pass, not to the frame.
pub fn render_outline_body(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    hidden: mod_api::HiddenParts,
    out: &mut Vec<Vertex>,
) {
    render_visible(
        m,
        alpha,
        base_transform(m, alpha, camera),
        atlas,
        light,
        data,
        worn,
        &[],
        Some(body_color(m, alpha)),
        hidden,
        None,
        out,
        None,
    );
}
/// A mob drawn under `origin` instead of at its position (the spinning mob
/// of `SpawnerRenderer.submitEntityInSpawner`).
pub fn render_posed(
    m: &Mob,
    alpha: f32,
    origin: glam::Mat4,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    out: &mut Vec<Vertex>,
) {
    let base = base_transform_at(m, alpha, origin);
    render_visible(
        m,
        alpha,
        base,
        atlas,
        light,
        data,
        worn,
        &[],
        Some(body_color(m, alpha)),
        Default::default(),
        None,
        out,
        None,
    );
}

pub(super) fn render_visible(
    m: &Mob,
    alpha: f32,
    base: glam::Mat4,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    extra: &[(&std::sync::Arc<Part>, [f32; 4], u32, u32, bool)],
    // `submit`'s `tintedColor` to draw the body in, or `None` for its layers only.
    paint: Option<u32>,
    hidden: mod_api::HiddenParts,
    parts: Option<&mut Option<mod_api::PosedParts>>,
    out: &mut Vec<Vertex>,
    skin: Option<&mut crate::mobs::skin::Skin>,
) {
    let packs = packs(data);
    render_visible_with_packs(
        m, alpha, base, atlas, light, data, &packs, worn, extra, paint, hidden, parts, out, skin,
        false, None,
    );
}

/// `from` refilled for the flat armour fallback draw of `model` (the model
/// the 3D skin layers' extrusion was built from): every part is skipped —
/// its own cubes are not drawn, its children still are — except the covered
/// outer parts in `covered`, which draw normally with everything under
/// them (a split outer part's turning half and bend band are its children).
/// A part under an outer part that is not covered — the half and band of an
/// extruded sleeve or trouser leg that stays extruded — is skipped with it:
/// drawn flat here it would double the extruded draw of the same texels.
pub(super) fn flat_fallback_poses(model: &Part, covered: &[&str], from: &Poses, out: &mut Poses) {
    fn walk(part: &Part, covered: &[&str], outer_covered: Option<bool>, out: &mut Poses) {
        let outer_covered = if crate::mobs::skin_layers::OUTER_PARTS.contains(&part.name.as_str()) {
            Some(covered.contains(&part.name.as_str()))
        } else {
            outer_covered
        };
        if outer_covered != Some(true) {
            out.skip_draw(&part.name);
        }
        for child in &part.children {
            walk(child, covered, outer_covered, out);
        }
    }
    out.copy_from(from);
    walk(model, covered, None, out);
}

pub(super) fn render_visible_with_packs(
    m: &Mob,
    alpha: f32,
    base: glam::Mat4,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    packs: &RenderPacks<'_>,
    worn: &WornArmor,
    extra: &[(&std::sync::Arc<Part>, [f32; 4], u32, u32, bool)],
    // `submit`'s `tintedColor` to draw the body in, or `None` for its layers only.
    paint: Option<u32>,
    hidden: mod_api::HiddenParts,
    parts: Option<&mut Option<mod_api::PosedParts>>,
    out: &mut Vec<Vertex>,
    skin: Option<&mut crate::mobs::skin::Skin>,
    armor_only: bool,
    hands: Option<&mut HeldTransforms>,
) {
    // The armour is a layer: none for a spectator.
    let extra = if layers_shown(m) { extra } else { &[] };
    let overlay = u32::from(red_overlay(m));
    let s = anim::state(m, alpha);
    let (model_key, texture) = body(m);
    let cem = &*packs.cem;
    let cem_key = cem_key(&model_key);
    let custom_body = (!cem.is_empty())
        .then(|| cem.layer_of(cem_key, m))
        .flatten();
    let (model, body_in_layers): (&std::sync::Arc<Part>, bool) = match custom_body {
        Some(custom) => (&custom.model, false),
        // 3D skin layers: the player's own outer layer, one slab per painted
        // texel (`mobs::skin_layers`), in place of the flat inflated box.
        None => match &m.skin_3d {
            Some(skin_3d) => (skin_3d, false),
            None => match m.kind.layer(&model_key) {
                Some(layer) => (layer, true),
                None => (&m.kind.model, false),
            },
        },
    };
    let texture = cem_texture(custom_body, &texture, atlas);
    // OptiFine random textures and ETF blinking: the sprite a texture draws with instead, when
    // the atlas has it: the variant the mob wears, then its blink frame while it blinks (or
    // sleeps). The texture keeps its name for everything else.
    let random = &*packs.random;
    let blinks = &*packs.blinks;
    let sprite = |texture: &str| {
        let variant = (!random.is_empty())
            .then(|| crate::mobs::random_textures::texture(m, random, texture))
            .flatten()
            .filter(|v| atlas(v).is_some());
        let frame = (!blinks.is_empty())
            .then(|| blinks.get(variant.unwrap_or(texture)))
            .flatten()
            .and_then(|b| {
                if crate::mobs::villager::sleeping(m) {
                    Some(b.shut.as_str())
                } else {
                    b.frame(s.age as u32, m.id.wrapping_mul(0x9E37_79B1))
                }
            })
            .filter(|f| atlas(f).is_some());
        let name = frame.or(variant)?;
        Some((name, atlas(name)?))
    };
    // OptiFine emissive overlays: the drawn sprite's `_e`, at full brightness with the model's
    // shading, as OptiFine draws them.
    let emissive = &*packs.emissive;
    let emissive_uv = |drawn: &str| {
        if emissive.is_empty() {
            return None;
        }
        atlas(emissive.overlay(drawn)?)
    };
    let mut poses = Poses::pooled();
    pose_layer(
        None,
        &model_key,
        model,
        custom_body,
        m,
        alpha,
        &s,
        data,
        skin.as_deref(),
        &mut poses,
    );
    // Attachment helpers run later in this draw, after other layers have been posed.
    // Preserve the accepted body, not the most recently posed layer.
    MODEL_POSED_SCOPE.with_borrow_mut(|scope| {
        if let Some(scope) = scope {
            let mut accepted = Poses::pooled();
            accepted.copy_from(&poses);
            scope.body = Some(AcceptedBody {
                id: m.id,
                alpha,
                model: model.clone(),
                poses: accepted,
            });
        }
    });
    let mut all_layers = PooledLayers::take();
    if armor_only {
        if layers_shown(m) {
            humanoid_armor(m, worn, &mut all_layers);
        }
    } else {
        layers_into(m, s.age, worn, &mut all_layers);
    }
    // WardenRenderer: the translucent emissive layers fade with the animations. They are
    // `LivingEntityEmissiveLayer`s that aren't `alwaysVisible`: none on an invisible body.
    if !armor_only && m.species() == Species::Warden && !m.is_invisible() {
        for (model, texture, a) in crate::mobs::warden::emissive_layers(m, alpha) {
            if a > 0.0 {
                all_layers.push(Layer {
                    model: model.into(),
                    texture: texture.into(),
                    color: ((a.clamp(0.0, 1.0) * 255.0) as u32) << 24 | 0x00FF_FFFF,
                    full_bright: true,
                    scroll: 0.0,
                    worn: None,
                });
            }
        }
    }
    let dynamic_handle = DYNAMIC_SKIN
        .with(std::cell::Cell::get)
        .filter(|_| avatar(m));
    // The GPU path takes the whole mob or none of it, so its draws keep their
    // order: only plain draws of models it can pose (no custom models,
    // translucent body or energy swirl, which the CPU path changes after
    // drawing), and with improved transparency off the tagged layers too.
    // Nor armour of which only the foil is drawn (`ARMOR_GLINT_ONLY`): posed draws all go to the
    // ordinary entity pass, which would show the hidden piece, and that belongs in the additive one.
    let hidden_stock = crate::mobs::stock_layer_mask::hidden_stock_layers();
    let foil_only = |layer: &Layer| {
        let slot = layer
            .worn
            .and_then(crate::mobs::stock_layer_mask::armor_layer_slot);
        slot.is_some_and(|slot| {
            let (show_base, _, show_glint) = hidden_stock.armor_visibility(slot);
            !show_base && show_glint && !layer.texture.starts_with("horizon/trim/")
        })
    };
    let mut skin = skin;
    let posable = match skin.as_deref_mut() {
        Some(skin) => {
            (dynamic_handle.is_none() || skin.models().tagged)
                && custom_body.is_none()
                && extra.iter().all(|(part, _, _, overlay, _)| {
                    overlay & 0xffff != ARMOR_GLINT_ONLY && skin.supports(part)
                })
                && !all_layers.iter().any(foil_only)
                && m.species() != Species::SulfurCube
                && (!translucent_body(m)
                    || (skin.models().tagged && paint.is_none_or(|t| t >> 24 == 0xFF)))
                && energy_swirl(m, s.age).is_none()
                && skin.supports(model)
                && all_layers.iter().all(|layer| {
                    // With improved transparency off, a translucent layer's tag
                    // is the only difference from a plain draw.
                    (skin.models().tagged && (eyes_layer(m, layer) || !layer.full_bright)
                        || !layer.full_bright && !translucent_layer(m, layer))
                        && (cem.is_empty() || cem.layer_of(&layer.model, m).is_none())
                        && ((body_in_layers && layer.model == model_key)
                            || m.kind
                                .layer(&layer.model)
                                .is_none_or(|part| skin.supports(part)))
                })
        }
        None => false,
    };
    if !posable {
        skin = None;
    }
    // The parts a mod's `render_player_pre` or `render_living_pre` hid this frame: the body and the
    // layers over its own model (`getParentModel`) draw without them, the armour and the other
    // layers below with every part.
    // The 3D skin layers' slabs reach past the armour that covers the flat outer layer in
    // vanilla, so on the extruded body a part an armour piece is drawn over is drawn flat
    // instead — from the model the extrusion was built from, under the armour, whose depth
    // and cutouts then decide whether it shows (`skin_layers::ARMOUR_FLAT_FALLBACK`,
    // #30811). A slot holds a piece only when the worn stack
    // has an armour layer for it (an elytra or a carved pumpkin has none and covers
    // nothing), and a slot whose base armour is not drawn — a mod hid it, through
    // `render_worn_equipment` or the stock layer mask, as the armour layers below check —
    // covers nothing either. A piece covers only when at least one of its base layers
    // survives the draw filtering in `humanoid_armor`: a base layer is drawn iff
    // `armor_tint` of its undyed colour on the worn stack is not 0, so a piece whose
    // layers are all dyeable with no fallback colour, worn undyed, draws nothing and
    // covers nothing, so its parts stay extruded. A spectator draws no layers at all
    // (`layers_shown`), armour included, so its worn pieces cover nothing either.
    // At most the six outer parts, listed once each: the legs and feet slots
    // name the same pants parts, so a part already listed is not listed again.
    let mut covered: [&str; 6] = [""; 6];
    let mut covered_len = 0;
    if custom_body.is_none() && m.skin_3d.is_some() && layers_shown(m) {
        let stock = crate::mobs::stock_layer_mask::hidden_stock_layers();
        let shown = shown_equipment();
        let slots = [
            (
                mod_api::ArmorLayerSlot::Head,
                mod_api::EquipmentRenderSlot::Head,
            ),
            (
                mod_api::ArmorLayerSlot::Chest,
                mod_api::EquipmentRenderSlot::Chest,
            ),
            (
                mod_api::ArmorLayerSlot::Legs,
                mod_api::EquipmentRenderSlot::Legs,
            ),
            (
                mod_api::ArmorLayerSlot::Feet,
                mod_api::EquipmentRenderSlot::Feet,
            ),
        ];
        for (i, (slot, worn_slot)) in slots.into_iter().enumerate() {
            let stack = m.extra.slot_stack(horizon_items::equipment::ARMOR[i]);
            if worn.armor[i].as_ref().is_some_and(|piece| {
                piece
                    .layers
                    .iter()
                    .any(|(_, undyed)| armor_tint(*undyed, stack) != 0)
            }) && stock.armor_visibility(slot).0
                && !shown.hides(worn_slot, mod_api::EquipmentRenderPart::Base)
            {
                for part in crate::mobs::skin_layers::ARMOUR_FLAT_FALLBACK[i] {
                    if !covered[..covered_len].contains(part) {
                        covered[covered_len] = part;
                        covered_len += 1;
                    }
                }
            }
        }
    }
    let covered = &covered[..covered_len];
    // The body's poses with only the mod-hidden parts left out: the flat
    // fallback below starts from these, and so does the post hooks'
    // snapshot, since a covered part is still drawn (flat).
    let mut hidden_poses = Option::<anim::PooledPoses>::None;
    let base_poses: &Poses = if hidden.is_empty() {
        &poses
    } else {
        let hp = hidden_poses.get_or_insert_with(Poses::pooled);
        hp.copy_from(&poses);
        let has_cape = m.kind.layer("player#cape").is_some();
        if let Err(name) = hide_parts(hp, &hidden, has_cape) {
            report_unknown_hidden_part(&m.kind.id, name);
            return;
        }
        &*hp
    };
    // The extruded body's poses: the covered parts are left out of it, to be
    // drawn flat from the flat model instead.
    let mut covered_poses = Option::<anim::PooledPoses>::None;
    let body_poses: &Poses = if covered.is_empty() {
        base_poses
    } else {
        let cp = covered_poses.get_or_insert_with(Poses::pooled);
        cp.copy_from(base_poses);
        for part in covered {
            cp.visible(part, false);
        }
        &*cp
    };
    // The flat model the extrusion was built from (`skin_3d_model`: the
    // body's own layer, else its model), and the poses that draw only its
    // covered outer parts from it. A dynamic-texture avatar's draw rewrites
    // its vertices after drawing, which this plain extra draw does not
    // follow, so its covered parts stay left out as before.
    let flat_model: Option<std::sync::Arc<Part>> = if covered.is_empty() || dynamic_handle.is_some()
    {
        None
    } else {
        Some(m.kind.layer(&model_key).unwrap_or(&m.kind.model).clone())
    };
    let mut flat_poses = Option::<anim::PooledPoses>::None;
    let flat_poses: Option<&Poses> = match &flat_model {
        Some(flat) => {
            let fp = flat_poses.get_or_insert_with(Poses::pooled);
            flat_fallback_poses(flat, covered, base_poses, fp);
            Some(&**fp)
        }
        None => None,
    };
    // The mods' post hooks' snapshot: the body's parts as drawn, for `HumanoidMobRenderer`'s families
    // (`anim::extracts_humanoid`) only.
    if let Some(parts) = parts
        && anim::extracts_humanoid(m)
    {
        *parts = posed_parts(base_poses);
    }
    // A `.jem`'s bones with a texture of their own (Fresh Animations Details' sheep wool) draw
    // in it, after the rest of the body in the body's.
    // The variant the mob wears for each (`sprite`), else the texture itself.
    // Its emissive overlay is the drawn sprite's, as the body's is.
    let part_uv = |t: &str| {
        let (drawn, uv) = sprite(t).or_else(|| Some((t, atlas(t)?)))?;
        Some((uv, emissive_uv(drawn)))
    };
    let body_textured = part_textures(custom_body, &part_uv);
    let mut body_painters = Vec::new();
    let mut body_split = Option::<anim::PooledPoses>::None;
    let body_main: &Poses = if body_textured.is_empty() {
        body_poses
    } else {
        painters(model, &body_textured, &mut body_painters);
        let split = body_split.get_or_insert_with(Poses::pooled);
        only_painted_by(model, &body_painters, None, body_poses, split);
        &*split
    };
    let draw_body = |out: &mut Vec<Vertex>, skin: &mut Option<&mut crate::mobs::skin::Skin>| {
        // A player or mannequin whose skin has no atlas sprite (an evicted or
        // never stored download) draws with its default skin, not invisibly.
        let drawn = if dynamic_handle.is_some() {
            None
        } else {
            sprite(texture).or_else(|| Some((texture, atlas(texture)?)))
        };
        let uv = if dynamic_handle.is_some() {
            Some([0.0, 0.0, 1.0, 1.0])
        } else {
            drawn.map(|(_, uv)| uv).or_else(|| {
                if avatar(m) {
                    atlas(&m.kind.texture)
                } else {
                    None
                }
            })
        };
        if let (Some(tint), Some(uv)) = (paint, uv) {
            let start = out.len();
            let mark = skin.as_deref().map(|skin| skin.frame.mark());
            put(
                skin,
                model,
                base,
                body_main,
                uv,
                0.0,
                tint,
                light,
                body_overlay(m, alpha),
                out,
            );
            if let Some(handle) = dynamic_handle {
                if let (Some(s), Some(mark)) = (skin.as_deref_mut(), mark)
                    && !s.frame.cutout_since(mark.0, handle)
                {
                    s.frame.truncate(mark);
                    *skin = None;
                    draw_scrolled(
                        model,
                        base,
                        body_main,
                        uv,
                        0.0,
                        tint,
                        light,
                        body_overlay(m, alpha),
                        out,
                    );
                }
                let dynamic_layer = if translucent_body(m) || tint >> 24 != 0xFF {
                    crate::gfx::DYNAMIC_TRANSLUCENT_OVERLAY
                } else {
                    crate::gfx::DYNAMIC_OPAQUE_OVERLAY
                };
                let glint_uv = crate::gfx::encode_dynamic_texture_handle(handle);
                for v in &mut out[start..] {
                    v.layer = (v.layer & !0xffff) | dynamic_layer;
                    v.glint_uv = glint_uv;
                }
            }
            // The covered outer parts, flat, under the armour (above): one
            // plain draw of the flat model with only those parts not
            // skipped, at this draw's tint, light and UV. It goes through
            // the CPU path only: the GPU skin path is keyed to the extruded
            // model this draw poses, and a stored-model miss there would
            // mark the whole batched body missed. The emissive overlay
            // below stays the extruded body's, so a covered part gets no
            // glow draw of its own.
            if let (Some(flat), Some(flat_poses)) = (&flat_model, flat_poses) {
                let mut cpu: Option<&mut crate::mobs::skin::Skin> = None;
                put(
                    &mut cpu,
                    flat,
                    base,
                    flat_poses,
                    uv,
                    0.0,
                    tint,
                    light,
                    body_overlay(m, alpha),
                    out,
                );
            }
            if let Some(glow) = drawn.and_then(|(name, _)| emissive_uv(name)) {
                put(
                    skin,
                    model,
                    base,
                    body_main,
                    glow,
                    0.0,
                    tint,
                    FULL_BRIGHT,
                    0,
                    out,
                );
            }
            if !body_textured.is_empty() {
                let mut painted = Poses::pooled();
                for (j, bone) in body_textured.iter().enumerate() {
                    let Some(uv) = bone.uv else { continue };
                    only_painted_by(model, &body_painters, Some(j), body_poses, &mut painted);
                    put(
                        skin,
                        model,
                        base,
                        &painted,
                        uv,
                        0.0,
                        tint,
                        light,
                        body_overlay(m, alpha),
                        out,
                    );
                    if let Some(glow) = bone.glow {
                        put(
                            skin,
                            model,
                            base,
                            &painted,
                            glow,
                            0.0,
                            tint,
                            FULL_BRIGHT,
                            0,
                            out,
                        );
                    }
                }
            }
            // A body below full alpha (`forceTransparent`'s 654311423) blends too, without its
            // back faces (`RenderTypes.entityTranslucentCull`): a camera inside such a body sees
            // nothing of it, and it hides nothing drawn after it.
            let see_through = tint >> 24 != 0xFF;
            if dynamic_handle.is_none() && (translucent_body(m) || see_through) {
                mark_oit(&mut out[start..]);
                if see_through {
                    for vertex in &mut out[start..] {
                        vertex.normal = crate::mesher::cull_back(vertex.normal);
                    }
                }
                if let (Some(skin), Some((first, ..))) = (skin.as_deref_mut(), mark) {
                    for job in &mut skin.frame.jobs[first..] {
                        job.overlay |= crate::gfx::OIT_ENTITY;
                        job.cull |= u32::from(see_through);
                    }
                    if see_through {
                        skin.forget_walk();
                    }
                }
            }
        }
    };
    // The translucent shell writes depth: draw the opaque core before it.
    let shell_last = m.species() == Species::SulfurCube;
    if !shell_last {
        draw_body(out, &mut skin);
    }
    // Reuse this body's arm matrices before a layer replaces the last skin
    // walk. The normal lookup still sees the unhidden pose for a CPU draw,
    // missing body texture or hidden arm.
    if let Some(hands) = hands
        && (m.extra.main_hand_id().is_some() || m.extra.off_hand_id().is_some())
        && custom_body.is_none()
        && m.skin_3d.is_none()
        && m.emote.is_none()
        && (avatar(m)
            || matches!(
                m.species(),
                Species::Zombie
                    | Species::Husk
                    | Species::Drowned
                    | Species::Frostbite
                    | Species::ZombieVillager
                    | Species::Skeleton
                    | Species::Stray
                    | Species::Bogged
                    | Species::Parched
                    | Species::WitherSkeleton
                    | Species::Piglin
                    | Species::PiglinBrute
                    | Species::ZombifiedPiglin
            ))
    {
        for (off, item) in [
            (false, m.extra.main_hand_id()),
            (true, m.extra.off_hand_id()),
        ] {
            if item.is_some() {
                let left = m.main_arm_left() != off;
                hands.0[usize::from(left)] =
                    hand_base(m, model, base, &poses, &[], left, skin.as_deref())
                        .map(|t| posed_hand(m, &s, t, left));
            }
        }
    }
    // The worn armour's layers (and their emissive overlays, full bright).
    for (part, uv, color, layer_overlay, glows) in extra {
        let light = if *glows { FULL_BRIGHT } else { light };
        put(
            &mut skin,
            part,
            base,
            &poses,
            *uv,
            0.0,
            *color,
            light,
            *layer_overlay,
            out,
        );
    }
    // One Poses refilled for every layer (armour draws up to seven): it keeps
    // its maps' capacity. Only borrow from the pool when this mob actually has layers or swirl.
    let mut layer_poses = Option::<anim::PooledPoses>::None;
    let animated_body = custom_body
        .and_then(|c| c.animation.as_ref())
        .map(|_| (model.as_ref(), &*poses));
    let body_keys = [&*model_key, cem_key];
    let shown = shown_equipment();
    let mut foil_slot = None;
    // The armour slot whose first base layer has drawn (the glint's layer).
    let mut armor_base_seen = [false; 6];
    for (i, layer) in all_layers.iter().enumerate() {
        let (custom, part): (Option<&crate::mobs::cem::CemLayer>, &std::sync::Arc<Part>) =
            if custom_body.is_none() && m.skin_3d.is_none() && layer.model == model_key {
                let custom = (!cem.is_empty())
                    .then(|| cem.layer_of(&layer.model, m))
                    .flatten();
                match custom {
                    Some(c) => (Some(c), &c.model),
                    None if body_in_layers => (None, model),
                    None => continue,
                }
            } else {
                match resolve_layer(cem, m, &layer.model) {
                    Some(found) => found,
                    None => continue,
                }
            };
        // `layer.texture` stays the vanilla name (the villager hats below look for its
        // `/type/` folder).
        // A layer that borrows another's `.jem` for its geometry (the cat's collar from `cat`)
        // is an overlay on that model: its bones' own textures aren't its to paint.
        let paints =
            paints_with_jem(&all_layers, i, body_keys) && !custom.is_some_and(|c| c.borrowed);
        let texture = cem_texture(custom.filter(|_| paints), &layer.texture, atlas);
        let Some((drawn, uv)) = sprite(texture).or_else(|| Some((texture, atlas(texture)?))) else {
            continue;
        };
        // VillagerProfessionLayer: the type layer under a profession's full hat draws on
        // `noHatModel`, a model of its own, the others on the parent model.
        let type_hat_shown = if matches!(m.species(), Species::Villager | Species::ZombieVillager)
            && m.extra.villager_type.is_none()
            && let Some((folder, _variant)) = layer
                .texture
                .split_once("/type/")
                .or_else(|| layer.texture.split_once("/baby/"))
        {
            villager_client::type_hat_shown(
                &m.extra.profession,
                folder == "entity/zombie_villager",
                m.extra.variant,
            )
        } else {
            true
        };
        let reuse_body =
            custom.is_none() && custom_body.is_none() && std::sync::Arc::ptr_eq(part, model);
        let active_poses: &Poses = if reuse_body && type_hat_shown {
            // A layer over the body's own model with its hat visible (spider eyes,
            // villager profession/level, collars): reuse body_poses directly with zero copy.
            body_poses
        } else {
            let lp = layer_poses.get_or_insert_with(Poses::pooled);
            if reuse_body {
                lp.copy_from(&poses);
            } else {
                pose_layer(
                    animated_body,
                    &layer.model,
                    part,
                    custom,
                    m,
                    alpha,
                    &s,
                    data,
                    skin.as_deref(),
                    lp,
                );
            }
            if !type_hat_shown {
                lp.visible("head", false);
            }
            &*lp
        };
        let light = if layer.full_bright {
            FULL_BRIGHT
        } else {
            light
        };
        // EquipmentLayerRenderer draws armour with OverlayTexture.NO_OVERLAY: never
        // the hurt tint. The glint (`armor_glint_overlays`) goes on the first
        // base layer when the piece has no trim, and on the trim layer.
        let overlay = match armor_slot(&layer.model) {
            Some(slot) if crate::mobs::gear::enchanted(m, slot) => {
                let trim_visible = layer.worn.is_none_or(|worn_slot| {
                    !shown.hides(worn_slot, mod_api::EquipmentRenderPart::Trim)
                        && crate::mobs::stock_layer_mask::armor_layer_slot(worn_slot)
                            .is_none_or(|aslot| hidden_stock.armor_visibility(aslot).1)
                });
                // A mod's trim no pack has adds no trim layer: the glint stays on the armour.
                let trimmed = crate::mobs::gear::trimmed(m, slot)
                    && (shown_appearance().is_none()
                        || all_layers.iter().any(|l| {
                            armor_slot(&l.model) == Some(slot)
                                && l.texture.starts_with("horizon/trim/")
                                // A trim asked for this frame is in the atlas the next.
                                && atlas(&l.texture).is_some()
                        }));
                let (base, trim) = armor_glint_overlays(true, trimmed && trim_visible);
                if layer.texture.starts_with("horizon/trim/") {
                    trim
                } else if armor_base_seen[slot] {
                    0
                } else {
                    armor_base_seen[slot] = true;
                    base
                }
            }
            Some(_) => 0,
            None => overlay,
        };
        // What it wears, as a mod's `render_worn_equipment` and hidden stock layers let it be drawn.
        let (color, overlay) = match layer.worn {
            Some(slot) => {
                let base_part = mod_api::EquipmentRenderPart::Base;
                // The armour's trim layer ([`humanoid_armor`]) also hides on its own.
                let trim = layer.texture.starts_with("horizon/trim/");
                if trim && shown.hides(slot, mod_api::EquipmentRenderPart::Trim) {
                    continue;
                }
                if let Some(armor_slot) = crate::mobs::stock_layer_mask::armor_layer_slot(slot) {
                    let (show_base, show_trim, show_glint) =
                        hidden_stock.armor_visibility(armor_slot);
                    if trim && !show_trim {
                        continue;
                    }
                    if !trim && !show_base {
                        if overlay == ARMOR_GLINT
                            && foil_slot != Some(slot)
                            && show_glint
                            && !shown.hides(slot, base_part)
                            && !shown.hides(slot, mod_api::EquipmentRenderPart::Glint)
                        {
                            (
                                tinted(layer.color, shown.tint_color(slot)),
                                ARMOR_GLINT_ONLY,
                            )
                        } else {
                            continue;
                        }
                    } else {
                        let overlay = if overlay == ARMOR_GLINT && !show_glint {
                            0
                        } else {
                            overlay
                        };
                        match shown_draw(&shown, slot, base_part, layer.color, overlay) {
                            Some(color_and_overlay) => color_and_overlay,
                            None => continue,
                        }
                    }
                } else {
                    match shown_draw(&shown, slot, base_part, layer.color, overlay) {
                        Some(color_and_overlay) => color_and_overlay,
                        None => continue,
                    }
                }
            }
            None => (layer.color, overlay),
        };
        if matches!(overlay, ARMOR_GLINT | ARMOR_GLINT_ONLY) {
            foil_slot = layer.worn;
        }
        // The `.jem`'s bones with a texture of their own draw in it on the layer the file is
        // for, and not at all on an overlay that keeps its own texture over the model (EMF
        // leaves them out of the layers drawn over the main model).
        let textured = part_textures(custom, &part_uv);
        let mut layer_painters = Vec::new();
        let mut split = Option::<anim::PooledPoses>::None;
        let main_poses: &Poses = if textured.is_empty() {
            active_poses
        } else {
            painters(part, &textured, &mut layer_painters);
            let sp = split.get_or_insert_with(Poses::pooled);
            only_painted_by(part, &layer_painters, None, active_poses, sp);
            &*sp
        };
        let base = layer_base(layer, base);
        let start = out.len();
        let first_job = skin.as_deref().map(|skin| skin.frame.jobs.len());
        put(
            &mut skin,
            part,
            base,
            main_poses,
            uv,
            layer.scroll,
            color,
            light,
            overlay,
            out,
        );
        if overlay != ARMOR_GLINT_ONLY
            && let Some(glow) = emissive_uv(drawn)
        {
            put(
                &mut skin,
                part,
                base,
                main_poses,
                glow,
                layer.scroll,
                color,
                FULL_BRIGHT,
                0,
                out,
            );
        }
        if paints && !textured.is_empty() {
            let mut painted = Poses::pooled();
            for (j, bone) in textured.iter().enumerate() {
                let Some(bone_uv) = bone.uv else { continue };
                only_painted_by(part, &layer_painters, Some(j), active_poses, &mut painted);
                put(
                    &mut skin,
                    part,
                    base,
                    &painted,
                    bone_uv,
                    layer.scroll,
                    color,
                    light,
                    overlay,
                    out,
                );
                if overlay != ARMOR_GLINT_ONLY
                    && let Some(glow) = bone.glow
                {
                    put(
                        &mut skin,
                        part,
                        base,
                        &painted,
                        glow,
                        layer.scroll,
                        color,
                        FULL_BRIGHT,
                        0,
                        out,
                    );
                }
            }
        }
        if translucent_layer(m, layer) {
            mark_oit(&mut out[start..]);
        }
        // The same marks on what the GPU path posed of the layer (only eyes
        // layers get there among the marked ones): the tags in the overlay word,
        // no normal.
        if let (Some(skin), Some(first)) = (skin.as_deref_mut(), first_job) {
            let tagged = translucent_layer(m, layer);
            let eyes = layer.full_bright && m.species() != Species::Warden;
            for job in &mut skin.frame.jobs[first..] {
                if tagged {
                    job.overlay |= crate::gfx::OIT_ENTITY;
                }
                if eyes {
                    job.overlay |= u32::from(EYES_TIER) << 16;
                    job.mode |= crate::gfx::entity_skin::SkinJob::FLAT_MODEL;
                }
            }
        }
        // The eyes render type's glowing eyes also shine in HDR output, at
        // `EYES_TIER` in the overlay's high bits (entity.wgsl hdr_entity_mark).
        if layer.full_bright && m.species() != Species::Warden {
            for vertex in &mut out[start..] {
                vertex.normal = [0; 4];
                vertex.layer |= u32::from(EYES_TIER) << 16;
            }
        }
        // The warden's heart and spots shine too, by how far their layers have faded in.
        if layer.full_bright && m.species() == Species::Warden {
            for vertex in &mut out[start..] {
                vertex.layer |= u32::from(EYES_TIER) << 16;
            }
        }
    }
    if armor_only {
        return;
    }
    // EnergySwirlLayer: the armour model, additive, scrolling over the sprite.
    if let Some((model, texture, x_offset)) = energy_swirl(m, s.age)
        && let Some((custom, part)) = resolve_layer(cem, m, model)
        && let Some((_, [u0, v0, u1, v1])) = {
            let texture = cem_texture(custom, texture, atlas);
            sprite(texture).or_else(|| Some((texture, atlas(texture)?)))
        }
    {
        let lp = layer_poses.get_or_insert_with(Poses::pooled);
        pose_layer(
            None,
            model,
            part,
            custom,
            m,
            alpha,
            &s,
            data,
            skin.as_deref(),
            lp,
        );
        // `RenderTypes.energySwirl`'s texture offset, as the sprite-local UV.
        let (du, dv) = (x_offset % 1.0, s.age * 0.01 % 1.0);
        let start = out.len();
        draw(
            part,
            base,
            lp,
            [du, dv, 1.0 + du, 1.0 + dv],
            crate::breaking::stage_light([u1 - u0, v1 - v0]),
            crate::breaking::stage_light([u0, v0]),
            crate::gfx::ENERGY_SWIRL_OVERLAY,
            out,
        );
        // No lighting: the colour bytes carry the sprite's size (fs_energy_swirl).
        for vertex in &mut out[start..] {
            vertex.normal = [0; 4];
        }
    }
    if shell_last {
        draw_body(out, &mut skin);
    }
}
/// `EnergySwirlLayer`'s model, texture and `xOffset(t)` for a charged creeper
/// (`CreeperPowerLayer`) or a powered wither (`WitherArmorLayer`); `t` is `ageInTicks`.
pub(super) fn energy_swirl(m: &Mob, t: f32) -> Option<(&'static str, &'static str, f32)> {
    match m.species() {
        Species::Creeper if m.extra.charged => {
            Some(("creeper#armor", "entity/creeper/creeper_armor", t * 0.01))
        }
        Species::Wither if crate::mobs::wither::powered(m) => Some((
            "wither#armor",
            "entity/wither/wither_armor",
            (t * 0.02).mcos() * 3.0,
        )),
        _ => None,
    }
}
/// The equipment slot of a `HumanoidArmorLayer` model (`zombie#helmet`).
pub(super) fn armor_slot(model: &str) -> Option<usize> {
    Some(match model.rsplit('#').next()? {
        "helmet" => crate::mobs::gear::HEAD,
        "chestplate" => crate::mobs::gear::CHEST,
        "leggings" => crate::mobs::gear::LEGS,
        "boots" => crate::mobs::gear::FEET,
        _ => return None,
    })
}
/// Render with a fixed texture rect (the earlier API).
pub fn render_single(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    uv: [f32; 4],
    light: u32,
    out: &mut Vec<Vertex>,
) {
    let base = base_transform(m, alpha, camera);
    let overlay = body_overlay(m, alpha);
    let s = anim::state(m, alpha);
    let model = m.kind.model.clone();
    let mut poses = Poses::new(&model);
    anim::setup(m, &s, &mut poses, &std::collections::HashMap::new());
    draw(&model, base, &poses, uv, 0xFFFF_FFFF, light, overlay, out);
}
