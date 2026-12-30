//! Predicting what a use does before the server answers: placing, buckets, held uses.

use super::*;

impl Game<'_> {
    /// Another player of this level, whose copy passes every click (`Player.interactOn`).
    pub(super) fn is_level_player_body(&self, id: i32) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|r| r.level_players.contains_key(&id))
    }

    /// Whether a main-hand right click with `held` would end on the block hit, for the gameplay
    /// guide: what `remote_block_reacts` answers on its dry level.
    pub(super) fn block_takes_click_body(
        &mut self,
        hit: &super::super::Hit,
        held: Option<&ItemStack>,
    ) -> bool {
        self.remote_block_reacts(hit, held).0.consumes_action()
    }
    /// `InteractionResult.CONSUME` for this click: the block keeps it and does nothing, so the
    /// item in hand never gets it either (an empty flower pot, a pressed button).
    pub(super) fn block_swallows_click_body(
        &mut self,
        hit: &super::super::Hit,
        held: Option<&ItemStack>,
    ) -> bool {
        matches!(
            self.remote_block_reacts(hit, held).0,
            InteractionResult::Consume
        )
    }

    /// `remote_block_reacts` for one hand.
    pub(super) fn remote_block_reacts_body(
        &mut self,
        hit: &super::super::Hit,
        held: Option<&ItemStack>,
    ) -> (InteractionResult, DryUse) {
        self.remote_block_reacts_hand_body(Hand::Main, hit, held)
    }

    /// Whether the block hit takes a right click with `held` in `hand`
    /// (`BlockState.useItemOn`, then `useWithoutItem` for the main hand only):
    /// a door, a button, a container, and the blocks it changed. Vanilla's
    /// client runs it on its own level first; this runs it on a copy, and
    /// `predict_use` keeps the changes it predicts.
    pub(super) fn remote_block_reacts_hand_body(
        &mut self,
        hand: Hand,
        hit: &super::super::Hit,
        held: Option<&ItemStack>,
    ) -> (InteractionResult, DryUse) {
        // AbstractCauldronBlock.useItemOn (CauldronInteractions): a bucket,
        // bottle or dye the cauldron takes fills or lowers it, and the click
        // ends there instead of falling through to Item.use (which would
        // empty a water bucket into the face of the cauldron).
        if let Some(reacts) = self.remote_cauldron_reacts(hit, held) {
            return reacts;
        }
        if self.jukebox_takes(hit.pos, held) {
            return (InteractionResult::Success, DryUse::default());
        }
        // RespawnAnchorBlock.useItemOn: PASS when the main hand's turn leaves the
        // off hand's glowstone to charge the anchor, so useWithoutItem doesn't run
        // and the off hand's turn comes (glowstone in this hand charges it in
        // `use_item_on`).
        if hand == Hand::Main
            && !self.anchor_takes(hit.pos, held)
            && self.anchor_takes(hit.pos, self.offhand.as_ref())
        {
            return (InteractionResult::Pass, DryUse::default());
        }
        let state = self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
        let (block_name, vault_active) = self
            .pack
            .assets
            .registry
            .state(state)
            .map(|s| {
                (
                    s.name.clone(),
                    s.properties.get("vault_state").map(String::as_str) == Some("active"),
                )
            })
            .unwrap_or_default();
        let hive_full = self
            .hive_state(hit.pos)
            .is_some_and(|(honey, _)| honey == Some(5));
        // BeehiveBlock.useItemOn bottle branch: it runs on this client too
        // (`level.playSound(player, BOTTLE_FILL)` and `resetHoneyLevel` are
        // not server-gated), so predict the fill sound and the emptied hive
        // through the DryUse consumer. The bottle-to-honey-bottle swap is
        // the server's packet to confirm, as a cauldron fill's is. Shears
        // fall through to `client_block_use_answer` below (the shears
        // branch is server-only in vanilla).
        if hive_full && held.is_some_and(|s| &*s.item == "minecraft:glass_bottle") {
            let at = horizon_core::position::BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]);
            let changes = self
                .with_props(state, &[("honey_level", "0")])
                .map(|empty| vec![(at, empty)])
                .unwrap_or_default();
            let sounds = vec![(at, Arc::from("minecraft:item.bottle.fill"), 1.0, 1.0)];
            return (InteractionResult::Success, (changes, sounds));
        }
        let held_is_block_item = held
            .and_then(|s| self.items().get(&s.item))
            .is_some_and(|i| i.block.is_some());
        let can_modify = held.is_some_and(|s| match &*block_name {
            "minecraft:pumpkin" => {
                self.stack_shears(s, super::super::item_abilities::ability::SHEARS_CARVE)
            }
            "minecraft:copper_golem_statue" => self.is_axe(&s.item),
            "minecraft:tnt" => self.stack_fire_starter(s),
            _ => false,
        });
        if let Some(result) = client_block_use_answer(
            &block_name,
            vault_active,
            hive_full,
            held.map(|s| &*s.item),
            held_is_block_item,
            can_modify,
            || held.is_some_and(|s| self.remote_block_place_can_place(hit, s)),
        ) {
            return (result, DryUse::default());
        }
        // ComposterBlock.useItemOn: a compostable item on a composter below
        // level 8 is SUCCESS on the client too (only the server adds the
        // layer), so the other hand (a torch) is never tried.
        if self.composter_takes(hit.pos, held) {
            return (InteractionResult::Success, DryUse::default());
        }
        self.remote_block_template_hand_body(hand, hit, held, false)
    }

    /// `BlockPlaceContext.canPlace` on this client's level for `stack` clicked
    /// at `hit`: whether the clicked block or the block on `hit.face` can be
    /// replaced by `stack`.
    pub(in crate::game) fn remote_block_place_can_place(
        &mut self,
        hit: &super::super::Hit,
        stack: &ItemStack,
    ) -> bool {
        let ctx = horizon_world::level::PlaceContext {
            clicked_pos: horizon_core::position::BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]),
            face: horizon_core::geometry::Direction::ALL[face_direction(hit.face) as usize],
            hit: Vec3::new(hit.point[0], hit.point[1], hit.point[2]),
            inside: hit.inside,
            source: horizon_world::level::PlacementSource::Player {
                yaw: self.yaw,
                pitch: self.pitch,
                sneaking: self.remote_shift_down(),
            },
            item: stack.item.to_string(),
            can_use_game_master_blocks: self.can_use_game_master_blocks(),
        };
        self.with_placed_stack(stack, |b, level, live| {
            b.block_place_can_place_dry(&mut DryLevel::new(level), live, &ctx)
        })
    }

    /// `remote_block_template` for one hand.
    #[allow(dead_code)] // the mod API's point; the hand-aware one is what the game calls
    pub(super) fn remote_block_template_body(
        &mut self,
        hit: &super::super::Hit,
        held: Option<&ItemStack>,
        without_item: bool,
    ) -> (InteractionResult, DryUse) {
        self.remote_block_template_hand_body(Hand::Main, hit, held, without_item)
    }

    /// The shared dry-level boundary for a normal block use or the empty
    /// method requested by a canceled `BLOCK` phase's `TryWithEmptyHand`, for
    /// one hand.
    pub(super) fn remote_block_template_hand_body(
        &mut self,
        hand: Hand,
        hit: &super::super::Hit,
        held: Option<&ItemStack>,
        without_item: bool,
    ) -> (InteractionResult, DryUse) {
        use horizon_core::geometry::Direction;
        let face = match hit.face {
            [0, 1, 0] => Direction::Up,
            [0, -1, 0] => Direction::Down,
            [0, 0, -1] => Direction::North,
            [0, 0, 1] => Direction::South,
            [-1, 0, 0] => Direction::West,
            _ => Direction::East,
        };
        let player = self.use_context();
        self.with_block_use_level(|b, level, _| {
            let mut level = DryLevel::new(level);
            let hit = horizon_core::geometry::BlockHit {
                block: horizon_core::position::BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]),
                direction: face,
                location: horizon_core::geometry::Vec3::new(
                    hit.point[0],
                    hit.point[1],
                    hit.point[2],
                ),
                inside: hit.inside,
            };
            use horizon_world::level::{LevelAccess as _, classes::Class};
            let mut ticks = horizon_world::level::Ticks::default();
            let state = level.block_state(hit.block);
            let result = if without_item {
                b.use_without_item(&mut level, &mut ticks, state, hit, player)
            } else if hand == Hand::Main {
                b.use_item_on_branch(
                    &mut level,
                    &mut ticks,
                    state,
                    hit,
                    player,
                    held.map(|s| &*s.item),
                )
                .0
            } else {
                // `ServerPlayerGameMode.useItemOn`: only the main hand follows a
                // TRY_WITH_EMPTY_HAND with `useWithoutItem`.
                b.block_use_item_on(
                    &mut level,
                    &mut ticks,
                    state,
                    hit,
                    player,
                    held.map(|s| &*s.item),
                )
                .unwrap_or(InteractionResult::Pass)
            };
            // CakeBlock.useWithoutItem: when eating fails, an empty main hand
            // still consumes the click on plain cake without swinging.
            let result = if result == InteractionResult::Pass
                && hand == Hand::Main
                && held.is_none()
                && b.data(state).is(Class::Cake)
            {
                InteractionResult::Consume
            } else {
                result
            };
            let sounds = std::mem::take(&mut level.sounds);
            (result, (level.into_changes(), sounds))
        })
    }

    /// Apply a successful `BlockItem.place` under the packet that placed it.
    pub(super) fn predict_held_block(
        &mut self,
        hand: Hand,
        stack: &ItemStack,
        placed: &DryPlace,
        seq: i32,
    ) {
        self.predict_place(placed, seq);
        let pos = placed.0;
        self.apply_predicted_item([pos.x, pos.y, pos.z], stack);
        self.with_hand(hand, |g| {
            g.consume_placed_item(&*stack.item == "minecraft:powder_snow_bucket");
            g.swing_arm();
        });
    }

    /// MultiPlayerGameMode.useItemOn inside startPrediction, for a block item:
    /// the blocks `BlockItem.place` set at `pos` are placed on this client's
    /// level at once, so the next click of a fast bridge aims at them rather
    /// than past them (the server would refuse it). Its place sound is the
    /// placer's own (`playSound(player, ...)`: the server sends it to the
    /// others only).
    pub(super) fn predict_place_body(
        &mut self,
        (pos, changes): (&horizon_core::position::BlockPos, &DryChanges),
        seq: i32,
    ) {
        let ticks = self.ticks;
        if let Some(r) = self.remote.as_mut() {
            // set_block plays the place sound of the block at `placing`.
            r.placing = Some(([pos.x, pos.y, pos.z], ticks));
        }
        self.predict_blocks(changes, seq);
    }
    /// The blocks a use changed, set on this client's level and kept as
    /// predicted under the use's sequence until the server acknowledges it
    /// (`BlockStatePredictionHandler.retainKnownServerState`): a use the
    /// server refused goes back.
    pub(super) fn predict_blocks_body(&mut self, changes: &DryChanges, seq: i32) {
        let mut written = Vec::with_capacity(changes.len());
        for &(p, state) in changes {
            let pos = [p.x, p.y, p.z];
            let before = self.world.block(p.x, p.y, p.z);
            let here = self.player_position();
            if let Some(r) = self.remote.as_mut() {
                r.predictions
                    .entry(pos)
                    .and_modify(|e| e.sequence = seq)
                    .or_insert(Prediction {
                        sequence: seq,
                        state: before.0 as i32,
                        player_pos: here,
                    });
            }
            if let Some((previous, new)) = self.apply_block_write(pos, state.0 as i32) {
                written.push((pos, previous, new));
            }
        }
        for (pos, previous, new) in written {
            self.client_block_written(pos, previous, new, true);
        }
    }

    /// Run BlockItem.place on a disposable level: where it placed and the
    /// blocks it set. The real level supplies collision shapes and
    /// building-blocking entities; random draws, scheduled ticks and events
    /// stay in the preview. `ItemStack.useOn` runs it in adventure mode only
    /// when the used stack's `can_place_on` names the clicked block.
    pub(super) fn remote_can_place_body(
        &mut self,
        hit: &super::super::Hit,
        stack: &ItemStack,
    ) -> Option<DryPlace> {
        if !self.may_build() && !self.stack_can_place_on_in_adventure(stack, hit.pos) {
            return None;
        }
        self.preview_block_placement(hit, stack)
    }

    /// `BlockItem.place` after the caller has chosen the placement target.
    pub(super) fn preview_block_placement(
        &mut self,
        hit: &super::super::Hit,
        stack: &ItemStack,
    ) -> Option<DryPlace> {
        let ctx = horizon_world::level::PlaceContext {
            clicked_pos: horizon_core::position::BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]),
            face: horizon_core::geometry::Direction::ALL[face_direction(hit.face) as usize],
            hit: Vec3::new(hit.point[0], hit.point[1], hit.point[2]),
            inside: hit.inside,
            source: horizon_world::level::PlacementSource::Player {
                yaw: self.yaw,
                pitch: self.pitch,
                sneaking: self.remote_shift_down(),
            },
            item: stack.item.to_string(),
            can_use_game_master_blocks: self.can_use_game_master_blocks(),
        };
        let registry = &self.pack.assets.registry.clone();
        self.with_placed_stack(stack, |b, level, live| {
            let mut level = DryLevel::new(level);
            let mut ticks = horizon_world::level::Ticks::default();
            match b.place_block_dry(&mut level, live, &mut ticks, &ctx) {
                horizon_world::level::PlaceOutcome::Placed { pos, state } => {
                    // `BlockItem.updateBlockStateFromTag` runs inside
                    // `placeBlock` on this client too (`MultiPlayerGameMode.
                    // startPrediction` runs the placement locally): a picked
                    // hive's honey level previews here, not only once the
                    // server's block update lands. Applied through the dry
                    // level with `UPDATE_CLIENTS`, as the host applies it, so
                    // the shape updates the write causes (the upper door
                    // half's correction) are previewed too; the changes stay
                    // dry until the server acknowledges the use.
                    let placed =
                        super::super::block_items::item_block_state_in(registry, state, stack);
                    if placed != state {
                        b.set_block_dry(
                            &mut level,
                            live,
                            &mut ticks,
                            pos,
                            placed,
                            horizon_world::level::flags::UPDATE_CLIENTS,
                        );
                    }
                    Some((pos, level.into_changes()))
                }
                horizon_world::level::PlaceOutcome::Failed
                | horizon_world::level::PlaceOutcome::FailedTooHigh { .. } => None,
            }
        })
    }

    /// `MultiPlayerGameMode.useItem`'s local `ItemStack.use` for a bucket:
    /// `BucketItem.use` picks its own target and runs `pickupBlock` or
    /// `emptyContents` on this client's level inside `startPrediction`, so
    /// its success (which decides `itemUsed`) and the blocks it changes are
    /// the client's own. A fill into a waterloggable block changes nothing
    /// here: `SimpleWaterloggedBlock.placeLiquid` tests `isClientSide` and
    /// leaves the block update to the server.
    pub(super) fn remote_use_bucket_body(
        &mut self,
        stack: &ItemStack,
    ) -> (bool, Option<DryChanges>, Vec<DrySound>) {
        // `BucketItem.use`: `level.mayInteract` and `mayUseItemAt`.
        // `Player.mayUseItemAt` tests the clicked block against `can_place_on`.
        if !self.may_build() {
            let aim = if &*stack.item == "minecraft:bucket" {
                self.bucket_hit()
            } else {
                self.pick_without_ghosts()
            };
            if !aim.is_some_and(|hit| self.can_place_on_in_adventure(hit.pos)) {
                return (false, None, Vec::new());
            }
        }
        if &*stack.item == "minecraft:bucket" {
            let Some(hit) = self.bucket_hit() else {
                return (false, None, Vec::new());
            };
            let pos = horizon_core::position::BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]);
            let creative = self.creative;
            return self.with_level(|b, level, ticks| {
                let mut level = DryLevel::new(level);
                let picked = b.bucket_pickup(&mut level, ticks, pos, creative);
                let mut sounds = std::mem::take(&mut level.sounds);
                // `BucketItem.use`: `player.playSound(getPickupSound)` — the
                // actor hears this client's copy only (the server leaves the
                // actor out), powder snow's fill included.
                if picked == Some("minecraft:powder_snow_bucket") {
                    sounds.push((
                        pos,
                        Arc::from("minecraft:item.bucket.fill_powder_snow"),
                        1.0,
                        1.0,
                    ));
                }
                (picked.is_some(), Some(level.into_changes()), sounds)
            });
        }
        let Some((content, sound, _)) = self.predicted_bucket_contents(stack) else {
            return (false, None, Vec::new());
        };
        let Some(hit) = self.pick_without_ghosts() else {
            return (false, None, Vec::new());
        };
        let target = self.bucket_target(content, &hit);
        let pos = horizon_core::position::BlockPos::new(target[0], target[1], target[2]);
        let [x, y, z] = hit.beside();
        let beside = Some(horizon_core::position::BlockPos::new(x, y, z));
        let sneaking = self.remote_shift_down();
        let creative = self.creative;
        // A lit campfire at either place the pour can land, before the
        // water puts it out (`CampfireBlock.placeLiquid`).
        let douse_target = self.lit_campfire_signal(target);
        let douse_beside = self.lit_campfire_signal(hit.beside());
        let (succeeded, changes, sounds, emptied_at) = self.with_level(|b, level, ticks| {
            let mut level = DryLevel::new(level);
            let emptied = b.bucket_empty(
                &mut level, ticks, pos, beside, content, sound, sneaking, creative,
            );
            // Water poured into a liquid container (where it went, which may
            // be the block beside a refusing one) fills it server-side only.
            let client_change = !(content.is_water()
                && emptied.is_some_and(|at| {
                    use horizon_world::level::LevelAccess as _;
                    b.is_liquid_container(level.block_state(at))
                }));
            let sounds = std::mem::take(&mut level.sounds);
            (
                emptied.is_some(),
                client_change.then(|| level.into_changes()),
                sounds,
                emptied,
            )
        });
        // `CampfireBlock.douse` draws its twenty puffs on the pouring
        // player's own client only, as the shovel's are in
        // `predict_campfire_douse`; where water evaporates the pour hisses
        // away instead and puts nothing out.
        if succeeded
            && content.is_water()
            && !self.dimension_type().water_evaporates
            && let Some(at) = emptied_at
        {
            let pos = [at.x, at.y, at.z];
            let signal = if pos == target {
                douse_target
            } else if pos == hit.beside() {
                douse_beside
            } else {
                None
            };
            if let Some(signal) = signal {
                self.campfire_douse_puffs(pos, signal);
            }
        }
        (succeeded, changes, sounds)
    }

    /// Whether `held`'s `Item.use` needs a target this client sees none of
    /// (not SUCCESS): BucketItem.use (a fluid source or powder snow to pick
    /// up through `ClipContext.Fluid.SOURCE_ONLY`, a block to empty a full
    /// one against, `mayUseItemAt`), BottleItem.use (water to fill from) and
    /// BoatItem.use (a block or fluid surface with room for the boat).
    pub(super) fn use_finds_no_target_body(&self, held: &ItemStack) -> bool {
        let id = &*held.item;
        let facts = |pos: [i32; 3]| {
            self.res
                .facts()
                .get(self.world.block(pos[0], pos[1], pos[2]))
        };
        let source = |want: Option<Fluid>| {
            let fluid_hit = self.pick_fluid();
            // pick_fluid tests a waterlogged block's water, not its outline, but
            // the SOURCE_ONLY ray stops at both (and the block is a BucketPickup).
            if let Some(hit) = self.pick_without_ghosts()
                && facts(hit.pos).waterlogged
            {
                let eye = self.aim().map_or(hit.point, |(eye, _)| eye);
                let d = |p: [f64; 3]| (0..3).map(|a| (p[a] - eye[a]).powi(2)).sum::<f64>();
                if fluid_hit
                    .as_ref()
                    .is_none_or(|fluid| d(fluid.point) >= d(hit.point))
                {
                    return want.is_none_or(|want| want == Fluid::Water);
                }
            }
            fluid_hit.is_some_and(|hit| {
                let f = facts(hit.pos);
                let fluid = f.fluid != Fluid::None && f.fluid_level == 8 && !f.fluid_falling;
                match want {
                    Some(want) => fluid && f.fluid == want,
                    None => fluid || self.is_powder_snow(hit.pos),
                }
            })
        };
        // SolidBucketItem only has useOn: its use is Item.use's PASS.
        if id == "minecraft:powder_snow_bucket" {
            return true;
        }
        if id == "minecraft:bucket" {
            return !self.may_build() || !source(None);
        }
        if horizon_client::items::bucket_contents(id).is_some() {
            return !self.may_build() || self.pick_without_ghosts().is_none();
        }
        if id == "minecraft:glass_bottle" {
            // A dragon's breath cloud never counts here: its owner is not
            // synced, so this client's BottleItem.use finds none and PASSes;
            // the packet still goes and the server fills the bottle.
            return !source(Some(Fluid::Water));
        }
        if super::super::boats::any_boat_wood(id).is_some() {
            return self.boat_to_place(held).is_none();
        }
        false
    }
    /// `Item.use` runs on the client too (MultiPlayerGameMode.useItem): an
    /// item held in use until the button lets go starts being used here, so
    /// that letting go sends RELEASE_USE_ITEM (Minecraft.handleKeybinds) and
    /// the server ends the use: a bow or a trident is let go, a crossbow's
    /// charge ends, a shield is lowered, a spyglass stops scoping. Their
    /// sounds, loaded arrows and thrown tridents come from the server.
    /// False when the use FAILs here: a bow or an uncharged crossbow with
    /// nothing to shoot.
    pub(super) fn remote_start_held_use_body(&mut self, held: &ItemStack) -> bool {
        if self.using.is_some() {
            return true;
        }
        let bundle = self.items().get(&held.item).is_some_and(|i| i.bundle);
        let bow = self
            .items()
            .get(&held.item)
            .is_some_and(|i| i.is("minecraft:bow"));
        let start = match &*held.item {
            // BundleItem.use: always starts; the server drops the contents.
            _ if bundle => true,
            // BowItem.use: with an arrow, or in creative.
            _ if bow => self.get_projectile(held).is_some() || self.creative,
            // CrossbowItem.use: charging when not charged and with ammunition;
            // a charged one shoots on the server.
            "minecraft:crossbow" => {
                if held.data().is_some_and(|d| !d.charged.is_empty()) {
                    return true;
                }
                self.get_projectile(held).is_some()
            }
            // TridentItem.use: not about to break, Riptide only in water or rain.
            "minecraft:trident" => {
                // FAIL: no dip, and the off hand gets its turn.
                return self.use_trident(held);
            }
            // SpyglassItem.use (its sound is the server's).
            "minecraft:spyglass" => true,
            // InstrumentItem.use: the horn plays here too (`playSound(player, ...)`
            // skips the player's own client), the server's copy tells the others.
            "minecraft:goat_horn" => {
                self.remote_use_instrument(held);
                return true;
            }
            // EnderEyeItem.use: startUsingItem unless an End portal frame is
            // aimed at, with or without a stronghold to throw the eye at.
            "minecraft:ender_eye" => !self.aims_at_end_portal_frame(),
            // Item.use: a kinetic weapon starts being used.
            id if horizon_client::spear::Kinetic::of(id).is_some() => true,
            // ShieldItem.use: anything that blocks attacks, off cooldown.
            // Item.use: a consumable or `blocks_attacks` the server's patch
            // adds starts the use (Consumable.startConsuming, startUsingItem).
            _ => {
                if !self.raise_shield(self.held_slot()) && self.patched_held_use(held) {
                    self.start_using_item();
                }
                return true;
            }
        };
        if start {
            self.start_using_item();
        }
        start || !bow && &*held.item != "minecraft:crossbow"
    }
    /// `InstrumentItem.use` on this client: unless the horn is on cooldown,
    /// it is held up, plays its sound at the player and starts its cooldown.
    /// No wear here: vanilla's `ItemStack.hurtAndBreak` only applies damage on
    /// the server (`owner.level() instanceof ServerLevel`), so the client's
    /// durability bar moves when the server's slot update arrives, not at the
    /// click.
    pub(super) fn remote_use_instrument_body(&mut self, held: &ItemStack) {
        let Some(instrument) = self.items().instrument(held) else {
            return;
        };
        let group = horizon_client::cooldowns::group(held, None);
        if self.cooldowns.is_on_cooldown(&group) {
            return;
        }
        self.start_using_item();
        self.play_player_bound_sound(&instrument.sound, 2, instrument.range / 16.0, 1.0, true);
        if instrument.use_duration > 0.0 {
            self.add_cooldown(group, instrument.use_ticks());
        }
    }
    /// Whether `stack` stays in use until the button lets go (bows,
    /// crossbows, tridents, spyglasses, shields, eyes of ender, whose
    /// `getUseDuration` 0 never counts down to the end) or the server ends
    /// it (a mod's item): its use only counts ticks here.
    pub(super) fn held_until_released_body(&self, stack: &ItemStack) -> bool {
        if self.mod_use(stack) {
            return true;
        }
        self.items()
            .get(&stack.item)
            .is_some_and(|i| i.is("minecraft:bow"))
            || matches!(
                &*stack.item,
                "minecraft:crossbow"
                    | "minecraft:trident"
                    | "minecraft:spyglass"
                    | "minecraft:ender_eye"
            )
            || horizon_client::spear::Kinetic::of(&stack.item).is_some()
            || self.blocks_attacks(stack).is_some()
            || self.patched_held_use(stack)
    }
    /// Whether the server's patch gives `stack`, an item with no consumable
    /// of its own, a `consumable` with a use time or `blocks_attacks` (a
    /// sword made to block): `Item.use` starts a use of it
    /// (`Consumable.startConsuming`, `startUsingItem`) that lasts until the
    /// button lets go or the server stops it, as the client's
    /// `LivingEntity.updateUsingItem` never completes one.
    pub(super) fn patched_held_use_body(&self, stack: &ItemStack) -> bool {
        let (ticks, blocks) = horizon_client::item_sync::patched_use(stack);
        match ticks {
            Some(ticks) => {
                ticks > 0
                    && self
                        .items()
                        .get(&stack.item)
                        .is_none_or(|i| i.consumable.is_none())
            }
            // `Item.use` asks the consumable first: `blocks_attacks` counts for a
            // stack without one, or whose own the server took away.
            None => blocks && self.consumable(stack).is_none(),
        }
    }

    /// The rest of Minecraft.startUseItem once the main hand's target passed:
    /// the main hand's item, then the off hand's turn (its block, its item).
    /// The server does each packet's part with that packet's hand only.
    pub(super) fn remote_use_hands_body(&mut self, attempt: mod_api::InteractionAttempt) {
        // Nothing in the crosshair: an empty hand's click is heard, by mods only.
        let miss = mod_api::__private::listened(mod_api::HookId::RightClickEmpty)
            && !self.entity_targeted()
            && self.pick().is_none();
        if miss && self.held().is_none() {
            self.native_right_click_empty(Hand::Main);
        }
        // A successful Item.use always drops the hand (LocalPlayer.itemUsed).
        if self.remote_use_item(Hand::Main) {
            self.heights.item_used(Hand::Main);
            self.suppress_legacy_block();
            return;
        }
        // The off hand's turn: the event again, then the entity or the block.
        if let Some(swing) = self
            .native_interaction(InteractionKey::Use, Hand::Off, attempt)
            .canceled_swing()
        {
            if swing {
                self.with_hand(Hand::Off, Game::swing_arm);
            }
            self.suppress_legacy_block();
            return;
        }
        let off_target = if self.remote_use_targets_entity() {
            self.remote_use_entity(Hand::Off)
        } else {
            self.remote_use_block(Hand::Off)
        };
        if off_target {
            self.suppress_legacy_block();
            return;
        }
        if miss && self.offhand.is_none() {
            self.native_right_click_empty(Hand::Off);
        }
        if self.remote_use_item(Hand::Off) {
            self.heights.item_used(Hand::Off);
            if !self.is_using_offhand_shield() {
                self.suppress_legacy_block();
            }
        }
    }
    /// `LivingEntity.updatingUsingItem` on a server client: an item held in
    /// use (`held_until_released`), and a consumable's eating animation and
    /// its crumbs until the server's USE_ITEM_COMPLETE. The server sends the
    /// stack, its hunger and the sounds.
    pub(super) fn remote_tick_using_body(&mut self) {
        let Some((slot, ticks)) = self.using else {
            // A mod's use the game reset (the server stopping the use...).
            self.end_mod_use();
            return;
        };
        let stack = self.stack_in(slot).cloned();
        // The use stops when the hand no longer holds the item it began with
        // (ItemStack.isSameItem).
        // Start tracking from the stack the use began with (the snapshot
        // `start_using_item` or the server's start packet left), not from
        // whatever the slot holds on the first tick: a slot update in
        // between must stop the original stack's use, checked below too.
        let started = self.use_start.item.clone();
        if let Some(r) = self.remote.as_mut() {
            if ticks == 0 {
                r.use_item = started.or_else(|| stack.clone());
            }
            if r.use_item.as_ref().map(|s| &s.item) != stack.as_ref().map(|s| &s.item) {
                let prev = r.use_item.take();
                let hand = self.used_hand().unwrap_or(self.hand);
                let time_left = super::super::item_use::ticks_left(self.use_duration, ticks);
                self.using = None;
                self.end_mod_use();
                if let Some(prev) = prev
                    && stack.is_some()
                {
                    self.stopped_using(&prev, None, hand, time_left);
                }
                return;
            }
        }
        // Another hotbar slot picked: LivingEntity.updatingUsingItem sees a
        // different stack in the hand. The off hand keeps its item.
        let in_hand = slot == self.selected || slot == super::super::shield::OFFHAND_SLOT;
        // A mod's item: held until the button lets go, counted for the mod.
        if self.mod_use_tick(slot, ticks, !self.right || !in_hand) {
            return;
        }
        if !in_hand {
            let prev = self
                .remote
                .as_mut()
                .and_then(|r| r.use_item.take())
                .or(stack);
            let hand = self.used_hand().unwrap_or(self.hand);
            let time_left = super::super::item_use::ticks_left(self.use_duration, ticks);
            self.using = None;
            if let Some(prev) = prev {
                self.stopped_using(&prev, None, hand, time_left);
            }
            return;
        }
        // updatingUsingItem runs here too: a use a mod's tick ran out stays
        // frozen until let go (RELEASE_USE_ITEM) or the server finishes it.
        if let Some(s) = stack.as_ref().filter(|_| in_hand)
            && !self.use_item_ticked(s, ticks)
        {
            return;
        }
        // BrushItem.onUseTick: with no block aimed the use ends (the server
        // ends it too); a stroke shows its dust. Its sounds are the server's.
        if stack
            .as_ref()
            .is_some_and(|s| &*s.item == "minecraft:brush")
        {
            let elapsed = ticks + 1;
            let hit = self.pick_without_ghosts().filter(|_| in_hand);
            if let Some(hit) = &hit
                && elapsed % 10 == 5
            {
                self.brush_dust(hit, slot == super::super::shield::OFFHAND_SLOT);
            }
            if hit.is_none() && in_hand {
                self.send_action(6);
            }
            // Losing the target (or running out the 200 ticks) ends the
            // use here, as the player's own server ends it: notify the
            // brush's part instead of clearing `using` silently.
            let ended = hit.is_none() || elapsed >= 200;
            let hand = self.used_hand().unwrap_or(self.hand);
            let time_left = super::super::item_use::ticks_left(self.use_duration, ticks);
            let prev = ended.then(|| {
                self.remote
                    .as_mut()
                    .and_then(|r| r.use_item.take())
                    .or_else(|| stack.clone())
            });
            self.using = hit.and(Some((slot, elapsed))).filter(|_| elapsed < 200);
            if let Some(prev) = prev.flatten() {
                self.stopped_using(&prev, None, hand, time_left);
            }
            return;
        }
        // A bundle's 200-tick use ends with the server's entity event 9, not here.
        if stack
            .as_ref()
            .is_some_and(|s| self.items().get(&s.item).is_some_and(|i| i.bundle))
        {
            self.using = in_hand.then_some((slot, ticks + 1));
            return;
        }
        // A drawn bow, a charging crossbow, a raised shield...: held until
        // the button lets go.
        if let Some(s) = stack.as_ref().filter(|s| self.held_until_released(s)) {
            if in_hand && (self.mod_use(s) || self.blocks_attacks(s).is_some()) {
                self.item_on_use_tick(s, ticks);
            }
            self.using = in_hand.then_some((slot, ticks + 1));
            return;
        }
        // A goat horn is held up for its instrument's use duration.
        if let Some(duration) = stack
            .as_ref()
            .and_then(|s| self.items().instrument(s))
            .map(|i| i.use_ticks().max(0) as u32)
        {
            if in_hand && ticks + 1 >= duration {
                // Natural completion, as on the player's own server: the
                // server's completion handler needs an active use, so
                // notify here, once, instead of clearing silently.
                let hand = self.used_hand().unwrap_or(self.hand);
                let prev = self
                    .remote
                    .as_mut()
                    .and_then(|r| r.use_item.take())
                    .or_else(|| stack.clone());
                self.using = None;
                if let Some(prev) = prev {
                    self.stopped_using(&prev, None, hand, 0);
                }
            } else {
                self.using = (in_hand && ticks + 1 < duration).then_some((slot, ticks + 1));
            }
            return;
        }
        let consumable = stack.as_ref().and_then(|s| self.consumable(s));
        let (Some(stack), Some(consumable)) = (stack, consumable) else {
            self.using = None;
            return;
        };
        // Button release belongs to the next handleKeybinds phase, which
        // sends RELEASE_USE_ITEM. Do not silently clear a use begun by a
        // quick press/release between ticks.
        if !in_hand {
            self.using = None;
            return;
        }
        // Consumable.startConsuming eats one with no use time at once, without
        // a use (nor a USE_ITEM_COMPLETE).
        if consumable.ticks() <= 0 {
            self.using = None;
            return;
        }
        // Consumable.shouldEmitParticlesAndSounds, as in tick_used_item. The
        // countdown goes on past zero (LivingEntity.updateUsingItem completes
        // only on the server) until the server's USE_ITEM_COMPLETE.
        // getUseItemRemainingTicks: the duration this use started with.
        let remaining = self.use_duration - ticks as i32;
        if consumable.should_emit(remaining) {
            // `emit_consume` plays the eat sound and spawns the bites (when the
            // item has consume particles), as `tick_used_item` does on the
            // player's own server.
            self.emit_consume(&consumable, &stack, 5);
        }
        self.item_on_use_tick(&stack, ticks);
        self.using = Some((slot, ticks + 1));
    }
    /// `Player.handleEntityEvent(9)`: `completeUsingItem` on the client. A consumable's last crumbs, and FoodProperties.onConsume,
    /// which runs on the client too (Consumable.onConsume calls its
    /// ConsumableListeners on both sides): the client's FoodData eats at once,
    /// so a held right click finds `Player.canEat` false instead of starting
    /// another bite before the server's ClientboundSetHealth arrives.
    pub(super) fn remote_complete_using_body(&mut self) {
        let Some((slot, _)) = self.using.take() else {
            return;
        };
        if let Some(r) = self.remote.as_mut() {
            r.use_item = None;
        }
        let Some(stack) = self.stack_in(slot).cloned() else {
            return;
        };
        let Some(info) = self.items().get(&stack.item).cloned() else {
            return;
        };
        // Consumable.onConsume's emitParticlesAndSounds(16): the last crumbs
        // and bite, which the server plays for the others only.
        if let Some(consumable) = self.consumable(&stack) {
            self.emit_consume(&consumable, &stack, 16);
        }
        if let Some((nutrition, saturation)) = horizon_client::item_sync::food(&stack, info.food)
            && let Some(r) = self.remote.as_mut()
        {
            // FoodData.eat(nutrition, saturation), as finish_consuming does;
            // the next ClientboundSetHealth replaces it.
            let (_, food, sat) = &mut r.health;
            *food = (*food + nutrition as i32).clamp(0, 20);
            *sat = (*sat + saturation).clamp(0.0, *food as f32);
            self.apply_remote_health();
        }
        // applyAfterUseComponentSideEffects, then LivingEntityUseItemEvent.Finish.
        self.remote_use_item_finished(slot, &stack, &info);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::{geometry::Direction, position::BlockPos, random::LegacyRandom};
    use horizon_world::{
        fluid::FluidState,
        level::{LevelAccess, PlacementContext, PlacementSource},
        registry::BlockStateId,
    };

    #[test]
    #[ignore = "daily"]
    fn fluid_placement_predicts_the_source_above_the_clicked_floor() {
        use crate::game::native_entity_refs::tests::with_client_game;
        use crate::game::remote::tests::{connect_menu_test, spawn_menu_test};

        with_client_game(|game| {
            let _connection = connect_menu_test(game);
            spawn_menu_test(game);
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(0, 0));
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let water = registry.default_state("minecraft:water").unwrap();
            let pad = registry.default_state("minecraft:lily_pad").unwrap();
            game.world.set(0, 62, 0, stone).unwrap();
            game.world.set(0, 63, 0, water).unwrap();
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 65.0, 0.5)).unwrap());
            game.yaw = 0.0;
            game.pitch = 90.0;
            *game.held_mut() = Some(ItemStack::new("minecraft:lily_pad", 2));
            assert_eq!(game.pick().unwrap().pos, [0, 62, 0]);
            assert!(
                !game.remote_use_block(Hand::Main),
                "the click reaches UseItem"
            );
            assert_eq!(game.world.block(0, 64, 0), game.world.air);
            assert!(game.remote_use_item(Hand::Main));
            assert_eq!(game.world.block(0, 63, 0), water);
            assert_eq!(game.world.block(0, 64, 0), pad);
            assert_eq!(game.held().unwrap().count, 1);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn fluid_placement_prediction_uses_server_support_tags() {
        use crate::game::native_entity_refs::tests::with_client_game;
        use crate::game::remote::tests::{connect_menu_test, spawn_menu_test};
        use horizon_protocol::packets::configuration::{RegistryTags, TagEntry, UpdateTags};

        with_client_game(|game| {
            let _connection = connect_menu_test(game);
            spawn_menu_test(game);
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(0, 0));
            let registry = &game.pack.assets.registry;
            let lava = registry.default_state("minecraft:lava").unwrap();
            let pad = registry.default_state("minecraft:lily_pad").unwrap();
            game.world.set(0, 63, 0, lava).unwrap();
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 65.0, 0.5)).unwrap());
            game.yaw = 0.0;
            game.pitch = 90.0;
            *game.held_mut() = Some(ItemStack::new("minecraft:lily_pad", 2));

            let builtin = &game.remote.as_ref().unwrap().builtin;
            let id = builtin
                .get("minecraft:fluid")
                .unwrap()
                .id("minecraft:lava")
                .unwrap();
            game.remote_update_tags(&UpdateTags {
                registries: vec![RegistryTags {
                    registry: "minecraft:fluid".into(),
                    tags: vec![TagEntry {
                        name: "minecraft:supports_lily_pad".into(),
                        ids: vec![id],
                    }],
                }],
            });
            assert!(game.remote_use_item(Hand::Main));
            assert_eq!(game.world.block(0, 63, 0), lava);
            assert_eq!(game.world.block(0, 64, 0), pad);
            assert_eq!(game.held().unwrap().count, 1);
        });
    }

    #[test]
    fn dry_level_forwards_mod_placement_and_survival_rules() {
        const MOD_DEFAULT: BlockStateId = BlockStateId(10);
        const MOD_ROTATED: BlockStateId = BlockStateId(11);
        const VANILLA_STONE: BlockStateId = BlockStateId(20);
        const REFUSED_PLACE: BlockPos = BlockPos::new(1, 65, 1);
        const REFUSED_SURVIVE: BlockPos = BlockPos::new(3, 65, 1);
        const ALLOWED: BlockPos = BlockPos::new(5, 65, 1);

        struct MockClientLevel {
            obstructed: bool,
        }
        impl horizon_world::level::BlockEntityNeighbors for MockClientLevel {}
        impl LevelAccess for MockClientLevel {
            fn block_state(&self, _: BlockPos) -> BlockStateId {
                BlockStateId(0)
            }
            fn set_raw(&mut self, _: BlockPos, _: BlockStateId) -> Option<BlockStateId> {
                panic!("dry prediction must not write to the backing level")
            }
            fn is_loaded(&self, _: BlockPos) -> bool {
                true
            }
            fn is_client_side(&self) -> bool {
                true
            }
            fn is_unobstructed(&self, _: BlockPos, _: BlockStateId) -> bool {
                !self.obstructed
            }
            fn random(&mut self) -> &mut LegacyRandom {
                panic!("dry prediction must not draw from the backing level")
            }
            fn game_time(&self) -> i64 {
                0
            }
            fn before_state_for_placement(
                &self,
                _ticks: &horizon_world::level::Ticks,
                state: BlockStateId,
                context: &PlacementContext,
                _fluid: FluidState,
                answer: &mut Option<Option<BlockStateId>>,
            ) {
                if state != MOD_DEFAULT {
                    return;
                }
                *answer = if context.pos == REFUSED_PLACE {
                    Some(None)
                } else {
                    Some(Some(MOD_ROTATED))
                };
            }
            fn before_can_survive(
                &self,
                _ticks: &horizon_world::level::Ticks,
                pos: BlockPos,
                state: BlockStateId,
                survives: &mut Option<bool>,
            ) {
                if state != MOD_DEFAULT && state != MOD_ROTATED {
                    return;
                }
                *survives = Some(pos != REFUSED_SURVIVE);
            }
        }

        let context_at = |pos: BlockPos| PlacementContext {
            pos,
            hit_pos: BlockPos::new(pos.x, pos.y - 1, pos.z),
            face: Direction::Up,
            hit: Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y),
                f64::from(pos.z) + 0.5,
            ),
            inside: false,
            source: PlacementSource::Player {
                yaw: 0.0,
                pitch: 0.0,
                sneaking: false,
            },
            item: "test:mod_block".into(),
            replace_clicked: false,
        };

        let base = MockClientLevel { obstructed: false };
        let preview = DryLevel::new(&base);
        let ticks = horizon_world::level::Ticks::default();

        let mut refused_place = None;
        preview.before_state_for_placement(
            &ticks,
            MOD_DEFAULT,
            &context_at(REFUSED_PLACE),
            FluidState::EMPTY,
            &mut refused_place,
        );
        assert_eq!(refused_place, Some(None));

        let mut allowed_place = None;
        preview.before_state_for_placement(
            &ticks,
            MOD_DEFAULT,
            &context_at(ALLOWED),
            FluidState::EMPTY,
            &mut allowed_place,
        );
        assert_eq!(allowed_place, Some(Some(MOD_ROTATED)));

        let mut vanilla_place = None;
        preview.before_state_for_placement(
            &ticks,
            VANILLA_STONE,
            &context_at(ALLOWED),
            FluidState::EMPTY,
            &mut vanilla_place,
        );
        assert_eq!(vanilla_place, None);

        let mut refused_survive = None;
        preview.before_can_survive(&ticks, REFUSED_SURVIVE, MOD_ROTATED, &mut refused_survive);
        assert_eq!(refused_survive, Some(false));

        let mut allowed_survive = None;
        preview.before_can_survive(&ticks, ALLOWED, MOD_ROTATED, &mut allowed_survive);
        assert_eq!(allowed_survive, Some(true));

        let mut vanilla_survive = None;
        preview.before_can_survive(&ticks, REFUSED_SURVIVE, VANILLA_STONE, &mut vanilla_survive);
        assert_eq!(vanilla_survive, None);

        assert!(preview.is_unobstructed(ALLOWED, MOD_ROTATED));
        let blocked = MockClientLevel { obstructed: true };
        assert!(!DryLevel::new(&blocked).is_unobstructed(ALLOWED, MOD_ROTATED));
    }

    #[test]
    #[ignore = "daily"]
    fn client_dry_prediction_respects_mod_placement_and_survival_rules() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
        use mod_api::{BlockPart, CanSurviveEvent, LevelHost, Registrar, StateForPlacementEvent};

        let selector = "game::remote::use_prediction::tests::client_dry_prediction_respects_mod_placement_and_survival_rules";
        if run_fresh_cases(
            selector,
            "HORIZON_MOD_BLOCK_PREDICTION_CHILD",
            &["prediction"],
        ) {
            return;
        }

        const REFUSED_PLACE: [i32; 3] = [1, 65, 1];
        const REFUSED_SURVIVE: [i32; 3] = [3, 65, 1];
        const ALLOWED: [i32; 3] = [5, 65, 1];
        const VANILLA: [i32; 3] = [7, 65, 1];

        #[derive(Clone)]
        struct ModRule;
        #[mod_api::horizon_part]
        impl BlockPart for ModRule {
            fn state_for_placement(
                &self,
                level: &dyn LevelHost,
                event: &mut StateForPlacementEvent<'_>,
            ) -> Option<Option<mod_api::BlockState>> {
                if [
                    event.context.pos.x,
                    event.context.pos.y,
                    event.context.pos.z,
                ] == REFUSED_PLACE
                {
                    return Some(None);
                }
                let rotated = level.state_with_property(event.state, "axis", "x")?;
                Some(Some(rotated))
            }
            fn can_survive(&self, _: &dyn LevelHost, event: &mut CanSurviveEvent) -> Option<bool> {
                Some([event.pos.x, event.pos.y, event.pos.z] != REFUSED_SURVIVE)
            }
        }
        struct Mod;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Mod {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                let key = r.block_key("minecraft:oak_log");
                r.block_part(key, ModRule);
            }
        }

        let mods: mod_api::Mods =
            vec![mod_api::ModEntry::new("mod_place_rule", Box::new(Mod))].into();
        mod_platform::testing::with_mods(mods.clone(), || {
            crate::game::api_values::install_parts(&mods).unwrap();
            with_client_game(|game| {
                let (client, _server) = horizon_protocol::connection::Pipe::pair();
                game.connect_local(client, "ModBlockPrediction").unwrap();
                let spawn = play::SpawnInfo {
                    dimension_type: 0,
                    dimension: "minecraft:overworld".into(),
                    game_type: 1,
                    previous_game_type: None,
                    flat: true,
                    last_death: None,
                    portal_cooldown: 0,
                    sea_level: 63,
                };
                game.enter_remote_dimension(
                    &spawn,
                    false,
                    horizon_client::level_loading::Reason::Other,
                );
                game.remote.as_mut().unwrap().logged_in = true;
                assert!(!game.native_authoritative());
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let registry = &game.pack.assets.registry;
                let air = game.res.facts().air;
                let stone = registry.default_state("minecraft:stone").unwrap();
                let expected_log = registry
                    .id_by_properties("minecraft:oak_log", &[("axis", "x")])
                    .unwrap();
                for x in [REFUSED_PLACE[0], REFUSED_SURVIVE[0], ALLOWED[0], VANILLA[0]] {
                    game.world.set(x, 64, 1, stone).unwrap();
                }
                let hit_above = |target: [i32; 3]| crate::game::Hit {
                    pos: [target[0], target[1] - 1, target[2]],
                    face: [0, 1, 0],
                    inside: false,
                    point: [
                        f64::from(target[0]) + 0.5,
                        f64::from(target[1]),
                        f64::from(target[2]) + 0.5,
                    ],
                };

                let log = ItemStack::new("minecraft:oak_log", 4);
                assert!(
                    game.remote_can_place(&hit_above(REFUSED_PLACE), &log)
                        .is_none(),
                    "state_for_placement refusal suppresses client prediction"
                );
                assert_eq!(
                    game.world
                        .block(REFUSED_PLACE[0], REFUSED_PLACE[1], REFUSED_PLACE[2]),
                    air
                );

                assert!(
                    game.remote_can_place(&hit_above(REFUSED_SURVIVE), &log)
                        .is_none(),
                    "can_survive refusal suppresses client prediction"
                );
                assert_eq!(
                    game.world
                        .block(REFUSED_SURVIVE[0], REFUSED_SURVIVE[1], REFUSED_SURVIVE[2]),
                    air
                );

                let (pos, changes) = game
                    .remote_can_place(&hit_above(ALLOWED), &log)
                    .expect("allowed spot predicts the mod-returned state");
                assert_eq!([pos.x, pos.y, pos.z], ALLOWED);
                assert_eq!(
                    changes,
                    vec![(
                        BlockPos::new(ALLOWED[0], ALLOWED[1], ALLOWED[2]),
                        expected_log
                    )]
                );
                assert_eq!(game.world.block(ALLOWED[0], ALLOWED[1], ALLOWED[2]), air);

                let stone_item = ItemStack::new("minecraft:stone", 4);
                let (vanilla_pos, vanilla_changes) = game
                    .remote_can_place(&hit_above(VANILLA), &stone_item)
                    .expect("vanilla block still predicts as before");
                assert_eq!([vanilla_pos.x, vanilla_pos.y, vanilla_pos.z], VANILLA);
                assert_eq!(
                    vanilla_changes,
                    vec![(BlockPos::new(VANILLA[0], VANILLA[1], VANILLA[2]), stone)]
                );
            });
        });
    }
}

/// Client-side `BlockBehaviour.useItemOn` answers for blocks whose client
/// branch is decided by block state and held item without running a block-state
/// edit on the dry level.
fn client_block_use_answer(
    block_name: &str,
    vault_active: bool,
    hive_full: bool,
    held_item: Option<&str>,
    held_is_block_item: bool,
    can_modify: bool,
    can_place_beside: impl FnOnce() -> bool,
) -> Option<InteractionResult> {
    match block_name {
        // BeehiveBlock.useItemOn: a glass bottle on a full hive (honey level 5)
        // is SUCCESS on the client too; the shears branch requires ServerLevel,
        // so shears falls through on the client.
        "minecraft:beehive" | "minecraft:bee_nest"
            if hive_full && held_item == Some("minecraft:glass_bottle") =>
        {
            Some(InteractionResult::Success)
        }
        // VaultBlock.useItemOn: any non-empty item on an active vault returns
        // SUCCESS_SERVER, which ends the click on the client without swinging.
        "minecraft:vault" if vault_active && held_item.is_some() => {
            Some(InteractionResult::Consume)
        }
        // RedStoneOreBlock.useItemOn: PASS only when holding a BlockItem whose
        // BlockPlaceContext.canPlace() is true, SUCCESS otherwise.
        "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore" => {
            if held_is_block_item && can_place_beside() {
                Some(InteractionResult::Pass)
            } else {
                Some(InteractionResult::Success)
            }
        }
        // PumpkinBlock.useItemOn: shears on an uncarved pumpkin returns SUCCESS
        // on the client too (the server carves it).
        "minecraft:pumpkin" | "minecraft:tnt" if can_modify => Some(InteractionResult::Success),
        // WeatheringCopperGolemStatueBlock.useItemOn: an axe on an unaffected
        // (unoxidized, unwaxed) statue removes the statue and returns SUCCESS
        // on the client too; weathered/waxed statues pass to AxeItem.useOn.
        "minecraft:copper_golem_statue" if can_modify => Some(InteractionResult::Success),
        _ => None,
    }
}

#[cfg(test)]
mod client_block_use_tests {
    use super::client_block_use_answer;
    use horizon_world::level::InteractionResult;

    #[test]
    fn beehive_shears_falls_through_while_glass_bottle_succeeds() {
        for hive in ["minecraft:beehive", "minecraft:bee_nest"] {
            assert_eq!(
                client_block_use_answer(
                    hive,
                    false,
                    true,
                    Some("minecraft:shears"),
                    false,
                    false,
                    || false
                ),
                None,
                "shears on full {hive} must not stop the click on the client"
            );
            assert_eq!(
                client_block_use_answer(
                    hive,
                    false,
                    true,
                    Some("minecraft:glass_bottle"),
                    false,
                    false,
                    || false
                ),
                Some(InteractionResult::Success),
                "glass bottle on full {hive} must return SUCCESS on the client"
            );
            assert_eq!(
                client_block_use_answer(
                    hive,
                    false,
                    false,
                    Some("minecraft:glass_bottle"),
                    false,
                    false,
                    || false
                ),
                None,
                "glass bottle on non-full {hive} must fall through"
            );
        }
    }

    #[test]
    fn active_vault_consumes_non_empty_click_without_client_swing() {
        let active_with_item = client_block_use_answer(
            "minecraft:vault",
            true,
            false,
            Some("minecraft:trial_key"),
            false,
            false,
            || false,
        );
        assert_eq!(active_with_item, Some(InteractionResult::Consume));
        assert!(active_with_item.unwrap().consumes_action());
        assert!(!active_with_item.unwrap().should_swing());

        assert_eq!(
            client_block_use_answer("minecraft:vault", true, false, None, false, false, || false),
            None,
            "empty hand on active vault falls through"
        );
        assert_eq!(
            client_block_use_answer(
                "minecraft:vault",
                false,
                false,
                Some("minecraft:trial_key"),
                false,
                false,
                || false,
            ),
            None,
            "inactive vault falls through"
        );
    }

    #[test]
    fn redstone_ore_passes_only_for_placeable_block_item() {
        for ore in ["minecraft:redstone_ore", "minecraft:deepslate_redstone_ore"] {
            assert_eq!(
                client_block_use_answer(
                    ore,
                    false,
                    false,
                    Some("minecraft:stone"),
                    true,
                    false,
                    || true
                ),
                Some(InteractionResult::Pass),
                "placeable BlockItem on {ore} must PASS"
            );
            assert_eq!(
                client_block_use_answer(
                    ore,
                    false,
                    false,
                    Some("minecraft:stone"),
                    true,
                    false,
                    || false
                ),
                Some(InteractionResult::Success),
                "blocked BlockItem on {ore} must return SUCCESS"
            );
            assert_eq!(
                client_block_use_answer(
                    ore,
                    false,
                    false,
                    Some("minecraft:apple"),
                    false,
                    false,
                    || true
                ),
                Some(InteractionResult::Success),
                "non-BlockItem on {ore} must return SUCCESS"
            );
            assert_eq!(
                client_block_use_answer(ore, false, false, None, false, false, || true),
                Some(InteractionResult::Success),
                "empty hand on {ore} must return SUCCESS"
            );
        }
    }

    #[test]
    fn pumpkin_succeeds_only_with_shears() {
        assert_eq!(
            client_block_use_answer(
                "minecraft:pumpkin",
                false,
                false,
                Some("minecraft:stick"),
                false,
                true,
                || false
            ),
            Some(InteractionResult::Success)
        );
        assert_eq!(
            client_block_use_answer(
                "minecraft:pumpkin",
                false,
                false,
                Some("minecraft:stick"),
                false,
                false,
                || false
            ),
            None
        );
        assert_eq!(
            client_block_use_answer(
                "minecraft:carved_pumpkin",
                false,
                false,
                Some("minecraft:shears"),
                false,
                false,
                || false
            ),
            None
        );
    }

    #[test]
    fn unaffected_copper_golem_statue_succeeds_with_axe() {
        assert_eq!(
            client_block_use_answer(
                "minecraft:copper_golem_statue",
                false,
                false,
                Some("minecraft:iron_axe"),
                false,
                true,
                || false,
            ),
            Some(InteractionResult::Success)
        );
        assert_eq!(
            client_block_use_answer(
                "minecraft:copper_golem_statue",
                false,
                false,
                Some("minecraft:stick"),
                false,
                false,
                || false,
            ),
            None
        );
        for other in [
            "minecraft:exposed_copper_golem_statue",
            "minecraft:weathered_copper_golem_statue",
            "minecraft:oxidized_copper_golem_statue",
            "minecraft:waxed_copper_golem_statue",
        ] {
            assert_eq!(
                client_block_use_answer(
                    other,
                    false,
                    false,
                    Some("minecraft:iron_axe"),
                    false,
                    true,
                    || false
                ),
                None,
                "axe on {other} must fall through to AxeItem.useOn"
            );
        }
    }
}
