use super::*;

impl SkinPlan {
    /// The plain-item reader owns this plan for one frame. Copies in a
    /// dropped stack and aligned display items commonly differ only in
    /// translation and packed light. Both travel with the job.
    pub fn emit_instances(
        &mut self,
        poses: &[Mat4],
        sink: (u32, Option<(Vec3, Vec3)>, u8),
        skin: &mut crate::mobs::skin::Skin,
    ) {
        let ([layer], [run]) = (self.layers.as_slice(), self.runs.as_slice()) else {
            return self.emit(poses, sink, skin);
        };
        let (light, lights, tier) = sink;
        for &pose in poses {
            let frame = &mut *skin.frame;
            let m = pose * layer.matrix;
            if let Some(copy) = &self.instance
                && copy.matches(frame, m, lights)
            {
                let job = run.job(copy.part, frame.vertices, light, tier);
                frame.jobs.push(job.placed(m.w_axis.truncate()));
                frame.vertices += run.count;
            } else {
                let part = frame.parts.len();
                emit_skinned_layer(&self.runs, m, sink, frame);
                self.instance = Some(ItemInstance {
                    part: part as u32,
                    lights,
                    colors: std::array::from_fn(|i| frame.parts[part].normal[i].to_bits()),
                });
            }
            skin.grow_bounds(m, layer.bounds);
        }
    }

    /// The draws of the state under each of `poses`, in order.
    pub fn emit(
        &self,
        poses: &[Mat4],
        sink: (u32, Option<(Vec3, Vec3)>, u8),
        skin: &mut crate::mobs::skin::Skin,
    ) {
        for &pose in poses {
            for layer in &self.layers {
                let m = pose * layer.matrix;
                emit_skinned_layer(&self.runs[layer.runs.clone()], m, sink, skin.frame);
                skin.grow_bounds(m, layer.bounds);
            }
        }
    }
}

pub(super) fn resolve_run_rects(
    stored: &crate::mobs::skin::StoredItem,
    baked: &BakedItemModel,
    sprites: &HashMap<String, Rect>,
    out: &mut [Option<[f32; 4]>],
) {
    debug_assert_eq!(stored.runs.len(), out.len());
    let mut missing: Option<Option<[f32; 4]>> = None;
    let mut prev: Option<(&str, Option<[f32; 4]>)> = None;
    for (run, dst) in stored.runs.iter().zip(out) {
        let sprite = sprite_name(&baked.quads[run.quad].material.sprite);
        if let Some((prev_sprite, prev_rect)) = prev
            && prev_sprite == sprite
        {
            *dst = prev_rect;
            continue;
        }
        let rect = sprites
            .get(sprite)
            .map(|r| [r.u0, r.v0, r.u1, r.v1])
            .or_else(|| {
                *missing.get_or_insert_with(|| {
                    sprites
                        .get(crate::hud::MISSING_SPRITE)
                        .map(|r| [r.u0, r.v0, r.u1, r.v1])
                })
            });
        prev = Some((sprite, rect));
        *dst = rect;
    }
}

/// [`diffuse`] of each facing under `m`, in a stored vertex's axis order
/// (`SkinVertex::axis`: East, Up, South, then their opposites). A face and its opposite share
/// their normal but for the sign, so three normals are worked out, not six.
fn axis_brightness(m: Mat4, lights: (Vec3, Vec3)) -> [f32; 6] {
    let normals = FaceNormals::new(m);
    let mut brightness = [0.0; 6];
    for (axis, d) in [Direction::East, Direction::Up, Direction::South]
        .into_iter()
        .enumerate()
    {
        let normal = normals.transform(direction_vector(d));
        brightness[axis] = diffuse(normal, lights);
        brightness[axis + 3] = diffuse(-normal, lights);
    }
    brightness
}

impl PlanRun {
    fn job(&self, part: u32, dst: u32, light: u32, tier: u8) -> crate::gfx::entity_skin::SkinJob {
        use crate::gfx::entity_skin::SkinJob;
        SkinJob {
            first: self.first,
            count: self.count,
            part,
            dst,
            rect: self.rect,
            light,
            overlay: u32::from(tier) << 16,
            mode: SkinJob::ITEM,
            ..Default::default()
        }
    }
}

pub(super) fn emit_skinned_layer(
    runs: &[PlanRun],
    m: Mat4,
    (light, lights, tier): (u32, Option<(Vec3, Vec3)>, u8),
    frame: &mut crate::gfx::entity_skin::SkinFrame,
) {
    use crate::gfx::entity_skin::SkinPart;
    if runs.is_empty() {
        return;
    }
    // Each axis's diffuse light under this pose, once for all runs; a run's colours again only
    // when its tint differs from the last one's.
    let brightness = lights.map_or([1.0; 6], |lights| axis_brightness(m, lights));
    let mut last: Option<(u32, [u32; 6])> = None;
    for run in runs {
        let colors = match last {
            Some((color, colors)) if color == run.color => colors,
            // Skinned layers are cutout-only (`skin_plan` rejects translucent and foil ones),
            // so their vertex alpha is forced opaque like a cutout quad's.
            _ => {
                let mut colors = [0; 6];
                for (color, b) in colors.iter_mut().zip(brightness) {
                    *color = cutout_vertex_color(scaled(run.color, b), false);
                }
                colors
            }
        };
        last = Some((run.color, colors));
        frame
            .jobs
            .push(run.job(frame.parts.len() as u32, frame.vertices, light, tier));
        frame.parts.push(SkinPart::item(m, colors));
        frame.vertices += run.count;
    }
}

/// The atlas name of a sprite identifier (`minecraft:item/apple` -> `item/apple`).
pub fn sprite_name(sprite: &str) -> &str {
    sprite.strip_prefix("minecraft:").unwrap_or(sprite)
}
/// `Direction.getUnitVec3f`.
pub fn direction_vector(d: Direction) -> Vec3 {
    match d {
        Direction::Down => Vec3::NEG_Y,
        Direction::Up => Vec3::Y,
        Direction::North => Vec3::NEG_Z,
        Direction::South => Vec3::Z,
        Direction::West => Vec3::NEG_X,
        Direction::East => Vec3::X,
    }
}
/// `PoseStack.Pose.transformNormal`: the normal matrix, renormalized.
pub fn transform_normal(m: Mat4, n: Vec3) -> Vec3 {
    FaceNormals::new(m).transform(n)
}
/// [`transform_normal`] of one pose for many quads: its normal matrix inverted once, and
/// the normal of each of the six facings worked out the first time a quad uses it.
pub struct FaceNormals {
    normal: Mat3,
    faces: [Option<Vec3>; 6],
}
impl FaceNormals {
    pub fn new(m: Mat4) -> Self {
        Self {
            normal: Mat3::from_mat4(m).inverse().transpose(),
            faces: [None; 6],
        }
    }
    fn transform(&self, n: Vec3) -> Vec3 {
        (self.normal * n).normalize_or_zero()
    }
    /// The pose's normal of a face pointing `d`.
    pub fn face(&mut self, d: Direction) -> Vec3 {
        let i = d as usize;
        if let Some(n) = self.faces[i] {
            return n;
        }
        let n = self.transform(direction_vector(d));
        self.faces[i] = Some(n);
        n
    }
}
/// An `ARGB` int as the `u32` colour of an [`ItemQuad`].
pub fn argb(color: i32) -> u32 {
    color as u32
}

/// The atlas sprite a quad of `sprite` draws: the missing one for a name the atlas doesn't have.
/// A mod names any sprite it likes, so no table may keep a name before this.
pub(super) fn drawn_sprite<'a>(sprite: &'a str, sprites: &HashMap<String, Rect>) -> &'a str {
    let name = sprite_name(sprite);
    if sprites.contains_key(name) {
        name
    } else {
        crate::hud::MISSING_SPRITE
    }
}

/// `ItemFeatureRenderer.prepareMainSubmit` for one cuboid layer.
pub(super) fn submit_quads(
    renderer: &ItemRenderer,
    baked: &BakedItemModel,
    layer: &LayerRender,
    display: DisplayContext,
    m: Mat4,
    sprites: &HashMap<String, Rect>,
    sink: &mut dyn ItemSink,
) {
    let foil = match layer.foil {
        FoilType::None => Foil::None,
        FoilType::Standard => Foil::Standard,
        FoilType::Special => Foil::Special,
    };
    let gui_core =
        display == DisplayContext::Gui && foil == Foil::None && renderer.core_gui_enabled();
    let core_atlas = gui_core.then(|| {
        renderer
            .core_gui_atlas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    });
    let mut normals = FaceNormals::new(m);
    // Quads of one layer mostly share a sprite: look its rect and its
    // translucency up once.
    let mut last: Option<(&str, bool)> = None;
    let mut last_rect: Option<(&str, Option<Rect>)> = None;
    // A glint in the GUI follows the quad's sprite in the glint atlas: looked up once a sprite too.
    let gui_glint = display == DisplayContext::Gui && foil == Foil::Standard;
    let atlas = gui_glint.then(|| {
        renderer
            .glint_atlas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    });
    let mut last_glint: Option<(&str, Option<(Rect, bool)>)> = None;
    for q in &baked.quads {
        let rect = match last_rect {
            Some((sprite, rect)) if sprite == q.material.sprite => rect,
            _ => {
                let rect = sprites
                    .get(sprite_name(&q.material.sprite))
                    .or_else(|| sprites.get(crate::hud::MISSING_SPRITE))
                    .copied();
                last_rect = Some((&q.material.sprite, rect));
                rect
            }
        };
        let Some(r) = rect else {
            continue;
        };
        // `getLayerColorSafe`: an untinted quad, or a tint index past the
        // tints, draws white.
        let color = if q.tint_index >= 0 {
            layer
                .tints
                .get(q.tint_index as usize)
                .copied()
                .unwrap_or(-1)
        } else {
            -1
        };
        let pos = q.positions.map(|p| m.transform_point3(Vec3::from(p)));
        let uv =
            q.uv.map(|[u, v]| [r.u0 + (r.u1 - r.u0) * u, r.v0 + (r.v1 - r.v0) * v]);
        let translucent = match last {
            Some((sprite, translucent)) if sprite == q.material.sprite => translucent,
            _ => {
                let translucent = renderer
                    .sprites
                    .translucent(drawn_sprite(&q.material.sprite, sprites));
                last = Some((&q.material.sprite, translucent));
                translucent
            }
        };
        // Every item render type culls back faces: `Sheets.solidBlockSheet`
        // (`entitySolid`), `cutoutBlockSheet` (`entityCutout`) and
        // `translucentItemSheet` (`entityTranslucentCull`). Drawing both sides
        // z-fights the coplanar pairs a two-sided model already carries (a
        // calibrated sculk sensor's tendrils and amethyst planes, #4856; big
        // dripleaf, #4855; the inside of a held hay block, #4801) and stacks a
        // jelly shell's partial alpha until it looks opaque (#4508).
        let translucent = translucent || q.material.force_translucent;
        let gui_sprite = (atlas.is_some() || core_atlas.is_some())
            .then(|| match last_glint {
                Some((sprite, found)) if sprite == q.material.sprite => found,
                _ => {
                    let name = sprite_name(&q.material.sprite);
                    let found = match (&core_atlas, &atlas) {
                        (Some(core_atlas), _) => core_atlas.get(name).copied(),
                        (None, Some(atlas)) => atlas.sprites.get(name).map(|r| (*r, false)),
                        (None, None) => None,
                    };
                    last_glint = Some((&q.material.sprite, found));
                    found
                }
            })
            .flatten();
        sink.quad(ItemQuad {
            pos,
            uv,
            foil_uv: q.uv,
            nested: layer.nested,
            gui_glint_uv: gui_sprite.map(|(r, _)| {
                q.uv.map(|[u, v]| [r.u0 + (r.u1 - r.u0) * u, r.v0 + (r.v1 - r.v0) * v])
            }),
            gui_blocks: gui_sprite.is_some_and(|(_, blocks)| blocks),
            normal: normals.face(q.facing),
            color: argb(color),
            foil,
            light_emission: q.light_emission,
            cull_back: true,
            translucent,
            oit: false,
            entity_sprite: None,
        });
    }
}
