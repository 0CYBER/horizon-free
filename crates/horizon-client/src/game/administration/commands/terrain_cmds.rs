//! `/forceload`, `/fillbiome`, `/worldborder` and `/loot`.
use super::{Context, Game, R, Target, command_host::loot::LootTargets, err};
#[cfg(test)]
use horizon_client::items::ItemStack;
#[cfg(test)]
use horizon_core::position::ChunkPos;
pub(in crate::game) use horizon_gameplay::commands::loot::loot_location_block;
#[cfg(test)]
use horizon_gameplay::commands::loot::loot_replace_slot_item;

/// Whose hand `LootCommand.getSourceHandItem` reads a `mainhand` or `offhand` tool from.
#[derive(Debug, PartialEq)]
pub(super) enum HandSource {
    /// A living entity: its hand (`LivingEntity.getItemBySlot`).
    Holder(Target),
    /// A source without an entity (a command block, a function run as the server):
    /// `getEntityOrException`'s `permissions.requires.entity`.
    NoEntity,
    /// Any other entity: `commands.drop.no_held_items`.
    CannotHold(Target),
}

/// `getSourceHandItem` for a command whose source is `source` (None: no source at all, the player in place's own
/// command; Some(None): a source without an entity). `kind` is the type of a source kept as its saved data
/// (`Target::Other`): the ones known not to be living entities hold nothing, and any other such kind is read as
/// before, so no command that worked starts failing for a type Horizon doesn't simulate.
pub(super) fn hand_source(source: Option<Option<Target>>, kind: &str) -> HandSource {
    let living = |t: Target| match t {
        Target::Player
        | Target::Guest(_)
        | Target::Mob(_)
        | Target::Stand(_)
        | Target::Dragon(_) => true,
        Target::Other(_) => !matches!(
            kind,
            "minecraft:marker"
                | "minecraft:block_display"
                | "minecraft:item_display"
                | "minecraft:text_display"
                | "minecraft:interaction"
        ),
        _ => false,
    };
    match source {
        None => HandSource::Holder(Target::Player),
        Some(None) => HandSource::NoEntity,
        Some(Some(t)) if living(t) => HandSource::Holder(t),
        Some(Some(t)) => HandSource::CannotHold(t),
    }
}

impl Game<'_> {
    // ---- /forceload ----------------------------------------------------------

    pub(super) fn column_arg(&self, ctx: &Context, name: &str) -> R<[i32; 2]> {
        let c = self
            .coords(ctx, name)
            .ok_or_else(|| err("argument.pos2d.incomplete", &[]))?;
        let p = self.resolve_coords(&c);
        Ok([p[0].floor() as i32, p[2].floor() as i32])
    }
    /// `ForceLoadCommand.changeForceLoad`: update and load each newly forced column in order.
    pub(super) fn cmd_forceload(&mut self, id: &str, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::forceload::forceload(self, id, ctx)
    }

    // ---- /fillbiome ----------------------------------------------------------------

    pub(super) fn cmd_fillbiome(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::fillbiome::fillbiome(self, ctx)
    }

    /// The tail of a biome change: the columns in `touched` are saved and re-meshed, and the
    /// players who see `columns` are sent their new biomes (`ChunkMap.resendBiomesForChunks`), in
    /// the order the columns were gathered (z, then x). Shared by `/fillbiome` and
    /// `level_set_biome`.
    pub(in crate::game) fn commit_biome_columns(
        &mut self,
        touched: &std::collections::HashSet<(i32, i32)>,
        columns: &[(i32, i32)],
    ) {
        for key in touched {
            self.world.mark_dirty(*key);
            for sy in 0..self.world.layout().sections() as i32 {
                self.world.dirty_sections.insert((key.0, sy, key.1));
            }
        }
        if let Some(host) = self.lan.as_mut() {
            host.hub.resend_biomes(&self.world, columns);
        }
    }
    /// Set the biome cell holding `pos` (a 4x4x4 cell, `QuartPos`) to the biome named `biome`
    /// (`minecraft:plains`), as `/fillbiome` does for one cell: the chunk is saved, re-meshed and
    /// resent. False for an unknown biome, an unloaded or out-of-height position, or a cell that
    /// already has it.
    /// Tentative reads see the new cells inside a transaction. Abort restores the cells
    /// without publishing. Saving, remeshing and resending wait for the outermost commit,
    /// once per column. Outside a transaction they run immediately.
    pub(in crate::game) fn set_biome_at(&mut self, pos: [i32; 3], biome: &str) -> bool {
        match self.write_biome_at(pos, biome) {
            Some(key) => {
                self.after_commit_here(super::super::transactions::After::Biome(key));
                true
            }
            None => false,
        }
    }
    /// `set_biome_at` without the column resend: the changed cell's column, None when nothing changed.
    pub(in crate::game) fn write_biome_at(
        &mut self,
        pos: [i32; 3],
        biome: &str,
    ) -> Option<(i32, i32)> {
        let target = world_biomes!(self)
            .list
            .iter()
            .position(|b| b.name == biome)?;
        let key = (pos[0] >> 4, pos[2] >> 4);
        let chunk = self.world.chunks.get(&key)?;
        if !self.world.shape.contains_y(pos[1])
            || usize::from(chunk.biome(pos[0], pos[1], pos[2])) == target
        {
            return None;
        }
        self.journal_biome(pos);
        let qy =
            ((pos[1] - self.world.bottom_y()) >> 2).clamp(0, self.world.layout().height() / 4 - 1);
        self.world.chunks.mutate_chunk(key, |chunk| {
            let chunk = std::sync::Arc::make_mut(chunk);
            chunk.set_biome_cell((pos[0] & 15) >> 2, qy, (pos[2] & 15) >> 2, target as u16);
        });
        Some(key)
    }

    // ---- /worldborder -----------------------------------------------------------------------

    /// Every tick: the size change, the wall the player cannot pass and
    /// damage outside the border.
    /// `BorderChangeListener.DelegateBorderChangeListener`'s packets: what
    /// changed on the border since the guests were last told of it.
    pub(in crate::game) fn lan_sync_border(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let now = horizon_client::lan::border::Sent::of(&self.border);
        if let Some(sent) = host.border_sent.replace(now) {
            for packet in sent.changes(&self.border) {
                // PlayerList$1: only the players of the border's own level.
                host.hub.broadcast_level(&packet);
            }
        }
    }
    pub(in crate::game) fn tick_worldborder(&mut self) {
        let remaining = self.border.remaining_ticks();
        self.border.tick();
        if remaining > 0
            && self.border.remaining_ticks() == 0
            && (self.serving.is_some() || self.options.dedicated.is_some())
        {
            self.native_world_border_bounds_change_finish();
        }
        self.player_border();
        // The game's own player: the in-wall hurt is a guest's
        // (`server_hazards_tick`), so none comes first here.
        self.border_damage(false);
    }
    /// The player's movement collides with the border as it is now
    /// (`CollisionGetter.borderCollision`): from inside, its walls stop it.
    pub(in crate::game) fn player_border(&mut self) {
        if let Some(p) = self.player.as_mut() {
            p.border = Some(self.border.geometry().clone());
        }
    }
    /// The acting player's spawn square on its motion body, as its border
    /// is: landing (`FarmlandBlock.fallOn`, `TurtleEggBlock.canDestroyEgg`)
    /// reads it there, the game having set it for this turn or tick. An
    /// operator's and the integrated server's own player carry none.
    pub(in crate::game) fn player_spawn_protection(&mut self) {
        let protection = self.acting_spawn_protection();
        if let Some(p) = self.player.as_mut() {
            p.spawn_protection = protection;
        }
    }
    /// `LivingEntity.baseTick`: a player outside the border, further than
    /// its safe zone, is hurt by the blocks beyond it. The game's player, or
    /// a guest's in their turn (`as_guest`). It is the `else` of the in-wall
    /// hurt: a player `in_wall` this tick takes none of it. Every tick, as
    /// vanilla: only the hurt cooldown (`invulnerableTime`, `lastHurt`)
    /// spaces the hits, so the first tick past the safe zone hurts at once
    /// and a deeper step mid-cooldown hurts by the difference.
    pub(in crate::game) fn border_damage(&mut self, in_wall: bool) {
        if in_wall {
            return;
        }
        let Some((px, pz, half)) = self.player.as_ref().map(|p| {
            (
                p.position.x,
                p.position.z,
                f64::from(p.dimensions.width) / 2.0,
            )
        }) else {
            return;
        };
        let inside = self.border.contains(px - half, pz - half)
            && self.border.contains(px + half, pz + half);
        if inside {
            return;
        }
        let dist = self.border.distance(px, pz) + self.border.safe_zone;
        if dist < 0.0 && self.border.damage_per_block > 0.0 {
            let amount = (-dist * self.border.damage_per_block).floor().max(1.0) as f32;
            self.hurt_player_by("minecraft:outside_border", amount);
        }
    }
    pub(super) fn cmd_worldborder(&mut self, id: &str, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::worldborder::worldborder(self, id, ctx)
    }

    // ---- /loot ---------------------------------------------------------------------------------

    /// The immediate validation of `LootTableArgument` runs before command execution.
    pub(super) fn validate_loot_argument(&self, ctx: &Context) -> R<()> {
        horizon_gameplay::commands::loot::validate_loot_argument(
            self,
            ctx,
            |table, inline, fishing| {
                let loot = self.server_loot.get()?;
                Some(match inline {
                    Some(json) => loot.valid_command_loot_context(json, fishing),
                    None => loot
                        .tables()
                        .get(table)
                        .is_none_or(|data| loot.valid_command_loot_context(data, fishing)),
                })
            },
        )
    }

    /// `LootCommand.dropChestLoot`: resolve a named table from the world's
    /// reloadable loot registry. `dropBlockLoot` keeps the mined block's components.
    pub(super) fn cmd_loot(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let mut host = LootTargets::new(self);
        horizon_gameplay::commands::loot::loot(&mut host, id, ctx)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "border_damage_tests.rs"]
mod border_damage_tests;

#[cfg(test)]
mod loot_mine_component_tests;

#[cfg(test)]
mod loot_position_tests;

#[cfg(test)]
mod loot_kill_target_tests;

#[cfg(test)]
mod loot_mine_location_tests;

#[cfg(test)]
mod loot_location_shape_tests;

#[cfg(test)]
#[path = "loot_slot_tests.rs"]
mod loot_slot_tests;
