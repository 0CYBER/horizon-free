//! Container block entities: chests/barrels (27 slots) and the three furnace
//! kinds, ticking as `AbstractFurnaceBlockEntity.serverTick` with fuel times
//! from the data-driven `context_int_provider`/`context_float_provider` files.

pub use crate::chunk::block_entity::{
    Banner, Beacon, BlockEntity, Brushable, Campfire, ChiseledBookshelf, Crafter, CreakingHeart,
    EndGateway, Furnace, FurnaceKind, Jukebox, Lectern, MOD_MENUS, ModBlockEntity,
    ModBlockEntityFields, ModContainer, ModEnergyBuffer, ModFluidTanks, ModRevision, PotentSulfur,
    Shelf, Skull, SkullSkin,
};
pub use crate::chunk::block_entity::{MAX_BOXES, PublishedShapes, SHAPES_KEY, ShapesRefusal};
use crate::items::ItemStack;
use std::collections::HashMap;

/// a content mod's menu type (`data/<id>/horizon/menu/`, vanilla's
/// `MenuType`): its container slots, its data slots (`ContainerData`) and the
/// slots players only take from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModMenuType {
    pub id: &'static str,
    pub slots: usize,
    pub data_slots: usize,
    pub results: Vec<usize>,
    /// machine feed slots declared in `inputs`.
    pub inputs: Vec<usize>,
    /// its crafting grid, if it has one (`crafting`).
    pub crafting: Option<ModCrafting>,
    /// its linked slots, if it has any (`links`).
    pub links: Option<ModLinks>,
    /// whether the menu appends the player's armour (head to feet) and
    /// off-hand slots after the 36 inventory slots (`player_equipment`).
    pub player_equipment: bool,
}

impl ModMenuType {
    /// How many equipment slots this menu appends after the 36 player
    /// inventory slots (4 armour + 1 off-hand, or 0).
    pub const fn equipment_slots(&self) -> usize {
        if self.player_equipment { 5 } else { 0 }
    }

    /// Total wire/menu slots: container slots, 36 player inventory slots, and
    /// any appended equipment slots.
    pub const fn slot_count(&self) -> usize {
        self.slots + 36 + self.equipment_slots()
    }

    /// `Inventory` slot index (`0..=40`) backed by menu slot `slot`, if `slot`
    /// is one of this menu's player inventory or equipment slots.
    pub fn player_index(&self, slot: usize) -> Option<usize> {
        let rel = slot.checked_sub(self.slots)?;
        match rel {
            0..27 => Some(rel + 9),
            27..36 => Some(rel - 27),
            36..40 if self.player_equipment => Some(39 - (rel - 36)),
            40 if self.player_equipment => Some(40),
            _ => None,
        }
    }
}

/// a mod menu type's linked slots: `count` container slots from `from` on,
/// which show the slots of the containers a native mod links them to
/// (`native_menu_links`) instead of the block entity's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModLinks {
    pub from: usize,
    pub count: usize,
}

impl ModLinks {
    /// The linked container slots.
    pub fn slots(&self) -> std::ops::Range<usize> {
        self.from..self.from + self.count
    }
}

/// a mod menu type's crafting grid: `size`x`size` container slots from
/// `grid` on, row by row, and the slot showing what they craft. The block
/// entity holds the grid; the result is the menu's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModCrafting {
    pub grid: usize,
    pub size: usize,
    pub result: usize,
}

impl ModCrafting {
    /// The grid's container slots.
    pub fn grid_slots(&self) -> std::ops::Range<usize> {
        self.grid..self.grid + self.size * self.size
    }
}

static MOD_MENU_TYPES: std::sync::OnceLock<Vec<ModMenuType>> = std::sync::OnceLock::new();

/// One menu type as [`register_mod_menu_types`] takes it: `(id, slots, data
/// slots, results, inputs, crafting, links)`.
pub type ModMenuTypeEntry = (
    String,
    usize,
    usize,
    Vec<usize>,
    Vec<usize>,
    Option<ModCrafting>,
    Option<ModLinks>,
);

impl From<ModMenuTypeEntry> for ModMenuType {
    fn from((id, slots, data_slots, results, inputs, crafting, links): ModMenuTypeEntry) -> Self {
        Self {
            id: Box::leak(id.into_boxed_str()),
            slots,
            data_slots,
            results,
            inputs,
            crafting,
            links,
            player_equipment: false,
        }
    }
}

/// registers the content mods' menu types, a list set once per process
/// (false when it already was).
pub fn register_mod_menu_types(menus: impl IntoIterator<Item = impl Into<ModMenuType>>) -> bool {
    if MOD_MENU_TYPES.get().is_some() {
        return false;
    }
    MOD_MENU_TYPES
        .set(menus.into_iter().map(Into::into).collect())
        .is_ok()
}

/// the content mods' menu types, in registry order.
pub fn mod_menu_types() -> &'static [ModMenuType] {
    MOD_MENU_TYPES.get().map_or(&[], Vec::as_slice)
}

/// the mod menu type named `id`, kept out of line: a vanilla menu never
/// looks one up.
#[cold]
#[inline(never)]
pub fn mod_menu_type(id: &str) -> Option<&'static ModMenuType> {
    mod_menu_types().iter().find(|m| m.id == id)
}

static MOD_BLOCK_MENUS: std::sync::OnceLock<HashMap<&'static str, &'static str>> =
    std::sync::OnceLock::new();

/// registers which menu type a content mod's block opens (`block/<name>.json`'s
/// `menu`), a map set once per process (false when it already was).
pub fn register_mod_block_menus(blocks: impl IntoIterator<Item = (String, String)>) -> bool {
    if MOD_BLOCK_MENUS.get().is_some() {
        return false;
    }
    MOD_BLOCK_MENUS
        .set(
            blocks
                .into_iter()
                .map(|(block, menu)| {
                    (
                        &*Box::leak(block.into_boxed_str()),
                        &*Box::leak(menu.into_boxed_str()),
                    )
                })
                .collect(),
        )
        .is_ok()
}

/// the menu a content mod's block `block` opens, kept out of line: a vanilla
/// menu never looks one up.
#[cold]
#[inline(never)]
pub fn mod_block_menu(block: &str) -> Option<&'static str> {
    MOD_BLOCK_MENUS.get()?.get(block).copied()
}

/// whether a client of `brand` can be sent menu type `menu`: a vanilla
/// client reads the type through `ByteBufCodecs.registry(Registries.MENU)`,
/// and an id it lacks (`IdMap.byIdOrThrow`) disconnects it, so it is sent
/// vanilla's only. A Horizon client has the server's (the content identity).
pub fn menu_reaches(brand: &str, menu: &str) -> bool {
    brand == "horizon" || menu.starts_with("minecraft:")
}

impl FurnaceKind {
    pub fn recipe_type(self) -> &'static str {
        match self {
            Self::Furnace => "minecraft:smelting",
            Self::BlastFurnace => "minecraft:blasting",
            Self::Smoker => "minecraft:smoking",
        }
    }
    pub fn fast(self) -> bool {
        self != Self::Furnace
    }
    pub fn from_block(name: &str) -> Option<Self> {
        Self::from_factory(crate::block_entity_types::factory_block(name))
    }
    fn from_factory(name: &str) -> Option<Self> {
        match name {
            "minecraft:furnace" => Some(Self::Furnace),
            "minecraft:blast_furnace" => Some(Self::BlastFurnace),
            "minecraft:smoker" => Some(Self::Smoker),
            _ => None,
        }
    }
}
/// The key `recipes_used` keeps a recipe under: its full id, as vanilla's `ResourceKey<Recipe>`
/// writes it in `RecipesUsed`. Horizon's own recipe ids are file names without the namespace, so
/// keeping both forms would write a key twice, and vanilla refuses such a furnace
/// ("Duplicate entry for key").
pub fn recipe_used_key(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}
/// A hopper's slots: the only plain container with five.
pub const HOPPER_SLOTS: usize = 5;
/// The block whose slots back a menu but are no container: `EnderChestBlockEntity` is no
/// `Container`, so commands, hoppers and item capabilities find nothing in it.
pub const ENDER_CHEST: &str = "minecraft:ender_chest";

/// The vanilla `BlockEntityType` identity of the block entity `block` holds
/// (`BlockEntityType.validBlocks`): what chunk encoding, saving, spilling,
/// suffocation and the client tickers ask. A content block answers with its
/// template's (`factory_block`), so a mod's chest is a `minecraft:chest`
/// whatever its id, and a name that only ends in a vanilla suffix is not.
pub fn block_entity_type(block: &str) -> Option<&'static str> {
    if crate::block_entity_types::factory_valid(block) == Some(false) {
        return None;
    }
    let n = crate::block_entity_types::factory_block(block).strip_prefix("minecraft:")?;
    Some(match n {
        "chest" => "minecraft:chest",
        "trapped_chest" => "minecraft:trapped_chest",
        "ender_chest" => "minecraft:ender_chest",
        "barrel" => "minecraft:barrel",
        "furnace" => "minecraft:furnace",
        "blast_furnace" => "minecraft:blast_furnace",
        "smoker" => "minecraft:smoker",
        "hopper" => "minecraft:hopper",
        "dispenser" => "minecraft:dispenser",
        "dropper" => "minecraft:dropper",
        "brewing_stand" => "minecraft:brewing_stand",
        "beacon" => "minecraft:beacon",
        "bell" => "minecraft:bell",
        "campfire" | "soul_campfire" => "minecraft:campfire",
        "enchanting_table" => "minecraft:enchanting_table",
        "jukebox" => "minecraft:jukebox",
        "lectern" => "minecraft:lectern",
        "spawner" => "minecraft:mob_spawner",
        "comparator" => "minecraft:comparator",
        "daylight_detector" => "minecraft:daylight_detector",
        "conduit" => "minecraft:conduit",
        "decorated_pot" => "minecraft:decorated_pot",
        "moving_piston" => "minecraft:piston",
        "structure_block" => "minecraft:structure_block",
        "jigsaw" => "minecraft:jigsaw",
        "command_block" | "chain_command_block" | "repeating_command_block" => {
            "minecraft:command_block"
        }
        "end_portal" => "minecraft:end_portal",
        "end_gateway" => "minecraft:end_gateway",
        "sculk_sensor" => "minecraft:sculk_sensor",
        "calibrated_sculk_sensor" => "minecraft:calibrated_sculk_sensor",
        "sculk_catalyst" => "minecraft:sculk_catalyst",
        "sculk_shrieker" => "minecraft:sculk_shrieker",
        "crafter" => "minecraft:crafter",
        "potent_sulfur" => "minecraft:potent_sulfur",
        "chiseled_bookshelf" => "minecraft:chiseled_bookshelf",
        "trial_spawner" => "minecraft:trial_spawner",
        "vault" => "minecraft:vault",
        "beehive" | "bee_nest" => "minecraft:beehive",
        "suspicious_sand" | "suspicious_gravel" => "minecraft:brushable_block",
        "creaking_heart" => "minecraft:creaking_heart",
        "test_block" => "minecraft:test_block",
        "test_instance_block" => "minecraft:test_instance_block",
        // `BlockEntityTypes.CHEST` takes the exact vanilla copper chest family.
        n if StockContainer::is_copper_chest_path(n) => "minecraft:chest",
        n if n.ends_with("shulker_box") => "minecraft:shulker_box",
        n if n.ends_with("_wall_hanging_sign") || n.ends_with("_hanging_sign") => {
            "minecraft:hanging_sign"
        }
        n if n.ends_with("_sign") => "minecraft:sign",
        n if n.ends_with("_banner") => "minecraft:banner",
        n if n != "piston_head" && (n.ends_with("_head") || n.ends_with("_skull")) => {
            "minecraft:skull"
        }
        n if n.ends_with("_shelf") => "minecraft:shelf",
        n if n.ends_with("copper_golem_statue") => "minecraft:copper_golem_statue",
        _ => return None,
    })
}

/// The stock container behaviour a vanilla container template gives a block:
/// its default title key, the menu type it opens, its item slot count, and
/// whether it joins double chests (`ChestBlock.combine`) or is a shulker box.
/// One resolver answers all of these so they cannot drift apart into
/// separate name-suffix checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StockContainer {
    pub title_key: Option<&'static str>,
    pub menu_type: Option<&'static str>,
    pub slots: Option<usize>,
    pub chest_pairing: bool,
    pub shulker_box: bool,
}

impl StockContainer {
    const CHEST: Self = Self {
        title_key: Some("container.chest"),
        menu_type: Some("minecraft:generic_9x3"),
        slots: Some(27),
        chest_pairing: true,
        shulker_box: false,
    };
    const BARREL: Self = Self {
        menu_type: Some("minecraft:generic_9x3"),
        slots: Some(27),
        ..Self::titled("container.barrel")
    };
    const ENDER_CHEST: Self = Self {
        title_key: None,
        menu_type: None,
        slots: Some(27),
        chest_pairing: false,
        shulker_box: false,
    };
    const DISPENSER: Self = Self {
        menu_type: Some("minecraft:generic_3x3"),
        slots: Some(9),
        ..Self::titled("container.dispenser")
    };
    const DROPPER: Self = Self {
        menu_type: Some("minecraft:generic_3x3"),
        slots: Some(9),
        ..Self::titled("container.dropper")
    };
    const HOPPER: Self = Self {
        menu_type: Some("minecraft:hopper"),
        slots: Some(HOPPER_SLOTS),
        ..Self::titled("container.hopper")
    };
    const SHULKER_BOX: Self = Self {
        title_key: Some("container.shulkerBox"),
        menu_type: Some("minecraft:shulker_box"),
        slots: Some(27),
        chest_pairing: false,
        shulker_box: true,
    };

    const fn titled(title: &'static str) -> Self {
        Self {
            title_key: Some(title),
            menu_type: None,
            slots: None,
            chest_pairing: false,
            shulker_box: false,
        }
    }

    /// The stock behaviour `block` inherits from its declared vanilla
    /// `template` (`template: None` when the block is its own template, as a
    /// vanilla block is). The template must be a `minecraft:` id naming a
    /// real vanilla container template; anything else — a non-vanilla
    /// namespace, a non-container template, a malformed id — gets no stock
    /// behaviour, whatever the block's own name ends with.
    pub fn for_block(block: &str, template: Option<&str>) -> Option<Self> {
        let path = template.unwrap_or(block).strip_prefix("minecraft:")?;
        Some(match path {
            "chest" | "trapped_chest" => Self::CHEST,
            "barrel" => Self::BARREL,
            "ender_chest" => Self::ENDER_CHEST,
            "dispenser" => Self::DISPENSER,
            "dropper" => Self::DROPPER,
            "hopper" => Self::HOPPER,
            "furnace" => Self::titled("container.furnace"),
            "smoker" => Self::titled("container.smoker"),
            "blast_furnace" => Self::titled("container.blast_furnace"),
            "brewing_stand" => Self::titled("container.brewing"),
            "crafter" => Self::titled("container.crafter"),
            // The exact vanilla copper chest family (four weathering states,
            // waxed or not), not anything ending in `copper_chest`.
            _ if Self::is_copper_chest_path(path) => Self::CHEST,
            _ if Self::is_shulker_path(path) => Self::SHULKER_BOX,
            _ => return None,
        })
    }

    /// A vanilla copper chest path: four weathering states, waxed or not.
    fn is_copper_chest_path(path: &str) -> bool {
        let unwaxed = path.strip_prefix("waxed_").unwrap_or(path);
        matches!(
            unwaxed,
            "copper_chest"
                | "exposed_copper_chest"
                | "weathered_copper_chest"
                | "oxidized_copper_chest"
        )
    }

    /// A vanilla shulker box path: the plain box, or one of the sixteen
    /// dyed colours — not anything ending in `shulker_box`.
    fn is_shulker_path(path: &str) -> bool {
        path == "shulker_box"
            || matches!(
                path.strip_suffix("_shulker_box"),
                Some(
                    "white"
                        | "orange"
                        | "magenta"
                        | "light_blue"
                        | "yellow"
                        | "lime"
                        | "pink"
                        | "gray"
                        | "light_gray"
                        | "cyan"
                        | "purple"
                        | "blue"
                        | "brown"
                        | "green"
                        | "red"
                        | "black"
                )
            )
    }
}

/// The stock container behaviour of `block`: the answers of its declared
/// vanilla template (see [`crate::block_entity_types::factory_block`]), or of
/// the block itself when it is a vanilla block. A block in another namespace
/// with no registered container template gets none, on its name alone.
pub fn stock_container(block: &str) -> Option<StockContainer> {
    StockContainer::for_block(block, Some(crate::block_entity_types::factory_block(block)))
}

/// `getDefaultName` of the `BaseContainerBlockEntity` that `block` holds: the
/// translation key of its menu's title when it has no custom name. Copper
/// chests hold a `ChestBlockEntity`, shulker boxes of every colour a
/// `ShulkerBoxBlockEntity`.
pub fn default_name_key(block: &str) -> Option<&'static str> {
    stock_container(block).and_then(|container| container.title_key)
}

/// `BaseContainerBlockEntity.getDisplayName` (`getName`), the title of the
/// `ClientboundOpenScreenPacket` that opens it: the block entity's custom
/// name (`CustomName`, a literal), else its default name.
pub fn display_name(custom: Option<&str>, default_key: &str) -> horizon_core::nbt::Tag {
    match custom {
        Some(name) => horizon_protocol::text::literal(name),
        None => horizon_protocol::text::translatable(default_key, &[]),
    }
}

/// `ChestBlock.MENU_PROVIDER_COMBINER`'s `getDisplayName` for a double chest:
/// the first half's custom name (the right half, `DoubleBlockCombiner`'s
/// `FIRST`), else the second's, else `container.chestDouble`.
pub fn double_chest_name(first: Option<&str>, second: Option<&str>) -> horizon_core::nbt::Tag {
    display_name(first.or(second), "container.chestDouble")
}

/// `BaseContainerBlockEntity.sendChestLockedNotifications`: the action bar
/// message of a container that refuses to open, `container.isLocked` naming it
/// by its display name.
pub fn locked_message(title: &horizon_core::nbt::Tag) -> horizon_core::nbt::Tag {
    use horizon_core::nbt::Tag;
    Tag::compound([
        ("translate", Tag::String("container.isLocked".into())),
        ("with", Tag::List(vec![title.clone()])),
    ])
}

/// `MenuType.JUKEBOX`: the 9x3 chest menu (`JukeboxMenu`) of a single chest on a jukebox. Its one
/// data slot is the jukebox's playlist position.
pub const JUKEBOX_MENU: &str = "minecraft:jukebox";

/// Rows of a `ChestMenu` type: `generic_9xN`, and the [`JUKEBOX_MENU`]'s three.
pub fn chest_menu_rows(menu: &str) -> Option<usize> {
    if menu == JUKEBOX_MENU {
        return Some(3);
    }
    menu.strip_prefix("minecraft:generic_9x")?.parse().ok()
}

/// The menu a container vehicle's `createMenu` builds (`ContainerEntity`):
/// `AbstractChestBoat.createMenu` and `MinecartChest.createMenu` are
/// `ChestMenu.threeRows` (a 9x3 menu), `MinecartHopper.createMenu` is a
/// `HopperMenu` (five slots). `None` for any other entity type.
pub fn vehicle_menu(entity_type: &str) -> Option<(&'static str, usize)> {
    match entity_type {
        "minecraft:hopper_minecart" => Some(("minecraft:hopper", HOPPER_SLOTS)),
        n if n == "minecraft:chest_minecart"
            || n.ends_with("_chest_boat")
            || n.ends_with("_chest_raft") =>
        {
            Some(("minecraft:generic_9x3", 27))
        }
        _ => None,
    }
}

/// `MenuProvider.getDisplayName` for a container vehicle: `Entity.getDisplayName`
/// is its custom name, else `getName`, the entity type's name key. Horizon's
/// vehicles keep no custom name, so this is the type's name key.
pub fn vehicle_menu_name(entity_type: &str) -> String {
    format!("entity.{}", entity_type.replacen(':', ".", 1))
}

impl Campfire {
    /// `placeFood`'s slot: the first empty one, given the item's
    /// `campfire_cooking` time; it takes one item of `held`.
    pub fn place_food(&mut self, held: &mut ItemStack, cooking_time: i32) -> bool {
        let Some(slot) = self.items.iter().position(Option::is_none) else {
            return false;
        };
        self.total[slot] = cooking_time;
        self.progress[slot] = 0;
        self.items[slot] = Some(ItemStack {
            count: 1,
            ..held.clone()
        });
        held.count = held.count.saturating_sub(1);
        true
    }
    /// `cookTick` (lit): each item's progress rises by one; the slots whose
    /// progress reached their cooking time give up their item (the caller
    /// drops its result).
    pub fn cook_tick(&mut self) -> Vec<(usize, ItemStack)> {
        let mut done = Vec::new();
        for i in 0..4 {
            if self.items[i].is_none() {
                continue;
            }
            self.progress[i] += 1;
            if self.progress[i] >= self.total[i]
                && let Some(item) = self.items[i].take()
            {
                done.push((i, item));
            }
        }
        done
    }
    /// `cooldownTick` (unlit): the progress falls by two, no lower than 0.
    /// Whether anything changed (`setChanged`).
    pub fn cooldown_tick(&mut self) -> bool {
        let mut changed = false;
        for i in 0..4 {
            if self.progress[i] > 0 {
                changed = true;
                // `Mth.clamp(value, 0, cookingTime)`: min(max(value, 0), time).
                // A negative time a command saved answers itself, where
                // i32::clamp would panic (min > max).
                self.progress[i] = (self.progress[i] - 2).max(0).min(self.total[i]);
            }
        }
        changed
    }
    pub fn idle(&self, lit: bool) -> bool {
        if lit {
            self.items.iter().all(Option::is_none)
        } else {
            self.progress.iter().all(|&p| p <= 0)
        }
    }
}
impl Skull {
    pub fn new(
        profile: Option<horizon_core::nbt::Tag>,
        note_block_sound: Option<String>,
        custom_name: Option<horizon_core::nbt::Tag>,
    ) -> Self {
        let skin = profile.as_ref().map(SkullSkin::of);
        Self {
            profile,
            note_block_sound,
            custom_name,
            skin,
        }
    }
}
impl SkullSkin {
    pub fn of(profile: &horizon_core::nbt::Tag) -> Self {
        let download = crate::skins::profile_skin_url_nbt(profile).and_then(|url| {
            let location = crate::skins::skin_location(&crate::skins::texture_hash(&url)?);
            Some((url, location))
        });
        // A `Dynamic` profile (a name or id only) resolves through the
        // services when the skull is drawn.
        let dynamic = crate::skins::dynamic_nbt(profile);
        // DefaultPlayerSkin.get(id), or getDefaultSkin (slim steve) without an id.
        let fallback = crate::skins::profile_uuid_nbt(profile)
            .or_else(|| {
                crate::skins::nbt_text(profile.get("name"))
                    .map(|name| horizon_protocol::crypto::offline_uuid(&name))
            })
            .map_or("entity/player/slim/steve", crate::tab_list::default_skin);
        // The profile's skin patch, decoded in one place with vanilla's
        // per-field drop: a bad texture or model leaves the other standing.
        let patch = crate::skins::profile_patch_nbt(profile);
        Self {
            download,
            dynamic,
            texture: patch.texture,
            slim: patch.slim,
            fallback,
        }
    }
}
/// The skull and head blocks (`SkullBlock`, `WallSkullBlock`): every
/// `*_skull` and `*_head` but the piston's head.
/// The item slots of the container `name`'s block carries, if any.
fn container_size(name: &str) -> Option<usize> {
    stock_container(name).and_then(|container| container.slots)
}
/// A vanilla shelf block: `minecraft:<wood>_shelf` for each wood type, not
/// anything ending in `_shelf`. The shared type id `minecraft:shelf` counts
/// too: a saved shelf tag carries it, and decoding reads a tag's id as the
/// factory name (as `sign_kind` accepts `minecraft:sign`).
fn is_vanilla_shelf(name: &str) -> bool {
    matches!(
        name.strip_prefix("minecraft:"),
        Some(
            "shelf"
                | "oak_shelf"
                | "spruce_shelf"
                | "birch_shelf"
                | "jungle_shelf"
                | "acacia_shelf"
                | "cherry_shelf"
                | "dark_oak_shelf"
                | "pale_oak_shelf"
                | "mangrove_shelf"
                | "bamboo_shelf"
                | "crimson_shelf"
                | "warped_shelf"
                | "poplar_shelf"
        )
    )
}
fn is_skull(name: &str) -> bool {
    name.ends_with("_skull") || (name.ends_with("_head") && name != "minecraft:piston_head")
}
/// The stock item-bearing factories. Construction and type-only capability coverage
/// share this owner; neither needs to construct a block entity to discover its slots.
enum StockItemContainer {
    Furnace(FurnaceKind),
    Crafter,
    Brewing,
    Jukebox,
    Shelf,
    Bookshelf,
    Chest(usize),
}

impl StockItemContainer {
    fn for_factory(name: &str) -> Option<Self> {
        if let Some(kind) = FurnaceKind::from_factory(name) {
            return Some(Self::Furnace(kind));
        }
        Some(match name {
            "minecraft:crafter" => Self::Crafter,
            "minecraft:brewing_stand" => Self::Brewing,
            "minecraft:jukebox" => Self::Jukebox,
            "minecraft:chiseled_bookshelf" => Self::Bookshelf,
            n if is_vanilla_shelf(n) => Self::Shelf,
            _ => Self::Chest(container_size(name)?),
        })
    }

    fn type_id(&self) -> &'static str {
        match self {
            Self::Chest(HOPPER_SLOTS) => "minecraft:hopper",
            Self::Chest(9) => "minecraft:dispenser",
            Self::Chest(_) => "minecraft:chest",
            Self::Furnace(FurnaceKind::Furnace) => "minecraft:furnace",
            Self::Furnace(FurnaceKind::BlastFurnace) => "minecraft:blast_furnace",
            Self::Furnace(FurnaceKind::Smoker) => "minecraft:smoker",
            Self::Brewing => "minecraft:brewing_stand",
            Self::Jukebox => "minecraft:jukebox",
            Self::Crafter => "minecraft:crafter",
            Self::Bookshelf => "minecraft:chiseled_bookshelf",
            Self::Shelf => "minecraft:shelf",
        }
    }

    fn build(self) -> BlockEntity {
        match self {
            Self::Furnace(kind) => BlockEntity::Furnace(Furnace {
                kind,
                items: [None, None, None],
                lit_remaining: 0,
                lit_total: 0,
                cooking_timer: 0,
                cooking_total: 0,
                speed: 1.0,
                recipes_used: HashMap::new(),
            }),
            // CrafterBlock.newBlockEntity copies the placed state's flag.
            Self::Crafter => BlockEntity::Crafter(Crafter {
                state_triggered: Some(false),
                ..Crafter::default()
            }),
            Self::Brewing => BlockEntity::Brewing(Box::new(crate::brewing::BrewingStand::new())),
            Self::Jukebox => BlockEntity::Jukebox(Jukebox::default()),
            Self::Shelf => BlockEntity::Shelf(Box::default()),
            Self::Bookshelf => BlockEntity::ChiseledBookshelf(Box::default()),
            Self::Chest(slots) => BlockEntity::Chest(vec![None; slots]),
        }
    }
}

impl Crafter {
    /// `slotCanBeDisabled`: only empty slots.
    pub fn slot_can_be_disabled(&self, slot: usize) -> bool {
        slot < 9 && self.items[slot].is_none()
    }
    /// `setSlotState`.
    pub fn set_slot_state(&mut self, slot: usize, enabled: bool) {
        if self.slot_can_be_disabled(slot) {
            self.disabled[slot] = !enabled;
        }
    }
    /// `getRedstoneSignal`: filled or disabled slots.
    pub fn redstone_signal(&self) -> i32 {
        (0..9)
            .filter(|&i| self.items[i].is_some() || self.disabled[i])
            .count() as i32
    }
    /// `canPlaceItem`: a hopper fills the smallest stacks first.
    pub fn can_place(&self, slot: usize, _stack: &ItemStack, max_stack: u32) -> bool {
        if slot >= 9 || self.disabled[slot] {
            return false;
        }
        let Some(current) = &self.items[slot] else {
            return true;
        };
        if current.count >= max_stack {
            return false;
        }
        !(slot + 1..9).any(|i| {
            !self.disabled[i]
                && match &self.items[i] {
                    None => true,
                    Some(other) => {
                        other.count < current.count && other.same_item_same_components(current)
                    }
                }
        })
    }
}
impl BlockEntity {
    /// Its saved stacks as the game that owns `prototypes` takes them in
    /// (`ItemStack.CODEC`, `applyPatch`): each slot, record, book, brushed item and a
    /// vault's key, display and ejections, through `item_data::clean_stack`. A mod's
    /// slots are written only when one changes, so an unchanged entity keeps its
    /// revision. True when a stack changed.
    pub fn clean_stacks(&mut self, prototypes: &horizon_items::item_data::ItemPrototypes) -> bool {
        fn clean<'a>(
            stacks: impl IntoIterator<Item = &'a mut Option<ItemStack>>,
            prototypes: &horizon_items::item_data::ItemPrototypes,
        ) -> bool {
            horizon_items::item_data::clean_stacks(stacks.into_iter().flatten(), prototypes)
        }
        match self {
            BlockEntity::Chest(items) => clean(items, prototypes),
            BlockEntity::Furnace(f) => clean(&mut f.items, prototypes),
            BlockEntity::Brewing(b) => clean(&mut b.items, prototypes),
            BlockEntity::Jukebox(j) => clean(&mut j.items, prototypes),
            BlockEntity::Lectern(l) => clean([&mut l.book], prototypes),
            BlockEntity::Crafter(c) => clean(&mut c.items, prototypes),
            BlockEntity::Campfire(c) => clean(&mut c.items, prototypes),
            BlockEntity::Brushable(b) => clean([&mut b.item], prototypes),
            BlockEntity::Shelf(s) => clean(&mut s.items, prototypes),
            BlockEntity::ChiseledBookshelf(b) => clean(&mut b.items, prototypes),
            BlockEntity::Vault(v) => {
                let ejected =
                    horizon_items::item_data::clean_stacks(&mut v.items_to_eject, prototypes);
                clean([&mut v.config.key_item, &mut v.display_item], prototypes) | ejected
            }
            BlockEntity::Mod(m) => {
                let mut items = m.items.clone();
                let changed = clean(&mut items, prototypes);
                if changed {
                    m.items = items;
                }
                changed
            }
            _ => false,
        }
    }

    /// Whether the stock factory gives this block item slots. Shares the factory's
    /// classifier without constructing an entity or consulting a world instance.
    pub fn has_builtin_item_container(name: &str) -> bool {
        StockItemContainer::for_factory(name).is_some()
    }

    /// The item-bearing stock factory's entity identity, before the block-specific
    /// save identity overrides (a trapped chest, barrel, dropper or shulker box).
    pub fn builtin_item_container_type(name: &str) -> Option<&'static str> {
        StockItemContainer::for_factory(name).map(|container| container.type_id())
    }

    pub fn for_block(name: &str) -> Option<Self> {
        let factory = crate::block_entity_types::factory_block(name);
        if crate::block_entity_types::factory_valid(name) == Some(false) {
            return None;
        }
        Self::for_factory(factory)
    }

    /// `BlockEntity.<init>(pos, state)`: applies a block-state `mode` property
    /// that a block entity's constructor reads from the placed `BlockState`
    /// (`StructureBlock.MODE`).
    pub fn apply_state_mode(&mut self, mode: Option<&str>) {
        if let Self::StructureBlock(b) = self
            && let Some(mode) =
                mode.and_then(crate::structure_block::StructureMode::of_serialized_name)
        {
            b.mode = mode;
        }
    }

    fn for_factory(name: &str) -> Option<Self> {
        if let Some(hanging) = crate::signs::sign_kind(name) {
            return Some(Self::Sign(crate::signs::SignData {
                hanging,
                ..Default::default()
            }));
        }
        if let Some(container) = StockItemContainer::for_factory(name) {
            return Some(container.build());
        }
        if matches!(
            name,
            "minecraft:suspicious_sand"
                | "minecraft:suspicious_gravel"
                | "minecraft:brushable_block"
        ) {
            return Some(Self::Brushable(Box::default()));
        }
        if name == "minecraft:creaking_heart" {
            return Some(Self::CreakingHeart(Box::default()));
        }
        if name == "minecraft:spawner" {
            return Some(Self::Spawner(Box::default()));
        }
        if name == "minecraft:trial_spawner" {
            return Some(Self::TrialSpawner(Box::default()));
        }
        if name == "minecraft:vault" {
            return Some(Self::Vault(Box::default()));
        }
        if name == "minecraft:beehive" || name == "minecraft:bee_nest" {
            return Some(Self::Beehive(Box::default()));
        }
        if name == "minecraft:lectern" {
            return Some(Self::Lectern(Lectern::default()));
        }
        if crate::command_block::Mode::of_block(name).is_some() {
            // CommandBlock.newBlockEntity: setAutomatic(this.automatic).
            return Some(Self::CommandBlock(Box::new(
                crate::command_block::CommandBlock {
                    auto: crate::command_block::automatic_block(name),
                    ..Default::default()
                },
            )));
        }
        if let Some(sculk) = crate::sculk::SculkEntity::for_block(name) {
            return Some(Self::Sculk(Box::new(sculk)));
        }
        if name.ends_with("_banner") {
            return Some(Self::Banner(Banner::default()));
        }
        if is_skull(name) {
            return Some(Self::Skull(Skull::default()));
        }
        if name == "minecraft:end_gateway" {
            return Some(Self::EndGateway(EndGateway::default()));
        }
        if name == "minecraft:bell" {
            return Some(Self::Bell);
        }
        if name == "minecraft:conduit" {
            return Some(Self::Conduit(None));
        }
        if name == "minecraft:enchanting_table" {
            return Some(Self::EnchantingTable);
        }
        if name == "minecraft:daylight_detector" {
            return Some(Self::DaylightDetector);
        }
        if name == "minecraft:end_portal" {
            // EndPortalBlock.newBlockEntity: no data, only identity.
            return Some(Self::EndPortal);
        }
        if name.ends_with("copper_golem_statue") {
            return Some(Self::CopperGolemStatue(Default::default()));
        }
        if name == "minecraft:beacon" {
            return Some(Self::Beacon(Box::new(Beacon {
                last_check_y: i32::MIN / 2,
                ..Default::default()
            })));
        }
        if name == "minecraft:campfire" || name == "minecraft:soul_campfire" {
            return Some(Self::Campfire(Box::default()));
        }
        if name == "minecraft:structure_block" {
            // The entity's mode is the state's (`StructureBlock.MODE`); the block's
            // state is not known here, so a new one starts in its default, LOAD
            // (`StructureBlock.<init>`).
            return Some(Self::StructureBlock(Box::new(
                crate::structure_block::StructureBlock::new(
                    crate::structure_block::StructureMode::Load,
                ),
            )));
        }
        if name == "minecraft:test_block" {
            // The mode is the state's, which is not known here.
            return Some(Self::TestBlock(Box::new(
                crate::test_block::TestBlock::new(crate::test_block::TestBlockMode::Fail),
            )));
        }
        if name == "minecraft:test_instance_block" {
            return Some(Self::TestInstanceBlock(Box::default()));
        }
        if name == "minecraft:jigsaw" {
            return Some(Self::JigsawBlock(Box::default()));
        }
        if name == "minecraft:potent_sulfur" {
            return Some(Self::PotentSulfur(PotentSulfur::default()));
        }
        None
    }
    /// `BlockEntity.isValidBlockState`: whether this kind of entity belongs
    /// under `name`'s block — vanilla keeps a set block's existing entity
    /// only when its type is in the block's set, and drops it for the
    /// block's own otherwise. Each kind fits the blocks `for_block` maps to
    /// it (a furnace is its kind's, a sign only its standing or hanging
    /// kind); native types use the accepted declaration's valid blocks.
    pub fn fits(&self, name: &str) -> bool {
        if crate::block_entity_types::additional_valid(name, self.id())
            || (!name.starts_with("minecraft:")
                && crate::block_entity_types::valid(name, self.id()) == Some(true))
        {
            return true;
        }
        let factory = crate::block_entity_types::factory_block(name);
        if factory != name {
            return crate::block_entity_types::factory_valid(name) == Some(true)
                && self.fits(factory);
        }
        match self {
            Self::Chest(items) => container_size(name) == Some(items.len()),
            Self::Furnace(f) => FurnaceKind::from_block(name) == Some(f.kind),
            Self::Sign(s) => crate::signs::sign_kind(name) == Some(s.hanging),
            Self::Sculk(s) => {
                crate::sculk::SculkEntity::for_block(name).is_some_and(|n| n.id() == s.id())
            }
            Self::CommandBlock(_) => crate::command_block::Mode::of_block(name).is_some(),
            Self::Skull(_) => is_skull(name),
            Self::Banner(_) => name.ends_with("_banner"),
            Self::CopperGolemStatue(_) => name.ends_with("copper_golem_statue"),
            Self::Shelf(_) => is_vanilla_shelf(name),
            Self::Mod(m) => crate::block_entity_types::type_for(name) == Some(m.id()),
            Self::Beehive(_) => matches!(name, "minecraft:beehive" | "minecraft:bee_nest"),
            Self::Campfire(_) => {
                matches!(name, "minecraft:campfire" | "minecraft:soul_campfire")
            }
            Self::Brushable(_) => matches!(
                name,
                "minecraft:suspicious_sand"
                    | "minecraft:suspicious_gravel"
                    | "minecraft:brushable_block"
            ),
            Self::Brewing(_) => name == "minecraft:brewing_stand",
            Self::Beacon(_) => name == "minecraft:beacon",
            Self::Jukebox(_) => name == "minecraft:jukebox",
            Self::Lectern(_) => name == "minecraft:lectern",
            Self::CreakingHeart(_) => name == "minecraft:creaking_heart",
            Self::Spawner(_) => name == "minecraft:spawner",
            Self::TrialSpawner(_) => name == "minecraft:trial_spawner",
            Self::Vault(_) => name == "minecraft:vault",
            Self::Crafter(_) => name == "minecraft:crafter",
            Self::EndGateway(_) => name == "minecraft:end_gateway",
            Self::DaylightDetector => name == "minecraft:daylight_detector",
            Self::Bell => name == "minecraft:bell",
            Self::Conduit(_) => name == "minecraft:conduit",
            Self::EndPortal => name == "minecraft:end_portal",
            Self::EnchantingTable => name == "minecraft:enchanting_table",
            Self::StructureBlock(_) => name == "minecraft:structure_block",
            Self::TestBlock(_) => name == "minecraft:test_block",
            Self::TestInstanceBlock(_) => name == "minecraft:test_instance_block",
            Self::JigsawBlock(_) => name == "minecraft:jigsaw",
            Self::PotentSulfur(_) => name == "minecraft:potent_sulfur",
            Self::ChiseledBookshelf(_) => name == "minecraft:chiseled_bookshelf",
        }
    }
    pub fn id(&self) -> &str {
        match self {
            Self::Chest(items) => StockItemContainer::Chest(items.len()).type_id(),
            Self::Furnace(f) => StockItemContainer::Furnace(f.kind).type_id(),
            Self::Brewing(_) => StockItemContainer::Brewing.type_id(),
            Self::Sign(s) => s.id(),
            Self::Jukebox(_) => StockItemContainer::Jukebox.type_id(),
            Self::Beacon(_) => "minecraft:beacon",
            Self::Lectern(_) => "minecraft:lectern",
            Self::Sculk(s) => s.id(),
            Self::Banner(_) => "minecraft:banner",
            Self::CopperGolemStatue(_) => "minecraft:copper_golem_statue",
            Self::Crafter(_) => StockItemContainer::Crafter.type_id(),
            Self::CreakingHeart(_) => "minecraft:creaking_heart",
            Self::Spawner(_) => "minecraft:mob_spawner",
            Self::TrialSpawner(_) => "minecraft:trial_spawner",
            Self::Vault(_) => "minecraft:vault",
            Self::Beehive(_) => "minecraft:beehive",
            Self::CommandBlock(_) => "minecraft:command_block",
            Self::Skull(_) => "minecraft:skull",
            Self::EndGateway(_) => "minecraft:end_gateway",
            Self::DaylightDetector => "minecraft:daylight_detector",
            Self::Bell => "minecraft:bell",
            Self::Conduit(_) => "minecraft:conduit",
            Self::EndPortal => "minecraft:end_portal",
            Self::EnchantingTable => "minecraft:enchanting_table",
            Self::Brushable(_) => "minecraft:brushable_block",
            Self::Campfire(_) => "minecraft:campfire",
            Self::ChiseledBookshelf(_) => StockItemContainer::Bookshelf.type_id(),
            Self::Shelf(_) => StockItemContainer::Shelf.type_id(),
            Self::Mod(m) => m.id(),
            Self::PotentSulfur(_) => "minecraft:potent_sulfur",
            Self::StructureBlock(_) => "minecraft:structure_block",
            Self::JigsawBlock(_) => "minecraft:jigsaw",
            Self::TestBlock(_) => "minecraft:test_block",
            Self::TestInstanceBlock(_) => "minecraft:test_instance_block",
        }
    }
    pub fn contents(&self) -> Vec<ItemStack> {
        match self {
            Self::Chest(items) => items.iter().flatten().cloned().collect(),
            Self::Furnace(f) => f.items.iter().flatten().cloned().collect(),
            Self::Brewing(b) => b.items.iter().flatten().cloned().collect(),
            Self::Sign(_) => Vec::new(),
            Self::Jukebox(j) => j.items.iter().flatten().cloned().collect(),
            Self::Beacon(_)
            | Self::CreakingHeart(_)
            | Self::Spawner(_)
            | Self::TrialSpawner(_)
            | Self::Vault(_)
            | Self::Beehive(_)
            | Self::CommandBlock(_)
            | Self::EndGateway(_)
            | Self::Skull(_)
            | Self::PotentSulfur(_)
            | Self::StructureBlock(_)
            | Self::JigsawBlock(_)
            | Self::TestBlock(_)
            | Self::TestInstanceBlock(_)
            | Self::DaylightDetector
            | Self::Bell
            | Self::Conduit(_)
            | Self::EndPortal
            | Self::EnchantingTable
            | Self::Brushable(_) => Vec::new(),
            Self::Mod(m) => m.items.iter().flatten().cloned().collect(),
            Self::Lectern(l) => l.book.iter().cloned().collect(),
            Self::Sculk(_) => Vec::new(),
            Self::Banner(_) | Self::CopperGolemStatue(_) => Vec::new(),
            Self::Crafter(c) => c.items.iter().flatten().cloned().collect(),
            Self::Campfire(c) => c.items.iter().flatten().cloned().collect(),
            Self::ChiseledBookshelf(b) => b.items.iter().flatten().cloned().collect(),
            Self::Shelf(b) => b.items.iter().flatten().cloned().collect(),
        }
    }
    pub fn slots(&self) -> &[Option<ItemStack>] {
        match self {
            Self::Chest(items) => items,
            Self::Furnace(f) => &f.items,
            Self::Brewing(b) => &b.items,
            Self::Sign(_)
            | Self::Beacon(_)
            | Self::Lectern(_)
            | Self::Sculk(_)
            | Self::Banner(_)
            | Self::CopperGolemStatue(_)
            | Self::EndGateway(_)
            | Self::Skull(_)
            | Self::PotentSulfur(_)
            | Self::StructureBlock(_)
            | Self::JigsawBlock(_)
            | Self::TestBlock(_)
            | Self::TestInstanceBlock(_)
            | Self::DaylightDetector
            | Self::Bell
            | Self::Conduit(_)
            | Self::EndPortal
            | Self::EnchantingTable
            | Self::Brushable(_) => &[],
            Self::Jukebox(j) => &j.items,
            Self::Crafter(c) => &c.items,
            Self::ChiseledBookshelf(b) => &b.items,
            Self::Shelf(b) => &b.items,
            Self::Mod(m) => &m.items,
            Self::CreakingHeart(_)
            | Self::Spawner(_)
            | Self::TrialSpawner(_)
            | Self::Vault(_)
            | Self::Beehive(_)
            | Self::CommandBlock(_)
            // Not a Container (only Clearable): hoppers don't reach in.
            | Self::Campfire(_) => &[],
        }
    }
    pub fn slots_mut(&mut self) -> &mut [Option<ItemStack>] {
        match self {
            Self::Chest(items) => items,
            Self::Furnace(f) => &mut f.items,
            Self::Brewing(b) => &mut b.items,
            Self::Sign(_)
            | Self::Beacon(_)
            | Self::Lectern(_)
            | Self::Sculk(_)
            | Self::Banner(_)
            | Self::CopperGolemStatue(_)
            | Self::EndGateway(_)
            | Self::Skull(_)
            | Self::PotentSulfur(_)
            | Self::StructureBlock(_)
            | Self::JigsawBlock(_)
            | Self::TestBlock(_)
            | Self::TestInstanceBlock(_)
            | Self::DaylightDetector
            | Self::Bell
            | Self::Conduit(_)
            | Self::EndPortal
            | Self::EnchantingTable
            | Self::Brushable(_) => &mut [],
            Self::Jukebox(j) => &mut j.items,
            Self::Crafter(c) => &mut c.items,
            Self::ChiseledBookshelf(b) => &mut b.items,
            Self::Shelf(b) => &mut b.items,
            Self::Mod(m) => &mut m.items,
            Self::CreakingHeart(_)
            | Self::Spawner(_)
            | Self::TrialSpawner(_)
            | Self::Vault(_)
            | Self::Beehive(_)
            | Self::CommandBlock(_)
            | Self::Campfire(_) => &mut [],
        }
    }
}
pub use crate::providers::Providers;

/// A `ChestBlock`, which `ChestBlock.combine` can join into a double chest:
/// chests, trapped chests and copper chests in every weathering state, waxed
/// or not (`CopperChestBlock` extends `ChestBlock`). Ender chests are
/// `EnderChestBlock`s and always single.
pub fn is_chest_block(name: &str) -> bool {
    stock_container(name).is_some_and(|container| container.chest_pairing)
}

/// A `ShulkerBoxBlock`: shulker boxes of every colour, or a block templated
/// on one.
pub fn is_shulker_block(name: &str) -> bool {
    stock_container(name).is_some_and(|container| container.shulker_box)
}

/// Whether the block `name` holds a `ShulkerBoxBlockEntity`: its entity
/// identity is a shulker box's, which a content block answers with its
/// template's unless its declared type opts out.
pub fn is_shulker_box_block(name: &str) -> bool {
    crate::block_entity_types::factory_valid(name) != Some(false) && is_shulker_block(name)
}

/// The `Items.SHULKER_BOX` and `Items.DYED_SHULKER_BOX` items: vanilla's own
/// shulker box ids, which alone get `ShulkerBoxDispenseBehavior`. A content
/// mod's shulker box item is not one of them, so a dispenser throws it like any
/// other item.
pub fn is_vanilla_shulker_box_item(item: &str) -> bool {
    item.strip_prefix("minecraft:")
        .is_some_and(StockContainer::is_shulker_path)
}

/// A chest block's name with its `type` and `facing` properties.
#[derive(Clone, Copy, Debug)]
pub struct ChestHalf<'a> {
    pub block: &'a str,
    pub kind: &'a str,
    pub facing: &'a str,
}

impl ChestHalf<'_> {
    /// `ChestBlock.getConnectedDirection` as an (x, z) step to the other
    /// half: clockwise from the facing for a left half, counter-clockwise for
    /// a right one. None for a single chest.
    pub fn connected_step(&self) -> Option<(i32, i32)> {
        let step = |facing: &str| match facing {
            "north" => Some((0, -1)),
            "south" => Some((0, 1)),
            "west" => Some((-1, 0)),
            "east" => Some((1, 0)),
            _ => None,
        };
        let (x, z) = step(self.facing)?;
        // Turning clockwise seen from above takes (x, z) to (-z, x).
        match self.kind {
            "left" => Some((-z, x)),
            "right" => Some((z, -x)),
            _ => None,
        }
    }

    /// `DoubleBlockCombiner.combineWithNeigbour` as `ChestBlock.combine` calls
    /// it: `other`, the block in this half's connected direction, is its other
    /// half when it is the same block, a half of the other side and faces the
    /// same way. Copper chests in different weathering states never join
    /// (`CopperChestBlock` keeps both halves in one state instead).
    pub fn pairs_with(&self, other: &ChestHalf) -> bool {
        is_chest_block(self.block)
            && self.kind != "single"
            && other.block == self.block
            && other.kind != "single"
            && other.kind != self.kind
            && other.facing == self.facing
    }
}

/// `AbstractFurnaceBlockEntity.createExperience`: `count * experience`, floored, and one
/// more with the chance of what is left over (a level random draw only when there is some).
pub fn create_experience(
    count: u32,
    experience: f32,
    random: &mut impl horizon_core::random::RandomSource,
) -> u32 {
    let total = count as f32 * experience;
    let whole = total.floor();
    let fraction = total - whole;
    let mut xp = whole.max(0.0) as u32;
    if fraction != 0.0 && random.next_float() < fraction {
        xp += 1;
    }
    xp
}

/// The `MenuType` the block entity of a one-block storage container opens
/// (`createMenu`): `ChestMenu.threeRows` for chests, trapped and copper chests
/// and barrels, `ShulkerBoxMenu` for shulker boxes of any colour (its
/// `ShulkerBoxSlot`s refuse shulker boxes), `DispenserMenu` for dispensers
/// and droppers, `HopperMenu` for hoppers. None for other blocks.
pub fn block_menu_type(block: &str) -> Option<&'static str> {
    stock_container(block).and_then(|container| container.menu_type)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod cooldown_negative_tests;
