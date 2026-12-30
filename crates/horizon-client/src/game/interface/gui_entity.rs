//! A living entity drawn in a mod's screen (`DrawContext::entity`): vanilla's
//! `InventoryScreen.renderEntityInInventoryFollowsMouse` and
//! `renderEntityInInventory`. The entity is drawn by the same route the world
//! draws it with (a mod's renderer for its type, else its model, then the
//! mods' layers), then seen as the inventory's player is (`draw_player_preview`):
//! the box's centre, `size` pixels a block, turned, depth-sorted, back faces
//! culled where the model's render type culls them (as in the world) and lit by
//! `Lighting.ENTITY_IN_UI`.
//!
//! Nothing here runs unless a mod calls `DrawContext::entity`. The buffers and
//! the entities made for `GuiEntity::Kind` are kept per thread and reused, so a
//! screen drawing the same entity every frame makes it once and allocates
//! nothing once the buffers have grown.
use super::{Game, WorldRest, commands::Target, remote::OwnProfile};
use glam::{DVec3, Mat4, Vec3};
use horizon_client::{
    auth::AuthSession,
    hud::{HudBatch, Rect},
    mesher::Vertex,
    mobs::{Mob, Species},
    skins,
};
use horizon_core::{
    geometry::Vec3 as Position,
    nbt::{Compound, JavaString, Tag},
};
use mod_api::{
    GuiEntity, GuiEntityError, GuiEntityLook, GuiEntityView, GuiPlayerProfile,
    GuiPlayerProfileError, GuiPlayerSkinError, Identifier, PlayerEquippedPreviewError, PlayerModel,
    PlayerPreviewEquipment,
};
use std::{
    cell::RefCell,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

/// How many entities made for `GuiEntity::Kind` are kept: a mob page shows a
/// few at once, and a learner's four models.
const KEPT: usize = 8;

/// An entity made for the screen from a type and its data.
struct Made {
    kind: String,
    data: Compound,
    mob: Mob,
}

/// A face of the entity as seen: its depth, corners, UVs, ABGR colour and its
/// place in the model's order.
type SeenQuad = (f32, [[f32; 3]; 4], [[f32; 2]; 4], u32, usize, Option<u32>);

#[derive(Default)]
struct Scratch {
    made: Vec<Made>,
    verts: Vec<Vertex>,
    quads: Vec<SeenQuad>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::default();
}

/// Full bright, as `renderEntityInInventory` draws (`LightTexture.FULL_BRIGHT`).
const FULL_BRIGHT: u32 = 240 | 240 << 8;
const PROFILE_RETRY_DELAY: Duration = Duration::from_secs(5);

/// An on-demand preview shares the normal account fetch and holds no session token of its own.
/// The weak identity prevents a completed lookup from being reused after changing accounts.
#[derive(Default)]
pub(super) struct PlayerPreviewAccount {
    session: Weak<AuthSession>,
    lookup: OwnProfile,
    retry_at: Option<Instant>,
}

impl PlayerPreviewAccount {
    fn textures(
        &mut self,
        auth: Arc<AuthSession>,
    ) -> Result<skins::Textures, GuiPlayerProfileError> {
        let session = Arc::downgrade(&auth);
        if !self.session.ptr_eq(&session) {
            self.session = session;
            self.lookup = OwnProfile::Idle;
            self.retry_at = None;
        }
        self.poll_textures(Instant::now(), |lookup| lookup.poll(Some(auth)))
    }

    fn poll_textures(
        &mut self,
        now: Instant,
        poll: impl FnOnce(&mut OwnProfile),
    ) -> Result<skins::Textures, GuiPlayerProfileError> {
        if self.retry_at.is_some_and(|retry_at| now >= retry_at) {
            self.lookup = OwnProfile::Idle;
            self.retry_at = None;
        }
        poll(&mut self.lookup);
        match &self.lookup {
            OwnProfile::Done(Some(textures)) => Ok(textures.clone()),
            OwnProfile::Done(None) => {
                self.retry_at.get_or_insert(now + PROFILE_RETRY_DELAY);
                Err(GuiPlayerProfileError::Pending)
            }
            _ => Err(GuiPlayerProfileError::Pending),
        }
    }
}

fn preview_profile_textures(
    value: &str,
    signature: skins::Signature,
) -> Result<skins::Textures, GuiPlayerProfileError> {
    let textures = skins::unpack_known(value, signature);
    if textures.signed {
        return Ok(textures);
    }
    // The shared unpacker returns the same empty value for absent textures and invalid data.
    // A valid signed empty map selects the default skin, while a malformed payload is refused.
    let signed_empty = signature == skins::Signature::Signed
        && skins::base64_decode(value)
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .is_some_and(|json| {
                matches!(json.get("textures"), Some(serde_json::Value::Object(map)) if map.is_empty())
            });
    if signed_empty {
        Ok(textures)
    } else {
        Err(GuiPlayerProfileError::BadTexture)
    }
}

/// The turn `look` gives an entity standing in the box centred at `centre`:
/// its body yaw, head yaw and head pitch (degrees, as the mob keeps them), and
/// the pitch the whole entity is tilted by (`cameraOrientation`).
fn turn(look: GuiEntityLook, centre: [f32; 2]) -> (f32, f32, f32, f32) {
    match look {
        GuiEntityLook::At([x, y]) => {
            let x_angle = ((centre[0] - x) / 40.0).atan();
            let y_angle = ((centre[1] - y) / 40.0).atan();
            let body = 180.0 + x_angle * 20.0;
            (body, body + x_angle * 20.0, -y_angle * 20.0, y_angle * 20.0)
        }
        GuiEntityLook::Turned { yaw, pitch } => (180.0 + yaw, 180.0 + yaw, pitch, 0.0),
        // A look a later API adds is drawn facing the viewer until the game knows it.
        _ => (180.0, 180.0, 0.0, 0.0),
    }
}

/// `mob` posed still for the screen with the turn `turn` gives it.
fn pose(mob: &mut Mob, (body, head, pitch, _): (f32, f32, f32, f32)) {
    mob.previous = mob.position;
    mob.body_yaw = body;
    mob.previous_body_yaw = body;
    mob.head_yaw = head;
    mob.previous_head_yaw = head;
    mob.head_pitch = pitch;
    mob.previous_head_pitch = pitch;
    mob.extra.shown_head_pitch = [None; 2];
    // `extractEntityInInventory` divides the size by the entity's scale.
    mob.extra.model_scale = 0.0;
}

impl Game<'_> {
    /// `DrawContext::entity` on a screen's `batch`.
    pub(in crate::game) fn native_draw_entity(
        &self,
        batch: &mut HudBatch,
        entity: &GuiEntity,
        view: GuiEntityView,
    ) -> Result<(), GuiEntityError> {
        // A client's call: a logical server (the integrated server thread too) has no screen.
        if self.is_logical_server() {
            return Err(GuiEntityError::Unavailable);
        }
        if !view.is_drawable() {
            return Err(GuiEntityError::BadView);
        }
        let mut scratch = SCRATCH.with_borrow_mut(std::mem::take);
        let result = self.draw_entity_with(batch, entity, view, &mut scratch);
        SCRATCH.with_borrow_mut(|kept| *kept = scratch);
        result
    }

    /// A preview owns no entity handle. The model and the atlas may be ready while the title
    /// screen is open, and the model's vertex data stays in this draw call.
    pub(in crate::game) fn native_draw_player_skin(
        &self,
        batch: &mut HudBatch,
        texture: &Identifier,
        model: PlayerModel,
        view: GuiEntityView,
    ) -> Result<(), GuiPlayerSkinError> {
        if self.is_logical_server() {
            return Err(GuiPlayerSkinError::Unavailable);
        }
        let centre = view_centre(view).ok_or(GuiPlayerSkinError::BadView)?;
        let rest = self.res.rest.get().ok_or(GuiPlayerSkinError::Unavailable)?;
        let kind = rest
            .player_type
            .as_ref()
            .ok_or(GuiPlayerSkinError::Unavailable)?;
        let owner = mod_api::content::crash::current_native_mod();
        let name = texture.to_string();
        let handle = self
            .dynamic_textures
            .owned_handle(owner, &name, [64, 64])
            .ok_or(GuiPlayerSkinError::BadTexture)?;
        let rect = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 64,
            h: 64,
        };
        let blend_start = batch.blends.len();
        draw_player_model(
            batch,
            (rest, kind),
            (name, rect, model == PlayerModel::Slim),
            view,
            centre,
        )
        .map_err(|_| GuiPlayerSkinError::BadView)?;
        for (_, blend) in batch.blends.iter_mut().skip(blend_start) {
            if let horizon_client::hud::Blend::Depth(clip) = *blend {
                *blend = horizon_client::hud::Blend::DepthDynamicTexture(clip, handle, None);
            }
        }
        Ok(())
    }

    pub(in crate::game) fn native_draw_player_profile(
        &self,
        batch: &mut HudBatch,
        profile: &GuiPlayerProfile,
        view: GuiEntityView,
    ) -> Result<(), GuiPlayerProfileError> {
        if self.is_logical_server() {
            return Err(GuiPlayerProfileError::Unavailable);
        }
        let centre = view_centre(view).ok_or(GuiPlayerProfileError::BadView)?;
        let rest = self
            .res
            .rest
            .get()
            .ok_or(GuiPlayerProfileError::Unavailable)?;
        let kind = rest
            .player_type
            .as_ref()
            .ok_or(GuiPlayerProfileError::Unavailable)?;
        let sprite = self.preview_profile_sprite(profile)?;
        draw_player_model(batch, (rest, kind), sprite, view, centre)
            .map_err(|_| GuiPlayerProfileError::BadView)
    }

    pub(in crate::game) fn native_draw_player_skin_equipped(
        &self,
        batch: &mut HudBatch,
        texture: &Identifier,
        model: PlayerModel,
        equipment: &PlayerPreviewEquipment,
        view: GuiEntityView,
    ) -> Result<(), PlayerEquippedPreviewError> {
        use PlayerEquippedPreviewError as Refused;
        let (kind, centre) = self.equipped_preview_start(view)?;
        let worn = preview_stacks(equipment)?;
        let owner = mod_api::content::crash::current_native_mod();
        let name = texture.to_string();
        let handle = self
            .dynamic_textures
            .owned_handle(owner, &name, [64, 64])
            .ok_or(Refused::BadTexture)?;
        let skin = PreviewSkin {
            name,
            uv: [0.0, 0.0, 1.0, 1.0],
            slim: model == PlayerModel::Slim,
            dynamic: Some(handle),
        };
        self.draw_equipped_player(batch, kind, skin, worn, view, centre)
    }

    pub(in crate::game) fn native_draw_player_profile_equipped(
        &self,
        batch: &mut HudBatch,
        profile: &GuiPlayerProfile,
        equipment: &PlayerPreviewEquipment,
        view: GuiEntityView,
    ) -> Result<(), PlayerEquippedPreviewError> {
        use PlayerEquippedPreviewError as Refused;
        let (kind, centre) = self.equipped_preview_start(view)?;
        let worn = preview_stacks(equipment)?;
        let (name, rect, slim) =
            self.preview_profile_sprite(profile)
                .map_err(|refused| match refused {
                    GuiPlayerProfileError::Pending => Refused::Pending,
                    GuiPlayerProfileError::BadProfile => Refused::BadProfile,
                    GuiPlayerProfileError::BadTexture => Refused::BadTexture,
                    _ => Refused::Unavailable,
                })?;
        let skin = PreviewSkin {
            name,
            uv: [rect.u0, rect.v0, rect.u1, rect.v1],
            slim,
            dynamic: None,
        };
        self.draw_equipped_player(batch, kind, skin, worn, view, centre)
    }

    /// What an equipped preview needs before it looks at its skin.
    fn equipped_preview_start(
        &self,
        view: GuiEntityView,
    ) -> Result<(&Arc<horizon_client::mobs::MobType>, [f32; 2]), PlayerEquippedPreviewError> {
        use PlayerEquippedPreviewError as Refused;
        if self.is_logical_server() {
            return Err(Refused::Unavailable);
        }
        let centre = view_centre(view).ok_or(Refused::BadView)?;
        let kind = self
            .res
            .rest
            .get()
            .and_then(|rest| rest.player_type.as_ref())
            .ok_or(Refused::Unavailable)?;
        Ok((kind, centre))
    }

    /// A player made for the preview alone, with `worn` in its slots, and vanilla's layers for
    /// what it wears and holds.
    fn draw_equipped_player(
        &self,
        batch: &mut HudBatch,
        kind: &Arc<horizon_client::mobs::MobType>,
        skin: PreviewSkin,
        worn: Worn,
        view: GuiEntityView,
        centre: [f32; 2],
    ) -> Result<(), PlayerEquippedPreviewError> {
        let mut mob = Mob::new_remote(u32::MAX, kind.clone(), Position::ZERO, 0.0);
        mob.skin = Some(skin.name.clone());
        mob.slim = skin.slim;
        // A standing player's wings; a new model's are at zero.
        mob.extra.elytra.old = horizon_client::mobs::ElytraAnimation::RESTING;
        mob.extra.elytra.angles = horizon_client::mobs::ElytraAnimation::RESTING;
        let [head, chest, legs, feet, main_hand, off_hand] = worn;
        let armor = [head, chest, legs, feet];
        {
            use horizon_items::equipment::{CHEST, FEET, HEAD, LEGS, MAINHAND, OFFHAND};
            for (slot, stack) in [HEAD, CHEST, LEGS, FEET].into_iter().zip(&armor) {
                mob.extra.set_slot_stack(slot, stack.clone());
            }
            mob.extra.set_slot_stack(MAINHAND, main_hand);
            mob.extra.set_slot_stack(OFFHAND, off_hand);
        }
        let turned = turn(view.look, centre);
        pose(&mut mob, turned);
        let mut scratch = SCRATCH.with_borrow_mut(std::mem::take);
        scratch.verts.clear();
        let out = &mut scratch.verts;
        let atlas = &self.gui.atlas;
        let lookup = |id: &str| {
            if id == skin.name {
                Some(skin.uv)
            } else {
                atlas.sprites.get(id).map(|r| [r.u0, r.v0, r.u1, r.v1])
            }
        };
        let layers = self.stack_armor_layers(&armor);
        // Elytra wings show from both sides, so their glint is kept on both.
        let mut wings = 0..0;
        horizon_client::mobs::cem_anim::in_gui(|| {
            horizon_client::mobs::render::with_dynamic_skin(skin.dynamic, || {
                horizon_client::mobs::render::render_with_hidden(
                    &mob,
                    1.0,
                    DVec3::ZERO,
                    &lookup,
                    FULL_BRIGHT,
                    self.res.mob_data(),
                    &Default::default(),
                    &layers,
                    Default::default(),
                    None,
                    out,
                );
            });
            let chest = armor[1].as_ref().map(|s| &*s.item);
            let start = out.len();
            self.player_elytra_geometry(&mob, chest, DVec3::ZERO, 1.0, FULL_BRIGHT, out);
            wings = start..out.len();
            self.held_item_geometry(&mob, DVec3::ZERO, 1.0, FULL_BRIGHT, false, None, out);
            self.head_item_geometry(&mob, DVec3::ZERO, 1.0, FULL_BRIGHT, false, out);
        });
        let result = emit_gui_geometry(
            batch,
            &mut scratch,
            view,
            centre,
            mob.height(),
            turned.3,
            Some(self.glint_frame),
            std::slice::from_ref(&wings),
        );
        SCRATCH.with_borrow_mut(|kept| *kept = scratch);
        result.map_err(|_| PlayerEquippedPreviewError::BadView)
    }

    fn preview_profile_sprite(
        &self,
        profile: &GuiPlayerProfile,
    ) -> Result<(String, Rect, bool), GuiPlayerProfileError> {
        Ok(match profile {
            GuiPlayerProfile::Local => self.local_profile_sprite()?,
            _ => {
                let key = preview_profile_key(profile).ok_or(GuiPlayerProfileError::BadProfile)?;
                match self.skin_profiles.borrow_mut().state(&key) {
                    skins::Resolve::Pending => return Err(GuiPlayerProfileError::Pending),
                    skins::Resolve::Done(None) => return Err(GuiPlayerProfileError::BadProfile),
                    skins::Resolve::Done(Some(profile)) => self.resolved_profile_sprite(profile)?,
                }
            }
        })
    }

    fn local_profile_sprite(&self) -> Result<(String, Rect, bool), GuiPlayerProfileError> {
        if self.replay.standalone {
            return Err(GuiPlayerProfileError::Unavailable);
        }
        if let Some(auth) = self.auth() {
            let id = auth.uuid;
            let textures = self.player_preview_account.borrow_mut().textures(auth)?;
            return self.profile_texture_sprite(id, &textures);
        }
        if let Some((rgba, slim)) = skins::offline_skin() {
            let name = skins::OFFLINE_SKIN_LOCATION;
            let mut downloader = self.skin_downloads.borrow_mut();
            if let Some(&rect) = self.gui.atlas.sprites.get(name) {
                downloader.drawn(name);
                return Ok((name.into(), rect, *slim));
            }
            downloader.queue_offline_skin(rgba);
            return Err(GuiPlayerProfileError::Pending);
        }
        let uuid = horizon_protocol::crypto::offline_uuid(&self.options.player_name());
        self.default_profile_sprite(uuid)
    }

    fn resolved_profile_sprite(
        &self,
        profile: skins::ResolvedProfile,
    ) -> Result<(String, Rect, bool), GuiPlayerProfileError> {
        let Some((value, signature)) = profile.textures(skins::profile_property_keys()) else {
            return self.default_profile_sprite(profile.id);
        };
        let textures = preview_profile_textures(&value, signature)?;
        self.profile_texture_sprite(profile.id, &textures)
    }

    fn default_profile_sprite(
        &self,
        id: u128,
    ) -> Result<(String, Rect, bool), GuiPlayerProfileError> {
        let name = horizon_client::tab_list::default_skin(id);
        let rect = self
            .gui
            .atlas
            .sprites
            .get(name)
            .copied()
            .ok_or(GuiPlayerProfileError::BadTexture)?;
        Ok((name.into(), rect, name.contains("/slim/")))
    }

    fn profile_texture_sprite(
        &self,
        id: u128,
        textures: &skins::Textures,
    ) -> Result<(String, Rect, bool), GuiPlayerProfileError> {
        let Some(url) = &textures.skin else {
            return self.default_profile_sprite(id);
        };
        let hash = skins::texture_hash(url)
            .filter(|hash| !hash.is_empty())
            .ok_or(GuiPlayerProfileError::BadTexture)?;
        let name = skins::skin_location(&hash);
        let mut downloader = self.skin_downloads.borrow_mut();
        if let Some(&rect) = self.gui.atlas.sprites.get(&name) {
            downloader.drawn(&name);
            return Ok((name, rect, textures.slim));
        }
        match downloader.state(skins::Kind::Skin, url) {
            skins::Download::Failed => Err(GuiPlayerProfileError::BadTexture),
            skins::Download::Pending => Err(GuiPlayerProfileError::Pending),
            skins::Download::Ready => {
                // A downloaded image can lose its atlas slot, for instance on pack reload.
                downloader.again(&name);
                Err(GuiPlayerProfileError::Pending)
            }
        }
    }

    fn draw_entity_with(
        &self,
        batch: &mut HudBatch,
        entity: &GuiEntity,
        view: GuiEntityView,
        scratch: &mut Scratch,
    ) -> Result<(), GuiEntityError> {
        let centre = view_centre(view).ok_or(GuiEntityError::BadView)?;
        let turned = turn(view.look, centre);
        let mut existing;
        let mob: &mut Mob = match entity {
            GuiEntity::Kind { kind, data } => {
                let at = self.made_entity(&mut scratch.made, kind, data)?;
                &mut scratch.made[at].mob
            }
            GuiEntity::Existing(handle) => {
                existing = self.existing_gui_entity(*handle)?;
                &mut existing
            }
            // An entity a later API adds is one this game can't name.
            _ => return Err(GuiEntityError::UnknownType),
        };
        pose(mob, turned);
        scratch.verts.clear();
        self.gui_entity_geometry(mob, &mut scratch.verts);
        let height = mob.height();
        emit_gui_geometry(
            batch,
            scratch,
            view,
            centre,
            height,
            turned.3,
            Some(self.glint_frame),
            &[],
        )
    }

    /// The index in `made` of the entity of `kind` loaded from `data`, made
    /// now when it isn't kept (or its type was replaced by a resource reload).
    fn made_entity(
        &self,
        made: &mut Vec<Made>,
        kind: &str,
        data: &Compound,
    ) -> Result<usize, GuiEntityError> {
        let types = self.res.mob_types();
        let ty = types.get(kind).ok_or(GuiEntityError::UnknownType)?;
        let same = |m: &Made| m.kind == kind && m.data == *data && Arc::ptr_eq(&m.mob.kind, ty);
        if let Some(at) = made.iter().position(same) {
            return Ok(at);
        }
        let mob = self.new_gui_entity(kind, data)?;
        if made.len() == KEPT {
            made.remove(0);
        }
        made.push(Made {
            kind: kind.into(),
            data: data.clone(),
            mob,
        });
        Ok(made.len() - 1)
    }

    /// `entity` prepared for drawing, as `DrawContext::entity` prepares it (a screen scene's
    /// entities too): a new entity of a type made for drawing only, or a copy of the
    /// client's entity as it is this frame. Refused by the same named causes.
    pub(in crate::game) fn prepare_gui_entity(
        &self,
        entity: &GuiEntity,
    ) -> Result<Mob, GuiEntityError> {
        match entity {
            GuiEntity::Kind { kind, data } => self.new_gui_entity(kind, data),
            GuiEntity::Existing(handle) => self.existing_gui_entity(*handle),
            // An entity a later API adds is one this game can't name.
            _ => Err(GuiEntityError::UnknownType),
        }
    }

    /// One copy of the client's entity `handle`, as vanilla's `createRenderState` makes one a
    /// frame.
    fn existing_gui_entity(&self, handle: mod_api::EntityRef) -> Result<Mob, GuiEntityError> {
        let target = self.native_entity_read_target(handle);
        let is_local_player = matches!(&target, Some(Target::Player));
        let found = match target {
            Some(Target::Mob(id)) => self.mobs.iter().find(|m| m.id == id && !m.removed),
            Some(Target::Player) => self.player_model.as_ref(),
            _ => None,
        };
        let mut copy = found.ok_or(GuiEntityError::NoEntity)?.clone();
        if is_local_player {
            copy.id = u32::try_from(self.own_entity_id()).unwrap_or(copy.id);
            // The model knows the off hand's item alone, the inventory its whole stack.
            let off = horizon_items::equipment::OFFHAND;
            if copy.extra.off_hand_id() == self.offhand.as_ref().map(|s| &*s.item) {
                copy.extra.set_slot_stack(off, self.offhand.clone());
            }
        }
        Ok(copy)
    }

    /// A new entity of living type `kind` loaded from `data`, made for drawing only.
    fn new_gui_entity(&self, kind: &str, data: &Compound) -> Result<Mob, GuiEntityError> {
        let types = self.res.mob_types();
        let ty = types.get(kind).ok_or(GuiEntityError::UnknownType)?;
        Ok(if data.is_empty() {
            // Built for drawing only, as a client's copy of a server's mob: no mod part's
            // `register_goals` or behaviour registration runs for a screen's entity.
            Mob::new_remote(u32::MAX, ty.clone(), Position::ZERO, 0.0)
        } else {
            let named = JavaString::from(kind);
            if data
                .get(&JavaString::from("id"))
                .is_some_and(|id| !matches!(id, Tag::String(s) if *s == named))
            {
                return Err(GuiEntityError::BadData);
            }
            let mut tag = data.clone();
            tag.insert("id".into(), Tag::String(named));
            tag.remove(&JavaString::from("Pos"));
            horizon_client::entity_nbt::mob_from_nbt_remote(
                &Tag::Compound(tag),
                types,
                u32::MAX,
                Some(&self.pack.assets.registry),
            )
            .filter(|m| Arc::ptr_eq(&m.kind, ty))
            .ok_or(GuiEntityError::BadData)?
        })
    }

    /// `mob`'s geometry around its feet, as the world draws it: a mod's
    /// renderer for its type in place of its model, else the model; then the
    /// mods' layers. Full bright, seen from its own position.
    pub(in crate::game) fn gui_entity_geometry(&self, mob: &Mob, out: &mut Vec<Vertex>) {
        let p = mob.position;
        self.gui_entity_geometry_at(mob, 1.0, DVec3::new(p.x, p.y, p.z), out);
    }

    /// `gui_entity_geometry` at `partial` into the tick, around `camera`: what a screen
    /// scene's entities submit, in the scene's own coordinates.
    pub(in crate::game) fn gui_entity_geometry_at(
        &self,
        mob: &Mob,
        partial: f32,
        camera: DVec3,
        out: &mut Vec<Vertex>,
    ) {
        self.lone_entity_geometry(mob, partial, camera, FULL_BRIGHT, true, out);
    }

    /// `mob` as a mod draws one in the world (`WorldDrawContext::draw_living`): the same geometry lit
    /// by `light`, with what vanilla's layers hold in its hands and on its head.
    pub(in crate::game) fn world_living_geometry(
        &self,
        mob: &Mob,
        partial: f32,
        camera: DVec3,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        use horizon_client::mobs::render::{EquipmentScope, ModelTintScope, away_from_camera};
        // What a mod hid or tinted of the entity whose draw this may be inside of isn't this one's.
        let _equipment = EquipmentScope::enter(mod_api::EquipmentRender::new());
        let _tint = ModelTintScope::enter(u32::MAX);
        horizon_client::item_render::posed_later(|| {
            away_from_camera(|| {
                self.lone_entity_geometry(mob, partial, camera, light, false, out);
            });
        });
        // The state kept for this copy isn't the level's entity's.
        if super::native_entity_render_state_modifiers::enabled() {
            Self::clear_entity_render_state_cache();
        }
    }

    /// `mob`'s renderer and layers alone, in a screen (`in_gui`) or in the world.
    fn lone_entity_geometry(
        &self,
        mob: &Mob,
        partial: f32,
        camera: DVec3,
        light: u32,
        in_gui: bool,
        out: &mut Vec<Vertex>,
    ) {
        let layer_plan = self.entity_layer_plan(mob);
        // A world draw may be inside another entity's, whose hidden layers aren't this one's.
        let _stock_layers = (!in_gui || !layer_plan.hidden.is_empty()).then(|| {
            horizon_client::mobs::stock_layer_mask::StockLayerScope::enter(layer_plan.hidden)
        });
        let added = layer_plan.layers;
        if super::native_entity_render_state_modifiers::enabled() {
            Self::clear_entity_render_state_cache();
        }
        let mut parts = None;
        // A mod's renderer for the type draws in place of the model only: the mods' layers
        // still follow, as in the world.
        let modded = self.mod_living_renderer_geometry(mob, partial, camera, light, out);
        let atlas = &self.gui.atlas;
        let lookup = |name: &str| atlas.sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        // A screen's entity: custom entity model animations see is_in_gui = 1.
        let worn = self.mob_armor_layers(mob);
        let armor = if horizon_client::mobs::render::avatar(mob) {
            self.worn_armor_layers(mob)
        } else {
            Vec::new()
        };
        // The local player's own model cloned for a screen carries the synthetic
        // id 0 (`Mob::new(0, ..)` in `tick_player_model`): tell a listener the
        // player's server id for it, as the world draw does. Screen-made kinds
        // carry `u32::MAX` and cloned world mobs their server id, so only the
        // local player matches here.
        let _model_posed = self.mod_model_posed_scope(mob.id == 0);
        let dynamic_skin = mob
            .skin
            .as_deref()
            .and_then(|s| self.dynamic_textures.lookup(s).map(|(h, _)| h));
        // What vanilla's own layers draw apart from the model, as `creature_geometry` does.
        let held = !in_gui && !modded && horizon_client::mobs::render::layers_shown(mob);
        // A sulfur cube's shell writes depth: what it swallowed is drawn before it.
        let swallows = mob.species() == Species::SulfurCube;
        if !in_gui && !modded && swallows {
            let base = horizon_client::mobs::render::base_transform(mob, partial, camera);
            self.sulfur_cube_body_geometry(mob, partial, base, light, out);
            if held {
                self.mob_block_geometry(mob, camera, f64::from(partial), light, true, None, out);
            }
        }
        let body = out.len();
        preview_scope(in_gui, || {
            if modded {
                return;
            }
            horizon_client::mobs::render::with_dynamic_skin(dynamic_skin, || {
                horizon_client::mobs::render::render_with_hidden(
                    mob,
                    partial,
                    camera,
                    &lookup,
                    light,
                    self.res.mob_data(),
                    &worn,
                    &armor,
                    Default::default(),
                    added.is_some().then_some(&mut parts),
                    out,
                );
            });
        });
        if !in_gui && !modded {
            horizon_client::mobs::render::mark_glow(mob, &mut out[body..]);
        }
        if held {
            if &*mob.kind.id == "minecraft:player" {
                self.lone_player_layers(mob, camera, partial, light, out);
            } else {
                self.humanoid_mob_wings_geometry(mob, camera, partial, light, out);
            }
            if !swallows {
                self.mob_block_geometry(mob, camera, f64::from(partial), light, true, None, out);
            }
        }
        let local_name = (&*mob.kind.id == "minecraft:player"
            && mob.id as i32 == self.own_entity_id())
        .then(|| self.own_profile_name());
        let stock_context = crate::game::native_entity_layers::StockLayerContext {
            hidden: layer_plan.hidden,
            modded_renderer: modded,
            in_world: !in_gui,
            invisible: mob.is_invisible(),
            hidden_parts: Default::default(),
            first_person: None,
            player_name: local_name
                .as_deref()
                .or_else(|| self.remote_player_name(mob.id)),
            local_player: false,
            in_gui,
        };
        preview_scope(in_gui, || {
            self.mod_layer_geometry(
                mob,
                None,
                parts,
                added,
                stock_context,
                partial,
                camera,
                light,
                out,
            );
        });
    }
}

impl Game<'_> {
    /// `AvatarRenderer`'s cape, ears, wings, shoulder parrot and stuck arrows of a player drawn
    /// in the world by a mod.
    fn lone_player_layers(
        &self,
        mob: &Mob,
        camera: DVec3,
        partial: f32,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        let chest = mob.extra.slot_id(horizon_items::equipment::CHEST);
        if !mob.is_invisible() {
            if !horizon_client::mobs::render::hides_cape(mob, &Default::default()) {
                self.player_cape_geometry(mob, chest, camera, partial, light, out);
            }
            if let Some(name) = self.remote_player_name(mob.id) {
                self.player_ears_geometry(mob, name, camera, partial, light, out);
            }
        }
        self.player_elytra_geometry(mob, chest, camera, partial, light, out);
        self.shoulder_parrots_geometry(mob, camera, partial, light, out);
        self.spin_attack_geometry(mob, camera, partial, light, out);
        self.stuck_in_body_geometry(mob, mob.id as i32, camera, partial, light, out);
    }
}

/// Runs `draw`, in a screen's scope of custom entity model animations when `in_gui`.
fn preview_scope(in_gui: bool, draw: impl FnOnce()) {
    if in_gui {
        horizon_client::mobs::cem_anim::in_gui(draw);
    } else {
        draw();
    }
}

fn preview_profile_key(profile: &GuiPlayerProfile) -> Option<skins::NameOrId> {
    match profile {
        GuiPlayerProfile::ById(id) if *id != 0 => Some(skins::NameOrId::Id(*id)),
        GuiPlayerProfile::ByName(name)
            if (1..=16).contains(&name.len())
                && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') =>
        {
            Some(skins::NameOrId::Name(name.to_ascii_lowercase()))
        }
        _ => None,
    }
}

fn draw_player_model(
    batch: &mut HudBatch,
    (rest, kind): (&WorldRest, &Arc<horizon_client::mobs::MobType>),
    (name, rect, slim): (String, Rect, bool),
    view: GuiEntityView,
    centre: [f32; 2],
) -> Result<(), GuiEntityError> {
    let skin = [rect.u0, rect.v0, rect.u1, rect.v1];
    let mut mob = Mob::new_remote(u32::MAX, kind.clone(), Position::ZERO, 0.0);
    mob.skin = Some(name.clone());
    mob.slim = slim;
    let turned = turn(view.look, centre);
    pose(&mut mob, turned);
    SCRATCH.with_borrow_mut(|scratch| {
        scratch.verts.clear();
        let lookup = |id: &str| (id == name).then_some(skin);
        horizon_client::mobs::cem_anim::in_gui(|| {
            horizon_client::mobs::render::render_with(
                &mob,
                1.0,
                DVec3::ZERO,
                &lookup,
                FULL_BRIGHT,
                &rest.mob_data,
                &Default::default(),
                &[],
                &mut scratch.verts,
            );
        });
        emit_gui_geometry(
            batch,
            scratch,
            view,
            centre,
            mob.height(),
            turned.3,
            None,
            &[],
        )
    })
}

/// The skin an equipped preview wears: an atlas sprite, or a mod's dynamic texture.
struct PreviewSkin {
    name: String,
    uv: [f32; 4],
    slim: bool,
    dynamic: Option<u32>,
}

/// The preview's stacks as the game keeps them: head, chest, legs, feet, main hand, off hand.
type Worn = [Option<horizon_client::items::ItemStack>; 6];

fn preview_stacks(equipment: &PlayerPreviewEquipment) -> Result<Worn, PlayerEquippedPreviewError> {
    let mut worn = Worn::default();
    for (out, stack) in worn.iter_mut().zip([
        &equipment.head,
        &equipment.chest,
        &equipment.legs,
        &equipment.feet,
        &equipment.main_hand,
        &equipment.off_hand,
    ]) {
        if let Some(stack) = stack {
            *out = Some(
                crate::game::api_values::stack_value(stack)
                    .map_err(|_| PlayerEquippedPreviewError::BadEquipment)?,
            );
        }
    }
    Ok(worn)
}

fn view_centre(view: GuiEntityView) -> Option<[f32; 2]> {
    let [x0, y0, x1, y1] = view.rect;
    let centre = [(x0 + x1) / 2.0, (y0 + y1) / 2.0];
    // Finite view values can still overflow once combined.
    (view.is_drawable() && centre.iter().all(|v| v.is_finite())).then_some(centre)
}

fn emit_gui_geometry(
    batch: &mut HudBatch,
    scratch: &mut Scratch,
    view: GuiEntityView,
    centre: [f32; 2],
    height: f32,
    pitch: f32,
    frame: Option<horizon_client::item_render::GlintFrame>,
    no_cull: &[std::ops::Range<usize>],
) -> Result<(), GuiEntityError> {
    // PictureInPictureRenderer: the box centre, (size, size, -size); then
    // the translation and Rz(pi) * Rx(the look's pitch).
    let gui = Mat4::from_translation(Vec3::new(centre[0], centre[1], 0.0))
        * Mat4::from_scale(Vec3::new(view.size, view.size, -view.size))
        * Mat4::from_translation(Vec3::new(0.0, height / 2.0 + view.offset_y, 0.0))
        * Mat4::from_rotation_z(std::f32::consts::PI)
        * Mat4::from_rotation_x(pitch.to_radians());
    if !gui.is_finite() {
        return Err(GuiEntityError::BadView);
    }
    seen_quads(&scratch.verts, gui, &mut scratch.quads);
    let placed = |q: &SeenQuad| q.0.is_finite() && q.1.iter().flatten().all(|v| v.is_finite());
    if !scratch.quads.iter().all(placed) {
        return Err(GuiEntityError::BadView);
    }
    let start = batch.vertices.len();
    let mut textured = false;
    for &(_, p, uv, color, _, handle) in &scratch.quads {
        batch.quad_3d(p, uv, color);
        textured |= handle.is_some();
    }
    let glint = batch.vertices.len();
    if let Some(frame) = frame {
        for (p, uv, glint_uv, armor) in
            super::perspective::preview_glint_quads(&scratch.verts, gui, no_cull, frame)
        {
            batch.quad_3d_glint(p, uv, glint_uv, armor);
        }
    }
    if textured {
        batch.depth_materials_glint_since(
            start,
            glint,
            view.rect,
            scratch.quads.iter().map(|q| q.5),
        );
    } else {
        batch.depth_glint_since(start, glint, view.rect);
    }
    Ok(())
}

/// `verts` seen through `gui`, into `quads` far to near: the faces that look
/// away left out where the world's entity shader drops them
/// (`mesher::culls_back`), each lit by `Lighting.ENTITY_IN_UI`
/// (`entity_in_ui_shade`) from the side facing out, or the seen side of a
/// two-sided quad.
fn seen_quads(verts: &[Vertex], gui: Mat4, quads: &mut Vec<SeenQuad>) {
    quads.clear();
    for (order, q) in verts.as_chunks::<4>().0.iter().enumerate() {
        if q[0].layer & 0xffff == horizon_client::mobs::render::ARMOR_GLINT_ONLY {
            continue;
        }
        let p: [Vec3; 4] =
            std::array::from_fn(|i| gui.transform_point3(Vec3::from_array(q[i].pos)));
        let n = (p[1] - p[0]).cross(p[2] - p[0]);
        // The winding gives inward normals: faces with n.z >= 0 point away.
        let back = n.z >= 0.0;
        if back && horizon_client::mesher::culls_back(q[0].normal) {
            continue;
        }
        // The outward normal; `entity.wgsl` lights the back of a two-sided
        // quad (normal w -127 or -128) by the negated normal, its visible side.
        let outward = -n.normalize_or_zero();
        let two_sided = matches!(q[0].normal[3], -128 | -127);
        let shade = super::perspective::entity_in_ui_shade(if back && two_sided {
            -outward
        } else {
            outward
        });
        let c = q[0].color;
        let ch = |s: u32| ((((c >> s) & 255) as f32 * shade) as u32) << s;
        let color = (c & 0xFF00_0000) | ch(0) | ch(8) | ch(16);
        let depth = p.iter().map(|v| v.z).sum::<f32>() / 4.0;
        // Kept in their order (the HUD pipelines cull neither winding), so
        // the quad splits along the same diagonal from either side.
        quads.push((
            depth,
            p.map(|v| v.to_array()),
            std::array::from_fn(|i| q[i].uv),
            color,
            order,
            horizon_client::gfx::is_dynamic_overlay(q[0].layer)
                .then(|| horizon_client::gfx::dynamic_texture_handle(&q[0])),
        ));
    }
    // Translucent faces over what is behind them; faces at one depth (a layer
    // over its model) keep the model's order. Unstable on (depth, order), so no
    // buffer is allocated and the order is still total.
    quads.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.4.cmp(&b.4)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_preview_checks_names_and_uuids_before_resolving() {
        assert_eq!(
            preview_profile_key(&GuiPlayerProfile::ByName("Preview_42".into())),
            Some(skins::NameOrId::Name("preview_42".into()))
        );
        assert_eq!(
            preview_profile_key(&GuiPlayerProfile::ById(42)),
            Some(skins::NameOrId::Id(42))
        );
        for name in ["", "profile/other", "abcdefghijklmnopqrstuvwxyz", "üser"] {
            assert!(preview_profile_key(&GuiPlayerProfile::ByName(name.into())).is_none());
        }
        assert!(preview_profile_key(&GuiPlayerProfile::ById(0)).is_none());
    }

    #[test]
    fn signed_empty_preview_textures_select_the_default_skin() {
        let empty = skins::pack(&skins::Textures::default());
        assert_eq!(
            preview_profile_textures(&empty, skins::Signature::Signed),
            Ok(skins::Textures::default())
        );
        assert_eq!(
            preview_profile_textures(&empty, skins::Signature::Unsigned),
            Err(GuiPlayerProfileError::BadTexture)
        );
        assert_eq!(
            preview_profile_textures("invalid payload", skins::Signature::Signed),
            Err(GuiPlayerProfileError::BadTexture)
        );
    }

    #[test]
    fn local_preview_retries_a_failed_lookup_after_a_delay_and_keeps_success() {
        let now = Instant::now();
        let mut account = PlayerPreviewAccount::default();
        let mut fetches = 0;
        let mut complete = |lookup: &mut OwnProfile| {
            if matches!(lookup, OwnProfile::Idle) {
                fetches += 1;
                let textures = (fetches > 1).then(skins::Textures::default);
                *lookup = OwnProfile::Done(textures);
            }
        };
        assert_eq!(
            account.poll_textures(now, &mut complete),
            Err(GuiPlayerProfileError::Pending)
        );
        assert_eq!(
            account.poll_textures(now + Duration::from_secs(1), &mut complete),
            Err(GuiPlayerProfileError::Pending)
        );
        assert_eq!(
            account.poll_textures(now + PROFILE_RETRY_DELAY, &mut complete),
            Ok(skins::Textures::default())
        );
        assert_eq!(
            account.poll_textures(now + 2 * PROFILE_RETRY_DELAY, &mut complete),
            Ok(skins::Textures::default())
        );
        assert_eq!(fetches, 2);
    }

    #[test]
    #[ignore = "daily"]
    fn title_profile_previews_draw_a_cached_skin_without_opening_a_world() {
        use crate::game::host::draw::GameDrawContext;
        use mod_api::DrawContext;

        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let saves = tempfile::tempdir().unwrap();
            game.show_title(game.new_title(saves.path().to_path_buf()));
            assert!(game.player.is_none() && game.remote.is_none());
            let auth = Arc::new(AuthSession::new("PreviewFixture", 42, ""));
            let (send, receive) = std::sync::mpsc::channel();
            game.options.split_guest = true;
            game.split_auth = Some(auth.clone());
            *game.player_preview_account.borrow_mut() = PlayerPreviewAccount {
                session: Arc::downgrade(&auth),
                lookup: OwnProfile::Fetching(receive),
                retry_at: None,
            };
            let size = [64, 64];
            let view = GuiEntityView::new(
                [9.0, 7.0, 55.0, 57.0],
                24.0,
                0.0,
                GuiEntityLook::At([32.0, 32.0]),
            );
            let mut batch = HudBatch::scratch(size);
            assert_eq!(
                GameDrawContext::new(game, &mut batch)
                    .player_profile(&GuiPlayerProfile::Local, view),
                Err(GuiPlayerProfileError::Pending),
            );
            assert_eq!(
                GameDrawContext::new(game, &mut batch)
                    .player_profile(&GuiPlayerProfile::ById(0), view),
                Err(GuiPlayerProfileError::BadProfile),
            );
            assert!(batch.vertices.is_empty());

            let hash = "0123456789abcdef".repeat(4);
            let textures = skins::Textures {
                skin: Some(format!("https://textures.minecraft.net/texture/{hash}")),
                slim: true,
                signed: true,
                ..Default::default()
            };
            let location = skins::skin_location(&hash);
            let image = [0, 255, 0, 255].repeat(64 * 64);
            {
                let mut downloader = game.skin_downloads.borrow_mut();
                downloader.remember_image(&location, &image);
                assert!(downloader.again(&location));
            }
            send.send(Some(textures.clone())).unwrap();
            assert!(!game.gui.atlas.sprites.contains_key(&location));
            game.hud_layers(size);
            assert!(game.gui.atlas.sprites.contains_key(&location));
            GameDrawContext::new(game, &mut batch)
                .player_profile(&GuiPlayerProfile::Local, view)
                .unwrap();
            assert!(!batch.vertices.is_empty());

            let signed = skins::ResolvedProfile {
                id: 43,
                name: "OtherFixture".into(),
                properties: vec![(
                    "textures".into(),
                    skins::pack(&textures),
                    Some("fixture".into()),
                )],
            };
            let (name, _, slim) = game.profile_texture_sprite(signed.id, &textures).unwrap();
            assert_eq!(name, location);
            assert!(slim);
            // No key vouches for this signature.
            assert!(matches!(
                game.resolved_profile_sprite(signed.clone()),
                Err(GuiPlayerProfileError::BadTexture),
            ));
            let mut malformed = signed;
            malformed.properties[0].1 = "not a texture property".into();
            assert!(matches!(
                game.resolved_profile_sprite(malformed),
                Err(GuiPlayerProfileError::BadTexture),
            ));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn an_equipped_preview_draws_what_each_slot_shows_and_touches_no_inventory() {
        use crate::game::{api_values::TryIntoApi, host::draw::GameDrawContext};
        use horizon_client::items::ItemStack;
        use mod_api::DrawContext;

        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let size = [320, 240];
            let view = GuiEntityView::new(
                [10.0, 10.0, 90.0, 130.0],
                40.0,
                0.0,
                GuiEntityLook::At([50.0, 40.0]),
            );
            // The default skins lie in the HUD atlas.
            game.hud_layers(size);
            let stack = |id: &str| Some(ItemStack::new(id, 1).try_into_api().unwrap());
            let drawn = |equipment: &PlayerPreviewEquipment| {
                let mut batch = HudBatch::scratch(size);
                GameDrawContext::new(game, &mut batch)
                    .player_profile_equipped(&GuiPlayerProfile::Local, equipment, view)
                    .unwrap();
                batch.vertices.len()
            };
            let bare = drawn(&PlayerPreviewEquipment::new());
            assert!(bare > 0);
            for (slot, id) in [
                (0, "minecraft:diamond_helmet"),
                (0, "minecraft:carved_pumpkin"),
                (1, "minecraft:diamond_chestplate"),
                (1, "minecraft:elytra"),
                (2, "minecraft:iron_leggings"),
                (3, "minecraft:golden_boots"),
                (4, "minecraft:diamond_sword"),
                (5, "minecraft:shield"),
            ] {
                let mut equipment = PlayerPreviewEquipment::new();
                *[
                    &mut equipment.head,
                    &mut equipment.chest,
                    &mut equipment.legs,
                    &mut equipment.feet,
                    &mut equipment.main_hand,
                    &mut equipment.off_hand,
                ][slot] = stack(id);
                assert!(drawn(&equipment) > bare, "{id}");
            }
            // Enchanted wings glint on both of their faces: as many glint vertices as wing ones.
            let mut equipment = PlayerPreviewEquipment::new();
            equipment.chest = stack("minecraft:elytra");
            let wings = drawn(&equipment) - bare;
            let mut enchanted = ItemStack::new("minecraft:elytra", 1);
            enchanted.enchant("minecraft:unbreaking", 1);
            equipment.chest = Some(enchanted.try_into_api().unwrap());
            assert_eq!(drawn(&equipment) - bare, 2 * wings);
            // A chest slot shows no stick.
            let mut equipment = PlayerPreviewEquipment::new();
            equipment.chest = stack("minecraft:stick");
            assert_eq!(drawn(&equipment), bare);
            assert!(game.armor.iter().all(Option::is_none) && game.offhand.is_none());

            let mut batch = HudBatch::scratch(size);
            let empty = GuiEntityView::new([0.0; 4], 40.0, 0.0, GuiEntityLook::At([0.0; 2]));
            assert_eq!(
                GameDrawContext::new(game, &mut batch).player_profile_equipped(
                    &GuiPlayerProfile::Local,
                    &PlayerPreviewEquipment::new(),
                    empty,
                ),
                Err(PlayerEquippedPreviewError::BadView),
            );
            assert_eq!(
                GameDrawContext::new(game, &mut batch).player_profile_equipped(
                    &GuiPlayerProfile::ById(0),
                    &PlayerPreviewEquipment::new(),
                    view,
                ),
                Err(PlayerEquippedPreviewError::BadProfile),
            );
            assert!(batch.vertices.is_empty());
        });
    }

    #[test]
    fn the_cursor_turns_the_entity_as_follows_mouse_does() {
        // The cursor on the centre: facing the viewer, untilted.
        assert_eq!(
            turn(GuiEntityLook::At([50.0, 60.0]), [50.0, 60.0]),
            (180.0, 180.0, 0.0, 0.0)
        );
        // Left of the centre: atan(40 / 40) = pi/4, body 20 of it, head 40.
        let (body, head, pitch, tilt) = turn(GuiEntityLook::At([10.0, 60.0]), [50.0, 60.0]);
        let quarter = std::f32::consts::FRAC_PI_4;
        assert_eq!(
            (body, head),
            (180.0 + quarter * 20.0, 180.0 + quarter * 40.0)
        );
        assert_eq!((pitch, tilt), (0.0, 0.0));
        // Above: the head pitches up (negative) and the whole entity tilts.
        let (_, _, pitch, tilt) = turn(GuiEntityLook::At([50.0, 20.0]), [50.0, 60.0]);
        assert_eq!((pitch, tilt), (-quarter * 20.0, quarter * 20.0));
        let fixed = turn(
            GuiEntityLook::Turned {
                yaw: 30.0,
                pitch: 10.0,
            },
            [0.0; 2],
        );
        assert_eq!(fixed, (210.0, 210.0, 10.0, 0.0));
    }

    /// A quad of four vertices at depth `z` with `normal`, towards the viewer
    /// or (reversed) away from it, its UVs telling the corners apart.
    fn face(z: f32, normal: [i8; 4], toward: bool) -> [Vertex; 4] {
        let v = |pos: [f32; 3], uv: [f32; 2]| Vertex {
            pos,
            uv,
            layer: 0,
            color: 0xFFFF_FFFF,
            light: 0,
            normal,
            glint_uv: [0.0; 2],
        };
        let mut face = [
            v([0.0, 0.0, z], [0.0, 0.0]),
            v([0.0, 1.0, z], [0.0, 1.0]),
            v([1.0, 1.0, z], [1.0, 1.0]),
            v([1.0, 0.0, z], [1.0, 0.0]),
        ];
        if !toward {
            face.reverse();
        }
        face
    }

    #[test]
    fn faces_looking_away_are_culled_and_the_rest_sorted_far_to_near() {
        let cull = horizon_client::mesher::CULL_BACK;
        let mut verts = Vec::new();
        verts.extend(face(2.0, cull, true));
        verts.extend(face(1.0, cull, true));
        verts.extend(face(0.0, cull, false));
        let mut quads = Vec::new();
        seen_quads(&verts, Mat4::IDENTITY, &mut quads);
        let depths: Vec<f32> = quads.iter().map(|q| q.0).collect();
        assert_eq!(depths.len(), 2, "{depths:?}");
        assert!(depths[0] < depths[1]);
    }

    /// `NoCull` model parts (a mob's legs and clothes drawn as single planes)
    /// draw from behind as the world draws them, and layers at the depth of
    /// their model keep the model's order.
    #[test]
    fn double_sided_faces_are_kept_and_equal_depths_keep_the_model_order() {
        let two_sided = [0, 0, 127, -127];
        // A double-sided face seen from behind, nearest of all.
        let mut verts = Vec::from(face(3.0, two_sided, false));
        // Layers over two parts at depths 1 and 2, in the model's order (the
        // alpha byte): enough faces that a sort without a tie-break reorders them.
        for order in 0..64u32 {
            let mut quad = face(1.0 + (order % 2) as f32, two_sided, true);
            for v in &mut quad {
                v.color = order << 24 | 0x00FF_FFFF;
            }
            verts.extend(quad);
        }
        let mut quads = Vec::new();
        seen_quads(&verts, Mat4::IDENTITY, &mut quads);
        assert_eq!(quads.len(), 65, "the face seen from behind is kept");
        assert_eq!(quads.last().unwrap().0, 3.0);
        let order = |depth: f32| -> Vec<u32> {
            quads
                .iter()
                .filter(|q| q.0 == depth)
                .map(|q| q.3 >> 24)
                .collect()
        };
        assert_eq!(order(1.0), (0..64u32).step_by(2).collect::<Vec<_>>());
        assert_eq!(order(2.0), (1..64u32).step_by(2).collect::<Vec<_>>());
    }

    /// `entity.wgsl` lights the back of a two-sided quad as its visible side:
    /// a face turned straight away is as bright as one turned straight at the
    /// viewer. A one-sided shaded quad (w 127) keeps its own normal's light.
    #[test]
    fn the_back_of_a_two_sided_face_is_lit_as_its_visible_side() {
        let shade_of = |normal: [i8; 4], toward: bool| {
            let mut quads = Vec::new();
            seen_quads(&face(0.0, normal, toward), Mat4::IDENTITY, &mut quads);
            quads[0].3 & 0xFF
        };
        let front = shade_of([0, 0, 127, -127], true);
        for w in [-127, -128] {
            assert_eq!(shade_of([0, 0, -127, w], false), front, "w {w}");
        }
        assert!(shade_of([0, 0, -127, 127], false) < front);
    }

    #[test]
    fn views_that_cant_be_drawn_are_refused() {
        let look = GuiEntityLook::At([0.0; 2]);
        assert!(GuiEntityView::new([0.0, 0.0, 50.0, 70.0], 30.0, 0.0625, look).is_drawable());
        assert!(!GuiEntityView::new([0.0, 0.0, 0.0, 70.0], 30.0, 0.0, look).is_drawable());
        assert!(!GuiEntityView::new([0.0, 0.0, 50.0, 70.0], 0.0, 0.0, look).is_drawable());
        assert!(!GuiEntityView::new([0.0, 0.0, 50.0, 70.0], 30.0, f32::NAN, look).is_drawable());
        let nan = GuiEntityLook::Turned {
            yaw: f32::INFINITY,
            pitch: 0.0,
        };
        assert!(!GuiEntityView::new([0.0, 0.0, 50.0, 70.0], 30.0, 0.0, nan).is_drawable());
    }

    #[test]
    #[ignore = "daily"]
    fn a_screen_draws_a_mob_by_type_once_and_refuses_what_it_cant_draw() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let look = GuiEntityLook::At([50.0, 40.0]);
            let view = GuiEntityView::new([26.0, 8.0, 75.0, 78.0], 30.0, 0.0625, look);
            let mut batch = HudBatch::scratch([320, 240]);
            let zombie = GuiEntity::kind("minecraft:zombie");
            assert_eq!(game.native_draw_entity(&mut batch, &zombie, view), Ok(()));
            let once = batch.vertices.len();
            assert!(once > 0, "the zombie's model is drawn");
            let mut data = Compound::new();
            data.insert("IsBaby".into(), Tag::Byte(1));
            let baby = GuiEntity::with_data("minecraft:zombie", data.clone());
            assert_eq!(game.native_draw_entity(&mut batch, &baby, view), Ok(()));
            assert!(batch.vertices.len() > once);
            // Drawn again every frame, each is made once and kept.
            for _ in 0..3 {
                game.native_draw_entity(&mut batch, &zombie, view).unwrap();
                game.native_draw_entity(&mut batch, &baby, view).unwrap();
            }
            assert_eq!(SCRATCH.with_borrow(|s| s.made.len()), 2);
            let spin = GuiEntityLook::Turned {
                yaw: 90.0,
                pitch: 0.0,
            };
            let turned = GuiEntityView::new(view.rect, 30.0, 0.0, spin);
            assert_eq!(game.native_draw_entity(&mut batch, &zombie, turned), Ok(()));
            let before = batch.vertices.len();
            let refused = |entity: &GuiEntity, view| {
                let mut batch = HudBatch::scratch([320, 240]);
                let answer = game.native_draw_entity(&mut batch, entity, view);
                assert!(batch.vertices.is_empty(), "{answer:?} drew nothing");
                answer
            };
            for kind in ["minecraft:no_such_mob", "minecraft:arrow"] {
                let answer = refused(&GuiEntity::kind(kind), view);
                assert_eq!(answer, Err(GuiEntityError::UnknownType), "{kind}");
            }
            data.insert("id".into(), Tag::String("minecraft:skeleton".into()));
            let other = GuiEntity::with_data("minecraft:zombie", data);
            assert_eq!(refused(&other, view), Err(GuiEntityError::BadData));
            let stale = mod_api::EntityRef::new(mod_api::WorldEpoch::new(999), 5);
            assert_eq!(
                refused(&GuiEntity::existing(stale), view),
                Err(GuiEntityError::NoEntity)
            );
            let empty = GuiEntityView::new([26.0, 8.0, 26.0, 78.0], 30.0, 0.0, look);
            assert_eq!(refused(&zombie, empty), Err(GuiEntityError::BadView));
            // Finite values whose sums or products overflow are refused too, drawing nothing.
            let huge = [
                GuiEntityView::new([f32::MAX / 2.0, 0.0, f32::MAX, 100.0], 30.0, 0.0, look),
                GuiEntityView::new([0.0, f32::MAX / 2.0, 100.0, f32::MAX], 30.0, 0.0, look),
                GuiEntityView::new([0.0, 0.0, 100.0, 100.0], f32::MAX, 0.0, look),
                GuiEntityView::new([0.0, 0.0, 100.0, 100.0], 30.0, f32::MAX, look),
            ];
            for view in huge {
                assert!(view.is_drawable(), "{:?}", view.rect);
                assert_eq!(
                    refused(&zombie, view),
                    Err(GuiEntityError::BadView),
                    "{:?}",
                    view.rect
                );
            }
            assert_eq!(batch.vertices.len(), before);
        });
    }
}
