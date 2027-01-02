//! Boats, minecarts, armor stands, item frames, paintings and fence knots on a server's
//! client (`ClientPacketListener.handleAddEntity`, `handleSetEntityData`,
//! `handleSetEquipment`): the server simulates them, the client places them
//! where it says and interpolates their moves like a mob's.
use super::Game;
use horizon_client::entities::{ArmorStand, Cushion, ItemFrame, Painting};
use horizon_client::mobs::leash::Holder;
use horizon_client::particles::{ParticleOptions, ParticleType};
use horizon_core::geometry::Vec3;
use horizon_core::random::RandomSource;
use horizon_protocol::entity_data::Value;
use std::sync::Arc;

/// `Mth.rotLerp(alpha, from, to)`: `from` turned `alpha` of the way to `to` by
/// the shorter arc (`wrapDegrees` of the difference).
pub(super) fn rot_lerp(alpha: f32, from: f32, to: f32) -> f32 {
    let mut d = (to - from) % 360.0;
    if d >= 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    from + alpha * d
}

/// One `LinearInterpolationHandler` step of a yaw with `steps` ticks left:
/// a `1 / steps` share of the way to `target`, so the last step lands on it.
pub(super) fn lerp_yaw_step(yaw: f32, target: f32, steps: u32) -> f32 {
    if steps == 0 {
        yaw
    } else {
        rot_lerp(1.0 / steps as f32, yaw, target)
    }
}

impl Game<'_> {
    /// A lead that came before its knot or boat waits as a mob holder with that id
    /// (handleEntityLinkPacket's delayed holder); now it can hang on `holder`.
    fn hold_early_leads(&mut self, id: u32, holder: Holder) {
        for m in &mut self.mobs {
            if m.extra.leash == Some(Holder::Mob(id)) {
                m.extra.leash = Some(holder);
            }
        }
        self.boats.for_each_mut(|b| {
            if b.leash == Some(Holder::Mob(id)) {
                b.leash = Some(holder);
            }
        });
    }
    /// `handleAddEntity` for an object type; false when `kind` isn't one.
    /// Hanging entities come at their block, with their direction as the
    /// spawn data (`Direction.from3DDataValue`).
    pub(super) fn spawn_remote_object(
        &mut self,
        id: i32,
        kind: &str,
        position: [f64; 3],
        rotation: (f32, f32, f32),
        data: i32,
    ) -> bool {
        let (yaw, pitch, head_yaw) = rotation;
        let id = id as u32;
        let at = Vec3::new(position[0], position[1], position[2]);
        let block = position.map(|v| v.floor() as i32);
        self.remove_remote_object(id);
        if kind == "minecraft:leash_knot" {
            self.remote_knots.insert(id, block);
            self.hold_early_leads(id, Holder::Knot(block));
        } else if let Some(shows) = match kind {
            "minecraft:text_display" => Some(super::text_displays::Shows::Text),
            "minecraft:block_display" => Some(super::text_displays::Shows::Block),
            "minecraft:item_display" => Some(super::text_displays::Shows::Item),
            _ => None,
        } {
            self.text_displays.insert(
                id as i32,
                super::text_displays::RemoteTextDisplay::new(shows, position, yaw),
            );
        } else if kind == "minecraft:ominous_item_spawner" {
            self.add_remote_ominous_item_spawner(id, position);
        } else if kind == "minecraft:interaction" {
            // The width, height and response follow in SetEntityData.
            self.interactions.insert(
                id as i32,
                super::interactions::RemoteInteraction::new(position),
            );
        } else if let Some(cart) = super::minecarts::CartKind::from_id(kind) {
            let mut c = super::minecarts::Minecart::new(id, cart, at);
            c.yaw = yaw;
            c.previous_yaw = yaw;
            c.pitch = pitch;
            c.previous_pitch = pitch;
            self.carts.push(c);
        } else if let Some((wood, chest)) = super::boats::any_boat_wood(kind)
            && self.boat_models.has(wood, chest)
        {
            let mut b = super::boats::Boat::new(id, Arc::from(wood), at, yaw);
            if chest {
                b = b.with_chest();
            }
            self.boats.push(b);
            self.hold_early_leads(id, Holder::Boat(id));
        } else if kind == "minecraft:armor_stand" {
            let mut stand = ArmorStand::new(id, at, yaw);
            // LivingEntity.recreateFromPacket: both body samples seed from the
            // packet's head yaw, independently of the packet's view yaw.
            stand.body_yaw = head_yaw;
            stand.previous_body_yaw = head_yaw;
            stand.head_yaw = head_yaw;
            stand.previous_head_yaw = head_yaw;
            // And its `absSnapTo` takes the packet's pitch: a server's camera looks along it.
            stand.pitch = pitch.clamp(-90.0, 90.0);
            stand.previous_pitch = stand.pitch;
            self.armor_stands.push(stand);
        } else if kind == "minecraft:item_frame" || kind == "minecraft:glow_item_frame" {
            self.item_frames.push(ItemFrame {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id,
                pos: block,
                facing: data.clamp(0, 5) as u8,
                glow: kind == "minecraft:glow_item_frame",
                item: None,
                rotation: 0,
                drop_chance: 1.0,
                fixed: false,
                invisible: false,
                check_interval: 0,
                custom_name: None,
                random: horizon_core::random::EntityRandom::own(
                    horizon_client::random_source::entity(),
                ),
                size_answer: None,
            });
        } else if kind == "minecraft:cushion" {
            // BlockAttachedEntity.pos: `BlockPos.containing` of the spawn.
            self.cushions.push(Cushion {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id,
                position: at,
                pos: block,
                yaw: super::cushions::snap_yaw(yaw),
                color: 0,
                check_interval: 0,
                custom_name: None,
                size_answer: None,
            });
        } else if kind == "minecraft:lightning_bolt" {
            self.spawn_remote_bolt(id, position);
        } else if kind == "minecraft:painting" {
            // The variant comes with the entity data; until then the
            // registry's first one (VariantUtils.getAny).
            let (variant, width, height) = self
                .remote_painting_variant(0)
                .map_or((Arc::from("minecraft:kebab"), 1, 1), |v| {
                    (v.id, v.width, v.height)
                });
            // Direction 3D data value (north 2, south 3, west 4, east 5) to 2D.
            let facing = match data {
                2 => 2,
                4 => 1,
                5 => 3,
                _ => 0,
            };
            self.paintings.push(Painting {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id,
                pos: block,
                facing,
                variant,
                width,
                height,
                check_interval: 0,
                size_answer: None,
            });
        } else if let Some(type_slot) = super::general::general_type_catalog().slot(kind) {
            let uuid = self.persist.uuids.get(&id).copied().unwrap_or([0; 4]);
            let catalog = super::general::general_type_catalog();
            self.resident_entities
                .general
                .rows
                .push(super::general::GeneralRow {
                    id,
                    uuid,
                    join: horizon_client::join_seq::JoinSeq::UNJOINED,
                    type_slot,
                    position: at,
                    previous: at,
                    velocity: Vec3::ZERO,
                    rotation: [yaw, pitch],
                    previous_rotation: [yaw, pitch],
                    on_ground: false,
                    age: 0,
                    dimensions_override: None,
                    render_bounds_override: None,
                    pickable_override: None,
                    fall_distance: 0.0,
                    payload_version: catalog.payload_version(type_slot),
                    payload_bytes: Vec::new(),
                    custom_name: None,
                    custom_name_visible: false,
                    mount: None,
                    vehicle_order: 0,
                    boarding_cooldown: 0,
                    attachment_lifetime: Default::default(),
                    base: Default::default(),
                });
        } else {
            return false;
        }
        true
    }

    /// A `painting_variant` by its network id, from the server's registry.
    fn remote_painting_variant(&self, id: i32) -> Option<super::paintings::Variant> {
        let r = self.remote.as_ref()?;
        let name = r.registries.name("minecraft:painting_variant", id)?;
        self.painting_variants().get(name).cloned()
    }

    /// `handleSetEntityData` for an object: what changes how it looks.
    pub(super) fn remote_object_data(&mut self, id: i32, values: &[(u8, i32, Value)]) {
        if self.text_displays.contains_key(&id) {
            // ItemDisplay.DATA_ITEM_STACK, read with the server's registries.
            let item = values
                .iter()
                .find_map(|(index, _, value)| match (index, value) {
                    (23, Value::Item(stack)) => Some(self.to_stack(stack)),
                    _ => None,
                });
            if let Some(display) = self.text_displays.get_mut(&id) {
                display.show(values, item);
                display.metadata(values);
            }
            return;
        }
        if self.remote_interaction_data(id, values) {
            return;
        }
        let id = id as u32;
        for (index, _, value) in values {
            if let (8, Value::Item(stack)) = (index, value)
                && self.ominous_spawners.iter().any(|s| s.id == id)
            {
                // OminousItemSpawner.DATA_ITEM.
                if let (Some(item), Some(i)) = (
                    self.to_stack(stack),
                    self.ominous_spawners.iter().position(|s| s.id == id),
                ) {
                    self.ominous_spawners.update(i, |s| s.item = item);
                }
            } else if self.item_frames.iter().any(|f| f.id == id) {
                // HangingEntity.DATA_DIRECTION, ItemFrame.DATA_ITEM and DATA_ROTATION.
                let item = match (index, value) {
                    (9, Value::Item(stack)) => Some(self.to_stack(stack)),
                    _ => None,
                };
                let Some(f) = self.item_frames.iter_mut().find(|f| f.id == id) else {
                    continue;
                };
                match (index, value) {
                    (0, Value::Byte(flags)) => f.invisible = (*flags as u8 & 0x20) != 0,
                    (8, Value::Id(d)) => f.facing = (*d).clamp(0, 5) as u8,
                    (10, Value::Int(r)) => f.rotation = r.rem_euclid(8) as i8,
                    _ => {}
                }
                if let Some(item) = item {
                    f.item = item;
                }
            } else if self.paintings.iter().any(|p| p.id == id) {
                // HangingEntity.DATA_DIRECTION, kept as the painting's 2D value; it is never vertical.
                if let (8, Value::Id(direction)) = (index, value)
                    && let Some(facing) = painting_facing(*direction)
                    && let Some(p) = self.paintings.iter_mut().find(|p| p.id == id)
                {
                    p.facing = facing;
                }
                // Painting.DATA_PAINTING_VARIANT_ID: a registry holder (id + 1).
                if let (9, Value::Id(holder)) = (index, value)
                    && let Some(v) = self.remote_painting_variant(holder - 1)
                    && let Some(p) = self.paintings.iter_mut().find(|p| p.id == id)
                {
                    p.variant = v.id;
                    p.width = v.width;
                    p.height = v.height;
                }
            } else if let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id) {
                match (index, value) {
                    (0, Value::Byte(flags)) => {
                        a.fire_ticks = i32::from(flags & 1);
                        a.invisible = flags & 0x20 != 0;
                    }
                    // Entity.DATA_CUSTOM_NAME and DATA_CUSTOM_NAME_VISIBLE.
                    (2, Value::OptText(name)) => {
                        a.custom_name = name.as_ref().map(horizon_client::entity_nbt::name_text);
                    }
                    (2, Value::Text(name)) => {
                        a.custom_name = Some(horizon_client::entity_nbt::name_text(name));
                    }
                    (3, Value::Bool(visible)) => a.name_visible = *visible,
                    (9, Value::Float(health)) => a.health = *health,
                    // ArmorStand.DATA_HEAD_POSE to DATA_RIGHT_LEG_POSE.
                    (16..=21, Value::Floats(r)) if r.len() == 3 => {
                        a.pose[usize::from(index - 16)] = [r[0], r[1], r[2]];
                    }
                    // ArmorStand.DATA_CLIENT_FLAGS.
                    (15, Value::Byte(flags)) => {
                        a.small = flags & 1 != 0;
                        a.show_arms = flags & 4 != 0;
                        a.no_base_plate = flags & 8 != 0;
                        a.marker = flags & 16 != 0;
                    }
                    _ => {}
                }
            } else if let Some(d) = self.dropped.iter_mut().find(|d| d.id == id) {
                // Entity.DATA_SHARED_FLAGS_ID's on-fire bit.
                if let (0, Value::Byte(flags)) = (index, value) {
                    d.fire_ticks = i32::from(flags & 1);
                }
            } else if let Some(c) = self.cushions.iter_mut().find(|c| c.id == id) {
                // Cushion.DATA_COLOR (DyeColor, a byte-backed id).
                if let (8, Value::Id(color)) = (index, value) {
                    c.color = (*color).clamp(0, 15) as u8;
                }
            } else if let Some(i) = self.boats.iter().position(|b| b.id == id) {
                self.boats.update(i, |b| {
                    // VehicleEntity's hurt, direction and damage; the paddles and
                    // the bubble time.
                    match (index, value) {
                        (8, Value::Int(v)) => b.hurt_time = *v,
                        (9, Value::Int(v)) => b.hurt_dir = *v,
                        (10, Value::Float(v)) => b.damage = *v,
                        (11, Value::Bool(v)) => b.paddling[0] = *v,
                        (12, Value::Bool(v)) => b.paddling[1] = *v,
                        // AbstractBoat.DATA_ID_BUBBLE_TIME.
                        (13, Value::Int(v)) => b.bubble_time = *v,
                        _ => {}
                    }
                });
            } else if let Some(i) = self.carts.iter().position(|c| c.id == id) {
                self.carts.update(i, |c| match (index, value) {
                    (8, Value::Int(v)) => c.hurt_time = *v,
                    (9, Value::Int(v)) => c.hurt_dir = *v,
                    (10, Value::Float(v)) => c.damage = *v,
                    // AbstractMinecart.DATA_ID_CUSTOM_DISPLAY_BLOCK (0, air,
                    // for none) and DATA_ID_DISPLAY_OFFSET.
                    (11, Value::Id(state)) => {
                        c.custom_display = (*state > 0).then(|| {
                            horizon_client::entity_nbt::state_to_nbt(
                                &self.pack.assets.registry,
                                horizon_world::registry::BlockStateId(*state as u32),
                            )
                        });
                    }
                    (12, Value::Int(offset)) => c.custom_offset = Some(*offset),
                    (13, Value::Bool(lit)) if c.kind == super::minecarts::CartKind::Furnace => {
                        c.fuel = i32::from(*lit);
                    }
                    // MinecartCommandBlock.onSyncedDataUpdated: setCommand
                    // (which resets the success count) and setLastOutput.
                    (13, Value::String(command))
                        if c.kind == super::minecarts::CartKind::CommandBlock =>
                    {
                        c.command.set_command(command);
                    }
                    (14, Value::Text(output))
                        if c.kind == super::minecarts::CartKind::CommandBlock =>
                    {
                        c.command.last_output = Some(horizon_client::scoreboard::comp_text(
                            &horizon_client::scoreboard::tag_to_json(output),
                        ));
                    }
                    _ => {}
                });
            } else if let Some(row) = self
                .resident_entities
                .general
                .rows
                .iter_mut()
                .find(|row| row.id == id)
            {
                apply_general_row_data_entry(row, *index, value);
            }
        }
    }

    /// `handleSetEquipment` for an armor stand (`EquipmentSlot` ordinals,
    /// its storage order).
    pub(super) fn remote_object_equipment(
        &mut self,
        id: i32,
        slots: &[(u8, Option<horizon_protocol::item::Stack>)],
    ) {
        if !self.armor_stands.iter().any(|a| a.id == id as u32) {
            return;
        }
        let items: Vec<_> = slots
            .iter()
            .map(|(slot, stack)| (usize::from(*slot), self.to_stack(stack)))
            .collect();
        if let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id as u32) {
            for (slot, item) in items {
                a.equipment.set(slot, item);
            }
        }
    }

    /// A move's rotation and ground state for an object.
    pub(super) fn turn_remote_object(&mut self, id: i32, yaw: Option<f32>, on_ground: bool) {
        let id = id as u32;
        // The boat the player drives turns here (isLocalInstanceAuthoritative).
        let driven = self.riding.filter(|&id| self.controls_boat(id));
        use crate::game::entity::Entity as _;
        let mut scene = horizon_client::collisions::SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        if let Some(i) = self.boats.iter().position(|b| b.id == id) {
            self.boats.update(i, |b| {
                if Some(id) == driven {
                    return;
                }
                // AbstractBoat keeps a LinearInterpolationHandler: the new yaw is
                // the target of the three-tick lerp (`tick_remote_objects`), not
                // the boat's yaw at once.
                let _ = yaw;
                b.set_ground_with_support(&mut scene, on_ground);
            });
        } else if let Some(i) = self.carts.iter().position(|c| c.id == id) {
            self.carts.update(i, |c| {
                if let Some(yaw) = yaw {
                    c.yaw = yaw;
                }
                c.set_ground_with_support(&mut scene, on_ground);
            });
        }
    }

    /// `MinecartTNT.handleEntityEvent(70)`: the client's fuse starts at 80.
    pub(super) fn remote_cart_primed(&mut self, id: u32) {
        if let Some(i) = self
            .carts
            .iter()
            .position(|c| c.id == id && c.kind == super::minecarts::CartKind::Tnt)
        {
            self.carts.update(i, |c| c.fuse = 80);
        }
    }

    /// One tick of interpolation: `step` moves a position a step toward
    /// the entity's last sent one, if it has a move in progress. A minecart
    /// on `NewMinecartBehavior` is moved by `lerp_cart` (true when it did)
    /// instead.
    pub(super) fn tick_remote_objects(
        &mut self,
        mut step: impl FnMut(u32, Vec3) -> Vec3,
        mut turn: impl FnMut(u32, f32) -> f32,
        mut lerp_cart: impl FnMut(&mut super::minecarts::Minecart) -> bool,
    ) {
        let mut cart = 0;
        while cart < self.carts.len() {
            let (id, from, to, kind, fuse, fuel) = self.carts.update(cart, |c| {
                let from = c.position;
                c.previous = c.position;
                c.previous_yaw = c.yaw;
                c.previous_pitch = c.pitch;
                if !lerp_cart(c) {
                    c.position = step(c.id, c.position);
                }
                c.accumulate_rotation();
                // `AbstractMinecart.tick` on the client: the hurt counters
                // count down while positive.
                if c.hurt_time > 0 {
                    c.hurt_time -= 1;
                }
                if c.damage > 0.0 {
                    c.damage -= 1.0;
                }
                // MinecartTNT.tick on the client: the fuse counts down in smoke.
                let fuse = c.kind == super::minecarts::CartKind::Tnt && c.fuse > 0;
                if fuse {
                    c.fuse -= 1;
                }
                (c.id, from, c.position, c.kind, fuse, c.fuel)
            });
            if kind == super::minecarts::CartKind::Tnt && fuse {
                self.particles.add(
                    &ParticleOptions::simple(ParticleType::Smoke),
                    [to.x, to.y + 0.5, to.z],
                    [0.0; 3],
                );
            }
            if kind == super::minecarts::CartKind::Furnace
                && fuel > 0
                && self.world.random.next_int_bound(4).unwrap_or(1) == 0
            {
                self.particles.add(
                    &ParticleOptions::simple(ParticleType::LargeSmoke),
                    [to.x, to.y + 0.8, to.z],
                    [0.0; 3],
                );
            }
            if from != to {
                self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            }
            cart += 1;
        }
        // The boat the player drives moves here, not where the server says.
        let driven = self.riding.filter(|&id| self.controls_boat(id));
        let mut boat = 0;
        while boat < self.boats.len() {
            let (id, from, to) = self.boats.update(boat, |b| {
                if Some(b.id) == driven {
                    return (b.id, b.position, b.position);
                }
                let from = b.position;
                b.previous = b.position;
                b.previous_yaw = b.yaw;
                b.previous_pitch = b.pitch;
                // `LinearInterpolationHandler.interpolate`: the rotation moves a
                // step toward the server's with the position.
                b.yaw = turn(b.id, b.yaw);
                b.position = step(b.id, b.position);
                // `AbstractBoat.tick` on the client: the hurt counters
                // count down while positive.
                if b.hurt_time > 0 {
                    b.hurt_time -= 1;
                }
                if b.damage > 0.0 {
                    b.damage -= 1.0;
                }
                (b.id, from, b.position)
            });
            if from != to {
                self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            }
            boat += 1;
        }
        let mut stand = 0;
        while stand < self.armor_stands.len() {
            let (id, from, to) = {
                let a = &mut self.armor_stands[stand];
                let from = a.position;
                a.position = step(a.id, a.position);
                (a.id, from, a.position)
            };
            if from != to {
                self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            }
            stand += 1;
        }
        self.tick_remote_boat_bubbles();
    }

    /// The boats, minecarts, armor stands, item frames and paintings in the
    /// level (a server's client: the ones it was sent), for `status`.
    pub(super) fn objects_status(&self) -> Vec<serde_json::Value> {
        use serde_json::json;
        let at = |p: Vec3| [p.x, p.y, p.z];
        let mut out = Vec::new();
        for b in &self.boats {
            out.push(json!({"id": b.id, "kind": b.entity_type(), "position": at(b.position), "yaw": b.yaw}));
        }
        for c in &self.carts {
            out.push(
                json!({"id": c.id, "kind": c.kind.id(), "position": at(c.position), "yaw": c.yaw}),
            );
        }
        for a in &self.armor_stands {
            let items: Vec<_> = a
                .equipment
                .iter()
                .map(|i| i.as_ref().map(|i| &*i.item))
                .collect();
            out.push(json!({"id": a.id, "kind": "minecraft:armor_stand", "position": at(a.position), "yaw": a.yaw,
                "small": a.small, "arms": a.show_arms, "no_base_plate": a.no_base_plate, "equipment": items}));
        }
        for c in &self.cushions {
            out.push(
                json!({"id": c.id, "kind": "minecraft:cushion", "position": at(c.position),
                "yaw": c.yaw, "color": c.color_name()}),
            );
        }
        for (&id, i) in &self.interactions {
            out.push(json!({"id": id, "kind": "minecraft:interaction",
                "position": at(i.position), "width": i.width, "height": i.height,
                "response": i.response}));
        }
        for f in &self.item_frames {
            out.push(
                json!({"id": f.id, "kind": f.kind(), "position": f.pos, "facing": f.facing,
                "item": f.item.as_ref().map(|i| &*i.item), "rotation": f.rotation}),
            );
        }
        for p in &self.paintings {
            out.push(json!({"id": p.id, "kind": "minecraft:painting", "position": p.pos, "facing": p.facing,
                "variant": &*p.variant}));
        }
        out
    }

    /// Every object a server sent (a new connection, level or dimension).
    /// Experience orbs too: `ClientPacketListener.handleRespawn` replaces the
    /// `ClientLevel` on a dimension change, and `Hub::change_level` does not
    /// remove the old level's entities one by one. An orb kept here follows
    /// the player (`ExperienceOrb.tick` on the client) and is never
    /// `playerTouch`ed.
    pub(super) fn clear_remote_objects(&mut self) {
        self.text_displays.clear();
        self.interactions.clear();
        self.ominous_spawners.clear();
        self.remote_knots.clear();
        self.carts.clear();
        self.boats.clear();
        self.armor_stands.clear();
        self.cushions.clear();
        self.item_frames.clear();
        self.paintings.clear();
        self.orbs.clear();
        self.resident_entities.general.rows.clear();
        // The next level gives its entities ids of its own.
        *self.distant_mobs.get_mut() = Default::default();
        *self.distant_entities.get_mut() = Default::default();
        // A new session's server owns the maps again: per-map mod data from the
        // previous one is not this server's, and the next server's packets own
        // what their ids name (`ClientLevel` starts over the same way).
        self.maps.data.for_each(|_, map| {
            map.custom_data.clear();
        });
    }

    pub(super) fn remove_remote_object(&mut self, id: u32) {
        self.remove_remote_vanilla_object(id);
        let rows = &mut self.resident_entities.general.rows;
        if !rows.is_empty() {
            rows.retain(|row| row.id != id);
        }
    }

    /// The packet path filters the resident general rows once for the whole
    /// batch; a single object replacement above must still retire its old row.
    pub(super) fn remove_remote_vanilla_object(&mut self, id: u32) {
        self.text_displays.remove(&(id as i32));
        self.interactions.remove(&(id as i32));
        self.ominous_spawners.retain(|s| s.id != id);
        self.remote_knots.remove(&id);
        self.carts.retain(|c| c.id != id);
        self.boats.retain(|b| b.id != id);
        self.armor_stands.retain(|a| a.id != id);
        // `Entity.setRemoved`: the cushion's rider gets off where it sat
        // (`LivingEntity.dismountVehicle`), not inside the block below.
        if self.riding == Some(id)
            && let Some(y) = self
                .cushions
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.position.y)
        {
            self.dismount_removed_vehicle(y);
        }
        self.cushions.retain(|c| c.id != id);
        self.item_frames.retain(|f| f.id != id);
        self.paintings.retain(|p| p.id != id);
        self.bolts.retain(|b| b.id != id);
    }
}

/// Apply one `SetEntityData` entry (`Entity.DATA_CUSTOM_NAME` /
/// `DATA_CUSTOM_NAME_VISIBLE`) to a client-side general entity row.
pub(super) fn apply_general_row_data_entry(
    row: &mut super::general::GeneralRow,
    index: u8,
    value: &Value,
) {
    match (index, value) {
        (2, Value::OptText(name)) => {
            row.custom_name = name.as_ref().map(horizon_client::entity_nbt::name_text);
        }
        (2, Value::Text(name)) => {
            row.custom_name = Some(horizon_client::entity_nbt::name_text(name));
        }
        (3, Value::Bool(visible)) => row.custom_name_visible = *visible,
        _ => {}
    }
}

/// `Direction.get2DDataValue` of a 3D data value (south 3 to 0, west 4 to 1, north 2 to 2, east 5 to 3), the
/// facing a painting keeps; None for up, down and anything else.
fn painting_facing(direction: i32) -> Option<u8> {
    match direction {
        3 => Some(0),
        4 => Some(1),
        2 => Some(2),
        5 => Some(3),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rot_lerp_takes_the_short_way_round() {
        // 350 to 10 is 20 degrees by the short arc, not -340.
        assert!((rot_lerp(0.5, 350.0, 10.0) - 360.0).abs() < 1e-4);
        assert!((rot_lerp(0.5, 10.0, 350.0) - 0.0).abs() < 1e-4);
        assert!((rot_lerp(0.25, -90.0, 80.0) - -47.5).abs() < 1e-4);
        assert_eq!(rot_lerp(0.0, 33.0, 200.0), 33.0);
    }

    #[test]
    fn a_boat_turns_a_third_of_the_way_each_of_three_ticks() {
        // The server says 120 degrees while the boat is at 0: 40, 80, 120.
        let mut yaw = 0.0;
        let mut seen = Vec::new();
        for steps in (1..=3).rev() {
            yaw = lerp_yaw_step(yaw, 120.0, steps);
            seen.push(yaw);
        }
        for (got, want) in seen.iter().zip([40.0, 80.0, 120.0]) {
            assert!((got - want).abs() < 1e-3, "{seen:?}");
        }
        // Across the wrap it still ends on the target, the short way.
        let mut yaw = 350.0;
        for steps in (1..=3).rev() {
            yaw = lerp_yaw_step(yaw, 10.0, steps);
        }
        assert!((yaw - 370.0).abs() < 1e-3, "{yaw}");
        // No steps left: the yaw is left alone.
        assert_eq!(lerp_yaw_step(5.0, 90.0, 0), 5.0);
    }

    /// `ClientPacketListener.handleAddEntityMotion`: the impulse joins the boat's own motion.
    #[test]
    #[ignore = "daily"]
    fn an_impulse_joins_the_motion_of_a_boat() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let at = Vec3::new(4.5, 64.0, 4.5);
            let mut boat = super::super::boats::Boat::new(7, "oak".into(), at, 0.0);
            boat.velocity = Vec3::new(0.25, 0.0, 0.0);
            game.boats.push(boat);
            let push = horizon_protocol::packets::play::AddEntityMotion {
                id: 7,
                impulse: [0.5, 1.0, -0.5],
            };
            game.handle_packet(horizon_protocol::packets::play::Clientbound::AddEntityMotion(push))
                .unwrap();
            assert_eq!(game.boats[0].velocity, Vec3::new(0.75, 1.0, -0.5));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_new_level_reusing_an_id_does_not_start_it_out_far() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let far = |game: &mut Game<'_>, blocks: f64| {
                let far = game.distant_entities.get_mut();
                far.is_far(7, blocks * blocks, 16)
            };
            assert!(far(game, 19.0));
            assert!(far(game, 17.0), "stays far inside the margin");
            game.clear_remote_objects();
            assert!(!far(game, 17.0), "another entity's answer is gone");
        });
    }
}
