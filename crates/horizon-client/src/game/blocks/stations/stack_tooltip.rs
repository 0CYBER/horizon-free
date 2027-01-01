// Item stack naming, tooltip line construction, bundle tooltip layout, and slot tooltip drawing.

impl Game<'_> {
    // ---------------------------------------------------------------- tooltips

    /// `ItemStack.getTooltipLines` subset: name in rarity colour, lore,
    /// potion effects, enchantments (gray, curses red), stored enchantments, trims.
    pub(super) fn stack_tooltip(
        &self,
        stack: &ItemStack,
    ) -> Vec<(horizon_client::text::Text, u32)> {
        self.stack_tooltip_lines(stack, false, false)
    }
    /// `ItemStack.getRarity`'s colour for the name line and a `[name]` link.
    fn rarity_color(&self, stack: &ItemStack) -> u32 {
        let props = self.stations().enchantments.props(&stack.item);
        let rarity = horizon_client::item_tooltip::rarity(
            stack,
            props.map_or("common", |p| p.rarity.as_str()),
        );
        match rarity {
            "uncommon" => rgba(255, 255, 85, 255),
            "rare" => rgba(85, 255, 255, 255),
            "epic" => rgba(255, 85, 255, 255),
            _ => u32::MAX,
        }
    }
}

impl horizon_client::menu::ItemNames for Game<'_> {
    fn hover_name(&self, stack: &ItemStack) -> String {
        self.stack_hover_name(stack)
    }
}

impl Game<'_> {
    /// `ItemPart::item_name` (`Item.getName(ItemStack)`): a part-supplied name
    /// for `stack`, or `None` to keep the default (`minecraft:item_name`, else
    /// the item's own name). Costs one lookup when no part listens for the item.
    pub(in crate::game) fn part_item_name(
        &self,
        stack: &ItemStack,
    ) -> Option<horizon_client::text::Text> {
        if !mod_api::__private::item_listens(mod_api::HookId::ItemName, &stack.item) {
            return None;
        }
        let mut name = None;
        self.native_item_name(stack, &mut name);
        name
    }
    /// `ItemStack.getHoverName` as plain text: the custom name, a part's
    /// `item_name`, else vanilla's hover name (see `stations::hover_name`).
    pub(in crate::game) fn stack_hover_name(&self, stack: &ItemStack) -> String {
        if let Some(n) = stack.custom_name() {
            return n;
        }
        if let Some(name) = self.part_item_name(stack) {
            return name.plain();
        }
        stations::hover_name(&self.pack.names, stack)
    }
    /// `ItemStack.getStyledHoverName`: the custom name in italics, a part's
    /// `item_name` with its own style, else vanilla's styled hover name.
    pub(in crate::game) fn styled_stack_name(
        &self,
        stack: &ItemStack,
    ) -> horizon_client::text::Text {
        if let Some(component) = stack.data().and_then(|d| d.custom_name.as_ref()) {
            return horizon_client::entity_nbt::name_text(component).with_style(
                &horizon_client::text::Style {
                    italic: Some(true),
                    ..Default::default()
                },
            );
        }
        if let Some(name) = self.part_item_name(stack) {
            return name;
        }
        horizon_client::item_tooltip::styled_name(stack, || self.stack_hover_name(stack))
    }
    /// `ItemStack.getTooltipLines`. A `nested` stack is a crossbow's
    /// projectile: `ChargedProjectiles.addProjectileTooltip` takes its details
    /// without the name, the player and the advanced flag. `creative` is
    /// `TooltipFlag.isCreative`: a creative tab's own slot.
    fn stack_tooltip_lines(
        &self,
        stack: &ItemStack,
        nested: bool,
        creative: bool,
    ) -> Vec<(horizon_client::text::Text, u32)> {
        self.build_stack_tooltip_lines(
            stack,
            nested,
            creative,
            self.options_advanced_tooltips(),
            true,
        )
    }

    pub(in crate::game) fn item_resource_tooltip(
        &self,
        stack: &ItemStack,
        advanced: bool,
        creative: bool,
    ) -> Option<Vec<mod_api::TooltipElement>> {
        self.items().get(&stack.item)?;
        let mod_callbacks = IN_TOOLTIP_CALLBACK.with(|depth| depth.get() == 0);
        self.build_stack_tooltip_lines(stack, false, creative, advanced, mod_callbacks)
            .into_iter()
            .map(|(text, color)| {
                text.try_into_api()
                    .map(|text| mod_api::TooltipElement::Text(text, color))
            })
            .collect::<Result<Vec<_>, _>>()
            .ok()
    }

    fn build_stack_tooltip_lines(
        &self,
        stack: &ItemStack,
        nested: bool,
        creative: bool,
        advanced: bool,
        mod_callbacks: bool,
    ) -> Vec<(horizon_client::text::Text, u32)> {
        #[cfg(test)]
        TOOLTIP_BUILDS.with(|n| n.set(n.get() + 1));
        let _tooltip_callback_guard = mod_callbacks.then(TooltipCallbackGuard::enter);
        let e: &Enchantments = self.active_enchantment_definitions();
        let color = self.rarity_color(stack);
        let advanced = !nested && advanced;
        let display =
            horizon_client::item_tooltip::tooltip_display(stack, self.items().get(&stack.item));
        let mut lines = Vec::new();
        // `getTooltipLines`: outside a creative tab, a hidden tooltip returns before
        // `addDetailsToTooltip`, with only `OP_NBT_WARNING` when it applies. A crossbow's
        // projectile goes to `addDetailsToTooltip` directly, hidden or not.
        if !nested && !display.name_visible(creative) {
            self.push_op_warning(stack, &mut lines);
            return lines;
        }
        let shown = !nested;
        if shown {
            let name = self.styled_stack_name(stack);
            lines.push((name, color));
        }
        let translate = |k: &str| self.pack.names.display_get(k);
        // `TooltipContext.of(level).tickRate`: the level's `/tick rate`, which
        // effect durations count at, as the inventory's effect list does.
        let tick_rate = self.clock.rate();
        let push = |lines: &mut Vec<(horizon_client::text::Text, u32)>, s: String, c: u32| {
            lines.push((horizon_client::text::Text::legacy(&s), c));
        };
        let gray = rgba(170, 170, 170, 255);
        let item_info = self.items().get(&stack.item);
        // SmithingTemplateItem.appendHoverText: `Item.appendHoverText` comes
        // before the components.
        for (text, c) in horizon_client::item_tooltip::smithing_template_lines(stack, &translate) {
            push(&mut lines, text, c);
        }
        // DiscFragmentItem.appendHoverText.
        if let Some(text) = horizon_client::item_tooltip::disc_fragment_line(stack, &translate) {
            push(&mut lines, text, gray);
        }
        // HangingEntityItem.appendHoverText: a painting's variant, its title,
        // author and size, or in a creative tab "Random variant".
        if &*stack.item == "minecraft:painting" && display.shows("minecraft:painting/variant") {
            if let Some(v) = self.painting_variants().of_stack(stack) {
                for part in [&v.title, &v.author].into_iter().flatten() {
                    let text = horizon_client::component::to_text(part, &mut |_| Text::empty());
                    lines.push((text, u32::MAX));
                }
                let size = [v.width, v.height].map(|n| Text::literal(n.to_string()));
                lines.push((Text::translate("painting.dimensions", &size), u32::MAX));
            } else if creative
                && stack
                    .data()
                    .and_then(|d| d.other("minecraft:painting/variant"))
                    .is_none()
            {
                let random = Text::translate("painting.random", &[]);
                lines.push((random.with_color(horizon_client::text::GRAY), u32::MAX));
            }
        }
        // A mod item's own `Item.appendHoverText`, its parts' lines, before the components; a
        // tooltip the stack hides, and a crossbow's projectile, stay without them.
        if mod_callbacks && !nested && !lines.is_empty() {
            let mut own = Vec::new();
            self.native_tooltip(stack, &mut own);
            lines.extend(own);
        }
        // The component details, marked for the placements of the registered appenders.
        let appenders = mod_callbacks.then(mod_api::__private::tooltip_appenders);
        let appenders = appenders.as_deref().unwrap_or_default();
        let mut details = horizon_client::item_tooltip::DetailMarks::new(!appenders.is_empty());
        details.start("minecraft:tropical_fish/pattern", lines.len());
        // TropicalFish.Pattern.addToTooltip.
        for text in horizon_client::item_tooltip::tropical_fish_lines(stack, &display) {
            lines.push((text, gray));
        }
        details.start("minecraft:instrument", lines.len());
        // InstrumentComponent.addToTooltip.
        if let Some(text) =
            horizon_client::item_tooltip::instrument_line(stack, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:map_id", lines.len());
        // MapId.addToTooltip: the saved data's lock and scale, when it is known.
        let map = stack
            .data()
            .and_then(|d| d.map_id)
            .and_then(|id| self.maps.data.get(id))
            .map(|m| (m.locked, m.scale));
        for text in
            horizon_client::item_tooltip::map_id_lines(stack, &display, advanced, map, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:bees", lines.len());
        // Bees.addToTooltip.
        if let Some(text) = horizon_client::item_tooltip::bees_line(stack, &display, &translate) {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:container_loot", lines.len());
        // SeededContainerLoot.addToTooltip.
        if let Some(text) = horizon_client::item_tooltip::container_loot_line(
            stack, item_info, &display, &translate,
        ) {
            push(&mut lines, text, u32::MAX);
        }
        details.start("minecraft:container", lines.len());
        // ItemContainerContents.addToTooltip.
        let hover_name = |s: &ItemStack| {
            s.custom_name()
                .or_else(|| s.item_name())
                .unwrap_or_else(|| self.pack.names.display_item(&s.item))
        };
        if display.shows("minecraft:container") {
            for text in
                horizon_client::item_tooltip::container_lines(stack, &hover_name, &translate)
            {
                push(&mut lines, text, u32::MAX);
            }
        }
        details.start("minecraft:banner_patterns", lines.len());
        // BannerPatternLayers.addToTooltip: up to six layer names.
        if display.shows("minecraft:banner_patterns") {
            for layer in horizon_client::banner::tooltip_layers(stack).iter().take(6) {
                let key = self.active_banners().layer_key(layer);
                push(
                    &mut lines,
                    self.translate_with_fallback(&key, &key),
                    rgba(170, 170, 170, 255),
                );
            }
        }
        details.start("minecraft:pot_decorations", lines.len());
        // PotDecorations.addToTooltip.
        for text in horizon_client::item_tooltip::pot_decoration_lines(stack, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:written_book_content", lines.len());
        // WrittenBookContent.addToTooltip.
        for text in horizon_client::item_tooltip::written_book_lines(stack, &display, &translate) {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:charged_projectiles", lines.len());
        // ChargedProjectiles.addToTooltip: each run of equal projectiles, then
        // the projectile's own details indented under it.
        if display.shows("minecraft:charged_projectiles") {
            let charged = stack.data().map_or(&[][..], |d| &d.charged[..]);
            for run in charged.chunk_by(|a, b| a.same_item_same_components(b)) {
                let projectile = &run[0];
                let name = self.stack_hover_name(projectile);
                let line = if run.len() == 1 {
                    // `getDisplayName`: `[name]` in the rarity colour.
                    let mut shown = horizon_client::text::Text::literal(format!("[{name}]"))
                        .with_color(rgb_of(self.rarity_color(projectile)));
                    if projectile.custom_name().is_some() {
                        shown = shown.italic();
                    }
                    horizon_client::text::format_translation(
                        &self.translate_with_fallback(
                            "item.minecraft.crossbow.projectile.single",
                            "Projectile: %s",
                        ),
                        &[shown],
                    )
                } else {
                    horizon_client::text::format_translation(
                        &self.translate_with_fallback(
                            "item.minecraft.crossbow.projectile.multiple",
                            "Projectile: %s x %s",
                        ),
                        &[
                            horizon_client::text::Text::literal(run.len().to_string()),
                            horizon_client::text::Text::literal(name),
                        ],
                    )
                };
                lines.push((line, u32::MAX));
                for (text, c) in
                    self.build_stack_tooltip_lines(projectile, true, false, false, mod_callbacks)
                {
                    // `literal("  ").append(line).withStyle(GRAY)`: the line's
                    // own colours win over the gray.
                    let rgb = if c == u32::MAX {
                        horizon_client::text::GRAY
                    } else {
                        rgb_of(c)
                    };
                    let indented = horizon_client::text::Text::literal("  ")
                        .append(text)
                        .with_color(rgb);
                    lines.push((indented, u32::MAX));
                }
            }
        }
        details.start("minecraft:fireworks", lines.len());
        // Fireworks / FireworkExplosion.addToTooltip.
        for text in horizon_client::item_tooltip::firework_lines(
            stack,
            self.items().get(&stack.item),
            &translate,
        ) {
            push(&mut lines, text, rgba(170, 170, 170, 255));
        }
        details.start("minecraft:potion_contents", lines.len());
        if display.shows("minecraft:potion_contents")
            && (stack.item.ends_with("potion") || &*stack.item == "minecraft:tipped_arrow")
        {
            let scale = match &*stack.item {
                "minecraft:lingering_potion" => 0.25,
                "minecraft:tipped_arrow" => 0.125,
                _ => 1.0,
            };
            // PotionContents.getPotionDescription: the effect names are
            // translatable, read in the selected language like every other line.
            for (text, cat) in brewing::tooltip(stack, scale, tick_rate, &translate) {
                let c = match cat {
                    brewing::Category::Beneficial => rgba(85, 85, 255, 255),
                    brewing::Category::Harmful => rgba(255, 85, 85, 255),
                    brewing::Category::Neutral => rgba(170, 170, 170, 255),
                };
                push(&mut lines, text, c);
            }
            // The attribute modifiers of the effects (`When Applied:`).
            for (text, c) in horizon_client::item_tooltip::potion_modifier_lines(stack, &translate)
            {
                push(&mut lines, text, c);
            }
        }
        details.start("minecraft:jukebox_playable", lines.len());
        // JukeboxPlayable.addToTooltip.
        if let Some(text) =
            horizon_client::item_tooltip::jukebox_line(stack, item_info, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:trim", lines.len());
        if display.shows("minecraft:trim")
            && let Some((material, pattern)) = stack
                .data()
                .and_then(|d| d.trim.as_ref())
                .and_then(horizon_client::item_data::trim::named)
        {
            push(
                &mut lines,
                translate("item.minecraft.smithing_template.upgrade")
                    .unwrap_or_else(|| "Upgrade:".to_owned()),
                rgba(170, 170, 170, 255),
            );
            let short = |s: &str| s.trim_start_matches("minecraft:").to_owned();
            let p = translate(&format!("trim_pattern.minecraft.{}", short(pattern)))
                .unwrap_or_else(|| short(pattern));
            let m = translate(&format!("trim_material.minecraft.{}", short(material)))
                .unwrap_or_else(|| short(material));
            push(&mut lines, format!(" {p}"), rgba(170, 170, 170, 255));
            push(&mut lines, format!(" {m}"), rgba(170, 170, 170, 255));
        }
        details.start("minecraft:stored_enchantments", lines.len());
        if display.shows("minecraft:stored_enchantments") {
            for (text, curse) in e.tooltip_text(stack.stored_enchantments()) {
                lines.push((
                    text,
                    if curse {
                        rgba(255, 85, 85, 255)
                    } else {
                        rgba(170, 170, 170, 255)
                    },
                ));
            }
        }
        details.start("minecraft:enchantments", lines.len());
        if display.shows("minecraft:enchantments") {
            for (text, curse) in e.tooltip_text(stack.enchantments()) {
                lines.push((
                    text,
                    if curse {
                        rgba(255, 85, 85, 255)
                    } else {
                        rgba(170, 170, 170, 255)
                    },
                ));
            }
        }
        details.start("minecraft:dyed_color", lines.len());
        // DyedItemColor.addToTooltip.
        if let Some((text, italic)) =
            horizon_client::item_tooltip::dyed_line(stack, &display, advanced, &translate)
        {
            let text = horizon_client::text::Text::legacy(&text);
            lines.push((if italic { text.italic() } else { text }, gray));
        }
        details.start("minecraft:profile", lines.len());
        // ResolvableProfile.Dynamic.addToTooltip.
        if let Some(text) =
            horizon_client::item_tooltip::dynamic_profile_line(stack, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:lore", lines.len());
        // ItemLore.addToTooltip: after the enchantments, before the attributes
        // (ItemStack.addDetailsToTooltip).
        if display.shows("minecraft:lore") {
            for text in horizon_client::item_tooltip::lore_texts(stack) {
                lines.push((text, u32::MAX));
            }
        }
        details.start("minecraft:sulfur_cube_content", lines.len());
        // SulfurCubeContent.addToTooltip.
        if let Some(text) =
            horizon_client::item_tooltip::sulfur_cube_line(stack, &display, &translate)
        {
            lines.push((text, u32::MAX));
        }
        details.start("minecraft:attribute_modifiers", lines.len());
        let modifiers_shown = display.shows("minecraft:attribute_modifiers");
        let (modifier_lines, added) = self.stack_attribute_tooltip(
            stack,
            modifiers_shown,
            nested,
            advanced,
            creative,
            mod_callbacks,
        );
        for (text, c) in modifier_lines {
            push(&mut lines, text, c);
        }
        lines.extend(added);
        details.start("minecraft:intangible_projectile", lines.len());
        // ItemStack.INTANGIBLE_TOOLTIP.
        if let Some(text) =
            horizon_client::item_tooltip::intangible_line(stack, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:unbreakable", lines.len());
        // ItemStack.UNBREAKABLE_TOOLTIP.
        if let Some(text) =
            horizon_client::item_tooltip::unbreakable_line(stack, &display, &translate)
        {
            push(&mut lines, text, rgba(85, 85, 255, 255));
        }
        // SignText.FRONT_TEXT and BACK_TEXT.
        for (component, title) in [
            ("minecraft:sign_text_front", "sign.front_text"),
            ("minecraft:sign_text_back", "sign.back_text"),
        ] {
            details.start(component, lines.len());
            lines.extend(horizon_client::item_tooltip::sign_text_lines(
                stack, component, title, &display, &translate,
            ));
        }
        details.start("minecraft:ominous_bottle_amplifier", lines.len());
        // OminousBottleAmplifier.addToTooltip.
        if let Some((text, c)) = horizon_client::item_tooltip::ominous_bottle_line(
            stack, &display, tick_rate, &translate,
        ) {
            push(&mut lines, text, c);
        }
        details.start("minecraft:suspicious_stew_effects", lines.len());
        // SuspiciousStewEffects.addToTooltip: the creative flag, which vanilla
        // sets for the creative screen's own slots, as `name_visible` above.
        for (text, c) in horizon_client::item_tooltip::stew_lines(
            stack, creative, &display, tick_rate, &translate,
        ) {
            push(&mut lines, text, c);
        }
        details.start("minecraft:block_state", lines.len());
        // BlockItemStateProperties.addToTooltip.
        if let Some(text) = horizon_client::item_tooltip::honey_line(stack, &display, &translate) {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:entity_data", lines.len());
        // TypedEntityData.addToTooltip: a spawn egg of a type disallowed in Peaceful.
        if let Some(text) = horizon_client::item_tooltip::spawn_egg_peaceful_line(
            stack,
            world_items!(self).get(&stack.item),
            self.ui.difficulty == 0,
            &display,
            &|id| self.entity_allowed_in_peaceful(id),
            &translate,
        ) {
            push(&mut lines, text, rgba(255, 85, 85, 255));
        }
        details.start("minecraft:block_entity_data", lines.len());
        // Spawner.appendHoverText: what a spawner or trial spawner item spawns.
        if display.shows("minecraft:block_entity_data")
            && matches!(
                &*stack.item,
                "minecraft:spawner" | "minecraft:trial_spawner"
            )
        {
            let gray = rgba(170, 170, 170, 255);
            // `EntityType.CODEC` against the registry: the prepared entity
            // types (loaded on the first block-entity tick), a content
            // type in the mob registry, and — until the registry loads —
            // any well-formed id, as vanilla's always-present registry
            // would answer for the types it knows.
            match block_entity_item::spawner_entity(stack, |id| {
                !self.entity_types_loaded()
                    || self.exported_entity_type_exists(id)
                    || self.res.mob_types().get(id).is_some()
            }) {
                Some(id) => {
                    let key = format!("entity.{}", id.replacen(':', ".", 1));
                    push(&mut lines, self.translate_with_fallback(&key, &id), gray);
                }
                None => {
                    push(&mut lines, String::new(), u32::MAX);
                    let desc1 = self.translate_with_fallback(
                        "block.minecraft.spawner.desc1",
                        "Interact with Spawn Egg:",
                    );
                    push(&mut lines, desc1, gray);
                    let desc2 = self
                        .translate_with_fallback("block.minecraft.spawner.desc2", "Sets Mob Type");
                    push(&mut lines, format!(" {desc2}"), rgba(85, 85, 255, 255));
                }
            }
        }
        // AdventureModePredicate.addToTooltip under its header, for
        // can_break and then can_place_on. A block tag's blocks are listed by
        // id, as this side keeps tags unordered.
        for (text, c) in horizon_client::item_tooltip::adventure_lines(
            stack,
            &display,
            &|tag| {
                let mut blocks: Vec<String> = self
                    .items()
                    .block_tags
                    .get(tag)
                    .map(|s| s.iter().cloned().collect())
                    .unwrap_or_default();
                blocks.sort();
                blocks
            },
            &translate,
        ) {
            push(&mut lines, text, c);
        }
        details.end(lines.len());
        if display.shows("minecraft:damage")
            && advanced
            && let Some((left, max)) = stations::durability(self.items(), stack)
        {
            // `item.durability`, in the selected language.
            lines.push((
                horizon_client::text::Text::translate(
                    "item.durability",
                    &[
                        horizon_client::text::Text::literal(left.to_string()),
                        horizon_client::text::Text::literal(max.to_string()),
                    ],
                ),
                u32::MAX,
            ));
        }
        // ItemStack.addDetailsToTooltipTail: with advanced tooltips the item id
        // and how many components the stack has.
        if advanced {
            let dark_gray = rgba(85, 85, 85, 255);
            push(&mut lines, stack.item.to_string(), dark_gray);
            let count = horizon_client::item_tooltip::component_count(stack, item_info);
            if count > 0 {
                let text = self.translate_with_fallback("item.components", "%s component(s)");
                push(
                    &mut lines,
                    text.replacen("%s", &count.to_string(), 1),
                    dark_gray,
                );
            }
        }
        // ItemStack.DISABLED_ITEM_TOOLTIP: after the advanced lines, before
        // the op warning. A nested projectile has no player, so neither
        // line shows for it, as in vanilla.
        if !nested {
            let enabled_features = self
                .remote
                .as_ref()
                .map_or(&self.level.enabled_features, |remote| &remote.features);
            if let Some(text) =
                horizon_client::item_tooltip::disabled_line(enabled_features, &translate)
            {
                push(&mut lines, text, rgba(255, 85, 85, 255));
            }
            self.push_op_warning(stack, &mut lines);
        }
        // RegisterTooltipAppendersEvent: each registered appender's lines, where its placement puts them.
        if !appenders.is_empty() {
            let context = mod_api::TooltipAppendContext {
                player: self.own_uuid(),
                player_entity_id: self.own_entity_id(),
                advanced,
                creative,
                nested,
            };
            horizon_client::item_tooltip::add_appender_lines(
                &mut lines,
                &details,
                stack,
                item_info,
                |appender, stack, out| {
                    if let Ok(stack) = stack.try_into_api() {
                        let mut added = Vec::new();
                        appender.append(self, &stack, &context, &mut added);
                        let converted: Result<Vec<_>, mod_api::text::TextFormError> = added
                            .into_iter()
                            .map(|(text, color)| Ok((text.try_into_engine(&())?, color)))
                            .collect();
                        if let Ok(converted) = converted {
                            out.extend(converted);
                        }
                    }
                },
                appenders
                    .iter()
                    .map(|p| (p.component(), p.placement(), p.enabled(), p.appender())),
            );
        }
        // ItemTooltipEvent, once the tooltip vanilla shows is complete.
        if mod_callbacks
            && shown
            && mod_api::__private::listened(mod_api::HookId::ItemTooltip)
            && let Ok(stack) = stack.try_into_api()
        {
            let Ok(mut api_lines) = lines.try_into_api() else {
                return lines;
            };
            self.native_item_tooltip(mod_api::__private::ItemTooltipCall {
                player: self.own_uuid(),
                player_entity_id: self.own_entity_id(),
                stack: &stack,
                display: &display,
                advanced,
                creative,
                lines: &mut api_lines,
            });
            if let Ok(converted) = api_lines.try_into_engine(&()) {
                lines = converted;
            }
        }
        lines
    }

    /// `ItemStack.OP_NBT_WARNING`, when `BlockItem` or `SpawnEggItem`
    /// `.shouldPrintOpWarning` holds for a player with game master permission.
    /// The first line is bold.
    fn push_op_warning(
        &self,
        stack: &ItemStack,
        lines: &mut Vec<(horizon_client::text::Text, u32)>,
    ) {
        if self.ui.registries.permission >= 2
            && (self
                .items()
                .get(&stack.item)
                .is_some_and(|i| i.block.is_some())
                && block_entity_item::op_warning(stack)
                || block_entity_item::spawn_egg_op_warning_with(
                    stack,
                    self.items().get(&stack.item),
                ))
        {
            for (i, (key, fallback)) in [
                ("item.op_warning.line1", "Warning:"),
                (
                    "item.op_warning.line2",
                    "Use of this item might lead to command execution.",
                ),
                (
                    "item.op_warning.line3",
                    "Do not use unless you know the exact contents!",
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let text = horizon_client::text::Text::legacy(
                    &self.translate_with_fallback(key, fallback),
                );
                lines.push((
                    if i == 0 { text.bold() } else { text },
                    rgba(255, 85, 85, 255),
                ));
            }
        }
    }

    /// Options.advancedItemTooltips (F3+H).
    pub(super) fn options_advanced_tooltips(&self) -> bool {
        self.settings.file.bool("advancedItemTooltips")
    }
    /// `TooltipRenderUtil`: dark box with the purple border, first line spaced.
    pub(super) fn draw_tooltip_lines<T: Clone + Into<horizon_client::text::Text>>(
        &self,
        batch: &mut HudBatch,
        lines: &[(T, u32)],
        x: f32,
        y: f32,
    ) {
        if lines.is_empty() {
            return;
        }
        let lines = Self::resolved(lines);
        let screen = (batch.width, batch.height);
        let Some(at) = self.tooltip_pre(batch, None, &lines, &[], (x, y), screen) else {
            return;
        };
        let atlas = &self.gui.atlas;
        let (x, y, w, h) = Self::tooltip_geometry(atlas, &lines, at, screen, [0.0; 2]);
        let (scale, offset) = self.tooltip_transform(None, [x, y, w, h], screen);
        batch.draw_transformed([x, y], scale, offset, |batch| {
            self.tooltip_box(batch, None, x, y, w, h);
            Self::tooltip_text(batch, atlas, &lines, x, y);
        });
    }
    /// A tooltip's lines with their legacy codes resolved and their colours.
    fn resolved<T: Clone + Into<horizon_client::text::Text>>(
        lines: &[(T, u32)],
    ) -> Vec<(horizon_client::text::Text, u32)> {
        lines
            .iter()
            .map(|(text, color)| {
                let text: horizon_client::text::Text = text.clone().into();
                (text.resolve_legacy(), *color)
            })
            .collect()
    }
    /// The tooltip's text's top-left corner and the box's size: beside the
    /// cursor, kept on screen. `extra` is [minimum width, height after the text].
    pub(super) fn tooltip_geometry(
        atlas: &horizon_client::hud::HudAtlas,
        lines: &[(horizon_client::text::Text, u32)],
        (x, y): (f32, f32),
        (width, height): (f32, f32),
        extra: [f32; 2],
    ) -> (f32, f32, f32, f32) {
        let w = lines
            .iter()
            .map(|(t, _)| atlas.font.width_text(t))
            .fold(0.0, f32::max)
            .max(extra[0]);
        let text_h = match lines.len() {
            0 => 0.0,
            1 => 8.0,
            n => 8.0 + 2.0 + (n - 1) as f32 * 10.0,
        };
        let h = text_h + extra[1];
        let (w, h) = (w.ceil(), h.ceil());
        let (x, y) = tooltip_position((x, y), (width, height), (w, h));
        (x, y, w, h)
    }
    /// The box around a tooltip's contents at `x`, `y`, `w` × `h`: solid fills, or the
    /// background and frame sprites of the tooltip style a mod names.
    pub(super) fn tooltip_box(
        &self,
        batch: &mut HudBatch,
        stack: Option<&ItemStack>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) {
        let (mut background, mut border_top, mut border_bottom) =
            (0xf0100010, 0x505000ff, 0x5028007f);
        let mut texture = None;
        self.native_render_tooltip_texture(
            stack,
            &mut texture,
            &mut background,
            &mut border_top,
            &mut border_bottom,
        );
        tooltip::draw_tooltip_box(
            batch,
            &self.gui.atlas,
            self.items(),
            stack,
            texture.as_ref(),
            [background, border_top, border_bottom],
            [x, y, w, h],
        );
    }
    pub(super) fn tooltip_text(
        batch: &mut HudBatch,
        atlas: &horizon_client::hud::HudAtlas,
        lines: &[(horizon_client::text::Text, u32)],
        x: f32,
        y: f32,
    ) {
        let mut ty = y;
        for (i, (text, color)) in lines.iter().enumerate() {
            batch.text_styled(atlas, text, x, ty, *color, true);
            ty += if i == 0 { 12.0 } else { 10.0 };
        }
    }
    /// `ClientBundleTooltip.extractSelectedItemTooltip`: the selected item's
    /// name in a box of its own, centred over the grid (less 12) and 15 above
    /// the component, placed by `DefaultTooltipPositioner` (+12, -12, kept on
    /// screen). `x`, `y` and `w` are the component's.
    fn draw_bundle_selected_name(
        &self,
        batch: &mut HudBatch,
        layout: &horizon_client::bundle::TooltipLayout,
        x: f32,
        y: f32,
        w: f32,
    ) {
        let Some((_, stack)) = layout.selected.and_then(|i| layout.slots.get(i)) else {
            return;
        };
        let name = self.styled_stack_name(stack);
        let lines = Self::resolved(&[(name, self.rarity_color(stack))]);
        let atlas = &self.gui.atlas;
        let tw = atlas.font.width_text(&lines[0].0);
        let center = x + (w / 2.0).floor() - 12.0;
        let mut px = center - (tw / 2.0).floor() + 12.0;
        let mut py = y - 15.0 - 12.0;
        if px + tw > batch.width {
            px = (px - 24.0 - tw).max(4.0);
        }
        if py + 8.0 + 3.0 > batch.height {
            py = batch.height - 8.0 - 3.0;
        }
        self.tooltip_box(batch, Some(stack), px, py, tw, 8.0);
        Self::tooltip_text(batch, atlas, &lines, px, py);
    }
    /// `ClientBundleTooltip.extractImage`: the slots, the count past them and
    /// the progress bar.
    fn draw_bundle_tooltip(
        &mut self,
        batch: &mut HudBatch,
        layout: &horizon_client::bundle::TooltipLayout,
    ) {
        for (i, (at, stack)) in layout.slots.iter().enumerate() {
            let selected = layout.selected == Some(i);
            let sprite = |name: &str| format!("gui/sprites/container/bundle/{name}");
            // Each draw takes the atlas on its own: the item's needs `&mut self`.
            horizon_client::ui::nine_slice(
                batch,
                &self.gui.atlas,
                &sprite(if selected {
                    "slot_highlight_back"
                } else {
                    "slot_background"
                }),
                at[0],
                at[1],
                24.0,
                24.0,
                u32::MAX,
            );
            let stack = stack.clone();
            let [x, y] = *at;
            self.draw_item(batch, &stack, x + 4.0, y + 4.0);
            if selected {
                horizon_client::ui::nine_slice(
                    batch,
                    &self.gui.atlas,
                    &sprite("slot_highlight_front"),
                    x,
                    y,
                    24.0,
                    24.0,
                    u32::MAX,
                );
            }
        }
        let atlas = &self.gui.atlas;
        if let Some((at, hidden)) = layout.overflow {
            let label = horizon_client::text::Text::literal(format!("+{hidden}"));
            let w = atlas.font.width_text(&label);
            batch.text_styled(
                atlas,
                &label,
                at[0] + 12.0 - (w / 2.0).floor(),
                at[1] + 10.0,
                u32::MAX,
                true,
            );
        }
        if let Some((at, description)) = layout
            .empty_description
            .zip(Some("item.minecraft.bundle.empty.description"))
        {
            let text = horizon_client::text::Text::translate(description, &[]);
            let mut ty = at[1];
            for line in atlas.font.split_lines(&text, layout.width) {
                batch.text_styled(atlas, &line.0, at[0], ty, 0xFFAA_AAAA, false);
                ty += 9.0;
            }
        }
        let [bx, by] = layout.bar;
        let fill_sprite = if layout.full {
            "gui/sprites/container/bundle/bundle_progressbar_full"
        } else {
            "gui/sprites/container/bundle/bundle_progressbar_fill"
        };
        horizon_client::ui::nine_slice(
            batch,
            atlas,
            fill_sprite,
            bx + 1.0,
            by,
            layout.fill,
            13.0,
            u32::MAX,
        );
        horizon_client::ui::nine_slice(
            batch,
            atlas,
            "gui/sprites/container/bundle/bundle_progressbar_border",
            bx,
            by,
            96.0,
            13.0,
            u32::MAX,
        );
        if let Some(key) = layout.label {
            let label = horizon_client::text::Text::translate(key, &[]);
            let w = atlas.font.width_text(&label);
            batch.text_styled(
                atlas,
                &label,
                bx + 48.0 - (w / 2.0).floor(),
                by + 3.0,
                u32::MAX,
                true,
            );
        }
    }
    /// `AbstractContainerScreen.showTooltipWithItemInHand`: a hovered stack's
    /// tooltip shows while a stack is carried only when its image says so, as
    /// a bundle's contents do (`ClientBundleTooltip`).
    pub(super) fn tooltip_with_carried(&self, stack: &ItemStack) -> bool {
        self.carried.is_none()
            || (horizon_client::item_tooltip::tooltip_display(stack, self.items().get(&stack.item))
                .shows("minecraft:bundle_contents")
                && horizon_client::bundle::Contents::of(self.items(), stack).is_some())
    }
    /// Hovered-slot tooltip on the plain inventory, crafting and container screens.
    pub(super) fn draw_slot_tooltip(&mut self, batch: &mut HudBatch) {
        let cursor = self.cursor.pixel();
        let Some(slot) = self.slot_at(batch, cursor.0, cursor.1) else {
            return;
        };
        // The recipe book's tooltip is drawn after the slot's own, so a ghost wins.
        if let Some(ghost) = self.ghost_stack(slot) {
            self.draw_stack_tooltip(batch, &ghost, cursor.0, cursor.1);
            return;
        }
        let stack = self.slot_view(slot);
        if self.carried.is_some() && !stack.as_ref().is_some_and(|s| self.tooltip_with_carried(s)) {
            return;
        }
        if let Some(stack) = stack {
            if slot
                .checked_sub(300)
                .is_some_and(|slot| self.playing_next_slot() == Some(slot))
            {
                // `JukeboxScreen.createSlotTooltip`.
                let mut lines = self.stack_tooltip(&stack);
                lines.push((
                    horizon_client::text::Text::tr("record.playingNext", &[]),
                    u32::MAX,
                ));
                self.draw_item_tooltip(batch, &stack, lines, cursor, true);
                return;
            }
            let lines = self.hovered_slot_lines(&stack);
            if !lines.is_empty()
                || horizon_client::item_tooltip::tooltip_display(
                    &stack,
                    self.items().get(&stack.item),
                )
                .name_visible(false)
            {
                self.draw_item_tooltip(batch, &stack, lines, cursor, true);
            }
        } else if let Some(text) = self.crafter_tooltip(slot) {
            self.draw_tooltip_lines(
                batch,
                &[(horizon_client::text::Text::literal(text), u32::MAX)],
                cursor.0,
                cursor.1,
            );
        }
    }
}
