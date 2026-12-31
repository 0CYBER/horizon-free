use super::*;

impl crate::block_contact::InsideWalk for PlayerInside<'_, '_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    fn bounds_at(&self, at: Vec3) -> Aabb {
        self.m.player.dimensions.bounds(at)
    }
    fn is_alive(&self) -> bool {
        !self.m.player.health.dead_or_dying()
    }
    /// The block table and the chunk map's write cursor: the blocks the walk reads
    /// are the same while both are.
    fn world_stamp(&self) -> Option<(usize, (u64, u64))> {
        Some((
            self.m.assets.registry.installation_id(),
            self.m.scene.chunks.touch_cursor(),
        ))
    }
    fn block(&self, at: BlockPos) -> BlockStateId {
        self.m.scene.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: BlockStateId) -> bool {
        self.m.assets.registry.state(state).is_none_or(|d| {
            matches!(
                d.name.as_str(),
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            )
        })
    }
    /// `getEntityInsideCollisionShape` for the player: the whole block but for
    /// powder snow (its own collision shape), the filled cauldrons (their content
    /// column), the end portals and tripwires Horizon doesn't follow it into, and
    /// blocks inside the player's collision exclusions.
    fn inside_shape(
        &mut self,
        state: BlockStateId,
        p: BlockPos,
    ) -> crate::block_contact::InsideShape {
        use crate::block_contact::InsideShape;
        // A block a mod's collision exclusions reach is none to be inside (arismoko/horizon#3717).
        if self.m.player.collision_exclusions.spares(p) {
            return InsideShape::Empty;
        }
        let Some(definition) = self.m.assets.registry.state(state) else {
            return InsideShape::Full;
        };
        let name = definition.name.as_str();
        if matches!(name, "minecraft:end_portal" | "minecraft:tripwire") {
            return InsideShape::Empty;
        }
        let powder_snow = name == "minecraft:powder_snow";
        // A filled cauldron's content top in blocks: the lava's 15/16
        // (`LavaCauldronBlock.FILLED_SHAPE`), or a layered cauldron's
        // `getPixelContentHeight`, 6 + 3 per level (`FILLED_SHAPES`).
        let content_top = match name {
            "minecraft:lava_cauldron" => Some(15.0 / 16.0),
            "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron" => {
                let level = self
                    .m
                    .assets
                    .registry
                    .state(state)
                    .and_then(|s| s.properties.get("level"))
                    .and_then(|l| l.parse::<u8>().ok())
                    .unwrap_or(1);
                Some((6.0 + 3.0 * f64::from(level)) / 16.0)
            }
            _ => None,
        };
        if !(powder_snow || content_top.is_some()) {
            return InsideShape::Full;
        }
        // The powder snow's own collision shape (the whole block when it is
        // empty), or the cauldron's shape with its content on top.
        let context = self.m.context();
        let binding = self.m.collision_binding;
        let Ok(shape) =
            binding.collision_shape_with_context(&mut self.m.collisions(), state, p, &context)
        else {
            // A shape the query cannot answer is a block the walk cannot
            // test: not inside.
            return InsideShape::Empty;
        };
        if powder_snow && (shape.is_empty() || shape.boxes() == VoxelShape::block().boxes()) {
            return InsideShape::Full;
        }
        let offset = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
        let mut boxes: Vec<_> = shape.moved(offset).boxes().to_vec();
        if let Some(top) = content_top {
            // The cauldron's shape or its content, `Block.column(12, 4, top)`.
            boxes.push(Aabb::new(
                Vec3::new(2.0 / 16.0, 4.0 / 16.0, 2.0 / 16.0).add_vector(offset),
                Vec3::new(14.0 / 16.0, top, 14.0 / 16.0).add_vector(offset),
            ));
        }
        InsideShape::Boxes(boxes)
    }
    fn entity_inside(
        &mut self,
        p: BlockPos,
        state: BlockStateId,
        step: i32,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
    ) -> std::result::Result<(), Self::Error> {
        let Some(definition) = self.m.assets.registry.state(state) else {
            return Ok(());
        };
        let name = definition.name.as_str();
        // The server's early pass: only what `makeStuckInBlock` does there,
        // before the landing is checked. `server_stuck_in_blocks` keeps the
        // history for `server_block_damage`, so the part is NOT told here —
        // its one contact a tick, vanilla's `entityInside` count, comes from
        // the passes that follow.
        if self.pass == BlockPass::ServerStuck {
            let snow = name == "minecraft:powder_snow" && self.m.feet_in_powder_snow();
            if snow || matches!(name, "minecraft:cobweb" | "minecraft:sweet_berry_bush") {
                self.m.server_stuck_in_block();
            }
            return Ok(());
        }
        // The part's contact, mid-walk, where vanilla runs the block's own
        // `entityInside`; its writes join this step only when it answered.
        // Client and ServerDamage only: those passes each consume the moves
        // they walk, so no pass pair tells the part twice.
        self.m.mod_block_inside(state, p, precise, effects);
        // CactusBlock, CampfireBlock and the cauldrons' entityInside
        // (`entity.hurt`, the fire and the fill level), and WitherRoseBlock's
        // server-side effect.
        match name {
            "minecraft:cactus" => {
                self.m.environment_hurt("minecraft:cactus", 1.0)?;
            }
            "minecraft:lava_cauldron" => self.m.lava_cauldron_inside()?,
            "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron" => {
                self.m.layered_cauldron_inside(p);
            }
            "minecraft:wither_rose" => {
                self.m.player.events.push(MotionEvent::InsideWitherRose);
            }
            "minecraft:campfire" | "minecraft:soul_campfire" => {
                let lit = self
                    .m
                    .assets
                    .registry
                    .state(state)
                    .and_then(|s| s.properties.get("lit"))
                    .is_some_and(|v| v == "true");
                let damage = if name == "minecraft:campfire" {
                    1.0
                } else {
                    2.0
                };
                if lit {
                    self.m.environment_hurt("minecraft:campfire", damage)?;
                }
            }
            "minecraft:sweet_berry_bush" if self.damage_only() => {
                self.m.sweet_berry_bush_damage(state)?;
            }
            // HoneyBlock.entityInside: a server's player slides too, so its
            // fall distance resets (its client moves it).
            "minecraft:honey_block" => self.m.honey_block_inside(p)?,
            // PowderSnowBlock.entityInside's FREEZE and its server snowflake
            // (`ServerLevel.sendParticles`); EXTINGUISH joins it, as the block's
            // own burn-out does. The slowing is the client's
            // (`makeStuckInBlock`).
            "minecraft:powder_snow" => {
                if self.damage_only() {
                    self.m.powder_snow_snowflake(p);
                } else {
                    self.m.powder_snow_inside(p)?;
                }
                self.m.player.powder_snow_contact = Some(p);
                effects.apply(mod_api::InsideEffect::Freeze);
                effects.apply(mod_api::InsideEffect::Extinguish);
                // The burning player melts the snow it is told about, at the
                // contact, as vanilla destroys it there; the collector's
                // extinguish applies at the flush, after every contact.
                if self.m.player.fire_ticks > 0 && self.melt_step.is_none_or(|s| s == step) {
                    self.melt_step.get_or_insert(step);
                    self.m
                        .player
                        .events
                        .push(MotionEvent::PowderSnowMelt { pos: p });
                }
            }
            _ => {}
        }
        if !self.damage_only() {
            match name {
                "minecraft:cobweb" => self.m.web_inside(),
                "minecraft:sweet_berry_bush" => self.m.sweet_berry_bush_inside(state)?,
                "minecraft:bubble_column" => self.m.bubble_column_inside(state, p, precise)?,
                "minecraft:nether_portal" => self
                    .m
                    .player
                    .events
                    .push(MotionEvent::InsidePortal { pos: p }),
                _ => {}
            }
        }
        // Entity invokes ServerPlayer.onInsideBlock after BlockState.entityInside.
        self.m.player.events.push(MotionEvent::EnterBlock { state });
        Ok(())
    }
}
