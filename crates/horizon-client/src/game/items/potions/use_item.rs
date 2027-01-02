// Potion item use, water bottle block interactions, and drinking.

impl Game<'_> {
    /// Right-click with a potion, splash/lingering potion or glass bottle.
    pub(super) fn use_potion_item(&mut self, stack: &ItemStack) -> horizon_client::Result<bool> {
        match &*stack.item {
            // `Item.use`, as for any consumable: nothing without the component, and a
            // stack with a `food` of its own only for a player who can eat it.
            "minecraft:potion" | "minecraft:ominous_bottle" => {
                let info = self.items().get(&stack.item).cloned();
                Ok(info.is_some_and(|info| self.start_eating(&info)))
            }
            "minecraft:splash_potion"
            | "minecraft:lingering_potion"
            | "minecraft:experience_bottle" => {
                let Some(eye) = self.eye_position() else {
                    return Ok(true);
                };
                let pitch = 0.4 / (self.world.random.next_float() * 0.4 + 0.8);
                let (sound, power) = match &*stack.item {
                    "minecraft:splash_potion" => ("minecraft:entity.splash_potion.throw", 0.5),
                    "minecraft:experience_bottle" => {
                        ("minecraft:entity.experience_bottle.throw", 0.7)
                    }
                    _ => ("minecraft:entity.lingering_potion.throw", 0.5),
                };
                self.audio.play(sound, Some(eye), 0.5, pitch);
                // Projectile.shootFromRotation(xRot, yRot, -20, power, 1.0), with
                // what the thrower last moved (getKnownMovement).
                let velocity = self.known_player_movement();
                let on_ground = self.player.as_ref().is_some_and(|p| p.ground.on_ground);
                let one = ItemStack {
                    count: 1,
                    ..stack.clone()
                };
                // ThrowableItemProjectile(type, owner, level, stack): getEyeY() - 0.1F.
                let mut shot = thrown_projectile(
                    one,
                    Vec3::new(eye[0], eye[1] - f64::from(0.1_f32), eye[2]),
                    true,
                );
                shot.shoot_from_rotation(
                    self.pitch, self.yaw, -20.0, power, 1.0, velocity, on_ground,
                );
                shot.guest = self.lan_acting;
                self.add_projectile(shot);
                // ThrowablePotionItem.use / ExperienceBottleItem.use: awardStat(ITEM_USED).
                self.award_stat("used", &stack.item, 1);
                self.swing_arm();
                self.consume_held();
                Ok(true)
            }
            "minecraft:glass_bottle" => {
                // `BottleItem.use`: before the water check, it looks for a living
                // AreaEffectCloud owned by an EnderDragon within the player's box
                // grown by 2. If one is found, it shrinks the cloud's radius by 0.5,
                // plays item.bottle.fill_dragonbreath at the player, emits
                // GameEvent.FLUID_PICKUP, fires PLAYER_INTERACTED_WITH_ENTITY on the
                // cloud, and turns one bottle into dragon_breath.
                if let Some(player) = self.player.as_ref()
                    && let Some(cloud_at) =
                        collect_dragon_breath(player.bounds(), &mut self.breath_clouds)
                {
                    let player_pos = [player.position.x, player.position.y, player.position.z];
                    self.audio.play(
                        "minecraft:item.bottle.fill_dragonbreath",
                        Some(player_pos),
                        1.0,
                        1.0,
                    );
                    self.post_entity_event("minecraft:fluid_pickup", Who::Player);
                    let cloud = horizon_client::advancements::EntityView {
                        kind: "minecraft:area_effect_cloud".into(),
                        position: cloud_at,
                        ..Default::default()
                    };
                    self.trigger_item_entity(
                        "minecraft:player_interacted_with_entity",
                        stack,
                        &cloud,
                    );
                    // BottleItem.turnBottleIntoItem.
                    self.award_stat("used", &stack.item, 1);
                    self.fill_held(ItemStack::new("minecraft:dragon_breath", 1));
                    return Ok(true);
                }
                // getPlayerPOVHitResult(level, player, SOURCE_ONLY), as an empty
                // bucket: a waterlogged block is hit and holds water.
                let Some(hit) = self.bucket_hit() else {
                    return Ok(false);
                };
                // `level.mayInteract` at the ray's block passes the use: spawn
                // protection and the world border (`ServerLevel.mayInteract`).
                if !self.may_interact_at(horizon_core::position::BlockPos::new(
                    hit.pos[0], hit.pos[1], hit.pos[2],
                )) {
                    return Ok(false);
                }
                let state = self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
                if self.res.facts().get(state).fluid != horizon_client::blocks::Fluid::Water {
                    return Ok(false);
                }
                // The sound at the player, the game event at the water block.
                let Some(at) = self
                    .player
                    .as_ref()
                    .map(|p| [p.position.x, p.position.y, p.position.z])
                else {
                    return Ok(false);
                };
                // BottleItem.use: SoundSource.NEUTRAL.
                self.audio.play_on(
                    mod_api::SoundSource::Neutral.index(),
                    "minecraft:item.bottle.fill",
                    Some(at),
                    1.0,
                    1.0,
                );
                self.post_block_game_event(
                    "minecraft:fluid_pickup",
                    hit.pos,
                    Some(Who::Player),
                    None,
                );
                // BottleItem.turnBottleIntoItem.
                self.award_stat("used", &stack.item, 1);
                let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
                self.fill_held(water);
                Ok(true)
            }
            _ => Ok(false),
        }
    }
    /// `PotionItem.useOn`: a water bottle used on a block that turns to mud
    /// (`#convertible_to_mud`), not on its underside, is poured out and the
    /// block becomes mud.
    pub(super) fn use_water_bottle_on_block(
        &mut self,
        pos: [i32; 3],
        face: [i32; 3],
        stack: &ItemStack,
    ) -> horizon_client::Result<bool> {
        if &*stack.item != "minecraft:potion"
            || stack.potion() != Some("minecraft:water")
            || face == [0, -1, 0]
            || !self.named_block_in_tag("minecraft:convertible_to_mud", &self.block_name(pos))
        {
            return Ok(false);
        }
        let centre = pos.map(|v| f64::from(v) + 0.5);
        self.audio
            .play("minecraft:entity.generic.splash", Some(centre), 1.0, 1.0);
        self.fill_held(ItemStack::new("minecraft:glass_bottle", 1));
        // PotionItem.useOn: five ServerLevel.sendParticles(SPLASH). The level
        // random places each one (count 1, no spread, speed 1). The packet is
        // what the window draws; a window that runs this itself still adds it.
        for _ in 0..5 {
            let r = &mut self.world.random;
            let at = [
                f64::from(pos[0]) + r.next_double(),
                f64::from(pos[1] + 1),
                f64::from(pos[2]) + r.next_double(),
            ];
            let options = ParticleOptions::simple(ParticleType::Splash);
            self.particles.add(&options, at, [0.0; 3]);
            self.lan_send_particles(super::lan_particles::QueuedParticle {
                dimension: self.dim.id(),
                options: options.into(),
                state: None,
                at,
                spread: [0.0; 3],
                speed: [1.0; 3],
                count: 1,
                randomization: 0,
                force: false,
            });
        }
        self.audio
            .play("minecraft:item.bottle.empty", Some(centre), 1.0, 1.0);
        self.post_block_game_event("minecraft:fluid_place", pos, None, None);
        if let Some(mud) = self.pack.assets.registry.default_state("minecraft:mud") {
            self.level_set(pos, mud)?;
        }
        self.award_stat("used", &stack.item, 1);
        self.swing_arm();
        Ok(true)
    }
    /// `ItemUtils.createFilledResult`: replace one of the held stack.
    pub(super) fn fill_held(&mut self, filled: ItemStack) {
        if self.creative {
            self.filled_result(filled);
            return;
        }
        self.consume_held();
        if self.held().is_none() {
            *self.held_mut() = Some(filled);
        } else {
            self.add_or_drop(filled);
        }
    }
    /// Drinking a potion while right-click is held; true when handled.
    pub(super) fn tick_drinking(&mut self, slot: usize, ticks: u32, stack: &ItemStack) -> bool {
        if !is_drink(stack) {
            return false;
        }
        // the duration the use started with (32, as a mod's Start or Tick left it).
        let duration = self.use_duration;
        let ticks = ticks + 1;
        let remaining = duration.saturating_sub_unsigned(ticks).max(0);
        let eye = self.eye_position().unwrap_or_default();
        // Consumable.emitParticlesAndSounds: the drink sound every 4 ticks near the end.
        if remaining <= 25 && remaining % 4 == 0 {
            let pitch = self.world.random.next_float() * 0.1 + 0.9;
            self.audio
                .play("minecraft:entity.generic.drink", Some(eye), 0.5, pitch);
        }
        // ItemStack.onUseTick: the item's own tick after the consumable's.
        if !self.item_on_use_tick(stack, ticks - 1) {
            return true;
        }
        if i64::from(ticks) < i64::from(duration) {
            self.using = Some((slot, ticks));
            return true;
        }
        self.finish_drinking(slot, stack);
        self.use_start = Default::default();
        self.use_item_finished(stack);
        self.stopped_using(stack, None, self.hand, 0);
        true
    }
    /// `PotionItem.finishUsingItem` (and `OminousBottleItem`'s) of `stack` in
    /// `slot`, the use complete: false for anything else.
    pub(super) fn finish_drinking(&mut self, slot: usize, stack: &ItemStack) -> bool {
        if !is_drink(stack) {
            return false;
        }
        self.using = None;
        self.send_use_item_complete();
        self.drink(slot, stack);
        true
    }
    /// `PotionContents.onConsume`: the potion's and the custom effects, at the
    /// stack's POTION_DURATION_SCALE, each with its own flags.
    pub(in crate::game) fn apply_potion_contents(&mut self, stack: &ItemStack) {
        let (lasting, now) = PlayerEffects::contents_effects(
            brewing::contents_instances(stack),
            stack.potion_duration_scale(),
        );
        for e in lasting {
            self.add_player_effect(e);
        }
        for a in now {
            self.apply_effect_action(a);
        }
    }
    /// `Consumable.onConsume` of the potion or ominous bottle `stack` in `slot`.
    pub(super) fn drink(&mut self, slot: usize, stack: &ItemStack) {
        // Consumable.onConsume: the used statistic and the consume_item
        // trigger, with the stack as drunk (before it shrinks).
        self.award_stat("used", &stack.item, 1);
        self.trigger_item("minecraft:consume_item", stack);
        self.post_entity_event("minecraft:drink", horizon_client::mobs::Who::Player);
        self.apply_consumed_effects(stack);
        // Consumable.onConsume: the stack's own effects, on the logical server.
        if self.is_logical_server()
            && let Some(consumable) = self.consumable(stack)
        {
            for effect in &consumable.effects {
                self.apply_consume_effect(stack, effect, None);
            }
        }
        if !self.creative {
            if let Some(s) = self.stack_in_mut(slot).as_mut() {
                s.count -= 1;
                if s.count == 0 {
                    *self.stack_in_mut(slot) = None;
                }
            }
            let bottle =
                (&*stack.item == "minecraft:potion").then(|| "minecraft:glass_bottle".into());
            let Some(left) = horizon_client::item_sync::use_remainder(stack, bottle) else {
                return;
            };
            if self.stack_in(slot).is_none() {
                *self.stack_in_mut(slot) = Some(left);
            } else {
                self.add_or_drop(left);
            }
        }
    }
}
