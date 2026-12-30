//! `/data` (DataCommands), `/tag` (TagCommand) and `/summon` with NBT: entity,
//! block entity and storage data accessors over the game state.
use super::command_host::{data::DataTarget, tag::TagTargets};
use super::{Arg, Context, Game, R, Target, err};
use horizon_client::{
    containers::BlockEntity,
    data_cmd::{self, path_error},
    entity_nbt,
    nbt_path::NbtPath,
    save::{self, random_uuid},
    snbt,
    text::Text,
};
#[cfg(test)]
use horizon_core::nbt::parse_snbt;
use horizon_core::nbt::{Compound, JavaString, SavedOrder, SavedTag, Tag};

/// A `DataAccessor`.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::game) enum DataRef {
    Entity(Target),
    Block([i32; 3]),
    Storage(String),
}

fn empty() -> Tag {
    Tag::Compound(Compound::new())
}
fn set_key(tag: &mut Tag, key: &str, value: Tag) {
    if let Tag::Compound(c) = tag {
        c.insert(JavaString::from(key), value);
    }
}

/// `Entity.load` reads Tags with TAG_LIST_CODEC. NbtOps presents numeric arrays as lists too.
fn tag_list_error(tags: &Tag) -> Option<String> {
    let (len, invalid) = match tags {
        Tag::List(items) => (
            items.len(),
            items
                .iter()
                .filter(|t| !matches!(t, Tag::String(_)))
                .count(),
        ),
        Tag::ByteArray(a) => (a.len(), a.len()),
        Tag::IntArray(a) => (a.len(), a.len()),
        Tag::LongArray(a) => (a.len(), a.len()),
        _ => return Some(horizon_client::command::codec::not_list(tags)),
    };
    if len > 1024 {
        return Some(format!("List is too long: {len}, expected range [0-1024]"));
    }
    (invalid != 0).then(|| vec!["Not a string"; invalid].join("; "))
}

fn invalid_name_type(name: &Tag) -> bool {
    !matches!(name, Tag::String(_) | Tag::Compound(_) | Tag::List(_))
}

/// `Entity.load` reads CustomName before Tags. Report the original value,
/// including any strings that survive a partial Tags decode.
fn entity_data_errors(tag: &Tag) -> Vec<String> {
    let mut errors = Vec::new();
    let mut report = |field: &str, value: &Tag, reason: String| {
        errors.push(format!(
            "Failed to decode value '{}' from field '{field}': {reason}",
            snbt::to_snbt(value)
        ));
    };
    if let Some(name) = tag.get("CustomName")
        && invalid_name_type(name)
        && let Err(reason) = horizon_client::command::component::decode(name)
    {
        report("CustomName", name, reason);
    }
    if let Some(tags) = tag.get("Tags")
        && let Some(reason) = tag_list_error(tags)
    {
        report("Tags", tags, reason);
    }
    errors
}

/// `SummonCommand.spawnEntity`'s name for a kind no command target stands for:
/// its entity type's. An item is the exception: `EntityType`'s factory leaves
/// `ItemStack.EMPTY`, which `ItemEntity.readAdditionalSaveData` discards, and
/// `ItemEntity.getName` reads that empty stack's item name, which is the
/// air item's: "Air" (`block.minecraft.air`), not the type's name.
pub(super) fn summon_type_name(kind: &str) -> Text {
    if kind.trim_start_matches("minecraft:") == "item" {
        return Text::translate("block.minecraft.air", &[]);
    }
    Text::translate(&super::entity_name_key(kind), &[])
}
/// `EntityType.loadEntityRecursive` snaps every entity of the stack,
/// passengers included, to the position (`/summon`, `summon`).
pub(in crate::game) fn place_summoned(tag: &mut Tag, pos: [f64; 3]) {
    let p = pos.map(|v| Tag::Double(v.to_bits()));
    set_key(tag, "Pos", Tag::List(p.to_vec()));
    // Entity.load: an absent Fire reads as 0 (until the entity moves).
    if tag.get("Fire").is_none() {
        set_key(tag, "Fire", Tag::Short(0));
    }
    if tag.get("Rotation").is_none() {
        set_key(
            tag,
            "Rotation",
            Tag::List(vec![
                Tag::Float(0.0f32.to_bits()),
                Tag::Float(0.0f32.to_bits()),
            ]),
        );
    }
    entity_nbt::for_each_rider(tag, |rider| {
        if matches!(rider, Tag::Compound(_)) {
            place_summoned(rider, pos);
        }
    });
}

impl Game<'_> {
    // ---- entity data ---------------------------------------------------

    /// `NbtPredicate.getEntityTagToCompare` uses `Entity.saveWithoutId`.
    /// Omit the entity's type id but keep the ids in its passenger tree.
    pub(in crate::game) fn entity_tag_to_compare(&mut self, t: Target) -> Option<Tag> {
        let mut tag = self.command_target_nbt(t)?;
        if let Tag::Compound(c) = &mut tag {
            c.remove(&"id".into());
        }
        Some(tag)
    }
    /// The entity as saved, including its type id. An entity
    /// in another level is read in the level that holds it.
    pub(in crate::game) fn command_target_nbt(&mut self, t: Target) -> Option<Tag> {
        self.in_read_target_level(t, |g| g.command_target_nbt_here(t))
            .flatten()
    }

    /// `Entity.saveWithoutId` writes the live passenger tree in its owning level.
    fn command_target_nbt_here(&mut self, t: Target) -> Option<Tag> {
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
                let raw = self.persist_anon("minecraft:ender_dragon", d.position);
                let uuid = self.persist.uuids.get(&id).copied();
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
                let c = self.breath_clouds.iter().find(|c| c.id == id)?;
                let [x, y, z] = c.at;
                let [yaw, pitch] = self
                    .persist
                    .raw
                    .get(&id)
                    .map_or([0.0; 2], horizon_client::entity_nbt::loaded_rotation);
                // Read the live cloud, including its current radius and age;
                // the raw compound alone does not contain generated clouds.
                let mut tag = self.other_to_nbt(
                    &super::OtherEntity {
                        attachment_lifetime: Default::default(),
                        join: Default::default(),
                        id,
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
                tag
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
    /// `Entity.load` of new data (`EntityDataAccessor.setData`): the entity is
    /// rebuilt from its compound, keeping its id and UUID. Also what
    /// `TypedEntityData.loadInto` is: a spawn egg's data on the mob it spawned.
    pub(in crate::game) fn apply_entity_nbt(&mut self, t: Target, mut tag: Tag) -> R<()> {
        let stale = || err("commands.data.merge.failed", &[]);
        // `Entity.load` reads `Tags` into the entity's set whatever the kind, and
        // the compound kept below is what commands and saves read it back from.
        Self::normalize_loaded_tags(&mut tag);
        // `Entity.load` keeps only the fields it reads, so vanilla drops a key it
        // does not know on `EntityDataAccessor.setData` (and on
        // `TypedEntityData.loadInto`). `horizon:finalize` is worldgen's, and
        // `Game::load_mob` would run the finalize it asks for on the next load.
        strip_finalize_tree(&mut tag);
        // Entity.load does not read Passengers: the riders stay, and so do the
        // passengers the load kept raw (none, when it kept none).
        if let Tag::Compound(c) = &mut tag {
            c.remove(&"Passengers".into());
            // normalize_loaded_tags already kept the successfully decoded strings.
            if c.get(&"CustomName".into()).is_some_and(invalid_name_type) {
                c.remove(&"CustomName".into());
            }
        }
        match t {
            // EntityDataAccessor.setData: players can't be modified, guests neither.
            Target::Player | Target::Guest(_) => {
                return Err(err("commands.data.entity.invalid", &[]));
            }
            Target::Mob(id) => {
                let uuid = self.uuid_for(id);
                let resident = self.mobs.iter().find(|m| m.id == id).ok_or_else(stale)?;
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
                set_key(
                    &mut tag,
                    "id",
                    Tag::String(resident.kind.id.as_str().into()),
                );
                let mut new = entity_nbt::reload_mob_from_nbt(
                    &tag,
                    self.res.mob_types(),
                    resident,
                    Some(&self.pack.assets.registry),
                )
                .ok_or_else(stale)?;
                if let Some(live) = resident
                    .extra
                    .live
                    .reloaded(
                        &new.extra.live,
                        &self.motion.attributes,
                        &new.kind.id,
                        || {
                            entity_nbt::attribute_entries(&new)
                                .into_iter()
                                .map(|(_, entry)| entry)
                                .collect()
                        },
                    )
                    .map_err(|_| stale())?
                {
                    new.extra.live = live;
                }
                // AbstractChestedHorse.readAdditionalSaveData creates a new
                // inventory even when this reload leaves its size unchanged.
                let species = new.species();
                let replaces_mount_inventory = matches!(
                    species,
                    horizon_client::mobs::Species::Donkey | horizon_client::mobs::Species::Mule
                ) || horizon_client::mobs::llama::is_llama(species);
                new.clean_saved_stacks(&tag, &self.items().component_defaults);
                horizon_client::mobs::armor::prepare(&new, &self.motion.attributes);
                self.resolve_loaded_profession(&mut new);
                let unresolved = self
                    .stations()
                    .professions
                    .state_index(&new.extra.profession)
                    .is_none();
                // `LivingEntity.readAdditionalSaveData` reads the player-hurt
                // pair the merged compound carries; the live AI restored
                // below would otherwise discard a merge that sets them.
                // Applied to the credit map after the slot borrow ends.
                let mut merged_player_hurt: Option<(Option<[i32; 4]>, i32)> = None;
                let mut was_baby = false;
                if let Some(slot) = self.mobs.iter_mut().find(|m| m.id == id) {
                    was_baby = slot.is_baby();
                    // LivingEntity.readAdditionalSaveData only replaces a decoded
                    // Brain. Keep the Allay's modeled LIKED_PLAYER when the
                    // required root memory map cannot load; valid empty maps clear it.
                    let keep_liked_player = slot.species() == horizon_client::mobs::Species::Allay
                        && !matches!(
                            tag.get("Brain").and_then(|brain| brain.get("memories")),
                            Some(Tag::Compound(_))
                        );
                    // Runtime identity and lifetime stay on the resident owner.
                    new.join = slot.join;
                    new.random = slot.random.clone();
                    horizon_client::mobs::armor::ensure_pending(slot, &self.motion.attributes);
                    let old = horizon_client::join_seq::store_back(slot, new);
                    slot.needs_sync = old.needs_sync || old.no_gravity != slot.no_gravity;
                    // Entity.load does not replace the live passenger graph or
                    // the runtime seating state, even for an off-level vehicle.
                    slot.extra.mount = old.extra.mount;
                    slot.extra.rider = old.extra.rider;
                    slot.extra.passenger = old.extra.passenger;
                    slot.extra.vehicle_order = old.extra.vehicle_order;
                    slot.extra.seat = old.extra.seat;
                    slot.extra.vehicle_body = old.extra.vehicle_body;
                    slot.extra.boarding_cooldown = old.extra.boarding_cooldown;
                    slot.rider = old.rider;
                    // Runtime-only state (AI, animation) carries over.
                    // Reset saved armadillo sensors from the resident random.
                    if slot.species() == horizon_client::mobs::Species::Armadillo
                        && tag.get("Brain").is_some()
                    {
                        horizon_client::mobs::armadillo::delay_sensors(slot);
                    }
                    // Entity.load keeps the unsaved Allay.jukeboxPos and
                    // DATA_DANCING of the entity it loads into.
                    if slot.species() == horizon_client::mobs::Species::Allay {
                        slot.extra.flag = old.extra.flag;
                        if let (Some(st), Some(was)) =
                            (slot.extra.allay.as_mut(), old.extra.allay.as_ref())
                        {
                            st.jukebox = was.jukebox;
                        }
                    }
                    if keep_liked_player {
                        slot.extra.tame = old.extra.tame;
                        slot.extra.owner = old.extra.owner;
                        if let (Some(st), Some(was)) =
                            (slot.extra.allay.as_mut(), old.extra.allay.as_ref())
                        {
                            st.liked_player_ttl = was.liked_player_ttl;
                        }
                    }
                    // LivingEntity's damage cooldown and previous-hit amount
                    // are runtime state. Entity's separate immunity window is
                    // loaded from the saved `invulnerable_time` key above.
                    slot.invulnerable = old.invulnerable;
                    slot.last_hurt = old.last_hurt;
                    // Entity.isInPowderSnow / wasInPowderSnow aren't saved data.
                    slot.in_powder_snow = old.in_powder_snow;
                    slot.was_in_powder_snow = old.was_in_powder_snow;
                    // Entity.load updates saved data on the existing entity;
                    // lastTradedPlayer is transient and survives a live NoAI edit.
                    if slot.species() == horizon_client::mobs::Species::Villager {
                        horizon_client::mobs::villager::ext_mut(slot).last_traded_player =
                            horizon_client::mobs::villager::ext(&old)
                                .and_then(|ext| ext.last_traded_player);
                    }
                    if slot.species() == horizon_client::mobs::Species::Shulker {
                        horizon_client::mobs::shulker::keep_eased_peek(slot, &old);
                    }
                    let merged_ref = slot.ai.last_hurt_by_player_ref;
                    let merged_memory = slot.ai.last_hurt_by_player;
                    slot.ai = old.ai;
                    // The age that AI is set up for (`happy_ghast::ensure_setup`).
                    if slot.species() == horizon_client::mobs::Species::HappyGhast {
                        slot.extra.scratch[0] = old.extra.scratch[0];
                    }
                    slot.ai.last_hurt_by_player_ref = merged_ref;
                    slot.ai.last_hurt_by_player = merged_memory;
                    merged_player_hurt = Some((merged_ref, merged_memory));
                    // The load kitted an evil variant's goals into the fresh
                    // copy the copy-back just replaced: put them on the
                    // resident AI (`Rabbit.setVariant` on the loaded entity;
                    // the goal guard keeps an already-evil resident from
                    // registering them twice).
                    if slot.species() == horizon_client::mobs::Species::Rabbit
                        && slot.extra.variant == horizon_client::mobs::rabbit::EVIL
                    {
                        horizon_client::mobs::rabbit::set_variant(
                            slot,
                            horizon_client::mobs::rabbit::EVIL,
                        );
                    }
                    // Mob.readAdditionalSaveData updates persistent home fields,
                    // while retaining the rest of the live AI/runtime state.
                    entity_nbt::read_mob_home(slot, &tag);
                    slot.extra.leash_distances = old.extra.leash_distances;
                    slot.extra.armor_attributes = old.extra.armor_attributes;
                    horizon_client::mobs::armor::load_live(slot, &self.motion.attributes, &mut tag);
                    // LivingEntity.lastEquipmentItems is runtime state Entity.load
                    // keeps: the next tick swaps the archetype modifiers.
                    slot.extra.adopted_body = old.extra.adopted_body;
                    slot.age = old.age;
                    slot.previous = slot.position;
                    // Wolf.readAdditionalSaveData initializes persistent anger at
                    // the live level clock, just as load_mob does on admission
                    // (`adopt_anger_end` also settles a legacy `AngerTime`).
                    if slot.species() == horizon_client::mobs::Species::Wolf {
                        horizon_client::mobs::adopt_anger_end(slot, self.world.game_time);
                    } else if slot.species() == horizon_client::mobs::Species::Bee {
                        // `NeutralMob.setTimeToRemainAngry` for a legacy
                        // `AngerTime`, at the live level clock as on admission.
                        horizon_client::mobs::bee::finish_load(slot, self.world.game_time);
                    } else {
                        if horizon_client::mobs::persistent_anger(slot.species()) {
                            // The same legacy settle, for the other
                            // `NeutralMob`s, at the live level clock.
                            horizon_client::mobs::finish_load_anger(slot, self.world.game_time);
                        }
                        // `readPersistentAngerSaveData` set the end time as written.
                        slot.extra.anger_stamp = Some((slot.extra.anger, slot.age));
                    }
                }
                // Keep the credit map naming the restored reference while
                // its memory stands, as a load does (`resolve_last_hurt_by_refs`).
                if let Some((Some(uuid), memory)) = merged_player_hurt
                    && memory > 0
                {
                    self.last_hurt_by_player.insert(
                        id,
                        crate::game::combat::PlayerCredit(
                            horizon_client::lan::playerdata::ints_uuid(uuid),
                        ),
                    );
                } else if merged_player_hurt.is_some() {
                    self.last_hurt_by_player.remove(&id);
                }
                // `AgeableMob.readAdditionalSaveData` ends in `setAge`.
                if was_baby {
                    self.leave_outgrown_boat(id);
                }
                if replaces_mount_inventory {
                    self.invalidate_mount_windows(id);
                }
                if unresolved {
                    self.close_opaque_merchant(id);
                }
            }
            Target::Other(id) => {
                let i = self
                    .others
                    .iter()
                    .position(|o| o.id == id)
                    .ok_or_else(stale)?;
                let slot = &self.others[i];
                let mut new = Self::other_from_nbt(&mut tag, id, &slot.kind).ok_or_else(stale)?;
                new.join = slot.join;
                if new.eye.is_some() {
                    self.clean_saved_stack(&mut tag, "Item");
                }
                let is_display = matches!(
                    slot.kind.as_str(),
                    "minecraft:block_display" | "minecraft:item_display" | "minecraft:text_display"
                );
                self.others.update(i, |slot| *slot = new);
                // `EntityDataAccessor.setData` keeps the entity's UUID.
                set_key(&mut tag, "UUID", Tag::IntArray(self.uuid_for(id).to_vec()));
                if is_display {
                    self.persist.force_meta(id, 8);
                }
            }
            Target::Item(id) => {
                let mut new = entity_nbt::item_entity_from_nbt(&tag, id, 0.0).ok_or_else(stale)?;
                self.clean_stack(&mut new.stack);
                if let Some(slot) = self.dropped.iter_mut().find(|e| e.id == id) {
                    new.join = slot.join;
                    new.bob_offset = slot.bob_offset;
                    if new.on_ground {
                        new.support = slot.support;
                    }
                    new.random = slot.random.clone();
                    new.needs_sync = slot.needs_sync || slot.no_gravity != new.no_gravity;
                    // The item keeps its place in its section; a `Pos` into another
                    // section files it there after the items already in it.
                    let at = new.position;
                    new.position = slot.position;
                    new.section_order = slot.section_order;
                    new.set_position(at);
                    horizon_client::join_seq::store_back(slot, new);
                }
            }
            Target::Fangs(id) => {
                let owner = self.loaded_fangs_owner(&tag);
                let owner_uuid = Self::fangs_owner_uuid(&tag);
                let at = entity_nbt::position(&tag).ok_or_else(stale)?;
                if let Some(i) = self.fangs.list.iter().position(|e| e.id == id) {
                    self.fangs.list.update(i, |f| {
                        f.pos = [at.x, at.y, at.z];
                        f.yaw = entity_nbt::rotation(&tag)[0];
                        f.warmup =
                            horizon_client::save::number(tag.get("Warmup")).unwrap_or(0) as i32;
                        f.owner = owner;
                        f.owner_uuid = owner_uuid;
                    });
                }
            }
            Target::Stand(id) => {
                let mut new = entity_nbt::armor_stand_from_nbt(&tag, id).ok_or_else(stale)?;
                new.equipment
                    .iter_mut()
                    .flatten()
                    .for_each(|stack| self.clean_stack(stack));
                if let Some(slot) = self.armor_stands.iter_mut().find(|a| a.id == id) {
                    // Entity.load keeps the existing entity's firstTick state,
                    // its place in the level's join order, and its glide tick
                    // count (not saved, so a reload would reset it to 0).
                    new.first_tick = slot.first_tick;
                    new.join = slot.join;
                    new.vehicle = slot.vehicle;
                    new.fall_fly_ticks = slot.fall_fly_ticks;
                    // Keep the live tick count (not saved), including the effect phase.
                    new.age = slot.age;
                    // Entity.load on a live stand does not overwrite its current body yaw.
                    new.body_yaw = slot.body_yaw;
                    new.previous_body_yaw = slot.previous_body_yaw;
                    horizon_client::join_seq::store_back(slot, new);
                }
            }
            Target::Frame(id) => {
                let mut new = entity_nbt::item_frame_from_nbt(&tag, id).ok_or_else(stale)?;
                if let Some(stack) = new.item.as_mut() {
                    self.clean_stack(stack);
                }
                if let Some(i) = self.item_frames.iter().position(|f| f.id == id) {
                    let old = &self.item_frames[i];
                    // Entity.load cannot change the runtime type; saveWithoutId
                    // deliberately omitted the decoder's type discriminator.
                    new.glow = old.glow;
                    new.join = old.join;
                    // ItemFrame.readAdditionalSaveData: ItemStack.matches includes
                    // count, item and components, before adopting the new stack.
                    // It compares the stack as read; setItem keeps one of it
                    // only after, as `new.item` already does.
                    let mut read = tag.get("Item").and_then(save::item_from_nbt);
                    if let Some(stack) = read.as_mut() {
                        self.clean_stack(stack);
                    }
                    if old.item.as_ref().is_some_and(|a| {
                        read.as_ref()
                            .is_none_or(|b| a.count != b.count || !a.same_item_same_components(b))
                    }) {
                        let old = old.clone();
                        self.remove_framed_map(&old);
                    }
                    let item = new.item.take();
                    new.set_item(item);
                    horizon_client::join_seq::store_back(&mut self.item_frames[i], new);
                }
            }
            Target::Boat(id) => {
                // AbstractBoat.readAdditionalSaveData over Entity.load: the
                // position, rotation, motion, ground and gravity flags, Fire and chest items.
                let (position, velocity, yaw) =
                    entity_nbt::boat_from_nbt(&tag).ok_or_else(stale)?;
                let prototypes = self.items().component_defaults.clone();
                let uuid = self.uuid_for(id);
                let i = self
                    .boats
                    .iter()
                    .position(|b| b.id == id)
                    .ok_or_else(stale)?;
                self.boats.update(i, |b| {
                    b.position = position;
                    b.previous = position;
                    b.velocity = velocity;
                    b.yaw = yaw;
                    b.previous_yaw = yaw;
                    b.pitch = entity_nbt::rotation(&tag)[1];
                    b.previous_pitch = b.pitch;
                    b.no_gravity = entity_nbt::flag(&tag, "NoGravity");
                    b.on_ground = entity_nbt::flag(&tag, "OnGround");
                    if !b.on_ground {
                        b.support = Default::default();
                    }
                    b.fire_ticks = crate::game::boats::saved_fire(&tag);
                    b.ticks_frozen = crate::game::boats::saved_ticks_frozen(&tag);
                    if b.chest {
                        b.items =
                            save::decode_items(tag.get("Items"), crate::game::boats::CHEST_SLOTS);
                        horizon_client::item_data::clean_stacks(
                            b.items.iter_mut().flatten(),
                            &prototypes,
                        );
                    }
                });
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Falling(id) => {
                // Use load_falling's existing converters, but mutate the resident
                // instance: loading/spawning would allocate a new id and join.
                let (state, position, velocity, age, fall_distance) =
                    entity_nbt::falling_block_from_nbt(&tag).ok_or_else(stale)?;
                let state = self.state_from_nbt(&state).ok_or_else(stale)?;
                let (no_gravity, drop_item) = entity_nbt::falling_block_flags(&tag);
                let damage = horizon_client::falling_block::Damage::from_nbt(
                    &tag,
                    self.res.behaviours().is_anvil_tag(state),
                );
                let uuid = self.uuid_for(id);
                let index = self
                    .falling
                    .iter()
                    .position(|f| f.id == id)
                    .ok_or_else(stale)?;
                self.falling.update(index, |falling| {
                    falling.state = state;
                    falling.position = position;
                    falling.previous = position;
                    falling.velocity = velocity;
                    falling.rotation = entity_nbt::loaded_rotation(&tag);
                    falling.age = age;
                    falling.no_gravity = no_gravity;
                    falling.drop_item = drop_item;
                    falling.fall_distance = fall_distance;
                    falling.on_ground = entity_nbt::flag(&tag, "OnGround");
                    if !falling.on_ground {
                        falling.support = Default::default();
                    }
                    falling.damage = damage;
                    // `Entity.load`: the saved `PortalCooldown` is read into
                    // the live counter; the unsaved portal process stays.
                    falling.portal.cooldown = tag
                        .get("PortalCooldown")
                        .and_then(horizon_client::nbt_path::int_value)
                        .unwrap_or(0);
                    // Keep id/join, start_pos, portal process and stuck multiplier.
                    set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
                    set_key(
                        &mut tag,
                        "id",
                        Tag::String("minecraft:falling_block".into()),
                    );
                    falling.saved = Some(Box::new((uuid, tag.clone())));
                });
            }
            Target::Tnt(id) => {
                // Entity.load and PrimedTnt.readAdditionalSaveData mutate the
                // resident instance; load_tnt would allocate another id/join.
                let position = entity_nbt::position(&tag).ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                let block_state = tag
                    .get("block_state")
                    .and_then(|v| entity_nbt::state_from_nbt(&self.pack.assets.registry, v));
                let tnt = self
                    .tnts
                    .iter_mut()
                    .find(|tnt| tnt.id == id)
                    .ok_or_else(stale)?;
                tnt.position = position;
                tnt.previous = position;
                tnt.velocity = entity_nbt::loaded_motion(&tag);
                tnt.rotation = entity_nbt::loaded_rotation_over(&tag, tnt.rotation);
                tnt.fuse = super::super::persist::tnt_fuse(&tag);
                tnt.on_ground = entity_nbt::flag(&tag, "OnGround");
                if !tnt.on_ground {
                    tnt.support = Default::default();
                }
                tnt.fall_distance =
                    horizon_client::save::float(tag.get("fall_distance")).unwrap_or(0.0);
                tnt.no_gravity = entity_nbt::flag(&tag, "NoGravity");
                tnt.power = entity_nbt::tnt_power(&tag);
                tnt.block_state = block_state;
                self.reload_portal_cooldown(id, &tag);
                // Runtime id/join, owner binding and guest attribution stay live.
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Orb(id) => {
                // Entity.load and ExperienceOrb.readAdditionalSaveData on the
                // resident orb: its runtime id, join and tick count stay.
                let new = entity_nbt::orbs_from_nbt(&tag)
                    .into_iter()
                    .next()
                    .ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                let orb = self
                    .orbs
                    .iter_mut()
                    .find(|o| o.id == id)
                    .ok_or_else(stale)?;
                orb.rotation = new.rotation;
                orb.set_position(new.position);
                orb.previous = new.previous;
                orb.velocity = new.velocity;
                orb.value = new.value;
                orb.age = new.age;
                orb.on_ground = new.on_ground;
                if !orb.on_ground {
                    orb.support = Default::default();
                }
                orb.count = new.count;
                orb.health = new.health;
                orb.fire_ticks = new.fire_ticks;
                orb.no_gravity = new.no_gravity;
                orb.fall_distance = new.fall_distance;
                self.reload_portal_cooldown(id, &tag);
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Trident(id) => {
                self.clean_saved_stack(&mut tag, "item");
                let loaded = entity_nbt::trident_from_nbt(&tag).ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                let p = loaded.position;
                let place = self.hit_place(Some([p.x, p.y, p.z]));
                let trident = self
                    .tridents
                    .iter_mut()
                    .find(|trident| trident.id == id)
                    .ok_or_else(stale)?;
                trident.load_nbt(loaded, &tag, &self.pack.assets.registry);
                trident.loyalty = horizon_gameplay::trident::loyalty_from_item_at(
                    &world_stations!(self).enchantments,
                    &trident.stack,
                    &place,
                    &mut self.world.random,
                );
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Rocket(id) => {
                self.clean_saved_stack(&mut tag, "FireworksItem");
                let player = self.saved_player_uuid();
                let loaded =
                    entity_nbt::firework_rocket_from_nbt(&tag, player).ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                self.rockets
                    .iter_mut()
                    .find(|r| r.id == id)
                    .ok_or_else(stale)?
                    .load_nbt(loaded);
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Cart(id) => {
                let uuid = self.uuid_for(id);
                let i = self
                    .carts
                    .iter()
                    .position(|c| c.id == id)
                    .ok_or_else(stale)?;
                let mut cart = self.carts[i].clone();
                cart.load(&tag).ok_or_else(stale)?;
                crate::game::minecarts::forget_unreadable_display(&mut cart, |t| {
                    self.state_from_nbt(t).is_some()
                });
                if !self.store_cart_back(i, cart) {
                    return Err(stale());
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Painting(id) => {
                // Painting.readAdditionalSaveData over HangingEntity's: the
                // facing, the block it hangs on and a known variant
                // (`VariantUtils.readVariant(..).ifPresent`: an unknown or
                // unreadable one keeps the painting's).
                let uuid = self.uuid_for(id);
                let (pos, facing) =
                    entity_nbt::painting_placement_from_nbt(&tag).ok_or_else(stale)?;
                let known = entity_nbt::painting_from_nbt(&tag)
                    .and_then(|(_, _, v)| self.painting_variants().get(&v?).cloned());
                let p = self
                    .paintings
                    .iter_mut()
                    .find(|p| p.id == id)
                    .ok_or_else(stale)?;
                (p.pos, p.facing) = (pos, facing);
                if let Some(v) = known {
                    (p.variant, p.width, p.height) = (v.id, v.width, v.height);
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Projectile(id) => {
                let uuid = self.uuid_for(id);
                let index = self
                    .creatures
                    .projectiles
                    .iter()
                    .position(|p| p.id == id)
                    .ok_or_else(stale)?;
                // `EntityDataAccessor.setData` is `Entity.load` on the resident
                // entity: for an arrow (or spectral arrow) that runs the whole
                // `Projectile` + `AbstractArrow` (+ `SpectralArrow`) read, the
                // same decode a chunk load runs. Adopt its decoded fields on
                // the resident projectile, whose runtime id, join, random,
                // tick counters and unsaved arrow state stay. Other
                // projectiles keep the partial read below.
                let is_arrow = matches!(
                    self.creatures.projectiles[index].kind,
                    horizon_client::projectiles::ProjectileKind::Arrow { .. }
                ) && self.creatures.projectiles[index].arrow.is_some();
                if is_arrow {
                    // `Entity.load` cannot change the entity's class: a
                    // spectral arrow (its own type, recognized by
                    // `is_spectral_arrow` however it was fired) stays one,
                    // and a plain arrow never becomes one, whatever `id`
                    // the compound carries. The loader keys its spectral
                    // reads (the flag, the `Duration` default and the
                    // pickup-item default) off `id`, so rewrite it from
                    // the resident class before decoding.
                    let was_spectral = self.creatures.projectiles[index].is_spectral_arrow();
                    set_key(
                        &mut tag,
                        "id",
                        Tag::String(
                            if was_spectral {
                                "minecraft:spectral_arrow"
                            } else {
                                "minecraft:arrow"
                            }
                            .into(),
                        ),
                    );
                    let (mut fresh, in_block) = entity_nbt::arrow_from_nbt(
                        &tag,
                        self.saved_player_uuid(),
                        crate::game::dispenser::tipped_effect,
                    )
                    .ok_or_else(stale)?;
                    if let Some(a) = fresh.arrow.as_mut() {
                        self.clean_stack(&mut a.pickup_item);
                    }
                    self.claim_owner(&mut fresh);
                    // An unchanged `Owner` keeps the resident binding (guest
                    // attribution, vehicle); a changed one takes the loaded
                    // projectile's, as `Projectile.readAdditionalSaveData`'s
                    // `setOwner` resolves it on a fresh load. A removed
                    // `Owner` (no UUID decoded) clears the binding even
                    // when the resident never kept one (a live-shot arrow's
                    // `owner` with no `owner_uuid`).
                    let adopt_owner = fresh.owner_uuid.is_none()
                        || fresh.owner_uuid != self.creatures.projectiles[index].owner_uuid;
                    let last_state = in_block.and_then(|t| self.state_from_nbt(&t));
                    self.creatures.projectiles.update(index, move |p| {
                        p.kind = fresh.kind.clone();
                        p.position = fresh.position;
                        // `Entity.load`'s `setOldPosAndRot`.
                        p.previous = fresh.position;
                        p.velocity = fresh.velocity;
                        p.yaw = fresh.yaw;
                        p.pitch = fresh.pitch;
                        p.previous_yaw = fresh.yaw;
                        p.previous_pitch = fresh.pitch;
                        p.stuck = fresh.stuck;
                        p.left_owner = fresh.left_owner;
                        p.no_gravity = fresh.no_gravity;
                        p.on_ground = fresh.on_ground;
                        if !p.on_ground {
                            p.support = Default::default();
                        }
                        p.air_supply = fresh.air_supply;
                        if adopt_owner {
                            p.owner = fresh.owner;
                            p.guest = fresh.guest;
                            p.owner_vehicle = fresh.owner_vehicle;
                            p.owner_uuid = fresh.owner_uuid;
                        }
                        p.needs_sync = true;
                        // `Projectile.readAdditionalSaveData`'s `can_break`
                        // (on the projectile itself, not the arrow state).
                        p.can_break = fresh.can_break.clone();
                        if let (Some(a), Some(fa)) = (p.arrow.as_mut(), fresh.arrow.as_deref()) {
                            // `AbstractArrow.readAdditionalSaveData` (+ the
                            // spectral `Duration`): every saved arrow field.
                            // The unsaved state (fluids, first tick, pierced
                            // lists, `inGroundTime`, pending events) stays.
                            a.in_ground = fa.in_ground;
                            a.life = fa.life;
                            a.shake = fa.shake;
                            a.last_state = last_state;
                            a.pickup = fa.pickup;
                            // The resident class, never the compound's `id`
                            // (see `was_spectral` above); only a spectral
                            // arrow adopts the decoded glow `Duration`.
                            a.spectral = was_spectral;
                            if was_spectral {
                                a.spectral_duration = fa.spectral_duration;
                            }
                            a.pickup_item = fa.pickup_item.clone();
                            a.fired_from_weapon = fa.fired_from_weapon.clone();
                            a.crossbow_hit_sound = fa.crossbow_hit_sound;
                            a.pierce = fa.pierce;
                            a.fire_ticks = fa.fire_ticks;
                            a.fall_distance = fa.fall_distance;
                            a.has_been_shot = fa.has_been_shot;
                        }
                    });
                } else {
                    self.clean_saved_stack(&mut tag, "Item");
                    self.creatures.projectiles.update(index, |p| {
                        if let Some(pos) = entity_nbt::position(&tag) {
                            p.position = pos;
                            p.previous = pos;
                        }
                        p.velocity = entity_nbt::loaded_motion(&tag);
                        let [yaw, pitch] = entity_nbt::rotation(&tag);
                        p.yaw = yaw;
                        p.pitch = pitch;
                        p.no_gravity = entity_nbt::flag(&tag, "NoGravity");
                        p.on_ground = entity_nbt::flag(&tag, "OnGround");
                        if !p.on_ground {
                            p.support = Default::default();
                        }
                        // `Projectile.readAdditionalSaveData`'s can_break
                        // (`orElse(null)` when absent/invalid): the
                        // predicate lives on the projectile, and the save
                        // writes only it, so a `/data` edit here must adopt
                        // it (including clearing it) for every kind.
                        p.can_break = tag
                            .get("can_break")
                            .and_then(horizon_client::projectiles::can_break_predicate);
                    });
                }
                // Entity.load reads portalCooldown and leaves the portal
                // process as it is; the read path writes the live value back.
                if let Some(portal) = self.portals.level.entities.get_mut(&id) {
                    portal.cooldown = tag
                        .get("PortalCooldown")
                        .and_then(horizon_client::nbt_path::int_value)
                        .unwrap_or(0);
                } else {
                    self.restore_portal_cooldown(id, &tag);
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Cloud(id) => {
                let uuid = self.uuid_for(id);
                if !self.merge_potion_cloud_nbt(id, &tag) {
                    return Err(stale());
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            _ => return Err(stale()),
        }
        if let Target::Mob(id)
        | Target::Item(id)
        | Target::Stand(id)
        | Target::Frame(id)
        | Target::Painting(id)
        | Target::Boat(id)
        | Target::Cart(id)
        | Target::Tnt(id)
        | Target::Orb(id)
        | Target::Cushion(id)
        | Target::Trident(id)
        | Target::Rocket(id)
        | Target::Cloud(id)
        | Target::Other(id)
        | Target::Fangs(id)
        | Target::Projectile(id) = t
        {
            // Entity.load: only the kinds whose data reads overlay the live
            // counter, so an unrelated merge writes back what it just read.
            if matches!(
                t,
                Target::Mob(_)
                    | Target::Item(_)
                    | Target::Stand(_)
                    | Target::Boat(_)
                    | Target::Cart(_)
                    | Target::Rocket(_)
                    | Target::Trident(_)
            ) {
                self.restore_portal_cooldown(id, &tag);
            }
            self.persist.raw.insert(id, tag);
            // `Entity.load` on a text display resolves its text
            // (`TextDisplay.readAdditionalSaveData`), whichever path loaded
            // it: a `/data merge`/`modify entity` lands here too, so the
            // merged display's new text resolves against itself now, as a
            // summoned or chunk-loaded one's does.
            if let Target::Other(_) = t {
                let kind = self
                    .others
                    .iter()
                    .find(|o| o.id == id)
                    .map(|o| o.kind.clone());
                if let Some(kind) = kind {
                    self.resolve_loaded_text_display(id, &kind);
                }
            }
        }
        Ok(())
    }
    /// The block entity part of `BlockInput.place`: load the block entity
    /// from the argument's tag (read; `load_block_entity_nbt` reads SNBT); true when its saved data changed.
    pub(in crate::game) fn load_block_entity_tag(
        &mut self,
        pos: [i32; 3],
        mut tag: horizon_core::nbt::Tag,
    ) -> bool {
        self.normalize_command_block_data(pos, &mut tag);
        if self.pot_data(pos).is_some() {
            return self.set_pot_data(pos, &tag).unwrap_or(false);
        }
        if let Some(changed) = self.load_comparator_output(pos, &tag) {
            let changed = changed.unwrap_or(false);
            if changed {
                self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
            }
            return changed;
        }
        let key = (pos[0], pos[1], pos[2]);
        let was_auto = self.command_block_auto(key);
        let Some(e) = self.world.block_entities.get(&key) else {
            return false;
        };
        let name = self.data_block_name(pos);
        let before = horizon_client::save::block_entity_encode::encode(key, e, &name);
        if let Tag::Compound(c) = &mut tag {
            for k in ["id", "x", "y", "z"] {
                if let Some(v) = before.get(k) {
                    c.insert(k.into(), v.clone());
                }
            }
        }
        let Some((_, mut new)) = self.decode_block_entity_at(key, &tag) else {
            return false;
        };
        self.resolve_loaded_sign(pos, &mut new);
        let rolled = self.take_loot_table(key, &tag, &mut new);
        let after = horizon_client::save::block_entity_encode::encode(key, &new, &name);
        let metadata_changed = self.world.set_block_entity_metadata(key, &tag);
        let name_changed = self.load_block_name(key, &new, &tag);
        let cooldown_changed = if name == "minecraft:hopper" {
            let state = super::super::machines::HopperState::load(&tag);
            let changed = self
                .hoppers
                .get(&self.world.block_entities.stored(key))
                .map_or(-1, |s| s.cooldown)
                != state.cooldown;
            self.hoppers
                .insert(self.world.block_entities.stored(key), state);
            changed
        } else {
            false
        };
        let structure_mode = match &new {
            BlockEntity::StructureBlock(b) => Some(b.mode.serialized_name()),
            _ => None,
        };
        if let Some(mode) = structure_mode {
            // `StructureBlockEntity.loadAdditional` calls `updateBlockState()`
            // unconditionally, even when the serialized entity tag is unchanged.
            // State-only sync does not flip `/setblock` into reporting a change.
            self.set_mode_property(key, "minecraft:structure_block", mode);
        }
        if after == before && !rolled && !metadata_changed && !name_changed && !cooldown_changed {
            return false;
        }
        self.world.block_entities.insert(key, new);
        self.update_spawner_display(key);
        self.command_block_loaded(key, was_auto);
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
        true
    }
    fn normalize_command_block_components(&self, pos: [i32; 3], tag: &mut Tag) {
        let key = (pos[0], pos[1], pos[2]);
        if tag.get("components").is_some()
            && !matches!(
                self.world.block_entities.get(&key),
                Some(BlockEntity::Mod(_))
            )
        {
            save::normalize_block_entity_components(tag, &self.ui.registries);
        }
    }
    /// `BlockEntity.loadWithComponents` reads only the fields supported by
    /// the live block entity, regardless of the id supplied by the command.
    fn normalize_command_block_data(&self, pos: [i32; 3], tag: &mut Tag) {
        let key = (pos[0], pos[1], pos[2]);
        if let Some(entity) = self.world.block_entities.get(&key)
            && !matches!(entity, BlockEntity::Mod(_))
            && (tag.get("CustomName").is_some() || tag.get("lock").is_some())
        {
            let state = self.world.block(pos[0], pos[1], pos[2]);
            let name = &self.res.facts().get(state).name;
            let id = save::block_entity_id(entity, name);
            horizon_client::block_entity_item::filter_name_and_lock(id, tag);
        }
        self.normalize_command_block_components(pos, tag);
    }
    pub(in crate::game) fn data_block_name(&self, p: [i32; 3]) -> String {
        let state = self.world.block(p[0], p[1], p[2]);
        self.pack
            .assets
            .registry
            .state(state)
            .map_or_else(|| "minecraft:air".into(), |s| s.name.to_string())
    }
    fn raw_mut(&mut self, t: Target) -> Option<&mut Tag> {
        match t {
            Target::Player => Some(self.level.player_extra.get_or_insert_with(empty)),
            Target::Guest(conn) => self
                .lan
                .as_mut()?
                .hub
                .guests
                .saved_data_mut(conn)
                .map(|saved| saved.get_or_insert_with(empty)),
            Target::Mob(id)
            | Target::Item(id)
            | Target::Stand(id)
            | Target::Frame(id)
            | Target::Painting(id)
            | Target::Boat(id)
            | Target::Cart(id)
            // `tags_of` reads a primed TNT's compound; without this arm
            // `/tag` wrote nothing and still reported success.
            | Target::Tnt(id)
            | Target::Cushion(id)
            | Target::Orb(id)
            | Target::Projectile(id)
            | Target::Crystal(id)
            | Target::Dragon(id)
            | Target::Other(id)
            | Target::Fangs(id)
            | Target::Cloud(id) => Some(self.persist.raw.entry(id).or_insert_with(empty)),
            // `tags_of` reads these two from the same map and a falling
            // block from its saved compound; without these arms `/tag`
            // wrote nothing and still reported success.
            Target::Rocket(id) | Target::Trident(id) => {
                Some(self.persist.raw.entry(id).or_insert_with(empty))
            }
            _ => None,
        }
    }
    /// Writes `t`'s `Tags`; false when its kind keeps no saved compound to
    /// write them to.
    pub(in crate::game) fn set_entity_tags(&mut self, t: Target, tags: &[String]) -> bool {
        if let Target::Falling(id) = t {
            let uuid = self.uuid_for(id);
            let Some(i) = self.falling.iter().position(|f| f.id == id) else {
                return false;
            };
            self.falling.update(i, |f| {
                let raw = &mut f.saved.get_or_insert_with(|| Box::new((uuid, empty()))).1;
                // `Entity.entityTags` is a HashSet, saved in its iteration order.
                let list = tags.iter().map(|s| Tag::String(s.as_str().into()));
                let list = horizon_client::fastutil_order::hash_set_order(list, Tag::string_hash);
                set_key(raw, "Tags", Tag::List(list));
            });
            return true;
        }
        if let Target::Spawner(id) = t {
            let Some(i) = self.ominous_spawners.iter().position(|s| s.id == id) else {
                return false;
            };
            self.ominous_spawners.update(i, |spawner| {
                let raw = &mut **spawner.raw.get_or_insert_with(|| Box::new(empty()));
                if tags.is_empty() {
                    if let Tag::Compound(map) = raw {
                        map.remove(&"Tags".into());
                    }
                } else {
                    // `Entity.entityTags` is a HashSet, saved in its iteration order.
                    let list = tags.iter().map(|s| Tag::String(s.as_str().into()));
                    let list =
                        horizon_client::fastutil_order::hash_set_order(list, Tag::string_hash);
                    set_key(raw, "Tags", Tag::List(list));
                }
            });
            return true;
        }
        let Some(raw) = self.raw_mut(t) else {
            return false;
        };
        // `Entity.saveWithoutId` writes `Tags` only for a nonempty live set:
        // removing the last tag leaves no key.
        if tags.is_empty() {
            if let Tag::Compound(map) = raw {
                map.remove(&"Tags".into());
            }
            return true;
        }
        // `Entity.entityTags` is a HashSet, saved in its iteration order.
        let list = tags.iter().map(|s| Tag::String(s.as_str().into()));
        let list = horizon_client::fastutil_order::hash_set_order(list, Tag::string_hash);
        set_key(raw, "Tags", Tag::List(list));
        true
    }

    /// Load the comparator's live output and stored component map. The outer
    /// option identifies comparators and the inner one reports whether loading
    /// succeeded and changed the saved data.
    pub(in crate::game) fn load_comparator_output(
        &mut self,
        p: [i32; 3],
        tag: &Tag,
    ) -> Option<Option<bool>> {
        let mut input = self.comparator_data(p)?;
        let before = input.clone();
        for field in ["OutputSignal", "components"] {
            if let Some(value) = tag.get(field) {
                set_key(&mut input, field, value.clone());
            } else if let Tag::Compound(map) = &mut input {
                map.remove(&field.into());
            }
        }
        let Some(mut normalized) = horizon_client::block_entity_nbt::canonical(&input) else {
            return Some(None);
        };
        if let Some(Tag::Int(value)) = normalized.get("OutputSignal") {
            let pos = horizon_core::position::BlockPos::new(p[0], p[1], p[2]);
            self.block_ticks.comparator_outputs.insert(pos, *value);
        }
        if let Tag::Compound(map) = &mut normalized {
            map.remove(&"keepPacked".into());
        }
        let changed = normalized != before;
        if normalized.get("components") != before.get("components") {
            super::super::spill::put_saved_entity(&mut self.world, p, normalized);
        }
        Some(Some(changed))
    }

    /// `ComparatorBlockEntity.saveAdditional`: the circuit holds the live
    /// output, and the chunk's saved block entity holds its explicit components.
    pub(in crate::game) fn comparator_data(&self, p: [i32; 3]) -> Option<Tag> {
        if self.data_block_name(p) != "minecraft:comparator" {
            return None;
        }
        let pos = horizon_core::position::BlockPos::new(p[0], p[1], p[2]);
        let saved = self
            .world
            .chunks
            .get(&(p[0] >> 4, p[2] >> 4))
            .and_then(|chunk| chunk.saved.as_deref())
            .and_then(|saved| {
                saved.block_entities.iter().find(|t| {
                    [t.get("x"), t.get("y"), t.get("z")]
                        .map(|v| save::number(v).unwrap_or(0) as i32)
                        == p
                        && save::text(t.get("id")).as_deref() == Some("minecraft:comparator")
                })
            });
        let output = self
            .block_ticks
            .comparator_outputs
            .get(&pos)
            .copied()
            .or_else(|| {
                let tag = horizon_client::block_entity_nbt::canonical(saved?)?;
                horizon_client::nbt_path::int_value(tag.get("OutputSignal")?)
            })
            .unwrap_or(0);
        let components = saved
            .and_then(|tag| tag.get("components"))
            .filter(|tag| matches!(tag, Tag::Compound(_)))
            .cloned()
            .unwrap_or_else(empty);
        Some(Tag::compound([
            ("id", Tag::String("minecraft:comparator".into())),
            ("x", Tag::Int(p[0])),
            ("y", Tag::Int(p[1])),
            ("z", Tag::Int(p[2])),
            ("components", components),
            ("OutputSignal", Tag::Int(output)),
        ]))
    }

    // ---- accessors -----------------------------------------------------

    /// The `role`th provider of the command (`entity`, `block` or `storage`).
    pub(in crate::game) fn data_ref(&mut self, ctx: &Context, role: usize) -> R<DataRef> {
        let prefix = if role == 0 { "target" } else { "source" };
        self.data_ref_named(ctx, role, prefix, false)
    }
    /// `PistonMovingBlockEntity.saveAdditional`, with full command metadata.
    fn moving_piston_data(&self, p: [i32; 3]) -> Option<Tag> {
        let pos = horizon_core::position::BlockPos::new(p[0], p[1], p[2]);
        let (_, piston) = self
            .block_ticks
            .moving_pistons
            .iter()
            .find(|(at, _)| *at == pos)?;
        let mut tag = self.moving_piston_to_nbt(pos, piston);
        // BlockEntity.saveWithoutMetadata includes the component map.
        set_key(&mut tag, "components", empty());
        Some(tag)
    }
    pub(in crate::game) fn data_ref_named(
        &mut self,
        ctx: &Context,
        role: usize,
        prefix: &str,
        defer_block_invalid: bool,
    ) -> R<DataRef> {
        let kind = ctx
            .literals
            .iter()
            .filter(|l| matches!(l.as_str(), "entity" | "block" | "storage"))
            .nth(role)
            .cloned()
            .unwrap_or_default();
        match kind.as_str() {
            "entity" => {
                let Some(Arg::Entity(sel)) = ctx.get(prefix).cloned() else {
                    return Err(err("argument.entity.notfound.entity", &[]));
                };
                let found = self.select(&sel);
                found
                    .first()
                    .map(|t| DataRef::Entity(*t))
                    .ok_or_else(|| err("argument.entity.notfound.entity", &[]))
            }
            "block" => {
                let p = self.block_pos_arg(ctx, &format!("{prefix}Pos"))?;
                if !defer_block_invalid
                    && !self.world.block_entities.contains_key(&(p[0], p[1], p[2]))
                    && self.comparator_data(p).is_none()
                    && self.pot_data(p).is_none()
                    && self.moving_piston_data(p).is_none()
                {
                    return Err(err("commands.data.block.invalid", &[]));
                }
                Ok(DataRef::Block(p))
            }
            _ => match ctx.get(prefix) {
                Some(Arg::Resource(id)) => Ok(DataRef::Storage(id.clone())),
                _ => Err(err("command.failed", &[])),
            },
        }
    }
    /// Resolve only riders with a custom field in the final command tree.
    /// The level index can briefly name two owners during a replacement, or
    /// miss objects retained outside the level. In those cases use the links.
    fn indexed_rider_data(&self, tree: &Tag) -> Option<entity_nbt::EntityData> {
        let mut custom = entity_nbt::EntityData::default();
        let mut table = self.resident_entities.table.try_borrow_mut().ok()?;
        let mut riders: Vec<_> = entity_nbt::riders(tree).collect();
        while let Some(rider) = riders.pop() {
            riders.extend(entity_nbt::riders(rider));
            if rider.get("data").is_none() {
                continue;
            }
            let uuid = entity_nbt::uuid(rider)?;
            let id = table.level_uuid_candidate(self.dim.key(), uuid, None)?;
            if table
                .level_uuid_candidate(self.dim.key(), uuid, Some(id))
                .is_some()
                || self.persist.uuid_of(id.get()) != Some(uuid)
            {
                return None;
            }
            if let Some(payload) = self.persist.custom.get(&id.get()) {
                custom.insert(Some(uuid), payload.clone());
            }
        }
        Some(custom)
    }

    /// `EntityDataAccessor.getData` reads the live record in its owning level.
    /// Off-level riders can share a UUID with a different resident.
    fn saved_command_entity(&self, tag: Tag, id: u32) -> SavedTag {
        let mut custom = if self.persist.custom.is_empty() || tag.get("Passengers").is_none() {
            entity_nbt::EntityData::default()
        } else if self.persist.off_level.is_empty()
            && let Some(indexed) = self.indexed_rider_data(&tag)
        {
            indexed
        } else {
            let mut custom = entity_nbt::EntityData::default();
            for rider in self.passenger_tree(id).into_iter().skip(1) {
                if let Some(payload) = self.persist.custom.get(&rider)
                    && let Some(uuid) = self.persist.uuid_of(rider)
                {
                    custom.insert(Some(uuid), payload.clone());
                }
            }
            custom
        };
        if let Some(payload) = self.persist.custom.get(&id) {
            custom.insert(entity_nbt::uuid(&tag), payload.clone());
        }
        entity_nbt::command_entity_tag(tag, &custom)
    }

    /// `EntityDataAccessor.getData` as a source of `DataCommands.manipulateData`.
    /// Resolve custom data before switching back to the target's level.
    pub(super) fn saved_data_of(&mut self, r: &DataRef) -> R<SavedTag> {
        if let DataRef::Storage(id) = r {
            return Ok(self.score.storage.get_saved(id));
        }
        if let DataRef::Entity(t) = r
            && let Some(id) = super::targets::non_player_entity_id(*t)
        {
            return self
                .in_read_target_level(*t, |game| {
                    let tag = game.command_target_nbt_here(*t)?;
                    Some(game.saved_command_entity(tag, id as u32))
                })
                .flatten()
                .ok_or_else(|| err("argument.entity.notfound.entity", &[]));
        }
        self.data_of(r).map(SavedTag::from_value)
    }

    pub(super) fn set_saved_data_of(&mut self, r: &DataRef, value: SavedTag) -> R<()> {
        if let DataRef::Storage(id) = r {
            self.score.storage.set_saved(id, value);
            return Ok(());
        }
        let data = value.get(&"data".into());
        self.set_data_of(r, value.into_value())?;
        if let DataRef::Entity(t) = r
            && let Some(id) = super::targets::non_player_entity_id(*t)
        {
            let id = id as u32;
            self.persist.custom.remove(&id);
            if let Some(data) = data
                && matches!(data.value(),Tag::Compound(fields) if !fields.is_empty())
                && self.custom_data_source(id).and_then(|tag| tag.get("data")) == Some(data.value())
            {
                self.persist
                    .custom
                    .insert(id, std::sync::Arc::new(data.through_codec()));
            }
        }
        Ok(())
    }

    pub(in crate::game) fn data_of(&mut self, r: &DataRef) -> R<Tag> {
        match r {
            // EntityDataAccessor.getData: Entity.saveWithoutId.
            DataRef::Entity(t) => self
                .entity_tag_to_compare(*t)
                .ok_or_else(|| err("argument.entity.notfound.entity", &[])),
            DataRef::Block(p) => self
                .block_entity_nbt(*p)
                .ok_or_else(|| err("commands.data.block.invalid", &[])),
            DataRef::Storage(id) => Ok(self.score.storage.get(id)),
        }
    }
    /// `BlockEntity.saveWithFullMetadata` of the block entity at `p`: no
    /// chunk-only keepPacked, and the lock and custom name the model does
    /// not hold. `None` where there is no block entity.
    pub(in crate::game) fn block_entity_nbt(&self, p: [i32; 3]) -> Option<Tag> {
        // A live moving piston is the level's block entity there (#9617).
        if let Some(tag) = self.moving_piston_data(p) {
            return Some(tag);
        }
        if let Some(tag) = self.comparator_data(p).or_else(|| self.pot_data(p)) {
            return Some(tag);
        }
        let key = (p[0], p[1], p[2]);
        let name = self.data_block_name(p);
        let e = self.world.block_entities.get(&key)?;
        // These stay stored until their own tick notices the block is gone;
        // vanilla removes them with the block.
        if matches!(e, BlockEntity::Sculk(_) | BlockEntity::CreakingHeart(_)) && !e.fits(&name) {
            return None;
        }
        let mut tag = save::block_entity_data(key, e, &name, self.world.block_lock(key));
        save::write_stored_block_entity_components(
            &mut tag,
            e,
            self.world.block_entity_source(key),
        );
        if name == "minecraft:hopper" {
            set_key(
                &mut tag,
                "TransferCooldown",
                Tag::Int(self.hopper_cooldown(key)),
            );
        }
        if let (Some(custom), Tag::Compound(map)) = (self.world.block_name(key), &mut tag) {
            map.entry("CustomName".into())
                .or_insert_with(|| custom.clone());
        }
        Self::write_pending_loot(&self.world, key, &name, &mut tag);
        Some(tag)
    }
    /// `DataAccessor.setData` for both /data and /execute store.
    pub(in crate::game) fn set_data_of(&mut self, r: &DataRef, mut tag: Tag) -> R<()> {
        match r {
            DataRef::Entity(t) => {
                // EntityDataAccessor.setData closes one ProblemReporter.ScopedCollector
                // after the load. Rejected player writes never reach that collector.
                let errors = if t.is_player() || !log::log_enabled!(log::Level::Warn) {
                    Vec::new()
                } else {
                    entity_data_errors(&tag)
                };
                self.apply_entity_nbt(*t, tag)?;
                if !errors.is_empty()
                    && let Some(id) = super::targets::non_player_entity_id(*t)
                {
                    let separator = if errors.len() == 1 { " " } else { "\n  " };
                    log::warn!(
                        "Serialization errors:\n{}/{id}:{separator}{}",
                        self.target_type(*t),
                        errors.join("\n  ")
                    );
                }
                Ok(())
            }
            DataRef::Block(p) => {
                self.normalize_command_block_data(*p, &mut tag);
                // This view is read-only: never decode a live piston into a
                // second, detached entry in world.block_entities.
                if self.moving_piston_data(*p).is_some() {
                    return Err(err("commands.data.block.invalid", &[]));
                }
                if self.set_pot_data(*p, &tag).is_some() {
                    return Ok(());
                }
                let key = (p[0], p[1], p[2]);
                if let Some(changed) = self.load_comparator_output(*p, &tag) {
                    changed.ok_or_else(|| err("commands.data.block.invalid", &[]))?;
                    self.mark_block_entity_updated(key);
                    return Ok(());
                }
                if let Some((_, mut new)) = self.decode_block_entity_at(key, &tag) {
                    // `BlockDataAccessor` captures the block state before the load:
                    // its `sendBlockUpdated(pos, old, old, 3)` after loading re-sends
                    // that state, even when the load changed a property (a structure
                    // block's mode) under it.
                    let before = self.world.block(p[0], p[1], p[2]);
                    let was_auto = self.command_block_auto(key);
                    if self.data_block_name(*p) == "minecraft:hopper" {
                        self.hoppers.insert(
                            self.world.block_entities.stored(key),
                            super::super::machines::HopperState::load(&tag),
                        );
                    }
                    self.resolve_loaded_sign(*p, &mut new);
                    self.take_loot_table(key, &tag, &mut new);
                    self.load_block_name(key, &new, &tag);
                    let structure_mode = match &new {
                        BlockEntity::StructureBlock(b) => Some(b.mode.serialized_name()),
                        _ => None,
                    };
                    if let (Some(BlockEntity::Mod(current)), BlockEntity::Mod(loaded)) =
                        (self.world.block_entities.get_mut(&key), &mut new)
                        && current.id() == loaded.id()
                    {
                        // BlockDataAccessor.setData loads the existing entity.
                        // Replace its saved fields, preserving runtime data and
                        // identity; DerefMut still invalidates content caches.
                        current.nbt = std::mem::take(&mut loaded.nbt);
                        current.items = std::mem::take(&mut loaded.items);
                    } else {
                        self.world.block_entities.insert(key, new);
                    }
                    if let Some(mode) = structure_mode {
                        // `StructureBlockEntity.loadAdditional` calls `updateBlockState()`.
                        self.set_mode_property(key, "minecraft:structure_block", mode);
                    }
                    self.world.set_block_entity_metadata(key, &tag);
                    self.update_spawner_display(key);
                    self.command_block_loaded(key, was_auto);
                    // BlockDataAccessor.setData: setChanged and sendBlockUpdated(3),
                    // even when the block state itself stays the same.
                    self.mark_block_entity_updated(key);
                    // The immediate update re-sends the state captured before the load,
                    // as `sendBlockUpdated(old, old)` does — packet only: the hub sends
                    // `before` for this position while the world keeps the loaded state
                    // (and the loaded entity's mode). Writing `before` back into the
                    // world would revert the authoritative state and fire neighbour
                    // side effects vanilla's packet-only resend does not.
                    self.world.block_packet_states.insert(key, before);
                }
                Ok(())
            }
            DataRef::Storage(id) => {
                self.score.storage.set(id, tag);
                Ok(())
            }
        }
    }
    /// `BlockEntity.loadWithComponents` for the block entity at `key` from its full saved
    /// `tag` (id and position included): false when the tag doesn't decode.
    pub(in crate::game) fn load_block_entity_data(
        &mut self,
        key: (i32, i32, i32),
        tag: &Tag,
    ) -> bool {
        let mut normalized;
        let tag = if ["components", "CustomName", "lock"]
            .iter()
            .any(|key| tag.get(key).is_some())
        {
            normalized = tag.clone();
            self.normalize_command_block_data([key.0, key.1, key.2], &mut normalized);
            &normalized
        } else {
            tag
        };
        let state = self.world.block(key.0, key.1, key.2);
        let name = &self.res.facts().get(state).name;
        let Some((_, mut new)) = save::decode_block_entity_for_block(tag, name) else {
            return false;
        };
        new.clean_stacks(&self.items().component_defaults);
        self.resolve_loaded_sign([key.0, key.1, key.2], &mut new);
        self.take_loot_table(key, tag, &mut new);
        self.load_block_name(key, &new, tag);
        self.world.block_entities.insert(key, new);
        self.world.set_block_entity_metadata(key, tag);
        self.update_spawner_display(key);
        true
    }
    /// What `BlockDataAccessor.setData` tells the world after a load: `setChanged` and
    /// `sendBlockUpdated(3)`, even when the block state stays the same.
    pub(in crate::game) fn block_entity_updated(&mut self, key: (i32, i32, i32)) {
        use horizon_client::block_entity_types::{WATER_CAULDRON, type_for};
        if type_for(WATER_CAULDRON).is_some()
            && self
                .res
                .facts()
                .get(self.world.block(key.0, key.1, key.2))
                .name
                .as_ref()
                == WATER_CAULDRON
        {
            self.after_commit_here(super::super::transactions::After::CauldronData(key));
            return;
        }
        self.mark_block_entity_updated(key);
        let state = self.world.block(key.0, key.1, key.2);
        // Redraw what shows the block entity (signs, banners).
        let _ = self.world.set(key.0, key.1, key.2, state);
    }
    fn data_name(&self, r: &DataRef) -> Text {
        match r {
            DataRef::Entity(t) => self.target_name(*t),
            DataRef::Block(p) => Text::literal(format!("{}, {}, {}", p[0], p[1], p[2])),
            DataRef::Storage(id) => Text::literal(id.clone()),
        }
    }
    pub(super) fn modified_text(&self, r: &DataRef) -> Text {
        match r {
            DataRef::Entity(_) => {
                Text::translate("commands.data.entity.modified", &[self.data_name(r)])
            }
            DataRef::Block(p) => Text::translate(
                "commands.data.block.modified",
                &[
                    Text::literal(p[0].to_string()),
                    Text::literal(p[1].to_string()),
                    Text::literal(p[2].to_string()),
                ],
            ),
            DataRef::Storage(id) => Text::translate(
                "commands.data.storage.modified",
                &[Text::literal(id.clone())],
            ),
        }
    }
    /// `EntityDataAccessor.getPrintSuccess` uses the selected live table for
    /// a non-player entity, even if the path descends into a rider.
    pub(super) fn query_text(
        &self,
        r: &DataRef,
        data: &Tag,
        path: Option<&NbtPath>,
        order: Option<&SavedOrder>,
    ) -> Text {
        // Only block entities use the piston and metadata writer orders.
        // Storage has the table of the selected value, including nested lists.
        let root = path.is_none_or(|p| p.is_field_path(&[]));
        let piston = if let DataRef::Block(p) = r
            && self.moving_piston_data(*p).is_some()
        {
            match path {
                _ if root => Some(snbt::PistonPart::Entity),
                Some(p) if p.is_field_path(&["blockState"]) => Some(snbt::PistonPart::State),
                Some(p) if p.is_field_path(&["blockState", "properties"]) => {
                    Some(snbt::PistonPart::Properties)
                }
                _ => None,
            }
        } else if matches!(r, DataRef::Block(_)) && root {
            Some(snbt::PistonPart::BlockEntity)
        } else {
            None
        };
        let pretty = if let Some(order) = order {
            snbt::pretty_saved(data, order)
        } else if let DataRef::Storage(id) = r
            && let Some(pretty) = self.score.storage.pretty(id, path, data)
        {
            pretty
        } else {
            piston.map_or_else(|| snbt::pretty(data), |p| snbt::pretty_piston(data, p))
        };
        match r {
            DataRef::Entity(_) => {
                Text::translate("commands.data.entity.query", &[self.data_name(r), pretty])
            }
            DataRef::Block(p) => Text::translate(
                "commands.data.block.query",
                &[
                    Text::literal(p[0].to_string()),
                    Text::literal(p[1].to_string()),
                    Text::literal(p[2].to_string()),
                    pretty,
                ],
            ),
            DataRef::Storage(id) => Text::translate(
                "commands.data.storage.query",
                &[Text::literal(id.clone()), pretty],
            ),
        }
    }
    pub(super) fn get_text(&self, r: &DataRef, path: &NbtPath, scale: f64, value: i32) -> Text {
        let p = Text::literal(path.as_str());
        let (s, v) = (
            data_cmd::scale_text(scale),
            Text::literal(value.to_string()),
        );
        match r {
            DataRef::Entity(_) => {
                Text::translate("commands.data.entity.get", &[p, self.data_name(r), s, v])
            }
            DataRef::Block(b) => Text::translate(
                "commands.data.block.get",
                &[
                    p,
                    Text::literal(b[0].to_string()),
                    Text::literal(b[1].to_string()),
                    Text::literal(b[2].to_string()),
                    s,
                    v,
                ],
            ),
            DataRef::Storage(id) => Text::translate(
                "commands.data.storage.get",
                &[p, Text::literal(id.clone()), s, v],
            ),
        }
    }

    // ---- /data -----------------------------------------------------------

    pub(super) fn path_arg(&self, ctx: &Context, name: &str) -> R<NbtPath> {
        let Some(Arg::Str(text)) = ctx.get(name) else {
            return Err(err("command.failed", &[]));
        };
        NbtPath::parse(text).map_err(path_error)
    }
    pub(super) fn cmd_data(&mut self, id: &str, ctx: &Context) -> R<i32> {
        // DataCommands.manipulateData builds the source tags before
        // target.getData(), so a modify target's missing block entity is
        // only reported once the source has been read.
        let target = if id == "data.modify" {
            self.data_ref_named(ctx, 0, "target", true)?
        } else {
            self.data_ref(ctx, 0)?
        };
        // An entity in another level is read and written in the level that
        // holds it.
        if let DataRef::Entity(t) = &target {
            let t = *t;
            let target = target.clone();
            return match self.in_read_target_level(t, |g| g.cmd_data_in(id, ctx, target)) {
                Some(r) => r,
                None => Err(err("argument.entity.notfound.entity", &[])),
            };
        }
        self.cmd_data_in(id, ctx, target)
    }
    /// `DataCommands.mergeData`: literal values keep the modern argument
    /// parser's decoded Tag contract through execution.
    fn cmd_data_in(&mut self, id: &str, ctx: &Context, target: DataRef) -> R<i32> {
        horizon_gameplay::commands::data::data_in(&mut DataTarget { game: self, target }, id, ctx)
    }
    /// A message sent without the feedback gamerule check (`sendSuccess(.., false)`).
    pub(super) fn system_feedback(&mut self, message: Text) {
        self.feedback(message);
    }
    /// `DataCommands.manipulateData`: literal sources use the same SNBT
    /// decode contract as command admission; stored sources are unchanged.
    pub(super) fn cmd_data_modify(&mut self, ctx: &Context, target: DataRef) -> R<i32> {
        horizon_gameplay::commands::data::data_modify(&mut DataTarget { game: self, target }, ctx)
    }

    // ---- /tag ------------------------------------------------------------

    pub(super) fn cmd_tag(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let mut host = TagTargets {
            game: self,
            targets: Vec::new(),
        };
        horizon_gameplay::commands::tag::tag(&mut host, id, ctx)
    }

    // ---- /summon ---------------------------------------------------------

    /// Spawn an entity from its compound (`EntityType.loadEntityRecursive`);
    /// returns what was created.
    pub(in crate::game) fn spawn_entity_from_nbt(&mut self, tag: Tag) -> Option<Target> {
        self.spawn_ordered_entity(tag, entity_nbt::EntityData::default())
    }
    pub(in crate::game) fn spawn_ordered_entity(
        &mut self,
        tag: Tag,
        data: entity_nbt::EntityData,
    ) -> Option<Target> {
        let key = {
            let p = entity_nbt::position(&tag)?;
            ((p.x.floor() as i32) >> 4, (p.z.floor() as i32) >> 4)
        };
        // Only this stack spawns now: the entities of chunks that finished
        // loading wait for the level's entity tick, as in vanilla
        // (PersistentEntitySectionManager.processPendingLoads), and must not
        // take the ids counted as this stack's.
        let mut waiting = std::mem::take(&mut self.world.loaded_entities);
        let before = self.next_entity;
        let mut tag = tag;
        crate::game::persist::mark_fresh(&mut tag);
        self.world.loaded_entities.push((
            key,
            vec![horizon_client::world::PendingEntity::with_data(tag, data)],
        ));
        self.spawn_loaded_entities();
        waiting.append(&mut self.world.loaded_entities);
        self.world.loaded_entities = waiting;
        if self.next_entity == before {
            return None;
        }
        // The root of the stack is the first entity spawned.
        let id = before + 1;
        if self
            .resident_entities
            .general
            .rows
            .iter()
            .any(|row| row.id == id)
        {
            Some(Target::General(id))
        } else if self.mobs.iter().any(|m| m.id == id) {
            Some(Target::Mob(id))
        } else if self.dropped.iter().any(|e| e.id == id) {
            Some(Target::Item(id))
        } else if self.armor_stands.iter().any(|a| a.id == id) {
            Some(Target::Stand(id))
        } else if self.item_frames.iter().any(|f| f.id == id) {
            Some(Target::Frame(id))
        } else if self.paintings.iter().any(|p| p.id == id) {
            Some(Target::Painting(id))
        } else if self.boats.iter().any(|b| b.id == id) {
            Some(Target::Boat(id))
        } else if self.carts.iter().any(|c| c.id == id) {
            Some(Target::Cart(id))
        } else if self.others.iter().any(|o| o.id == id) {
            Some(Target::Other(id))
        } else if self.tnts.iter().any(|t| t.id == id) {
            Some(Target::Tnt(id))
        } else if self.crystals.iter().any(|c| c.id == id) {
            Some(Target::Crystal(id))
        } else if self.cushions.iter().any(|c| c.id == id) {
            Some(Target::Cushion(id))
        } else if self.falling.iter().any(|f| f.id == id) {
            Some(Target::Falling(id))
        } else if self.rockets.iter().any(|r| r.id == id) {
            Some(Target::Rocket(id))
        } else if self.tridents.iter().any(|t| t.id == id) {
            Some(Target::Trident(id))
        } else if self.ominous_spawners.iter().any(|s| s.id == id) {
            Some(Target::Spawner(id))
        } else if self.creatures.projectiles.iter().any(|p| p.id == id) {
            Some(Target::Projectile(id))
        } else {
            None
        }
    }
    /// The `summon <entity> <pos> <nbt>` form.
    pub(in crate::game) fn summon_with_nbt(
        &mut self,
        kind: &str,
        pos: [f64; 3],
        nbt: &str,
    ) -> R<Option<Target>> {
        let (source, _) = horizon_core::nbt::parse_saved_snbt(nbt)
            .map_err(|e| err("argument.nbt.invalid", &[&e.to_string()]))?;
        // SummonCommand.createEntity copies the supplied tag before Entity.load.
        let mut data = entity_nbt::EntityData::default();
        let order = source.order().clone();
        let mut tag = source.into_value();
        if !matches!(tag, Tag::Compound(_)) {
            return Err(err("argument.nbt.expected.compound", &[]));
        }
        // SummonCommand.createEntity with NBT: `finalize = false`, strip worldgen marker.
        strip_finalize_tree(&mut tag);
        set_key(&mut tag, "id", Tag::String(kind.into()));
        // Turtle.readAdditionalSaveData chooses its home before SummonCommand's snapTo.
        // Preserve that load-stage default while the shared loader receives the final Pos.
        if kind == "minecraft:turtle"
            && !matches!(tag.get("home_pos"), Some(Tag::IntArray(home)) if home.len() == 3)
        {
            let home = entity_nbt::position(&tag).map_or([0; 3], |p| {
                [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
            });
            set_key(&mut tag, "home_pos", Tag::IntArray(home.to_vec()));
        }
        place_summoned(&mut tag, pos);
        if self.ui.difficulty == 0 {
            self.prune_peaceful_passengers(&mut tag, &order, &mut data);
        } else {
            data.capture_tree(&tag, &order);
        }
        // ServerLevel.tryAddFreshEntityWithPassengers: UUIDs already in the level refuse the tree.
        if self.summon_tree_uuids(&tag).into_iter().any(|u| {
            self.target_with_uuid(u).is_some_and(|t| t != Target::Player)
                // A live bolt holds its summon UUID too, though no command
                // target stands for it (`Level.getEntity(UUID)` finds it).
                || self.bolts.iter().any(|b| b.uuid == Some(u))
        }) {
            return Err(err("commands.summon.failed.uuid", &[]));
        }
        let from = self.mobs.len();
        let canceled = self.persist.joins_canceled;
        let target = self.spawn_ordered_entity(tag, data.copy_payloads());
        self.native_mobs_joined(from, false);
        // A mod kept the entity out: tryAddFreshEntityWithPassengers is false.
        if self.persist.joins_canceled != canceled
            && target.is_none_or(|t| self.target_position(t).is_none())
        {
            return Err(err("commands.summon.failed.uuid", &[]));
        }
        Ok(target)
    }
}

/// `horizon:finalize` off `tag` and off its riders:
/// only worldgen leaves it, for a structure mob the game finishes when its
/// chunk loads (`Game::load_mob`), never for a player to ask for. Taken off the
/// compounds a player's NBT arrives in: `/summon`'s argument, `/data`'s and the
/// `minecraft:entity_data` component's (`Game::apply_entity_nbt`), and
/// `native_summon`, which takes `/summon`'s argument.
pub(in crate::game) fn strip_finalize_tree(tag: &mut Tag) {
    let Tag::Compound(c) = tag else { return };
    c.remove(&"horizon:finalize".into());
    entity_nbt::for_each_rider(tag, strip_finalize_tree);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_core::geometry::Vec3;

    /// `StructureBlockEntity.loadAdditional` calls `updateBlockState()` even
    /// when the entity's serialized NBT matches what was already stored (e.g.
    /// `/setblock ... structure_block[mode=save]{mode:"LOAD"}` over a bare
    /// structure block).
    #[test]
    #[ignore = "daily"]
    fn structure_block_nbt_load_syncs_mode_property_even_when_nbt_unchanged() {
        with_game(|game| {
            let pos = [4, 64, 4];
            let key = (pos[0], pos[1], pos[2]);
            let Some(load_state) = game
                .pack
                .assets
                .registry
                .default_state("minecraft:structure_block")
            else {
                return;
            };
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.world.set(pos[0], pos[1], pos[2], load_state).unwrap();
            game.world.block_entities.insert(
                key,
                BlockEntity::StructureBlock(Box::new(
                    horizon_client::structure_block::StructureBlock::new(
                        horizon_client::structure_block::StructureMode::Load,
                    ),
                )),
            );
            game.set_mode_property(key, "minecraft:structure_block", "save");
            let before = game
                .pack
                .assets
                .registry
                .state(game.world.block(pos[0], pos[1], pos[2]))
                .and_then(|s| s.properties.get("mode").map(String::as_str));
            assert_eq!(before, Some("save"));
            // State-only correction syncs the block state back to `load`
            // without reporting a serialized entity-tag change.
            assert!(!game.load_block_entity_nbt(pos, r#"{mode:"LOAD"}"#));
            let after = game
                .pack
                .assets
                .registry
                .state(game.world.block(pos[0], pos[1], pos[2]))
                .and_then(|s| s.properties.get("mode").map(String::as_str));
            assert_eq!(after, Some("load"));
        });
    }

    /// `BlockDataAccessor.setData` captures the block state before loading the
    /// entity and re-sends that state (`sendBlockUpdated(pos, old, old, 3)`):
    /// a `/data merge` that loads a structure block's new mode into its entity
    /// leaves the authoritative (stored) block state at the loaded mode, while
    /// the immediate guest update packet still carries the pre-load state.
    #[test]
    #[ignore = "daily"]
    fn a_data_merge_keeps_the_loaded_mode_in_the_stored_state() {
        with_game(|game| {
            let pos = [4, 64, 4];
            let key = (pos[0], pos[1], pos[2]);
            let Some(state) = game
                .pack
                .assets
                .registry
                .default_state("minecraft:structure_block")
            else {
                return;
            };
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.world.set(pos[0], pos[1], pos[2], state).unwrap();
            game.world.block_entities.insert(
                key,
                BlockEntity::StructureBlock(Box::new(
                    horizon_client::structure_block::StructureBlock::new(
                        horizon_client::structure_block::StructureMode::Save,
                    ),
                )),
            );
            game.set_mode_property(key, "minecraft:structure_block", "save");
            let before = game.world.block(pos[0], pos[1], pos[2]);
            let before_mode = game
                .pack
                .assets
                .registry
                .state(before)
                .and_then(|s| s.properties.get("mode").map(String::as_str));
            assert_eq!(before_mode, Some("save"));
            // The loaded mode's state, as `StructureBlockEntity.updateBlockState`
            // writes it: the same state with mode=load.
            let loaded = {
                let registry = &game.pack.assets.registry;
                let mut wanted = registry
                    .state(before)
                    .expect("the structure block state is registered")
                    .clone();
                wanted.properties.insert("mode".into(), "load".into());
                registry.resolve(&wanted).expect("mode=load resolves")
            };
            // What `/data merge block 4 64 4 {mode:"LOAD"}` hands `setData`: the
            // entity's saved tag with the merged mode.
            let mut tag = game.block_entity_nbt(pos).expect("the entity encodes");
            if let Tag::Compound(c) = &mut tag {
                c.insert("mode".into(), Tag::String("LOAD".into()));
            }
            game.set_data_of(&DataRef::Block(pos), tag).unwrap();
            // The load wrote the new mode into the entity...
            assert!(matches!(
                game.world.block_entities.get(&key),
                Some(BlockEntity::StructureBlock(b))
                    if b.mode == horizon_client::structure_block::StructureMode::Load
            ));
            // The authoritative state is the loaded one...
            assert_eq!(game.world.block(pos[0], pos[1], pos[2]), loaded);
            let after_mode = game
                .pack
                .assets
                .registry
                .state(game.world.block(pos[0], pos[1], pos[2]))
                .and_then(|s| s.properties.get("mode").map(String::as_str));
            assert_eq!(after_mode, Some("load"));
            // ...while the immediate guest update re-sends the pre-load state, packet only.
            assert_eq!(game.world.block_packet_states.get(&key), Some(&before));
            assert_eq!(game.world.packet_block(key), before);
        });
    }

    /// `lan_guest_joined`'s placement-only pass, between a forced write and
    /// the tracker pass, must not spend the marks in either dimension.
    #[test]
    #[ignore = "daily"]
    fn guest_placement_keeps_forced_metadata_in_each_dimension() {
        use horizon_client::lan::entity::{EntityState, States};
        with_game(|game| {
            for elsewhere in [false, true] {
                game.persist.force_meta(12, 8);
                let mut parked = elsewhere.then(|| std::mem::take(&mut game.persist));
                let mut placement = States::default();
                placement.push(EntityState {
                    id: 12,
                    ..Default::default()
                });
                game.lan_entity_uuids(&mut placement);
                if let Some(ref mut saved) = parked {
                    std::mem::swap(&mut game.persist, saved);
                }
                assert_eq!(game.persist.forced_meta.get(&12), Some(&[1 << 8, 0, 0, 0]));
                let mut snapshot = States::default();
                snapshot.push(EntityState {
                    id: 12,
                    ..Default::default()
                });
                game.lan_entity_uuids(&mut snapshot);
                assert_eq!(snapshot.as_slice()[0].forced_meta, [1 << 8, 0, 0, 0]);
                game.spend_forced_meta();
                assert!(game.persist.forced_meta.is_empty());
            }
        });
    }

    /// `EntityDataAccessor.setData` keeps the entity's id and UUID: a
    /// `/data merge` that carries a different UUID does not take, and a
    /// display's load marks its start delay forced
    /// (`Display.setTransformationInterpolationDelay`).
    #[test]
    #[ignore = "daily"]
    fn merging_display_nbt_keeps_the_uuid_and_forces_the_start_delay() {
        with_game(|game| {
            let mut raw = Compound::new();
            raw.insert(
                "Pos".into(),
                Tag::List(
                    [0.5f64, 64.0, 0.5]
                        .map(|v| Tag::Double(v.to_bits()))
                        .to_vec(),
                ),
            );
            game.persist.raw.insert(12, Tag::Compound(raw));
            game.persist.uuids.insert(12, [1, 2, 3, 4]);
            game.others.push(super::super::OtherEntity {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                item_transformation: None,
                knot_check: None,
                eye: None,
                interaction: None,
                id: 12,
                kind: "minecraft:block_display".into(),
                position: Vec3::new(0.5, 64.0, 0.5),
                yaw: 0.0,
                pitch: 0.0,
            });
            let mut merge = Compound::new();
            merge.insert(
                "Pos".into(),
                Tag::List(
                    [0.5f64, 64.0, 0.5]
                        .map(|v| Tag::Double(v.to_bits()))
                        .to_vec(),
                ),
            );
            merge.insert("UUID".into(), Tag::IntArray(vec![9, 9, 9, 9]));
            merge.insert("start_interpolation".into(), Tag::Int(0));
            game.apply_entity_nbt(Target::Other(12), Tag::Compound(merge))
                .unwrap();
            assert_eq!(game.uuid_for(12), [1, 2, 3, 4]);
            assert_eq!(game.persist.forced_meta.get(&12), Some(&[1 << 8, 0, 0, 0]));
            game.spend_forced_meta();
            let ctx = horizon_command::Context {
                root: 0,
                nodes: vec![],
                args: vec![horizon_command::ParsedArg {
                    name: "nbt".into(),
                    value: horizon_command::Arg::Str("{start_interpolation:0}".into()),
                    range: (0, 23),
                }],
                command: None,
                range: (0, 23),
                child: None,
                literals: vec![],
            };
            for _ in 0..2 {
                assert_eq!(
                    game.cmd_data_in("data.merge", &ctx, DataRef::Entity(Target::Other(12)))
                        .unwrap(),
                    1
                );
                assert_eq!(game.persist.forced_meta.get(&12), Some(&[1 << 8, 0, 0, 0]));
                game.spend_forced_meta();
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn data_modify_reads_its_source_before_the_block_target() {
        with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                .unwrap();
            assert!(
                !game.run_command(
                    "data modify block 4 200 4 fz.a[0] prepend string storage fz:probe"
                )
            );
            let lines = game.ui.chat.recent_lines(4);
            assert!(
                lines.iter().any(|l| l == "Expected a value: got {}"),
                "{lines:?}"
            );
            assert!(!game.run_command("data modify block 4 200 4 fz.a set value {x:1}"));
            let lines = game.ui.chat.recent_lines(4);
            assert!(
                lines
                    .iter()
                    .any(|l| l == "The target block is not a block entity"),
                "{lines:?}"
            );
        });
    }
}

#[cfg(test)]
#[path = "data/orb_uuid_tests.rs"]
mod orb_uuid_tests;

#[cfg(test)]
mod wolf_live_anger_tests {
    use super::Target;
    use horizon_core::nbt::Tag;

    #[test]
    #[ignore = "daily"]
    fn live_wolf_anger_writes_use_the_level_clock_and_keep_bee_state() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.world.game_time = 12_345;
        // Bee's independently modeled end is the first control, before the Wolf regression.
        for (kind, health, number) in [("bee", 10.0_f32, 1), ("wolf", 8.0, 2)] {
            game.mobs.clear();
            let tag = Tag::Compound(
                [
                    (
                        "id".into(),
                        Tag::String(format!("minecraft:{kind}").as_str().into()),
                    ),
                    ("UUID".into(), Tag::IntArray(vec![316, 1, 0, number])),
                    (
                        "Pos".into(),
                        Tag::List(vec![
                            Tag::Double(10.5_f64.to_bits()),
                            Tag::Double(200.0_f64.to_bits()),
                            Tag::Double(10.5_f64.to_bits()),
                        ]),
                    ),
                    ("Health".into(), Tag::Float(health.to_bits())),
                    ("NoAI".into(), Tag::Byte(1)),
                    ("NoGravity".into(), Tag::Byte(1)),
                    ("Silent".into(), Tag::Byte(1)),
                    ("PersistenceRequired".into(), Tag::Byte(1)),
                    ("anger_end_time".into(), Tag::Long(-1)),
                ]
                .into_iter()
                .collect(),
            );
            let id = game.load_mob(tag, None).unwrap();
            let i = game.mobs.iter().position(|m| m.id == id).unwrap();
            game.mobs[i].invulnerable = 17;
            game.mobs[i].last_hurt = 2.0;
            game.mobs[i].age = 6;
            game.mobs[i].in_powder_snow = true;
            for end in [12_395, 12_395, 12_420, -1] {
                let mut tag = game.mob_tree_nbt(i);
                let Tag::Compound(fields) = &mut tag else {
                    panic!("mob compound")
                };
                fields.insert("anger_end_time".into(), Tag::Long(end));
                game.apply_entity_nbt(Target::Mob(id), tag).unwrap();
                let saved = game.mob_tree_nbt(i);
                assert_eq!(
                    saved.get("anger_end_time"),
                    Some(&Tag::Long(end)),
                    "{kind} end={end}"
                );
                assert_eq!(game.world.game_time, 12_345);
                assert_eq!(game.persist.uuids.get(&id), Some(&[316, 1, 0, number]));
                assert_eq!(game.mobs[i].health, health);
                assert!(game.mobs[i].no_ai);
                assert_eq!(
                    (
                        game.mobs[i].invulnerable,
                        game.mobs[i].last_hurt,
                        game.mobs[i].age
                    ),
                    (17, 2.0, 6)
                );
                assert!(game.mobs[i].in_powder_snow, "{kind} end={end}");
            }
        }
    }
}

#[cfg(test)]
mod boat_passenger_tree_tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;
    #[test]
    #[ignore = "daily"]
    fn actual_boat_getter_projects_runtime_children_and_existing_bookkeeping() {
        with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            // Supply the synthetic chunk before forceload's synchronous load barrier.
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            assert!(game.run_command("forceload add 0 0 15 15"));
            assert!(game.world.loaded(8, 8));
            assert!(game.run_command("setblock 8 199 8 stone"));
            assert!(game.run_command("summon oak_boat 8.5 200 8.5 {UUID:[I;7,151,1,1],NoGravity:1b,Silent:1b,CustomName:\"Hull\"}"));
            let bi = game.boats.iter().position(|b| b.position.x == 8.5).unwrap();
            let bid = game.boats[bi].id;
            let child = game
                .spawn_mob(
                    "minecraft:cow",
                    [8.5, 200.0, 8.5],
                    true,
                    crate::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let ci = game.mobs.iter().position(|m| m.id == child).unwrap();
            game.mobs[ci].no_ai = true;
            game.mobs[ci].no_gravity = true;
            assert!(
                !game.persist.raw.contains_key(&child),
                "fresh actual runtime child has no raw NBT"
            );
            assert_eq!(
                game.mobs[ci].extra.anger_end, 0,
                "unprimed constructor state"
            );
            game.ride_mount(Target::Mob(child), Target::Boat(bid))
                .unwrap();
            assert_eq!(game.mobs[ci].extra.mount, Some(bid));
            let clock = game.world.game_time;
            let chunks = game.world.chunks.len();
            let raw = game.persist.raw.get(&bid).cloned();
            assert!(raw.as_ref().unwrap().get("Passengers").is_none());
            let before = (
                game.persist.uuids.len(),
                game.persist.uuid_of(child),
                game.mobs[ci].extra.anger_end,
                game.mobs[ci].extra.angry_at,
            );
            let first = game.command_target_nbt(Target::Boat(bid)).unwrap();
            let after = (
                game.persist.uuids.len(),
                game.persist.uuid_of(child),
                game.mobs[ci].extra.anger_end,
                game.mobs[ci].extra.angry_at,
            );
            println!("parent-first bookkeeping before={before:?} after={after:?}");
            let mut failures = Vec::new();
            if after.2 != -1 {
                failures.push("first parent must use existing 0->-1 normalization".to_owned());
            }
            if after.1.is_none() || after.0 != before.0 + usize::from(before.1.is_none()) {
                failures.push("first parent must use existing UUID registration once".into());
            }
            let control = game
                .spawn_mob(
                    "minecraft:cow",
                    [12.5, 200.0, 8.5],
                    true,
                    crate::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let di = game.mobs.iter().position(|m| m.id == control).unwrap();
            game.mobs[di].no_ai = true;
            game.mobs[di].no_gravity = true;
            assert!(!game.persist.raw.contains_key(&control));
            assert_eq!(game.mobs[di].extra.anger_end, 0);
            let direct_before = (
                game.persist.uuids.len(),
                game.persist.uuid_of(control),
                game.mobs[di].extra.anger_end,
            );
            let direct_control = game.command_target_nbt(Target::Mob(control)).unwrap();
            let direct_after = (
                game.persist.uuids.len(),
                game.persist.uuid_of(control),
                game.mobs[di].extra.anger_end,
            );
            println!(
                "existing child-getter bookkeeping before={direct_before:?} after={direct_after:?}"
            );
            assert_eq!(direct_after.2, -1);
            assert_eq!(
                direct_after.0,
                direct_before.0 + usize::from(direct_before.1.is_none())
            );
            assert!(direct_after.1.is_some());
            assert_eq!(
                direct_control.get("UUID"),
                Some(&Tag::IntArray(direct_after.1.unwrap().to_vec()))
            );
            let direct_child = game.command_target_nbt(Target::Mob(child)).unwrap();
            let saved_child = |tag: &Tag| match tag.get("Passengers") {
                Some(Tag::List(v)) if v.len() == 1 => Some(v[0].clone()),
                _ => None,
            };
            if saved_child(&first).as_ref() != Some(&direct_child) {
                failures.push("first parent typed child must equal actual child getter".into());
            }
            let stable = game.persist.uuids.len();
            for _ in 0..2 {
                let again = game.command_target_nbt(Target::Boat(bid)).unwrap();
                if saved_child(&again).as_ref() != Some(&direct_child) {
                    failures.push("repeated parent must keep exactly one actual child".into());
                }
                assert_eq!(game.persist.uuids.len(), stable);
                assert_eq!(game.mobs[ci].extra.anger_end, -1);
                assert_eq!(game.mobs[ci].extra.mount, Some(bid));
            }
            assert!(game.run_command("scoreboard objectives add h151 dummy"));
            assert!(game.run_command("scoreboard players set #r h151 91"));
            assert!(game.run_command("scoreboard players set #s h151 17"));
            let accepted=game.run_command("execute store result score #r h151 store success score #s h151 run data get entity @e[nbt={UUID:[I;7,151,1,1]},limit=1] Passengers[0].UUID");
            let score = |name| game.score.board.score(name, "h151").unwrap().value;
            if (accepted, score("#r"), score("#s")) != (true, 4, 1) {
                failures.push("registered data command must reach live tree".into());
            }
            game.boats.update(bi, |boat| {
                boat.leash = Some(horizon_client::mobs::leash::Holder::Mob(control))
            });
            let leashed = game.command_target_nbt(Target::Boat(bid)).unwrap();
            assert_eq!(
                leashed.get("leash").and_then(|t| t.get("UUID")),
                direct_control.get("UUID")
            );
            assert_eq!(leashed.get("CustomName"), Some(&Tag::String("Hull".into())));
            assert_eq!(leashed.get("Silent"), Some(&Tag::Byte(1)));
            game.dismount_mob(child);
            assert!(
                game.command_target_nbt(Target::Boat(bid))
                    .unwrap()
                    .get("Passengers")
                    .is_none()
            );
            game.ride_mount(Target::Mob(child), Target::Boat(bid))
                .unwrap();
            let remount_child = game.command_target_nbt(Target::Mob(child)).unwrap();
            if saved_child(&game.command_target_nbt(Target::Boat(bid)).unwrap()).as_ref()
                != Some(&remount_child)
            {
                failures.push("actual remount tree".into());
            }
            assert_eq!(
                game.persist.raw.get(&bid),
                raw.as_ref(),
                "getter must not replay/mutate raw passenger input"
            );
            assert_eq!(game.world.chunks.len(), chunks, "no chunk loading");
            assert_eq!(game.world.game_time, clock, "no scene ticks");
            assert!(
                failures.is_empty(),
                "actual boat passenger getter mismatches: {failures:?}"
            );
        });
    }
}

#[cfg(test)]
mod loot_table_tests {
    use crate::game::Game;
    use horizon_client::{
        chunk::Chunk,
        containers::BlockEntity,
        items::ItemStack,
        save::{self, ChunkExtras, PendingContainerLoot},
    };
    use horizon_core::nbt::Tag;
    use std::sync::Arc;

    const TABLE: &str = "minecraft:chests/simple_dungeon";

    /// The chest as a chunk save writes it, and its slots when that save loads.
    fn saved_and_reloaded(game: &Game<'_>, pos: (i32, i32, i32)) -> (Tag, Vec<Option<ItemStack>>) {
        let live = game.world.chunks.get(&(0, 0)).unwrap().clone();
        let chunk = game.with_entities([&live]).remove(0);
        let registry = &game.pack.assets.registry;
        let encoded = save::encode(&chunk, registry, game.res.biomes());
        let Some(Tag::List(list)) = encoded.tag.get("block_entities") else {
            panic!("no block entities");
        };
        let saved = list
            .iter()
            .find(|t| save::number(t.get("x")) == Some(i64::from(pos.0)))
            .unwrap()
            .clone();
        let reloaded = save::decode(&encoded, registry, game.res.biomes()).unwrap();
        let (_, BlockEntity::Chest(slots)) = reloaded
            .block_entities
            .iter()
            .find(|(p, _)| *p == pos)
            .unwrap()
        else {
            panic!("chest");
        };
        (saved, slots.clone())
    }

    /// RandomizableContainer.tryLoadLootTable: a tag without a table loads an
    /// empty chest that stays so, and one with a table keeps it.
    #[test]
    #[ignore = "daily"]
    fn data_commands_on_an_unopened_loaded_chest_survive_a_save_and_reload() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.set_allow_commands(true);

        // Two unopened chests, with one owner for their pending table tags.
        let removed = (1, 64, 2);
        let merged = (2, 64, 2);
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        let mut chunk = Chunk::empty(0, 0);
        let mut extras = ChunkExtras::default();
        for pos in [removed, merged] {
            let slots = vec![None; 27];

            chunk.set(pos.0, pos.1, pos.2, chest.0);
            extras.pending_loot.insert(
                pos,
                PendingContainerLoot {
                    table: Tag::String(TABLE.into()),
                    seed: Some(Tag::Long(42)),
                },
            );
            game.world
                .block_entities
                .insert(pos, BlockEntity::Chest(slots));
        }
        chunk.saved = Some(Arc::new(extras));
        game.world.chunks.insert((0, 0), Arc::new(chunk));

        for field in ["LootTable", "LootTableSeed"] {
            assert!(game.run_command(&format!("data get block 2 64 2 {field}")));
        }
        let raw = game.block_entity_nbt([2, 64, 2]).unwrap();
        assert_eq!(raw.get("LootTable"), Some(&Tag::String(TABLE.into())));
        assert_eq!(raw.get("LootTableSeed"), Some(&Tag::Long(42)));
        assert!(
            game.world
                .block_entities
                .get(&merged)
                .unwrap()
                .slots()
                .iter()
                .all(Option::is_none)
        );
        assert!(game.run_command("data remove block 1 64 2 LootTable"));
        let (saved, slots) = saved_and_reloaded(&game, removed);
        assert!(
            saved.get("LootTable").is_none(),
            "the emptied chest rolls again on load: {saved:?}"
        );
        assert!(saved.get("LootTableSeed").is_none());
        assert!(slots.iter().all(Option::is_none));

        assert!(game.run_command("data merge block 2 64 2 {LootTableSeed:7L}"));
        let (saved, _) = saved_and_reloaded(&game, merged);
        assert_eq!(save::text(saved.get("LootTable")).as_deref(), Some(TABLE));
        assert_eq!(save::number(saved.get("LootTableSeed")), Some(7));
        assert!(saved.get("Items").is_none());
    }
}

#[cfg(test)]
mod compute_tests;

#[cfg(test)]
mod saved_tag_tests;

#[cfg(test)]
mod mod_block_entity_tests;

#[cfg(test)]
mod spectral_merge_tests;

#[cfg(test)]
mod arrow_merge_tests;

#[cfg(test)]
mod cloud_merge_tests;

#[cfg(test)]
mod residency_tests;

#[cfg(test)]
mod arrow_owner_tests {
    use super::Target;
    use horizon_core::nbt::Tag;

    #[test]
    #[ignore = "daily"]
    fn loaded_arrow_getter_uses_registered_owner_reference_without_raw() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();

        let position = Tag::List(vec![
            Tag::Double(8.5_f64.to_bits()),
            Tag::Double(202.0_f64.to_bits()),
            Tag::Double(4.5_f64.to_bits()),
        ]);
        let mob_uuid = [213, 1, 2, 3];
        let mob = Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("UUID", Tag::IntArray(mob_uuid.to_vec())),
            ("Pos", position.clone()),
            ("Health", Tag::Float(10.0_f32.to_bits())),
            ("NoAI", Tag::Byte(1)),
        ]);
        game.load_mob(mob, None).unwrap();
        assert!(game.mob_by_uuid(mob_uuid).is_some());
        let time = game.world.game_time;
        for (index, owner) in [Some(mob_uuid), Some([213, 91, 92, 93]), None]
            .into_iter()
            .enumerate()
        {
            let uuid = [213, 10, 0, index as i32 + 1];
            let mut tag = Tag::compound([
                ("id", Tag::String("minecraft:arrow".into())),
                ("UUID", Tag::IntArray(uuid.to_vec())),
                ("Pos", position.clone()),
                ("NoGravity", Tag::Byte(1)),
                ("CustomName", Tag::String("kept name".into())),
                ("Tags", Tag::List(vec![Tag::String("kept_tag".into())])),
            ]);
            if let (Some(owner), Tag::Compound(fields)) = (owner, &mut tag) {
                fields.insert("Owner".into(), Tag::IntArray(owner.to_vec()));
            }
            game.load_arrow(tag, Some(uuid), None);
            let p = game.creatures.projectiles.last().unwrap();
            // Prove actual loader adoption before reading any saved NBT.
            assert_eq!(p.owner_uuid, owner);
            let id = p.id;
            assert_eq!(game.persist.uuids.get(&id), Some(&uuid));
            let expected = owner.map(|u| Tag::IntArray(u.to_vec()));
            let loaded_raw = game.persist.raw.get(&id).cloned();
            let mut stale = loaded_raw.clone().unwrap();
            if let Tag::Compound(fields) = &mut stale {
                fields.insert("Owner".into(), Tag::IntArray(vec![99; 4]));
            }
            let mut raw_cases = vec![None, loaded_raw];
            // A positive modeled reference must overwrite a conflicting raw UUID.
            // Generic stale optional-key cleanup is outside this getter bridge.
            if owner.is_some() {
                raw_cases.push(Some(stale));
            }
            for raw in raw_cases {
                if let Some(raw) = &raw {
                    game.persist.raw.insert(id, raw.clone());
                } else {
                    game.persist.raw.remove(&id);
                }
                let saved = game.command_target_nbt(Target::Projectile(id)).unwrap();
                assert_eq!(saved.get("Owner"), expected.as_ref());
                assert_eq!(saved.get("UUID"), Some(&Tag::IntArray(uuid.to_vec())));
                if let Some(raw) = &raw {
                    assert_eq!(saved.get("CustomName"), raw.get("CustomName"));
                    assert_eq!(saved.get("Tags"), raw.get("Tags"));
                }
                assert_eq!(game.creatures.projectiles.last().unwrap().owner_uuid, owner);
                assert_eq!(game.persist.raw.get(&id), raw.as_ref());
                assert_eq!(game.world.game_time, time);
            }
        }
    }
}

#[cfg(test)]
mod modern_literal_tests {
    use super::*;
    use crate::game::commands::execute::ExecState;

    #[test]
    #[ignore = "daily"]
    fn admitted_modern_literals_reach_actual_storage_as_typed_tags() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.set_allow_commands(true);
        let run = |g: &mut Game<'_>, line: &str| {
            g.exec = ExecState::default();
            let source = g.player_source();
            g.execute_line(line, source)
        };
        let cases = [
            ("hex", "0x10", "16", Tag::Int(16)),
            ("underscore", "1_000", "1000", Tag::Int(1000)),
            ("unicode4", r#""\u0041""#, r#""A""#, Tag::String("A".into())),
            ("hex2", r#""\x41""#, r#""A""#, Tag::String("A".into())),
            (
                "unicode8",
                r#""\U00000041""#,
                r#""A""#,
                Tag::String("A".into()),
            ),
            (
                "trailing",
                "{n:3,}",
                "{n:3}",
                Tag::compound([("n", Tag::Int(3))]),
            ),
            ("plain", "plain", r#""plain""#, Tag::String("plain".into())),
        ];
        let clock = game.world.game_time;
        let mut differences = Vec::new();
        for (name, modern, plain, expected) in &cases {
            for route in ["merge", "modify"] {
                let target = format!("h189:{route}_{name}");
                let reference = format!("h189:ref_{route}_{name}");
                let seed = ["data merge storage ", &target, r#" {v:"seed"}"#].concat();
                assert_eq!(run(&mut game, &seed).unwrap(), 1);
                assert_eq!(
                    game.score.storage.get(&target).get("v"),
                    Some(&Tag::String("seed".into()))
                );
                let canonical = ["data merge storage ", &reference, " {v:", plain, "}"].concat();
                assert_eq!(run(&mut game, &canonical).unwrap(), 1);
                assert_eq!(game.score.storage.get(&reference).get("v"), Some(expected));
                let command = if route == "merge" {
                    ["data merge storage ", &target, " {v:", modern, "}"].concat()
                } else {
                    ["data modify storage ", &target, " v set value ", modern].concat()
                };
                let dispatcher = horizon_client::command::vanilla::game_dispatcher();
                assert!(
                    dispatcher
                        .parse(&command, &game.ui.registries)
                        .executable()
                        .is_ok(),
                    "admission: {route}/{name}"
                );
                let result = run(&mut game, &command);
                let actual = game.score.storage.get(&target).get("v").cloned();
                if result.as_ref().ok() != Some(&1) || actual.as_ref() != Some(expected) {
                    differences.push(format!("{route}/{name}: result={result:?}, stored={actual:?}, expected={expected:?}"));
                }
                // Copy actual canonical stored data back: equality is a real
                // no-change failure, independent of a formatter or parser stub.
                let copy = [
                    "data modify storage ",
                    &target,
                    " v set from storage ",
                    &reference,
                    " v",
                ]
                .concat();
                if run(&mut game, &copy).is_ok() {
                    differences.push(format!(
                        "{route}/{name}: canonical copy changed the stored Tag"
                    ));
                }
                assert_eq!(game.score.storage.get(&target).get("v"), Some(expected));
            }
        }
        assert_eq!(game.world.game_time, clock);
        assert!(differences.is_empty(), "{}", differences.join("\n"));
    }
}

#[cfg(test)]
mod bell_command_identity_tests {
    use super::*;
    use horizon_client::{chunk::Chunk, motion::PlayerMotion};
    use horizon_core::{geometry::Vec3, position::ChunkPos};
    use std::sync::Arc;
    pub(super) fn with_game(test: impl FnOnce(&mut Game<'_>)) {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);

            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)).unwrap());
            game.creative = true;
            assert!(game.run_command("forceload add 0 0"));
            assert!(game.run_command("tick freeze"));
            assert!(game.run_command("fill 0 198 0 15 199 15 stone"));
            test(game);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn the_players_live_ticks_frozen_is_in_its_command_data() {
        with_game(|game| {
            for (ticks, saved) in [(120, Some(horizon_core::nbt::Tag::Int(120))), (0, None)] {
                game.player.as_mut().unwrap().ticks_frozen = ticks;
                game.sync_level();
                let extra = game.level.player_extra.as_ref().unwrap();
                assert_eq!(extra.get("TicksFrozen"), saved.as_ref(), "ticks={ticks}");
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn data_get_finds_no_block_entity_in_the_tick_its_block_is_broken() {
        with_game(|game| {
            let pos = [4, 200, 4];
            for block in [
                "sculk_catalyst",
                "creaking_heart",
                "sculk_sensor",
                "calibrated_sculk_sensor",
                "sculk_shrieker",
            ] {
                assert!(game.run_command(&format!("setblock 4 200 4 {block} strict")));
                assert!(
                    game.run_command("data get block 4 200 4"),
                    "{block}: placed"
                );
                assert!(game.player_break_block(pos).unwrap(), "{block}: broken");
                assert!(
                    !game.run_command("data get block 4 200 4"),
                    "{block}: broken"
                );
                assert!(game.block_entity_nbt(pos).is_none(), "{block}: saved data");
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn placed_bell_is_a_real_stored_entity_with_command_metadata() {
        with_game(|game| {
            let clock = game.world.game_time;
            assert!(game.run_command("setblock 8 200 4 chest[facing=north] strict"));
            assert!(game.world.block_entities.contains_key(&(8, 200, 4)));
            assert!(game.run_command("setblock 10 200 4 stone strict"));
            assert!(game.block_entity_nbt([10, 200, 4]).is_none());
            assert!(game.run_command(
                "setblock 4 200 4 bell[facing=north,attachment=floor,powered=false] strict"
            ));
            assert!(game.run_command(
                "execute if block 4 200 4 bell[facing=north,attachment=floor,powered=false]"
            ));
            assert!(game.world.chunks.contains_key(&(0, 0)));
            let entity = game
                .world
                .block_entities
                .get(&(4, 200, 4))
                .expect("actual placed bell stored in collection");
            assert_eq!(entity.id(), "minecraft:bell");
            assert!(entity.fits("minecraft:bell"));
            assert!(!entity.fits("minecraft:chest"));
            for _ in 0..2 {
                let tag = game.block_entity_nbt([4, 200, 4]).unwrap();
                for (key, value) in [
                    ("id", Tag::String("minecraft:bell".into())),
                    ("x", Tag::Int(4)),
                    ("y", Tag::Int(200)),
                    ("z", Tag::Int(4)),
                ] {
                    assert_eq!(tag.get(key), Some(&value));
                }
                assert!(game.run_command(
                    "execute if data block 4 200 4 {id:\"minecraft:bell\",x:4,y:200,z:4}"
                ));
            }
            // No raw input: factory/model and the real common writer supply metadata.
            let fresh = BlockEntity::for_block("minecraft:bell").unwrap();
            let tag = save::block_entity_data((-3, 204, 11), &fresh, "minecraft:bell", None);
            assert_eq!(tag.get("x"), Some(&Tag::Int(-3)));
            assert_eq!(tag.get("y"), Some(&Tag::Int(204)));
            assert_eq!(tag.get("z"), Some(&Tag::Int(11)));
            let (pos, back) = save::decode_block_entity(&tag).unwrap();
            assert_eq!(pos, (-3, 204, 11));
            assert_eq!(back.id(), "minecraft:bell");
            assert!(game.run_command(
                "setblock 4 200 4 bell[facing=east,attachment=floor,powered=false] strict"
            ));
            assert_eq!(
                game.world.block_entities.get(&(4, 200, 4)).unwrap().id(),
                "minecraft:bell"
            );
            assert!(game.run_command("setblock 4 200 4 air strict"));
            assert!(!game.world.block_entities.contains_key(&(4, 200, 4)));
            assert!(game.world.block_entities.contains_key(&(8, 200, 4)));
            assert!(game.run_command(
                "setblock 4 200 4 bell[facing=south,attachment=floor,powered=false] strict"
            ));
            assert_eq!(
                game.world.block_entities.get(&(4, 200, 4)).unwrap().id(),
                "minecraft:bell"
            );
            assert_eq!(game.world.game_time, clock);
        });
    }
}

#[cfg(test)]
mod shelf_setblock_tests {
    use super::*;

    fn with_game(test: impl FnOnce(&mut Game<'_>)) {
        super::bell_command_identity_tests::with_game(test);
    }

    fn held(tag: &Tag, key: &str) -> Option<(String, i64)> {
        let items = tag.get(key)?;
        let Tag::List(list) = items else { return None };
        let first = list.first()?;
        let id = save::text(first.get("id"))?;
        let count = save::number(first.get("count"))?;
        Some((id, count))
    }

    fn container_held(tag: &Tag) -> Option<(String, i64)> {
        let entries = tag.get("components")?.get("minecraft:container")?;
        let Tag::List(list) = entries else {
            return None;
        };
        let first = list.first()?;
        let id = save::text(first.get("item")?.get("id"))?;
        let count = save::number(first.get("item")?.get("count"))?;
        Some((id, count))
    }

    /// `/setblock` with a shelf's `Items` and the same stack as a
    /// `minecraft:container` component: vanilla's `loadWithComponents`
    /// keeps both (the items in `Items`, the component beside them), and a
    /// components-only tag keeps its `align_items_to_bottom` flip.
    #[test]
    #[ignore = "daily"]
    fn setblock_shelf_keeps_items_container_component_and_alignment() {
        with_game(|game| {
            assert!(game.run_command(
                r#"setblock 4 200 4 oak_shelf{Items:[{Slot:0b,id:"minecraft:stone",count:3}],components:{"minecraft:container":[{slot:0,item:{id:"minecraft:stone",count:3}}]}}"#
            ));
            let tag = game
                .block_entity_nbt([4, 200, 4])
                .expect("placed shelf entity");
            assert_eq!(tag.get("id"), Some(&Tag::String("minecraft:shelf".into())));
            assert_eq!(
                held(&tag, "Items"),
                Some(("minecraft:stone".to_owned(), 3)),
                "shelf Items kept: {tag:?}"
            );
            assert_eq!(
                container_held(&tag),
                Some(("minecraft:stone".to_owned(), 3)),
                "shelf container component kept: {tag:?}"
            );

            assert!(game.run_command(
                r#"setblock 6 200 4 oak_shelf{align_items_to_bottom:1b,components:{"minecraft:container":[{slot:0,item:{id:"minecraft:stone",count:3}}]}}"#
            ));
            let tag = game
                .block_entity_nbt([6, 200, 4])
                .expect("aligned shelf entity");
            assert_eq!(
                tag.get("align_items_to_bottom"),
                Some(&Tag::Byte(1)),
                "alignment kept: {tag:?}"
            );
            assert_eq!(
                container_held(&tag),
                Some(("minecraft:stone".to_owned(), 3)),
                "container component kept: {tag:?}"
            );

            // The same `Items` retention for a chest and a barrel.
            assert!(game.run_command(
                r#"setblock 8 200 4 chest{Items:[{Slot:9b,id:"minecraft:apple",count:1}]}"#
            ));
            let tag = game
                .block_entity_nbt([8, 200, 4])
                .expect("placed chest entity");
            let items = tag.get("Items").expect("chest Items");
            let Tag::List(list) = items else {
                panic!("chest Items not a list: {tag:?}");
            };
            assert_eq!(list.len(), 1, "chest Items kept: {tag:?}");
            assert_eq!(list[0].get("Slot"), Some(&Tag::Byte(9)));
            assert_eq!(
                save::text(list[0].get("id")).as_deref(),
                Some("minecraft:apple")
            );

            assert!(game.run_command(
                r#"setblock 10 200 4 barrel{Items:[{Slot:0b,id:"minecraft:apple",count:1}]}"#
            ));
            let tag = game
                .block_entity_nbt([10, 200, 4])
                .expect("placed barrel entity");
            assert_eq!(
                held(&tag, "Items"),
                Some(("minecraft:apple".to_owned(), 1)),
                "barrel Items kept: {tag:?}"
            );
        });
    }
}

#[cfg(test)]
mod falling_live_adoption_tests {
    use crate::game::{Game, commands::Target};
    use horizon_client::chunk::Chunk;
    use horizon_core::nbt::Tag;
    use horizon_core::{
        geometry::Vec3,
        position::{BlockPos, ChunkPos},
    };
    use std::sync::Arc;
    fn with_game(test: impl FnOnce(&mut Game<'_>)) {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        crate::game::resource_load::integrated_test_game!(
            game,
            root,
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
                .join(format!("h098-{:?}", std::thread::current().id()))
        );
        game.build_registries();
        game.set_allow_commands(true);

        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("difficulty normal"));
        if !game.streaming.forced.contains(&(0, 0)) {
            assert!(game.run_command("forceload add 0 0"));
        }
        test(&mut game);
    }

    #[test]
    #[ignore = "daily"]
    fn commands_mutate_the_resident_falling_model_without_rejoining() {
        with_game(|game| {
            let uuid = "000003d4-0000-0000-0000-000000000001";
            assert!(game.run_command("summon falling_block 4.5 200 5.5 {UUID:[I;980,0,0,1],BlockState:\"minecraft:gravel\",Time:5,DropItem:1b,NoGravity:1b,Motion:[0d,0d,0d],Tags:[keep],Silent:1b}"));
            assert!(game.run_command(&format!(
                "execute as {uuid} if entity @s[type=falling_block]"
            )));
            let index = game
                .falling
                .iter()
                .position(|f| game.persist.uuid_of(f.id) == Some([980, 0, 0, 1]))
                .unwrap();
            game.falling.update(index, |falling| {
                falling.start_pos = BlockPos::new(9, 201, 11);
                falling.stuck = Vec3::new(0.2, 0.3, 0.4);
                falling.portal.cooldown = 17;
                falling.portal.process = Some(horizon_client::nether_portal::Process {
                    entry: BlockPos::new(8, 199, 8),
                    time: 7,
                    inside: true,
                });
            });
            let before = game.falling[index].clone();
            assert!(before.join.is_joined());
            assert_eq!((before.age, before.drop_item), (5, true));
            let next_id = game.next_entity;
            let clock = game.world.game_time;
            assert!(!game.run_command(&format!("data merge entity {uuid} {{Time:5}}")));
            assert!(
                game.run_command(&format!("data merge entity {uuid} {{Time:12}}")),
                "valid Time update must reach model"
            );
            assert_eq!(game.falling[index].age, 12);
            assert!(game.run_command(&format!("data merge entity {uuid} {{DropItem:0b}}")));
            assert!(!game.falling[index].drop_item);
            let f = &game.falling[index];
            assert_eq!(
                (f.id, f.join, f.start_pos, f.stuck),
                (before.id, before.join, before.start_pos, before.stuck)
            );
            assert_eq!(
                (
                    f.position,
                    f.previous,
                    f.velocity,
                    f.rotation,
                    f.state,
                    f.no_gravity,
                    f.damage,
                    f.fall_distance
                ),
                (
                    before.position,
                    before.position,
                    before.velocity,
                    before.rotation,
                    before.state,
                    before.no_gravity,
                    before.damage,
                    before.fall_distance
                )
            );
            assert_eq!(f.portal.cooldown, before.portal.cooldown);
            let (a, b) = (f.portal.process.unwrap(), before.portal.process.unwrap());
            assert_eq!((a.entry, a.time, a.inside), (b.entry, b.time, b.inside));
            assert_eq!(f.saved.as_ref().unwrap().0, [980, 0, 0, 1]);
            assert_eq!(game.persist.uuid_of(f.id), Some([980, 0, 0, 1]));
            let saved = game.command_target_nbt(Target::Falling(f.id)).unwrap();
            assert_eq!(saved.get("Time"), Some(&Tag::Int(12)));
            assert_eq!(saved.get("DropItem"), Some(&Tag::Byte(0)));
            assert_eq!(
                saved.get("BlockState"),
                Some(&Tag::String("minecraft:gravel".into()))
            );
            assert_eq!(
                saved.get("Tags"),
                Some(&Tag::List(vec![Tag::String("keep".into())]))
            );
            assert_eq!(saved.get("Silent"), Some(&Tag::Byte(1)));
            assert_eq!(game.falling.len(), 1);
            assert_eq!(game.next_entity, next_id);
            assert_eq!(game.world.game_time, clock);
        });
    }
}

#[cfg(test)]
mod vehicle_container_tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn loaded_vehicle_saves_own_only_their_container_fields() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            let cases = [
                (
                    "boat_plain",
                    "minecraft:oak_boat",
                    "Items:[{Slot:0b,id:\"minecraft:diamond\",count:3,components:{\"minecraft:custom_data\":{h052:9}}}],LootTable:\"minecraft:empty\",LootTableSeed:73L",
                    None,
                    false,
                    "",
                ),
                (
                    "cart_plain",
                    "minecraft:minecart",
                    "Items:[{Slot:0b,id:\"minecraft:diamond\",count:3,components:{\"minecraft:custom_data\":{h052:9}}}],LootTable:\"minecraft:empty\",LootTableSeed:73L",
                    None,
                    false,
                    "",
                ),
                // Only container carts read a loot table: one on any other cart is dropped.
                (
                    "tnt_cart_plain",
                    "minecraft:tnt_minecart",
                    "Items:[{Slot:0b,id:\"minecraft:diamond\",count:3,components:{\"minecraft:custom_data\":{h052:9}}}],LootTable:\"minecraft:empty\",LootTableSeed:73L",
                    None,
                    false,
                    "",
                ),
                (
                    "boat_items",
                    "minecraft:oak_chest_boat",
                    "Items:[{Slot:0b,id:\"minecraft:diamond\",count:3,components:{\"minecraft:custom_data\":{h052:9}}}],LootTableSeed:73L",
                    Some(1usize),
                    false,
                    "",
                ),
                (
                    "cart_items",
                    "minecraft:chest_minecart",
                    "Items:[{Slot:0b,id:\"minecraft:diamond\",count:3,components:{\"minecraft:custom_data\":{h052:9}}}],LootTableSeed:73L",
                    Some(1usize),
                    false,
                    "",
                ),
                (
                    "boat_table",
                    "minecraft:oak_chest_boat",
                    "LootTable:\"minecraft:empty\",LootTableSeed:73L",
                    None,
                    true,
                    "minecraft:empty",
                ),
                (
                    "cart_table",
                    "minecraft:chest_minecart",
                    "LootTable:\"minecraft:empty\",LootTableSeed:73L",
                    None,
                    true,
                    "minecraft:empty",
                ),
                (
                    "boat_empty_table",
                    "minecraft:oak_chest_boat",
                    "LootTable:\"\",LootTableSeed:73L",
                    None,
                    true,
                    "minecraft:",
                ),
                (
                    "cart_empty_table",
                    "minecraft:chest_minecart",
                    "LootTable:\"\",LootTableSeed:73L",
                    None,
                    true,
                    "minecraft:",
                ),
                (
                    "boat_empty",
                    "minecraft:oak_chest_boat",
                    "",
                    Some(0usize),
                    false,
                    "",
                ),
                (
                    "cart_empty",
                    "minecraft:chest_minecart",
                    "",
                    Some(0usize),
                    false,
                    "",
                ),
            ];
            let clock = game.world.game_time;
            let mut differences = Vec::new();
            for (i, (name, kind, fields, expected_items, pending, table_text)) in
                cases.iter().enumerate()
            {
                let uuid = [52, 0, 0, i as i32 + 1];
                let source = [
                    r#"{Pos:[4.5d,200d,4.5d],NoGravity:1b,Tags:["h052"]"#,
                    if fields.is_empty() { "" } else { "," },
                    fields,
                    "}",
                ]
                .concat();
                let (tag, _) = parse_snbt(&source).unwrap();
                let target = if kind.contains("boat") {
                    game.load_boat(tag, Some(uuid), kind);
                    let b = game.boats.last().unwrap();
                    assert_eq!(
                        b.items
                            .first()
                            .and_then(Option::as_ref)
                            .map_or(0, |s| s.count),
                        if *expected_items == Some(1) { 3 } else { 0 },
                        "{name}: actual boat inventory"
                    );
                    Target::Boat(b.id)
                } else {
                    game.load_cart(tag, Some(uuid), kind);
                    let c = game.carts.last().unwrap();
                    assert_eq!(
                        c.items
                            .first()
                            .and_then(Option::as_ref)
                            .map_or(0, |s| s.count),
                        if *expected_items == Some(1) { 3 } else { 0 },
                        "{name}: actual cart inventory"
                    );
                    Target::Cart(c.id)
                };
                let id = match target {
                    Target::Boat(id) | Target::Cart(id) => id,
                    _ => unreachable!(),
                };
                let saved = game.command_target_nbt(target).unwrap();
                assert_eq!(saved.get("UUID"), Some(&Tag::IntArray(uuid.to_vec())));
                assert_eq!(
                    saved.get("Tags"),
                    Some(&Tag::List(vec![Tag::String("h052".into())]))
                );
                let actual_items = match saved.get("Items") {
                    Some(Tag::List(items)) => Some(items.len()),
                    None => None,
                    other => panic!("{name}: {other:?}"),
                };
                if actual_items != *expected_items {
                    differences.push(format!(
                        "{name}: Items {actual_items:?} != {expected_items:?}"
                    ));
                }
                let table = pending.then(|| Tag::String((*table_text).into()));
                let seed = pending.then_some(Tag::Long(73));
                for (key, expected) in [
                    ("LootTable", table.as_ref()),
                    ("LootTableSeed", seed.as_ref()),
                ] {
                    if saved.get(key) != expected {
                        differences.push(format!(
                            "{name}: {key} {:?} != {expected:?}",
                            saved.get(key)
                        ));
                    }
                }
                if *expected_items == Some(1) {
                    // The model, not a stale loaded Items list, owns the inventory.
                    match target {
                        Target::Boat(_) => {
                            game.boats.update(game.boats.len() - 1, |boat| {
                                boat.items[0].as_mut().unwrap().count = 4
                            });
                        }
                        Target::Cart(_) => {
                            game.carts.update(game.carts.len() - 1, |cart| {
                                cart.items[0].as_mut().unwrap().count = 4
                            });
                        }
                        _ => unreachable!(),
                    }
                }
                // A normal model can save without any raw input. Boat pending tables
                // already live in the retained source; no replacement pending state is invented.
                if !pending {
                    game.persist.raw.remove(&id);
                    let saved = game.command_target_nbt(target).unwrap();
                    let expected = if *expected_items == Some(1) { 4 } else { 0 };
                    let count = match saved.get("Items") {
                        Some(Tag::List(items)) => {
                            items.first().and_then(|t| t.get("count")).cloned()
                        }
                        _ => None,
                    };
                    assert_eq!(
                        count,
                        (expected != 0).then_some(Tag::Int(expected)),
                        "{name}: no-raw model count"
                    );
                    assert!(
                        saved.get("LootTable").is_none() && saved.get("LootTableSeed").is_none()
                    );
                    assert_eq!(saved.get("UUID"), Some(&Tag::IntArray(uuid.to_vec())));
                }
            }
            // Retained loader diagnostic, not a writer parity assertion: an input
            // containing both a table and Items currently keeps modeled contents.
            for kind in ["minecraft:oak_chest_boat", "minecraft:chest_minecart"] {
                let source = r#"{Pos:[4.5d,200d,4.5d],LootTable:"minecraft:empty",LootTableSeed:73L,Items:[{Slot:0b,id:"minecraft:diamond",count:3}]}"#;
                let (tag, _) = parse_snbt(source).unwrap();
                let count = if kind.contains("boat") {
                    game.load_boat(tag, Some([52, 1, 0, 1]), kind);
                    game.boats.last().unwrap().items[0]
                        .as_ref()
                        .map_or(0, |s| s.count)
                } else {
                    game.load_cart(tag, Some([52, 1, 0, 2]), kind);
                    game.carts.last().unwrap().items[0]
                        .as_ref()
                        .map_or(0, |s| s.count)
                };
                eprintln!(
                    "separate loader diagnostic {kind}: supplied table+Items retains modeled count {count}"
                );
            }
            assert_eq!(game.world.game_time, clock);
            assert!(
                differences.is_empty(),
                "class-owned save differences:\n{}",
                differences.join("\n")
            );
        });
    }
}

#[cfg(test)]
#[path = "finalize_marker_tests.rs"]
mod finalize_marker_tests;
