//! Custom names and name tags: thin forwarding shim over `horizon_gameplay::names`.
use super::Game;
use horizon_client::{
    entities::{ArmorStand, ItemFrame},
    font::Patch,
    gfx::JoinedFrusta,
    hud::{HudAtlas, HudVertex},
    items::ItemStack,
    mesher::Vertex,
    mobs::{Mob, Who},
    scoreboard as sb,
    text::Text,
};
use horizon_core::geometry::Vec3;
use horizon_gameplay::names::{self as gp, NamesHost};

pub(super) use horizon_gameplay::names::{Marks, NameTagLayouts, TagStyle};
#[cfg(test)]
pub(super) use horizon_gameplay::names::{NAME_TAG_UNIT, cosmetic_lift, name_tag_at};

impl NamesHost for Game<'_> {
    fn held(&self) -> Option<&ItemStack> {
        self.held()
    }
    fn mobs(&self) -> &[Mob] {
        &self.mobs
    }
    fn mob_mut(&mut self, index: usize) -> Option<&mut Mob> {
        self.mobs.get_mut(index)
    }
    fn drawn_mobs(&self) -> Vec<&Mob> {
        self.drawn_mobs().collect()
    }
    fn armor_stands(&self) -> &[ArmorStand] {
        &self.armor_stands
    }
    fn item_frames(&self) -> &[ItemFrame] {
        &self.item_frames
    }
    fn consume_held(&mut self) {
        self.consume_held();
    }
    fn post_entity_interact_event(&mut self, at: [f64; 3]) {
        let ctx = self.who_context(Some(Who::Player), None);
        self.post_game_event("minecraft:entity_interact", at, ctx);
    }
    fn swing_arm(&mut self) {
        self.swing_arm();
    }
    fn lan_acting_identity(&self) -> Option<(u128, String)> {
        Some((self.lan_acting_uuid?, self.lan_acting_name.clone()?))
    }
    fn native_player_name_entity(
        &mut self,
        player: u128,
        player_name: &str,
        entity_id: u32,
        entity_name: &str,
    ) {
        self.native_player_name_entity(player, player_name, entity_id, entity_name);
    }
    fn scoreboard(&self) -> &sb::Scoreboard {
        &self.score.board
    }
    fn remote_player_names(&self) -> Vec<(u32, &str)> {
        self.remote_player_names()
    }
    fn remote_player_uuid(&self, id: u32) -> Option<u128> {
        self.remote_player_uuid(id)
    }
    fn player_text(&self, name: &str, uuid: u128) -> Text {
        self.player_text(name, uuid)
    }
    fn own_name_tag_enabled(&self) -> bool {
        horizon_hooks::engine::own_name_tag()
    }
    fn camera_type(&self) -> mod_api::CameraType {
        self.camera_type
    }
    fn is_sleeping(&self) -> bool {
        self.sleeping.is_some()
    }
    fn is_spectator(&self) -> bool {
        self.spectator()
    }
    fn own_invisible(&self) -> bool {
        self.own_invisible()
    }
    fn own_render_canceled(&self) -> bool {
        self.own_render_canceled()
    }
    fn player_model(&self) -> Option<&Mob> {
        self.player_model.as_ref()
    }
    fn remote_profile_name(&self) -> Option<&str> {
        self.remote.as_ref().map(|r| r.profile_name.as_str())
    }
    fn acting_player_name(&self) -> &str {
        self.acting_player_name()
    }
    fn hide_gui(&self) -> bool {
        self.ui.hide_gui
    }
    fn mob_hit(&self) -> Option<(usize, f64)> {
        self.mob_hit().map(|(i, d, _)| (i, d))
    }
    fn frame_hit(&self) -> Option<(usize, f64)> {
        self.frame_hit()
    }
    fn before_block(&self, distance: f64) -> bool {
        self.before_block(distance)
    }
    fn player_team(&self) -> Option<&sb::Team> {
        self.player_team()
    }
    fn mob_team_of(&self, m: &Mob) -> Option<&sb::Team> {
        self.mob_team_of(m)
    }
    fn stand_team(&self, id: u32) -> Option<&sb::Team> {
        self.stand_team(id)
    }
    fn render_canceled(&self, id: u32) -> bool {
        self.render_canceled(id)
    }
    fn hides_as_camera(&self, id: u32) -> bool {
        self.hides_as_camera(id)
    }
    fn remote_entity_id(&self) -> Option<u32> {
        self.remote.as_ref().map(|r| r.entity_id as u32)
    }
    fn riding(&self) -> Option<u32> {
        self.riding
    }
    fn remote_vehicle_ids(&self) -> Vec<u32> {
        self.remote_vehicle_ids().collect()
    }
    fn mob_cull_box(&self, m: &Mob, alpha: f64) -> (glam::DVec3, glam::DVec3) {
        super::entity_culling::cull_box(m, alpha)
    }
    fn stand_origin(&self, pos: Vec3) -> glam::DVec3 {
        super::entity_culling::at(pos)
    }
    fn hooks_name_marks(&self, m: &Mob, own: bool) -> Marks {
        self.hooks_name_marks(m, own)
    }
    fn native_render_name_tag(
        &self,
        id: u32,
        kind: &str,
        name_shown: bool,
        visible: &mut bool,
        text: &mut Option<String>,
    ) {
        self.native_render_name_tag(id, kind, name_shown, visible, text);
    }
    fn native_render_name_tag_style(
        &self,
        id: u32,
        kind: &str,
        faded_alpha: &mut Option<u8>,
        exact_light: &mut bool,
    ) {
        self.native_render_name_tag_style(id, kind, faded_alpha, exact_light);
    }
    fn world_light(&self, x: i32, y: i32, z: i32) -> u8 {
        self.world.light(x, y, z)
    }
    fn entity_uuid(&self, id: u32) -> Option<[i32; 4]> {
        self.persist.uuids.get(&id).copied()
    }
    fn view_frustum(&self) -> Option<&JoinedFrusta> {
        self.view_frustum.as_ref()
    }
    fn gui_atlas(&self) -> &HudAtlas {
        &self.gui.atlas
    }
    fn take_name_tag_layouts(&mut self) -> NameTagLayouts {
        std::mem::take(&mut self.name_tag_layouts)
    }
    fn set_name_tag_layouts(&mut self, layouts: NameTagLayouts) {
        self.name_tag_layouts = layouts;
    }
    fn mark_translucent_entity(&self, start: usize, id: &str) {
        Game::mark_translucent_entity(self, start, id);
    }
    fn mark_entity(&self, start: usize, id: &str) {
        Game::mark_entity(self, start, id);
    }
    fn extend_map_patches(&mut self, patches: Vec<Patch>) {
        self.map_patches.extend(patches);
    }
    fn posed_rotation(&self) -> Option<(f32, f32)> {
        self.posed_rotation
    }
    fn yaw_pitch(&self) -> (f32, f32) {
        (self.yaw, self.pitch)
    }
    fn posed_roll(&self) -> f32 {
        self.posed_roll
    }
}

impl Game<'_> {
    pub(super) fn name_mob(&mut self, index: usize) -> bool {
        gp::name_mob(self, index)
    }
    pub(super) fn own_profile_name(&self) -> String {
        gp::own_profile_name(self)
    }
    pub(in crate::game) fn shown_name_tags(&self, camera: glam::DVec3) -> Vec<String> {
        gp::shown_name_tags(self, camera)
    }
    pub(super) fn name_tag_geometry(
        &mut self,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
        see_through: &mut Vec<Vertex>,
    ) {
        gp::name_tag_geometry(self, camera, alpha, out, see_through);
    }
    pub(super) fn name_tag_quads(
        &self,
        o: glam::DVec3,
        lines: &[(Text, f64)],
        text_alpha: u32,
        background: bool,
        text_layer: u32,
        light: u32,
        unit: f32,
        out: &mut Vec<Vertex>,
    ) -> Vec<Patch> {
        gp::name_tag_quads(
            self, o, lines, text_alpha, background, text_layer, light, unit, out,
        )
    }
    pub(super) fn project_name_tag_quads(
        &self,
        o: glam::DVec3,
        lift: f64,
        unit: f32,
        vertices: &[HudVertex],
        behind: usize,
        out: &mut Vec<Vertex>,
    ) {
        gp::project_name_tag_quads(self, o, lift, unit, vertices, behind, out);
    }
}

#[cfg(test)]
#[path = "tests/name_tag_tests.rs"]
mod name_tag_tests;
