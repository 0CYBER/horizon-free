//! `OminousItemSpawner`: the item an ominous trial spawner drops on its
//! fight. It floats, growing and turning (`OminousItemSpawnerRenderer`), for
//! 60 to 120 ticks, then falls as an item or is fired straight down as a
//! projectile (`spawnItem`). Saved with its chunk's entities (persist.rs).
use super::Game;
use horizon_assets::item_model::DisplayContext;
use horizon_client::{
    block_entity_render::vertex_light,
    item_render,
    items::ItemStack,
    mesher::Vertex,
    particles::{ParticleOptions, ParticleType},
};
use horizon_core::{geometry::Vec3, random::RandomSource};

/// `TICKS_BEFORE_ABOUT_TO_SPAWN_SOUND`.
const ABOUT_TO_SPAWN: i64 = 36;
/// `OminousItemSpawnerRenderer`: grows over its first 50 ticks, turning 40
/// degrees a tick.
const TICKS_SCALING: f32 = 50.0;
const ROTATION_SPEED: f32 = 40.0;

pub(super) struct OminousItemSpawner {
    /// Entity-owned registration metadata; content clones are detached.
    pub(super) attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    pub(in crate::game) join: horizon_client::join_seq::JoinSeq,
    /// Its entity id: from the entity counter on the server, the server's on
    /// a client.
    pub(super) id: u32,
    /// `DATA_ITEM`; `minecraft:air` stands for `ItemStack.EMPTY`.
    pub(super) item: ItemStack,
    pub(super) position: [f64; 3],
    pub(super) spawn_item_after: i64,
    tick_count: i64,
    random: horizon_core::random::EntityRandom,
    /// Its UUID, and the compound it was loaded from (fields Horizon doesn't
    /// model survive a save).
    pub(super) uuid: [i32; 4],
    pub(super) raw: Option<Box<horizon_core::nbt::Tag>>,
}

horizon_client::impl_joined!(OminousItemSpawner);
horizon_mod_runtime::impl_attachment_lifetime!(OminousItemSpawner);

/// Items implementing `ProjectileItem`, including the trident whose default
/// dispense behavior is a drop.
pub(super) fn projectile(item: &str) -> bool {
    matches!(
        item,
        "minecraft:fire_charge"
            | "minecraft:wind_charge"
            | "minecraft:firework_rocket"
            | "minecraft:experience_bottle"
            | "minecraft:splash_potion"
            | "minecraft:lingering_potion"
            | "minecraft:arrow"
            | "minecraft:spectral_arrow"
            | "minecraft:tipped_arrow"
            | "minecraft:snowball"
            | "minecraft:ice_ball"
            | "minecraft:egg"
            | "minecraft:blue_egg"
            | "minecraft:brown_egg"
            | "minecraft:trident"
    )
}

fn block(p: [f64; 3]) -> [i32; 3] {
    p.map(|v| v.floor() as i32)
}

impl Game<'_> {
    /// `OminousItemSpawner.create` added at `position`. `Entity.<init>` makes its UUID from
    /// its own random.
    pub(super) fn add_ominous_item_spawner(
        &mut self,
        item: ItemStack,
        position: [f64; 3],
        delay: i32,
    ) {
        self.next_entity += 1;
        let (random, uuid) = horizon_client::mobs::living_random();
        self.ominous_spawners.push(OminousItemSpawner {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: self.next_entity,
            item,
            position,
            spawn_item_after: i64::from(delay),
            tick_count: 0,
            random,
            uuid,
            raw: None,
        });
    }
    /// A saved spawner, as `readAdditionalSaveData` leaves it: its tick
    /// count starts again from 0.
    pub(super) fn load_ominous_item_spawner(&mut self, tag: horizon_core::nbt::Tag) {
        self.load_ominous_item_spawner_transferred(tag, None);
    }
    pub(super) fn load_ominous_item_spawner_transferred(
        &mut self,
        mut tag: horizon_core::nbt::Tag,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        let Some((item, at, spawn_item_after)) =
            horizon_client::entity_nbt::ominous_item_spawner_from_nbt(&tag)
        else {
            return;
        };
        let mut item = item;
        self.clean_stack(&mut item);
        self.next_entity += 1;
        let id = self.next_entity;
        // Its constructor draws a UUID even when the saved one replaces it.
        let (random, made_uuid) = horizon_client::mobs::living_random();
        let saved = Some(horizon_client::entity_nbt::uuid(&tag).unwrap_or(made_uuid));
        // Its saved UUID and the attachments saved under it (#7398).
        if let Some(state) = transferred {
            self.adopt_transferred_entity_state(id, state);
        }
        self.remember_uuid(id, saved, &tag);
        // Entity.load's `setXRot` keeps the pitch in -90..90 and its `setRot`
        // takes both `% 360`; the save writes the rotation back from this tag.
        let [yaw, pitch] = horizon_client::entity_nbt::rotation(&tag);
        let (yaw, pitch) = (yaw % 360.0, (pitch % 360.0).clamp(-90.0, 90.0));
        let floats = [yaw, pitch].map(|v| horizon_core::nbt::Tag::Float(v.to_bits()));
        if let horizon_core::nbt::Tag::Compound(map) = &mut tag {
            map.insert(
                "Rotation".into(),
                horizon_core::nbt::Tag::List(floats.into()),
            );
        }
        let uuid = self.uuid_for(id);
        self.ominous_spawners.push(OminousItemSpawner {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            item,
            position: [at.x, at.y, at.z],
            spawn_item_after,
            tick_count: 0,
            random,
            uuid,
            raw: Some(Box::new(tag)),
        });
    }
    /// Every item spawner's tick: `commonTick`'s count, `tickServer` (the
    /// warning sound, then the item) and `tickClient` (particles every 5
    /// game ticks).
    pub(super) fn tick_ominous_item_spawners(&mut self) {
        let mut spawners = self.ominous_spawners.lift();
        #[cfg(test)]
        super::entity::taken_pass_tests::after_take(self);
        // ServerLevel.tick: only entities in entity-ticking chunks tick.
        let ticking = self.entity_ticking_area();
        spawners.retain_mut(|s| {
            if !ticking(s.position[0].floor() as i32, s.position[2].floor() as i32) {
                return true;
            }
            // Entity.baseTick: the loaded PortalCooldown and Fire count down.
            if let Some(raw) = s.raw.as_deref_mut() {
                horizon_client::entity_nbt::count_down_portal_cooldown(raw);
                horizon_client::entity_nbt::count_down_fire(raw);
            }
            s.tick_count += 1;
            let at = block(s.position);
            let center = at.map(|v| f64::from(v) + 0.5);
            if s.tick_count == s.spawn_item_after - ABOUT_TO_SPAWN {
                self.audio.play_on(
                    6, // SoundSource.NEUTRAL, as OminousItemSpawner.tickServer selects.
                    "minecraft:block.trial_spawner.about_to_spawn_item",
                    Some(center),
                    1.0,
                    1.0,
                );
            }
            if s.tick_count >= s.spawn_item_after {
                self.spawn_ominous_item(s);
                return self.forget_finished_spawner(s.id);
            }
            if self.world.game_time % 5 == 0 {
                self.ominous_spawner_particles(s.position);
            }
            true
        });
        self.ominous_spawners.restore(
            spawners,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
    }
    /// `handleAddEntity` for a spawner a server sent: its item comes with the
    /// entity data (`ItemStack.EMPTY` until then, which draws nothing).
    pub(super) fn add_remote_ominous_item_spawner(&mut self, id: u32, position: [f64; 3]) {
        self.ominous_spawners.push(OminousItemSpawner {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            item: ItemStack::new("minecraft:air", 1),
            position,
            spawn_item_after: 0,
            tick_count: 0,
            random: horizon_client::mobs::entity_random(
                id,
                Vec3::new(position[0], position[1], position[2]),
            ),
            uuid: [0; 4],
            raw: None,
        });
    }
    /// `OminousItemSpawner.tick` on a client: `tickCount` and `tickClient`,
    /// the particles every 5 game ticks; only the server spawns the item.
    pub(super) fn tick_remote_ominous_item_spawners(&mut self) {
        let at: Vec<[f64; 3]> = self.ominous_spawners.iter().map(|s| s.position).collect();
        self.ominous_spawners.for_each_mut(|s| s.tick_count += 1);
        if self.world.game_time % 5 == 0 {
            for position in at {
                self.ominous_spawner_particles(position);
            }
        }
    }
    /// `spawnItem`: a projectile shot down, or an item entity; level event
    /// 3021 and the entity_place game event.
    fn spawn_ominous_item(&mut self, s: &mut OminousItemSpawner) {
        // An empty item spawns nothing, and no event marks it.
        if &*s.item.item == "minecraft:air" {
            return;
        }
        let at = block(s.position);
        let p = s.position;
        if projectile(&s.item.item) {
            // `OminousItemSpawner.spawnProjectile` takes the first shooting method,
            // even after a drop. Its position and downward direction are fixed.
            let methods = self.stack_dispense_behaviors(&s.item);
            let shot = methods.iter().find_map(|method| match method {
                horizon_client::dispense_behavior::Behavior::ShootProjectile(shot) => Some(shot),
                _ => None,
            });
            if let Some(sound) = shot.and_then(|config| config.sound.as_ref()) {
                self.audio.play_on_with_range(
                    horizon_client::sound_engine::NEUTRAL,
                    &sound.id,
                    Some(p),
                    sound.volume.sample(&mut s.random),
                    sound.pitch.sample(&mut s.random),
                    sound.fixed_range,
                );
            }
            let (power, uncertainty) =
                shot.map_or((1.1, 6.0), |shot| (shot.power, shot.uncertainty));
            let from = Vec3::new(p[0], p[1], p[2]);
            let down = [0.0, -1.0, 0.0];
            if &*s.item.item == "minecraft:trident" {
                self.shoot_trident_item(from, down, &s.item, power, uncertainty, Some(s.uuid));
            } else {
                self.shoot_projectile_item(from, down, &s.item, power, uncertainty);
            }
        } else {
            self.spawn_item_own(s.item.clone(), p, 0);
        }
        self.level_event_at(3021, at, 1);
        self.post_block_game_event("minecraft:entity_place", at, None, None);
    }
    /// `OminousItemSpawner.addParticles`: one to three ominous spawning
    /// particles from the spawner out to points around it.
    fn ominous_spawner_particles(&mut self, at: [f64; 3]) {
        let options = ParticleOptions::simple(ParticleType::OminousSpawning);
        let r = self.particles.random();
        let count = r.next_int_between_inclusive(1, 3).unwrap_or(1);
        let mut flights = Vec::new();
        for _ in 0..count {
            let mut spread = || 0.4 * (r.next_gaussian() - r.next_gaussian());
            let from = [at[0] + spread(), at[1] + spread(), at[2] + spread()];
            flights.push([from[0] - at[0], from[1] - at[1], from[2] - at[2]]);
        }
        for v in flights {
            self.particles.add(&options, at, v);
        }
    }
    /// `OminousItemSpawnerRenderer`: the item, full bright, growing over its
    /// first 50 ticks and turning.
    pub(super) fn ominous_item_spawner_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&OminousItemSpawner, &mut Vec<Vertex>) + '_ {
        move |s, out| {
            self.mark_entity(out.len(), "minecraft:ominous_item_spawner");
            let at = glam::DVec3::from_array(s.position);
            if at.distance_squared(camera) >= 64.0 * 64.0 {
                return;
            }
            if !self.mod_entity_pre(camera, out, || {
                super::native_thing_draw::Thing::new(
                    s.id,
                    "minecraft:ominous_item_spawner",
                    alpha as f32,
                    at,
                    at,
                )
                .aged(s.tick_count as f32)
                .lit(vertex_light(0xFF))
            }) {
                return;
            }
            let state = self.resolve_item(&s.item, DisplayContext::Ground, None, 0);
            if state.is_empty() {
                return;
            }
            let age = s.tick_count as f32 + alpha as f32;
            let scale = if age <= TICKS_SCALING {
                age.min(TICKS_SCALING) / TICKS_SCALING
            } else {
                1.0
            };
            let spin = (age * ROTATION_SPEED).rem_euclid(360.0);
            let pose = glam::Mat4::from_translation((at - camera).as_vec3())
                * glam::Mat4::from_scale(glam::Vec3::splat(scale))
                * glam::Mat4::from_rotation_y(spin.to_radians());
            let seed =
                i64::from(self.pack.item_renderer.item_id(&s.item.item)) + i64::from(s.item.damage);
            for copy in item_render::cluster_poses(
                &state,
                pose,
                item_render::rendered_amount(s.item.count),
                seed,
            ) {
                self.submit_item_world(&state, copy, vertex_light(0xFF), out);
            }
        }
    }
}

#[cfg(test)]
mod projectile_tests;
#[cfg(test)]
mod warning_tests;

#[cfg(test)]
mod saved_item_tests {
    use crate::game::game_tests::tests::server_game;
    use horizon_client::items::ItemStack;

    /// A saved spawner's item is taken in against the world's item prototypes, so
    /// the item it spawns stacks with the player's.
    #[test]
    #[ignore = "daily"]
    fn a_saved_spawners_item_is_the_worlds_stack() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.build_registries();
        let tag = horizon_core::nbt::parse_snbt(concat!(
            r#"{id:"minecraft:ominous_item_spawner",Pos:[0.5d,70d,0.5d],spawn_item_after_ticks:60L,"#,
            r#"item:{id:"minecraft:iron_ore",count:3,components:{"minecraft:max_stack_size":64}}}"#
        ))
        .unwrap()
        .0;
        game.load_ominous_item_spawner(tag);
        let item = (&game.ominous_spawners)
            .into_iter()
            .last()
            .map(|s| s.item.clone());
        assert_eq!(item, Some(ItemStack::new("minecraft:iron_ore", 3)));
    }
}
