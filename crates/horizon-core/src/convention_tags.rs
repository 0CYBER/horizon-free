//! Shared convention names and their lowest-priority tag entries. Bare entries
//! name vanilla registry keys; families use tag references, not flattened lists,
//! so an override of a material also changes the family it belongs to.

/// One built-in tag and its ordered entries, before resource files are read.
pub type DefaultTag = (&'static str, &'static [&'static str]);

// A mod can borrow a typed name directly for Tags::key. Do not allocate an
// Identifier (or intern a host TagKey) for names a mod never requests.
macro_rules! group {
    ($($name:ident: $id:expr => [$($value:expr),*],)*) => {
        $(
            #[doc = concat!("`", $id, "`.")]
            pub static $name: std::sync::LazyLock<crate::identifier::Identifier> =
                std::sync::LazyLock::new(|| crate::identifier::Identifier::parse($id).unwrap());
        )*
        pub(crate) const DEFAULTS: &[super::DefaultTag] = &[$(($id, &[$($value),*]),)*];
    };
}

/// Names shared by the block and item registries.
pub mod block_items {
    group! {
        ORES: "c:ores" => ["#c:ores/coal", "#c:ores/copper", "#c:ores/diamond", "#c:ores/emerald", "#c:ores/gold", "#c:ores/iron", "#c:ores/lapis", "#c:ores/quartz", "#c:ores/redstone", "#c:ores/netherite_scrap"],
        ORES_COAL: "c:ores/coal" => ["coal_ore", "deepslate_coal_ore"],
        ORES_COPPER: "c:ores/copper" => ["copper_ore", "deepslate_copper_ore"],
        ORES_DIAMOND: "c:ores/diamond" => ["diamond_ore", "deepslate_diamond_ore"],
        ORES_EMERALD: "c:ores/emerald" => ["emerald_ore", "deepslate_emerald_ore"],
        ORES_GOLD: "c:ores/gold" => ["gold_ore", "deepslate_gold_ore", "nether_gold_ore"],
        ORES_IRON: "c:ores/iron" => ["iron_ore", "deepslate_iron_ore"],
        ORES_LAPIS: "c:ores/lapis" => ["lapis_ore", "deepslate_lapis_ore"],
        ORES_QUARTZ: "c:ores/quartz" => ["nether_quartz_ore"],
        ORES_REDSTONE: "c:ores/redstone" => ["redstone_ore", "deepslate_redstone_ore"],
        ORES_NETHERITE_SCRAP: "c:ores/netherite_scrap" => ["ancient_debris"],
        ORES_IN_GROUND_STONE: "c:ores_in_ground/stone" => ["coal_ore", "copper_ore", "diamond_ore", "emerald_ore", "gold_ore", "iron_ore", "lapis_ore", "redstone_ore"],
        ORES_IN_GROUND_DEEPSLATE: "c:ores_in_ground/deepslate" => ["deepslate_coal_ore", "deepslate_copper_ore", "deepslate_diamond_ore", "deepslate_emerald_ore", "deepslate_gold_ore", "deepslate_iron_ore", "deepslate_lapis_ore", "deepslate_redstone_ore"],
        ORES_IN_GROUND_NETHERRACK: "c:ores_in_ground/netherrack" => ["nether_gold_ore", "nether_quartz_ore"],
        ORE_BEARING_GROUND_STONE: "c:ore_bearing_ground/stone" => ["stone"],
        ORE_BEARING_GROUND_DEEPSLATE: "c:ore_bearing_ground/deepslate" => ["deepslate"],
        ORE_BEARING_GROUND_NETHERRACK: "c:ore_bearing_ground/netherrack" => ["netherrack"],
        STORAGE_BLOCKS: "c:storage_blocks" => ["#c:storage_blocks/amethyst", "#c:storage_blocks/bone_meal", "#c:storage_blocks/coal", "#c:storage_blocks/copper", "#c:storage_blocks/diamond", "#c:storage_blocks/dried_kelp", "#c:storage_blocks/emerald", "#c:storage_blocks/gold", "#c:storage_blocks/iron", "#c:storage_blocks/lapis", "#c:storage_blocks/netherite", "#c:storage_blocks/quartz", "#c:storage_blocks/raw_copper", "#c:storage_blocks/raw_gold", "#c:storage_blocks/raw_iron", "#c:storage_blocks/redstone", "#c:storage_blocks/slime", "#c:storage_blocks/wheat"],
        STORAGE_BLOCKS_AMETHYST: "c:storage_blocks/amethyst" => ["amethyst_block"],
        STORAGE_BLOCKS_BONE_MEAL: "c:storage_blocks/bone_meal" => ["bone_block"],
        STORAGE_BLOCKS_COAL: "c:storage_blocks/coal" => ["coal_block"],
        STORAGE_BLOCKS_COPPER: "c:storage_blocks/copper" => ["copper_block"],
        STORAGE_BLOCKS_DIAMOND: "c:storage_blocks/diamond" => ["diamond_block"],
        STORAGE_BLOCKS_DRIED_KELP: "c:storage_blocks/dried_kelp" => ["dried_kelp_block"],
        STORAGE_BLOCKS_EMERALD: "c:storage_blocks/emerald" => ["emerald_block"],
        STORAGE_BLOCKS_GOLD: "c:storage_blocks/gold" => ["gold_block"],
        STORAGE_BLOCKS_IRON: "c:storage_blocks/iron" => ["iron_block"],
        STORAGE_BLOCKS_LAPIS: "c:storage_blocks/lapis" => ["lapis_block"],
        STORAGE_BLOCKS_NETHERITE: "c:storage_blocks/netherite" => ["netherite_block"],
        STORAGE_BLOCKS_QUARTZ: "c:storage_blocks/quartz" => ["quartz_block"],
        STORAGE_BLOCKS_RAW_COPPER: "c:storage_blocks/raw_copper" => ["raw_copper_block"],
        STORAGE_BLOCKS_RAW_GOLD: "c:storage_blocks/raw_gold" => ["raw_gold_block"],
        STORAGE_BLOCKS_RAW_IRON: "c:storage_blocks/raw_iron" => ["raw_iron_block"],
        STORAGE_BLOCKS_REDSTONE: "c:storage_blocks/redstone" => ["redstone_block"],
        STORAGE_BLOCKS_SLIME: "c:storage_blocks/slime" => ["slime_block"],
        STORAGE_BLOCKS_WHEAT: "c:storage_blocks/wheat" => ["hay_block"],
        BARRELS: "c:barrels" => ["#c:barrels/wooden"],
        BARRELS_WOODEN: "c:barrels/wooden" => ["barrel"],
        CHESTS: "c:chests" => ["#c:chests/wooden", "#c:chests/trapped", "#c:chests/ender"],
        CHESTS_WOODEN: "c:chests/wooden" => ["chest", "trapped_chest"],
        CHESTS_TRAPPED: "c:chests/trapped" => ["trapped_chest"],
        CHESTS_ENDER: "c:chests/ender" => ["ender_chest"],
        CHAINS: "c:chains" => ["iron_chain", "copper_chain", "exposed_copper_chain", "weathered_copper_chain", "oxidized_copper_chain", "waxed_copper_chain", "waxed_exposed_copper_chain", "waxed_weathered_copper_chain", "waxed_oxidized_copper_chain"],
        COBBLESTONES: "c:cobblestones" => ["#c:cobblestones/normal", "#c:cobblestones/mossy", "#c:cobblestones/infested", "#c:cobblestones/deepslate"],
        COBBLESTONES_NORMAL: "c:cobblestones/normal" => ["cobblestone"],
        COBBLESTONES_MOSSY: "c:cobblestones/mossy" => ["mossy_cobblestone"],
        COBBLESTONES_INFESTED: "c:cobblestones/infested" => ["infested_cobblestone"],
        COBBLESTONES_DEEPSLATE: "c:cobblestones/deepslate" => ["cobbled_deepslate"],
        STONES: "c:stones" => ["stone", "granite", "diorite", "andesite", "deepslate", "tuff"],
        OBSIDIANS: "c:obsidians" => ["#c:obsidians/normal", "#c:obsidians/crying"],
        OBSIDIANS_NORMAL: "c:obsidians/normal" => ["obsidian"],
        OBSIDIANS_CRYING: "c:obsidians/crying" => ["crying_obsidian"],
        SANDS: "c:sands" => ["#c:sands/colorless", "#c:sands/red"],
        SANDS_COLORLESS: "c:sands/colorless" => ["sand"],
        SANDS_RED: "c:sands/red" => ["red_sand"],
        GRAVELS: "c:gravels" => ["gravel"],
        NETHERRACKS: "c:netherracks" => ["netherrack"],
        END_STONES: "c:end_stones" => ["end_stone"],
        MUSHROOMS: "c:mushrooms" => ["brown_mushroom", "red_mushroom"],
        PUMPKINS: "c:pumpkins" => ["#c:pumpkins/normal", "#c:pumpkins/carved", "#c:pumpkins/jack_o_lanterns"],
        PUMPKINS_NORMAL: "c:pumpkins/normal" => ["pumpkin"],
        PUMPKINS_CARVED: "c:pumpkins/carved" => ["carved_pumpkin"],
        PUMPKINS_JACK_O_LANTERNS: "c:pumpkins/jack_o_lanterns" => ["jack_o_lantern"],
        VILLAGER_JOB_SITES: "c:villager_job_sites" => ["blast_furnace", "smoker", "cartography_table", "brewing_stand", "composter", "barrel", "fletching_table", "cauldron", "lectern", "stonecutter", "loom", "smithing_table", "grindstone"],
        BOOKSHELVES: "c:bookshelves" => ["bookshelf"],
        BUDDING_BLOCKS: "c:budding_blocks" => ["budding_amethyst"],
        BUDS: "c:buds" => ["small_amethyst_bud", "medium_amethyst_bud", "large_amethyst_bud"],
        CLUSTERS: "c:clusters" => ["amethyst_cluster"],
        GLAZED_TERRACOTTAS: "c:glazed_terracottas" => ["#minecraft:glazed_terracotta"],
        GLASS_BLOCKS: "c:glass_blocks" => ["#c:glass_blocks/colorless", "#c:glass_blocks/cheap", "#c:glass_blocks/tinted"],
        GLASS_BLOCKS_COLORLESS: "c:glass_blocks/colorless" => ["glass"],
        GLASS_BLOCKS_TINTED: "c:glass_blocks/tinted" => ["tinted_glass"],
        GLASS_PANES_COLORLESS: "c:glass_panes/colorless" => ["glass_pane"],
    }
}

/// Convention names specific to items.
pub mod item {
    group! {
        INGOTS: "c:ingots" => ["#c:ingots/copper", "#c:ingots/gold", "#c:ingots/iron", "#c:ingots/netherite"],
        INGOTS_COPPER: "c:ingots/copper" => ["copper_ingot"],
        INGOTS_GOLD: "c:ingots/gold" => ["gold_ingot"],
        INGOTS_IRON: "c:ingots/iron" => ["iron_ingot"],
        INGOTS_NETHERITE: "c:ingots/netherite" => ["netherite_ingot"],
        NUGGETS: "c:nuggets" => ["#c:nuggets/copper", "#c:nuggets/gold", "#c:nuggets/iron"],
        NUGGETS_COPPER: "c:nuggets/copper" => ["copper_nugget"],
        NUGGETS_GOLD: "c:nuggets/gold" => ["gold_nugget"],
        NUGGETS_IRON: "c:nuggets/iron" => ["iron_nugget"],
        RAW_MATERIALS: "c:raw_materials" => ["#c:raw_materials/copper", "#c:raw_materials/gold", "#c:raw_materials/iron"],
        RAW_MATERIALS_COPPER: "c:raw_materials/copper" => ["raw_copper"],
        RAW_MATERIALS_GOLD: "c:raw_materials/gold" => ["raw_gold"],
        RAW_MATERIALS_IRON: "c:raw_materials/iron" => ["raw_iron"],
        GEMS: "c:gems" => ["#c:gems/amethyst", "#c:gems/diamond", "#c:gems/emerald", "#c:gems/lapis", "#c:gems/prismarine", "#c:gems/quartz"],
        GEMS_AMETHYST: "c:gems/amethyst" => ["amethyst_shard"],
        GEMS_DIAMOND: "c:gems/diamond" => ["diamond"],
        GEMS_EMERALD: "c:gems/emerald" => ["emerald"],
        GEMS_LAPIS: "c:gems/lapis" => ["lapis_lazuli"],
        GEMS_PRISMARINE: "c:gems/prismarine" => ["prismarine_crystals"],
        GEMS_QUARTZ: "c:gems/quartz" => ["quartz"],
        DUSTS: "c:dusts" => ["#c:dusts/glowstone", "#c:dusts/redstone"],
        DUSTS_GLOWSTONE: "c:dusts/glowstone" => ["glowstone_dust"],
        DUSTS_REDSTONE: "c:dusts/redstone" => ["redstone"],
        RODS: "c:rods" => ["#c:rods/wooden", "#c:rods/blaze", "#c:rods/breeze"],
        RODS_WOODEN: "c:rods/wooden" => ["stick"],
        RODS_BLAZE: "c:rods/blaze" => ["blaze_rod"],
        RODS_BREEZE: "c:rods/breeze" => ["breeze_rod"],
        BRICKS: "c:bricks" => ["#c:bricks/normal", "#c:bricks/nether"],
        BRICKS_NORMAL: "c:bricks/normal" => ["brick"],
        BRICKS_NETHER: "c:bricks/nether" => ["nether_brick"],
        BONES: "c:bones" => ["bone"],
        EGGS: "c:eggs" => ["egg", "blue_egg", "brown_egg"],
        ENDER_PEARLS: "c:ender_pearls" => ["ender_pearl"],
        FEATHERS: "c:feathers" => ["feather"],
        GUNPOWDERS: "c:gunpowders" => ["gunpowder"],
        LEATHERS: "c:leathers" => ["leather"],
        SLIME_BALLS: "c:slime_balls" => ["slime_ball"],
        STRINGS: "c:strings" => ["string"],
        ENCHANTING_FUELS: "neoforge:enchanting_fuels" => ["#c:gems/lapis"],
        BUCKETS: "c:buckets" => ["#c:buckets/empty", "#c:buckets/water", "#c:buckets/lava", "#c:buckets/milk", "#c:buckets/powder_snow", "#c:buckets/entity_water"],
        BUCKETS_EMPTY: "c:buckets/empty" => ["bucket"],
        BUCKETS_WATER: "c:buckets/water" => ["water_bucket"],
        BUCKETS_LAVA: "c:buckets/lava" => ["lava_bucket"],
        BUCKETS_MILK: "c:buckets/milk" => ["milk_bucket"],
        BUCKETS_POWDER_SNOW: "c:buckets/powder_snow" => ["powder_snow_bucket"],
        BUCKETS_ENTITY_WATER: "c:buckets/entity_water" => ["axolotl_bucket", "cod_bucket", "pufferfish_bucket", "salmon_bucket", "tadpole_bucket", "tropical_fish_bucket"],
        CROPS: "c:crops" => ["#c:crops/beetroot", "#c:crops/carrot", "#c:crops/nether_wart", "#c:crops/potato", "#c:crops/wheat"],
        CROPS_BEETROOT: "c:crops/beetroot" => ["beetroot"],
        CROPS_CARROT: "c:crops/carrot" => ["carrot"],
        CROPS_NETHER_WART: "c:crops/nether_wart" => ["nether_wart"],
        CROPS_POTATO: "c:crops/potato" => ["potato"],
        CROPS_WHEAT: "c:crops/wheat" => ["wheat"],
        SEEDS: "c:seeds" => ["#c:seeds/beetroot", "#c:seeds/melon", "#c:seeds/pumpkin", "#c:seeds/wheat", "#c:seeds/torchflower", "#c:seeds/pitcher_plant"],
        SEEDS_BEETROOT: "c:seeds/beetroot" => ["beetroot_seeds"],
        SEEDS_MELON: "c:seeds/melon" => ["melon_seeds"],
        SEEDS_PUMPKIN: "c:seeds/pumpkin" => ["pumpkin_seeds"],
        SEEDS_WHEAT: "c:seeds/wheat" => ["wheat_seeds"],
        SEEDS_TORCHFLOWER: "c:seeds/torchflower" => ["torchflower_seeds"],
        SEEDS_PITCHER_PLANT: "c:seeds/pitcher_plant" => ["pitcher_pod"],
        FOODS_FRUIT: "c:foods/fruit" => ["apple", "melon_slice", "chorus_fruit", "#c:foods/berry"],
        FOODS_BERRY: "c:foods/berry" => ["sweet_berries", "glow_berries"],
        FOODS_VEGETABLE: "c:foods/vegetable" => ["carrot", "potato", "beetroot"],
        FOODS_RAW_MEAT: "c:foods/raw_meat" => ["beef", "chicken", "mutton", "porkchop", "rabbit"],
        FOODS_COOKED_MEAT: "c:foods/cooked_meat" => ["cooked_beef", "cooked_chicken", "cooked_mutton", "cooked_porkchop", "cooked_rabbit"],
        FOODS_RAW_FISH: "c:foods/raw_fish" => ["cod", "salmon", "tropical_fish", "pufferfish"],
        FOODS_COOKED_FISH: "c:foods/cooked_fish" => ["cooked_cod", "cooked_salmon"],
        FOODS_BREAD: "c:foods/bread" => ["bread"],
        FOODS_SOUP: "c:foods/soup" => ["beetroot_soup", "mushroom_stew", "rabbit_stew", "suspicious_stew"],
        FOODS: "c:foods" => ["#c:foods/fruit", "#c:foods/vegetable", "#c:foods/raw_meat", "#c:foods/cooked_meat", "#c:foods/raw_fish", "#c:foods/cooked_fish", "#c:foods/bread", "#c:foods/soup", "baked_potato", "cookie", "dried_kelp", "enchanted_golden_apple", "golden_apple", "golden_carrot", "honey_bottle", "poisonous_potato", "pumpkin_pie", "rotten_flesh", "spider_eye"],
        TOOLS_BOW: "c:tools/bow" => ["bow"],
        TOOLS_CROSSBOW: "c:tools/crossbow" => ["crossbow"],
        TOOLS_FISHING_ROD: "c:tools/fishing_rod" => ["fishing_rod"],
        TOOLS_SHEAR: "c:tools/shear" => ["shears"],
        TOOLS_SHIELD: "c:tools/shield" => ["shield"],
        TOOLS_TRIDENT: "c:tools/trident" => ["trident"],
        TOOLS_MACE: "c:tools/mace" => ["mace"],
        TOOLS_BRUSH: "c:tools/brush" => ["brush"],
        TOOLS_FLINT_AND_STEEL: "c:tools/flint_and_steel" => ["flint_and_steel"],
        TOOLS: "c:tools" => ["#minecraft:axes", "#minecraft:hoes", "#minecraft:pickaxes", "#minecraft:shovels", "#minecraft:swords", "#c:tools/bow", "#c:tools/crossbow", "#c:tools/fishing_rod", "#c:tools/shear", "#c:tools/shield", "#c:tools/trident", "#c:tools/mace", "#c:tools/brush", "#c:tools/flint_and_steel"],
    }
}

/// Names for fluids, including both source and flowing states.
pub mod fluid {
    group! {
        WATER: "c:water" => ["water", "flowing_water"],
        LAVA: "c:lava" => ["lava", "flowing_lava"],
    }
}

/// Enchantment holder sets, including those used in cost providers.
pub mod enchantment {
    group! {
        INCREASE_BLOCK_DROPS: "c:increase_block_drops" => ["fortune"],
        INCREASE_ENTITY_DROPS: "c:increase_entity_drops" => ["looting"],
    }
}

// The same dye palette backs the colored building blocks and the dye items.
macro_rules! colors {
    ($($key:ident: $color:literal),*) => {
        /// Dye items, by color.
        pub mod dyes {
            group! {
                DYES: "c:dyes" => [$(concat!("#c:dyes/", $color)),*],
                $($key: concat!("c:dyes/", $color) => [concat!($color, "_dye")],)*
            }
        }
        /// Colored blocks and their item forms, by color.
        pub mod dyed {
            group! {
                DYED: "c:dyed" => [$(concat!("#c:dyed/", $color)),*],
                $($key: concat!("c:dyed/", $color) => [
                    concat!($color, "_banner"), concat!($color, "_bed"), concat!($color, "_candle"),
                    concat!($color, "_carpet"), concat!($color, "_concrete"), concat!($color, "_concrete_powder"),
                    concat!($color, "_glazed_terracotta"), concat!($color, "_shulker_box"), concat!($color, "_stained_glass"),
                    concat!($color, "_stained_glass_pane"), concat!($color, "_terracotta"), concat!($color, "_wool")
                ],)*
                GLASS_BLOCKS_CHEAP: "c:glass_blocks/cheap" => ["#c:glass_blocks/colorless", $(concat!($color, "_stained_glass")),*],
                GLASS_PANES: "c:glass_panes" => ["#c:glass_panes/colorless", $(concat!($color, "_stained_glass_pane")),*],
                CONCRETES: "c:concretes" => [$(concat!($color, "_concrete")),*],
                CONCRETE_POWDERS: "c:concrete_powders" => [$(concat!($color, "_concrete_powder")),*],
            }
        }
    };
}
colors! {
    WHITE: "white", ORANGE: "orange", MAGENTA: "magenta", LIGHT_BLUE: "light_blue",
    YELLOW: "yellow", LIME: "lime", PINK: "pink", GRAY: "gray", LIGHT_GRAY: "light_gray",
    CYAN: "cyan", PURPLE: "purple", BLUE: "blue", BROWN: "brown", GREEN: "green", RED: "red", BLACK: "black"
}

/// Convention identifiers. Borrow a name for `Tags::key`, for example
/// `tags.key(&convention_tags::item::INGOTS_IRON)`. Membership is reloadable.
pub mod names {
    pub use super::{block_items, dyed, dyes, enchantment, fluid, item};
}

/// Lowest layer for a `tags/<registry>` directory, without pack filters.
pub fn defaults(registry: &str) -> impl Iterator<Item = DefaultTag> {
    let groups: &[&[DefaultTag]] = match registry {
        "item" => &[
            item::DEFAULTS,
            dyes::DEFAULTS,
            block_items::DEFAULTS,
            dyed::DEFAULTS,
        ],
        "block" => &[block_items::DEFAULTS, dyed::DEFAULTS],
        "fluid" => &[fluid::DEFAULTS],
        "enchantment" => &[enchantment::DEFAULTS],
        _ => &[],
    };
    groups.iter().flat_map(|group| group.iter().copied())
}
