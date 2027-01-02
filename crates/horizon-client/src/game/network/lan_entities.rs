//! The entities beyond mobs and items that a server tracks to its clients
//! (`ChunkMap.TrackedEntity`, `ServerEntity`): boats, minecarts, armor
//! stands, item frames, paintings and the entities Horizon keeps without
//! simulating them, each as vanilla pairs it (`getAddEntityPacket` and the
//! synched data that differs from the defaults), and who rides what.
use super::Game;
use horizon_client::lan::{
    entity::{EntityState, Riding, States},
    playerdata::ints_uuid,
};
use horizon_protocol::entity_data::{Value, encode_optional_unsigned_int, serializer};
use {horizon_core::nbt::Tag, horizon_world::registry::BlockStateId};

/// Allocate once: a native summon may need its id before the tracking tick.
pub(super) fn assign_entity_id(next: &mut u32, id: &mut u32) -> u32 {
    if *id == 0 {
        *next += 1;
        *id = *next;
    }
    *id
}

impl Game<'_> {
    /// `Entity.nextEntityId`: the id a new entity takes from the one counter.
    pub(super) fn take_entity_id(&mut self) -> u32 {
        self.next_entity += 1;
        self.next_entity
    }
    /// Whether the id counter is within [`ENTITY_ID_HEADROOM`] of the end: then a mod's spawn is
    /// refused and the tick spawns nothing of its own, named once in the log. Ids already handed
    /// out are never taken back, so a stale handle never names a later entity.
    pub(super) fn entity_ids_exhausted(&mut self) -> bool {
        let exhausted = self.next_entity >= u32::MAX - ENTITY_ID_HEADROOM;
        if exhausted && !self.native_lifecycle.ids_exhausted_told {
            self.native_lifecycle.ids_exhausted_told = true;
            log::error!(
                "entity ids exhausted: {} of {} handed out; no entity spawns until the world reopens",
                self.next_entity,
                u32::MAX
            );
        }
        exhausted
    }
}

/// The ids kept back below `u32::MAX`: far more than one tick hands out (a whole ender dragon
/// takes nine in a row) and the provisional ids a natural spawn pass counts down from the end.
pub(super) const ENTITY_ID_HEADROOM: u32 = 1 << 24;

fn add_state<'a>(
    out: &'a mut States,
    id: u32,
    kind: &str,
    position: [f64; 3],
    yaw: f32,
    on_ground: bool,
) -> &'a mut EntityState {
    let e = out.add(id as i32, super::lan::entity_uuid(id), kind);
    e.position = position;
    e.yaw = yaw;
    e.on_ground = on_ground;
    e
}

fn state(id: u32, kind: &str, position: [f64; 3], yaw: f32, on_ground: bool) -> EntityState {
    let mut e = EntityState::default();
    e.reset(id as i32, super::lan::entity_uuid(id), kind);
    e.position = position;
    e.yaw = yaw;
    e.on_ground = on_ground;
    e
}

/// `VehicleEntity`'s DATA_ID_HURT, DATA_ID_HURTDIR and DATA_ID_DAMAGE
/// (entries 8 to 10) when they differ from their defaults (0, 1, 0).
fn vehicle_meta(e: &mut EntityState, hurt_time: i32, hurt_dir: i32, damage: f32) {
    if hurt_time != 0 {
        e.meta.push((8, serializer::INT, Value::Int(hurt_time)));
    }
    if hurt_dir != 1 {
        e.meta.push((9, serializer::INT, Value::Int(hurt_dir)));
    }
    if damage != 0.0 {
        e.meta.push((10, serializer::FLOAT, Value::Float(damage)));
    }
    e.defaults.push((8, serializer::INT, Value::Int(0)));
    e.defaults.push((9, serializer::INT, Value::Int(1)));
    e.defaults.push((10, serializer::FLOAT, Value::Float(0.0)));
}

/// `AbstractMinecart`'s DATA_ID_CUSTOM_DISPLAY_BLOCK (entry 11, an optional
/// block state, empty by default) and DATA_ID_DISPLAY_OFFSET (entry 12, the
/// kind's `getDefaultDisplayOffset` by default).
fn cart_display_data(
    e: &mut EntityState,
    shown: Option<BlockStateId>,
    offset: Option<i32>,
    default_offset: i32,
) {
    e.defaults
        .push((11, serializer::OPTIONAL_BLOCK_STATE, Value::Id(0)));
    e.defaults
        .push((12, serializer::INT, Value::Int(default_offset)));
    if let Some(s) = shown {
        e.meta
            .push((11, serializer::OPTIONAL_BLOCK_STATE, Value::Id(s.0 as i32)));
    }
    if let Some(o) = offset.filter(|&o| o != default_offset) {
        e.meta.push((12, serializer::INT, Value::Int(o)));
    }
}

/// An armor stand's pose (`ArmorStandPose`), each part that differs from the
/// default, as DATA_HEAD_POSE to DATA_RIGHT_LEG_POSE (entries 16 to 21).
fn push_stand_poses(meta: &mut Vec<(u8, i32, Value)>, a: &horizon_client::entities::ArmorStand) {
    for (i, (rotation, default)) in a
        .pose
        .iter()
        .zip(horizon_client::entities::ArmorStand::DEFAULT_POSE)
        .enumerate()
    {
        if *rotation != default {
            meta.push((
                16 + i as u8,
                serializer::ROTATIONS,
                Value::Floats(rotation.to_vec()),
            ));
        }
    }
}

#[cfg(test)]
fn stand_poses(a: &horizon_client::entities::ArmorStand) -> Vec<(u8, i32, Value)> {
    let mut meta = Vec::new();
    push_stand_poses(&mut meta, a);
    meta
}

impl Game<'_> {
    /// The entities players started and stopped tracking since the last
    /// tick, told to the mods in order with the hub in `self.lan` and
    /// no player's state swapped in (`ServerEntity.addPairing` and
    /// `removePairing`).
    pub(super) fn run_native_tracking(&mut self) {
        let batches = match self.lan.as_mut() {
            Some(host) => std::mem::take(&mut host.hub.native_tracking),
            None => return,
        };
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        for batch in batches {
            for e in batch.events {
                let (id, kind) = (e.entity as u32, &*e.tracked.kind);
                if e.start {
                    self.native_player_start_tracking(
                        batch.player,
                        &batch.name,
                        id,
                        e.tracked.uuid,
                        kind,
                    );
                } else {
                    self.native_player_stop_tracking(
                        batch.player,
                        &batch.name,
                        id,
                        e.tracked.uuid,
                        kind,
                    );
                }
            }
        }
    }

    /// Who rides what (`Entity.getPassengers`): the players in their vehicles and
    /// mobs on mobs.
    pub(super) fn lan_riding(&mut self, guests: &[(u32, i32)], riding: &mut Riding) {
        riding.clear();
        // Players arrive in boarding order; the first rider drives.
        for &(vehicle, guest) in guests {
            riding.add(vehicle as i32, guest);
        }
        let mut vehicles: Vec<u32> = self
            .persist
            .passenger_slots
            .keys()
            .copied()
            .chain(self.mobs.iter().filter_map(|m| m.extra.mount))
            .chain(
                self.resident_entities
                    .general
                    .rows
                    .iter()
                    .filter_map(|r| r.mount),
            )
            .collect();
        vehicles.sort_unstable();
        vehicles.dedup();
        for vehicle in vehicles {
            for rider in self.ordered_live_passengers(vehicle) {
                riding.add(vehicle as i32, rider as i32);
            }
        }
        for (&vehicle, pass) in &mut riding.passengers {
            // Players occupy the leading seats, as in `position_riders`.
            // `extra.rider` orders mob passengers, not a player's driver seat.
            if guests.iter().any(|&(id, _)| id as i32 == vehicle) {
                continue;
            }
            if let Some(driver) = self
                .mobs
                .iter()
                .find(|m| m.id == vehicle as u32)
                .and_then(|m| m.extra.rider)
                && let Some(pos) = pass.iter().position(|&p| p == driver as i32)
                && pos != 0
            {
                let d = pass.remove(pos);
                pass.insert(0, d);
            }
        }
    }

    /// Resident general entity rows, as Horizon clients track them: position,
    /// rotation, velocity, and `Entity.DATA_CUSTOM_NAME` /
    /// `DATA_CUSTOM_NAME_VISIBLE`.
    pub(super) fn lan_general_states(&self, out: &mut States, after: u32) {
        if self.resident_entities.general.rows.is_empty() {
            return;
        }
        let catalog = crate::game::general::general_type_catalog();
        for row in self.resident_entities.general.rows.iter().filter(|r| {
            r.id > after && !self.target_removed(&super::commands::Target::General(r.id))
        }) {
            let kind = catalog.key(row.type_slot);
            let e = out.add(row.id as i32, ints_uuid(row.uuid), kind);
            e.position = [row.position.x, row.position.y, row.position.z];
            e.yaw = row.rotation[0];
            e.pitch = row.rotation[1];
            e.head_yaw = row.rotation[0];
            e.velocity = [row.velocity.x, row.velocity.y, row.velocity.z];
            e.on_ground = row.on_ground;
            e.general = true;
            general_row_meta(row, &mut e.meta, &mut e.defaults);
        }
    }

    /// Boats, minecarts, armor stands, item frames, paintings and the
    /// entities kept unsimulated, as guests track them.
    pub(super) fn lan_object_states(
        &mut self,
        out: &mut States,
        drain_minecart_steps: bool,
        after: u32,
    ) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let hub = &host.hub;
        let guests: Vec<(u128, i32)> = hub
            .guests
            .iter()
            .filter(|g| hub.here(g))
            .map(|g| (g.uuid, g.entity_id))
            .collect();
        for b in self.boats.iter().filter(|b| b.id > after) {
            let p = b.position;
            let leash = self.boat_leash_link(b, &guests);
            let e = add_state(
                out,
                b.id,
                &b.entity_type(),
                [p.x, p.y, p.z],
                b.yaw,
                b.on_ground,
            );
            // Leashable.setLeashedTo / dropLeash: who holds the boat's lead.
            e.leash = leash;
            e.velocity = [b.velocity.x, b.velocity.y, b.velocity.z];
            vehicle_meta(e, b.hurt_time, b.hurt_dir, b.damage);
            if b.fire_ticks > 0 {
                e.meta.push((0, serializer::BYTE, Value::Byte(1)));
            }

            // AbstractBoat.DATA_ID_PADDLE_LEFT and DATA_ID_PADDLE_RIGHT.
            // Omitted false values must reset clients that saw a true value,
            // including when the controlling passenger dismounts mid-stroke.
            for (k, paddling) in b.paddling.iter().enumerate() {
                e.defaults
                    .push((11 + k as u8, serializer::BOOLEAN, Value::Bool(false)));
                if *paddling {
                    e.meta
                        .push((11 + k as u8, serializer::BOOLEAN, Value::Bool(true)));
                }
            }
            // AbstractBoat.DATA_ID_BUBBLE_TIME, back to 0 once the boat is off
            // the column.
            if b.bubble_time != 0 {
                e.meta
                    .push((13, serializer::INT, Value::Int(b.bubble_time)));
            }
            e.defaults.push((13, serializer::INT, Value::Int(0)));
        }
        let improvements = self.minecart_improvements();
        self.carts.for_each_mut(|c| {
            if c.id <= after {
                return;
            }
            let p = c.position;
            let shown = c.custom_display.as_ref().and_then(|t| {
                horizon_client::entity_nbt::state_from_nbt(&self.pack.assets.registry, t)
            });
            let default = super::minecarts::default_display_offset(c.kind) as i32;
            let e = add_state(
                out,
                c.id,
                c.kind.id(),
                [p.x, p.y, p.z],
                c.yaw,
                c.on_ground(),
            );
            e.pitch = c.pitch;
            e.velocity = [c.velocity.x, c.velocity.y, c.velocity.z];
            if improvements {
                // Joining another dimension only takes a spawn snapshot; its
                // regular tracking tick still owns the unsent steps.
                e.minecart_steps = Some(if drain_minecart_steps {
                    std::mem::take(&mut c.lerp_steps)
                } else {
                    Vec::new()
                });
            }
            vehicle_meta(e, c.hurt_time, c.hurt_dir, c.damage);
            cart_display_data(e, shown, c.custom_offset, default);
            match c.kind {
                // MinecartFurnace.DATA_ID_FUEL.
                super::minecarts::CartKind::Furnace => {
                    e.defaults
                        .push((13, serializer::BOOLEAN, Value::Bool(false)));
                    if c.fuel > 0 {
                        e.meta.push((13, serializer::BOOLEAN, Value::Bool(true)));
                    }
                }
                // MinecartCommandBlock.DATA_ID_COMMAND_NAME.
                super::minecarts::CartKind::CommandBlock => {
                    // and DATA_ID_LAST_OUTPUT (a component, defaults empty).
                    let empty = Tag::String("".into());
                    e.defaults
                        .push((13, serializer::STRING, Value::String(String::new())));
                    e.defaults
                        .push((14, serializer::COMPONENT, Value::Text(empty)));
                    if !c.synced_command.is_empty() {
                        e.meta.push((
                            13,
                            serializer::STRING,
                            Value::String(c.synced_command.clone()),
                        ));
                    }
                    if !c.synced_output.is_empty() {
                        e.meta.push((
                            14,
                            serializer::COMPONENT,
                            Value::Text(Tag::String(c.synced_output.as_str().into())),
                        ));
                    }
                }
                _ => {}
            }
        });
        // A stand nobody has had a `&mut` to since its state was built has the state it had: the
        // lists hand out no `&mut` without `Joined::touch`, which sets `sync_dirty`.
        // A test sets `VERIFY_STAND_STATES` to rebuild each clean stand too and check it against
        // the kept state.
        let verify = VERIFY_STAND_STATES.load(std::sync::atomic::Ordering::Relaxed);
        let mut rebuilt = false;
        for a in self.armor_stands.iter().filter(|a| a.id > after) {
            if !a.sync_dirty
                && !verify
                && let Some(kept) = self.stand_states.get(&a.id)
            {
                let e = out.add(kept.id, kept.uuid, &kept.kind);
                e.clone_from(kept);
                continue;
            }
            rebuilt = true;
            let p = a.position;
            let attributes = self.stand_attributes(&a.live);
            let e = add_state(
                out,
                a.id,
                "minecraft:armor_stand",
                [p.x, p.y, p.z],
                a.yaw,
                a.on_ground,
            );
            e.head_yaw = a.yaw;
            e.pitch = a.pitch;
            e.velocity = [a.velocity.x, a.velocity.y, a.velocity.z];
            let mut flags = 0i8;
            if a.fire_ticks > 0 {
                flags |= 1;
            }
            // `ArmorStand.updateInvisibilityStatus` is overridden to
            // `setInvisible(this.invisible)`: the stand's own flag, never
            // the invisibility effect's — and because that override bypasses
            // the only caller of `updateSynchronizedMobEffectParticles`, a
            // stand's synched data never carries DATA_EFFECT_PARTICLES or
            // DATA_EFFECT_AMBIENCE_ID either. The glowing flag is the
            // exception that does follow an effect, through
            // `updateDirtyEffects` -> `updateGlowingStatus`, as a mob's does.
            if a.invisible {
                flags |= 0x20;
            }
            if a.has_effect("minecraft:glowing") {
                flags |= 0x40;
            }
            if flags != 0 {
                e.meta.push((0, serializer::BYTE, Value::Byte(flags)));
            }
            // LivingEntity.DATA_HEALTH_ID: 1 until the stand's max health is set.
            e.meta.push((9, serializer::FLOAT, Value::Float(a.health)));
            // ArmorStand.DATA_CLIENT_FLAGS: small 1, arms 4, no base plate 8, marker 16.
            let flags = i8::from(a.small)
                | i8::from(a.show_arms) << 2
                | i8::from(a.no_base_plate) << 3
                | i8::from(a.marker) << 4;
            if flags != 0 {
                e.meta.push((15, serializer::BYTE, Value::Byte(flags)));
            }
            push_stand_poses(&mut e.meta, a);
            // Entity.DATA_CUSTOM_NAME and DATA_CUSTOM_NAME_VISIBLE: a hologram's text.
            if let Some(name) = &a.custom_name {
                e.meta.push((
                    2,
                    serializer::OPTIONAL_COMPONENT,
                    Value::OptText(Some(horizon_client::scoreboard::json_to_tag(
                        &name.component(),
                    ))),
                ));
                if a.name_visible {
                    e.meta.push((3, serializer::BOOLEAN, Value::Bool(true)));
                }
            }
            // A name taken away or hidden again (`/data`) is sent as none / false.
            e.defaults
                .push((2, serializer::OPTIONAL_COMPONENT, Value::OptText(None)));
            e.defaults
                .push((3, serializer::BOOLEAN, Value::Bool(false)));
            // A pose put back to its default (`/data`) is sent as that default.
            e.defaults.push((15, serializer::BYTE, Value::Byte(0)));
            for (i, default) in horizon_client::entities::ArmorStand::DEFAULT_POSE
                .iter()
                .enumerate()
            {
                e.defaults.push((
                    16 + i as u8,
                    serializer::ROTATIONS,
                    Value::Floats(default.to_vec()),
                ));
            }
            // Every stored slot, by `EquipmentSlot` ordinal: the wire's slot numbers.
            for (slot, item) in a.equipment.iter().enumerate() {
                if item.is_some() {
                    let Some(host) = self.lan.as_mut() else {
                        return;
                    };
                    e.equipment.push((slot as u8, host.hub.stack(item)));
                }
            }
            e.attributes = attributes;
            if verify
                && !a.sync_dirty
                && let Some(kept) = self.stand_states.get(&a.id)
            {
                assert_eq!(&*e, kept, "stand {} kept state", a.id);
            }
            self.stand_states.insert(a.id, e.clone());
        }
        if rebuilt {
            // The states of stands that were built; the dirt they carried is told.
            self.armor_stands.for_each_quiet(|a| {
                if a.id > after {
                    a.sync_dirty = false;
                }
            });
        }
        // Also when every stand was a clean hit: stands that were removed leave their states.
        if self.stand_states.len() > self.armor_stands.len() + 64 {
            let live: std::collections::HashSet<u32> =
                self.armor_stands.iter().map(|a| a.id).collect();
            self.stand_states.retain(|id, _| live.contains(id));
        }
        for f in self.item_frames.iter().filter(|f| f.id > after) {
            // ItemFrame.getAddEntityPacket: the block it hangs in and its direction.
            let e = add_state(out, f.id, f.kind(), f.pos.map(f64::from), 0.0, false);
            e.pitch = match f.facing {
                0 => 90.0,
                1 => -90.0,
                _ => 0.0,
            };
            e.yaw = match f.facing {
                2 => 180.0,
                4 => 90.0,
                5 => 270.0,
                _ => 0.0,
            };
            e.data = i32::from(f.facing);
            if f.invisible {
                e.meta.push((0, serializer::BYTE, Value::Byte(0x20)));
            }
            // HangingEntity.DATA_DIRECTION, south by default: a frame turned back to south
            // (`entity_set_hanging_direction`) clears the clients' value.
            if f.facing != 3 {
                e.meta
                    .push((8, serializer::DIRECTION, Value::Id(i32::from(f.facing))));
            }
            e.defaults.push((8, serializer::DIRECTION, Value::Id(3)));
            if f.item.is_some() {
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                e.meta.push((
                    9,
                    serializer::ITEM_STACK,
                    Value::Item(host.hub.stack(&f.item)),
                ));
            }
            if f.rotation != 0 {
                e.meta
                    .push((10, serializer::INT, Value::Int(i32::from(f.rotation))));
            }
        }
        // A summoned knot that holds leads is listed with the other entities.
        let summoned: Vec<u32> = self.summoned_knots().map(|(id, _)| id).collect();
        let own = |id: &u32| *id > after && !summoned.contains(id);
        for (p, &id) in self.knot_ids.iter().filter(|&(_, id)| own(id)) {
            // LeashFenceKnotEntity.getAddEntityPacket: the fence's block.
            add_state(
                out,
                id,
                "minecraft:leash_knot",
                p.map(f64::from),
                0.0,
                false,
            );
        }
        for p in self.paintings.iter().filter(|p| p.id > after) {
            let e = add_state(
                out,
                p.id,
                "minecraft:painting",
                p.pos.map(f64::from),
                0.0,
                false,
            );
            // Direction.get2DDataValue (south 0, west 1, north 2, east 3) to its
            // 3D data value and yaw.
            let facing = [3, 4, 2, 5][usize::from(p.facing & 3)];
            e.yaw = f32::from(p.facing & 3) * 90.0;
            e.data = facing;
            if facing != 3 {
                e.meta.push((8, serializer::DIRECTION, Value::Id(facing)));
            }
            e.defaults.push((8, serializer::DIRECTION, Value::Id(3)));
            // Painting.DATA_PAINTING_VARIANT_ID, a registry holder (id + 1),
            // set unless it is the registry's first variant (VariantUtils.getAny).
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            if let Some(id) = host
                .hub
                .registry_id("minecraft:painting_variant", &p.variant)
                && id != 0
            {
                e.meta
                    .push((9, serializer::PAINTING_VARIANT, Value::Id(id + 1)));
            }
        }
        for c in self.cushions.iter().filter(|c| c.id > after) {
            let p = c.position;
            let e = add_state(
                out,
                c.id,
                "minecraft:cushion",
                [p.x, p.y, p.z],
                c.yaw,
                false,
            );
            // Cushion.DATA_COLOR, set unless it is the default white.
            e.defaults.push((8, serializer::DYE_COLOR, Value::Id(0)));
            if c.color != 0 {
                e.meta
                    .push((8, serializer::DYE_COLOR, Value::Id(i32::from(c.color))));
            }
        }
        // DATA_ITEM, `ItemStack.EMPTY` by default.
        for o in self.ominous_spawners.iter().filter(|o| o.id > after) {
            let e = add_state(
                out,
                o.id,
                "minecraft:ominous_item_spawner",
                o.position,
                0.0,
                false,
            );
            if crate::game::glowing::tagged_glowing(o.raw.as_deref()) {
                e.meta.push((0, serializer::BYTE, Value::Byte(0x40)));
            }
            e.meta.push((
                8,
                serializer::ITEM_STACK,
                Value::Item(self.lan.as_mut().and_then(|host| {
                    host.hub
                        .stack(&Some(o.item.clone()).filter(|i| &*i.item != "minecraft:air"))
                })),
            ));
        }
        self.lan_projectile_states(out, after);
        for o in self.others.iter().filter(|o| o.id > after) {
            let p = o.position;
            let e = add_state(out, o.id, &o.kind, [p.x, p.y, p.z], o.yaw, false);
            e.pitch = o.pitch;
            e.head_yaw = o.yaw;
            if let Some(tag) = self.persist.raw.get(&o.id)
                && let Some(item) = self.lan_display_data_kept(o.id, tag, e)
                && let Some((_, _, Value::Item(stack))) =
                    e.meta.iter_mut().find(|(index, _, _)| *index == 23)
            {
                *stack = self
                    .lan
                    .as_mut()
                    .and_then(|host| host.hub.stack(&Some(item)));
            }
            // Interaction.DATA_WIDTH (8), DATA_HEIGHT (9) and DATA_RESPONSE
            // (10): sent only when they differ from the defaults a client
            // starts with, which are the values it returns to.
            if let Some(i) = o.interaction {
                if i.width != 1.0 {
                    e.meta.push((8, serializer::FLOAT, Value::Float(i.width)));
                }
                if i.height != 1.0 {
                    e.meta.push((9, serializer::FLOAT, Value::Float(i.height)));
                }
                if i.response {
                    e.meta.push((10, serializer::BOOLEAN, Value::Bool(true)));
                }
                e.defaults.push((8, serializer::FLOAT, Value::Float(1.0)));
                e.defaults.push((9, serializer::FLOAT, Value::Float(1.0)));
                e.defaults
                    .push((10, serializer::BOOLEAN, Value::Bool(false)));
            }
        }
        self.lan_general_states(out, after);
        // Only this level's displays: the others are kept for their own level's pass.
        KEPT_DISPLAYS.with(|kept| {
            let mut kept = kept.borrow_mut();
            let Some(kept) = kept.get_mut(&self.dim) else {
                return;
            };
            if kept.len() > self.others.len() + 64 {
                let ids: horizon_client::fast_hash::FxHashSet<u32> =
                    self.others.iter().map(|o| o.id).collect();
                kept.retain(|id, _| ids.contains(id));
            }
        });
    }
    /// [`Self::lan_display_data`] for the display `id`, built again only when
    /// its compound changed: a server's holograms and menus are text displays
    /// whose text, item and transformation were parsed again every tick.
    fn lan_display_data_kept(
        &self,
        id: u32,
        tag: &Tag,
        e: &mut EntityState,
    ) -> Option<horizon_client::items::ItemStack> {
        if !matches!(
            e.kind.as_str(),
            "minecraft:text_display" | "minecraft:block_display" | "minecraft:item_display"
        ) {
            return self.lan_display_data(tag, e);
        }
        // Block states are read through the pack's registry: a kept build is
        // only the same for the same one.
        let registry = self.pack.assets.registry.installation_id();
        KEPT_DISPLAYS.with(|kept| {
            let mut kept = kept.borrow_mut();
            let kept = kept.entry(self.dim).or_default();
            let same =
                |k: &KeptDisplay| k.registry == registry && k.kind == e.kind && k.tag == *tag;
            if let Some(k) = kept.get(&id).filter(|k| same(k)) {
                e.meta.clone_from(&k.meta);
                e.defaults.clone_from(&k.defaults);
                return k.item.clone();
            }
            let item = self.lan_display_data(tag, e);
            kept.insert(
                id,
                KeptDisplay {
                    registry,
                    kind: e.kind.clone(),
                    tag: tag.clone(),
                    meta: e.meta.clone(),
                    defaults: e.defaults.clone(),
                    item: item.clone(),
                },
            );
            item
        })
    }
}

/// `Entity.DATA_CUSTOM_NAME` (index 2) and `DATA_CUSTOM_NAME_VISIBLE` (index 3)
/// for a general entity row, plus their defaults when cleared or hidden.
fn general_row_meta(
    row: &super::general::GeneralRow,
    meta: &mut Vec<(u8, i32, Value)>,
    defaults: &mut Vec<(u8, i32, Value)>,
) {
    if let Some(name) = &row.custom_name {
        meta.push((
            2,
            serializer::OPTIONAL_COMPONENT,
            Value::OptText(Some(horizon_client::scoreboard::component_tag(
                &name.component(),
            ))),
        ));
    }
    if row.custom_name_visible {
        meta.push((3, serializer::BOOLEAN, Value::Bool(true)));
    }
    // An override is never taken back, so it needs no default.
    if let Some(pickable) = row.pickable_override {
        meta.push((
            horizon_protocol::general_entity::PICKABLE_DATA,
            serializer::BOOLEAN,
            Value::Bool(pickable),
        ));
    }
    defaults.push((2, serializer::OPTIONAL_COMPONENT, Value::OptText(None)));
    defaults.push((3, serializer::BOOLEAN, Value::Bool(false)));
}

/// A display's synched data as [`Game::lan_display_data`] built it from
/// `tag`, kept for the display's id on the thread that tracks entities, per
/// level: a server thread tracks each dimension's `others` in turn.
struct KeptDisplay {
    registry: usize,
    kind: String,
    tag: Tag,
    meta: Vec<(u8, i32, Value)>,
    defaults: Vec<(u8, i32, Value)>,
    /// An item display's item and the index in `meta` its stack goes in.
    item: Option<horizon_client::items::ItemStack>,
}
thread_local! {
    static KEPT_DISPLAYS: std::cell::RefCell<
        horizon_client::fast_hash::FxHashMap<super::Dim, horizon_client::fast_hash::FxHashMap<u32, KeptDisplay>>,
    > = Default::default();
}

impl Game<'_> {
    /// The synched data of a text, block or item display kept unsimulated,
    /// from its compound (`Display.readAdditionalSaveData`), with the
    /// defaults to send when a value goes back to one.
    fn lan_display_data(
        &self,
        tag: &Tag,
        e: &mut EntityState,
    ) -> Option<horizon_client::items::ItemStack> {
        use horizon_client::text_display::{display_data, text_display_data};
        let mut item_stack = None;
        let empty = Tag::Compound(Default::default());
        let (meta, defaults) = match e.kind.as_str() {
            "minecraft:text_display" => (
                text_display_data(tag, false),
                text_display_data(&empty, true),
            ),
            "minecraft:block_display" => {
                // DATA_BLOCK_STATE_ID, air by default.
                let state = |t: Option<BlockStateId>| {
                    (
                        23,
                        serializer::BLOCK_STATE,
                        Value::Id(t.map_or(0, |s| s.0 as i32)),
                    )
                };
                let air = self.pack.assets.registry.default_state("minecraft:air");
                let shown = tag.get("block_state").and_then(|t| self.state_from_nbt(t));
                (vec![state(shown.or(air))], vec![state(air)])
            }
            "minecraft:item_display" => {
                // DATA_ITEM_STACK and DATA_ITEM_DISPLAY_ID (`ItemDisplayContext`).
                item_stack = tag
                    .get("item")
                    .and_then(horizon_client::save::item_from_nbt);
                let context = match tag.get("item_display") {
                    Some(Tag::String(s)) => match s.to_string_lossy().as_str() {
                        "thirdperson_lefthand" => 1,
                        "thirdperson_righthand" => 2,
                        "firstperson_lefthand" => 3,
                        "firstperson_righthand" => 4,
                        "head" => 5,
                        "gui" => 6,
                        "ground" => 7,
                        "fixed" => 8,
                        "on_shelf" => 9,
                        _ => 0,
                    },
                    _ => 0,
                };
                (
                    vec![
                        (23, serializer::ITEM_STACK, Value::Item(None)),
                        (24, serializer::BYTE, Value::Byte(context)),
                    ],
                    vec![
                        (23, serializer::ITEM_STACK, Value::Item(None)),
                        (24, serializer::BYTE, Value::Byte(0)),
                    ],
                )
            }
            _ => return None,
        };
        e.meta = display_data(tag, false);
        // Entity.setGlowingTag: a nonliving display sends its NBT glow on shared flag 6.
        if horizon_client::entity_nbt::flag(tag, "Glowing") {
            e.meta.insert(0, (0, serializer::BYTE, Value::Byte(0x40)));
        }
        e.meta.extend(meta);
        e.defaults = display_data(&empty, true);
        e.defaults.extend(defaults);
        item_stack
    }

    /// `ClientboundAddEntityPacket(Entity, ServerEntity, int)`: the entity's
    /// own UUID (`Entity.getUUID`), the one `/data`, saves and UUID
    /// selectors use, so a client can name it back (the crosshair UUID that
    /// `ClientSuggestionProvider.getSelectedEntities` suggests).
    pub(super) fn lan_entity_uuids(&mut self, states: &mut States) {
        // A bare state is never paired: its UUID is never read.
        states.resolve_uuids(|id| ints_uuid(self.uuid_for(id)));
        self.lan_entity_glow(states);
        if self.persist.forced_meta.is_empty() {
            return;
        }
        for e in states.as_mut_slice().iter_mut().filter(|e| !e.bare) {
            if let Some(bits) = self.persist.forced_meta.get(&(e.id as u32)) {
                e.forced_meta = *bits;
            }
        }
    }

    /// `Entity.load` reads `Glowing` for every entity: shared flag 6 for the ones that are
    /// not mobs, whose own state (`Mob::is_currently_glowing`) already sends it.
    fn lan_entity_glow(&self, states: &mut States) {
        for e in states.as_mut_slice().iter_mut().filter(|e| !e.bare) {
            let id = e.id as u32;
            // Mobs and whatever else already sends it are done before the search of the mobs.
            let flagged = e.meta.iter().any(|(index, _, value)| {
                *index == 0 && matches!(value, Value::Byte(flags) if flags & 0x40 != 0)
            });
            if flagged || !self.tracked_entity_glowing(id) || self.mobs.iter().any(|m| m.id == id) {
                continue;
            }
            match e.meta.iter_mut().find(|(index, _, _)| *index == 0) {
                Some((_, _, Value::Byte(flags))) => *flags |= 0x40,
                _ => e.meta.insert(0, (0, serializer::BYTE, Value::Byte(0x40))),
            }
        }
    }

    /// ServerEntity.sendChanges clears needsSync once it has looked, and
    /// SteppedInterpolationTracker.updateTracking clears syncPosition: once the states for the
    /// tracking pass are taken.
    pub(super) fn lan_syncs_looked(&mut self) {
        for m in &mut self.mobs {
            m.needs_sync = false;
            m.sync_position = false;
        }
        self.creatures
            .projectiles
            .for_each_mut(|p| p.needs_sync = false);
        for d in &mut self.dropped {
            d.needs_sync = false;
        }
        self.tridents.iter_mut().for_each(|t| t.needs_sync = false);
    }

    /// Gives the entities Horizon keeps without an id one (`Entity.id`, from
    /// the same counter as the rest) before they are first tracked.
    pub(super) fn lan_assign_ids(&mut self) {
        // LeashFenceKnotEntity: the tie made the knot of a fence post
        // (game/leads.rs `tie_knot`); the tracker shows that same entity.
        // `notifyLeasheeRemoved` discards it once the last lead is gone.
        self.forget_untied_knots();
        let next = &mut self.next_entity;
        use super::entity_residency::assign_resident_ids;
        assign_resident_ids!(self.tnts, t, next, None);
        assign_resident_ids!(self.falling, f, next, Some(&f.attachment_lifetime));
        assign_resident_ids!(
            self.creatures.projectiles,
            p,
            next,
            Some(&p.attachment_lifetime)
        );
        assign_resident_ids!(self.tridents, t, next, None);
        assign_resident_ids!(self.rockets, r, next, None);
        assign_resident_ids!(self.crystals, c, next, None);
        self.bolts.iter_mut().for_each(|b| {
            assign_entity_id(next, &mut b.id);
        });
        assign_resident_ids!(self.ominous_spawners, o, next, None);
        self.potions.thrown_ids().for_each(|id| {
            assign_entity_id(next, id);
        });
        self.end.eye_ids().for_each(|id| {
            assign_entity_id(next, id);
        });
        assign_resident_ids!(self.breath_clouds, b, next, None);
    }

    /// Primed TNT, falling blocks, projectiles, tridents, firework rockets and
    /// end crystals, as guests track them.
    pub(super) fn lan_projectile_states(&mut self, out: &mut States, after: u32) {
        // Cloud particles resolve against the game (block sprite/state, item
        // layers); do it before the host borrow below is taken.
        let cloud_particles: Vec<(
            u32,
            horizon_client::particles::ParticleOptions,
            Option<horizon_world::registry::BlockStateId>,
        )> = self
            .breath_clouds
            .iter()
            .filter(|b| b.id > after)
            .filter_map(|b| {
                b.potion
                    .as_ref()
                    .map(|p| (b.id, self.resolved_cloud_particle(p, b.at)))
            })
            .map(|(id, (options, state))| (id, options, state))
            .collect();
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let hub = &mut host.hub;
        let owner = |who: Option<horizon_client::mobs::Who>| match who {
            Some(horizon_client::mobs::Who::Mob(id)) => id as i32,
            Some(horizon_client::mobs::Who::Player) | None => 0,
        };
        let at = |p: horizon_core::geometry::Vec3| [p.x, p.y, p.z];
        for f in self.fangs.list.iter().filter(|f| f.id > after) {
            add_state(out, f.id, "minecraft:evoker_fangs", f.pos, f.yaw, false);
        }
        // LightningBolt: each client draws and flashes its own.
        for b in self.bolts.iter().filter(|b| b.id > after) {
            add_state(out, b.id, "minecraft:lightning_bolt", b.at, 0.0, false);
        }
        let default_tnt_state = self
            .tnts
            .iter()
            .any(|t| t.id > after)
            .then(|| self.pack.assets.registry.default_state("minecraft:tnt"))
            .flatten();
        for t in self.tnts.iter().filter(|t| t.id > after) {
            let e = add_state(out, t.id, "minecraft:tnt", at(t.position), 0.0, t.on_ground);
            e.velocity = at(t.velocity);
            super::tnt_sync::tnt_meta(e, t.fuse, t.block_state, default_tnt_state);
            e.precise = t.on_ground;
        }
        for f in self.falling.iter().filter(|f| f.id > after) {
            let e = add_state(
                out,
                f.id,
                "minecraft:falling_block",
                at(f.position),
                0.0,
                f.on_ground,
            );
            e.velocity = at(f.velocity);
            // A falling block keeps its saved compound itself, so `lan_entity_glow` can't
            // read its tag by id.
            if crate::game::glowing::tagged_glowing(f.saved.as_deref().map(|(_, t)| t)) {
                e.meta.push((0, serializer::BYTE, Value::Byte(0x40)));
            }
            // getAddEntityPacket: the block state; DATA_START_POS.
            e.data = f.state.0 as i32;
            if f.no_gravity {
                e.meta.push((5, serializer::BOOLEAN, Value::Bool(true)));
            }
            let start = [f.start_pos.x, f.start_pos.y, f.start_pos.z];
            if start != [0; 3] {
                e.meta.push((8, serializer::BLOCK_POS, Value::Pos(start)));
            }
        }
        let mut fresh_arrows = Vec::new();
        for p in self.creatures.projectiles.iter().filter(|p| p.id > after) {
            use horizon_client::projectiles::ProjectileKind as K;
            // A spectral arrow is its own entity type.
            let kind = p.entity_type();
            let data = match p.guest.and_then(|conn| hub.guest(conn)) {
                Some(g) => g.entity_id,
                None => owner(p.owner),
            };
            let e = add_state(out, p.id, kind, at(p.position), p.yaw, p.on_ground);
            e.pitch = p.pitch;
            e.velocity = at(p.velocity);
            e.needs_sync = p.needs_sync;
            // AbstractHurtingProjectile.accelerationPower, which goes to the
            // clients bundled with the velocity (a breeze's deflection halves it).
            e.acceleration_power = p.acceleration_power();
            // Projectile.getAddEntityPacket: the owner's id.
            e.data = data;
            // Entity.DATA_SHARED_FLAGS_ID's FLAG_ONFIRE: Entity.baseTick's
            // `setSharedFlagOnFire(remainingFireTicks > 0)`, which a client's
            // isOnFire reads to draw the flames (a Flame bow's arrow).
            let fire = p.arrow.as_ref().map_or(p.synced_fire, |a| a.on_fire());
            if fire {
                e.meta.push((0, serializer::BYTE, Value::Byte(1)));
            }
            if p.air_supply != 300 {
                e.meta.push((1, serializer::INT, Value::Int(p.air_supply)));
            }
            // A throwable's stack that is not its kind's plain item.
            let thrown_as_other = p.thrown_stack_differs_from_default();
            match &p.kind {
                K::Arrow { critical, .. } => {
                    let a = p.arrow.as_deref();
                    push_arrow_meta(
                        &mut e.meta,
                        *critical,
                        a.is_some_and(|a| a.no_physics),
                        a.map_or(0, |a| a.pierce),
                        a.is_some_and(|a| a.in_ground) || p.stuck,
                    );
                    // Arrow.ID_EFFECT_COLOR, -1 by default.
                    e.defaults.push((11, serializer::INT, Value::Int(-1)));
                    let color = p.arrow_effect_color();
                    if color != -1 {
                        e.meta.push((11, serializer::INT, Value::Int(color)));
                    }
                }
                // ThrownTrident.ID_LOYALTY (none for a mob's) and ID_FOIL, on
                // AbstractArrow's flags.
                K::Trident { critical } => {
                    let a = p.arrow.as_deref();
                    push_arrow_meta(
                        &mut e.meta,
                        *critical,
                        a.is_some_and(|a| a.no_physics),
                        0,
                        a.is_some_and(|a| a.in_ground) || p.stuck,
                    );
                    if a.is_some_and(|a| a.pickup_item.has_any_enchantments()) {
                        e.meta.push((12, serializer::BOOLEAN, Value::Bool(true)));
                    }
                }
                // WitherSkull.DATA_DANGEROUS.
                K::WitherSkull { dangerous: true } => {
                    e.meta.push((8, serializer::BOOLEAN, Value::Bool(true)));
                }
                // ThrowableItemProjectile.DATA_ITEM_STACK: the potion's
                // `potion_contents`, whose effects the guest's splash and
                // whose colour its drawing need. A plain splash potion is the
                // client's default and is not sent.
                K::Potion(stack, _) if stack.extra.is_some() || stack.count != 1 => {
                    e.meta.push((
                        8,
                        serializer::ITEM_STACK,
                        Value::Item(hub.stack(&Some((**stack).clone()))),
                    ));
                }
                // ThrowableItemProjectile.DATA_ITEM_STACK of a snowball, an
                // egg, an ender pearl, an experience bottle or a mod's
                // thrown type: the stack it was thrown as, which its break
                // crumbs and its drawing read (a blue egg, a replaced
                // pearl, another `item_model`). Its kind's plain item is
                // the client's default and is not sent.
                K::Snowball | K::Egg | K::EnderPearl | K::ExperienceBottle | K::Thrown(_)
                    if thrown_as_other =>
                {
                    e.meta
                        .push((8, serializer::ITEM_STACK, Value::Item(hub.stack(&p.item))));
                }
                // Fireball.DATA_ITEM_STACK: the item it is drawn as, which a
                // guest has no other way of learning. A plain fire charge is
                // the client's default and is not sent, unless it replaces
                // another item.
                K::SmallFireball | K::LargeFireball { .. } => {
                    let plain = Some(horizon_client::items::ItemStack::new(
                        "minecraft:fire_charge",
                        1,
                    ));
                    e.defaults
                        .push((8, serializer::ITEM_STACK, Value::Item(hub.stack(&plain))));
                    if p.item.is_some() && p.item != plain {
                        e.meta
                            .push((8, serializer::ITEM_STACK, Value::Item(hub.stack(&p.item))));
                    }
                }
                _ => {}
            }
            // ChunkMap.addEntity (#7461): a fresh arrow joined before its first tick
            // is paired as it joined with IN_GROUND=false, and its first update is deferred
            // to the next tick's send_changes so impact updates (e.g. point-blank wall
            // collision) arrive after the client's first tick has completed.
            if !hub.tracks(p.id as i32)
                && let Some(a) = p.arrow.as_deref()
                && let (Some(spawn_pos), Some(spawn_vel), Some((pitch, yaw))) =
                    (a.spawn_pos, a.spawn_velocity, a.spawn_rot)
            {
                let mut joined = state(p.id, kind, at(spawn_pos), yaw, false);
                joined.pitch = pitch;
                joined.velocity = at(spawn_vel);
                joined.needs_sync = p.needs_sync;
                joined.data = data;
                if a.on_fire() {
                    joined.meta.push((0, serializer::BYTE, Value::Byte(1)));
                }
                match &p.kind {
                    K::Arrow { critical, .. } => {
                        push_arrow_meta(&mut joined.meta, *critical, a.no_physics, a.pierce, false);
                        let color = p.arrow_effect_color();
                        if color != -1 {
                            joined.meta.push((11, serializer::INT, Value::Int(color)));
                        }
                    }
                    K::Trident { critical } => {
                        push_arrow_meta(&mut joined.meta, *critical, a.no_physics, 0, false);
                        if a.pickup_item.has_any_enchantments() {
                            joined
                                .meta
                                .push((12, serializer::BOOLEAN, Value::Bool(true)));
                        }
                    }
                    _ => {}
                }
                fresh_arrows.push(joined);
            }
        }
        // Thrown potions and bottles: ThrowableItemProjectile.DATA_ITEM_STACK
        // (the potion's colour), which a plain bottle's type already has.
        for (id, kind, stack, position, velocity) in
            self.potions.thrown_tracked().filter(|(id, ..)| *id > after)
        {
            let e = add_state(out, id, kind, at(position), 0.0, false);
            e.velocity = at(velocity);
            if stack.extra.is_some() || stack.count != 1 {
                e.meta.push((
                    8,
                    serializer::ITEM_STACK,
                    Value::Item(hub.stack(&Some(stack.clone()))),
                ));
            }
        }
        // EyeOfEnder.DATA_ITEM_STACK: the stack it was thrown from, sent when
        // it isn't the plain eye (the default).
        for (id, position, velocity, stack) in
            self.end.eyes_tracked().filter(|(id, ..)| *id > after)
        {
            let e = add_state(out, id, "minecraft:eye_of_ender", position, 0.0, false);
            e.velocity = velocity;
            if &*stack.item != "minecraft:ender_eye"
                || stack.count != 1
                || stack.damage != 0
                || stack.extra.is_some()
            {
                e.meta.push((
                    8,
                    serializer::ITEM_STACK,
                    Value::Item(hub.stack(&Some(stack.clone()))),
                ));
            }
        }
        for t in self.tridents.iter().filter(|t| t.id > after) {
            let data = match t.guest.and_then(|conn| hub.guest(conn)) {
                Some(g) => g.entity_id,
                None => owner(Some(horizon_client::mobs::Who::Player)),
            };
            let e = add_state(
                out,
                t.id,
                "minecraft:trident",
                at(t.position),
                t.yaw,
                t.on_ground,
            );
            e.pitch = t.pitch;
            e.velocity = at(t.velocity);
            e.needs_sync = t.needs_sync;
            // Projectile.getAddEntityPacket: the owner's id, the guest's that
            // threw it.
            e.data = data;
            push_arrow_meta(&mut e.meta, t.critical, t.no_physics, 0, t.in_ground);
            // Entity.DATA_SHARED_FLAGS_ID: FLAG_ONFIRE.
            if t.fire_ticks > 0 {
                e.meta.push((0, serializer::BYTE, Value::Byte(1)));
            }
            // ThrownTrident.ID_LOYALTY and ID_FOIL.
            if t.loyalty != 0 {
                e.meta
                    .push((11, serializer::BYTE, Value::Byte(t.loyalty as i8)));
            }
            if t.stack.has_any_enchantments() {
                e.meta.push((12, serializer::BOOLEAN, Value::Bool(true)));
            }
        }
        for r in self.rockets.iter().filter(|r| r.id > after) {
            let plain = &*r.item.item == "minecraft:firework_rocket"
                && r.item.count == 1
                && r.item.extra.is_none();
            let item = (!plain).then(|| hub.stack(&Some(r.item.clone())));
            let boosted = match r.guest {
                Some(conn) => hub
                    .guests
                    .iter()
                    .find(|g| g.conn == conn)
                    .map(|g| g.entity_id),
                None => None,
            };
            let e = add_state(
                out,
                r.id,
                "minecraft:firework_rocket",
                at(r.position),
                0.0,
                r.on_ground,
            );
            e.velocity = at(r.velocity);
            // DATA_ID_FIREWORKS_ITEM once set from a stack, DATA_ATTACHED_TO_TARGET,
            // DATA_SHOT_AT_ANGLE.
            if let Some(item) = item {
                e.meta.push((8, serializer::ITEM_STACK, Value::Item(item)));
            }
            if r.attached
                && let Some(player) = boosted
            {
                // DATA_ATTACHED_TO_TARGET: the entity id plus one, wrapping
                // as Java's OPTIONAL_UNSIGNED_INT codec does.
                e.meta.push((
                    9,
                    serializer::OPTIONAL_UNSIGNED_INT,
                    Value::Id(encode_optional_unsigned_int(Some(player))),
                ));
            }
            if r.angled {
                e.meta.push((10, serializer::BOOLEAN, Value::Bool(true)));
            }
            // Entity.DATA_SHARED_FLAGS_ID: FLAG_ONFIRE while the rocket burns.
            if r.fire_ticks > 0 {
                e.meta.push((0, serializer::BYTE, Value::Byte(1)));
            }
        }
        for c in self.crystals.iter().filter(|c| c.id > after) {
            let e = add_state(
                out,
                c.id,
                "minecraft:end_crystal",
                at(c.position),
                0.0,
                false,
            );
            // EndCrystal.DATA_BEAM_TARGET and DATA_SHOW_BOTTOM (true by default).
            // The beam's default is listed so that clearing it (the respawn
            // sequence ending) is sent to the guests instead of leaving the old beam.
            e.defaults
                .push((8, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(None)));
            if c.beam.is_some() {
                e.meta
                    .push((8, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(c.beam)));
            }
            e.defaults.push((9, serializer::BOOLEAN, Value::Bool(true)));
            if !c.show_bottom {
                e.meta.push((9, serializer::BOOLEAN, Value::Bool(false)));
            }
        }
        // The dragon's breath and lingering potion clouds (AreaEffectCloud's DATA_RADIUS,
        // DATA_WAITING for its 20-tick wait, and DATA_PARTICLE): the
        // client draws them from these (`tick_remote_clouds`).
        let breath = hub.particle(
            &horizon_client::particles::ParticleOptions::simple(
                horizon_client::particles::ParticleType::DragonBreath,
            ),
            None,
        );
        for b in self.breath_clouds.iter().filter(|b| b.id > after) {
            // The hub is out of `self.lan` while these states are built, so
            // the particle must be encoded through the hub passed in: going
            // through `network_particle` would drop it and leave the client
            // on the default white particle.
            let particle = match &b.potion {
                Some(_) => cloud_particles
                    .iter()
                    .find(|(id, _, _)| *id == b.id)
                    .and_then(|(_, options, state)| hub.particle(options, *state)),
                None => breath.clone(),
            };
            let e = add_state(out, b.id, "minecraft:area_effect_cloud", b.at, 0.0, false);
            e.meta.push((8, serializer::FLOAT, Value::Float(b.radius)));
            if b.waiting() {
                e.meta.push((9, serializer::BOOLEAN, Value::Bool(true)));
            }
            if let Some(p) = &particle {
                e.meta
                    .push((10, serializer::PARTICLE, Value::Particle(p.clone())));
            }
            e.defaults
                .push((9, serializer::BOOLEAN, Value::Bool(false)));
        }
        out.extend(self.lan_dragon_states(after));
        // A client names an arrow's team by its UUID, so it is paired with the entity's own.
        for arrow in &mut fresh_arrows {
            arrow.uuid = ints_uuid(self.uuid_for(arrow.id as u32));
        }
        if let Some(host) = self.lan.as_mut() {
            host.hub.note_fresh_joined(&fresh_arrows);
        }
    }
}

/// `AbstractArrow`'s ID_FLAGS (critical 1, no physics 2), PIERCE_LEVEL and
/// IN_GROUND, when they differ from the defaults.
fn push_arrow_meta(
    meta: &mut Vec<(u8, i32, Value)>,
    critical: bool,
    no_physics: bool,
    pierce: u8,
    in_ground: bool,
) {
    let flags = i8::from(critical) | i8::from(no_physics) << 1;
    if flags != 0 {
        meta.push((8, serializer::BYTE, Value::Byte(flags)));
    }
    if pierce != 0 {
        meta.push((9, serializer::BYTE, Value::Byte(pierce as i8)));
    }
    if in_ground {
        meta.push((10, serializer::BOOLEAN, Value::Bool(true)));
    }
}

#[cfg(test)]
#[path = "lan_entities/tests.rs"]
mod tests;

#[cfg(test)]
mod vehicle_meta_tests {
    use super::*;

    #[test]
    fn vehicle_wobble_state_carries_its_defaults() {
        let mut e = state(5, "minecraft:minecart", [0.0; 3], 0.0, false);
        vehicle_meta(&mut e, 0, 1, 0.0);
        assert!(e.meta.is_empty());
        assert_eq!(
            e.defaults,
            vec![
                (8, serializer::INT, Value::Int(0)),
                (9, serializer::INT, Value::Int(1)),
                (10, serializer::FLOAT, Value::Float(0.0)),
            ]
        );
        vehicle_meta(&mut e, 4, -1, 3.0);
        assert_eq!(e.meta.len(), 3);
    }
}

/// Set by a test: every clean stand is rebuilt too and compared with its kept state.
pub(crate) static VERIFY_STAND_STATES: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
#[cfg(test)]
mod interaction_meta_tests {
    //! A server `minecraft:interaction`'s box and response reach a guest as
    //! `Interaction`'s synched data, sent only when they differ from the
    //! defaults a client starts with (`Interaction.defineSynchedData`).
    use super::*;

    /// The values a client starts with, which the tracker sends whenever a
    /// value it saw is left out again.
    fn defaults() -> Vec<(u8, i32, Value)> {
        vec![
            (8, serializer::FLOAT, Value::Float(1.0)),
            (9, serializer::FLOAT, Value::Float(1.0)),
            (10, serializer::BOOLEAN, Value::Bool(false)),
        ]
    }

    fn interaction(
        id: u32,
        width: f32,
        height: f32,
        response: bool,
    ) -> crate::game::commands::OtherEntity {
        crate::game::commands::OtherEntity {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            kind: "minecraft:interaction".into(),
            position: horizon_core::geometry::Vec3::new(4.5, 70.0, 4.5),
            yaw: 0.0,
            pitch: 0.0,
            item_transformation: None,
            interaction: Some(crate::game::interactions::InteractionState {
                width,
                height,
                resized: [width, height] != [1.0; 2],
                response,
                attack: None,
                interaction: None,
            }),
            knot_check: None,
            eye: None,
        }
    }

    /// What the tracker holds for `id`: the synched values it sends and the
    /// defaults it falls back to (`ServerEntity.getNonDefaultValues`).
    fn tracked(game: &mut Game<'_>, id: u32) -> (Vec<(u8, i32, Value)>, Vec<(u8, i32, Value)>) {
        fn data(list: &[(u8, i32, Value)]) -> Vec<(u8, i32, Value)> {
            // `Interaction`'s DATA_WIDTH (8), DATA_HEIGHT (9), DATA_RESPONSE (10).
            list.iter()
                .filter(|(index, _, _)| (8..=10).contains(index))
                .cloned()
                .collect()
        }
        let mut states = States::default();
        game.lan_object_states(&mut states, false, 0);
        let e = states
            .as_slice()
            .iter()
            .find(|e| e.id == id as i32)
            .expect("the entity is tracked");
        (data(&e.meta), data(&e.defaults))
    }

    #[test]
    fn an_interactions_box_and_response_reach_guests_with_their_defaults() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        // A LAN host: `lan_object_states` tracks nothing without one.
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.others.push(interaction(900, 2.5, 1.5, true));
            game.others.push(interaction(901, 1.0, 1.0, false));
            assert_eq!(
                tracked(game, 900),
                (
                    vec![
                        (8, serializer::FLOAT, Value::Float(2.5)),
                        (9, serializer::FLOAT, Value::Float(1.5)),
                        (10, serializer::BOOLEAN, Value::Bool(true)),
                    ],
                    defaults(),
                ),
                "a box and a response a client cannot guess, over the defaults they return to"
            );
            assert_eq!(
                tracked(game, 901),
                (Vec::new(), defaults()),
                "an interaction at its defaults sends none of them"
            );
        });
    }

    /// `/data` can put both back to their defaults on a live entity.
    #[test]
    fn a_crystals_base_and_a_cushions_colour_reach_guests_with_their_defaults() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        crate::game::native_guest_turn_tests::with_guests(|game| {
            for (kind, nbt) in [
                ("minecraft:end_crystal", "{ShowBottom:0b}"),
                ("minecraft:cushion", "{color:\"red\"}"),
            ] {
                game.summon_with_nbt(kind, [1.0, 70.0, 1.0], nbt).unwrap();
            }
            let (crystal, cushion) = (game.crystals[0].id, game.cushions[0].id);
            let (meta, defaults) = tracked(game, crystal);
            assert_eq!(meta, [(9, serializer::BOOLEAN, Value::Bool(false))]);
            assert!(defaults.contains(&(9, serializer::BOOLEAN, Value::Bool(true))));
            let (meta, defaults) = tracked(game, cushion);
            assert_eq!(meta, [(8, serializer::DYE_COLOR, Value::Id(14))]);
            assert_eq!(defaults, [(8, serializer::DYE_COLOR, Value::Id(0))]);
        });
    }

    #[test]
    fn general_row_custom_name_and_visibility_sync_round_trip() {
        use crate::game::general::GeneralRow;
        use crate::game::remote_objects::apply_general_row_data_entry;
        use horizon_client::text::Text;
        use horizon_core::geometry::Vec3;

        let make_row = |id| GeneralRow {
            id,
            uuid: [id as i32, 0, 0, 1],
            join: horizon_client::join_seq::JoinSeq::UNJOINED,
            type_slot: 0,
            position: Vec3::ZERO,
            previous: Vec3::ZERO,
            velocity: Vec3::ZERO,
            rotation: [0.0, 0.0],
            previous_rotation: [0.0, 0.0],
            on_ground: false,
            age: 0,
            dimensions_override: None,
            render_bounds_override: None,
            pickable_override: None,
            fall_distance: 0.0,
            payload_version: 1,
            payload_bytes: Vec::new(),
            custom_name: None,
            custom_name_visible: false,
            mount: None,
            vehicle_order: 0,
            boarding_cooldown: 0,
            attachment_lifetime: Default::default(),
            base: Default::default(),
        };

        let styled = Text::colored("Clank", 0xFFAA00);
        let mut server_named = make_row(10);
        server_named.custom_name = Some(styled.clone());
        server_named.custom_name_visible = true;

        let (mut meta, mut defaults) = (Vec::new(), Vec::new());
        super::general_row_meta(&server_named, &mut meta, &mut defaults);
        assert!(meta.contains(&(
            2,
            serializer::OPTIONAL_COMPONENT,
            Value::OptText(Some(horizon_client::scoreboard::component_tag(
                &styled.component()
            )))
        )));
        assert!(meta.contains(&(3, serializer::BOOLEAN, Value::Bool(true))));
        assert!(defaults.contains(&(2, serializer::OPTIONAL_COMPONENT, Value::OptText(None))));
        assert!(defaults.contains(&(3, serializer::BOOLEAN, Value::Bool(false))));

        let mut client_named = make_row(10);
        for (index, _, value) in &meta {
            apply_general_row_data_entry(&mut client_named, *index, value);
        }
        assert_eq!(client_named.custom_name.as_ref(), Some(&styled));
        assert!(client_named.custom_name_visible);

        // Clearing via defaults resets both fields on the client.
        for (index, _, value) in &defaults {
            apply_general_row_data_entry(&mut client_named, *index, value);
        }
        assert_eq!(client_named.custom_name, None);
        assert!(!client_named.custom_name_visible);

        // An unnamed row emits neither DATA_CUSTOM_NAME nor DATA_CUSTOM_NAME_VISIBLE.
        let server_unnamed = make_row(11);
        let mut unnamed_meta = Vec::new();
        super::general_row_meta(&server_unnamed, &mut unnamed_meta, &mut Vec::new());
        assert!(unnamed_meta.is_empty(), "{unnamed_meta:?}");
        let mut client_unnamed = make_row(11);
        for (index, _, value) in &unnamed_meta {
            apply_general_row_data_entry(&mut client_unnamed, *index, value);
        }
        assert_eq!(client_unnamed.custom_name, None);
        assert!(!client_unnamed.custom_name_visible);
    }
}
