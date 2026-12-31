// Included in advancements/mod.rs to preserve its existing module scope.

impl Game<'_> {
    /// `SimpleCriterionTrigger.trigger`: test each open criterion of the
    /// trigger and award what it completes.
    pub(super) fn trigger(&mut self, name: &str, test: impl Fn(&Value, &dyn adv::World) -> bool) {
        if self.lan_acting_fake || self.remote.is_some() || self.no_player_here() {
            return;
        }
        self.load_advancements();
        let tree = self.adv.tree.clone();
        let Some(list) = tree.by_trigger.get(name) else {
            return;
        };
        self.trigger_criteria(&tree, list, test);
    }
    /// `trigger` for some of a trigger's criteria: (advancement, criterion)
    /// indexes in `tree`, in tree order.
    fn trigger_criteria(
        &mut self,
        tree: &Tree,
        list: &[(usize, usize)],
        test: impl Fn(&Value, &dyn adv::World) -> bool,
    ) {
        if self.lan_acting_fake {
            return;
        }
        let mut hits = Vec::new();
        {
            let view = CachedView::new(self);
            for &(ai, ci) in list {
                let a = &tree.list[ai];
                let c = &a.criteria[ci];
                if self.adv.progress.has(&a.id, &c.name) || self.adv.progress.done(a) {
                    continue;
                }
                if test(&c.conditions, &view) {
                    hits.push((ai, ci));
                }
            }
        }
        self.award_criteria_hits(tree, hits);
    }
    fn award_criteria_hits(&mut self, tree: &Tree, hits: Vec<(usize, usize)>) {
        if hits.is_empty() {
            return;
        }
        let date = now_text();
        for (ai, ci) in hits {
            self.grant_criterion(&tree.list[ai], &tree.list[ai].criteria[ci].name, &date);
        }
    }

    /// Mutate progress first, then tell listeners. Only the grant that actually completed the
    /// advancement may give rewards, and only if that completion survives the listeners.
    fn grant_criterion(&mut self, a: &adv::Advancement, criterion: &str, date: &str) -> bool {
        let was_done = self.adv.progress.done(a);
        if !self.adv.progress.grant(&a.id, criterion, date) {
            return false;
        }
        let player = self.lan_acting_uuid.unwrap_or(0);
        let completed = !was_done && self.adv.progress.done(a);
        let eligible = self.with_pending_completion(player, a, completed, |game| {
            game.advancement_progress(a, criterion, ProgressType::Grant);
        });
        // A hook can reload the tree. Queue the change under the current index, not the old one.
        if let Some(&index) = self.adv.tree.by_id.get(&a.id) {
            self.progress_changed(index);
        }
        if eligible {
            // A hook may have reloaded the tree: award the definition it holds
            // now, and only if it is still done under that definition.
            let tree = Arc::clone(&self.adv.tree);
            let award_index = tree.by_id.get(&a.id).copied().filter(|_| {
                tree.get(&a.id)
                    .is_some_and(|current| self.adv.progress.done(current))
            });
            if let Some(index) = award_index {
                self.award(index);
            }
        }
        true
    }

    fn with_pending_completion(
        &mut self,
        player: u128,
        a: &adv::Advancement,
        completed: bool,
        notify: impl FnOnce(&mut Self),
    ) -> bool {
        if !completed {
            notify(self);
            return false;
        }
        if let Some(outer) = self
            .adv
            .pending_completions
            .iter_mut()
            .rev()
            .find(|pending| pending.player == player && pending.advancement == a.id)
        {
            outer.superseded = true;
        }
        // A first-tick or reload grant can belong to a guest outside their
        // turn. Compare that same player's import count before and after.
        let replaced = self.replacements_of(player);
        self.adv.pending_completions.push(PendingCompletion {
            player,
            advancement: a.id.clone(),
            superseded: false,
        });
        notify(self);
        let pending = self
            .adv
            .pending_completions
            .pop()
            .expect("pending completion");
        // Imported progress does not pay out rewards, even if it is complete.
        !pending.superseded && self.replacements_of(player) == replaced
    }
    /// How many times a mod replaced the progress of the player the game acts as now.
    pub(in crate::game) fn replacements(&self) -> u32 {
        self.replacements_of(self.lan_acting_uuid.unwrap_or(0))
    }
    /// How many times a mod replaced the progress of one player.
    fn replacements_of(&self, player: u128) -> u32 {
        self.adv.replaced.get(&player).copied().unwrap_or(0)
    }
    /// A mod replaced the acting player's whole progress.
    pub(in crate::game) fn note_replacement(&mut self) {
        let player = self.lan_acting_uuid.unwrap_or(0);
        let count = self.replacements().wrapping_add(1);
        self.adv.replaced.insert(player, count);
    }
    /// `PlayerAdvancements.award` / `revoke` after a criterion's progress changed.
    fn advancement_progress(
        &mut self,
        advancement: &adv::Advancement,
        criterion: &str,
        progress_type: ProgressType,
    ) {
        if !mod_api::__private::listened(mod_api::HookId::PlayerAdvancementProgress) {
            return;
        }
        if let (Some(uuid), Some(entity_id), Some(name)) = (
            self.lan_acting_uuid,
            self.lan_acting_entity,
            self.lan_acting_name.clone(),
        ) {
            let progress = progress_snapshot(advancement, &self.adv.progress);
            self.native_player_advancement_progress(
                mod_api::__private::PlayerAdvancementProgressCall {
                    player: uuid,
                    player_entity_id: entity_id as i32,
                    name: &name,
                    advancement: &advancement.id,
                    criterion,
                    progress_type,
                    progress: &progress,
                },
            );
        }
    }
    /// Lend the hub each guest turn's actual advancement storage, without
    /// moving it back into a record while that turn is still active.
    pub(super) fn with_advancement_hub<R>(
        &mut self,
        run: impl FnOnce(
            &mut horizon_client::lan::hub::Hub,
            &mut horizon_client::lan::hub::advancements::AdvancementOwners<'_>,
        ) -> R,
    ) -> Option<R> {
        use horizon_client::lan::hub::advancements::{AdvancementOwners, AdvancementState};
        let host = self.lan.as_mut()?;
        let mut owners = AdvancementOwners::active(
            &self.lan_guest_swaps,
            AdvancementState {
                progress: &mut self.adv.progress,
                changed: &mut self.adv.changed,
                unlocked: &mut self.adv.unlocked,
                book: &mut self.level.recipe_book,
            },
        );
        Some(run(&mut host.hub, &mut owners))
    }

    /// Grant the hub's tick criteria one at a time: each hook sees the new
    /// progress before the completion's rewards and packets are applied.
    pub(super) fn run_native_advancement_grants(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let tasks = std::mem::take(&mut host.hub.native_advancement_grants);
        for task in tasks {
            let mut fresh = Vec::new();
            for grant in &task.grants {
                let Some(completed) = self
                    .with_advancement_hub(|hub, owners| hub.grant_native_tick(&task, grant, owners))
                    .flatten()
                else {
                    continue;
                };
                fresh.push(grant.clone());
                let definition = task
                    .sync
                    .advancements
                    .definition(&grant.advancement)
                    .expect("granted advancement");
                let eligible =
                    self.with_pending_completion(task.player, definition, completed, |game| {
                        if mod_api::__private::listened(mod_api::HookId::PlayerAdvancementProgress)
                        {
                            let progress = game
                                .with_advancement_hub(|hub, owners| {
                                    hub.advancement_task_progress(&task, owners, |progress| {
                                        progress_snapshot(definition, progress)
                                    })
                                })
                                .flatten()
                                .expect("granted task's progress");
                            game.native_player_advancement_progress(
                                mod_api::__private::PlayerAdvancementProgressCall {
                                    player: task.player,
                                    player_entity_id: task.entity_id,
                                    name: &task.name,
                                    advancement: &grant.advancement,
                                    criterion: &grant.criterion,
                                    progress_type: ProgressType::Grant,
                                    progress: &progress,
                                },
                            );
                        }
                    });
                if !eligible {
                    continue;
                }
                let acting = self.lan_acting == Some(task.conn);
                if acting || mod_api::__private::listened(mod_api::HookId::PlayerAdvancementEffects)
                {
                    let done = self
                        .with_advancement_hub(|hub, owners| {
                            hub.advancement_task_progress(&task, owners, |progress| {
                                progress.done(definition)
                            })
                        })
                        .flatten()
                        .unwrap_or(false);
                    if !done {
                        continue;
                    }
                }
                if acting {
                    self.award_definition(definition);
                } else if self.allow_advancement_effects(task.player, definition) {
                    self.with_advancement_hub(|hub, owners| {
                        hub.reward_native_tick(&task, grant, owners);
                    });
                }
            }
            self.with_advancement_hub(|hub, owners| {
                hub.finish_native_first_tick(&task, &fresh, owners);
            });
        }
        self.with_advancement_hub(|hub, owners| {
            if hub.native_reload_pending {
                hub.finish_reload_resources(owners);
            }
        });
    }
    /// `PlayerAdvancements.progressChanged`, kept for a network player's client.
    fn progress_changed(&mut self, index: usize) {
        if self.lan_acting.is_some() {
            self.adv.changed.insert(index);
        }
    }
    /// After `ServerRecipeBook.addRecipes`: the toast and the
    /// `recipe_unlocked` trigger of each recipe now known. Returns the
    /// number of recipe displays taken back out because a mod refused their
    /// discovery.
    pub(super) fn recipe_unlocked(&mut self, unlocked: &[String]) -> usize {
        let mut allowed = Vec::with_capacity(unlocked.len());
        let mut refused = Vec::new();
        let mut taken_back = 0;
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            for recipe in unlocked {
                let mut cancel = false;
                self.native_player_recipe_discovered(player, &name, recipe, &mut cancel);
                if cancel {
                    refused.push(recipe.clone());
                } else {
                    allowed.push(recipe.clone());
                }
            }
            if !refused.is_empty() {
                let removed = self
                    .level
                    .recipe_book
                    .remove_recipes(&world_stations!(self).recipe_index, &refused);
                taken_back = removed.len();
                if self.lan_acting.is_some() && !removed.is_empty() {
                    self.guest_packets.push(C::RecipeBookRemove(
                        horizon_protocol::packets::recipes::RecipeBookRemove { ids: removed },
                    ));
                }
            }
        } else {
            allowed.extend_from_slice(unlocked);
        }
        if self.lan_acting.is_some() {
            // A network player's client gets them in ClientboundRecipeBookAddPacket.
            self.adv.unlocked.extend_from_slice(&allowed);
        } else {
            self.recipe_toast(&allowed);
        }
        if !allowed.is_empty() {
            self.invalidate_mod_book_placement_knowledge();
        }
        if allowed.is_empty() || self.remote.is_some() || self.no_player_here() {
            return taken_back;
        }
        self.load_advancements();
        let tree = self.adv.tree.clone();
        for r in &allowed {
            let list = tree.recipe_criteria(r);
            if list.is_empty() {
                continue;
            }
            // Seen anew for each recipe: an advancement's reward may change the player.
            // Nearly every recipe's own advancement asks nothing of them.
            let asks = |&(a, c): &(usize, usize)| {
                !tree.list[a].criteria[c].conditions.read()["player"].is_null()
            };
            let me = if list.iter().any(asks) {
                self.player_entity_for("minecraft:recipe_unlocked")
            } else {
                EntityView::default()
            };
            self.trigger_criteria(&tree, &list, |c, w| adv::recipe_unlocked(c, &me, r, w));
        }
        taken_back
    }
    /// `ServerPlayer.awardRecipes`: fake players learn no recipes.
    pub(super) fn award_recipes(&mut self, recipes: &[String]) -> usize {
        if self.lan_acting_fake {
            return 0;
        }
        let index = &world_stations!(self).recipe_index;
        let (count, unlocked) = self.level.recipe_book.add_recipes(index, recipes);
        count.saturating_sub(self.recipe_unlocked(&unlocked))
    }

    /// `KnowledgeBookItem.use`: the book is used up and its recipes pass through
    /// `award_recipes`; a fake player learns nothing. A book naming a recipe this server does not have is
    /// vanilla's `Invalid recipe: {}` and knows nothing. Whether the click
    /// ends here: `InteractionResult.SUCCESS` does and swings, `FAIL` leaves
    /// the other hand its turn (`Minecraft.startUseItem`).
    pub(super) fn use_knowledge_book(&mut self, stack: &ItemStack) -> bool {
        if &*stack.item != "minecraft:knowledge_book" {
            return false;
        }
        let slot = self.held_slot();
        let mut hand = self.stack_in(slot).cloned();
        let infinite = self.creative;
        let index = &world_stations!(self).recipe_index;
        let result = horizon_client::recipe_book::Settings::knowledge_book_recipes(
            index, &mut hand, infinite,
        );
        *self.stack_in_mut(slot) = hand;
        match result {
            Ok(recipes) => {
                self.award_recipes(&recipes);
                self.award_stat("used", &stack.item, 1);
                self.swing_arm();
                true
            }
            Err(invalid) => {
                if let Some(id) = invalid {
                    log::error!("Invalid recipe: {id}");
                }
                false
            }
        }
    }
    /// `AdvancementRewards.grant`'s pickup: volume 0.2 at the player's feet,
    /// pitch `(nextFloat - nextFloat) * 0.7 + 1`, times 2. `playSound(null, …)`
    /// so the player hears it. The draws are the player's own random
    /// (`player.getRandom()`), which no level draw shares.
    fn advancement_pickup_sound(&mut self) {
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let at = [p.position.x, p.position.y, p.position.z];
        let mut random = horizon_client::random_source::entity();
        let pitch = ((random.next_float() - random.next_float()) * 0.7 + 1.0) * 2.0;
        self.audio
            .play("minecraft:entity.item.pickup", Some(at), 0.2, pitch);
    }
    /// `PlayerAdvancements.award` once done: `AdvancementRewards.grant`,
    /// then toast and announcement.
    fn award(&mut self, index: usize) {
        if self.lan_acting_fake {
            return;
        }
        let tree = self.adv.tree.clone();
        self.award_definition(&tree.list[index]);
    }

    /// `PlayerAdvancements.award` once done: `AdvancementRewards.grant`,
    /// then toast and announcement. Callers pass the definition they granted to.
    fn award_definition(&mut self, a: &adv::Advancement) {
        if self.lan_acting_fake {
            return;
        }
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            self.native_player_advancement_done(player, &name, &a.id);
            if !self.allow_advancement_effects(player, a) {
                return;
            }
        }
        let rewards = self.grant_rewards(a);
        if let Some(d) = &a.display {
            // A network player's client shows its own toast.
            if d.show_toast && !self.adv.quiet && self.lan_acting.is_none() {
                self.add_advancement_toast(Toast {
                    icon: d.icon.clone(),
                    frame: d.frame,
                    title: Text::translate(toast_label(d.frame).0, &[]),
                    description: Some(text_of(&d.title)),
                    slide: Slide::default(),
                    slot: None,
                    recipes: Vec::new(),
                    changed: false,
                    last_changed: 0,
                });
            }
            if d.announce
                && !self.lan_acting_virtual_operator
                && self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::SHOW_ADVANCEMENT_MESSAGES)
            {
                let key = match d.frame {
                    Frame::Task => "chat.type.advancement.task",
                    Frame::Goal => "chat.type.advancement.goal",
                    Frame::Challenge => "chat.type.advancement.challenge",
                };
                let name = adv_name(a);
                // PlayerList.broadcastSystemMessage: everyone hears of a
                // network player's advancement.
                match self.lan_acting_name.as_ref() {
                    // Player.getDisplayName.
                    Some(_) => {
                        let player = self.target_name(super::commands::Target::Player);
                        self.adv
                            .announced
                            .push((self.lan_acting_uuid, Text::translate(key, &[player, name])));
                    }
                    None => {
                        let text = Text::translate(key, &[self.player_display_text(), name]);
                        // The guests hear of the host's advancement too, unless the host is hidden.
                        if let Some(host) = &self.lan {
                            let content =
                                horizon_client::lan::data::component_nbt(&text.component());
                            if let Some(uuid) = self
                                .level
                                .player_uuid
                                .map(horizon_client::lan::playerdata::ints_uuid)
                            {
                                host.hub.system_line_about(
                                    uuid,
                                    Some(horizon_client::lan::SystemLine::Advancement),
                                    content,
                                    |_| true,
                                );
                            } else {
                                host.hub.system_message(content);
                            }
                        }
                        self.system_message(text);
                    }
                }
            }
        }
        self.recipe_unlocked(&rewards);
    }
    /// `AdvancementRewards.grant`: the experience, recipes, loot and function of
    /// a finished advancement, and the recipes it unlocked for the
    /// `recipe_unlocked` trigger, which the caller runs after its toast and
    /// announcement. Returns those recipes.
    fn grant_rewards(&mut self, a: &adv::Advancement) -> Vec<String> {
        // AdvancementRewards.grant: giveExperiencePoints runs even for 0.
        self.give_experience_points(a.rewards.experience);
        // ServerPlayer.awardRecipesByKey: the rewards that name a recipe.
        let rewards: Vec<String> = a
            .rewards
            .recipes
            .iter()
            .filter(|r| world_stations!(self).recipe_index.contains(r))
            .cloned()
            .collect();
        let (_, unlocked) = self
            .level
            .recipe_book
            .add_recipes(&world_stations!(self).recipe_index, &rewards);
        for table in &a.rewards.loot {
            let mut items = self.roll_advancement_loot(table);
            let origin = self
                .player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z]);
            self.search_drop_maps(&mut items, origin, false);
            for s in items {
                // Inventory.add returns false when anything is left, and
                // AdvancementRewards then drops that remainder with no
                // pickup sound. A stack the inventory takes whole plays
                // entity.item.pickup at the player's feet.
                if let Some(rest) = self.add_stack_to_inventory(s) {
                    // `player.drop(rest, false)`: the main hand swings and
                    // the stack leaves from the eyes along the view, then
                    // `setNoPickUpDelay` and `setTarget(player.getUUID())`
                    // restrict it to the rewarded player.
                    let target = self.acting_player_uuid();
                    if let Some(id) = self.drop_stack_from_eyes(rest, false)
                        && let Some(item) = self.dropped.iter_mut().rev().find(|d| d.id == id)
                    {
                        item.pickup_delay = 0;
                        item.target = Some(target);
                    }
                } else {
                    self.advancement_pickup_sound();
                }
            }
        }
        if let Some(function) = &a.rewards.function {
            self.run_advancement_reward_function(function);
        }
        unlocked
    }
    /// `AdvancementRewards.grant`'s loot roll: `LootParams` with
    /// THIS_ENTITY the player and ORIGIN the player's position, on the
    /// player's level (`LootContextParamSets.ADVANCEMENT_REWARD`), so a
    /// reward table's location and entity conditions read the player, as
    /// the predicate-check path already does.
    fn roll_advancement_loot(&mut self, table: &str) -> Vec<ItemStack> {
        let Some(at) = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z])
        else {
            return world_items!(self).loot_table(table, false, None, &mut self.world.random);
        };
        let place = self.loot_place_at(at, None);
        let this = self.killer_loot_entity(None);
        let data = horizon_client::structure_blocks::loot_data(
            &self.options.resources,
            &self.pack_files(),
            self.res.item_defaults(),
        );
        let items = world_items!(self);
        let random = &mut self.world.random;
        match data {
            Some(data) => {
                let matcher = |p: &Value, e: &horizon_world::loot::LootEntity| {
                    data.entity_matches(p, Some(e))
                };
                horizon_world::loot::with_native_loot_place(place, || {
                    items.loot_table_with_target(table, false, None, &this, &matcher, random)
                })
            }
            None => horizon_world::loot::with_native_loot_place(place, || {
                items
                    .roll_loot_table(table, None, true, random)
                    .unwrap_or_default()
            }),
        }
    }
    /// `InventoryChangeTrigger`, checked when the inventory changes.
    pub(super) fn check_inventory_trigger(&mut self) {
        use std::hash::{Hash, Hasher};
        let memo = &mut self.adv.component_hashes;
        let first = self.adv.last_inventory.is_none();
        let menu = match self.lan_acting {
            Some(conn) => self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn)?.menu.as_ref())
                .map(|menu| InventoryMenu::Guest(menu.window)),
            None => self.container.map(InventoryMenu::Host),
        };
        let seen = self.adv.last_inventory.get_or_insert_default();
        // `ServerPlayer.initMenu`: a new menu's `lastSlots` are empty, so each
        // stack in the main inventory and hotbar is new to it.
        let opened = menu.is_some() && seen.menu != menu;
        seen.menu = menu;
        let last = &mut seen.slots;
        // The slots `triggerSlotListeners` calls `slotChanged` for.
        let mut changed: Vec<usize> = Vec::new();
        let mut heard = first;
        for (i, s) in self
            .inventory
            .iter()
            .chain(self.armor.iter())
            .chain(std::iter::once(&self.offhand))
            .enumerate()
        {
            // `AbstractContainerMenu.triggerSlotListeners` fires when a slot no
            // longer `ItemStack.matches` what it last saw: the item, the count or
            // any component (the damage, a name, enchantments...). Components are
            // hashed only when their allocation is new to `component_hashes`:
            // unchanged ones cost a pointer comparison, not a walk through a
            // shulker box's contents, every tick.
            let key = s.as_ref().map_or(0, |s| {
                let components = s.extra.as_ref().map(|data| {
                    const WAYS: usize = 4;
                    if memo.len() < (i + 1) * WAYS {
                        memo.resize_with((i + 1) * WAYS, Default::default);
                    }
                    let ways = &mut memo[i * WAYS..(i + 1) * WAYS];
                    let at = ways
                        .iter()
                        .position(|(seen, _)| std::ptr::eq(seen.as_ptr(), Arc::as_ptr(data)))
                        .unwrap_or_else(|| {
                            let mut c = horizon_core::fast_hash::FxHasher::default();
                            data.hash(&mut c);
                            ways[WAYS - 1] = (Arc::downgrade(data), c.finish());
                            WAYS - 1
                        });
                    ways[..=at].rotate_right(1);
                    ways[0].1
                });
                let mut h = horizon_core::fast_hash::FxHasher::default();
                (&s.item, s.count, s.damage, components).hash(&mut h);
                h.finish().max(1)
            });
            if last.len() <= i {
                last.push(0);
            }
            let differs = last[i] != key;
            last[i] = key;
            heard |= differs;
            let slot_changed = if i < self.inventory.len() {
                if opened { key != 0 } else { differs }
            } else if seen.menu.is_none() {
                let previous = &mut seen.equipment[i - self.inventory.len()];
                std::mem::replace(previous, key) != key
            } else {
                false
            };
            if slot_changed {
                changed.push(i);
            }
        }
        // Native mods hear the change before any criterion is looked at, so
        // they do with no `inventory_changed` advancement in the tree too
        // (`native_player_inventory_changed`, API 579).
        if heard
            && self.remote.is_none()
            && !self.no_player_here()
            && mod_api::__private::listened(mod_api::HookId::PlayerInventoryChanged)
        {
            let stacks = inventory_slots(&self.inventory, &self.armor, &self.offhand);
            let player = self.native_acting_id();
            self.native_player_inventory_changed(player, &stacks);
        }
        // `ServerPlayer.containerListener` triggers for a changed slot only.
        if changed.is_empty() {
            return;
        }
        let stacks: Vec<(usize, ItemView)> = self
            .inventory
            .iter()
            .chain(self.armor.iter())
            .chain(std::iter::once(&self.offhand))
            .enumerate()
            .filter_map(|(slot, s)| Some((slot, s.as_ref()?)))
            .map(|(slot, s)| (slot, item_view(s, &self.items().component_defaults)))
            .collect();
        // InventoryChangeTrigger slots: occupied, full and empty counts.
        let all: Vec<&Option<ItemStack>> = self
            .inventory
            .iter()
            .chain(self.armor.iter())
            .chain(std::iter::once(&self.offhand))
            .collect();
        let occupied = all.iter().filter(|s| s.is_some()).count() as f64;
        let empty = all.len() as f64 - occupied;
        let full = all
            .iter()
            .filter_map(|s| s.as_ref())
            .filter(|s| {
                self.res
                    .items()
                    .get(&s.item)
                    .is_some_and(|i| s.count >= i.max_stack)
            })
            .count() as f64;
        // Only the criteria the items held could pass (`InventoryIndex`).
        if self.remote.is_some() || self.no_player_here() {
            return;
        }
        self.load_advancements();
        let tree = self.adv.tree.clone();
        let index = self.inventory_index();
        let list = index.candidates(stacks.iter().map(|(_, s)| s.id.as_str()));
        if list.is_empty() {
            return;
        }
        let me = self.player_entity_for("minecraft:inventory_changed");
        self.trigger_criteria(&tree, &list, move |c, w| {
            let slots = &c["slots"];
            let range = |k: &str, v: f64| {
                let r = &slots[k];
                r.is_null()
                    || r.as_f64().is_some_and(|n| (n - v).abs() < 0.5)
                    || r.is_object()
                        && r["min"].as_f64().is_none_or(|m| v >= m)
                        && r["max"].as_f64().is_none_or(|m| v <= m)
            };
            if !(range("occupied", occupied) && range("full", full) && range("empty", empty)) {
                return false;
            }
            let mut wanted: Vec<&Value> = c["items"]
                .as_array()
                .map(|a| a.iter().collect())
                .unwrap_or_default();
            // `TriggerInstance.matches`: one predicate is tested on the stack
            // of the changed slot, several on the whole inventory.
            let changed_only = wanted.len() == 1;
            for (slot, s) in &stacks {
                if !changed_only || changed.contains(slot) {
                    wanted.retain(|p| !adv::item(p, s, w));
                }
            }
            // `InventoryChangeTrigger.TriggerInstance`'s `player`
            // (`ContextAwarePredicate`), tested by `SimpleCriterionTrigger.trigger`.
            wanted.is_empty()
                && adv::conditions(
                    &c["player"],
                    &adv::Entities {
                        this: Some(&me),
                        origin: me.position,
                        tool: None,
                        block_pos: None,
                    },
                    w,
                )
        });
    }
    fn has_open_trigger(&mut self, name: &str) -> bool {
        if self.lan_acting_fake || self.remote.is_some() || self.no_player_here() {
            return false;
        }
        self.load_advancements();
        let Some(list) = self.adv.tree.by_trigger.get(name) else {
            return false;
        };
        list.iter().any(|&(ai, ci)| {
            let a = &self.adv.tree.list[ai];
            !self.adv.progress.has(&a.id, &a.criteria[ci].name) && !self.adv.progress.done(a)
        })
    }
    fn tick_filter_matches(&self, f: &adv::TickFilter) -> bool {
        let Some(p) = self.player.as_ref() else {
            return false;
        };
        if f.requires_sneaking && p.pose != horizon_client::pose::Pose::Crouching {
            return false;
        }
        if f.requires_sprinting && !p.sprinting {
            return false;
        }
        if f.requires_swimming && p.pose != horizon_client::pose::Pose::Swimming {
            return false;
        }
        if f.requires_on_fire && p.fire_ticks <= 0 {
            return false;
        }
        if f.requires_vehicle && self.riding.is_none() {
            return false;
        }
        if f.requires_effects && self.potions.effects.list.is_empty() {
            return false;
        }
        let eq = f.requires_equipment_mask;
        if eq != 0 {
            if eq & 1 != 0 && self.held().is_none() {
                return false;
            }
            if eq & 2 != 0 && self.offhand.is_none() {
                return false;
            }
            for slot in 0..4 {
                if eq & (1 << (2 + slot)) != 0 && self.armor[slot].is_none() {
                    return false;
                }
            }
        }
        if let Some(wanted) = &f.requires_location_block {
            let pos = [
                p.position.x.floor() as i32,
                p.position.y.floor() as i32,
                p.position.z.floor() as i32,
            ];
            let state = self.world.block(pos[0], pos[1], pos[2]);
            let name: &str = &self.res.facts().get(state).name;
            if name != wanted {
                return false;
            }
        }
        true
    }
    /// `PlayerTrigger.LOCATION` every 20 of the player's own ticks (`tickCount % 20`), and the others.
    pub(super) fn tick_advancements(&mut self) {
        if self.player.is_none() || self.remote.is_some() {
            return;
        }
        self.check_inventory_trigger();
        // ServerPlayer.tick: PlayerTrigger.TICK every tick, pre-filtered against
        // necessary top-level criteria flags/equipment/blocks before building `EntityView`.
        if !self.lan_acting_fake && !self.no_player_here() {
            self.load_advancements();
            let tree = self.adv.tree.clone();
            if let Some(list) = tree.by_trigger.get("minecraft:tick") {
                let filters = tree.tick_filters();
                let mut candidates = std::mem::take(&mut self.adv.tick_candidates);
                candidates.clear();
                for (pos, &(ai, ci)) in list.iter().enumerate() {
                    let a = &tree.list[ai];
                    if self.adv.progress.done(a)
                        || self.adv.progress.has(&a.id, &a.criteria[ci].name)
                    {
                        continue;
                    }
                    if filters
                        .get(pos)
                        .is_some_and(|f| !self.tick_filter_matches(f))
                    {
                        continue;
                    }
                    candidates.push((ai, ci));
                }
                if !candidates.is_empty() {
                    let me = self.player_entity_for("minecraft:tick");
                    self.trigger_criteria(&tree, &candidates, |c, w| {
                        let ctx = adv::Entities {
                            this: Some(&me),
                            origin: me.position,
                            tool: None,
                            block_pos: None,
                        };
                        adv::conditions(&c["player"], &ctx, w)
                    });
                }
                candidates.clear();
                self.adv.tick_candidates = candidates;
            }
        }
        // ServerPlayer.onEffectAdded and onEffectsRemoved keep the start of a
        // levitation; tick fires LEVITATION while there is one.
        let levitating = self
            .potions
            .effects
            .list
            .iter()
            .any(|e| e.id == "levitation");
        match (levitating, self.adv.levitation) {
            (true, None) => {
                let at = self
                    .player
                    .as_ref()
                    .map(|p| [p.position.x, p.position.y, p.position.z]);
                self.adv.levitation = at.map(|at| (at, self.ticks));
            }
            (false, Some(_)) => self.adv.levitation = None,
            _ => {}
        }
        if let Some((start, since)) = self.adv.levitation {
            self.trigger_levitation(start, (self.ticks - since) as i64);
        }
        self.tick_marks();
        if self.own_tick_count().is_some_and(|n| n % 20 == 0)
            && self.has_open_trigger("minecraft:location")
        {
            self.tick_location();
        }
    }
}
