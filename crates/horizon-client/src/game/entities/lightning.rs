//! Lightning (`ServerLevel.tickThunder`, `LightningBolt`,
//! `LightningBoltRenderer`): thin host wrapper over [`horizon_gameplay::lightning`].
use super::{
    Game,
    commands::Target,
    entity::{
        Entity as _, EntityHandle, ThunderHit, entity_lists_of, for_each_entity, with_entity,
    },
    minecarts::CartHit,
};
use horizon_client::advancements::EntityView;
use horizon_client::mobs::{Damage, DamageKind, Mob, conversion};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
};
use horizon_gameplay::lightning::{self as gp, LightningHost, StrikePlayer};
use horizon_world::{level::Ticks, registry::BlockStateId};

pub(super) use horizon_gameplay::lightning::Bolt;

fn bolt_instance(b: &Bolt) -> horizon_client::gfx::lightning::Bolt {
    horizon_client::gfx::lightning::Bolt {
        at: b.at,
        seed: b.seed(),
    }
}

impl LightningHost for Game<'_> {
    fn world(&self) -> &horizon_client::world::World {
        &self.world
    }
    fn world_mut(&mut self) -> &mut horizon_client::world::World {
        &mut self.world
    }
    fn block_ticks_mut(&mut self) -> &mut Ticks {
        &mut self.block_ticks
    }
    fn facts(&self) -> &horizon_items::blocks::BlockFacts {
        self.res.facts()
    }
    fn registry(&self) -> &horizon_world::registry::BlockRegistry {
        &self.pack.assets.registry
    }
    fn bolts(&self) -> &[Bolt] {
        &self.bolts
    }
    fn bolts_mut(&mut self) -> &mut Vec<Bolt> {
        &mut self.bolts
    }
    fn is_remote(&self) -> bool {
        self.remote.is_some()
    }
    fn difficulty(&self) -> u8 {
        self.ui.difficulty
    }
    fn spawn_mobs_rule(&self) -> bool {
        self.ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
    }
    fn is_raining_at(&mut self, pos: BlockPos) -> bool {
        self.with_level(|b, level, _| b.is_raining_at(level, pos))
    }
    fn local_effective_difficulty(&self, pos: [f64; 3]) -> f32 {
        self.local_difficulty(pos).effective
    }
    fn in_lightning_rods_tag(&self, state: BlockStateId) -> bool {
        Game::in_lightning_rods_tag(self, state)
    }
    fn lightning_strike_allowed(
        &mut self,
        player: Option<u128>,
        pos: [i32; 3],
        cause: &str,
    ) -> bool {
        Game::lightning_strike_allowed(self, player, pos, cause)
    }
    fn spawn_trap_horse(&mut self, at: [f64; 3]) {
        if let Some(id) = self.spawn_mob_raw("minecraft:skeleton_horse", at, false)
            && let Some(h) = self.mobs.iter_mut().find(|m| m.id == id)
        {
            h.extra.trap = true;
            h.extra.age = 0;
        }
    }
    fn motion_blocking_top(&mut self, x: i32, z: i32) -> i32 {
        self.with_level(|b, level, _| b.motion_blocking_top(level, BlockPos::new(x, 0, z)))
            .y
    }
    fn living_strike_candidates(&self, search: Aabb) -> Vec<[i32; 3]> {
        let sees_sky = |p: [i32; 3]| self.world.light(p[0], p[1], p[2]) >> 4 == 15;
        let mut candidates: Vec<[i32; 3]> = self
            .mobs
            .iter()
            .filter(|m| m.alive() && search.intersects(m.bounds()))
            .map(|m| gp::block_position(m.position))
            .filter(|p| sees_sky(*p))
            .collect();
        candidates.extend(gp::players_to_strike(
            self.level_players_iter().map(|p| StrikePlayer {
                alive: p.alive,
                position: p.position,
                bounds: p.bounds,
            }),
            search,
            sees_sky,
        ));
        candidates.extend(
            self.armor_stands
                .iter()
                .filter(|s| s.health > 0.0 && search.intersects(s.bounds()))
                .map(|s| gp::block_position(s.position))
                .filter(|p| sees_sky(*p)),
        );
        candidates
    }
    fn post_lightning_strike_event(&mut self, at: [f64; 3]) {
        let ctx = horizon_client::sculk::Context::default();
        self.post_game_event("minecraft:lightning_strike", at, ctx);
    }
    fn increment_lightning_seen(&mut self, index: usize) {
        self.lightning_seen[index] += 1;
    }
    fn take_entity_id(&mut self) -> u32 {
        Game::take_entity_id(self)
    }
    fn can_spread_fire_around(&mut self, origin: BlockPos) -> bool {
        self.with_level(|_, level, _| {
            horizon_world::level::LevelAccess::can_spread_fire_around(level, origin)
        })
    }
    fn fire_state_if_survives(&mut self, at: BlockPos) -> Option<BlockStateId> {
        self.with_level(|b, level, ticks| {
            let fire = b.fire_state_for(level, ticks, at);
            b.can_survive(level, ticks, at, fire).then_some(fire)
        })
    }
    fn block_ignite_allowed(&mut self, at: BlockPos, cause: &'static str) -> bool {
        self.native_block_ignite_allowed(at, cause)
    }
    fn level_set_block(&mut self, pos: [i32; 3], state: BlockStateId) {
        let _ = self.level_set(pos, state);
    }
    fn play_sound(&mut self, sound: &str, pos: [f64; 3], volume: f32, pitch: f32) {
        self.audio.play(sound, Some(pos), volume, pitch);
    }
    fn set_sky_flash(&mut self) {
        if self.flash == 0 {
            self.lightning_seen[1] += 1;
        }
        self.flash = 2;
    }
    fn is_lightning_rod_block(&self, state: BlockStateId) -> bool {
        self.res
            .behaviours()
            .data(state)
            .is(horizon_world::level::classes::Class::LightningRod)
    }
    fn schedule_rod_unpower_and_update(&mut self, pos: BlockPos, state: BlockStateId) {
        self.with_level(|b, level, ticks| {
            b.schedule_tick(level, ticks, pos, 8);
            b.lightning_rod_update_neighbors(level, ticks, pos, state);
        });
    }
    fn level_event_at(&mut self, event: i32, pos: [i32; 3], data: i32) {
        Game::level_event_at(self, event, pos, data);
    }
    fn thunder_strike_chunk(&mut self, cx: i32, cz: i32) {
        Game::thunder_strike_chunk(self, cx, cz);
    }
    fn tick_fresh_bolts(&mut self, spawned_from: usize) {
        Game::tick_fresh_bolts(self, spawned_from);
    }
    fn lightning_target(&mut self, x: i32, z: i32) -> Option<[i32; 3]> {
        Game::lightning_target(self, x, z)
    }
    fn find_lightning_rod(&self, center: [i32; 3]) -> Option<[i32; 3]> {
        Game::find_lightning_rod(self, center)
    }
    fn spawn_bolt(&mut self, at: [f64; 3], visual_only: bool) {
        Game::spawn_bolt(self, at, visual_only);
    }
    fn tick_one_bolt(&mut self, b: &mut Bolt) -> bool {
        Game::tick_one_bolt(self, b)
    }
    fn bolt_fire(
        &mut self,
        at: [f64; 3],
        extra: i32,
        random: &mut horizon_core::random::EntityRandom,
    ) -> i32 {
        Game::bolt_fire(self, at, extra, random)
    }
    fn strike_rod(&mut self, at: [f64; 3]) {
        Game::strike_rod(self, at);
    }
    fn bolt_clear_copper(&mut self, at: [f64; 3]) {
        Game::bolt_clear_copper(self, at);
    }
    fn trigger_channeled_lightning_for_cause(&mut self, cause: Option<u32>, struck: &[EntityView]) {
        let who = cause.map_or(Target::Player, Target::Guest);
        self.for_player(who, |g| g.trigger_channeled_lightning(struck));
    }
    fn lightning_strike_triggers(&mut self, b: &Bolt) {
        Game::lightning_strike_triggers(self, b);
    }
    fn thunder_hit(&mut self, b: &mut Bolt) -> Vec<EntityView> {
        Game::thunder_hit(self, b)
    }
    fn lightning_may_strike(&mut self, entity: u32, bolt: u32) -> bool {
        Game::lightning_may_strike(self, entity, bolt)
    }
    fn mobs(&self) -> &[Mob] {
        &self.mobs
    }
    fn mob_mut(&mut self, index: usize) -> &mut Mob {
        &mut self.mobs[index]
    }
    fn mob_by_id_mut(&mut self, id: u32) -> Option<&mut Mob> {
        self.mobs.iter_mut().find(|m| m.id == id)
    }
    fn convert_struck_mob(
        &mut self,
        old: &Mob,
        outcome: &str,
        params: conversion::Params,
    ) -> Option<u32> {
        self.convert_to(old, outcome, params, false, |_, _| {})
    }
    fn damage_mob(&mut self, index: usize, amount: f32, damage: Damage) {
        let m = &mut self.mobs[index];
        m.damage(crate::game::entity::damage_level_of!(self), amount, damage);
    }
    fn force_meta(&mut self, id: u32, index: u8) {
        self.persist.force_meta(id, index);
    }
    fn settle_creaking_hurt(&mut self, id: u32) {
        Game::settle_creaking_hurt(self, id);
    }
}

impl Game<'_> {
    pub(super) fn thundering_now(&self) -> bool {
        let (rain, thunder) = self.world.weather.levels(1.0);
        gp::thundering_now(
            rain,
            thunder,
            self.world.shape.sky_light,
            self.world.shape.has_ceiling,
            self.dim == super::Dim::End,
            self.world_debug,
        )
    }

    pub(super) fn tick_thunder(&mut self) {
        if !self.thundering_now() {
            return;
        }
        let mut scratch = std::mem::take(&mut self.spawn_scratch);
        self.spawning_chunks(&self.level_players(), &mut scratch);
        let levels = self.tickets.levels();
        scratch
            .candidates
            .retain(|&(x, z)| levels.random_ticking(x, z));
        let chunks = std::mem::take(&mut scratch.candidates);
        self.spawn_scratch = scratch;
        self.thunder_pass(&chunks);
    }

    pub(super) fn thunder_pass(&mut self, chunks: &[(i32, i32)]) {
        gp::thunder_pass(self, chunks);
    }

    pub(super) fn thunder_strike_chunk(&mut self, cx: i32, cz: i32) {
        gp::thunder_strike_chunk(self, cx, cz);
    }

    pub(super) fn tick_fresh_bolts(&mut self, spawned_from: usize) {
        gp::tick_fresh_bolts(self, spawned_from);
    }

    pub(in crate::game) fn in_lightning_rods_tag(&self, state: BlockStateId) -> bool {
        gp::in_lightning_rods_tag(self.items(), self.res.facts(), state)
    }

    pub(in crate::game) fn lightning_target(&mut self, x: i32, z: i32) -> Option<[i32; 3]> {
        gp::lightning_target(self, x, z)
    }

    fn find_lightning_rod(&self, center: [i32; 3]) -> Option<[i32; 3]> {
        gp::find_lightning_rod(
            &self.world,
            self.res.facts(),
            &self.pack.assets.registry,
            center,
        )
    }

    pub(super) fn spawn_bolt(&mut self, at: [f64; 3], visual_only: bool) {
        gp::spawn_bolt(self, at, visual_only);
    }

    pub(super) fn lightning_strike_allowed(
        &mut self,
        player: Option<u128>,
        pos: [i32; 3],
        cause: &str,
    ) -> bool {
        let mut cancel = false;
        self.native_lightning_strike(player, pos, cause, &mut cancel);
        !cancel
    }

    pub(super) fn spawn_remote_bolt(&mut self, id: u32, at: [f64; 3]) {
        gp::spawn_remote_bolt(self, id, at);
    }

    pub(super) fn tick_bolts(&mut self) {
        gp::tick_bolts(self);
    }

    fn tick_one_bolt(&mut self, b: &mut Bolt) -> bool {
        gp::tick_one_bolt(self, b)
    }

    fn bolt_fire(
        &mut self,
        at: [f64; 3],
        extra: i32,
        random: &mut horizon_core::random::EntityRandom,
    ) -> i32 {
        gp::bolt_fire(self, at, extra, random)
    }

    fn strike_rod(&mut self, at: [f64; 3]) {
        gp::strike_rod(self, at);
    }

    fn bolt_clear_copper(&mut self, at: [f64; 3]) {
        let p = BlockPos::new(
            at[0].floor() as i32,
            (at[1] - 1.0e-6).floor() as i32,
            at[2].floor() as i32,
        );
        self.with_level(|b, level, ticks| b.lightning_clear_copper(level, ticks, p));
        let _ = self.process_level_events();
    }

    fn lightning_strike_triggers(&mut self, b: &Bolt) {
        let at = b.at;
        let bolt_view = EntityView {
            kind: "minecraft:lightning_bolt".into(),
            position: at,
            blocks_set_on_fire: b.fires(),
            ..Default::default()
        };
        let mut viewers: Vec<EntityView> = self
            .mobs
            .iter()
            .filter(|m| m.alive() && !b.was_mob_hit(m.id))
            .filter(|m| gp::in_viewer_box(at, [m.position.x, m.position.y, m.position.z]))
            .map(|m| self.mob_entity(m))
            .collect();
        viewers.extend(
            self.dropped
                .iter()
                .filter(|e| !b.was_item_hit(e.id))
                .filter(|e| gp::in_viewer_box(at, [e.position.x, e.position.y, e.position.z]))
                .map(|e| self.item_entity_view(e)),
        );
        self.for_each_player(|g| {
            let Some(p) = g.player.as_ref().filter(|p| !p.health.dead_or_dying()) else {
                return;
            };
            let pos = [p.position.x, p.position.y, p.position.z];
            if gp::in_viewer_box(at, pos) && !gp::viewer_struck(at, pos) {
                viewers.push(g.player_entity_for("minecraft:lightning_strike"));
            }
        });
        self.for_each_player(|g| {
            let Some(p) = g.player.as_ref().map(|p| p.position) else {
                return;
            };
            let d2 = (p.x - at[0]).powi(2) + (p.y - at[1]).powi(2) + (p.z - at[2]).powi(2);
            if d2 < 256.0 * 256.0 {
                g.trigger_lightning_strike(&bolt_view, &viewers);
            }
        });
    }

    fn thunder_count(&self, strike: Aabb, stage: ThunderHit) -> usize {
        let lists = entity_lists_of!(self);
        let mut n = 0;
        for_each_entity!(lists, e => {
            if e.thunder_hit() == stage && strike.intersects(e.thunder_bounds()) {
                n += 1;
            }
        });
        n
    }

    fn thunder_struck(&self, h: EntityHandle, strike: Aabb, stage: ThunderHit) -> bool {
        with_entity!(self, h, e => e.thunder_hit() == stage && strike.intersects(e.thunder_bounds()))
    }

    pub(in crate::game) fn thunder_hit_mob(
        &mut self,
        id: u32,
        bolt: u32,
        at: [f64; 3],
        converted: &mut Vec<u32>,
        powered: &mut Vec<u32>,
        burn: bool,
    ) -> Option<bool> {
        gp::thunder_hit_mob(self, id, bolt, at, converted, powered, burn)
    }

    pub(in crate::game) fn thunder_hit(&mut self, b: &mut Bolt) -> Vec<EntityView> {
        let at = b.at;
        let strike = gp::strike_box(at);
        let bolt = b.id;
        let mut struck = Vec::new();
        let mut powered = Vec::new();
        // End crystals are not in the shared entity handle walk, but they still
        // receive `Entity.thunderHit` and their lightning damage detonates them.
        let crystals: Vec<u32> = self.crystals.iter().map(|c| c.id).collect();
        for id in crystals {
            let Some(index) = self.crystals.iter().position(|c| c.id == id) else {
                continue;
            };
            if b.was_mob_hit(id) || !strike.intersects(self.crystals[index].bounds()) {
                continue;
            }
            b.record_hit_mob(id);
            if !self.lightning_may_strike(id, bolt) {
                continue;
            }
            let Some(index) = self.crystals.iter().position(|c| c.id == id) else {
                continue;
            };
            let _ = self.hit_special(
                crate::game::dragon::CRYSTAL_IDS + index as u32,
                5.0,
                false,
                DamageKind::LightningBolt,
                None,
            );
        }
        let mut left = self.thunder_count(strike, ThunderHit::Mob);
        for h in self.entity_handles() {
            if left == 0 {
                break;
            }
            let EntityHandle::Mob(i) = h else { continue };
            if !self.thunder_struck(h, strike, ThunderHit::Mob) {
                continue;
            }
            left -= 1;
            let id = self.mobs[i].id;
            struck.push(self.mob_entity(&self.mobs[i]));
            b.record_hit_mob(id);
            let _ = self.thunder_hit_mob(id, bolt, at, b.converted_mut(), &mut powered, true);
        }
        for entity in powered {
            self.native_creeper_power(entity, [at[0], at[1], at[2]]);
        }
        for i in (0..self.cushions.len()).rev() {
            let (lo, hi) = self.cushions[i].bounds();
            if strike.intersects(Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )) && self.lightning_may_strike(self.cushions[i].id, bolt)
            {
                let before = self.dropped.len();
                self.break_cushion(i, false);
                b.extend_spared(self.dropped[before..].iter().map(|e| e.id));
            }
        }
        let source = horizon_client::health::HurtSource {
            damage_type: "minecraft:lightning_bolt",
            causing: bolt as i32,
            direct: bolt as i32,
            position: Some(at),
        };
        let mut left = self.thunder_count(strike, ThunderHit::Vehicle)
            + self.thunder_count(strike, ThunderHit::Orb)
            + self.thunder_count(strike, ThunderHit::Projectile);
        for h in self.entity_handles_rev() {
            if left == 0 {
                break;
            }
            if !self.thunder_struck(h, strike, ThunderHit::Vehicle)
                && !self.thunder_struck(h, strike, ThunderHit::Orb)
                && !self.thunder_struck(h, strike, ThunderHit::Projectile)
            {
                continue;
            }
            left -= 1;
            if !self.lightning_may_strike(with_entity!(self, h, e => e.id()), bolt) {
                continue;
            }
            match h {
                EntityHandle::Boat(i) => {
                    let id = self.boats[i].id;
                    let kind = self.boats[i].entity_type();
                    let vanilla = self.saved_refuses_damage(id, "minecraft:lightning_bolt", false);
                    if !self.native_nonliving_invulnerable(id, &kind, source, vanilla) {
                        self.hurt_boat(i, 5.0, false);
                    }
                }
                EntityHandle::Cart(i) => {
                    let (id, kind) = (self.carts[i].id, self.carts[i].kind.id());
                    let vanilla = self.saved_refuses_damage(id, "minecraft:lightning_bolt", false);
                    if !self.native_nonliving_invulnerable(id, kind, source, vanilla) {
                        self.hurt_cart(i, 5.0, false, false, CartHit::default());
                    }
                }
                EntityHandle::Orb(i) => {
                    let id = self.orbs[i].id;
                    let vanilla = self.saved_refuses_damage(id, "minecraft:lightning_bolt", false);
                    if !self.native_nonliving_invulnerable(
                        id,
                        "minecraft:experience_orb",
                        source,
                        vanilla,
                    ) && self.orbs[i].hurt(5.0)
                    {
                        self.orbs.remove(i);
                    }
                }
                EntityHandle::Projectile(i) => {
                    let p = self.creatures.projectiles[i].clone();
                    if matches!(
                        p.kind,
                        horizon_client::projectiles::ProjectileKind::ShulkerBullet { .. }
                    ) {
                        let at = [p.position.x, p.position.y, p.position.z];
                        let p = self.remove_projectile_at(i);
                        self.audio
                            .play("minecraft:entity.shulker_bullet.hurt", Some(at), 1.0, 1.0);
                        if let Some(ty) = horizon_client::particles::ParticleType::from_name("crit")
                        {
                            let options = horizon_client::particles::ParticleOptions::simple(ty);
                            self.particles
                                .send_particles(&options, at, [0.2, 0.2, 0.2], 0.0, 15);
                            self.lan_level_particles(&options, at, [0.2, 0.2, 0.2], 0.0, 15, None);
                        }
                        self.shulker_bullet_destroyed(&p);
                    }
                }
                _ => {}
            }
        }
        self.native_leaves_flush();
        let strike_players = move |g: &mut Self| {
            if let Some(p) = g.player.as_ref().map(|p| p.position)
                && gp::entity_meets_strike(strike, [p.x, p.y, p.z], 0.3, 1.8)
                && g.lightning_may_strike(g.own_entity_id() as u32, bolt)
            {
                if let Some(p) = g.player.as_mut() {
                    p.fire_ticks += 1;
                    if p.fire_ticks == 0
                        && let Err(error) = p.ignite_for_ticks(160)
                    {
                        g.error = Some(error.into());
                    }
                }
                g.hurt_player_by("minecraft:lightning_bolt", 5.0);
            }
        };
        strike_players(self);
        self.each_guest_hit(strike_players);
        let mut left = self.thunder_count(strike, ThunderHit::Item);
        for h in self.entity_handles_rev() {
            if left == 0 {
                break;
            }
            let EntityHandle::Item(i) = h else { continue };
            if !self.thunder_struck(h, strike, ThunderHit::Item) {
                continue;
            }
            left -= 1;
            let e = &self.dropped[i];
            b.record_hit_item(e.id);
            if !self.lightning_may_strike(e.id, bolt) {
                continue;
            }
            let e = &mut self.dropped[i];
            e.fire_ticks += 1;
            if e.fire_ticks == 0 {
                e.fire_ticks = 160;
            }
            if e.age < 20 && b.is_spared(e.id) {
                continue;
            }
            let id = e.id;
            self.hurt_item_entity(
                id,
                5.0,
                "minecraft:lightning_bolt",
                Some(Target::Other(bolt)),
                None,
                Some(at),
            );
        }
        self.native_leaves_flush();
        struck
    }

    pub(super) fn bolt_instances(
        &self,
        camera: glam::DVec3,
    ) -> Vec<horizon_client::gfx::lightning::Bolt> {
        self.bolts_in_range(camera).map(bolt_instance).collect()
    }

    pub(super) fn drawn_bolts(
        &self,
        camera: glam::DVec3,
    ) -> Vec<horizon_client::gfx::lightning::Bolt> {
        self.bolts_in_range(camera)
            .filter(|b| !self.render_canceled(b.id))
            .map(bolt_instance)
            .collect()
    }

    fn bolts_in_range(&self, camera: glam::DVec3) -> impl Iterator<Item = &Bolt> {
        let range = 64.0 * self.view_scale();
        self.bolts
            .iter()
            .filter(move |b| glam::DVec3::from(b.at).distance_squared(camera) < range * range)
    }

    pub(super) fn bolt_render_hooks(
        &self,
        camera: glam::DVec3,
        partial: f32,
        out: &mut Vec<horizon_client::mesher::Vertex>,
    ) {
        for b in self.bolts_in_range(camera) {
            if self.mod_entity_pre(camera, out, || {
                let at = b.at.into();
                super::native_thing_draw::Thing::new(
                    b.id,
                    "minecraft:lightning_bolt",
                    partial,
                    at,
                    at,
                )
                .lit(horizon_client::block_entity_render::vertex_light(0xFF))
            }) {
                self.mod_entity_post(camera, out);
            }
        }
    }

    pub(in crate::game) fn lightning_may_strike(&mut self, entity: u32, bolt: u32) -> bool {
        if !self.native_authoritative()
            || !mod_api::__private::listened(mod_api::HookId::EntityStruckByLightning)
        {
            return true;
        }
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return true;
        };
        let mut cancel = false;
        self.native_entity_struck_by_lightning(
            mod_api::EntityRef::new(epoch, entity),
            mod_api::EntityRef::new(epoch, bolt),
            &mut cancel,
        );
        !cancel
    }
}

#[cfg(test)]
#[path = "lightning/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/mob_conversion_state_tests.rs"]
mod mob_conversion_state_tests;
