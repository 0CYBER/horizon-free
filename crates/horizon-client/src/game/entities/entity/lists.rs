/// The fields every kind stores under the same names.
macro_rules! stored_motion {
    ($fall:ident $(, $stuck:ident)?) => {
        fn current_fall_distance(&self) -> f64 {
            self.$fall
        }
        $(
            fn stuck_multiplier(&self) -> Vec3 {
                self.$stuck
            }
            fn stuck_multiplier_mut(&mut self) -> Option<&mut Vec3> {
                Some(&mut self.$stuck)
            }
        )?
        fn id(&self) -> u32 {
            self.id
        }
        fn position(&self) -> Vec3 {
            self.position
        }
        fn position_mut(&mut self) -> &mut Vec3 {
            &mut self.position
        }
        fn previous_position(&self) -> Vec3 {
            self.previous
        }
        fn velocity(&self) -> Vec3 {
            self.velocity
        }
        fn velocity_mut(&mut self) -> &mut Vec3 {
            &mut self.velocity
        }
    };
}

/// The game's lists of entities, in the order systems walk them. Hands them to
/// `$then`, so one list drives the handles and every typed dispatch.
macro_rules! entity_lists {
    ($then:ident, $($args:tt)*) => {
        $crate::game::entity::$then! {
            ($($args)*)
            Mob(Mob) mobs: mobs,
            Item(ItemEntity) dropped: dropped,
            Boat(Boat) boats: boats,
            Cart(Minecart) carts: carts,
            ArmorStand(ArmorStand) armor_stands: armor_stands,
            Tnt(PrimedTnt) tnts: tnts,
            Falling(Box<FallingBlock>) falling: falling,
            Orb(ExperienceOrb) orbs: orbs,
            Projectile(Projectile) projectiles: creatures.projectiles,
            Rocket(Rocket) rockets: rockets,
            Trident(ThrownTrident) tridents: tridents,
            General(GeneralRow) general: resident_entities.general.rows,
        }
    };
}
pub(crate) use entity_lists;

macro_rules! direct_entity_edit {
    (Projectile) => {
        false
    };
    (Cart) => {
        false
    };
    (Falling) => {
        false
    };
    (Boat) => {
        false
    };
    ($kind:ident) => {
        true
    };
}
pub(crate) use direct_entity_edit;

macro_rules! define_entity_handles {
    (() $($kind:ident($ty:ty) $field:ident: $($list:ident).+,)*) => {
        /// Every list, borrowed apart from the rest of `Game`, for
        /// [`for_each_entity`] while the world is borrowed mutably.
        #[derive(Clone, Copy)]
        pub(super) struct EntityLists<'w> {
            $(pub(super) $field: &'w [$ty],)*
        }

        /// One entity, by list and index.
        #[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
        pub(super) enum EntityHandle {
            $($kind(usize),)*
        }

        /// Storage-order walk with stable IDs and verified index hints.
        /// The next ID is captured before the caller can remove the current entity.
        pub(super) struct EntityIdCursor {
            before: JoinSeq,
            nearby_tnt: Option<NearbyTnt>,
            $($field: (Option<(u32, JoinSeq)>, usize, usize),)*
        }

        /// Every list moved out of `Game`, for [`for_each_entity_mut`]: the
        /// world stays readable while the entities change.
        pub(super) struct TakenEntities {
            $(pub(super) $field: horizon_client::join_seq::JoinList<$ty, { $crate::game::entity::direct_entity_edit!($kind) }>,)*
        }


        impl super::resident_state::ResidentEntities {
            /// Fallback when the resident table cannot place an ID. Search only
            /// the supplied level's lists, in the shared walk's storage order.
            pub(super) fn walk_handle(lists: EntityLists<'_>, id: u32) -> Option<EntityHandle> {
                $(if let Some(i) = lists.$field.iter().position(|e| e.id() == id) {
                    return Some(EntityHandle::$kind(i));
                })*
                None
            }
        }

        impl EntityLists<'_> {
            /// Visits every entity once, in the order they joined, whatever the
            /// kind: a merge of the lists, each already in join order, by a
            /// cursor per list. Static dispatch and nothing allocated. Checked:
            /// a list out of join order, or an entity that never joined, stops
            /// the walk with the entity at fault.
            pub(super) fn walk_in_join_order(
                self,
                visit: impl FnMut(EntityHandle, JoinSeq),
            ) -> Result<(), JoinOrderError> {
                let lens = [$(self.$field.len()),*];
                merge_in_join_order(
                    lens,
                    |kind, i| {
                        let mut at = 0;
                        $(if kind == at {
                            return self.$field[i].join_seq();
                        } at += 1;)*
                        let _ = at;
                        unreachable!("kind {kind} is not a list")
                    },
                    |kind, i| {
                        let mut at = 0;
                        $(if kind == at {
                            return EntityHandle::$kind(i);
                        } at += 1;)*
                        let _ = at;
                        unreachable!("kind {kind} is not a list")
                    },
                    visit,
                )
            }
        }

        impl Game<'_> {
            /// Moves every list out; give it back with `restore_entities`.
            pub(super) fn take_entities(&mut self) -> TakenEntities {
                TakenEntities {
                    $($field: self$(.$list)+.lift(),)*
                }
            }
            pub(super) fn restore_entities(&mut self, taken: TakenEntities) {
                $({
                    let expected = self$(.$list)+.len() + taken.$field.len();
                    self$(.$list)+.restore(taken.$field, horizon_client::join_seq::RestoreOrder::SurvivorsFirst);
                    debug_assert_eq!(self$(.$list)+.len(), expected);
                })*
            }
            /// Every entity's handle: lengths read now, nothing allocated, and
            /// no borrow of `Game` held, so the caller can change it mid-walk.
            pub(super) fn entity_handles(&self) -> impl Iterator<Item = EntityHandle> + use<> {
                std::iter::empty()
                    $(.chain((0..self$(.$list)+.len()).map(EntityHandle::$kind)))*
            }

            pub(super) fn entity_id_cursor(&self) -> EntityIdCursor {
                EntityIdCursor {
                    before: JoinSeq::upcoming(),
                    nearby_tnt: None,
                    $($field: (self$(.$list)+.first().map(|e| (e.id(), e.join_seq())), 0, self$(.$list)+.len()),)*
                }
            }

            /// Verify a stable identity before returning any index-bearing handle.
            /// Removed next identities resume at the next surviving original join.
            /// The captured join ceiling excludes entities spawned by callbacks.
            /// Entities `passed` says by their position the caller would do
            /// nothing to are stepped over in one run over their list: the same
            /// as the caller skipping each. Projectiles are all returned.
            pub(super) fn next_entity_id(
                &self,
                cursor: &mut EntityIdCursor,
                passed: impl Fn(Vec3) -> bool,
            ) -> Option<(u32, EntityHandle)> {
                $({
                    let (next, hint, remaining) = &mut cursor.$field;
                    if *remaining > 0 {
                        if let Some((id, join)) = *next {
                            // The next one is where it was, or one place down once the
                            // caller has removed the one just visited (an item a blast
                            // destroys): asked before the list is searched.
                            let at = |i: usize| self$(.$list)+.get(i).is_some_and(|e| e.id() == id && e.join_seq() == join);
                            let index = if at(*hint) {
                                Some(*hint)
                            } else if *hint > 0 && at(*hint - 1) {
                                Some(*hint - 1)
                            } else {
                                self$(.$list)+.iter().position(|e| e.id() == id && e.join_seq() == join).or_else(|| {
                                    self$(.$list)+.iter().position(|e| e.join_seq() > join && e.join_seq() < cursor.before)
                                })
                            };
                            if let Some(mut i) = index {
                                if !matches!(EntityHandle::$kind(0), EntityHandle::Projectile(_)) {
                                    let nearby = if matches!(EntityHandle::$kind(0), EntityHandle::Tnt(_)) {
                                        cursor.nearby_tnt.as_mut().and_then(|near| {
                                            near.skip(&self.tnts, i, *remaining, &passed)
                                        })
                                    } else {
                                        None
                                    };
                                    let run = nearby.unwrap_or_else(|| {
                                        self$(.$list)+[i..]
                                            .iter()
                                            .take(*remaining)
                                            .take_while(|e| e.join_seq() < cursor.before && passed(Entity::position(*e)))
                                            .count()
                                    });
                                    i += run;
                                    *remaining -= run;
                                }
                                if *remaining > 0
                                    && let Some(e) = self$(.$list)+.get(i).filter(|e| e.join_seq() < cursor.before)
                                {
                                    *remaining -= 1;
                                    *hint = i + 1;
                                    *next = self$(.$list)+.get(i + 1).filter(|e| e.join_seq() < cursor.before).map(|e| (e.id(), e.join_seq()));
                                    return Some((e.id(), EntityHandle::$kind(i)));
                                }
                            }
                        }
                        *remaining = 0;
                    }
                })*
                None
            }

            /// Resolve one stable ID, checking its cheap index hint before searching.
            pub(super) fn refresh_entity_handle(&self, id: u32, hint: EntityHandle) -> Option<EntityHandle> {
                match hint {
                    $(EntityHandle::$kind(i) => {
                        if self$(.$list)+.get(i).is_some_and(|e| e.id() == id) { Some(hint) }
                        else { self$(.$list)+.iter().position(|e| e.id() == id).map(EntityHandle::$kind) }
                    })*
                }
            }

            /// Takes the entity out of its list (`Entity.discard` before it ever ticked).
            pub(super) fn discard_entity(&mut self, handle: EntityHandle) {
                match handle {
                    $(EntityHandle::$kind(i) => {
                        self$(.$list)+.remove(i);
                    })*
                }
            }

            /// [`Self::entity_handles`], last of each list first, so the
            /// caller can remove the entity it is on.
            pub(super) fn entity_handles_rev(&self) -> impl Iterator<Item = EntityHandle> + use<> {
                std::iter::empty()
                    $(.chain((0..self$(.$list)+.len()).rev().map(EntityHandle::$kind)))*
            }
        }
    };
}
pub(crate) use define_entity_handles;

/// Why [`EntityLists::walk_in_join_order`] stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JoinOrderError {
    /// Never put in its list through the list's own `push`, so it has no
    /// join number.
    Unjoined(EntityHandle),
    /// Joined before an entity the walk had already visited: its list is out
    /// of join order.
    OutOfOrder(EntityHandle),
}

/// The merge behind the join-order walk, over `N` lists: `lens` are their
/// lengths, `seq(list, i)` the join number of entity `i` of a list, `handle`
/// names it. Each step takes the lowest next number among the `N` cursors
/// (a stack array; no allocation).
fn merge_in_join_order<const N: usize>(
    lens: [usize; N],
    seq: impl Fn(usize, usize) -> JoinSeq,
    handle: impl Fn(usize, usize) -> EntityHandle,
    mut visit: impl FnMut(EntityHandle, JoinSeq),
) -> Result<(), JoinOrderError> {
    let mut cursor = [0usize; N];
    let mut last = JoinSeq::UNJOINED;
    loop {
        let mut best: Option<(usize, JoinSeq)> = None;
        for list in 0..N {
            if cursor[list] < lens[list] {
                let s = seq(list, cursor[list]);
                if !s.is_joined() {
                    return Err(JoinOrderError::Unjoined(handle(list, cursor[list])));
                }
                if best.is_none_or(|(_, b)| s < b) {
                    best = Some((list, s));
                }
            }
        }
        let Some((list, s)) = best else {
            return Ok(());
        };
        let h = handle(list, cursor[list]);
        if s <= last {
            return Err(JoinOrderError::OutOfOrder(h));
        }
        last = s;
        cursor[list] += 1;
        visit(h, s);
    }
}

entity_lists!(define_entity_handles,);

/// Candidate indices in the original storage order, valid only until
/// something other than the blast's own push edits the list.
struct NearbyTnt {
    stamp: ListStamp,
    rows: std::vec::IntoIter<usize>,
}

impl NearbyTnt {
    fn skip(
        &mut self,
        list: &horizon_client::join_seq::JoinList<PrimedTnt>,
        from: usize,
        remaining: usize,
        passed: &impl Fn(Vec3) -> bool,
    ) -> Option<usize> {
        if self.stamp != list.stamp() {
            return None;
        }
        let end = from + remaining;
        let next = self
            .rows
            .find(|&i| i >= from && i < end && !passed(list[i].position));
        Some(next.unwrap_or(end) - from)
    }
}

impl EntityIdCursor {
    pub(super) fn narrow_tnt(
        &mut self,
        list: &horizon_client::join_seq::JoinList<PrimedTnt>,
        center: [f64; 3],
        diameter: f64,
    ) {
        if let Some(rows) = list.nearby_indices(center, diameter) {
            self.nearby_tnt = Some(NearbyTnt {
                stamp: list.stamp(),
                rows: rows.into_iter(),
            });
        }
    }

    pub(super) fn push_tnt(
        &mut self,
        list: &mut horizon_client::join_seq::JoinList<PrimedTnt>,
        index: usize,
        push: Vec3,
    ) {
        let before = list.stamp();
        list.update_stationary(index, |t| t.push_from_explosion(push));
        // The push changes velocity only. A callback could already have
        // moved or replaced a row, in which case keep the mismatch.
        if let Some(near) = &mut self.nearby_tnt
            && near.stamp == before
        {
            near.stamp = list.stamp();
        }
    }
}
horizon_client::impl_joined!(FallingBlock);

macro_rules! entity_access {
    (shared, $list:expr, $index:expr, $entity:ident, $body:expr) => {{
        let $entity = &$list[$index];
        $body
    }};
    (exclusive, $list:expr, $index:expr, $entity:ident, $body:expr) => {
        $list.update($index, |$entity| $body)
    };
}
pub(crate) use entity_access;

macro_rules! match_entity {
    (($borrow:ident, $entity:ident, $game:expr, $handle:expr, $body:expr)
     $($kind:ident($ty:ty) $field:ident: $($list:ident).+,)*) => {
        match $handle {
            $($crate::game::entity::EntityHandle::$kind(i) => {
                $crate::game::entity::entity_access!($borrow, $game$(.$list)+, i, $entity, $body)
            })*
        }
    };
}
pub(crate) use match_entity;

/// Runs `$body` with `$entity` bound to the handle's entity, as its own type:
/// one match, each arm compiled for its kind, so nothing goes through a vtable.
macro_rules! with_entity {
    ($game:expr, $handle:expr, $entity:ident => $body:expr) => {
        $crate::game::entity::entity_lists!(match_entity, shared, $entity, $game, $handle, $body)
    };
}
pub(super) use with_entity;

/// Borrow the acting player's live body (disjoint from `mobs`, `dragon`, and `world`).
macro_rules! acting_player_body_of {
    ($game:ident) => {
        $game.player.as_ref().map(|p| {
            horizon_client::health::LivingBody::Player(horizon_client::health::PlayerBody {
                entity_id: p.entity_id,
                uuid: $game.lan_acting_uuid,
                health: p.health.health(),
                absorption: p.health.absorption(),
                attributes: Some(&p.attributes),
                effects: Some(&$game.potions.effects),
                main_hand: $game.inventory.get($game.selected).and_then(|s| s.as_ref()),
                off_hand: $game.offhand.as_ref(),
                attachments: Some(&$game.player_state.attachments),
            })
        })
    };
}
pub(super) use acting_player_body_of;
/// Borrow the live body of the placed guest with entity id `$id`, one whose turn is not
/// running (disjoint from `mobs`, `dragon`, and `world`).
macro_rules! guest_body_of {
    ($game:ident, $id:expr) => {
        $game.lan.as_ref().and_then(|lan| {
            let guest = lan
                .hub
                .guests
                .iter()
                .find(|guest| guest.placed && guest.entity_id == $id)?;
            let motion = guest.motion.as_ref()?;
            Some(horizon_client::health::LivingBody::Player(
                horizon_client::health::PlayerBody {
                    entity_id: guest.entity_id,
                    uuid: Some(guest.uuid),
                    health: motion.health.health(),
                    absorption: motion.health.absorption(),
                    attributes: Some(&motion.attributes),
                    effects: Some(&guest.effects),
                    main_hand: guest.inventory.get(guest.selected).and_then(Option::as_ref),
                    off_hand: guest.offhand.as_ref(),
                    attachments: Some(&guest.attachments),
                },
            ))
        })
    };
}
pub(super) use guest_body_of;
/// Borrow the live body of the player with entity id `$id` whose place a guest's turn took: the
/// host's or an outer guest's, who is not in the hub's records meanwhile.
macro_rules! outer_body_of {
    ($game:ident, $id:expr) => {
        $game.lan_outer_players.iter().find_map(|outer| {
            let player = outer.player.as_ref().filter(|p| p.entity_id == $id)?;
            // `enter_guest` swapped the rest of them into the record of the turn's guest.
            let record = $game.lan.as_ref()?.hub.guest(outer.conn)?;
            Some(horizon_client::health::LivingBody::Player(
                horizon_client::health::PlayerBody {
                    entity_id: player.entity_id,
                    uuid: outer.uuid,
                    health: player.health.health(),
                    absorption: player.health.absorption(),
                    attributes: Some(&player.attributes),
                    effects: Some(&record.effects),
                    main_hand: record
                        .inventory
                        .get(outer.selected)
                        .and_then(Option::as_ref),
                    off_hand: record.offhand.as_ref(),
                    attachments: Some(&outer.attachments),
                },
            ))
        })
    };
}
pub(super) use outer_body_of;
/// Borrow the live body of the player with entity id `$id`, unless they are the one acting: a
/// guest, or a player whose place a guest's turn took.
macro_rules! other_player_body_of {
    ($game:ident, $id:expr) => {
        crate::game::entity::guest_body_of!($game, $id)
            .or_else(|| crate::game::entity::outer_body_of!($game, $id))
    };
}
pub(super) use other_player_body_of;
/// Borrow the live body of the player with entity id `$id`: the acting one, else another.
/// None for 0 (no attacker) and for a mob's id.
macro_rules! player_body_of {
    ($game:ident, $id:expr) => {
        crate::game::entity::acting_player_body_of!($game)
            .filter(|body| $id != 0 && body.entity_id() == $id)
            .or_else(|| crate::game::entity::other_player_body_of!($game, $id))
    };
}
pub(super) use player_body_of;

/// The level `$game` ticks, lent to a hit's damage hooks with its block registry and merged
/// tag tables, so a mob or the player beside them can take the hit. With `$attack` (an
/// [`Attack`](horizon_client::health::Attack) the site took first), the level of that attack:
/// when a player made it, `HitHost::causing` answers with that player's live body.
macro_rules! damage_level_of {
    // The level of the hit inside `Game::with_attack`: the attack that scope lends.
    ($game:ident, scoped) => {
        crate::game::entity::damage_level_of!($game, $game.combat.attack())
    };
    // The acting player takes the hit, so their body is not free to lend: only another's is.
    ($game:ident, scoped on player) => {
        crate::game::entity::damage_level_of!($game, $game.combat.attack(), on player)
    };
    ($game:ident, $attack:expr) => {
        &mut crate::game::entity::damage_level_of!(@attack $game, $attack)
            .with_causing(crate::game::entity::player_body_of!($game, $attack.attacker))
    };
    ($game:ident, $attack:expr, on player) => {
        &mut crate::game::entity::damage_level_of!(@attack $game, $attack)
            .with_causing(crate::game::entity::other_player_body_of!($game, $attack.attacker))
    };
    (@attack $game:ident, $attack:expr) => {
        horizon_client::health::DamageLevel::of(
            &mut $game.world,
            &$game.pack.assets.registry,
            Some(world_items!($game)),
            Some(&$game.pack.block_registries),
            &$game.damage_hooks,
        )
        .with_attributes(&$game.motion.attributes)
        .with_epoch($game.native_lifecycle.epoch())
        .with_entity_attachments(&$game.entity_attachments)
        .attacked_by($attack)
    };
    ($game:ident) => {
        &mut horizon_client::health::DamageLevel::of(
            &mut $game.world,
            &$game.pack.assets.registry,
            Some(world_items!($game)),
            Some(&$game.pack.block_registries),
            &$game.damage_hooks,
        )
        .with_attributes(&$game.motion.attributes)
        .with_epoch($game.native_lifecycle.epoch())
        .with_entity_attachments(&$game.entity_attachments)
    };
}
pub(super) use damage_level_of;

macro_rules! walk_lists {
    (($lists:expr, $entity:ident, $body:block)
     $($kind:ident($ty:ty) $field:ident: $($list:ident).+,)*) => {
        $(for $entity in $lists.$field $body)*
    };
}
pub(crate) use walk_lists;

/// Runs `$body` for every entity, with `$entity` as a reference to its own
/// type: one loop per list, each compiled for its kind, so nothing allocates
/// or goes through a vtable and a check a kind answers with a constant folds
/// away. A kind added to `entity_lists!` joins every walk.
macro_rules! for_each_entity {
    ($lists:expr, $entity:ident => $body:block) => {
        $crate::game::entity::entity_lists!(walk_lists, $lists, $entity, $body)
    };
}
pub(super) use for_each_entity;

macro_rules! walk_lists_mut {
    (($lists:expr, $entity:ident, $body:block)
     $($kind:ident($ty:ty) $field:ident: $($list:ident).+,)*) => {
        $($lists.$field.for_each_mut(|$entity| $body);)*
    };
}
pub(crate) use walk_lists_mut;

/// [`for_each_entity`] over [`TakenEntities`], with the entity mutable.
macro_rules! for_each_entity_mut {
    ($lists:expr, $entity:ident => $body:block) => {
        $crate::game::entity::entity_lists!(walk_lists_mut, $lists, $entity, $body)
    };
}
pub(super) use for_each_entity_mut;

/// [`with_entity`], with the entity mutable.
macro_rules! with_entity_mut {
    ($game:expr, $handle:expr, $entity:ident => $body:expr) => {
        $crate::game::entity::entity_lists!(match_entity, exclusive, $entity, $game, $handle, $body)
    };
}
pub(super) use with_entity_mut;

macro_rules! save_lists {
    (($game:expr, $keys:expr, $out:expr)
     $($kind:ident($ty:ty) $field:ident: $($list:ident).+,)*) => {
        $(for i in 0..$game$(.$list)+.len() {
            if let Some((key, mut tag)) = <$ty as $crate::game::entity::Entity>::save_nbt($game, i, $keys) {
                if !<$ty as $crate::game::entity::Entity>::SERIALIZES_ATTACHMENTS {
                    $crate::game::persist::write_attachments(
                        &mut tag, $game$(.$list)+[i].id(), &$game.entity_attachments);
                }
                $out.entry(key).or_default().push((
                    $game$(.$list)+[i].id(),
                    $game$(.$list)+[i].join_seq(),
                    tag,
                ));
            }
        })*
    };
}
pub(crate) use save_lists;

/// Saves every entity of every list in `entity_lists!` into `$out` by chunk,
/// each with its id and join number (`$out` maps a chunk to `(id, JoinSeq, Tag)`),
/// each through its own `Entity::save_nbt`: one loop per list, static dispatch,
/// nothing allocated beyond the tags. A kind added to the lists cannot be left
/// out, since `save_nbt` has no default.
macro_rules! save_entities_of_every_kind {
    ($game:expr, $keys:expr, $out:expr) => {
        $crate::game::entity::entity_lists!(save_lists, $game, $keys, $out)
    };
}

/// A matched kind consumes only its own explicit token; failed kind probes never do.
macro_rules! load_with_transfer {
    ($game:expr, $state:expr, $ordinary:ident, $transfer:ident, $($arg:expr),+ $(,)?) => {{
        if let Some(state) = $state.take() {
            $game.$transfer($($arg),+, Some(state));
        } else {
            $game.$ordinary($($arg),+);
        }
    }};
}

// Kinds with a single ID whose loaders take just the tag, UUID and optional transfer.
macro_rules! fixed_entity_nbt {
    ($id:literal, $save:ident, $load:ident, $transfer:ident $(,)?) => {
        fn save_nbt(
            game: &mut Game<'_>,
            index: usize,
            keys: &HashSet<ChunkKey>,
        ) -> Option<(ChunkKey, Tag)> {
            game.$save(index, keys)
        }

        fn load_nbt(
            game: &mut Game<'_>,
            kind: &str,
            uuid: Option<[i32; 4]>,
            _player_uuid: Option<[i32; 4]>,
            tag: Tag,
            transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
        ) -> Result<(), Tag> {
            if kind != $id {
                return Err(tag);
            }
            load_with_transfer!(game, transferred, $load, $transfer, tag, uuid);
            Ok(())
        }
    };
}

macro_rules! load_lists {
    (($game:expr, $kind:expr, $uuid:expr, $player:expr, $tag:expr, $transferred:expr)
     $($kind_name:ident($ty:ty) $field:ident: $($list:ident).+,)*) => {{
        let mut tag = $tag;
        $(match <$ty as $crate::game::entity::Entity>::load_nbt($game, $kind, $uuid, $player, tag, $transferred) {
            Ok(()) => return Ok(()),
            Err(back) => tag = back,
        })*
        Err(tag)
    }};
}
pub(crate) use load_lists;

/// Loads a saved entity as the first kind in `entity_lists!` that claims its
/// type id, through that kind's own `Entity::load_nbt`: one test per kind,
/// static dispatch, nothing allocated (the compound moves through). Evaluates
/// to `Err(tag)` when no kind claims it, and `return`s `Ok` from the caller
/// otherwise. A kind added to the lists cannot be left out, since `load_nbt`
/// has no default.
macro_rules! load_entity_of_any_kind {
    ($game:expr, $kind:expr, $uuid:expr, $player:expr, $tag:expr, $transferred:expr) => {
        $crate::game::entity::entity_lists!(
            load_lists,
            $game,
            $kind,
            $uuid,
            $player,
            $tag,
            $transferred
        )
    };
}
