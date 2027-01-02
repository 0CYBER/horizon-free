//! Zombie villagers in the world: zombies turning the villagers they kill
//! into zombie villagers (`Zombie.killedEntity`), the golden apple that starts
//! a cure (`ZombieVillager.mobInteract`), and the cured villager that
//! remembers who saved it (`ZombieVillager.finishConversion`).
use super::{Game, commands::Target};
use horizon_client::{
    advancements as adv,
    gossip::GossipType,
    items::ItemStack,
    lan::playerdata,
    mobs::{Mob, Species, drops, finalize, villager, zombie_villager},
};
use horizon_core::random::RandomSource;
use horizon_items::enchant::Enchantments;
use horizon_world::food::Difficulty;

/// The `Zombie` subclasses that convert the villagers they kill.
fn is_zombie(s: Species) -> bool {
    matches!(
        s,
        Species::Zombie
            | Species::Husk
            | Species::Drowned
            | Species::Frostbite
            | Species::ZombieVillager
            | Species::ZombifiedPiglin
    )
}
/// Whether a zombie turns the villager it killed: always on Hard, half the
/// time on Normal (`Zombie.killedEntity`).
fn infects(difficulty: Difficulty, coin: impl FnOnce() -> bool) -> bool {
    match difficulty {
        Difficulty::Hard => true,
        Difficulty::Normal => !coin(),
        _ => false,
    }
}

impl Game<'_> {
    /// `ZombieVillager.handleEntityEvent(16)`: only the client plays the cure sound.
    pub(super) fn zombie_villager_cure_sound(&mut self, id: u32) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
            && let Some(horizon_client::mobs::MobEvent::Sound(name, at, volume, pitch)) =
                zombie_villager::cure_sound(m)
        {
            self.audio
                .play_unshared(&format!("minecraft:{name}"), Some(at), volume, pitch);
        }
    }

    /// `Zombie.killedEntity`: a villager killed by a zombie may rise as a
    /// zombie villager keeping its profession, trades and gossip.
    pub(super) fn zombie_killed(&mut self, killer: u32, victim: u32) {
        let Some(k) = self.mobs.iter().position(|m| m.id == killer) else {
            return;
        };
        let Some(v) = self.mobs.iter().position(|m| m.id == victim) else {
            return;
        };
        if !is_zombie(self.mobs[k].species())
            || self.mobs[v].species() != Species::Villager
            || self.mobs[v].alive()
            || self.mobs[v].removed
        {
            return;
        }
        let difficulty = self.world.health_rules.difficulty;
        let random = &mut self.mobs[k].random;
        if !infects(difficulty, || random.next_boolean()) {
            return;
        }
        // The villager is gone without dying: no drops, no death animation.
        let old = self.mobs[v].clone();
        self.mobs[v].removed = true;
        self.mobs[v].health = 0.0;
        let at = [old.position.x, old.position.y, old.position.z];
        let Some(id) = self.spawn_converted(&old, "minecraft:zombie_villager", at) else {
            return;
        };
        let ensure = self.mobs.iter().position(|m| m.id == victim);
        let ensure = ensure.and_then(|i| self.ensure_offers(i));
        let old = ensure.map_or(old, |i| self.mobs[i].clone());
        let Some(z) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        convert_to_zombie_villager(&old, z);
        // `Mob.convertTo`: the zombie villager keeps the villager's tags,
        // team and mods' attachments. Unlike `convert_to`, which copies
        // before the join, `spawn_converted` has already finalized and joined
        // the replacement, so this copy wins over any join listener's values.
        self.transfer_conversion_identity(old.id, id);
        self.copy_conversion_attachments(old.id, id, "minecraft:zombie_villager");
        self.portals.level.entities.remove(&old.id);
        for rider in self.mobs.iter_mut() {
            if rider.extra.mount == Some(old.id) {
                rider.extra.mount = Some(id);
            }
        }
        if old.extra.mount.is_some() {
            self.position_riders();
        }
        if !self.mobs[k].silent {
            let at = self.mobs[k].position;
            self.level_event_at(
                1026,
                [
                    at.x.floor() as i32,
                    at.y.floor() as i32,
                    at.z.floor() as i32,
                ],
                0,
            );
        }
    }

    /// `ZombieVillager.mobInteract`: a golden apple on a weakened zombie
    /// villager starts the cure and is eaten; without weakness it does
    /// nothing. Returns whether the click was used.
    pub(super) fn interact_zombie_villager(&mut self, index: usize, item: &str) -> bool {
        let m = &self.mobs[index];
        if m.species() != Species::ZombieVillager || item != "minecraft:golden_apple" {
            return false;
        }
        if !m.has_effect("minecraft:weakness") {
            return true;
        }
        self.consume_held();
        // `player.getUUID()`: the acting player, a server's guest included.
        let starter = Some(self.acting_player_uuid());
        let time = zombie_villager::WAIT_MIN
            + self.mobs[index]
                .random
                .next_int_bound(zombie_villager::WAIT_SPREAD)
                .unwrap_or(0);
        let mut events = Vec::new();
        zombie_villager::start_converting(&mut self.mobs[index], starter, time, &mut events);
        let _ = self.handle_mob_events(events);
        self.swing_arm();
        true
    }

    /// The mob `old` turns into: it has `old`'s custom data before it joins.
    fn spawn_converted(&mut self, old: &Mob, kind: &str, at: [f64; 3]) -> Option<u32> {
        let site = super::creatures::SpawnSite::Finalizing(
            horizon_client::mobs::spawn_rules::Reason::Conversion,
        );
        let mob = self.create_mob_reason(kind, at, old.persistent, site, None)?;
        self.copy_conversion_data(old.id, mob.id);
        self.insert_spawned_mob(mob)
    }

    /// `ZombieVillager.finishConversion`: the villager returns with its
    /// data, trades, experience and gossip, and the curing player earns the
    /// village's trust.
    pub(super) fn cure_zombie_villager(&mut self, id: u32) {
        let Some(i) = self.mobs.iter().position(|m| m.id == id) else {
            return;
        };
        if self.mobs[i].removed || zombie_villager::cure(&self.mobs[i]).is_none() {
            return;
        }
        let old = self.mobs[i].clone();
        self.mobs[i].removed = true;
        let at = [old.position.x, old.position.y, old.position.z];
        let Some(vid) = self.spawn_converted(&old, "minecraft:villager", at) else {
            return;
        };
        // The villager's `addEffect(CONFUSION, 200)` asks `canBeAffected`
        // first, as in vanilla, on the fresh villager.
        let nausea =
            self.can_be_affected(Some(vid as i32), "minecraft:villager", "minecraft:nausea");
        let Some(v) = self.mobs.iter_mut().find(|m| m.id == vid) else {
            return;
        };
        let drops = convert_to_villager(&old, v, nausea, &world_stations!(self).enchantments);
        // `Mob.convertTo`: the cured villager keeps the zombie villager's
        // tags, team and mods' attachments.
        // `spawn_converted` has already finalized and joined the replacement, so
        // this copy wins over any join listener's values, where `convert_to`'s
        // pre-join copy loses to them.
        self.transfer_conversion_identity(old.id, vid);
        self.copy_conversion_attachments(old.id, vid, "minecraft:villager");
        self.portals.level.entities.remove(&old.id);
        for rider in self.mobs.iter_mut() {
            if rider.extra.mount == Some(old.id) {
                rider.extra.mount = Some(vid);
            }
        }
        if old.extra.mount.is_some() {
            self.position_riders();
        }
        for stack in drops {
            self.spawn_item_own(stack, [old.position.x, old.position.y, old.position.z], 10);
        }
        // `level.getPlayerByUUID(conversionStarter)`: the player who fed the
        // apple, if still in this level (the host or a server's guest), also
        // when another region of it holds them.
        let starter = zombie_villager::cure(&old).and_then(|c| c.starter);
        let here = starter.and_then(|uuid| self.player_here(uuid));
        let far = |uuid| {
            (self.lan.as_ref())
                .and_then(|h| {
                    h.hub
                        .roster_other_place(None, Some(playerdata::ints_uuid(uuid)))
                })
                .is_some_and(|(_, _, place)| place.dimension == self.dim.id())
        };
        let curer = starter.filter(|&uuid| here.is_some() || far(uuid));
        // `Villager.onReputationEventFrom(ZOMBIE_VILLAGER_CURED)`.
        let Some(v) = self.mobs.iter_mut().find(|m| m.id == vid) else {
            return;
        };
        if let Some(uuid) = curer {
            let g = &mut villager::ext_mut(v).gossips;
            g.add(uuid, GossipType::MajorPositive, 20);
            g.add(uuid, GossipType::MinorPositive, 25);
        }
        let cured = v.clone();
        let villager_view = self.mob_entity(&cured);
        let zombie_view = self.mob_entity(&old);
        if let Some(who) = here {
            self.for_player(who, |g| {
                g.trigger_cured_zombie_villager(&zombie_view, &villager_view)
            });
        } else if let Some(uuid) = curer {
            self.regions.tasks.entity(
                playerdata::ints_uuid(uuid),
                move |g| {
                    if let Some(who) = g.target_by_uuid(playerdata::ints_uuid(uuid)) {
                        g.for_player(who, |g| {
                            g.trigger_cured_zombie_villager(&zombie_view, &villager_view)
                        });
                    }
                },
                None,
                self.regions.abandoned.as_deref(),
            );
        }
        // The nausea comes after the advancement criterion (finishConversion).
        if let Some(v) = self.mobs.iter_mut().find(|m| m.id == vid) {
            v.add_effect("minecraft:nausea", 200, 0);
        }
        if !old.silent {
            self.level_event_at(
                1027,
                [
                    old.position.x.floor() as i32,
                    old.position.y.floor() as i32,
                    old.position.z.floor() as i32,
                ],
                0,
            );
        }
    }

    /// `ServerLevel.getPlayerByUUID`: the player with `uuid` in this level.
    fn player_here(&self, uuid: [i32; 4]) -> Option<Target> {
        match self.target_by_uuid(playerdata::ints_uuid(uuid))? {
            Target::Player => Some(Target::Player),
            Target::Guest(conn) => {
                let g = self.lan.as_ref()?.hub.guest(conn)?;
                (g.dimension == self.dim.id()).then_some(Target::Guest(conn))
            }
            _ => None,
        }
    }

    /// `CuredZombieVillagerTrigger`.
    fn trigger_cured_zombie_villager(
        &mut self,
        zombie: &adv::EntityView,
        villager: &adv::EntityView,
    ) {
        let me = self.player_entity_for("minecraft:cured_zombie_villager");
        let (zombie, villager) = (zombie.clone(), villager.clone());
        self.trigger("minecraft:cured_zombie_villager", move |c, w| {
            let origin = me.position;
            let ctx = |e| adv::Entities {
                this: Some(e),
                origin,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &ctx(&me), w)
                && adv::conditions(&c["zombie"], &ctx(&zombie), w)
                && adv::conditions(&c["villager"], &ctx(&villager), w)
        });
    }
}

/// `Mob.convertTo` (`ConversionType.SINGLE`, keeping equipment): what a
/// converted mob carries over. Zombification sets the pick-up-loot flag from
/// its villager source after this common state is copied. Curing keeps the
/// fresh villager's spawn-time value.
///
/// `copy_unfinalized_data` distinguishes vanilla's two conversion directions:
/// - Zombification (`Zombie.killedEntity`) copies `VillagerDataFinalized`
///   before `finalizeSpawn` (which sets it to `true` for an unfinalized source)
///   and copies `VillagerData` *after*, so an unfinalized villager keeps its
///   own biome type with `data_finalized = true`.
/// - Curing (`ZombieVillager.finishConversion`) copies both *before*
///   `finalizeSpawn(CONVERSION)`, so an unfinalized zombie villager keeps the
///   curing biome's finalized type already chosen on `to`.
fn carry_over(from: &Mob, to: &mut Mob, copy_unfinalized_data: bool) {
    to.position = from.position;
    to.previous = from.position;
    to.velocity = from.velocity;
    to.yaw = from.yaw;
    to.previous_yaw = from.yaw;
    to.body_yaw = from.body_yaw;
    to.previous_body_yaw = from.body_yaw;
    to.head_yaw = from.head_yaw;
    to.previous_head_yaw = from.head_yaw;
    to.head_pitch = from.head_pitch;
    to.previous_head_pitch = from.head_pitch;
    to.fall_distance = from.fall_distance;
    to.hurt_time = from.hurt_time;
    to.on_ground = from.on_ground;
    to.fire_ticks = from.fire_ticks;
    to.persistent = from.persistent;
    to.custom_name = from.custom_name.clone();
    to.custom_name_text = from.custom_name_text.clone();
    to.name_visible = from.name_visible;
    to.invisible = from.invisible;
    // ConversionType.convertCommon: the flags a converted mob keeps.
    to.extra.left_handed = from.extra.left_handed;
    to.no_ai = from.no_ai;
    to.invulnerable_flag = from.invulnerable_flag;
    to.invulnerable_time = from.invulnerable_time;
    to.no_gravity = from.no_gravity;
    to.silent = from.silent;
    to.extra.mount = from.extra.mount;
    to.extra.passenger = from.extra.passenger;
    to.fluids.boat = from.fluids.boat;
    to.extra.leash = from.extra.leash;
    to.extra.leash_pending = from.extra.leash_pending;
    to.extra.leash_player = from.extra.leash_player;
    for slot in horizon_items::equipment::MAINHAND..=horizon_items::equipment::BODY {
        to.extra
            .set_slot_stack(slot, from.extra.slot_stack(slot).cloned());
    }
    to.extra.gear = from.extra.gear.clone();
    // `ConversionType.convertCommon`, in its order: the absorption first,
    // through the target's setter, which clamps to its max absorption.
    let maximum = *to
        .kind
        .attributes
        .get("minecraft:max_absorption")
        .unwrap_or(&0.0) as f32;
    to.absorption = from.absorption.clamp(0.0, maximum);
    to.retain_effects(|_| false);
    // `addEffect` for each, as `convertCommon` does: a copied Absorption
    // effect restarts and refills the amount `onEffectStarted` grants, where
    // a plain load would leave the clamped amount to expire with the effect.
    for effect in &from.extra.effects {
        to.add_effect(effect.id, effect.duration, effect.amplifier);
        // `new MobEffectInstance(effect)` copies its icon flag too.
        if let Some(copy) = to.extra.effects.iter_mut().find(|e| e.id == effect.id) {
            copy.show_icon = effect.show_icon;
        }
    }
    to.extra.hidden_effects = from.extra.hidden_effects.clone();
    to.extra.effect_chains = from.extra.effect_chains.clone();
    to.extra.ambient_effects = from.extra.ambient_effects.clone();
    if to
        .extra
        .effects
        .iter()
        .any(|e| e.id == "minecraft:health_boost")
    {
        finalize::health_boost_changed(to);
    }

    // VillagerData and the trades, experience and gossip.
    let from_finalized = villager::ext(from).is_some_and(|e| e.data_finalized);
    if copy_unfinalized_data || from_finalized {
        horizon_client::mobs::villager_types::VillagerType::of(from).apply(to);
        villager::ext_mut(to).data_finalized = true;
    }
    to.extra.profession = from.extra.profession.clone();
    to.extra.villager_level = from.extra.villager_level.max(1);
    to.extra.trade = from.extra.trade.clone();
    if let Some(g) = villager::ext(from).map(|e| e.gossips.clone()) {
        villager::ext_mut(to).gossips = g;
    }
}
/// A villager rises as a zombie villager (never as an adult-age baby: a baby
/// stays a baby for good).
pub(super) fn convert_to_zombie_villager(from: &Mob, to: &mut Mob) {
    carry_over(from, to, true);
    to.extra.pick_up_loot = from.extra.pick_up_loot;
    to.extra.age = if from.is_baby() { i32::MIN / 2 } else { 0 };
}
/// A cured zombie villager becomes a villager again, queasy for 10 seconds
/// when `nausea` (the `canBeAffected` ask on the fresh villager) allows it.
pub(super) fn convert_to_villager(
    from: &Mob,
    to: &mut Mob,
    nausea: bool,
    enchantments: &Enchantments,
) -> Vec<ItemStack> {
    carry_over(from, to, false);
    let mut drops_out = Vec::new();
    // `dropPreservedEquipment` over `EquipmentSlot.VALUES` order: main hand,
    // off hand, feet, legs, chest, head, body, saddle — nothing stays worn.
    for (slot, name) in drops::SLOTS.iter().enumerate() {
        // `finalize::item_stack` has no body stack (the body item and its
        // components live in the extra), so read that slot's stack directly;
        // a saddle's kept stack likewise, falling back to the synthesized one.
        let stack = if slot == horizon_items::equipment::BODY {
            from.extra.body_stack().cloned()
        } else if slot == horizon_items::equipment::SADDLE {
            from.extra
                .slot_stack(slot)
                .cloned()
                .or_else(|| finalize::item_stack(from, slot))
        } else {
            finalize::item_stack(from, slot)
        };
        let Some(stack) = stack else {
            continue;
        };
        drops::clear_slot(to, name);
        if enchantments.prevents_armor_change(&stack) {
            // `villager.getSlot(getIndex() + 300)`: `EquipmentSlot.getIndex`
            // is type-relative — hands 0..1, humanoid armor feet..head
            // 0..3, and body and saddle both 0.
            let index = match slot {
                0 => 0,
                1 => 1,
                2 => 0,
                3 => 1,
                4 => 2,
                5 => 3,
                _ => 0,
            };
            villager::set_inventory_item(to, index, Some(stack));
        } else if drops::drop_chance(from, name) > 1.0 {
            drops_out.push(stack);
        }
    }
    to.extra.age = if from.is_baby() { -24000 } else { 0 };
    if nausea {
        to.add_effect("minecraft:nausea", 200, 0);
    }
    drops_out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn conversions_preserve_body_equipment_and_villager_type() {
        // The prepared data: `HORIZON_TEST_RESOURCES`, else `.local/horizon-client` in the checkout.
        let root = std::env::var_os("HORIZON_TEST_RESOURCES")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client")
                    .join(horizon_core::VANILLA_VERSION)
            });
        let types = horizon_client::mobs::MobTypes::load(&root).unwrap();
        let mob = |id, name: &str| {
            Mob::new(
                id,
                std::sync::Arc::new(types.types[name].clone()),
                horizon_core::geometry::Vec3::ZERO,
                0.0,
            )
        };
        let mut source = mob(1, "minecraft:villager");
        use horizon_client::mobs::villager_types::{set_type, type_id};
        set_type(&mut source, "test:meadow");
        let mut armor = horizon_client::items::ItemStack::new("minecraft:wolf_armor", 1);
        armor.damage = 7;
        armor.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("kept".into()));
        source.extra.set_body_stack(Some(armor));
        let mut zombie = mob(2, "minecraft:zombie_villager");
        convert_to_zombie_villager(&source, &mut zombie);
        assert_eq!(zombie.extra.body_id(), Some("minecraft:wolf_armor"));
        assert_eq!(zombie.extra.body_damage(), 7);
        assert_eq!(zombie.extra.body_stack(), source.extra.body_stack());
        assert_eq!(type_id(&zombie), "test:meadow");
        zombie.set_saddle(Some(horizon_client::items::ItemStack::new(
            "minecraft:saddle",
            1,
        )));
        let mut cured = mob(3, "minecraft:villager");
        let drops = convert_to_villager(&zombie, &mut cured, true, &Enchantments::default());
        // `dropPreservedEquipment` runs over every slot: the body armour is
        // not preserved on a zombie villager, so it vanishes unworn.
        assert_eq!(cured.extra.body_id(), None);
        assert_eq!(cured.extra.body_stack(), None);
        assert_eq!(type_id(&cured), "test:meadow");
        // A saddle's drop chance is preserved, so it drops instead of staying.
        assert_eq!(drops.len(), 1, "{drops:?}");
        assert_eq!(drops[0].item.as_ref(), "minecraft:saddle");
    }

    /// `ConversionType.convertCommon` copies the absorption through the new
    /// mob's setter, so an infection or a cure keeps it only as far as the
    /// new mob's max absorption allows (0 for an unmodified villager kind).
    #[test]
    #[ignore = "daily"]
    fn infection_and_cure_keep_absorption_clamped_to_the_new_mobs_maximum() {
        use std::sync::Arc;

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        let types = horizon_client::mobs::MobTypes::load(&root).unwrap();
        let mob = |id, name: &str, max_absorption: Option<f32>| {
            let mut kind = types.types[name].clone();
            if let Some(max) = max_absorption {
                Arc::make_mut(&mut kind.attributes)
                    .insert("minecraft:max_absorption".into(), f64::from(max));
            }
            Mob::new(id, Arc::new(kind), horizon_core::geometry::Vec3::ZERO, 0.0)
        };
        let mut villager = mob(1, "minecraft:villager", None);
        villager.absorption = 2.0;
        // An unmodified zombie villager's maximum is 0.
        let mut plain_zombie = mob(2, "minecraft:zombie_villager", None);
        convert_to_zombie_villager(&villager, &mut plain_zombie);
        assert_eq!(plain_zombie.absorption, 0.0);
        let mut raised_zombie = mob(3, "minecraft:zombie_villager", Some(3.0));
        convert_to_zombie_villager(&villager, &mut raised_zombie);
        assert_eq!(raised_zombie.absorption, 2.0, "the absorption crosses");
        // And back: a cure onto a raised-maximum villager keeps it,
        // clamped to that maximum.
        raised_zombie.absorption = 5.0;
        let mut raised_villager = mob(4, "minecraft:villager", Some(3.0));
        convert_to_villager(
            &raised_zombie,
            &mut raised_villager,
            false,
            &Enchantments::default(),
        );
        assert_eq!(raised_villager.absorption, 3.0, "clamped to the maximum");
        // `convertCommon` then adds each copied effect with `addEffect`, so a
        // copied Absorption restarts and refills what `onEffectStarted`
        // grants (4 per level), over the amount clamped above.
        let mut thirsty = mob(5, "minecraft:villager", None);
        thirsty.absorption = 2.0;
        thirsty
            .extra
            .effects
            .push(horizon_client::mobs::StoredEffect::new(
                "minecraft:absorption",
                600,
                0,
            ));
        let mut plain_zombie = mob(6, "minecraft:zombie_villager", None);
        convert_to_zombie_villager(&thirsty, &mut plain_zombie);
        assert_eq!(
            plain_zombie.absorption, 4.0,
            "infection restarts Absorption I at 4, even on an unmodified kind"
        );
        assert_eq!(
            plain_zombie.extra.effects,
            vec![horizon_client::mobs::StoredEffect::new(
                "minecraft:absorption",
                600,
                0
            )]
        );
        let mut raised_zombie = mob(7, "minecraft:zombie_villager", Some(3.0));
        raised_zombie.absorption = 1.0;
        raised_zombie
            .extra
            .effects
            .push(horizon_client::mobs::StoredEffect::new(
                "minecraft:absorption",
                600,
                1,
            ));
        let mut raised_villager = mob(8, "minecraft:villager", Some(3.0));
        convert_to_villager(
            &raised_zombie,
            &mut raised_villager,
            false,
            &Enchantments::default(),
        );
        assert_eq!(
            raised_villager.absorption, 8.0,
            "the cure restarts Absorption II at 8"
        );
        assert_eq!(
            raised_villager.extra.effects,
            vec![horizon_client::mobs::StoredEffect::new(
                "minecraft:absorption",
                600,
                1
            )]
        );
    }

    #[test]
    fn zombies_convert_by_difficulty() {
        assert!(infects(Difficulty::Hard, || unreachable!()));
        assert!(!infects(Difficulty::Easy, || false));
        assert!(!infects(Difficulty::Peaceful, || false));
        // Normal: a coin toss that spares the villager when it is true.
        assert!(infects(Difficulty::Normal, || false));
        assert!(!infects(Difficulty::Normal, || true));
    }
    #[test]
    fn every_zombie_kind_infects() {
        for s in [
            Species::Zombie,
            Species::Husk,
            Species::Drowned,
            Species::Frostbite,
            Species::ZombieVillager,
            Species::ZombifiedPiglin,
        ] {
            assert!(is_zombie(s));
        }
        assert!(!is_zombie(Species::Skeleton) && !is_zombie(Species::Villager));
    }

    /// `ConversionType.convertCommon` copies Silent, NoAI, LeftHanded,
    /// NoGravity and Invulnerable onto the mob that replaces the old one.
    #[test]
    fn infection_and_the_cure_keep_the_common_flags() {
        use horizon_client::mobs::{Anim, Brain, MobType, Part};
        use horizon_core::geometry::Vec3;
        use std::sync::Arc;
        let mob = |id, species, name: &str| {
            let kind = MobType {
                shadow: None,
                id: name.into(),
                species,
                width: 0.6,
                height: 1.95,
                eye_height: 1.74,
                category: "monster".into(),
                max_health: 20.0,
                speed: 0.23,
                flying_speed: 0.4,
                attack_damage: 3.0,
                attack_knockback: 0.0,
                follow_range: 35.0,
                step_height: 0.6,
                armor: 0.0,
                armor_toughness: 0.0,
                knockback_resistance: 0.0,
                jump_strength: 0.42,
                spawn_reinforcements: 0.0,
                attributes: Arc::default(),
                item_stack_limits: Arc::default(),
                attribute_bounds: Default::default(),
                gravity: 0.08,
                safe_fall_distance: 3.0,
                fall_damage_multiplier: 1.0,
                water_efficiency: 0.0,
                water_slowdown: 0.8,
                air_speed: 0.02,
                baby_scale: 0.5,
                always_baby: false,
                experience_multiplier: 1.0,
                head_rot_speed: 10.0,
                max_head_x_rot: 40.0,
                max_head_y_rot: 75.0,
                ambient_interval: 80,
                flags: Default::default(),
                model: Arc::new(Part {
                    name: "root".into(),
                    pose: [0.0; 9],
                    polygons: Vec::new(),
                    children: Vec::new(),
                }),
                layers: Default::default(),
                texture: String::new(),
                brain: Brain::Passive,
                anim: Anim::Humanoid { zombie_arms: true },
                sounds: ["entity.villager.ambient"; 3],
                sound_overrides: Default::default(),
                food: Arc::default(),
                tempt: Arc::default(),
                passenger_attachments: Vec::new(),
            };
            Mob::new(id, Arc::new(kind), Vec3::ZERO, 0.0)
        };
        let mut villager = mob(1, Species::Villager, "minecraft:villager");
        villager.silent = true;
        villager.no_ai = true;
        villager.no_gravity = true;
        villager.invulnerable_flag = true;
        villager.extra.left_handed = true;
        villager.extra.mount = Some(99);
        villager.extra.passenger = true;
        let mut zombie = mob(2, Species::ZombieVillager, "minecraft:zombie_villager");
        assert!(!zombie.silent && !zombie.no_ai && !zombie.extra.left_handed);
        assert_eq!(zombie.extra.mount, None);
        assert!(!zombie.extra.passenger);
        for pickup in [true, false] {
            villager.extra.pick_up_loot = pickup;
            zombie.extra.pick_up_loot = !pickup;
            convert_to_zombie_villager(&villager, &mut zombie);
            assert_eq!(zombie.extra.pick_up_loot, pickup);
        }
        assert!(zombie.silent);
        assert!(zombie.no_ai);
        assert!(zombie.no_gravity);
        assert!(zombie.invulnerable_flag);
        assert!(zombie.extra.left_handed);
        assert_eq!(zombie.extra.mount, Some(99));
        assert!(zombie.extra.passenger);
        let mut cured = mob(3, Species::Villager, "minecraft:villager");
        // A fresh villager has already received its spawn-time loot flag.
        cured.extra.pick_up_loot = true;
        convert_to_villager(&zombie, &mut cured, true, &Enchantments::default());
        assert!(cured.silent);
        assert!(cured.no_ai);
        assert!(cured.no_gravity);
        assert!(cured.invulnerable_flag);
        assert!(cured.extra.pick_up_loot);
        assert!(cured.extra.left_handed);
        assert_eq!(cured.extra.mount, Some(99));
        assert!(cured.extra.passenger);
        // The cure keeps no equipment: picked-up gear drops, cursed gear goes
        // to the inventory, the rest vanishes.
        use horizon_client::mobs::finalize::{
            FEET, HEAD, MAINHAND, item_stack, set_drop_chance, set_item, set_item_stack,
        };
        let mut gear = mob(4, Species::ZombieVillager, "minecraft:zombie_villager");
        set_item(&mut gear, MAINHAND, "minecraft:iron_sword");
        set_drop_chance(&mut gear, MAINHAND, 2.0);
        set_item(&mut gear, HEAD, "minecraft:iron_helmet");
        let mut boots = ItemStack::new("minecraft:iron_boots", 1);
        boots.set_crafting_enchantments(vec![("minecraft:binding_curse".into(), 1)]);
        set_item_stack(&mut gear, FEET, boots);
        let mut bare = mob(5, Species::Villager, "minecraft:villager");
        let definition = serde_json::json!({"effects":{"minecraft:prevent_armor_change":{}}});
        let enchantments = Enchantments::default()
            .with_entries([("minecraft:binding_curse", &definition)])
            .unwrap()
            .unwrap();
        let drops = convert_to_villager(&gear, &mut bare, true, &enchantments);
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].item.as_ref(), "minecraft:iron_sword");
        for slot in 0..=5 {
            assert!(item_stack(&bare, slot).is_none(), "slot {slot}");
        }
        let kept = &villager::ext(&bare).unwrap().inventory;
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].item.as_ref(), "minecraft:iron_boots");

        // Cursed body and saddle stacks also land at inventory[0]:
        // `EquipmentSlot.getIndex` is type-relative (BODY and SADDLE are
        // both 0), taken in VALUES order, so the saddle replaces the
        // body stack there instead of taking a slot of its own.
        let mut gear2 = mob(20, Species::ZombieVillager, "minecraft:zombie_villager");
        let mut body = ItemStack::new("minecraft:wolf_armor", 1);
        body.set_crafting_enchantments(vec![("minecraft:binding_curse".into(), 1)]);
        gear2.extra.set_body_stack(Some(body));
        let mut saddle = ItemStack::new("minecraft:saddle", 1);
        saddle.set_crafting_enchantments(vec![("minecraft:binding_curse".into(), 1)]);
        gear2.set_saddle(Some(saddle));
        let mut bare2 = mob(21, Species::Villager, "minecraft:villager");
        let drops2 = convert_to_villager(&gear2, &mut bare2, true, &enchantments);
        assert!(drops2.is_empty(), "{drops2:?}");
        let kept2 = &villager::ext(&bare2).unwrap().inventory;
        assert_eq!(kept2.len(), 1, "{kept2:?}");
        assert_eq!(kept2[0].item.as_ref(), "minecraft:saddle");

        // Curing an unfinalized zombie villager keeps the curing biome's
        // finalized villager type; a finalized source keeps its own type.
        let unfinalized_zv = mob(6, Species::ZombieVillager, "minecraft:zombie_villager");
        let mut desert_cured = mob(7, Species::Villager, "minecraft:villager");
        desert_cured.extra.variant = 1; // desert, chosen by finalizeSpawn(Conversion)
        villager::ext_mut(&mut desert_cured).data_finalized = true;
        convert_to_villager(
            &unfinalized_zv,
            &mut desert_cured,
            true,
            &Enchantments::default(),
        );
        assert_eq!(desert_cured.extra.variant, 1);
        assert!(villager::ext(&desert_cured).is_some_and(|e| e.data_finalized));

        let mut finalized_zv = mob(8, Species::ZombieVillager, "minecraft:zombie_villager");
        finalized_zv.extra.variant = 5; // swamp
        villager::ext_mut(&mut finalized_zv).data_finalized = true;
        let mut swamp_cured = mob(9, Species::Villager, "minecraft:villager");
        swamp_cured.extra.variant = 1; // desert
        villager::ext_mut(&mut swamp_cured).data_finalized = true;
        convert_to_villager(
            &finalized_zv,
            &mut swamp_cured,
            true,
            &Enchantments::default(),
        );
        assert_eq!(swamp_cured.extra.variant, 5);
        assert!(villager::ext(&swamp_cured).is_some_and(|e| e.data_finalized));

        // Zombifying an unfinalized plains villager in a desert preserves its
        // plains type while finalizing `VillagerDataFinalized` (`Zombie.killedEntity`
        // runs `finalizeSpawn` before copying `VillagerData`).
        let unfinalized_villager = mob(10, Species::Villager, "minecraft:villager");
        let mut desert_zv = mob(11, Species::ZombieVillager, "minecraft:zombie_villager");
        desert_zv.extra.variant = 1; // desert, chosen by finalizeSpawn(Conversion)
        villager::ext_mut(&mut desert_zv).data_finalized = true;
        convert_to_zombie_villager(&unfinalized_villager, &mut desert_zv);
        assert_eq!(desert_zv.extra.variant, 0);
        assert!(villager::ext(&desert_zv).is_some_and(|e| e.data_finalized));
    }
}
