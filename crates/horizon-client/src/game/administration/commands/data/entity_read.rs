// Entity NBT read helpers for `/data` and command target inspection.
/// An entity's saved compound as `Entity.saveWithoutId` writes it.
pub(in crate::game) fn without_id(mut saved: Tag) -> Tag {
    if let Tag::Compound(c) = &mut saved {
        c.remove(&"id".into());
    }
    saved
}

impl Game<'_> {
    // ---- entity data ---------------------------------------------------

    /// `NbtPredicate.getEntityTagToCompare` uses `Entity.saveWithoutId`.
    /// Omit the entity's type id but keep the ids in its passenger tree.
    pub(in crate::game) fn entity_tag_to_compare(&mut self, t: Target) -> Option<Tag> {
        self.command_target_nbt(t).map(without_id)
    }
    /// A cloud as saved, which may be out of the level's list while it ticks.
    pub(in crate::game) fn cloud_compound(
        &self,
        c: &crate::game::dragon::Breath,
        uuid: [i32; 4],
    ) -> Tag {
        let [x, y, z] = c.at;
        let [yaw, pitch] = (self.persist.raw.get(&c.id))
            .map_or([0.0; 2], horizon_client::entity_nbt::loaded_rotation);
        // Read the live cloud, including its current radius and age;
        // the raw compound alone does not contain generated clouds.
        let mut tag = self.other_to_nbt(
            &super::OtherEntity {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: c.id,
                kind: "minecraft:area_effect_cloud".into(),
                item_transformation: None,
                interaction: None,
                knot_check: None,
                eye: None,
                position: horizon_core::geometry::Vec3::new(x, y, z),
                yaw,
                pitch,
            },
            uuid,
        );
        // Entity.saveWithoutId's common fields, also for a cloud never saved.
        crate::game::persist::write_static_entity_fields(&mut tag);
        crate::game::potions::write_cloud_data_fields(&mut tag, c);
        // A thrown potion's cloud has no raw compound to read these from.
        if let (Tag::Compound(tag), Tag::Compound(mut saved)) = (
            &mut tag,
            crate::game::potions::potion_cloud_to_nbt(c, uuid, None),
        ) {
            for key in ["potion_contents", "Owner", "custom_particle"] {
                if let Some(value) = saved.remove(&key.into())
                    && !tag.contains_key(&key.into())
                {
                    tag.insert(key.into(), value);
                }
            }
        }
        tag
    }
    /// The entity as saved, including its type id. An entity
    /// in another level is read in the level that holds it.
    pub(in crate::game) fn command_target_nbt(&mut self, t: Target) -> Option<Tag> {
        self.in_read_target_level(t, |g| g.command_target_nbt_here(t))
            .flatten()
    }

    /// `Entity.saveWithoutId` writes the live passenger tree in its owning level.
    fn command_target_nbt_here(&mut self, t: Target) -> Option<Tag> {
        if let Some(left) = self.left_entity(t) {
            return Some(left.nbt.clone());
        }
        let mut body = self.entity_nbt_in_level(t)?;
        if !matches!(t, Target::Mob(_) | Target::Guest(_) | Target::General(_)) {
            self.put_saved_passenger_position(&mut body, t);
        }
        if !matches!(
            t,
            Target::Mob(_)
                | Target::Boat(_)
                | Target::Cart(_)
                | Target::Tnt(_)
                | Target::General(_)
                | Target::Projectile(_)
                | Target::Trident(_)
        ) && let Some(id) = crate::game::native_entities::target_id(t)
        {
            self.put_mob_passengers(&mut body, id);
        }
        Some(body)
    }

    /// The acting player's own UUID: a guest's turn (the window's player on
    /// the server thread) keeps the world owner's in `level`.
    fn saved_player_uuid(&self) -> Option<[i32; 4]> {
        self.lan_acting_uuid
            .map(horizon_client::lan::playerdata::uuid_ints)
            .or(self.level.player_uuid)
    }
    /// [`Self::entity_nbt`] of the player whose turn it is.
    pub(in crate::game) fn player_nbt(&mut self) -> Option<Tag> {
        self.player.as_ref()?;
        self.sync_level();
        let mut tag = self.level.player_tag();
        // `ServerPlayer.addAdditionalSaveData` always stores the tracker.
        self.load_warden_tracker();
        set_key(
            &mut tag,
            "warden_spawn_tracker",
            self.sculk.tracker.to_nbt(),
        );
        if let Some(u) = self.saved_player_uuid() {
            set_key(&mut tag, "UUID", Tag::IntArray(u.to_vec()));
        }
        // NbtPredicate.getEntityTagToCompare: a player's held stack.
        let selected = self.level.selected_slot;
        let held = match tag.get("Inventory") {
            Some(Tag::List(items)) => items
                .iter()
                .find(|i| matches!(i.get("Slot"), Some(Tag::Byte(b)) if i32::from(*b) == selected))
                .cloned(),
            _ => None,
        };
        if let Some(mut stack) = held {
            if let Tag::Compound(c) = &mut stack {
                c.remove(&"Slot".into());
            }
            set_key(&mut tag, "SelectedItem", stack);
        }
        Some(tag)
    }
    /// `Entity.saveWithoutId` of the projectile `p`, which may be out of the
    /// list while it lands its hit: what `/data get entity` reads, and an
    /// entity predicate's `nbt` (`NbtPredicate.getEntityTagToCompare`),
    /// its riders under `Passengers`.
    pub(in crate::game) fn projectile_nbt(
        &mut self,
        p: &horizon_client::projectiles::Projectile,
    ) -> Option<Tag> {
        let player_uuid = self.saved_player_uuid();
        let uuid = self.uuid_for(p.id);
        // A homing bullet's `Target` is the entity's, not the raw
        // compound's, as `save_projectile` writes it.
        let target = match &p.kind {
            horizon_client::projectiles::ProjectileKind::ShulkerBullet {
                target: Some(who),
                ..
            } => self.save_who_uuid(*who),
            _ => None,
        };
        let mob_owner = self.projectile_owner_uuid_of(p.owner_uuid, p.owner);
        // The kept reference first: the player bound to it may be a guest, not `player_uuid`.
        let owner = p
            .owner_uuid
            .or(if p.owner == Some(horizon_client::mobs::Who::Player) {
                player_uuid
            } else {
                mob_owner
            });
        let in_block = p
            .arrow
            .as_ref()
            .and_then(|a| a.last_state)
            .map(|s| self.state_to_nbt(s));
        let raw = self.persist.raw.get(&p.id);
        // Projectile.addAdditionalSaveData stores the retained EntityReference,
        // including an owner that is not currently resolved to a live entity.
        let mut tag = entity_nbt::arrow_to_nbt(p, uuid, owner, in_block, raw)
            .or_else(|| entity_nbt::fireball_to_nbt(p, uuid, owner, raw))
            .or_else(|| entity_nbt::throwable_to_nbt(p, uuid, owner, raw))
            .or_else(|| entity_nbt::spit_or_bullet_to_nbt(p, uuid, owner, target, raw))?;
        self.save_projectile_portal_cooldown(p, &mut tag);
        self.put_landed_projectile_passengers(&mut tag, p.id);
        Some(tag)
    }
    /// `Entity.saveWithoutId` of the trident `t` under its `uuid`, its riders
    /// under `Passengers`; `t` may be out of the list while it lands its hit.
    pub(in crate::game) fn trident_nbt(
        &mut self,
        t: &horizon_gameplay::trident::ThrownTrident,
        uuid: [i32; 4],
    ) -> Tag {
        let mut tag = self.trident_body_nbt(t, uuid);
        self.put_landed_projectile_passengers(&mut tag, t.id);
        tag
    }
    /// `Entity.saveWithoutId` of the rocket `r`, its riders under `Passengers`;
    /// `r` is out of the list while it bursts.
    pub(in crate::game) fn rocket_nbt(&mut self, r: &horizon_gameplay::fireworks::Rocket) -> Tag {
        let player_uuid = self.saved_player_uuid();
        let uuid = self.uuid_for(r.id);
        let mut tag = self.rocket_body_nbt(r, uuid, player_uuid);
        self.put_landed_projectile_passengers(&mut tag, r.id);
        tag
    }
    /// [`Self::rocket_nbt`] without the riders.
    fn rocket_body_nbt(
        &self,
        r: &horizon_gameplay::fireworks::Rocket,
        uuid: [i32; 4],
        player_uuid: Option<[i32; 4]>,
    ) -> Tag {
        let mut tag = r.to_nbt(uuid, player_uuid, self.persist.raw.get(&r.id));
        self.save_portal_cooldown(r.id, &mut tag);
        tag
    }
    /// [`Self::trident_nbt`] without the riders.
    fn trident_body_nbt(
        &self,
        t: &horizon_gameplay::trident::ThrownTrident,
        uuid: [i32; 4],
    ) -> Tag {
        let mut tag = t.to_nbt(
            uuid,
            &self.pack.assets.registry,
            self.persist.raw.get(&t.id),
        );
        self.save_portal_cooldown(t.id, &mut tag);
        tag
    }
    fn entity_nbt_in_level(&mut self, t: Target) -> Option<Tag> {
        let player_uuid = self.saved_player_uuid();
        Some(match t {
            // `FishingHook.shouldBeSaved` is false, and it keeps no compound here.
            // Neither is saved: `FishingHook.shouldBeSaved` and
            // `EnderDragonPart.shouldBeSaved` are false.
            Target::Hook(_) | Target::DragonPart(_) => return None,
            Target::General(id) => return self.general_passenger_tag(id),
            Target::Guest(_) => {
                return self
                    .for_player(t, |g| g.command_target_nbt(Target::Player))
                    .flatten();
            }
            Target::Player => return self.player_nbt(),
            Target::Mob(id) => {
                // `saveWithoutId` writes the entity as saved, riders under
                // `Passengers`: `/data get` reads the same tree persistence does (arismoko/horizon#1519).
                let i = self
                    .mob_index
                    .cached(&self.mobs, id)
                    .or_else(|| horizon_client::mobs::position_by_id(&self.mobs, id))?;
                let mut tag = self.mob_tree_nbt(i);
                let session = self
                    .lan_trade_conn(id)
                    .and_then(|conn| self.lan_trade_session(conn))
                    .or_else(|| {
                        self.station
                            .as_ref()
                            .and_then(|s| s.merchant.as_ref())
                            .filter(|m| m.mob == Some(id))
                            .map(|m| &*m.session)
                    });
                if let (Some(session), Tag::Compound(data)) = (session, &mut tag) {
                    data.insert("Offers".into(), entity_nbt::offers_to_nbt(&session.offers));
                    data.insert("Xp".into(), Tag::Int(session.xp));
                }
                tag
            }
            Target::Item(id) => {
                let uuid = self.uuid_for(id);
                let e = self.dropped.iter().find(|e| e.id == id)?;
                let mut tag = entity_nbt::item_entity_to_nbt_with_items(
                    e,
                    uuid,
                    self.persist.raw.get(&id),
                    self.items(),
                );
                self.save_portal_cooldown(id, &mut tag);
                tag
            }
            Target::Stand(id) => {
                let uuid = self.uuid_for(id);
                let a = self.armor_stands.iter().find(|a| a.id == id)?;
                let mut tag = entity_nbt::armor_stand_to_nbt(a, uuid, self.persist.raw.get(&id));
                self.save_portal_cooldown(id, &mut tag);
                tag
            }
            Target::Frame(id) => {
                let uuid = self.uuid_for(id);
                let f = self.item_frames.iter().find(|f| f.id == id)?;
                entity_nbt::item_frame_to_nbt(f, uuid, self.persist.raw.get(&id))
            }
            Target::Painting(id) => {
                let uuid = self.uuid_for(id);
                let p = self.paintings.iter().find(|p| p.id == id)?;
                entity_nbt::painting_to_nbt(p, uuid, self.persist.raw.get(&id))
            }
            Target::Boat(id) => {
                let uuid = self.uuid_for(id);
                let i = self.boats.iter().position(|b| b.id == id)?;
                let b = &self.boats[i];
                let mut tag = b.to_nbt(uuid, self.persist.raw.get(&id));
                // Entity.saveWithoutId: the actual runtime passenger tree.
                self.put_mob_passengers(&mut tag, id);
                // AbstractBoat.addAdditionalSaveData: the live or pending leash.
                self.write_boat_leash(&mut tag, i);
                self.save_portal_cooldown(id, &mut tag);
                tag
            }
            Target::Cart(id) => {
                let uuid = self.uuid_for(id);
                let c = self.carts.iter().find(|c| c.id == id)?;
                let mut tag = c.to_nbt(uuid, self.persist.raw.get(&id));
                self.put_mob_passengers(&mut tag, id);
                self.save_portal_cooldown(id, &mut tag);
                tag
            }
            Target::Fangs(id) => {
                let uuid = self.uuid_for(id);
                let f = self.fangs.list.iter().find(|f| f.id == id)?;
                self.fangs_to_nbt(f, uuid)
            }
            Target::Other(id) => {
                let uuid = self.uuid_for(id);
                let o = self.others.iter().find(|o| o.id == id)?.clone();
                self.other_to_nbt(&o, uuid)
            }
            Target::Orb(id) => {
                let uuid = self.uuid_for(id);
                let tag = entity_nbt::orb_to_nbt(self.orbs.iter().find(|o| o.id == id)?, uuid);
                let mut tag = crate::game::persist::with_raw(tag, self.persist.raw.get(&id));
                self.save_portal_cooldown(id, &mut tag);
                tag
            }
            Target::Projectile(id) => {
                let p = self
                    .creatures
                    .projectiles
                    .iter()
                    .find(|p| p.id == id)?
                    .clone();
                self.projectile_nbt(&p)?
            }
            Target::Crystal(id) => {
                let c = self.crystals.iter().find(|c| c.id == id)?;
                let mut tag = self.persist.crystal_tag(c);
                self.save_portal_cooldown(id, &mut tag);
                tag
            }
            Target::Dragon(id) => {
                let d = self.dragon.get(id)?;
                let uuid = self.persist.uuids.get(&id).copied();
                // The place alone may name another dragon's record.
                let raw = self
                    .persist_anon("minecraft:ender_dragon", d.position)
                    .filter(|raw| entity_nbt::uuid(raw).is_none_or(|u| Some(u) == uuid));
                let tag = d.to_nbt(uuid.unwrap_or_else(random_uuid), raw);
                crate::game::persist::with_raw(tag, self.persist.raw.get(&id))
            }
            Target::Tnt(id) => {
                let i = self.tnts.iter().position(|t| t.id == id)?;
                self.tnt_nbt(i)
            }
            Target::Cushion(id) => {
                let uuid = self.uuid_for(id);
                let c = self.cushions.iter().find(|c| c.id == id)?;
                entity_nbt::cushion_to_nbt(c, uuid, self.persist.raw.get(&id))
            }
            Target::Falling(id) => {
                let f = self.falling.iter().find(|f| f.id == id)?.clone();
                let (uuid, raw) = match &f.saved {
                    Some(saved) => (saved.0, Some(&saved.1)),
                    None => (self.uuid_for(id), None),
                };
                let tag = entity_nbt::falling_block_to_nbt(
                    self.state_to_nbt(f.state),
                    f.position,
                    f.velocity,
                    f.age,
                    f.drop_item,
                    f.damage,
                    f.fall_distance,
                    f.on_ground,
                    f.rotation,
                    uuid,
                );
                let mut tag = crate::game::persist::with_raw(tag, raw);
                // `Entity.saveWithoutId`: the live `PortalCooldown` its own
                // portal state ticks down, as the chunk save writes it.
                if let Tag::Compound(fields) = &mut tag {
                    fields.insert("PortalCooldown".into(), Tag::Int(f.portal.cooldown));
                }
                tag
            }
            Target::Rocket(id) => {
                let uuid = self.uuid_for(id);
                let r = self.rockets.iter().find(|r| r.id == id)?;
                self.rocket_body_nbt(r, uuid, player_uuid)
            }
            Target::Cloud(id) => {
                let uuid = self.uuid_for(id);
                self.cloud_compound(self.breath_clouds.iter().find(|c| c.id == id)?, uuid)
            }
            Target::Trident(id) => {
                let uuid = self.uuid_for(id);
                let t = self.tridents.iter().find(|t| t.id == id)?;
                let mut tag = self.trident_body_nbt(t, uuid);
                self.put_mob_passengers(&mut tag, id);
                tag
            }
            Target::Spawner(id) => {
                let s = self.ominous_spawners.iter().find(|s| s.id == id)?;
                let [x, y, z] = s.position;
                entity_nbt::ominous_item_spawner_to_nbt(
                    &s.item,
                    horizon_core::geometry::Vec3::new(x, y, z),
                    s.spawn_item_after,
                    s.uuid,
                    s.raw.as_deref(),
                )
            }
            // LeashFenceKnotEntity saves nothing of its own: the common
            // entity fields, as an explicitly summoned knot's.
            Target::Knot(id) => {
                let knot_ref = self.natural_knot_ref(id)?;
                let fence = knot_ref.fence;
                let base = knot_ref.base;
                let uuid = *self.persist.uuids.get(&id)?;
                let knot = super::OtherEntity {
                    attachment_lifetime: Default::default(),
                    // A serialization view, not a second resident entity.
                    join: horizon_client::join_seq::JoinSeq::UNJOINED,
                    id,
                    kind: "minecraft:leash_knot".into(),
                    position: horizon_client::mobs::leash::knot_state(fence).position,
                    yaw: 0.0,
                    pitch: 0.0,
                    item_transformation: None,
                    interaction: None,
                    knot_check: None,
                    eye: None,
                };
                let mut tag = self.other_to_nbt(&knot, uuid);
                // Entity.saveWithoutId writes `Fire`, `Invulnerable`, and optional flags.
                let fire =
                    base.fire_ticks
                        .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                set_key(&mut tag, "Fire", Tag::Short(fire));
                set_key(
                    &mut tag,
                    "Invulnerable",
                    Tag::Byte(i8::from(base.invulnerable)),
                );
                if let Tag::Compound(map) = &mut tag {
                    for (key, flag) in [
                        ("Silent", base.silent),
                        ("Glowing", base.glowing),
                        ("NoGravity", base.no_gravity),
                    ] {
                        let key = key.into();
                        if flag {
                            map.insert(key, Tag::Byte(1));
                        } else {
                            map.remove(&key);
                        }
                    }
                }
                tag
            }
        })
    }
}
