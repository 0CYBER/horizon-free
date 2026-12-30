use super::*;
use mod_api::ClientEntityLeaveReason;

impl Game<'_> {
    pub(super) fn apply_set_entity_data_packet(&mut self, p: &play::SetEntityData) {
        if let Some(r) = self.remote.as_mut() {
            for (index, _, value) in &p.values {
                if let (4, Value::Bool(silent)) = (index, value) {
                    if p.id == r.entity_id {
                        r.local_entity_silent = *silent;
                    }
                    if let Some(t) = r.entities.get_mut(&p.id) {
                        t.silent = *silent;
                    }
                }
                if let (horizon_protocol::general_entity::PICKABLE_DATA, Value::Bool(pickable)) =
                    (*index, value)
                {
                    r.general_entities.set_pickable(p.id, *pickable);
                }
            }
        }
        // Nothing below adds or removes a mob, so one lookup serves the whole packet.
        let mob_at = self.remote_mob_slot(p.id);
        // Entity.DATA_SHARED_FLAGS_ID, DATA_CUSTOM_NAME and
        // DATA_CUSTOM_NAME_VISIBLE: server NPCs and holograms rely on
        // these instead of saved NBT.
        if let Some(m) = mob_at.map(|i| &mut self.mobs[i]) {
            for (index, _, value) in &p.values {
                match (index, value) {
                    (0, Value::Byte(flags)) => {
                        m.invisible = flags & 0x20 != 0;
                        m.glowing = flags & 0x40 != 0;
                    }
                    (2, Value::OptText(name)) => {
                        let text = name.as_ref().map(horizon_client::entity_nbt::name_text);
                        m.custom_name = text.as_ref().map(horizon_client::text::Text::plain);
                        m.custom_name_text = text;
                    }
                    (2, Value::Text(name)) => {
                        let text = horizon_client::entity_nbt::name_text(name);
                        m.custom_name = Some(text.plain());
                        m.custom_name_text = Some(text);
                    }
                    (3, Value::Bool(visible)) => m.name_visible = *visible,
                    _ => {}
                }
            }
        }
        if let Some((_, _, Value::Byte(flags))) = p.values.iter().find(|v| v.0 == 0)
            && let Some(r) = self.remote.as_mut()
            && r.entities.contains_key(&p.id)
        {
            if flags & 0x40 != 0 {
                r.glowing.insert(p.id);
            } else {
                r.glowing.remove(&p.id);
            }
        }
        // `VehicleEntity`'s synched hurt counters (DATA_ID_HURT,
        // DATA_ID_HURTDIR, DATA_ID_DAMAGE): the wobble a hurt
        // minecart or boat shows on this client. A server's
        // `hurtServer` sets them, so they arrive here, not with
        // the damage event.
        if let Some(i) = self.carts.iter().position(|c| c.id == p.id as u32) {
            self.carts.update(i, |c| {
                for (index, _, value) in &p.values {
                    match (index, value) {
                        (8, Value::Int(t)) => c.hurt_time = *t,
                        (9, Value::Int(d)) => c.hurt_dir = *d,
                        (10, Value::Float(d)) => c.damage = *d,
                        _ => {}
                    }
                }
            });
        } else if let Some(i) = self.boats.iter().position(|b| b.id == p.id as u32) {
            self.boats.update(i, |b| {
                for (index, _, value) in &p.values {
                    match (index, value) {
                        (8, Value::Int(t)) => b.hurt_time = *t,
                        (9, Value::Int(d)) => b.hurt_dir = *d,
                        (10, Value::Float(d)) => b.damage = *d,
                        _ => {}
                    }
                }
            });
        }
        self.remote_mob_data(mob_at, &p.values);
        if let Some(m) = mob_at.map(|i| &mut self.mobs[i])
            && m.species() == horizon_client::mobs::Species::Creeper
        {
            for (index, _, value) in &p.values {
                match (index, value) {
                    // Creeper.DATA_SWELL_DIR, DATA_IS_POWERED, DATA_IS_IGNITED.
                    (16, Value::Int(dir)) => m.extra.counter = *dir,
                    (17, Value::Bool(powered)) => m.extra.charged = *powered,
                    (18, Value::Bool(ignited)) => m.extra.flag = *ignited,
                    _ => {}
                }
            }
        }
        if let Some(m) = mob_at.map(|i| &mut self.mobs[i]) {
            for (index, _, value) in &p.values {
                match (index, value) {
                    // Entity.DATA_TICKS_FROZEN: isFullyFrozen shakes it.
                    (7, Value::Int(ticks)) => m.ticks_frozen = *ticks,
                    // Strider.DATA_SUFFOCATING (after AgeableMob's two
                    // and DATA_BOOST_TIME): a cold strider shakes.
                    (19, Value::Bool(cold))
                        if m.species() == horizon_client::mobs::Species::Strider =>
                    {
                        m.extra.flag = *cold;
                    }
                    _ => {}
                }
            }
        }
        // LivingEntity.DATA_LIVING_ENTITY_FLAGS: for another player
        // too, remote_mob_data's apply reads index 8 above.
        let mannequin = mob_at.is_some_and(|i| &*self.mobs[i].kind.id == "minecraft:mannequin");
        let other = mannequin
            || self
                .remote
                .as_ref()
                .is_some_and(|r| r.level_players.contains_key(&p.id) && r.entity_id != p.id);
        // LivingEntity.onSyncedDataUpdated(SLEEPING_POS_ID): another
        // player lies down in their bed (drawn lying in it), or gets up.
        if other {
            for (index, _, value) in &p.values {
                if let (14, Value::OptPos(bed)) = (index, value) {
                    let code = bed.map_or(0, |b| self.bed_facing(b));
                    let at = bed.and_then(|head| self.sleeping_position(head));
                    if let Some(m) = mob_at.map(|i| &mut self.mobs[i]) {
                        m.extra.ints[1] = code;
                        if bed.is_some() {
                            // setPosToBed leaves the server's position alone
                            // when the client's bed has no sleep shape.
                            if let Some(at) = at {
                                m.position = at;
                                m.previous = at;
                            }
                            m.head_pitch = 0.0;
                            m.previous_head_pitch = 0.0;
                        }
                    }
                }
                // Avatar.DATA_PLAYER_MAIN_HAND (HumanoidArm: 0 left, 1
                // right): the arm a swing of the main hand moves.
                if let (15, Value::Id(arm)) = (index, value)
                    && let Some(m) = mob_at.map(|i| &mut self.mobs[i])
                {
                    m.extra.main_hand_left = *arm == 0;
                }
                // Avatar.DATA_PLAYER_MODE_CUSTOMISATION: the skin layers
                // the player shows (PlayerModelPart bits).
                if let (16, Value::Byte(bits)) = (index, value)
                    && let Some(m) = mob_at.map(|i| &mut self.mobs[i])
                {
                    m.extra.hidden_model_parts = !(*bits as u8) & 0x7F;
                }
            }
        }
        // LivingEntity.onSyncedDataUpdated(SLEEPING_POS_ID): this
        // player lies down in the bed, or gets up.
        if self.remote.as_ref().is_some_and(|r| r.entity_id == p.id) {
            for (index, _, value) in &p.values {
                match (index, value) {
                    (14, Value::OptPos(bed)) => {
                        if bed.is_some() && self.sleeping.is_none() {
                            self.sleep_timer = 0;
                        }
                        self.sleeping = *bed;
                        if let Some(head) = *bed {
                            // LivingEntity.onSyncedDataUpdated(SLEEPING_POS_ID): setPosToBed.
                            let at = self.sleeping_position(head);
                            if let Some(pl) = self.player.as_mut() {
                                if let Some(at) = at {
                                    pl.position = at;
                                }
                                pl.velocity = Vec3::ZERO;
                                pl.pitch = 0.0;
                            }
                            if let Some(at) = at {
                                self.previous_position = at;
                                self.drop_local_position_base();
                            }
                            self.pitch = 0.0;
                            self.snap_player_model_rotation();
                        }
                    }
                    // Entity.DATA_SHARED_FLAGS_ID's sprinting bit: the
                    // server stops the sprint after a hit's extra
                    // knockback (the flag only, as assignValues sets
                    // it: the speed modifier and wasSprinting stay).
                    // Its invisible bit (Entity.isInvisible): the
                    // Invisibility effect's, or a plugin's that hides
                    // the real body under a pose (arismoko/horizon#3788).
                    // Its glowing bit: the Glowing tag's or effect's, for
                    // the outline of the player's own body (#18838).
                    (0, Value::Byte(flags)) => {
                        if let Some(pl) = self.player.as_mut() {
                            pl.sprinting = flags & 0x08 != 0;
                            // Entity.DATA_SHARED_FLAGS_ID's fall-flying
                            // bit (0x80, `Entity.setSharedFlag(7, ...)`):
                            // `LivingEntity.updateFallFlying` clears the
                            // glide on the server only and `LocalPlayer`
                            // never ends one itself, so this packet is
                            // the glide's own end. Applied when it is
                            // handled — the frame's poll, before its
                            // ticks — as ClientPacketListener does, so a
                            // clear that arrives mid-tick lets that tick
                            // keep its glide travel (#7616).
                            pl.fall_flying = flags & -128 != 0;
                        }
                        let on_fire = flags & 0x01 != 0;
                        if let Some(r) = self.remote.as_mut() {
                            r.own_invisible = flags & 0x20 != 0;
                            r.own_glowing = flags & 0x40 != 0;
                            let was_on_fire = std::mem::replace(&mut r.own_on_fire, on_fire);
                            // The server put the fire out: the
                            // window's countdown ends with it.
                            if was_on_fire
                                && !on_fire
                                && let Some(pl) = self.player.as_mut()
                            {
                                pl.fire_ticks = pl.fire_ticks.min(0);
                            }
                        }
                    }
                    // Entity.DATA_AIR_SUPPLY_ID and
                    // Player.DATA_PLAYER_ABSORPTION_ID: the bubbles
                    // and golden hearts the server's player has.
                    (1, Value::Int(air)) => {
                        if let Some(pl) = self.player.as_mut() {
                            pl.air = *air;
                        }
                    }
                    // Entity.DATA_TICKS_FROZEN: the server's count of the
                    // powder snow freeze, which the client's own copy reads
                    // for the frost overlay, the frozen hearts and the
                    // shiver of its third-person model (#11217).
                    (7, Value::Int(ticks)) => {
                        if let Some(pl) = self.player.as_mut() {
                            pl.ticks_frozen = *ticks;
                        }
                    }
                    // LivingEntity.DATA_ARROW_COUNT_ID and DATA_STINGER_COUNT_ID.
                    (12, Value::Int(count)) => {
                        if let Some(r) = self.remote.as_mut() {
                            r.own_arrows = *count;
                        }
                    }
                    (13, Value::Int(count)) => {
                        if let Some(r) = self.remote.as_mut() {
                            r.own_stingers = *count;
                        }
                    }
                    // Entity.DATA_POSE: kept for the third-person body until the next
                    // pose packet or a change of the local pose replaces it.
                    (6, Value::Id(pose)) => {
                        let local = self.player.as_ref().map(|p| p.pose);
                        if let (Some(r), Some(local)) = (self.remote.as_mut(), local) {
                            r.own_pose = Some((crate::pose::Pose::from_id(*pose), local));
                        }
                    }
                    (19 | 20, Value::Id(v)) => {
                        if let Some(r) = self.remote.as_mut() {
                            r.own_shoulders[usize::from(*index == 20)] =
                                (*v > 0).then(|| (*v - 1).clamp(0, 4));
                        }
                    }
                    (17, Value::Float(amount)) => {
                        if let Some(pl) = self.player.as_mut() {
                            let _ = pl.internal_set_absorption(*amount);
                        }
                    }
                    (18, Value::Int(score)) => self.experience.score = *score,
                    // LivingEntity.DATA_LIVING_ENTITY_FLAGS: the server
                    // starts or stops this player's use, as an axe that
                    // disables the raised shield does (BlocksAttacks.disable's
                    // stopUsingItem). LocalPlayer.onSyncedDataUpdated.
                    (8, Value::Byte(flags)) => {
                        let selected = self.selected;
                        let using = self.using;
                        self.using = synced_local_use(using, *flags, selected, |slot| {
                            self.stack_in(slot).is_some()
                        });
                        // onSyncedDataUpdated's useItemRemaining: getUseDuration,
                        // without startUsingItem's event.
                        if using.is_none()
                            && let Some((slot, _)) = self.using
                            && let Some(stack) = self.stack_in(slot).cloned()
                        {
                            self.use_duration = self.use_duration(&stack);
                            self.use_start = super::super::super::using_item::UseStart::of(stack);
                        }
                    }
                    // Entity.DATA_NO_GRAVITY_ID: the server body stops falling, and so does this one.
                    (5, Value::Bool(no_gravity)) => {
                        if let Some(pl) = self.player.as_mut() {
                            pl.no_gravity = *no_gravity;
                        }
                    }
                    _ => {}
                }
            }
        }
        // Entity.DATA_SHARED_FLAGS_ID's crouching and sprinting bits:
        // another player's crouch (the model and Entity.isDiscrete's
        // name tag), and the dust a runner raises. A mannequin crouches
        // by its pose (remote_mob_data's DATA_POSE).
        if (mannequin
            || self
                .remote
                .as_ref()
                .is_some_and(|r| r.level_players.contains_key(&p.id)))
            && let Some(m) = mob_at.map(|i| &mut self.mobs[i])
        {
            for (index, _, value) in &p.values {
                if let (0, Value::Byte(flags)) = (index, value) {
                    if !mannequin {
                        m.extra.crouching = flags & 2 != 0;
                    }
                    m.extra.sprinting = flags & 8 != 0;
                }
            }
        }
        // Entity.DATA_NO_GRAVITY_ID for a dropped item: read before
        // the loop so a spawn carrying both the stack and the flag
        // keeps the flag whatever order they arrive in.
        let item_no_gravity = p.values.iter().find_map(|v| match v {
            (5, _, Value::Bool(flag)) => Some(*flag),
            _ => None,
        });
        for (index, _, value) in &p.values {
            // Entity.DATA_NO_GRAVITY: Entity.isNoGravity for dropped
            // items (or pending items whose stack has not arrived yet).
            if *index == 5
                && let Value::Bool(no_gravity) = value
            {
                if let Some(d) = self.dropped.iter_mut().find(|d| d.id == p.id as u32) {
                    d.no_gravity = *no_gravity;
                } else if let Some(pending) = self
                    .remote
                    .as_mut()
                    .and_then(|r| r.pending_items.get_mut(&p.id))
                {
                    pending.no_gravity = *no_gravity;
                }
            }
            if *index == ITEM_ENTITY_ITEM
                && let Value::Item(stack) = value
            {
                self.remote_item_data(p.id, stack, item_no_gravity);
            }
            // ExperienceOrb.DATA_VALUE (the icon's size).
            if *index == 8
                && let Value::Int(v) = value
                && let Some(o) = self.orbs.iter_mut().find(|o| o.id == p.id as u32)
            {
                o.value = *v;
            }
        }
        self.remote_object_data(p.id, &p.values);
        self.remote_projectile_data(p.id, &p.values);
        self.remote_dragon_data(p.id, &p.values);
        self.native_client_entity_data_size(p.id, &p.values);
    }

    pub(super) fn apply_set_equipment_packet(&mut self, p: play::SetEquipment) {
        self.remote_object_equipment(p.id, &p.slots);
        let items: Vec<(u8, Option<Arc<str>>, Option<ItemStack>)> = p
            .slots
            .iter()
            .map(|(slot, stack)| {
                (
                    *slot,
                    stack
                        .as_ref()
                        .filter(|s| s.count > 0)
                        .map(|s| self.item_name(s.item)),
                    self.to_stack(stack),
                )
            })
            .collect();
        // CrossbowItem.isCharged: the main hand's `charged_projectiles`
        // (AvatarRenderer.getArmPose holds a loaded crossbow up).
        let charged = p.slots.iter().find(|(slot, _)| *slot == 0).map(|(_, s)| {
            s.as_ref().is_some_and(|s| {
                matches!(
                    s.component(horizon_protocol::item::component::CHARGED_PROJECTILES),
                    Some(horizon_protocol::item::Component::Stacks(list))
                        if !list.is_empty()
                )
            })
        });
        if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32) {
            if let Some(charged) = charged
                && &*m.kind.id == "minecraft:player"
            {
                m.extra.charged = charged;
            }
            for (slot, item, stack) in items {
                let stack = stack.or_else(|| {
                    item.filter(|item| &**item != "minecraft:air")
                        .map(|item| ItemStack::new(&item, 1))
                });
                m.set_equipment_stack(slot as usize, stack);
            }
        }
    }

    pub(super) fn apply_take_item_entity_packet(&mut self, p: &play::TakeItemEntity) {
        if !self.is_logical_server()
            && mod_api::__private::listened(mod_api::HookId::ClientTakeItemEntity)
            && let Some(collected) = self.entity(p.item as u32)
        {
            let collector = self.entity(p.player as u32);
            self.native_client_take_item_entity(collected, collector, p.amount);
        }
        // ClientPacketListener.handleTakeItemEntity: the pickup sound at
        // the orb, item or arrow, whoever collects it (the server sends
        // none); an entity this client doesn't track sounds at this player.
        let orb_at = self
            .orbs
            .iter()
            .find(|o| o.id == p.item as u32)
            .map(|o| o.position);
        let orb = orb_at.is_some();
        let item = self.dropped.iter().find(|d| d.id == p.item as u32);
        let shot = self
            .creatures
            .projectiles
            .iter()
            .find(|s| s.id == p.item as u32);
        let shot = shot.map(|s| s.position).or_else(|| {
            self.tridents
                .iter()
                .find(|t| t.id == p.item as u32)
                .map(|t| t.position)
        });
        let at = match (item, shot) {
            (Some(d), _) => Some([d.position.x, d.position.y, d.position.z]),
            (None, Some(s)) => Some([s.x, s.y, s.z]),
            (None, None)
                if self
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.entity_id == p.player) =>
            {
                self.eye_position()
            }
            (None, None) => None,
        };
        // `ClientPacketListener.random`, the listener's own stream: a
        // pickup pitch is never a draw of the level's.
        if let Some(o) = orb_at {
            let mut r = horizon_client::random_source::create();
            let pitch = (r.next_float() - r.next_float()) * 0.35 + 0.9;
            self.audio.play(
                "minecraft:entity.experience_orb.pickup",
                Some([o.x, o.y, o.z]),
                0.1,
                pitch,
            );
        } else if let Some(at) = at {
            let mut r = horizon_client::random_source::create();
            let pitch = (r.next_float() - r.next_float()) * 1.4 + 2.0;
            self.audio
                .play("minecraft:entity.item.pickup", Some(at), 0.2, pitch);
        }
        // ItemPickupParticle toward the collector (this player, another one or a mob).
        let collector = if self
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == p.player)
        {
            super::super::super::pickups::Collector::Player
        } else {
            super::super::super::pickups::Collector::Mob(p.player as u32)
        };
        if let Some(item) = self.dropped.iter().find(|d| d.id == p.item as u32).cloned() {
            self.add_pickup(
                super::super::super::pickups::Taken::Item(Box::new(item)),
                collector,
            );
        } else if let Some(orb) = self.orbs.iter().find(|o| o.id == p.item as u32).cloned() {
            self.add_pickup(
                super::super::super::pickups::Taken::Orb(Box::new(orb)),
                collector,
            );
        } else if let Some(shot) = self
            .creatures
            .projectiles
            .iter()
            .find(|s| s.id == p.item as u32)
            .cloned()
        {
            // An arrow flies to its collector too, then goes.
            self.add_pickup(
                super::super::super::pickups::Taken::Arrow(Box::new(shot)),
                collector,
            );
        } else if let Some(trident) =
            (self.tridents.iter().find(|t| t.id == p.item as u32)).cloned()
        {
            // So does a trident: a server's client keeps them apart.
            self.add_pickup(
                super::super::super::pickups::Taken::Trident(Box::new(trident)),
                collector,
            );
        }
        // `handleTakeItemEntity` shrinks a dropped item by the packet's amount and
        // removes it only when empty.
        let rest = self
            .dropped
            .iter_mut()
            .find(|d| d.id == p.item as u32)
            .and_then(|d| {
                d.stack.count = d.stack.count.saturating_sub(p.amount.max(0) as u32);
                (d.stack.count > 0).then_some(())
            });
        // An orb stays: the server may still hold merged ones in it.
        if !orb && rest.is_none() {
            self.tell_client_entities_leave(&[p.item], ClientEntityLeaveReason::Removed);
            self.remove_entity(p.item);
        }
    }
}
