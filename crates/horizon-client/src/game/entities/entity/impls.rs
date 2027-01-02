/// A non-finite yaw keeps its old value. Only NaN does so for pitch, so infinities clamp.
macro_rules! validated_rotation {
    ($entity:expr, $rotation:expr) => {{
        let [old_yaw, old_pitch] = $entity.rotation();
        let [yaw, pitch] = $rotation;
        let yaw = if yaw.is_finite() { yaw } else { old_yaw };
        let pitch = if pitch.is_nan() { old_pitch } else { pitch };
        [yaw, pitch.clamp(-90.0, 90.0)]
    }};
}

impl Entity for Mob {
    const SERIALIZES_ATTACHMENTS: bool = true;

    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }

    fn set_on_ground(&mut self, on_ground: bool) {
        self.on_ground = on_ground;
    }
    /// `Entity.noPhysics`: written through the mod API; no mob tick rewrites it
    /// (a vex sets it only for the length of its own, custom travel). Its own
    /// field is the write's store, so `stored` is None for a mob.
    fn no_physics(&self, _stored: Option<bool>) -> bool {
        self.no_physics
    }
    /// `Entity.move(MoverType.PISTON, ...)` ends in `setPos`, which `Shulker`
    /// overrides to snap to the block centre.
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let moved = self.position.add_vector(movement);
        if self.species() == Species::Shulker {
            crate::mobs::shulker::client_set_pos(self, moved.x, moved.y, moved.z);
        } else {
            self.position = moved;
        }
    }
    fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.head_pitch]
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        let [yaw, pitch] = validated_rotation!(self, rotation);
        self.yaw = yaw;
        self.body_yaw = yaw;
        self.head_yaw = yaw;
        self.head_pitch = pitch;
        self.previous_yaw = self.yaw;
        self.previous_head_pitch = self.head_pitch;
    }
    fn native_type(&self) -> Cow<'static, str> {
        super::native_hooks::mob_kind(self).into()
    }
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_mob(index, keys)
    }
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        _uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag> {
        if !game.loads_as_mob(kind) {
            return Err(tag);
        }
        load_with_transfer!(game, transferred, load_mob, load_mob_transferred, tag, None);
        Ok(())
    }
    stored_motion!(fall_distance, stuck_multiplier);
    fn portal_size(&self) -> Option<(f32, f32)> {
        Some((self.width(), self.height()))
    }
    fn portal_bounds(&self, position: Vec3) -> Option<Aabb> {
        Some(self.bounds_at(position))
    }
    fn sweeps_portals(&self) -> bool {
        true
    }
    fn can_use_portal(&self, game: &Game<'_>) -> bool {
        game.mob_portal_eligible(self)
    }
    /// `PersistentEntitySectionManager.Callback.onRemove`: discard stops
    /// section enumeration immediately, before the entity list is swept; and
    /// `EntitySelectorParser`'s `Entity::isAlive` drops a dying mob at once.
    fn selector_target(&self) -> Option<Target> {
        (!self.removed).then_some(Target::Mob(self.id))
    }
    fn bounds(&self) -> Aabb {
        Mob::bounds(self)
    }
    fn on_ground(&self) -> bool {
        self.on_ground
    }
    /// The type's default: the piston push reads [`Mob::max_up_step`], with
    /// the mob's attribute map.
    fn get_step_height(&self) -> f32 {
        self.kind.step_height as f32
    }
    fn is_alive(&self) -> bool {
        !self.removed && self.alive()
    }
    fn is_removed(&self) -> bool {
        self.removed
    }
    fn is_spectator(&self) -> bool {
        self.extra.spectator
    }
    fn is_living(&self) -> bool {
        true
    }
    /// `Bat.isIgnoringBlockTriggers`.
    fn is_ignoring_block_triggers(&self) -> bool {
        self.species() == Species::Bat
    }
    /// `Warden.ignoreExplosion`: while it digs or emerges.
    fn ignores_explosion(&self, blast: &Blast) -> bool {
        !self.alive()
            || blast.spared == Some(self.id)
            || (self.species() == Species::Warden
                && horizon_client::mobs::warden::digging_or_emerging(self))
    }
    fn explosion_knockback_resistance(
        &self,
        cx: &super::living_attributes::AttributeReads<'_>,
    ) -> f64 {
        super::living_attributes::explosion_knockback_resistance(cx, self)
    }
    /// `getEyeHeight` of the mob as it stands: a baby's, a slime's or a
    /// phantom's own scaled eye height, not the adult kind's. The blast's box
    /// is its real `bounds`, so it needs no override.
    fn explosion_eye_height(&self) -> f64 {
        self.eye_height()
    }
    /// `Entity.push` sets `needsSync`.
    fn push_from_explosion(&mut self, push: Vec3) {
        if let Some(summed) = finite_velocity_add(self.velocity, push) {
            self.velocity = summed;
            self.needs_sync = true;
        }
    }
    fn is_supported_by(&self, pos: BlockPos) -> bool {
        self.supporting == Some([pos.x, pos.y, pos.z])
    }
    fn thunder_hit(&self) -> ThunderHit {
        if self.alive() {
            ThunderHit::Mob
        } else {
            ThunderHit::Untouched
        }
    }
}

/// `Entity.setOnGroundWithMovement` also applies to an external shove, even
/// for flyers whose own tick uses setPos. This is independent of arrow embedding.
macro_rules! nonliving_ground {
    () => {
        fn on_ground(&self) -> bool {
            self.on_ground
        }
        fn set_on_ground(&mut self, on_ground: bool) {
            self.on_ground = on_ground;
        }
        fn set_piston_on_ground(&mut self, on_ground: bool) {
            self.on_ground = on_ground;
        }
        fn move_support(&self) -> Option<BlockPos> {
            self.support.supporting_block
        }
        fn refresh_move_support(
            &mut self,
            scene: &mut horizon_client::collisions::SceneCollisions,
            movement: Option<Vec3>,
        ) {
            horizon_client::entities::check_body_support(
                scene,
                self.position,
                Entity::bounds(self),
                self.on_ground,
                movement,
                None,
                &mut self.support,
            );
        }
    };
}

impl Entity for ItemEntity {
    nonliving_ground!();
    fn ticks_after_projectiles(&self) -> bool {
        true
    }
    fn portal_opens_tick(&self) -> bool {
        true
    }
    fn set_position(&mut self, position: Vec3) {
        ItemEntity::set_position(self, position);
    }

    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        ItemEntity::set_position(self, self.position.add_vector(movement));
    }

    fn rotation(&self) -> [f32; 2] {
        self.rotation
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        self.rotation = validated_rotation!(self, rotation);
    }
    fn fluid_eye_y(&self) -> f64 {
        ItemEntity::fluid_eye_y(self)
    }
    fn native_type(&self) -> Cow<'static, str> {
        "minecraft:item".into()
    }
    fixed_entity_nbt!(
        "minecraft:item",
        save_item,
        load_item,
        load_item_transferred
    );
    stored_motion!(fall_distance, stuck);
    fn portal_size(&self) -> Option<(f32, f32)> {
        let [w, h, _] = self.dims();
        Some((w, h))
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Item(self.id))
    }
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Item
    }
    fn ignores_explosion(&self, blast: &Blast) -> bool {
        blast.items_ignore
    }
    fn explosion_eye_height(&self) -> f64 {
        ItemEntity::EYE_HEIGHT
    }
    fn bounds(&self) -> Aabb {
        ItemEntity::bounds(self)
    }
    fn piston_slime_bounce(&mut self, movement: Direction) {
        ItemEntity::piston_slime_bounce(self, movement);
    }
}

impl Entity for ExperienceOrb {
    nonliving_ground!();
    fn set_position(&mut self, position: Vec3) {
        ExperienceOrb::set_position(self, position);
    }

    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        self.set_position(self.position.add_vector(movement));
    }

    fn rotation(&self) -> [f32; 2] {
        self.rotation
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        self.rotation = validated_rotation!(self, rotation);
    }
    fn ticks_after_projectiles(&self) -> bool {
        true
    }
    fn native_type(&self) -> Cow<'static, str> {
        "minecraft:experience_orb".into()
    }
    fixed_entity_nbt!(
        "minecraft:experience_orb",
        save_orb,
        load_orb,
        load_orb_transferred
    );
    stored_motion!(fall_distance, stuck);
    fn portal_size(&self) -> Option<(f32, f32)> {
        let [w, h, _] = self.dims();
        Some((w, h))
    }
    /// An older one ticks before the boats and stands (`ordered_tick.rs`).
    fn portal_opens_tick(&self) -> bool {
        true
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Orb(self.id))
    }
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Orb
    }
    fn explosion_eye_height(&self) -> f64 {
        f64::from(0.5f32 * 0.85f32)
    }
    fn bounds(&self) -> Aabb {
        ExperienceOrb::bounds(self)
    }
    fn piston_slime_bounce(&mut self, movement: Direction) {
        self.velocity = piston_push::bounce_velocity(movement, self.velocity);
        self.on_ground = false;
        self.support = Default::default();
    }
}

impl Entity for Boat {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let position = self.position_mut();
        *position = position.add_vector(movement);
    }

    fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.pitch]
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        let [yaw, pitch] = validated_rotation!(self, rotation);
        self.yaw = yaw;
        self.previous_yaw = yaw;
        self.pitch = pitch;
        self.previous_pitch = self.pitch;
    }
    fn native_type(&self) -> Cow<'static, str> {
        self.entity_type().into()
    }
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_boat(index, keys)
    }
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag> {
        if !game.loads_as_boat(kind) {
            return Err(tag);
        }
        load_with_transfer!(
            game,
            transferred,
            load_boat,
            load_boat_transferred,
            tag,
            uuid,
            kind
        );
        Ok(())
    }
    stored_motion!(fall_distance, stuck);
    fn is_vehicle(&self) -> bool {
        true
    }
    /// `Boat.getEyeY`: the top of the 0.5625 box, or the `entity_size` answer's eye height.
    fn fluid_eye_y(&self) -> f64 {
        self.position.y + self.eye_height()
    }
    fn portal_size(&self) -> Option<(f32, f32)> {
        let [w, h, _] = self.dims();
        Some((w, h))
    }
    fn can_use_portal(&self, game: &Game<'_>) -> bool {
        game.vehicle_can_use_portal(self.id)
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Boat(self.id))
    }
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Vehicle
    }
    fn ignores_explosion(&self, blast: &Blast) -> bool {
        blast.vehicles_ignore
    }
    /// `EntityType.OAK_BOAT & co`: the full 0.5625.
    fn explosion_eye_height(&self) -> f64 {
        0.5625
    }
    fn bounds(&self) -> Aabb {
        Boat::bounds(self)
    }
}

impl Entity for Minecart {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let position = self.position_mut();
        *position = position.add_vector(movement);
    }

    fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.pitch]
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        let [yaw, pitch] = validated_rotation!(self, rotation);
        self.yaw = yaw;
        self.pitch = pitch;
    }
    fn native_type(&self) -> Cow<'static, str> {
        self.kind.id().into()
    }
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_cart(index, keys)
    }
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag> {
        if !loads_as_cart(kind) {
            return Err(tag);
        }
        load_with_transfer!(
            game,
            transferred,
            load_cart,
            load_cart_transferred,
            tag,
            uuid,
            kind
        );
        Ok(())
    }
    stored_motion!(fall_distance, stuck);
    fn is_vehicle(&self) -> bool {
        true
    }
    fn portal_size(&self) -> Option<(f32, f32)> {
        let [w, h, _] = self.dims();
        Some((w, h))
    }
    /// `AbstractMinecart.applyEffectsFromBlocks`: without `minecart_improvements`
    /// only the blocks where the cart is.
    fn portal_on_the_way(&self, game: &Game<'_>) -> bool {
        game.minecart_improvements()
    }
    fn can_use_portal(&self, game: &Game<'_>) -> bool {
        game.vehicle_can_use_portal(self.id)
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Cart(self.id))
    }
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Vehicle
    }
    fn ignores_explosion(&self, blast: &Blast) -> bool {
        blast.vehicles_ignore
    }
    fn bounds(&self) -> Aabb {
        Minecart::bounds(self)
    }
    /// `Game::tick_contacts` sweeps minecarts itself.
    fn sweeps_blocks_inside(&self) -> bool {
        false
    }
}

/// Width and height `EntityType.ARMOR_STAND` gives a stand.
fn armor_stand_size(stand: &ArmorStand) -> (f64, f64) {
    if stand.marker {
        (0.0, 0.0)
    } else if stand.small {
        (0.25, f64::from(0.9875f32))
    } else {
        (0.5, f64::from(1.975f32))
    }
}

impl Entity for ArmorStand {
    fn reset_fall_distance(&mut self) {
        self.enchantment_fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let position = self.position_mut();
        *position = position.add_vector(movement);
    }

    fn set_on_ground(&mut self, on_ground: bool) {
        self.on_ground = on_ground;
    }
    fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.pitch]
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        let [yaw, pitch] = validated_rotation!(self, rotation);
        self.yaw = yaw;
        self.previous_yaw = yaw;
        self.pitch = pitch;
        self.previous_pitch = self.pitch;
    }
    fn fluid_eye_y(&self) -> f64 {
        ArmorStand::fluid_eye_y(self)
    }
    fn native_type(&self) -> Cow<'static, str> {
        super::armor_stands::TYPE_ID.into()
    }
    fixed_entity_nbt!(
        "minecraft:armor_stand",
        save_armor_stand,
        load_armor_stand,
        load_armor_stand_transferred
    );
    stored_motion!(enchantment_fall_distance, stuck);
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Stand(self.id))
    }
    /// `ArmorStand.ignoreExplosion`: a visible stand feels only a burst that
    /// affects block-like entities (`items_ignore` is that flag, negated).
    fn ignores_explosion(&self, blast: &Blast) -> bool {
        self.invisible || blast.items_ignore
    }
    /// `EntityType.ARMOR_STAND`'s size, halved when small; a marker has none.
    fn explosion_box(&self) -> Aabb {
        let (w, h) = armor_stand_size(self);
        let half = w / 2.0;
        let p = self.position;
        Aabb::new(
            Vec3::new(p.x - half, p.y, p.z - half),
            Vec3::new(p.x + half, p.y + h, p.z + half),
        )
    }
    fn explosion_eye_height(&self) -> f64 {
        if self.marker {
            0.0
        } else if self.small {
            f64::from(0.9875f32)
        } else {
            f64::from(1.7775f32)
        }
    }
    /// A burst of wind pushes a stand that a blast only breaks.
    fn pushed_by_wind(&self) -> bool {
        true
    }
    fn bounds(&self) -> Aabb {
        ArmorStand::bounds(self)
    }
    fn on_ground(&self) -> bool {
        self.on_ground
    }
    /// A living entity's own flag too: keeping the old support flag would run
    /// Frost Walker while the stand is moving over open water.
    fn set_piston_on_ground(&mut self, on_ground: bool) {
        self.on_ground = on_ground;
    }
    fn is_living(&self) -> bool {
        true
    }
    /// `ArmorStand.isIgnoringBlockTriggers`.
    fn is_ignoring_block_triggers(&self) -> bool {
        self.marker
    }
    /// A NoGravity stand is not swept for the blocks it stands in (plates,
    /// fire): measured beside the real server, it never presses a plate nor
    /// catches fire, and does again once `NoGravity` is cleared. A marker is
    /// not either: `ArmorStand.hasPhysics` is false for it too, so
    /// `noPhysics` keeps it out of `applyEffectsFromBlocks`.
    fn sweeps_blocks_inside(&self) -> bool {
        !self.marker && !self.no_gravity
    }
    fn pushed_by_explosion(&self) -> bool {
        false
    }
    /// `Entity.noPhysics`: `Marker` or `NoGravity` unless a mod wrote it,
    /// recomputed from them on load because `readAdditionalSaveData` does.
    /// Its own field is the write's store, so `stored` is None for a stand.
    fn no_physics(&self, _stored: Option<bool>) -> bool {
        self.no_physics.unwrap_or(self.marker || self.no_gravity)
    }
    /// `ArmorStand.getPistonPushReaction`: a marker is ignored.
    fn get_piston_push_reaction(&self) -> PushReaction {
        if self.marker {
            PushReaction::IgnoreEntity
        } else {
            PushReaction::PushPull
        }
    }
    /// `ArmorStand.getDefaultDimensions`: the box a portal sweep follows, and
    /// the size its exit is placed by. `ArmorStand.readAdditionalSaveData`
    /// makes a stand without `hasPhysics` (a marker or a `NoGravity` one)
    /// `noPhysics`, so `Entity.isAffectedByBlocks` never runs its sweep and it
    /// enters no portal; a marker's box is `MARKER_DIMENSIONS`, 0 by 0, too.
    fn portal_size(&self) -> Option<(f32, f32)> {
        if self.marker || self.no_gravity {
            return None;
        }
        let (width, height) = armor_stand_size(self);
        Some((width as f32, height as f32))
    }
    fn portal_opens_tick(&self) -> bool {
        true
    }
}

impl Entity for PrimedTnt {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let position = self.position_mut();
        *position = position.add_vector(movement);
    }

    fn rotation(&self) -> [f32; 2] {
        self.rotation
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        self.rotation = validated_rotation!(self, rotation);
    }
    fn ticks_after_projectiles(&self) -> bool {
        true
    }
    fn waits_for_spawn_packet(&self) -> bool {
        true
    }
    fn native_type(&self) -> Cow<'static, str> {
        "minecraft:tnt".into()
    }
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_tnt(index, keys)
    }
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag> {
        if !loads_as_tnt(kind) {
            return Err(tag);
        }
        load_with_transfer!(game, transferred, load_tnt, load_tnt_transferred, tag, uuid);
        Ok(())
    }
    stored_motion!(fall_distance, stuck);
    /// `EntityTypes.TNT`'s explicit `eyeHeight(0.15F)`. Nothing vanilla reads
    /// for TNT depends on it (only `isEyeInFluid` does), but it is the type's.
    fn fluid_eye_y(&self) -> f64 {
        self.position.y + f64::from(0.15_f32)
    }
    /// `PrimedTnt` is 0.98 across.
    fn portal_size(&self) -> Option<(f32, f32)> {
        let [w, h, _] = self.dims();
        Some((w, h))
    }
    fn can_use_portal(&self, game: &Game<'_>) -> bool {
        game.tnt_can_use_portal(self.id)
    }
    /// An older one ticks before the boats and stands (`ordered_tick.rs`).
    fn portal_opens_tick(&self) -> bool {
        true
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Tnt(self.id))
    }
    /// Pushed from its position, not its eyes.
    fn explosion_eye_height(&self) -> f64 {
        0.0
    }
    fn bounds(&self) -> Aabb {
        PrimedTnt::bounds(self)
    }
    fn piston_slime_bounce(&mut self, movement: Direction) {
        self.velocity = piston_push::bounce_velocity(movement, self.velocity);
        // Leave the ground so the next tick does not apply the on-ground
        // Y * -0.5 friction that cancels the launch.
        self.on_ground = false;
        self.support = Default::default();
    }
}

/// The listed row is boxed (`Game::falling`), so the row is the entity.
impl Entity for Box<FallingBlock> {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let position = self.position_mut();
        *position = position.add_vector(movement);
    }
    fn rotation(&self) -> [f32; 2] {
        self.rotation
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        self.rotation = validated_rotation!(self, rotation);
    }
    fn ticks_after_projectiles(&self) -> bool {
        true
    }
    fn waits_for_spawn_packet(&self) -> bool {
        true
    }
    fn native_type(&self) -> Cow<'static, str> {
        "minecraft:falling_block".into()
    }
    fixed_entity_nbt!(
        "minecraft:falling_block",
        save_falling,
        load_falling,
        load_falling_transferred
    );
    stored_motion!(fall_distance, stuck);
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Falling(self.id))
    }
    fn bounds(&self) -> Aabb {
        FallingBlock::bounds(self)
    }
}

impl Entity for Projectile {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        // An explicit reset after flight supersedes what its contact sweep kept.
        let _ = self.take_block_contact_fall_distances();
        self.fall_distance = 0.0;
        if let Some(arrow) = self.arrow.as_deref_mut() {
            arrow.fall_distance = 0.0;
        }
    }
    /// A llama spit never calls `applyEffectsFromBlocks`, and an arrow
    /// without physics is not affected by blocks (`Entity.isAffectedByBlocks`).
    fn sweeps_blocks_inside(&self) -> bool {
        match &self.arrow {
            Some(arrow) => !arrow.no_physics,
            None => self.applies_block_effects(),
        }
    }
    fn moves_by_set_pos(&self) -> bool {
        true
    }
    fn portal_after_move(&self) -> bool {
        !matches!(
            self.kind,
            horizon_client::projectiles::ProjectileKind::LlamaSpit
                | horizon_client::projectiles::ProjectileKind::ShulkerBullet { .. }
        )
    }
    fn portal_again_after_move(&self) -> bool {
        matches!(
            self.kind,
            horizon_client::projectiles::ProjectileKind::ShulkerBullet { .. }
        )
    }
    fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.pitch]
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        let [yaw, pitch] = validated_rotation!(self, rotation);
        self.yaw = yaw;
        self.pitch = pitch;
        self.previous_yaw = self.yaw;
        self.previous_pitch = self.pitch;
    }
    fn native_type(&self) -> Cow<'static, str> {
        self.entity_type().into()
    }
    fn saves_in_chunk(&self) -> bool {
        !self.is_removed() && horizon_client::entity_nbt::saved_with_chunk(self)
    }
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_projectile(index, keys)
    }
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag> {
        match kind {
            "minecraft:arrow" | "minecraft:spectral_arrow" => {
                load_with_transfer!(
                    game,
                    transferred,
                    load_arrow,
                    load_arrow_transferred,
                    tag,
                    uuid,
                    player_uuid
                )
            }
            "minecraft:llama_spit" | "minecraft:shulker_bullet" => {
                load_with_transfer!(
                    game,
                    transferred,
                    load_spit_or_bullet,
                    load_spit_or_bullet_transferred,
                    tag,
                    uuid,
                    player_uuid
                )
            }
            "minecraft:fireball"
            | "minecraft:small_fireball"
            | "minecraft:dragon_fireball"
            | "minecraft:wind_charge"
            | "minecraft:breeze_wind_charge"
            | "minecraft:wither_skull" => load_with_transfer!(
                game,
                transferred,
                load_fireball,
                load_fireball_transferred,
                tag,
                uuid,
                player_uuid
            ),
            id if horizon_client::entity_nbt::throwable_kind(id).is_some() => {
                load_with_transfer!(
                    game,
                    transferred,
                    load_throwable,
                    load_throwable_transferred,
                    tag,
                    uuid,
                    player_uuid
                )
            }
            _ => return Err(tag),
        }
        Ok(())
    }
    stored_motion!(fall_distance, stuck_speed);
    /// Arrows and the thrown items and fireballs a chunk saves.
    fn portal_size(&self) -> Option<(f32, f32)> {
        (super::nether_portal::is_arrow(self) || super::nether_portal::is_portal_projectile(self))
            .then(|| super::nether_portal::projectile_box(self))
    }
    fn portal_from(&self) -> Option<Vec3> {
        Some(self.previous)
    }
    /// A llama's spit applies no block effects (`LlamaSpit.tick`): it flies past.
    fn portal_sweeps(&self) -> bool {
        (!super::nether_portal::is_arrow(self) || !self.stuck || self.previous != self.position)
            && !matches!(
                self.kind,
                horizon_client::projectiles::ProjectileKind::LlamaSpit
            )
    }
    fn selector_target(&self) -> Option<Target> {
        use horizon_client::projectiles::ProjectileKind as K;
        // The kinds /data can write (entity_nbt).
        let selectable = self.is_arrow()
            || horizon_client::entity_nbt::saved_with_chunk(self)
            || matches!(
                self.kind,
                K::LargeFireball { .. }
                    | K::SmallFireball
                    | K::DragonFireball
                    | K::WindCharge
                    | K::BreezeWindCharge
            );
        selectable.then_some(Target::Projectile(self.id))
    }
    /// `Entity.thunderHit` destroys a shulker bullet through its `hurtServer`;
    /// other projectiles refuse lightning damage and remain untouched.
    fn thunder_hit(&self) -> ThunderHit {
        matches!(
            self.kind,
            horizon_client::projectiles::ProjectileKind::ShulkerBullet { .. }
        )
        .then_some(ThunderHit::Projectile)
        .unwrap_or(ThunderHit::Untouched)
    }
    /// `AbstractArrow.push` does nothing in the ground; a wind charge's motion
    /// stays 0.
    fn pushed_by_explosion(&self) -> bool {
        !self.stuck && !self.kind.ignores_blast()
    }
    fn explosion_eye_height(&self) -> f64 {
        self.eye_height()
    }
    fn push_from_explosion(&mut self, push: Vec3) {
        if let Some(summed) = finite_velocity_add(self.velocity, push) {
            self.velocity = summed;
            self.needs_sync = true;
        }
    }
    fn bounds(&self) -> Aabb {
        Projectile::bounds(self)
    }
    /// A shulker bullet's, set when it is made, unless a mod wrote one: the
    /// write has no field on this struct and lands in `stored`, so a cleared
    /// flag is what the movement code reads; an arrow's `AbstractArrow.noPhysics`.
    fn no_physics(&self, stored: Option<bool>) -> bool {
        stored.unwrap_or_else(|| {
            matches!(self.kind, ProjectileKind::ShulkerBullet { .. })
                || self.arrow.as_ref().is_some_and(|a| a.no_physics)
        })
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        Projectile::move_by_piston(self, movement);
    }
    fn piston_release_bounds(&self) -> Option<Aabb> {
        Projectile::piston_release_bounds(self)
    }
    fn release_after_piston(&mut self, no_block_collision: bool) {
        Projectile::release_after_piston(self, no_block_collision);
    }
    fn piston_slime_bounce(&mut self, movement: Direction) {
        Projectile::piston_slime_bounce(self, movement);
    }
}

impl Entity for Rocket {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        let position = self.position_mut();
        *position = position.add_vector(movement);
    }
    fn rotation(&self) -> [f32; 2] {
        self.rotation
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        self.rotation = validated_rotation!(self, rotation);
    }
    fn native_type(&self) -> Cow<'static, str> {
        "minecraft:firework_rocket".into()
    }
    fn save_nbt(
        game: &mut Game<'_>,
        index: usize,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_rocket(index, keys)
    }
    fn load_nbt(
        game: &mut Game<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> Result<(), Tag> {
        if !(kind == "minecraft:firework_rocket") {
            return Err(tag);
        }
        load_with_transfer!(
            game,
            transferred,
            load_rocket,
            load_rocket_transferred,
            tag,
            uuid,
            player_uuid
        );
        Ok(())
    }
    stored_motion!(fall_distance, stuck);
    /// A rocket that carries its owner stays.
    fn portal_size(&self) -> Option<(f32, f32)> {
        (self.attached_to.is_none() && !self.attached).then(|| {
            let [w, h, _] = self.dims();
            (w, h)
        })
    }
    fn portal_from(&self) -> Option<Vec3> {
        Some(self.previous)
    }
    fn portal_opens_tick(&self) -> bool {
        true
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Rocket(self.id))
    }
    /// 0.25 tall with no declared eye height, so the default
    /// `height * 0.85F` (in `f32`), widened to `f64` here.
    fn explosion_eye_height(&self) -> f64 {
        f64::from(0.25f32 * 0.85f32)
    }
    fn bounds(&self) -> Aabb {
        Rocket::bounds(self)
    }
    /// `FireworkRocketEntity.tick`: boosting a player skips the step.
    fn sweeps_blocks_inside(&self) -> bool {
        !self.attached
    }
}

impl Entity for ThrownTrident {
    nonliving_ground!();
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn moves_by_set_pos(&self) -> bool {
        true
    }
    fn portal_after_move(&self) -> bool {
        true
    }
    fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.pitch]
    }
    fn set_rotation(&mut self, rotation: [f32; 2]) {
        let [yaw, pitch] = validated_rotation!(self, rotation);
        self.yaw = yaw;
        self.pitch = pitch;
    }
    fn native_type(&self) -> Cow<'static, str> {
        "minecraft:trident".into()
    }
    fixed_entity_nbt!(
        "minecraft:trident",
        save_trident,
        load_trident,
        load_trident_transferred
    );
    stored_motion!(fall_distance);
    fn portal_size(&self) -> Option<(f32, f32)> {
        let [w, h, _] = self.dims();
        Some((w, h))
    }
    fn portal_from(&self) -> Option<Vec3> {
        Some(self.previous)
    }
    /// Nor does one that flies back to its owner (`Entity.isAffectedByBlocks`:
    /// not with `noPhysics`).
    fn portal_sweeps(&self) -> bool {
        !self.no_physics && (!self.in_ground || self.previous != self.position)
    }
    fn selector_target(&self) -> Option<Target> {
        Some(Target::Trident(self.id))
    }
    /// Like any arrow (`AbstractArrow.push`) not pushed while in the ground.
    fn pushed_by_explosion(&self) -> bool {
        !self.in_ground
    }
    /// `EntityType.TRIDENT`: eyes at 0.13, or the `entity_size` answer's eye height.
    fn explosion_eye_height(&self) -> f64 {
        self.eye_height()
    }
    fn bounds(&self) -> Aabb {
        ThrownTrident::bounds(self)
    }
    /// `AbstractArrow.noPhysics`, set once a loyal trident turns back. Its own
    /// field is the write's store, so `stored` is None for a trident.
    fn no_physics(&self, _stored: Option<bool>) -> bool {
        self.no_physics
    }
    fn move_entity(&mut self, gate: &mut MoveGate, movement: Vec3) {
        if gate.skipped() {
            return;
        }
        ThrownTrident::move_by_piston(self, movement);
    }
    fn piston_release_bounds(&self) -> Option<Aabb> {
        ThrownTrident::piston_release_bounds(self)
    }
    fn release_after_piston(&mut self, no_block_collision: bool) {
        ThrownTrident::release_after_piston(self, no_block_collision);
    }
    fn piston_slime_bounce(&mut self, movement: Direction) {
        ThrownTrident::piston_slime_bounce(self, movement);
    }
    /// `Game::tick_contacts` sweeps tridents itself.
    fn sweeps_blocks_inside(&self) -> bool {
        false
    }
}

impl EntityRules for Box<FallingBlock> {
    fn is_no_gravity(&self) -> bool {
        (**self).is_no_gravity()
    }
    fn get_default_gravity(&self) -> f64 {
        (**self).get_default_gravity()
    }
}

impl EntityRules for FallingBlock {
    fn is_no_gravity(&self) -> bool {
        self.no_gravity
    }
    /// `FallingBlockEntity.getDefaultGravity`.
    fn get_default_gravity(&self) -> f64 {
        0.04
    }
}
