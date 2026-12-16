//! Dropped-item handles for native server mods.
use super::{Game, commands::Target, native_server::PlayerRead};
use horizon_client::{
    items::ItemStack,
    lan::playerdata::{ints_uuid, uuid_ints},
};
use mod_api::{EntityRef, ItemEntityRef, PickupError, PlayerRef};

/// Resolved live player ready to touch an item entity or experience orb.
enum PickupActor {
    Host {
        spectator: bool,
        feet: [f64; 3],
        uuid: [i32; 4],
    },
    Guest {
        conn: u32,
        spectator: bool,
        position: [f64; 3],
        entity_id: i32,
        uuid: [i32; 4],
    },
}

impl Game<'_> {
    fn native_item_entity_index(&self, item: ItemEntityRef) -> Option<usize> {
        let Target::Item(id) = self.native_entity_target(item.entity())? else {
            return None;
        };
        self.dropped.iter().position(|entity| entity.id == id)
    }

    /// Narrows an entity to a dropped item, or None for another kind, a
    /// stale handle, a client, or an item temporarily taken out for ticking.
    pub(super) fn item_entity(&self, entity: EntityRef) -> Option<ItemEntityRef> {
        let item = ItemEntityRef::new(entity);
        self.native_item_entity_index(item).map(|_| item)
    }

    /// `ItemEntity.getItem`: the complete stack, or None if unavailable.
    pub(super) fn item_entity_stack(&self, item: ItemEntityRef) -> Option<ItemStack> {
        if self.block_entity_tick_items.is_some() {
            return self.scoped_item_entity_stack(item);
        }
        self.unscoped_item_entity_stack(item)
    }
    /// Writes a nonempty complete stack using `ItemEntity.setItem`. Empty
    /// stacks are refused: vanilla discards the item on its next tick. To
    /// remove an item entity, use the removal handle. False also for an
    /// unavailable item or outside a server.
    pub(super) fn item_entity_set_stack(&mut self, item: ItemEntityRef, stack: ItemStack) -> bool {
        if stack.count == 0
            || &*stack.item == "minecraft:air"
            || self.native_item_entity_index(item).is_none()
        {
            return false;
        }
        self.native_set_item_entity(self.dim.id(), item.entity().id(), stack)
    }

    /// The signed pickup delay; the legacy infinite sentinel reads as vanilla's
    /// 32767. None also covers a stored value outside i32.
    pub(super) fn item_entity_pickup_delay(&self, item: ItemEntityRef) -> Option<i32> {
        let delay = self
            .dropped
            .get(self.native_item_entity_index(item)?)?
            .pickup_delay;
        if delay == i64::from(u32::MAX) {
            Some(i32::from(i16::MAX))
        } else {
            i32::try_from(delay).ok()
        }
    }

    /// `ItemEntity.setPickUpDelay`.
    pub(super) fn item_entity_set_pickup_delay(&mut self, item: ItemEntityRef, ticks: i32) -> bool {
        let Some(index) = self.native_item_entity_index(item) else {
            return false;
        };
        self.dropped[index].pickup_delay = i64::from(ticks);
        true
    }

    /// `ItemEntity.setDefaultPickUpDelay`: ten ticks.
    pub(super) fn item_entity_set_default_pickup_delay(&mut self, item: ItemEntityRef) -> bool {
        self.item_entity_set_pickup_delay(item, 10)
    }

    /// `ItemEntity.setNoPickUpDelay`.
    pub(super) fn item_entity_set_no_pickup_delay(&mut self, item: ItemEntityRef) -> bool {
        self.item_entity_set_pickup_delay(item, 0)
    }

    /// `ItemEntity.setNeverPickUp`: the infinite-delay sentinel 32767.
    pub(super) fn item_entity_set_never_pickup(&mut self, item: ItemEntityRef) -> bool {
        self.item_entity_set_pickup_delay(item, i32::from(i16::MAX))
    }

    /// `item_entity_return_on_cancel`: only for an item whose `item_toss` is being heard now
    /// (`held_joins`), so a listener that asks later gets false and nothing is kept.
    pub(super) fn item_entity_return_on_cancel(&mut self, item: ItemEntityRef) -> bool {
        let Some(index) = self.native_item_entity_index(item) else {
            return false;
        };
        let id = self.dropped[index].id;
        if !self.native_lifecycle.held_joins.contains(&id) {
            return false;
        }
        if !self.native_lifecycle.return_on_cancel.contains(&id) {
            self.native_lifecycle.return_on_cancel.push(id);
        }
        true
    }

    /// `ItemEntity.getAge`, including negative lifetime sentinels.
    pub(super) fn item_entity_age(&self, item: ItemEntityRef) -> Option<i32> {
        Some(self.dropped.get(self.native_item_entity_index(item)?)?.age)
    }

    /// The UUID set by `ItemEntity.setTarget`, limiting pickup to that player;
    /// None also means an unavailable item. This is not the thrower.
    pub(super) fn item_entity_target(&self, item: ItemEntityRef) -> Option<u128> {
        self.dropped
            .get(self.native_item_entity_index(item)?)?
            .target
            .map(ints_uuid)
    }

    /// `ItemEntity.setTarget`; None allows any player to pick it up.
    pub(super) fn item_entity_set_target(
        &mut self,
        item: ItemEntityRef,
        target: Option<u128>,
    ) -> bool {
        let Some(index) = self.native_item_entity_index(item) else {
            return false;
        };
        self.dropped[index].target = target.map(uuid_ints);
        true
    }

    /// `ItemEntity.getOwner`: the thrower as a resolved entity, not the pickup
    /// target. None for no thrower, an unloaded or different-level thrower,
    /// an unavailable handle, or one Horizon cannot resolve.
    pub(super) fn item_entity_owner(&self, item: ItemEntityRef) -> Option<EntityRef> {
        let uuid = self
            .dropped
            .get(self.native_item_entity_index(item)?)?
            .thrower?;
        let target = self.target_by_uuid(ints_uuid(uuid))?;
        if self.target_level(target) != self.dim {
            return None;
        }
        let id = super::wire_entity_id_to_u32(self.network_entity_id(target)?);
        self.entity(id)
    }

    fn resolve_pickup_player(&self, player: PlayerRef) -> Result<PickupActor, PickupError> {
        if !self.is_logical_server() || self.remote.is_some() {
            return Err(PickupError::Unavailable);
        }
        if !self.transactions.is_empty() {
            return Err(PickupError::InTransaction);
        }
        let Some(read) = self.player_handle_read(player) else {
            return Err(PickupError::Stale);
        };
        match read {
            PlayerRead::Acting { mode, body, .. } => {
                let Some(body) = body.filter(|p| !p.health.dead_or_dying()) else {
                    return Err(PickupError::Stale);
                };
                let feet = [body.position.x, body.position.y, body.position.z];
                let uuid = uuid_ints(player.uuid());
                let spectator = mode == 3;
                if let Some(conn) = self.lan_acting {
                    Ok(PickupActor::Guest {
                        conn,
                        spectator,
                        position: feet,
                        entity_id: body.entity_id,
                        uuid,
                    })
                } else {
                    Ok(PickupActor::Host {
                        spectator,
                        feet,
                        uuid,
                    })
                }
            }
            PlayerRead::Guest(g) => {
                if g.dead || g.health <= 0.0 || g.dimension != self.dim.id() {
                    return Err(PickupError::Stale);
                }
                Ok(PickupActor::Guest {
                    conn: g.conn,
                    spectator: g.spectator(),
                    position: g.position,
                    entity_id: g.entity_id,
                    uuid: uuid_ints(g.uuid),
                })
            }
        }
    }

    /// `ItemEntity.playerTouch` now for `player` and `item`.
    pub(super) fn player_touch_item(
        &mut self,
        player: PlayerRef,
        item: ItemEntityRef,
    ) -> Result<u32, PickupError> {
        let actor = self.resolve_pickup_player(player)?;
        let Some(index) = self.native_item_entity_index(item) else {
            return Err(PickupError::Stale);
        };
        let item_id = self.dropped[index].id;
        match actor {
            PickupActor::Host {
                spectator,
                feet,
                uuid,
            } => {
                if spectator {
                    return Ok(0);
                }
                Ok(self.host_touch_item(item_id, feet, uuid))
            }
            PickupActor::Guest {
                conn,
                spectator,
                position,
                entity_id,
                uuid,
            } => {
                if spectator {
                    return Ok(0);
                }
                Ok(self.guest_touch_item(conn, uuid, entity_id, position, item_id))
            }
        }
    }

    /// `ExperienceOrb.playerTouch` now for `player` and `orb`.
    pub(super) fn player_touch_orb(
        &mut self,
        player: PlayerRef,
        orb: EntityRef,
    ) -> Result<bool, PickupError> {
        let actor = self.resolve_pickup_player(player)?;
        let Some(Target::Orb(orb_id)) = self.native_entity_target(orb) else {
            return Err(PickupError::Stale);
        };
        if !self.orbs.iter().any(|o| o.id == orb_id) {
            return Err(PickupError::Stale);
        }
        match actor {
            PickupActor::Host { spectator, .. } => {
                if spectator {
                    return Ok(false);
                }
                Ok(self.host_take_orb(orb_id))
            }
            PickupActor::Guest {
                conn, spectator, ..
            } => {
                if spectator {
                    return Ok(false);
                }
                Ok(self.guest_take_orb(conn, orb_id))
            }
        }
    }

    /// `ExperienceOrb.playerTouch` for the host's own player on a resident orb in `self.orbs`:
    /// fires `pickup_xp`, sets `takeXpDelay = 2`, plays the take animation and sound, runs
    /// Mending and `give_experience_points`, then decrements or removes the orb through
    /// `remove_orb`. Returns `true` when one count of the orb was taken.
    pub(in crate::game) fn host_take_orb(&mut self, orb_id: u32) -> bool {
        use horizon_core::random::RandomSource;
        if self.xp_delay > 0 {
            return false;
        }
        let Some(index) = self.orbs.iter().position(|o| o.id == orb_id) else {
            return false;
        };
        let mut orb = self.orbs[index].clone();
        if self.is_logical_server() && mod_api::__private::listened(mod_api::HookId::PickupXp) {
            let mut canceled = false;
            let player = self.native_acting_id();
            let dimension = self.dim.id();
            self.native_pickup_xp(
                player,
                dimension,
                orb.id,
                &mut orb.value,
                &mut orb.count,
                &mut canceled,
            );
            if canceled || self.target_removed(&crate::game::commands::Target::Orb(orb_id)) {
                return false;
            }
            let Some(at) = self.orbs.iter().position(|o| o.id == orb_id) else {
                return false;
            };
            orb.count = orb.count.max(1);
            self.orbs.update(at, |o| {
                o.value = orb.value;
                o.count = orb.count;
            });
        }
        self.xp_delay = 2;
        // ClientPacketListener.handleTakeItemEntity: every orb taken sounds
        // at the orb, whether mending took its points or not.
        let mut r = horizon_client::random_source::create();
        let pitch = (r.next_float() - r.next_float()) * 0.35 + 0.9;
        let at = [orb.position.x, orb.position.y, orb.position.z];
        self.audio.play(
            "minecraft:entity.experience_orb.pickup",
            Some(at),
            0.1,
            pitch,
        );
        self.add_pickup(
            crate::game::pickups::Taken::Orb(Box::new(orb.clone())),
            crate::game::pickups::Collector::Player,
        );
        let mut gained = orb.points();
        if gained > 0 {
            gained = self.mending(gained);
        }
        if gained > 0 {
            self.give_experience_points(gained as i32);
        }
        if let Some(at) = self.orbs.iter().position(|o| o.id == orb_id) {
            if self.orbs[at].count <= 1 {
                self.remove_orb(at);
            } else {
                self.orbs.update(at, |o| o.count -= 1);
            }
        }
        true
    }
}

include!("native_item_entity_refs/tick_item_read.rs");

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use crate::game::api_values::test_snapshot;
    use horizon_client::{entities::ArmorStand, mobs::Mob};
    use horizon_core::geometry::Vec3;
    use mod_api::WorldEpoch;

    #[test]
    #[ignore = "daily"]
    fn item_handles_preserve_stacks_and_distinguish_target_from_thrower() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let mut stack = ItemStack {
                stack_id: horizon_core::provenance::StackId::NONE,
                item: "minecraft:diamond_pickaxe".into(),
                count: 1,
                damage: 17,
                extra: None,
            };
            stack.data_mut().custom_name =
                Some(horizon_core::nbt::Tag::String("Named pick".into()));
            game.spawn_item(stack.clone(), [0.0; 3], [0.0; 3], 0);
            let entity = game.entity(game.dropped[0].id).unwrap();
            let item = game.item_entity(entity).unwrap();
            assert_eq!(item.entity(), entity);
            let read = item.stack(game).unwrap();
            assert_eq!(
                (read.item().id(game).as_str(), read.count(), read.damage()),
                ("minecraft:diamond_pickaxe", 1, 17)
            );
            let mut changed = stack;
            changed.damage = 21;
            let changed = test_snapshot(&changed);
            assert_eq!(item.set_stack(game, changed.clone()), Ok(true));
            assert_eq!(item.stack(game), Some(changed));
            assert!(item.set_pickup_delay(game, -7));
            assert_eq!(item.pickup_delay(game), Some(-7));
            assert!(item.set_default_pickup_delay(game));
            assert_eq!(item.pickup_delay(game), Some(10));
            game.dropped[0].pickup_delay = i64::from(u32::MAX);
            assert_eq!(item.pickup_delay(game), Some(32767));
            assert!(item.set_never_pickup(game));
            assert_eq!(game.dropped[0].pickup_delay, 32767);
            assert_eq!(item.pickup_delay(game), Some(32767));
            assert!(item.set_no_pickup_delay(game));
            assert_eq!(item.pickup_delay(game), Some(0));
            game.dropped[0].age = -32768;
            assert_eq!(item.age(game), Some(-32768));
            let target = 0x12345678_9abcdef0_10203040_50607080_u128;
            assert!(item.set_target(game, Some(target)));
            assert_eq!(item.target(game), Some(target));
            assert_eq!(item.owner(game), None);
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs.push(Mob::new(99, kind, Vec3::ZERO, 0.0));
            let thrower = game.entity(99).unwrap();
            game.dropped[0].thrower = Some(uuid_ints(game.entity_uuid(thrower).unwrap()));
            assert_eq!(item.owner(game), Some(thrower));
            assert_eq!(item.target(game), Some(target));
            assert!(item.set_target(game, None));
            assert_eq!(item.target(game), None);
            game.armor_stands
                .push(ArmorStand::new(100, Vec3::ZERO, 0.0));
            assert!(game.item_entity(game.entity(100).unwrap()).is_none());
            let stale = ItemEntityRef::new(EntityRef::new(
                WorldEpoch::new(entity.epoch().get() + 1),
                entity.id(),
            ));
            assert_eq!(stale.age(game), None);
            assert!(!stale.set_target(game, Some(target)));
            let mut empty = item.stack(game).unwrap();
            assert_eq!(empty.set_count(0), Err(mod_api::StackError::Empty));
            let air = test_snapshot(&ItemStack::new("minecraft:air", 1));
            assert_eq!(item.set_stack(game, air), Ok(false));
            assert_eq!(item.stack(game).unwrap().damage(), 21);
            let taken = game.dropped.lift();
            assert!(item.stack(game).is_none());
            assert!(!item.set_no_pickup_delay(game));
            game.dropped = taken;
        });
    }

    fn spawn_orb(game: &mut Game<'_>, id: u32, value: i32) -> EntityRef {
        game.orbs.push(horizon_client::entities::ExperienceOrb::new(
            id,
            Vec3::new(0.5, 70.0, 0.5),
            Vec3::ZERO,
            value,
        ));
        game.entity(id).unwrap()
    }

    fn host_player_ref(game: &mut Game<'_>) -> PlayerRef {
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 70.0, 0.5))
                .unwrap(),
        );
        crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
        game.player(123).unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn the_host_player_touches_an_item_and_an_orb_through_the_game_pickup() {
        with_game(|game| {
            let player = host_player_ref(game);
            let item_id = game
                .spawn_item(
                    ItemStack::new("minecraft:apple", 5),
                    [0.5, 70.0, 0.5],
                    [0.0; 3],
                    10,
                )
                .unwrap();
            let item = game.item_entity(game.entity(item_id).unwrap()).unwrap();

            assert_eq!(player.touch_item(game, item), Ok(0));
            assert!(item.set_no_pickup_delay(game));
            assert_eq!(player.touch_item(game, item), Ok(5));
            assert_eq!(player.touch_item(game, item), Err(PickupError::Stale));
            assert_eq!(
                game.inventory
                    .iter()
                    .flatten()
                    .filter(|s| &*s.item == "minecraft:apple")
                    .map(|s| s.count)
                    .sum::<u32>(),
                5
            );

            let orb1 = spawn_orb(game, 501, 7);
            let orb2 = spawn_orb(game, 502, 5);
            assert_eq!(player.touch_orb(game, orb1), Ok(true));
            assert_eq!(game.xp_delay, 2);
            assert_eq!(game.experience.total, 7);
            assert_eq!(player.touch_orb(game, orb2), Ok(false));
            assert_eq!(game.experience.total, 7);
            assert!(game.orbs.iter().any(|o| o.id == 502));
            assert_eq!(player.touch_orb(game, orb1), Err(PickupError::Stale));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_guest_touches_an_item_and_an_orb_through_the_game_pickup() {
        use super::super::native_item_places::tests::{guest, open_to_lan};
        with_game(|game| {
            open_to_lan(game);
            let mut g = guest(1);
            g.loaded = true;
            g.placed = true;
            g.position = [0.5, 70.0, 0.5];
            let uuid = g.uuid;
            game.lan.as_mut().unwrap().hub.guests.push(g);
            let player = game.player(uuid).unwrap();

            let item_id = game
                .spawn_item(
                    ItemStack::new("minecraft:apple", 5),
                    [0.5, 70.0, 0.5],
                    [0.0; 3],
                    10,
                )
                .unwrap();
            let item = game.item_entity(game.entity(item_id).unwrap()).unwrap();

            assert_eq!(player.touch_item(game, item), Ok(0));
            assert!(item.set_no_pickup_delay(game));
            assert_eq!(player.touch_item(game, item), Ok(5));
            assert_eq!(player.touch_item(game, item), Err(PickupError::Stale));

            let orb1 = spawn_orb(game, 601, 7);
            let orb2 = spawn_orb(game, 602, 5);
            assert_eq!(player.touch_orb(game, orb1), Ok(true));
            assert_eq!(game.lan.as_ref().unwrap().play.get(&1).unwrap().xp_delay, 2);
            assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].xp_total, 7);
            assert_eq!(player.touch_orb(game, orb2), Ok(false));
            assert!(game.orbs.iter().any(|o| o.id == 602));
            assert_eq!(player.touch_orb(game, orb1), Err(PickupError::Stale));

            // Inside the guest's own turn, touch_item and touch_orb run in place.
            let item2_id = game
                .spawn_item(
                    ItemStack::new("minecraft:apple", 3),
                    [0.5, 70.0, 0.5],
                    [0.0; 3],
                    0,
                )
                .unwrap();
            let item2 = game.item_entity(game.entity(item2_id).unwrap()).unwrap();
            let res = game.as_guest(1, |g| {
                g.xp_delay = 0;
                (player.touch_item(g, item2), player.touch_orb(g, orb2))
            });
            assert_eq!(res, Some((Ok(3), Ok(true))));
            assert_eq!(game.lan.as_ref().unwrap().play.get(&1).unwrap().xp_delay, 2);
            assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].xp_total, 12);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_pickup_xp_veto_refuses_a_touched_orb_for_the_host_and_for_a_guest() {
        use super::super::native_item_places::tests::{guest, open_to_lan};
        use std::sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        };

        struct Veto(Arc<AtomicU32>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Veto {
            fn pickup_xp(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::PickupXpEvent<'_>,
            ) -> mod_api::Flow {
                self.0.fetch_add(1, Ordering::Relaxed);
                mod_api::Flow::Cancel
            }
        }

        let calls = Arc::new(AtomicU32::new(0));
        let mods = vec![mod_api::ModEntry::new(
            "veto",
            Box::new(Veto(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let host = host_player_ref(game);
                open_to_lan(game);
                let mut g = guest(1);
                g.loaded = true;
                g.placed = true;
                let guest_uuid = g.uuid;
                game.lan.as_mut().unwrap().hub.guests.push(g);
                let guest_ref = game.player(guest_uuid).unwrap();

                let orb = spawn_orb(game, 701, 9);
                assert_eq!(host.touch_orb(game, orb), Ok(false));
                assert_eq!(guest_ref.touch_orb(game, orb), Ok(false));
                assert_eq!(calls.load(Ordering::Relaxed), 2);
                assert!(game.orbs.iter().any(|o| o.id == 701));
                assert_eq!(game.experience.total, 0);
                assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].xp_total, 0);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_post_listener_hears_a_partial_touch_and_the_rest_stays_on_the_ground() {
        use std::sync::{Arc, Mutex};

        struct PartialProbe(Arc<Mutex<Vec<(u32, Option<u32>)>>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for PartialProbe {
            fn item_picked_up_partial(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::ItemPickedUpPartialEvent<'_>,
            ) {
                self.0.lock().unwrap().push((
                    event.original.count(),
                    event.remaining.as_ref().map(|s| s.count()),
                ));
            }
        }

        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![mod_api::ModEntry::new(
            "partial",
            Box::new(PartialProbe(heard.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let player = host_player_ref(game);
                for slot in 0..36 {
                    game.inventory[slot] = Some(ItemStack::new("minecraft:stone", 64));
                }
                game.inventory[0] = Some(ItemStack::new("minecraft:apple", 62));
                let item_id = game
                    .spawn_item(
                        ItemStack::new("minecraft:apple", 5),
                        [0.5, 70.0, 0.5],
                        [0.0; 3],
                        0,
                    )
                    .unwrap();
                let item = game.item_entity(game.entity(item_id).unwrap()).unwrap();

                assert_eq!(player.touch_item(game, item), Ok(2));
                assert_eq!(*heard.lock().unwrap(), vec![(5, Some(3))]);
                assert_eq!(item.stack(game).unwrap().count(), 3);
                assert_eq!(game.inventory[0].as_ref().unwrap().count, 64);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_dead_player_or_an_open_transaction_refuses_a_touch() {
        with_game(|game| {
            let player = host_player_ref(game);
            let item_id = game
                .spawn_item(
                    ItemStack::new("minecraft:apple", 1),
                    [0.5, 70.0, 0.5],
                    [0.0; 3],
                    0,
                )
                .unwrap();
            let item = game.item_entity(game.entity(item_id).unwrap()).unwrap();
            let orb = spawn_orb(game, 801, 3);

            // Open transaction refuses both calls and leaves world untouched.
            use mod_api::HostTransaction;
            let host: &mut dyn mod_api::ServerHost = game;
            let _ = host.transaction(|host, _| {
                assert_eq!(
                    player.touch_item(host, item),
                    Err(PickupError::InTransaction)
                );
                assert_eq!(player.touch_orb(host, orb), Err(PickupError::InTransaction));
                Err::<(), ()>(())
            });

            // Dead player is Stale.
            let _ = game.player.as_mut().unwrap().set_health(0.0, false);
            assert_eq!(player.touch_item(game, item), Err(PickupError::Stale));
            assert_eq!(player.touch_orb(game, orb), Err(PickupError::Stale));

            // Non-orb entity is Stale for touch_orb once alive again.
            let _ = game.player.as_mut().unwrap().set_health(20.0, false);
            assert_eq!(
                player.touch_orb(game, item.entity()),
                Err(PickupError::Stale)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn pickup_xp_hears_and_can_veto_the_host_players_own_pickup() {
        struct Listen(bool);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Listen {
            fn pickup_xp(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::PickupXpEvent<'_>,
            ) -> mod_api::Flow {
                if self.0 {
                    mod_api::Flow::Cancel
                } else {
                    mod_api::Flow::Continue
                }
            }
        }

        let host_take = || {
            let mut out = (false, 0);
            with_game(|game| {
                let p = game.player.as_ref().unwrap().position;
                game.orbs.push(horizon_client::entities::ExperienceOrb::new(
                    42,
                    p,
                    Vec3::ZERO,
                    7,
                ));
                game.tick_experience();
                out = (game.orbs.iter().any(|o| o.id == 42), game.experience.total);
            });
            out
        };
        assert_eq!(host_take(), (false, 7));
        let mods = vec![mod_api::ModEntry::new("listen", Box::new(Listen(false)))].into();
        mod_platform::testing::with_mods(mods, || assert_eq!(host_take(), (false, 7)));
        let mods = vec![mod_api::ModEntry::new("cancel", Box::new(Listen(true)))].into();
        mod_platform::testing::with_mods(mods, || assert_eq!(host_take(), (true, 0)));
    }
}
