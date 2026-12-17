//! Entities ticking for native mods (`native_entity_tick_pre`, `native_entity_tick_post`:
//! NeoForge's `EntityTickEvent.Pre` and `.Post`). A family of entities ticks in its own loop,
//! and the loops of the mobs, items, projectiles, players and unsimulated entities hold their
//! lists or run batch passes, so a family hands its ticking entities to a `TickRound` before
//! the loop and hears the Posts after it — or around each entity's own tick when a mod names
//! its type with `entity_tick_each` / `entity_tick_each_entity`; minecarts, boats, item
//! frames, paintings, thrown tridents, armor stands and general entities ask for each one
//! in turn.
//!
//! Each entity's position writes are filed for `entity_entering_section`
//! (`entity_sections.rs`) while its tick is still running: a round keeps its entities while
//! either hook is listened to.
use super::Game;
use horizon_client::mobs::MobType;
use std::sync::Arc;

/// The type of an entity in a round, as the hooks name it.
#[derive(Clone)]
pub(super) enum TickKind {
    Fixed(&'static str),
    Mob(Arc<MobType>),
    Owned(Box<str>),
}

impl TickKind {
    fn id(&self) -> &str {
        match self {
            Self::Fixed(id) => id,
            Self::Mob(kind) => &kind.id,
            Self::Owned(id) => id,
        }
    }
}

/// The entities of one family in one tick.
#[derive(Default, Clone)]
pub(in crate::game) struct TickRound {
    /// Whether this game is a server the tick hooks hear: otherwise no Pre or Post is told.
    listening: bool,
    /// Whether `entity_entering_section` is listened to on this server: each entity's position
    /// write is filed and told while its tick is still running.
    sections: bool,
    /// Whether any mod requested per-entity Pre/Post delivery for at least one entity type.
    each_any: bool,
    /// Whether any mod requested per-entity Pre/Post delivery for every entity type.
    each_all: bool,
    /// The entities the Pre let through, in order, for the Post.
    ticking: Vec<(u32, TickKind)>,
    /// The entities a Pre canceled.
    canceled: Vec<u32>,
    /// The items whose part ended their tick (`on_entity_item_update`): they are not
    /// canceled, so they still hear their Post.
    halted: Vec<u32>,
}

impl TickRound {
    /// Whether a mod canceled the tick of entity `id`.
    pub(super) fn canceled(&self, id: u32) -> bool {
        !self.canceled.is_empty() && self.canceled.contains(&id)
    }
    /// Record that a per-entity Pre hook canceled entity `id`.
    pub(super) fn cancel(&mut self, id: u32) {
        self.canceled.push(id);
    }
    /// Whether entity type `kind` requested per-entity Pre/Post delivery right around its
    /// own tick (`r.entity_tick_each(kind)` or `r.entity_tick_each_entity()`).
    pub(super) fn each(&self, kind: &str) -> bool {
        self.listening
            && (self.each_all || (self.each_any && mod_api::__private::entity_tick_each_for(kind)))
    }
    /// Whether a part ended the tick of item `id` (`on_entity_item_update`).
    pub(super) fn halted(&self, id: u32) -> bool {
        !self.halted.is_empty() && self.halted.contains(&id)
    }
    /// A part ended the tick of item `id`.
    pub(super) fn halt(&mut self, id: u32) {
        self.halted.push(id);
    }
    /// Whether `entity_entering_section` is listened to: each entity's position updates are filed.
    pub(super) fn sections(&self) -> bool {
        self.sections
    }
    /// Whether `entity_tick_pre`/`entity_tick_post` are listened to on this server.
    pub(super) fn is_listening(&self) -> bool {
        self.listening
    }
    /// Whether any mod requested per-entity Pre/Post delivery on this server.
    pub(super) fn has_each(&self) -> bool {
        self.listening && self.each_any
    }
    /// Whether the round keeps the entities that tick: a mod hears their ticks or their moves.
    pub(super) fn listening(&self) -> bool {
        self.listening || self.sections
    }
    /// The entity `id`, told its Pre, went before it ticked (an item merged into an earlier
    /// one): it hears no Post.
    pub(super) fn not_ticked(&mut self, id: u32) {
        if self.listening() {
            self.ticking.retain(|(other, _)| *other != id);
        }
    }
}

impl Game<'_> {
    /// A round for a family about to tick: on a server only (the server thread or a dedicated
    /// server, never a client), and only while a mod listens
    /// (`native_entity_tick_listened`). Its list is kept between ticks.
    pub(super) fn native_tick_round(&mut self) -> TickRound {
        let server = self.is_logical_server();
        let mut listened = false;
        if server {
            self.native_entity_tick_listened(&mut listened);
        }
        let listening = server && listened;
        let sections = server && self.entity_section_scope().is_some();
        let each_any = listening && mod_api::__private::entity_tick_each_any();
        let each_all = each_any && mod_api::__private::entity_tick_each_all();
        TickRound {
            listening,
            sections,
            each_any,
            each_all,
            ticking: if listening || sections {
                std::mem::take(&mut self.creatures.tick_buffer)
            } else {
                Vec::new()
            },
            canceled: Vec::new(),
            halted: Vec::new(),
        }
    }

    /// `native_entity_tick_pre` for the entity `id` of `kind` about to tick in a family that
    /// hears its Posts together: whether it ticks.
    pub(super) fn native_tick_pre_batch(
        &mut self,
        round: &mut TickRound,
        id: u32,
        kind: TickKind,
    ) -> bool {
        if !round.listening() {
            return true;
        }
        let mut canceled = false;
        if round.listening {
            self.native_entity_tick_pre(self.dim.id(), id, kind.id(), &mut canceled);
        }
        if canceled {
            round.canceled.push(id);
        } else {
            round.ticking.push((id, kind));
        }
        !canceled
    }

    /// `native_entity_tick_post` for each entity the round let through after its position writes
    /// have already filed and told their crossings.
    pub(super) fn native_tick_post_batch(&mut self, mut round: TickRound) {
        if !round.listening() {
            return;
        }
        let dimension = self.dim.id();
        for (id, kind) in &round.ticking {
            if round.listening {
                self.native_entity_tick_post(dimension, *id, kind.id());
            }
        }
        round.ticking.clear();
        self.creatures.tick_buffer = round.ticking;
    }

    /// `native_entity_tick_pre` for one entity about to tick: whether it does.
    pub(super) fn native_tick_pre_one(
        &mut self,
        round: &mut TickRound,
        id: u32,
        kind: &str,
    ) -> bool {
        if !round.listening {
            return true;
        }
        let mut canceled = false;
        self.native_entity_tick_pre(self.dim.id(), id, kind, &mut canceled);
        if canceled {
            round.canceled.push(id);
        }
        !canceled
    }

    /// `native_entity_tick_post` for one entity that ticked, after its move was filed and told.
    pub(super) fn native_tick_post_one(&mut self, round: &TickRound, id: u32, kind: &str) {
        if round.listening {
            self.native_entity_tick_post(self.dim.id(), id, kind);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round() -> TickRound {
        TickRound {
            listening: true,
            ..TickRound::default()
        }
    }

    /// A canceled entity is skipped, and one that went before its tick (an item merged into an
    /// earlier one) hears no Post; a round nobody listens to keeps nothing.
    #[test]
    fn a_round_keeps_the_entities_that_tick() {
        let mut r = round();
        r.ticking.push((1, TickKind::Fixed("minecraft:item")));
        r.ticking.push((2, TickKind::Fixed("minecraft:item")));
        r.canceled.push(3);
        assert!(r.canceled(3));
        assert!(!r.canceled(1));
        r.not_ticked(2);
        let left: Vec<_> = r
            .ticking
            .iter()
            .map(|(id, kind)| (*id, kind.id()))
            .collect();
        assert_eq!(left, [(1, "minecraft:item")]);
        let mut quiet = TickRound::default();
        assert!(!quiet.listening());
        quiet.not_ticked(1);
        assert!(quiet.ticking.is_empty() && !quiet.canceled(1));
    }

    #[test]
    fn entity_tick_each_fires_pre_and_post_around_each_listed_mob_in_order() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        use crate::game::api_values::install_parts;
        use horizon_client::chunk::Chunk;
        use horizon_client::mobs::Mob;
        use horizon_core::geometry::Vec3;
        use mod_api::{
            EntityTickListenedEvent, EntityTickPostEvent, EntityTickPreEvent, Flow, Hooks,
            ModEntry, Mods, Registrar, RegistrationContext, ServerHost,
        };
        use std::sync::{Arc, Mutex};

        struct OrderMod {
            all: bool,
            log: Arc<Mutex<Vec<(u32, &'static str)>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for OrderMod {
            fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
                if self.all {
                    r.entity_tick_each_entity();
                } else {
                    r.entity_tick_each("minecraft:zombie");
                }
            }
            fn entity_tick_listened(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickListenedEvent,
            ) {
                event.listened = true;
            }
            fn entity_tick_pre(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPreEvent<'_>,
            ) -> Flow {
                self.log.lock().unwrap().push((event.entity, "pre"));
                Flow::Continue
            }
            fn entity_tick_post(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPostEvent<'_>,
            ) {
                self.log.lock().unwrap().push((event.entity, "post"));
            }
        }

        let log = Arc::new(Mutex::new(Vec::new()));
        let mods: Mods = vec![ModEntry::new(
            "order_test",
            Box::new(OrderMod {
                all: false,
                log: log.clone(),
            }),
        )]
        .into();
        mod_api::testing::with_parts_scope(|| {
            mod_platform::testing::with_mods(mods.clone(), || {
                let mut resources = None;
                let mut game = crate::game::native_machines::tests::server_game(&mut resources);
                // The rounds run only on an authoritative server.
                game.options.dedicated = Some(Vec::new());
                install_parts(&mods).unwrap();
                assert!(mod_api::__private::entity_tick_each_any());
                assert!(!mod_api::__private::entity_tick_each_all());
                assert!(mod_api::__private::entity_tick_each_for("minecraft:zombie"));
                assert!(!mod_api::__private::entity_tick_each_for("minecraft:cow"));

                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                game.mobs.push(Mob::new(
                    201,
                    zombie.clone(),
                    Vec3::new(2.0, 64.0, 2.0),
                    0.0,
                ));
                game.mobs
                    .push(Mob::new(202, zombie, Vec3::new(4.0, 64.0, 2.0), 0.0));
                for m in game.mobs.iter_mut() {
                    m.invulnerable_time = 5;
                }
                game.tick_creatures().unwrap();

                // Both mobs ran their whole tick (its first step counts this down),
                // not a resumed half-tick after the Pre or Post yield.
                for m in game.mobs.iter() {
                    assert_eq!(m.invulnerable_time, 4, "mob {} did not tick", m.id);
                }

                assert_eq!(
                    *log.lock().unwrap(),
                    vec![(201, "pre"), (201, "post"), (202, "pre"), (202, "post")]
                );
            });
        });
    }

    #[test]
    fn entity_tick_each_fires_post_when_burning_item_dies_on_early_exit() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        use crate::game::api_values::install_parts;
        use horizon_client::chunk::Chunk;
        use horizon_client::entities::ItemEntity;
        use horizon_client::items::ItemStack;
        use horizon_core::geometry::Vec3;
        use mod_api::{
            EntityTickListenedEvent, EntityTickPostEvent, EntityTickPreEvent, Flow, Hooks,
            ModEntry, Mods, Registrar, RegistrationContext, ServerHost,
        };
        use std::sync::{Arc, Mutex};

        struct ItemOrderMod {
            log: Arc<Mutex<Vec<(u32, &'static str)>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for ItemOrderMod {
            fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
                r.entity_tick_each("minecraft:item");
            }
            fn entity_tick_listened(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickListenedEvent,
            ) {
                event.listened = true;
            }
            fn entity_tick_pre(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPreEvent<'_>,
            ) -> Flow {
                self.log.lock().unwrap().push((event.entity, "pre"));
                Flow::Continue
            }
            fn entity_tick_post(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPostEvent<'_>,
            ) {
                self.log.lock().unwrap().push((event.entity, "post"));
            }
        }

        let log = Arc::new(Mutex::new(Vec::new()));
        let mods: Mods = vec![ModEntry::new(
            "item_burn_post_test",
            Box::new(ItemOrderMod { log: log.clone() }),
        )]
        .into();
        mod_api::testing::with_parts_scope(|| {
            mod_platform::testing::with_mods(mods.clone(), || {
                let mut resources = None;
                let mut game = crate::game::native_machines::tests::server_game(&mut resources);
                // The rounds run only on an authoritative server.
                game.options.dedicated = Some(Vec::new());
                install_parts(&mods).unwrap();
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let mut item = ItemEntity::new(
                    301,
                    ItemStack::new("minecraft:stick", 1),
                    Vec3::new(2.0, 64.0, 2.0),
                    Vec3::ZERO,
                    0.0,
                );
                item.health = 1;
                item.fire_ticks = 20;
                game.dropped.push(item);

                game.tick_items();

                assert!(
                    game.dropped.iter().all(|it| it.id != 301),
                    "burning item should be destroyed"
                );
                assert_eq!(*log.lock().unwrap(), vec![(301, "pre"), (301, "post")]);
            });
        });
    }

    #[test]
    fn entity_tick_projectiles_each_cancel_and_target_refresh() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        use crate::game::api_values::install_parts;
        use horizon_client::chunk::Chunk;
        use horizon_client::mobs::Mob;
        use horizon_client::projectiles::{Projectile, ProjectileKind};
        use horizon_core::geometry::Vec3;
        use mod_api::{
            EntityTickListenedEvent, EntityTickPostEvent, EntityTickPreEvent, Flow, Hooks,
            ModEntry, Mods, Registrar, RegistrationContext, ServerHost,
        };
        use std::sync::{Arc, Mutex};

        /// Records the block contacts a projectile sweeps, with the swept
        /// entity's position, and pushes it along +x on each contact.
        #[derive(Clone, Default)]
        struct ContactPart {
            contacts: Arc<Mutex<Vec<([i32; 3], [f64; 3])>>>,
        }
        #[mod_api::horizon_part]
        impl mod_api::BlockPart for ContactPart {
            fn entity_inside(
                &self,
                host: &mut dyn mod_api::LevelRandomHost,
                event: &mut mod_api::EntityInsideEvent<'_>,
            ) {
                let swept = host.swept_entity().map(|s| s.position).unwrap_or_default();
                self.contacts
                    .lock()
                    .unwrap()
                    .push(([event.pos.x, event.pos.y, event.pos.z], swept));
                event.run_after(
                    mod_api::InsideEffect::Freeze,
                    mod_api::EntityWrite::Push([1.0, 0.0, 0.0]),
                );
            }
        }

        struct ProjMod {
            each: bool,
            cancel_id: Option<u32>,
            move_mob_after: Option<(u32, u32, [f64; 3])>,
            log: Arc<Mutex<Vec<(u32, String, &'static str)>>>,
            part: Option<ContactPart>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for ProjMod {
            fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
                if self.each {
                    r.entity_tick_each("minecraft:arrow");
                }
                if let Some(part) = &self.part {
                    let stone = r.block_key("minecraft:stone");
                    r.block_part(stone, part.clone());
                }
            }
            fn entity_tick_listened(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickListenedEvent,
            ) {
                event.listened = true;
            }
            fn entity_tick_pre(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPreEvent<'_>,
            ) -> Flow {
                self.log
                    .lock()
                    .unwrap()
                    .push((event.entity, event.kind.to_owned(), "pre"));
                if self.cancel_id == Some(event.entity) {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
            fn entity_tick_post(
                &self,
                host: &mut dyn ServerHost,
                event: &mut EntityTickPostEvent<'_>,
            ) {
                self.log
                    .lock()
                    .unwrap()
                    .push((event.entity, event.kind.to_owned(), "post"));
                if let Some((after_arrow, mob_id, dest)) = self.move_mob_after
                    && event.entity == after_arrow
                    && let Some(mob) = host.entity(mob_id)
                {
                    let _ = mob.teleport_to(host, dest, None);
                }
            }
        }

        // 1) Named arrows: Pre/Post per arrow, canceling arrow 3 skips its flight and Post,
        //    and moving a zombie in arrow 1's Post lets arrow 2 hit it on the same tick.
        let log = Arc::new(Mutex::new(Vec::new()));
        let mods: Mods = vec![ModEntry::new(
            "proj_each_test",
            Box::new(ProjMod {
                each: true,
                cancel_id: Some(403),
                move_mob_after: Some((401, 450, [2.0, 64.0, 8.0])),
                log: log.clone(),
                part: None,
            }),
        )]
        .into();
        mod_api::testing::with_parts_scope(|| {
            mod_platform::testing::with_mods(mods.clone(), || {
                let mut resources = None;
                let mut game = crate::game::native_machines::tests::server_game(&mut resources);
                game.options.dedicated = Some(Vec::new());
                install_parts(&mods).unwrap();
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));

                let zombie_type = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mut zombie = Mob::new(450, zombie_type, Vec3::new(12.0, 64.0, 12.0), 0.0);
                let start_hp = zombie.health;
                zombie.invulnerable_time = 0;
                game.mobs.push(zombie);

                let arrow_kind = || ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                };
                let mut a1 = Projectile::new(arrow_kind(), Vec3::new(1.0, 65.0, 2.0), None);
                a1.id = 401;
                a1.velocity = Vec3::new(1.0, 0.0, 0.0);
                let mut a2 = Projectile::new(arrow_kind(), Vec3::new(1.0, 65.0, 8.0), None);
                a2.id = 402;
                a2.velocity = Vec3::new(2.0, 0.0, 0.0);
                let mut a3 = Projectile::new(arrow_kind(), Vec3::new(1.0, 65.0, 14.0), None);
                a3.id = 403;
                a3.velocity = Vec3::new(2.0, 0.0, 0.0);
                game.creatures.projectiles.extend([a1, a2, a3]);
                game.next_entity = 500;
                game.ticked_entities_through = 500;

                game.tick_projectiles().unwrap();

                assert_eq!(
                    *log.lock().unwrap(),
                    vec![
                        (401, "minecraft:arrow".to_owned(), "pre"),
                        (401, "minecraft:arrow".to_owned(), "post"),
                        (402, "minecraft:arrow".to_owned(), "pre"),
                        (402, "minecraft:arrow".to_owned(), "post"),
                        (403, "minecraft:arrow".to_owned(), "pre"),
                    ]
                );
                // Canceled arrow 403 did not fly.
                let a3_after = game
                    .creatures
                    .projectiles
                    .iter()
                    .find(|p| p.id == 403)
                    .expect("canceled arrow stays");
                assert_eq!(a3_after.position, Vec3::new(1.0, 65.0, 14.0));
                // Zombie moved in arrow 401's Post was struck by arrow 402 on the same tick.
                let zombie_after = game.mobs.iter().find(|m| m.id == 450).unwrap();
                assert!(
                    zombie_after.health < start_hp,
                    "mob moved in arrow 1 Post should be hit by arrow 2 on the same tick"
                );
            });
        });

        // 2) Unnamed projectiles: batch Pre then batch Post.
        let batch_log = Arc::new(Mutex::new(Vec::new()));
        let batch_mods: Mods = vec![ModEntry::new(
            "proj_batch_test",
            Box::new(ProjMod {
                each: false,
                cancel_id: None,
                move_mob_after: None,
                log: batch_log.clone(),
                part: None,
            }),
        )]
        .into();
        mod_api::testing::with_parts_scope(|| {
            mod_platform::testing::with_mods(batch_mods.clone(), || {
                let mut resources = None;
                let mut game = crate::game::native_machines::tests::server_game(&mut resources);
                game.options.dedicated = Some(Vec::new());
                install_parts(&batch_mods).unwrap();
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));

                let mut s1 =
                    Projectile::new(ProjectileKind::Snowball, Vec3::new(2.0, 65.0, 2.0), None);
                s1.id = 411;
                s1.velocity = Vec3::new(0.5, 0.0, 0.0);
                let mut s2 =
                    Projectile::new(ProjectileKind::Snowball, Vec3::new(2.0, 65.0, 4.0), None);
                s2.id = 412;
                s2.velocity = Vec3::new(0.5, 0.0, 0.0);
                game.creatures.projectiles.extend([s1, s2]);
                game.next_entity = 500;
                game.ticked_entities_through = 500;

                game.tick_projectiles().unwrap();

                assert_eq!(
                    *batch_log.lock().unwrap(),
                    vec![
                        (411, "minecraft:snowball".to_owned(), "pre"),
                        (412, "minecraft:snowball".to_owned(), "pre"),
                        (411, "minecraft:snowball".to_owned(), "post"),
                        (412, "minecraft:snowball".to_owned(), "post"),
                    ]
                );
            });
        });

        // 3) A canceled projectile is out of the contact sweep: arrow 431 sits
        //    in stone but its canceled tick records no contact and takes no
        //    push, while the uncanceled arrow 432 in its own stone block is
        //    swept and pushed.
        let contacts: Arc<Mutex<Vec<([i32; 3], [f64; 3])>>> = Arc::new(Mutex::new(Vec::new()));
        let contact_log: Arc<Mutex<Vec<(u32, String, &'static str)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let mods3: Mods = vec![ModEntry::new(
            "proj_cancel_contact_test",
            Box::new(ProjMod {
                each: true,
                cancel_id: Some(431),
                move_mob_after: None,
                log: contact_log,
                part: Some(ContactPart {
                    contacts: contacts.clone(),
                }),
            }),
        )]
        .into();
        mod_api::testing::with_parts_scope(|| {
            mod_platform::testing::with_mods(mods3.clone(), || {
                // Parts install before the game opens, so it publishes the
                // block index with this part (the entity-inside tests' order).
                install_parts(&mods3).unwrap();
                let mut resources = None;
                let mut game = crate::game::native_machines::tests::server_game(&mut resources);
                game.options.dedicated = Some(Vec::new());
                // The dedicated fixture stops short of the open that resolves
                // parts; publish the by-state part table as with_game does.
                crate::game::native_entity_refs::tests::resolve_parts(&game).unwrap();
                let _ = horizon_client::block_contact::HOOKS
                    .set(crate::game::native_hooks::BLOCK_CONTACT_HOOKS);
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                game.world.set(2, 65, 2, stone).unwrap();
                game.world.set(5, 65, 2, stone).unwrap();

                let resting_arrow = |id: u32, at: Vec3| {
                    let mut a = Projectile::new(
                        ProjectileKind::Arrow {
                            base_damage: 2.0,
                            critical: false,
                            effect: None,
                        },
                        at,
                        None,
                    );
                    a.id = id;
                    a.previous = at;
                    a.velocity = Vec3::ZERO;
                    a
                };
                game.creatures.projectiles.extend([
                    resting_arrow(431, Vec3::new(2.5, 65.0, 2.5)),
                    resting_arrow(432, Vec3::new(5.5, 65.0, 2.5)),
                ]);
                game.next_entity = 500;
                game.ticked_entities_through = 500;

                let dim = game.dim.id();
                horizon_client::block_contact::in_level(Some(dim), || {
                    game.tick_projectiles().unwrap();
                });

                let seen = contacts.lock().unwrap();
                assert!(
                    !seen.iter().any(|(pos, _)| *pos == [2, 65, 2]),
                    "canceled arrow 431 must not be swept: {seen:?}"
                );
                assert!(
                    seen.iter()
                        .any(|(pos, p)| *pos == [5, 65, 2] && p[0] > 4.0 && p[0] < 6.0),
                    "control arrow 432 must be swept: {seen:?}"
                );
                drop(seen);
                let canceled = game
                    .creatures
                    .projectiles
                    .iter()
                    .find(|p| p.id == 431)
                    .expect("canceled arrow stays");
                assert_eq!(
                    canceled.velocity,
                    Vec3::ZERO,
                    "no contact push reaches a canceled projectile"
                );
                let control = game
                    .creatures
                    .projectiles
                    .iter()
                    .find(|p| p.id == 432)
                    .expect("control arrow stays");
                assert!(
                    control.velocity.x > 0.0,
                    "the part's push reaches the uncanceled arrow: {:?}",
                    control.velocity
                );
            });
        });
    }

    #[test]
    fn entity_tick_players_cancel_skips_server_tick_parts_and_keeps_do_tick() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        use crate::game::api_values::install_parts;
        use crate::game::native_item_places::tests::{guest, open_to_lan};
        use mod_api::{
            EntityTickListenedEvent, EntityTickPostEvent, EntityTickPreEvent, Flow, Hooks,
            HostSide, ModEntry, Mods, PlayerTickPostEvent, PlayerTickPreEvent, Registrar,
            RegistrationContext, ServerHost,
        };
        use std::sync::{Arc, Mutex};

        struct PlayerTickMod {
            cancel_entity: u32,
            log: Arc<Mutex<Vec<(u32, &'static str)>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for PlayerTickMod {
            fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
                r.entity_tick_each("minecraft:player");
            }
            fn entity_tick_listened(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickListenedEvent,
            ) {
                event.listened = true;
            }
            fn entity_tick_pre(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPreEvent<'_>,
            ) -> Flow {
                if event.kind == "minecraft:player" {
                    self.log.lock().unwrap().push((event.entity, "entity_pre"));
                    if event.entity == self.cancel_entity {
                        return Flow::Cancel;
                    }
                }
                Flow::Continue
            }
            fn entity_tick_post(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPostEvent<'_>,
            ) {
                if event.kind == "minecraft:player" {
                    self.log.lock().unwrap().push((event.entity, "entity_post"));
                }
            }
            fn player_tick_pre(&self, _host: HostSide<'_>, event: &mut PlayerTickPreEvent) {
                self.log
                    .lock()
                    .unwrap()
                    .push((event.player.entity().id(), "player_pre"));
            }
            fn player_tick_post(&self, _host: HostSide<'_>, event: &mut PlayerTickPostEvent) {
                self.log
                    .lock()
                    .unwrap()
                    .push((event.player.entity().id(), "player_post"));
            }
        }

        let log = Arc::new(Mutex::new(Vec::new()));
        let mods: Mods = vec![ModEntry::new(
            "player_entity_tick_test",
            Box::new(PlayerTickMod {
                cancel_entity: 501,
                log: log.clone(),
            }),
        )]
        .into();
        mod_api::testing::with_parts_scope(|| {
            mod_platform::testing::with_mods(mods.clone(), || {
                let mut resources = None;
                let mut game = crate::game::native_machines::tests::server_game(&mut resources);
                game.options.dedicated = Some(Vec::new());
                install_parts(&mods).unwrap();
                open_to_lan(&mut game);

                let mut g1 = guest(1);
                g1.entity_id = 501;
                g1.uuid = 1001;
                g1.position = [100.0, 64.0, 100.0];
                let mut g2 = guest(2);
                g2.entity_id = 502;
                g2.uuid = 1002;
                g2.position = [100.0, 64.0, 100.0];
                // Give both guests an invalid crafting-table menu at (0, 64, 0) out of reach.
                let host = game.lan.as_mut().unwrap();
                host.owner = Some(crate::game::lan::Owner {
                    uuid: 1001,
                    saved: None,
                });
                host.hub.guests.push(g1);
                host.hub.guests.push(g2);
                *host.menus.entry(1).or_default().crafting.table = Some((
                    1,
                    0,
                    Box::new(horizon_client::menu::Menu::new(
                        horizon_client::menu::Kind::Crafting,
                    )),
                    [0, 64, 0],
                ));
                *host.menus.entry(2).or_default().crafting.table = Some((
                    2,
                    0,
                    Box::new(horizon_client::menu::Menu::new(
                        horizon_client::menu::Kind::Crafting,
                    )),
                    [0, 64, 0],
                ));
                game.sculk.tracker_loaded = true;
                game.sculk.tracker.cooldown_ticks = 10;

                game.tick_guests();
                game.tick_sculk_entities();

                // Canceled guest 1 keeps its invalid table menu and warden cooldown;
                // non-canceled guest 2 had its out-of-reach table menu closed.
                let host = game.lan.as_ref().unwrap();
                assert!(
                    host.menus
                        .get(&1)
                        .and_then(|m| m.crafting.table.as_ref())
                        .is_some(),
                    "canceled player should skip menu stillValid"
                );
                assert!(
                    host.menus
                        .get(&2)
                        .and_then(|m| m.crafting.table.as_ref())
                        .is_none(),
                    "non-canceled player should close invalid menu"
                );
                assert_eq!(
                    game.sculk.tracker.cooldown_ticks, 10,
                    "canceled owner should skip warden spawn tracker tick"
                );
                // Canceled guest 1 still ran doTick (player_pre/player_post) but got no entity_post;
                // guest 2 got entity_pre, player_pre, player_post, entity_post.
                assert_eq!(
                    *log.lock().unwrap(),
                    vec![
                        (501, "entity_pre"),
                        (501, "player_pre"),
                        (501, "player_post"),
                        (502, "entity_pre"),
                        (502, "player_pre"),
                        (502, "player_post"),
                        (502, "entity_post"),
                    ]
                );
            });
        });
    }

    #[test]
    fn entity_tick_unsimulated_entities_each_and_batch() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        use crate::game::api_values::install_parts;
        use crate::game::commands::OtherEntity;
        use horizon_client::chunk::Chunk;
        use horizon_client::join_seq::JoinSeq;
        use horizon_core::geometry::Vec3;
        use mod_api::{
            EntityTickListenedEvent, EntityTickPostEvent, EntityTickPreEvent, Flow, Hooks,
            ModEntry, Mods, Registrar, RegistrationContext, ServerHost,
        };
        use std::sync::{Arc, Mutex};

        struct DisplayMod {
            cancel_id: u32,
            log: Arc<Mutex<Vec<(u32, String, &'static str)>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for DisplayMod {
            fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
                r.entity_tick_each("minecraft:text_display");
            }
            fn entity_tick_listened(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickListenedEvent,
            ) {
                event.listened = true;
            }
            fn entity_tick_pre(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPreEvent<'_>,
            ) -> Flow {
                self.log
                    .lock()
                    .unwrap()
                    .push((event.entity, event.kind.to_owned(), "pre"));
                if event.entity == self.cancel_id {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
            fn entity_tick_post(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPostEvent<'_>,
            ) {
                self.log
                    .lock()
                    .unwrap()
                    .push((event.entity, event.kind.to_owned(), "post"));
            }
        }

        let log = Arc::new(Mutex::new(Vec::new()));
        let mods: Mods = vec![ModEntry::new(
            "unsimulated_tick_test",
            Box::new(DisplayMod {
                cancel_id: 604,
                log: log.clone(),
            }),
        )]
        .into();
        mod_api::testing::with_parts_scope(|| {
            mod_platform::testing::with_mods(mods.clone(), || {
                let mut resources = None;
                let mut game = crate::game::native_machines::tests::server_game(&mut resources);
                game.options.dedicated = Some(Vec::new());
                install_parts(&mods).unwrap();
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));

                let make_other = |id: u32, kind: &str| OtherEntity {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id,
                    kind: kind.to_owned(),
                    position: Vec3::new(2.0, 64.0, 2.0),
                    yaw: 0.0,
                    pitch: 0.0,
                    item_transformation: None,
                    interaction: None,
                    knot_check: None,
                    eye: None,
                };
                game.others.push(make_other(601, "minecraft:text_display"));
                game.others.push(make_other(603, "minecraft:marker"));
                game.others.push(make_other(602, "minecraft:text_display"));
                game.others.push(make_other(604, "minecraft:marker"));

                game.begin_ordered_ticks();
                game.run_ordered_ticks(JoinSeq::MAX, false).unwrap();
                game.tick_unsimulated_others();

                assert_eq!(
                    *log.lock().unwrap(),
                    vec![
                        // Named text displays fire one by one in join order during run_ordered_ticks.
                        (601, "minecraft:text_display".to_owned(), "pre"),
                        (601, "minecraft:text_display".to_owned(), "post"),
                        (602, "minecraft:text_display".to_owned(), "pre"),
                        (602, "minecraft:text_display".to_owned(), "post"),
                        // Unnamed markers fire in batch afterwards; 604 is canceled so gets no Post.
                        (603, "minecraft:marker".to_owned(), "pre"),
                        (604, "minecraft:marker".to_owned(), "pre"),
                        (603, "minecraft:marker".to_owned(), "post"),
                    ]
                );
            });
        });
    }

    #[test]
    fn entity_tick_pre_and_post_cover_frames_paintings_tridents_and_stands() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        use horizon_client::chunk::Chunk;
        use horizon_client::entities::{ArmorStand, ItemFrame, Painting};
        use horizon_core::geometry::Vec3;
        use horizon_gameplay::trident::ThrownTrident;
        use mod_api::{
            EntityTickListenedEvent, EntityTickPostEvent, EntityTickPreEvent, Flow, Hooks,
            ModEntry, Mods, ServerHost,
        };
        use std::sync::{Arc, Mutex};

        const CANCEL_FRAME: u32 = 401;
        const ALLOW_FRAME: u32 = 402;
        const DISCARD_FRAME: u32 = 403;
        const CANCEL_GLOW: u32 = 404;
        const ALLOW_GLOW: u32 = 405;
        const CANCEL_PAINTING: u32 = 406;
        const ALLOW_PAINTING: u32 = 407;
        const DISCARD_PAINTING: u32 = 408;
        const CANCEL_TRIDENT: u32 = 409;
        const ALLOW_TRIDENT: u32 = 410;
        const DESPAWN_TRIDENT: u32 = 411;
        const CANCEL_STAND: u32 = 412;
        const ALLOW_STAND: u32 = 413;

        struct FamilyTickMod {
            cancel: &'static [u32],
            log: Arc<Mutex<Vec<(u32, String, &'static str)>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for FamilyTickMod {
            fn entity_tick_listened(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickListenedEvent,
            ) {
                event.listened = true;
            }
            fn entity_tick_pre(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPreEvent<'_>,
            ) -> Flow {
                self.log
                    .lock()
                    .unwrap()
                    .push((event.entity, event.kind.to_owned(), "pre"));
                if self.cancel.contains(&event.entity) {
                    event.cancelled = true;
                    return Flow::Cancel;
                }
                Flow::Continue
            }
            fn entity_tick_post(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPostEvent<'_>,
            ) {
                self.log
                    .lock()
                    .unwrap()
                    .push((event.entity, event.kind.to_owned(), "post"));
            }
        }

        let make_frame = |id: u32, glow: bool, check_interval: u32| ItemFrame {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            pos: [2, 64, 2],
            facing: 3,
            glow,
            item: None,
            rotation: 0,
            drop_chance: 1.0,
            fixed: false,
            invisible: false,
            check_interval,
            custom_name: None,
            random: horizon_core::random::EntityRandom::own(
                horizon_core::random::LegacyRandom::new(0),
            ),
            size_answer: None,
        };
        let make_painting = |id: u32, check_interval: u32| Painting {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            pos: [2, 64, 2],
            facing: 0,
            variant: Arc::from("minecraft:kebab"),
            width: 1,
            height: 1,
            check_interval,
            size_answer: None,
        };

        let log = Arc::new(Mutex::new(Vec::new()));
        let mods: Mods = vec![ModEntry::new(
            "family_tick_test",
            Box::new(FamilyTickMod {
                cancel: &[
                    CANCEL_FRAME,
                    CANCEL_GLOW,
                    CANCEL_PAINTING,
                    CANCEL_TRIDENT,
                    CANCEL_STAND,
                ],
                log: log.clone(),
            }),
        )]
        .into();

        mod_platform::testing::with_mods(mods, || {
            let mut resources = None;
            let mut game = crate::game::native_machines::tests::server_game(&mut resources);
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));

            // Item frames & glow item frames.
            game.item_frames.push(make_frame(CANCEL_FRAME, false, 99));
            game.item_frames.push(make_frame(ALLOW_FRAME, false, 0));
            game.item_frames.push(make_frame(DISCARD_FRAME, false, 99));
            game.item_frames.push(make_frame(CANCEL_GLOW, true, 99));
            game.item_frames.push(make_frame(ALLOW_GLOW, true, 0));
            game.tick_item_frames();

            assert_eq!(
                game.item_frames
                    .iter()
                    .find(|f| f.id == CANCEL_FRAME)
                    .map(|f| f.check_interval),
                Some(99),
                "cancelled item frame must neither increment check_interval nor discard"
            );
            assert_eq!(
                game.item_frames
                    .iter()
                    .find(|f| f.id == ALLOW_FRAME)
                    .map(|f| f.check_interval),
                Some(1)
            );
            assert!(
                game.item_frames.iter().all(|f| f.id != DISCARD_FRAME),
                "unsupported uncancelled item frame must discard"
            );
            assert_eq!(
                game.item_frames
                    .iter()
                    .find(|f| f.id == CANCEL_GLOW)
                    .map(|f| f.check_interval),
                Some(99)
            );
            assert_eq!(
                game.item_frames
                    .iter()
                    .find(|f| f.id == ALLOW_GLOW)
                    .map(|f| f.check_interval),
                Some(1)
            );

            // Paintings.
            game.paintings.push(make_painting(CANCEL_PAINTING, 99));
            game.paintings.push(make_painting(ALLOW_PAINTING, 0));
            game.paintings.push(make_painting(DISCARD_PAINTING, 99));
            game.tick_paintings();

            assert_eq!(
                game.paintings
                    .iter()
                    .find(|p| p.id == CANCEL_PAINTING)
                    .map(|p| p.check_interval),
                Some(99),
                "cancelled painting must neither increment check_interval nor discard"
            );
            assert_eq!(
                game.paintings
                    .iter()
                    .find(|p| p.id == ALLOW_PAINTING)
                    .map(|p| p.check_interval),
                Some(1)
            );
            assert!(
                game.paintings.iter().all(|p| p.id != DISCARD_PAINTING),
                "unsupported uncancelled painting must discard"
            );

            // Thrown tridents.
            let mut cancel_trident =
                ThrownTrident::remote(CANCEL_TRIDENT, Vec3::new(2.5, 64.5, 2.5), 0.0, 0.0);
            cancel_trident.velocity = Vec3::new(1.0, 0.0, 0.0);
            let mut allow_trident =
                ThrownTrident::remote(ALLOW_TRIDENT, Vec3::new(2.5, 64.5, 2.5), 0.0, 0.0);
            allow_trident.velocity = Vec3::new(1.0, 0.0, 0.0);
            let mut despawn_trident =
                ThrownTrident::remote(DESPAWN_TRIDENT, Vec3::new(2.5, 64.5, 2.5), 0.0, 0.0);
            despawn_trident.in_ground = true;
            despawn_trident.no_physics = true;
            despawn_trident.life = 1199;
            game.tridents.push(cancel_trident);
            game.tridents.push(allow_trident);
            game.tridents.push(despawn_trident);
            game.tick_tridents();

            let ct = game
                .tridents
                .iter()
                .find(|t| t.id == CANCEL_TRIDENT)
                .unwrap();
            assert_eq!(ct.age, 0);
            assert_eq!(ct.position.x, 2.5);
            let at = game
                .tridents
                .iter()
                .find(|t| t.id == ALLOW_TRIDENT)
                .unwrap();
            assert_eq!(at.age, 1);
            assert!(at.position.x > 2.5);
            assert!(
                game.tridents.iter().all(|t| t.id != DESPAWN_TRIDENT),
                "despawning trident must be discarded"
            );

            // Armor stands (including rest-skip on a second tick).
            let cancel_stand = ArmorStand::new(CANCEL_STAND, Vec3::new(2.5, 64.0, 2.5), 0.0);
            let mut allow_stand = ArmorStand::new(ALLOW_STAND, Vec3::new(4.5, 64.0, 2.5), 0.0);
            allow_stand.no_gravity = true;
            game.armor_stands.push(cancel_stand);
            game.armor_stands.push(allow_stand);
            game.tick_armor_stands().unwrap();

            let cs = game
                .armor_stands
                .iter()
                .find(|a| a.id == CANCEL_STAND)
                .unwrap();
            assert!(cs.first_tick, "cancelled armor stand must not tick");
            assert_eq!(cs.position.y, 64.0);
            let als = game
                .armor_stands
                .iter()
                .find(|a| a.id == ALLOW_STAND)
                .unwrap();
            assert!(!als.first_tick);

            // Second tick exercises the armor stand rest-skip path.
            assert!(
                als.rest.is_some(),
                "no-gravity stand should cache rest key after first tick"
            );
            game.tick_armor_stands().unwrap();

            let recorded: Vec<(u32, String, &str)> = log.lock().unwrap().clone();
            let expected: Vec<(u32, String, &str)> = vec![
                (CANCEL_FRAME, "minecraft:item_frame".into(), "pre"),
                (ALLOW_FRAME, "minecraft:item_frame".into(), "pre"),
                (ALLOW_FRAME, "minecraft:item_frame".into(), "post"),
                (DISCARD_FRAME, "minecraft:item_frame".into(), "pre"),
                (CANCEL_GLOW, "minecraft:glow_item_frame".into(), "pre"),
                (ALLOW_GLOW, "minecraft:glow_item_frame".into(), "pre"),
                (ALLOW_GLOW, "minecraft:glow_item_frame".into(), "post"),
                (CANCEL_PAINTING, "minecraft:painting".into(), "pre"),
                (ALLOW_PAINTING, "minecraft:painting".into(), "pre"),
                (ALLOW_PAINTING, "minecraft:painting".into(), "post"),
                (DISCARD_PAINTING, "minecraft:painting".into(), "pre"),
                (CANCEL_TRIDENT, "minecraft:trident".into(), "pre"),
                (ALLOW_TRIDENT, "minecraft:trident".into(), "pre"),
                (ALLOW_TRIDENT, "minecraft:trident".into(), "post"),
                (DESPAWN_TRIDENT, "minecraft:trident".into(), "pre"),
                (CANCEL_STAND, "minecraft:armor_stand".into(), "pre"),
                (ALLOW_STAND, "minecraft:armor_stand".into(), "pre"),
                (ALLOW_STAND, "minecraft:armor_stand".into(), "post"),
                // Second armor-stand tick (rest-skip path for ALLOW_STAND):
                (CANCEL_STAND, "minecraft:armor_stand".into(), "pre"),
                (ALLOW_STAND, "minecraft:armor_stand".into(), "pre"),
                (ALLOW_STAND, "minecraft:armor_stand".into(), "post"),
            ];
            assert_eq!(recorded, expected);
        });

        // No listener: all four families tick normally with zero behavior change.
        mod_platform::testing::with_mods(Mods::default(), || {
            let mut resources = None;
            let mut game = crate::game::native_machines::tests::server_game(&mut resources);
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));

            game.item_frames.push(make_frame(501, false, 99));
            game.paintings.push(make_painting(502, 99));
            let mut trident = ThrownTrident::remote(503, Vec3::new(2.5, 64.5, 2.5), 0.0, 0.0);
            trident.velocity = Vec3::new(1.0, 0.0, 0.0);
            game.tridents.push(trident);
            // Keep the stand outside the trident's flight path.
            game.armor_stands
                .push(ArmorStand::new(504, Vec3::new(2.5, 64.0, 6.5), 0.0));

            game.tick_item_frames();
            game.tick_paintings();
            game.tick_tridents();
            game.tick_armor_stands().unwrap();

            assert!(game.item_frames.is_empty());
            assert!(game.paintings.is_empty());
            assert_eq!(game.tridents[0].age, 1);
            assert!(game.tridents[0].position.x > 2.5);
            assert!(!game.armor_stands[0].first_tick);
            assert!(game.armor_stands[0].position.y < 64.0);
        });
    }

    #[test]
    fn entity_tick_pre_discard_and_mid_pass_removals_keep_siblings_ticking() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        use horizon_client::chunk::Chunk;
        use horizon_client::entities::{ArmorStand, ItemFrame, Painting};
        use horizon_core::geometry::Vec3;
        use horizon_gameplay::trident::ThrownTrident;
        use mod_api::{
            EntityTickListenedEvent, EntityTickPostEvent, EntityTickPreEvent, Flow, Hooks,
            ModEntry, Mods, ServerHost,
        };
        use std::sync::{Arc, Mutex};

        const DISCARD_TRIDENT: u32 = 601;
        const DISCARD_STAND: u32 = 602;
        const FRAME_A: u32 = 611;
        const FRAME_B: u32 = 612;
        const FRAME_C: u32 = 613;
        const PAINTING_A: u32 = 621;
        const PAINTING_B: u32 = 622;
        const PAINTING_C: u32 = 623;
        const TRIDENT_A: u32 = 631;
        const TRIDENT_B: u32 = 632;
        const TRIDENT_C: u32 = 633;
        const STAND_A: u32 = 641;
        const STAND_B: u32 = 642;
        const STAND_C: u32 = 643;

        struct MutationMod {
            log: Arc<Mutex<Vec<(u32, &'static str)>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for MutationMod {
            fn entity_tick_listened(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickListenedEvent,
            ) {
                event.listened = true;
            }
            fn entity_tick_pre(
                &self,
                host: &mut dyn ServerHost,
                event: &mut EntityTickPreEvent<'_>,
            ) -> Flow {
                self.log.lock().unwrap().push((event.entity, "pre"));
                if matches!(event.entity, DISCARD_TRIDENT | DISCARD_STAND)
                    && let Some(entity) = host.entity(event.entity)
                {
                    assert!(entity.discard(host));
                }
                Flow::Continue
            }
            fn entity_tick_post(
                &self,
                host: &mut dyn ServerHost,
                event: &mut EntityTickPostEvent<'_>,
            ) {
                self.log.lock().unwrap().push((event.entity, "post"));
                let cmd = match event.entity {
                    FRAME_B => {
                        Some("kill @e[type=minecraft:item_frame,x=1,y=63,z=1,dx=4,dy=2,dz=2]")
                    }
                    PAINTING_B => {
                        Some("kill @e[type=minecraft:painting,x=1,y=63,z=1,dx=4,dy=2,dz=2]")
                    }
                    TRIDENT_B => {
                        Some("kill @e[type=minecraft:trident,x=1,y=63,z=1,dx=4,dy=2,dz=2]")
                    }
                    STAND_B => {
                        Some("kill @e[type=minecraft:armor_stand,x=1,y=63,z=1,dx=4,dy=2,dz=2]")
                    }
                    _ => None,
                };
                if let Some(cmd) = cmd {
                    assert!(
                        host.commands().run_command(cmd),
                        "kill command failed: {cmd}"
                    );
                }
            }
        }

        let make_frame = |id: u32, x: i32| ItemFrame {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            pos: [x, 64, 2],
            facing: 3,
            glow: false,
            item: None,
            rotation: 0,
            drop_chance: 1.0,
            fixed: false,
            invisible: false,
            check_interval: 0,
            custom_name: None,
            random: horizon_core::random::EntityRandom::own(
                horizon_core::random::LegacyRandom::new(0),
            ),
            size_answer: None,
        };
        let make_painting = |id: u32, x: i32| Painting {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            pos: [x, 64, 2],
            facing: 0,
            variant: Arc::from("minecraft:kebab"),
            width: 1,
            height: 1,
            check_interval: 0,
            size_answer: None,
        };

        let log = Arc::new(Mutex::new(Vec::new()));
        let mods: Mods = vec![ModEntry::new(
            "family_mutation_test",
            Box::new(MutationMod { log: log.clone() }),
        )]
        .into();

        mod_platform::testing::with_mods(mods, || {
            let mut resources = None;
            let mut game = crate::game::native_machines::tests::server_game(&mut resources);
            // CommandService uses the server console path, which requires a hub.
            crate::game::native_item_places::tests::open_to_lan(&mut game);
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));

            // Pre-discarded trident and armor stand must neither tick nor hear Post.
            let mut discarded_trident =
                ThrownTrident::remote(DISCARD_TRIDENT, Vec3::new(10.5, 64.5, 2.5), 0.0, 0.0);
            discarded_trident.velocity = Vec3::new(1.0, 0.0, 0.0);
            game.tridents.push(discarded_trident);
            let mut discarded_stand =
                ArmorStand::new(DISCARD_STAND, Vec3::new(10.5, 64.0, 2.5), 0.0);
            discarded_stand.fire_ticks = 20;
            discarded_stand.health = 0.5;
            game.armor_stands.push(discarded_stand);

            // Killing current (B) + earlier (A) in Post must still tick sibling C.
            game.item_frames.push(make_frame(FRAME_A, 2));
            game.item_frames.push(make_frame(FRAME_B, 4));
            game.item_frames.push(make_frame(FRAME_C, 8));
            game.paintings.push(make_painting(PAINTING_A, 2));
            game.paintings.push(make_painting(PAINTING_B, 4));
            game.paintings.push(make_painting(PAINTING_C, 8));
            for (id, x) in [(TRIDENT_A, 2.5), (TRIDENT_B, 4.5), (TRIDENT_C, 8.5)] {
                let mut t = ThrownTrident::remote(id, Vec3::new(x, 64.5, 2.5), 0.0, 0.0);
                t.in_ground = true;
                t.no_physics = true;
                game.tridents.push(t);
            }
            for (id, x) in [(STAND_A, 2.5), (STAND_B, 4.5), (STAND_C, 8.5)] {
                let mut s = ArmorStand::new(id, Vec3::new(x, 64.0, 2.5), 0.0);
                s.no_gravity = true;
                game.armor_stands.push(s);
            }

            game.tick_item_frames();
            game.tick_paintings();
            game.tick_tridents();
            game.tick_armor_stands().unwrap();

            // Pre-discarded trident and stand stayed untouched (no tick body, no drops).
            let dt = game
                .tridents
                .iter()
                .find(|t| t.id == DISCARD_TRIDENT)
                .unwrap();
            assert_eq!(dt.age, 0);
            assert_eq!(dt.position.x, 10.5);
            let ds = game
                .armor_stands
                .iter()
                .find(|a| a.id == DISCARD_STAND)
                .unwrap();
            assert!(ds.first_tick);
            assert_eq!(ds.health, 0.5);

            // Sibling C ticked in every family despite A and B being killed in B's Post.
            assert_eq!(
                game.item_frames
                    .iter()
                    .find(|f| f.id == FRAME_C)
                    .map(|f| f.check_interval),
                Some(1)
            );
            assert_eq!(
                game.paintings
                    .iter()
                    .find(|p| p.id == PAINTING_C)
                    .map(|p| p.check_interval),
                Some(1)
            );
            assert_eq!(
                game.tridents
                    .iter()
                    .find(|t| t.id == TRIDENT_C)
                    .map(|t| t.age),
                Some(1)
            );
            assert_eq!(
                game.armor_stands
                    .iter()
                    .find(|a| a.id == STAND_C)
                    .map(|a| a.first_tick),
                Some(false)
            );

            let recorded = log.lock().unwrap().clone();
            assert!(
                !recorded.contains(&(DISCARD_TRIDENT, "post")),
                "Pre-discarded trident must not hear Post"
            );
            assert!(
                !recorded.contains(&(DISCARD_STAND, "post")),
                "Pre-discarded armor stand must not hear Post"
            );
            for c in [FRAME_C, PAINTING_C, TRIDENT_C, STAND_C] {
                assert!(
                    recorded.contains(&(c, "pre")) && recorded.contains(&(c, "post")),
                    "sibling {c} must receive both Pre and Post"
                );
            }
        });
    }
}
