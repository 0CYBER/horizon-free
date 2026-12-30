//! Frame settings and the keys, dependencies and sources of the shader stages.
use super::{
    Blend, Coverage, Fog, Hand, Jitter, MAX_POST_PASSES, POST_SCALES, Primaries, RawFrame,
    RawJitter, RayTracing, Shadow, Stage,
};

// `before_world` is passed separately: kept::check takes ownership of those stages.
pub(super) struct Stages<'a> {
    pub(super) sky: Option<&'a Stage>,
    pub(super) material: Option<&'a Stage>,
    pub(super) vertex: Option<&'a Stage>,
    pub(super) weather: Option<&'a Stage>,
    pub(super) post: &'a [Stage],
    pub(super) tonemap: Option<&'a Stage>,
    pub(super) entity: Option<&'a Stage>,
}

// These features reserve names in the same prelude for every resource kind.
pub(super) struct Bindings<'a> {
    pub(super) ray_tracing: Option<&'a RayTracing>,
    pub(super) motion: bool,
    pub(super) surface_material: bool,
    pub(super) surface_albedo: bool,
    pub(super) translucent_surface: bool,
    pub(super) hand_mask: bool,
}

pub(super) struct Frame {
    pub(super) blend: Blend,
    pub(super) primaries: Primaries,
    pub(super) material_coverage: Coverage,
    pub(super) material_translucent_coverage: Coverage,
    pub(super) entity_coverage: Coverage,
    pub(super) entity_hand: Hand,
    pub(super) fog: Fog,
    pub(super) jitter: Jitter,
    pub(super) engine_antialiasing: bool,
    pub(super) option: Option<String>,
}

pub(super) fn check_frame(frame: RawFrame, stages: &Stages<'_>) -> Result<Frame, String> {
    let blend = match frame.blend.as_deref() {
        None | Some("gamma") => Blend::Gamma,
        Some("linear") => Blend::Linear,
        Some(b) => return Err(format!("frame.blend {b:?}: gamma or linear")),
    };
    let primaries = match frame.primaries.as_deref() {
        None | Some("bt709") => Primaries::Bt709,
        Some("bt2020") if blend == Blend::Linear => Primaries::Bt2020,
        Some("bt2020") => {
            return Err(
                "frame.primaries \"bt2020\" needs blend = \"linear\": a change of primaries is \
                 only right in linear light, and a gamma frame takes Horizon's own draws \
                 without a decode"
                    .into(),
            );
        }
        Some(p) => return Err(format!("frame.primaries {p:?}: bt709 or bt2020")),
    };
    let material_coverage = Coverage::parse(
        stages.material.and_then(|s| s.coverage.as_deref()),
        "material.coverage",
        Coverage::Engine,
    )?;
    let material_translucent_coverage = Coverage::parse(
        stages
            .material
            .and_then(|s| s.translucent_coverage.as_deref()),
        "material.translucent_coverage",
        material_coverage,
    )?;
    let entity_coverage = Coverage::parse(
        stages.entity.and_then(|s| s.coverage.as_deref()),
        "entity.coverage",
        Coverage::Engine,
    )?;
    let entity_hand = Hand::parse(stages.entity)?;
    let fog = match frame.fog.as_deref() {
        None | Some("engine") => Fog::Engine,
        Some("pack") => Fog::Pack,
        Some(f) => return Err(format!("frame.fog {f:?}: engine or pack")),
    };
    let jitter = match frame.jitter {
        None | Some(RawJitter::On(false)) => Jitter::Off,
        Some(RawJitter::On(true)) => Jitter::On,
        Some(RawJitter::While(id)) => Jitter::While(id),
    };
    let engine_antialiasing = match frame.antialiasing.as_deref() {
        None => false,
        Some("engine") => true,
        Some(a) => return Err(format!("frame.antialiasing {a:?}: engine, or no key")),
    };
    if engine_antialiasing && stages.post.is_empty() {
        return Err(
            "frame.antialiasing needs [[post]]: without it Horizon resolves the world already"
                .into(),
        );
    }
    Ok(Frame {
        blend,
        primaries,
        material_coverage,
        material_translucent_coverage,
        entity_coverage,
        entity_hand,
        fog,
        jitter,
        engine_antialiasing,
        option: frame.option,
    })
}

impl Stages<'_> {
    pub(super) fn drawn(&self) -> impl Iterator<Item = (&Stage, &'static str)> {
        [
            (self.material, "the terrain draws"),
            (self.entity, "the entities draw"),
            (self.sky, "the sky draws"),
        ]
        .into_iter()
        .filter_map(|(stage, draws)| stage.map(|s| (s, draws)))
    }

    fn non_entity<'a>(&'a self, before_world: &'a [Stage]) -> impl Iterator<Item = &'a Stage> {
        self.sky
            .into_iter()
            .chain(self.material)
            .chain(self.vertex)
            .chain(self.weather)
            .chain(self.post)
            .chain(self.tonemap)
            .chain(before_world)
    }

    fn non_material<'a>(&'a self, before_world: &'a [Stage]) -> impl Iterator<Item = &'a Stage> {
        self.sky
            .into_iter()
            .chain(self.vertex)
            .chain(self.weather)
            .chain(self.post)
            .chain(self.tonemap)
            .chain(self.entity)
            .chain(before_world)
    }

    pub(super) fn non_sky<'a>(
        &'a self,
        before_world: &'a [Stage],
    ) -> impl Iterator<Item = &'a Stage> {
        self.material
            .into_iter()
            .chain(self.vertex)
            .chain(self.weather)
            .chain(self.post)
            .chain(self.tonemap)
            .chain(self.entity)
            .chain(before_world)
    }

    pub(super) fn check_keys(&self, before_world: &[Stage]) -> Result<(), String> {
        if self.sky.is_none()
            && self.material.is_none()
            && self.weather.is_none()
            && self.post.is_empty()
            && self.tonemap.is_none()
            && self.entity.is_none()
        {
            return Err("no stage: give it a [sky], a [material], a [weather], a [[post]], an [entity] or a [tonemap]"
                    .into());
        }
        if self.vertex.is_some() && self.material.is_none() {
            return Err("[vertex] needs a [material]: they draw terrain together".into());
        }
        // Check one key across all stages at a time: its diagnostic takes priority.
        if self
            .sky
            .into_iter()
            .chain(self.vertex)
            .chain(self.material)
            .chain(self.weather)
            .chain(self.post)
            .chain(self.tonemap)
            .chain(self.entity)
            .chain(before_world)
            .any(|s| s.fog.is_some())
        {
            return Err(
                "[material] fog is gone: [frame] fog = \"pack\" for a pack that fogs its stages \
                 itself (the entity stage too), else leave it out and Horizon fogs them"
                    .into(),
            );
        }
        if self
            .sky
            .into_iter()
            .chain(self.vertex)
            .chain(self.weather)
            .chain(self.post)
            .chain(self.tonemap)
            .any(|s| s.coverage.is_some())
        {
            return Err("`coverage` is a key of [material] and [entity] only".into());
        }
        if self.non_entity(before_world).any(|s| s.hand.is_some()) {
            return Err("`hand` is a key of [entity] only".into());
        }
        if self.non_entity(before_world).any(|s| s.surface.is_some()) {
            return Err("`surface` is a key of [entity] only".into());
        }
        if self
            .non_entity(before_world)
            .any(|s| s.entity_maps.is_some())
        {
            return Err("`entity_maps` is a key of [entity] only".into());
        }
        if self
            .non_material(before_world)
            .any(|s| s.translucent_coverage.is_some())
        {
            return Err("`translucent_coverage` is a key of [material] only".into());
        }
        if self.non_material(before_world).any(|s| {
            s.surface_material.is_some()
                || s.surface_albedo.is_some()
                || s.translucent_surface.is_some()
        }) {
            return Err(
                "`surface_material`, `surface_albedo` and `translucent_surface` are keys of \
                 [material] only"
                    .into(),
            );
        }
        self.check_pass_keys(before_world)
    }

    fn check_pass_keys(&self, before_world: &[Stage]) -> Result<(), String> {
        if self
            .material
            .into_iter()
            .chain(self.vertex)
            .chain(self.tonemap)
            .chain(self.entity)
            .chain(before_world)
            .any(|s| s.scale.is_some() || s.output.is_some())
            || self.sky.is_some_and(|s| s.output.is_some())
        {
            return Err("`scale` and `output` are keys of [[post]] only (and `scale` of [sky] and [reflection])".into());
        }
        if self
            .sky
            .into_iter()
            .chain(self.material)
            .chain(self.vertex)
            .chain(self.weather)
            .chain(self.tonemap)
            .chain(self.entity)
            .any(|s| s.option.is_some())
        {
            return Err(
                "`option` is a key of [[post]], [[before_world]] and [[resource]] only".into(),
            );
        }
        // `[sky] scale`: the sky is drawn at that share of the world's size and stretched over it.
        if let Some(scale) = self.sky.and_then(|s| s.scale)
            && !POST_SCALES.contains(&scale)
        {
            return Err(format!("[sky] scale {scale} is not one of {POST_SCALES:?}"));
        }
        // Compute keys: `[[post]]` and `[[before_world]]` only, and `reads` the drawn stages'
        // too, which `kept::check` reads.
        let computes = |s: &Stage| {
            s.compute || s.dispatch.is_some() || s.workgroup.is_some() || !s.writes.is_empty()
        };
        let reads = |s: &Stage| computes(s) || !s.reads.is_empty();
        if self
            .vertex
            .into_iter()
            .chain(self.weather)
            .chain(self.tonemap)
            .any(reads)
            || self.drawn().any(|(s, _)| computes(s))
        {
            return Err(
                "`compute`, `dispatch`, `workgroup`, `reads` and `writes` are keys of [[post]] \
                 and [[before_world]], and `reads` of [material], [entity] and [sky]: they draw \
                 with kept resources, compute passes write them"
                    .into(),
            );
        }
        Ok(())
    }

    pub(super) fn check_guides(
        &self,
        before_world: &[Stage],
        bindings: &Bindings<'_>,
    ) -> Result<(), String> {
        let tracer = !self.post.is_empty()
            || self.material.is_some()
            || self.entity.is_some()
            || !before_world.is_empty();
        if bindings.ray_tracing.is_some() && !tracer {
            return Err(
                "[ray_tracing] needs a [[post]] pass, a [[before_world]] pass, a [material] or an \
                 [entity] stage: `trace` is theirs"
                    .into(),
            );
        }
        if bindings.motion && self.post.is_empty() {
            return Err(
                "[motion] needs a [[post]] pass: the motion guide is the post stage's".into(),
            );
        }
        Ok(())
    }

    pub(super) fn check_passes(
        &self,
        before_world: &[Stage],
        blocks: bool,
        post_opaque: bool,
    ) -> Result<(), String> {
        if blocks && self.post.is_empty() && before_world.is_empty() {
            return Err(
                "blocks needs a [[post]] or [[before_world]] pass: `block_at` is theirs".into(),
            );
        }
        let passes = self.post.iter().filter(|p| !p.compute).count();
        if post_opaque && passes == 0 {
            return Err("post_opaque needs a raster [[post]] pass".into());
        }
        if passes > MAX_POST_PASSES {
            return Err(format!(
                "{passes} post passes; a pack may chain {MAX_POST_PASSES}"
            ));
        }
        Ok(())
    }

    pub(super) fn check_sources(
        &self,
        shared: &[String],
        shadow: Option<&Shadow>,
        before_world: &[Stage],
    ) -> Result<(), String> {
        let stages = self.sky.into_iter().chain(self.non_sky(before_world));
        for file in shared
            .iter()
            .chain(shadow.and_then(|s| s.file.as_ref()))
            .chain(shadow.and_then(|s| s.entity_file.as_ref()))
            .chain(stages.flat_map(|s| s.files.iter().chain(std::iter::once(&s.file))))
        {
            if !crate::package::plain_path(file) || !file.ends_with(".wgsl") {
                return Err(format!("{file:?} is not a plain path to a .wgsl file"));
            }
        }
        Ok(())
    }
}
