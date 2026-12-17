//! Glowing entities (`EntityRenderer.extractRenderState`'s outlineColor): which entities
//! appear glowing, in which team colour, and their silhouettes for the renderer's entity
//! outline (`OutlineBufferSource`).
use super::{Game, Vertex};
use horizon_client::{mobs::Mob, scoreboard as sb};

/// `Entity.getTeamColor`: the team's colour, else white.
pub(super) fn team_color(team: Option<&sb::Team>) -> u32 {
    team.and_then(|t| t.color.as_deref())
        .and_then(sb::team_color_rgb)
        .unwrap_or(0xFF_FFFF)
}

impl Game<'_> {
    /// `Entity.isCurrentlyGlowing` of an entity that is not living (an item, a projectile):
    /// its `Glowing` tag, or shared flag 6 as a server sent it.
    pub(super) fn tracked_entity_glowing(&self, id: u32) -> bool {
        self.remote_glowing(id).unwrap_or_else(|| {
            self.persist_raw(id)
                .and_then(|t| horizon_client::save::number(t.get("Glowing")))
                .is_some_and(|b| b != 0)
        })
    }

    /// The outline an entity is drawn with: vanilla's (`Some` team colour when it glows),
    /// then what mods made of it (`native_entity_outline`).
    pub(super) fn entity_outline(&self, id: u32, kind: &str, vanilla: Option<u32>) -> Option<u32> {
        let mut outline = vanilla;
        self.native_entity_outline(id, kind, &mut outline);
        outline.map(|rgb| rgb & 0xFF_FFFF)
    }

    /// The outline of a dropped item or projectile: its `Glowing` flag, in its team's colour.
    pub(super) fn thing_outline(&self, id: u32, kind: &str) -> Option<u32> {
        let vanilla = self
            .tracked_entity_glowing(id)
            .then(|| team_color(self.mob_team(id)));
        self.entity_outline(id, kind, vanilla)
    }

    /// `Display.getTeamColor`: metadata overrides the entity's team color unless it is -1.
    pub(super) fn display_outline(&self, id: u32, kind: &str, glow_color: i32) -> Option<u32> {
        let vanilla = self.tracked_entity_glowing(id).then(|| {
            if glow_color == -1 {
                team_color(self.mob_team(id))
            } else {
                glow_color as u32
            }
        });
        self.entity_outline(id, kind, vanilla)
    }

    /// `Minecraft.shouldEntityAppearGlowing`'s second case: a spectator holding Highlight
    /// Players (`keySpectatorOutlines`, unbound by default) sees every player glow.
    pub(super) fn spectator_highlights(&self, kind: &str) -> bool {
        kind == "minecraft:player"
            && self.player.is_some()
            && self.spectator()
            && self.mapped_key_down("key.spectatorOutlines")
    }

    /// `Minecraft.shouldEntityAppearGlowing` of a mob or another player, with its outline
    /// colour (`getTeamColor`; another player's team goes by name).
    pub(super) fn mob_outline(&self, m: &Mob) -> Option<u32> {
        let glows = m.is_currently_glowing() || self.spectator_highlights(&m.kind.id);
        let vanilla = glows.then(|| {
            let team = if &*m.kind.id == "minecraft:player" {
                self.remote_player_name(m.id)
                    .and_then(|name| self.score.board.players_team(name))
            } else {
                self.mob_team_of(m)
            };
            team_color(team)
        });
        self.entity_outline(m.id, &m.kind.id, vanilla)
    }

    /// Adds one glowing entity's geometry to the outline pass in `rgb`, the textures'
    /// alpha kept (`OutlineBufferSource`'s team-coloured copy of each draw).
    pub(super) fn mark_outline(&self, vertices: &[Vertex], rgb: u32) {
        let color = horizon_client::mobs::render::abgr(rgb);
        self.glowing_vertices.borrow_mut().extend(
            vertices
                .iter()
                .filter(|v| v.layer & 0xffff != horizon_client::mobs::render::ARMOR_GLINT_ONLY)
                .map(|v| Vertex {
                    color,
                    normal: [0; 4],
                    ..*v
                }),
        );
    }
}
