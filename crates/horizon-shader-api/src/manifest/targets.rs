//! The pack's WGSL bindings: kept resources, post targets and textures.
use super::pipeline::{Bindings, Stages};
use super::{
    MAX_POST_TARGETS, MAX_TEXTURE_3D_SIZE, MAX_TEXTURE_SPRITES, OUTPUT_SCALES, POST_TARGET_BUDGET,
    PackTexture, RawOption, RawTexture, Stage, TextureSource, pack_identifier, resource_name,
    target_name,
};
use crate::kept::{self, Kept, RawKept, RawResource};

impl Bindings<'_> {
    fn taken(&self, name: &str) -> bool {
        super::taken(
            name,
            self.ray_tracing,
            self.motion,
            self.surface_material,
            self.surface_albedo,
            self.translucent_surface,
            self.hand_mask,
        )
    }

    pub(super) fn check_kept(
        &self,
        raw: Option<RawKept>,
        resources: Vec<RawResource>,
        before_world: Vec<Stage>,
        stages: &Stages<'_>,
        options: &[RawOption],
    ) -> Result<Kept, String> {
        let resets = options
            .iter()
            .filter_map(|o| {
                let reset = o.resets.as_ref()?;
                Some((o.id.clone(), reset.clone()))
            })
            .collect();
        let kept = kept::check(
            raw,
            resources,
            before_world,
            stages.post,
            self.ray_tracing,
            self.motion,
            self.surface_material,
            self.surface_albedo,
            self.translucent_surface,
            self.hand_mask,
            resets,
        )?;
        for (stage, draws) in stages.drawn() {
            kept::drawn(stage, &kept, draws)?;
        }
        check_post_targets(stages.post, self, &kept.resources)?;
        Ok(kept)
    }

    pub(super) fn check_textures(&self, raw: Vec<RawTexture>) -> Result<Vec<PackTexture>, String> {
        let mut textures: Vec<PackTexture> = Vec::with_capacity(raw.len());
        for t in raw {
            // The id is declared in every stage's prelude: a word WGSL reserves would be refused
            // there, at a line of the prelude rather than of the pack.
            if !pack_identifier(&t.id) || self.taken(&t.id) || textures.iter().any(|o| o.id == t.id)
            {
                return Err(format!(
                    "texture id {:?} is not a WGSL identifier, or is declared twice",
                    t.id
                ));
            }
            textures.push(t.check()?);
        }
        Ok(textures)
    }
}

/// `[[post]] scale` and `output`: scales from `OUTPUT_SCALES`, below 1 only with an output,
/// the last pass drawing the picture itself, outputs named as WGSL names no other resource
/// takes (under `[ray_tracing]`, `ray_tracing`, nor its functions'; under `[motion]`, nor the
/// guide's `scene_motion` and `motion_at`), each at one scale, `MAX_POST_TARGETS` at most, and
/// with the R-relative kept textures within `POST_TARGET_BUDGET`. An output naming a kept
/// texture writes it (`kept::kept_targets`).
fn check_post_targets(
    post: &[Stage],
    bindings: &Bindings<'_>,
    kept: &[crate::kept::Resource],
) -> Result<(), String> {
    let kept_targets = crate::kept::kept_targets(post, kept)?;
    let mut targets: Vec<(&str, f32)> = Vec::new();
    for (i, p) in post.iter().enumerate() {
        let scale = p.scale.unwrap_or(1.0);
        if !OUTPUT_SCALES.contains(&scale) {
            return Err(format!(
                "{}: scale {scale} is not one of {OUTPUT_SCALES:?}",
                p.file
            ));
        }
        if i + 1 == post.len() && (p.output.is_some() || scale != 1.0) {
            return Err(format!(
                "{}: the last [[post]] pass draws the picture: no `output` or `scale`",
                p.file
            ));
        }
        let Some(name) = &p.output else {
            if scale != 1.0 {
                return Err(format!("{}: a scaled pass writes an `output`", p.file));
            }
            continue;
        };
        if kept.iter().any(|r| r.name == *name) {
            continue;
        }
        let helper = |r: &&crate::kept::Resource| r.is_float_atomic() && r.names().contains(name);
        if let Some(r) = kept.iter().find(helper) {
            return Err(format!(
                "{}: output {name:?} is a function of the atomic<f32> buffer {:?}",
                p.file, r.name
            ));
        }
        if !target_name(name) || bindings.taken(name) {
            return Err(format!(
                "{}: output {name:?} is not a free WGSL name ([a-z][a-z0-9_]*, at most 32)",
                p.file
            ));
        }
        match targets.iter().find(|t| t.0 == name) {
            Some(&(_, s)) if s != scale => {
                return Err(format!(
                    "{}: output {name:?} is written at two scales",
                    p.file
                ));
            }
            Some(_) => {}
            None => targets.push((name, scale)),
        }
    }
    if targets.len() > MAX_POST_TARGETS {
        return Err(format!(
            "{} [[post]] outputs; a pack may write {MAX_POST_TARGETS}",
            targets.len()
        ));
    }
    check_target_budget(&targets, kept_targets)
}

fn check_target_budget(
    targets: &[(&str, f32)],
    kept_targets: Vec<(&str, crate::kept::Format, f32)>,
) -> Result<(), String> {
    // Count 1/128 × 1/128 tiles so even the smallest output has a nonzero cost.
    // The scales above are exact powers of two. Kept textures have two versions.
    const FULL: u32 = 128 * 128;
    let tiles = |scale: f32| {
        let level = OUTPUT_SCALES
            .iter()
            .position(|&s| s == scale)
            .expect("a checked scale");
        FULL >> (2 * level)
    };
    let mut costs: Vec<(&str, u32)> = targets.iter().map(|&(n, s)| (n, tiles(s))).collect();
    costs.extend(kept_targets.into_iter().map(|(n, format, scale)| {
        let bytes = u32::try_from(format.bytes()).expect("a texel's few bytes");
        (n, tiles(scale) * bytes / 4)
    }));
    let used: u32 = costs.iter().map(|c| c.1).sum();
    if used > FULL * POST_TARGET_BUDGET {
        costs.sort_by_key(|c| std::cmp::Reverse(c.1));
        let largest: Vec<String> = (costs.iter().take(3))
            .map(|&(n, c)| format!("{n} {}", f64::from(c) / f64::from(FULL)))
            .collect();
        return Err(format!(
            "post targets take {} render-size rgba16float textures (an `output` its scale², an \
             R-relative [[resource]] texture 2 × scale² × bytes a texel / 8); a pack may use \
             {POST_TARGET_BUDGET}; largest: {}",
            f64::from(used) / f64::from(FULL),
            largest.join(", ")
        ));
    }
    Ok(())
}

impl RawTexture {
    fn check(self) -> Result<PackTexture, String> {
        let source = match (self.file, self.sprites) {
            (Some(file), None) => {
                if !crate::package::plain_path(&file) || !file.ends_with(".png") {
                    return Err(format!("{file:?} is not a plain path to a .png file"));
                }
                let depth = match self.depth {
                    None => 1,
                    Some(d) if (2..=MAX_TEXTURE_3D_SIZE).contains(&d) => d,
                    Some(d) => {
                        return Err(format!(
                            "texture depth {d}: 2 to {MAX_TEXTURE_3D_SIZE} slices"
                        ));
                    }
                };
                TextureSource::File { file, depth }
            }
            (None, Some(sprites)) => check_sprites(&self.id, self.depth, sprites)?,
            (Some(_), Some(_)) => {
                return Err(format!(
                    "texture {:?} has file and sprites: give one",
                    self.id
                ));
            }
            (None, None) => {
                return Err(format!("texture {:?} needs file or sprites", self.id));
            }
        };
        let linear = match self.filter.as_deref() {
            None | Some("linear") => true,
            Some("nearest") => false,
            Some(f) => return Err(format!("texture filter {f:?}: linear or nearest")),
        };
        let repeat = match self.wrap.as_deref() {
            None | Some("repeat") => true,
            Some("clamp") => false,
            Some(w) => return Err(format!("texture wrap {w:?}: repeat or clamp")),
        };
        Ok(PackTexture {
            id: self.id,
            source,
            linear,
            repeat,
        })
    }
}

fn check_sprites(
    id: &str,
    depth: Option<u32>,
    mut sprites: Vec<String>,
) -> Result<TextureSource, String> {
    if depth.is_some() {
        return Err(format!("texture {id:?}: depth goes with file only"));
    }
    if !(1..=MAX_TEXTURE_SPRITES).contains(&sprites.len()) {
        return Err(format!(
            "texture {id:?}: {} sprites; 1 to {MAX_TEXTURE_SPRITES}",
            sprites.len()
        ));
    }
    for i in 0..sprites.len() {
        let sprite = &sprites[i];
        if sprite.contains('*') {
            return Err(format!(
                "texture {id:?}: the sprite {sprite:?} has a *; name each \
                 sprite, as the list fixes the layers' order and number"
            ));
        }
        if !resource_name(sprite) {
            return Err(format!(
                "texture {id:?}: the sprite {sprite:?} is not `name` or \
                 `namespace:name`"
            ));
        }
        if !sprite.contains(':') {
            sprites[i] = format!("minecraft:{sprite}");
        }
        let name = &sprites[i];
        if sprites[..i].contains(name) {
            return Err(format!(
                "texture {id:?}: the sprite {name:?} is listed twice"
            ));
        }
    }
    Ok(TextureSource::Sprites(sprites))
}
