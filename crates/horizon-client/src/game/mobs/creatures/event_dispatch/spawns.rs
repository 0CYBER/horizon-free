//! Introducing entities and items from a mob's tick into the level.
use super::super::{Arc, Game, ItemStack, Projectile, SpawnSetup, SpawnSite, Who};

impl Game<'_> {
    pub(super) fn fire_mob_bow(&mut self, mob: u32, weapon: ItemStack, mut arrow: Projectile) {
        self.mob_bow_ammo(mob, &weapon, &mut arrow);
        if let Some(state) = arrow.arrow.as_mut() {
            state.fired_from_weapon = Some(weapon);
            arrow.bonus.damage = 0.0;
        }
        self.launch_mob_projectile(arrow);
    }

    pub(super) fn fire_mob_crossbow(&mut self, ammo: ItemStack, mut arrow: Projectile) {
        if &*ammo.item == "minecraft:firework_rocket" {
            // `CrossbowItem.createProjectile`: a rocket, from 0.15 under the eyes.
            let mut at = arrow.position;
            at.y -= f64::from(0.15f32) - 0.1;
            self.launch_angled_rocket(at, &ammo, arrow.owner, |_| arrow.velocity);
        } else {
            Self::arrow_from_ammo(&ammo, &mut arrow);
            self.launch_mob_projectile(arrow);
        }
    }

    pub(super) fn load_mob_crossbow(
        &mut self,
        mob: u32,
        weapon: ItemStack,
        at: [f64; 3],
        source: mod_api::SoundSource,
        pitch: f32,
    ) {
        if self.mob_crossbow_ammo(mob, &weapon) {
            self.audio.play_on(
                source.index(),
                "minecraft:item.crossbow.loading_end",
                Some(at),
                1.0,
                pitch,
            );
        }
    }

    pub(super) fn summon_event_mob(&mut self, kind: String, at: [f64; 3], setup: SpawnSetup) {
        if let Some(id) = self.spawn_mob(
            &kind,
            at,
            setup.persistent,
            if setup.skip_finalize {
                SpawnSite::Raw
            } else {
                SpawnSite::Finalizing(horizon_client::mobs::spawn_rules::Reason::MobSummoned)
            },
        ) {
            self.apply_setup(id, &setup);
        }
    }

    pub(in crate::game) fn throw_mob_stack(
        &mut self,
        mob: u32,
        stack: ItemStack,
        at: [f64; 3],
        motion: [f64; 3],
        pickup_delay: u32,
    ) {
        // `thrownItem.setThrower(the mob)`.
        if let Some(id) = self.spawn_item(stack, at, motion, pickup_delay) {
            let thrower = self.mob_uuid(mob);
            if let Some(thrown) = self.dropped_item_mut(id) {
                thrown.thrower = Some(thrower);
            }
        }
    }

    pub(super) fn drop_mob_item(&mut self, mob: u32, item: Arc<str>, count: u32, at: [f64; 3]) {
        self.native_entity_drop_item(mob, &item, count as i32, at);
        // The ItemEntity constructor's motion, from the entity's
        // own random (not the level's), so spawnAtLocation drops
        // (a fox's berries, a panda's held food, a goat's horn)
        // land apart.
        self.spawn_item_own(ItemStack::new_arc(item, count), at, 10);
    }

    pub(super) fn drop_mob_goat_horn(
        &mut self,
        mob: u32,
        screaming: bool,
        at: [f64; 3],
        motion: [f64; 3],
    ) {
        let tag = if screaming {
            "minecraft:screaming_goat_horns"
        } else {
            "minecraft:regular_goat_horns"
        };
        let uuid = self.mob_uuid(mob);
        let tags = &self.items().instrument_tag_order;
        // A tag that failed to build is omitted from the table
        // (`TagLoader.build` publishes only built tags): its
        // lookup is empty, so the drop is the plain horn. Only a
        // table carrying no instrument tags at all keeps vanilla's
        // lists (`create_horn`'s `None` fallback).
        let members = match tags.get(tag) {
            Some(members) => Some(members.as_slice()),
            None if tags.is_empty() => None,
            None => Some(&[][..]),
        };
        let instrument = horizon_client::mobs::goat::create_horn(uuid, screaming, members);
        let mut horn = ItemStack::new("minecraft:goat_horn", 1);
        // An emptied tag drops the plain horn, with no instrument.
        if let Some(instrument) = instrument {
            horn.data_mut().set_other(
                "minecraft:instrument",
                Some(horizon_core::nbt::Tag::String(instrument.as_str().into())),
            );
        }
        // Goat.dropHorn's ItemEntity constructor leaves pickupDelay at
        // 0 (no setDefaultPickUpDelay).
        self.spawn_item(horn, at, motion, 0);
    }

    pub(super) fn drop_mob_gift_loot(&mut self, mob: u32, table: &'static str, at: [f64; 3]) {
        // Turtle.ageBoundaryReached and Panda.afterSneeze: only
        // with mob loot on.
        if matches!(
            table,
            "minecraft:gameplay/turtle_grow" | "minecraft:gameplay/panda_sneeze"
        ) && !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::MOB_DROPS)
        {
            return;
        }
        self.drop_gift_loot(mob, table, at);
    }

    pub(super) fn drop_mob_laying_loot(
        &mut self,
        mob: u32,
        at: [f64; 3],
        pitch: f32,
        table: &'static str,
        sound: &'static str,
    ) {
        // As with a chicken laying an egg, only a successful drop plays the
        // sound and posts the game event. The mob already checked `shouldDropLoot`.
        if self.drop_gift_loot(mob, table, at) {
            self.audio.play(sound, Some(at), 1.0, pitch);
            let ctx = self.who_context(Some(Who::Mob(mob)), None);
            self.post_game_event("minecraft:entity_place", at, ctx);
        }
    }
}
