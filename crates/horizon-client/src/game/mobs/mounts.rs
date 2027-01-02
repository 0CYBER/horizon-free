//! Riding horses, donkeys and mules: feeding (`handleEating`), saddles,
//! armour and chests, mounting, the rider's control and jump bar
//! (`LocalPlayer.aiStep`'s riding jump), positioning, dismounting, and the
//! mount's health and jump bar on the HUD.
use super::{Game, minecarts::FallRiders};
use horizon_client::actions::Action;
use horizon_client::{
    blocks::Fluid,
    hud::HudBatch,
    items::ItemStack,
    mobs::{Mob, MobEvent, Species, Who, equine},
    motion::{MotionWorld, PlayerMotion},
    pose::{Dimensions, Pose},
    sprint::Keys,
};
use horizon_core::{
    geometry::{Aabb, Vec3, VoxelShape, trig},
    random::RandomSource,
};
use horizon_world::block_landing::LandingDamage;

pub(super) fn steering_item(species: Species, main: Option<&str>, offhand: Option<&str>) -> bool {
    let item = match species {
        Species::Pig => "minecraft:carrot_on_a_stick",
        Species::Strider => "minecraft:warped_fungus_on_a_stick",
        _ => return false,
    };
    main == Some(item) || offhand == Some(item)
}

#[derive(Default)]
pub(super) struct MountState {
    /// `jumpRidingTicks`: -10 cooling down after a jump, >= 0 charging.
    pub(super) jump_ticks: i32,
    /// `jumpRidingScale` (0..1).
    pub(super) jump_scale: f32,
    was_jumping: bool,
}
impl MountState {
    pub(super) fn reset_jump(&mut self) {
        self.jump_ticks = 0;
        self.jump_scale = 0.0;
    }
}
/// `AbstractHorse.isFood` and `handleEating`: what a mount eats, and what that
/// mouthful does — `(heal, age up seconds, temper, falls in love)`. The temper
/// increment is kept separate from its signed saved counter.
///
/// `AbstractHorse.isFood` is the `#minecraft:horse_food` tag, `ZombieHorse`
/// overrides it with `#minecraft:zombie_horse_food` (a red mushroom and
/// nothing else), and the horse food tag carries no red mushrooms. A skeleton
/// horse inherits the horse food tag, but nothing asks it: `SkeletonHorse`
/// adds no food branch to `AbstractHorse.mobInteract`'s, which has none.
fn eating(species: Species, item: &str) -> Option<(f32, i32, u8, bool)> {
    let camel = species == Species::Camel;
    // CamelHusk.isFood: rabbit's feet (and it never falls in love).
    if species == Species::CamelHusk && item != "minecraft:rabbit_foot" {
        return None;
    }
    if species != Species::CamelHusk && camel != (item == "minecraft:cactus") {
        return None;
    }
    let food = match species {
        Species::ZombieHorse => item == "minecraft:red_mushroom",
        Species::Horse | Species::Donkey | Species::Mule | Species::SkeletonHorse => {
            item != "minecraft:red_mushroom"
        }
        // Camels and llamas answer their own tags above or in the table.
        _ => true,
    };
    if !food {
        return None;
    }
    Some(match item {
        "minecraft:rabbit_foot" if species == Species::CamelHusk => (2.0, 10, 0, false),
        // Camel.handleEating.
        "minecraft:cactus" => (2.0, 10, 0, true),
        "minecraft:wheat" => (2.0, 20, 3, false),
        "minecraft:sugar" => (1.0, 30, 3, false),
        "minecraft:hay_block" => (20.0, 180, 0, false),
        "minecraft:apple" => (3.0, 60, 3, false),
        "minecraft:red_mushroom" => (3.0, 0, 3, false),
        "minecraft:carrot" => (3.0, 60, 3, false),
        "minecraft:golden_carrot" => (4.0, 60, 5, true),
        "minecraft:golden_apple" | "minecraft:enchanted_golden_apple" => (10.0, 240, 10, true),
        _ => return None,
    })
}
/// `EntityTypeTags.DISMOUNTS_UNDERWATER` (`Entity.dismountsUnderwater`): the mounts that throw their
/// riders off when the rider's eyes are in water.
pub(super) fn dismounts_underwater(species: Species) -> bool {
    matches!(
        species,
        Species::Camel
            | Species::Chicken
            | Species::Donkey
            | Species::HappyGhast
            | Species::Horse
            | Species::Llama
            | Species::Mule
            | Species::Pig
            | Species::Ravager
            | Species::Spider
            | Species::Strider
            | Species::TraderLlama
            | Species::ZombieHorse
    )
}

/// `EntityAttachments.transformPoint`: `Vec3.yRot(-yRot * (float) (Math.PI / 180.0))`,
/// an attachment point turned with the vehicle.
fn turned(a: [f64; 3], yaw: f32) -> Vec3 {
    Vec3::new(a[0], a[1], a[2]).rotate_y(-yaw * (std::f64::consts::PI / 180.0) as f32)
}

/// `Entity.getPassengerRidingPosition` for a player on `m`: the vehicle's
/// attachment point, turned with it, less the player's own vehicle attachment
/// `below`.
fn seat_of(m: &horizon_client::mobs::Mob, attachment: [f64; 3], below: f64) -> Vec3 {
    let at = turned(attachment, m.yaw);
    Vec3::new(
        m.position.x + at.x,
        m.position.y + at.y - below,
        m.position.z + at.z,
    )
}

impl Game<'_> {
    /// The extra equipment check for a pig, strider or llama (`Rider.steer`).
    pub(super) fn mount_steering(
        &self,
        m: &Mob,
        main: Option<&str>,
        offhand: Option<&str>,
    ) -> bool {
        if horizon_client::mobs::llama::is_llama(m.species()) {
            return self.llama_saddle_fits(m);
        }
        steering_item(m.species(), main, offhand)
    }

    /// `Mob.isSaddled`: a llama inherits horse steering, but the normal
    /// saddle excludes llamas. A server can change its tag or supply its own
    /// `equippable` component (#27976).
    fn llama_saddle_fits(&self, m: &Mob) -> bool {
        let Some(stack) = m.extra.slot_stack(horizon_items::equipment::SADDLE) else {
            return false;
        };
        // The integrated client keeps its prepared item table, but receives
        // the same entity tags as any guest, including on /reload.
        let in_tag = |tag: &str| {
            let registry = "minecraft:entity_type";
            if let Some(r) = &self.remote
                && let Some(tags) = r.registries.tags.get(registry)
            {
                return r
                    .builtin
                    .get(registry)
                    .and_then(|ids| ids.id(&m.kind.id))
                    .is_some_and(|id| tags.get(tag).is_some_and(|members| members.contains(&id)));
            }
            self.entity_type_is(tag, &m.kind.id)
        };
        if let Some(remote) = &self.remote
            && let Some(fits) = horizon_client::item_sync::wire_equippable_matches(
                stack,
                Some("saddle"),
                &m.kind.id,
                Some(&remote.builtin),
                in_tag,
            )
        {
            return fits;
        }
        let Some(eq) = horizon_client::mobs::equip::equippable(self.items(), stack) else {
            return false;
        };
        if eq.slot != "saddle" {
            return false;
        }
        if &*stack.item == "minecraft:saddle"
            && !stack
                .data()
                .is_some_and(|d| d.sets_component("minecraft:equippable"))
        {
            return in_tag("minecraft:can_equip_saddle");
        }
        eq.allows(&m.kind.id, self.entity_type_tags())
    }

    /// `ItemStack.interactLivingEntity` and `Equippable.equipOnTarget`: whether a click puts `stack`
    /// in `slot` of mob `m`. What the mob may wear there, and an empty slot, are the caller's.
    pub(super) fn equips_on_click(&self, m: &Mob, stack: &ItemStack, slot: &str) -> bool {
        horizon_client::item_sync::equip_on_interact(stack, self.res.items())
            && horizon_client::mobs::equip::equippable_in_slot(
                self.res.items(),
                self.entity_type_tags(),
                stack,
                slot,
                &m.kind.id,
            )
    }
    /// `LivingEntity.getEquipSound` of `stack` as the saddle of mob `m`.
    pub(super) fn saddle_sound(&self, m: &Mob, stack: &ItemStack) -> Option<String> {
        super::dispenser::equip_sound(
            m,
            super::dispenser::Slot::Saddle,
            horizon_client::item_sync::equip_sound(stack, self.res.items()),
        )
    }

    pub(super) fn mount_index(&self) -> Option<usize> {
        let id = self.riding?;
        self.mobs.iter().position(|m| m.id == id)
    }
    /// `Entity.interact` / `Mob.canShearEquipment` / `Mob.attemptToShearEquipment`
    /// / `Mob.shearItem`: the horse or nautilus armor of a `#can_equip_saddle`
    /// mob, else its saddle, comes off before its mobInteract can ride it,
    /// with the item's shearing sound.
    /// An occupied mount is not sheared: its mobInteract runs instead.
    pub(super) fn shear_saddle(&mut self, index: usize) -> Option<bool> {
        let m = &self.mobs[index];
        // EntityTypeTags.CAN_EQUIP_SADDLE.
        let saddleable = matches!(
            m.species(),
            Species::Horse
                | Species::SkeletonHorse
                | Species::ZombieHorse
                | Species::Donkey
                | Species::Mule
                | Species::Pig
                | Species::Strider
                | Species::Camel
                | Species::CamelHusk
                | Species::Nautilus
                | Species::ZombieNautilus
        );
        if !saddleable
            || m.is_baby()
            || !m.alive()
            || !self.held_shears(super::item_abilities::ability::SHEARS_REMOVE_ARMOR)
        {
            return None;
        }
        let id = m.id;
        if self.riding == Some(id)
            || self.ridden_by_guest(id)
            || equine::is_vehicle(m)
            || self
                .mobs
                .iter()
                .any(|r| r.alive() && !r.removed && r.extra.mount == Some(id))
        {
            // !canShearEquipment (isVehicle): the click goes on to mobInteract. A
            // ridden pig or strider has nothing more to give, but a camel takes a
            // second rider and a horse or nautilus opens its inventory.
            return matches!(m.species(), Species::Pig | Species::Strider).then_some(false);
        }
        if self.keys.held(Action::Sneak) {
            return None;
        }
        // attemptToShearEquipment: the first shearable slot in EquipmentSlot
        // order, so horse and nautilus armor (BODY) come off before the saddle.
        let armor = m.extra.body_stack().and_then(|b| {
            let sound = horizon_client::item_sync::sheared_from(b, "body")?;
            (!self.kept_on(b)).then_some((horizon_items::equipment::BODY, sound))
        });
        let (slot, sound) = match armor {
            Some(found) => found,
            None => {
                let saddle = m.saddle_item()?;
                let sound = horizon_client::item_sync::sheared_from(&saddle, "saddle")?;
                if self.kept_on(&saddle) {
                    return None;
                }
                (horizon_items::equipment::SADDLE, sound)
            }
        };
        self.shear_equipment(index, slot, sound.as_deref());
        Some(true)
    }
    /// `EnchantmentHelper.has(stack, PREVENT_ARMOR_CHANGE)` for a survival
    /// player: `attemptToShearEquipment` leaves such an item on.
    pub(super) fn kept_on(&self, stack: &ItemStack) -> bool {
        !self.creative
            && world_stations!(self)
                .enchantments
                .prevents_armor_change(stack)
    }
    /// `Mob.shearItem` on mob `index`'s `slot` (BODY or SADDLE), then
    /// `attemptToShearEquipment`'s `playSound(equippable.shearingSound())`:
    /// the shears take a point of damage, the slot empties, `GameEvent.SHEAR`
    /// fires, the item drops at the mob's average passenger attachment
    /// (unturned) and `player_sheared_equipment` triggers.
    pub(super) fn shear_equipment(&mut self, index: usize, slot: usize, sound: Option<&str>) {
        let m = &self.mobs[index];
        let (id, silent, at, source) = (m.id, m.silent, m.position, m.sound_source());
        let offset = horizon_client::mobs::riders::average_attachment(m);
        let stack = if slot == horizon_items::equipment::SADDLE {
            m.saddle_item()
        } else {
            m.extra.body_stack().cloned()
        };
        let Some(stack) = stack else { return };
        self.damage_held_tool();
        let index = self.clicked_mob_index(id);
        if let Some(index) = index {
            if slot == horizon_items::equipment::SADDLE {
                self.mobs[index].set_saddle(None);
            } else {
                self.mobs[index].extra.set_body_stack(None);
            }
        }
        let context = self.who_context(Some(Who::Player), None);
        self.post_game_event("minecraft:shear", [at.x, at.y, at.z], context);
        // A reward function of `item_durability_changed` that takes the mob to another level
        // empties the stack (`Mob.removeAfterChangingDimensions`), so nothing drops here.
        if index.is_some() {
            self.mob_equip_event(id, [at.x, at.y, at.z], false);
            // Entity.spawnAtLocation(level, stack, offset): with the default pickup delay.
            self.spawn_item_own(
                stack.clone(),
                [at.x + offset[0], at.y + offset[1], at.z + offset[2]],
                10,
            );
            // A mod that hears these events may have taken the mob away too.
            if let Some(target) = self.clicked_mob_entity(id) {
                self.trigger_item_entity("minecraft:player_sheared_equipment", &stack, &target);
            }
        }
        // Entity.playSound: on the mob's own source, nothing from a silent mob.
        if !silent && let Some(sound) = sound {
            self.audio
                .play_on(source.index(), sound, Some([at.x, at.y, at.z]), 1.0, 1.0);
        }
    }
    /// `Pig` / `Strider.mobInteract`: saddle an adult, or ride a saddled one.
    fn interact_steerable(&mut self, index: usize, item: &str) -> bool {
        let m = &self.mobs[index];
        if m.is_baby() || !m.alive() {
            return false;
        }
        let saddle = self
            .held()
            .filter(|s| !m.extra.saddled() && self.equips_on_click(m, s, "saddle"))
            .map(|s| {
                (
                    ItemStack {
                        count: 1,
                        ..s.clone()
                    },
                    self.saddle_sound(m, s),
                )
            });
        let m = &mut self.mobs[index];
        if let Some((saddle, sound)) = saddle {
            m.set_saddle(Some(saddle));
            horizon_client::mobs::finalize::guarantee_equipped_drop(
                m,
                horizon_items::equipment::SADDLE,
            );
            let id = m.id;
            let feet = [m.position.x, m.position.y, m.position.z];
            // LivingEntity.onEquipItem: nothing before the first tick, and a silent mob draws no seed.
            let equips = !m.first_tick;
            if equips
                && !m.silent
                && let Some(sound) = sound
            {
                let (seed, source) = (m.random.next_long(), m.sound_source().index());
                self.audio
                    .play_seeded(&sound, Some(feet), 1.0, 1.0, seed, Some(source));
            }
            self.consume_held_for_transfer();
            if equips {
                self.mob_equip_event(id, feet, true);
            }
            self.world
                .modified
                .insert((feet[0].floor() as i32 >> 4, feet[2].floor() as i32 >> 4));
            return true;
        }
        // Pig.mobInteract: held food goes to Animal.mobInteract, not a ride.
        let (id, species, eye_in_lava) = (m.id, m.species(), m.fluids.eye_in_lava);
        if !m.extra.saddled()
            || m.kind.food.iter().any(|f| f.as_str() == item)
            || self.keys.held(Action::Sneak)
            || Some(id) == self.riding
            || self.mount_passenger_count(id) >= Self::mount_capacity(species)
        {
            return false;
        }
        // `Strider.canAddPassenger`: a strider whose eyes are in lava has no
        // seat, though the click still counts as used.
        if (species == Species::Strider && eye_in_lava) || !self.native_may_board(id) {
            return true;
        }
        self.start_riding(id);
        true
    }
    /// `FoodOnAStickItem.use` while riding: boost the mount, wear the stick.
    pub(super) fn use_steering_stick(&mut self, item: &str) -> bool {
        let (species, wear) = match item {
            "minecraft:carrot_on_a_stick" => (Species::Pig, 7),
            "minecraft:warped_fungus_on_a_stick" => (Species::Strider, 1),
            _ => return false,
        };
        let Some(i) = self.mount_index() else {
            return false;
        };
        if self.mobs[i].species() != species || !equine::boost(&mut self.mobs[i]) {
            return false;
        }
        if let Some(stack) = self.held().cloned() {
            let (updated, broken) = self.damage_stack(&stack, wear, true);
            if self.held() == Some(&stack) {
                *self.held_mut() = updated;
                if let Some(broken) = broken {
                    let slot = match self.hand {
                        crate::game::Hand::Main => {
                            horizon_core::equipment_slot::EquipmentSlot::MainHand
                        }
                        crate::game::Hand::Off => {
                            horizon_core::equipment_slot::EquipmentSlot::OffHand
                        }
                    };
                    self.player_equipment_broke(slot, &broken);
                    self.award_stat("broken", &broken.item, 1);
                    // hurtAndConvertOnBreak keeps the broken stick's components.
                    let mut rod = stack.transmute("minecraft:fishing_rod", 1);
                    rod.damage = 0;
                    *self.held_mut() = Some(rod);
                }
            }
        }
        self.swing_arm();
        true
    }
    /// Passenger capacity of a mount species: 2 for camels, 4 for happy ghasts, 1 for others.
    pub(super) fn mount_capacity(species: Species) -> usize {
        if matches!(species, Species::Camel | Species::CamelHusk) {
            2
        } else if species == Species::HappyGhast {
            4
        } else {
            1
        }
    }
    /// Total passengers (mobs, guests, and host) aboard `vehicle`, excluding the currently acting player.
    pub(super) fn mount_passenger_count(&self, vehicle: u32) -> usize {
        let mob_passengers = self
            .mobs
            .iter()
            .filter(|p| p.extra.mount == Some(vehicle) && !p.removed && p.alive())
            .count();
        let guest_passengers = self.lan.as_ref().map_or(0, |h| {
            h.hub
                .guests
                .iter()
                .filter(|g| {
                    Some(g.conn) != self.lan_acting
                        && self.guest_current_vehicle(g.conn) == Some(vehicle)
                })
                .count()
        });
        let host_passenger = if self.lan_acting.is_some() {
            usize::from(self.host_current_vehicle() == Some(vehicle))
        } else {
            0
        };
        mob_passengers + guest_passengers + host_passenger
    }
    /// What `Horse`, `AbstractChestedHorse` and `ZombieHorse.mobInteract` read
    /// from the player before the hand is looked at: whether the player
    /// sneaks (`Player.isSecondaryUseActive`) and whether the hand in use or
    /// the off hand holds a golden dandelion.
    fn mount_hand(&self) -> (bool, bool) {
        let sneaking =
            self.keys.held(Action::Sneak) || self.keys.raw(&winit::keyboard::KeyCode::ShiftRight);
        let dandelion = [self.held(), self.offhand.as_ref()]
            .into_iter()
            .flatten()
            .any(|s| &*s.item == "minecraft:golden_dandelion");
        (sneaking, dandelion)
    }
    /// Whether a click with `item` ends at the mount's own feeding without the
    /// mount eating. `Horse`, `AbstractChestedHorse`, `ZombieHorse` and
    /// `Camel.mobInteract` return `fedFood`'s result, which is `PASS` then: no
    /// swing, the food stays. A mount with a passenger (`isVehicle`) never
    /// reaches `fedFood`: `AbstractHorse.mobInteract` hands the click to
    /// `Animal.mobInteract`, which feeds it like any other animal. A camel
    /// does: `Camel.mobInteract` has no `isVehicle` check.
    pub(super) fn food_offered_to_mount(&self, index: usize, item: &str) -> bool {
        let m = &self.mobs[index];
        if !matches!(m.species(), Species::Camel | Species::CamelHusk)
            && (m.rider.is_some() || self.mount_passenger_count(m.id) > 0)
        {
            return false;
        }
        let (sneaking, dandelion) = self.mount_hand();
        equine::offers_food(m, item, sneaking, dandelion)
    }
    /// The mount's `mobInteract`. Returns whether the click was used, which counts for
    /// advancements then.
    pub(super) fn interact_mount(&mut self, index: usize, item: &str) -> bool {
        let (id, used) = (self.mobs[index].id, self.held().cloned());
        let taken = self.click_mount(index, item);
        if taken {
            self.mob_took_click(id, used.as_ref());
        }
        taken
    }
    /// `AbstractHorse.mobInteract`. Returns whether the click was used.
    fn click_mount(&mut self, index: usize, item: &str) -> bool {
        let m = &self.mobs[index];
        let species = m.species();
        let id = m.id;
        if matches!(species, Species::Pig | Species::Strider) {
            return self.interact_steerable(index, item);
        }
        if horizon_client::mobs::llama::is_llama(species) {
            if self.mount_passenger_count(id) > 0 {
                return false;
            }
            return self.interact_llama(index, item);
        }
        if species == Species::HappyGhast {
            return self.interact_happy_ghast(index);
        }
        if horizon_client::mobs::nautilus::is_nautilus(species) {
            return self.interact_nautilus(index, item);
        }
        if !equine::is_equine(species) || !m.alive() || Some(m.id) == self.riding {
            return false;
        }
        // AbstractHorse.mobInteract: a horse with a rider (`isVehicle`) has no
        // seat, inventory or feeding to give. Camels seat two and check their
        // passengers themselves.
        if !matches!(species, Species::Camel | Species::CamelHusk)
            && self.mount_passenger_count(id) > 0
        {
            return false;
        }
        // SkeletonHorse.mobInteract: nothing for an untamed one.
        if species == Species::SkeletonHorse && !m.extra.tame {
            return false;
        }
        let (sneaking, dandelion) = self.mount_hand();
        // Horse / ZombieHorse / Camel.mobInteract: food is fed, and anything
        // else in hand makes an untamed horse mad instead of seating the player.
        let mut events = Vec::new();
        match equine::held_item(
            &mut self.mobs[index],
            item,
            sneaking,
            dandelion,
            &mut events,
        ) {
            Some(equine::HeldItem::Feed) => return self.feed_mount(index, item),
            Some(equine::HeldItem::Refused) => {
                let _ = self.handle_mob_events(events);
                return true;
            }
            None => {}
        }
        let m = &self.mobs[index];
        // AbstractHorse.mobInteract: shift + use opens a tamed adult's inventory.
        if !m.is_baby() && m.extra.tame && sneaking {
            self.open_mount_menu(index);
            return true;
        }
        // `AbstractHorse.mobInteract` has no food branch and `SkeletonHorse`
        // adds none: wheat mounts a tamed skeleton horse instead of feeding it.
        if species != Species::SkeletonHorse && self.feed_mount(index, item) {
            return true;
        }
        let m = &self.mobs[index];
        let held = self.held();
        // `AbstractHorse.mobInteract` seats, saddles and arms no baby, but
        // `AbstractChestedHorse.mobInteract` chests one: its branch has no baby
        // test, so the flag is only read below the chest arm.
        let baby = m.is_baby();
        let at = m.center();
        let tamed = m.extra.tame;
        let saddle = held
            .filter(|s| {
                tamed && !baby && !m.extra.saddled() && self.equips_on_click(m, s, "saddle")
            })
            .map(|s| {
                (
                    ItemStack {
                        count: 1,
                        ..s.clone()
                    },
                    self.saddle_sound(m, s),
                )
            });
        let chest = saddle.is_none();
        // What goes on, with its sound.
        let equipped = if let Some((saddle, sound)) = saddle {
            let m = &mut self.mobs[index];
            m.set_saddle(Some(saddle));
            horizon_client::mobs::finalize::guarantee_equipped_drop(
                m,
                horizon_items::equipment::SADDLE,
            );
            Some(sound)
        } else if item == "minecraft:chest"
            && matches!(species, Species::Donkey | Species::Mule)
            && tamed
            && !m.extra.chested
            && (!baby || !dandelion)
        {
            self.mobs[index].extra.chested = true;
            // AbstractChestedHorse.playChestEquipsSound, which Mule overrides
            // with its own chest sound.
            Some(Some(match species {
                Species::Mule => "minecraft:entity.mule.chest".into(),
                _ => "minecraft:entity.donkey.chest".into(),
            }))
        } else {
            None
        };
        if let Some(sound) = equipped {
            let m = &mut self.mobs[index];
            let silent = m.silent;
            // `LivingEntity.onEquipItem`: a saddle's or armour's equip sound plays
            // at the mount's feet at pitch `1.0F`, seeded with the mount's own
            // random's `nextLong`. `AbstractChestedHorse.playChestEquipsSound`
            // pitches a chest's sound from two floats of that same random, which
            // it draws even while silent, at volume 1.0.
            let pitch = if chest {
                (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0
            } else {
                1.0
            };
            let seed = (!chest && !silent && sound.is_some()).then(|| m.random.next_long());
            let feet = [m.position.x, m.position.y, m.position.z];
            if !silent && let Some(sound) = sound {
                match seed {
                    Some(seed) => {
                        self.audio
                            .play_seeded(&sound, Some(feet), 1.0, pitch, seed, None)
                    }
                    None => self.audio.play(&sound, Some(feet), 1.0, pitch),
                }
            }
            self.consume_held_for_transfer();
            if !chest {
                let id = self.mobs[index].id;
                let pos = self.mobs[index].position;
                self.mob_equip_event(id, [pos.x, pos.y, pos.z], true);
            }
            self.world
                .modified
                .insert((at[0].floor() as i32 >> 4, at[2].floor() as i32 >> 4));
            return true;
        }
        if baby {
            return false;
        }
        let m = &self.mobs[index];
        if tamed
            && m.extra.body_id().is_none()
            && let Some(stack) = self.held()
            && self.body_armor_fits(species, &m.kind.id, stack)
        {
            self.equip_mount_body(index, stack.clone());
            return true;
        }
        // doPlayerRide: `AbstractHorse.doPlayerRide` turns the rider to the
        // horse's yaw before it seats them.
        let id = self.mobs[index].id;
        if self.mount_passenger_count(id) >= Self::mount_capacity(species) {
            return false;
        }
        if !self.native_may_board(id) {
            return true;
        }
        let m = &mut self.mobs[index];
        m.extra.flag = false;
        m.extra.counter = 0;
        self.yaw = m.yaw;
        self.mount.jump_ticks = 0;
        self.mount.jump_scale = 0.0;
        self.start_riding(id);
        true
    }
    /// `AgeableMob.ageUp(seconds)` for a baby mount that ate: one that grows up takes its
    /// `forcedAge` afterwards. Returns where the mount is in the list now, as `set_fed_age`.
    pub(in crate::game) fn age_up_fed_mount(
        &mut self,
        index: usize,
        seconds: i32,
    ) -> Option<usize> {
        let age = (self.mobs[index].extra.age + seconds * 20).min(0);
        let index = self.set_fed_age(index, age)?;
        if self.mobs[index].extra.age != 0 {
            return Some(index);
        }
        let forced_age = self.mobs[index].extra.forced_age;
        self.set_fed_age(index, forced_age)
    }
    /// `AgeableMob.setAge` in a level: a mount that stops or starts being a baby gets the
    /// `refreshDimensions` of its new size, which moves a grown one clear of the blocks around
    /// it. A mod told of that move may reorder the list, so the mount's index comes back; one
    /// the mod killed or removed is still there and, as in vanilla, still finishes eating.
    fn set_fed_age(&mut self, index: usize, age: i32) -> Option<usize> {
        let m = &mut self.mobs[index];
        let id = m.id;
        let was_baby = m.is_baby();
        let (old_w, old_h, _) = m.dims();
        horizon_client::mobs::finalize::set_age(m, age, None);
        if m.is_baby() == was_baby {
            return Some(index);
        }
        self.mob_size_changed(index, old_w, old_h);
        self.leave_outgrown_boat(id);
        self.mobs.iter().position(|m| m.id == id)
    }
    /// `AbstractHorse.handleEating`.
    fn feed_mount(&mut self, index: usize, item: &str) -> bool {
        let Some((heal, age_up, temper, love)) = eating(self.mobs[index].species(), item) else {
            return false;
        };
        let m = &self.mobs[index];
        let eligible = love && m.extra.tame && m.extra.age == 0 && m.extra.in_love <= 0;
        let Some((mut index, loved)) = self.animal_love_decision(index, eligible) else {
            return true;
        };
        let cause = self.acting_player_uuid();
        let m = &mut self.mobs[index];
        let loved = loved && m.extra.tame;
        let mut used = eligible;
        if loved {
            m.extra.in_love = 600;
            m.extra.love_player = true;
            // Animal.setInLove: the feeder, saved as LoveCause.
            m.extra.love_cause = Some(cause);
        }
        if m.health < m.attrs.max_health && heal > 0.0 {
            m.heal(&self.loop_context, heal);
            used = true;
        }
        if age_up > 0 && horizon_client::mobs::ai::can_age_up(m) {
            // `canAgeUp` (false for skeleton and zombie horses) gates the
            // age write, as Camel.handleEating's own check does.
            // AbstractHorse.handleEating (Camel's too): the HAPPY_VILLAGER's
            // `getRandomX(1.0)`, `getRandomY() + 0.5` and `getRandomZ(1.0)`
            // each draw a double from the mount's own random before it ages
            // up. A server's `Level.addParticle` shows nothing: the client
            // draws its own sparkle (`remote_feed_particles`).
            let (feet, width, height) = (
                [m.position.x, m.position.y, m.position.z],
                f64::from(m.width()),
                f64::from(m.height()),
            );
            horizon_client::particles::around_self(
                &mut m.random,
                feet,
                width,
                height,
                horizon_client::particles::Burst::HORSE_EATING,
                |_, _| {},
            );
            let Some(grown) = self.age_up_fed_mount(index, age_up) else {
                self.consume_held();
                return true;
            };
            index = grown;
            used = true;
        }
        let m = &mut self.mobs[index];
        if temper > 0 && (used || !m.extra.tame) && equine::temper(m) < 100 {
            equine::modify_temper(m, i32::from(temper));
            used = true;
        }
        if !used {
            return false;
        }
        // eating(): the mouth opens and, unless the mount is silent, it eats at
        // its feet, its own random drawing `1.0F + (nextFloat() - nextFloat())
        // * 0.2F` for the pitch.
        m.anim.v[2] = 1.0;
        let at = [m.position.x, m.position.y, m.position.z];
        let id = m.id;
        if !m.silent {
            let sound = match m.species() {
                Species::Camel => "minecraft:entity.camel.eat",
                Species::CamelHusk => "minecraft:entity.camel_husk.eat",
                Species::Donkey => "minecraft:entity.donkey.eat",
                Species::Mule => "minecraft:entity.mule.eat",
                Species::Horse if m.is_baby() => "minecraft:entity.baby_horse.eat",
                // ZombieHorse.getEatingSound.
                Species::ZombieHorse => "minecraft:entity.zombie_horse.eat",
                _ => "minecraft:entity.horse.eat",
            };
            let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
            self.audio.play(sound, Some(at), 1.0, pitch);
        }
        // gameEvent(GameEvent.EAT): at the mount, from the mount.
        let ctx = self.who_context(Some(Who::Mob(id)), None);
        self.post_game_event("minecraft:eat", at, ctx);
        // Animal.setInLove: entity event 18.
        if loved {
            self.love_cause.insert(id, self.lan_acting);
            let kind = self.mobs[index].kind.id.clone();
            self.native_entity_enter_love_mode(id, &kind, self.lan_acting_uuid);
            if self.feeding_animal_index(index, id).is_some() {
                self.mob_event_particles(id, 18);
            }
        }
        self.consume_held();
        true
    }
    /// `LocalPlayer.aiStep`'s riding jump: the bar charges while jump is
    /// held; on release, the jump's strength (0 when there is none).
    pub(super) fn charge_mount_jump(&mut self, i: usize, keys: Keys) -> f32 {
        let m = &self.mobs[i];
        let can_jump = self.can_jump_on(m);
        self.charge_riding_jump(can_jump, keys)
    }

    fn charge_riding_jump(&mut self, can_jump: bool, keys: Keys) -> f32 {
        let mut jump = 0.0;
        if can_jump {
            let st = &mut self.mount;
            if st.jump_ticks < 0 {
                st.jump_ticks += 1;
                if st.jump_ticks == 0 {
                    st.jump_scale = 0.0;
                }
            }
            if st.was_jumping && !keys.jump {
                st.jump_ticks = -10;
                let amount = (st.jump_scale * 100.0).floor() as i32;
                // PlayerRideableJumping.getPlayerJumpPendingScale, the scale a
                // guest's START_RIDING_JUMP carries as `data`.
                jump = equine::jump_pending_scale(amount);
            } else if !st.was_jumping && keys.jump {
                st.jump_ticks = 0;
                st.jump_scale = 0.0;
            } else if st.was_jumping {
                st.jump_ticks += 1;
                st.jump_scale = if st.jump_ticks < 10 {
                    st.jump_ticks as f32 * 0.1
                } else {
                    0.8 + 2.0 / (st.jump_ticks - 9) as f32 * 0.1
                };
            }
            st.was_jumping = keys.jump;
        } else {
            self.mount = MountState::default();
        }
        jump
    }
    /// Whether the rider's eyes are in water (`Entity.updateFluidOnEyes` then `isEyeInFluid(WATER)`),
    /// and not in a bubble column, as `LivingEntity.baseTick` asks before it lets a rider stay.
    fn rider_eyes_in_water(&self) -> bool {
        let Some([x, y, z]) = self.eye_position() else {
            return false;
        };
        let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        if &*self.res.facts().get(self.world.block(bx, by, bz)).name == "minecraft:bubble_column" {
            return false;
        }
        self.fluid_height_of(bx, by, bz, Some(Fluid::Water))
            .is_some_and(|(height, _)| f64::from(by) + f64::from(height) > y)
    }
    /// The rider's input for this tick; returns false when not on a mount.
    pub(super) fn tick_mount_riding(&mut self, keys: Keys) -> bool {
        let Some(i) = self.mount_index() else {
            return false;
        };
        // `Player.rideTick`: a sneaking rider gets off (`wantsToStopRiding`), and so does one on a
        // dead mount. `LivingEntity.baseTick`: so does a rider whose eyes are in water on a mount
        // of the `dismounts_underwater` tag (a server's player too: `leave_guest` tells their
        // client). When `entity_mount` keeps it on, the mount still reads this tick's input.
        let i = if keys.shift
            || !self.mobs[i].alive()
            || (dismounts_underwater(self.mobs[i].species()) && self.rider_eyes_in_water())
        {
            self.dismount_mount();
            let Some(i) = self.mount_index().filter(|&i| self.mobs[i].alive()) else {
                return true;
            };
            i
        } else {
            i
        };
        let strafe = f32::from(u8::from(keys.left)) - f32::from(u8::from(keys.right));
        let forward = f32::from(u8::from(keys.forward)) - f32::from(u8::from(keys.backward));
        // LocalPlayer.aiStep: the riding jump charges while space is held.
        let m = &self.mobs[i];
        if !self.first_mount_passenger(m.id) {
            return true;
        }
        let steer = self.steers_mount(m);
        let controls = super::remote_vehicles::client_moves(m, true, steer);
        let jump = self.charge_riding_jump(controls && Self::mount_can_jump(m), keys);
        let m = &mut self.mobs[i];
        if jump > 0.0 {
            // AbstractHorse.onPlayerJump: slide on the keys and rear (horses,
            // donkeys and mules). The jump sound is not played here: vanilla's
            // server plays it in `handleStartJump`, which the guest's
            // START_RIDING_JUMP reaches (`lan_start_riding_jump`), and
            // `playJumpSound` must not sound twice (#16360).
            if equine::is_equine(m.species()) {
                equine::on_player_jump(m);
            }
        }
        let m = &mut self.mobs[i];
        let pending = m.rider.map_or(0.0, |r| r.jump);
        m.rider = Some(equine::Rider {
            strafe,
            forward,
            yaw: self.yaw,
            pitch: self.pitch,
            jump: if jump > 0.0 { jump } else { pending },
            steer,
            sprint: keys.sprint || self.keys.held(Action::Sprint),
            jumping: keys.jump,
            sneak: keys.shift,
            // A server's player (a LAN guest, single player's window) drives
            // a horse from its own client (`handleMoveVehicle`).
            client: self.lan_acting.is_some(),
            entity: self.player.as_ref().map_or(0, |p| p.entity_id as u32),
        });
        true
    }
    /// `LivingEntity.baseTick` for the mobs that ride a mount of the `dismounts_underwater` tag (a baby
    /// zombie on a chicken): with their eyes in water they get off it.
    pub(super) fn dismount_underwater_mob_riders(&mut self) {
        let blocked = self.mobs_below_off_level();
        let swimmers: Vec<u32> = self
            .mobs
            .iter()
            .filter(|m| !blocked.contains(&m.id) && m.alive() && m.fluids.eye_in_water)
            .filter_map(|m| {
                let mount = m.extra.mount?;
                let under = self.mobs.iter().find(|v| v.id == mount)?;
                dismounts_underwater(under.species()).then_some(m.id)
            })
            .collect();
        for rider in swimmers {
            self.dismount_mob(rider);
        }
    }
    /// `AgeableMob.ageBoundaryReached` for the mob `id`, which was a baby until now: grown up, it
    /// gets out of a boat it no longer fits (`AbstractBoat.hasEnoughSpaceFor`). `Goat` and
    /// `Hoglin` override it without the super call, and a zoglin is no `AgeableMob`, so they stay.
    pub(in crate::game) fn leave_outgrown_boat(&mut self, id: u32) {
        let outgrown = self.mob_object(id).is_some_and(|m| {
            !m.is_baby()
                && horizon_client::mobs::finalize::ageable(m.species())
                && !matches!(m.species(), Species::Goat | Species::Hoglin)
                && m.extra
                    .mount
                    .and_then(|v| self.boat_object(v))
                    .is_some_and(|boat| m.width() >= boat.width())
        });
        if outgrown {
            self.dismount_mob(id);
        }
    }
    /// `positionRider`: the player sits on the mount after it moves.
    pub(super) fn position_rider(&mut self) {
        let Some(i) = self.mount_index() else {
            return;
        };
        let m = &self.mobs[i];
        // `Entity.getPassengerRidingPosition`: the vehicle type's own passenger
        // attachment (`EntityAttachments`, `getClamped(PASSENGER, 0, yRot)`),
        // turned with the vehicle, less the player's own vehicle attachment
        // (`Avatar.DEFAULT_VEHICLE_ATTACHMENT`, at the player's scale).
        let below = self.rider_attachment();
        let mut at = if horizon_client::mobs::camel::is_camel(m.species()) {
            // Camel.getPassengerAttachmentPoint: the driver half a block
            // forward, at the body anchor (lower while sitting), turned with
            // the camel. Its point already carries the camel's own scale.
            // Camel.getPassengerAttachmentPoint uses the passenger's place
            // in getPassengers(): the second rider sits behind the driver.
            let seat = self.remote.as_ref().map_or(0, |r| r.passenger_index);
            let count = self.seated_passengers(m.id).len().max(1);
            seat_of(
                m,
                horizon_client::mobs::camel::passenger_attachment_at(m, seat, count, false),
                below,
            )
        } else {
            seat_of(m, horizon_client::mobs::riders::type_attachment(m), below)
        };
        if m.species() == Species::HappyGhast {
            // The attachment of the player's seat on the harnessed back.
            let seat = self.remote.as_ref().map_or(0, |r| r.passenger_index);
            at = seat_of(
                m,
                horizon_client::mobs::riders::passenger_attachment_at(m, seat),
                below,
            );
        }
        // AbstractHorse.getPassengerAttachmentPoint: the rider slides back and
        // up while the horse rears.
        let rear = turned(equine::rear_offset(m), m.yaw);
        at = Vec3::new(at.x + rear.x, at.y + rear.y, at.z + rear.z);
        // The tick a rider takes its seat is a teleport (`Entity.moveTo`), which
        // sets the old position too: the camera must not sweep from where the
        // player stood to the seat. The ticks after it move with the mount and
        // are interpolated as usual.
        let first = self.posed_rider != self.riding;
        self.posed_rider = self.riding;
        if let Some(p) = self.player.as_mut() {
            self.previous_position = if first { at } else { p.position };
            p.position = at;
            if self.remote.is_none() {
                p.velocity = Vec3::ZERO;
            }
            p.fall_distance = 0.0;
        }
    }
    /// `removePassenger` + `getDismountLocationForPassenger`: where the mount
    /// lets the rider out.
    pub(super) fn dismount_mount(&mut self) {
        let Some(id) = self.riding else {
            return;
        };
        if !self.native_may_leave(id) {
            return;
        }
        self.riding = None;
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        m.rider = None;
        if m.species() == Species::HappyGhast {
            let id = m.id;
            self.dismount_happy_ghast(id);
            return;
        }
        let mount = Mount::of(m);
        if self.dismount_in_portal(mount.position) {
            return;
        }
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let (spot, pose) = self.mount_player_dismount(&mount, self.yaw, p);
        if let Some(p) = self.player.as_mut() {
            p.position = spot;
            p.velocity = Vec3::ZERO;
            // LivingEntity.setPose: the dismount pose that fit.
            if let Some(pose) = pose
                && let Err(e) = p.set_pose(pose)
            {
                log::warn!("dismount pose: {e}");
            }
        }
    }
    /// Where `mount` lets a player in `p` facing `yaw` off, and the pose they take there.
    fn mount_player_dismount(
        &self,
        mount: &Mount,
        yaw: f32,
        p: &PlayerMotion,
    ) -> (Vec3, Option<Pose>) {
        let rider = Rider {
            yaw,
            width: p.dimensions.width,
            poses: rider_poses(p),
            main_arm_left: self.settings.main_hand_left,
        };
        dismount_location(mount, &rider, &GameDismountWorld(self))
    }
    /// `AbstractBoat.getDismountLocationForPassenger` for a player in `p` facing `yaw`,
    /// and the pose of `Player.getDismountPoses` they take there.
    pub(super) fn boat_player_dismount(
        &self,
        boat: &super::boats::Boat,
        yaw: f32,
        p: &PlayerMotion,
    ) -> (Vec3, Option<Pose>) {
        let rider = Rider {
            yaw,
            width: p.dimensions.width,
            poses: rider_poses(p),
            main_arm_left: self.settings.main_hand_left,
        };
        boat_dismount_location(boat, &rider, &GameDismountWorld(self))
    }
    /// `AbstractBoat.getDismountLocationForPassenger` for a mob rider: standing only
    /// (`LivingEntity.getDismountPoses`), in its own box.
    pub(super) fn boat_mob_dismount(&self, boat: &super::boats::Boat, m: &Mob) -> Vec3 {
        self.boat_mob_dismount_full(boat, m).0
    }

    /// The same, with the pose (`setPose`) a mob rider takes there.
    pub(super) fn boat_mob_dismount_full(
        &self,
        boat: &super::boats::Boat,
        m: &Mob,
    ) -> (Vec3, Option<Pose>) {
        let rider = mob_rider(m);
        boat_dismount_location(boat, &rider, &GameDismountWorld(self))
    }

    /// `getDismountLocationForPassenger` for a mob rider off a mob vehicle:
    /// the vehicle's own search (a strider's lava-avoiding one, a horse's
    /// sides, an animal's ring of blocks), standing only
    /// (`LivingEntity.getDismountPoses`), and the pose it sets there. A
    /// happy ghast lets the rider out on top of its box.
    pub(super) fn mount_mob_dismount(&self, mount: &Mob, rider: &Mob) -> (Vec3, Option<Pose>) {
        if mount.species() == Species::HappyGhast {
            return (on_top(mount), None);
        }
        dismount_location(
            &Mount::of(mount),
            &mob_rider(rider),
            &GameDismountWorld(self),
        )
    }

    /// `getDismountLocationForPassenger` of a live `vehicle` for an armor stand:
    /// a boat's, a minecart's or a mob's own search, standing only
    /// (`LivingEntity.getDismountPoses`), else on top of the vehicle's box.
    /// `cart` is the vehicle when a minecart tick has lent it out.
    pub(super) fn stand_dismount_location(
        &self,
        stand: &horizon_client::entities::ArmorStand,
        vehicle: u32,
        cart: Option<&super::minecarts::Minecart>,
    ) -> Option<Vec3> {
        let [width, height, eye_height] = stand.dims();
        if let Some(cart) = cart.or_else(|| self.cart_object(vehicle)) {
            let (at, _) = horizon_gameplay::vehicle_teleport::cart_dismount(
                cart,
                self.minecart_improvements(),
                f64::from(width),
                f64::from(height),
                |pos| self.block_collision_shape(pos),
                |bounds| self.can_dismount_to(bounds),
            );
            return Some(at);
        }
        let rider = Rider {
            yaw: stand.yaw,
            width,
            poses: vec![(
                Pose::Standing,
                Dimensions {
                    width,
                    height,
                    eye_height,
                },
            )],
            main_arm_left: false,
        };
        let world = GameDismountWorld(self);
        if let Some(boat) = self.boat_object(vehicle) {
            return Some(boat_dismount_location(boat, &rider, &world).0);
        }
        if let Some(mount) = self.mob_object(vehicle) {
            if mount.species() == Species::HappyGhast {
                return Some(on_top(mount));
            }
            return Some(dismount_location(&Mount::of(mount), &rider, &world).0);
        }
        // An interaction's box has its own height, not its type's.
        if let Some(other) = self.others.iter().find(|other| other.id == vehicle)
            && let Some(interaction) = &other.interaction
        {
            let at = other.position;
            let top = interaction.bounds(at).max_position().y;
            return Some(Vec3::new(at.x, top, at.z));
        }
        let bounds = self.local_passenger_vehicle_bounds(vehicle)?;
        let target = self.level_entity(vehicle as i32)?;
        let [x, _, z] = self.target_position(target)?;
        Some(Vec3::new(x, bounds.max_position().y, z))
    }

    /// The same player search when the mount is lent out during a mob tick.
    pub(super) fn player_dismount_from_lent_mob(
        &self,
        mount: &Mob,
        yaw: f32,
        player: &PlayerMotion,
    ) -> Vec3 {
        if mount.species() == Species::HappyGhast {
            on_top(mount)
        } else {
            self.mount_player_dismount(&Mount::of(mount), yaw, player).0
        }
    }
    /// Where `stop_riding` sets a player in `p` facing `yaw` down off `vehicle`: None when
    /// `vehicle` is no boat, cart or mob.
    pub(in crate::game) fn player_dismount_point(
        &self,
        vehicle: u32,
        yaw: f32,
        p: &PlayerMotion,
    ) -> Option<Vec3> {
        if let Some(b) = self.boats.iter().find(|b| b.id == vehicle) {
            return Some(self.boat_player_dismount(b, yaw, p).0);
        }
        if let Some(i) = self.carts.iter().position(|c| c.id == vehicle) {
            return Some(self.cart_player_dismount(i, &rider_poses(p)).0);
        }
        let mount = self.mobs.iter().find(|m| m.id == vehicle)?;
        if mount.species() == Species::HappyGhast {
            return Some(on_top(mount));
        }
        Some(self.mount_player_dismount(&Mount::of(mount), yaw, p).0)
    }
    /// `AbstractHorse.tameWithName`: the acting player owns `mob`, then gets
    /// the `tame_animal` trigger.
    fn tame_mount(&mut self, mob: u32) {
        // RunAroundLikeCrazyGoal.tick: tameWithName by the player on its
        // back, unless AnimalTameEvent is cancelled, which fails the roll
        // instead. Inside a guest's turn the acting ids are the guest's.
        let index = self.mobs.iter().position(|m| m.id == mob);
        if let Some(index) = index {
            let (tamer, tamer_entity_id) = (self.native_acting_id(), self.own_entity_id());
            if self.animal_tame_cancelled(index, tamer, tamer_entity_id) {
                let mut events = Vec::new();
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                    horizon_client::mobs::equine::refuse_rider(m, &mut events);
                }
                if let Err(e) = self.handle_mob_events(events) {
                    log::warn!("failed horse taming: {e}");
                }
                return;
            }
        }
        let owner = self.acting_player_uuid();
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            // `asks_animal_tame` left the flag for this handler to set.
            m.extra.tame = true;
            m.extra.owner = Some(owner);
            m.persistent = true;
            // AbstractHorse.tameWithName: entity event 7, spawnTamingParticles(true).
            self.mob_event_particles(mob, 7);
        }
        if let Some(view) = self
            .mobs
            .iter()
            .find(|m| m.id == mob)
            .map(|m| self.mob_entity(m))
        {
            self.trigger_entity("minecraft:tame_animal", "entity", &view);
        }
        if let Some(kind) = self
            .mobs
            .iter()
            .find(|m| m.id == mob)
            .map(|m| m.kind.id.clone())
        {
            let owner = horizon_client::lan::playerdata::ints_uuid(owner);
            self.native_entity_tame(mob, &kind, Some(owner));
        }
    }
    pub(super) fn mount_event(&mut self, e: &MobEvent) {
        match *e {
            MobEvent::Tamed { mob } => {
                // tameWithName(player): the rider, a server's player in its turn.
                let rider = self.lan.as_ref().and_then(|h| {
                    h.hub
                        .guests
                        .iter()
                        .find(|g| g.vehicle == Some(mob))
                        .map(|g| g.conn)
                });
                if let Some(conn) = rider {
                    self.as_guest(conn, |g| g.tame_mount(mob));
                } else {
                    self.tame_mount(mob);
                }
            }
            MobEvent::Buck { mob } => {
                if self.riding == Some(mob) {
                    self.dismount_mount();
                } else {
                    // ejectPassengers: a server's player gets off too
                    // (leave_guest tells their client).
                    let rider = self.lan.as_ref().and_then(|h| {
                        h.hub
                            .guests
                            .iter()
                            .find(|g| g.vehicle == Some(mob))
                            .map(|g| g.conn)
                    });
                    if let Some(conn) = rider {
                        self.as_guest(conn, |g| g.dismount_mount());
                    }
                }
                // `ejectPassengers`: a mob passenger gets off too, including
                // one retained off level (its mount link survives in
                // `persist.off_level` and `dismount_mob` resolves it there).
                let riders: Vec<u32> = self
                    .mob_objects()
                    .filter(|m| m.extra.mount == Some(mob) && !m.removed)
                    .map(|m| m.id)
                    .collect();
                for rider in riders {
                    self.dismount_mob(rider);
                }
                // RunAroundLikeCrazyGoal.tick: entity event 6, smoke.
                self.mob_event_particles(mob, 6);
            }
            // `Entity.ejectPassengers` before the mob moved off `from`: each
            // rider's `dismountVehicle` reads the vehicle where it stood.
            MobEvent::EjectPassengers { mob, from } => {
                let Some(i) = self.mobs.iter().position(|m| m.id == mob) else {
                    return;
                };
                let moved = (self.mobs[i].position, self.mobs[i].previous);
                self.mobs[i].position = from;
                self.mobs[i].previous = from;
                if self.riding == Some(mob) {
                    self.stop_riding();
                }
                let guests: Vec<u32> = self.lan.as_ref().map_or_else(Vec::new, |h| {
                    h.hub
                        .guests
                        .iter()
                        .filter(|g| g.vehicle == Some(mob))
                        .map(|g| g.conn)
                        .collect()
                });
                for conn in guests {
                    self.as_guest(conn, |g| g.stop_riding());
                }
                let riders: Vec<u32> = self
                    .mobs
                    .iter()
                    .filter(|m| m.extra.mount == Some(mob))
                    .map(|m| m.id)
                    .collect();
                for rider in riders {
                    self.dismount_mob(rider);
                }
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                    (m.position, m.previous) = moved;
                    m.extra.rider = None;
                }
            }
            // `LivingEntity.stabAttack`: `target.stopRiding()`.
            MobEvent::StabDismount { target } => match target {
                Who::Player => self.stop_riding(),
                Who::Mob(id) => self.dismount_mob(id),
            },
            MobEvent::GrewUpAboard { mob } => self.leave_outgrown_boat(mob),
            _ => {}
        }
    }
    /// `Entity.propagateFallToPassengers`: whoever rides the mob `mob` takes
    /// `causeFallDamage` of its fall, as the mount's own damage does. The local
    /// player, the server players and the mob on its back each get it, with
    /// their own safe distance and armour.
    pub(super) fn fall_to_passengers(
        &mut self,
        mob: u32,
        distance: f64,
        modifier: f32,
        source: LandingDamage,
    ) {
        let riders = self.fall_riders(mob);
        self.fall_to(&riders, distance, modifier, source);
    }
    /// `Entity.getPassengers` of `vehicle` now, for a fall that reaches them later in the tick.
    pub(super) fn fall_riders(&self, vehicle: u32) -> FallRiders {
        let seated = self.riding == Some(vehicle);
        // In a guest's turn that guest stands in the host player's place.
        let mut guests: Vec<u32> = self.lan_acting.filter(|_| seated).into_iter().collect();
        if let Some(h) = self.lan.as_ref() {
            guests.extend(
                h.hub
                    .guests
                    .iter()
                    .filter(|g| g.vehicle == Some(vehicle) && Some(g.conn) != self.lan_acting)
                    .map(|g| g.conn),
            );
        }
        FallRiders {
            player: seated && self.lan_acting.is_none(),
            guests,
            mobs: self
                .mobs
                .iter()
                .filter(|m| m.extra.mount == Some(vehicle))
                .map(|m| m.id)
                .collect(),
        }
    }
    /// `causeFallDamage` on each of `riders`.
    pub(super) fn fall_to(
        &mut self,
        riders: &FallRiders,
        distance: f64,
        modifier: f32,
        source: LandingDamage,
    ) {
        if riders.player {
            self.rider_fall_damage(distance, modifier, source);
        }
        for &conn in &riders.guests {
            if self.lan_acting == Some(conn) {
                self.rider_fall_damage(distance, modifier, source);
            } else {
                self.guest_hit_by(conn, |g| g.rider_fall_damage(distance, modifier, source));
            }
        }
        for &rider in &riders.mobs {
            if let Some(r) = self.mobs.iter_mut().find(|m| m.id == rider) {
                let mut events = Vec::new();
                r.cause_fall_damage_from(
                    &self.loop_context,
                    crate::game::entity::damage_level_of!(self),
                    distance,
                    modifier,
                    source,
                    &mut events,
                );
                let _ = self.handle_mob_events(events);
            }
        }
    }
    /// The player this game runs (the local one, or the server player it acts
    /// as) takes the fall of the mount under it. `cause_mount_fall` runs the
    /// landing code's own fall damage for the player: creative flight is
    /// exempt, and the statistic, the sounds and the damage records wait in the
    /// player's events for its next tick, as a landing of its own leaves them.
    pub(super) fn rider_fall_damage(
        &mut self,
        distance: f64,
        modifier: f32,
        source: LandingDamage,
    ) {
        let Some(player) = self.player.as_mut() else {
            return;
        };
        let _ = MotionWorld {
            entities: &[],
            player,
            scene: &mut self.world,
            assets: &self.pack.assets,
            collision_binding: self.collision,
            resources: self.motion,
            health: &self.health_resources,
            loop_context: &self.loop_context,
            damage_hooks: &self.damage_hooks,
            tag_items: Some(world_items!(self)),
            block_registries: Some(&self.pack.block_registries),
        }
        .cause_mount_fall(distance, modifier, source);
    }
    /// `PlayerRideableJumping`: horses, camels and nautili (the dash).
    fn jumps(species: Species) -> bool {
        equine::is_equine(species) || horizon_client::mobs::nautilus::is_nautilus(species)
    }
    /// `Player.jumpableVehicle`'s entity id: a saddled mount that jumps (not a
    /// pig or a strider, which a saddle only steers), and a camel only while it
    /// moves (`Camel.canJump` adds `!refuseToMove`), when the player controls
    /// it (`getControlledVehicle`).
    pub(super) fn jumpable_mount_id(&self) -> Option<u32> {
        Some(self.mobs[self.jumpable_mount_index()?].id)
    }

    pub(super) fn jumpable_mount_index(&self) -> Option<usize> {
        self.mount_index()
            .filter(|&i| self.can_jump_on(&self.mobs[i]))
    }

    fn first_mount_passenger(&self, id: u32) -> bool {
        if let Some(r) = &self.remote {
            return r.first_passenger;
        }
        self.lan_acting_entity
            .is_none_or(|player| self.first_player_on(id, player))
    }

    fn can_jump_on(&self, m: &Mob) -> bool {
        Self::mount_can_jump(m)
            && super::remote_vehicles::client_moves(
                m,
                self.first_mount_passenger(m.id),
                self.steers_mount(m),
            )
    }

    fn mount_can_jump(m: &Mob) -> bool {
        Self::jumps(m.species())
            && !(crate::mobs::camel::is_camel(m.species()) && crate::mobs::camel::refuse_to_move(m))
    }

    /// `Player.jumpableVehicle`: whether the player controls a jumpable mount now.
    pub(super) fn jumpable_mount(&self) -> bool {
        self.jumpable_mount_id().is_some()
    }
    /// `LocalPlayer.jumpableVehicle`: the jumpable vehicle the local player controls, if any.
    pub(in crate::game) fn jumpable_vehicle(&self) -> Option<mod_api::EntityRef> {
        let id = self.jumpable_mount_id()?;
        self.entity(id)
    }
    /// `willPrioritizeJumpInfo`: charging a jump or recharging.
    pub(super) fn mount_jumping(&self) -> bool {
        self.mount.jump_scale > 0.0 || self.mount.jump_ticks < 0
    }
    /// `Player.getJumpRidingScale() > 0`: the mount is actively charging a jump.
    pub(super) fn mount_jump_charging(&self) -> bool {
        self.mount.jump_scale > 0.0
    }
    /// `Hud.getVehicleMaxHearts` for the ridden living vehicle, or zero when
    /// the current vehicle has no health row.
    pub(super) fn vehicle_health_hearts(&self) -> i32 {
        self.mount_index().map_or(0, |i| {
            horizon_client::hud_layout::vehicle_max_hearts(self.mobs[i].attrs.max_health)
        })
    }
    /// `Hud.extractVehicleHealth` (a native mod's `minecraft:vehicle_health`
    /// layer, only while riding a mount). Returns the mount's heart count
    /// (`getVehicleMaxHearts`).
    pub(super) fn draw_mount_hud(
        &mut self,
        batch: &mut HudBatch,
        w: i32,
        h: i32,
        hearts: i32,
        layout: &horizon_client::hud_layout::HudStatusLayout,
    ) -> i32 {
        let Some(i) = self.mount_index() else {
            return 0;
        };
        let m = &self.mobs[i];
        let draws = horizon_client::hud_layout::vehicle_health_with_offset(
            w,
            h,
            hearts,
            m.health,
            layout.vehicle_health_offset,
        );
        self.keep_status_rows(&draws, w, h);
        self.gui_layer("minecraft:vehicle_health", batch, |g, batch| {
            horizon_client::hud_layout::paint(batch, &g.gui.atlas, &draws);
        });
        hearts
    }
    /// The jump bar when it is the contextual bar.
    pub(super) fn draw_jump_bar(&self, batch: &mut HudBatch, w: i32, h: i32) {
        let Some(i) = self.mount_index() else {
            return;
        };
        let m = &self.mobs[i];
        // JumpableVehicleBar: `getJumpCooldown`, which only the camel's and
        // the nautilus' dash have; a horse always shows the progress.
        let cooldown = i32::from(
            self.mount.jump_ticks < 0
                && (matches!(m.species(), Species::Camel | Species::CamelHusk)
                    || horizon_client::mobs::nautilus::is_nautilus(m.species())),
        );
        let draws = horizon_client::hud_overlays::jump_bar(w, h, cooldown, self.mount.jump_scale);
        horizon_client::hud_layout::paint(batch, &self.gui.atlas, &draws);
    }
}

/// The mount a rider gets off: its kind, where it stands, its box,
/// `getBbWidth` and body yaw.
struct Mount {
    species: Species,
    position: Vec3,
    bounds: Aabb,
    width: f32,
    yaw: f32,
}
impl Mount {
    fn of(m: &Mob) -> Self {
        Self {
            species: m.species(),
            position: m.position,
            bounds: m.bounds(),
            width: m.width(),
            yaw: m.yaw,
        }
    }
}
/// On top of `m`, where it lets off a rider it has no other rule for.
pub(super) fn on_top(m: &Mob) -> Vec3 {
    Vec3::new(
        m.position.x,
        m.position.y + f64::from(m.height()),
        m.position.z,
    )
}
/// The rider getting off: `getYRot`, `getBbWidth`, and
/// `getLocalBoundsForPose` for each of `Player.getDismountPoses`.
struct Rider {
    yaw: f32,
    width: f32,
    poses: Vec<(Pose, Dimensions)>,
    main_arm_left: bool,
}
/// `Player.getDismountPoses`: standing, crouching, then crawling.
const DISMOUNT_POSES: [Pose; 3] = [Pose::Standing, Pose::Crouching, Pose::Swimming];
/// A mob rider getting off: its yaw and width, and its one dismount pose,
/// standing (`LivingEntity.getDismountPoses`), in its own box
/// (`getLocalBoundsForPose`).
fn mob_rider(m: &Mob) -> Rider {
    let (width, height, eye_height) = m.dims_in_pose(mod_api::Pose::Standing);
    Rider {
        yaw: m.yaw,
        width: m.width(),
        poses: vec![(
            Pose::Standing,
            Dimensions {
                width: width as f32,
                height: height as f32,
                eye_height: eye_height as f32,
            },
        )],
        main_arm_left: m.main_arm_left(),
    }
}
/// The rider's box in each dismount pose, at their `minecraft:scale`.
pub(super) fn rider_poses(p: &PlayerMotion) -> Vec<(Pose, Dimensions)> {
    // EntityDimensions.scale: every player pose scales alike, so the
    // standing width gives the scale without a mutable attribute lookup.
    let scale = p.dimensions.width / Pose::Standing.dimensions(1.0).width;
    DISMOUNT_POSES
        .iter()
        .map(|&pose| (pose, pose.dimensions(scale)))
        .collect()
}
/// The level queries a dismount makes.
trait DismountWorld {
    /// `getFluidState(pos).is(FluidTags.LAVA)`.
    fn lava(&self, p: [i32; 3]) -> bool;
    /// `Level.isWaterAt(pos)`: `getFluidState(pos).is(FluidTags.WATER)`.
    fn water(&self, p: [i32; 3]) -> bool;
    /// `BlockGetter.getBlockFloorHeight(pos)`.
    fn floor_height(&self, p: [i32; 3]) -> f64;
    /// `DismountHelper.canDismountTo(level, passenger, box)`.
    fn can_dismount_to(&self, bounds: Aabb) -> bool;
}
struct GameDismountWorld<'a, 'g>(&'a Game<'g>);
impl DismountWorld for GameDismountWorld<'_, '_> {
    fn lava(&self, p: [i32; 3]) -> bool {
        let g = self.0;
        g.res.facts().get(g.world.block(p[0], p[1], p[2])).fluid == Fluid::Lava
    }
    fn water(&self, p: [i32; 3]) -> bool {
        let g = self.0;
        g.res.facts().get(g.world.block(p[0], p[1], p[2])).fluid == Fluid::Water
    }
    fn floor_height(&self, p: [i32; 3]) -> f64 {
        let shape = self.0.block_collision_shape(p);
        let below = std::cell::OnceCell::<VoxelShape>::new();
        horizon_core::geometry::block_floor_height(&shape, || {
            below.get_or_init(|| self.0.block_collision_shape([p[0], p[1] - 1, p[2]]))
        })
    }
    fn can_dismount_to(&self, bounds: Aabb) -> bool {
        self.0.can_dismount_to(bounds)
    }
}
/// `getDismountLocationForPassenger`, and the pose the rider takes there: each
/// vehicle class's own rule, and `Entity`'s on top of the mount for the rest.
fn dismount_location(
    mount: &Mount,
    rider: &Rider,
    world: &impl DismountWorld,
) -> (Vec3, Option<Pose>) {
    if mount.species == Species::Strider {
        return strider_dismount_location(mount, rider, world);
    }
    // `Camel` is an `AbstractHorse`, so the horse rule comes first.
    if equine::is_equine(mount.species) {
        return horse_dismount_location(mount, rider, world);
    }
    if horizon_client::mobs::drops::is_animal(mount.species) {
        return animal_dismount_location(mount, rider, world);
    }
    // Entity.getDismountLocationForPassenger: on top of the vehicle's box.
    (
        Vec3::new(
            mount.position.x,
            mount.bounds.max_position().y,
            mount.position.z,
        ),
        None,
    )
}
/// `AbstractHorse.getDismountLocationForPassenger`: out of the horse's box to
/// the main hand's side first, then the other, then its own position.
fn horse_dismount_location(
    mount: &Mount,
    rider: &Rider,
    world: &impl DismountWorld,
) -> (Vec3, Option<Pose>) {
    // HumanoidArm: the main hand is the right one unless the player set it.
    let main = if rider.main_arm_left { -90.0 } else { 90.0 };
    for turn in [main, -main] {
        let direction = escape_vector(
            f64::from(mount.width),
            f64::from(rider.width),
            mount.yaw + turn,
        );
        if let Some(found) = horse_side(mount, rider, world, direction) {
            return found;
        }
    }
    (mount.position, None)
}
/// `AbstractHorse.getDismountLocationInDirection`: from the horse's feet up to
/// 0.75 above its box, in each of the rider's dismount poses.
fn horse_side(
    mount: &Mount,
    rider: &Rider,
    world: &impl DismountWorld,
    direction: Vec3,
) -> Option<(Vec3, Option<Pose>)> {
    let (x, z) = (
        mount.position.x + direction.x,
        mount.position.z + direction.z,
    );
    let bottom = mount.bounds.min_position().y.floor() as i32;
    let limit = mount.bounds.max_position().y + 0.75;
    for (pose, dimensions) in &rider.poses {
        let mut y = bottom;
        loop {
            let floor = world.floor_height([x.floor() as i32, y, z.floor() as i32]);
            if f64::from(y) + floor > limit {
                break;
            }
            // DismountHelper.isBlockFloorValid.
            if !floor.is_infinite() && floor < 1.0 {
                let at = Vec3::new(x, f64::from(y) + floor, z);
                if world.can_dismount_to(dimensions.bounds(at)) {
                    return Some((at, Some(*pose)));
                }
            }
            y += 1;
            if f64::from(y) >= limit {
                break;
            }
        }
    }
    None
}
/// `Animal.getDismountLocationForPassenger`: the eight blocks around the
/// mount, its own facing's right side first, at the mount's own height.
fn animal_dismount_location(
    mount: &Mount,
    rider: &Rider,
    world: &impl DismountWorld,
) -> (Vec3, Option<Pose>) {
    // Entity.getMotionDirection: Direction.fromYRot, in doubles.
    let turn = (f64::from(mount.yaw) / 90.0 + 0.5).floor() as i32;
    let (fx, fz) = [(0, 1), (-1, 0), (0, -1), (1, 0)][(turn & 3) as usize];
    // Direction.getClockWise.
    let (rx, rz) = (-fz, fx);
    // DismountHelper.offsetsForDirection.
    let offsets = [
        (rx, rz),
        (-rx, -rz),
        (rx - fx, rz - fz),
        (-rx - fx, -rz - fz),
        (fx + rx, fz + rz),
        (fx - rx, fz - rz),
        (-fx, -fz),
        (fx, fz),
    ];
    let (bx, by, bz) = (
        mount.position.x.floor() as i32,
        mount.position.y.floor() as i32,
        mount.position.z.floor() as i32,
    );
    for (pose, dimensions) in &rider.poses {
        for (dx, dz) in offsets {
            let p = [bx + dx, by, bz + dz];
            let floor = world.floor_height(p);
            if floor.is_infinite() || floor >= 1.0 {
                continue;
            }
            // Vec3.upFromBottomCenterOf.
            let at = Vec3::new(
                f64::from(p[0]) + 0.5,
                f64::from(p[1]) + floor,
                f64::from(p[2]) + 0.5,
            );
            if world.can_dismount_to(dimensions.bounds(at)) {
                return (at, Some(*pose));
            }
        }
    }
    // `super.getDismountLocationForPassenger`.
    (
        Vec3::new(
            mount.position.x,
            mount.bounds.max_position().y,
            mount.position.z,
        ),
        None,
    )
}
/// `AbstractBoat.getDismountLocationForPassenger`: out of the boat's box
/// along the rider's facing, onto the floor of the block at the boat's top or
/// of the one below it (a slab's or carpet's top, a fence's 1.5), in the first
/// of the rider's dismount poses that fits there; on top of the boat when the
/// block below that spot is water or nothing fits.
fn boat_dismount_location(
    boat: &super::boats::Boat,
    rider: &Rider,
    world: &impl DismountWorld,
) -> (Vec3, Option<Pose>) {
    // this.getBbWidth() * Mth.SQRT_OF_TWO, a float product widened to double.
    let vehicle = f64::from(boat.width() * std::f32::consts::SQRT_2);
    let direction = escape_vector(vehicle, f64::from(rider.width), rider.yaw);
    let (x, z) = (boat.position.x + direction.x, boat.position.z + direction.z);
    let top = boat.bounds().max_position().y;
    // BlockPos.containing(targetX, getBoundingBox().maxY, targetZ) and below().
    let target = [x.floor() as i32, top.floor() as i32, z.floor() as i32];
    let below = [target[0], target[1] - 1, target[2]];
    if !world.water(below) {
        let mut targets = Vec::with_capacity(2);
        for p in [target, below] {
            let floor = world.floor_height(p);
            // DismountHelper.isBlockFloorValid.
            if !floor.is_infinite() && floor < 1.0 {
                targets.push(Vec3::new(x, f64::from(p[1]) + floor, z));
            }
        }
        for (pose, dimensions) in &rider.poses {
            for &at in &targets {
                if world.can_dismount_to(dimensions.bounds(at)) {
                    return (at, Some(*pose));
                }
            }
        }
    }
    // Entity.getDismountLocationForPassenger: on top of the boat's box.
    (Vec3::new(boat.position.x, top, boat.position.z), None)
}
/// `Entity.getCollisionHorizontalEscapeVector`: out of the vehicle's box
/// along `yaw`, to the edge of the square it spans.
fn escape_vector(vehicle_width: f64, passenger_width: f64, yaw: f32) -> Vec3 {
    // 1.0E-5F: a float literal widened to double.
    let distance = (vehicle_width + passenger_width + f64::from(1.0e-5_f32)) / 2.0;
    let radians = f64::from(yaw * 0.017_453_292);
    let (sin, cos) = (-trig::sin(radians), trig::cos(radians));
    let max = f64::from(sin.abs().max(cos.abs()));
    Vec3::new(
        f64::from(sin) * distance / max,
        0.0,
        f64::from(cos) * distance / max,
    )
}
/// `Strider.getDismountLocationForPassenger`: the columns along the rider's
/// facing and 22.5 and 45 degrees either side of it, each from the top of
/// the strider's box down to half a block below its feet. The first block
/// with no lava, a valid floor (`DismountHelper.isBlockFloorValid`) and room
/// for one of the rider's dismount poses (`canDismountTo`) wins, with that
/// pose; without one, on top of the strider with the pose unchanged.
fn strider_dismount_location(
    strider: &Mount,
    rider: &Rider,
    world: &impl DismountWorld,
) -> (Vec3, Option<Pose>) {
    let (vehicle, passenger) = (f64::from(strider.width), f64::from(rider.width));
    let top = strider.bounds.max_position().y;
    let bottom = strider.bounds.min_position().y - 0.5;
    // A LinkedHashSet: each block once, in the order first reached.
    let mut blocks: Vec<[i32; 3]> = Vec::new();
    for turn in [0.0, -22.5, 22.5, -45.0, 45.0] {
        let offset = escape_vector(vehicle, passenger, rider.yaw + turn);
        let (x, z) = (
            (strider.position.x + offset.x).floor() as i32,
            (strider.position.z + offset.z).floor() as i32,
        );
        let mut y = top;
        let mut block_y = top.floor() as i32;
        while y > bottom {
            if !blocks.contains(&[x, block_y, z]) {
                blocks.push([x, block_y, z]);
            }
            block_y -= 1;
            y -= 1.0;
        }
    }
    for p in blocks {
        if world.lava(p) {
            continue;
        }
        // DismountHelper.isBlockFloorValid.
        let floor = world.floor_height(p);
        if floor.is_infinite() || floor >= 1.0 {
            continue;
        }
        // Vec3.upFromBottomCenterOf.
        let at = Vec3::new(
            f64::from(p[0]) + 0.5,
            f64::from(p[1]) + floor,
            f64::from(p[2]) + 0.5,
        );
        for (pose, dimensions) in &rider.poses {
            if world.can_dismount_to(dimensions.bounds(at)) {
                return (at, Some(*pose));
            }
        }
    }
    (Vec3::new(strider.position.x, top, strider.position.z), None)
}

/// `ServerGamePacketListenerImpl.handlePlayerCommand` START_RIDING_JUMP on the
/// vehicle `m` after the caller found the player controls it: a scale above zero and
/// then the vehicle's own `handleStartJump`. Returns the sound the server has
/// to play, with its volume — `AbstractHorse.playJumpSound` at 0.4, `Camel`'s
/// dash at its sound volume, 0.8 — or None when the mount takes no such jump
/// or plays its own dash sound (the nautilus does).
///
/// Nothing here moves the mount on its own: what a horse, camel or nautilus
/// does with the jump is its `handleStartJump`, and the travel that follows
/// (a dash, a rear) is the mount's own tick.
pub(super) fn start_riding_jump(
    m: &mut horizon_client::mobs::Mob,
    data: i32,
) -> Option<(&'static str, f32)> {
    // PlayerRideableJumping.canJump: AbstractHorse.isSaddled, and a camel that
    // is not refusing to move keeps its own gate.
    if data <= 0 || !m.extra.saddled() {
        return None;
    }
    if crate::mobs::camel::is_camel(m.species()) {
        if crate::mobs::camel::refuse_to_move(m) {
            return None;
        }
        // Camel.handleStartJump: the dash sound, the entity action and DASH.
        crate::mobs::camel::set_dashing(m, true);
        let volume = horizon_client::mobs::ai::sound_volume(m);
        Some((crate::mobs::camel::voice(m, 3), volume))
    } else if crate::mobs::nautilus::is_nautilus(m.species()) {
        // AbstractNautilus.handleStartJump: DASH, and the dash sound it makes
        // itself when the dash runs. The momentum is `onPlayerJump`'s pending
        // scale, which the nautilus spends on its next travel; a guest's ride
        // tick fills `Rider::jump` from the keys the host hears, so the scale
        // its own bar charged comes from this packet.
        crate::mobs::nautilus::on_player_jump(m, data);
        None
    } else if equine::is_equine(m.species()) {
        // AbstractHorse.handleStartJump, which is onPlayerJump for the slide
        // and the rear, then playJumpSound.
        equine::on_player_jump(m);
        Some((equine::jump_sound(m), 0.4))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// `ZombieHorse.isFood` is `#minecraft:zombie_horse_food`, which holds only
    /// the red mushroom, and `AbstractHorse.isFood` is `#minecraft:horse_food`,
    /// which holds none (#8593). A skeleton horse inherits the horse food tag.
    #[test]
    fn only_a_zombie_horse_eats_a_red_mushroom() {
        assert_eq!(
            eating(Species::ZombieHorse, "minecraft:red_mushroom"),
            Some((3.0, 0, 3, false)),
            "a zombie horse takes the red mushroom"
        );
        for item in ["minecraft:wheat", "minecraft:apple", "minecraft:hay_block"] {
            assert_eq!(eating(Species::ZombieHorse, item), None, "{item}");
        }
        for species in [
            Species::Horse,
            Species::Donkey,
            Species::Mule,
            Species::SkeletonHorse,
        ] {
            assert_eq!(
                eating(species, "minecraft:red_mushroom"),
                None,
                "{species:?}: horse food has no red mushrooms"
            );
            assert_eq!(
                eating(species, "minecraft:wheat"),
                Some((2.0, 20, 3, false)),
                "{species:?}: wheat is horse food"
            );
        }
        assert_eq!(
            eating(Species::Camel, "minecraft:cactus"),
            Some((2.0, 10, 0, true))
        );
        assert_eq!(
            eating(Species::CamelHusk, "minecraft:rabbit_foot"),
            Some((2.0, 10, 0, false))
        );
    }

    #[test]
    #[ignore = "daily"]
    fn steering_stick_break_converts_to_fishing_rod() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            game.mobs.push(Mob::new(21, kind, Vec3::ZERO, 0.0));
            game.riding = Some(21);
            let mut stick = ItemStack::new("minecraft:carrot_on_a_stick", 1);
            let max = game.items().get(&stick.item).unwrap().max_damage;
            stick.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("Old Nag".into()));
            // One point short of breaking: the shared durability path adds wear.
            stick.damage = max - 8;
            let (updated, broken) = game.damage_stack(&stick, 7, true);
            assert!(broken.is_none());
            assert_eq!(updated.unwrap().damage, max - 1);
            stick.damage = max - 7;
            assert!(game.damage_stack(&stick, 0, true).1.is_none());
            let mut undamageable = stick.clone();
            undamageable.data_mut().set_other(
                "!minecraft:max_damage",
                Some(horizon_core::nbt::Tag::Byte(1)),
            );
            assert!(
                game.damage_stack(&undamageable, max as i32, true)
                    .1
                    .is_none()
            );
            game.inventory[game.selected] = Some(stick);
            assert!(game.use_steering_stick("minecraft:carrot_on_a_stick"));
            let rod = game.inventory[game.selected].as_ref().unwrap();
            assert_eq!(&*rod.item, "minecraft:fishing_rod");
            assert_eq!(rod.count, 1);
            assert_eq!(rod.damage, 0, "the rod starts whole");
            assert_eq!(rod.custom_name().as_deref(), Some("Old Nag"));
        });
    }

    #[test]
    fn the_mounts_that_throw_a_swimmer_off_are_the_dismounts_underwater_tag() {
        // data/minecraft/tags/entity_type/dismounts_underwater.json of 26.3.
        for species in [
            Species::Camel,
            Species::Chicken,
            Species::Donkey,
            Species::HappyGhast,
            Species::Horse,
            Species::Llama,
            Species::Mule,
            Species::Pig,
            Species::Ravager,
            Species::Spider,
            Species::Strider,
            Species::TraderLlama,
            Species::ZombieHorse,
        ] {
            assert!(dismounts_underwater(species), "{species:?}");
        }
        // Not in the tag: a skeleton horse swims with its rider, a camel husk is not the camel.
        for species in [Species::SkeletonHorse, Species::CamelHusk, Species::Cow] {
            assert!(!dismounts_underwater(species), "{species:?}");
        }
    }

    /// A mob of the prepared resources' type `kind` (None without them).
    fn mob(kind: &str) -> Option<horizon_client::mobs::Mob> {
        let root = std::env::var_os("HORIZON_RESOURCES")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client")
                    .join(horizon_core::VANILLA_VERSION)
            });
        let types = horizon_client::mobs::MobTypes::load(&root).ok()?;
        let t = std::sync::Arc::new(types.types.get(kind)?.clone());
        Some(horizon_client::mobs::Mob::new(
            7,
            t,
            horizon_core::geometry::Vec3::new(1.5, 64.0, -2.5),
            0.0,
        ))
    }

    /// `handlePlayerCommand` START_RIDING_JUMP reaches the ridden vehicle's
    /// `handleStartJump`: a saddled horse rears, slides on the rider's keys and
    /// its jump sound is played at 0.4; a donkey and a mule have their own
    /// sound; a camel dashes with its dash sound at 1.0. An unsaddled mount
    /// (`canJump` false) or a scale of zero takes nothing.
    #[test]
    fn a_released_jump_bar_starts_the_mounts_own_jump() {
        let Some(mut horse) = mob("minecraft:horse") else {
            return;
        };
        // Unsaddled: AbstractHorse.canJump is isSaddled.
        assert_eq!(start_riding_jump(&mut horse, 100), None);
        assert_eq!(horse.extra.counter, 0, "no rear without a jump");
        assert!(!horse.extra.stand_sliding);
        horse.set_saddle(Some(horizon_client::items::ItemStack::new(
            "minecraft:saddle",
            1,
        )));
        // A scale of zero is not a jump (`data > 0`).
        assert_eq!(start_riding_jump(&mut horse, 0), None);
        assert_eq!(horse.extra.counter, 0);
        assert_eq!(
            start_riding_jump(&mut horse, 100),
            Some(("entity.horse.jump", 0.4))
        );
        assert_eq!(
            horse.extra.counter, 20,
            "standIfPossible rears for 20 ticks"
        );
        assert!(horse.extra.stand_sliding, "onPlayerJump slides on the keys");
        for (kind, sound) in [
            ("minecraft:donkey", "entity.donkey.jump"),
            ("minecraft:mule", "entity.mule.jump"),
        ] {
            let Some(mut m) = mob(kind) else {
                continue;
            };
            m.set_saddle(Some(horizon_client::items::ItemStack::new(
                "minecraft:saddle",
                1,
            )));
            assert_eq!(start_riding_jump(&mut m, 55), Some((sound, 0.4)), "{kind}");
        }
        // A skeleton horse in water splashes instead.
        let Some(mut skeleton) = mob("minecraft:skeleton_horse") else {
            return;
        };
        skeleton.set_saddle(Some(horizon_client::items::ItemStack::new(
            "minecraft:saddle",
            1,
        )));
        skeleton.fluids.in_water = true;
        assert_eq!(
            start_riding_jump(&mut skeleton, 100),
            Some(("entity.skeleton_horse.jump_water", 0.4))
        );
    }

    /// `Camel.handleStartJump`: the dash sound, then DASH, which starts the
    /// cooldown; a sitting camel refuses to move and cannot jump
    /// (`Camel.canJump`).
    #[test]
    fn a_released_jump_bar_starts_a_camels_dash() {
        let Some(mut camel) = mob("minecraft:camel") else {
            return;
        };
        assert_eq!(start_riding_jump(&mut camel, 100), None, "no saddle");
        camel.set_saddle(Some(horizon_client::items::ItemStack::new(
            "minecraft:saddle",
            1,
        )));
        assert_eq!(
            start_riding_jump(&mut camel, 100),
            Some(("entity.camel.dash", 0.8))
        );
        assert!(camel.extra.flag2, "Camel.setDashing(true)");
        assert_eq!(
            camel.extra.anim_ticks, 0,
            "an age-0 camel starts no cooldown"
        );
        // Sitting out the ride: refuseToMove keeps the dash from starting.
        camel.extra.camel_sitting = true;
        camel.extra.flag2 = false;
        assert_eq!(start_riding_jump(&mut camel, 100), None);
        assert!(!camel.extra.flag2);
    }

    /// `AbstractNautilus.onPlayerJump` through `handlePlayerCommand`
    /// START_RIDING_JUMP: the scale the rider's own bar charged reaches the
    /// mount, and its next travel dashes with it. A nautilus in its dash
    /// cooldown takes no jump (the pending scale is left alone), and there is
    /// no sound for the server to play: the nautilus plays its dash sound
    /// itself when the dash runs.
    #[test]
    fn a_guests_released_jump_bar_arms_the_nautilus_dash() {
        let Some(mut m) = mob("minecraft:nautilus") else {
            return;
        };
        m.set_saddle(Some(horizon_client::items::ItemStack::new(
            "minecraft:saddle",
            1,
        )));
        // The guest's ride tick fills the rider; the packet arrives after it.
        m.rider = Some(equine::Rider::default());
        assert_eq!(start_riding_jump(&mut m, 75), None);
        let jump = m.rider.expect("the rider stays on").jump;
        // 0.4 + 0.4 * 75 / 90: a three-quarter bar.
        assert!((jump - 0.733_333_3).abs() < 1.0e-6, "{jump}");
        // A full bar is a scale of 1.
        assert_eq!(start_riding_jump(&mut m, 100), None);
        assert_eq!(m.rider.expect("the rider stays on").jump, 1.0);
        // The dash clock: a dash still cooling down refuses the jump, so the
        // scale already on the rider stays.
        m.extra.anim_ticks = 40;
        assert_eq!(start_riding_jump(&mut m, 30), None);
        assert_eq!(m.rider.expect("the rider stays on").jump, 1.0);
        // An unsaddled nautilus cannot jump at all (`AbstractNautilus.canJump`).
        m.extra.set_saddled(false);
        m.extra.anim_ticks = 0;
        assert_eq!(start_riding_jump(&mut m, 100), None);
        assert_eq!(m.rider.expect("the rider stays on").jump, 1.0);
        // The scale is spent by the mount's next travel: `executeRidersJump`
        // pushes along the rider's look, starts the 40-tick dash clock, raises
        // DASH and queues the dash sound.
        m.extra.set_saddled(true);
        equine::ridden_step(
            &mut m,
            &crate::game::test_server_load()
                .loop_context(horizon_world::native_load_context::LoopSide::Server, []),
            None,
        );
        assert_eq!(m.rider.expect("the rider stays on").jump, 0.0);
        assert_eq!(m.extra.anim_ticks, 40, "the dash clock");
        assert!(m.extra.flag2, "DASH");
        assert_eq!(m.extra.scratch[1], 1, "the dash sound plays next tick");
        assert!(
            m.velocity.z > 0.0 && m.velocity.x.abs() < 1.0e-9,
            "the dash goes along the rider's look (+z): {:?}",
            m.velocity
        );
    }

    #[test]
    fn steering_accepts_the_correct_item_in_either_hand() {
        let carrot = "minecraft:carrot_on_a_stick";
        let fungus = "minecraft:warped_fungus_on_a_stick";
        assert!(steering_item(Species::Pig, Some(carrot), None));
        assert!(steering_item(Species::Pig, None, Some(carrot)));
        assert!(steering_item(Species::Strider, None, Some(fungus)));
        assert!(!steering_item(Species::Pig, Some(fungus), None));
        assert!(!steering_item(Species::Horse, Some(carrot), Some(fungus)));
    }

    /// A lava sea up to y 30 with full blocks placed in it; air above.
    struct Sea {
        blocks: HashMap<[i32; 3], ()>,
    }
    impl Sea {
        fn with(blocks: &[[i32; 3]]) -> Self {
            Self {
                blocks: blocks.iter().map(|&b| (b, ())).collect(),
            }
        }
        fn solid(&self, p: [i32; 3]) -> bool {
            self.blocks.contains_key(&p)
        }
    }
    impl DismountWorld for Sea {
        fn lava(&self, p: [i32; 3]) -> bool {
            p[1] <= 30 && !self.solid(p)
        }
        fn water(&self, _: [i32; 3]) -> bool {
            false
        }
        fn floor_height(&self, p: [i32; 3]) -> f64 {
            if self.solid(p) {
                1.0
            } else if self.solid([p[0], p[1] - 1, p[2]]) {
                0.0
            } else {
                f64::NEG_INFINITY
            }
        }
        fn can_dismount_to(&self, bounds: Aabb) -> bool {
            let (lo, hi) = (bounds.min_position(), bounds.max_position());
            let cells = |a: f64, b: f64| a.floor() as i32..=(b - 1.0e-7).floor() as i32;
            !cells(lo.x, hi.x).any(|x| {
                cells(lo.y, hi.y).any(|y| cells(lo.z, hi.z).any(|z| self.solid([x, y, z])))
            })
        }
    }
    /// The top of a lava source at y 30 (`FlowingFluid.getOwnHeight`, 8/9).
    const SURFACE: f64 = 30.0 + 8.0 / 9.0;
    /// A strider (0.9 by 1.7) standing on the lava at x, z, facing south.
    fn strider_at(x: f64, z: f64) -> Mount {
        Mount {
            species: Species::Strider,
            position: Vec3::new(x, SURFACE, z),
            bounds: Aabb::new(
                Vec3::new(x - 0.45, SURFACE, z - 0.45),
                Vec3::new(x + 0.45, SURFACE + 1.7, z + 0.45),
            ),
            width: 0.9,
            yaw: 0.0,
        }
    }
    fn rider(yaw: f32) -> Rider {
        Rider {
            yaw,
            width: 0.6,
            poses: DISMOUNT_POSES
                .iter()
                .map(|&pose| (pose, pose.dimensions(1.0)))
                .collect(),
            main_arm_left: false,
        }
    }
    fn block_of(at: Vec3) -> [i32; 3] {
        [
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        ]
    }

    #[test]
    fn a_strider_in_open_lava_puts_its_rider_on_its_back() {
        // #3513: getting off in a lava sea used to put the player beside the
        // strider, in the lava; with no floor in reach vanilla puts the rider
        // on top of the strider instead.
        let sea = Sea::with(&[]);
        let (at, pose) = dismount_location(&strider_at(0.5, 0.5), &rider(0.0), &sea);
        assert!(!sea.lava(block_of(at)), "dismounted into lava at {at:?}");
        assert_eq!(at, Vec3::new(0.5, SURFACE + 1.7, 0.5));
        assert_eq!(pose, None);
    }

    #[test]
    fn a_strider_by_the_shore_puts_its_rider_on_the_shore() {
        // Netherrack 45 degrees to the right of a rider facing south (+z);
        // the straight-ahead and 22.5 degree columns are lava.
        let sea = Sea::with(&[[-1, 30, 1]]);
        let (at, pose) = dismount_location(&strider_at(0.5, 0.5), &rider(0.0), &sea);
        assert_eq!(at, Vec3::new(-0.5, 31.0, 1.5));
        assert_eq!(pose, Some(Pose::Standing));
    }

    #[test]
    fn a_low_ceiling_on_the_shore_makes_the_rider_crawl_off() {
        let sea = Sea::with(&[[0, 30, 1], [0, 32, 1]]);
        let (at, pose) = dismount_location(&strider_at(0.5, 0.5), &rider(0.0), &sea);
        assert_eq!(at, Vec3::new(0.5, 31.0, 1.5));
        assert_eq!(pose, Some(Pose::Swimming));
    }

    /// A server-side game with nothing in it but an empty chunk, or None when
    /// the prepared resources are missing (CI has no vanilla data).
    pub(super) fn server_game(
        resources: &mut Option<std::sync::Arc<crate::game::Resources>>,
    ) -> Option<Box<Game<'_>>> {
        use crate::game::{Audio, Options, Progress, Settings, load_resources};
        let root = std::env::var_os("HORIZON_TEST_RESOURCES")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client")
                    .join(horizon_core::VANILLA_VERSION)
            });
        if !root.join("movement-properties.nbt").exists() {
            return None;
        }
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .ok()?;
        let mut options = Options::parse(std::iter::empty()).ok()??;
        options.resources = root.clone();
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let res = resources.insert(loaded.resources);
        let mut game = Game::new(
            res,
            loaded.pack,
            loaded.gui?,
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .ok()?;
        game.reset_entity_residency();
        game.native_lifecycle
            .begin_open(mod_api::Authority::IntegratedServer);
        game.creative = false;
        game.options.dedicated = Some(Vec::new());
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.streaming.forced.insert((0, 0));
        Some(Box::new(game))
    }

    /// What one feeding made the level show.
    #[derive(Debug)]
    struct Shown {
        sounds: Vec<(String, [f64; 3], f32, f32)>,
        events: Vec<(&'static str, [f64; 3], Option<Who>)>,
    }

    /// Feeds `item` to mob 0 and collects the sounds and the `minecraft:eat`
    /// game events it made.
    fn feed(game: &mut Game<'_>, item: &str) -> (bool, Shown) {
        game.inventory[game.selected] = Some(ItemStack::new(item, 2));
        game.audio.capture = Some(Vec::new());
        crate::game::sculk::TEST_POSTED_EVENTS
            .with(|events| *events.borrow_mut() = Some(Vec::new()));
        let used = game.interact_mount(0, item);
        let sounds = game
            .audio
            .capture
            .take()
            .unwrap()
            .into_iter()
            .map(|s| (s.event, s.position, s.volume, s.pitch))
            .collect();
        let events = crate::game::sculk::TEST_POSTED_EVENTS.with(|events| {
            events
                .borrow_mut()
                .take()
                .unwrap_or_default()
                .into_iter()
                .filter(|(event, _, _)| *event == "minecraft:eat")
                .collect()
        });
        (used, Shown { sounds, events })
    }

    /// A whole, tamed mount of `kind` standing at `at` with `seed` for its own
    /// random, alone in `game`.
    fn mount(game: &mut Game<'_>, kind: &str, id: u32, at: [f64; 3], seed: i64) {
        let kind = game.res.mob_types().get(kind).unwrap().clone();
        let mut m = horizon_client::mobs::Mob::new(id, kind, Vec3::new(at[0], at[1], at[2]), 0.0);
        m.extra.tame = true;
        m.health = m.attrs.max_health;
        m.random =
            horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(seed));
        game.mobs.clear();
        game.mobs.push(m);
    }

    /// `AbstractHorse.handleEating`'s growth particle position draws:
    /// `getRandomX(1.0)`, `getRandomY()` and `getRandomZ(1.0)` take a double each.
    fn sparkle_draws(r: &mut horizon_core::random::LegacyRandom) {
        for _ in 0..3 {
            r.next_double();
        }
    }

    /// `AbstractHorse.handleEating`: a mouthful that ages a baby up draws the
    /// happy villager's position from the mount's own random (`getRandomX`,
    /// `getRandomY` and `getRandomZ` take a double each) before it grows; a
    /// mount that is not silent then eats with `1.0F + (nextFloat() -
    /// nextFloat()) * 0.2F` of its own random at its feet, and every used
    /// mouthful is a `minecraft:eat` game event. A silent mount eats
    /// noiselessly, drawing no pitch, and a locked baby grows not at all.
    #[test]
    #[ignore = "daily"]
    fn feeding_a_mount_draws_from_its_own_random_and_posts_eat() {
        let mut resources = None;
        let Some(mut game) = server_game(&mut resources) else {
            return;
        };
        // A silent baby horse fed wheat: the particle's draws, the growth, the
        // event, and no eating sound (so no pitch draws).
        mount(&mut game, "minecraft:horse", 1, [1.5, 64.0, -2.5], 7);
        game.mobs[0].extra.age = -24000;
        game.mobs[0].silent = true;
        let level_random = game.world.random.clone().next_long();
        let (used, shown) = feed(&mut game, "minecraft:wheat");
        assert!(used, "wheat is horse food");
        let mut r = horizon_core::random::LegacyRandom::new(7);
        sparkle_draws(&mut r);
        let at = [1.5, 64.0, -2.5];
        assert!(shown.sounds.is_empty(), "Silent: {shown:?}");
        assert_eq!(shown.events, vec![("minecraft:eat", at, Some(Who::Mob(1)))]);
        assert_eq!(game.mobs[0].extra.age, -23600, "wheat ages a horse by 20 s");
        assert_eq!(
            game.mobs[0].random.clone().next_double(),
            r.next_double(),
            "three doubles for the particle, none for a silent pitch"
        );
        assert_eq!(
            game.world.random.clone().next_long(),
            level_random,
            "the level's own random drew nothing"
        );

        // A hurt adult draws no particle and eats at its feet, its pitch from
        // its own random, after healing.
        mount(&mut game, "minecraft:horse", 2, [0.5, 64.0, 0.5], 11);
        game.mobs[0].health = game.mobs[0].attrs.max_health - 5.0;
        let max = game.mobs[0].attrs.max_health;
        let (used, shown) = feed(&mut game, "minecraft:wheat");
        assert!(used);
        let mut r = horizon_core::random::LegacyRandom::new(11);
        let pitch = (r.next_float() - r.next_float()) * 0.2 + 1.0;
        let at = [0.5, 64.0, 0.5];
        assert_eq!(
            shown.sounds,
            vec![("minecraft:entity.horse.eat".to_string(), at, 1.0, pitch)],
            "{shown:?}"
        );
        assert_eq!(game.mobs[0].health, max - 3.0, "wheat heals 2");
        assert_eq!(shown.events, vec![("minecraft:eat", at, Some(Who::Mob(2)))]);

        // An age-locked baby that is tamed and whole eats nothing at all.
        mount(&mut game, "minecraft:horse", 3, [0.5, 64.0, 2.5], 13);
        game.mobs[0].extra.age = -24000;
        game.mobs[0].extra.age_locked = true;
        let (used, shown) = feed(&mut game, "minecraft:wheat");
        assert!(!used, "a locked baby leaves the wheat alone: {shown:?}");
        assert!(
            shown.sounds.is_empty() && shown.events.is_empty(),
            "{shown:?}"
        );
        assert_eq!(game.mobs[0].extra.age, -24000);
        assert_eq!(
            game.mobs[0].random.clone().next_double(),
            horizon_core::random::LegacyRandom::new(13).next_double(),
            "nothing drawn"
        );

        // A baby camel fed cactus: `Camel.handleEating` draws the same particle,
        // then eats and posts EAT, the three doubles before the two floats.
        mount(&mut game, "minecraft:camel", 4, [0.5, 64.0, 4.5], 21);
        game.mobs[0].extra.age = -24000;
        let (used, shown) = feed(&mut game, "minecraft:cactus");
        assert!(used, "cactus is camel food");
        let mut r = horizon_core::random::LegacyRandom::new(21);
        sparkle_draws(&mut r);
        let pitch = (r.next_float() - r.next_float()) * 0.2 + 1.0;
        let at = [0.5, 64.0, 4.5];
        assert_eq!(
            shown.sounds,
            vec![("minecraft:entity.camel.eat".to_string(), at, 1.0, pitch)],
            "{shown:?}"
        );
        assert_eq!(shown.events, vec![("minecraft:eat", at, Some(Who::Mob(4)))]);
        assert_eq!(game.mobs[0].extra.age, -23800, "camel cactus ages 10 s");
    }

    /// `SkeletonHorse.canAgeUp` and `ZombieHorse.canAgeUp` are `false`, so
    /// `handleEating`'s age write never ages a baby undead horse: a hurt
    /// baby skeleton horse fed wheat and a hurt baby zombie horse fed a red
    /// mushroom still heal, but stay babies at their starting age. A baby
    /// horse fed the same way grows.
    #[test]
    #[ignore = "daily"]
    fn feeding_a_baby_undead_horse_never_ages_it_up() {
        let mut resources = None;
        let Some(mut game) = server_game(&mut resources) else {
            return;
        };
        for (kind, item, heal) in [
            ("minecraft:skeleton_horse", "minecraft:wheat", 2.0),
            ("minecraft:zombie_horse", "minecraft:red_mushroom", 3.0),
        ] {
            mount(&mut game, kind, 1, [1.5, 64.0, -2.5], 7);
            game.mobs[0].extra.age = -24000;
            game.mobs[0].health = game.mobs[0].attrs.max_health - 5.0;
            let hurt = game.mobs[0].health;
            assert!(game.feed_mount(0, item), "{kind} eats {item}");
            assert_eq!(game.mobs[0].health, hurt + heal, "{kind} still heals");
            assert_eq!(game.mobs[0].extra.age, -24000, "{kind} does not age");
            assert!(game.mobs[0].is_baby(), "{kind} stays a baby");
        }

        mount(&mut game, "minecraft:horse", 2, [0.5, 64.0, 0.5], 11);
        game.mobs[0].extra.age = -24000;
        assert!(game.feed_mount(0, "minecraft:wheat"), "wheat is horse food");
        assert_eq!(game.mobs[0].extra.age, -23600, "a baby horse ages by 20 s");
    }

    /// Clicks `item` on mob 0 and collects its sounds and game events.
    fn equip(game: &mut Game<'_>, item: &str) -> (bool, Shown) {
        click(game, ItemStack::new(item, 2))
    }
    fn click(game: &mut Game<'_>, stack: ItemStack) -> (bool, Shown) {
        let item = stack.item.clone();
        game.inventory[game.selected] = Some(stack);
        game.audio.capture = Some(Vec::new());
        crate::game::sculk::TEST_POSTED_EVENTS
            .with(|events| *events.borrow_mut() = Some(Vec::new()));
        let used = game.interact_mount(0, &item);
        let sounds = game
            .audio
            .capture
            .take()
            .unwrap()
            .into_iter()
            .map(|s| (s.event, s.position, s.volume, s.pitch))
            .collect();
        let events = crate::game::sculk::TEST_POSTED_EVENTS
            .with(|events| events.borrow_mut().take().unwrap_or_default());
        (used, Shown { sounds, events })
    }

    /// `AbstractHorse.mobInteract` arms a tamed zombie horse
    /// (`#minecraft:can_wear_horse_armor` holds it) instead of seating the
    /// rider, `AbstractChestedHorse.mobInteract` chests a foal (its own branch
    /// has no baby test), and `SkeletonHorse.mobInteract` has no food branch,
    /// so wheat mounts a hurt one instead of healing it.
    #[test]
    #[ignore = "daily"]
    fn a_zombie_horse_arms_a_foal_is_chested_and_a_skeleton_horse_is_mounted() {
        let mut resources = None;
        let mut game = server_game(&mut resources)
            .expect("set HORIZON_TEST_RESOURCES to valid prepared resources");
        // Iron horse armour on a tamed zombie horse: worn, and the player stays
        // on the ground.
        mount(&mut game, "minecraft:zombie_horse", 1, [1.5, 64.0, -2.5], 5);
        let (used, Shown { sounds, events }) = equip(&mut game, "minecraft:iron_horse_armor");
        assert!(used, "the armour click is taken");
        assert_eq!(
            game.mobs[0].extra.body_id(),
            Some("minecraft:iron_horse_armor")
        );
        assert_eq!(game.riding, None, "armour does not seat the player");
        assert_eq!(
            events,
            vec![("minecraft:equip", [1.5, 64.0, -2.5], Some(Who::Mob(1)))]
        );
        assert_eq!(sounds.len(), 1, "{sounds:?}");
        assert_eq!(sounds[0].0, "minecraft:entity.horse.armor");
        assert_eq!(
            game.inventory[game.selected].as_ref().map(|s| s.count),
            Some(1),
            "the armour is consumed"
        );

        // A chest on a tamed foal: donkeys and mules take one while still young.
        mount(&mut game, "minecraft:donkey", 2, [0.5, 64.0, 0.5], 9);
        game.mobs[0].extra.age = -24000;
        game.offhand = Some(ItemStack::new("minecraft:golden_dandelion", 1));
        let (used, _) = equip(&mut game, "minecraft:chest");
        assert!(!used, "a held golden dandelion prevents chesting a foal");
        assert!(!game.mobs[0].extra.chested);
        game.offhand = None;
        let (used, Shown { sounds, events }) = equip(&mut game, "minecraft:chest");
        assert!(used, "a foal takes the chest");
        assert!(game.mobs[0].extra.chested);
        assert_eq!(game.riding, None);
        assert!(events.is_empty(), "chesting posts no event: {events:?}");
        assert_eq!(sounds.len(), 1, "{sounds:?}");
        assert_eq!(sounds[0].0, "minecraft:entity.donkey.chest");
        assert_eq!(
            game.inventory[game.selected].as_ref().map(|s| s.count),
            Some(1),
            "the chest is consumed"
        );

        // Wheat on a hurt tamed skeleton horse: no food branch, so it is
        // mounted instead of healed, with its mouth shut and its own random
        // untouched.
        mount(
            &mut game,
            "minecraft:skeleton_horse",
            3,
            [2.5, 64.0, 2.5],
            13,
        );
        let hurt = game.mobs[0].attrs.max_health - 5.0;
        game.mobs[0].health = hurt;
        let (used, Shown { sounds, events }) = equip(&mut game, "minecraft:wheat");
        assert!(used, "wheat mounts a skeleton horse");
        assert_eq!(game.riding, Some(3), "the click seats the player");
        assert_eq!(game.mobs[0].health, hurt, "wheat heals nothing");
        assert!(sounds.is_empty(), "no eating sound: {sounds:?}");
        assert!(events.is_empty(), "no eat event: {events:?}");
        assert_eq!(game.mobs[0].anim.v[2], 0.0, "the mouth stays shut");
        assert_eq!(equine::temper(&game.mobs[0]), 0, "no temper from wheat");
        assert_eq!(
            game.mobs[0].random.clone().next_float(),
            horizon_core::random::LegacyRandom::new(13).next_float(),
            "the mount's own random drew nothing"
        );
    }

    /// `AbstractChestedHorse.mobInteract`: a baby llama while either hand
    /// holds a golden dandelion skips `fedFood` (and anger/chest) and goes
    /// to `Animal.mobInteract`: wheat in the acting hand is used up and the
    /// baby ages by a tenth of the time left (120 s at -24000, forced),
    /// with no temper, heal or sound -- the same wheat without the
    /// dandelion goes through `handleEating` (+10 s). An age-locked baby
    /// cannot age up, so the guarded wheat passes; a guarded chest is
    /// never equipped; and a golden dandelion in the main hand during the
    /// 40-tick age-lock cooldown does not make an untamed baby mad.
    #[test]
    #[ignore = "daily"]
    fn a_guarded_baby_llama_ages_through_animal_and_is_not_made_mad() {
        let mut resources = None;
        let Some(mut game) = server_game(&mut resources) else {
            return;
        };
        mount(&mut game, "minecraft:llama", 1, [0.5, 64.0, 0.5], 9);
        game.mobs[0].extra.age = -24000;
        game.offhand = Some(ItemStack::new("minecraft:golden_dandelion", 1));
        let (used, shown) = equip(&mut game, "minecraft:wheat");
        assert!(
            used,
            "offhand dandelion: Animal still feeds the guarded baby: {shown:?}"
        );
        assert_eq!(
            game.mobs[0].extra.age, -21600,
            "a tenth of the 1200 s left: ageUp(120, forced)"
        );
        assert_eq!(game.mobs[0].extra.forced_age, 2400, "the forced delta");
        assert_eq!(game.mobs[0].extra.forced_age_timer, 40);
        assert_eq!(equine::temper(&game.mobs[0]), 0, "no fedFood temper");
        assert!(!game.mobs[0].extra.chested, "no chest");
        assert_eq!(game.riding, None, "nobody is seated");
        assert!(shown.sounds.is_empty(), "no eating sound: {shown:?}");
        assert_eq!(
            game.inventory[game.selected].as_ref().map(|s| s.count),
            Some(1),
            "one wheat is used up"
        );
        game.mobs[0].extra.age = -24000;
        game.mobs[0].extra.forced_age = 0;
        game.mobs[0].extra.forced_age_timer = 0;
        game.offhand = None;
        let (used, _) = equip(&mut game, "minecraft:wheat");
        assert!(used, "without the dandelion the baby eats the wheat");
        assert_eq!(game.mobs[0].extra.age, -23800, "wheat ages a llama by 10 s");
        assert_eq!(
            game.inventory[game.selected].as_ref().map(|s| s.count),
            Some(1),
            "one wheat is consumed"
        );

        // An age-locked baby cannot age up: the guarded wheat passes.
        mount(&mut game, "minecraft:llama", 2, [2.5, 64.0, 2.5], 13);
        game.mobs[0].extra.age = -24000;
        game.mobs[0].extra.age_locked = true;
        game.offhand = Some(ItemStack::new("minecraft:golden_dandelion", 1));
        let (used, shown) = equip(&mut game, "minecraft:wheat");
        assert!(!used, "a locked baby ages not at all: {shown:?}");
        assert_eq!(game.mobs[0].extra.age, -24000);
        assert_eq!(game.mobs[0].extra.forced_age, 0);
        assert_eq!(
            game.inventory[game.selected].as_ref().map(|s| s.count),
            Some(2),
            "the wheat is kept"
        );

        // A guarded baby clicked with a chest is never chested.
        mount(&mut game, "minecraft:llama", 3, [4.5, 64.0, 4.5], 17);
        game.mobs[0].extra.age = -24000;
        let (used, _) = equip(&mut game, "minecraft:chest");
        assert!(!used, "the chest branch is skipped too");
        assert!(!game.mobs[0].extra.chested, "no chest is equipped");

        mount(&mut game, "minecraft:llama", 4, [6.5, 64.0, 6.5], 13);
        game.offhand = None;
        game.mobs[0].extra.tame = false;
        game.mobs[0].extra.age = -24000;
        game.mobs[0].extra.age_lock_particle_timer = 40;
        let (used, shown) = equip(&mut game, "minecraft:golden_dandelion");
        assert!(
            !used,
            "a cooldown dandelion takes the super path, not the mad branch: {shown:?}"
        );
        assert!(shown.sounds.is_empty(), "no angry sound: {shown:?}");
        assert_eq!(game.riding, None, "nobody is seated");
        assert_eq!(
            game.inventory[game.selected].as_ref().map(|s| s.count),
            Some(2),
            "the dandelion is kept"
        );
    }

    /// `ItemStack.interactLivingEntity`: a click saddles with what the stack's `equippable` says,
    /// with its own sound, and a saddle without the component goes nowhere.
    #[test]
    #[ignore = "daily"]
    fn a_click_saddles_by_the_equippable_component() {
        use horizon_core::nbt::Tag;
        let mut resources = None;
        let mut game = server_game(&mut resources)
            .expect("set HORIZON_TEST_RESOURCES to valid prepared resources");
        let at = [1.5, 64.0, -2.5];
        let bell = ("minecraft:block.bell.use".to_string(), at, 1.0, 1.0);
        for kind in ["minecraft:pig", "minecraft:horse", "minecraft:nautilus"] {
            let mut saddle = ItemStack::new("minecraft:saddle", 1);
            saddle.data_mut().set_other(
                "!minecraft:equippable",
                Some(Tag::compound(Vec::<(&str, Tag)>::new())),
            );
            mount(&mut game, kind, 1, at, 7);
            click(&mut game, saddle);
            assert!(!game.mobs[0].extra.saddled(), "{kind}");
            game.riding = None;
            for (sound, heard) in [
                (Some("minecraft:block.bell.use"), vec![bell.clone()]),
                (None, vec![]),
            ] {
                let mut fields = vec![
                    ("slot", Tag::String("saddle".into())),
                    ("equip_on_interact", Tag::Byte(1)),
                ];
                fields.extend(sound.map(|s| ("equip_sound", Tag::String(s.into()))));
                let mut stick = ItemStack::new("minecraft:stick", 1);
                stick
                    .data_mut()
                    .set_other("minecraft:equippable", Some(Tag::compound(fields)));
                mount(&mut game, kind, 1, at, 7);
                // onEquipItem is silent before the first tick.
                game.mobs[0].first_tick = false;
                let (used, shown) = click(&mut game, stick);
                assert!(used && game.mobs[0].extra.saddled(), "{kind}");
                assert_eq!(shown.sounds, heard, "{kind}");
            }
        }
    }

    /// `LivingEntity.onEquipItem`: a saddle or horse armour plays its equip sound
    /// at pitch `1.0F`, at the mount's feet, seeded with the mount's own random's
    /// `nextLong`. A chest's sound is `AbstractChestedHorse.playChestEquipsSound`'s,
    /// pitched from two floats of that random at volume 1.0. A silent mount plays
    /// nothing (and a silent saddle or armour draws no seed either), and the
    /// level's random draws nothing in any of it.
    #[test]
    #[ignore = "daily"]
    fn saddling_and_armouring_play_at_pitch_one_from_the_mounts_own_random() {
        let mut resources = None;
        let Some(mut game) = server_game(&mut resources) else {
            return;
        };
        let at = [1.5, 64.0, -2.5];
        mount(&mut game, "minecraft:horse", 1, at, 7);
        let level_random = game.world.random.clone().next_long();
        let (used, shown) = equip(&mut game, "minecraft:saddle");
        assert!(used, "a tamed horse takes the saddle: {shown:?}");
        assert_eq!(
            shown.sounds,
            vec![("minecraft:entity.horse.saddle".to_string(), at, 1.0, 1.0)],
            "{shown:?}"
        );
        assert_eq!(
            shown.events,
            vec![("minecraft:equip", at, Some(Who::Mob(1)))]
        );
        let mut r = horizon_core::random::LegacyRandom::new(7);
        r.next_long();
        assert_eq!(
            game.mobs[0].random.clone().next_double(),
            r.next_double(),
            "one nextLong for the equip sound's seed, and nothing else"
        );
        assert_eq!(
            game.world.random.clone().next_long(),
            level_random,
            "the level's own random drew nothing"
        );

        // Horse armour takes the same path and seeds from the same random.
        let (used, shown) = equip(&mut game, "minecraft:iron_horse_armor");
        assert!(used, "a tamed horse takes armour: {shown:?}");
        assert_eq!(
            shown.sounds,
            vec![("minecraft:entity.horse.armor".to_string(), at, 1.0, 1.0)],
            "{shown:?}"
        );
        let mut r = horizon_core::random::LegacyRandom::new(7);
        r.next_long();
        r.next_long();
        assert_eq!(
            game.mobs[0].random.clone().next_double(),
            r.next_double(),
            "a nextLong for each equip sound"
        );

        // A donkey's chest is pitched from its own random's two floats, at
        // volume 1.0 and still at its feet.
        let feet = [0.5, 64.0, 0.5];
        mount(&mut game, "minecraft:donkey", 2, feet, 11);
        let level_random = game.world.random.clone().next_long();
        let (used, shown) = equip(&mut game, "minecraft:chest");
        assert!(used, "a tamed donkey takes a chest: {shown:?}");
        let mut r = horizon_core::random::LegacyRandom::new(11);
        let pitch = (r.next_float() - r.next_float()) * 0.2 + 1.0;
        assert_eq!(
            shown.sounds,
            vec![(
                "minecraft:entity.donkey.chest".to_string(),
                feet,
                1.0,
                pitch
            )],
            "{shown:?}"
        );
        assert_eq!(
            game.world.random.clone().next_long(),
            level_random,
            "the level's own random drew nothing"
        );

        // A silent mount plays no equip sound and draws no seed; the equip
        // event still goes out.
        let feet = [0.5, 64.0, 2.5];
        mount(&mut game, "minecraft:horse", 3, feet, 13);
        game.mobs[0].silent = true;
        let (used, shown) = equip(&mut game, "minecraft:saddle");
        assert!(used, "a silent horse still takes the saddle");
        assert!(shown.sounds.is_empty(), "{shown:?}");
        assert_eq!(
            shown.events,
            vec![("minecraft:equip", feet, Some(Who::Mob(3)))]
        );
        assert_eq!(
            game.mobs[0].random.clone().next_double(),
            horizon_core::random::LegacyRandom::new(13).next_double(),
            "a silent mount's equip draws nothing"
        );
    }

    /// `AbstractChestedHorse.equipChest`: a tamed donkey or mule given a chest
    /// plays its chest sound at volume 1.0 (`AbstractChestedHorse`
    /// `playChestEquipsSound` uses `DONKEY_CHEST`, `Mule` overrides it with
    /// `MULE_CHEST`) and posts no mob equip event, which only the saddle and
    /// the armour do.
    #[test]
    #[ignore = "daily"]
    fn a_chest_on_a_donkey_or_mule_plays_its_own_sound_at_full_volume() {
        let mut resources = None;
        let Some(mut game) = server_game(&mut resources) else {
            return;
        };
        for (kind, sound) in [
            ("minecraft:donkey", "minecraft:entity.donkey.chest"),
            ("minecraft:mule", "minecraft:entity.mule.chest"),
        ] {
            mount(&mut game, kind, 5, [2.5, 64.0, 2.5], 7);
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:chest", 1));
            game.audio.capture = Some(Vec::new());
            crate::game::sculk::TEST_POSTED_EVENTS
                .with(|events| *events.borrow_mut() = Some(Vec::new()));
            assert!(game.interact_mount(0, "minecraft:chest"), "{kind}");
            let sounds: Vec<_> = game
                .audio
                .capture
                .take()
                .unwrap()
                .into_iter()
                .map(|s| (s.event, s.position, s.volume, s.pitch))
                .collect();
            let equip_events = crate::game::sculk::TEST_POSTED_EVENTS
                .with(|events| events.borrow_mut().take().unwrap_or_default());
            crate::game::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = None);
            assert!(game.mobs[0].extra.chested, "{kind} wears the chest");
            assert_eq!(sounds.len(), 1, "{kind}: {sounds:?}");
            assert_eq!(sounds[0].0, sound, "{kind} chest sound");
            assert_eq!(sounds[0].2, 1.0, "{kind} chest sound volume");
            assert!(
                (0.8..=1.2).contains(&sounds[0].3),
                "{kind} chest pitch {} outside vanilla's 0.8..1.2",
                sounds[0].3
            );
            assert!(
                equip_events.is_empty(),
                "{kind} posted a mob equip event: {equip_events:?}"
            );
        }
    }

    #[test]
    fn the_escape_vector_reaches_the_edge_of_the_square() {
        let edge = (0.9 + 0.6 + f64::from(1.0e-5_f32)) / 2.0;
        let v = escape_vector(0.9, 0.6, 0.0);
        assert!((v.z - edge).abs() < 1.0e-6 && v.x.abs() < 1.0e-6);
        // Facing west of south: the corner of the square.
        let v = escape_vector(0.9, 0.6, 45.0);
        assert!((v.x + edge).abs() < 1.0e-3 && (v.z - edge).abs() < 1.0e-3);
    }

    /// `CamelHusk.interact` sets `PersistenceRequired` before it hands the click
    /// on, so a husk a player saddled is kept past the monster category's 128
    /// blocks (`Mob.checkDespawn` reads `isPersistenceRequired`).
    #[test]
    #[ignore = "daily"]
    fn a_camel_husk_keeps_itself_once_clicked() {
        let mut resources = None;
        let Some(mut game) = server_game(&mut resources) else {
            return;
        };
        mount(&mut game, "minecraft:camel_husk", 7, [1.5, 64.0, -2.5], 7);
        assert!(!game.mobs[0].persistent);
        assert!(
            !horizon_client::mobs::ai::requires_custom_persistence(&game.mobs[0]),
            "nothing else keeps it: the click must"
        );
        game.inventory[0] = Some(ItemStack::new("minecraft:saddle", 1));
        let target = Some(crate::game::InteractTarget {
            id: 7,
            location: [0.0; 3],
        });
        assert!(game.interact_mob(target).unwrap(), "the saddle is used");
        assert!(game.mobs[0].extra.saddled(), "the saddle went on");
        assert!(game.mobs[0].persistent, "a clicked camel husk stays");
    }

    /// `Horse.mobInteract` returns `fedFood`'s result, which is `PASS` unless
    /// the mount ate: a whole tamed adult horse offered wheat is not put in
    /// love, is not mounted, keeps the wheat in the hand, and the arm does not
    /// swing.
    #[test]
    #[ignore = "daily"]
    fn a_whole_tamed_horse_offered_wheat_neither_loves_nor_mounts() {
        let mut resources = None;
        let Some(mut game) = server_game(&mut resources) else {
            return;
        };
        mount(&mut game, "minecraft:horse", 7, [1.5, 64.0, -2.5], 7);
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:wheat", 2));
        let swings = game.swings_started;
        let click = || {
            Some(crate::game::InteractTarget {
                id: 7,
                location: [0.0; 3],
            })
        };
        assert!(
            game.interact_mob(click()).unwrap(),
            "the click ends at the horse's own food branch"
        );
        assert_eq!(
            game.mobs[0].extra.in_love, 0,
            "wheat does not put a whole horse in love"
        );
        assert_eq!(
            game.inventory[game.selected].as_ref().map(|s| s.count),
            Some(2),
            "and stays in the hand"
        );
        assert_eq!(game.riding, None, "nobody is seated");
        assert_eq!(game.swings_started, swings, "PASS: the arm does not swing");
    }

    /// A horse with a passenger is `isVehicle()`: `Horse.mobInteract` hands the
    /// click to `Animal.mobInteract`, which breeds an adult with its food.
    #[test]
    #[ignore = "daily"]
    fn wheat_offered_to_a_ridden_horse_still_puts_it_in_love() {
        let mut resources = None;
        let Some(mut game) = server_game(&mut resources) else {
            return;
        };
        mount(&mut game, "minecraft:horse", 7, [1.5, 64.0, -2.5], 7);
        let kind = game.res.mob_types().get("minecraft:horse").unwrap().clone();
        let mut passenger =
            horizon_client::mobs::Mob::new(8, kind, Vec3::new(1.5, 64.0, -2.5), 0.0);
        passenger.extra.mount = Some(7);
        game.mobs.push(passenger);
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:wheat", 2));
        assert!(
            game.interact_mob(Some(crate::game::InteractTarget {
                id: 7,
                location: [0.0; 3],
            }))
            .unwrap()
        );
        assert_eq!(
            game.mobs[0].extra.in_love, 600,
            "Animal.mobInteract breeds it"
        );
        assert_eq!(
            game.inventory[game.selected].as_ref().map(|s| s.count),
            Some(1),
            "and takes one"
        );
    }

    /// `Camel.mobInteract` returns `fedFood`'s result for the camel's food, and
    /// that is `PASS` when it eats nothing: a whole camel that has just bred
    /// leaves the cactus, and a whole camel husk, which never falls in love,
    /// leaves the rabbit's foot. Nobody is seated, with or without a passenger
    /// aboard, and the arm does not swing. A hurt one still eats.
    #[test]
    #[ignore = "daily"]
    fn a_camel_offered_food_it_does_not_eat_seats_nobody() {
        let mut resources = None;
        let Some(mut game) = server_game(&mut resources) else {
            return;
        };
        let click = || {
            Some(crate::game::InteractTarget {
                id: 7,
                location: [0.0; 3],
            })
        };
        for (kind, food, age) in [
            ("minecraft:camel", "minecraft:cactus", 6000),
            ("minecraft:camel_husk", "minecraft:rabbit_foot", 0),
        ] {
            for passenger in [false, true] {
                let case = format!("{kind}, passenger: {passenger}");
                mount(&mut game, kind, 7, [1.5, 64.0, -2.5], 7);
                game.mobs[0].extra.age = age;
                if passenger {
                    let husk = game.res.mob_types().get("minecraft:husk").unwrap().clone();
                    let mut rider =
                        horizon_client::mobs::Mob::new(8, husk, Vec3::new(1.5, 64.0, -2.5), 0.0);
                    rider.extra.mount = Some(7);
                    game.mobs.push(rider);
                }
                let held = |game: &Game<'_>| {
                    game.inventory[game.selected]
                        .as_ref()
                        .map(|s| (s.item.to_string(), s.count))
                };
                game.inventory[game.selected] = Some(ItemStack::new(food, 5));
                let swings = game.swings_started;
                assert!(game.interact_mob(click()).unwrap(), "{case}: click ends");
                assert_eq!(game.riding, None, "{case}: nobody is seated");
                assert_eq!(held(&game), Some((food.to_string(), 5)), "{case}");
                assert_eq!(game.mobs[0].extra.in_love, 0, "{case}");
                assert_eq!(game.swings_started, swings, "{case}: no swing");

                let max = game.mobs[0].attrs.max_health;
                game.mobs[0].health = max - 4.0;
                assert!(game.interact_mob(click()).unwrap(), "{case}: it eats");
                assert_eq!(game.mobs[0].health, max - 2.0, "{case}: heals 2");
                assert_eq!(held(&game), Some((food.to_string(), 4)), "{case}");
                assert_eq!(game.riding, None, "{case}: eating seats nobody");
            }
        }
    }
}

#[cfg(test)]
mod off_level_tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn underwater_dismount_skips_deep_frozen_descendants() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            for (id, mount) in [(73, Some(72)), (74, Some(73)), (75, None), (76, Some(75))] {
                let mut m = horizon_client::mobs::Mob::new(id, pig.clone(), Vec3::ZERO, 0.0);
                m.extra.mount = mount;
                m.fluids.eye_in_water = true;
                game.mobs.push(m);
            }
            let ghost = horizon_client::mobs::Mob::new(72, pig, Vec3::ZERO, 0.0);
            game.persist
                .off_level
                .insert(72, crate::game::persist::OffLevel::Mob(ghost));
            game.dismount_underwater_mob_riders();
            assert_eq!(game.mob_object(74).unwrap().extra.mount, Some(73));
            assert_eq!(game.mob_object(76).unwrap().extra.mount, None);
        });
    }
}

#[cfg(test)]
#[path = "mounts/camel_jump_tests.rs"]
mod camel_jump_tests;

#[cfg(test)]
#[path = "mounts/sneak_dismount_tests.rs"]
pub(in crate::game) mod sneak_dismount_tests;
#[cfg(test)]
#[path = "tests/strider_lava_boarding_tests.rs"]
mod strider_lava_boarding_tests;

#[cfg(test)]
#[path = "tests/ride_dismount_tests.rs"]
mod ride_dismount_tests;

#[cfg(test)]
#[path = "tests/ride_seat_tests.rs"]
mod ride_seat_tests;
