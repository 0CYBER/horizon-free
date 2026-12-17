//! `/clone` (`CloneCommands`): read a box in one level, place it in
//! another, in the order vanilla places it (solids and block entities
//! before the other blocks, then the reverse neighbour pass).
use super::*;

impl Game<'_> {
    /// `CloneCommands`: `from <sourceDimension>` is resolved as `begin` is
    /// read, `to <targetDimension>` as `destination` is
    /// (`DimensionArgument.getDimension`), each position checked loaded in its
    /// own level (`BlockPosArgument.getLoadedBlockPos`): an unknown source fails
    /// before an unknown target. The blocks are read in the source level and
    /// placed in the target level. The command's own level is back in place,
    /// whatever happened, before the command reports.
    pub(super) fn cmd_clone(&mut self, ctx: &Context) -> R<i32> {
        let here = self.dim;
        let result = self.clone_levels(ctx);
        if self.dim != here {
            self.enter_command_level(here);
        }
        if self.dim != here {
            log::error!("/clone could not return to {}", here.id());
            return Err(err("commands.clone.failed", &[]));
        }
        let count = result?;
        self.feedback(Text::tr("commands.clone.success", &[&count]));
        Ok(count)
    }
    fn clone_levels(&mut self, ctx: &Context) -> R<i32> {
        let here = self.dim;
        let source_level = self.command_source.map_or(self.dim, |s| s.dimension);
        // The coordinates, from the command's own source, before any level moves.
        let position = |name: &str| -> R<[i32; 3]> {
            let c = self
                .coords(ctx, name)
                .ok_or_else(|| err("argument.pos.missing.int", &[]))?;
            Ok(self.resolve_coords(&c).map(|v| v.floor() as i32))
        };
        let (a, b, dest) = (
            position("begin")?,
            position("end")?,
            position("destination")?,
        );
        let from_dim = self.clone_dimension(ctx, "sourceDimension")?;
        self.clone_loaded(from_dim, here, source_level, a)?;
        self.clone_loaded(from_dim, here, source_level, b)?;
        let to_dim = self.clone_dimension(ctx, "targetDimension")?;
        self.clone_loaded(to_dim, here, source_level, dest)?;
        self.clone_between(
            ctx,
            a,
            b,
            dest,
            from_dim.unwrap_or(here),
            to_dim.unwrap_or(here),
        )
    }
    /// `BlockPosArgument.getLoadedBlockPos` (`Level.isInWorldBounds`) in the
    /// level a dimension argument names, or, without one, the command's own.
    fn clone_loaded(
        &mut self,
        dim: Option<Dim>,
        here: Dim,
        source_level: Dim,
        p: [i32; 3],
    ) -> R<()> {
        match dim {
            Some(dim) => self.clone_enter(dim)?,
            None => {
                self.clone_enter(here)?;
                if source_level != self.dim {
                    return Err(err("argument.pos.unloaded", &[]));
                }
            }
        }
        if !self.world.chunks.contains_key(&(p[0] >> 4, p[2] >> 4)) {
            return Err(err("argument.pos.unloaded", &[]));
        }
        if p[1] < self.world.shape.min_y || p[1] >= self.world.shape.max_y() {
            return Err(err("argument.pos.outofworld", &[]));
        }
        Ok(())
    }
    /// `DimensionArgument.getDimension`: a built-in dimension, or
    /// `argument.dimension.invalid`; None when the argument is absent.
    fn clone_dimension(&self, ctx: &Context, name: &str) -> R<Option<Dim>> {
        let Some(Arg::Resource(id)) = ctx.get(name) else {
            return Ok(None);
        };
        if !matches!(
            id.as_str(),
            "minecraft:overworld" | "minecraft:the_nether" | "minecraft:the_end"
        ) {
            return Err(err("argument.dimension.invalid", &[id]));
        }
        Ok(Some(Dim::from_id(id)))
    }
    /// Put `dim`'s level in place for the clone, or fail it when it cannot be.
    pub(super) fn clone_enter(&mut self, dim: Dim) -> R<()> {
        if self.dim != dim {
            self.enter_command_level(dim);
        }
        if self.dim != dim {
            return Err(err("commands.clone.failed", &[]));
        }
        Ok(())
    }
    fn clone_between(
        &mut self,
        ctx: &Context,
        a: [i32; 3],
        b: [i32; 3],
        dest: [i32; 3],
        from_dim: Dim,
        to_dim: Dim,
    ) -> R<i32> {
        let min = [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])];
        let max = [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])];
        let size = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
        let dmax = [dest[0] + size[0], dest[1] + size[1], dest[2] + size[2]];
        let overlap = (0..3).all(|i| dest[i] <= max[i] && dmax[i] >= min[i]);
        let moving = ctx.has("move");
        // Mode.canOverlap: only the normal mode refuses overlapping regions.
        if !ctx.has("force") && !moving && from_dim == to_dim && overlap {
            return Err(err("commands.clone.overlap", &[]));
        }
        let area = (0..3).map(|i| i64::from(size[i] + 1)).product::<i64>();
        let vanilla_limit = self
            .ui
            .rules
            .int_at(horizon_client::gamerules::vanilla::MAX_BLOCK_MODIFICATIONS);
        let mut limit_override = None;
        self.native_command_block_modification_limit(vanilla_limit, &mut limit_override);
        let limit = limit_override.unwrap_or(vanilla_limit).max(1);
        if area > i64::from(limit) {
            return Err(err("commands.clone.toobig", &[&limit, &area]));
        }
        // CloneCommands.clone: every column of both boxes must be loaded, in each level.
        self.clone_boxes_loaded([(from_dim, a, b), (to_dim, dest, dmax)])?;
        // CloneCommands.clone: the destination level being a Debug world fails it.
        if self.world_debug {
            return Err(err("commands.clone.failed", &[]));
        }
        let filter = match ctx.get("filter") {
            Some(Arg::Block(f)) => Some(f.clone()),
            _ => None,
        };
        let masked = ctx.has("masked");
        let strict = ctx.has("strict");
        // CloneCommands.clone's lists, in its z/y/x scan order: blocks with
        // an entity first-class, then solids (`isSolidRender` or a full
        // collision shape), then the rest. The placement order is observable
        // through the neighbour pass at the end: a cloned wire signals its
        // cloned TNT there, with every cloned block already in place.
        #[derive(Clone, Copy, PartialEq)]
        enum Kind {
            Solid,
            BlockEntity,
            Other,
        }
        struct Copy {
            from: [i32; 3],
            to: [i32; 3],
            state: BlockStateId,
            payload: Option<clone_payload::CloneBlockPayload>,
            previous: BlockStateId,
            kind: Kind,
        }
        self.clone_enter(from_dim)?;
        let mut copies: Vec<Copy> = Vec::new();
        for z in min[2]..=max[2] {
            for y in min[1]..=max[1] {
                for x in min[0]..=max[0] {
                    let s = self.world.block(x, y, z);
                    if masked && self.res.facts().is_air(s) {
                        continue;
                    }
                    if let Some(f) = &filter
                        && !self.block_matches(f, [x, y, z])
                    {
                        continue;
                    }
                    let payload = self.clone_block_payload((x, y, z), moving);
                    let kind = if payload.has_block_entity() {
                        Kind::BlockEntity
                    } else {
                        let facts = self.res.facts().get(s);
                        if facts.solid_render || facts.full_collision {
                            Kind::Solid
                        } else {
                            Kind::Other
                        }
                    };
                    copies.push(Copy {
                        from: [x, y, z],
                        to: [
                            dest[0] + x - min[0],
                            dest[1] + y - min[1],
                            dest[2] + z - min[2],
                        ],
                        state: s,
                        payload: Some(payload),
                        previous: s,
                        kind,
                    });
                }
            }
        }
        let barrier = self.pack.assets.registry.default_state("minecraft:barrier");
        // Each entry remembers the destination state it replaces, read
        // before anything is cleared or written: the non-strict final pass
        // hands it to `updateNeighboursOnBlockSet`.
        self.clone_enter(to_dim)?;
        for copy in &mut copies {
            copy.previous = self.world.block(copy.to[0], copy.to[1], copy.to[2]);
        }
        // The placement order: solids, then block entities, then the rest,
        // each list in scan order.
        let mut ordered: Vec<usize> = Vec::new();
        for kind in [Kind::Solid, Kind::BlockEntity, Kind::Other] {
            for (i, copy) in copies.iter().enumerate() {
                if copy.kind == kind {
                    ordered.push(i);
                }
            }
        }
        if moving {
            // `clearBlocksList`: the others first (added at the front, so in
            // reverse scan order), then the rest in scan order. Each goes to
            // a barrier under the suppressed flags, then to air.
            let clear: Vec<usize> = copies
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, c)| c.kind == Kind::Other)
                .map(|(i, _)| i)
                .chain(
                    copies
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.kind != Kind::Other)
                        .map(|(i, _)| i),
                )
                .collect();
            self.clone_enter(from_dim)?;
            if let Some(barrier) = barrier {
                for &i in &clear {
                    let from = copies[i].from;
                    self.place_state(from, barrier, true, false)?;
                }
            }
            let air = self.world.air;
            for &i in &clear {
                let from = copies[i].from;
                self.place_state(from, air, strict, false)?;
            }
            self.clone_enter(to_dim)?;
        }
        // CloneCommands.clone sets every destination to a barrier first (in
        // reverse placement order), so each copied state but a barrier
        // counts as placed.
        if let Some(barrier) = barrier {
            for &i in ordered.iter().rev() {
                let to = copies[i].to;
                self.discard_clone_loot(to);
                self.place_state(to, barrier, true, false)?;
            }
        }
        let mut count = 0;
        for &i in &ordered {
            let (to, s) = (copies[i].to, copies[i].state);
            if strict {
                self.place_state(to, s, true, false)?;
            } else {
                // `setBlock(pos, state, UPDATE_CLIENTS)`: no neighbour is
                // told yet; the final pass below tells them all at once,
                // with every cloned block in place.
                self.place_state(to, s, false, true)?;
            }
            // CloneCommands.clone counts a block only when Level.setBlock returned true.
            if self.clone_writable(to) && Some(s) != barrier {
                count += 1;
            }
        }
        // The block-entity pass: each entity's saved data loads onto its
        // freshly placed block, which is set again.
        for copy in &mut copies {
            if copy.kind == Kind::BlockEntity
                && let Some(payload) = copy.payload.take()
            {
                let (to, s) = (copy.to, copy.state);
                self.apply_clone_payload(to, payload, moving);
                let flags = if strict {
                    horizon_world::level::flags::UPDATE_CLIENTS
                        | horizon_world::level::flags::UPDATE_SKIP_ALL_SIDEEFFECTS
                } else {
                    horizon_world::level::flags::UPDATE_CLIENTS
                };
                self.level_set_with_flags(to, s, flags)
                    .map_err(|e| CommandError::new(Text::literal(e.to_string())))?;
            }
        }
        if !strict {
            for &i in ordered.iter().rev() {
                let (to, previous) = (copies[i].to, copies[i].previous);
                self.update_neighbours_on_block_set(to, previous)?;
            }
        }
        // LevelTicks.copyAreaFrom: the block ticks pending anywhere in the
        // source box go to the same offset in the destination, before the
        // command can fail on an empty count.
        {
            use horizon_core::position::BlockPos;
            self.block_ticks.blocks.copy_area(
                horizon_core::ticks::TickArea::new(
                    BlockPos::new(min[0], min[1], min[2]),
                    BlockPos::new(max[0], max[1], max[2]),
                ),
                BlockPos::new(dest[0] - min[0], dest[1] - min[1], dest[2] - min[2]),
            );
        }
        if count == 0 {
            return Err(err("commands.clone.failed", &[]));
        }
        Ok(count)
    }
}
