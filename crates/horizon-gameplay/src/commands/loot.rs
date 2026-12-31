//! `/loot` (`LootCommand`) and its block-location predicate helper.

use super::host::{CommandHost, R};
use horizon_client::{
    chunk_map::ChunkMap,
    command::{Arg, CommandError, Context, args::slot_range_ids},
    items::{ItemStack, Items},
    scoreboard_cmd::{Holder, Tracker},
    text::Text,
};
use horizon_world::registry::BlockRegistry;

/// What `/loot` needs from the game. Replace-target owners stay on the host so
/// `Owner`/`Target` never cross this trait.
pub trait LootHost: CommandHost {
    /// Reads the command source's hand slot (`weapon.mainhand` / `weapon.offhand`),
    /// enforcing `permissions.requires.entity` and `commands.drop.no_held_items`.
    fn source_hand_item(&mut self, slot: &str) -> R<Option<ItemStack>>;
    /// `BlockPosArgument.getLoadedBlockPos`.
    fn block_pos_arg(&self, ctx: &Context, name: &str) -> R<[i32; 3]>;
    /// Resolves an optional coordinate argument.
    fn position_arg(&self, ctx: &Context, name: &str) -> Option<[f64; 3]>;
    /// Command source position.
    fn source_position(&self) -> [f64; 3];
    /// Whether the named loot table exists in the world's loot registry.
    fn has_loot_table(&self, table: &str) -> bool;
    /// Rolls an inline or named loot table for `loot.loot` / `loot.fish`.
    fn roll_table_loot(
        &mut self,
        table: &str,
        inline: Option<&serde_json::Value>,
        origin: [f64; 3],
        held: Option<&ItemStack>,
        keep_empty: bool,
    ) -> R<Vec<ItemStack>>;
    /// Rolls `loot.kill` drops and returns `(drops, table_id)`, or `None` when no target matched.
    fn roll_kill_loot_cmd(
        &mut self,
        ctx: &Context,
        keep_empty: bool,
    ) -> R<Option<(Vec<ItemStack>, String)>>;
    /// Rolls `loot.mine` drops at `pos` with optional `tool`, returning `(drops, table_id)`.
    fn roll_mine_loot_cmd(
        &mut self,
        pos: [i32; 3],
        tool: Option<&ItemStack>,
        keep_empty: bool,
    ) -> R<(Vec<ItemStack>, String)>;
    /// Fills any exploration-map drops against `origin`.
    fn search_drop_maps(
        &mut self,
        drops: &mut Vec<ItemStack>,
        origin: Option<[f64; 3]>,
        keep_empty: bool,
    );
    /// `LootCommand.playerGive`: distributes `drops` to `players`, returning the accepted drops.
    fn give_drops(&mut self, ctx: &Context, drops: &[ItemStack]) -> R<Vec<ItemStack>>;
    /// `LootCommand.dropInWorld`: spawns each drop at `at` with pickup delay 10.
    fn spawn_drops(&mut self, at: [f64; 3], drops: &[ItemStack]);
    /// `LootCommand.blockDistribute`: inserts `drops` into the container at `pos`, returning placed drops.
    fn insert_drops(&mut self, pos: [i32; 3], drops: &[ItemStack]) -> R<Vec<ItemStack>>;
    /// Selects replace owners (one block or matching entities) and returns how many there are.
    fn select_replace_owners(&mut self, ctx: &Context, block: bool) -> R<usize>;
    /// Whether the `owner_idx`th replace owner is a block, player, or vehicle container
    /// (for advancing `hotbar.N` / `inventory.N` into `container.<id>`).
    fn replace_owner_uses_container_ids(&self, owner_idx: usize) -> bool;
    /// If the `owner_idx`th replace owner is a block, returns its position and whether it is a container.
    fn replace_owner_block(&self, owner_idx: usize) -> Option<([i32; 3], bool)>;
    /// Whether `slot_name` resolves to at least one slot on `owner_idx`.
    fn replace_owner_has_slot(&mut self, owner_idx: usize, slot_name: &str) -> bool;
    /// Attempts to replace the first slot matching `slot_name` on `owner_idx` with `item`.
    fn replace_owner_set_slot(
        &mut self,
        owner_idx: usize,
        slot_name: &str,
        item: Option<ItemStack>,
    ) -> bool;
    /// Display name of a drop stack for `LootCommand` feedback.
    fn stack_display_name(&self, stack: &ItemStack) -> Text;
}

/// Parses an inline SNBT loot table into JSON.
pub fn inline_loot_json(host: &dyn CommandHost, table: &str) -> R<serde_json::Value> {
    let (tag, _) = horizon_core::nbt::parse_snbt(table)
        .map_err(|e| host.error("argument.nbt.invalid", &[&e]))?;
    Ok(horizon_client::scoreboard::tag_to_json(&tag))
}

/// `LocationCheck.test` / `BlockPredicate`: the measured loaded block-state subset.
/// `None` leaves the answer to the roll. That includes the origin of a roll with a
/// captured `LootPlace`: it names the broken block, which may be gone by now.
pub fn loot_location_block(
    condition: &serde_json::Value,
    origin: [i32; 3],
    chunks: &ChunkMap,
    registry: &BlockRegistry,
    items: &Items,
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

/// Immediate validation of `LootTableArgument` before command execution.
pub fn validate_loot_argument(
    host: &dyn CommandHost,
    ctx: &Context,
    check: impl FnOnce(&str, Option<&serde_json::Value>, bool) -> Option<bool>,
) -> R<()> {
    let fishing = match ctx.command {
        Some("loot.loot") => false,
        Some("loot.fish") => true,
        _ => return Ok(()),
    };
    let Some(Arg::Resource(table)) = ctx.get("loot_table") else {
        return Ok(());
    };
    let inline = if table.starts_with('{') {
        Some(inline_loot_json(host, table)?)
    } else {
        None
    };
    let Some(valid) = check(table, inline.as_ref(), fishing) else {
        return Ok(());
    };
    valid
        .then_some(())
        .ok_or_else(|| host.error("argument.resource.validation_failed", &[]))
}

/// `LootCommand`'s tool for `mine` and `fish`: the item the command gives, the source's hand for `mainhand`
/// or `offhand` (`getSourceHandItem`), and none (`ItemStack.EMPTY`) when it names neither.
pub fn tool_stack(host: &mut dyn LootHost, ctx: &Context) -> R<Option<ItemStack>> {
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
    host.source_hand_item(slot)
}

/// Normalises a `loot ... replace` slot item: air or zero-count stacks clear the slot (`None`).
pub fn loot_replace_slot_item(drops: &[ItemStack], index: usize) -> Option<ItemStack> {
    drops
        .get(index)
        .filter(|drop| drop.count > 0 && &*drop.item != "minecraft:air")
        .cloned()
}

/// `LootCommand`: `give`, `spawn`, `insert`, and `replace` over `loot`, `fish`, `kill`, and `mine`.
pub fn loot(host: &mut dyn LootHost, id: &str, ctx: &Context) -> R<i32> {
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
                let pos = host.block_pos_arg(ctx, "pos")?;
                pos.map(|v| f64::from(v) + 0.5)
            } else {
                host.source_position()
            };
            if table.starts_with('{') {
                let json = inline_loot_json(host, table)?;
                // LootCommand's omitted fishing tool is EMPTY, not mainhand.
                let held = if fishing
                    && (ctx.get("tool").is_some() || ctx.has("mainhand") || ctx.has("offhand"))
                {
                    tool_stack(host, ctx)?
                } else {
                    None
                };
                let drops =
                    host.roll_table_loot(table, Some(&json), origin, held.as_ref(), keep_empty)?;
                (drops, None)
            } else {
                if !host.has_loot_table(table) {
                    return Err(host.error("argument.resource_or_id.failed_to_parse", &[table]));
                }
                let held = if fishing {
                    tool_stack(host, ctx)?
                } else {
                    None
                };
                let drops = host.roll_table_loot(table, None, origin, held.as_ref(), keep_empty)?;
                (drops, None)
            }
        }
        "loot.kill" => match host.roll_kill_loot_cmd(ctx, keep_empty)? {
            Some((drops, table)) => (drops, Some(table)),
            None => return Ok(0),
        },
        _ => {
            // loot mine
            let p = host.block_pos_arg(ctx, "pos")?;
            // getSourceHandItem runs before dropBlockLoot looks for the block's table.
            let tool = tool_stack(host, ctx)?;
            let (drops, table) = host.roll_mine_loot_cmd(p, tool.as_ref(), keep_empty)?;
            (drops, Some(table))
        }
    };
    if drops.iter().any(horizon_client::items::holds_pending_map) {
        // ORIGIN: `dropFishingLoot`'s block, else the source; a mined block's are searched.
        let origin = match id {
            "loot.fish" => host.block_pos_arg(ctx, "pos")?.map(|v| f64::from(v) + 0.5),
            _ => host.source_position(),
        };
        host.search_drop_maps(&mut drops, Some(origin), keep_empty);
    }
    let drops: Vec<ItemStack> = drops
        .into_iter()
        .filter(|d| keep_empty || (d.count > 0 && &*d.item != "minecraft:air"))
        .collect();
    // Where they go.
    let mut used: Vec<ItemStack> = Vec::new();
    let literals = &ctx.literals;
    if literals.iter().any(|l| l == "give") {
        used = host.give_drops(ctx, &drops)?;
    } else if literals.iter().any(|l| l == "spawn") {
        let at = host
            .position_arg(ctx, "targetPos")
            .unwrap_or_else(|| host.source_position());
        host.spawn_drops(at, &drops);
        used.extend(drops.iter().cloned());
    } else if literals.iter().any(|l| l == "insert") {
        let p = host.block_pos_arg(ctx, "targetPos")?;
        used = host.insert_drops(p, &drops)?;
    } else {
        // replace entity|block <slot> [count]
        let block = literals.iter().any(|l| l == "block");
        let owner_count = host.select_replace_owners(ctx, block)?;
        let Some(Arg::Str(slot_name)) = ctx.get("slot").cloned() else {
            return Ok(0);
        };
        let count = match ctx.get("count") {
            Some(Arg::Int(c)) => *c as usize,
            _ => drops.len(),
        };
        for owner_idx in 0..owner_count {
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
            let has_first = host.replace_owner_has_slot(owner_idx, &slot_name);
            // LootCommand.setSlots (entity): a missing slot is skipped
            // per item, never an error. blockReplace: not-a-container,
            // or inapplicable slot when the start is past the end.
            if !has_first && let Some((p, is_container)) = host.replace_owner_block(owner_idx) {
                if !is_container {
                    return Err(host.error(
                        "commands.item.target.not_a_container",
                        &[&p[0], &p[1], &p[2]],
                    ));
                }
                // LootCommand.blockReplace reports the numeric SlotArgument index.
                let slot_id = slot_range_ids(&slot_name)
                    .and_then(|ids| ids.into_iter().next())
                    .map(|id| id.to_string());
                return Err(host.error(
                    "commands.item.target.no_such_slot",
                    &[&slot_id.as_deref().unwrap_or(&slot_name)],
                ));
            }
            let container_ids = host.replace_owner_uses_container_ids(owner_idx);
            for i in 0..count {
                let target_slot: Option<String> = match &prefix {
                    Some(p) => {
                        // LootCommand advances the slot id (`slot + i`),
                        // not the alias name: a counted `hotbar.8` reaches
                        // id 9 (`inventory.0`). A block, player or
                        // vehicle owner resolves that id by its canonical
                        // container name.
                        let name = match (p.as_str(), container_ids) {
                            ("hotbar", true) => format!("container.{}", start + i),
                            ("inventory", true) => format!("container.{}", 9 + start + i),
                            _ => format!("{p}.{}", start + i),
                        };
                        Some(name)
                    }
                    // Slot id 499: a mount's chest, then what it holds (500 on).
                    None if i > 0
                        && matches!(slot_name.as_str(), "horse.chest" | "player.cursor") =>
                    {
                        Some(format!("horse.{}", i - 1))
                    }
                    None if i == 0 && has_first => Some(slot_name.clone()),
                    None => None,
                };
                let Some(name) = target_slot else { continue };
                let item = loot_replace_slot_item(&drops, i);
                if host.replace_owner_set_slot(owner_idx, &name, item.clone()) {
                    used.push(item.unwrap_or_else(|| ItemStack::new("minecraft:air", 0)));
                }
            }
        }
    }
    let mut tracker = Tracker::default();
    for u in &used {
        // LootCommand's feedback names each drop by `getDisplayName`.
        let name = host.stack_display_name(u);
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
                None => Text::translate("commands.drop.success.single", &[num(n), h.text.clone()]),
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
    host.feedback(message);
    Ok(total)
}
