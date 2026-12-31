// Included in creatures/mod.rs to preserve its existing module scope.
// Spawn egg usage, offspring creation, and bucket/egg entity data application.

impl Game<'_> {
    /// `Mob.checkAndHandleImportantInteractions` with a spawn egg of mob
    /// `index`'s own kind (`SpawnEggItem.spawnOffspringFromSpawnEgg`): a baby
    /// at the mob's feet, with the variant, colour, tameness and owner that
    /// `getBreedOffspring` gives it, and one egg used. False (PASS) when the
    /// mob has no baby form.
    pub(super) fn spawn_egg_offspring(&mut self, index: usize) -> bool {
        let Some(stack) = self.held().cloned() else {
            return false;
        };
        let parent = &self.mobs[index];
        if !parent.alive()
            || self.spawn_egg_type(&stack).as_deref() != Some(parent.kind.id.as_str())
            || (self.ui.difficulty == 0 && !parent.kind.allowed_in_peaceful())
            || !horizon_client::mobs::species::can_be_a_baby(parent.species())
            // WanderingTrader.getBreedOffspring returns null: no offspring, the
            // click carries on to trading.
            || parent.species() == Species::WanderingTrader
        {
            return false;
        }
        let (kind, at) = (
            parent.kind.id.clone(),
            [parent.position.x, parent.position.y, parent.position.z],
        );
        let (species, variant, color, villager_type) = (
            parent.species(),
            parent.extra.variant,
            parent.extra.color,
            parent.extra.villager_type.clone(),
        );
        let (tame, owner) = (parent.extra.tame, parent.extra.owner);
        // `MushroomCow.getBreedOffspring(level, this)`: the egg's mate is the
        // parent itself, so the colour always rolls `nextInt(1024) == 0` to
        // flip, and every other roll spends the coin flip that can only pick
        // that same colour again. Both come from the parent's own random.
        let variant = if species == Species::Mooshroom {
            let random = &mut self.mobs[index].random;
            if random.next_int_bound(1024).unwrap_or(1) == 0 {
                if variant == 1 { 0 } else { 1 }
            } else {
                let _ = random.next_boolean();
                variant
            }
        } else {
            variant
        };
        let target = self.mob_entity(&self.mobs[index]);
        let parent_id = self.mobs[index].id;
        let special = self.local_difficulty(at).special();
        // SpawnEggItem.spawnOffspringFromSpawnEgg: `type.create(level, SPAWN_ITEM_USE)`
        // creates the baby without finalizeSpawn, and `snapTo(pos, 0, 0)` faces
        // it south without a level-random draw.
        let Some(child) = self.create_mob_reason(&kind, at, false, SpawnSite::Raw, Some(0.0))
        else {
            return false;
        };
        let Some(id) = self.insert_spawned_mob(child) else {
            // SpawnEggItem.spawnOffspringFromSpawnEgg ignores what `addFreshEntityWithPassengers`
            // answers: a baby a mod keeps out still uses the egg and takes the click.
            self.spawn_egg_click_taken(&stack, &target, at);
            return true;
        };
        if let Some(child) = self.mobs.iter_mut().find(|m| m.id == id) {
            horizon_client::mobs::finalize::spawn_egg_offspring(
                child,
                species,
                variant,
                color,
                villager_type,
            );
        }
        // `getBreedOffspring(level, this)`: the parent is its own partner, so
        // the coat coin is its own first draw (the coat is the same either
        // way, but vanilla takes the draw).
        if horizon_client::mobs::draws_parent_variant(species)
            && let Some(parent) = self.mobs.iter_mut().find(|m| m.id == parent_id)
        {
            let _ = parent.random.next_boolean();
        }
        // `Wolf`/`Cat.getBreedOffspring`: a tame parent's baby is tame and
        // belongs to the same player, before the collar colour mixes.
        if tame
            && matches!(species, Species::Wolf | Species::Cat)
            && let Some(child) = self.mobs.iter_mut().find(|m| m.id == id)
        {
            child.extra.owner = owner;
            if species == Species::Wolf {
                horizon_client::mobs::tame::set_tame(child, true);
            } else {
                child.extra.tame = true;
            }
        }
        // `DyeColor.getMixedColor(level, c, c)` for a lamb's wool or a tame
        // wolf's or cat's collar: a colour mixed with itself, but the level's
        // random still answers the recipe miss.
        if species == Species::Sheep || (tame && matches!(species, Species::Wolf | Species::Cat)) {
            let mixed = dye_mix(
                &self.loop_context,
                world_recipes!(self),
                &mut self.world.random,
                color,
                color,
            );
            if let Some(child) = self.mobs.iter_mut().find(|m| m.id == id) {
                child.extra.color = mixed;
            }
        }
        // `Wolf.getBreedOffspring`'s last draw, a voice for any pup.
        if species == Species::Wolf {
            let voice = self.bred_wolf_voice(parent_id);
            if let Some(child) = self.mobs.iter_mut().find(|m| m.id == id) {
                child.extra.sound_variant = voice;
            }
        }
        // SpawnEggItem.spawnOffspringFromSpawnEgg: applyComponentsFromItemStack
        // (the egg's name, custom data and variants), no entity data.
        if let Some(child) = self.mobs.iter_mut().find(|m| m.id == id) {
            horizon_client::entity_nbt::apply_item_components(child, &stack);
        }
        self.apply_spawn_egg_entity_data(id, &stack, false);
        // `Zombie.onOffspringSpawnedFromEgg` rolls from the parent's random,
        // copied after the breed draws above so the write-back keeps them.
        let mut parent_random = self.mobs[index].random.clone();
        if let Some(child) = self.mobs.iter_mut().find(|m| m.id == id) {
            horizon_client::mobs::finalize::zombie_egg_pick_up_loot(
                child,
                special,
                &mut parent_random,
            );
        }
        if let Some(parent) = self.mobs.iter_mut().find(|m| m.id == parent_id) {
            parent.random = parent_random;
        }
        if species == Species::Piglin {
            self.native_mobs_joined(self.mobs.len() - 1, false);
        }
        // `Mob.checkAndHandleImportantInteractions` then calls
        // `onOffspringSpawnedFromEgg`: `Fox`'s makes the baby trust the player
        // who used the egg (a fox egg used on a block trusts nobody).
        if species == Species::Fox {
            let spawner = self.acting_player_uuid();
            if let Some(child) = self.mobs.iter_mut().find(|m| m.id == id) {
                horizon_client::mobs::fox::add_trusted_entity(child, spawner);
            }
        }
        self.spawn_egg_click_taken(&stack, &target, at);
        true
    }
    /// The end of a click whose egg made a baby: one egg used, then the advancement trigger.
    fn spawn_egg_click_taken(
        &mut self,
        stack: &ItemStack,
        target: &horizon_client::advancements::EntityView,
        at: [f64; 3],
    ) {
        self.consume_held();
        self.trigger_item_entity("minecraft:player_interacted_with_entity", stack, target);
        // `Mob.interact`: the egg's `SUCCESS_SERVER` consumes the click, so the
        // interaction posts `ENTITY_INTERACT` with the player, at the mob.
        let ctx = self.who_context(Some(Who::Player), None);
        self.post_game_event("minecraft:entity_interact", at, ctx);
    }
    /// `SpawnEggItem.use`: the SOURCE_ONLY ray must hit a liquid block.
    pub(in crate::game) fn spawn_egg_fluid_hit(&self) -> Option<super::Hit> {
        let hit = self.bucket_hit()?;
        matches!(
            &*self.block_name(hit.pos),
            "minecraft:water" | "minecraft:lava"
        )
        .then_some(hit)
    }
    /// `SpawnEggItem.useOn` / `use`: the egg has a type and may spawn here.
    pub(in crate::game) fn spawn_egg_allowed(&self, stack: &ItemStack) -> bool {
        let Some(kind) = self.spawn_egg_type(stack) else {
            return false;
        };
        self.ui.difficulty != 0 || self.entity_allowed_in_peaceful(&kind)
    }
    /// `SpawnEggItem.useOn` for a block, or `use` for a fluid source.
    pub(super) fn use_spawn_egg(&mut self, stack: &ItemStack) -> Result<bool> {
        let fluid = matches!(self.guest_use, Some(super::GuestUse::Item(_)));
        let Some(hit) = (if fluid {
            self.spawn_egg_fluid_hit()
        } else {
            self.pick()
        }) else {
            return Ok(false);
        };
        // ItemStack.useOn in adventure mode: an egg used on a block without a
        // matching `can_place_on` passes to `use`, whose fluid ray finds none.
        if !fluid && !self.may_use_on(hit.pos) {
            return Ok(false);
        }
        // SpawnEggItem.getType: resolve the effective `entity_data` once; an egg
        // without the component or disallowed in Peaceful fails.
        let info = world_items!(self).get(&stack.item);
        let Some(kind) = horizon_client::block_entity_item::spawn_egg_type_with(stack, info)
            .filter(|k| self.ui.difficulty != 0 || self.entity_allowed_in_peaceful(k))
        else {
            self.use_failed = true;
            return Ok(true);
        };
        // `SpawnEggItem.use` (a fluid source) asks `Player.mayUseItemAt` after
        // `canSpawn`, and answers FAIL instead.
        if fluid
            && !self.may_build()
            && !self.can_place_on_in_adventure([
                hit.pos[0] - hit.face[0],
                hit.pos[1] - hit.face[1],
                hit.pos[2] - hit.face[2],
            ])
        {
            self.use_failed = true;
            return Ok(true);
        }
        // SpawnEggItem.useOn on a spawner sets its mob (and an op's egg data).
        let data = horizon_client::block_entity_item::spawn_egg_on_spawner_with(
            stack,
            info,
            self.acting_player_is_op(),
        )
        .and_then(|(_, data)| data);
        if let Some(done) = self.use_spawn_egg_on_spawner(hit.pos, &kind, data.as_ref()) {
            if done {
                self.swing_arm();
                self.award_stat("used", &stack.item, 1);
                self.consume_held();
            }
            return Ok(true);
        }
        // useOn: a clicked block without a collision shape (vines, grass)
        // takes the mob itself, any other the one on the clicked face.
        let empty = fluid || self.collision_empty(hit.pos);
        let p = if empty {
            hit.pos
        } else {
            [
                hit.pos[0] + hit.face[0],
                hit.pos[1] + hit.face[1],
                hit.pos[2] + hit.face[2],
            ]
        };
        // `EntityType.create(.., tryMoveDown, movedUp)`: a block use moves the
        // mob down onto the surface; a fluid use does not.
        let moved_up = !empty && hit.face == [0, 1, 0];
        let y_off = if fluid {
            0.0
        } else if kind == "minecraft:ender_dragon" {
            // `getYOffset` uses the created entity's box, and the dragon's 16 by
            // 8 one has no `mob_types` entry (`spawn_mob_at` says the same).
            self.drop_offset_from(16.0, 8.0, (p[0], p[1], p[2]), moved_up)
        } else {
            self.res.mob_types().get(&kind).map_or(0.0, |t| {
                self.drop_offset_from(t.width, t.height, (p[0], p[1], p[2]), moved_up)
            })
        };
        let at = [
            f64::from(p[0]) + 0.5,
            f64::from(p[1]) + y_off,
            f64::from(p[2]) + 0.5,
        ];
        let Some(id) =
            self.spawn_mob_spawned(&kind, at, SpawnSite::Finalizing(SpawnReason::SpawnItemUse))
        else {
            return Ok(false);
        };
        // SpawnEggItem.spawnMob: `EntityType.create` finalizes the mob, then
        // `PostSpawnProcessor` puts the egg's components on it.
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            horizon_client::entity_nbt::apply_item_components(m, stack);
        }
        self.apply_spawn_egg_entity_data(id, stack, true);
        // `EntityType.spawn`: the mob is in the level, so it calls out
        // (`Mob.playAmbientSound`), before the egg is used up and the place
        // is announced.
        self.mob_ambient(id)?;
        self.consume_held();
        self.post_block_game_event("minecraft:entity_place", p, Some(Who::Player), None);
        self.award_stat("used", &stack.item, 1);
        self.swing_arm();
        Ok(true)
    }
    /// `MobBucketItem.spawn`: the bucket's components, then
    /// `EntityType.createDefaultStackConfig`.
    pub(in crate::game) fn apply_bucket_stack_config(&mut self, id: u32, stack: &ItemStack) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            horizon_client::entity_nbt::apply_item_components(m, stack);
        }
        self.apply_spawn_egg_entity_data(id, stack, true);
    }
    /// `EntityType.createDefaultStackConfig` on the mob an egg or a bucket
    /// spawned: the item's custom name (the whole text, style included) and
    /// custom data (`Entity.applyImplicitComponent`, saved as `CustomName` and
    /// `data`), then, with `entity_data`, `EntityType.updateCustomEntityTag`:
    /// its `minecraft:entity_data`, once the guards let it through, merged
    /// over the mob's own compound as `TypedEntityData.loadInto` does and
    /// loaded back into the same mob (`/data merge entity`'s loader). An egg's
    /// baby (`spawnOffspringFromSpawnEgg`) takes the components only.
    pub(in crate::game) fn apply_spawn_egg_entity_data(
        &mut self,
        id: u32,
        stack: &ItemStack,
        entity_data: bool,
    ) {
        use horizon_core::nbt::Tag;
        let Some(i) = self.mobs.iter().position(|m| m.id == id) else {
            return;
        };
        let kind = self.mobs[i].kind.id.clone();
        let op = self.acting_player_is_op();
        let name = stack.data().and_then(|d| d.custom_name.clone());
        let custom = stack
            .data()
            .and_then(|d| d.other("minecraft:custom_data"))
            .cloned();
        let info = world_items!(self).get(&stack.item);
        let data =
            horizon_client::block_entity_item::spawn_egg_entity_data_with(stack, info, &kind, op)
                .filter(|_| entity_data)
                .cloned();
        if name.is_none() && custom.is_none() && data.is_none() {
            return;
        }
        let mut own = self.mob_tree_nbt(i);
        if let Tag::Compound(map) = &mut own {
            if let Some(name) = name {
                map.insert("CustomName".into(), name);
            }
            if let Some(custom) = custom {
                map.insert("data".into(), custom);
            }
        }
        let tag = match &data {
            Some(data) => horizon_client::data_cmd::merged(&own, data),
            None => own,
        };
        // Nothing to report: the mob's own compound always loads back.
        let _ = self.apply_entity_nbt(super::commands::Target::Mob(id), tag);
    }
}
