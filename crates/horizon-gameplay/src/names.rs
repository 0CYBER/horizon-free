//! Custom names: `NameTagItem.interactLivingEntity` and the name tag
//! (`EntityRenderer.submitNameTag`): above the head, facing the camera,
//! on a translucent black background, shown when the name is visible or the
//! mob is under the crosshair within its name-tag distance (64 by default), as its team's name tag
//! visibility allows, in the team's colours, with its score in the
//! objective displayed below names.

pub mod render;

use horizon_client::{
    entities::{ArmorStand, ItemFrame},
    fast_hash::{FxHashMap, FxHashSet},
    font::Patch,
    gfx::JoinedFrusta,
    hud::{HudAtlas, HudBatch, HudVertex, Rect},
    items::ItemStack,
    mobs::{Mob, Species},
    save::uuid_text,
    scoreboard as sb,
    text::Text,
};
use horizon_core::geometry::Vec3;
use std::borrow::Cow;

pub use render::{
    name_tag_camera_basis, name_tag_geometry, name_tag_quads, project_name_tag_quads,
    styled_name_tag_quads_into,
};

/// The world size of one text pixel in a name tag: `Matrix4f.scale(0.025F, -0.025F, 0.025F)`.
pub const NAME_TAG_UNIT: f32 = 0.025;

/// Pixel rects `(x, y, w, h, argb)` drawn before a Horizon player's name
/// (matches `horizon_hooks::players::Mark`).
pub type Mark = &'static [(u8, u8, u8, u8, u32)];

/// Local glyph quads only: camera transforms and lighting stay per frame.
/// Slots follow submission order; comparing the whole styled text also handles entity reorder,
/// team/score changes and native name hooks without keeping entity IDs alive.
#[derive(Default)]
pub struct NameTagLayouts {
    pub(crate) epoch: (u64, u64, bool),
    pub(crate) next: usize,
    pub(crate) lines: Vec<Option<NameTagLine>>,
    pub(crate) batch: Option<HudBatch>,
}

pub(crate) struct NameTagLine {
    text: Text,
    alpha: u32,
    background: bool,
    y: f32,
    behind: usize,
    vertices: Vec<HudVertex>,
}

impl NameTagLayouts {
    pub fn begin_frame(&mut self, atlas: &HudAtlas) {
        let epoch = (
            atlas.revision,
            atlas.font.epoch(),
            horizon_client::lang::bidirectional(),
        );
        if self.epoch != epoch {
            self.lines.clear();
            self.epoch = epoch;
        }
        self.next = 0;
    }

    pub fn end_frame(&mut self) {
        self.lines.truncate(self.next);
    }

    pub fn name_tag(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        text: &Text,
        y: f32,
        alpha: u32,
        background: bool,
    ) -> usize {
        const MAX_LINES: usize = 2048;
        const MAX_VERTICES: usize = 512;
        let slot = self.next;
        self.next += 1;
        let stable =
            text.resolved().spans.iter().all(|span| {
                span.style.obfuscated != Some(true) && span.style.inline_object.is_none()
            }) && text.spans.iter().map(|s| s.text.len()).sum::<usize>() <= 1024;
        if slot < MAX_LINES
            && stable
            && let Some(Some(line)) = self.lines.get(slot)
            && line.text == *text
            && line.alpha == alpha
            && line.background == background
            && line.y == y
        {
            batch.vertices.extend_from_slice(&line.vertices);
            return line.behind;
        }
        let behind = batch.name_tag(
            atlas,
            text,
            y,
            alpha << 24 | 0xFF_FFFF,
            if background { 0x3F00_0000 } else { 0 },
        );
        if slot < MAX_LINES {
            if self.lines.len() <= slot {
                self.lines.resize_with(slot + 1, || None);
            }
            self.lines[slot] =
                (stable && batch.vertices.len() <= MAX_VERTICES).then(|| NameTagLine {
                    text: text.clone(),
                    alpha,
                    background,
                    y,
                    behind,
                    vertices: batch.vertices.clone(),
                });
        }
        behind
    }
}

/// A name tag: where it hangs, its lines (text, lift), the packed light at
/// the entity, whether it is discrete, and optional mod-supplied overrides.
pub struct NameTag {
    pub at: glam::DVec3,
    pub lines: Vec<(Text, f64)>,
    pub light: u8,
    pub discrete: bool,
    pub marks: Marks,
    pub faded_alpha: Option<u8>,
    pub exact_light: bool,
}

/// What a hook draws by a player's name: a mark before it (Horizon's: they play
/// Horizon) and a name tag style.
#[derive(Clone, Copy, Default)]
pub struct Marks {
    pub mark: Option<Mark>,
    pub style: Option<TagStyle>,
    /// How high the cosmetics drawn on their body get above the neck, in model pixels: the tag
    /// goes up over a tall one (`cosmetic_lift`).
    pub top: Option<f32>,
}

/// A cosmetic name tag style: a badge after the name and a line under it.
#[derive(Clone, Copy)]
pub struct TagStyle {
    /// The mark's place in the GUI atlas.
    pub mark: Rect,
    /// The line's colour, `0xrrggbb`.
    pub line: u32,
}

/// Host surface required by custom naming and name-tag collection/rendering.
pub trait NamesHost {
    fn held(&self) -> Option<&ItemStack>;
    fn mobs(&self) -> &[Mob];
    fn mob_mut(&mut self, index: usize) -> Option<&mut Mob>;
    fn drawn_mobs(&self) -> Vec<&Mob>;
    fn armor_stands(&self) -> &[ArmorStand];
    fn item_frames(&self) -> &[ItemFrame];
    fn consume_held(&mut self);
    fn post_entity_interact_event(&mut self, at: [f64; 3]);
    fn swing_arm(&mut self);
    fn lan_acting_identity(&self) -> Option<(u128, String)>;
    fn native_player_name_entity(
        &mut self,
        player: u128,
        player_name: &str,
        entity_id: u32,
        entity_name: &str,
    );
    fn scoreboard(&self) -> &sb::Scoreboard;
    fn remote_player_names(&self) -> Vec<(u32, &str)>;
    fn remote_player_uuid(&self, id: u32) -> Option<u128>;
    fn player_text(&self, name: &str, uuid: u128) -> Text;
    fn own_name_tag_enabled(&self) -> bool;
    fn camera_type(&self) -> mod_api::CameraType;
    fn is_sleeping(&self) -> bool;
    fn is_spectator(&self) -> bool;
    fn own_invisible(&self) -> bool;
    fn own_render_canceled(&self) -> bool;
    fn player_model(&self) -> Option<&Mob>;
    fn remote_profile_name(&self) -> Option<&str>;
    fn acting_player_name(&self) -> &str;
    fn hide_gui(&self) -> bool;
    fn mob_hit(&self) -> Option<(usize, f64)>;
    fn frame_hit(&self) -> Option<(usize, f64)>;
    fn before_block(&self, distance: f64) -> bool;
    fn player_team(&self) -> Option<&sb::Team>;
    fn mob_team_of(&self, m: &Mob) -> Option<&sb::Team>;
    fn stand_team(&self, id: u32) -> Option<&sb::Team>;
    fn render_canceled(&self, id: u32) -> bool;
    fn hides_as_camera(&self, id: u32) -> bool;
    fn remote_entity_id(&self) -> Option<u32>;
    fn riding(&self) -> Option<u32>;
    fn remote_vehicle_ids(&self) -> Vec<u32>;
    fn mob_cull_box(&self, m: &Mob, alpha: f64) -> (glam::DVec3, glam::DVec3);
    fn stand_origin(&self, pos: Vec3) -> glam::DVec3;
    fn hooks_name_marks(&self, m: &Mob, own: bool) -> Marks;
    fn native_render_name_tag(
        &self,
        id: u32,
        kind: &str,
        name_shown: bool,
        visible: &mut bool,
        text: &mut Option<String>,
    );
    fn native_render_name_tag_style(
        &self,
        id: u32,
        kind: &str,
        faded_alpha: &mut Option<u8>,
        exact_light: &mut bool,
    );
    fn world_light(&self, x: i32, y: i32, z: i32) -> u8;
    fn entity_uuid(&self, id: u32) -> Option<[i32; 4]>;
    fn view_frustum(&self) -> Option<&JoinedFrusta>;
    fn gui_atlas(&self) -> &HudAtlas;
    fn take_name_tag_layouts(&mut self) -> NameTagLayouts;
    fn set_name_tag_layouts(&mut self, layouts: NameTagLayouts);
    fn mark_translucent_entity(&self, start: usize, id: &str);
    fn mark_entity(&self, start: usize, id: &str);
    fn extend_map_patches(&mut self, patches: Vec<Patch>);
    fn posed_rotation(&self) -> Option<(f32, f32)>;
    fn yaw_pitch(&self) -> (f32, f32);
    fn posed_roll(&self) -> f32;
}

/// A named name tag names the mob under the crosshair.
pub fn name_mob<H: NamesHost + ?Sized>(h: &mut H, index: usize) -> bool {
    let Some((name, text)) = h
        .held()
        .filter(|held| &*held.item == "minecraft:name_tag")
        .and_then(|held| {
            let text = held.data()?.other("minecraft:custom_name");
            Some((
                held.custom_name()?,
                text.map(horizon_client::entity_nbt::name_text),
            ))
        })
    else {
        return false;
    };
    let (entity_id, entity_name, at) = {
        let Some(m) = h.mob_mut(index) else {
            return false;
        };
        if !m.alive() {
            return false;
        }
        let entity_id = m.id;
        let entity_name = name.clone();
        m.custom_name = Some(name);
        m.custom_name_text = text;
        m.persistent = true;
        (
            entity_id,
            entity_name,
            [m.position.x, m.position.y, m.position.z],
        )
    };
    h.consume_held();
    h.post_entity_interact_event(at);
    h.swing_arm();
    if let Some((player, player_name)) = h.lan_acting_identity() {
        h.native_player_name_entity(player, &player_name, entity_id, &entity_name);
    }
    true
}

/// `Entity.belowNameDisplay`: the score holder's score in the objective
/// shown below names, then a space and the objective's name.
pub fn below_name_text<H: NamesHost + ?Sized>(h: &H, holder: &str) -> Option<Text> {
    let board = h.scoreboard();
    let objective = board.display_objective(sb::SLOT_BELOW_NAME)?;
    let score = board.score(holder, &objective.name)?;
    let format = score
        .number_format
        .clone()
        .or_else(|| objective.number_format.clone())
        .unwrap_or(sb::NumberFormat::Styled(serde_json::json!({})));
    let mut t = Text::empty();
    t.push(format.format(score.value));
    t.push(Text::literal(" "));
    t.push(objective.display_text());
    Some(t)
}

/// The other players' models and names: the players a server sends.
pub fn other_players<H: NamesHost + ?Sized>(h: &H) -> Vec<(&Mob, &str)> {
    let remote_players = h.remote_player_names();
    if remote_players.is_empty() {
        return Vec::new();
    }
    let mobs = h.mobs();
    let mut out = Vec::with_capacity(remote_players.len());
    let indices = first_mob_indices(mobs);
    for (id, name) in remote_players {
        if let Some(&index) = indices.get(&id) {
            out.push((&mobs[index], name));
        }
    }
    out
}

/// Horizon's own name tag extra: the player's own model and name, while that
/// model shows in third person.
pub fn own_name_tag<H: NamesHost + ?Sized>(h: &H) -> Option<(&Mob, String)> {
    if !h.own_name_tag_enabled()
        || h.camera_type().is_first_person()
        || h.is_sleeping()
        || h.is_spectator()
        || h.own_invisible()
        || h.own_render_canceled()
    {
        return None;
    }
    let m = h.player_model()?;
    Some((m, own_profile_name(h)))
}

/// The local player's profile name as others see it.
pub fn own_profile_name<H: NamesHost + ?Sized>(h: &H) -> String {
    match h.remote_profile_name() {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => h.acting_player_name().to_owned(),
    }
}

/// The names the name tags show this frame (the control socket's status).
pub fn shown_name_tags<H: NamesHost + ?Sized>(h: &H, camera: glam::DVec3) -> Vec<String> {
    name_tags(h, camera, 1.0)
        .into_iter()
        .filter_map(|t| t.lines.last().map(|(t, _)| t.plain()))
        .collect()
}

/// Each name tag this frame.
pub fn name_tags<H: NamesHost + ?Sized>(h: &H, camera: glam::DVec3, alpha: f64) -> Vec<NameTag> {
    name_tags_with_hooks(h, camera, alpha, !mod_api::__private::mods().is_empty())
}

pub fn name_tags_with_hooks<H: NamesHost + ?Sized>(
    h: &H,
    camera: glam::DVec3,
    alpha: f64,
    hooks: bool,
) -> Vec<NameTag> {
    collect_name_tags(h, camera, alpha, hooks, None)
}

pub fn collect_name_tags<H: NamesHost + ?Sized>(
    h: &H,
    camera: glam::DVec3,
    alpha: f64,
    hooks: bool,
    frustum: Option<&JoinedFrusta>,
) -> Vec<NameTag> {
    let mobs = h.mobs();
    let armor_stands = h.armor_stands();
    let item_frames = h.item_frames();
    if !hooks
        && mobs.is_empty()
        && armor_stands.is_empty()
        && item_frames.is_empty()
        && own_name_tag(h).is_none()
    {
        return Vec::new();
    }
    let players = other_players(h);
    let own = own_name_tag(h);
    let has_below_name = h
        .scoreboard()
        .display_objective(sb::SLOT_BELOW_NAME)
        .is_some();
    let has_mob_candidates = hooks
        || !players.is_empty()
        || own.is_some()
        || mobs
            .iter()
            .any(|m| m.custom_name.is_some() || m.species() == Species::Mannequin);
    let has_stand_candidates = hooks
        || armor_stands
            .iter()
            .any(|a| a.custom_name.is_some() && a.name_visible);
    let has_frame_candidates = hooks || (!h.hide_gui() && !item_frames.is_empty());
    if !has_mob_candidates && !has_stand_candidates && !has_frame_candidates {
        return Vec::new();
    }
    let mut tags = Vec::new();
    if has_mob_candidates {
        let target = h.mob_hit().map(|(i, _)| mobs[i].id);
        let name_format = hooks && mod_api::__private::listened(mod_api::HookId::PlayerNameFormat);
        let viewer = h.player_team();
        let player_ids = named_by_player_list(&players);
        let named = h.drawn_mobs().into_iter().filter_map(|m| {
            if player_ids.contains(&m.id) {
                return None;
            }
            let name = match &m.custom_name {
                Some(name) => Cow::Borrowed(name.as_str()),
                None if hooks || m.species() == Species::Mannequin => Cow::Borrowed(""),
                None => return None,
            };
            let at = glam::DVec3::new(m.position.x, m.position.y, m.position.z);
            let max = m.name_tag_distance();
            (at.distance_squared(camera) < max * max).then_some((m, name, false))
        });
        let own_id = own.as_ref().map(|(m, _)| m.id);
        let players = players
            .into_iter()
            .filter(|(m, _)| !h.render_canceled(m.id))
            .map(|(m, name)| (m, Cow::Borrowed(name)))
            .chain(own.map(|(m, name)| (m, Cow::Owned(name))))
            .map(|(m, name)| (m, name, true));
        let ridden = collect_vehicle_ids(
            mobs,
            h.remote_vehicle_ids(),
            h.riding(),
            h.remote_entity_id(),
        );
        for (m, name, player) in named.chain(players) {
            if !m.alive() || h.hides_as_camera(m.id) {
                continue;
            }
            let p = name_tag_at(m, alpha);
            let distance_sqr =
                glam::DVec3::new(m.position.x, m.position.y, m.position.z).distance_squared(camera);
            let (lo, hi) = h.mob_cull_box(m, alpha);
            let inflate = glam::DVec3::splat(0.5);
            if !name_tag_in_view(
                frustum,
                distance_sqr,
                (lo - camera - inflate).as_vec3(),
                (hi - camera + inflate).as_vec3(),
                m.name_tag_distance(),
            ) {
                continue;
            }
            let marks = h.hooks_name_marks(m, Some(m.id) == own_id);
            let at = match marks.top {
                Some(top) => p + glam::DVec3::Y * cosmetic_lift(top, m.model_scale()),
                None => p,
            };
            let team = if player {
                h.scoreboard().players_team(&name)
            } else {
                h.mob_team_of(m)
            };
            let invisible = sb::invisible_to(team, viewer, h.is_spectator(), m.is_invisible());
            let discrete = player && m.extra.crouching;
            let view = sb::NameView {
                discrete,
                distance_sqr,
                invisible_to_viewer: invisible,
                hud_hidden: h.hide_gui(),
                is_camera: false,
                is_vehicle: ridden.contains(&m.id),
            };
            let description = (m.species() == Species::Mannequin
                && distance_sqr < m.below_name_distance().powi(2))
            .then(|| m.extra.description.component())
            .flatten()
            .map(|tag| resolve_tag_text(horizon_client::entity_nbt::name_text(&tag)));
            let is_own = Some(m.id) == own_id;
            let name_shown = sb::name_shown(team, viewer, view)
                && (!is_own || !view.is_vehicle)
                && (player || m.name_visible || Some(m.id) == target)
                && (player || m.custom_name.is_some());
            let mut visible = name_shown;
            let mut text = None;
            let mut faded_alpha = None;
            let mut exact_light = false;
            if hooks {
                let kind = if player {
                    "minecraft:player"
                } else {
                    &m.kind.id
                };
                h.native_render_name_tag(m.id, kind, name_shown, &mut visible, &mut text);
                h.native_render_name_tag_style(m.id, kind, &mut faded_alpha, &mut exact_light);
            }
            if !visible {
                if let Some(text) = description {
                    let l = h.world_light(
                        m.position.x.floor() as i32,
                        (m.position.y + f64::from(m.height())).floor() as i32,
                        m.position.z.floor() as i32,
                    );
                    tags.push(NameTag {
                        at: p,
                        lines: vec![(text, 0.0)],
                        light: l,
                        discrete,
                        marks: Marks::default(),
                        faded_alpha,
                        exact_light,
                    });
                }
                continue;
            }
            let member = if player {
                Text::untrusted(&*name)
            } else {
                m.custom_name_text
                    .clone()
                    .unwrap_or_else(|| Text::untrusted(&*name))
            };
            let mut shown = match team {
                Some(t) => t.formatted_name(member),
                None => member,
            };
            if player
                && name_format
                && let Some(uuid) = h.remote_player_uuid(m.id)
            {
                shown = h.player_text(&name, uuid);
            }
            let shown = resolve_tag_text(text.map(Text::untrusted).unwrap_or(shown));
            let mut lines = Vec::new();
            let mut lift = 0.0;
            if m.species() == Species::Mannequin {
                if let Some(text) = description {
                    lines.push((text, 0.0));
                    lift = f64::from(9.0f32 * 1.15 * 0.025);
                }
            } else if has_below_name && distance_sqr < m.below_name_distance().powi(2) {
                let score = if player {
                    below_name_text(h, &name)
                } else {
                    h.entity_uuid(m.id)
                        .and_then(|u| below_name_text(h, &uuid_text(u)))
                };
                if let Some(score) = score {
                    lines.push((resolve_tag_text(score), 0.0));
                    lift = f64::from(9.0f32 * 1.15 * 0.025);
                }
            }
            lines.push((shown, lift));
            let l = h.world_light(
                m.position.x.floor() as i32,
                (m.position.y + f64::from(m.height())).floor() as i32,
                m.position.z.floor() as i32,
            );
            tags.push(NameTag {
                at,
                lines,
                light: l,
                discrete,
                marks,
                faded_alpha,
                exact_light,
            });
        }
        drop(player_ids);
    }
    if has_stand_candidates {
        for a in armor_stands {
            if h.hides_as_camera(a.id) || h.render_canceled(a.id) {
                continue;
            }
            if !hooks && (a.custom_name.is_none() || !a.name_visible) {
                continue;
            }
            let height = f64::from(a.box_size().1);
            let distance_sqr =
                glam::DVec3::new(a.position.x, a.position.y, a.position.z).distance_squared(camera);
            let position = a.render_position(alpha);
            let width = f64::from(a.box_size().0);
            let dragon = a.equipment[5]
                .as_ref()
                .is_some_and(|i| &*i.item == "minecraft:dragon_head");
            let grow = if dragon { 1.0 } else { 0.5 };
            let half = glam::DVec3::new(width / 2.0 + grow, grow, width / 2.0 + grow);
            let origin = h.stand_origin(position) - camera;
            if !name_tag_in_view(
                frustum,
                distance_sqr,
                (origin - half).as_vec3(),
                (origin + glam::DVec3::new(half.x, height + grow, half.z)).as_vec3(),
                a.name_tag_distance(),
            ) {
                continue;
            }
            let team = h.stand_team(a.id);
            let name_shown = a.custom_name.is_some() && a.name_visible;
            let mut visible = name_shown;
            let mut text = None;
            let mut faded_alpha = None;
            let mut exact_light = false;
            if hooks {
                h.native_render_name_tag(
                    a.id,
                    "minecraft:armor_stand",
                    name_shown,
                    &mut visible,
                    &mut text,
                );
                h.native_render_name_tag_style(
                    a.id,
                    "minecraft:armor_stand",
                    &mut faded_alpha,
                    &mut exact_light,
                );
            }
            if !visible {
                continue;
            }
            let name = a.custom_name.clone().unwrap_or_else(Text::empty);
            let shown = match team {
                Some(t) => t.formatted_name(name),
                None => name,
            };
            let shown = resolve_tag_text(text.map(Text::untrusted).unwrap_or(shown));
            let mut lines = Vec::new();
            let mut lift = 0.0;
            if has_below_name
                && distance_sqr < a.below_name_distance().powi(2)
                && let Some(uuid) = h.entity_uuid(a.id)
                && let Some(score) = below_name_text(h, &uuid_text(uuid))
            {
                lines.push((resolve_tag_text(score), 0.0));
                lift = f64::from(9.0f32 * 1.15 * 0.025);
            }
            lines.push((shown, lift));
            let at = a.render_position(alpha);
            let l = h.world_light(
                at.x.floor() as i32,
                (at.y + height).floor() as i32,
                at.z.floor() as i32,
            );
            tags.push(NameTag {
                at: glam::DVec3::new(at.x, at.y + height + 0.5, at.z),
                lines,
                light: l,
                discrete: false,
                marks: Marks::default(),
                faded_alpha,
                exact_light,
            });
        }
    }
    if has_frame_candidates {
        let targeted_frame = (hooks || !h.hide_gui())
            .then(|| h.frame_hit())
            .flatten()
            .filter(|(_, distance)| {
                h.before_block(*distance) && h.mob_hit().is_none_or(|(_, d)| d > *distance)
            })
            .map(|(index, _)| index);
        let frames = if hooks {
            0..item_frames.len()
        } else {
            targeted_frame.map_or(0..0, |index| index..index + 1)
        };
        for index in frames {
            let frame = &item_frames[index];
            if h.hides_as_camera(frame.id) || h.render_canceled(frame.id) {
                continue;
            }
            let name = frame.item.as_ref().and_then(|item| item.custom_name());
            if !hooks && name.is_none() {
                continue;
            }
            let (lo, hi) = frame.bounds();
            let center = glam::DVec3::from_array(std::array::from_fn(|a| (lo[a] + hi[a]) / 2.0));
            if center.distance_squared(camera) < 64.0 * 64.0 {
                let name_shown = !h.hide_gui() && targeted_frame == Some(index) && name.is_some();
                let mut visible = name_shown;
                let mut text = None;
                let mut faded_alpha = None;
                let mut exact_light = false;
                if hooks {
                    h.native_render_name_tag(
                        frame.id,
                        frame.kind(),
                        name_shown,
                        &mut visible,
                        &mut text,
                    );
                    h.native_render_name_tag_style(
                        frame.id,
                        frame.kind(),
                        &mut faded_alpha,
                        &mut exact_light,
                    );
                }
                if !visible {
                    continue;
                }
                let step = frame.step();
                tags.push(NameTag {
                    at: center
                        + glam::DVec3::new(
                            f64::from(step[0] as f32 * 0.3),
                            0.75,
                            f64::from(step[2] as f32 * 0.3),
                        ),
                    lines: vec![(
                        resolve_tag_text(Text::untrusted(text.or(name).unwrap_or_default())),
                        0.0,
                    )],
                    light: h.world_light(
                        center.x.floor() as i32,
                        center.y.floor() as i32,
                        center.z.floor() as i32,
                    ),
                    discrete: false,
                    marks: Marks::default(),
                    faded_alpha,
                    exact_light,
                });
            }
        }
    }
    tags
}

/// Name tags own their text. Keep its spans when there are no legacy codes to resolve.
pub fn resolve_tag_text(text: Text) -> Text {
    match text.resolved() {
        Cow::Borrowed(_) => text,
        Cow::Owned(resolved) => resolved,
    }
}

/// Use the renderer's camera-relative clip test before measuring or emitting text.
pub fn name_tag_in_view(
    frustum: Option<&impl horizon_client::gfx::Cull>,
    distance_sqr: f64,
    min: glam::Vec3,
    max: glam::Vec3,
    max_distance: f64,
) -> bool {
    distance_sqr < max_distance * max_distance
        && frustum.is_none_or(|view| view.intersects(min, max))
}

pub fn first_mob_indices(mobs: &[Mob]) -> FxHashMap<u32, usize> {
    let mut indices = FxHashMap::with_capacity_and_hasher(mobs.len(), Default::default());
    for (index, mob) in mobs.iter().enumerate() {
        indices.entry(mob.id).or_insert(index);
    }
    indices
}

/// Collect entity IDs of all vehicles: entities that have passengers.
pub fn collect_vehicle_ids(
    mobs: &[Mob],
    passenger_vehicles: impl IntoIterator<Item = u32>,
    local_riding: Option<u32>,
    local_entity_id: Option<u32>,
) -> FxHashSet<u32> {
    let mut ridden: FxHashSet<u32> = mobs
        .iter()
        .filter_map(|o| o.extra.mount)
        .chain(mobs.iter().filter_map(|m| m.extra.rider.map(|_| m.id)))
        .chain(passenger_vehicles)
        .collect();
    if let Some(riding) = local_riding {
        ridden.insert(riding);
    }
    if let Some(id) = local_entity_id
        && ridden.contains(&id)
    {
        ridden.insert(0);
    }
    ridden
}

/// The entity ids the player-list pass names, which the custom-name pass must
/// therefore skip.
pub fn named_by_player_list(players: &[(&Mob, &str)]) -> FxHashSet<u32> {
    players.iter().map(|(player, _)| player.id).collect()
}

/// `EntityAttachment.NAME_TAG` of the entity's current pose
/// (`Mob::name_tag_height`), which `SubmitNodeCollector.submitNameTag` lifts
/// 0.5 more, between the last two tick positions.
pub fn name_tag_at(m: &Mob, alpha: f64) -> glam::DVec3 {
    let mut at = m.render_pose(alpha as f32).origin(glam::DVec3::ZERO);
    at.y += m.name_tag_height() + 0.5;
    at
}

/// Horizon: how far a player's name tag goes up so that it clears the tallest cosmetic drawn on
/// them, `top` pixels above the model's neck on a player of `scale`.
pub fn cosmetic_lift(top: f32, scale: f32) -> f64 {
    let item = f64::from(scale) * 0.9375 * (1.501 + f64::from(top) / 16.0);
    let unit = f64::from(NAME_TAG_UNIT);
    let bottom = 1.8 + 0.5 - 10.0 * unit;
    (item + unit - bottom).max(0.0)
}

/// The alpha byte used for faded name tag text: a mod's override, or vanilla's `0x7F`.
pub fn faded_name_tag_alpha(faded_alpha: Option<u8>) -> u32 {
    const FADED: u32 = 0x7F;
    faded_alpha.map_or(FADED, u32::from)
}

/// The packed light used for the opaque pass of a see-through (non-discrete) name tag.
pub fn see_through_name_tag_light(light: u8, exact_light: bool) -> u8 {
    if exact_light {
        light
    } else {
        (light >> 4).max(2) << 4 | (light & 15).max(2)
    }
}

/// `Entity.DATA_CUSTOM_NAME` of a mob named `name`: its component with its style,
/// else the plain text.
pub fn name_component(m: &Mob, name: &str) -> horizon_core::nbt::Tag {
    match &m.custom_name_text {
        Some(text) => horizon_client::scoreboard::component_tag(&text.component()),
        None => horizon_protocol::text::literal(name),
    }
}

#[cfg(test)]
#[path = "names/tests.rs"]
mod tests;
