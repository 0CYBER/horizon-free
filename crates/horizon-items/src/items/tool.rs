use super::*;

fn tool_number(value: &horizon_core::nbt::Tag) -> Option<f32> {
    horizon_world::datafix::dynamic::as_number(value).map(|n| n.float_value())
}

impl Items {
    /// `Item.canDestroyBlock`: a tool may forbid block destruction with instabuild.
    pub fn can_destroy_block(&self, held: Option<&ItemStack>, creative: bool) -> bool {
        if !creative {
            return true;
        }
        let Some(held) = held.filter(|s| s.count > 0 && &*s.item != "minecraft:air") else {
            return true;
        };
        if held
            .data()
            .is_some_and(|d| d.other("!minecraft:tool").is_some())
        {
            return true;
        }
        if let Some(tool) = held.data().and_then(|d| d.other("minecraft:tool")) {
            return tool
                .get("can_destroy_blocks_in_creative")
                .and_then(|v| match v {
                    horizon_core::nbt::Tag::Byte(v) => Some(*v),
                    _ => None,
                })
                .is_none_or(|v| v != 0);
        }
        self.get(&held.item)
            .is_none_or(|info| info.can_destroy_blocks_in_creative)
    }
    /// `Tool.getMiningSpeed` for the held item (1.0 without a tool component).
    pub fn mining_speed(&self, held: Option<&ItemStack>, block: &str) -> f32 {
        let held = held.filter(|s| s.count > 0 && &*s.item != "minecraft:air");
        if let Some(stack) = held {
            if stack
                .data()
                .is_some_and(|d| d.other("!minecraft:tool").is_some())
            {
                return 1.0;
            }
            if let Some(tool) = stack.data().and_then(|d| d.other("minecraft:tool")) {
                return self
                    .stack_tool_rule(tool, block, "speed")
                    .and_then(tool_number)
                    .or_else(|| tool.get("default_mining_speed").and_then(tool_number))
                    .unwrap_or(1.0);
            }
        }
        let Some(info) = held.and_then(|s| self.get(&s.item)) else {
            return 1.0;
        };
        for rule in &info.tool {
            if let Some(speed) = rule.speed
                && rule.blocks.iter().any(|b| self.block_matches(b, block))
            {
                return speed;
            }
        }
        if info.tool.is_empty() {
            1.0
        } else {
            info.tool_default_speed
        }
    }
    /// `Tool.isCorrectForDrops`.
    pub fn correct_for_drops(&self, held: Option<&ItemStack>, block: &str) -> bool {
        let held = held.filter(|s| s.count > 0 && &*s.item != "minecraft:air");
        if let Some(stack) = held {
            if stack
                .data()
                .is_some_and(|d| d.other("!minecraft:tool").is_some())
            {
                return false;
            }
            if let Some(tool) = stack.data().and_then(|d| d.other("minecraft:tool")) {
                return horizon_world::datafix::dynamic::as_bool(
                    self.stack_tool_rule(tool, block, "correct_for_drops"),
                    false,
                );
            }
        }
        let Some(info) = held.and_then(|s| self.get(&s.item)) else {
            return false;
        };
        for rule in &info.tool {
            if let Some(correct) = rule.correct
                && rule.blocks.iter().any(|b| self.block_matches(b, block))
            {
                return correct;
            }
        }
        false
    }
    fn stack_tool_rule<'a>(
        &self,
        tool: &'a horizon_core::nbt::Tag,
        block: &str,
        field: &str,
    ) -> Option<&'a horizon_core::nbt::Tag> {
        use horizon_core::nbt::Tag;
        let Tag::List(rules) = tool.get("rules")? else {
            return None;
        };
        rules.iter().find_map(|rule| {
            let value = rule.get(field)?;
            let matches = |value: &Tag| match value {
                Tag::String(spec) => spec.to_string().is_ok_and(|s| {
                    let tag = s.starts_with('#');
                    let id = s.strip_prefix('#').unwrap_or(&s);
                    horizon_world::datafix::identifier(id).is_some_and(|(namespace, path)| {
                        let id = format!("{namespace}:{path}");
                        if tag {
                            self.block_in_tag(&id, block)
                        } else {
                            id == block
                        }
                    })
                }),
                _ => false,
            };
            match rule.get("blocks")? {
                Tag::List(blocks) if blocks.iter().any(matches) => Some(value),
                spec if matches(spec) => Some(value),
                _ => None,
            }
        })
    }
    /// The stack's TOOL component, including its default mining wear.
    pub fn mining_damage(&self, stack: &ItemStack) -> Option<u32> {
        if stack.count == 0 || &*stack.item == "minecraft:air" {
            return None;
        }
        if stack
            .data()
            .is_some_and(|d| d.other("!minecraft:tool").is_some())
        {
            return None;
        }
        if let Some(tool) = stack.data().and_then(|d| d.other("minecraft:tool")) {
            return Some(
                horizon_world::datafix::dynamic::as_int(tool.get("damage_per_block"), 1).max(0)
                    as u32,
            );
        }
        self.get(&stack.item)?.tool_damage_per_block
    }
    /// `Weapon.disableBlockingForSeconds`: the stack's `weapon` component,
    /// else the item's prototype; zero without one.
    pub fn weapon_disable_blocking(&self, stack: &ItemStack) -> f32 {
        if stack.count == 0 || &*stack.item == "minecraft:air" {
            return 0.0;
        }
        if stack
            .data()
            .is_some_and(|d| d.other("!minecraft:weapon").is_some())
        {
            return 0.0;
        }
        if let Some(weapon) = stack.data().and_then(|d| d.other("minecraft:weapon")) {
            return horizon_world::datafix::dynamic::as_float(
                weapon.get("disable_blocking_for_seconds"),
                0.0,
            );
        }
        self.get(&stack.item)
            .map_or(0.0, |i| i.disable_blocking_seconds)
    }

    /// `Weapon.itemDamagePerAttack`: the stack's `weapon` component, else the
    /// item's prototype. A removed component leaves no weapon.
    pub fn weapon_damage(&self, stack: &ItemStack) -> Option<u32> {
        if stack.count == 0 || &*stack.item == "minecraft:air" {
            return None;
        }
        if stack
            .data()
            .is_some_and(|d| d.other("!minecraft:weapon").is_some())
        {
            return None;
        }
        if let Some(weapon) = stack.data().and_then(|d| d.other("minecraft:weapon")) {
            return Some(
                horizon_world::datafix::dynamic::as_int(weapon.get("item_damage_per_attack"), 1)
                    .max(0) as u32,
            );
        }
        self.get(&stack.item)?.weapon_damage
    }
    /// The stack's damage capacity (`crate::durability::stack_max_damage`).
    pub fn stack_max_damage(&self, stack: &ItemStack) -> u32 {
        crate::durability::stack_max_damage(self, stack)
    }
    /// The damage capacity mining wear uses (`stack_max_damage`).
    pub fn mining_damage_capacity(&self, stack: &ItemStack) -> u32 {
        self.stack_max_damage(stack)
    }
}
