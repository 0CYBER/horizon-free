// Included in commands/mod.rs to preserve its existing module scope.

impl Game<'_> {
    /// `Item.getDescriptionId`: a block item's is the block's. With neither key
    /// translated (a content mod item without a lang entry), the item is a block
    /// item when a block shares its id; vanilla then shows the untranslated key.
    pub(super) fn item_description_key(&self, item: &str) -> String {
        let (namespace, path) = item.split_once(':').unwrap_or(("minecraft", item));
        let item_key = format!("item.{namespace}.{path}");
        let block_key = format!("block.{namespace}.{path}");
        if self.pack.names.get(&item_key).is_some() {
            item_key
        } else if self.pack.names.get(&block_key).is_some()
            || self.pack.assets.registry.default_state(item).is_some()
        {
            block_key
        } else {
            item_key
        }
    }
    /// `ItemStack.getHoverName` as `Text`: the custom name, a part's
    /// `item_name`, else vanilla's hover name (see
    /// `stations::hover_name_text` for the vanilla order).
    pub(in crate::game) fn stack_hover_name_text(&self, s: &ItemStack) -> Text {
        // A part's `item_name` sits between the custom name and vanilla's
        // hover chain; `hover_name_text` itself reads the custom name first.
        if s.data()
            .and_then(|data| data.custom_name.as_ref())
            .is_none()
            && let Some(name) = self.part_item_name(s)
        {
            return name;
        }
        horizon_client::stations::hover_name_text(&self.pack.names, s)
    }
    /// `ItemStack.getDisplayName`: the hover name (custom name in italics,
    /// a part's `item_name`, a written book's title, a potion's effect name,
    /// a lodestone compass, else the item's translated name) in brackets, in
    /// the rarity colour and showing the stack on hover unless it is empty.
    pub(super) fn stack_display_name(&self, s: &ItemStack) -> Text {
        let item = &*s.item;
        let empty = item == "minecraft:air" || s.count == 0;
        let custom = s.data().and_then(|data| data.custom_name.as_ref());
        let hover = self.stack_hover_name_text(s);
        // Component.empty().append(getHoverName()), italic for a custom name.
        let mut name = Text::empty().append(hover);
        if custom.is_some() {
            name = name.italic();
        }
        let wrapped = Text::translate("chat.square_brackets", &[name]);
        if empty {
            return wrapped;
        }
        let default_rarity = self.item_rarity(item);
        let color = match horizon_client::item_tooltip::rarity(s, &default_rarity) {
            "uncommon" => text::YELLOW,
            "rare" => text::AQUA,
            "epic" => text::LIGHT_PURPLE,
            _ => text::WHITE,
        };
        // HoverEvent.ShowItem: the count only when it is not one.
        let mut shown = serde_json::json!({"action": "show_item", "id": item});
        if s.count != 1 {
            shown["count"] = s.count.into();
        }
        wrapped
            .with_color(color)
            .with_component_fields(vec![("hover_event".into(), shown)])
    }
    fn cmd_give(&mut self, ctx: &Context) -> R<i32> {
        let Some(Arg::Item(input)) = ctx.get("item").cloned() else {
            return Ok(0);
        };
        // GiveCommand: `item.createItemStack(1, false)`, then copies of it.
        let ItemStack { damage, extra, .. } = self.command_item_stack(&input, 1)?;
        let id = input.id;
        let count = Self::int(ctx, "count").unwrap_or(1);
        let targets = self.entities(ctx, "targets", true)?;
        let max_stack = self.stack_max_size_of(&id, extra.as_deref()) as i32;
        // A native mod's item can stack far past vanilla's 99: saturate rather
        // than overflow on a size near i32::MAX.
        let limit = max_stack.saturating_mul(100);
        // The prototype stack (`input.createItemStack(1)`): the too-many
        // error names it as the success messages do, components and all.
        let prototype = ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: id.as_str().into(),
            count: 1,
            damage,
            extra: extra.clone(),
        };
        if count > limit {
            return Err(CommandError::new(Text::translate(
                "commands.give.failed.toomanyitems",
                &[
                    Text::literal(limit.to_string()),
                    self.stack_display_name(&prototype),
                ],
            )));
        }
        // An air stack is empty: nothing is given (but the message still is).
        let empty = id == "minecraft:air";
        let issuer = self.provenance_on().then(|| self.command_mint_actor());
        for &t in targets.iter().filter(|_| !empty) {
            // The player's UUID, which an item they could not hold is set to.
            let conn = match t {
                Target::Guest(conn) => Some(conn),
                _ => self.lan_acting,
            };
            let uuid = match conn {
                Some(conn) => self
                    .command_guest(conn)
                    .map(|g| horizon_client::lan::playerdata::uuid_ints(g.uuid)),
                None => Some(self.level.ensure_player_uuid()),
            };
            self.observe_give(conn, |game| {
                game.for_player(t, |g| {
                    let mut remaining = count;
                    while remaining > 0 {
                        let size = remaining.min(max_stack);
                        remaining -= size;
                        g.give_acting_stack(
                            ItemStack {
                                stack_id: horizon_core::provenance::StackId::NONE,
                                item: id.as_str().into(),
                                count: size as u32,
                                damage,
                                extra: extra.clone(),
                            },
                            uuid,
                            issuer,
                        );
                    }
                    // containerMenu.broadcastChanges: InventoryChangeTrigger
                    // (and its announcement) comes before the command's message.
                    if g.player.is_some() {
                        g.check_inventory_trigger();
                    }
                })
            });
        }
        // The prototype stack: one item.
        let name = self.stack_display_name(&prototype);
        let message = if targets.len() == 1 {
            Text::translate(
                "commands.give.success.single",
                &[
                    Text::literal(count.to_string()),
                    name,
                    self.target_name(targets[0]),
                ],
            )
        } else {
            Text::translate(
                "commands.give.success.multiple",
                &texts(&[
                    Text::literal(count.to_string()),
                    name,
                    Text::literal(targets.len().to_string()),
                ]),
            )
        };
        self.feedback(message);
        Ok(targets.len() as i32)
    }

    #[allow(dead_code)]
    fn item_matches(&self, predicate: &ItemInput, item: &str) -> bool {
        if predicate.any {
            return true;
        }
        if predicate.tag {
            let tag = predicate.id.trim_start_matches("minecraft:");
            return self
                .res
                .items()
                .item_tags
                .get(tag)
                .or_else(|| self.items().item_tags.get(&predicate.id))
                .is_some_and(|s| {
                    s.contains(item) || s.contains(item.trim_start_matches("minecraft:"))
                });
        }
        predicate.id == item
    }
    /// `ItemPredicateArgument`: the item test and its `[...]` component
    /// tests (presence, `=` equality, `~` sub-predicates, `!` negation, `|` alternatives).
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "keep the single-stack entry point for compatibility and tests"
        )
    )]
    pub(super) fn stack_matches(&self, predicate: &ItemInput, stack: &ItemStack) -> bool {
        item_predicate::stack_matches(self, predicate, stack)
    }
    /// `ItemPredicateArgument.createComponentExistencePredicate`: the stack's
    /// effective component presence, with its patch ahead of its prototype.
    #[allow(dead_code)]
    fn stack_component_present(&self, stack: &ItemStack, id: &str) -> bool {
        item_predicate::stack_component_present(self, stack, id)
    }
    fn cmd_clear(&mut self, ctx: &Context) -> R<i32> {
        let targets = if ctx.get("targets").is_some() {
            self.entities(ctx, "targets", true)?
        } else {
            vec![self.implied(true)?]
        };
        let predicate = match ctx.get("item") {
            Some(Arg::Item(i)) => i.clone(),
            _ => ItemInput {
                id: "*".into(),
                tag: false,
                any: true,
                components: None,
            },
        };
        let max = Self::int(ctx, "maxCount").unwrap_or(-1);
        let counting = max == 0;
        // ClearInventoryCommands.clearInventory: each player on their own.
        let mut removed = 0i32;
        let mut found = Vec::new();
        for &t in &targets {
            let n = self.clear_player(t, &predicate, max, counting);
            removed += n;
            if n != 0 {
                found.push(t);
            }
        }
        if removed == 0 {
            return Err(if targets.len() == 1 {
                CommandError::new(Text::translate(
                    "clear.failed.single",
                    &[self.target_name(targets[0])],
                ))
            } else {
                err("clear.failed.multiple", &[&targets.len()])
            });
        }
        let kind = if counting { "test" } else { "success" };
        let (key, who) = match found[..] {
            [only] => ("single", self.target_name(only)),
            _ => ("multiple", Text::literal(found.len().to_string())),
        };
        self.feedback(Text::translate(
            &format!("commands.clear.{kind}.{key}"),
            &[Text::literal(removed.to_string()), who],
        ));
        Ok(removed)
    }
    /// Inventory.clearOrCountMatchingItems for the player in place: `max`
    /// of the matching items go (all when negative, none and only counted
    /// when 0). Returns how many matched.
    fn clear_matching(&mut self, predicate: &ItemInput, max: i32) -> i32 {
        let counting = max == 0;
        // Inventory slots 0..40: main, armor feet to head, off hand; then
        // clearOrCountMatchingItems visits `inventoryMenu.getCraftSlots()` (the
        // 2x2, never an open crafting table's 3x3) and the carried stack.
        let mut removed = 0i32;
        let mut budget = if max < 0 { i32::MAX } else { max };
        let all = |g: &Self| -> Vec<Option<ItemStack>> {
            let mut v: Vec<Option<ItemStack>> = g.inventory.clone();
            v.extend(g.armor.iter().rev().cloned());
            v.push(g.offhand.clone());
            v.extend(g.craft_grid[..4].iter().cloned());
            v.push(g.carried.clone());
            v
        };
        let matcher = item_predicate::StackPredicate::new(predicate);
        let matching: Vec<bool> = all(self)
            .iter()
            .map(|s| s.as_ref().is_some_and(|s| matcher.matches(self, s)))
            .collect();
        let provenance = !counting && self.provenance_player_destruction_on();
        let mut cleared = Vec::new();
        let inventory_len = self.inventory.len();
        let armor_len = self.armor.len();
        let grid_len = self.craft_grid.len();
        let mut slots: Vec<&mut Option<ItemStack>> = Vec::new();
        slots.extend(self.inventory.iter_mut());
        slots.extend(self.armor.iter_mut().rev());
        slots.push(&mut self.offhand);
        slots.extend(self.craft_grid[..4].iter_mut());
        slots.push(&mut self.carried);
        for (index, (slot, matches)) in slots.into_iter().zip(matching).enumerate() {
            if !matches {
                continue;
            }
            let Some(stack) = slot.as_mut() else { continue };
            let take = if counting {
                stack.count as i32
            } else {
                (stack.count as i32).min(budget)
            };
            removed += take;
            if !counting {
                budget -= take;
                if provenance && stack.count == take as u32 {
                    let saved_slot = if index < inventory_len {
                        index as u16
                    } else {
                        let equipment = index - inventory_len;
                        if equipment < armor_len {
                            100 + equipment as u16
                        } else if equipment == armor_len {
                            150
                        } else if equipment == armor_len + 1 + grid_len {
                            horizon_client::lan::provenance::CURSOR_SLOT
                        } else {
                            horizon_client::lan::provenance::CURSOR_SLOT
                                + (equipment - armor_len) as u16
                        }
                    };
                    cleared.push((saved_slot, stack.clone()));
                }
                stack.count -= take as u32;
                if stack.count == 0 {
                    *slot = None;
                }
                if budget == 0 {
                    break;
                }
            }
        }
        for (slot, stack) in cleared {
            self.provenance_record_gone(slot, stack, horizon_core::provenance::Destroy::Command);
        }
        removed
    }
}
