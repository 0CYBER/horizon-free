// Armor stand placement, interaction, combat hits, breaking, and death drops.

/// Build the living-drops input at the loot-source boundary, before equipment pops.
fn armor_stand_dying_drops<'a>(
    stand: &ArmorStand,
    mob_drops: bool,
    dying: super::creatures::DyingDrops<'a>,
    roll: impl FnOnce(&str) -> Vec<horizon_world::loot::LootStack>,
) -> (super::creatures::DyingDrops<'a>, Vec<(ItemStack, [f64; 3])>) {
    let stacks = if stand.small || !mob_drops {
        Vec::new()
    } else {
        roll("minecraft:entities/armor_stand")
            .iter()
            .filter(|stack| !stack.is_empty())
            .map(|stack| {
                (
                    super::creatures::from_loot(stack),
                    [stand.position.x, stand.position.y, stand.position.z],
                )
            })
            .collect()
    };
    (dying, stacks)
}

impl Game<'_> {
    /// An armor stand is living too: its `minecraft:scale` attribute sizes its box and its
    /// model, and its `minecraft:camera_distance` holds a detached view off it. False when
    /// `id` is no armor stand.
    pub(super) fn armor_stand_attributes(
        &mut self,
        id: u32,
        scale: Option<f64>,
        camera_distance: Option<f64>,
    ) -> bool {
        let Some(stand) = self.armor_stands.iter_mut().find(|a| a.id == id) else {
            return false;
        };
        if let Some(scale) = scale {
            stand.scale = scale as f32;
        }
        if let Some(distance) = camera_distance {
            stand.camera_distance = distance;
        }
        true
    }

    /// `ArmorStandItem.useOn`.
    /// `ArmorStandItem.useOn` up to its `FAIL`s, which a client checks too:
    /// not on a bottom face, and nothing in the new stand's box. The block it
    /// stands in and the stand.
    pub(super) fn armor_stand_spawn(
        &self,
        hit: &super::Hit,
        stack: &ItemStack,
    ) -> Option<([i32; 3], ArmorStand)> {
        if hit.face == [0, -1, 0] {
            return None;
        }
        // BlockPlaceContext: a replaceable clicked block is replaced.
        let clicked = self
            .res
            .facts()
            .get(self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]));
        let pos = if clicked.replaceable {
            hit.pos
        } else {
            std::array::from_fn(|i| hit.pos[i] + hit.face[i])
        };
        let foot = Vec3::new(
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]),
            f64::from(pos[2]) + 0.5,
        );
        let yaw =
            (((self.yaw - 180.0 + 180.0).rem_euclid(360.0) - 180.0 + 22.5) / 45.0).floor() * 45.0;
        let mut stand = ArmorStand::new(self.next_entity + 1, foot, yaw);
        // Entity.applyImplicitComponents: a name from an anvil names the stand.
        if let Some(name) = stack.custom_name() {
            stand.custom_name = Some(horizon_client::text::Text::literal(name));
        }
        let b = stand.bounds();
        // Touching the floor is not a collision.
        let (lo, hi) = (b.min_position(), b.max_position());
        let e = 1.0e-7;
        let bounds = Aabb::new(
            Vec3::new(lo.x + e, lo.y + e, lo.z + e),
            Vec3::new(hi.x - e, hi.y - e, hi.z - e),
        );
        let mut scene = horizon_client::collisions::SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        // `level.getEntities(null, box).isEmpty()`: no entity in it, the player included.
        if !scene.unobstructed(bounds).unwrap_or(false) || self.entity_in(b) {
            return None;
        }
        Some((pos, stand))
    }
    /// `ArmorStandItem.useOn`: a stand where it fits. Under a block, or where anything is in
    /// the way, is its FAIL, which ends the click, so the off hand gets no turn.
    pub(super) fn place_armor_stand(&mut self, hit: &super::Hit, stack: &ItemStack) -> bool {
        if &*stack.item != "minecraft:armor_stand" {
            return false;
        }
        let Some((pos, mut stand)) = self.armor_stand_spawn(hit, stack) else {
            self.use_failed = true;
            return true;
        };
        // EntityType.create(.., tryMoveDown, movedUp): the new stand falls onto what is under it,
        // up to two blocks (a bottom slab, the block under replaced grass).
        let drop = self.drop_offset_from(0.5, 1.975, (pos[0], pos[1], pos[2]), true);
        stand.position.y = f64::from(pos[1]) + drop;
        stand.previous = stand.position;
        // `EntityType.createDefaultStackConfig`: the item's `custom_data`, then its
        // `entity_data` merged over the stand; `ArmorStandItem.useOn` then snaps it
        // to the placement yaw with pitch 0.
        let own = horizon_client::entity_nbt::armor_stand_to_nbt(&stand, [0; 4], None);
        let mut raw = horizon_client::block_entity_item::stack_configured_entity_by(
            stack,
            world_items!(self).get(&stack.item),
            "minecraft:armor_stand",
            &own,
            false,
        );
        if let Some(mut loaded) = horizon_client::entity_nbt::armor_stand_from_nbt(&raw, stand.id) {
            loaded.first_tick = stand.first_tick;
            loaded.yaw = stand.yaw;
            loaded.previous_yaw = stand.previous_yaw;
            loaded.pitch = 0.0;
            loaded.previous_pitch = 0.0;
            loaded.previous = loaded.position;
            stand = loaded;
        }
        if let horizon_core::nbt::Tag::Compound(map) = &mut raw {
            map.remove(&"UUID".into());
        }
        // The item's `entity_data` is a compound `Entity.load` reads, `Tags` included.
        Self::normalize_loaded_tags(&mut raw);
        self.persist.raw.insert(stand.id, raw);
        let foot = stand.position;
        // EntityType.create's spawn yaw, `level.getRandom().nextFloat() * 360`, before
        // ArmorStandItem.useOn turns the stand to face the player.
        self.world.random.next_float();
        self.next_entity += 1;
        let (_, uuid) = horizon_client::mobs::living_random();
        self.persist.uuids.insert(stand.id, uuid);
        // ArmorStandItem.useOn: `level.playSound(null, stand, ARMOR_STAND_PLACE,
        // SoundSource.BLOCKS, 0.75, 0.8)`, not the stand's own NEUTRAL.
        self.audio.play_on(
            mod_api::SoundSource::Blocks.index(),
            "minecraft:entity.armor_stand.place",
            Some([foot.x, foot.y, foot.z]),
            0.75,
            0.8,
        );
        // ArmorStandItem.useOn: the stand's ENTITY_PLACE, by the player.
        let ctx = self.player_context(None);
        self.post_game_event("minecraft:entity_place", [foot.x, foot.y, foot.z], ctx);
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
        self.armor_stands.push(stand);
        if !self.creative {
            self.consume_held_for_transfer();
        }
        // ItemStack.useOn counts the use.
        self.award_stat("used", &stack.item, 1);
        // ArmorStandItem.useOn returns SUCCESS: the hand swings.
        self.swing_arm();
        true
    }
    /// The armor stand under the crosshair, its distance and the hit point.
    pub(super) fn armor_stand_hit(&self) -> Option<(usize, f64, [f64; 3])> {
        let (eye, dir) = self.aim()?;
        let reach: f64 = self.entity_interaction_range();
        let mut best: Option<(usize, f64, [f64; 3])> = None;
        let in_chain = self.camera_chain();
        for (i, a) in self.armor_stands.iter().enumerate() {
            // Minecraft.pick never hits the camera entity or its vehicle chain.
            if a.marker || in_chain(a.id) {
                continue;
            }
            let b = self.client_armor_stand_bounds(a);
            let (lo, hi) = (b.min_position(), b.max_position());
            let (lo, hi) = ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
            let (mut t0, mut t1) = (0.0f64, reach);
            let mut hit = true;
            for k in 0..3 {
                if dir[k].abs() < 1e-9 {
                    hit &= eye[k] >= lo[k] && eye[k] <= hi[k];
                    continue;
                }
                let (mut ta, mut tb) = ((lo[k] - eye[k]) / dir[k], (hi[k] - eye[k]) / dir[k]);
                if ta > tb {
                    std::mem::swap(&mut ta, &mut tb);
                }
                t0 = t0.max(ta);
                t1 = t1.min(tb);
            }
            if hit && t0 <= t1 && best.is_none_or(|b| t0 < b.1) {
                best = Some((i, t0, std::array::from_fn(|k| eye[k] + dir[k] * t0)));
            }
        }
        best
    }
    /// `LivingEntity.getEquipmentSlotForItem` through `ArmorStand.canUseSlot`:
    /// an equippable slot the stand has disabled is replaced by MAINHAND, so
    /// e.g. a helmet for a head-locked stand goes in its hand.
    fn equipment_slot(&self, stack: &ItemStack) -> usize {
        stand_slot(self.res.items(), stack)
    }
    /// `ArmorStand.interact` for the stand under the crosshair, or for the
    /// stand a guest's interact packet named (its client's click point).
    pub(super) fn interact_armor_stand(&mut self, target: Option<InteractTarget>) -> bool {
        let Some((mut i, d, point)) = (match target {
            // interactAt gets the packet's location, measured from the stand's
            // position, so getClickedSlot reads the height the client clicked.
            Some(t) => Self::named_entity(&self.armor_stands, t.id, |a| a.id).map(|i| {
                let p = self.armor_stands[i].position;
                (
                    i,
                    0.0,
                    [
                        p.x + t.location[0],
                        p.y + t.location[1],
                        p.z + t.location[2],
                    ],
                )
            }),
            None => self.armor_stand_hit(),
        }) else {
            return false;
        };
        // Only a client's own pick is stopped by a block: the range check passed.
        if target.is_none() && !self.before_block(d) {
            return false;
        }
        let held = self.held().cloned();
        if let Some(stack) = held.as_ref().filter(|h| &*h.item == "minecraft:name_tag") {
            let stand = &mut self.armor_stands[i];
            let alive = stand.health > 0.0;
            if !stand.name_with_tag(stack) {
                return false;
            }
            let id = stand.id;
            let at = [stand.position.x, stand.position.y, stand.position.z];
            let name = stand.custom_name.as_ref().map(|name| name.plain());
            if alive {
                // `Player.interactOn` gives a creative player the count back.
                self.consume_held_for_transfer();
                if let (Some(player), Some(player_name), Some(name)) =
                    (self.lan_acting_uuid, self.lan_acting_name.clone(), name)
                {
                    self.native_player_name_entity(player, &player_name, id, &name);
                }
            }
            // `Player.interactOn`: the tag consumed the use, so the stand
            // posts `gameEvent(GameEvent.ENTITY_INTERACT)` from the player,
            // alive or not (`NameTagItem` succeeds either way).
            let ctx = self.who_context(Some(Who::Player), None);
            self.post_game_event("minecraft:entity_interact", at, ctx);
            self.entity_took_click(super::commands::Target::Stand(id), held.as_ref());
            self.swing_arm();
            return true;
        }
        // `ArmorStand.interact`: a marker passes.
        if self.armor_stands[i].marker {
            return false;
        }
        let a = &self.armor_stands[i];
        let slot = match &held {
            Some(h) => {
                let slot = usable_equipment_slot(a, self.equipment_slot(h));
                // ArmorStand.interact: a disabled slot, or a hand without
                // arms, is FAIL.
                if a.is_disabled(slot) {
                    return true;
                }
                slot
            }
            None => {
                // getClickedSlot by the height of the click.
                let size = a.scale * if a.small { 0.5 } else { 1.0 };
                let y = (point[1] - a.position.y) / f64::from(size);
                let has = |s: usize| a.equipment[s].is_some();
                let small = a.small;
                if y >= 0.1 && y < 0.1 + if small { 0.8 } else { 0.45 } && has(2) {
                    2
                } else if y >= 0.9 + if small { 0.3 } else { 0.0 }
                    && y < 0.9 + if small { 1.0 } else { 0.7 }
                    && has(4)
                {
                    4
                } else if y >= 0.4 && y < 0.4 + if small { 1.0 } else { 0.8 } && has(3) {
                    3
                } else if y >= 1.6 && has(5) {
                    5
                } else if !has(0) && has(1) {
                    1
                } else {
                    0
                }
            }
        };
        // An empty hand takes from the main hand when the clicked slot is
        // disabled (`isDisabled(clickedSlot) ? slot : clickedSlot`).
        let slot = if held.is_none() && a.is_disabled(slot) {
            0
        } else {
            slot
        };
        // ArmorStand.swapItem: taking from a filled slot or putting into an
        // empty one can be disabled; the click then passes.
        if a.swap_locked(slot) {
            return false;
        }
        let current = self.armor_stands[i].equipment[slot].clone();
        if held.is_none() && current.is_none() {
            return false;
        }
        // Quarantine keeps a held stack on the stand, as it refuses a click on its slot.
        if (current.as_ref()).is_some_and(|stack| self.quarantine_holds(stack)) {
            return true;
        }
        // A server's mods hear the swap before it happens, and may stop it.
        // A stack of several on an occupied slot goes nowhere (below).
        let moves = held
            .as_ref()
            .is_none_or(|h| h.count <= 1 || current.is_none());
        if moves
            && target.is_some()
            && let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
        {
            let stand = self.armor_stands[i].id as i32;
            let slot_name = ["mainhand", "offhand", "feet", "legs", "chest", "head"][slot];
            let mut cancel = false;
            self.native_armor_stand_manipulate(player, &name, stand, slot_name, &mut cancel);
            if cancel {
                return true;
            }
            // The hook had `&mut self`: find the stand again by id and check
            // the slot and the held stack are still what the swap was worked
            // out from.
            let Some(now) = self.armor_stands.iter().position(|a| a.id as i32 == stand) else {
                return true;
            };
            i = now;
            let key = |s: &Option<ItemStack>| s.as_ref().map(|s| (s.item.clone(), s.count));
            if key(&self.armor_stands[i].equipment[slot]) != key(&current)
                || key(&self.held().cloned()) != key(&held)
                || self.armor_stands[i].swap_locked(slot)
            {
                return true;
            }
        }
        // What the swap moves, for `armor_stand_manipulated`.
        let heard = moves
            && target.is_some()
            && mod_api::__private::listened(mod_api::HookId::ArmorStandManipulated);
        let moved = heard.then(|| {
            let placed = held.as_ref().map(|h| ItemStack {
                count: 1,
                ..h.clone()
            });
            let taken = match &held {
                // A copy goes on, the stack stays; nothing comes off an empty slot.
                Some(_) if self.creative && current.is_none() => None,
                _ => current.clone(),
            };
            (placed, taken)
        });
        let used = held.clone();
        // ArmorStand.swapItem.
        match held {
            // A player with infinite materials puts a copy of one on an empty
            // slot and keeps the stack.
            Some(h) if self.creative && current.is_none() => {
                self.armor_stands[i].equipment[slot] = Some(ItemStack {
                    count: 1,
                    stack_id: horizon_core::provenance::StackId::NONE,
                    ..h
                });
            }
            Some(h) if h.count > 1 => {
                if current.is_some() {
                    return true;
                }
                self.armor_stands[i].equipment[slot] = Some(Self::one_of(&h));
                *self.held_mut() = Some(ItemStack {
                    count: h.count - 1,
                    ..h
                });
            }
            h => {
                self.armor_stands[i].equipment[slot] = h;
                *self.held_mut() = current;
            }
        }
        let p = self.armor_stands[i].position;
        self.world
            .modified
            .insert(((p.x.floor() as i32) >> 4, (p.z.floor() as i32) >> 4));
        let id = self.armor_stands[i].id;
        if let Some((placed, taken)) = moved
            && let Some(player) = self.lan_acting_uuid
        {
            let stand = id as i32;
            let slot_name = ["mainhand", "offhand", "feet", "legs", "chest", "head"][slot];
            let hand = match self.hand {
                horizon_client::first_person::Hand::Main => "main_hand",
                horizon_client::first_person::Hand::Off => "off_hand",
            };
            self.native_armor_stand_manipulated(
                player,
                stand,
                slot_name,
                hand,
                placed.as_ref(),
                taken.as_ref(),
            );
        }
        self.entity_took_click(super::commands::Target::Stand(id), used.as_ref());
        self.swing_arm();
        true
    }
    /// `ArmorStand.hurtServer` from a player attack.
    pub(super) fn attack_armor_stand(&mut self) -> bool {
        let Some((i, d, _)) = self.armor_stand_hit() else {
            return false;
        };
        if !self.before_block(d) || self.mob_hit().is_some_and(|m| m.1 < d) {
            return false;
        }
        self.strike_armor_stand(i)
    }

    pub(super) fn strike_armor_stand(&mut self, i: usize) -> bool {
        // Quarantine keeps a held stack on the stand, which a second punch would break.
        let mut worn = self.armor_stands[i].equipment.iter().flatten();
        if worn.any(|stack| self.quarantine_holds(stack)) {
            return true;
        }
        // ArmorStand.skipAttackInteraction: `mayInteract` at its block refuses
        // the hit before any damage is worked out (so before its RNG draws).
        let at = self.armor_stands[i].position;
        if !self.may_interact_at(BlockPos::new(
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        )) {
            return true;
        }
        let ((_, scale, crit, magic), admitted) = self.melee_damage_with_admission(
            "minecraft:armor_stand",
            true,
            Some(self.armor_stands[i].id),
        );
        let sweep = self.sweep_before_hit("minecraft:armor_stand", crit);
        let hurt = self.hit_armor_stand(i, |g, area, id| {
            let knockback = if admitted {
                g.extra_knockback("minecraft:armor_stand", Some([at.x, at.y, at.z]), scale)
                    .0
            } else {
                0.0
            };
            g.attack_effects(
                area,
                sweep,
                Some(id as i32),
                crit,
                super::mace::Spared::Stand(id),
                magic.then_some(id as i32),
            );
            if admitted {
                g.set_player_hurt_target(Some(id));
            }
            g.special_attack_slowdown(knockback);
        });
        // Player.onAttack: the hit starts the attack strength again, hurt or
        // not (skipAttackInteraction only asks mayInteract).
        self.attack_ticks = 0;
        if hurt {
            if admitted {
                self.special_attack_exhaustion();
            }
            self.swing_arm();
        }
        hurt
    }
    /// A player's attack on the stand `i` once it is picked: the stand's own
    /// hurt, `before_weapon` (the attack's sounds and particles, given the
    /// stand's box and id) and `Player.itemAttackInteraction`, which treats
    /// the stand as a living target: the held weapon's hit and post-attack
    /// effects.
    pub(super) fn hit_armor_stand(
        &mut self,
        i: usize,
        before_weapon: impl FnOnce(&mut Self, Aabb, u32),
    ) -> bool {
        // The stand's box, id and place, before the hit may remove it.
        let (area, id) = (self.armor_stands[i].bounds(), self.armor_stands[i].id);
        let (center, on_ground) = (
            self.armor_stands[i].position,
            self.armor_stands[i].on_ground,
        );
        let hurt = self.punch_armor_stand(i);
        if hurt {
            before_weapon(self, area, id);
            self.weapon_hit_stand(id, center, on_ground);
        }
        hurt
    }
    /// `ArmorStand.showBreakingParticles`: ten oak plank crumbs from the box,
    /// spread by a quarter of its width and height, sent like `sendParticles`.
    fn show_breaking_particles(&mut self, at: [f64; 3], width: f64, height: f64) {
        let Some(state) = self
            .pack
            .assets
            .registry
            .default_state("minecraft:oak_planks")
        else {
            return;
        };
        let block = [
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        ];
        let Some((sprite, tint)) = self.particle_sprite(state, block) else {
            return;
        };
        let options = horizon_client::particles::ParticleOptions::block(
            horizon_client::particles::ParticleType::Block,
            sprite,
            tint,
        );
        // Entity.getY(2/3): the box's height is scaled by 2/3 from the feet.
        let centre = [at[0], at[1] + height * (2.0 / 3.0), at[2]];
        let spread = [width / 4.0, height / 4.0, width / 4.0];
        self.particles
            .send_particles(&options, centre, spread, 0.05, 10);
        self.lan_level_particles(&options, centre, spread, 0.05, 10, Some(state));
    }
    /// `ArmorStand.hurtServer` for a player's attack (also a sweep's): a
    /// player who may not build is refused, a creative player breaks it,
    /// otherwise the first hit wobbles it and a second within five ticks
    /// breaks it.
    pub(super) fn punch_armor_stand(&mut self, i: usize) -> bool {
        // `Entity.isInvulnerableTo` before ArmorStand's own branches (arismoko/horizon#916):
        // the saved flag or window refuses the hit — past only for
        // #bypasses_invulnerability damage and a creative player's hit
        // (`DamageSource.isCreativePlayer`).
        let id = self.armor_stands[i].id;
        let attacker = self.own_entity_id();
        let vanilla = self.saved_refuses_damage(id, "minecraft:player_attack", self.creative);
        let source = horizon_client::health::HurtSource {
            damage_type: "minecraft:player_attack",
            causing: attacker,
            direct: attacker,
            position: None,
        };
        if super::entity::damage_level_of!(self, scoped).invulnerability_check(
            horizon_client::health::Hurting::ArmorStand(id as i32, source),
            vanilla,
        ) {
            return false;
        }
        // ArmorStand.hurtServer, after isInvulnerableTo: an invisible or
        // marker stand refuses the hit before any creative break or wobble:
        // no sound, no wobble, no drops.
        if self.armor_stands[i].invisible || self.armor_stands[i].marker {
            return false;
        }
        // `player_attack` is in `#can_break_armor_stand`, so the next branch
        // asks the attacker's `Abilities.mayBuild`: an adventure player's hit
        // is refused before the creative break or the wobble.
        if !self.may_build() {
            return false;
        }
        self.break_armor_stand_by_hit(
            i,
            self.creative,
            false,
            Some(super::commands::Target::Player),
        )
    }
    /// `ArmorStand.handleEntityEvent` 32 on a client: the hit sound, played
    /// locally on the stand's source (`NEUTRAL`, 0.3, 1.0), and `lastHit` set
    /// to the level's game time, which starts `ArmorStandRenderer`'s wobble.
    pub(super) fn armor_stand_hit_event(&mut self, id: u32) {
        let time = self.world.game_time;
        let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id) else {
            return;
        };
        a.last_hit = time;
        let at = [a.position.x, a.position.y, a.position.z];
        // `Level.playLocalSound`: heard on this client.
        self.audio.play_on(
            horizon_client::sound_engine::NEUTRAL,
            "minecraft:entity.armor_stand.hit",
            Some(at),
            0.3,
            1.0,
        );
    }
    /// The end of `ArmorStand.hurtServer` for a source in
    /// `#can_break_armor_stand` or `#always_kills_armor_stands`, which returns
    /// true: a creative causing player breaks the stand at once; otherwise the
    /// first hit (`always_kills` skips it) wobbles it and posts `entity_damage`,
    /// and a second hit within five ticks breaks it (`brokenByPlayer`). `by` is
    /// the causing entity the game events are attributed to.
    fn break_armor_stand_by_hit(
        &mut self,
        i: usize,
        creative: bool,
        always_kills: bool,
        by: Option<super::commands::Target>,
    ) -> bool {
        let id = self.armor_stands[i].id;
        self.stand_damaged(id, "minecraft:player_attack", self.own_entity_id() as u32);
        // A damage listener may have removed this or another stand: find it again.
        let Some(i) = self.armor_stands.iter().position(|a| a.id == id) else {
            return true;
        };
        let time = self.world.game_time;
        let at = self.armor_stands[i].position;
        let at = [at.x, at.y, at.z];
        if creative {
            let (width, height) = stand_box(&self.armor_stands[i]);
            self.armor_stands.remove(i);
            self.audio
                .play("minecraft:entity.armor_stand.break", Some(at), 1.0, 1.0);
            self.show_breaking_particles(at, f64::from(width), f64::from(height));
            // ArmorStand.kill(level, the causing entity).
            self.stand_game_event("minecraft:entity_die", at, by);
            return true;
        }
        if time - self.armor_stands[i].last_hit > 5 && !always_kills {
            // First hit: `broadcastEntityEvent(this, 32)`, whose clients play
            // the hit sound and wobble the stand (`handleEntityEvent`); the
            // server plays no sound itself. Then
            // gameEvent(ENTITY_DAMAGE, the causing entity).
            let id = self.armor_stands[i].id as i32;
            self.lan_entity_event(id, ARMOR_STAND_HIT_EVENT, at);
            self.stand_game_event("minecraft:entity_damage", at, by);
            self.armor_stands[i].last_hit = time;
            return true;
        }
        // brokenByPlayer: the stand item, with the stand's name, pops at its
        // block, then brokenByAnything: the sound, the loot table and the
        // equipment above its block; then the particles and the kill.
        let a = self.armor_stands.remove(i);
        let (width, height) = stand_box(&a);
        let mut stand = ItemStack::new("minecraft:armor_stand", 1);
        if let Some(name) = &a.custom_name {
            stand.data_mut().custom_name =
                Some(horizon_client::scoreboard::component_tag(&name.component()));
        }
        let block = [
            a.position.x.floor() as i32,
            a.position.y.floor() as i32,
            a.position.z.floor() as i32,
        ];
        self.pop_resource(block, stand);
        self.audio
            .play("minecraft:entity.armor_stand.break", Some(at), 1.0, 1.0);
        self.armor_stand_death_drops(&a, "minecraft:player_attack", self.own_entity_id() as u32);
        let (above, drops) = broken_armor_stand_equipment(a, &world_stations!(self).enchantments);
        for stack in drops {
            self.pop_resource(above, stack);
        }
        self.show_breaking_particles(at, f64::from(width), f64::from(height));
        self.stand_game_event("minecraft:entity_die", at, by);
        true
    }
    /// `Entity.gameEvent(event, attributedTo)` for a stand at `at`: the
    /// causing player (a LAN guest too) or mob, else the stand itself (which
    /// no listener tells apart from none).
    fn stand_game_event(
        &mut self,
        event: &'static str,
        at: [f64; 3],
        by: Option<super::commands::Target>,
    ) {
        self.entity_event_by(event, at, by);
    }
    /// `ArmorStand.brokenByAnything` rolls the stand's entity loot table before
    /// the equipment. The resulting list crosses the existing living-drops hook;
    /// the stand item and equipment pop outside it, as in vanilla.
    fn armor_stand_death_drops(&mut self, stand: &ArmorStand, damage_type: &str, causing: u32) {
        let source = (!mod_api::__private::mods().is_empty())
            .then(|| super::creatures::death_hurt_source(damage_type, causing));
        // The stand has left the level's list, so its compound is made from it.
        let nbt = self.loot_reads_nbt().then(|| {
            let uuid = self.uuid_for(stand.id);
            let raw = self.persist.raw.get(&stand.id);
            let mut nbt = horizon_client::entity_nbt::armor_stand_to_nbt(stand, uuid, raw);
            self.save_portal_cooldown(stand.id, &mut nbt);
            self.put_landed_projectile_passengers(&mut nbt, stand.id);
            super::commands::without_id(nbt)
        });
        let dying = super::creatures::DyingDrops {
            entity: stand.id,
            kind: "minecraft:armor_stand",
            player: None,
            source,
            recently_hit: false,
            mint: None,
        };
        let (dying, stacks) = armor_stand_dying_drops(
            stand,
            self.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_DROPS),
            dying,
            |table| {
                let Some(loot) = horizon_client::structure_blocks::loot_data(
                    &self.options.resources,
                    &self.pack_files(),
                    self.res.item_defaults(),
                ) else {
                    return Vec::new();
                };
                if !loot.has_table(table) {
                    return Vec::new();
                }
                let params = horizon_world::loot::EntityLootParams {
                    this: horizon_world::loot::LootEntity {
                        on_fire: stand.fire_ticks > 0,
                        baby: false,
                        position: Some([stand.position.x, stand.position.y, stand.position.z]),
                        custom_name: stand
                            .custom_name
                            .as_ref()
                            .map(|n| horizon_client::scoreboard::component_tag(&n.component())),
                        custom_data: self.custom_data_of(super::commands::Target::Stand(stand.id)),
                        effects: horizon_client::mobs::drops::loot_effects(
                            &stand.effects,
                            &stand.ambient_effects,
                            &stand.hidden_effects,
                        ),
                        nbt: nbt.clone(),
                        ..horizon_world::loot::LootEntity::new("minecraft:armor_stand")
                    },
                    origin: Some([stand.position.x, stand.position.y, stand.position.z]),
                    ..Default::default()
                };
                match loot.random_sequence(table) {
                    Some(sequence) => loot.roll_entity(
                        table,
                        self.rand_sequences.get(sequence, self.level.seed),
                        &params,
                    ),
                    None => loot.roll_entity(table, &mut self.world.random, &params),
                }
            },
        );
        self.drop_death_items(
            &dying,
            stacks
                .into_iter()
                .map(|(stack, at)| (stack, at, 0))
                .collect(),
            |_, _| None,
        );
    }
    /// `entity_damaged_detail` for a stand `id` hit by `damage_type` from `causing`.
    pub(in crate::game) fn stand_damaged(&mut self, id: u32, damage_type: &str, causing: u32) {
        self.native_entity_damaged_detail(mod_api::__private::EntityDamagedDetailCall {
            entity: id,
            kind: "minecraft:armor_stand",
            damage_type,
            causing,
        });
    }
    /// `ArmorStand.brokenByAnything`, then `kill`, as burning out or a blast
    /// breaks a stand: its equipment pops above its block, the stand item does
    /// not drop.
    pub(super) fn break_armor_stand_by_anything(
        &mut self,
        i: usize,
        damage_type: &str,
        causing: u32,
    ) {
        let id = self.armor_stands[i].id;
        self.stand_damaged(id, damage_type, causing);
        // A damage listener may have removed this or another stand: find it again.
        let Some(i) = self.armor_stands.iter().position(|a| a.id == id) else {
            return;
        };
        let a = self.armor_stands.remove(i);
        let at = [a.position.x, a.position.y, a.position.z];
        // `brokenByAnything` plays the break sound before its drops, as the
        // player-break path above does.
        self.audio
            .play("minecraft:entity.armor_stand.break", Some(at), 1.0, 1.0);
        self.armor_stand_death_drops(&a, damage_type, causing);
        let source = self
            .level_entity(causing as i32)
            .or(Some(super::commands::Target::Stand(a.id)));
        let (pos, drops) = broken_armor_stand_equipment(a, &world_stations!(self).enchantments);
        for stack in drops {
            self.pop_resource(pos, stack);
        }
        self.entity_killed_event_by(at, source);
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
    }
    /// `ArmorStand.hurtServer` for a command's damage of `damage_type` from the
    /// causing entity `causing`, up to its sources that act and still return
    /// false: a blast breaks the stand (`brokenByAnything`, `kill`), fire that
    /// ignites stands lights it (or burns a burning one 0.15), and burning
    /// takes 4 health, all returning false. A source in
    /// `#can_break_armor_stand` or `#always_kills_armor_stands` hurts the
    /// stand as a player's hit does and returns true; every other source is
    /// refused (false), as `/damage` fails for it in vanilla.
    pub(super) fn command_damage_stand(
        &mut self,
        id: u32,
        damage_type: &str,
        causing: Option<super::commands::Target>,
    ) -> bool {
        use super::commands::Target;
        let Some(i) = self.armor_stands.iter().position(|a| a.id == id) else {
            return false;
        };
        let registry = &self.health_resources.damage;
        let Some(kind) = registry.id(damage_type) else {
            return false;
        };
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
            && matches!(causing, Some(Target::Mob(_)))
        {
            return false;
        }
        if registry.in_tag(kind, "minecraft:bypasses_invulnerability") {
            self.kill_target(Target::Stand(id));
            return false;
        }
        // Entity.isInvulnerableToBase: the flag, unless a creative player hits.
        let creative = match causing {
            Some(Target::Player) => self.creative,
            Some(Target::Guest(conn)) => self.command_guest(conn).is_some_and(|g| g.creative()),
            _ => false,
        };
        let invulnerable = self
            .persist
            .raw
            .get(&id)
            .is_some_and(|tag| horizon_client::entity_nbt::flag(tag, "Invulnerable"));
        // Entity.isInvulnerableToBase: the flag, then EnchantmentHelper.isImmuneToDamage.
        let a = &self.armor_stands[i];
        if (invulnerable && !creative)
            || a.invisible
            || a.marker
            || self.stand_immune_to_damage(i, damage_type, causing)
        {
            return false;
        }
        // ArmorStand.hurtServer attributes its game events to the source
        // entity: the player, a LAN guest or the mob.
        let by = match causing {
            Some(Target::Player | Target::Guest(_) | Target::Mob(_)) => causing,
            _ => None,
        };
        let registry = &self.health_resources.damage;
        let tagged = |tag: &str| registry.in_tag(kind, tag);
        let (explosion, ignites, burns) = (
            tagged("minecraft:is_explosion"),
            tagged("minecraft:ignites_armor_stands"),
            tagged("minecraft:burns_armor_stands"),
        );
        let causing_id = causing
            .and_then(|target| self.network_entity_id(target))
            .unwrap_or(0) as u32;
        let (breaks, always_kills) = (
            tagged("minecraft:can_break_armor_stand"),
            tagged("minecraft:always_kills_armor_stands"),
        );
        if explosion {
            self.break_armor_stand_by_anything(i, damage_type, causing_id);
            return false;
        }
        if ignites {
            if self.armor_stands[i].fire_ticks > 0 {
                self.cause_stand_damage(i, 0.15, damage_type, causing_id);
            } else {
                // igniteForSeconds(5.0f): at least 100 ticks, and
                // Entity.igniteForTicks calls clearFreeze.
                let a = &mut self.armor_stands[i];
                a.fire_ticks = a.fire_ticks.max(100);
                if let Some(horizon_core::nbt::Tag::Compound(map)) = self.persist.raw.get_mut(&id) {
                    map.remove(&"TicksFrozen".into());
                }
            }
            return false;
        }
        if burns && self.armor_stands[i].health > 0.5 {
            self.cause_stand_damage(i, 4.0, damage_type, causing_id);
            return false;
        }
        if !breaks && !always_kills {
            return false;
        }
        // A causing player who may not build (adventure, spectator) cannot.
        let may_build = match causing {
            Some(Target::Player) => self.may_build(),
            Some(Target::Guest(conn)) => self
                .command_guest(conn)
                .is_none_or(|g| g.abilities.may_build),
            _ => true,
        };
        if !may_build {
            return false;
        }
        self.break_armor_stand_by_hit(i, creative, always_kills, by)
    }
    /// A mod effect's Hurt change on a stand, through
    /// `ArmorStand.hurtServer` admission (`command_damage_stand`'s tag
    /// gates, as `/damage` asks it): a refused source — magic, wither, and
    /// every type outside the explosion/ignites/burns/can-break/always-kills
    /// tags — deals nothing; an admitted source acts with hurtServer's own
    /// fixed amounts and break/kill handling (the change's amount unused,
    /// as vanilla's hurtServer ignores it for a stand). An unregistered
    /// damage type hurts nothing, as on the mob path.
    pub(in crate::game) fn mod_hurt_stand(&mut self, stand_id: u32, source: &str, _amount: f32) {
        let _ = self.command_damage_stand(stand_id, source, None);
    }

    /// `EnchantmentHelper.isImmuneToDamage` for the stand at `i`: whether an
    /// enchantment on an active equipment slot has a `minecraft:damage_immunity`
    /// effect whose requirements hold for `damage_type` and `causing`.
    pub(super) fn stand_immune_to_damage(
        &mut self,
        i: usize,
        damage_type: &str,
        causing: Option<super::commands::Target>,
    ) -> bool {
        use super::commands::Target;
        let mut checks = Vec::new();
        let equipment = &self.armor_stands[i].equipment;
        for (stack, slot) in equipment.iter().zip(ArmorStand::SLOTS) {
            let Some(stack) = stack else { continue };
            let armor = matches!(slot, "head" | "chest" | "legs" | "feet");
            let hand = matches!(slot, "mainhand" | "offhand");
            for (id, level) in stack.enchantments() {
                let Some(def) = world_stations!(self).enchantments.get(id) else {
                    continue;
                };
                if !def.slots.iter().any(|s| {
                    s == slot || s == "any" || (s == "armor" && armor) || (s == "hand" && hand)
                }) {
                    continue;
                }
                let immunity = &def.effects["minecraft:damage_immunity"];
                for entry in immunity.as_array().into_iter().flatten() {
                    checks.push((entry.get("requirements").cloned(), *level));
                }
            }
        }
        if checks.is_empty() {
            return false;
        }
        let attacker = match causing {
            Some(Target::Player | Target::Guest(_)) => Some("minecraft:player".to_owned()),
            Some(Target::Mob(m_id)) => self
                .mobs
                .iter()
                .find(|m| m.id == m_id)
                .map(|m| m.kind.id.clone()),
            Some(Target::Stand(_)) => Some("minecraft:armor_stand".to_owned()),
            _ => None,
        };
        let canonical = if damage_type.contains(':') {
            damage_type.to_owned()
        } else {
            format!("minecraft:{damage_type}")
        };
        let pos = self.armor_stands[i].position;
        let place = self.hit_place(Some([pos.x, pos.y, pos.z]));
        let ctx = horizon_client::enchant::EffectContext {
            items: Some(world_items!(self)),
            damage_type: Some(&canonical),
            is_direct: attacker.is_some(),
            this: Some("minecraft:armor_stand"),
            attacker: attacker.as_deref(),
            direct_attacker: attacker.as_deref(),
            // `Enchantment.damageContext`: ORIGIN is the stand's position.
            origin: place.origin,
            place: Some(&place),
            ..Default::default()
        };
        let ench = &world_stations!(self).enchantments;
        let rng = &mut self.world.random;
        for (req, level) in checks {
            if req.is_none_or(|r| ench.condition(&r, level, &ctx, rng)) {
                return true;
            }
        }
        false
    }
    /// `ArmorStand.causeDamage`: the health less `amount`, broken by anything
    /// at 0.5 or less.
    fn cause_stand_damage(&mut self, i: usize, amount: f32, damage_type: &str, causing: u32) {
        let health = self.armor_stands[i].health - amount;
        if health <= 0.5 {
            self.break_armor_stand_by_anything(i, damage_type, causing);
        } else {
            let at = self.armor_stands[i].position;
            self.armor_stands[i].health = health;
            self.stand_game_event(
                "minecraft:entity_damage",
                [at.x, at.y, at.z],
                self.level_entity(causing as i32),
            );
        }
    }
}

impl Game<'_> {
    /// The armor stands a mob's `getEntitiesOfClass(LivingEntity.class)` can pick
    /// ([`horizon_client::mobs::MobWorld::armor_stands`]): `canBeSeenByAnyone` leaves out an
    /// invisible stand and a marker, and `canBeSeenAsEnemy` an invulnerable one.
    pub(in crate::game) fn armor_stand_targets(
        &self,
    ) -> Vec<(u32, horizon_client::mobs::TargetInfo)> {
        self.armor_stands
            .iter()
            .filter(|a| !a.invisible && !a.marker && a.health > 0.0)
            .map(|a| {
                let bounds = a.bounds();
                // `getEyeY`: the type's eye height (half size for a small stand), times its scale.
                let eye = a.probe_dimensions().2 as f32 * a.scale;
                let target = horizon_client::mobs::TargetInfo {
                    position: a.position,
                    eye_y: a.position.y + f64::from(eye),
                    bounds,
                    hitbox: bounds,
                    alive: true,
                    // `Entity.isInvulnerable`: the `Invulnerable` flag, or a hurt's window still
                    // open (`isTemporarilyInvulnerable`, `invulnerableTime > 0`).
                    can_be_seen_as_enemy: {
                        let (flag, window) = self.saved_invulnerability(a.id);
                        !flag && window <= 0
                    },
                    is_player: false,
                    creative: false,
                    passenger: a.vehicle.is_some(),
                };
                (a.id, target)
            })
            .collect()
    }
    /// The end of `LivingEntity.knockback` for armor stand `id`, with what the native hook
    /// left of the push: its `knockback_resistance` (netherite it wears) scales the strength,
    /// then the stand keeps half its motion and takes the push, upward too when on the ground.
    pub(in crate::game) fn knock_armor_stand(
        &mut self,
        id: u32,
        knock: horizon_client::health::Knock,
    ) {
        let catalog = self.motion.attributes.clone();
        let Some(a) = self.armor_stands.iter().find(|a| a.id == id) else {
            return;
        };
        let resistance = a
            .live
            .read(
                &catalog,
                "minecraft:armor_stand",
                "minecraft:knockback_resistance",
                horizon_world::attribute_map::ValueKind::Computed,
                Vec::new,
            )
            .unwrap_or(0.0);
        let power = knock.strength * (1.0 - resistance);
        if power <= 0.0 {
            return;
        }
        let (mut xd, mut zd) = (knock.x, knock.z);
        while xd * xd + zd * zd < f64::from(1.0e-5_f32) {
            let r = &mut self.world.random;
            xd = (r.next_double() - r.next_double()) * 0.01;
            zd = (r.next_double() - r.next_double()) * 0.01;
        }
        let len = (xd * xd + zd * zd).sqrt();
        if let Some(s) = self.armor_stands.iter_mut().find(|s| s.id == id) {
            s.velocity = Vec3::new(
                s.velocity.x / 2.0 - xd / len * power,
                if s.on_ground {
                    (s.velocity.y / 2.0 + power).min(0.4)
                } else {
                    s.velocity.y
                },
                s.velocity.z / 2.0 - zd / len * power,
            );
        }
    }
}

/// `ArmorStand.ignoreExplosion` (an invisible stand), and `hurtServer`
/// refusing an invisible or marker stand: such a stand outlasts any blast.
pub(super) fn spared_by_blast(a: &ArmorStand) -> bool {
    a.invisible || a.marker
}
