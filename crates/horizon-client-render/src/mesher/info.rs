// Per-state tint descriptors, interned Info table, and packed block-state flags.

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Tint {
    None,
    Grass,
    /// `BlockTintSources.grassBlock`: grass in the world, none on its particles.
    GrassBlock,
    TallGrassUpper,
    SugarCane,
    LilyPad,
    Foliage,
    DryFoliage,
    Water,
    Constant(u32),
    Redstone(u8),
    Stem(u8),
    /// A block a mod registered tint sources for: its state's layers, by slot in
    /// `MeshTables::mod_tints`.
    Mod(u32),
}

/// The distinct [`Info`] rows, one `u32` per state: most states of a block read the row their
/// neighbours do (a million states, a few tens of thousands of distinct rows).
type InfoTable = horizon_core::interned_table::InternedTable<Info>;
impl horizon_core::interned_table::Interned for Info {
    type Key = InfoKey;
    fn key(&self) -> InfoKey {
        // Every field is named, so a new one does not compile until it is part of the key.
        let Info {
            solid,
            full,
            permeable,
            shade,
            emission,
            tier,
            emissive,
            fluid,
            model,
            block_entity,
            tints,
            tint_count,
            colormap,
            offset,
            legacy_solid,
            overlay,
            leaves,
            pane,
            opaque_cube,
            blocks_flow,
            ice,
            opaque_ice,
            small_plant,
            roots,
            sturdy,
            face,
            cover,
        } = *self;
        InfoKey(
            [
                solid,
                full,
                permeable,
                emissive,
                model,
                block_entity,
                legacy_solid,
                overlay,
                leaves,
                pane,
                opaque_cube,
                blocks_flow,
                ice,
                opaque_ice,
                small_plant,
                roots,
            ],
            (shade.to_bits(), emission, tier, tint_count, sturdy),
            fluid,
            tints,
            colormap,
            offset.map(|(h, v)| (h.to_bits(), v.to_bits())),
            face,
            cover.map(f32::to_bits),
        )
    }
}
#[derive(PartialEq, Eq, Hash)]
struct InfoKey(
    [bool; 16],
    (u32, u8, u8, u8, u8),
    FluidState,
    [Tint; 2],
    Option<u16>,
    Option<(u32, u32)>,
    [u8; 6],
    [u32; 6],
);
/// Whether Simplify Chunks Past leaves the state out: grass, ferns, flowers, bushes, saplings,
/// mushrooms and nether plants, by vanilla class. Nothing with a block entity, light, fluid or
/// full collision, and no crop, stem, cane, vine or tall flower.
fn small_plant(s: &StateFacts, fluid: FluidState, tint_count: u8) -> bool {
    const CLASSES: [&str; 9] = [
        "TallGrassBlock",
        "DryVegetationBlock",
        "BushBlock",
        "FlowerBlock",
        "MushroomBlock",
        "SaplingBlock",
        "NetherRootsBlock",
        "NetherSproutsBlock",
        "NetherFungusBlock",
    ];
    // Tall grass and large ferns are plain `DoublePlantBlock`s, as the pitcher plant is,
    // which has no tint.
    let tall_grass = s
        .classes
        .first()
        .is_some_and(|c| &**c == "DoublePlantBlock")
        && tint_count > 0;
    !s.block_entity
        && s.emission == 0
        && !s.full_collision
        && fluid.kind() == FluidKind::Empty
        && (tall_grass || CLASSES.iter().any(|c| s.has_class(c)))
}
/// Per-state flags read in hot meshing and leaf-culling loops, packed into one
/// byte (~30 KiB total) so the table stays in L1D instead of striding across
/// the ~3 MiB [`Info`] table.
#[derive(Clone, Copy, Debug)]
struct StateFlags(u8);
impl StateFlags {
    const LEAF: u8 = 1 << 0;
    const OPAQUE_CUBE: u8 = 1 << 1;
    const BLOCK_ENTITY: u8 = 1 << 2;
    const EMITS_LIGHT: u8 = 1 << 3;
    const OPAQUE_ICE: u8 = 1 << 4;
    const SMALL_PLANT: u8 = 1 << 5;
    const ROOTS: u8 = 1 << 6;
    const SPECIAL: u8 = Self::BLOCK_ENTITY | Self::EMITS_LIGHT;
    const LEAF_OR_OPAQUE: u8 = Self::LEAF | Self::OPAQUE_CUBE;

    #[inline]
    fn from_info(info: &Info) -> Self {
        let mut bits = 0;
        if info.leaves {
            bits |= Self::LEAF;
        }
        if info.opaque_cube {
            bits |= Self::OPAQUE_CUBE;
        }
        if info.block_entity {
            bits |= Self::BLOCK_ENTITY;
        }
        if info.emission > 0 {
            bits |= Self::EMITS_LIGHT;
        }
        if info.opaque_ice {
            bits |= Self::OPAQUE_ICE;
        }
        if info.small_plant {
            bits |= Self::SMALL_PLANT;
        }
        if info.roots {
            bits |= Self::ROOTS;
        }
        Self(bits)
    }

    fn build_table(info: &[Info]) -> Vec<Self> {
        info.iter().map(Self::from_info).collect()
    }

    #[inline]
    const fn is_leaf(self) -> bool {
        self.0 & Self::LEAF != 0
    }

    #[inline]
    const fn is_block_entity(self) -> bool {
        self.0 & Self::BLOCK_ENTITY != 0
    }

    #[inline]
    const fn emits_light(self) -> bool {
        self.0 & Self::EMITS_LIGHT != 0
    }

    #[inline]
    const fn is_small_plant(self) -> bool {
        self.0 & Self::SMALL_PLANT != 0
    }

    #[inline]
    const fn is_opaque_ice(self) -> bool {
        self.0 & Self::OPAQUE_ICE != 0
    }

    #[inline]
    const fn is_roots(self) -> bool {
        self.0 & Self::ROOTS != 0
    }

    #[inline]
    const fn is_special(self) -> bool {
        self.0 & Self::SPECIAL != 0
    }

    #[inline]
    const fn is_leaf_or_opaque(self) -> bool {
        self.0 & Self::LEAF_OR_OPAQUE != 0
    }

    /// Classifies the state for [`leaf_culling::LeafMask`]: `leaves` takes
    /// precedence over `opaque_cube` if both bits are ever set.
    #[inline]
    const fn leaf_cell(self) -> leaf_culling::Cell {
        const CELLS: [leaf_culling::Cell; 4] = [
            leaf_culling::Cell::Open,
            leaf_culling::Cell::Leaf,
            leaf_culling::Cell::Opaque,
            leaf_culling::Cell::Leaf,
        ];
        CELLS[(self.0 & Self::LEAF_OR_OPAQUE) as usize]
    }
}
