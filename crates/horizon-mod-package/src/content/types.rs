// Included in content.rs to preserve its existing module scope.

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreativeTabFile {
    title: String,
    icon: CreativeTabIconFile,
    items: Vec<CreativeTabIconFile>,
    before: Option<String>,
    after: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum CreativeTabIconFile {
    Item(String),
    Stack(CreativeTabIconStack),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreativeTabIconStack {
    id: String,
    #[serde(default)]
    components: BTreeMap<String, serde_json::Value>,
}

/// Where a creative-tab stack sits, so a refusal can name the icon or the item.
#[derive(Clone, Copy)]
enum CreativeTabSlot {
    Icon,
    Item(usize),
}

/// One creative-tab stack: a plain item id, or an id with components.
fn creative_tab_entry(
    name: &str,
    entry: CreativeTabIconFile,
    slot: CreativeTabSlot,
) -> Result<(String, Option<horizon_core::nbt::Tag>), String> {
    let id_like = |s: &str| {
        s.split_once(':')
            .is_some_and(|(n, p)| !n.is_empty() && !p.is_empty())
    };
    match entry {
        CreativeTabIconFile::Item(id) if id_like(&id) => Ok((id, None)),
        CreativeTabIconFile::Item(_) => Err(match slot {
            CreativeTabSlot::Icon => {
                format!("{name}: icon and items are item ids (namespace:path)")
            }
            CreativeTabSlot::Item(_) => {
                format!("{name}: items are item ids (namespace:path)")
            }
        }),
        CreativeTabIconFile::Stack(stack) => {
            let id_field = match slot {
                CreativeTabSlot::Icon => "icon.id".to_string(),
                CreativeTabSlot::Item(i) => format!("items[{i}].id"),
            };
            if !namespaced_id(&stack.id) {
                return Err(format!(
                    "{name}: {id_field} must be a valid item id (namespace:path)"
                ));
            }
            let components_field = match slot {
                CreativeTabSlot::Icon => "icon".to_string(),
                CreativeTabSlot::Item(i) => format!("items[{i}]"),
            };
            check_components(&stack.components, &[])
                .map_err(|e| format!("{name}: {components_field}: {e}"))?;
            let components = if stack.components.is_empty() {
                None
            } else {
                let fields = stack
                    .components
                    .iter()
                    .map(|(key, value)| (key.as_str(), value));
                let convert_field = match slot {
                    CreativeTabSlot::Icon => "icon.components".to_string(),
                    CreativeTabSlot::Item(i) => format!("items[{i}].components"),
                };
                let map = horizon_core::json_nbt::json_fields_to_compound(fields, 1)
                    .map_err(|e| format!("{name}: {convert_field}: {e}"))?;
                Some(horizon_core::nbt::Tag::Compound(map))
            };
            Ok((stack.id, components))
        }
    }
}

#[derive(Debug, Deserialize, PartialEq, horizon_mod_api_macros::Wire)]
#[wire(crate = ::mod_vocab::wire)]
#[serde(deny_unknown_fields)]
struct FluidFile {
    sprite: Option<String>,
    tint: Option<u32>,
    bucket_item: Option<String>,
    light_level: Option<u8>,
    world: Option<WorldFluid>,
}

/// What makes a fluid exist in the world: a block holding it, as `minecraft:water`'s does, and
/// how it flows. Each value defaults to water's, in `data/<id>/horizon/fluid/` as in code
/// (`Registrar::declare_world_fluid`).
#[derive(Clone, Debug, Deserialize, PartialEq, horizon_mod_api_macros::Wire)]
#[wire(crate = ::mod_vocab::wire)]
#[serde(default, deny_unknown_fields)]
pub struct WorldFluid {
    /// Game ticks between two flow steps (`Fluid.getTickDelay`), 1 or more.
    pub tick_delay: i32,
    /// What it loses per block it flows (`FlowingFluid.getDropOff`), 1 to 7.
    pub drop_off: i32,
    /// How far it looks for a way down (`FlowingFluid.getSlopeFindDistance`), 1 to 4.
    pub slope_find_distance: i32,
    /// Whether two sources make a third (`FlowingFluid.canConvertToSource`). Off by default:
    /// water's comes from a game rule, which a mod's fluid does not read.
    pub source_conversion: bool,
    /// Whether it registers a filled bucket item (`<id>_bucket` unless `bucket_item` overrides it).
    pub bucket: bool,
    /// The flowing form's id in the fluid's namespace (`<namespace>:flowing_<path>` when unset).
    pub flowing: Option<String>,
    /// How hard its current pushes entities (`FluidType.motionScale`), 0 to 1; water's is 0.014.
    /// Setting this or any field below makes players and mobs move in the fluid as in water, with
    /// water's value for each one left out. With none set they move in it as in air.
    pub motion_scale: Option<f64>,
    /// Whether its current pushes entities (`FluidType.canPushEntity`).
    pub can_push_entity: Option<bool>,
    /// Whether entities rise and swim in it (`FluidType.canSwim`).
    pub can_swim: Option<bool>,
    /// Whether eyes in it lose air (`FluidType.canDrownIn`).
    pub can_drown: Option<bool>,
    /// Whether it puts out a burning entity (`FluidType.canExtinguish`).
    pub can_extinguish: Option<bool>,
    /// What the fall distance is multiplied by each tick in it
    /// (`FluidType.getFallDistanceModifier`), 0 to 1; water's is 0, lava's 0.5.
    pub fall_distance_modifier: Option<f32>,
}
impl Default for WorldFluid {
    fn default() -> Self {
        Self {
            tick_delay: 5,
            drop_off: 1,
            slope_find_distance: 4,
            source_conversion: false,
            bucket: true,
            flowing: None,
            motion_scale: None,
            can_push_entity: None,
            can_swim: None,
            can_drown: None,
            can_extinguish: None,
            fall_distance_modifier: None,
        }
    }
}
impl WorldFluid {
    /// Refuses values the simulation cannot run: no step, no spread, an unbounded search, or an
    /// invalid flowing identifier.
    pub fn check(&self) -> Result<(), String> {
        if self.tick_delay < 1 {
            return Err("tick_delay is 1 or more".into());
        }
        if !(1..=7).contains(&self.drop_off) {
            return Err("drop_off is 1 to 7".into());
        }
        if !(1..=4).contains(&self.slope_find_distance) {
            return Err("slope_find_distance is 1 to 4".into());
        }
        if let Some(flowing) = &self.flowing
            && !namespaced_id(flowing)
        {
            return Err("flowing is a namespaced identifier (namespace:path)".into());
        }
        if self.motion_scale.is_some_and(|v| !(0.0..=1.0).contains(&v)) {
            return Err("motion_scale is 0 to 1".into());
        }
        if self
            .fall_distance_modifier
            .is_some_and(|v| !(0.0..=1.0).contains(&v))
        {
            return Err("fall_distance_modifier is 0 to 1".into());
        }
        Ok(())
    }
}

/// How a fluid the mod names looks on the client (`data/<id>/horizon/fluid/`), as
/// NeoForge's `IClientFluidTypeExtensions`: `getStillTexture` and `getTintColor`.
/// The fluid needs no block, so it can be a fluid only a tank holds.
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[wire(crate = ::mod_vocab::wire)]
pub struct FluidLook {
    /// `<mod id>:<path>`.
    pub id: String,
    /// An atlas sprite id (`namespace:path`); none draws a flat square of the tint.
    pub sprite: Option<String>,
    /// `0xAARRGGBB`.
    pub tint: Option<u32>,
    /// The filled bucket item's id (`Fluid.getBucket`), when declared explicitly.
    pub bucket_item: Option<String>,
    /// Emitted light level (`FluidType.getLightLevel`), 0 to 15.
    pub light_level: u8,
    /// How it exists in the world; none for a fluid only a tank holds.
    pub world: Option<WorldFluid>,
}
impl FluidLook {
    /// The registry name of its flowing form: `world.flowing` when declared, else
    /// `<namespace>:flowing_<path>`.
    pub fn flowing_id(&self) -> String {
        if let Some(flowing) = self.world.as_ref().and_then(|w| w.flowing.as_deref()) {
            return flowing.to_owned();
        }
        match self.id.split_once(':') {
            Some((namespace, path)) => format!("{namespace}:flowing_{path}"),
            None => format!("flowing_{}", self.id),
        }
    }
    /// The generated filled bucket item a world fluid registers when `world.bucket` is true.
    pub fn bucket_id(&self) -> Option<String> {
        self.world.as_ref().filter(|world| world.bucket).map(|_| {
            self.bucket_item
                .clone()
                .unwrap_or_else(|| format!("{}_bucket", self.id))
        })
    }
    /// The block a world fluid is in the world: water's behaviour and states under its own id,
    /// emitting the fluid's `light_level`.
    pub fn world_block(&self) -> Option<Block> {
        self.world.as_ref().map(|_| {
            let mut block = Block {
                id: self.id.clone(),
                template: "minecraft:water".into(),
                ..Block::default()
            };
            block.properties.light = (self.light_level > 0).then_some(self.light_level);
            block
        })
    }
    /// The item its bucket is: a water bucket's under its own id, leaving the empty bucket.
    pub fn world_bucket(&self) -> Option<Item> {
        self.bucket_id().map(|id| Item {
            id,
            template: "minecraft:water_bucket".into(),
            crafting_remainder: Some("minecraft:bucket".into()),
            ..Item::default()
        })
    }
}

/// What a world fluid draws with beyond its [`FluidLook`], as NeoForge's fluid models: registered
/// by a client mod in `register_fluid_models`. An unset sprite keeps the look's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FluidModel {
    /// The world fluid's id, `<mod id>:<path>`.
    pub fluid: String,
    /// The block atlas sprite on a surface at rest; the look's `sprite` when unset.
    pub still: Option<String>,
    /// The sprite on a surface that flows, and on its sides; `still` when unset.
    pub flowing: Option<String>,
    /// The sprite on sides against glass and leaves, as water's overlay; `flowing` when unset.
    pub overlay: Option<String>,
    /// `0xRRGGBB` over the sprites; the look's tint when unset.
    pub tint: Option<u32>,
}

/// One item listed on a creative tab: a plain id, or a stack with components.
#[derive(Clone, Debug, PartialEq)]
pub struct CreativeTabItem {
    pub id: String,
    /// The stack's components compound, absent for an item-id-only entry.
    pub components: Option<horizon_core::nbt::Tag>,
}

/// A creative inventory tab the mod adds (`data/<id>/horizon/creative_tab/`):
/// its title, the item on its button, and its items in order. Items no mod
/// or vanilla registers are left out when the game loads.
#[derive(Clone, Debug, PartialEq)]
pub struct CreativeTab {
    /// `<mod id>:<path>`.
    pub id: String,
    pub title: String,
    pub icon: String,
    /// The icon stack's components compound, absent for an item-id-only icon.
    pub icon_components: Option<horizon_core::nbt::Tag>,
    pub items: Vec<CreativeTabItem>,
    /// An optional custom tab this one precedes.
    pub before: Option<String>,
    /// An optional custom tab this one follows.
    pub after: Option<String>,
}

/// Orders custom tabs by their declared constraints. Unavailable anchors in
/// other packages add no edges. Prefer the original order whenever multiple
/// tabs are ready to be placed; tab IDs and vanilla positions never change.
pub fn sort_creative_tabs(tabs: &mut [&CreativeTab]) -> Result<(), String> {
    if !tabs.iter().any(|t| t.before.is_some() || t.after.is_some()) {
        return Ok(());
    }
    let indices: BTreeMap<_, _> = tabs
        .iter()
        .enumerate()
        .map(|(i, tab)| (tab.id.as_str(), i))
        .collect();
    let mut successors = vec![Vec::new(); tabs.len()];
    let mut incoming = vec![0; tabs.len()];
    let mut edge = |before: usize, after: usize| {
        successors[before].push(after);
        incoming[after] += 1;
    };
    for (i, tab) in tabs.iter().enumerate() {
        if let Some(&j) = tab.before.as_deref().and_then(|id| indices.get(id)) {
            edge(i, j);
        }
        if let Some(&j) = tab.after.as_deref().and_then(|id| indices.get(id)) {
            edge(j, i);
        }
    }
    let mut ready: BTreeSet<_> = (0..tabs.len()).filter(|&i| incoming[i] == 0).collect();
    let mut ordered = Vec::with_capacity(tabs.len());
    while let Some(i) = ready.pop_first() {
        ordered.push(tabs[i]);
        for &j in &successors[i] {
            incoming[j] -= 1;
            if incoming[j] == 0 {
                ready.insert(j);
            }
        }
    }
    if ordered.len() != tabs.len() {
        let blocked = tabs
            .iter()
            .zip(incoming)
            .filter_map(|(tab, n)| (n > 0).then_some(tab.id.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("creative tab ordering cycle blocks: {blocked}"));
    }
    tabs.copy_from_slice(&ordered);
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Rarity {
    Common,
    Uncommon,
    Rare,
    Epic,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemFile {
    template: String,
    max_stack_size: Option<u8>,
    rarity: Option<Rarity>,
    #[serde(default)]
    components: BTreeMap<String, serde_json::Value>,
    crafting_remainder: Option<String>,
    block: Option<String>,
    arm_pose: Option<ArmPose>,
    shrink_after_ticks: Option<std::num::NonZeroU16>,
    without_mod: Option<String>,
}

/// An item the mod adds: a vanilla template item's components under a new
/// id, with these changed. A native mod may build one in code
/// (`native_items`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: String,
    /// The vanilla item it copies, `minecraft:<path>`.
    pub template: String,
    pub max_stack_size: Option<u8>,
    pub rarity: Option<Rarity>,
    /// A 26.3 data component patch over the template's: `!minecraft:<type>` removes one.
    pub components: BTreeMap<String, serde_json::Value>,
    /// What it leaves in the crafting grid (`Item.Properties.craftRemainder`):
    /// a vanilla item or one of the mod's own.
    pub crafting_remainder: Option<String>,
    /// The block placed by this item, if any.
    pub block: Option<String>,
    /// The arm pose a humanoid takes holding it, in place of vanilla's (`ArmPose`).
    pub arm_pose: Option<ArmPose>,
    /// Shrink by one on the logical server after this many uninterrupted use ticks.
    pub shrink_after_ticks: Option<std::num::NonZeroU16>,
}

/// `MobEffectCategory`.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EffectCategory {
    Beneficial,
    Harmful,
    Neutral,
}

/// One attribute modifier entry on a content mod's [`MobEffect`]
/// (`MobEffect.addAttributeModifier`), scaled by `amplifier + 1` while active.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EffectAttributeModifier {
    /// Target attribute registry id (`minecraft:movement_speed` or `<mod>:<path>`).
    pub attribute: String,
    /// Namespaced modifier id (`<mod>:<path>`).
    pub id: String,
    /// Modifier amount at amplifier 0 (multiplied by `amplifier + 1`).
    pub amount: f64,
    /// Vanilla operation name: `"add_value"`, `"add_multiplied_base"`, or `"add_multiplied_total"`.
    pub operation: String,
}

/// Valid `AttributeModifier.Operation` serialized names.
pub const ATTRIBUTE_MODIFIER_OPERATIONS: [&str; 3] =
    ["add_value", "add_multiplied_base", "add_multiplied_total"];

/// A mob effect the mod adds: what `new MobEffect(category, color)` takes.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MobEffect {
    /// `<mod id>:<path>`.
    #[serde(skip)]
    pub id: String,
    pub category: EffectCategory,
    /// RGB, `0x000000` to `0xFFFFFF`.
    pub color: u32,
    /// Where the effect sits in the HUD icons and the inventory's effect list
    /// (NeoForge's `IMobEffectExtension.getSortOrder`): compared where vanilla
    /// compares the colour, which it is when absent.
    #[serde(default)]
    pub sort_order: Option<i32>,
    /// Attribute modifiers attached to this effect (`MobEffect.addAttributeModifier`),
    /// scaled by `amplifier + 1` while active.
    #[serde(default)]
    pub attribute_modifiers: Vec<EffectAttributeModifier>,
}

/// One effect of a [`Potion`] (`MobEffectInstance`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PotionEffect {
    /// A mob effect id, vanilla's or a mod's.
    pub id: String,
    /// Ticks, -1 for ever.
    pub duration: i32,
    #[serde(default)]
    pub amplifier: u8,
}

/// A potion the mod adds: what `new Potion(name, effects...)` takes.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Potion {
    /// `<mod id>:<path>`.
    #[serde(skip)]
    pub id: String,
    /// The suffix of its `item.minecraft.potion.effect.<name>` keys, and the
    /// splash, lingering and tipped arrow ones. The file's path when absent.
    #[serde(default)]
    pub name: String,
    /// None makes a base potion, as vanilla's `awkward` is.
    #[serde(default)]
    pub effects: Vec<PotionEffect>,
}

/// Vanilla's `DyeColor` names, by id.
pub const DYE_COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

/// the vanilla entity types a mod's type may copy: thrown item
/// projectiles (`ThrowableItemProjectile`), then living mobs
/// ([`LIVING_TEMPLATES`]).
pub const ENTITY_TEMPLATES: [&str; 47] = [
    "minecraft:snowball",
    "minecraft:blaze",
    "minecraft:bogged",
    "minecraft:breeze",
    "minecraft:cat",
    "minecraft:cave_spider",
    "minecraft:creaking",
    "minecraft:creeper",
    "minecraft:drowned",
    "minecraft:elder_guardian",
    "minecraft:enderman",
    "minecraft:endermite",
    "minecraft:evoker",
    "minecraft:frostbite",
    "minecraft:ghast",
    "minecraft:giant",
    "minecraft:guardian",
    "minecraft:hoglin",
    "minecraft:husk",
    "minecraft:illusioner",
    "minecraft:magma_cube",
    "minecraft:parched",
    "minecraft:parrot",
    "minecraft:phantom",
    "minecraft:piglin",
    "minecraft:piglin_brute",
    "minecraft:pillager",
    "minecraft:ravager",
    "minecraft:shulker",
    "minecraft:silverfish",
    "minecraft:skeleton",
    "minecraft:slime",
    "minecraft:spider",
    "minecraft:stray",
    "minecraft:vex",
    "minecraft:villager",
    "minecraft:vindicator",
    "minecraft:wandering_trader",
    "minecraft:warden",
    "minecraft:witch",
    "minecraft:wither",
    "minecraft:wither_skeleton",
    "minecraft:wolf",
    "minecraft:zoglin",
    "minecraft:zombie",
    "minecraft:zombie_villager",
    "minecraft:zombified_piglin",
];

/// the [`ENTITY_TEMPLATES`] that are living mobs: a type copying one is a mob
/// of its template's class (NeoForge's `EntityType.Builder.of(Zombie::new,
/// ...)`), with its own default attributes (`EntityAttributeCreationEvent`).
/// Every hostile mob template is here — every vanilla `Monster` (`creeper`,
/// `enderman`, `stray`, `bogged`, `wither_skeleton`, `parched`, zombies,
/// skeletons, spiders, raiders, guardians and the rest) plus the other hostile
/// mobs (`ghast`, `hoglin`, `phantom`, `shulker`, `slime`, `magma_cube`) —
/// beside the neutral wandering trader (whose behaviour is all goals, which a
/// native mod can replace with `register_goals`) and villager (whose is its
/// brain), and the tameable cat, parrot and wolf (`TamableAnimal`): a type
/// copying one tames, sits and follows its owner.
pub const LIVING_TEMPLATES: [&str; 46] = [
    "minecraft:blaze",
    "minecraft:bogged",
    "minecraft:breeze",
    "minecraft:cat",
    "minecraft:cave_spider",
    "minecraft:creaking",
    "minecraft:creeper",
    "minecraft:drowned",
    "minecraft:elder_guardian",
    "minecraft:enderman",
    "minecraft:endermite",
    "minecraft:evoker",
    "minecraft:frostbite",
    "minecraft:ghast",
    "minecraft:giant",
    "minecraft:guardian",
    "minecraft:hoglin",
    "minecraft:husk",
    "minecraft:illusioner",
    "minecraft:magma_cube",
    "minecraft:parched",
    "minecraft:parrot",
    "minecraft:phantom",
    "minecraft:piglin",
    "minecraft:piglin_brute",
    "minecraft:pillager",
    "minecraft:ravager",
    "minecraft:shulker",
    "minecraft:silverfish",
    "minecraft:skeleton",
    "minecraft:slime",
    "minecraft:spider",
    "minecraft:stray",
    "minecraft:vex",
    "minecraft:villager",
    "minecraft:vindicator",
    "minecraft:wandering_trader",
    "minecraft:warden",
    "minecraft:witch",
    "minecraft:wither",
    "minecraft:wither_skeleton",
    "minecraft:wolf",
    "minecraft:zoglin",
    "minecraft:zombie",
    "minecraft:zombie_villager",
    "minecraft:zombified_piglin",
];

/// A block entity type declared in code, with the blocks it supports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockEntityType {
    pub id: String,
    pub blocks: Vec<String>,
}

/// a menu type the mod adds (vanilla's `MenuType`, NeoForge's
/// `IMenuTypeExtension.create`): its container's slot count, the
/// `ContainerData` count its menu syncs, and its take-only slots
/// (`FurnaceResultSlot.mayPlace`). The slots come first in the menu, then the
/// player's 36, and a mod screen (`native_screen`) places them.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MenuType {
    /// `<mod id>:<path>`.
    #[serde(skip)]
    pub id: String,
    /// 1 to [`MAX_MENU_SLOTS`].
    pub slots: u16,
    /// 0 to [`MAX_MENU_SLOTS`].
    #[serde(default)]
    pub data_slots: u16,
    /// slots a player takes from but never puts into, each below `slots`.
    #[serde(default)]
    pub results: Vec<u16>,
    /// machine feed slots, each below `slots`, unique, and not a result or crafting slot.
    #[serde(default)]
    pub inputs: Vec<u16>,
    /// a crafting grid over some of the slots, which crafts as vanilla's
    /// crafting table does (`CraftingMenu`).
    #[serde(default)]
    pub crafting: Option<MenuCrafting>,
    /// slots that show other containers' slots instead of the block
    /// entity's, as a crafting station shows the chests beside it; a native
    /// mod names the containers (`native_menu_links`).
    #[serde(default)]
    pub links: Option<MenuLinks>,
    /// whether the menu appends the player's four worn armour slots (head to
    /// feet, `Inventory` 39..36) and off-hand slot (`Inventory` 40) after the
    /// 36 player inventory slots.
    #[serde(default)]
    pub player_equipment: bool,
}

/// a mod menu type's linked slots (`links`): `count` slots from `from` on,
/// which show the slots of the containers a native mod links them to
/// (`native_menu_links`), in order, rather than the block entity's. The
/// block entity never holds them; a linked slot with nothing behind it holds
/// nothing and takes nothing.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MenuLinks {
    /// the first linked slot.
    pub from: u16,
    /// how many slots, 1 or more.
    pub count: u16,
}

impl MenuLinks {
    fn range(&self) -> std::ops::Range<u32> {
        u32::from(self.from)..u32::from(self.from) + u32::from(self.count)
    }
}

/// a mod menu type's crafting grid (`crafting`): `size`x`size` slots from
/// `grid` on, row by row, and the slot that shows what they craft
/// (`ResultSlot`). The block entity holds the grid; the result is the
/// menu's, never in the block entity.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MenuCrafting {
    /// the grid's first slot.
    pub grid: u16,
    /// 2 (the inventory's grid) or 3 (a crafting table's); 3 by default.
    #[serde(default = "MenuCrafting::default_size")]
    pub size: u16,
    /// the result slot, outside the grid and not one of `results`.
    pub result: u16,
}

impl MenuCrafting {
    fn default_size() -> u16 {
        3
    }
}

/// the most container or data slots a mod menu type has, as many as a mod
/// container (`native_block_entity_container`) may.
pub const MAX_MENU_SLOTS: u16 = 256;

/// A processing machine a mod adds (`data/<id>/horizon/machine/`): the recipes
/// its block entity runs, read from a Java mod's own recipe type by the port
/// pack (`horizon-port-pack`). A block entity no native mod claims ticks from it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    /// `<mod id>:<path>`, from the file's name.
    #[serde(skip)]
    pub id: String,
    /// The recipes it runs, in file order.
    pub recipes: Vec<MachineRecipe>,
}

impl Machine {
    fn check(&self) -> Result<(), String> {
        if self.recipes.is_empty() {
            return Err("a machine has no recipes".into());
        }
        for (i, recipe) in self.recipes.iter().enumerate() {
            recipe.check().map_err(|e| format!("recipe {i}: {e}"))?;
        }
        Ok(())
    }
}

/// One recipe a machine runs: what goes in, what comes out, after `time` ticks
/// and `energy` FE.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineRecipe {
    /// Ingredient forms the game matches: an item id, `#tag`, or a list of item ids.
    pub inputs: Vec<serde_json::Value>,
    /// What it makes.
    pub outputs: Vec<MachineOutput>,
    /// Ticks of work, 1 or more.
    pub time: u32,
    /// FE the work takes, 0 for none.
    #[serde(default)]
    pub energy: u32,
}

impl MachineRecipe {
    fn check(&self) -> Result<(), String> {
        if self.inputs.is_empty() {
            return Err("no inputs".into());
        }
        for input in &self.inputs {
            check_machine_ingredient(input)?;
        }
        if self.outputs.is_empty() {
            return Err("no outputs".into());
        }
        for output in &self.outputs {
            if !namespaced_id(&output.id) {
                return Err(format!(
                    "output {:?} is not a namespaced item id",
                    output.id
                ));
            }
            if !(1..=99).contains(&output.count) {
                return Err(format!("{}: count is 1 to 99", output.id));
            }
            if let Some(chance) = output.chance
                && (!chance.is_finite() || !(0.0..=1.0).contains(&chance))
            {
                return Err(format!("{}: chance is 0 to 1", output.id));
            }
        }
        if self.time == 0 {
            return Err("time is 1 or more".into());
        }
        Ok(())
    }
}

/// One output of a machine recipe.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineOutput {
    /// Item id, in a mod's own namespace or vanilla's.
    pub id: String,
    /// 1 to 99.
    #[serde(default = "MachineOutput::one")]
    pub count: u32,
    /// 0 to 1: how often it is made; unset, every time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chance: Option<f32>,
}

impl MachineOutput {
    fn one() -> u32 {
        1
    }
}

/// An ingredient of a machine recipe: an item id, `#tag`, or a list of item ids.
fn check_machine_ingredient(v: &serde_json::Value) -> Result<(), String> {
    let item = |id: &str| !id.starts_with('#') && namespaced_id(id);
    match v {
        serde_json::Value::String(s) if s.starts_with('#') => {
            if namespaced_id(&s[1..]) {
                Ok(())
            } else {
                Err(format!("ingredient {v} is not a #tag of a namespaced item"))
            }
        }
        serde_json::Value::String(s) if namespaced_id(s) => Ok(()),
        serde_json::Value::Array(list)
            if !list.is_empty() && list.iter().all(|v| v.as_str().is_some_and(item)) =>
        {
            Ok(())
        }
        _ => Err(format!(
            "ingredient {v} is not an item id, a #tag or a list of item ids"
        )),
    }
}
