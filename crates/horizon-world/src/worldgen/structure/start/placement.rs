use super::*;

/// Beardifier.forStructuresInChunk over the starts referencing a chunk.
pub fn beardifier(
    registry: &StructureRegistry,
    starts: &[Arc<StructureStart>],
    chunk: ChunkPos,
) -> Option<Beardifier> {
    beardifier_across(registry, starts, &[], chunk)
}

/// [`beardifier`] with the starts reaching aliases of this chunk too, each with the alias's
/// offset in blocks: their pieces cross an aliased edge into it, so they are moved back by it and
/// the terrain fits the pieces placed across the edge. Their terrain kernels are collected at the
/// chunk's alias and moved back by the same offset.
pub fn beardifier_across(
    registry: &StructureRegistry,
    starts: &[Arc<StructureStart>],
    across: &[(Vec<Arc<StructureStart>>, [i32; 2])],
    chunk: ChunkPos,
) -> Option<Beardifier> {
    let (bx, bz) = (chunk.x * 16, chunk.z * 16);
    let moved = |mut b: BoundingBox, [dx, dz]: [i32; 2]| {
        b.min[0] -= dx;
        b.max[0] -= dx;
        b.min[2] -= dz;
        b.max[2] -= dz;
        b
    };
    let mut rigids = Vec::new();
    let mut junctions = Vec::new();
    let mut any: Option<BoundingBox> = None;
    let include = |b: BoundingBox, any: &mut Option<BoundingBox>| match any {
        Some(a) => a.encapsulate(&b),
        None => *any = Some(b),
    };
    let (mut kernel_pieces, mut kernel_junctions) = (Vec::new(), Vec::new());
    let mut kernels: Option<BoundingBox> = None;
    let all = starts.iter().map(|start| (start, [0, 0])).chain(
        across
            .iter()
            .flat_map(|(starts, shift)| starts.iter().map(move |start| (start, *shift))),
    );
    for (start, shift) in all {
        let def = &registry.structures[start.structure];
        if let Some(enhanced) = &def.enhanced_terrain {
            // A start across the edge reaches this chunk at its alias, `shift` blocks away.
            let at = ChunkPos::new(chunk.x + shift[0] / 16, chunk.z + shift[1] / 16);
            let (first_piece, first_junction) = (kernel_pieces.len(), kernel_junctions.len());
            if let Some(b) = enhanced.collect(start, at, &mut kernel_pieces, &mut kernel_junctions)
            {
                let back = |[x, y, z]: [i32; 3]| [x - shift[0], y, z - shift[1]];
                for piece in &mut kernel_pieces[first_piece..] {
                    piece.bounds = StructureBounds::new(
                        back(piece.bounds.minimum()),
                        back(piece.bounds.maximum()),
                    )?;
                }
                for junction in &mut kernel_junctions[first_junction..] {
                    junction.source = back(junction.source);
                }
                include(moved(b, shift), &mut kernels);
            }
        }
        let adjustment = def.terrain;
        if adjustment == TerrainAdjustment::None && !start.has_piece_beardifier {
            continue;
        }
        for piece in &start.pieces {
            if start.has_piece_beardifier
                && let Piece::Legacy(legacy) = piece
                && let Some(rigid) = legacy.beardifier()
            {
                let b = moved(
                    BoundingBox::new(rigid.bounds.minimum(), rigid.bounds.maximum()),
                    shift,
                );
                let rigid = RigidPiece {
                    bounds: StructureBounds::new(b.min, b.max)?,
                    ..rigid
                };
                if rigid.adjustment != TerrainAdjustment::None
                    && b.max[0] >= bx - 12
                    && b.min[0] <= bx + 15 + 12
                    && b.max[2] >= bz - 12
                    && b.min[2] <= bz + 15 + 12
                {
                    rigids.push(rigid);
                    include(b, &mut any);
                }
                continue;
            }
            if adjustment == TerrainAdjustment::None {
                continue;
            }
            let b = moved(piece.bounding_box(), shift);
            let near = b.max[0] >= bx - 12
                && b.min[0] <= bx + 15 + 12
                && b.max[2] >= bz - 12
                && b.min[2] <= bz + 15 + 12;
            if !near {
                continue;
            }
            let Piece::Pool(pool) = piece else {
                rigids.push(RigidPiece {
                    bounds: StructureBounds::new(b.min, b.max)?,
                    adjustment,
                    ground_level_delta: 0,
                });
                include(b, &mut any);
                continue;
            };
            if pool.element.projection() == Projection::Rigid {
                rigids.push(RigidPiece {
                    bounds: StructureBounds::new(b.min, b.max)?,
                    adjustment,
                    ground_level_delta: pool.ground_level_delta,
                });
                include(b, &mut any);
            }
            for j in &pool.junctions {
                let (source_x, source_z) = (j.source_x - shift[0], j.source_z - shift[1]);
                if source_x > bx - 12
                    && source_z > bz - 12
                    && source_x < bx + 15 + 12
                    && source_z < bz + 15 + 12
                {
                    junctions.push(JigsawJunction {
                        source_x,
                        source_ground_y: j.source_ground_y,
                        source_z,
                    });
                    let p = [source_x, j.source_ground_y, source_z];
                    include(BoundingBox::new(p, p), &mut any);
                }
            }
        }
    }
    // The libraries' kernels reach as far as their radius, beyond vanilla's.
    let mut affected = any.map(|a| a.inflated(24, 24));
    if let Some(k) = kernels {
        include(k, &mut affected);
    }
    let affected = affected?;
    Some(
        Beardifier::new(
            rigids,
            junctions,
            StructureBounds::new(affected.min, affected.max),
        )
        .with_kernels(kernel_pieces, kernel_junctions),
    )
}

/// StructureStart.placeInChunk for pieces intersecting the chunk's writable box.
pub fn place_in_chunk<W: FeatureWorld + PlacementContext, R: RandomSource + 'static>(
    start: &StructureStart,
    world: &mut W,
    resources: &StructureResources,
    blocks: &dyn crate::worldgen::structure::legacy::SolidRender,
    random: &mut R,
    chunk_box: BoundingBox,
    place_feature: &mut PlaceFeature<'_, W, R>,
) -> Result<(), PlacementQueryError> {
    let Some(first) = start.pieces.first() else {
        return Ok(());
    };
    let center_box = first.bounding_box();
    let center = center_box.center();
    let reference = [center[0], center_box.min[1], center[2]];
    for piece in &start.pieces {
        if piece.bounding_box().intersects(&chunk_box) {
            match piece {
                Piece::Pool(p) => {
                    p.place(
                        world,
                        resources,
                        random,
                        chunk_box,
                        reference,
                        false,
                        place_feature,
                    )?;
                }
                Piece::Legacy(p) => {
                    let mut context = PieceContext {
                        world: &mut PieceRegion {
                            world,
                            place_feature,
                        },
                        resources,
                        blocks,
                        random,
                        chunk_box,
                        chunk: ChunkPos::new(chunk_box.min[0] >> 4, chunk_box.min[2] >> 4),
                        reference,
                    };
                    p.post_process(&mut context)?;
                }
            }
        }
    }
    if start.pool_owner.is_some() || matches!(first, Piece::Legacy(_)) {
        let boxes: Vec<BoundingBox> = start.pieces.iter().map(Piece::bounding_box).collect();
        let mut context = PieceContext {
            world: &mut PieceRegion {
                world,
                place_feature,
            },
            resources,
            blocks,
            random,
            chunk_box,
            chunk: ChunkPos::new(chunk_box.min[0] >> 4, chunk_box.min[2] >> 4),
            reference,
        };
        if let Some(ty) = &start.pool_owner {
            ty.after_place(&mut context, &boxes)?;
        } else if let Piece::Legacy(p) = first {
            p.after_place(&mut context, &boxes)?;
        }
    }
    Ok(())
}

/// A piece's terrain box grown by the beardifier's reach (12 around), without overflowing:
/// a mod's bounds may sit at the `i32` limits.
pub(super) fn influence_box(minimum: [i32; 3], maximum: [i32; 3]) -> BoundingBox {
    BoundingBox::new(
        minimum.map(|v| v.saturating_sub(12)),
        maximum.map(|v| v.saturating_add(12)),
    )
}
