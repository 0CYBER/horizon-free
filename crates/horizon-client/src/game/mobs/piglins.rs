//! The game side of piglins (`PiglinAi`): the picking up, admiring and bartering run
//! on the game's `PiglinLevel` (`horizon_gameplay::piglins`); what stays here needs the
//! player, the LAN guests, the scoreboard or the mods' hooks (anger, safe armour).
use super::Game;
use horizon_client::{
    items::{ItemStack, Items},
    mobs::{
        Mob, Species, Who,
        piglin::{BARTERING_ITEM, is_idle},
    },
};
use horizon_core::geometry::Vec3;
use horizon_gameplay::piglin_level::PiglinLevel;

impl Game<'_> {
    /// `ZombifiedPiglin.alertOthers`: keep the source's player binding and
    /// refuse recipients that already have a target or are allied to it.
    pub(in crate::game) fn piglin_alert_target(
        &mut self,
        alert: horizon_client::mobs::undead::PiglinAlert,
    ) {
        let horizon_client::mobs::undead::PiglinAlert {
            mob,
            source,
            target,
        } = alert;
        let player = self
            .lan
            .as_ref()
            .and_then(|host| host.mob_players.get(&source).copied())
            .or(self.lan_acting);
        if self.accepts_mob_alert(mob, target, player) {
            self.set_event_ai_target(mob, Some(target), player);
        }
    }

    /// The snapshot used to queue a group alert can precede the recipient's
    /// own turn, a direct retaliation, or another group's alert.
    pub(super) fn accepts_mob_alert(
        &self,
        mob: u32,
        target: horizon_client::mobs::Who,
        player: Option<u32>,
    ) -> bool {
        use horizon_client::mobs::Who;
        let target_team = match target {
            Who::Mob(id) => self.mob_team(id),
            Who::Player => match player {
                Some(conn) => self
                    .command_guest(conn)
                    .and_then(|guest| self.score.board.players_team(&guest.name)),
                None => self.player_team(),
            },
        };
        target != Who::Mob(mob)
            && !horizon_client::scoreboard::teams_allied(self.mob_team(mob), target_team)
            && self
                .mobs
                .iter()
                .find(|other| other.id == mob)
                .is_some_and(|other| {
                    // A piglin can already be chasing the offered mob while
                    // its ANGRY_AT memory still points to a different mob.
                    let refresh = matches!(target, Who::Mob(_))
                        && matches!(other.species(), Species::Piglin | Species::PiglinBrute)
                        && other.ai.target == Some(target)
                        && (other.extra.anger == 0 || other.extra.piglin.angry_at != Some(target));
                    other.alive() && (other.ai.target.is_none() || refresh)
                })
    }
    /// The `ANGRY_AT` a piglin or brute held when an offer arrived, while
    /// its anger counter stands (the snapshot's rule as well).
    fn piglin_previous_angry(&self, mob: u32) -> Option<Who> {
        self.mobs.iter().find(|m| m.id == mob).and_then(|m| {
            (m.extra.anger > 0)
                .then_some(m.extra.piglin.angry_at)
                .flatten()
        })
    }
    /// A player's feet at delivery, by connection (`None`: the host), as
    /// `hoglin_attack_target` resolves its player offers.
    fn anger_player_position(&self, conn: Option<u32>) -> Option<Vec3> {
        let id = u32::try_from(self.player_entity_id_by_connection(conn)?).ok()?;
        let epoch = self.native_lifecycle.epoch()?;
        let p = self.entity_position(mod_api::EntityRef::new(epoch, id))?;
        Some(Vec3::new(p[0], p[1], p[2]))
    }
    /// `MobEvent::PiglinAngerTarget` delivery: `PiglinAi.broadcastAngerTarget`'s
    /// `setAngerTargetIfCloserThanCurrent` rechecked against the recipient's
    /// live anger, then applied as `setAngerTarget`. The snapshot test ran
    /// against the anger held at tick time, so a second broadcast in the
    /// same batch (offered before the first was delivered) must not
    /// displace a nearer target the first one set; a player current
    /// resolves through the recipient's bound player and the incoming
    /// player through the offer's stamp, never one player for both. A
    /// dead-but-present current mob still resolves, as vanilla's
    /// `getLivingEntityFromUUIDMemory` resolves it; a removed one (gone
    /// from the level, as `level.getEntity(uuid)` would miss it) counts
    /// as no current.
    pub(in crate::game) fn piglin_anger_target(
        &mut self,
        mob: u32,
        target: Who,
        player: Option<u32>,
    ) {
        let previous_angry = self.piglin_previous_angry(mob);
        let Some(from) = self.mobs.iter().find(|m| m.id == mob).map(|m| m.position) else {
            return;
        };
        // The incoming target must still resolve (and, for a mob, live):
        // `setAngerTarget`'s attackable recheck, at delivery positions.
        let incoming = match target {
            Who::Mob(id) => match self.mobs.iter().find(|m| m.id == id && m.alive()) {
                Some(m) => m.position,
                None => return,
            },
            Who::Player => match self.anger_player_position(player) {
                Some(p) => p,
                None => return,
            },
        };
        if let Some(current) = previous_angry {
            let bound = self
                .lan
                .as_ref()
                .and_then(|host| host.mob_players.get(&mob).copied());
            let same = match (current, target) {
                (Who::Mob(a), Who::Mob(b)) => a == b,
                (Who::Player, Who::Player) => bound == player,
                _ => false,
            };
            if same {
                return;
            }
            let current_pos = match current {
                Who::Mob(id) => self
                    .mobs
                    .iter()
                    .find(|m| m.id == id && !m.removed)
                    .map(|m| m.position),
                Who::Player => self.anger_player_position(bound),
            };
            // Unresolved current counts as none; otherwise it stands only
            // when strictly nearer (`getTargetNearestMe`, ties to the offer).
            if let Some(pos) = current_pos
                && from.distance_squared(pos) < from.distance_squared(incoming)
            {
                return;
            }
        }
        let accepted = self.set_event_ai_target(mob, Some(target), player);
        self.apply_piglin_anger_target(mob, previous_angry, accepted);
    }
    /// `PiglinAi.setAngerTarget` for a piglin or brute handed a target (a
    /// broadcast recipient, or an alert's recipient): `ANGRY_AT` for 600
    /// ticks, the hunt wait for a hoglin, and `UNIVERSAL_ANGER` for a
    /// player under the rule. `previous_angry` is the `ANGRY_AT` held
    /// before the target was set. A hoglin anger target also starts the
    /// recipient's hunt wait (`dontKillAnyMoreHoglinsForAWhile`);
    /// `setAngerTargetIfCloserThanCurrent` does not re-set the anger
    /// target already held, and `broadcastAngerTarget` skips a hoglin
    /// that cannot be hunted, so the wait starts only when the accepted
    /// target changes the `ANGRY_AT` memory to a huntable hoglin. The
    /// wait drawn here is the guarded one: `set_anger_target`'s own hoglin
    /// roll is kept only where that guard passes.
    pub(in crate::game) fn apply_piglin_anger_target(
        &mut self,
        mob: u32,
        previous_angry: Option<Who>,
        accepted: bool,
    ) {
        let hunt = {
            let changed_to_hoglin = {
                let m = self.mobs.iter().find(|m| m.id == mob);
                m.is_some_and(|m| {
                    m.ai.target != previous_angry
                        && matches!(m.ai.target, Some(Who::Mob(id)) if self.mobs.iter().any(|t| {
                            t.id == id
                                && t.species() == Species::Hoglin
                                && !t.is_baby()
                                && !t.extra.cannot_be_hunted
                        }))
                })
            };
            let recipient_ok = self.mobs.iter().find(|m| m.id == mob).is_some_and(|m| {
                m.species() == Species::Piglin
                    && !m.is_baby()
                    && horizon_client::mobs::piglin::can_hunt(m)
            });
            accepted && recipient_ok && changed_to_hoglin
        };
        // A piglin or brute handed a target is angry at it, which outranks
        // its player and nemesis branches while it stands.
        if accepted
            && let Some(at) = self.mobs.iter().position(|m| {
                m.id == mob && matches!(m.species(), Species::Piglin | Species::PiglinBrute)
            })
            && let Some(who) = self.mobs[at].ai.target
        {
            // Only a guarded hoglin anger target draws the hunt wait:
            // `set_anger_target` samples it from the level random supplied
            // here, and leaves any standing wait alone otherwise.
            horizon_client::mobs::piglin::set_anger_target(
                &mut self.mobs[at],
                who,
                hunt.then_some(&mut self.world.random),
            );
            // `PiglinAi.setAngerTarget`: a player anger target under the
            // `universal_anger` rule also starts the piglin's
            // `UNIVERSAL_ANGER` memory for 600 ticks (a brute's brain has
            // no such memory).
            if who == Who::Player
                && self.mobs[at].species() == Species::Piglin
                && self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::UNIVERSAL_ANGER)
            {
                self.mobs[at].extra.piglin.universal_anger = 600;
            }
        }
    }
    fn item_in_tag(&self, tag: &str, item: &str) -> bool {
        horizon_gameplay::piglins::item_in_tag(self, tag, item)
    }
    pub(in crate::game) fn piglin_loved(&self, item: &str) -> bool {
        horizon_gameplay::piglins::piglin_loved(self, item)
    }
    /// `PiglinAi.isBarterCurrency`: vanilla's answer (`BARTERING_ITEM`), then the
    /// parts of the stack's item (`ItemPart::is_piglin_currency`). An item with no
    /// part for it costs one table lookup.
    pub(in crate::game) fn piglin_currency(&self, stack: &ItemStack) -> bool {
        let mut currency = &*stack.item == BARTERING_ITEM;
        if mod_api::__private::item_listens(mod_api::HookId::IsPiglinCurrency, &stack.item) {
            self.native_is_piglin_currency(stack, &mut currency);
        }
        currency
    }
    /// `ItemStack.has(DataComponents.BLOCKS_ATTACKS)` for a stack.
    fn item_blocks_attacks(&self, stack: &ItemStack) -> bool {
        horizon_gameplay::piglins::item_blocks_attacks(self, stack)
    }
    /// `PiglinAi.isLovedItem` or a preferred weapon (`Piglin.canReplaceCurrentItem`).
    fn piglin_wanted(&self, m: &Mob, item: &str) -> bool {
        horizon_gameplay::piglins::piglin_wanted(self, m, item)
    }
    /// The `SLOT_NAMES` index `getEquipmentSlotForItem` picks: the
    /// `equippable` slot (armour, a shield's off hand), else the main hand.
    fn piglin_slot(&self, item: &str) -> usize {
        horizon_gameplay::piglins::piglin_slot(self, item)
    }
    /// `Piglin.canReplaceCurrentItem`: an empty slot takes anything, a
    /// `PREVENT_ARMOR_CHANGE` piece stays, a wanted item replaces an unwanted
    /// one and never the other way round; when both or neither are wanted,
    /// `Mob.canReplaceCurrentItem` compares armour or weapons.
    fn piglin_can_replace(&self, m: &Mob, stack: &ItemStack, slot: usize) -> bool {
        horizon_gameplay::piglins::piglin_can_replace(self, m, stack, slot)
    }
    /// `SimpleContainer.canAddItem` on the piglin's eight slots.
    fn piglin_can_add(&self, m: &Mob, stack: &ItemStack) -> bool {
        horizon_gameplay::piglins::piglin_can_add(self, m, stack)
    }
    fn piglin_max_stack(&self, item: &str) -> u32 {
        horizon_gameplay::piglins::piglin_max_stack(self, item)
    }
    /// `PiglinAi.wantsToPickup`: babies ignore their own item tag, but can
    /// pick up currency and other loved items just like adults.
    fn piglin_wants(&self, m: &Mob, stack: &ItemStack) -> bool {
        horizon_gameplay::piglins::piglin_wants(self, m, stack)
    }
    /// `Mob.equipItemIfPossible` for a piglin: put it in its slot when that
    /// slot takes it (an armour piece that cannot replace what is worn goes
    /// to an empty main hand), dropping what it replaces by drop chance.
    fn piglin_equip(&mut self, index: usize, stack: &ItemStack) -> bool {
        horizon_gameplay::piglins::piglin_equip(self, index, stack)
    }
    /// `PiglinAi.putInInventory`: what does not fit is thrown at a random
    /// spot nearby.
    fn piglin_stash(&mut self, index: usize, stack: ItemStack) {
        horizon_gameplay::piglins::piglin_stash(self, index, stack);
    }
    /// `PiglinAi.stopHoldingOffHandItem` for something that is not
    /// bartering currency: wear it if it can, else keep it in the inventory.
    fn piglin_keep(&mut self, index: usize, stack: ItemStack) {
        horizon_gameplay::piglins::piglin_keep(self, index, stack);
    }
    /// `BehaviorUtils.throwItem`: toss a stack from a piglin toward `target_pos`.
    fn piglin_throw(&mut self, index: usize, target_pos: [f64; 3], stack: ItemStack) {
        horizon_gameplay::piglins::piglin_throw(self, index, target_pos, stack);
    }
    /// `PiglinAi.isWearingSafeArmor` for the acting player: a stack in an armour
    /// slot (feet, legs, chest, head, `EquipmentSlotGroup.ARMOR`'s order) in
    /// `#minecraft:piglin_safe_armor`, once the parts of its item answered
    /// (`ItemPart::makes_piglins_neutral`). An item with no part for it costs one
    /// table lookup.
    pub(super) fn wearing_gold(&self) -> bool {
        let tag = self
            .res
            .items()
            .item_tags
            .get("minecraft:piglin_safe_armor");
        self.armor.iter().rev().flatten().any(|s| {
            let mut neutral = tag.is_some_and(|t| t.contains(&*s.item));
            if mod_api::__private::item_listens(mod_api::HookId::MakesPiglinsNeutral, &s.item)
                && let Some(epoch) = self.native_lifecycle.epoch()
                && let Some(p) = self.player.as_ref()
            {
                let wearer =
                    mod_api::LivingRef::new(mod_api::EntityRef::new(epoch, p.entity_id as u32));
                self.native_makes_piglins_neutral(s, wearer, &mut neutral);
            }
            neutral
        })
    }
    /// Piglins notice wanted items on the ground within 9 blocks (`PiglinAi.wantsToPickup`:
    /// gold and other loved items, nuggets, food, gear), walk to them and
    /// take them (`GoToWantedItem`, `Piglin.pickUpItem`).
    pub(super) fn piglin_pickups(&mut self) {
        horizon_gameplay::piglins::piglin_pickups(self);
    }
    /// `StartAdmiringItemIfSeen` and the admire activity's stop behaviours, from the
    /// distance squared to `NEAREST_VISIBLE_WANTED_ITEM` and whether that item is loved.
    fn admire_seen_item(&mut self, index: usize, nearest: Option<f64>, loved: bool) {
        horizon_gameplay::piglins::admire_seen_item(self, index, nearest, loved);
    }
    /// `PiglinAi.holdInOffhand` and `admireGoldItem`: the piglin holds `stack`, the one item it
    /// took (`split(1)` from the ground, `consumeAndReturn(1)` from a hand), with its components.
    fn start_admiring(&mut self, index: usize, stack: ItemStack) {
        horizon_gameplay::piglins::start_admiring(self, index, stack);
    }
    /// `PiglinAi.mobInteract`: hand a piglin the held `stack` (`canAdmire`: only
    /// piglin currency is accepted from the hand; other loved items are passed over).
    pub(super) fn give_piglin(&mut self, index: usize, stack: &ItemStack) -> bool {
        if !horizon_gameplay::piglins::give_piglin(self, index, stack) {
            return false;
        }
        // The player keeps the rest, or the whole stack in creative.
        if (self.creative || stack.count > 1) && self.provenance_on() {
            let slot = horizon_items::equipment::OFFHAND;
            if let Some(mut given) = self.mobs[index].extra.slot_stack(slot).cloned() {
                self.provenance_rekey_copy(&mut given);
                self.mobs[index].extra.set_slot_stack(slot, Some(given));
            }
        }
        true
    }
    /// `PiglinAi.stopHoldingOffHandItem`, when the admiring ran out or a hit
    /// stopped it (`piglin::stop_admiring`, which bars the barter). An adult
    /// barters currency after admiring it, loses it to a hit, and equips or keeps
    /// anything else. Babies equip the admired item, or hold it in the main hand
    /// after stashing or throwing the old item. An empty off hand (a second stop
    /// of the same hit) does nothing.
    pub(super) fn finish_admiring(&mut self, mob: u32) {
        horizon_gameplay::piglins::finish_admiring(self, mob);
    }
    /// `PiglinAi.throwItems`: barters and a baby's unwanted main-hand item
    /// use the same player-directed throw.
    fn piglin_throw_items(&mut self, i: usize, items: Vec<ItemStack>) {
        horizon_gameplay::piglins::piglin_throw_items(self, i, items);
    }
    /// `PiglinAi.getNearestVisibleTargetablePlayer` (`NEAREST_VISIBLE_ATTACKABLE_PLAYER`)
    /// over every player: its connection (`None`: the host) and UUID.
    fn nearest_targetable_player_for_piglin(
        &self,
        m: &Mob,
    ) -> Option<(Option<u32>, Option<[i32; 4]>)> {
        let range = m.attrs.follow_range;
        let mut best: Option<((Option<u32>, Option<[i32; 4]>), f64)> = None;
        if let Some(p) = self.player.as_ref()
            && !self.creative
            && !self.spectator()
            && !p.health.dead_or_dying()
        {
            let eye = [p.position.x, p.position.y + 1.62, p.position.z];
            let d2 = m.distance_sqr(p.position);
            if d2 <= range * range && self.can_see(m.center(), eye) {
                let uuid = self
                    .lan_acting_uuid
                    .map(horizon_client::lan::playerdata::uuid_ints)
                    .or(self.level.player_uuid);
                best = Some(((self.lan_acting, uuid), d2));
            }
        }
        if let Some(h) = self.lan.as_ref() {
            for g in &h.hub.guests {
                // The guest acted as now is `self.player` above.
                if Some(g.conn) != self.lan_acting
                    && h.hub.here(g)
                    && g.loaded
                    && !g.dead
                    && !g.spectator()
                    && g.game_mode != 1
                {
                    let eye = [g.position[0], g.position[1] + 1.62, g.position[2]];
                    let pos = Vec3::new(g.position[0], g.position[1], g.position[2]);
                    let d2 = m.distance_sqr(pos);
                    if d2 <= range * range
                        && self.can_see(m.center(), eye)
                        && best.as_ref().is_none_or(|(_, bd)| d2 < *bd)
                    {
                        let uuid = horizon_client::lan::playerdata::uuid_ints(g.uuid);
                        best = Some(((Some(g.conn), Some(uuid)), d2));
                    }
                }
            }
        }
        best.map(|(uuid, _)| uuid)
    }
    /// `PiglinAi.maybeRetaliate` after a player's hit under the `universal_anger`
    /// rule, answered here because it needs every player:
    /// `setAngerTargetToNearestTargetablePlayerIfFound(body, attacker)` for the hit
    /// piglin `mob`, then `broadcastUniversalAnger`: each of `piglins` with a
    /// nearest visible attackable player of its own is angered at that one,
    /// whatever it was after (a hoglin it hunts too). `attacker`: the hitting
    /// player's connection (`None`: the host).
    pub(in crate::game) fn piglin_universal_anger(
        &mut self,
        mob: u32,
        piglins: &[u32],
        attacker: Option<u32>,
    ) {
        let Some(hit) = self.mobs.iter().find(|m| m.id == mob && m.alive()) else {
            return;
        };
        let (conn, uuid) = self
            .nearest_targetable_player_for_piglin(hit)
            .unwrap_or_else(|| (attacker, self.connection_player_uuid(attacker)));
        self.set_universal_anger_target(mob, conn, uuid);
        for &other in piglins {
            let nearest = self
                .mobs
                .iter()
                .find(|m| m.id == other && m.alive() && !m.is_baby())
                .and_then(|m| self.nearest_targetable_player_for_piglin(m));
            if let Some((conn, uuid)) = nearest {
                self.set_universal_anger_target(other, conn, uuid);
            }
        }
    }
    /// The UUID of the player on connection `conn` (`None`: the host).
    fn connection_player_uuid(&self, conn: Option<u32>) -> Option<[i32; 4]> {
        match conn {
            Some(conn) if self.lan_acting != Some(conn) => self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guest(conn))
                .map(|g| horizon_client::lan::playerdata::uuid_ints(g.uuid)),
            Some(_) => self
                .lan_acting_uuid
                .map(horizon_client::lan::playerdata::uuid_ints),
            None => self.level.player_uuid,
        }
    }
    /// `PiglinAi.setAngerTarget` with a player under the `universal_anger` rule:
    /// the piglin's attack target and its `ANGRY_AT` and `UNIVERSAL_ANGER`.
    fn set_universal_anger_target(&mut self, id: u32, conn: Option<u32>, uuid: Option<[i32; 4]>) {
        use horizon_client::mobs::Who;
        if !self.set_event_ai_target(id, Some(Who::Player), conn) {
            return;
        }
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            horizon_client::mobs::piglin::set_universal_anger_target(m, uuid);
        }
    }
    /// `PiglinAi.angerNearbyPiglins`.
    pub(super) fn anger_piglins(&mut self, only_if_seen: bool) {
        // Fake players never become a mob's target.
        if self.lan_acting_fake {
            return;
        }
        let Some(p) = self.player.as_ref() else {
            return;
        };
        if self.creative || self.spectator() {
            return;
        }
        let at = p.position;
        let eye = [at.x, at.y + 1.62, at.z];
        let player_uuid = self
            .lan_acting_uuid
            .map(horizon_client::lan::playerdata::uuid_ints)
            .or(self.level.player_uuid);
        let universal = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::UNIVERSAL_ANGER);
        for i in 0..self.mobs.len() {
            // A hook below may have shortened the list.
            if i >= self.mobs.len() {
                break;
            }
            let m = &self.mobs[i];
            if m.species() != Species::Piglin
                || m.is_baby()
                || !m.alive()
                || !is_idle(m)
                || (m.position.x - at.x).abs() > 16.0
                || (m.position.y - at.y).abs() > 16.0
                || (m.position.z - at.z).abs() > 16.0
            {
                continue;
            }
            if only_if_seen && !self.can_see(m.center(), eye) {
                continue;
            }
            let (target_conn, target_uuid) = universal
                .then(|| self.nearest_targetable_player_for_piglin(m))
                .flatten()
                .unwrap_or((self.lan_acting, player_uuid));
            let id = self.mobs[i].id;
            let change = if mod_api::__private::listened(mod_api::HookId::LivingChangeTarget) {
                let original = self
                    .lan_acting_entity
                    .or_else(|| self.player_identity().map(|(_, id)| id))
                    .and_then(|id| self.entity(id))
                    .and_then(|entity| self.living(entity));
                let Some(original) = original else { continue };
                let Some(epoch) = self.native_lifecycle.epoch() else {
                    continue;
                };
                let mob = mod_api::MobRef::new(mod_api::EntityRef::new(epoch, id));
                self.native_mob_target_event(mob, Some(original), true)
                    .and_then(|target| self.native_mob_bind_target(id, target))
                    .map_or(
                        horizon_client::mobs::TargetChange::Keep,
                        horizon_client::mobs::TargetChange::Set,
                    )
            } else {
                // `ANGRY_AT` names this player, not the nearest one.
                if let Some(host) = self.lan.as_mut() {
                    match target_conn {
                        Some(conn) => host.mob_players.insert(id, conn),
                        None => host.mob_players.remove(&id),
                    };
                }
                horizon_client::mobs::TargetChange::Set(Some(horizon_client::mobs::Who::Player))
            };
            // The hook had `&mut self`: find the piglin again by id.
            let Some(i) = self.mobs.iter().position(|m| m.id == id && !m.removed) else {
                continue;
            };
            let m = &mut self.mobs[i];
            let previous = m.ai.target;
            horizon_client::mobs::piglin::set_guarded_anger_target(m, target_uuid);
            m.ai.target = match change {
                horizon_client::mobs::TargetChange::Keep => previous,
                horizon_client::mobs::TargetChange::Set(target) => target,
            };
        }
    }
    /// A clear line of sight between two points (blocks with collision stop it).
    fn can_see(&self, from: [f64; 3], to: [f64; 3]) -> bool {
        let steps = 32;
        (1..steps).all(|i| {
            let f = f64::from(i) / f64::from(steps);
            let p = [
                from[0] + (to[0] - from[0]) * f,
                from[1] + (to[1] - from[1]) * f,
                from[2] + (to[2] - from[2]) * f,
            ];
            !self
                .res
                .facts()
                .get(self.world.block(
                    p[0].floor() as i32,
                    p[1].floor() as i32,
                    p[2].floor() as i32,
                ))
                .full_collision
        })
    }
    /// Whether breaking or opening this block angers piglins.
    pub(super) fn guarded_by_piglins(&self, name: &str) -> bool {
        self.res
            .items()
            .block_tags
            .get("minecraft:guarded_by_piglins")
            .is_some_and(|t| t.contains(name))
    }
}

impl PiglinLevel for Game<'_> {
    fn piglin_barter_items(&mut self) -> Vec<ItemStack> {
        // `PiglinAi.getBarterResponseItems` gives the roll the level and no origin.
        let place = self.hit_place(None);
        let items = world_items!(self);
        let table = "minecraft:gameplay/piglin_bartering";
        let sequence = items
            .loot_sequence(table)
            .unwrap_or_else(|| "minecraft:gameplay/piglin_bartering".to_owned());
        let random = self.rand_sequences.get(&sequence, self.level.seed);
        let mut drops = horizon_world::loot::with_native_loot_place(place, || {
            items.loot_table(table, false, None, random)
        });
        // `LootContextParamSets.PIGLIN_BARTER` has no ORIGIN.
        self.search_drop_maps(&mut drops, None, false);
        drops
    }
    fn res_items(&self) -> &Items {
        self.res.items()
    }
    fn world_items(&self) -> &Items {
        self.items()
    }
    fn item_in_tag(&self, tag: &str, item: &str) -> bool {
        Game::item_in_tag(self, tag, item)
    }
    fn piglin_loved(&self, item: &str) -> bool {
        Game::piglin_loved(self, item)
    }
    fn piglin_currency(&self, stack: &ItemStack) -> bool {
        Game::piglin_currency(self, stack)
    }
    fn item_blocks_attacks(&self, stack: &ItemStack) -> bool {
        Game::item_blocks_attacks(self, stack)
    }
    fn piglin_wanted(&self, m: &Mob, item: &str) -> bool {
        Game::piglin_wanted(self, m, item)
    }
    fn piglin_slot(&self, item: &str) -> usize {
        Game::piglin_slot(self, item)
    }
    fn piglin_can_replace(&self, m: &Mob, stack: &ItemStack, slot: usize) -> bool {
        Game::piglin_can_replace(self, m, stack, slot)
    }
    fn piglin_can_add(&self, m: &Mob, stack: &ItemStack) -> bool {
        Game::piglin_can_add(self, m, stack)
    }
    fn piglin_max_stack(&self, item: &str) -> u32 {
        Game::piglin_max_stack(self, item)
    }
    fn piglin_wants(&self, m: &Mob, stack: &ItemStack) -> bool {
        Game::piglin_wants(self, m, stack)
    }
    fn piglin_equip(&mut self, index: usize, stack: &ItemStack) -> bool {
        Game::piglin_equip(self, index, stack)
    }
    fn piglin_stash(&mut self, index: usize, stack: ItemStack) {
        Game::piglin_stash(self, index, stack);
    }
    fn piglin_keep(&mut self, index: usize, stack: ItemStack) {
        Game::piglin_keep(self, index, stack);
    }
    fn piglin_throw(&mut self, index: usize, target_pos: [f64; 3], stack: ItemStack) {
        Game::piglin_throw(self, index, target_pos, stack);
    }
    fn admire_seen_item(&mut self, index: usize, nearest: Option<f64>, loved: bool) {
        Game::admire_seen_item(self, index, nearest, loved);
    }
    fn start_admiring(&mut self, index: usize, stack: ItemStack) {
        Game::start_admiring(self, index, stack);
    }
    fn piglin_throw_items(&mut self, i: usize, items: Vec<ItemStack>) {
        Game::piglin_throw_items(self, i, items);
    }
    fn piglin_throw_target(&self, at: Vec3) -> Option<[f64; 3]> {
        let host = self
            .player
            .as_ref()
            .filter(|p| !p.health.dead_or_dying() && !self.spectator())
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        let guests = self.lan.iter().flat_map(|h| {
            h.hub
                .guests
                .iter()
                .filter(|g| h.hub.here(g) && g.loaded && !g.dead && !g.spectator())
                .map(|g| g.position)
        });
        let d = |p: &[f64; 3]| at.distance_squared(Vec3::new(p[0], p[1], p[2]));
        host.into_iter()
            .chain(guests)
            .filter(|p| d(p) < 256.0)
            .min_by(|a, b| d(a).total_cmp(&d(b)))
            .map(|p| [p[0], p[1] + 1.0, p[2]])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `PiglinAi.throwItemsTowardPos` swings the off hand once when it has
    /// something to throw, so barters leave the admiring hand (#12512).
    #[test]
    #[ignore = "daily"]
    fn a_throw_swings_the_off_hand_once() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command("summon piglin 8.5 80 8.5 {NoAI:1b,PersistenceRequired:1b}"));
        let i = game
            .mobs
            .iter()
            .position(|m| m.species() == Species::Piglin)
            .expect("the summoned piglin");
        // An empty list has nothing to throw and leaves the body alone.
        game.piglin_throw_items(i, Vec::new());
        assert!(!game.mobs[i].ai.swinging);
        game.piglin_throw_items(i, vec![ItemStack::new("minecraft:gold_ingot", 1)]);
        let m = &game.mobs[i];
        assert!(m.ai.swinging, "the throw starts a swing");
        // The off hand's arm: the right one only when the piglin is left-handed.
        assert_eq!(m.extra.swing_right_arm, Some(m.main_arm_left()));
        assert_eq!(m.swing_duration(), 6, "SwingAnimation.DEFAULT's ticks");
    }

    /// `BehaviorUtils.throwItem` sets the thrower (`ItemEntity.setThrower`),
    /// which saves as the item's `Thrower` NBT: a piglin's barter throw
    /// carries the piglin's UUID.
    #[test]
    #[ignore = "daily"]
    fn a_piglin_throw_sets_the_thrower() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command("summon piglin 8.5 80 8.5 {NoAI:1b,PersistenceRequired:1b}"));
        let i = game
            .mobs
            .iter()
            .position(|m| m.species() == Species::Piglin)
            .expect("the summoned piglin");
        let piglin = game.mobs[i].id;
        assert!(game.dropped.is_empty());
        game.piglin_throw_items(i, vec![ItemStack::new("minecraft:gold_ingot", 1)]);
        let uuid = game.mob_uuid(piglin);
        let thrown = game.dropped.last().expect("the thrown barter");
        assert_eq!(&*thrown.stack.item, "minecraft:gold_ingot");
        assert_eq!(thrown.thrower, Some(uuid), "the piglin is the thrower");
        let tag = crate::entity_nbt::item_entity_to_nbt(thrown, [0; 4], None);
        assert_eq!(
            tag.get("Thrower"),
            Some(&horizon_core::nbt::Tag::IntArray(uuid.to_vec())),
            "and it saves as Thrower"
        );
    }

    /// `HurtByTargetGoal.alertOthers` hands each alerted mob the attacker itself
    /// (`alertOther(other, this.mob.getLastHurtByMob())`, then `other.setTarget`). With two
    /// players on, a zombified piglin alerted by one that player 12 hit takes player 12,
    /// though player 13 is the player nearest to it.
    #[test]
    #[ignore = "daily"]
    fn an_alerted_zombified_piglin_targets_the_attacker_not_its_nearest_player() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::native_item_places::tests::{guest, open_to_lan};
        use horizon_client::mobs::{Mob, MobEvent, Who};
        use horizon_core::geometry::Vec3;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombified_piglin")
                .unwrap()
                .clone();
            for (id, x) in [(9001, 0.0), (9002, 20.0)] {
                game.mobs
                    .push(Mob::new(id, kind.clone(), Vec3::new(x, 64.0, 0.0), 0.0));
            }
            open_to_lan(game);
            for (conn, x) in [(12, 2.0), (13, 22.0)] {
                let mut placed = guest(conn);
                placed.loaded = true;
                placed.position = [x, 64.0, 0.0];
                game.lan.as_mut().unwrap().hub.guests.push(placed);
            }
            // Player 12 hit the first piglin, whose tick sent the alert; the second sees
            // player 13, its nearest.
            let host = game.lan.as_mut().unwrap();
            host.mob_players.insert(9002, 13);
            let previous = game.guest_identity(13).unwrap().0;
            game.mobs
                .iter_mut()
                .find(|m| m.id == 9002)
                .unwrap()
                .ai
                .guest_identity = Some((13, previous));
            game.handle_mob_events(vec![MobEvent::SetTarget {
                mob: 9002,
                target: Who::Player,
                player: Some(12),
            }])
            .unwrap();
            let alerted = game.mobs.iter().find(|m| m.id == 9002).unwrap();
            assert_eq!(alerted.ai.target, Some(Who::Player));
            assert_eq!(
                game.lan.as_ref().unwrap().mob_players.get(&9002),
                Some(&12),
                "the alerted piglin goes for player 12, who hit the first one"
            );
            // Another source queued an alert from the same idle snapshot.
            game.handle_mob_events(vec![MobEvent::SetTarget {
                mob: 9002,
                target: Who::Player,
                player: Some(13),
            }])
            .unwrap();
            assert_eq!(game.lan.as_ref().unwrap().mob_players.get(&9002), Some(&12));

            // Reconnect before the recipient borrows the attacker's view.
            game.guest_disconnected(12);
            let host = game.lan.as_mut().unwrap();
            let index = host.hub.guests.iter().position(|g| g.conn == 12).unwrap();
            let old = host.hub.guests.remove(index);
            let mut returning = guest(14);
            returning.uuid = old.uuid;
            returning.loaded = true;
            returning.position = old.position;
            host.hub.guests.push(returning);
            let views = game.lan_guest_views();
            let alerted = game.mobs.iter().find(|m| m.id == 9002).unwrap();
            assert_eq!(
                crate::game::lan_mobs::player_for(alerted, None, &views, Some(12)).0,
                Some(14)
            );
        });
    }

    /// `PiglinAi.setAngerTarget` for a broadcast recipient: taking a hoglin
    /// as the anger target starts the `HUNTED_RECENTLY` wait (600-2400
    /// ticks). `setAngerTargetIfCloserThanCurrent` does not re-set a target
    /// already held, so a duplicate alert draws no second wait, and
    /// `broadcastAngerTarget` skips a hoglin that cannot be hunted.
    #[test]
    #[ignore = "daily"]
    fn a_recipient_angered_by_a_hoglin_waits_before_hunting_again() {
        use crate::game::native_entity_refs::tests::with_game;
        use horizon_client::mobs::{Mob, MobEvent, Who};
        use horizon_core::geometry::Vec3;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let piglin_kind = game
                .res
                .mob_types()
                .get("minecraft:piglin")
                .unwrap()
                .clone();
            let hoglin_kind = game
                .res
                .mob_types()
                .get("minecraft:hoglin")
                .unwrap()
                .clone();
            game.mobs.push(Mob::new(
                9001,
                piglin_kind.clone(),
                Vec3::new(0.0, 64.0, 0.0),
                0.0,
            ));
            game.mobs
                .push(Mob::new(9002, hoglin_kind, Vec3::new(3.0, 64.0, 0.0), 0.0));
            game.mobs
                .push(Mob::new(9003, piglin_kind, Vec3::new(6.0, 64.0, 0.0), 0.0));
            let alert = |game: &mut crate::game::Game<'_>| {
                game.handle_mob_events(vec![MobEvent::SetTarget {
                    mob: 9001,
                    target: Who::Mob(9002),
                    player: None,
                }])
                .unwrap();
            };
            // Sentinel: a fresh anger target replaces any previous hunt wait.
            game.mobs
                .iter_mut()
                .find(|m| m.id == 9001)
                .unwrap()
                .extra
                .piglin
                .hunt_wait = Some(42);
            alert(game);
            let recipient = game.mobs.iter().find(|m| m.id == 9001).unwrap();
            assert_eq!(recipient.ai.target, Some(Who::Mob(9002)));
            assert_eq!(
                recipient.extra.piglin.angry_at,
                Some(Who::Mob(9002)),
                "the recipient's ANGRY_AT memory"
            );
            assert_eq!(recipient.extra.anger, 600, "the recipient's anger counter");
            assert!(
                matches!(recipient.extra.piglin.hunt_wait, Some(600..=2400)),
                "the recipient waits before hunting again: {:?}",
                recipient.extra.piglin.hunt_wait
            );
            // A duplicate alert for the target already held draws no new wait.
            game.mobs
                .iter_mut()
                .find(|m| m.id == 9001)
                .unwrap()
                .extra
                .piglin
                .hunt_wait = Some(42);
            alert(game);
            assert_eq!(
                game.mobs
                    .iter()
                    .find(|m| m.id == 9001)
                    .unwrap()
                    .extra
                    .piglin
                    .hunt_wait,
                Some(42),
                "re-alerting the held hoglin starts no second wait"
            );
            // `setAngerTargetIfCloserThanCurrent` keys on the `ANGRY_AT`
            // memory, not the attack target: a recipient whose attack target
            // already is the hoglin but whose anger stands elsewhere starts
            // the wait when the anger target changes to it.
            {
                let m = game.mobs.iter_mut().find(|m| m.id == 9001).unwrap();
                m.extra.piglin.hunt_wait = Some(42);
                m.extra.piglin.angry_at = Some(Who::Mob(9003));
                m.extra.anger = 600;
            }
            alert(game);
            assert!(
                matches!(
                    game.mobs
                        .iter()
                        .find(|m| m.id == 9001)
                        .unwrap()
                        .extra
                        .piglin
                        .hunt_wait,
                    Some(600..=2400)
                ),
                "changing the ANGRY_AT memory to the hoglin starts the wait"
            );
            assert_eq!(
                game.mobs
                    .iter()
                    .find(|m| m.id == 9001)
                    .unwrap()
                    .extra
                    .piglin
                    .angry_at,
                Some(Who::Mob(9002))
            );
            // A hoglin that cannot be hunted starts no wait in a recipient.
            game.mobs
                .iter_mut()
                .find(|m| m.id == 9003)
                .unwrap()
                .extra
                .piglin
                .hunt_wait = Some(42);
            game.mobs
                .iter_mut()
                .find(|m| m.id == 9002)
                .unwrap()
                .extra
                .cannot_be_hunted = true;
            game.handle_mob_events(vec![MobEvent::SetTarget {
                mob: 9003,
                target: Who::Mob(9002),
                player: None,
            }])
            .unwrap();
            assert_eq!(
                game.mobs
                    .iter()
                    .find(|m| m.id == 9003)
                    .unwrap()
                    .extra
                    .piglin
                    .hunt_wait,
                Some(42),
                "an unhuntable hoglin starts no wait"
            );
        });
    }

    /// `PiglinAi.setAngerTarget` for a broadcast recipient: a player anger
    /// target under the `universal_anger` rule also starts the piglin's
    /// `UNIVERSAL_ANGER` memory for 600 ticks beside its `ANGRY_AT`; a
    /// brute's brain has no such memory.
    #[test]
    #[ignore = "daily"]
    fn a_recipient_angered_at_a_player_under_universal_anger_keeps_it() {
        use crate::game::native_entity_refs::tests::with_game;
        use horizon_client::mobs::{Mob, MobEvent, Who};
        use horizon_core::geometry::Vec3;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            assert!(game.ui.rules.set_string("universal_anger", "true"));
            let piglin_kind = game
                .res
                .mob_types()
                .get("minecraft:piglin")
                .unwrap()
                .clone();
            let brute_kind = game
                .res
                .mob_types()
                .get("minecraft:piglin_brute")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(9001, piglin_kind, Vec3::new(0.0, 64.0, 0.0), 0.0));
            game.mobs
                .push(Mob::new(9002, brute_kind, Vec3::new(3.0, 64.0, 0.0), 0.0));
            game.handle_mob_events(vec![
                MobEvent::SetTarget {
                    mob: 9001,
                    target: Who::Player,
                    player: None,
                },
                MobEvent::SetTarget {
                    mob: 9002,
                    target: Who::Player,
                    player: None,
                },
            ])
            .unwrap();
            let piglin = game.mobs.iter().find(|m| m.id == 9001).unwrap();
            assert_eq!(piglin.ai.target, Some(Who::Player));
            assert_eq!(piglin.extra.piglin.angry_at, Some(Who::Player));
            assert_eq!(piglin.extra.anger, 600);
            assert_eq!(piglin.extra.piglin.universal_anger, 600);
            let brute = game.mobs.iter().find(|m| m.id == 9002).unwrap();
            assert_eq!(brute.extra.piglin.angry_at, Some(Who::Player));
            assert_eq!(
                brute.extra.piglin.universal_anger, 0,
                "a brute's brain has no UNIVERSAL_ANGER memory"
            );
        });
    }

    /// `PiglinAi.setAngerTargetIfCloserThanCurrent` at delivery: two
    /// broadcasts in one batch both pass the snapshot test against the
    /// anger held at tick time (the mob at 10), so the second, farther
    /// offer (at 5) must not displace the nearer first (at 2) — delivery
    /// rechecks against the live `ANGRY_AT` the first offer set. A dead
    /// current still in the level resolves the same way and stands.
    #[test]
    #[ignore = "daily"]
    fn a_second_broadcast_in_one_batch_is_rechecked_against_the_first() {
        use crate::game::native_entity_refs::tests::with_game;
        use horizon_client::mobs::{Mob, MobEvent, Who};
        use horizon_core::geometry::Vec3;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let piglin_kind = game
                .res
                .mob_types()
                .get("minecraft:piglin")
                .unwrap()
                .clone();
            let zombie_kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs.push(Mob::new(
                9001,
                piglin_kind.clone(),
                Vec3::new(0.0, 64.0, 0.0),
                0.0,
            ));
            for (id, x) in [(9002, 2.0), (9003, 5.0), (9004, 10.0)] {
                game.mobs.push(Mob::new(
                    id,
                    zombie_kind.clone(),
                    Vec3::new(x, 64.0, 0.0),
                    0.0,
                ));
            }
            {
                let m = game.mobs.iter_mut().find(|m| m.id == 9001).unwrap();
                m.ai.target = Some(Who::Mob(9004));
                m.extra.piglin.angry_at = Some(Who::Mob(9004));
                m.extra.anger = 600;
            }
            game.handle_mob_events(vec![
                MobEvent::PiglinAngerTarget {
                    mob: 9001,
                    target: Who::Mob(9002),
                    player: None,
                },
                MobEvent::PiglinAngerTarget {
                    mob: 9001,
                    target: Who::Mob(9003),
                    player: None,
                },
            ])
            .unwrap();
            let recipient = game.mobs.iter().find(|m| m.id == 9001).unwrap();
            assert_eq!(
                recipient.ai.target,
                Some(Who::Mob(9002)),
                "the nearer first offer stands"
            );
            assert_eq!(
                recipient.extra.piglin.angry_at,
                Some(Who::Mob(9002)),
                "the farther second offer did not re-anger the recipient"
            );
            // A dead current still in the level (9006, health 0, not yet
            // removed) resolves and stands against a farther offer.
            game.mobs.push(Mob::new(
                9005,
                piglin_kind.clone(),
                Vec3::new(20.0, 64.0, 0.0),
                0.0,
            ));
            let mut dead = Mob::new(9006, zombie_kind.clone(), Vec3::new(21.0, 64.0, 0.0), 0.0);
            dead.health = 0.0;
            game.mobs.push(dead);
            {
                let m = game.mobs.iter_mut().find(|m| m.id == 9005).unwrap();
                m.ai.target = Some(Who::Mob(9006));
                m.extra.piglin.angry_at = Some(Who::Mob(9006));
                m.extra.anger = 600;
            }
            game.handle_mob_events(vec![MobEvent::PiglinAngerTarget {
                mob: 9005,
                target: Who::Mob(9002),
                player: None,
            }])
            .unwrap();
            let recipient = game.mobs.iter().find(|m| m.id == 9005).unwrap();
            assert_eq!(
                recipient.ai.target,
                Some(Who::Mob(9006)),
                "the nearer dead current stands"
            );
            assert_eq!(recipient.extra.piglin.angry_at, Some(Who::Mob(9006)));
            // A removed current (9008, nearer than the offer but gone
            // from the level) counts as no current, so the farther
            // offer takes the recipient.
            game.mobs.push(Mob::new(
                9007,
                piglin_kind.clone(),
                Vec3::new(30.0, 64.0, 0.0),
                0.0,
            ));
            let mut gone = Mob::new(9008, zombie_kind.clone(), Vec3::new(31.0, 64.0, 0.0), 0.0);
            gone.removed = true;
            game.mobs.push(gone);
            {
                let m = game.mobs.iter_mut().find(|m| m.id == 9007).unwrap();
                m.ai.target = Some(Who::Mob(9008));
                m.extra.piglin.angry_at = Some(Who::Mob(9008));
                m.extra.anger = 600;
            }
            game.handle_mob_events(vec![MobEvent::PiglinAngerTarget {
                mob: 9007,
                target: Who::Mob(9002),
                player: None,
            }])
            .unwrap();
            let recipient = game.mobs.iter().find(|m| m.id == 9007).unwrap();
            assert_eq!(
                recipient.ai.target,
                Some(Who::Mob(9002)),
                "the nearer removed current counts as none"
            );
            assert_eq!(recipient.extra.piglin.angry_at, Some(Who::Mob(9002)));
        });
    }

    /// `PiglinAi.setAngerTargetIfCloserThanCurrent` at delivery, with
    /// players: the current `ANGRY_AT` player is the recipient's bound
    /// player and the incoming player is the offer's stamp, compared by
    /// their own distances — never the broadcaster's player for both.
    /// Player 12 stands at 4 and player 13 at 1 from the recipient; an
    /// offer of a mob at 3 displaces the first (4) but not the second,
    /// and an offer of player 12 itself does not refresh the held anger.
    #[test]
    #[ignore = "daily"]
    fn a_broadcast_offer_compares_the_recipients_own_player() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::native_item_places::tests::{guest, open_to_lan};
        use horizon_client::mobs::{Mob, MobEvent, Who};
        use horizon_core::geometry::Vec3;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let piglin_kind = game
                .res
                .mob_types()
                .get("minecraft:piglin")
                .unwrap()
                .clone();
            let zombie_kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(9001, piglin_kind, Vec3::new(0.0, 64.0, 0.0), 0.0));
            game.mobs
                .push(Mob::new(9003, zombie_kind, Vec3::new(3.0, 64.0, 0.0), 0.0));
            open_to_lan(game);
            for (conn, x) in [(12, 4.0), (13, 1.0)] {
                let mut placed = guest(conn);
                placed.loaded = true;
                placed.position = [x, 64.0, 0.0];
                game.lan.as_mut().unwrap().hub.guests.push(placed);
            }
            let angry_at_player = |game: &mut crate::game::Game<'_>, conn: u32, anger: i32| {
                game.lan.as_mut().unwrap().mob_players.insert(9001, conn);
                let m = game.mobs.iter_mut().find(|m| m.id == 9001).unwrap();
                m.ai.target = Some(Who::Player);
                m.extra.piglin.angry_at = Some(Who::Player);
                m.extra.anger = anger;
            };
            // Bound to player 12 (distance 4): the mob at 3 is nearer.
            angry_at_player(game, 12, 600);
            game.handle_mob_events(vec![MobEvent::PiglinAngerTarget {
                mob: 9001,
                target: Who::Mob(9003),
                player: None,
            }])
            .unwrap();
            let recipient = game.mobs.iter().find(|m| m.id == 9001).unwrap();
            assert_eq!(
                recipient.ai.target,
                Some(Who::Mob(9003)),
                "the mob at 3 displaces player 12 at 4"
            );
            assert_eq!(recipient.extra.piglin.angry_at, Some(Who::Mob(9003)));
            // Bound to player 13 (distance 1): the mob at 3 is farther.
            angry_at_player(game, 13, 600);
            game.handle_mob_events(vec![MobEvent::PiglinAngerTarget {
                mob: 9001,
                target: Who::Mob(9003),
                player: None,
            }])
            .unwrap();
            let recipient = game.mobs.iter().find(|m| m.id == 9001).unwrap();
            assert_eq!(
                recipient.ai.target,
                Some(Who::Player),
                "player 13 at 1 stands against the mob at 3"
            );
            assert_eq!(recipient.extra.piglin.angry_at, Some(Who::Player));
            // Bound to player 12 again: an offer of player 12 itself is
            // the held anger, so the anger counter is not refreshed; an
            // offer of player 13 (nearer) is accepted and rebinds.
            angry_at_player(game, 12, 123);
            game.handle_mob_events(vec![MobEvent::PiglinAngerTarget {
                mob: 9001,
                target: Who::Player,
                player: Some(12),
            }])
            .unwrap();
            let recipient = game.mobs.iter().find(|m| m.id == 9001).unwrap();
            assert_eq!(
                recipient.extra.anger, 123,
                "re-offering the held player starts no new anger"
            );
            game.handle_mob_events(vec![MobEvent::PiglinAngerTarget {
                mob: 9001,
                target: Who::Player,
                player: Some(13),
            }])
            .unwrap();
            let recipient = game.mobs.iter().find(|m| m.id == 9001).unwrap();
            assert_eq!(recipient.ai.target, Some(Who::Player));
            assert_eq!(recipient.extra.anger, 600, "the nearer player 13 is taken");
            assert_eq!(
                game.lan.as_ref().unwrap().mob_players.get(&9001),
                Some(&13),
                "the recipient is bound to player 13"
            );
        });
    }

    /// `PiglinAi.maybeRetaliate` under the `universal_anger` rule (#20657): player 12 hits
    /// piglin 9001, which stands by player 13; piglin 9002 stands by player 12 and hunts a
    /// hoglin. Each is angered at its own nearest visible attackable player
    /// (`setAngerTargetToNearestTargetablePlayerIfFound`, `broadcastUniversalAnger`),
    /// the hunter included, and keeps `UNIVERSAL_ANGER`.
    #[test]
    #[ignore = "daily"]
    fn universal_anger_sends_each_piglin_to_its_own_nearest_player() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::native_item_places::tests::{guest, open_to_lan};
        use horizon_client::mobs::{Mob, MobEvent, Who};
        use horizon_core::geometry::Vec3;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.player = None;
            let kind = game
                .res
                .mob_types()
                .get("minecraft:piglin")
                .unwrap()
                .clone();
            for (id, x) in [(9001, 20.0), (9002, 0.0)] {
                game.mobs
                    .push(Mob::new(id, kind.clone(), Vec3::new(x, 64.0, 0.0), 0.0));
            }
            game.mobs
                .iter_mut()
                .find(|m| m.id == 9002)
                .unwrap()
                .ai
                .target = Some(Who::Mob(77));
            open_to_lan(game);
            for (conn, x) in [(12, 2.0), (13, 22.0)] {
                let mut placed = guest(conn);
                placed.loaded = true;
                placed.position = [x, 64.0, 0.0];
                game.lan.as_mut().unwrap().hub.guests.push(placed);
            }
            game.handle_mob_events(vec![MobEvent::PiglinUniversalAnger {
                mob: 9001,
                piglins: vec![9002],
                player: Some(12),
            }])
            .unwrap();
            for (id, conn) in [(9001, 13), (9002, 12)] {
                let m = game.mobs.iter().find(|m| m.id == id).unwrap();
                assert_eq!(m.ai.target, Some(Who::Player), "piglin {id}");
                assert!(m.extra.piglin.universal_anger > 0, "piglin {id}");
                assert_eq!(
                    game.lan.as_ref().unwrap().mob_players.get(&id),
                    Some(&conn),
                    "piglin {id} goes for its nearest player"
                );
            }
        });
    }
}

#[cfg(test)]
#[path = "tests/zombified_piglin_anger_save_tests.rs"]
mod zombified_piglin_anger_save_tests;
