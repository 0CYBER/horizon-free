//! Fishing: thin forwarding shim over `horizon_gameplay::fishing`.
use super::{Game, creatures::ProjectileHitter, lan_mobs::guest_bounds, view_vector};
use horizon_client::advancements::EntityView;
use horizon_client::blocks::BlockFacts;
use horizon_client::chunk::Chunk;
use horizon_client::entities::{ArmorStand, ItemEntity};
use horizon_client::items::{ItemStack, Items};
use horizon_client::lan::entity::States;
use horizon_client::mobs::{Mob, Who};
use horizon_client::motion::PlayerMotion;
use horizon_client::particles::{ParticleOptions, ParticleType};
use horizon_client::projectiles::Hit;
use horizon_client::world::World;
use horizon_client::{gizmos::Line, mesher::Vertex, pose::Pose};
#[cfg(test)]
use horizon_core::random::{EntityRandom, LegacyRandom, RandomSource};
use horizon_core::{
    geometry::{Aabb, Vec3, trig},
    nbt::Tag,
    position::BlockPos,
};
use horizon_gameplay::fishing::{self as gp, FishingHost};
use horizon_protocol::entity_data::Value;
#[cfg(test)]
use horizon_protocol::entity_data::serializer;
use horizon_world::{
    block_collision::BlockCollisionRegistry, loot::LootPlace, native_load_context::LoopContext,
    registry::BlockRegistry,
};
use std::sync::Arc;

#[path = "fishing/impact.rs"]
mod impact;

pub(in crate::game) use horizon_gameplay::fishing::NpcHook;
#[cfg(not(test))]
use horizon_gameplay::fishing::State;
#[cfg(test)]
use horizon_gameplay::fishing::{
    EntityCollision, FISHING_TABLE, HookLerp, State, cast_direction, cast_velocity,
    first_entity_hit, fishing_loot, minecart_hook_targets,
};
pub(super) use horizon_gameplay::fishing::{Hook, HookTarget, RemoteHook, hook_in};

impl FishingHost for Game<'_> {
    fn world(&self) -> &World {
        &self.world
    }
    fn world_mut(&mut self) -> &mut World {
        &mut self.world
    }
    fn collision_binding(&self) -> &BlockCollisionRegistry {
        self.collision
    }
    fn loop_context(&self) -> &LoopContext {
        &self.loop_context
    }
    fn border_bounds(&self) -> [f64; 4] {
        self.border.bounds()
    }
    fn facts(&self) -> &BlockFacts {
        self.res.facts()
    }
    fn items(&self) -> &Items {
        self.items()
    }
    fn res_items(&self) -> &Items {
        self.res.items()
    }
    fn block_registry(&self) -> &BlockRegistry {
        &self.pack.assets.registry
    }
    fn world_enchantments(&self) -> &horizon_items::enchant::Enchantments {
        &world_stations!(self).enchantments
    }
    fn dim(&self) -> super::Dim {
        self.dim
    }
    fn player(&self) -> Option<&PlayerMotion> {
        self.player.as_ref()
    }
    fn player_mut(&mut self) -> Option<&mut PlayerMotion> {
        self.player.as_mut()
    }
    fn player_bounds(&self) -> Option<Aabb> {
        self.player_view().map(|p| p.bounds)
    }
    fn is_spectator(&self) -> bool {
        self.spectator()
    }
    fn held(&self) -> Option<&ItemStack> {
        self.held()
    }
    fn offhand(&self) -> Option<&ItemStack> {
        self.offhand.as_ref()
    }
    fn offhand_replace(&mut self, stack: Option<ItemStack>) -> Option<ItemStack> {
        std::mem::replace(&mut self.offhand, stack)
    }
    fn yaw_pitch(&self) -> (f32, f32) {
        (self.yaw, self.pitch)
    }
    fn hook_slot(&self) -> &horizon_client::join_seq::ResidentSlot<Hook> {
        &self.hook
    }
    fn hook_slot_mut(&mut self) -> &mut horizon_client::join_seq::ResidentSlot<Hook> {
        &mut self.hook
    }
    fn install_fishing_hook(&mut self, hook: Hook) {
        self.install_fishing_hook(hook);
    }
    fn remote_hooks(&self) -> &[RemoteHook] {
        &self.remote_hooks
    }
    fn remote_hooks_mut(&mut self) -> &mut Vec<RemoteHook> {
        &mut self.remote_hooks
    }
    fn take_remote_hooks(&mut self) -> Vec<RemoteHook> {
        std::mem::take(&mut self.remote_hooks)
    }
    fn set_remote_hooks(&mut self, hooks: Vec<RemoteHook>) {
        self.remote_hooks = hooks;
    }
    fn npc_hooks(&self) -> &[NpcHook] {
        &self.npc_hooks
    }
    fn mobs(&self) -> &[Mob] {
        &self.mobs
    }
    fn mob_mut_find(&mut self, id: u32) -> Option<&mut Mob> {
        self.mobs.iter_mut().find(|m| m.id == id)
    }
    fn mob_mut_by_id(&mut self, id: u32) -> Option<&mut Mob> {
        self.mob_index.get_mut(&mut self.mobs, id)
    }
    fn dropped(&self) -> &[ItemEntity] {
        &self.dropped
    }
    fn dropped_mut_find(&mut self, id: u32) -> Option<&mut ItemEntity> {
        self.dropped.iter_mut().find(|i| i.id == id)
    }
    fn orbs_len(&self) -> usize {
        self.orbs.len()
    }
    fn orb_values_from(&self, start: usize) -> Vec<i32> {
        self.orbs.iter().skip(start).map(|orb| orb.value).collect()
    }
    fn armor_stands(&self) -> &[ArmorStand] {
        &self.armor_stands
    }
    fn armor_stand_mut_find(&mut self, id: u32) -> Option<&mut ArmorStand> {
        self.armor_stands.iter_mut().find(|a| a.id == id)
    }
    fn boats(&self) -> &[super::boats::Boat] {
        &self.boats
    }
    fn update_boat(&mut self, index: usize, f: impl FnOnce(&mut super::boats::Boat)) {
        self.boats.update(index, f);
    }
    fn carts(&self) -> &[super::minecarts::Minecart] {
        &self.carts
    }
    fn update_cart(&mut self, index: usize, f: impl FnOnce(&mut super::minecarts::Minecart)) {
        self.carts.update(index, f);
    }
    fn tnts(&self) -> &[super::tnt::PrimedTnt] {
        &self.tnts
    }
    fn tnt_mut_find(&mut self, id: u32) -> Option<&mut super::tnt::PrimedTnt> {
        self.tnts.iter_mut().find(|t| t.id != 0 && t.id == id)
    }
    fn hook_targets(&self) -> &[HookTarget] {
        &self.creatures.hook_targets
    }
    fn push_hook_pull(&mut self, id: u32, delta: Vec3) {
        self.creatures.hook_pulls.push((id, delta));
    }
    fn persist_raw(&self, id: u32) -> Option<&Tag> {
        self.persist.raw.get(&id)
    }
    fn next_entity_checked_inc(&mut self) -> Option<u32> {
        let id = self.next_entity.checked_add(1)?;
        self.next_entity = id;
        Some(id)
    }
    fn next_entity_inc(&mut self) -> u32 {
        self.next_entity += 1;
        self.next_entity
    }
    fn lan_acting(&self) -> Option<u32> {
        self.lan_acting
    }
    fn lan_acting_identity(&self) -> Option<(u128, String)> {
        Some((self.lan_acting_uuid?, self.lan_acting_name.clone()?))
    }
    fn lan_acting_uuid(&self) -> Option<u128> {
        self.lan_acting_uuid
    }
    fn remote_entity_id(&self) -> Option<i32> {
        self.remote.as_ref().map(|r| r.entity_id)
    }
    fn is_remote(&self) -> bool {
        self.remote.is_some()
    }
    fn own_entity_id(&self) -> i32 {
        self.own_entity_id()
    }
    fn root_vehicle_bound(&self) -> usize {
        self.mobs.len()
            + self.armor_stands.len()
            + self.boats.len()
            + self.carts.len()
            + self.tnts.len()
            + self.creatures.hook_targets.len()
            + self.persist.off_level.len()
            + self.persist.passenger_slots.len()
            + 2
    }
    fn hook_owner(&self) -> (u32, Option<u32>) {
        let id = match self.lan_acting {
            None => self.own_entity_id() as u32,
            Some(conn) => self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guests.iter().find(|g| g.conn == conn))
                .map_or(0, |g| g.entity_id as u32),
        };
        (id, self.own_vehicle())
    }
    fn hook_direct_vehicle(&self, id: u32) -> Option<u32> {
        if let Some(vehicle) = self.mob_object(id).and_then(|m| m.extra.mount) {
            return Some(vehicle);
        }
        if let Some(vehicle) = self
            .resident_entities
            .general
            .rows
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| r.mount)
        {
            return Some(vehicle);
        }
        if let Some(vehicle) = self
            .armor_stands
            .iter()
            .find(|a| a.id == id)
            .and_then(|a| a.vehicle)
        {
            return Some(vehicle);
        }
        if let Some(host) = self.lan.as_ref()
            && let Some(vehicle) = host
                .hub
                .guests
                .iter()
                .find(|g| g.entity_id as u32 == id)
                .and_then(|g| g.vehicle)
        {
            return Some(vehicle);
        }
        if id != 0
            && u32::try_from(self.own_entity_id()).ok() == Some(id)
            && let Some(vehicle) = self.riding
        {
            return Some(vehicle);
        }
        self.slot_passenger_vehicle(id)
    }
    fn guest_vehicle(&self, conn: u32) -> Option<u32> {
        self.lan
            .as_ref()
            .and_then(|h| h.hub.guests.iter().find(|g| g.conn == conn))
            .and_then(|g| g.vehicle)
    }
    fn stack_can_cast_rod(&self, stack: &ItemStack, default: bool) -> bool {
        self.stack_can_perform(
            stack,
            super::item_abilities::ability::FISHING_ROD_CAST,
            default,
        )
    }
    fn native_player_fish(&mut self, uuid: u128, name: &str, state: i32, cancel: &mut bool) {
        self.native_player_fish(uuid, name, state, cancel);
    }
    fn retrieve_hook(&mut self, rod: &ItemStack) -> u32 {
        self.retrieve_hook(rod)
    }
    fn damage_held_in_acting_slot(&mut self, damage: u32) {
        self.damage_held_in_slot(damage, self.acting_hand_slot());
    }
    fn play_audio(&mut self, sound: &str, at: Option<[f64; 3]>, volume: f32, pitch: f32) {
        self.audio.play(sound, at, volume, pitch);
    }
    fn use_vibration(&mut self, stack: &ItemStack, event: &'static str) {
        self.use_vibration(stack, event);
    }
    fn hit_place(&self, origin: Option<[f64; 3]>) -> LootPlace {
        self.hit_place(origin)
    }
    fn award_used_stat(&mut self, item: &str, count: i32) {
        self.award_stat("used", item, count);
    }
    fn award_fish_caught_stat(&mut self, count: i32) {
        self.award_custom_stat("fish_caught", count);
    }
    fn swing_arm(&mut self) {
        self.swing_arm();
    }
    fn hooked_entity_view(&self, id: u32) -> Option<(EntityView, Option<ItemStack>)> {
        self.hooked_entity_view(id)
    }
    fn trigger_fishing_rod_hooked(
        &mut self,
        rod: &ItemStack,
        entity: &EntityView,
        hooked_stack: Option<&ItemStack>,
        caught: &[ItemStack],
    ) {
        self.trigger_fishing_rod_hooked(rod, entity, hooked_stack, caught);
    }
    fn biome_name_at(&self, p: Vec3) -> Option<String> {
        self.biome_name_at(p)
    }
    fn roll_fishing_catch(
        &mut self,
        at: Vec3,
        luck: f32,
        biome: Option<&str>,
        open_water: bool,
        medium: Option<&gp::HookMedium>,
    ) -> Option<Vec<horizon_world::loot::LootStack>> {
        let loot = self.server_loot.get()?;
        let table = gp::catch_loot_table(&loot, medium);
        let place = self.loot_place_at([at.x, at.y, at.z], None);
        Some(horizon_world::loot::with_native_loot_place(place, || {
            gp::fishing_loot(
                &loot,
                table,
                &mut self.rand_sequences,
                &mut self.world.random,
                self.level.seed,
                luck,
                biome,
                open_water,
            )
        }))
    }
    fn native_item_fished(
        &mut self,
        player: u128,
        entity_id: i32,
        fished: &mod_api::ItemFished,
        caught: &mut Vec<ItemStack>,
        rod_damage: &mut i32,
        cancel: &mut bool,
    ) {
        self.native_item_fished(player, entity_id, fished, caught, rod_damage, cancel);
    }
    fn apply_fishing_provenance(&mut self, caught: &mut [ItemStack], at: [i32; 3]) {
        if self.provenance_on() {
            let actor = self.provenance_player_actor(self.lan_acting_uuid);
            self.provenance_minted(
                caught,
                horizon_core::provenance::MintSource::Fishing,
                actor,
                at,
            );
        }
    }
    fn spawn_item(&mut self, stack: ItemStack, at: [f64; 3], vel: [f64; 3], delay: u32) {
        self.spawn_item(stack, at, vel, delay);
    }
    fn add_orb_in_dim(&mut self, home: super::Dim, pos: [f64; 3], xp: u32) {
        if home != self.dim {
            self.in_guest_level(home.id().into(), |game, _| {
                game.add_orb(pos, xp);
                Some(())
            });
        } else {
            self.add_orb(pos, xp);
        }
    }
    fn is_raining_at(&mut self, pos: BlockPos) -> bool {
        self.with_level(|b, level, _| b.is_raining_at(level, pos))
    }
    fn send_particles(
        &mut self,
        kind: ParticleType,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: u32,
    ) {
        let options = ParticleOptions::simple(kind);
        self.particles
            .send_particles(&options, at, spread, speed, count);
        self.lan_send_particles(super::lan_particles::QueuedParticle {
            dimension: self.dim.id(),
            options: options.into(),
            state: None,
            at,
            spread,
            speed: [speed; 3],
            count: count as i32,
            randomization: 0,
            force: false,
        });
    }
    fn refresh_hook_targets(&mut self) {
        self.refresh_hook_targets();
    }
    fn hook_medium(
        &mut self,
        id: u32,
        position: Vec3,
        owner: Option<Vec3>,
    ) -> Option<mod_api::FishingMedium> {
        let entity = mod_api::EntityRef::new(self.native_lifecycle.epoch()?, id);
        let api = |v: Vec3| mod_api::Vec3::new(v.x, v.y, v.z);
        let mut medium = None;
        let dimension = self.dim.id();
        self.native_fishing_medium(mod_api::__private::FishingMediumCall {
            entity,
            dimension,
            position: api(position),
            owner: owner.map(api),
            medium: &mut medium,
        });
        gp::inside_medium(position, medium)
    }
    fn fishing_impact(&mut self, h: Hook, hit: Hit) -> Option<(Hook, bool)> {
        self.fishing_impact(h, hit)
    }
    fn projectile_landed_event(&mut self, id: u32, owner: Option<Who>, at: [f64; 3]) {
        self.projectile_landed_event(id, owner, at);
    }
    fn handle_fishing_block_impact(
        &mut self,
        hook: &Hook,
        pos: [i32; 3],
        at: Vec3,
        face: [i32; 3],
    ) {
        let projectile = ProjectileHitter {
            id: hook.id,
            owner: Some(Who::Player),
            guest: self.lan_acting,
            arrow: false,
            kind: "minecraft:fishing_bobber",
            position: hook.position,
        };
        if let Err(error) = self.projectile_block_impact(&projectile, pos, at, face) {
            log::error!("fishing block impact: {error}");
        }
        self.target_block_hit(&projectile, |g| Some(gp::hook_nbt(g, hook)), pos, at, face);
    }
    fn entity_powder_snow_particles(
        &mut self,
        previous: Vec3,
        position: Vec3,
        bounds: Aabb,
        velocity: Vec3,
        burning: bool,
    ) {
        self.entity_powder_snow_particles(previous, position, bounds, velocity, burning);
    }
    fn discard_guest_hooks_in_chunks(&mut self, chunks: &[Arc<Chunk>]) {
        if let Some(host) = &mut self.lan {
            for play in host.play.values_mut() {
                if let Some(hook) = hook_in(&play.hook, self.dim) {
                    let x = hook.position.x.floor() as i32 >> 4;
                    let z = hook.position.z.floor() as i32 >> 4;
                    if chunks.iter().any(|c| c.x == x && c.z == z) {
                        play.hook.discard();
                    }
                }
            }
        }
    }
    fn track_guest_hooks(&self, dim: super::Dim, out: &mut States) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        for g in &host.hub.guests {
            if let Some(h) = host.play.get(&g.conn).and_then(|p| hook_in(&p.hook, dim)) {
                h.track(g.entity_id, out);
            }
        }
    }
    fn controls_boat(&self, id: u32) -> bool {
        self.controls_boat(id)
    }
    fn driven_mount_id(&self) -> Option<u32> {
        self.driven_mount().map(|m| m.id)
    }
    fn level_set_block(&mut self, pos: [i32; 3], state: horizon_world::registry::BlockStateId) {
        self.level_set(pos, state).unwrap();
    }
    fn tick_fishing_now(&mut self) {
        self.tick_fishing();
    }
}

impl Game<'_> {
    pub(super) fn fishing_tick_reference(&mut self) -> Vec<serde_json::Value> {
        gp::fishing_tick_reference(self)
    }
    pub(super) fn fishing_fallback_reference(&mut self) -> Vec<serde_json::Value> {
        gp::fishing_fallback_reference(self)
    }
    pub(super) fn fishing_bobbing_reference(&mut self) -> Vec<serde_json::Value> {
        gp::fishing_bobbing_reference(self)
    }
    pub(super) fn can_cast_rod(&self, stack: &ItemStack) -> bool {
        gp::can_cast_rod(self, stack)
    }
    pub(super) fn use_fishing_rod(&mut self, stack: &ItemStack) -> bool {
        gp::use_fishing_rod(self, stack)
    }
    fn own_vehicle(&self) -> Option<u32> {
        match self.lan_acting {
            None => self.riding,
            Some(conn) => self.lan.as_ref().and_then(|h| {
                h.hub
                    .guests
                    .iter()
                    .find(|g| g.conn == conn)
                    .and_then(|g| g.vehicle)
            }),
        }
    }
    /// `FishingHook.retrieve`: the rod damage it costs.
    fn retrieve_hook(&mut self, rod: &ItemStack) -> u32 {
        let level = self.hook.resident_location().map(|at| at.owner.dimension);
        let Some(mut hook) = self.hook.extract() else {
            return 0;
        };
        let (id, join) = (hook.id, hook.join);
        let damage = if gp::fishing_owner(self, &hook).is_none() {
            0
        } else if let Some(key) = level.filter(|&key| key != self.dim.key()) {
            let origin = self
                .levels
                .parked
                .keys()
                .copied()
                .find(|dim| dim.key() == key);
            origin
                .and_then(|dim| {
                    self.in_guest_level(dim.id().into(), |game, home| {
                        let targets = std::mem::take(&mut game.creatures.hook_targets);
                        game.refresh_hook_targets();
                        let damage = gp::retrieve_hook_extracted(game, rod, &mut hook, home);
                        game.creatures.hook_targets = targets;
                        Some(damage)
                    })
                })
                .unwrap_or(0)
        } else {
            gp::retrieve_hook_extracted(self, rod, &mut hook, self.dim)
        };
        self.hook.retire_extracted(id, join);
        damage
    }
    pub(super) fn biome_name_at(&self, p: Vec3) -> Option<String> {
        let (x, y, z) = (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
        let c = self.world.chunks.get(&(x >> 4, z >> 4))?;
        Some(world_biomes!(self).name(c.biome(x, y, z)).to_owned())
    }
    /// The guest turn handles a hook in its owner's level. A cast left
    /// behind gets its turn with the original level's entities instead.
    pub(super) fn tick_fishing(&mut self) {
        if self.lan_acting.is_none()
            && let Some(host) = &self.lan
        {
            let away: Vec<_> = host
                .hub
                .guests
                .iter()
                .filter(|g| g.dimension != self.dim.id())
                .filter_map(|g| {
                    let hook = hook_in(&host.play.get(&g.conn)?.hook, self.dim)?;
                    self.hook_ticks(hook).then_some(g.conn)
                })
                .collect();
            if !away.is_empty() {
                self.refresh_hook_targets();
            }
            for conn in away {
                self.as_guest(conn, |game| game.tick_owned_hook());
            }
        }
        self.tick_owned_hook();
    }
    fn hook_ticks(&self, hook: &Hook) -> bool {
        self.tickets.levels().entity_ticking_at(
            hook.position.x.floor() as i32,
            hook.position.z.floor() as i32,
        )
    }
    fn tick_owned_hook(&mut self) {
        if !hook_in(&self.hook, self.dim).is_some_and(|h| self.hook_ticks(h)) {
            return;
        }
        let Some(hook) = self.hook.extract() else {
            return;
        };
        let (id, join) = (hook.id, hook.join);
        let from = hook.position;
        match gp::tick_fishing_extracted(self, hook) {
            Some(hook) => {
                let to = hook.position;
                let lands = hook.on_ground && hook.applies_block_effects();
                let bounds = hook.bounds();
                self.hook.put_back(hook);
                if lands {
                    self.body_steps_on_ore(to, self.supporting_block(to, bounds));
                }
                self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            }
            None => self.hook.retire_extracted(id, join),
        }
    }
    fn hooked_entity_view(&self, id: u32) -> Option<(EntityView, Option<ItemStack>)> {
        use super::commands::Target;
        if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
            return Some((self.mob_entity(m), None));
        }
        if let Some(item) = self.dropped.iter().find(|i| i.id == id) {
            return Some((self.item_entity_view(item), Some(item.stack.clone())));
        }
        if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            return Some((self.boat_entity(b), None));
        }
        let target = if self.tnts.iter().any(|t| t.id != 0 && t.id == id) {
            Target::Tnt(id)
        } else if self.armor_stands.iter().any(|a| a.id == id) {
            Target::Stand(id)
        } else if self.carts.iter().any(|c| c.id == id) {
            Target::Cart(id)
        } else {
            let t = self.creatures.hook_targets.iter().find(|t| t.id == id)?;
            Target::Guest(t.conn?)
        };
        Some((self.entity_view_of(target), None))
    }
    pub(super) fn refresh_hook_targets(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let mut targets = Vec::new();
        for g in &host.hub.guests {
            if host.hub.here(g) && g.loaded && !g.dead && !g.spectator() {
                targets.push(HookTarget {
                    id: g.entity_id as u32,
                    conn: Some(g.conn),
                    bounds: guest_bounds(g),
                });
            }
        }
        self.creatures.hook_targets = targets;
    }
    pub(super) fn flush_hook_pulls(&mut self) {
        let pulls = std::mem::take(&mut self.creatures.hook_pulls);
        for (id, delta) in pulls {
            let push = |g: &mut Self| {
                if let Some(p) = g.player.as_mut() {
                    p.velocity = p.velocity.add_vector(delta);
                }
            };
            let conn = self.lan.as_ref().and_then(|host| {
                host.hub
                    .guests
                    .find_entity(id as i32, |_| true)
                    .map(|g| g.conn)
            });
            if let Some(conn) = conn {
                self.guest_hit_by(conn, push);
            }
        }
    }
    pub(super) fn cast_rod(&self) -> Option<&ItemStack> {
        gp::cast_rod(self)
    }
    pub(super) fn main_hand_rod(&self) -> bool {
        gp::main_hand_rod(self)
    }
    fn hook_position(&self, alpha: f64) -> Option<glam::DVec3> {
        let h = self.hook.as_ref()?;
        let lerp = |a: f64, b: f64| a + (b - a) * alpha;
        Some(glam::DVec3::new(
            lerp(h.previous.x, h.position.x),
            lerp(h.previous.y, h.position.y),
            lerp(h.previous.z, h.position.z),
        ))
    }
    pub(super) fn fishing_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl Fn(Option<&RemoteHook>, &mut Vec<Vertex>) + '_ {
        let sprite = self
            .gui
            .atlas
            .sprites
            .get("entity/fishing/fishing_hook")
            .copied();
        let forward = glam::DVec3::from_array(view_vector(self.yaw, self.pitch));
        let right = forward.cross(glam::DVec3::Y).normalize_or_zero();
        let up = right.cross(forward).normalize_or_zero();
        move |hook, out| {
            let Some(r) = sprite else { return };
            let p = if let Some(h) = hook {
                if !self.mobs.iter().any(|m| m.id == h.owner) {
                    return;
                }
                let p = h.previous.lerp(h.position, alpha);
                glam::DVec3::new(p.x, p.y, p.z)
            } else {
                let Some(p) = self.hook_position(alpha) else {
                    return;
                };
                p
            };
            if !self.mod_entity_pre(camera, out, || {
                let (id, previous, position) = match hook {
                    Some(h) => (h.id, h.previous, h.position),
                    None => self.hook.as_ref().map_or((0, Vec3::ZERO, Vec3::ZERO), |h| {
                        (h.id, h.previous, h.position)
                    }),
                };
                super::native_thing_draw::Thing::new(
                    id,
                    "minecraft:fishing_bobber",
                    alpha as f32,
                    super::entity_culling::at(previous),
                    super::entity_culling::at(position),
                )
                .in_run()
            }) {
                return;
            }
            let light =
                self.world
                    .light(p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
            gp::bobber_quad_vertices(p, camera, right, up, r, light, out);
        }
    }
    pub(super) fn fishing_line(&self, alpha: f64, size: [u32; 2]) -> Vec<Line> {
        let own = self
            .hook_position(alpha)
            .filter(|_| {
                self.hook
                    .as_ref()
                    .is_some_and(|h| !self.render_canceled(h.id))
            })
            .zip(self.rod_hand_position(alpha, size));
        let width = horizon_client::gfx::outline_width(size[0]);
        gp::fishing_line_segments(own.into_iter().chain(self.remote_hook_ends(alpha)), width)
    }
    fn rod_hand_position(&self, alpha: f64, size: [u32; 2]) -> Option<glam::DVec3> {
        let p = self.player.as_ref()?;
        let right_arm = self.main_hand_rod() != self.settings.main_hand_left;
        let invert: f32 = if right_arm { 1.0 } else { -1.0 };
        let swing = trig::sin(f64::from(
            if self.camera_type.is_first_person() {
                self.first_person_swing().animation(alpha as f32)
            } else {
                self.swing.animation(alpha as f32)
            }
            .sqrt()
                * std::f32::consts::PI,
        ));
        let feet = self.previous_position.lerp(p.position, alpha);
        let eye = glam::DVec3::new(feet.x, feet.y + f64::from(p.dimensions.eye_height), feet.z);
        if self.camera_type.is_first_person() {
            let fov = self.settings.fov as i32 as f32;
            let forward = glam::DVec3::from_array(view_vector(self.yaw, self.pitch));
            Some(gp::first_person_rod_hand(
                eye, forward, fov, size, invert, swing,
            ))
        } else {
            let model = self.player_model.as_ref()?;
            let body = mod_api::client::camera::lerp(
                alpha as f32,
                model.previous_body_yaw,
                model.body_yaw,
            );
            let scale = p.attribute_value("minecraft:scale").unwrap_or(1.0) as f32;
            Some(eye + gp::rod_hand_offset(invert, body, p.pose == Pose::Crouching, scale))
        }
    }
    pub(super) fn fishing_cast_settings(&self) -> Option<(i32, i32)> {
        self.hook.as_ref().map(|hook| (hook.lure, hook.luck))
    }
    pub(super) fn hooks_status(&self) -> Vec<serde_json::Value> {
        gp::hooks_status(self)
    }
    pub(in crate::game) fn local_fishing_hook(&self) -> Option<(Vec3, bool, bool)> {
        gp::local_fishing_hook(self)
    }
    pub(in crate::game) fn fishing_hooks_here(
        &self,
    ) -> impl Iterator<Item = (&Hook, super::commands::Target)> {
        use super::commands::Target;
        let own = hook_in(&self.hook, self.dim)
            .into_iter()
            .map(|hook| (hook, Target::Player));
        let guests = self.lan.iter().flat_map(|host| {
            host.hub
                .guests
                .iter()
                .filter(|g| {
                    self.lan_acting != Some(g.conn) && !self.lan_guest_swaps.contains(&g.conn)
                })
                .filter_map(|g| Some((hook_in(&host.play.get(&g.conn)?.hook, self.dim)?, g.conn)))
                .map(|(hook, conn)| (hook, Target::Guest(conn)))
        });
        own.chain(guests)
    }
    pub(in crate::game) fn fishing_hook_by_id(
        &self,
        id: u32,
    ) -> Option<(&Hook, super::commands::Target)> {
        use horizon_client::join_seq::residency::{
            Kind, Source,
            table::{EntityLookup, SourceEntity},
        };
        let found = self
            .resident_entities
            .table
            .borrow_mut()
            .server_entity_lookup(id, |at| {
                if at.owner.kind != Kind::Hook {
                    return None;
                }
                let source = self.specialized_resident_source(at)?;
                let super::player_residency::SpecializedSource::Hook(hook) = source.value.0 else {
                    return None;
                };
                let Source::Hook { caster } = at.source else {
                    return None;
                };
                Some(SourceEntity {
                    id: hook.id(),
                    value: (
                        hook,
                        caster.map_or(
                            super::commands::Target::Player,
                            super::commands::Target::Guest,
                        ),
                    ),
                })
            });
        match found {
            EntityLookup::Found { value, .. } => Some(value),
            EntityLookup::Taken | EntityLookup::Missing => None,
        }
    }
    pub(in crate::game) fn fishing_hook_by_id_mut(&mut self, id: u32) -> Option<&mut Hook> {
        use horizon_client::join_seq::residency::{Kind, Source, table::EntityLookup};
        let found = self
            .resident_entities
            .table
            .borrow_mut()
            .server_entity_lookup(id, |at| self.locate_server_resident_owner(at));
        let EntityLookup::Found { location, .. } = found else {
            return None;
        };
        if location.owner.kind != Kind::Hook {
            return None;
        }
        let Source::Hook { caster } = location.source else {
            return None;
        };
        if caster == self.lan_acting {
            self.hook.as_mut().filter(|h| h.id == id)
        } else {
            caster
                .and_then(|conn| self.lan.as_mut()?.play.get_mut(&conn))
                .and_then(|play| play.hook.as_mut())
                .filter(|h| h.id == id)
        }
    }
    pub(in crate::game) fn remove_fishing_hook(&mut self, id: u32) {
        use horizon_client::join_seq::residency::{Kind, Source, table::EntityLookup};
        let found = self
            .resident_entities
            .table
            .borrow_mut()
            .server_entity_lookup(id, |at| self.locate_server_resident_owner(at));
        let EntityLookup::Found { location, .. } = found else {
            return;
        };
        if location.owner.kind != Kind::Hook {
            return;
        }
        let Source::Hook { caster } = location.source else {
            return;
        };
        if caster == self.lan_acting {
            self.hook.discard();
        } else if let Some(play) = caster.and_then(|conn| self.lan.as_mut()?.play.get_mut(&conn)) {
            play.hook.discard();
        }
    }
    pub(super) fn hook_status(&self) -> Option<serde_json::Value> {
        gp::hook_status(self)
    }
    pub(in crate::game) fn step_npc_hook(&mut self, hook: &mut NpcHook, owner: Vec3) {
        gp::step_npc_hook(self, hook, owner);
    }
    pub(super) fn unload_fishing_hooks(&mut self, chunks: &[Arc<Chunk>]) {
        gp::unload_fishing_hooks(self, chunks);
    }
    pub(super) fn lan_hook_states(&self, out: &mut States) {
        gp::lan_hook_states(self, out);
    }
    pub(super) fn spawn_remote_hook(
        &mut self,
        id: u32,
        uuid: [i32; 4],
        at: Vec3,
        velocity: Vec3,
        owner: i32,
    ) {
        gp::spawn_remote_hook(self, id, uuid, at, velocity, owner);
    }
    pub(super) fn remote_hook_data(&mut self, id: u32, values: &[(u8, i32, Value)]) {
        gp::remote_hook_data(self, id, values);
    }
    pub(super) fn remote_hook_event(&mut self, id: i32, event: i8) {
        gp::remote_hook_event(self, id, event);
    }
    pub(super) fn remote_hook_motion(&mut self, id: u32, v: Vec3) -> bool {
        gp::remote_hook_motion(self, id, v)
    }
    pub(super) fn tick_remote_hooks(&mut self) {
        gp::tick_remote_hooks(self);
    }
    #[cfg(test)]
    fn open_water_type(&self, x: i32, y: i32, z: i32) -> u8 {
        gp::open_water_type(self, x, y, z)
    }
    #[cfg(test)]
    fn calculate_open_water(&self, b: [i32; 3]) -> bool {
        gp::calculate_open_water(self, b)
    }
    #[cfg(test)]
    fn retrieve_hook_extracted(
        &mut self,
        rod: &ItemStack,
        hook: &mut Hook,
        home: super::Dim,
    ) -> u32 {
        gp::retrieve_hook_extracted(self, rod, hook, home)
    }
    #[cfg(test)]
    fn client_hook_step(
        &mut self,
        id: u32,
        owner: Option<Vec3>,
        state: (Vec3, Vec3, State, bool),
        random: &mut EntityRandom,
    ) -> (Vec3, Vec3, State, bool) {
        gp::client_hook_step(self, id, owner, state, random)
    }
    pub(super) fn remove_remote_hook(&mut self, id: u32) {
        gp::remove_remote_hook(self, id);
    }
    pub(super) fn clear_remote_hooks(&mut self) {
        gp::clear_remote_hooks(self);
    }
    fn remote_hook_ends(
        &self,
        alpha: f64,
    ) -> impl Iterator<Item = (glam::DVec3, glam::DVec3)> + '_ {
        let lerp = move |a: Vec3, b: Vec3| {
            glam::DVec3::new(
                a.x + (b.x - a.x) * alpha,
                a.y + (b.y - a.y) * alpha,
                a.z + (b.z - a.z) * alpha,
            )
        };
        let hooks = self
            .remote_hooks
            .iter()
            .filter(|h| !self.render_canceled(h.id));
        hooks.filter_map(move |h| {
            let owner = self.mobs.iter().find(|m| m.id == h.owner)?;
            Some((
                lerp(h.previous, h.position),
                gp::remote_hook_hand(owner, alpha),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EntityCollision, FISHING_TABLE, Hook, State, cast_direction, cast_velocity,
        first_entity_hit, fishing_loot, minecart_hook_targets,
    };
    use horizon_core::geometry::Vec3;

    /// Compare the production loot selector to a real FishingHook.retrieve oracle.
    #[test]
    #[ignore = "requires prepared resources and the vanilla fishing reference"]
    fn fishing_retrieve_reference() {
        use horizon_core::random::{EntityRandom, LegacyRandom, LevelRandom, RandomSource};
        use horizon_world::loot::{LootData, PackOverlay};
        let resources = std::env::var_os("HORIZON_FISHING_RESOURCES").unwrap();
        let path = std::env::var_os("HORIZON_FISHING_REFERENCE").unwrap();
        let rows: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(rows.len(), 5, "missing vanilla retrieval cases");
        let root = std::path::Path::new(&resources);
        let defaults = horizon_world::item_defaults::read(root).unwrap();
        let loot = LootData::load(root, &PackOverlay::NONE, &defaults).unwrap();
        for row in rows {
            let seed = row["sequence_seed"].as_i64().unwrap();
            let mut sequences = horizon_client::random_sequences::RandomSequences::default();
            let mut level_random = LevelRandom::for_level(LegacyRandom::new(1));
            let items = fishing_loot(
                &loot,
                FISHING_TABLE,
                &mut sequences,
                &mut level_random,
                seed,
                0.0,
                None,
                true,
            );
            let drops = row["drops"].as_array().unwrap();
            let expected_items: Vec<_> = drops.iter().filter(|d| d.get("item").is_some()).collect();
            assert_eq!(row["damage"].as_i64(), Some(1), "seed {seed}");
            assert!(
                !expected_items.is_empty(),
                "missing vanilla catch for seed {seed}"
            );
            assert_eq!(items.len(), expected_items.len(), "seed {seed}");
            let mut hook_random = LegacyRandom::new(row["hook_seed"].as_i64().unwrap());
            for (item, expected) in items.iter().zip(expected_items) {
                assert_eq!(item.item, expected["item"].as_str().unwrap(), "seed {seed}");
                assert_eq!(i64::from(item.count), expected["count"].as_i64().unwrap());
                let xp = hook_random.next_int_bound(6).unwrap() + 1;
                assert!(
                    drops
                        .iter()
                        .any(|d| d["xp"].as_i64() == Some(i64::from(xp)))
                );
            }
            assert_eq!(
                hook_random.next_long(),
                row["hook_next"].as_i64().unwrap(),
                "seed {seed}"
            );
            assert_eq!(
                sequences
                    .get("minecraft:gameplay/fishing", seed)
                    .next_long(),
                row["sequence_next"].as_i64().unwrap(),
                "seed {seed}"
            );
        }
        let casts: Vec<serde_json::Value> = serde_json::from_slice(
            &std::fs::read(std::env::var_os("HORIZON_FISHING_CAST_REFERENCE").unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(casts.len(), 5, "missing vanilla cast cases");
        for row in casts {
            let mut random = EntityRandom::own(LegacyRandom::new(row["seed"].as_i64().unwrap()));
            let (sin, cos, vertical) = cast_direction(
                row["yaw"].as_f64().unwrap() as f32,
                row["pitch"].as_f64().unwrap() as f32,
            );
            let velocity = cast_velocity(sin, cos, vertical, &mut random);
            for (name, value) in [
                ("x_bits", velocity.x),
                ("y_bits", velocity.y),
                ("z_bits", velocity.z),
            ] {
                assert_eq!(value.to_bits() as i64, row[name].as_i64().unwrap(), "{row}");
            }
            assert_eq!(random.next_long(), row["next"].as_i64().unwrap(), "{row}");
        }
    }

    #[test]
    #[ignore = "run by tools/test_breeze_hook_parity.py"]
    fn breeze_hook_parity_fixture() {
        use std::io::Write;
        let input =
            std::fs::read_to_string(std::env::var("HORIZON_BREEZE_HOOK_INPUT").unwrap()).unwrap();
        let mut out =
            std::fs::File::create(std::env::var("HORIZON_BREEZE_HOOK_OUTPUT").unwrap()).unwrap();
        for line in input.lines() {
            let parts: Vec<_> = line.split_whitespace().collect();
            let mut hook = Hook::remote(1, Vec3::ZERO, [0, 0, 0, 1]);
            hook.velocity = Vec3::new(
                parts[1].parse().unwrap(),
                parts[2].parse().unwrap(),
                parts[3].parse().unwrap(),
            );
            let mut trace = Vec::new();
            for target in &parts[4..] {
                hook.needs_sync = false;
                let response = hook.hit_entity(target.parse::<u32>().unwrap() + 10, true);
                let sounds = i32::from(matches!(
                    response,
                    EntityCollision::Deflected { first: true }
                ));
                let landed = i32::from(matches!(response, EntityCollision::Hooked));
                trace.push(format!(
                    "{:016x},{:016x},{:016x}:{sounds}:{landed}:{}:{}",
                    hook.velocity.x.to_bits(),
                    hook.velocity.y.to_bits(),
                    hook.velocity.z.to_bits(),
                    i32::from(hook.needs_sync),
                    i32::from(matches!(hook.state, State::Hooked(_)))
                ));
            }
            writeln!(out, "{}", trace.join(" ")).unwrap();
        }
    }

    /// A minecart is pickable (`AbstractMinecart.isPickable`), so the hook
    /// meets it. The cart the owner rides is the same vehicle and is skipped.
    #[test]
    fn a_fishing_hook_meets_a_minecart_but_not_the_one_it_rides() {
        use super::super::minecarts::{CartKind, Minecart};
        let cart = Minecart::new(7, CartKind::Rideable, Vec3::new(0.6, 0.0, 0.0));
        let ridden = Minecart::new(3, CartKind::Chest, Vec3::new(0.2, 0.0, 0.0));
        let boxes = minecart_hook_targets([&cart, &ridden].into_iter(), |target| {
            super::super::spear::shares_root_vehicle(&[], (1, Some(3)), target)
        });
        assert_eq!(
            first_entity_hit(Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), 0.0, boxes).map(|(id, _)| id),
            Some(7)
        );
    }
}

#[cfg(test)]
#[path = "fishing_tests/block_hit.rs"]
mod incoming_block_hit_tests;

#[cfg(test)]
#[path = "fishing_tests/fishing_air_tests.rs"]
mod fishing_air_tests;

#[cfg(test)]
#[path = "fishing_tests/fishing_medium_tests.rs"]
mod fishing_medium_tests;

#[cfg(test)]
#[path = "fishing_tests/fishing_catch_tests.rs"]
mod fishing_catch_tests;

#[cfg(test)]
#[path = "fishing_tests/remote_pull_tests.rs"]
mod remote_pull_tests;

#[cfg(test)]
#[path = "fishing_tests/root_vehicle_tests.rs"]
mod root_vehicle_tests;
