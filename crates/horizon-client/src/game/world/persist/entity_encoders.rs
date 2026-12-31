impl Game<'_> {
    /// `Entity::save_nbt` for a mob: a rider is saved inside its root vehicle,
    /// in the root's chunk; a boat's or cart's passengers inside the vehicle.
    pub(super) fn save_mob(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let m = &self.mobs[i];
        // `Entity.shouldBeSaved`: a passenger saves only under its root, even
        // when that root is a boat or cart retained off-level and never saved.
        let saves = self.save_vehicle_of(m.id).is_none()
            && keys.contains(&self.world.chunks.canonical(chunk_of(m.position)))
            && !m.removed;
        saves.then(|| {
            (
                self.world.chunks.canonical(chunk_of(self.mobs[i].position)),
                self.mob_tree_nbt(i),
            )
        })
    }
    pub(super) fn save_item(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let at = self.dropped[i].position;
        keys.contains(&self.world.chunks.canonical(chunk_of(at)))
            .then(|| {
                let id = self.dropped[i].id;
                let uuid = self.uuid_for(id);
                let mut tag = entity_nbt::item_entity_to_nbt_with_items(
                    &self.dropped[i],
                    uuid,
                    self.persist.raw.get(&id),
                    self.items(),
                );
                self.save_portal_cooldown(id, &mut tag);
                (self.world.chunks.canonical(chunk_of(at)), tag)
            })
    }
    pub(super) fn save_orb(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let (id, at) = (self.orbs[i].id, self.orbs[i].position);
        keys.contains(&self.world.chunks.canonical(chunk_of(at)))
            .then(|| {
                let uuid = self.uuid_for(id);
                let raw = anon_raw(&self.persist, "minecraft:experience_orb", at);
                let mut tag = with_raw(
                    with_raw(entity_nbt::orb_to_nbt(&self.orbs[i], uuid), raw.as_ref()),
                    self.persist.raw.get(&id),
                );
                self.save_portal_cooldown(id, &mut tag);
                (self.world.chunks.canonical(chunk_of(at)), tag)
            })
    }
    /// `Projectile.addAdditionalSaveData`'s `Owner`: the reference the projectile was loaded
    /// with, else the UUID of the mob that shot it (a shulker's bullet), which the mob keeps
    /// for its own save. A player's is left to the callers that write it.
    pub(in crate::game) fn projectile_owner_uuid(&mut self, i: usize) -> Option<[i32; 4]> {
        let p = &self.creatures.projectiles[i];
        let (owner_uuid, owner) = (p.owner_uuid, p.owner);
        self.projectile_owner_uuid_of(owner_uuid, owner)
    }
    /// [`Self::projectile_owner_uuid`] of a projectile out of the list (one
    /// landing its hit).
    pub(in crate::game) fn projectile_owner_uuid_of(
        &mut self,
        owner_uuid: Option<[i32; 4]>,
        owner: Option<Who>,
    ) -> Option<[i32; 4]> {
        match (owner_uuid, owner) {
            (Some(uuid), _) => Some(uuid),
            (None, Some(Who::Mob(id))) => Some(self.uuid_for(id)),
            _ => None,
        }
    }
    pub(super) fn save_projectile(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let p = &self.creatures.projectiles[i];
        if !keys.contains(&self.world.chunks.canonical(chunk_of(p.position)))
            || !entity_nbt::saved_with_chunk(p)
        {
            return None;
        }
        let owner = self.projectile_owner_uuid(i);
        let p = &self.creatures.projectiles[i];
        // `ShulkerBullet`'s target, over the UUID bridge: a mob the level has
        // no UUID for writes no `Target` rather than a made-up one.
        let target = match &p.kind {
            horizon_client::projectiles::ProjectileKind::ShulkerBullet {
                target: Some(who),
                ..
            } => self.save_who_uuid(*who),
            _ => None,
        };
        let raw = anon_raw(&self.persist, p.kind.id(), p.position);
        let uuid = saved_uuid(&self.persist, p.id);
        let in_block = p
            .arrow
            .as_ref()
            .and_then(|a| a.last_state)
            .map(|s| self.state_to_nbt(s));
        let tag = entity_nbt::arrow_to_nbt(p, uuid, owner, in_block, raw.as_ref())
            .or_else(|| entity_nbt::fireball_to_nbt(p, uuid, owner, raw.as_ref()))
            .or_else(|| entity_nbt::throwable_to_nbt(p, uuid, owner, raw.as_ref()))
            .or_else(|| entity_nbt::spit_or_bullet_to_nbt(p, uuid, owner, target, raw.as_ref()))?;
        // HasBeenShot is modeled for these projectiles. The generic raw
        // overlay also serves entity types whose shot flag is still opaque.
        let shot = tag.get("HasBeenShot").cloned();
        let mut tag = with_raw(tag, self.persist.raw.get(&p.id));
        if let (Some(shot), Tag::Compound(map)) = (shot, &mut tag) {
            map.insert("HasBeenShot".into(), shot);
        }
        // `can_break` is modeled too: a predicate the live projectile no
        // longer carries (rejected on load) must not come back from the raw
        // overlay, as vanilla writes it only when non-null.
        if p.can_break.is_none()
            && let Tag::Compound(map) = &mut tag
        {
            map.remove(&"can_break".into());
        }
        // `remember_tags` keeps the live `TicksFrozen` by id: one the projectile
        // has thawed must not come back from the compound it was loaded with.
        if self
            .persist
            .raw
            .get(&p.id)
            .is_none_or(|kept| kept.get("TicksFrozen").is_none())
            && let Tag::Compound(map) = &mut tag
        {
            map.remove(&"TicksFrozen".into());
        }
        self.save_projectile_portal_cooldown(p, &mut tag);
        Some((self.world.chunks.canonical(chunk_of(p.position)), tag))
    }
    /// The UUID a save writes for a reference to `who`, as `mob_to_nbt`'s
    /// `angry_at` does: the bridge's `who_uuid` over `EntityMemory::uuid_of`,
    /// which answers the UUID the entity was loaded or saved with. A mob the
    /// level has none for writes nothing.
    pub(in crate::game) fn save_who_uuid(&self, who: Who) -> Option<[i32; 4]> {
        entity_nbt::who_uuid(who, &mut |id| self.persist.uuid_of(id))
    }
    pub(super) fn save_falling(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let f = &self.falling[i];
        if !keys.contains(&self.world.chunks.canonical(chunk_of(f.position))) {
            return None;
        }
        let raw = match &f.saved {
            Some(saved) => Some(saved.1.clone()),
            None => anon_raw(&self.persist, "minecraft:falling_block", f.position),
        };
        let uuid = saved_uuid(&self.persist, f.id);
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
        let mut tag = with_raw(tag, raw.as_ref());
        if let Tag::Compound(fields) = &mut tag {
            fields.insert("PortalCooldown".into(), Tag::Int(f.portal.cooldown));
        }
        Some((self.world.chunks.canonical(chunk_of(f.position)), tag))
    }
    pub(super) fn save_rocket(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let (id, at) = (self.rockets[i].id, self.rockets[i].position);
        keys.contains(&self.world.chunks.canonical(chunk_of(at)))
            .then(|| {
                let uuid = self.uuid_for(id);
                let mut tag =
                    self.rockets[i].to_nbt(uuid, self.level.player_uuid, self.persist.raw.get(&id));
                self.save_portal_cooldown(id, &mut tag);
                (self.world.chunks.canonical(chunk_of(at)), tag)
            })
    }
    pub(super) fn save_trident(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let (id, at) = (self.tridents[i].id, self.tridents[i].position);
        keys.contains(&self.world.chunks.canonical(chunk_of(at)))
            .then(|| {
                let (uuid, reg) = (self.uuid_for(id), &self.pack.assets.registry);
                let mut tag = self.tridents[i].to_nbt(uuid, reg, self.persist.raw.get(&id));
                self.save_portal_cooldown(id, &mut tag);
                (self.world.chunks.canonical(chunk_of(at)), tag)
            })
    }
    pub(super) fn save_tnt(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let at = self.tnts[i].position;
        keys.contains(&self.world.chunks.canonical(chunk_of(at)))
            .then(|| (self.world.chunks.canonical(chunk_of(at)), self.tnt_nbt(i)))
    }
    pub(super) fn save_boat(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let b = &self.boats[i];
        let (id, at) = (b.id, b.position);
        if !keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
            return None;
        }
        let uuid = self.saved_uuid_or_random(id);
        let mut tag = b.to_nbt(uuid, self.persist.raw.get(&id));
        self.put_mob_passengers(&mut tag, id);
        // AbstractBoat.addAdditionalSaveData: the lead's holder.
        self.write_boat_leash(&mut tag, i);
        self.save_portal_cooldown(id, &mut tag);
        Some((self.world.chunks.canonical(chunk_of(at)), tag))
    }
    pub(super) fn save_cart(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let (id, at) = (self.carts[i].id, self.carts[i].position);
        if !keys.contains(&self.world.chunks.canonical(chunk_of(at))) {
            return None;
        }
        let uuid = self.saved_uuid_or_random(id);
        let mut tag = self.carts[i].to_nbt(uuid, self.persist.raw.get(&id));
        self.put_mob_passengers(&mut tag, id);
        self.save_portal_cooldown(id, &mut tag);
        Some((self.world.chunks.canonical(chunk_of(at)), tag))
    }
    pub(super) fn save_armor_stand(
        &mut self,
        i: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let a = &self.armor_stands[i];
        keys.contains(&self.world.chunks.canonical(chunk_of(a.position)))
            .then(|| {
                let uuid = self.saved_uuid_or_random(a.id);
                let mut tag = entity_nbt::armor_stand_to_nbt(a, uuid, self.persist.raw.get(&a.id));
                self.save_portal_cooldown(a.id, &mut tag);
                (self.world.chunks.canonical(chunk_of(a.position)), tag)
            })
    }
    /// The UUID kept for `id`, or a new one that is not remembered (what a
    /// saved vehicle or stand gets when it never had one).
    fn saved_uuid_or_random(&self, id: u32) -> [i32; 4] {
        self.persist
            .uuids
            .get(&id)
            .copied()
            .unwrap_or_else(random_uuid)
    }
}
