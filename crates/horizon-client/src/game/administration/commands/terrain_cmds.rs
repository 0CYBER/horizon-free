//! `/forceload`, `/fillbiome`, `/worldborder` and `/loot`.
use super::{Arg, Context, Game, R, Target, err, items::Owner};
use horizon_client::{
    command::{CommandError, args::slot_range_ids},
    items::ItemStack,
    scoreboard_cmd::{Holder, Tracker},
    text::Text,
};
#[cfg(test)]
use horizon_core::position::ChunkPos;
use horizon_core::random::RandomSource;

fn inline_loot_json(table: &str) -> R<serde_json::Value> {
    let (tag, _) =
        horizon_core::nbt::parse_snbt(table).map_err(|e| err("argument.nbt.invalid", &[&e]))?;
    Ok(horizon_client::scoreboard::tag_to_json(&tag))
}

/// `LocationCheck.test` / `BlockPredicate`: the measured loaded block-state subset.
/// None leaves the answer to the roll. That includes the origin of a roll with a
/// captured `LootPlace`: it names the broken block, which may be gone by now.
pub(in crate::game) fn loot_location_block(
    condition: &serde_json::Value,
    origin: [i32; 3],
    chunks: &horizon_client::chunk_map::ChunkMap,
    registry: &horizon_world::registry::BlockRegistry,
    items: &horizon_client::items::Items,
) -> Option<bool> {
    let condition = condition.as_object()?;
    if condition.keys().any(|k| {
        !matches!(
            k.as_str(),
            "type" | "predicate" | "offsetX" | "offsetY" | "offsetZ"
        )
    }) {
        return None;
    }
    let predicate = condition.get("predicate")?.as_object()?;
    if predicate.len() != 1 || !predicate.contains_key("block") {
        return None;
    }
    let block = predicate.get("block")?.as_object()?;
    if block
        .keys()
        .any(|k| !matches!(k.as_str(), "blocks" | "state"))
        || block.get("blocks")?.as_str().is_none()
    {
        return None;
    }
    if let Some(state) = block.get("state")
        && state.as_object()?.values().any(|v| !v.is_string())
    {
        return None;
    }
    let mut at = origin;
    for (axis, key) in ["offsetX", "offsetY", "offsetZ"].iter().enumerate() {
        let offset = match condition.get(*key) {
            None => 0,
            Some(value) => i32::try_from(value.as_i64()?).ok()?,
        };
        // floor(integer block origin + .5 + integer offset), also for negatives.
        at[axis] = origin[axis].checked_add(offset)?;
    }
    if at == origin && horizon_world::loot::current_native_loot_place().is_some() {
        return None;
    }
    // Unloaded positions are unsupported: never load or invent a block here.
    // `LocationPredicate.matches`: a block check fails where `Level.isLoaded` is false.
    let Some(chunk) = chunks.get(&(at[0] >> 4, at[2] >> 4)) else {
        return Some(false);
    };
    let state = registry.state(chunk.block(at[0] & 15, at[1], at[2] & 15))?;
    Some(items.matches_block_state(&predicate["block"], &state.name, &state.properties))
}

fn num(n: impl std::fmt::Display) -> Text {
    Text::literal(n.to_string())
}
fn holder(text: Text) -> Holder {
    Holder {
        name: String::new(),
        text,
        display: None,
    }
}

/// Whose hand `LootCommand.getSourceHandItem` reads a `mainhand` or `offhand` tool from.
#[derive(Debug, PartialEq)]
enum HandSource {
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
fn hand_source(source: Option<Option<Target>>, kind: &str) -> HandSource {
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
        let old = chunk.biome(pos[0], pos[1], pos[2]);
        self.journal_biome(pos, old);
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
        let fishing = match ctx.command {
            Some("loot.loot") => false,
            Some("loot.fish") => true,
            _ => return Ok(()),
        };
        let (Some(Arg::Resource(table)), Some(loot)) =
            (ctx.get("loot_table"), self.server_loot.get())
        else {
            return Ok(());
        };
        let valid = if table.starts_with('{') {
            loot.valid_command_loot_context(&inline_loot_json(table)?, fishing)
        } else {
            loot.tables()
                .get(table)
                .is_none_or(|data| loot.valid_command_loot_context(data, fishing))
        };
        valid
            .then_some(())
            .ok_or_else(|| err("argument.resource.validation_failed", &[]))
    }

    /// `LootCommand`'s tool for `mine` and `fish`: the item the command gives, the source's hand for `mainhand`
    /// or `offhand` (`getSourceHandItem`), and none (`ItemStack.EMPTY`) when it names neither.
    fn tool_stack(&mut self, ctx: &Context) -> R<Option<ItemStack>> {
        if let Some(Arg::Item(p)) = ctx.get("tool") {
            let (damage, extra) = match p
                .components
                .as_deref()
                .map(horizon_client::item_data::command_components)
            {
                Some(Ok(tag)) => horizon_client::item_data::decode_components(Some(&tag)),
                Some(Err(e)) => return Err(CommandError::new(Text::literal(e))),
                None => (0, None),
            };
            return Ok(Some(ItemStack {
                stack_id: horizon_core::provenance::StackId::NONE,
                item: p.id.as_str().into(),
                count: 1,
                damage,
                extra,
            }));
        }
        let slot = if ctx.has("offhand") {
            "weapon.offhand"
        } else if ctx.has("mainhand") {
            "weapon.mainhand"
        } else {
            return Ok(None);
        };
        let source = self.command_source.map(|s| s.entity);
        let kind = match source {
            Some(Some(t @ Target::Other(_))) => self.target_type(t),
            _ => String::new(),
        };
        let entity = match hand_source(source, &kind) {
            HandSource::Holder(t) => t,
            HandSource::NoEntity => return Err(err("permissions.requires.entity", &[])),
            HandSource::CannotHold(t) => {
                let name = self.target_name(t).plain();
                return Err(err("commands.drop.no_held_items", &[&name]));
            }
        };
        Ok(self
            .slots_named(&Owner::Entity(entity), slot)
            .first()
            .and_then(|s| self.slot_get(s)))
    }
    /// `LootCommand.dropChestLoot`: resolve a named table from the world's
    /// reloadable loot registry. `dropBlockLoot` keeps the mined block's components.
    pub(super) fn cmd_loot(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let keep_empty = ctx.literals.iter().any(|literal| literal == "replace");
        // The drops.
        let (mut drops, table): (Vec<ItemStack>, Option<String>) = match id {
            "loot.loot" | "loot.fish" => {
                let Some(Arg::Resource(table)) = ctx.get("loot_table") else {
                    return Ok(0);
                };
                let fishing = id == "loot.fish";
                // `LootParams.ORIGIN`: the block fished at, else the source's position.
                let origin = if fishing {
                    let pos = self.block_pos_arg(ctx, "pos")?;
                    pos.map(|v| f64::from(v) + 0.5)
                } else {
                    self.source_position()
                };
                let place = self.loot_place_at(origin, None);
                // An inline table (ResourceOrIdArgument) keeps its random sequence.
                if table.starts_with('{') {
                    let json = inline_loot_json(table)?;
                    // LootCommand's omitted fishing tool is EMPTY, not mainhand.
                    let held = if fishing
                        && (ctx.get("tool").is_some() || ctx.has("mainhand") || ctx.has("offhand"))
                    {
                        self.tool_stack(ctx)?
                    } else {
                        None
                    };
                    let drops = horizon_world::loot::with_native_loot_place(place, || {
                        match json["random_sequence"].as_str() {
                            Some(sequence) => {
                                let random = self.rand_sequences.get(sequence, self.level.seed);
                                world_items!(self).inline_loot_table_for_command(
                                    &json,
                                    held.as_ref(),
                                    random,
                                    keep_empty,
                                )
                            }
                            None => world_items!(self).inline_loot_table_for_command(
                                &json,
                                held.as_ref(),
                                &mut self.world.random,
                                keep_empty,
                            ),
                        }
                    });
                    (drops, None)
                } else {
                    if !world_items!(self).has_loot_table(table) {
                        return Err(err("argument.resource_or_id.failed_to_parse", &[table]));
                    }
                    let held = if fishing { self.tool_stack(ctx)? } else { None };
                    let items = world_items!(self);
                    let drops = horizon_world::loot::with_native_loot_place(place, || {
                        match items.loot_sequence(table) {
                            Some(seq) => {
                                let random = self.rand_sequences.get(&seq, self.level.seed);
                                items.loot_table_for_command(
                                    table,
                                    false,
                                    held.as_ref(),
                                    random,
                                    keep_empty,
                                )
                            }
                            None => items.loot_table_for_command(
                                table,
                                false,
                                held.as_ref(),
                                &mut self.world.random,
                                keep_empty,
                            ),
                        }
                    });
                    (drops, None)
                }
            }
            "loot.kill" => {
                let targets = self.entities(ctx, "target", false)?;
                let Some(t) = targets.first().copied() else {
                    return Ok(0);
                };
                // `Mob.getLootTable`: its own `DeathLootTable`, which may name no table.
                let own = match t {
                    Target::Mob(id) => self.mobs.iter().find(|m| m.id == id),
                    _ => None,
                }
                .and_then(|m| m.extra.death_loot_table.clone());
                let table = own.clone().unwrap_or_else(|| {
                    // `EntityType.getDefaultLootTable`, in the type's namespace.
                    let ty = self.target_type(t);
                    let (namespace, path) = ty.split_once(':').unwrap_or(("minecraft", &ty));
                    format!("{namespace}:entities/{path}")
                });
                if own.is_none() && !world_items!(self).has_loot_table(&table) {
                    return Err(err(
                        "commands.drop.no_loot_table.entity",
                        &[&self.target_name(t).plain()],
                    ));
                }
                // LootCommand.dropKillLoot: the source's entity is the killer.
                // A connected player is the last damage player, and its own
                // stack counts; it is in place only to read that stack.
                let guest = match self.command_source.map(|s| s.entity) {
                    Some(Some(Target::Guest(conn))) => self.for_player(Target::Guest(conn), |g| {
                        g.slot_get(&super::items::Slot::Inv(g.selected))
                    }),
                    _ => None,
                };
                let (by_player, held) = match guest {
                    Some(held) => (true, held),
                    None => (
                        matches!(
                            self.command_source.map(|s| s.entity),
                            None | Some(Some(Target::Player))
                        ),
                        self.slot_get(&super::items::Slot::Inv(self.selected)),
                    ),
                };
                // `dropKillLoot`: ORIGIN is the source's position, not the target's.
                let place = self.loot_place_at(self.source_position(), None);
                let killer = self
                    .command_source
                    .map(|s| s.entity)
                    .unwrap_or(Some(Target::Player));
                let drops = horizon_world::loot::with_native_loot_place(place, || {
                    self.roll_kill_loot(crate::game::loot_rolls::KillRoll {
                        table: &table,
                        target: t,
                        killer,
                        by_player,
                        held: held.as_ref(),
                        keep_empty,
                    })
                });
                (drops, Some(table))
            }
            _ => {
                // loot mine
                let p = self.block_pos_arg(ctx, "pos")?;
                // getSourceHandItem runs before dropBlockLoot looks for the block's table.
                let tool = self.tool_stack(ctx)?;
                let state = self.world.block(p[0], p[1], p[2]);
                let name = self.data_block_name(p);
                let Some(table) =
                    world_items!(self).block_loot_table(self.pack.assets.registry, state)
                else {
                    // LootCommand.dropBlockLoot: the block's name
                    // (Block.getName()), not its registry id.
                    let block_name =
                        Text::translate(&format!("block.{}", name.replace(':', ".")), &[]).plain();
                    return Err(err("commands.drop.no_loot_table.block", &[&block_name]));
                };
                let mut pending = crate::game::spill::Pending::default();
                let key = (p[0], p[1], p[2]);
                let has_block_entity = if let Some(entity) = self.world.block_entities.get(&key) {
                    pending.record(
                        p,
                        entity,
                        &name,
                        self.world.block_name(key).cloned(),
                        self.world.block_lock(key),
                        self.world.pending_loot(key),
                    );
                    true
                } else if let Some(saved) = self.block_entity_nbt(p) {
                    pending.record_saved(p, &saved);
                    true
                } else {
                    false
                };
                // LootCommand: the source's entity is `this`, if it has one.
                let entity = match self.command_source.map(|s| s.entity) {
                    None | Some(Some(Target::Player)) => Some(self.native_clicker().1 as u32),
                    Some(Some(Target::Guest(conn))) => self
                        .player_entity_id_by_connection(Some(conn))
                        .map(|id| id as u32),
                    Some(Some(target)) => crate::game::native_entities::target_id(target),
                    Some(None) => None,
                };
                let items = self
                    .server_items
                    .clone()
                    .unwrap_or_else(|| std::sync::Arc::new(world_items!(self).clone()));
                let roll = horizon_client::items::BlockLootRoll {
                    held: tool.as_ref(),
                    keep_empty,
                    breaker: entity.is_some(),
                    ..Default::default()
                };
                let mut drops = self.roll_block_loot(p, state, entity, roll);
                if has_block_entity {
                    for drop in &mut drops {
                        pending.attach(&items, p, drop);
                    }
                }
                (items.split_stacks(drops), Some(table))
            }
        };
        if drops.iter().any(horizon_client::items::holds_pending_map) {
            // ORIGIN: `dropFishingLoot`'s block, else the source; a mined block's are searched.
            let origin = match id {
                "loot.fish" => self.block_pos_arg(ctx, "pos")?.map(|v| f64::from(v) + 0.5),
                _ => self.source_position(),
            };
            self.search_drop_maps(&mut drops, Some(origin), keep_empty);
        }
        let drops: Vec<ItemStack> = drops
            .into_iter()
            .filter(|d| keep_empty || (d.count > 0 && &*d.item != "minecraft:air"))
            .collect();
        // Where they go.
        let mut used: Vec<ItemStack> = Vec::new();
        let literals = &ctx.literals;
        if literals.iter().any(|l| l == "give") {
            let issuer = self.provenance_on().then(|| self.command_mint_actor());
            for d in &drops {
                for &t in &self.entities(ctx, "players", true)? {
                    // LootCommand.playerGive gives to every target player: a
                    // guest gets it with their state in place, as with /give.
                    // `Inventory.add` keeps what fits and throws nothing out. It is true
                    // only when all of it went in, or always for a player with infinite
                    // materials (creative).
                    let added = if let Some(issuer) = issuer {
                        let conn = match t {
                            Target::Guest(conn) => Some(conn),
                            Target::Player => self.lan_acting,
                            _ => None,
                        };
                        self.observe_give(conn, |game| {
                            game.for_player(t, |g| {
                                let left = g.add_stack_to_inventory(d.clone());
                                let count = d.count - left.as_ref().map_or(0, |stack| stack.count);
                                if count > 0 {
                                    let mut stack = d.clone();
                                    g.command_minted_quantity(&mut stack, count, issuer);
                                }
                                left.is_none() || g.creative
                            })
                        })
                    } else {
                        self.for_player(t, |g| {
                            g.add_stack_to_inventory(d.clone()).is_none() || g.creative
                        })
                    };
                    if added == Some(true) {
                        used.push(d.clone());
                    }
                }
            }
        } else if literals.iter().any(|l| l == "spawn") {
            let at = self
                .position_arg(ctx, "targetPos")
                .unwrap_or_else(|| self.source_position());
            for d in &drops {
                let r = &mut self.world.random;
                let v = [
                    r.next_double() * 0.2 - 0.1,
                    0.2,
                    r.next_double() * 0.2 - 0.1,
                ];
                let mut stack = d.clone();
                let event = if self.provenance_on() {
                    self.prepare_command_mint(&mut stack, at.map(|v| v.floor() as i32), None)
                } else {
                    None
                };
                self.spawn_item(stack, at, v, 10);
                self.report_command_mint(event);
                used.push(d.clone());
            }
        } else if literals.iter().any(|l| l == "insert") {
            let p = self.block_pos_arg(ctx, "targetPos")?;
            let owner = Owner::Block(p);
            let slots = self.slots_named(&owner, "container.*");
            if slots.is_empty() {
                return Err(err(
                    "commands.item.target.not_a_container",
                    &[&p[0], &p[1], &p[2]],
                ));
            }
            for d in &drops {
                let mut left = d.clone();
                let mut placed = false;
                for s in &slots {
                    if !self.slot_accepts(s, Some(&left)) {
                        continue;
                    }
                    match self.slot_get(s) {
                        None => {
                            self.slot_set_minted_by_command(s, Some(left.clone()), None);
                            placed = true;
                            left.count = 0;
                            break;
                        }
                        Some(mut cur) if cur.same_item_same_components(&left) => {
                            // LootCommand.canMergeItems includes a full stack.
                            // distributeToContainer counts the match even when
                            // there is no room, then tries the remaining slots.
                            let max = self.stack_max_size(&cur);
                            if cur.count > max {
                                continue;
                            }
                            placed = true;
                            let take = left.count.min(max - cur.count);
                            if take > 0 {
                                let event = if self.provenance_on() {
                                    self.prepare_command_mint(&mut cur, p, Some(take))
                                } else {
                                    None
                                };
                                cur.count += take;
                                left.count -= take;
                                if self.slot_set(s, Some(cur)) {
                                    self.report_command_mint(event);
                                }
                            }
                            if left.count == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                if placed {
                    // LootCommand.blockDistribute calls setChanged after each
                    // inserted drop, even when setItem itself did not.
                    let key = (p[0], p[1], p[2]);
                    self.container_changed_at(key);
                    self.post_shelf_activation(key);
                    used.push(d.clone());
                }
            }
        } else {
            // replace entity|block <slot> [count]
            let block = literals.iter().any(|l| l == "block");
            let owners: Vec<Owner> = if block {
                vec![Owner::Block(self.block_pos_arg(ctx, "targetPos")?)]
            } else {
                self.entities(ctx, "entities", false)?
                    .into_iter()
                    .map(Owner::Entity)
                    .collect()
            };
            let Some(Arg::Str(slot_name)) = ctx.get("slot").cloned() else {
                return Ok(0);
            };
            let count = match ctx.get("count") {
                Some(Arg::Int(c)) => *c as usize,
                _ => drops.len(),
            };
            for o in owners {
                // `prefix.N` continues by slot id (`prefix.N+1` within one
                // alias, `container.<id>` across the hotbar/inventory seam), ...
                let (prefix, start) = match slot_name.rsplit_once('.') {
                    Some((p, n)) if n.parse::<usize>().is_ok() => {
                        (Some(p.to_owned()), n.parse::<usize>().unwrap_or(0))
                    }
                    // `contents` is slot id 0, and so is `container.0`.
                    _ if slot_name == "contents" => (Some("container".to_owned()), 0),
                    _ => (None, 0),
                };
                let first = self.slots_named(&o, &slot_name);
                // LootCommand.setSlots (entity): a missing slot is skipped
                // per item, never an error. blockReplace: not-a-container,
                // or inapplicable slot when the start is past the end.
                if first.is_empty()
                    && let Owner::Block(p) = &o
                {
                    if self.block_container_size(*p).is_none() {
                        return Err(err(
                            "commands.item.target.not_a_container",
                            &[&p[0], &p[1], &p[2]],
                        ));
                    }
                    // LootCommand.blockReplace reports the numeric SlotArgument index.
                    let slot_id = slot_range_ids(&slot_name)
                        .and_then(|ids| ids.into_iter().next())
                        .map(|id| id.to_string());
                    return Err(err(
                        "commands.item.target.no_such_slot",
                        &[&slot_id.as_deref().unwrap_or(&slot_name)],
                    ));
                }
                for i in 0..count {
                    let slot = match &prefix {
                        Some(p) => {
                            // LootCommand advances the slot id (`slot + i`),
                            // not the alias name: a counted `hotbar.8` reaches
                            // id 9 (`inventory.0`). A block, player or
                            // vehicle owner resolves that id by its canonical
                            // container name.
                            let name = match (p.as_str(), &o) {
                                (
                                    "hotbar",
                                    Owner::Block(_)
                                    | Owner::Entity(
                                        Target::Player
                                        | Target::Guest(_)
                                        | Target::Cart(_)
                                        | Target::Boat(_),
                                    ),
                                ) => format!("container.{}", start + i),
                                (
                                    "inventory",
                                    Owner::Block(_)
                                    | Owner::Entity(
                                        Target::Player
                                        | Target::Guest(_)
                                        | Target::Cart(_)
                                        | Target::Boat(_),
                                    ),
                                ) => format!("container.{}", 9 + start + i),
                                _ => format!("{p}.{}", start + i),
                            };
                            self.slots_named(&o, &name).first().cloned()
                        }
                        // Slot id 499: a mount's chest, then what it holds (500 on).
                        None if i > 0
                            && matches!(slot_name.as_str(), "horse.chest" | "player.cursor") =>
                        {
                            let name = format!("horse.{}", i - 1);
                            self.slots_named(&o, &name).first().cloned()
                        }
                        None => first.first().cloned().filter(|_| i == 0),
                    };
                    let Some(slot) = slot else { continue };
                    let item = loot_replace_slot_item(&drops, i);
                    if self.slot_accepts(&slot, item.as_ref())
                        && self.slot_set_minted_by_command(&slot, item.clone(), None)
                    {
                        used.push(item.unwrap_or_else(|| ItemStack::new("minecraft:air", 0)));
                    }
                }
            }
        }
        let mut tracker = Tracker::default();
        for u in &used {
            // LootCommand's feedback names each drop by `getDisplayName`.
            let name = self.stack_display_name(u);
            // CommandResponseTracker.track(drop): one per stack, so the
            // command returns how many stacks it used, not how many items.
            tracker.track(&holder(name), 1);
        }
        let (message, total) = tracker.message(
            false,
            None,
            |h, _| {
                let n = used.iter().find(|u| u.count > 0).map_or(0, |u| u.count);
                match &table {
                    Some(t) => Text::translate(
                        "commands.drop.success.single_with_table",
                        &[num(n), h.text.clone(), Text::literal(t.clone())],
                    ),
                    None => {
                        Text::translate("commands.drop.success.single", &[num(n), h.text.clone()])
                    }
                }
            },
            |c, _| match &table {
                Some(t) => Text::translate(
                    "commands.drop.success.multiple_with_table",
                    &[num(c), Text::literal(t.clone())],
                ),
                None => Text::translate("commands.drop.success.multiple", &[num(c)]),
            },
        )?;
        self.feedback(message);
        Ok(total)
    }
}

fn loot_replace_slot_item(drops: &[ItemStack], index: usize) -> Option<ItemStack> {
    drops
        .get(index)
        .filter(|drop| drop.count > 0 && &*drop.item != "minecraft:air")
        .cloned()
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
