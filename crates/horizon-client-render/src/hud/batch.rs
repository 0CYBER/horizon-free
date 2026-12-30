use super::*;

/// Sutherland-Hodgman against one half plane, interpolating every attribute.
pub(super) fn clip_polygon(
    poly: &[HudVertex],
    axis: usize,
    limit: f32,
    keep_below: bool,
) -> Vec<HudVertex> {
    let inside = |v: &HudVertex| {
        if keep_below {
            v.pos[axis] < limit
        } else {
            v.pos[axis] >= limit
        }
    };
    let lerp = |a: &HudVertex, b: &HudVertex, t: f32| {
        let mix = |p: f32, q: f32| p + (q - p) * t;
        let mut v = *a;
        v.pos = [mix(a.pos[0], b.pos[0]), mix(a.pos[1], b.pos[1])];
        v.uv = [mix(a.uv[0], b.uv[0]), mix(a.uv[1], b.uv[1])];
        v.depth = mix(a.depth, b.depth);
        // A shaded shape (a gradient, `hud_kit::shapes`) keeps its colours across the cut.
        v.color = crate::hud_kit::shapes::mix_colour(a.color, b.color, t);
        v.glint_uv = [
            mix(a.glint_uv[0], b.glint_uv[0]),
            mix(a.glint_uv[1], b.glint_uv[1]),
        ];
        v.pos[axis] = limit;
        v
    };
    let mut out = Vec::with_capacity(poly.len() + 2);
    for i in 0..poly.len() {
        let (a, b) = (&poly[i], &poly[(i + 1) % poly.len()]);
        let (ia, ib) = (inside(a), inside(b));
        if ia {
            out.push(*a);
        }
        if ia != ib {
            let t = (limit - a.pos[axis]) / (b.pos[axis] - a.pos[axis]);
            out.push(lerp(a, b, t));
        }
    }
    out
}

/// `GuiRenderState.findAppropriateNode`: a wholly scissored rectangle is not extracted.
pub(super) fn intersects_scissor(q: &[HudVertex; 6], [x0, y0, x1, y1]: [f32; 4]) -> bool {
    let mut lo = q[0].pos;
    let mut hi = lo;
    for v in [&q[1], &q[2], &q[5]] {
        for axis in 0..2 {
            lo[axis] = lo[axis].min(v.pos[axis]);
            hi[axis] = hi[axis].max(v.pos[axis]);
        }
    }
    lo[0].max(x0) < hi[0].min(x1) && lo[1].max(y0) < hi[1].min(y1)
}
/// What [`HudBatch::clip_since`] keeps of quad `q` inside `x0, y0, x1, y1`, appended to `out`.
pub(super) fn clip_quad(q: [HudVertex; 6], [x0, y0, x1, y1]: [f32; 4], out: &mut Vec<HudVertex>) {
    // A quad wholly inside keeps all of itself. One wholly outside keeps nothing. Only a quad
    // across an edge is cut below.
    let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for v in &q {
        for axis in 0..2 {
            lo[axis] = lo[axis].min(v.pos[axis]);
            hi[axis] = hi[axis].max(v.pos[axis]);
        }
    }
    if lo[0] >= x0 && hi[0] <= x1 && lo[1] >= y0 && hi[1] <= y1 {
        out.extend_from_slice(&q);
        return;
    }
    if hi[0] <= x0 || lo[0] >= x1 || hi[1] <= y0 || lo[1] >= y1 {
        return;
    }
    let corners = [q[0], q[1], q[2], q[5]];
    let (mut x_lo, mut x_hi) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut y_lo, mut y_hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for v in &corners {
        x_lo = x_lo.min(v.pos[0]);
        x_hi = x_hi.max(v.pos[0]);
        y_lo = y_lo.min(v.pos[1]);
        y_hi = y_hi.max(v.pos[1]);
    }
    let find = |x: f32, y: f32| corners.iter().find(|v| v.pos == [x, y]).copied();
    let rect = (
        find(x_lo, y_lo),
        find(x_hi, y_lo),
        find(x_hi, y_hi),
        find(x_lo, y_hi),
    );
    let rect = match rect {
        (Some(tl), Some(tr), Some(br), Some(bl))
            if (0..2).all(|i| ((tl.uv[i] + br.uv[i]) - (tr.uv[i] + bl.uv[i])).abs() <= 1e-5) =>
        {
            Some((tl, tr, br, bl))
        }
        _ => None,
    };
    let Some((tl, tr, br, bl)) = rect else {
        for tri in [[q[0], q[1], q[2]], [q[3], q[4], q[5]]] {
            let area = (tri[1].pos[0] - tri[0].pos[0]) * (tri[2].pos[1] - tri[0].pos[1])
                - (tri[2].pos[0] - tri[0].pos[0]) * (tri[1].pos[1] - tri[0].pos[1]);
            if area == 0.0 {
                continue;
            }
            let mut poly = tri.to_vec();
            for (axis, limit, keep_below) in
                [(0, x0, false), (0, x1, true), (1, y0, false), (1, y1, true)]
            {
                poly = clip_polygon(&poly, axis, limit, keep_below);
            }
            for i in 1..poly.len().saturating_sub(1) {
                let (a, b, c) = (poly[0], poly[i], poly[i + 1]);
                out.extend_from_slice(&[a, b, c, a, c, c]);
            }
        }
        return;
    };
    let (cx0, cy0) = (x_lo.max(x0), y_lo.max(y0));
    let (cx1, cy1) = (x_hi.min(x1), y_hi.min(y1));
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }
    let t = |p: f32, lo: f32, hi: f32| if hi == lo { 0.0 } else { (p - lo) / (hi - lo) };
    let corner = |x, y| {
        clip_corner::clip_corner(
            [tl, tr, br, bl],
            [x, y],
            [t(x, x_lo, x_hi), t(y, y_lo, y_hi)],
        )
    };
    let c = [
        corner(cx0, cy0),
        corner(cx1, cy0),
        corner(cx1, cy1),
        corner(cx0, cy1),
    ];
    out.extend([0, 1, 2, 0, 2, 3].map(|i| c[i]));
}

impl HudBatch {
    /// Window.calculateScale: the largest scale keeping >= 320x240 GUI pixels,
    /// capped by the GUI Scale option (0 = auto).
    pub fn new(window: [u32; 2], inputs: GuiScale) -> Self {
        let gui =
            horizon_client_input::window::GuiSize::new(window, inputs.requested, inputs.unicode);
        Self::with_gui_size(gui)
    }
    /// An offscreen or test batch, independent of the active view's settings.
    pub fn scratch(window: [u32; 2]) -> Self {
        Self::with_gui_size(horizon_client_input::window::GuiSize::new(window, 0, false))
    }
    pub(super) fn with_gui_size(gui: horizon_client_input::window::GuiSize) -> Self {
        Self {
            placement: None,
            pictures: Vec::new(),
            vertices: Vec::new(),
            scale: gui.scale as f32,
            width: gui.size[0] as f32,
            height: gui.size[1] as f32,
            patches: Vec::new(),
            blends: Vec::new(),
            next_scene_pass: 0,
            end_portal: EndPortalFill::default(),
            glint_alpha: 0.75,
            glint_colour: 0,
            game_time: 0.0,
            text_blocks: Vec::new(),
            item_pictures: Vec::new(),
            blur_at: 0,
            inline_profiles: Vec::new(),
            stock_hotbar_origin: None,
            dynamic_commands: Vec::new(),
            dynamic_store: None,
        }
    }
    /// Clear all geometry and per-frame state for reuse with `window` and `inputs`,
    /// retaining the backing allocations of its buffers.
    pub fn reset(&mut self, window: [u32; 2], inputs: GuiScale) {
        let gui =
            horizon_client_input::window::GuiSize::new(window, inputs.requested, inputs.unicode);
        self.reset_with_gui_size(gui);
    }
    /// Clear all geometry and per-frame state for reuse with `gui`, retaining buffer capacity.
    pub fn reset_with_gui_size(&mut self, gui: horizon_client_input::window::GuiSize) {
        self.pictures.clear();
        self.vertices.clear();
        self.scale = gui.scale as f32;
        self.width = gui.size[0] as f32;
        self.height = gui.size[1] as f32;
        self.patches.clear();
        self.blends.clear();
        self.next_scene_pass = 0;
        self.end_portal = EndPortalFill::default();
        self.glint_alpha = 0.75;
        self.glint_colour = 0;
        self.game_time = 0.0;
        self.text_blocks.clear();
        self.item_pictures.clear();
        self.blur_at = 0;
        self.inline_profiles.clear();
        self.stock_hotbar_origin = None;
        self.dynamic_commands.clear();
        self.dynamic_store = None;
    }
    /// Appends `other`'s geometry after this batch's: its vertex ranges are rebased, and its
    /// scene passes take identities after this batch's own, so two scenes that happen to be
    /// pass 0 in both batches stay apart.
    pub fn append(&mut self, other: &mut HudBatch) {
        let base = self.vertices.len() as u32;
        let pass = self.next_scene_pass;
        let mut passes = other.next_scene_pass;
        for (range, blend) in &mut other.blends {
            range.start += base;
            range.end += base;
            if let Blend::DepthScene { pass: at, .. } = blend {
                passes = passes.max(*at + 1);
                *at += pass;
            }
        }
        self.next_scene_pass = pass + passes;
        self.blends.append(&mut other.blends);
        self.vertices.append(&mut other.vertices);
        self.patches.append(&mut other.patches);
        self.pictures.append(&mut other.pictures);
        self.item_pictures.append(&mut other.item_pictures);
        self.inline_profiles.append(&mut other.inline_profiles);
    }
    /// Takes back the geometry in `vertices`: what follows moves down, with its blends.
    pub fn remove(&mut self, vertices: std::ops::Range<usize>) {
        let (start, end) = (vertices.start as u32, vertices.end as u32);
        let moved = |at: u32| at.min(start) + at.saturating_sub(end);
        self.blends.retain_mut(|(range, _)| {
            *range = moved(range.start)..moved(range.end);
            range.start < range.end
        });
        self.blur_at = moved(self.blur_at);
        self.vertices.drain(vertices);
    }
    /// Draw the vertices added since `start` with the inverting blend.
    pub fn invert_since(&mut self, start: usize) {
        self.blend_since(start, Blend::Invert);
    }
    /// Draw the vertices added since `start` with `blend`.
    pub fn blend_since(&mut self, start: usize, blend: Blend) {
        self.blend_range(start as u32..self.vertices.len() as u32, blend);
    }
    pub(super) fn blend_range(&mut self, range: std::ops::Range<u32>, blend: Blend) {
        if range.is_empty() || blend == Blend::Alpha {
            return;
        }
        match self.blends.last_mut() {
            Some((last, b))
                if last.end == range.start && *b == blend && !matches!(blend, Blend::Region(_)) =>
            {
                last.end = range.end
            }
            _ => self.blends.push((range, blend)),
        }
    }
    /// The blend runs of the vertices added since `start`, counted from it: with those vertices,
    /// what [`Self::replay`] needs to draw them again in a later frame.
    pub fn blends_since(
        &self,
        start: usize,
    ) -> impl Iterator<Item = (std::ops::Range<u32>, Blend)> + '_ {
        let start = start as u32;
        self.blends
            .iter()
            .filter(move |(run, _)| run.end > start)
            .map(move |(run, blend)| (run.start.max(start) - start..run.end - start, *blend))
    }
    /// Adds kept `vertices` with their `blends` ([`Self::blends_since`]), as drawing them would.
    /// Not for pictures or depth scenes: their runs also need the batch's picture list or a scene
    /// pass of their own.
    pub fn replay(&mut self, vertices: &[HudVertex], blends: &[(std::ops::Range<u32>, Blend)]) {
        let start = self.vertices.len() as u32;
        self.vertices.extend_from_slice(vertices);
        for (run, blend) in blends {
            self.blend_range(start + run.start..start + run.end, *blend);
        }
    }
    /// `GuiGraphicsExtractor.textHighlight`: with `invert_text` the area's
    /// colours are inverted first (white text on a dark field turns blue on
    /// white), then blue is added.
    pub fn text_highlight(
        &mut self,
        atlas: &HudAtlas,
        (x, y, w, h): (f32, f32, f32, f32),
        invert_text: bool,
    ) {
        if invert_text {
            self.fill_with(
                atlas,
                [x, y, w, h],
                rgba(255, 255, 255, 255),
                GuiFill::Invert,
            );
        }
        self.fill_with(atlas, [x, y, w, h], rgba(0, 0, 255, 255), GuiFill::Additive);
    }
    /// Blurs what is drawn so far under `rect` (`[x, y, w, h]`), its corners rounded by
    /// `corner_radius`, by `strength` framebuffer pixels (`menuBackgroundBlurriness`'s unit).
    /// Draws nothing for a rectangle without area.
    pub fn blur_region(&mut self, rect: [f32; 4], corner_radius: f32, strength: f32) {
        let [x, y, w, h] = rect;
        if !(w > 0.0 && h > 0.0) {
            return;
        }
        let half = [w / 2.0, h / 2.0];
        let radius = corner_radius.clamp(0.0, half[0].min(half[1]));
        let start = self.vertices.len();
        // `uv` is the offset from the centre and `glint_uv` the half size, so a pose that
        // moves or scales the quad, or a clip that cuts it, keeps its corners.
        for [sx, sy] in [
            [-1.0, -1.0],
            [1.0, -1.0],
            [1.0, 1.0],
            [-1.0, -1.0],
            [1.0, 1.0],
            [-1.0, 1.0],
        ] {
            let offset = [sx * half[0], sy * half[1]];
            self.vertices.push(HudVertex {
                pos: [x + half[0] + offset[0], y + half[1] + offset[1]],
                uv: offset,
                color: u32::MAX,
                depth: radius,
                glint_uv: half,
                cit_tint: u32::MAX,
                text: 0,
            });
        }
        self.blend_since(start, Blend::Region(strength.to_bits()));
    }
    /// The [`Self::blur_region`] runs of `vertices`, in order, each with its strength.
    pub(crate) fn blur_regions(
        &self,
        vertices: std::ops::Range<u32>,
    ) -> impl Iterator<Item = (std::ops::Range<u32>, f32)> + '_ {
        self.blends.iter().filter_map(move |(run, blend)| {
            let Blend::Region(strength) = *blend else {
                return None;
            };
            let run = run.start.max(vertices.start)..run.end.min(vertices.end);
            (!run.is_empty()).then(|| (run, f32::from_bits(strength)))
        })
    }
    /// The vertex ranges in order, each with its blend.
    pub fn runs(&self) -> Vec<(std::ops::Range<u32>, Blend)> {
        let mut out = Vec::new();
        let mut at = 0;
        for (r, blend) in &self.blends {
            if r.start > at {
                out.push((at..r.start, Blend::Alpha));
            }
            out.push((r.clone(), *blend));
            at = r.end;
        }
        let end = self.vertices.len() as u32;
        if end > at {
            out.push((at..end, Blend::Alpha));
        }
        out
    }
    pub(super) fn runs_in(
        &self,
        vertices: std::ops::Range<u32>,
    ) -> SmallVec<[(std::ops::Range<u32>, Blend); 16]> {
        let mut runs = SmallVec::new();
        let mut at = vertices.start;
        for (range, blend) in &self.blends {
            if range.start > at {
                let start = at.max(vertices.start);
                let end = range.start.min(vertices.end);
                if start < end {
                    runs.push((start..end, Blend::Alpha));
                }
            }
            let start = range.start.max(vertices.start);
            let end = range.end.min(vertices.end);
            if start < end {
                runs.push((start..end, *blend));
            }
            at = at.max(range.end);
        }
        let end = (self.vertices.len() as u32).min(vertices.end);
        if at < end {
            runs.push((at.max(vertices.start)..end, Blend::Alpha));
        }
        runs
    }

    /// Emit an expanded Java quad in its original corner order.
    pub(super) fn core_quad(&mut self, p: [[f32; 2]; 4], uv: [[f32; 2]; 4], color: [u32; 4]) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: p[i],
                uv: uv[i],
                color: color[i],
                depth: 0.0,
                glint_uv: [0.0, 0.0],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    /// `AbstractContainerScreen.init`: center in integer GUI coordinates.
    pub fn centered_origin(&self, width: f32, height: f32) -> (f32, f32) {
        (
            ((self.width - width) / 2.0).trunc(),
            ((self.height - height) / 2.0).trunc(),
        )
    }
    pub fn quad(&mut self, p: [[f32; 2]; 4], uv: [[f32; 2]; 4], color: u32) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: p[i],
                uv: uv[i],
                color,
                depth: 0.0,
                glint_uv: [0.0, 0.0],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    /// A quad whose texture is the `GLINT_TEXTURING` sample at `glint_uv`;
    /// `uv` is the item's atlas UV, which the shader masks by.
    pub fn quad_glint(
        &mut self,
        p: [[f32; 2]; 4],
        uv: [[f32; 2]; 4],
        glint_uv: [[f32; 2]; 4],
        color: u32,
    ) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: p[i],
                uv: uv[i],
                color,
                depth: 0.0,
                glint_uv: glint_uv[i],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    pub fn quad_3d(&mut self, p: [[f32; 3]; 4], uv: [[f32; 2]; 4], color: u32) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: [p[i][0], p[i][1]],
                uv: uv[i],
                color,
                depth: p[i][2],
                glint_uv: [0.0, 0.0],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    /// A face of `GuiItemAtlas.drawToSlot`. A non-glint model uses the spare
    /// glint attribute for its three signed, quantized normal components.
    pub fn item_model_quad(
        &mut self,
        p: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        normal: [f32; 3],
        color: u32,
        material: ItemMaterial,
    ) {
        let start = self.vertices.len();
        self.quad_3d(p, uv, color);
        let normal = item_normal(normal);
        for v in &mut self.vertices[start..] {
            v.glint_uv[0] = normal;
        }
        self.blend_since(start, Blend::ItemModel(material));
    }
    /// `RenderTypes.armorCutoutNoCullGlint` (and the items' glint types) over a
    /// [`Self::quad_3d`] face: `uv` is the face's atlas UV,
    /// which the shader masks by, and `glint_uv` the transformed glint UV.
    /// `armor` samples `enchanted_glint_armor` (`ARMOR_ENTITY_GLINT`), otherwise
    /// `enchanted_glint_item`. Drawn by [`Self::depth_glint_since`].
    pub fn quad_3d_glint(
        &mut self,
        p: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        glint_uv: [[f32; 2]; 4],
        armor: bool,
    ) {
        let marker = if armor { 4.0 } else { 2.0 };
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: [p[i][0], p[i][1]],
                uv: [uv[i][0] + marker, uv[i][1]],
                color: u32::MAX,
                depth: p[i][2],
                glint_uv: glint_uv[i],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    /// Draw a sorted model with atlas and standalone faces sharing one depth range and pass.
    pub fn depth_materials_since(
        &mut self,
        start: usize,
        rect: [f32; 4],
        handles: impl Iterator<Item = Option<u32>>,
    ) {
        self.depth_materials_glint_since(start, self.vertices.len(), rect, handles);
    }

    /// Draw a sorted model with atlas and standalone faces, followed by glint faces from `glint`
    /// onward, all sharing one depth range and pass.
    pub fn depth_materials_glint_since(
        &mut self,
        start: usize,
        glint: usize,
        rect: [f32; 4],
        handles: impl Iterator<Item = Option<u32>>,
    ) {
        let glint = glint.clamp(start, self.vertices.len());
        let Some(clip) = self.normalize_depth_since(start, self.vertices.len(), 1.0, rect) else {
            return;
        };
        let pass = self.next_scene_pass;
        self.next_scene_pass += 1;
        for (i, handle) in handles.enumerate() {
            let blend = match handle {
                Some(handle) => Blend::DepthDynamicTexture(clip, handle, Some(pass)),
                None => Blend::DepthScene {
                    clip,
                    pass,
                    overlay: None,
                },
            };
            let at = (start + i * 6) as u32;
            match self.blends.last_mut() {
                Some((range, previous)) if *previous == blend && range.end == at => range.end += 6,
                _ => self.blends.push((at..at + 6, blend)),
            }
        }
        let end = self.vertices.len();
        if end > glint {
            self.blends
                .push((glint as u32..end as u32, Blend::DepthGlint(clip)));
        }
    }

    /// Keep per-vertex depth for an orthographic GUI model, with +z toward the viewer.
    pub fn depth_since(&mut self, start: usize, clip: [f32; 4]) {
        self.depth_glint_since(start, self.vertices.len(), clip);
    }
    /// `RenderPipelines.GLINT` after a GUI model: [`Self::depth_since`] for a model whose glint faces
    /// ([`Self::quad_3d_glint`]) follow its own from `glint`: both share the
    /// depth buffer, and the glint is drawn over the model in the same pass.
    pub fn depth_glint_since(&mut self, start: usize, glint: usize, clip: [f32; 4]) {
        let glint = glint.clamp(start, self.vertices.len());
        let Some(clip) = self.normalize_depth_since(start, self.vertices.len(), 1.0, clip) else {
            return;
        };
        // Separate previews clear depth independently, even if their scissors match.
        if glint > start {
            self.blends
                .push((start as u32..glint as u32, Blend::Depth(clip)));
        }
        let end = self.vertices.len();
        if end > glint {
            self.blends
                .push((glint as u32..end as u32, Blend::DepthGlint(clip)));
        }
    }

    /// Draw a GUI scene and the overlays after it in one isolated depth pass.
    /// `overlay_start` is the first overlay vertex; each run gives an exclusive
    /// end vertex and a depth mode. The contiguous runs cover all vertices
    /// from `overlay_start` onward. Overlays never write depth.
    pub fn depth_overlays_since(
        &mut self,
        start: usize,
        overlay_start: usize,
        clip: [f32; 4],
        runs: impl IntoIterator<Item = (usize, OverlayDepth)>,
    ) {
        let end = self.vertices.len();
        debug_assert!((start..=end).contains(&overlay_start));
        if overlay_start == end {
            self.depth_since(start, clip);
            return;
        }
        // The base scene keeps its own depth precision: overlays far from it are clamped
        // instead of widening the range. Its farthest face sits at half depth, so an
        // overlay clamped behind it still fails the test there.
        let base_end = if start < overlay_start {
            overlay_start
        } else {
            end
        };
        let Some(clip) = self.normalize_depth_since(start, base_end, 0.5, clip) else {
            return;
        };
        // The pass identity stays the same even if CPU clipping removes its
        // first run. Adjacent scenes may have identical scissors and modes.
        let pass = self.next_scene_pass;
        self.next_scene_pass += 1;
        let first_run = self.blends.len();
        if start < overlay_start {
            self.blends.push((
                start as u32..overlay_start as u32,
                Blend::DepthScene {
                    clip,
                    pass,
                    overlay: None,
                },
            ));
        }
        let mut at = overlay_start;
        for (run_end, mode) in runs {
            debug_assert!((at..=end).contains(&run_end));
            if at == run_end {
                continue;
            }
            let blend = Blend::DepthScene {
                clip,
                pass,
                overlay: Some(mode),
            };
            match self.blends[first_run..].last_mut() {
                Some((last, prev)) if *prev == blend => last.end = run_end as u32,
                _ => self.blends.push((at as u32..run_end as u32, blend)),
            }
            at = run_end;
        }
        debug_assert_eq!(at, end);
    }

    /// Maps the depth range of `start..base_end` onto `0..=far` (nearest first) for every
    /// vertex from `start`, clamping those outside it to `0..=1`.
    pub(super) fn normalize_depth_since(
        &mut self,
        start: usize,
        base_end: usize,
        far: f32,
        clip: [f32; 4],
    ) -> Option<[u32; 4]> {
        if start >= self.vertices.len() {
            return None;
        }
        let (min, max) = self.vertices[start..base_end]
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), v| {
                (min.min(v.depth), max.max(v.depth))
            });
        let vertices = &mut self.vertices[start..];
        let span = max - min;
        if span.is_infinite() {
            // Opposite finite depths can overflow the span before division.
            let max = max * 0.5;
            let span = max - min * 0.5;
            for v in vertices {
                v.depth = ((max - v.depth * 0.5) / span * far).clamp(0.0, 1.0);
            }
        } else {
            let span = span.max(f32::EPSILON);
            for v in vertices {
                v.depth = ((max - v.depth) / span * far).clamp(0.0, 1.0);
            }
        }
        let clip = match self.placement {
            Some(to) => {
                let [x0, y0, x1, y1] = clip;
                [to.at(0, x0), to.at(1, y0), to.at(0, x1), to.at(1, y1)]
            }
            None => clip,
        };
        let [x0, y0, x1, y1] = clip.map(|v| (v * self.scale).max(0.0) as u32);
        Some([x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)])
    }
    pub fn sprite(&mut self, atlas: &HudAtlas, name: &str, x: f32, y: f32) {
        if let Some(r) = atlas.sprites.get(name).copied() {
            self.rect_uv(x, y, r.w as f32, r.h as f32, r, u32::MAX);
        }
    }
    pub fn sprite_scaled(
        &mut self,
        atlas: &HudAtlas,
        name: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: u32,
    ) {
        if let Some(r) = atlas.sprites.get(name).copied() {
            self.rect_uv(x, y, w, h, r, color);
        }
    }
    /// Draw part of a sprite, `fraction` of its width from the left.
    pub fn sprite_part(&mut self, atlas: &HudAtlas, name: &str, x: f32, y: f32, fraction: f32) {
        if let Some(mut r) = atlas.sprites.get(name).copied() {
            let w = r.w as f32 * fraction;
            r.u1 = r.u0 + (r.u1 - r.u0) * fraction;
            self.rect_uv(x, y, w, r.h as f32, r, u32::MAX);
        }
    }
    /// Runs `draw`, then scales what it drew by `scale` about `origin` and moves it by
    /// `offset`, in GUI px: the vertices and, unlike [`Self::scale_since`], the scissors drawn
    /// with them. A depth scissor is in whole pixels, so it is cut from the clip where it ends
    /// up, as `draw` sets it. Not for nesting.
    pub fn draw_transformed(
        &mut self,
        origin: [f32; 2],
        scale: f32,
        offset: [f32; 2],
        draw: impl FnOnce(&mut Self),
    ) {
        if scale == 1.0 && offset == [0.0; 2] {
            draw(self);
            return;
        }
        let start = self.vertices.len();
        let placement = Placement {
            origin,
            scale,
            offset,
        };
        self.placement = Some(placement);
        draw(self);
        self.placement = None;
        let to = |axis, at| placement.at(axis, at);
        for v in &mut self.vertices[start..] {
            v.pos = [to(0, v.pos[0]), to(1, v.pos[1])];
        }
        let start = start as u32;
        let first = self.blends.partition_point(|(range, _)| range.end <= start);
        // The run at `start` can have been coalesced with what was drawn just before it.
        if let Some((range, blend)) = self.blends.get_mut(first)
            && range.start < start
        {
            let tail = (start..range.end, *blend);
            range.end = start;
            self.blends.insert(first + 1, tail);
        }
        // These scissors are `[x0, y0, x1, y1]` in GUI px, as float bits.
        let gui = |clip: [u32; 4]| {
            let [x0, y0, x1, y1] = clip.map(f32::from_bits);
            [to(0, x0), to(1, y0), to(0, x1), to(1, y1)].map(f32::to_bits)
        };
        for (range, blend) in &mut self.blends {
            if range.start < start {
                continue;
            }
            if let Blend::GuiFill(_, Some(clip)) | Blend::PackBlitClipped(_, clip) = blend {
                *clip = gui(*clip);
            }
        }
    }
    /// Clip the quads drawn since `start` to `[x0, x1) x [y0, y1)` (the
    /// GUI scissor): axis-aligned quads are cut with their UVs, others (item
    /// triangles) are clipped as polygons.
    /// Scale the vertices pushed since `start` about `(cx, cy)` (a GUI pose
    /// matrix of translate, scale, translate back).
    pub fn scale_since(&mut self, start: usize, cx: f32, cy: f32, sx: f32, sy: f32) {
        for v in &mut self.vertices[start..] {
            v.pos[0] = cx + (v.pos[0] - cx) * sx;
            v.pos[1] = cy + (v.pos[1] - cy) * sy;
        }
    }
    pub fn clip_since(&mut self, start: usize, x0: f32, y0: f32, x1: f32, y1: f32) {
        let start_vertex = start as u32;
        let first = self
            .blends
            .partition_point(|(range, _)| range.end <= start_vertex);
        // A scissor can start in a run coalesced with the fill immediately before it.
        if let Some((range, blend)) = self.blends.get_mut(first)
            && range.start < start_vertex
        {
            let tail = (start_vertex..range.end, *blend);
            range.end = start_vertex;
            self.blends.insert(first + 1, tail);
        }
        let bounds = [x0, y0, x1, y1];
        for (range, blend) in &mut self.blends[first..] {
            if range.start >= start_vertex {
                blend.scissor_core(bounds);
            }
        }
        let mut blends = self.blends[first..].iter().peekable();
        let mut scissored = |read: usize| {
            let read = read as u32;
            while blends.peek().is_some_and(|(range, _)| range.end <= read) {
                blends.next();
            }
            blends.peek().is_some_and(|(range, blend)| {
                range.contains(&read) && blend.core_scissor().is_some()
            })
        };
        // Cut where the quads are. The kept ones move down over what is gone, rather than taking
        // all of them out and putting them back. Only when a cut quad grows past what is still
        // to be read is the rest taken out and put back after it.
        let count = (self.vertices.len() - start) / 6;
        let mut moved = Vec::with_capacity(count + 1);
        let mut cut = Vec::new();
        let mut write = start;
        let mut index = 0;
        let mut appending = false;
        while index < count {
            let read = start + index * 6;
            let q: [HudVertex; 6] = self.vertices[read..read + 6].try_into().expect("six");
            moved.push(write as u32);
            index += 1;
            let inside = if scissored(read) {
                if !intersects_scissor(&q, bounds) {
                    continue;
                }
                true
            } else {
                q.iter()
                    .all(|v| v.pos[0] >= x0 && v.pos[0] <= x1 && v.pos[1] >= y0 && v.pos[1] <= y1)
            };
            if inside {
                if write != read {
                    self.vertices.copy_within(read..read + 6, write);
                }
                write += 6;
                continue;
            }
            cut.clear();
            clip_quad(q, bounds, &mut cut);
            if write + cut.len() <= read + 6 {
                self.vertices[write..write + cut.len()].copy_from_slice(&cut);
                write += cut.len();
                continue;
            }
            let rest: Vec<[HudVertex; 6]> = self.vertices[read + 6..start + count * 6]
                .as_chunks::<6>()
                .0
                .to_vec();
            self.vertices.truncate(write);
            self.vertices.extend_from_slice(&cut);
            for (offset, q) in rest.into_iter().enumerate() {
                moved.push(self.vertices.len() as u32);
                if scissored(read + (offset + 1) * 6) {
                    if intersects_scissor(&q, bounds) {
                        self.vertices.extend_from_slice(&q);
                    }
                } else {
                    clip_quad(q, bounds, &mut self.vertices);
                }
            }
            appending = true;
            break;
        }
        if !appending {
            self.vertices.truncate(write);
        }
        moved.push(self.vertices.len() as u32);
        let at = |v: u32| moved[((v as usize).saturating_sub(start) / 6).min(moved.len() - 1)];
        for (range, _) in &mut self.blends[first..] {
            if range.start as usize >= start {
                *range = at(range.start)..at(range.end);
            }
        }
        self.blends.retain(|(range, _)| !range.is_empty());
    }
    /// `blit` of the top-left `w x h` texels of a `tw x th` texture.
    pub fn sprite_region(
        &mut self,
        atlas: &HudAtlas,
        name: &str,
        [x, y, w, h]: [f32; 4],
        tw: f32,
        th: f32,
    ) {
        if let Some(mut r) = atlas.sprites.get(name).copied() {
            r.u1 = r.u0 + (r.u1 - r.u0) * w / tw;
            r.v1 = r.v0 + (r.v1 - r.v0) * h / th;
            self.rect_uv(x, y, w, h, r, u32::MAX);
        }
    }

    pub(super) fn fill_with(
        &mut self,
        atlas: &HudAtlas,
        [x, y, w, h]: [f32; 4],
        color: u32,
        mode: GuiFill,
    ) {
        let start = self.vertices.len();
        let r = atlas.white;
        if atlas.gui_shader.is_some() {
            // Java's solid fills put the larger coordinate first on both axes.
            let x1 = x.min(x + w);
            let y1 = y.min(y + h);
            let x0 = x.max(x + w);
            let y0 = y.max(y + h);
            let uv = [(r.u0 + r.u1) / 2.0, (r.v0 + r.v1) / 2.0];
            self.core_quad(
                [[x0, y0], [x0, y1], [x1, y1], [x1, y0]],
                [uv; 4],
                [color; 4],
            );
            self.blend_since(start, Blend::GuiFill(mode, None));
        } else {
            let blend = match mode {
                GuiFill::Alpha => Blend::Alpha,
                GuiFill::Invert => Blend::Invert,
                GuiFill::Additive => Blend::Additive,
            };
            self.fill_native(atlas, [x, y, w, h], color, blend);
        }
    }
    /// A solid rectangle drawn natively with `blend`, never with the pack's `core/gui`: for
    /// fills whose own pipeline replaces `RenderPipelines.GUI` (the End portal, an inverting
    /// crosshair), so their vertices are recorded under that one blend only.
    pub fn fill_native(
        &mut self,
        atlas: &HudAtlas,
        [x, y, w, h]: [f32; 4],
        color: u32,
        blend: Blend,
    ) {
        let start = self.vertices.len();
        let r = atlas.white;
        let u = (r.u0 + r.u1) / 2.0;
        let v = (r.v0 + r.v1) / 2.0;
        self.rect_uv(
            x,
            y,
            w,
            h,
            Rect {
                u0: u,
                v0: v,
                u1: u,
                v1: v,
                ..r
            },
            color,
        );
        self.blend_since(start, blend);
    }
    /// `Font.prepareBackground`: the rectangle behind a world text. Vanilla draws it as an effect
    /// glyph of the text itself, so it is a pack's `core/text` that draws it, not its `core/gui`.
    pub fn text_background(&mut self, atlas: &HudAtlas, rect: [f32; 4], color: u32) {
        let start = self.vertices.len();
        self.fill_native(atlas, rect, color, Blend::Alpha);
        if atlas.text_shaders.has_world()
            && let Some(effect) = atlas.font.page_white()
        {
            stamp_text_effect(&mut self.vertices[start..], effect);
        }
    }
    /// Any four-cornered shape in one colour, corners in order round it.
    pub fn fill_quad(&mut self, atlas: &HudAtlas, corners: [[f32; 2]; 4], color: u32) {
        let w = atlas.white;
        let uv = [(w.u0 + w.u1) / 2.0, (w.v0 + w.v1) / 2.0];
        self.quad(corners, [uv; 4], color);
    }
    /// `GuiGraphicsExtractor.fillGradient`: `top` to `bottom`, down the rectangle.
    pub fn fill_gradient(
        &mut self,
        atlas: &HudAtlas,
        (x, y, w, h): (f32, f32, f32, f32),
        top: u32,
        bottom: u32,
    ) {
        self.fill_corners(atlas, [x, y, w, h], [top, top, bottom, bottom]);
    }
    /// A rectangle blended between its corners' colours: top left, top right, bottom right,
    /// bottom left.
    pub fn fill_corners(&mut self, atlas: &HudAtlas, [x, y, w, h]: [f32; 4], colours: [u32; 4]) {
        let r = atlas.white;
        let uv = [(r.u0 + r.u1) / 2.0, (r.v0 + r.v1) / 2.0];
        let [top_left, top_right, bottom_right, bottom_left] = colours;
        if atlas.gui_shader.is_some() {
            let start = self.vertices.len();
            self.core_quad(
                [[x, y], [x, y + h], [x + w, y + h], [x + w, y]],
                [uv; 4],
                [top_left, bottom_left, bottom_right, top_right],
            );
            self.blend_since(start, Blend::GuiFill(GuiFill::Alpha, None));
            return;
        }
        let p = [[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
        self.core_quad(p, [uv; 4], colours);
    }
}
