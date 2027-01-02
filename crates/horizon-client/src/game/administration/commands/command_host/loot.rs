use crate::game::{
    Game,
    commands::{
        Target,
        items::Owner,
        terrain_cmds::{HandSource, hand_source},
    },
};
use horizon_client::{
    command::{CommandError, Context},
    items::ItemStack,
    text::Text,
};
use horizon_core::random::RandomSource;
use horizon_gameplay::commands::{
    host::{CommandHost, R},
    loot::LootHost,
};

/// The game, with the replace owners `/loot ... replace` acts on.
pub(in crate::game) struct LootTargets<'a, 'g> {
    pub(in crate::game) game: &'a mut Game<'g>,
    pub(in crate::game) owners: Vec<Owner>,
}

impl<'a, 'g> LootTargets<'a, 'g> {
    pub(in crate::game) fn new(game: &'a mut Game<'g>) -> Self {
        Self {
            game,
            owners: Vec::new(),
        }
    }
}

impl CommandHost for LootTargets<'_, '_> {
    fn error(&self, key: &str, args: &[&dyn std::fmt::Display]) -> CommandError {
        <Game as CommandHost>::error(self.game, key, args)
    }
    fn feedback(&mut self, message: Text) {
        Game::feedback(self.game, message);
    }
    fn feedback_unbroadcast(&mut self, message: Text) {
        Game::feedback_unbroadcast(self.game, message);
    }
}

impl LootHost for LootTargets<'_, '_> {
    fn source_hand_item(&mut self, slot: &str) -> R<Option<ItemStack>> {
        let source = self.game.command_source.map(|s| s.entity);
        let kind = match source {
            Some(Some(t @ Target::Other(_))) => self.game.where_held(t, |g| g.target_type(t)),
            _ => String::new(),
        };
        let entity = match hand_source(source, &kind) {
            HandSource::Holder(t) => t,
            HandSource::NoEntity => return Err(self.error("permissions.requires.entity", &[])),
            HandSource::CannotHold(t) => {
                let name = self.game.where_held(t, |g| g.target_name(t)).plain();
                return Err(self.error("commands.drop.no_held_items", &[&name]));
            }
        };
        Ok(self
            .game
            .slots_named(&Owner::Entity(entity), slot)
            .first()
            .and_then(|s| self.game.slot_get(s)))
    }
    fn block_pos_arg(&self, ctx: &Context, name: &str) -> R<[i32; 3]> {
        self.game.block_pos_arg(ctx, name)
    }
    fn position_arg(&self, ctx: &Context, name: &str) -> Option<[f64; 3]> {
        self.game.position_arg(ctx, name)
    }
    fn source_position(&self) -> [f64; 3] {
        self.game.source_position()
    }
    fn has_loot_table(&self, table: &str) -> bool {
        let game = &*self.game;
        world_items!(game).has_loot_table(table)
    }
    fn roll_table_loot(
        &mut self,
        table: &str,
        inline: Option<&serde_json::Value>,
        origin: [f64; 3],
        held: Option<&ItemStack>,
        keep_empty: bool,
    ) -> R<Vec<ItemStack>> {
        let game = &mut *self.game;
        let place = game.loot_place_at(origin, None);
        if let Some(json) = inline {
            let drops =
                horizon_world::loot::with_native_loot_place(
                    place,
                    || match json["random_sequence"].as_str() {
                        Some(sequence) => {
                            let random = game.rand_sequences.get(sequence, game.level.seed);
                            world_items!(game)
                                .inline_loot_table_for_command(json, held, random, keep_empty)
                        }
                        None => world_items!(game).inline_loot_table_for_command(
                            json,
                            held,
                            &mut game.world.random,
                            keep_empty,
                        ),
                    },
                );
            Ok(drops)
        } else {
            if !world_items!(game).has_loot_table(table) {
                return Err(self.error("argument.resource_or_id.failed_to_parse", &[&table]));
            }
            let items = world_items!(game);
            let drops = horizon_world::loot::with_native_loot_place(place, || {
                match items.loot_sequence(table) {
                    Some(seq) => {
                        let random = game.rand_sequences.get(&seq, game.level.seed);
                        items.loot_table_for_command(table, false, held, random, keep_empty)
                    }
                    None => items.loot_table_for_command(
                        table,
                        false,
                        held,
                        &mut game.world.random,
                        keep_empty,
                    ),
                }
            });
            Ok(drops)
        }
    }
    fn roll_kill_loot_cmd(
        &mut self,
        ctx: &Context,
        keep_empty: bool,
    ) -> R<Option<(Vec<ItemStack>, String)>> {
        let targets = self.game.entities(ctx, "target", false)?;
        let Some(t) = targets.first().copied() else {
            return Ok(None);
        };
        // `Mob.getLootTable`: its own `DeathLootTable`, which may name no table.
        let (own, ty, target_name) = self.game.where_held(t, |g| {
            let own = match t {
                Target::Mob(id) => g.mobs.iter().find(|m| m.id == id),
                _ => None,
            }
            .and_then(|m| m.extra.death_loot_table.clone());
            (own, g.target_type(t), g.target_name(t))
        });
        let table = own.clone().unwrap_or_else(|| {
            // `EntityType.getDefaultLootTable`, in the type's namespace.
            let (namespace, path) = ty.split_once(':').unwrap_or(("minecraft", &ty));
            format!("{namespace}:entities/{path}")
        });
        let game = &*self.game;
        if own.is_none() && !world_items!(game).has_loot_table(&table) {
            return Err(self.error(
                "commands.drop.no_loot_table.entity",
                &[&target_name.plain()],
            ));
        }
        // LootCommand.dropKillLoot: the source's entity is the killer.
        // A connected player is the last damage player, and its own
        // stack counts; it is in place only to read that stack.
        let guest = match self.game.command_source.map(|s| s.entity) {
            Some(Some(Target::Guest(conn))) => self.game.for_player(Target::Guest(conn), |g| {
                g.slot_get(&crate::game::commands::items::Slot::Inv(g.selected))
            }),
            _ => None,
        };
        let (by_player, held) = match guest {
            Some(held) => (true, held),
            None => (
                matches!(
                    self.game.command_source.map(|s| s.entity),
                    None | Some(Some(Target::Player))
                ),
                self.game
                    .slot_get(&crate::game::commands::items::Slot::Inv(self.game.selected)),
            ),
        };
        // `dropKillLoot`: ORIGIN is the source's position, not the target's.
        let place = self.game.loot_place_at(self.game.source_position(), None);
        let killer = self
            .game
            .command_source
            .map(|s| s.entity)
            .unwrap_or(Some(Target::Player));
        // The roll's `LootContext` is of the source's level, so it draws from that level's random.
        let mut random = self.game.world.random.clone();
        let drops = horizon_world::loot::with_native_loot_place(place, || {
            self.game.where_held(t, |g| {
                std::mem::swap(&mut g.world.random, &mut random);
                let drops = g.roll_kill_loot(crate::game::loot_rolls::KillRoll {
                    table: &table,
                    target: t,
                    killer,
                    by_player,
                    held: held.as_ref(),
                    keep_empty,
                });
                std::mem::swap(&mut g.world.random, &mut random);
                drops
            })
        });
        self.game.world.random = random;
        Ok(Some((drops, table)))
    }
    fn roll_mine_loot_cmd(
        &mut self,
        p: [i32; 3],
        tool: Option<&ItemStack>,
        keep_empty: bool,
    ) -> R<(Vec<ItemStack>, String)> {
        let state = self.game.world.block(p[0], p[1], p[2]);
        let name = self.game.data_block_name(p);
        let game = &*self.game;
        let Some(table) = world_items!(game).block_loot_table(&game.pack.assets.registry, state)
        else {
            // LootCommand.dropBlockLoot: the block's name
            // (Block.getName()), not its registry id.
            let block_name =
                Text::translate(&format!("block.{}", name.replace(':', ".")), &[]).plain();
            return Err(self.error("commands.drop.no_loot_table.block", &[&block_name]));
        };
        let mut pending = crate::game::spill::Pending::default();
        let key = (p[0], p[1], p[2]);
        let has_block_entity = if let Some(entity) = self.game.world.block_entities.get(&key) {
            pending.record(
                p,
                entity,
                &name,
                self.game.world.block_name(key).cloned(),
                self.game.world.block_lock(key),
                self.game.world.pending_loot(key),
            );
            true
        } else if let Some(saved) = self.game.block_entity_nbt(p) {
            pending.record_saved(p, &saved);
            true
        } else {
            false
        };
        // LootCommand: the source's entity is `this`, if it has one.
        let entity = match self.game.command_source.map(|s| s.entity) {
            None | Some(Some(Target::Player)) => Some(self.game.native_clicker().1 as u32),
            Some(Some(Target::Guest(conn))) => self
                .game
                .player_entity_id_by_connection(Some(conn))
                .map(|id| id as u32),
            Some(Some(target)) => crate::game::native_entities::target_id(target),
            Some(None) => None,
        };
        let game = &*self.game;
        let items = game
            .server_items
            .clone()
            .unwrap_or_else(|| std::sync::Arc::new(world_items!(game).clone()));
        let roll = horizon_client::items::BlockLootRoll {
            held: tool,
            keep_empty,
            breaker: entity.is_some(),
            ..Default::default()
        };
        let mut drops = self.game.roll_block_loot(p, state, entity, roll);
        if has_block_entity {
            for drop in &mut drops {
                pending.attach(&items, p, drop);
            }
        }
        Ok((items.split_stacks(drops), table))
    }
    fn search_drop_maps(
        &mut self,
        drops: &mut Vec<ItemStack>,
        origin: Option<[f64; 3]>,
        keep_empty: bool,
    ) {
        self.game.search_drop_maps(drops, origin, keep_empty);
    }
    fn give_drops(&mut self, ctx: &Context, drops: &[ItemStack]) -> R<Vec<ItemStack>> {
        let mut used = Vec::new();
        let issuer = self
            .game
            .provenance_on()
            .then(|| self.game.command_mint_actor());
        for d in drops {
            for &t in &self.game.entities(ctx, "players", true)? {
                let added = if let Some(issuer) = issuer {
                    let conn = match t {
                        Target::Guest(conn) => Some(conn),
                        Target::Player => self.game.lan_acting,
                        _ => None,
                    };
                    self.game.observe_give(conn, |game| {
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
                    self.game.for_player(t, |g| {
                        g.add_stack_to_inventory(d.clone()).is_none() || g.creative
                    })
                };
                if added == Some(true) {
                    used.push(d.clone());
                }
            }
        }
        Ok(used)
    }
    fn spawn_drops(&mut self, at: [f64; 3], drops: &[ItemStack]) {
        for d in drops {
            let r = &mut self.game.world.random;
            let v = [
                r.next_double() * 0.2 - 0.1,
                0.2,
                r.next_double() * 0.2 - 0.1,
            ];
            let mut stack = d.clone();
            let event = if self.game.provenance_on() {
                self.game
                    .prepare_command_mint(&mut stack, at.map(|v| v.floor() as i32), None)
            } else {
                None
            };
            self.game.spawn_item(stack, at, v, 10);
            self.game.report_command_mint(event);
        }
    }
    fn insert_drops(&mut self, p: [i32; 3], drops: &[ItemStack]) -> R<Vec<ItemStack>> {
        let owner = Owner::Block(p);
        let slots = self.game.slots_named(&owner, "container.*");
        if slots.is_empty() {
            return Err(self.error(
                "commands.item.target.not_a_container",
                &[&p[0], &p[1], &p[2]],
            ));
        }
        let mut used = Vec::new();
        for d in drops {
            let mut left = d.clone();
            let mut placed = false;
            for s in &slots {
                if !self.game.slot_accepts(s, Some(&left)) {
                    continue;
                }
                match self.game.slot_get(s) {
                    None => {
                        self.game
                            .slot_set_minted_by_command(s, Some(left.clone()), None);
                        placed = true;
                        left.count = 0;
                        break;
                    }
                    Some(mut cur) if cur.same_item_same_components(&left) => {
                        // LootCommand.canMergeItems includes a full stack.
                        // distributeToContainer counts the match even when
                        // there is no room, then tries the remaining slots.
                        let max = self.game.stack_max_size(&cur);
                        if cur.count > max {
                            continue;
                        }
                        placed = true;
                        let take = left.count.min(max - cur.count);
                        if take > 0 {
                            let event = if self.game.provenance_on() {
                                self.game.prepare_command_mint(&mut cur, p, Some(take))
                            } else {
                                None
                            };
                            cur.count += take;
                            left.count -= take;
                            if self.game.slot_set(s, Some(cur)) {
                                self.game.report_command_mint(event);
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
                self.game.container_changed_at(key);
                self.game.post_shelf_activation(key);
                used.push(d.clone());
            }
        }
        Ok(used)
    }
    fn select_replace_owners(&mut self, ctx: &Context, block: bool) -> R<usize> {
        self.owners = if block {
            vec![Owner::Block(self.game.block_pos_arg(ctx, "targetPos")?)]
        } else {
            self.game
                .entities(ctx, "entities", false)?
                .into_iter()
                .map(Owner::Entity)
                .collect()
        };
        Ok(self.owners.len())
    }
    fn replace_owner_block(&self, owner_idx: usize) -> Option<([i32; 3], bool)> {
        let Owner::Block(p) = self.owners[owner_idx] else {
            return None;
        };
        Some((p, self.game.block_container_size(p).is_some()))
    }
    fn replace_owner_has_slot(&mut self, owner_idx: usize, slot_name: &str) -> bool {
        !self
            .game
            .slots_named(&self.owners[owner_idx], slot_name)
            .is_empty()
    }
    fn replace_owner_set_slot(
        &mut self,
        owner_idx: usize,
        slot_name: &str,
        item: Option<ItemStack>,
    ) -> bool {
        let Some(slot) = self
            .game
            .slots_named(&self.owners[owner_idx], slot_name)
            .into_iter()
            .next()
        else {
            return false;
        };
        self.game.slot_accepts(&slot, item.as_ref())
            && self.game.slot_set_minted_by_command(&slot, item, None)
    }
    fn stack_display_name(&self, stack: &ItemStack) -> Text {
        self.game.stack_display_name(stack)
    }
}
