use super::*;

impl BlockEntityRenderer {
    /// One block entity at `pos` drawn under `base` with the given packed light
    /// (the parity fixture's entry point).
    pub fn render_block(
        &self,
        scene: &Scene,
        pos: [i32; 3],
        state: u32,
        base: Mat4,
        packed: u8,
        out: &mut Vec<Vertex>,
    ) {
        let kind = self.kind(state);
        let lights = diffuse_lights(scene.nether);
        let shapes = self.shapes();
        self.render_one(
            &shapes, scene, pos, kind, base, packed, lights, false, false, out,
        );
    }
    /// `TheEndGatewayBlockEntity.shouldRenderFace` for each face of the gateway
    /// at `pos`: the faces its portal is drawn on.
    pub fn gateway_faces(
        &self,
        world: &World,
        state: BlockStateId,
        pos: [i32; 3],
    ) -> Vec<Direction> {
        Direction::ALL
            .into_iter()
            .filter(|&d| {
                let [dx, dy, dz] = d.normal();
                let neighbor = world.block(pos[0] + dx, pos[1] + dy, pos[2] + dz);
                self.visibility.as_ref().is_none_or(|v| {
                    v.lock()
                        .map(|mut v| {
                            v.should_render_face(state, neighbor, d, true)
                                .unwrap_or(true)
                        })
                        .unwrap_or(true)
                })
            })
            .collect()
    }
    /// Whether this block state has a block-entity renderer here.
    pub fn renders(&self, state: u32) -> bool {
        !matches!(self.kind(state), Kind::None)
    }
    /// `submitCrumblingOverlay` of ChestRenderer.submit, BannerRenderer.submit,
    /// SkullBlockRenderer.submitSkull, ShulkerBoxRenderer.submit,
    /// BellRenderer.submit, LecternRenderer.submit (the book),
    /// CopperGolemStatueBlockRenderer.submit, ConduitRenderer.submit (the shell
    /// or cage) and EnchantTableRenderer.submit (the book): the model drawn
    /// again under the destroy stage.
    pub fn render_breaking(
        &self,
        scene: &Scene,
        pos: [i32; 3],
        state: u32,
        stage: crate::breaking::CrackSprite,
        out: &mut Vec<Vertex>,
    ) {
        if scene
            .submission_for(state)
            .is_some_and(|draw| !draw.draws_crack(pos))
        {
            return;
        }
        if !matches!(
            self.kind(state),
            Kind::Banner { .. }
                | Kind::Chest { .. }
                | Kind::Skull { .. }
                | Kind::Shulker { .. }
                | Kind::Bell
                | Kind::Lectern { .. }
                | Kind::CopperGolem { .. }
                | Kind::Conduit
                | Kind::EnchantingTable
        ) {
            return;
        }
        let origin = camera_relative(pos, scene.camera);
        let start = out.len();
        let shapes = self.shapes();
        self.render_one(
            &shapes,
            scene,
            pos,
            self.kind(state),
            Mat4::from_translation(origin),
            0xff,
            diffuse_lights(scene.nether),
            true,
            false,
            out,
        );
        entity_geometry(&mut out[start..], origin, stage);
    }
    /// `ChestRenderer.extractRenderState`'s openness for the chest of `state`
    /// at `pos`: `ChestBlock.combine` (`DoubleBlockCombiner.combineWithNeigbour`)
    /// pairs a double half with its neighbour only when that is the same
    /// block, the other half and faces the same way; `opennessCombiner` then
    /// takes the more open of both. Also returns the paired half's position.
    /// `lid` is `getOpenNess(partial)` at a position; non-chests give 0.
    pub fn chest_openness_of(
        &self,
        pos: [i32; 3],
        state: u32,
        block_at: &dyn Fn([i32; 3]) -> u32,
        lid: &dyn Fn([i32; 3]) -> f32,
    ) -> (f32, Option<[i32; 3]>) {
        self.chest_openness(pos, self.kind(state), block_at, lid)
    }
    pub(super) fn drawn_chest_openness(
        &self,
        scene: &Scene,
        pos: [i32; 3],
        kind: &Kind,
    ) -> (f32, Option<[i32; 3]>) {
        // A ghost lid is closed. A real half still uses its server pair's events, even if
        // a ghost covers the half that received the event.
        let lid = if scene.world.ghost_at(pos).is_some() {
            &|_| 0.0
        } else {
            scene.lid
        };
        self.chest_openness(pos, kind, &|p| scene.world.block(p[0], p[1], p[2]).0, lid)
    }
    pub(super) fn chest_openness(
        &self,
        pos: [i32; 3],
        kind: &Kind,
        block_at: &dyn Fn([i32; 3]) -> u32,
        lid: &dyn Fn([i32; 3]) -> f32,
    ) -> (f32, Option<[i32; 3]>) {
        let Kind::Chest {
            block,
            content,
            part,
            y_rot,
            double_with,
            ..
        } = kind
        else {
            return (0.0, None);
        };
        if pos == STANDALONE_POS {
            return (0.0, None);
        }
        let open = lid(pos);
        let Some(d) = double_with else {
            return (open, None);
        };
        let other = [pos[0] + d[0], pos[1] + d[1], pos[2] + d[2]];
        match self.kind(block_at(other)) {
            Kind::Chest {
                block: other_block,
                content: other_content,
                part: other_part,
                y_rot: other_y_rot,
                ..
            } if other_block == block
                && other_content == content
                && *other_part != ChestPart::Single
                && other_part != part
                && other_y_rot == y_rot =>
            {
                let other_open = lid(other);
                // The right half is the first.
                let open = if *part == ChestPart::Right {
                    block_entity_anim::combined_openness(open, Some(other_open))
                } else {
                    block_entity_anim::combined_openness(other_open, Some(open))
                };
                (open, Some(other))
            }
            _ => (open, None),
        }
    }
    /// The special model of `state` under `base` for a display or minecart.
    pub fn render_state(
        &self,
        scene: &Scene,
        state: u32,
        base: Mat4,
        packed: u8,
        out: &mut Vec<Vertex>,
    ) {
        let kind = self.kind(state);
        // EndCubeSpecialRenderer submits all six faces for the model and its outline.
        let portal = match kind {
            Kind::EndPortal => Some((end_portal_transform(base), END_PORTAL_LAYER)),
            Kind::EndGateway { .. } => Some((base, END_GATEWAY_LAYER)),
            _ => None,
        };
        if let Some((matrix, layer)) = portal {
            let first = out.len();
            portal_cube(matrix, &Direction::ALL, layer, out);
            if let Some(font) = scene.font {
                // The portal shader projects its textures, but the outline samples atlas alpha.
                let white = font.white();
                let uv = [(white.u0 + white.u1) * 0.5, (white.v0 + white.v1) * 0.5];
                for v in &mut out[first..] {
                    v.uv = uv;
                }
            }
            return;
        }
        if !matches!(kind, Kind::None) {
            let lights = diffuse_lights(scene.nether);
            let shapes = self.shapes();
            self.render_one(
                &shapes,
                scene,
                STANDALONE_POS,
                kind,
                base,
                packed,
                lights,
                false,
                false,
                out,
            );
        }
    }
    pub(super) fn render_one(
        &self,
        shapes: &BlockEntityShapes,
        scene: &Scene,
        pos: [i32; 3],
        kind: &Kind,
        base: Mat4,
        packed: u8,
        lights: (Vec3, Vec3),
        crumbling: bool,
        world_aligned: bool,
        out: &mut Vec<Vertex>,
    ) {
        let sprite = |name: &str| scene.sprites.get(name).copied();
        let paint = |name: &str, tint: u32, packed: u8| {
            let rect = if crumbling {
                Some(Rect {
                    u0: 0.0,
                    v0: 0.0,
                    u1: 1.0,
                    v1: 1.0,
                    w: 16,
                    h: 16,
                })
            } else {
                sprite(name)
            };
            rect.map(|s| Paint {
                sprite: s,
                tint,
                light: vertex_light(packed),
                lights,
                glow: (!crumbling)
                    .then(|| scene.emissive.overlay(name).and_then(sprite))
                    .flatten(),
            })
        };
        let none = |_: &str, _: &mut [f32; 9]| {};
        match kind {
            Kind::None => {}
            Kind::Sign {
                hanging,
                wall,
                angle,
            } => {
                let Some(data) = (scene.sign)(pos) else {
                    return;
                };
                let s = Vec3::new(1.0, -1.0, 1.0);
                for (front, text) in [(true, &data.front), (false, &data.back)] {
                    if text.is_empty() {
                        continue;
                    }
                    let mut m = base;
                    if *hanging {
                        // HangingSignRenderer.textTransformation.
                        m *= Mat4::from_translation(Vec3::new(0.5, 0.9375, 0.5))
                            * Mat4::from_rotation_y((-angle).to_radians())
                            * Mat4::from_translation(Vec3::new(0.0, -0.3125, 0.0));
                        if !front {
                            m *= Mat4::from_rotation_y(PI);
                        }
                        m *= Mat4::from_translation(Vec3::new(0.0, -0.32, 0.073))
                            * Mat4::from_scale(s * 0.014_062_5);
                    } else {
                        // StandingSignRenderer.textTransformation.
                        m *= Mat4::from_translation(Vec3::splat(0.5))
                            * Mat4::from_rotation_y((-angle).to_radians());
                        if *wall {
                            m *= Mat4::from_translation(Vec3::new(0.0, -0.3125, -0.4375));
                        }
                        if !front {
                            m *= Mat4::from_rotation_y(PI);
                        }
                        m *= Mat4::from_translation(Vec3::new(0.0, 1.0 / 3.0, 0.046_666_667))
                            * Mat4::from_scale(s * 0.010_416_667);
                    }
                    let near = sign_text_near(scene, pos);
                    let calls = sign_text_calls(scene, data, text, m, packed, near);
                    match scene.texts {
                        Some(sink) => sink.borrow_mut().extend(calls),
                        None => calls.iter().for_each(|c| draw_text(scene, c, out)),
                    }
                }
            }
            Kind::Chest {
                block,
                texture,
                part,
                y_rot,
                ..
            } => {
                // ChestRenderer.getChestMaterial: normal and trapped chests use the christmas
                // sprites on 24-26 December. Copper and ender chests keep theirs.
                let texture = if matches!(block.as_str(), "chest" | "trapped_chest")
                    && extended_christmas()
                {
                    match part {
                        ChestPart::Single => "entity/chest/christmas",
                        ChestPart::Left => "entity/chest/christmas_left",
                        ChestPart::Right => "entity/chest/christmas_right",
                    }
                } else {
                    *texture
                };
                // Trapped and ender chests have models of their own when a `.jem` reshapes
                // them; copper chests have no CEM name and draw vanilla's chest.
                let shapes: &BlockEntityShapes =
                    if matches!(block.as_str(), "chest" | "trapped_chest" | "ender_chest") {
                        shapes
                    } else {
                        &self.vanilla
                    };
                let (own, chest) = match (block.as_str(), part) {
                    ("trapped_chest", ChestPart::Single) => ("trapped_chest", "chest"),
                    ("trapped_chest", ChestPart::Left) => {
                        ("trapped_chest_left", "double_chest_left")
                    }
                    ("trapped_chest", ChestPart::Right) => {
                        ("trapped_chest_right", "double_chest_right")
                    }
                    ("ender_chest", _) => ("ender_chest", "chest"),
                    (_, ChestPart::Single) => ("chest", "chest"),
                    (_, ChestPart::Left) => ("double_chest_left", "double_chest_left"),
                    (_, ChestPart::Right) => ("double_chest_right", "double_chest_right"),
                };
                let key = if shapes.models.contains_key(own) {
                    own
                } else {
                    chest
                };
                let texture = shapes.texture(key, texture, scene.sprites);
                let Some(model) = shapes.models.get(key) else {
                    return;
                };
                let (open, other) = self.drawn_chest_openness(scene, pos, kind);
                // BrightnessCombiner: the brighter of both halves, per channel.
                let mut packed = packed;
                if let Some(other) = other {
                    let l = scene.world.light(other[0], other[1], other[2]);
                    packed = (packed >> 4).max(l >> 4) << 4 | (packed & 15).max(l & 15);
                }
                if world_aligned && open == 0.0 {
                    if let (Some(paint), Some(closed)) = (
                        paint(texture, 0xFFFFFF, packed),
                        shapes.closed_chests.get(key),
                    ) {
                        let vertices = &closed[usize::from(scene.nether)][*y_rot as usize / 90];
                        let origin = base.w_axis.truncate();
                        let passes = std::iter::once((paint.sprite, paint.light))
                            .chain(paint.glow.map(|g| (g, FULL_BRIGHT)));
                        for (r, light) in passes {
                            out.extend(vertices.iter().map(|v| Vertex {
                                pos: (Vec3::from_array(v.pos) + origin).to_array(),
                                uv: [
                                    r.u0 + (r.u1 - r.u0) * v.uv[0],
                                    r.v0 + (r.v1 - r.v0) * v.uv[1],
                                ],
                                light,
                                ..*v
                            }));
                        }
                    }
                    return;
                }
                let m = base
                    * around(
                        Mat4::from_rotation_y((-y_rot).to_radians()),
                        Vec3::new(0.5, 0.0, 0.5),
                    );
                let lid = block_entity_anim::chest_lid_x_rot(open);
                let adjust = move |name: &str, p: &mut [f32; 9]| {
                    if name == "lid" || name == "lock" {
                        p[3] = lid;
                    }
                };
                if let Some(paint) = paint(texture, 0xFFFFFF, packed) {
                    draw_part(model, "root", m, &adjust, paint, out);
                }
            }
            Kind::Shulker { texture, facing } => {
                let (Some(model), Some(paint)) = (
                    shapes.models.get("shulker_box"),
                    paint(
                        shapes.texture("shulker_box", texture, scene.sprites),
                        0xFFFFFF,
                        packed,
                    ),
                ) else {
                    return;
                };
                // ShulkerBoxModel.setupAnim(getProgress(partial)): the lid rises and turns.
                let (progress, old) = (scene.anim)(pos, AnimKind::Shulker).shulker;
                let progress = old + scene.partial * (progress - old);
                if world_aligned
                    && !crumbling
                    && progress == 0.0
                    && lights == diffuse_lights(scene.nether)
                    && let Some(closed) = &shapes.closed_shulkers
                {
                    let vertices = &closed[usize::from(scene.nether)][shulker_facing_index(facing)];
                    let origin = base.w_axis.truncate();
                    let r = paint.sprite;
                    let du = r.u1 - r.u0;
                    let dv = r.v1 - r.v0;
                    if let Some(g) = paint.glow {
                        let gdu = g.u1 - g.u0;
                        let gdv = g.v1 - g.v0;
                        out.reserve(vertices.len() * 2);
                        for quad in vertices.as_chunks::<4>().0 {
                            for v in quad {
                                out.push(Vertex {
                                    pos: (Vec3::from_array(v.pos) + origin).to_array(),
                                    uv: [r.u0 + du * v.uv[0], r.v0 + dv * v.uv[1]],
                                    light: paint.light,
                                    ..*v
                                });
                            }
                            for v in quad {
                                out.push(Vertex {
                                    pos: (Vec3::from_array(v.pos) + origin).to_array(),
                                    uv: [g.u0 + gdu * v.uv[0], g.v0 + gdv * v.uv[1]],
                                    light: FULL_BRIGHT,
                                    ..*v
                                });
                            }
                        }
                    } else {
                        out.reserve(vertices.len());
                        out.extend(vertices.iter().map(|v| Vertex {
                            pos: (Vec3::from_array(v.pos) + origin).to_array(),
                            uv: [r.u0 + du * v.uv[0], r.v0 + dv * v.uv[1]],
                            light: paint.light,
                            ..*v
                        }));
                    }
                    return;
                }
                let m = base
                    * Mat4::from_translation(Vec3::splat(0.5))
                    * Mat4::from_scale(Vec3::splat(0.9995))
                    * Mat4::from_quat(direction_rotation(facing))
                    * Mat4::from_scale(Vec3::new(1.0, -1.0, -1.0))
                    * Mat4::from_translation(Vec3::new(0.0, -1.0, 0.0));
                let lid = move |name: &str, p: &mut [f32; 9]| {
                    if name == "lid" {
                        p[0] = 0.0;
                        p[1] = 24.0 - progress * 0.5 * 16.0;
                        p[2] = 0.0;
                        p[4] = 270.0 * progress * (PI / 180.0);
                    }
                };
                draw_part(model, "root", m, &lid, paint, out);
            }
            Kind::Banner { .. } => {
                self.render_banner(
                    shapes, scene, pos, kind, base, packed, lights, crumbling, false, out, None,
                );
            }
            Kind::Skull {
                kind,
                wall,
                segment,
                ..
            } => {
                let (model, texture) = match kind {
                    SkullType::Skeleton => ("skeleton_skull", "entity/skeleton/skeleton"),
                    SkullType::WitherSkeleton => {
                        ("wither_skeleton_skull", "entity/skeleton/wither_skeleton")
                    }
                    SkullType::Zombie => ("zombie_head", "entity/zombie/zombie"),
                    SkullType::Creeper => ("creeper_head", "entity/creeper/creeper"),
                    SkullType::Dragon => ("dragon_skull", "entity/enderdragon/dragon"),
                    SkullType::Piglin => ("piglin_head", "entity/piglin/piglin"),
                    SkullType::Player => ("player_head", "entity/player/slim/steve"),
                };
                // SkullBlockRenderer.getRenderType: the profile's skin when it
                // resolves, `SKIN_BY_TYPE` (steve) otherwise.
                let skin = if *kind == SkullType::Player {
                    (scene.skull)(pos)
                } else {
                    None
                };
                let has_profile = skin.is_some();
                // A `.jem` texture stands in for the default skin, not a profile's.
                let texture = skin
                    .as_deref()
                    .unwrap_or_else(|| shapes.texture(model, texture, scene.sprites));
                let (Some(model), Some(paint)) =
                    (shapes.models.get(model), paint(texture, 0xFFFFFF, packed))
                else {
                    return;
                };
                let m = match wall {
                    Some(facing) => {
                        let s = step(facing);
                        base * Mat4::from_translation(Vec3::new(
                            0.5 - s[0] as f32 * 0.25,
                            0.25,
                            0.5 - s[2] as f32 * 0.25,
                        )) * Mat4::from_rotation_y((-y_rot(opposite(facing))).to_radians())
                            * Mat4::from_scale(Vec3::new(-1.0, -1.0, 1.0))
                    }
                    None => {
                        base * Mat4::from_translation(Vec3::new(0.5, 0.0, 0.5))
                            * Mat4::from_rotation_y((-(f32::from(*segment) * 22.5)).to_radians())
                            * Mat4::from_scale(Vec3::new(-1.0, -1.0, 1.0))
                    }
                };
                // SkullBlockEntity.getAnimation: the dragon jaw and piglin ears
                // (DragonHeadModel / PiglinHeadModel use double-precision Math).
                let (animating, count) = (scene.anim)(pos, AnimKind::Skull).skull;
                let t = count as f32 + if animating { scene.partial } else { 0.0 };
                let anim = move |name: &str, p: &mut [f32; 9]| match name {
                    "jaw" => p[3] = (f64::from(t * PI * 0.2).sin() + 1.0) as f32 * 0.2,
                    "left_ear" => {
                        p[5] = -((f64::from(t * PI * 0.2 * 1.2).cos() + 2.5) as f32) * 0.2;
                    }
                    "right_ear" => p[5] = (f64::from(t * PI * 0.2).cos() + 2.5) as f32 * 0.2,
                    _ => {}
                };
                let start = out.len();
                draw_part(model, "root", m, &anim, paint, out);
                // `SkullBlockRenderer.resolveSkullRenderType`: a head with a profile takes
                // the player skin's `entityTranslucent` render type.
                if has_profile {
                    mark_oit(&mut out[start..]);
                }
            }
            Kind::Bell => {
                let (Some(model), Some(paint)) = (
                    shapes.models.get("bell"),
                    paint(
                        shapes.texture("bell", "entity/bell/bell_body", scene.sprites),
                        0xFFFFFF,
                        packed,
                    ),
                ) else {
                    return;
                };
                // BellModel.setupAnim(State(ticks + partial, shakeDirection)).
                let a = (scene.anim)(pos, AnimKind::Bell);
                let ticks = a.bell_ticks as f32 + scene.partial;
                let (mut x_rot, mut z_rot) = (0.0, 0.0);
                if let Some(dir) = a.bell_shake {
                    let base_rot = (ticks / PI).msin() / (4.0 + ticks / 3.0);
                    match dir {
                        "north" => x_rot = -base_rot,
                        "south" => x_rot = base_rot,
                        "east" => z_rot = -base_rot,
                        "west" => z_rot = base_rot,
                        _ => {}
                    }
                }
                let shake = move |name: &str, p: &mut [f32; 9]| {
                    if name == "bell_body" {
                        p[3] = x_rot;
                        p[5] = z_rot;
                    }
                };
                draw_part(model, "root", base, &shake, paint, out);
            }
            Kind::DecoratedPot { y_rot } => {
                let (Some(base_model), Some(sides)) = (
                    shapes.models.get("decorated_pot_base"),
                    shapes.models.get("decorated_pot_sides"),
                ) else {
                    return;
                };
                let a = (scene.anim)(pos, AnimKind::DecoratedPot);
                let mut m = base
                    * around(
                        Mat4::from_rotation_y((180.0 - y_rot).to_radians()),
                        Vec3::splat(0.5),
                    );
                // DecoratedPotRenderer.submit: the wobble tilts around the base centre.
                let pivot = Vec3::new(0.5, 0.0, 0.5);
                if let Some((positive, progress)) = a.wobble
                    && (0.0..=1.0).contains(&progress)
                {
                    if positive {
                        let delta = progress * (PI * 2.0);
                        let tilt_x = 1.5 * (delta.mcos() + 0.5) * (delta / 2.0).msin();
                        m *= around(Mat4::from_rotation_x(tilt_x * 0.015_625), pivot);
                        let tilt_z = delta.msin();
                        m *= around(Mat4::from_rotation_z(tilt_z * 0.015_625), pivot);
                    } else {
                        let turn = (progress * 3.0 * PI).msin() * 0.125;
                        let decay = 1.0 - progress;
                        m *= around(Mat4::from_rotation_y(turn * decay), pivot);
                    }
                }
                let first = out.len();
                let pot_base = "entity/decorated_pot/decorated_pot_base";
                let pot_base = shapes.texture("decorated_pot_base", pot_base, scene.sprites);
                if let Some(paint) = paint(pot_base, 0xFFFFFF, packed) {
                    draw_part(base_model, "root", m, &none, paint, out);
                }
                // PotDecorations (back, left, right, front); items without a pattern use the blank
                // side (a `.jem`'s texture, if any).
                let blank = "entity/decorated_pot/decorated_pot_side";
                let blank = shapes.texture("decorated_pot_sides", blank, scene.sprites);
                let patterns = self
                    .pot_patterns
                    .read()
                    .unwrap_or_else(PoisonError::into_inner);
                for (side, item) in ["back", "left", "right", "front"].iter().zip(&a.sherds) {
                    let texture = item
                        .as_ref()
                        .and_then(|i| patterns.get(i))
                        .map_or(blank, String::as_str);
                    if let (Some(part), Some(paint)) =
                        (sides.child(side), paint(texture, 0xFFFFFF, packed))
                    {
                        draw_part(part, side, m, &none, paint, out);
                    }
                }
                // `DecoratedPotRenderer` submits every part with `entitySolid`, which culls
                // back faces: the flat `top` and `bottom` planes show one side each (#15322).
                for vertex in &mut out[first..] {
                    vertex.normal = cull_back(vertex.normal);
                }
            }
            Kind::EndPortal => {
                // TheEndPortalBlockEntity.shouldRenderFace keeps the two Y faces.
                portal_cube(
                    end_portal_transform(base),
                    &[Direction::Down, Direction::Up],
                    END_PORTAL_LAYER,
                    out,
                );
            }
            Kind::EndGateway { state } => {
                let anim = (scene.anim)(pos, AnimKind::Gateway);
                let b = gateway_beam(anim.gateway, scene.partial, scene.max_y, scene.game_time);
                if b.height > 0
                    && let Some(s) = sprite("entity/end_portal/end_gateway_beam")
                {
                    beam(
                        base,
                        BeamShape {
                            scale: b.scale,
                            time: b.animation_time,
                            start: -b.height,
                            height: b.height * 2,
                            color: b.color,
                            solid_radius: 0.15,
                            glow_radius: 0.175,
                        },
                        s,
                        out,
                    );
                }
                // AbstractEndPortalRenderer.extractRenderState.
                let faces = self.gateway_faces(scene.world, BlockStateId(*state), pos);
                portal_cube(base, &faces, END_GATEWAY_LAYER, out);
            }
            Kind::Conduit => {
                // HDR output: the conduit shines, not its crumbling overlay.
                let start = out.len();
                let shine = |out: &mut Vec<Vertex>| {
                    if !crumbling {
                        for v in &mut out[start..] {
                            v.layer |= u32::from(crate::mesher::BRIGHT) << 16;
                        }
                    }
                };
                let (ticks, active, hunting, raw_rotation) =
                    (scene.anim)(pos, AnimKind::Conduit).conduit;
                // ConduitRenderer.extractRenderState.
                let rotation = (raw_rotation + if active { scene.partial } else { 0.0 }) * -0.0375;
                let tex = |key: &str, name: &str| {
                    paint(shapes.texture(key, name, scene.sprites), 0xFFFFFF, packed)
                };
                if !active {
                    let (Some(model), Some(paint)) = (
                        shapes.models.get("conduit_shell"),
                        tex("conduit_shell", "entity/conduit/base"),
                    ) else {
                        return;
                    };
                    let m = base
                        * Mat4::from_translation(Vec3::splat(0.5))
                        * Mat4::from_rotation_y(rotation.to_radians());
                    draw_part(model, "root", m, &none, paint, out);
                    shine(out);
                    return;
                }
                let anim_time = ticks as f32 + scene.partial;
                let phase = ticks / 66 % 3;
                let degrees = rotation * (180.0 / PI);
                let hh = (anim_time * 0.1).msin() / 2.0 + 0.5;
                let hh = hh * hh + hh;
                let lift = Vec3::new(0.5, 0.3 + hh * 0.2, 0.5);
                if let (Some(model), Some(paint)) = (
                    shapes.models.get("conduit_cage"),
                    tex("conduit_cage", "entity/conduit/cage"),
                ) {
                    let axis = Vec3::new(0.5, 1.0, 0.5).normalize();
                    let m = base
                        * Mat4::from_translation(lift)
                        * Mat4::from_quat(Quat::from_axis_angle(axis, degrees * (PI / 180.0)));
                    draw_part(model, "root", m, &none, paint, out);
                }
                // The crumbling overlay covers the shell and the cage only.
                if crumbling {
                    return;
                }
                let wind = if phase == 1 {
                    "entity/conduit/wind_vertical"
                } else {
                    "entity/conduit/wind"
                };
                if let (Some(model), Some(paint)) =
                    (shapes.models.get("conduit_wind"), tex("conduit_wind", wind))
                {
                    let turn = match phase {
                        1 => Mat4::from_rotation_x(PI / 2.0),
                        2 => Mat4::from_rotation_z(PI / 2.0),
                        _ => Mat4::IDENTITY,
                    };
                    let center = base * Mat4::from_translation(Vec3::splat(0.5));
                    draw_part(model, "root", center * turn, &none, paint, out);
                    let inner = center
                        * Mat4::from_scale(Vec3::splat(0.875))
                        * Mat4::from_quat(Quat::from_euler(glam::EulerRot::XYZ, PI, 0.0, PI));
                    draw_part(model, "root", inner, &none, paint, out);
                }
                let eye = if hunting {
                    "entity/conduit/open_eye"
                } else {
                    "entity/conduit/closed_eye"
                };
                if let (Some(model), Some(paint)) =
                    (shapes.models.get("conduit_eye"), tex("conduit_eye", eye))
                {
                    let m = base
                        * Mat4::from_translation(lift)
                        * Mat4::from_scale(Vec3::splat(0.5))
                        * Mat4::from_quat(scene.orientation)
                        * Mat4::from_quat(Quat::from_rotation_z(PI) * Quat::from_rotation_y(PI))
                        * Mat4::from_scale(Vec3::splat(1.333_333_4));
                    draw_part(model, "root", m, &none, paint, out);
                }
                shine(out);
            }
            Kind::EnchantingTable => {
                let book = "entity/enchantment/enchanting_table_book";
                let (Some(model), Some(paint)) = (
                    shapes.models.get("book"),
                    paint(
                        shapes.texture("book", book, scene.sprites),
                        0xFFFFFF,
                        packed,
                    ),
                ) else {
                    return;
                };
                // EnchantTableRenderer.extractRenderState and submit.
                let b = (scene.anim)(pos, AnimKind::Book).book.render(scene.partial);
                let m = base
                    * Mat4::from_translation(Vec3::new(0.5, 0.75, 0.5))
                    * Mat4::from_translation(Vec3::new(
                        0.0,
                        0.1 + (b.time * 0.1).msin() * 0.01,
                        0.0,
                    ))
                    * Mat4::from_rotation_y(-b.y_rot)
                    * Mat4::from_rotation_z(80f32.to_radians());
                let (openness, ff1, ff2) = (b.openness, b.page_flip1, b.page_flip2);
                draw_part(model, "root", m, &book_pose(openness, ff1, ff2), paint, out);
            }
            Kind::Lectern { y_rot } => {
                // Its own `.jem`'s book, else the enchanting table's.
                let key = if shapes.models.contains_key("lectern_book") {
                    "lectern_book"
                } else {
                    "book"
                };
                let book = "entity/enchantment/enchanting_table_book";
                let (Some(model), Some(paint)) = (
                    shapes.models.get(key),
                    paint(shapes.texture(key, book, scene.sprites), 0xFFFFFF, packed),
                ) else {
                    return;
                };
                let m = base
                    * Mat4::from_translation(Vec3::new(0.5, 1.0625, 0.5))
                    * Mat4::from_rotation_y((-y_rot).to_radians())
                    * Mat4::from_rotation_z(67.5f32.to_radians())
                    * Mat4::from_translation(Vec3::new(0.0, -0.125, 0.0));
                // LecternRenderer.BOOK_STATE = forAnimation(0, 0.1, 0.9, 1.2).
                draw_part(
                    model,
                    "root",
                    m,
                    &book_pose(1.25 * 1.2, 0.1, 0.9),
                    paint,
                    out,
                );
            }
            Kind::CopperGolem {
                texture,
                pose,
                facing,
            } => {
                let key = match *pose {
                    "running" => "copper_golem_running",
                    "sitting" => "copper_golem_sitting",
                    "star" => "copper_golem_star",
                    _ => "copper_golem",
                };
                let (Some(model), Some(paint)) =
                    (shapes.models.get(key), paint(texture, 0xFFFFFF, packed))
                else {
                    return;
                };
                let m = base
                    * Mat4::from_translation(Vec3::new(0.5, 0.0, 0.5))
                    * Mat4::from_rotation_y((-y_rot(opposite(facing))).to_radians());
                // CopperGolemStatueModel.setupAnim: root.y = 0, root.zRot = PI.
                let statue = |name: &str, p: &mut [f32; 9]| {
                    if name == "root" {
                        p[1] = 0.0;
                        p[5] = PI;
                    }
                };
                draw_part(model, "root", m, &statue, paint, out);
            }
        }
    }
    pub(super) fn banner_parts<'a>(
        shapes: &'a BlockEntityShapes,
        kind: &Kind,
        base: Mat4,
    ) -> Option<(
        &'a ModelPart,
        &'a ModelPart,
        Mat4,
        &'static str,
        &'static str,
    )> {
        let Kind::Banner { wall, angle, .. } = kind else {
            return None;
        };
        let (main_key, flag_key) = if *wall {
            ("wall_banner", "wall_banner_flag")
        } else {
            ("standing_banner", "standing_banner_flag")
        };
        let (main, flag) = (shapes.models.get(main_key)?, shapes.models.get(flag_key)?);
        let transform = base
            * Mat4::from_translation(Vec3::new(0.5, 0.0, 0.5))
            * Mat4::from_rotation_y((-angle).to_radians())
            * Mat4::from_scale(Vec3::new(2.0 / 3.0, -2.0 / 3.0, -2.0 / 3.0));
        Some((main, flag, transform, main_key, flag_key))
    }
    pub(super) fn render_banner_pole(
        &self,
        shapes: &BlockEntityShapes,
        scene: &Scene,
        kind: &Kind,
        base: Mat4,
        packed: u8,
        lights: (Vec3, Vec3),
        out: &mut Vec<Vertex>,
    ) {
        let Some((main, _, transform, main_key, _)) = Self::banner_parts(shapes, kind, base) else {
            return;
        };
        let texture = shapes.texture(main_key, "entity/banner/banner_base", scene.sprites);
        let Some(sprite) = scene.sprites.get(texture).copied() else {
            return;
        };
        let paint = Paint {
            sprite,
            tint: 0xFFFFFF,
            light: vertex_light(packed),
            lights,
            glow: scene
                .emissive
                .overlay(texture)
                .and_then(|name| scene.sprites.get(name).copied()),
        };
        let none = |_: &str, _: &mut [f32; 9]| {};
        draw_part(main, "root", transform, &none, paint, out);
    }
    pub(super) fn render_banner(
        &self,
        shapes: &BlockEntityShapes,
        scene: &Scene,
        pos: [i32; 3],
        kind: &Kind,
        base: Mat4,
        packed: u8,
        lights: (Vec3, Vec3),
        crumbling: bool,
        skip_pole: bool,
        out: &mut Vec<Vertex>,
        mut banners: Option<&mut BannerDraws<'_>>,
    ) -> bool {
        let Kind::Banner { color, wall, .. } = kind else {
            return false;
        };
        let Some((main, flag, transform, main_key, flag_key)) =
            Self::banner_parts(shapes, kind, base)
        else {
            return false;
        };
        let phase = if pos == STANDALONE_POS {
            0.0
        } else if self.is_still(scene, pos) {
            // The middle of the wave.
            0.25
        } else {
            ((i64::from(pos[0]) * 7
                + i64::from(pos[1]) * 9
                + i64::from(pos[2]) * 13
                + scene.game_time)
                .rem_euclid(100) as f32
                + scene.partial)
                / 100.0
        };
        let wave = move |name: &str, p: &mut [f32; 9]| {
            if name == "flag" {
                p[3] = (-0.0125 + 0.01 * (2.0 * PI * phase).mcos()) * PI;
            }
        };
        let paint = |texture: &str, tint: u32| {
            let sprite = if crumbling {
                Some(Rect {
                    u0: 0.0,
                    v0: 0.0,
                    u1: 1.0,
                    v1: 1.0,
                    w: 16,
                    h: 16,
                })
            } else {
                scene.sprites.get(texture).copied()
            };
            sprite.map(|sprite| Paint {
                sprite,
                tint,
                light: vertex_light(packed),
                lights,
                glow: (!crumbling)
                    .then(|| {
                        scene
                            .emissive
                            .overlay(texture)
                            .and_then(|name| scene.sprites.get(name).copied())
                    })
                    .flatten(),
            })
        };
        let banner_base = "entity/banner/banner_base";
        let main_texture = shapes.texture(main_key, banner_base, scene.sprites);
        let flag_texture = shapes.texture(flag_key, banner_base, scene.sprites);
        if !skip_pole && let Some(paint) = paint(main_texture, 0xFFFFFF) {
            let none = |_: &str, _: &mut [f32; 9]| {};
            draw_part(main, "root", transform, &none, paint, out);
        }
        let baked = is_baked_lights(lights);
        // The one waving part of the standing and wall models. A custom
        // hierarchy or non-uniform scale needs the full normal calculation.
        let pose = banners.as_mut().and_then(|draws| {
            let [(name, part)] = flag.children.as_slice() else {
                return None;
            };
            if baked
                || !flag.polygons.is_empty()
                || name != "flag"
                || !part.children.is_empty()
                || flag.pose[6..] != [1.0; 3]
                || part.pose[6..] != [1.0; 3]
            {
                return None;
            }
            let mut p = part.pose;
            wave(name, &mut p);
            draws.pose(
                *wall,
                &part.polygons,
                part_transform(part_transform(transform, flag.pose), p),
            )
        });
        let mut instanced = false;
        let mut flag_quads = None;
        let mut emit = |paint: Paint, out: &mut Vec<Vertex>| {
            // An emissive overlay is interleaved face by face.
            if paint.glow.is_none()
                && let (Some(draws), Some(pose)) = (banners.as_mut(), pose)
                && draws.layer(
                    out.len(),
                    pose,
                    paint.sprite,
                    pack_color(paint.tint, 255, 1.0),
                    paint.light,
                )
            {
                instanced = true;
            } else {
                let quads = flag_quads.get_or_insert_with(|| {
                    collect_flag_quads(flag, transform, &wave, lights, baked)
                });
                emit_flag_layer(quads, paint, baked, out);
            }
        };
        if let Some(paint) = paint(flag_texture, 0xFFFFFF) {
            emit(paint, out);
        }
        if crumbling {
            return instanced;
        }
        // The base colour and the patterns: `RenderTypes.bannerPattern`, which blends.
        let patterns = out.len();
        if let Some(paint) = paint("entity/banner/base", *color) {
            emit(paint, out);
        }
        let mut pattern_count = 0usize;
        (scene.banner)(pos, &mut |texture, tint| {
            if pattern_count >= 16 {
                return;
            }
            pattern_count += 1;
            if let Some(paint) = paint(texture, tint) {
                emit(paint, out);
            }
        });
        for v in &mut out[patterns..] {
            v.layer |= crate::gfx::BANNER_PATTERN;
        }
        instanced
    }
}
