use super::*;

impl ItemStack {
    pub fn new(item: &str, count: u32) -> Self {
        Self::new_arc(Arc::from(item), count)
    }
    /// [`Self::new`] for an id already held as an `Arc` (a mob's worn item):
    /// the stack takes the very allocation instead of copying the id again.
    pub fn new_arc(item: Arc<str>, count: u32) -> Self {
        Self {
            item,
            count,
            damage: 0,
            extra: None,
            stack_id: horizon_core::provenance::StackId::NONE,
        }
    }
    /// `ItemStack.isEmpty`: the air stack, or a stack whose count has reached
    /// zero (a save or a mod can leave one).
    pub fn is_empty(&self) -> bool {
        self.count == 0 || &*self.item == "minecraft:air"
    }
    /// The stack `ItemStack.CODEC` reads from `tag` (`id`, `count`,
    /// `components`), as `item_nbt::item_from_nbt` does; None for air or an
    /// id that is no valid identifier. The id is not looked up in a registry.
    pub fn from_nbt(tag: &horizon_core::nbt::Compound) -> Option<Self> {
        crate::item_nbt::item_from_nbt(&Tag::Compound(tag.clone()))
    }
    pub fn data(&self) -> Option<&StackData> {
        self.extra.as_deref()
    }
    /// `ItemStack.is`: the stack holds `item`, whatever its count and components.
    pub fn is(&self, item: &str) -> bool {
        &*self.item == item
    }
    /// `ItemStack.get(DataComponents.TOOLTIP_STYLE)`: the `Identifier` naming
    /// the tooltip background and frame sprites (`tooltip/<path>_background`
    /// and `_frame`), from the stack's own patch first and then its item
    /// definition's default; None when absent or removed (`!minecraft:tooltip_style`).
    pub fn tooltip_style(&self, info: Option<&ItemInfo>) -> Option<String> {
        if let Some(data) = self.data() {
            if data.other("!minecraft:tooltip_style").is_some() {
                return None;
            }
            if let Some(value) = data.other("minecraft:tooltip_style") {
                return match value {
                    Tag::String(s) => Some(s.to_string_lossy()),
                    _ => None,
                };
            }
        }
        info.and_then(|info| info.tooltip_style.clone())
    }
    /// `ItemStack.get(DataComponents.TOOLTIP_DISPLAY)`: the stack's own, else its item
    /// definition's default; None when absent or removed (`!minecraft:tooltip_display`),
    /// and for the ominous banner, whose own value is its `ominous_banner` flag.
    pub fn tooltip_display<'a>(&'a self, info: Option<&'a ItemInfo>) -> Option<&'a Tag> {
        if let Some(data) = self.data() {
            if data.other("!minecraft:tooltip_display").is_some() {
                return None;
            }
            if let Some(own) = data.other("minecraft:tooltip_display") {
                return Some(own);
            }
            if data.ominous_banner {
                return None;
            }
        }
        info.and_then(|info| info.tooltip_display.as_ref())
    }
    /// Whether the stack carries component `id`: its own data sets it, or its item has it by
    /// default and the stack's changes don't remove it (a `!id` entry). Reads the live
    /// components, so nothing is encoded.
    pub fn carries_component(&self, info: Option<&ItemInfo>, id: &str) -> bool {
        let data = self.data();
        let own = if id == "minecraft:damage" {
            self.damage > 0 || data.is_some_and(|d| d.sets_component(id))
        } else {
            data.is_some_and(|d| d.sets_component(id))
        };
        if own {
            return true;
        }
        if data.is_some_and(|d| d.other.iter().any(|(k, _)| k.strip_prefix('!') == Some(id))) {
            return false;
        }
        info.is_some_and(|info| info.components.iter().any(|c| c == id))
    }
    /// Death protection effects retained at patch or prototype load.
    pub fn death_protection<'a>(
        &'a self,
        info: Option<&'a ItemInfo>,
    ) -> Option<&'a [crate::items::ConsumeEffect]> {
        if let Some(data) = self.data() {
            if let Some(value) = &data.death_protection {
                return Some(value);
            }
            if data.other("!minecraft:death_protection").is_some()
                || data.other("minecraft:death_protection").is_some()
            {
                return None;
            }
        }
        info.and_then(|i| i.death_protection.as_deref())
    }
    /// Effective consumable, decoded when the patch/prototype is loaded, with no tick allocation.
    pub fn consumable<'a>(
        &'a self,
        info: Option<&'a ItemInfo>,
    ) -> Option<&'a crate::items::ItemConsumable> {
        if let Some(data) = self.data() {
            if data.other("!minecraft:consumable").is_some() {
                return None;
            }
            if let Some(consumable) = &data.consumable {
                return Some(&consumable.value);
            }
        }
        info.and_then(|item| item.consumable.as_ref())
    }
    /// `ItemStack.getMaxDamage`: the stack override, removal, or item default.
    pub fn max_damage(&self, info: Option<&ItemInfo>) -> i32 {
        if !self.carries_component(info, "minecraft:max_damage") {
            return 0;
        }
        self.data()
            .and_then(|data| data.other("minecraft:max_damage"))
            .map(|value| crate::properties::component_int(value).unwrap_or(0))
            .unwrap_or_else(|| info.map_or(0, |item| item.max_damage as i32))
    }
    /// `ItemStack.getDamageValue`: a live patch, removal, or cached prototype damage.
    /// Preserve an explicit zero patch when the prototype starts damaged.
    pub fn effective_damage(&self, info: Option<&ItemInfo>) -> i32 {
        if self.damage > 0 || self.data().is_some_and(|data| data.damage_set) {
            return self.damage as i32;
        }
        if let Some(data) = self.data() {
            if let Some(value) = data.other("minecraft:damage") {
                return crate::properties::component_int(value).unwrap_or(0).max(0);
            }
            if data.other("!minecraft:damage").is_some() {
                return 0;
            }
        }
        info.map_or(0, |item| item.damage)
    }
    /// The stack's own `max_stack_size` component: `Some(1)` when the stack
    /// removes it (`!minecraft:max_stack_size`, vanilla's `getOrDefault`
    /// default of 1), `None` when it leaves the item's.
    pub fn own_max_stack_size(&self) -> Option<u32> {
        let data = self.data();
        if data.is_some_and(|d| d.other("!minecraft:max_stack_size").is_some()) {
            return Some(1);
        }
        data.and_then(|d| d.other("minecraft:max_stack_size"))
            .and_then(crate::properties::component_int)
            .map(|size| size.clamp(1, 99) as u32)
    }
    /// `ItemInstance.getMaxStackSize`: the stack's own `max_stack_size`, else
    /// the item's. A removed component is vanilla's `getOrDefault` default of
    /// 1, not the item's size.
    pub fn max_stack_size(&self, items: &crate::items::Items) -> u32 {
        self.own_max_stack_size()
            .unwrap_or_else(|| items.get(&self.item).map_or(64, |i| i.max_stack))
    }
    /// How using the stack slows its player: the share of its speed it keeps
    /// (`LocalPlayer.itemUseSpeedMultiplier`), and whether it can't start to sprint
    /// (`isSlowDueToUsingItem`). The stack's own `use_effects` go before its `item`'s.
    pub fn use_slowdown(&self, item: Option<&crate::items::ItemInfo>) -> (f32, bool) {
        let own = |id| self.data().and_then(|data| data.other(id));
        match (own("minecraft:use_effects"), item) {
            // Not held to the range of the saved form: the network's takes any number.
            (Some(effects), _) => {
                let speed = effects.get("speed_multiplier");
                let sprints = effects.get("can_sprint").and_then(component_bool);
                (
                    speed
                        .and_then(crate::properties::component_float)
                        .unwrap_or(0.2),
                    !sprints.unwrap_or(false),
                )
            }
            (None, Some(item)) if own("!minecraft:use_effects").is_none() => {
                (item.use_speed, !item.can_sprint)
            }
            // `UseEffects.DEFAULT`
            _ => (0.2, true),
        }
    }
    /// The patch the server sent for this stack, while the stack is still what
    /// it decoded to (its count aside); None once anything else changed.
    pub fn wire_patch(&self) -> Option<Arc<[u8]>> {
        let (decoded, patch) = &**self.data()?.wire.0.as_ref()?;
        let none = StackData::default();
        (decoded.item == self.item
            && decoded.damage == self.damage
            && decoded.data().unwrap_or(&none) == self.data().unwrap_or(&none))
        .then(|| patch.clone())
    }
    pub fn data_mut(&mut self) -> &mut StackData {
        Arc::make_mut(self.extra.get_or_insert_default())
    }
    /// `ItemStack.get` as NBT: the stack's own component, else its item's
    /// unless the stack removes it.
    pub fn component(&self, id: &str, items: &crate::items::Items) -> Option<Tag> {
        let own = components_tag(self.damage, self.data());
        if let Some(value) = own.as_ref().and_then(|own| own.get(id)) {
            return Some(value.clone());
        }
        let removed = format!("!{id}");
        if self.data().is_some_and(|d| d.other(&removed).is_some()) {
            return None;
        }
        let prototype = items.component_defaults.get(&*self.item)?;
        prototype.get(&JavaString::from(id)).cloned()
    }
    /// Drops an all-default component box so equal stacks compare equal.
    pub fn tidy(&mut self) {
        if self.extra.as_ref().is_some_and(|d| d.is_empty()) {
            self.extra = None;
        }
    }
    pub fn enchantments(&self) -> &[(Arc<str>, u32)] {
        self.data().map_or(&[], |d| &d.enchantments)
    }
    pub fn stored_enchantments(&self) -> &[(Arc<str>, u32)] {
        self.data().map_or(&[], |d| &d.stored_enchantments)
    }
    /// `IItemStackExtension.getAllEnchantments`: the enchantments gameplay
    /// sees on the stack, its `minecraft:enchantments` as the mods'
    /// `get_enchantment_level` leaves them. Borrowed when no mod changes
    /// them. Tooltips, the anvil, the grindstone, saves and the network read
    /// the component itself ([`Self::enchantments`]).
    pub fn all_enchantments(&self) -> std::borrow::Cow<'_, [(Arc<str>, u32)]> {
        let own = self.enchantments();
        match crate::native_enchantment_hooks::get_enchantment_level(self, None, own) {
            Some(levels) => std::borrow::Cow::Owned(levels),
            None => std::borrow::Cow::Borrowed(own),
        }
    }
    /// `EnchantmentHelper.getItemEnchantmentLevel` as NeoForge has it
    /// (`IItemStackExtension.getEnchantmentLevel`): the level gameplay sees,
    /// after the mods' `get_enchantment_level` (0 when absent).
    pub fn enchantment_level(&self, id: &str) -> u32 {
        let own = self.enchantments();
        match crate::native_enchantment_hooks::get_enchantment_level(self, Some(id), own) {
            Some(levels) => level_in(&levels, id),
            None => level_in(own, id),
        }
    }
    /// `EnchantmentHelper.getTagEnchantmentLevel`: the level in the stack's
    /// own `minecraft:enchantments`, without the mods (0 when absent).
    pub fn tag_enchantment_level(&self, id: &str) -> u32 {
        level_in(self.enchantments(), id)
    }
    /// The component an anvil/grindstone works on: stored for books.
    pub fn crafting_enchantments(&self) -> &[(Arc<str>, u32)] {
        if &*self.item == "minecraft:enchanted_book" {
            self.stored_enchantments()
        } else {
            self.enchantments()
        }
    }
    pub fn set_crafting_enchantments(&mut self, levels: Levels) {
        if &*self.item == "minecraft:enchanted_book" {
            self.data_mut().stored_enchantments = levels;
        } else {
            self.data_mut().enchantments = levels;
        }
        self.tidy();
    }
    /// `ItemStack.enchant`: upgrade to the higher level. Vanilla's
    /// `EnchantmentHelper.updateEnchantments` returns EMPTY when the component
    /// is absent, so a removal patch makes this a no-op.
    pub fn enchant(&mut self, id: &str, level: u32) {
        let book = &*self.item == "minecraft:enchanted_book";
        let removal = if book {
            "!minecraft:stored_enchantments"
        } else {
            "!minecraft:enchantments"
        };
        if self
            .data()
            .is_some_and(|data| data.other(removal).is_some())
        {
            return;
        }
        let data = self.data_mut();
        let list = if book {
            &mut data.stored_enchantments
        } else {
            &mut data.enchantments
        };
        upgrade(list, id, level);
    }
    pub fn has_any_enchantments(&self) -> bool {
        !self.enchantments().is_empty() || !self.stored_enchantments().is_empty()
    }
    /// `ItemStack.hasFoil`: an explicit `minecraft:enchantment_glint_override`
    /// component wins, then the item's default override (`item_glint`), then a
    /// `Item.isFoil` (enchantments, or a compass carrying a lodestone tracker).
    /// Stored book enchantments do not count.
    pub fn has_foil(&self, item_glint: Option<bool>) -> bool {
        let own = self
            .data()
            .and_then(|data| data.other("minecraft:enchantment_glint_override"))
            .and_then(component_bool);
        let removed = self.data().is_some_and(|data| {
            data.other("!minecraft:enchantment_glint_override")
                .is_some()
        });
        let override_glint = own.or(if removed { None } else { item_glint });
        let item_foil = crate::properties::item_foil(
            &self.item,
            self.data()
                .is_some_and(|data| data.other("minecraft:lodestone_tracker").is_some()),
            !self.enchantments().is_empty(),
        );
        crate::properties::foil(override_glint, item_foil)
    }
    pub fn repair_cost(&self) -> u32 {
        self.data().map_or(0, |d| d.repair_cost)
    }
    pub fn custom_name(&self) -> Option<String> {
        self.data()?.custom_name_plain()
    }
    /// Whether this stack or one of its contents has an identity.
    pub fn has_provenance(&self) -> bool {
        let mut tracked = false;
        self.visit_provenance(&mut |id| tracked |= id.is_tracked());
        tracked
    }

    /// Visit this item and its container and bundle contents in provenance order.
    pub fn visit_provenance(&self, visit: &mut impl FnMut(horizon_core::provenance::StackId)) {
        if self.count == 0 {
            return;
        }
        visit(self.stack_id);
        if let Some(data) = self.data() {
            for (_, child) in &data.container {
                child.visit_provenance(visit);
            }
            for child in &data.bundle_contents {
                child.visit_provenance(visit);
            }
        }
    }

    /// Edit the identity of each nonempty stack in the same order.
    pub fn edit_provenance(
        &mut self,
        edit: &mut impl FnMut(&mut horizon_core::provenance::StackId),
    ) {
        if self.count == 0 {
            return;
        }
        edit(&mut self.stack_id);
        // Only a stack that holds stacks has ids inside its components: no copy of shared
        // components for the rest.
        let nested = self
            .extra
            .as_deref()
            .is_some_and(|d| !d.container.is_empty() || !d.bundle_contents.is_empty());
        if nested && let Some(data) = self.extra.as_mut().map(Arc::make_mut) {
            for (_, child) in &mut data.container {
                child.edit_provenance(edit);
            }
            for child in &mut data.bundle_contents {
                child.edit_provenance(edit);
            }
        }
    }

    /// Non-empty slots of a `minecraft:container` component.
    pub fn container(&self) -> &[(u8, ItemStack)] {
        self.data().map_or(&[], |d| &d.container)
    }
    /// The `minecraft:custom_data` compound if present.
    pub fn custom_data(&self) -> Option<&horizon_core::nbt::Compound> {
        match self.data()?.other("minecraft:custom_data")? {
            Tag::Compound(map) => Some(map),
            _ => None,
        }
    }
    /// `ResolvableProfile.name`: a bare profile string or its `name` field.
    pub fn profile_name(&self) -> Option<String> {
        let profile = self.data()?.other("minecraft:profile")?;
        string(profile).or_else(|| profile.get("name").and_then(string))
    }
    /// `minecraft:item_name` in the current language (`getItemName`'s
    /// component). It stays in the patch as loaded, so a translatable name
    /// saves and reaches clients unchanged; the ominous banner's is modelled
    /// by `ominous_banner` instead.
    pub fn item_name(&self) -> Option<String> {
        self.item_name_text().map(|name| name.plain())
    }
    /// `getItemName`'s component as text: the stack's own `minecraft:item_name`, else the
    /// item's default where it is not its description id's ([`default_names`]).
    pub fn item_name_text(&self) -> Option<horizon_client_core::text::Text> {
        match self.data().and_then(|d| d.other("minecraft:item_name")) {
            Some(name) => Some(horizon_client_core::component::name_text(name)),
            None => default_names::of(&self.item),
        }
    }
    pub fn potion(&self) -> Option<&str> {
        self.data().and_then(|d| d.potion.as_deref())
    }
    /// `PotionContents.customEffects` as saved: (id, duration, amplifier). Both
    /// default to 0 like `MobEffectInstance.CODEC`. The amplifier is the
    /// codec's unsigned byte: a saved byte of -1 reads as 255, not 0.
    pub fn custom_potion_effects(&self) -> Vec<(String, i32, i32)> {
        let Some((_, Tag::List(list))) = self
            .data()
            .and_then(|d| d.potion_extra.iter().find(|(k, _)| k == "custom_effects"))
        else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|e| {
                Some((
                    string(e.get("id")?)?,
                    e.get("duration").and_then(int).unwrap_or(0) as i32,
                    e.get("amplifier")
                        .and_then(horizon_world::datafix::dynamic::as_number)
                        .map_or(0, |n| i32::from(n.byte_value() as u8)),
                ))
            })
            .collect()
    }
    /// `getOrDefault(DataComponents.POTION_DURATION_SCALE, 1.0F)` with the
    /// item's prototype default: 0.125 for a tipped arrow, 0.25 for a
    /// lingering potion, else 1. A removal patch leaves the lookup empty and
    /// the call's own 1.0 default applies.
    pub fn potion_duration_scale(&self) -> f32 {
        if self
            .data()
            .is_some_and(|d| d.other("!minecraft:potion_duration_scale").is_some())
        {
            return 1.0;
        }
        match self
            .data()
            .and_then(|d| d.other("minecraft:potion_duration_scale"))
        {
            Some(Tag::Float(bits)) => f32::from_bits(*bits),
            Some(Tag::Double(bits)) => f64::from_bits(*bits) as f32,
            Some(t) if int(t).is_some() => int(t).unwrap_or(1) as f32,
            _ => vanilla_potion_duration_scale(&self.item),
        }
    }
    pub fn with_potion(mut self, potion: &str) -> Self {
        if self.count == 0 {
            // `ItemStack.getComponents` of an empty stack is empty, so no color or effect stays.
            self.data_mut().potion_extra.clear();
        }
        self.data_mut().potion = Some(Arc::from(potion));
        self
    }
    /// `ItemStack.isSameItemSameComponents`.
    pub fn same_item_same_components(&self, other: &Self) -> bool {
        self.item == other.item && self.damage == other.damage && self.data() == other.data()
    }
    /// Hash candidates for `same_item_same_components`. Confirm a match with
    /// that comparison, since fingerprints can collide.
    pub fn hash_item_and_components(&self, state: &mut impl Hasher) {
        self.item.hash(state);
        self.damage.hash(state);
        self.extra.hash(state);
    }

    /// `ItemStack.matches`: the same item, count and components.
    pub fn matches(&self, other: &Self) -> bool {
        self.count == other.count && self.same_item_same_components(other)
    }
    /// `matches` apart from the wear: the same item, count and components but for the damage.
    /// What a worn stack's attribute modifiers read (the item, its `attribute_modifiers`, its
    /// enchantments) never depends on the durability, so equipment whose stacks match this
    /// way needs no new modifiers.
    pub fn matches_ignoring_damage(&self, other: &Self) -> bool {
        self.count == other.count && self.item == other.item && self.same_extra(other)
    }
    /// Check that a reloaded stack retains this stack's persistent data.
    pub fn matches_saved(&self, saved: &Self) -> bool {
        if self.count != saved.count || self.damage != saved.damage {
            return false;
        }
        if self.same_item_same_components(saved) {
            return true;
        }
        let mut planned = self.clone();
        let mut saved = saved.clone();
        normalize_saved_stack(&mut planned);
        normalize_saved_stack(&mut saved);
        planned.same_item_same_components(&saved)
    }

    /// `getOrDefault(DataComponents.ATTRIBUTE_MODIFIERS)`: the stack's own
    /// `attribute_modifiers` component when it has one (none at all when it
    /// removed the component), else its item type's. Borrowed unless the stack
    /// has its own list.
    pub fn default_attribute_modifiers<'a>(
        &self,
        items: &'a crate::items::Items,
    ) -> std::borrow::Cow<'a, [ModifierRow]> {
        self.default_attribute_modifiers_or(items.get(&self.item).map_or(&[], |i| &i.modifiers))
    }
    /// `default_attribute_modifiers` with the item type's list given: `default`.
    pub fn default_attribute_modifiers_or<'a>(
        &self,
        default: &'a [ModifierRow],
    ) -> std::borrow::Cow<'a, [ModifierRow]> {
        use std::borrow::Cow;
        if let Some(data) = self.data() {
            if data.other("!minecraft:attribute_modifiers").is_some() {
                return Cow::Borrowed(&[]);
            }
            if let Some(tag) = data.other("minecraft:attribute_modifiers") {
                return Cow::Owned(modifier_rows(tag));
            }
        }
        Cow::Borrowed(default)
    }
    /// `ItemStack.transmuteCopy`: another item keeping every component.
    pub fn transmute(&self, item: &str, count: u32) -> Self {
        let mut stack = Self {
            item: Arc::from(item),
            count,
            ..self.clone()
        };
        stack.tidy();
        stack
    }
}
/// `ItemEnchantments.getLevel`: `id`'s level in `list` (0 when absent).
pub(super) fn level_in(list: &[(Arc<str>, u32)], id: &str) -> u32 {
    list.iter().find(|(e, _)| &**e == id).map_or(0, |(_, l)| *l)
}
/// `ItemEnchantments.Mutable.upgrade`.
pub fn upgrade(list: &mut Levels, id: &str, level: u32) {
    // ItemEnchantments.Mutable.upgrade: Math.min(level, 255).
    let level = level.min(255);
    if level == 0 {
        return;
    }
    match list.iter_mut().find(|(e, _)| &**e == id) {
        Some((_, l)) => *l = (*l).max(level),
        None => list.push((Arc::from(id), level)),
    }
}
/// `ItemEnchantments.Mutable.set` (level 0 removes).
pub fn set_level(list: &mut Levels, id: &str, level: u32) {
    // ItemEnchantments.Mutable.set: Math.min(level, 255).
    let level = level.min(255);
    if level == 0 {
        list.retain(|(e, _)| &**e != id);
    } else {
        match list.iter_mut().find(|(e, _)| &**e == id) {
            Some((_, l)) => *l = level,
            None => list.push((Arc::from(id), level)),
        }
    }
}

pub(super) fn levels_tag(levels: &Levels) -> Tag {
    Tag::compound(levels.iter().map(|(id, l)| (&**id, Tag::Int(*l as i32))))
}
pub(super) fn int(t: &Tag) -> Option<i64> {
    match t {
        Tag::Byte(v) => Some(i64::from(*v)),
        Tag::Short(v) => Some(i64::from(*v)),
        Tag::Int(v) => Some(i64::from(*v)),
        Tag::Long(v) => Some(*v),
        _ => None,
    }
}
pub(super) fn string(t: &Tag) -> Option<String> {
    match t {
        Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}
/// The persistent `ItemEnchantments` codec uses integer levels in 1..=255.
/// `TagValueInput.read` keeps the partial map when an entry fails decoding.
pub(super) fn read_levels(t: Option<&Tag>) -> Levels {
    let Some(Tag::Compound(map)) = t else {
        return Vec::new();
    };
    // Pre-1.21.5 worlds wrap the map in {levels: {...}}.
    let map = match map.get(&JavaString::from("levels")) {
        Some(Tag::Compound(inner)) => inner,
        _ => map,
    };
    // The keys are enchantment Identifiers: `knockback` is `minecraft:knockback`.
    map.iter()
        .filter_map(|(k, v)| {
            let level = horizon_world::datafix::dynamic::as_number(v)?.int_value();
            if !(1..=255).contains(&level) {
                return None;
            }
            let id = horizon_world::datafix::dynamic::namespaced(&k.to_string_lossy());
            Some((Arc::from(id), level as u32))
        })
        .collect()
}
/// A text component as stored by vanilla: a plain string or `{"text": ...}`.
/// A `Filterable<String/Component>`: the value itself or `{raw: value}`.
/// `ComponentSerialization.CODEC`'s short form: a plain text component with
/// no style and no siblings is written as its string.
pub(super) fn plain_component(t: &Tag) -> Tag {
    if let Tag::Compound(c) = t
        && let Some(text @ Tag::String(_)) = c.get(&"text".into())
        && c.iter().all(|(k, v)| {
            k.to_string_lossy() == "text"
                || (k.to_string_lossy() == "type"
                    && matches!(v, Tag::String(s) if s.to_string_lossy() == "text"))
        })
    {
        return text.clone();
    }
    t.clone()
}
