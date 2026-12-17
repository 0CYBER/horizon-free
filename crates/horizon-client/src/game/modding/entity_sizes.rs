//! `entity_size` (`EntityEvent.Size`): vanilla's `Entity.refreshDimensions` lets a listener
//! change the size it just computed, whenever the pose changes and from the constructor.
//! Horizon computes an entity's size from its state (`Mob::dims`, per-family `dims`) and keeps
//! a player's in its body (`PlayerMotion::refresh_dimensions`), so the hook is asked here
//! instead: a pass tells it each entity whose pose or vanilla size changed since it was last
//! asked (or that was never asked, the constructor's call), and keeps the answer on the entity
//! (`pose::SizeAnswer`) for as long as that pose and vanilla size hold. On the server, mobs and
//! armor stands are asked before and after their ticks, the other simulated entity families
//! before theirs, a guest's body once per server tick, and on a client its own body after its
//! tick.

use super::Game;
use horizon_client::pose::{Dimensions, SizeAnswer};
use mod_api::{EntityRef, Pose};

impl Game<'_> {
    /// Ask `entity_size` for an entity whose vanilla size in `pose` is `vanilla`, unless
    /// `previous` was already asked for both. `None`: nothing to ask, keep `previous`.
    fn ask_entity_size(
        &self,
        id: u32,
        pose: Pose,
        vanilla: [f32; 3],
        previous: Option<SizeAnswer>,
    ) -> Option<SizeAnswer> {
        if previous.is_some_and(|answer| answer.asked(pose, vanilla)) {
            return None;
        }
        let entity = EntityRef::new(self.native_lifecycle.epoch()?, id);
        // `getOldSize`: the size it had (the last answer's, or vanilla's on the first ask).
        let old = previous.map_or(vanilla, |answer| answer.effective());
        let mut size = vanilla;
        self.native_entity_size(entity, pose, old, &mut size);
        // Bound mod answers once, before collision/pathfinding consume them. 32 blocks
        // exceeds even the dragon's natural width (16), while capping a path node's
        // bounding-box scan at 33^3 cells and keeping integer extents representable.
        // Invalid answers retain vanilla size, just like non-finite answers.
        let usable = size
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0 && *v <= 32.0);
        Some(SizeAnswer {
            pose,
            vanilla,
            size: (usable && size != vanilla).then_some(size),
        })
    }

    /// The server's mobs whose pose or size changed since they were last asked.
    pub(super) fn native_mob_sizes(&mut self) {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        for i in 0..self.mobs.len() {
            let m = &self.mobs[i];
            let (id, pose, vanilla, previous) = (m.id, m.pose(), m.vanilla_dims(), m.size_answer);
            if let Some(answer) = self.ask_entity_size(id, pose, vanilla, previous)
                && let Some(m) = self.mobs.get_mut(i)
                && m.id == id
            {
                m.size_answer = Some(answer);
            }
        }
    }

    /// Ask `entity_size` for every server entity in a `JoinList` whose standing vanilla size
    /// changed since it was last asked.
    fn ask_list_sizes<T>(
        &mut self,
        list: impl Fn(&Self) -> &[T],
        read: impl Fn(&T) -> (u32, [f32; 3], Option<SizeAnswer>),
        write: impl Fn(&mut Self, usize, SizeAnswer),
    ) {
        if !self.is_logical_server() || !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        let len = list(self).len();
        for i in 0..len {
            let (id, vanilla, previous) = read(&list(self)[i]);
            if id == 0 {
                continue;
            }
            if let Some(answer) = self.ask_entity_size(id, Pose::Standing, vanilla, previous)
                && list(self).get(i).is_some_and(|e| read(e).0 == id)
            {
                write(self, i, answer);
            }
        }
    }

    pub(super) fn native_item_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.dropped,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.dropped.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_orb_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.orbs,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.orbs.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_boat_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.boats,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.boats.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_cart_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.carts,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.carts.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_projectile_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.creatures.projectiles,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| {
                g.creatures
                    .projectiles
                    .update(i, |e| e.size_answer = Some(answer))
            },
        );
    }

    pub(super) fn native_armor_stand_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.armor_stands,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| {
                g.armor_stands.update(i, |e| {
                    e.size_answer = Some(answer);
                    // A new box can reach fluid without changing the section stamp.
                    e.rest = None;
                })
            },
        );
    }

    pub(super) fn native_tnt_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.tnts,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.tnts.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_falling_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.falling,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.falling.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    /// Experience orbs, primed TNT and falling blocks, before `run_ordered_ticks`.
    pub(super) fn native_ordered_entity_sizes(&mut self) {
        if !self.is_logical_server() || !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        self.native_orb_sizes();
        self.native_tnt_sizes();
        self.native_falling_sizes();
    }

    pub(super) fn native_rocket_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.rockets,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.rockets.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_trident_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.tridents,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.tridents.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_painting_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.paintings,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.paintings.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_item_frame_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.item_frames,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.item_frames.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    pub(super) fn native_cushion_sizes(&mut self) {
        self.ask_list_sizes(
            |g| &g.cushions,
            |e| (e.id, e.vanilla_dims(), e.size_answer),
            |g, i, answer| g.cushions.update(i, |e| e.size_answer = Some(answer)),
        );
    }

    /// A body's pose or size changed since it was last asked: ask, and size it by the answer.
    fn ask_body_size(
        &self,
        id: u32,
        body: &horizon_client::motion::PlayerMotion,
    ) -> Option<SizeAnswer> {
        let vanilla = body.pose.dimensions(body.scale).to_array();
        self.ask_entity_size(id, body.pose.into(), vanilla, body.size_answer)
    }

    fn apply_body_size(body: &mut horizon_client::motion::PlayerMotion, answer: SizeAnswer) {
        body.size_answer = Some(answer);
        body.dimensions = Dimensions::from_array(answer.effective());
    }

    /// The client's own body, after its tick (`LocalPlayer.tick` set its pose).
    pub(super) fn native_local_player_size(&mut self) {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        let Some(id) = self.remote.as_ref().map(|remote| remote.entity_id as u32) else {
            return;
        };
        let Some(answer) = self
            .player
            .as_ref()
            .and_then(|body| self.ask_body_size(id, body))
        else {
            return;
        };
        if let Some(body) = self.player.as_mut() {
            Self::apply_body_size(body, answer);
        }
    }

    /// Each guest's body on the server, once a tick.
    pub(super) fn native_guest_sizes(&mut self) {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let asked: Vec<(u32, SizeAnswer)> = host
            .hub
            .guests
            .as_slice()
            .iter()
            .filter_map(|guest| {
                let body = guest.motion.as_deref()?;
                Some((
                    guest.conn,
                    self.ask_body_size(guest.entity_id as u32, body)?,
                ))
            })
            .collect();
        for (conn, answer) in asked {
            if let Some(body) = self
                .lan
                .as_mut()
                .and_then(|host| host.hub.guests.motion_mut(conn))
            {
                Self::apply_body_size(body, answer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::with_game;
    use mod_api::{EntitySizeEvent, Hooks, Host, Pose};
    use std::sync::{Arc, Mutex};

    type Calls = Arc<Mutex<Vec<(Pose, [f32; 3], [f32; 3])>>>;

    struct Grow(Calls);

    #[mod_api::__subscriptions]
    impl Hooks for Grow {
        fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
            self.0
                .lock()
                .unwrap()
                .push((event.pose, event.old_size, *event.size));
            event.size[0] *= 2.0;
            event.size[1] *= 2.0;
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_listeners_size_sizes_the_mobs_box_until_vanilla_changes_it() {
        let calls = Calls::default();
        let mods = vec![mod_api::ModEntry::new(
            "grow",
            Box::new(Grow(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let id = game
                    .spawn_mob_spawned(
                        "cow",
                        [1.0, 70.0, 3.0],
                        crate::game::creatures::SpawnSite::Plain,
                    )
                    .unwrap();
                let i = game.mobs.iter().position(|m| m.id == id).unwrap();
                let vanilla = game.mobs[i].vanilla_dims();
                game.native_mob_sizes();
                let grown = [vanilla[0] * 2.0, vanilla[1] * 2.0, vanilla[2]];
                let m = &game.mobs[i];
                assert_eq!((m.width(), m.height()), (grown[0], grown[1]));
                assert_eq!(m.eye_height(), f64::from(vanilla[2]));
                assert!((m.bounds().size().y - f64::from(grown[1])).abs() < 1e-9);
                // Asked once for a pose and vanilla size, from the constructor's.
                game.native_mob_sizes();
                assert_eq!(
                    calls.lock().unwrap().as_slice(),
                    &[(m_pose(game, i), vanilla, vanilla)]
                );
                // Grown down to a baby: asked again, from the size it had.
                horizon_client::mobs::finalize::set_baby(&mut game.mobs[i], true);
                game.native_mob_sizes();
                let calls = calls.lock().unwrap();
                assert_eq!(calls.len(), 2);
                assert_eq!(calls[1].1, grown);
                assert_eq!(calls[1].2, game.mobs[i].vanilla_dims());
            })
        });
    }

    struct SetSize(Arc<Mutex<[f32; 3]>>);

    #[mod_api::__subscriptions]
    impl Hooks for SetSize {
        fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
            *event.size = *self.0.lock().unwrap();
        }
    }

    #[test]
    #[ignore = "daily"]
    fn invalid_size_answers_leave_the_mobs_default_box() {
        let size = Arc::new(Mutex::new([1.0; 3]));
        let mods = vec![mod_api::ModEntry::new(
            "set_size",
            Box::new(SetSize(size.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let id = game
                    .spawn_mob_spawned(
                        "cow",
                        [1.0, 70.0, 3.0],
                        crate::game::creatures::SpawnSite::Plain,
                    )
                    .unwrap();
                let i = game.mobs.iter().position(|m| m.id == id).unwrap();
                let vanilla = game.mobs[i].vanilla_dims();
                let default_dims = game.mobs[i].dims();
                for invalid in [
                    f32::NAN,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    -1.0,
                    32.001,
                    1e30,
                ] {
                    for axis in 0..3 {
                        let mut answer = vanilla;
                        answer[axis] = invalid;
                        *size.lock().unwrap() = answer;
                        game.mobs[i].size_answer = None;
                        game.native_mob_sizes();
                        let mob = &game.mobs[i];
                        assert_eq!(mob.size_answer.unwrap().effective(), vanilla, "{answer:?}");
                        assert_eq!(mob.dims(), default_dims, "{answer:?}");
                    }
                }
                // The reported crash input must never become a pathfinding extent.
                *size.lock().unwrap() = [1e30; 3];
                game.mobs[i].size_answer = None;
                game.native_mob_sizes();
                assert_eq!(game.mobs[i].dims(), default_dims);
                // Both endpoints are valid: zero-size entities are vanilla too.
                for accepted in [0.0, 32.0] {
                    *size.lock().unwrap() = [accepted; 3];
                    game.mobs[i].size_answer = None;
                    game.native_mob_sizes();
                    assert_eq!(
                        game.mobs[i].dims(),
                        (accepted.into(), accepted.into(), accepted.into())
                    );
                }
                *size.lock().unwrap() = [0.0; 3];
                game.mobs[i].size_answer = None;
                for _ in 0..4 {
                    game.native_mob_sizes();
                    let mob = &game.mobs[i];
                    let path_mob = mob.path_mob(&game.motion.attributes, 2);
                    assert_eq!((path_mob.width, path_mob.height), (0.0, 0.0));
                    let world = game.mob_world_base(&[]);
                    assert!(world.no_collision(mob.bounds()));
                    use horizon_client::mobs::path::{Evaluator, Finder};
                    for evaluator in [Evaluator::Walk, Evaluator::Swim { breach: true }] {
                        let finder = Finder::new(&world, &path_mob, evaluator);
                        let _ = finder.walk_path_type(1, 70, 3);
                        let _ = finder.find(&[[3, 70, 3]], 8.0, 0, 32);
                    }
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn partial_collision_sizes_complete_navigation() {
        // Resource loading and the shared mod fixture lock are not navigation.
        // Start the deadline only once the fixture is ready, while keeping it
        // outside the worker so a saturated collision loop still fails boundedly.
        let (ready, started) = std::sync::mpsc::channel();
        let (done, result) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let size = Arc::new(Mutex::new([0.0; 3]));
            let mods = vec![mod_api::ModEntry::new(
                "set_size",
                Box::new(SetSize(size.clone())),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_game(|game| {
                    ready.send(()).unwrap();
                    use horizon_client::mobs::path::{Evaluator, Finder, PathType};
                    game.world
                        .chunks
                        .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
                    let registry = &game.pack.assets.registry;
                    let stone = registry.default_state("minecraft:stone").unwrap();
                    let fence = registry.default_state("minecraft:oak_fence").unwrap();
                    for x in 0..4 {
                        for z in 0..4 {
                            game.world.set(x, 69, z, stone).unwrap();
                        }
                    }
                    game.world.set(0, 70, 0, fence).unwrap();
                    // At the block corner, even subnormal widths remain represented
                    // in the box's x/z extents; the fence post is not on the route.
                    let id = game
                        .spawn_mob_spawned(
                            "cow",
                            [0.0, 70.0, 0.0],
                            crate::game::creatures::SpawnSite::Plain,
                        )
                        .unwrap();
                    let i = game.mobs.iter().position(|m| m.id == id).unwrap();
                    let vanilla = game.mobs[i].vanilla_dims();
                    for answer in [[0.0; 3], [1e-30; 3], [1e-45; 3], vanilla] {
                        *size.lock().unwrap() = answer;
                        game.mobs[i].size_answer = None;
                        game.native_mob_sizes();
                        let mut mob = game.mobs[i].path_mob(&game.motion.attributes, 2);
                        mob.on_ground = true;
                        let world = game.mob_world_base(&[]);
                        let finder = Finder::new(&world, &mob, Evaluator::Walk);
                        assert_eq!(finder.walk_path_type(0, 70, 0), PathType::Fence);
                        let path = finder.find(&[[2, 70, 0]], 8.0, 0, 32);
                        assert!(path.is_some(), "{answer:?}");
                    }
                    let id = game
                        .spawn_mob_spawned(
                            "silverfish",
                            [0.99, 70.0, 0.921591],
                            crate::game::creatures::SpawnSite::Plain,
                        )
                        .unwrap();
                    let i = game.mobs.iter().position(|m| m.id == id).unwrap();
                    game.mobs[i].extra.model_scale = 0.0625;
                    *size.lock().unwrap() = game.mobs[i].vanilla_dims();
                    game.native_mob_sizes();
                    let mut mob = game.mobs[i].path_mob(&game.motion.attributes, 2);
                    mob.on_ground = true;
                    assert!((mob.width - 0.025).abs() < 1e-8);
                    assert!((mob.height - 0.01875).abs() < 1e-8);
                    let world = game.mob_world_base(&[]);
                    let finder = Finder::new(&world, &mob, Evaluator::Walk);
                    assert_eq!(finder.walk_path_type(0, 70, 0), PathType::Fence);
                    assert!(finder.find(&[[-1, 70, 0]], 8.0, 0, 32).is_some());
                });
            });
            done.send(()).unwrap();
        });
        started.recv().expect("navigation fixture must initialize");
        result
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("partial-collision navigation must finish within 30 seconds");
        worker.join().unwrap();
    }

    fn m_pose(game: &crate::game::Game<'_>, i: usize) -> Pose {
        game.mobs[i].pose()
    }

    #[test]
    #[ignore = "daily"]
    fn every_simulated_entity_family_takes_a_listeners_size() {
        use horizon_client::{
            entities::{ArmorStand, Cushion, ExperienceOrb, ItemEntity, ItemFrame, Painting},
            items::ItemStack,
            projectiles::{Projectile, ProjectileKind},
        };
        use horizon_core::{geometry::Vec3, position::BlockPos, random::EntityRandom};
        use horizon_gameplay::{
            boats::Boat,
            fireworks::Rocket,
            minecarts::{CartKind, Minecart},
            tnt::PrimedTnt,
            trident::ThrownTrident,
        };

        let calls = Calls::default();
        let mods = vec![mod_api::ModEntry::new(
            "grow",
            Box::new(Grow(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let mut next_id = 10_000u32;
                let mut alloc = || {
                    next_id += 1;
                    next_id
                };
                let at = Vec3::new(4.0, 70.0, 4.0);
                let entity_ref = |game: &crate::game::Game<'_>, id: u32| {
                    mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), id)
                };
                let assert_box_size = |game: &crate::game::Game<'_>, id: u32, w: f32, h: f32| {
                    let [lo, hi] = game.entity_bounding_box(entity_ref(game, id)).unwrap();
                    assert!(
                        ((hi[0] - lo[0]) - f64::from(w)).abs() < 1e-6,
                        "id={id} width got {} expected {w}",
                        hi[0] - lo[0]
                    );
                    assert!(
                        ((hi[1] - lo[1]) - f64::from(h)).abs() < 1e-6,
                        "id={id} height got {} expected {h}",
                        hi[1] - lo[1]
                    );
                };

                // 1. Dropped item
                let item_id = alloc();
                game.dropped.push(ItemEntity {
                    attachment_lifetime: Default::default(),
                    rotation: [0.0, 0.0],
                    join: Default::default(),
                    section_order: 0,
                    health: 5,
                    fire_ticks: 0,
                    id: item_id,
                    stack: ItemStack::new("minecraft:stone", 1),
                    thrower: None,
                    target: None,
                    position: at,
                    previous: at,
                    velocity: Vec3::ZERO,
                    on_ground: true,
                    fall_distance: 0.0,
                    age: 0,
                    pickup_delay: 0,
                    bob_offset: 0.0,
                    ticks: 0,
                    needs_sync: false,
                    stuck: Vec3::ZERO,
                    was_touching_water: false,
                    no_gravity: false,
                    vertical_collision: false,
                    horizontal_collision: false,
                    random: EntityRandom::own(horizon_client::random_source::entity()),
                    support: Default::default(),
                    size_answer: None,
                });
                let item_vanilla = game.dropped.last().unwrap().vanilla_dims();
                game.native_item_sizes();
                assert_box_size(game, item_id, item_vanilla[0] * 2.0, item_vanilla[1] * 2.0);
                // Re-asking with same vanilla size does not re-fire.
                let before = calls.lock().unwrap().len();
                game.native_item_sizes();
                assert_eq!(calls.lock().unwrap().len(), before);

                // 2. Experience orb
                let orb_id = alloc();
                game.orbs.push(ExperienceOrb {
                    attachment_lifetime: Default::default(),
                    rotation: [0.0, 0.0],
                    join: Default::default(),
                    section_order: 0,
                    id: orb_id,
                    position: at,
                    previous: at,
                    velocity: Vec3::ZERO,
                    value: 1,
                    age: 0,
                    on_ground: true,
                    count: 1,
                    ticks: 0,
                    health: 5,
                    air: 300,
                    no_gravity: false,
                    following: None,
                    fire_ticks: 0,
                    fall_distance: 0.0,
                    support: Default::default(),
                    size_answer: None,
                });
                let orb_vanilla = game.orbs.last().unwrap().vanilla_dims();
                game.native_orb_sizes();
                assert_box_size(game, orb_id, orb_vanilla[0] * 2.0, orb_vanilla[1] * 2.0);

                // 3. Boat (including picking via boat_hit)
                let boat_id = alloc();
                game.boats.push(Boat::new(boat_id, "oak".into(), at, 0.0));
                let boat_vanilla = game.boats.last().unwrap().vanilla_dims();
                game.native_boat_sizes();
                assert_box_size(game, boat_id, boat_vanilla[0] * 2.0, boat_vanilla[1] * 2.0);

                // 4. Minecart
                let cart_id = alloc();
                game.carts.push(Minecart::new(cart_id, CartKind::Rideable, at));
                let cart_vanilla = game.carts.last().unwrap().vanilla_dims();
                game.native_cart_sizes();
                assert_box_size(game, cart_id, cart_vanilla[0] * 2.0, cart_vanilla[1] * 2.0);

                // 5. Projectile (large fireball — also pickable via redirectable_hit)
                let proj_id = alloc();
                let mut proj = Projectile::new(ProjectileKind::LargeFireball { power: 1 }, at, None);
                proj.id = proj_id;
                let proj_vanilla = proj.vanilla_dims();
                game.creatures.projectiles.push(proj);
                game.native_projectile_sizes();
                assert_box_size(game, proj_id, proj_vanilla[0] * 2.0, proj_vanilla[1] * 2.0);

                // 6. Armor stand + reverting when vanilla size changes (`small` toggled)
                let stand_id = alloc();
                game.armor_stands.push(ArmorStand::new(stand_id, at, 0.0));
                let stand_vanilla = game.armor_stands.last().unwrap().vanilla_dims();
                game.native_armor_stand_sizes();
                assert_box_size(
                    game,
                    stand_id,
                    stand_vanilla[0] * 2.0,
                    stand_vanilla[1] * 2.0,
                );
                let stand_idx = game.armor_stands.len() - 1;
                game.armor_stands.update(stand_idx, |s| s.small = true);
                let small_vanilla = game.armor_stands[stand_idx].vanilla_dims();
                assert_ne!(small_vanilla, stand_vanilla);
                // Before the next pass, changing vanilla size reverts to the new vanilla box.
                assert_box_size(game, stand_id, small_vanilla[0], small_vanilla[1]);
                // Next pass asks again with the new vanilla size.
                game.native_armor_stand_sizes();
                assert_box_size(
                    game,
                    stand_id,
                    small_vanilla[0] * 2.0,
                    small_vanilla[1] * 2.0,
                );

                // 7. Primed TNT
                let tnt_id = alloc();
                game.tnts.push(PrimedTnt {
                    attachment_lifetime: Default::default(),
                    rotation: [0.0, 0.0],
                    join: Default::default(),
                    id: tnt_id,
                    position: at,
                    previous: at,
                    velocity: Vec3::ZERO,
                    fuse: 80,
                    on_ground: true,
                    fall_distance: 0.0,
                    stuck: Vec3::ZERO,
                    in_water: false,
                    owner: None,
                    guest: None,
                    no_gravity: false,
                    power: 4.0,
                    used_portal: false,
                    block_state: None,
                    ticks: 0,
                    support: Default::default(),
                    size_answer: None,
                });
                let tnt_vanilla = game.tnts.last().unwrap().vanilla_dims();
                game.native_tnt_sizes();
                assert_box_size(game, tnt_id, tnt_vanilla[0] * 2.0, tnt_vanilla[1] * 2.0);

                // 8. Falling block
                let falling_id = alloc();
                let sand = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sand")
                    .unwrap();
                game.falling.push(crate::game::FallingBlock {
                    attachment_lifetime: Default::default(),
                    rotation: [0.0, 0.0],
                    join: Default::default(),
                    id: falling_id,
                    state: sand,
                    start_pos: BlockPos::new(4, 70, 4),
                    position: at,
                    previous: at,
                    velocity: Vec3::ZERO,
                    age: 0,
                    no_gravity: false,
                    portal: Default::default(),
                    drop_item: true,
                    fall_distance: 0.0,
                    on_ground: false,
                    stuck: Vec3::ZERO,
                    damage: Default::default(),
                    saved: None,
                    support: Default::default(),
                    size_answer: None,
                });
                let falling_vanilla = game.falling.last().unwrap().vanilla_dims();
                game.native_falling_sizes();
                assert_box_size(
                    game,
                    falling_id,
                    falling_vanilla[0] * 2.0,
                    falling_vanilla[1] * 2.0,
                );

                // 9. Firework rocket
                let rocket_id = alloc();
                game.rockets.push(Rocket::remote(rocket_id, at, Vec3::ZERO));
                let rocket_vanilla = game.rockets.last().unwrap().vanilla_dims();
                game.native_rocket_sizes();
                assert_box_size(
                    game,
                    rocket_id,
                    rocket_vanilla[0] * 2.0,
                    rocket_vanilla[1] * 2.0,
                );

                // 10. Thrown trident
                let trident_id = alloc();
                game.tridents
                    .push(ThrownTrident::remote(trident_id, at, 0.0, 0.0));
                let trident_vanilla = game.tridents.last().unwrap().vanilla_dims();
                game.native_trident_sizes();
                assert_box_size(
                    game,
                    trident_id,
                    trident_vanilla[0] * 2.0,
                    trident_vanilla[1] * 2.0,
                );

                // 11. Painting
                let painting_id = alloc();
                game.paintings.push(Painting {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: painting_id,
                    pos: [4, 70, 4],
                    facing: 0,
                    variant: "minecraft:kebab".into(),
                    width: 1,
                    height: 1,
                    check_interval: 0,
                    size_answer: None,
                });
                let painting_vanilla = game.paintings.last().unwrap().vanilla_dims();
                game.native_painting_sizes();
                assert_box_size(
                    game,
                    painting_id,
                    painting_vanilla[0] * 2.0,
                    painting_vanilla[1] * 2.0,
                );

                // 12. Item frame
                let frame_id = alloc();
                game.item_frames.push(ItemFrame {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: frame_id,
                    pos: [5, 70, 4],
                    facing: 3,
                    glow: false,
                    item: None,
                    rotation: 0,
                    drop_chance: 1.0,
                    fixed: false,
                    invisible: false,
                    check_interval: 0,
                    custom_name: None,
                    random: EntityRandom::own(horizon_client::random_source::entity()),
                    size_answer: None,
                });
                let frame_vanilla = game.item_frames.last().unwrap().vanilla_dims();
                game.native_item_frame_sizes();
                assert_box_size(
                    game,
                    frame_id,
                    frame_vanilla[0] * 2.0,
                    frame_vanilla[1] * 2.0,
                );

                // 13. Cushion
                let cushion_id = alloc();
                game.cushions.push(Cushion {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: cushion_id,
                    position: at,
                    pos: [4, 70, 4],
                    yaw: 0.0,
                    color: 0,
                    check_interval: 0,
                    custom_name: None,
                    size_answer: None,
                });
                let cushion_vanilla = game.cushions.last().unwrap().vanilla_dims();
                game.native_cushion_sizes();
                let (lo, hi) = game.cushions.last().unwrap().bounds();
                assert!(((hi[0] - lo[0]) - f64::from(cushion_vanilla[0] * 2.0)).abs() < 1e-6);
                assert!(((hi[1] - lo[1]) - f64::from(cushion_vanilla[1] * 2.0)).abs() < 1e-6);
            })
        });
    }
}
