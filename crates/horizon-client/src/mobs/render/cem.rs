use super::*;

/// The custom model's key of a body model: `main` is the wide player model, `kind.model`.
pub(super) fn cem_key(model_key: &str) -> &str {
    if model_key == "main" {
        "player#main"
    } else {
        model_key
    }
}
/// Every texture [`render_visible`] may look up for `m` now (keep the two in step: a texture
/// drawn but not listed here never gets a random pick): the body's and each layer's, a
/// custom model's own texture beside them (`cem_texture` falls back to the vanilla one when
/// the atlas lacks it, and only the layer a `.jem` was made for takes it, `paints_with_jem`),
/// and the warden's glowing layers (whether they glow this frame or not). Random textures
/// choose a variant for each.
pub fn drawn_textures(m: &Mob, data: &MobData, worn: &WornArmor) -> Vec<String> {
    drawn_textures_picking(m, data, worn, &|key| m.random_textures.model(key))
}

/// [`drawn_textures`] with the custom models' random variants `pick` gives by layer key.
pub fn drawn_textures_picking(
    m: &Mob,
    data: &MobData,
    worn: &WornArmor,
    pick: &dyn Fn(&str) -> u32,
) -> Vec<String> {
    fn push(names: &mut Vec<String>, custom: Option<&crate::mobs::cem::CemLayer>, vanilla: String) {
        if let Some(texture) = custom.and_then(|c| c.texture_for(&vanilla)) {
            names.push(texture.to_owned());
        }
        names.push(vanilla);
        // A bone's own texture picks its variant too (ETF's texture overrides: FA Details'
        // dyed wool).
        if let Some(custom) = custom {
            names.extend(custom.part_textures.iter().map(|(_, t)| t.clone()));
        }
    }
    let cem = data
        .cem
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (model_key, texture) = body(m);
    let cem_key = cem_key(&model_key);
    let mut names = Vec::new();
    let custom_body = (!cem.is_empty())
        .then(|| {
            let key = cem.climate_key(cem_key, m);
            cem.layer_picked(key, pick(key))
        })
        .flatten();
    push(&mut names, custom_body, texture.into_owned());
    let mut all_layers = layers(m, m.age as f32, worn);
    if m.species() == Species::Warden {
        for (model, texture, _) in crate::mobs::warden::emissive_layers(m, 0.0) {
            all_layers.push(Layer {
                model: model.into(),
                texture: texture.into(),
                color: 0,
                full_bright: true,
                scroll: 0.0,
                worn: None,
            });
        }
    }
    let body_keys = [&*model_key, cem_key];
    for (i, layer) in all_layers.iter().enumerate() {
        let custom = (!cem.is_empty())
            .then(|| cem.layer_picked(&layer.model, pick(&layer.model)))
            .flatten()
            .filter(|_| paints_with_jem(&all_layers, i, body_keys));
        push(&mut names, custom, layer.texture.to_string());
    }
    if let Some((model, texture, _)) = energy_swirl(m, 0.0) {
        let custom = (!cem.is_empty())
            .then(|| cem.layer_picked(model, pick(model)))
            .flatten();
        push(&mut names, custom, texture.to_owned());
    }
    names
}
/// The texture a model drawn as `custom` takes: the `.jem`'s when the atlas has it, else
/// `vanilla` (a texture the atlas lacks would hide the model).
pub(super) fn cem_texture<'a>(
    custom: Option<&'a crate::mobs::cem::CemLayer>,
    vanilla: &'a str,
    atlas: Atlas<'_>,
) -> &'a str {
    custom
        .and_then(|c| c.texture_for(vanilla))
        .filter(|t| atlas(t).is_some())
        .unwrap_or(vanilla)
}
/// Custom entity model layer `key` as `m` draws it, falling back to `m`'s vanilla layer.
pub(super) fn resolve_layer<'a>(
    cem: &'a crate::mobs::cem::CemModels,
    m: &'a Mob,
    key: &str,
) -> Option<(
    Option<&'a crate::mobs::cem::CemLayer>,
    &'a std::sync::Arc<Part>,
)> {
    let custom = (!cem.is_empty()).then(|| cem.layer_of(key, m)).flatten();
    let part = match custom {
        Some(custom) => &custom.model,
        None => m.kind.layer(key)?,
    };
    Some((custom, part))
}
/// EMF's biped pose transfer keeps each armour mesh's own pivots. Only named
/// humanoid transforms cross layers, never visibility or pack-local bones.
pub(super) fn pose_armor(body: &Part, poses: &Poses, armor: &Part, out: &mut Poses) {
    *out.get(&armor.name) = poses.pose(body);
    for target in &armor.children {
        let name = target.name.as_str();
        if !matches!(
            name,
            "head" | "body" | "left_arm" | "right_arm" | "left_leg" | "right_leg"
        ) {
            continue;
        }
        let Some(source) = body.children.iter().find(|p| p.name == name) else {
            continue;
        };
        let mut pose = poses.pose(source);
        for (i, value) in pose[..3].iter_mut().enumerate() {
            *value += target.pose[i] - source.pose[i];
        }
        *out.get(name) = pose;
    }
    // Baby leggings have a separate waist beside the empty torso. Move it
    // around the torso pivot as if it were a child, in model pixels.
    if let Some(waist) = armor.children.iter().find(|p| p.name == "waist")
        && let Some(torso) = armor.children.iter().find(|p| p.name == "body")
    {
        let mut pose = out.pose(torso);
        let offset = glam::Vec3::from_slice(&waist.pose) - glam::Vec3::from_slice(&torso.pose);
        let position = posed(glam::Mat4::IDENTITY, pose).transform_point3(offset / 16.0) * 16.0;
        pose[..3].copy_from_slice(&position.to_array());
        *out.get("waist") = pose;
    }
}

/// Resets `poses` onto `part`, applies vanilla animations, any custom CEM animation, and finally
/// `living_model_posed` listeners when any mod subscribes.
pub(super) fn pose_layer(
    animated_body: Option<(&Part, &Poses)>,
    model_key: &str,
    part: &std::sync::Arc<Part>,
    custom: Option<&crate::mobs::cem::CemLayer>,
    m: &Mob,
    alpha: f32,
    s: &anim::State,
    data: &MobData,
    skin: Option<&crate::mobs::skin::Skin>,
    poses: &mut Poses,
) {
    if let Some(skin_ref) = skin
        && let Some((table_id, keys, vals)) = skin_ref.models().cached_default_poses(part)
    {
        poses.reset_from_table(table_id, keys, vals);
    } else {
        poses.reset(part);
    }
    anim::setup(m, s, poses, &data.animations);
    if let Some(animation) = custom.and_then(|c| c.animation.as_ref()) {
        animation.run(m, s, poses);
    } else if let Some((body, body_poses)) = animated_body
        && armor_slot(model_key).is_some()
    {
        pose_armor(body, body_poses, part, poses);
    }
    fire_living_model_posed(m, alpha, model_key, part, poses);
}
/// A bone of a `.jem` that names a texture of its own: the sprite it draws with (the variant
/// the mob wears) and that sprite's emissive overlay. `uv` is `None` when the atlas lacks the
/// texture: the bone and the bones below it then draw with the layer's texture, as EMF draws
/// them with its missing texture rather than the parent's.
pub(super) struct BoneTexture<'a> {
    pub(super) bone: &'a str,
    pub(super) uv: Option<[f32; 4]>,
    pub(super) glow: Option<[f32; 4]>,
}
/// The bones of `custom` that name a texture of their own, with `uv`'s sprite and emissive
/// overlay for it.
pub(super) fn part_textures<'a>(
    custom: Option<&'a crate::mobs::cem::CemLayer>,
    uv: &dyn Fn(&str) -> Option<([f32; 4], Option<[f32; 4]>)>,
) -> Vec<BoneTexture<'a>> {
    custom.map_or(Vec::new(), |c| {
        c.part_textures
            .iter()
            .map(|(bone, texture)| {
                let found = uv(texture);
                BoneTexture {
                    bone: bone.as_str(),
                    uv: found.map(|(uv, _)| uv),
                    glow: found.and_then(|(_, glow)| glow),
                }
            })
            .collect()
    })
}
/// The painter of each bone of `model`, in pre-order: the index in `textured` of the nearest
/// bone at or above it that names a texture the atlas has, or `None` for the layer's own
/// texture (no such bone, or the nearest names one the atlas lacks).
pub(super) fn painters(model: &Part, textured: &[BoneTexture], out: &mut Vec<Option<usize>>) {
    fn walk(
        part: &Part,
        painter: Option<usize>,
        textured: &[BoneTexture],
        out: &mut Vec<Option<usize>>,
    ) {
        let painter = match textured.iter().position(|t| t.bone == part.name) {
            Some(i) => textured[i].uv.map(|_| i),
            None => painter,
        };
        out.push(painter);
        for child in &part.children {
            walk(child, painter, textured, out);
        }
    }
    out.clear();
    walk(model, None, textured, out);
}
/// `from`, with the boxes skipped of every bone of `model` whose painter ([`painters`]) isn't
/// `only`.
pub(super) fn only_painted_by(
    model: &Part,
    painters: &[Option<usize>],
    only: Option<usize>,
    from: &Poses,
    out: &mut Poses,
) {
    fn walk(
        part: &Part,
        painters: &[Option<usize>],
        next: &mut usize,
        only: Option<usize>,
        out: &mut Poses,
    ) {
        let painter = painters.get(*next).copied().flatten();
        *next += 1;
        if painter != only && !part.polygons.is_empty() {
            out.skip_draw(&part.name);
        }
        for child in &part.children {
            walk(child, painters, next, only, out);
        }
    }
    out.copy_from(from);
    walk(model, painters, &mut 0, only, out);
}
/// Whether `layers[i]` is the layer its model's `.jem` was made for, so the `.jem`'s texture
/// paints it: the first drawn with that model (`sheep#wool`, a wolf's armour). Later layers
/// on the same model are overlays (the armour's cracks), like those on the body's model
/// (`body`: eyes, collars, a villager's type and profession), and keep their own textures
/// over the new geometry.
pub(super) fn paints_with_jem(layers: &[Layer], i: usize, body: [&str; 2]) -> bool {
    let key = &*layers[i].model;
    !body.contains(&key) && layers[..i].iter().all(|l| l.model != key)
}
/// The model a mob's body draws with — the packs' custom one when it has one — posed the way
/// the body draws it (the vanilla animation, then the pack's own), with the `attachments`
/// anchors its bones declare. Everything that anchors to a mob — an item in its hand, a
/// block on its head — walks the same tree the player saw.
pub(super) fn posed_body(
    m: &Mob,
    alpha: f32,
    data: &MobData,
) -> (
    std::sync::Arc<Part>,
    anim::PooledPoses,
    Vec<(String, String, [f32; 3])>,
) {
    let s = anim::state(m, alpha);
    let (model_key, _) = body(m);
    let cem = data
        .cem
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let custom = (!cem.is_empty())
        .then(|| cem.layer_of(cem_key(&model_key), m))
        .flatten();
    let model = custom
        .map(|c| &c.model)
        .or(m.skin_3d.as_ref())
        .or_else(|| m.kind.layer(&model_key))
        .unwrap_or(&m.kind.model)
        .clone();
    let mut poses = Poses::pooled();
    let reused = MODEL_POSED_SCOPE.with_borrow(|scope| {
        let Some(body) = scope.as_ref().and_then(|scope| scope.body.as_ref()) else {
            return false;
        };
        if body.id != m.id || body.alpha != alpha || !std::sync::Arc::ptr_eq(&body.model, &model) {
            return false;
        }
        poses.copy_from(&body.poses);
        true
    });
    if !reused {
        pose_layer(
            None, &model_key, &model, custom, m, alpha, &s, data, None, &mut poses,
        );
    }
    let anchors = custom.map_or(Vec::new(), |c| c.anchors.clone());
    (model, poses, anchors)
}
/// The humanoid parts of a body drawn with `poses`, for the mods' post hooks and layers: read from the poses the
/// draw already made, so nothing is posed twice; fixed-size, nothing allocated.
pub fn posed_parts(poses: &Poses) -> Option<mod_api::PosedParts> {
    mod_api::PosedParts::new(|part| {
        let name = part.model_name();
        Some((poses.pose_of(name)?, !poses.is_hidden_named(name)))
    })
}
/// The part of a player's cape layer (`PlayerCapeModel`'s `cape`): hidden by a mod's
/// `render_player_pre`, the player draws no cape this frame (`AvatarRenderState.showCape`).
pub const CAPE_PART: &str = "cape";
/// Whether `hidden` leaves out `m`'s cape: [`CAPE_PART`], on a model that has a cape layer.
pub fn hides_cape(m: &Mob, hidden: &mod_api::HiddenParts) -> bool {
    m.kind.layer("player#cape").is_some() && hidden.contains_named(CAPE_PART)
}
// Validate names against this frame's model before mutating its body poses; the cape is a
// part of the cape layer's model (`hides_cape`), which the body's poses don't hold.
// Return the borrowed name so a repeated refusal never allocates an error string.
pub fn hide_parts<'a>(
    poses: &mut Poses,
    hidden: &'a mod_api::HiddenParts,
    has_cape: bool,
) -> Result<(), &'a str> {
    for name in hidden.names() {
        if poses.pose_of(name).is_none() && !(has_cape && name == CAPE_PART) {
            return Err(name);
        }
    }
    for name in hidden.names() {
        poses.visible(name, false);
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct HiddenPartReports {
    pub(super) names: std::collections::HashMap<String, std::collections::HashSet<String>>,
    pub(super) count: usize,
}

impl HiddenPartReports {
    // Mods can change their eight hidden names between frames. Never evict an entry (which
    // would report it again); after this process-wide budget, suppress new diagnostics too.
    pub(super) const LIMIT: usize = 4096;

    pub(super) fn first(&mut self, kind: &str, name: &str) -> bool {
        if self.count >= Self::LIMIT
            || self
                .names
                .get(kind)
                .is_some_and(|names| names.contains(name))
        {
            return false;
        }
        self.names
            .entry(kind.to_owned())
            .or_default()
            .insert(name.to_owned());
        self.count += 1;
        true
    }
}

pub fn report_unknown_hidden_part(kind: &str, name: &str) {
    // Shared by every renderer, including mirror views and different render threads.
    static REPORTS: std::sync::Mutex<Option<HiddenPartReports>> = std::sync::Mutex::new(None);
    let mut reports = REPORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if reports.get_or_insert_default().first(kind, name) {
        eprintln!("mob {kind}: unknown hidden part {name}");
    }
}
