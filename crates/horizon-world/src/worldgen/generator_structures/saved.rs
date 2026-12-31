impl StructureState {
    /// The starts a chunk saved (`structures.starts`), which vanilla loads with their pieces
    /// (`StructureStart.loadStaticStart`) so that the neighbours place the parts that cross
    /// into them and the beardifier shapes the terrain around them. A jigsaw start (villages,
    /// outposts, bastions, ancient cities, trial chambers, trail ruins) is loaded from its
    /// saved pieces (`PoolPiece::from_saved`); a template piece (shipwrecks, ocean ruins,
    /// ruined portals, igloos, mansions, nether fossils and end cities) loads through
    /// `saved_templates::read`, and a piece that reads its own tags (the mineshaft, fortress
    /// and stronghold families and the swamp hut) through `saved_legacy::read`.
    /// A piece of another type has no loader yet:
    /// it is the start this generator makes in the chunk when that one has the same name and the
    /// same pieces' box (the same layout from the same seed), else the name and box alone (found
    /// by `/locate` and maps, but not placed).
    fn saved_starts_at(
        &self,
        context: &mut impl super::structure::start::StartContext,
        chunk: ChunkPos,
    ) -> Starts {
        let saved = context.saved_starts(chunk);
        let mut generated: Option<Vec<Arc<StructureStart>>> = None;
        let starts = saved
            .into_iter()
            .filter_map(|start| {
                let index = (self.registry.structures.iter()).position(|s| s.name == start.name)?;
                let def = &self.registry.structures[index];
                if matches!(&def.kind, StructureKind::Monument(_)) {
                    // An old chunk's monument is `StructureStart.loadStaticStart`'s
                    // `PiecesContainer.load` plus `regeneratePiecesAfterLoad` too: the first
                    // saved piece that loads supplies the box and orientation, and the
                    // rooms are built again from the seed.
                    let top = start.pieces.iter().find_map(|piece| {
                        saved_anchor(piece, |piece| {
                            Self::saved_piece(piece, def, &self.resources, &self.bindings)
                        })
                    });
                    if let Some((bounding_box, orientation)) = top {
                        let piece = super::structure::monument::MonumentBuilding::regenerate_after_load_with_floor_offset(
                                bounding_box,
                                orientation,
                                chunk,
                                self.saved_layout_seed(index, context, chunk),
                                context.monument_offset(),
                            );
                        return Some(Arc::new(StructureStart::new(
                            index,
                            def,
                            chunk,
                            vec![Piece::Legacy(Box::new(piece))],
                        )));
                    }
                }
                if !start.pieces.is_empty()
                    && let Some(pieces) = start
                        .pieces
                        .iter()
                        .map(|piece| Self::saved_piece(piece, def, &self.resources, &self.bindings))
                        .collect::<Option<Vec<_>>>()
                {
                    return Some(Arc::new(StructureStart::new(index, def, chunk, pieces)));
                }
                if let Some(bounds) = start.bounds {
                    let made = generated.get_or_insert_with(|| {
                        let rings = self.rings_for(context, chunk);
                        self.trimmed(create_starts(
                            &self.registry,
                            &self.resources,
                            &self.bindings,
                            context,
                            &self.possible_sets,
                            &rings,
                            chunk,
                        ))
                        .into_iter()
                        .map(Arc::new)
                        .collect()
                    });
                    let same = made.iter().find(|made| {
                        made.name == start.name && pieces_box(&made.pieces) == Some(bounds)
                    });
                    if let Some(same) = same {
                        return Some(same.clone());
                    }
                }
                let [x0, y0, z0, x1, y1, z1] = start.bounds.unwrap_or([
                    chunk.x * 16,
                    0,
                    chunk.z * 16,
                    chunk.x * 16 + 15,
                    0,
                    chunk.z * 16 + 15,
                ]);
                Some(Arc::new(StructureStart {
                    structure: index,
                    name: start.name,
                    chunk,
                    references: 0,
                    pieces: Vec::new(),
                    bounding_box: horizon_core::bounding_box::BoundingBox::new(
                        [x0, y0, z0],
                        [x1, y1, z1],
                    ),
                    pieces_bounding_box: horizon_core::bounding_box::BoundingBox::new(
                        [0; 3], [0; 3],
                    ),
                    has_settling_piece: false,
                    has_piece_beardifier: false,
                    pool_owner: None,
                }))
            })
            .collect();
        Arc::new(starts)
    }
    /// A saved `minecraft:jigsaw` piece, or `None` for any other piece or one that does not decode.
    fn saved_pool_piece(
        piece: &horizon_core::nbt::Tag,
        resources: &StructureResources,
        bindings: &FeatureBlockBindings,
    ) -> Option<Piece> {
        saved_piece_id(piece)?;
        PoolPiece::from_saved_tag(piece, resources, bindings)
            .ok()
            .map(Piece::from)
    }
    /// A saved piece, as `StructureStart.loadStaticStart` loads it: a jigsaw
    /// piece from `PoolPiece::from_saved`, a template piece from
    /// `saved_templates::read`, a vanilla legacy piece that reads its own tags
    /// from `saved_legacy::read`, a mod type's piece from its `load_piece` (the
    /// `StructurePieceType` is the loader), none otherwise. `None` leaves the
    /// whole start to the fallback above.
    fn saved_piece(
        piece: &horizon_core::nbt::Tag,
        def: &StructureDef,
        resources: &StructureResources,
        bindings: &FeatureBlockBindings,
    ) -> Option<Piece> {
        if let Some(pool) = Self::saved_pool_piece(piece, resources, bindings) {
            return Some(pool);
        }
        let horizon_core::nbt::Tag::Compound(map) = piece else {
            return None;
        };
        let id = match map.get(&"id".into()) {
            Some(horizon_core::nbt::Tag::String(s)) => s.to_string_lossy(),
            _ => return None,
        };
        // Prefer the definition's own binding. A data pack can change the
        // structure type while keeping its original piece loader installed.
        if let StructureKind::Mod(ty) = &def.kind
            && id == ty.id
        {
            return ty
                .ty
                .load_piece(&resources.registry, map)
                .map(Piece::Legacy);
        }
        let vanilla = id.strip_prefix("minecraft:").unwrap_or(&id);
        if let Some(legacy) =
            super::structure::saved_templates::read(vanilla, piece, resources, bindings)
        {
            return Some(Piece::Legacy(legacy));
        }
        if let Some(legacy) = super::structure::saved_legacy::read(vanilla, piece, def) {
            return Some(Piece::Legacy(legacy));
        }
        let types = super::structure::mod_types::mod_structure_types();
        types
            .get(&*id)?
            .load_piece(&resources.registry, map)
            .map(Piece::Legacy)
    }

    /// Saved monuments store the structure id. If a data pack reuses that
    /// id in different placements, replay candidate checks in generation order.
    fn saved_layout_seed(
        &self,
        index: usize,
        context: &mut impl StartContext,
        chunk: ChunkPos,
    ) -> i64 {
        let seed = context.seed();
        if self.registry.spread_seed.get().is_none()
            || !matches!(
                self.registry.structures[index].kind,
                StructureKind::Monument(_)
            )
        {
            return seed;
        }
        let mut sets = self
            .possible_sets
            .iter()
            .map(|&i| &self.registry.sets[i])
            .filter(|set| set.structures.iter().any(|&(s, _)| s == index))
            .peekable();
        let Some(&first) = sets.peek() else {
            return seed;
        };
        let effective = self.registry.placement_seed(first, seed, chunk);
        if sets
            .clone()
            .all(|set| set.spacing().is_some() == first.spacing().is_some())
        {
            return effective;
        }
        let rings = self.rings_for(context, chunk);
        sets.find(|set| {
            self.registry
                .is_structure_chunk(set, seed, chunk.x, chunk.z, &rings)
        })
        .map_or(seed, |set| self.registry.placement_seed(set, seed, chunk))
    }
}

/// The union of the pieces' boxes as `[min x, min y, min z, max x, max y, max z]`.
fn pieces_box(pieces: &[Piece]) -> Option<[i32; 6]> {
    let mut union: Option<horizon_core::bounding_box::BoundingBox> = None;
    for piece in pieces {
        let b = piece.bounding_box();
        match union.as_mut() {
            Some(u) => u.encapsulate(&b),
            None => union = Some(b),
        }
    }
    union.map(|b| [b.min[0], b.min[1], b.min[2], b.max[0], b.max[1], b.max[2]])
}
/// `PiecesContainer.load` keeps one of a monument's own pieces when `StructurePieceType`
/// registers its id (`OMB` and the eleven room ids) and the `StructurePiece(StructurePieceType,
/// CompoundTag)` constructor reads its box. An unknown id is logged and dropped, and a
/// constructor that throws drops the piece too.
fn monument_piece(piece: &horizon_core::nbt::Tag) -> bool {
    matches!(
        saved_piece_name(piece).as_deref(),
        Some(
            "minecraft:omb"
                | "minecraft:omcr"
                | "minecraft:omdxr"
                | "minecraft:omdxyr"
                | "minecraft:omdyr"
                | "minecraft:omdyzr"
                | "minecraft:omdzr"
                | "minecraft:omentry"
                | "minecraft:ompenthouse"
                | "minecraft:omsimple"
                | "minecraft:omsimplet"
                | "minecraft:omwr"
        )
    ) && piece
        .get("BB")
        .and_then(super::structure::saved_legacy::read_box)
        .is_some()
}
/// The box and orientation `StructureStart.loadStaticStart` gives the first saved piece
/// `PiecesContainer.load` keeps, or `None` when the piece does not load. A monument
/// piece's own constructor keeps the saved `BB` (a `Codec.INT_STREAM`, so an int array or
/// a numeric list) and `O`; a template piece's constructor resets the orientation to NORTH
/// and rebuilds its box from the template (`TemplateStructurePiece`); every other loader
/// keeps the saved `O`.
fn saved_anchor(
    piece: &horizon_core::nbt::Tag,
    decode: impl FnOnce(&horizon_core::nbt::Tag) -> Option<Piece>,
) -> Option<(horizon_core::bounding_box::BoundingBox, Option<Direction>)> {
    if monument_piece(piece) {
        let bounding_box = piece
            .get("BB")
            .and_then(super::structure::saved_legacy::read_box)?;
        return Some((
            bounding_box,
            super::structure::monument::saved_orientation(piece),
        ));
    }
    let decoded = decode(piece)?;
    let orientation = if super::structure::saved_templates::is_template_piece(piece) {
        Some(Direction::North)
    } else {
        super::structure::monument::saved_orientation(piece)
    };
    Some((decoded.bounding_box(), orientation))
}
/// `StructureStart.loadStaticStart` / `PiecesContainer.load`, restricted to complete supported
/// starts. Unsupported or unreadable children leave the entire start to regeneration; an
/// ocean monument keeps the first child that loads and rebuilds its rooms.
pub fn read_saved_start(
    index: usize,
    def: &StructureDef,
    chunk: ChunkPos,
    tag: &horizon_core::nbt::Tag,
    seed: i64,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
) -> Option<StructureStart> {
    read_saved_start_with_monument_offset(index, def, chunk, tag, seed, resources, bindings, None)
}

fn read_saved_start_with_monument_offset(
    index: usize,
    def: &StructureDef,
    chunk: ChunkPos,
    tag: &horizon_core::nbt::Tag,
    seed: i64,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    monument_offset: Option<i32>,
) -> Option<StructureStart> {
    use horizon_core::nbt::Tag;
    // Vanilla 26.4's StructureStart.load takes the structure separately
    // and createTag no longer writes an id; `def` is authoritative here.
    let int = |key| super::structure::saved_legacy::int(tag, key);
    if ChunkPos::new(int("ChunkX"), int("ChunkZ")) != chunk {
        return None;
    }
    let Tag::List(children) = tag.get("Children")? else {
        return None;
    };
    if children.is_empty() {
        return None;
    }
    // `StructureStart.loadStaticStart` decodes each child through `PiecesContainer.load`,
    // which drops every piece it cannot read and keeps the rest in saved order.
    let decode = |piece: &horizon_core::nbt::Tag| -> Option<Piece> {
        // A pool piece always saves with no orientation and depth zero. Preserve
        // other values through the existing fallback until we can represent them.
        if saved_piece_id(piece).is_some()
            && (piece.get("O") != Some(&Tag::Int(-1)) || piece.get("GD") != Some(&Tag::Int(0)))
        {
            return None;
        }
        StructureState::saved_piece(piece, def, resources, bindings)
    };
    if matches!(&def.kind, StructureKind::Monument(_)) {
        // `OceanMonumentStructure.regeneratePiecesAfterLoad` throws the saved rooms away,
        // reads the box and orientation of the first piece `PiecesContainer.load` kept and
        // builds the rooms again from the seed. A piece it cannot read (an unknown id, or
        // no box) is dropped and the next one is tried; no survivor leaves the start to
        // regeneration.
        let (bounding_box, orientation) = children
            .iter()
            .find_map(|piece| saved_anchor(piece, |piece| decode(piece)))?;
        let piece =
            super::structure::monument::MonumentBuilding::regenerate_after_load_with_floor_offset(
                bounding_box,
                orientation,
                chunk,
                seed,
                monument_offset,
            );
        let mut start =
            StructureStart::new(index, def, chunk, vec![Piece::Legacy(Box::new(piece))]);
        start.references = int("references");
        return Some(start);
    }
    let pieces = children.iter().map(decode).collect::<Option<Vec<_>>>()?;
    let mut start = StructureStart::new(index, def, chunk, pieces);
    start.references = int("references");
    Some(start)
}
/// `PiecesContainer.load`'s piece id, after its `RENAMES`: the four ids an older
/// save wrote for a jigsaw piece (`minecraft:nvi`, `minecraft:pcp`,
/// `minecraft:bastionremnant`, `minecraft:runtime`) are read as `minecraft:jigsaw`,
/// which is what vanilla's table maps them to. `None` for a piece of another type
/// (its NBT is not a pool piece's) and for one with no id.
fn saved_piece_id(piece: &horizon_core::nbt::Tag) -> Option<&'static str> {
    match saved_piece_name(piece)?.as_str() {
        "minecraft:jigsaw"
        | "minecraft:nvi"
        | "minecraft:pcp"
        | "minecraft:bastionremnant"
        | "minecraft:runtime" => Some("minecraft:jigsaw"),
        _ => None,
    }
}
/// `PiecesContainer.load`'s piece id: lowercased, and with `minecraft:` filled in for an id
/// with no namespace (`Identifier.parse`).
pub(crate) fn saved_piece_name(piece: &horizon_core::nbt::Tag) -> Option<String> {
    let horizon_core::nbt::Tag::Compound(map) = piece else {
        return None;
    };
    let horizon_core::nbt::Tag::String(id) = map.get(&"id".into())? else {
        return None;
    };
    let id = id.to_string_lossy().to_lowercase();
    super::tags::identifier(&id).ok()
}
/// A saved piece's tag as the JSON `PoolPiece::from_saved` reads: compounds and lists as they
/// are, numbers as numbers.
pub(crate) fn tag_json(tag: &horizon_core::nbt::Tag) -> Value {
    use horizon_core::nbt::Tag;
    match tag {
        Tag::Byte(v) => Value::from(i64::from(*v)),
        Tag::Short(v) => Value::from(i64::from(*v)),
        Tag::Int(v) => Value::from(i64::from(*v)),
        Tag::Long(v) => Value::from(*v),
        Tag::Float(bits) => Value::from(f64::from(f32::from_bits(*bits))),
        Tag::Double(bits) => Value::from(f64::from_bits(*bits)),
        Tag::String(s) => Value::from(s.to_string_lossy()),
        Tag::List(items) => Value::Array(items.iter().map(tag_json).collect()),
        Tag::ByteArray(v) => Value::Array(v.iter().map(|b| Value::from(i64::from(*b))).collect()),
        Tag::IntArray(v) => Value::Array(v.iter().map(|i| Value::from(i64::from(*i))).collect()),
        Tag::LongArray(v) => Value::Array(v.iter().map(|i| Value::from(*i)).collect()),
        Tag::Compound(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.to_string_lossy(), tag_json(v)))
                .collect(),
        ),
        Tag::End => Value::Null,
    }
}
