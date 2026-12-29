//! Crossbows (`CrossbowItem`): charging with the start/middle/end sounds
//! from enchantment data, loading arrows or a held firework rocket into
//! `charged_projectiles`, and shooting critical
//! arrows at power 3.15, or rockets at 1.6 for three durability, with the
//! fanned Multishot angles and their shot pitches. `Player.getProjectile`
//! finds the ammo for bows and crossbows.
use super::{Game, pick_view_vector, shield::OFFHAND_SLOT};
use horizon_client::{
    enchant::{EffectContext, Enchantments},
    items::{ItemStack, Items},
    mobs::Who,
    projectiles::{Projectile, ProjectileKind},
};
use horizon_core::{
    geometry::Vec3,
    random::{EntityRandom, RandomSource},
};

const CROSSBOW: &str = "minecraft:crossbow";
const FIREWORK_ROCKET: &str = "minecraft:firework_rocket";
const ARROW: &str = "minecraft:arrow";

const DEFAULT_CROSSBOW_CHARGE_SECONDS: f32 = 1.25;
pub(super) const DEFAULT_CROSSBOW_CHARGE_TICKS: i32 =
    (DEFAULT_CROSSBOW_CHARGE_SECONDS * 20.0) as i32;

/// JOML's `Quaternionf.setAngleAxis` takes the double overload without
/// normalizing the up vector, then `Vector3f.rotate` works in floats.
fn shot_direction(view: [f32; 3], up: [f64; 3], angle: f32) -> [f64; 3] {
    use horizon_client_render::camera::joml::Quat;
    use std::f64::consts::{FRAC_PI_2, PI, TAU};

    let half = f64::from(angle * horizon_core::geometry::trig::DEG_TO_RAD) * 0.5;
    let sin = horizon_core::jmath::sin(half);
    let cos = (1.0 - sin * sin).sqrt();
    let w = if (half + FRAC_PI_2).rem_euclid(TAU) >= PI {
        -cos
    } else {
        cos
    };
    Quat {
        x: (up[0] * sin) as f32,
        y: (up[1] * sin) as f32,
        z: (up[2] * sin) as f32,
        w: w as f32,
    }
    .transform(view)
    .map(f64::from)
}

/// `ChargedProjectiles.ofNonEmpty` caps the stored volley before it is shot.
const MAX_CHARGED_PROJECTILES: i32 = 1024;

/// What `getProjectile` returned: the ammunition and, while it is still the
/// stack found in the inventory, the slot it is taken from.
pub(super) struct Ammo {
    pub(super) stack: ItemStack,
    pub(super) slot: Option<usize>,
}

/// `ProjectileWeaponItem.ARROW_ONLY`: `stack.is(ItemTags.ARROWS)`, the loaded
/// `#minecraft:arrows` tag (a data pack may add its own item to it).
fn is_arrow(items: &Items, stack: &ItemStack) -> bool {
    items.item_in_tag("minecraft:arrows", &stack.item)
}

/// `Player.getProjectile`: what `weapon` supports in the off hand, then in
/// the main hand (`getHeldProjectile`; crossbows also take firework rockets
/// there), else the first arrows in the inventory. The slot of the stack.
pub(super) fn projectile_slot(
    weapon: &str,
    hands: [(usize, Option<&ItemStack>); 2],
    inventory: &[Option<ItemStack>],
    items: &Items,
) -> Option<usize> {
    let held =
        |s: &ItemStack| is_arrow(items, s) || weapon == CROSSBOW && &*s.item == FIREWORK_ROCKET;
    hands
        .into_iter()
        .find_map(|(slot, s)| s.is_some_and(held).then_some(slot))
        .or_else(|| {
            inventory
                .iter()
                .position(|s| s.as_ref().is_some_and(|s| is_arrow(items, s)))
        })
}

/// `CrossbowItem.onUseTick`'s loading sounds for a charge now at `charge`
/// (of `getChargeDuration`) that has played `played` so far: the start and
/// middle sounds each play once the charge reaches their point, and both
/// count as unheard again while the charge is under the first one. A tick
/// that jumped the charge past a point still plays that point's sound, as
/// vanilla's two flags do. Returns the flags for the next tick and the
/// sounds to play now.
fn charge_sounds(
    charge: f32,
    played: [bool; 2],
    sounds: [Option<&str>; 3],
) -> ([bool; 2], Option<&str>, Option<&str>) {
    let mut played = if charge < 0.2 { [false; 2] } else { played };
    let mut play = [None; 2];
    for (i, point) in [0.2, 0.5].into_iter().enumerate() {
        if charge >= point && !played[i] {
            played[i] = true;
            play[i] = sounds[i];
        }
    }
    (played, play[0], play[1])
}

impl Game<'_> {
    /// `CrossbowItem.getChargeDuration` and `EnchantmentHelper.modifyCrossbowChargingTime`.
    fn charge_ticks(
        enchantments: &Enchantments,
        stack: &ItemStack,
        random: &mut EntityRandom,
    ) -> i32 {
        let seconds = enchantments.modify_unfiltered_value(
            stack,
            "minecraft:crossbow_charge_time",
            random,
            DEFAULT_CROSSBOW_CHARGE_SECONDS,
        );
        (seconds.max(0.0) * 20.0).floor() as i32
    }

    /// `CrossbowItem.getChargingSounds`: a selected set can omit individual sounds.
    fn charging_sounds<'a>(
        enchantments: &'a Enchantments,
        stack: &ItemStack,
    ) -> [Option<&'a str>; 3] {
        enchantments
            .pick_highest_level(stack, "minecraft:crossbow_charging_sounds")
            .map_or(
                [
                    Some("minecraft:item.crossbow.loading_start"),
                    Some("minecraft:item.crossbow.loading_middle"),
                    Some("minecraft:item.crossbow.loading_end"),
                ],
                |entry| {
                    ["start", "mid", "end"].map(|phase| {
                        let sound = &entry[phase];
                        sound.as_str().or_else(|| sound["sound_id"].as_str())
                    })
                },
            )
    }

    /// Pose, model and controller reads sample the holder's random without
    /// advancing it. Vanilla advances the client entity's random on render reads.
    pub(super) fn crossbow_charge_preview(&self, stack: &ItemStack, random: &EntityRandom) -> i32 {
        Self::charge_ticks(self.item_enchantments(), stack, &mut random.clone())
    }

    /// `CrossbowItem.releaseUsing` checks the duration again before applying use side effects.
    pub(super) fn release_crossbow(&mut self, stack: &ItemStack, held: u32) {
        let enchantments = self.item_enchantments().clone();
        let Some(player) = self.player.as_mut() else {
            return;
        };
        let charge = Self::charge_ticks(&enchantments, stack, &mut player.random);
        if held as f32 / charge as f32 >= 1.0 && stack.data().is_some_and(|d| !d.charged.is_empty())
        {
            self.apply_use_cooldown(stack);
        }
    }

    /// `Player.getProjectile` for `weapon` (`projectile_slot`).
    pub(super) fn projectile_slot(&self, weapon: &str) -> Option<usize> {
        let hands = [OFFHAND_SLOT, self.selected].map(|slot| (slot, self.stack_in(slot)));
        projectile_slot(weapon, hands, &self.inventory, world_items!(self))
    }
    /// `Player.getProjectile` for `weapon`, as `LivingGetProjectileEvent` leaves
    /// it: a creative player without arrows has `hasInfiniteMaterials`' arrow.
    pub(super) fn get_projectile(&mut self, weapon: &ItemStack) -> Option<Ammo> {
        let slot = self.projectile_slot(&weapon.item);
        let vanilla = match slot {
            Some(i) => self.stack_in(i).cloned(),
            None => self.creative.then(|| ItemStack::new(ARROW, 1)),
        };
        if vanilla
            .as_ref()
            .is_some_and(|stack| self.quarantine_holds(stack))
        {
            return None;
        }
        if !mod_api::__private::listened(mod_api::HookId::LivingGetProjectile) {
            return vanilla.map(|stack| Ammo { stack, slot });
        }
        let mut projectile = vanilla.clone();
        // A client predicting its own use has the profile it logged in with.
        let player = match self
            .remote
            .as_ref()
            .filter(|_| self.lan_acting_uuid.is_none())
        {
            Some(r) => r.profile(),
            None => horizon_client::lan::playerdata::ints_uuid(self.acting_player_uuid()),
        };
        let name = self.own_profile_name();
        self.native_living_get_projectile(
            Some(player),
            &name,
            None,
            "minecraft:player",
            weapon,
            &mut projectile,
        );
        let slot = slot.filter(|_| projectile == vanilla);
        projectile.map(|stack| Ammo { stack, slot })
    }
    /// `AbstractSkeleton.performRangedAttack`'s `getProjectile`: the arrow
    /// `mob` shot becomes the replaced ammunition's (`ProjectileUtil.getMobArrow`).
    pub(super) fn mob_bow_ammo(&mut self, mob: u32, weapon: &ItemStack, arrow: &mut Projectile) {
        let Some(shooter) = self.mobs.iter().find(|m| m.id == mob) else {
            return;
        };
        let kind = shooter.kind.id.clone();
        let vanilla = Self::mob_vanilla_ammo(&shooter.extra, weapon, world_items!(self));
        // `ProjectileUtil.getMobArrow` builds the arrow from the held stack
        // (`AbstractArrow`'s pickup constructor), so the vanilla ammo's
        // CAN_BREAK component is the shot's predicate even when no mod
        // replaces the ammunition. Only the predicate is adopted here:
        // the synthetic mob arrow's item and species effects keep their
        // existing handling, and a replacement below overwrites this.
        arrow.apply_can_break_from_stack(&vanilla);
        if !mod_api::__private::listened(mod_api::HookId::LivingGetProjectile) {
            return;
        }
        let mut projectile = Some(vanilla.clone());
        self.native_living_get_projectile(None, "", Some(mob), &kind, weapon, &mut projectile);
        let Some(ammo) =
            projectile.filter(|ammo| *ammo != vanilla && is_arrow(world_items!(self), ammo))
        else {
            return;
        };
        Self::arrow_from_ammo(&ammo, arrow);
    }
    /// `Monster.getProjectile`: the projectile `weapon` supports in the off
    /// hand, then the main hand (`getHeldProjectile`), else a new arrow.
    fn mob_vanilla_ammo(
        extra: &horizon_client::mobs::Extra,
        weapon: &ItemStack,
        items: &Items,
    ) -> ItemStack {
        let supported = |s: &ItemStack| {
            is_arrow(items, s) || &*weapon.item == CROSSBOW && &*s.item == FIREWORK_ROCKET
        };
        extra
            .slot_stack(horizon_items::equipment::OFFHAND)
            .cloned()
            .into_iter()
            .chain(extra.main_hand_stack().cloned())
            .find(supported)
            .unwrap_or_else(|| ItemStack::new(ARROW, 1))
    }
    /// `ProjectileUtil.getMobArrow`: `arrow` carries `ammo`'s item and effect.
    pub(super) fn arrow_from_ammo(ammo: &ItemStack, arrow: &mut Projectile) {
        if let ProjectileKind::Arrow { effect, .. } = &mut arrow.kind {
            if &*ammo.item == "minecraft:spectral_arrow" {
                *effect = Some(("minecraft:glowing", 200));
            } else if effect.is_none()
                && let Some(tipped) = super::dispenser::tipped_effect(ammo)
            {
                // Stray.getArrow and Bogged.getArrow add their effect to the tipped arrow.
                *effect = Some(tipped);
            }
        }
        if let Some(a) = arrow.arrow.as_mut() {
            a.set_item(&horizon_client::arrows::drawn_ammo(ammo, false));
        }
        // AbstractArrow's pickup constructor: the ammo's CAN_BREAK
        // component becomes the arrow's break predicate.
        arrow.apply_can_break_from_stack(ammo);
    }
    /// `CrossbowItem.onUseTick`'s `getProjectile` for a mob that finished
    /// charging `weapon` (pillagers and piglins: `Monster.getProjectile`). The
    /// replaced ammunition is what the crossbow holds; none leaves it uncharged
    /// and returns false (`tryLoadProjectiles`).
    pub(super) fn mob_crossbow_ammo(&mut self, mob: u32, weapon: &ItemStack) -> bool {
        let Some(shooter) = self.mobs.iter().find(|m| m.id == mob) else {
            return false;
        };
        let kind = shooter.kind.id.clone();
        let mut projectile = Some(Self::mob_vanilla_ammo(
            &shooter.extra,
            weapon,
            world_items!(self),
        ));
        self.native_living_get_projectile(None, "", Some(mob), &kind, weapon, &mut projectile);
        // A crossbow takes arrows and firework rockets only.
        let projectile = projectile
            .filter(|ammo| is_arrow(world_items!(self), ammo) || &*ammo.item == FIREWORK_ROCKET);
        let Some(shooter) = self.mobs.iter_mut().find(|m| m.id == mob) else {
            return false;
        };
        // `CrossbowItem.tryLoadProjectiles` stamps the loaded projectiles on
        // the crossbow stack itself, in the weapon-holding hand.
        let slot = horizon_client::mobs::illager::crossbow_slot(shooter);
        let Some(mut crossbow) = shooter.extra.slot_stack(slot).cloned() else {
            return false;
        };
        if &*crossbow.item != CROSSBOW {
            return false;
        }
        let loaded = projectile.is_some();
        crossbow.data_mut().charged = projectile
            .iter()
            .map(|ammo| horizon_client::arrows::drawn_ammo(ammo, false))
            .collect();
        crossbow.tidy();
        shooter.extra.set_slot_stack(slot, Some(crossbow));
        loaded
    }
    /// `CrossbowItem.use`: shoot when charged, else start charging.
    pub(super) fn use_crossbow(&mut self, stack: &ItemStack) -> bool {
        if &*stack.item != CROSSBOW {
            return false;
        }
        // Use is not re-triggered while the crossbow is still held charging.
        if self.using.is_some() {
            return true;
        }
        if stack.data().is_some_and(|d| !d.charged.is_empty()) {
            self.shoot_crossbow();
        } else if self.get_projectile(stack).is_some() {
            self.start_using_item();
        }
        true
    }
    /// `CrossbowItem.onUseTick` for the charge in progress.
    pub(super) fn tick_crossbow(&mut self, slot: usize, ticks: u32, stack: &ItemStack) {
        // getUseDuration - the ticks left, as a mod's Start or Tick left them.
        let held = self.ticks_held(stack, ticks);
        self.using = Some((slot, ticks + 1));
        let enchantments = self.item_enchantments().clone();
        let Some(player) = self.player.as_mut() else {
            return;
        };
        let sounds = Self::charging_sounds(&enchantments, stack);
        let charge = Self::charge_ticks(&enchantments, stack, &mut player.random);
        let now = held as f32 / charge as f32;
        let at = Some([player.position.x, player.position.y, player.position.z]);
        let (played, start, middle) = charge_sounds(now, self.crossbow_sounds, sounds);
        self.crossbow_sounds = played;
        if let Some(sound) = start {
            self.audio.play(sound, at, 0.5, 1.0);
        }
        if let Some(sound) = middle {
            self.audio.play(sound, at, 0.5, 1.0);
        }
        let charged = stack.data().is_some_and(|d| !d.charged.is_empty());
        if now >= 1.0 && !charged {
            // tryLoadProjectiles / ProjectileWeaponItem.draw.
            let Some(ammo) = self.get_projectile(stack) else {
                return;
            };
            // `Enchantment.entityContext`: ORIGIN is the player's position.
            let origin = self
                .player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z]);
            let Some(player) = self.player.as_mut() else {
                return;
            };
            let ctx = EffectContext {
                this: Some("minecraft:player"),
                origin,
                ..Default::default()
            };
            let shots = enchantments.modify_entity_value(
                stack,
                "minecraft:projectile_count",
                &ctx,
                &mut self.world.random,
                &mut player.random,
                1.0,
            ) as i32;
            let shots = shots.min(MAX_CHARGED_PROJECTILES);
            if shots <= 0 {
                return;
            }
            // `ProjectileWeaponItem.draw`'s `useAmmo` for the first loaded
            // projectile: `processAmmoUse` over 1 (0 for creative), never for
            // the extra multishot ones. Over the ammo stack's count it
            // returns empty; 0 loads an intangible count-1 copy and uses no
            // ammo; any other amount goes through `split(amount)` — the
            // loaded stack carries the amount, and a negative split's copy
            // is discarded while its `shrink(amount)` grows the stack —
            // except i32::MIN, whose wrapping negation in vanilla
            // `grow(-amount)` stays i32::MIN and empties the stack instead.
            let ammo_use = if self.creative {
                0
            } else {
                self.process_ammo_use(stack, &ammo.stack)
            };
            let ammo_count = i32::try_from(ammo.stack.count).unwrap_or(i32::MAX);
            let first_empty = ammo_use < 0 || ammo_use > ammo_count;
            if !self.creative
                && let Some(i) = ammo.slot
            {
                let cell = self.stack_in_mut(i);
                if let Some(s) = cell.as_mut() {
                    if ammo_use > 0 && !first_empty {
                        s.count = s.count.saturating_sub(ammo_use as u32);
                        if s.count == 0 {
                            *cell = None;
                        }
                    } else if ammo_use < 0 {
                        s.count = if ammo_use == i32::MIN {
                            0
                        } else {
                            s.count.saturating_add(ammo_use.unsigned_abs())
                        };
                        if s.count == 0 {
                            *cell = None;
                        }
                    }
                }
            }
            let ammo = ammo.stack;
            let mut drawn = Vec::with_capacity(shots as usize);
            if !first_empty {
                drawn.push(horizon_client::arrows::drawn_ammo_with_count(
                    &ammo,
                    if ammo_use > 0 { ammo_use as u32 } else { 1 },
                    ammo_use == 0,
                ));
            }
            drawn.extend(
                (1..shots as usize).map(|_| horizon_client::arrows::drawn_ammo(&ammo, true)),
            );
            if drawn.is_empty() {
                // `tryLoadProjectiles`: an empty draw loads nothing and the
                // end sound does not play.
                return;
            }
            if let Some(bow) = self.stack_in_mut(slot).as_mut() {
                bow.data_mut().charged = drawn;
            }
            if let Some(end) = sounds[2] {
                let pitch = 1.0 / (self.world.random.next_float() * 0.5 + 1.0) + 0.2;
                self.audio.play(end, at, 1.0, pitch);
            }
        }
    }
    /// `CrossbowItem.performShooting`, including `CrossbowItem.shootProjectile`
    /// for the untargeted shots a player fires.
    fn shoot_crossbow(&mut self) {
        let Some(eye) = self.eye_position() else {
            return;
        };
        let Some(bow) = self.held_mut().as_mut() else {
            return;
        };
        let charged = std::mem::take(&mut bow.data_mut().charged);
        bow.tidy();
        let weapon = bow.clone();
        let enchantments = self.item_enchantments().clone();
        // `Enchantment.entityContext`: ORIGIN is the player's position.
        let origin = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        let Some(player) = self.player.as_mut() else {
            return;
        };
        let ctx = EffectContext {
            this: Some("minecraft:player"),
            origin,
            ..Default::default()
        };
        let spread = enchantments
            .modify_entity_value(
                &weapon,
                "minecraft:projectile_spread",
                &ctx,
                &mut self.world.random,
                &mut player.random,
                0.0,
            )
            .max(0.0);
        let count = charged.len();
        // getShootingPower: a rocket among them slows every shot.
        let power = if charged.iter().any(|s| &*s.item == FIREWORK_ROCKET) {
            1.6
        } else {
            3.15
        };
        // ProjectileWeaponItem.shoot: alternate across the centre, with a
        // half-step offset for an even number of projectiles.
        let step = if count > 1 {
            2.0 * spread / (count - 1) as f32
        } else {
            0.0
        };
        let offset = (count.saturating_sub(1) % 2) as f32 * step / 2.0;
        let mut direction = 1.0;
        let view = pick_view_vector(self.yaw, self.pitch).map(|v| v as f32);
        let up = pick_view_vector(self.yaw, self.pitch - 90.0);
        let mut broke = false;
        for (index, ammo) in charged.iter().enumerate() {
            let angle = offset + direction * index.div_ceil(2) as f32 * step;
            direction = -direction;
            let dir = shot_direction(view, up, angle);
            // createProjectile: a rocket shot at an angle from 0.15 under the
            // eyes, spread by its own random; three durability.
            let rocket = &*ammo.item == FIREWORK_ROCKET;
            if rocket {
                let at = Vec3::new(eye[0], eye[1] - f64::from(0.15f32), eye[2]);
                // Its first tick posts the shot (Projectile.tick).
                self.launch_angled_rocket(at, ammo, Some(Who::Player), |own| {
                    Projectile::movement_to_shoot(own, dir, power, 1.0)
                });
            }
            if !rocket {
                // AbstractArrow's constructor evaluates piercing for this arrow,
                // with one of the loaded stack as the ammo (`ArrowItem.createArrow`).
                let one = Self::one_of(ammo);
                let ctx = EffectContext {
                    tool: Some(&one),
                    items: Some(world_items!(self)),
                    ..Default::default()
                };
                let pierce = enchantments
                    .modify_value(
                        Some(&weapon),
                        "minecraft:projectile_piercing",
                        &ctx,
                        &mut self.world.random,
                        0.0,
                    )
                    .clamp(0.0, 127.0) as u8;
                let effect = super::dispenser::tipped_effect(ammo).or_else(|| {
                    (&*ammo.item == "minecraft:spectral_arrow")
                        .then_some(("minecraft:glowing", 200))
                });
                let kind = ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: true,
                    effect,
                };
                let mut arrow = Projectile::new(
                    kind,
                    // AbstractArrow(type, owner, level, ...): getEyeY() - 0.1F.
                    Vec3::new(eye[0], eye[1] - f64::from(0.1_f32), eye[2]),
                    Some(Who::Player),
                );
                arrow.set_arrow_item(ammo);
                if let Some(a) = arrow.arrow.as_mut() {
                    a.set_owner(Some(Who::Player));
                    a.fired_from_weapon = Some(weapon.clone());
                    a.crossbow_hit_sound = true;
                    a.pierce = pierce;
                }
                // Flame: `spawn_projectile` runs EnchantmentHelper.onProjectileSpawned
                // for the weapon the arrow was fired from.
                arrow.shoot_own(dir, power, 1.0);
                self.spawn_projectile(arrow, ammo);
                let (player, name, projectile) = (
                    horizon_client::lan::playerdata::ints_uuid(self.acting_player_uuid()),
                    self.acting_player_name().to_owned(),
                    self.next_entity,
                );
                self.native_entity_shoot_bow(player, &name, projectile, power as f32);
            }
            // Ordinary arrows post from ArrowState on their first tick.
            let pitch = if index == 0 {
                1.0
            } else {
                let high = index & 1 == 1;
                let draw = self.player.as_mut().map_or(0.0, |p| p.random.next_float());
                1.0 / (draw * 0.5 + 1.8) + if high { 0.63 } else { 0.43 }
            };
            // CrossbowItem.performShooting: at the shooter's getX/Y/Z (feet).
            let feet = self
                .player
                .as_ref()
                .map_or(eye, |pl| [pl.position.x, pl.position.y, pl.position.z]);
            self.audio
                .play("minecraft:item.crossbow.shoot", Some(feet), 1.0, pitch);
            // ProjectileWeaponItem.shoot: stop the volley when durability
            // breaks the held crossbow, as release_bow already does.
            let was_held = self.held().is_some();
            self.damage_held(if rocket { 3 } else { 1 });
            if was_held && self.held().is_none() {
                broke = true;
                break;
            }
        }
        // CrossbowItem.performShooting: SHOT_CROSSBOW with the crossbow, which
        // is an empty stack (no match) when the shots broke it. The used
        // statistic reads the weapon's item after the volley on the same
        // stack, so a volley that broke it counts for air, the emptied
        // stack's item, and an intact volley counts for the crossbow.
        if let Some(stack) = self.held().cloned() {
            self.trigger_item("minecraft:shot_crossbow", &stack);
        }
        self.award_stat(
            "used",
            if broke { "minecraft:air" } else { &weapon.item },
            1,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multishot_rotates_the_float_view_around_the_table_up_vector() {
        let view = pick_view_vector(37.42, -16.72).map(|v| v as f32);
        let up = pick_view_vector(37.42, -16.72 - 90.0);
        // 26.4 Entity.calculateViewVector and JOML 1.10.9 Vector3f.rotate.
        for (angle, expected) in [
            (0.0, [-0.5819517_f32, 0.28771475, 0.7606264]),
            (10.0, [-0.43519765, 0.28334376, 0.85458726]),
            (-10.0, [-0.71102345, 0.28334373, 0.6435543]),
        ] {
            assert_eq!(shot_direction(view, up, angle), expected.map(f64::from));
        }
    }

    #[test]
    fn crossbow_charge_and_sounds_use_a_custom_enchantment() {
        let id = "test:crossbow_charge";
        let definition = serde_json::json!({"effects": {
            "minecraft:crossbow_charge_time": {
                "type": "minecraft:set",
                "value": {"type": "minecraft:lookup", "values": [0.125, 0.025], "fallback": 0.025}
            },
            "minecraft:crossbow_charging_sounds": [
                {"start": "minecraft:item.crossbow.quick_charge_1"},
                {"end": "minecraft:item.crossbow.loading_end"}
            ]
        }});
        let enchantments = Enchantments::default()
            .with_entries([(id, &definition)])
            .unwrap()
            .unwrap();
        let mut stack = ItemStack::new(CROSSBOW, 1);
        let mut random = EntityRandom::own(horizon_core::random::LegacyRandom::new(17));

        stack.data_mut().enchantments.push((id.into(), 1));
        assert_eq!(Game::charge_ticks(&enchantments, &stack, &mut random), 2);
        assert_eq!(
            Game::charging_sounds(&enchantments, &stack),
            [Some("minecraft:item.crossbow.quick_charge_1"), None, None]
        );

        stack.data_mut().enchantments[0].1 = 2;
        assert_eq!(Game::charge_ticks(&enchantments, &stack, &mut random), 0);
        assert_eq!(
            Game::charging_sounds(&enchantments, &stack),
            [None, None, Some("minecraft:item.crossbow.loading_end")]
        );
    }

    /// A game on the prepared resources with a creative player.
    fn game_with_player<'a>(
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
        root: &std::path::Path,
    ) -> (Game<'a>, [f64; 3]) {
        use crate::game::{Audio, Options, Progress, Settings, load_resources};
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
            Vec::new(),
            None,
            root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.to_path_buf();
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let res = resources.insert(loaded.resources);
        let mut game = Game::new(
            res,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                (root).to_path_buf(),
            )),
            None,
        )
        .unwrap();
        game.creative = true;
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(10.5, 64.0, -3.25),
            )
            .unwrap(),
        );
        let p = game.player.as_ref().expect("a player").position;
        game.audio.capture = Some(Vec::new());
        (game, [p.x, p.y, p.z])
    }

    /// `BowItem.releaseUsing` and `CrossbowItem.performShooting` play the shot
    /// with no player at the shooter's `getX/Y/Z`, the feet. At the eye, a
    /// source a few cm from the listener pans hard to one ear while strafing
    /// (#8448).
    #[test]
    #[ignore = "daily"]
    fn bow_and_crossbow_shots_sound_at_the_feet_not_the_eye() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let (mut game, feet) = game_with_player(&mut resources, &root);
        let eye = game.eye_position().unwrap();
        assert_ne!(eye, feet);

        let bow = ItemStack::new("minecraft:bow", 1);
        game.release_bow(&bow, 20);
        let shot = game.audio.capture.take().unwrap_or_default();
        let at: Vec<_> = shot
            .iter()
            .filter(|s| s.event == "minecraft:entity.arrow.shoot")
            .map(|s| s.position)
            .collect();
        assert_eq!(at, vec![feet]);

        game.audio.capture = Some(Vec::new());
        let mut crossbow = ItemStack::new("minecraft:crossbow", 1);
        crossbow.data_mut().charged = vec![ItemStack::new(ARROW, 1)];
        *game.held_mut() = Some(crossbow);
        game.shoot_crossbow();
        let shot = game.audio.capture.take().unwrap_or_default();
        let at: Vec<_> = shot
            .iter()
            .filter(|s| s.event == "minecraft:item.crossbow.shoot")
            .map(|s| s.position)
            .collect();
        assert_eq!(at, vec![feet]);
    }

    /// `CrossbowItem.performShooting` reads the used statistic's item from
    /// the weapon stack after the volley: a volley that breaks the crossbow
    /// empties the stack, whose item is air, so the use counts for air; an
    /// intact volley counts for the crossbow.
    #[test]
    #[ignore = "daily"]
    fn crossbow_volleys_award_the_used_statistic_for_the_post_volley_stack() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let (mut game, _) = game_with_player(&mut resources, &root);
        game.creative = false;
        let max_damage = game.items().get(CROSSBOW).unwrap().max_damage;
        assert_eq!(game.stats.get("used", CROSSBOW), 0);
        assert_eq!(game.stats.get("used", "minecraft:air"), 0);

        let mut crossbow = ItemStack::new(CROSSBOW, 1);
        crossbow.damage = max_damage - 1;
        crossbow.data_mut().charged = vec![ItemStack::new(ARROW, 1)];
        *game.held_mut() = Some(crossbow);
        game.shoot_crossbow();
        assert!(game.held().is_none());
        assert_eq!(game.stats.get("used", CROSSBOW), 0);
        assert_eq!(game.stats.get("used", "minecraft:air"), 1);

        let mut crossbow = ItemStack::new(CROSSBOW, 1);
        crossbow.data_mut().charged = vec![ItemStack::new(ARROW, 1)];
        *game.held_mut() = Some(crossbow);
        game.shoot_crossbow();
        assert!(game.held().is_some());
        assert_eq!(game.stats.get("used", CROSSBOW), 1);
        assert_eq!(game.stats.get("used", "minecraft:air"), 1);
    }

    /// `CrossbowItem.tryLoadProjectiles`, through the game's `CrossbowLoad`
    /// handling (`mob_crossbow_ammo`): the loaded arrow lands on the crossbow
    /// in the weapon-holding hand — the off hand here — never on the
    /// main-hand sword; and an empty main hand still loads, so the
    /// loading-end sound (gated on the return value) still plays.
    #[test]
    #[ignore = "daily"]
    fn a_mob_loads_its_offhand_crossbow_not_its_main_hand() {
        use horizon_client::mobs::Mob;
        let offhand = horizon_items::equipment::OFFHAND;
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        let pillager = game
            .res
            .mob_types()
            .get("minecraft:pillager")
            .unwrap()
            .clone();
        let mut mob = Mob::new(42, pillager, Vec3::ZERO, 0.0);
        mob.extra
            .set_main_hand_stack(Some(ItemStack::new("minecraft:iron_sword", 1)));
        mob.extra
            .set_slot_stack(offhand, Some(ItemStack::new(CROSSBOW, 1)));
        game.mobs.push(mob);
        let weapon = ItemStack::new(CROSSBOW, 1);
        assert!(
            game.mob_crossbow_ammo(42, &weapon),
            "off-hand crossbow loaded"
        );
        let mob = game.mobs.iter().find(|m| m.id == 42).unwrap();
        let charged = &mob
            .extra
            .slot_stack(offhand)
            .unwrap()
            .data()
            .unwrap()
            .charged;
        assert_eq!(charged.len(), 1);
        assert_eq!(&*charged[0].item, ARROW);
        let main = mob.extra.main_hand_stack().unwrap();
        assert_eq!(&*main.item, "minecraft:iron_sword");
        assert!(
            main.data().is_none_or(|d| d.charged.is_empty()),
            "the sword carries no loaded arrow"
        );

        // Empty main hand: still loads from the off hand.
        let mob = game.mobs.iter_mut().find(|m| m.id == 42).unwrap();
        mob.extra.set_main_hand_stack(None);
        mob.extra
            .set_slot_stack(offhand, Some(ItemStack::new(CROSSBOW, 1)));
        assert!(
            game.mob_crossbow_ammo(42, &weapon),
            "an empty main hand still loads (and sounds)"
        );
        let mob = game.mobs.iter().find(|m| m.id == 42).unwrap();
        assert_eq!(
            mob.extra
                .slot_stack(offhand)
                .unwrap()
                .data()
                .unwrap()
                .charged
                .len(),
            1
        );
        assert!(mob.extra.main_hand_stack().is_none());
    }

    /// `AbstractArrow(type, owner, level, ...)` and
    /// `ThrowableItemProjectile(type, owner, level, stack)` start a player's
    /// projectile at `getEyeY() - 0.1F`: the float widens to
    /// 0.10000000149011612, not the double 0.1 (#20691). Bow and crossbow
    /// arrows, the trident and every thrown item share the two constructors.
    #[test]
    #[ignore = "daily"]
    fn a_players_projectiles_start_a_widened_float_tenth_below_the_eye() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let (mut game, _) = game_with_player(&mut resources, &root);
        let eye = game.eye_position().unwrap();
        let start = eye[1] - 0.10000000149011612;
        let mut starts = Vec::new();
        let last = |game: &Game<'_>| game.creatures.projectiles.last().unwrap().position.y;

        game.release_bow(&ItemStack::new("minecraft:bow", 1), 20);
        starts.push(("bow", last(&game)));

        let mut crossbow = ItemStack::new(CROSSBOW, 1);
        crossbow.data_mut().charged = vec![ItemStack::new(ARROW, 1)];
        *game.held_mut() = Some(crossbow);
        game.shoot_crossbow();
        starts.push(("crossbow", last(&game)));

        for item in [
            "minecraft:snowball",
            "minecraft:egg",
            "minecraft:ender_pearl",
        ] {
            let stack = ItemStack::new(item, 1);
            *game.held_mut() = Some(stack.clone());
            assert!(game.throw_item(&stack).unwrap(), "{item}");
            starts.push((item, last(&game)));
        }
        for item in ["minecraft:splash_potion", "minecraft:experience_bottle"] {
            let stack = ItemStack::new(item, 1);
            *game.held_mut() = Some(stack.clone());
            assert!(game.use_potion_item(&stack).unwrap(), "{item}");
            starts.push((item, last(&game)));
        }

        *game.held_mut() = Some(ItemStack::new("minecraft:trident", 1));
        game.release_trident(20);
        starts.push(("trident", game.tridents.last().unwrap().position.y));

        for (what, y) in starts {
            assert_eq!(y, start, "{what}");
        }
    }

    /// `Projectile.applyOnProjectileSpawned` runs `EnchantmentHelper.onProjectileSpawned`
    /// for the weapon an arrow is fired from, bow or crossbow, so a Flame
    /// crossbow shoots burning arrows: Flame's `Ignite(constant(100))` is 100
    /// seconds, 2000 ticks, on every arrow of a Multishot volley (#10482).
    #[test]
    #[ignore = "daily"]
    fn a_flame_crossbow_shoots_burning_arrows() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let (mut game, _) = game_with_player(&mut resources, &root);
        // Shoots a crossbow with `enchantments` and one arrow loaded per shot,
        // and returns how long each new arrow burns for.
        let mut shoot = |enchantments: &[&str], shots: usize| -> Vec<i32> {
            let mut crossbow = ItemStack::new(CROSSBOW, 1);
            for id in enchantments {
                crossbow.enchant(id, 1);
            }
            crossbow.data_mut().charged = vec![ItemStack::new(ARROW, 1); shots];
            *game.held_mut() = Some(crossbow);
            let before = game.creatures.projectiles.len();
            game.shoot_crossbow();
            game.creatures.projectiles[before..]
                .iter()
                .map(|p| p.arrow.as_ref().expect("an arrow").fire_ticks)
                .collect()
        };
        assert_eq!(shoot(&[], 1), vec![0]);
        assert_eq!(shoot(&["minecraft:flame"], 1), vec![2000]);
        assert_eq!(
            shoot(&["minecraft:flame", "minecraft:multishot"], 3),
            vec![2000; 3]
        );
    }

    /// A charge that crosses a point between two ticks plays that point's
    /// sound, and one a mod's tick jumps over (`native_living_entity_use_item_tick`
    /// cutting the ticks left) still plays every point it passed, as
    /// `CrossbowItem.onUseTick`'s two flags do.
    #[test]
    fn a_jumped_charge_still_plays_the_loading_sounds_it_passed() {
        let sounds = [
            Some("minecraft:item.crossbow.loading_start"),
            Some("minecraft:item.crossbow.loading_middle"),
            Some("minecraft:item.crossbow.loading_end"),
        ];
        // Each step: the charge and the sounds it plays, from the flags the
        // step before left.
        let mut played = [false; 2];
        let mut step = |charge: f32| {
            let (next, start, middle) = charge_sounds(charge, played, sounds);
            played = next;
            [start, middle]
        };
        assert_eq!(step(0.1), [None, None]);
        assert_eq!(step(0.25), [sounds[0], None]);
        assert_eq!(step(0.25), [None, None]);
        assert_eq!(step(0.55), [None, sounds[1]]);
        assert_eq!(step(1.0), [None, None]);
        // A charge below the first point is a new charge: both sound again.
        assert_eq!(step(0.1), [None, None]);
        assert_eq!(step(0.6), [sounds[0], sounds[1]]);
        // One tick from the start past every point, as a mod's tick makes it.
        assert_eq!(step(0.1), [None, None]);
        assert_eq!(step(0.9), [sounds[0], sounds[1]]);
        // Quick Charge 1 and up have no middle sound.
        let quick = [sounds[0], None, sounds[2]];
        assert_eq!(
            charge_sounds(0.9, [false; 2], quick),
            ([true, true], sounds[0], None)
        );
    }

    #[test]
    fn held_projectiles_come_before_the_inventory() {
        let stack = |item: &str| Some(ItemStack::new(item, 1));
        // The vanilla `#minecraft:arrows` the ammo rules ask for.
        let items = Items::for_tests(std::collections::HashMap::from([(
            "minecraft:arrows".to_owned(),
            [
                "minecraft:arrow",
                "minecraft:spectral_arrow",
                "minecraft:tipped_arrow",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        )]));
        let (crossbow, rocket, arrow) = (
            stack(CROSSBOW),
            stack(FIREWORK_ROCKET),
            stack("minecraft:arrow"),
        );
        let mut inventory = vec![None; 36];
        inventory[5] = arrow.clone();
        // The weapon in hotbar slot 0, `off` in the off hand.
        let slot = |weapon, off: &Option<ItemStack>, inventory: &[Option<ItemStack>]| {
            let hands = [(OFFHAND_SLOT, off.as_ref()), (0, crossbow.as_ref())];
            projectile_slot(weapon, hands, inventory, &items)
        };
        // The off hand's rocket loads a crossbow; a bow only takes arrows.
        assert_eq!(slot(CROSSBOW, &rocket, &inventory), Some(OFFHAND_SLOT));
        assert_eq!(slot("minecraft:bow", &rocket, &inventory), Some(5));
        assert_eq!(
            slot("minecraft:bow", &arrow, &inventory),
            Some(OFFHAND_SLOT)
        );
        assert_eq!(slot(CROSSBOW, &None, &inventory), Some(5));
        // A rocket in the inventory is not ammo.
        inventory[5] = rocket.clone();
        assert_eq!(slot(CROSSBOW, &None, &inventory), None);
        // The main hand's rocket, with the crossbow in the off hand.
        let hands = [(OFFHAND_SLOT, crossbow.as_ref()), (3, rocket.as_ref())];
        assert_eq!(
            projectile_slot(CROSSBOW, hands, &inventory, &items),
            Some(3)
        );

        // Spectral and tipped arrows in off hand or inventory are recognized.
        let spectral = stack("minecraft:spectral_arrow");
        let tipped = stack("minecraft:tipped_arrow");
        inventory[7] = spectral.clone();
        assert_eq!(slot("minecraft:bow", &None, &inventory), Some(7));
        assert_eq!(
            slot("minecraft:bow", &tipped, &inventory),
            Some(OFFHAND_SLOT)
        );
        inventory[7] = None;
        assert_eq!(slot("minecraft:bow", &None, &inventory), None);
    }

    /// A survival game on the prepared resources whose active enchantment
    /// table also defines `ammo_test:<name>` for each `(name, effects)`
    /// data pack enchantment, staged from a temporary world data pack.
    fn with_ammo_enchantments(
        defs: &[(&str, &serde_json::Value)],
        test: impl FnOnce(&mut Game<'_>),
    ) {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let (mut game, _) = game_with_player(&mut resources, &root);
        game.creative = false;
        let world = tempfile::tempdir().unwrap();
        let pack = world.path().join("datapacks/ammo");
        let definitions = pack.join("data/ammo_test/enchantment");
        std::fs::create_dir_all(&definitions).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"ammo_use fixture"}}"#,
        )
        .unwrap();
        std::fs::write(
            world.path().join("datapacks.json"),
            r#"{"enabled":["file/ammo"],"disabled":[]}"#,
        )
        .unwrap();
        for (name, effects) in defs {
            let definition = serde_json::json!({
                "description": "fixture", "supported_items": "#minecraft:enchantable/crossbow",
                "weight": 1, "max_level": 3,
                "min_cost": {"base": 1, "per_level_above_first": 0},
                "max_cost": {"base": 1, "per_level_above_first": 0},
                "anvil_cost": 1, "slots": ["mainhand"],
                "effects": effects,
            });
            std::fs::write(
                definitions.join(format!("{name}.json")),
                serde_json::to_vec(&definition).unwrap(),
            )
            .unwrap();
        }
        game.world_root = world.path().to_path_buf();
        let stack = game.reload_datapacks(false, &[]).unwrap();
        let resources_root = game.options.resources.clone();
        game.world_tables = game
            .stage_world_tables(&stack, false, &resources_root)
            .unwrap()
            .0;
        for (name, _) in defs {
            assert!(
                game.stations()
                    .enchantments
                    .get(&format!("ammo_test:{name}"))
                    .is_some(),
                "{name} did not load"
            );
        }
        test(&mut game);
    }

    /// `ProjectileWeaponItem.draw`'s `useAmmo` at load: the crossbow's
    /// `ammo_use` decides the first loaded arrow. Infinity's set 0 loads it
    /// intangible and uses no arrow; without it, loading uses one tangible
    /// arrow.
    #[test]
    #[ignore = "daily"]
    fn crossbow_loading_uses_the_ammo_use_amount() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let (mut game, _) = game_with_player(&mut resources, &root);
        game.creative = false;
        let load = |game: &mut Game<'_>, infinity: bool| {
            let mut crossbow = ItemStack::new(CROSSBOW, 1);
            if infinity {
                crossbow.enchant("minecraft:infinity", 1);
            }
            *game.held_mut() = Some(crossbow.clone());
            game.inventory[9] = Some(ItemStack::new(ARROW, 2));
            if game.use_crossbow(&crossbow) {
                game.tick_crossbow(game.selected, 30, &crossbow);
            }
            let charged = game
                .held()
                .and_then(|held| held.data())
                .map(|d| d.charged.clone())
                .unwrap_or_default();
            let arrows = game.inventory[9].as_ref().map(|s| s.count);
            (charged, arrows)
        };
        let (charged, arrows) = load(&mut game, true);
        assert_eq!(arrows, Some(2), "Infinity loads without using an arrow");
        assert_eq!(charged.len(), 1, "one arrow is loaded");
        assert!(
            charged[0]
                .data()
                .is_some_and(|d| d.other(horizon_client::arrows::INTANGIBLE).is_some()),
            "the loaded arrow is intangible"
        );
        let (charged, arrows) = load(&mut game, false);
        assert_eq!(arrows, Some(1), "a plain crossbow uses one arrow to load");
        assert_eq!(charged.len(), 1);
        assert!(
            charged[0]
                .data()
                .is_none_or(|d| d.other(horizon_client::arrows::INTANGIBLE).is_none()),
            "the loaded arrow is tangible"
        );
    }

    /// `AbstractArrow`'s constructor hands one of the loaded stack to the crossbow's
    /// `projectile_piercing` requirements.
    #[test]
    #[ignore = "daily"]
    fn a_crossbows_piercing_requirement_sees_the_loaded_arrow() {
        let named = serde_json::json!({"minecraft:projectile_piercing": [{
            "effect": {"type": "minecraft:add", "value": 4},
            "requirements": {"type": "minecraft:match_tool", "predicate": {
                "items": "minecraft:arrow", "count": 1, "components": {"minecraft:custom_name": "Keep"}}},
        }]});
        with_ammo_enchantments(&[("named", &named)], |game| {
            for (name, count, pierce) in [("Keep", 1, 4), ("Keep", 2, 4), ("Other", 1, 0)] {
                let arrow = serde_json::json!({
                    "id": ARROW, "count": count, "components": {"minecraft:custom_name": name}});
                let mut crossbow = ItemStack::new(CROSSBOW, 1);
                crossbow.enchant("ammo_test:named", 1);
                crossbow.data_mut().charged =
                    vec![horizon_client::item_data::stack_from_hover(&arrow).unwrap()];
                *game.held_mut() = Some(crossbow);
                let before = game.creatures.projectiles.len();
                game.shoot_crossbow();
                let arrow = game.creatures.projectiles[before..].first().unwrap();
                assert_eq!(
                    arrow.arrow.as_ref().unwrap().pierce,
                    pierce,
                    "{name} {count}"
                );
            }
        });
    }

    /// `ProjectileWeaponItem.useAmmo`'s `split(amount)` at load: an
    /// `ammo_use` of 2 uses two arrows and the loaded stack carries both;
    /// a negative `ammo_use`'s split copy is discarded (only the
    /// forced-infinite multishot extras load) while `shrink(negative)`
    /// grows the source stack by the amount.
    #[test]
    #[ignore = "daily"]
    fn crossbow_loading_splits_two_arrows_and_grows_on_a_negative_ammo_use() {
        let two = serde_json::json!({"minecraft:ammo_use":[{
            "effect": {"type": "minecraft:set", "value": 2.0}
        }]});
        let negative = serde_json::json!({"minecraft:ammo_use":[{
            "effect": {"type": "minecraft:set", "value": -2.0}
        }]});
        with_ammo_enchantments(&[("two", &two), ("negative", &negative)], |game| {
            let load = |game: &mut Game<'_>, enchantments: &[(&str, u32)], arrows: u32| {
                let mut crossbow = ItemStack::new(CROSSBOW, 1);
                for (id, level) in enchantments {
                    crossbow.enchant(id, *level);
                }
                *game.held_mut() = Some(crossbow.clone());
                game.inventory[9] = Some(ItemStack::new(ARROW, arrows));
                if game.use_crossbow(&crossbow) {
                    game.tick_crossbow(game.selected, 30, &crossbow);
                }
                let charged = game
                    .held()
                    .and_then(|held| held.data())
                    .map(|d| d.charged.clone())
                    .unwrap_or_default();
                let left = game.inventory[9].as_ref().map(|s| s.count);
                (charged, left)
            };
            let (charged, left) = load(game, &[("ammo_test:two", 1)], 4);
            assert_eq!(left, Some(2), "two arrows are used to load");
            assert_eq!(charged.len(), 1, "one stack is loaded");
            assert_eq!(charged[0].count, 2, "split(2) is the charged stack");
            assert!(
                charged[0]
                    .data()
                    .is_none_or(|d| d.other(horizon_client::arrows::INTANGIBLE).is_none()),
                "the loaded stack is tangible"
            );
            let (charged, left) = load(
                game,
                &[("ammo_test:negative", 1), ("minecraft:multishot", 1)],
                3,
            );
            assert_eq!(left, Some(5), "shrink(-2) grows the stack from 3 to 5");
            assert_eq!(
                charged.len(),
                2,
                "the negative first split is discarded; the extras load"
            );
            assert!(
                charged.iter().all(|s| {
                    s.count == 1
                        && s.data()
                            .is_some_and(|d| d.other(horizon_client::arrows::INTANGIBLE).is_some())
                }),
                "the loaded extras are intangible count-1 copies: {charged:?}"
            );
        });
    }

    /// `LivingEntity.releaseUsingItem` re-ticks a `useOnRelease` item once
    /// (`updatingUsingItem`) after `releaseUsing` and before the use stops:
    /// a crossbow let go at 13 of its 25 charge ticks (past the middle
    /// point, 0.5) still plays the middle loading sound on the release
    /// tick, and one let go at 25 loads its arrow on that tick.
    #[test]
    #[ignore = "daily"]
    fn releasing_a_crossbow_ticks_its_use_once_more() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let (mut game, _) = game_with_player(&mut resources, &root);
        let slot = game.selected;
        *game.held_mut() = Some(ItemStack::new(CROSSBOW, 1));
        game.inventory[1] = Some(ItemStack::new(ARROW, 1));
        assert!(game.start_using_item());
        // Tick the charge up to the tick before the middle point (12/25).
        for ticks in 0..13 {
            let stack = game.held().cloned().unwrap();
            game.tick_crossbow(slot, ticks, &stack);
        }
        game.audio.capture.as_mut().unwrap().clear();
        let stack = game.held().cloned().unwrap();
        game.release_used_item(slot, &stack, 13, false);
        let heard: Vec<&str> = game
            .audio
            .capture
            .as_ref()
            .unwrap()
            .iter()
            .map(|s| s.event.as_str())
            .collect();
        assert!(
            heard.contains(&"minecraft:item.crossbow.loading_middle"),
            "{heard:?}"
        );
        assert_eq!(game.using, None, "the release tick ends the use");

        // A fresh charge let go exactly at the charge time loads on the
        // release tick.
        *game.held_mut() = Some(ItemStack::new(CROSSBOW, 1));
        assert!(game.start_using_item());
        for ticks in 0..25 {
            let stack = game.held().cloned().unwrap();
            game.tick_crossbow(slot, ticks, &stack);
        }
        assert!(
            game.held()
                .and_then(|s| s.data())
                .is_none_or(|d| d.charged.is_empty()),
            "not loaded yet"
        );
        game.audio.capture.as_mut().unwrap().clear();
        let stack = game.held().cloned().unwrap();
        game.release_used_item(slot, &stack, 25, false);
        let held = game.held().expect("the crossbow stays held");
        assert_eq!(
            held.data().map(|d| d.charged.len()),
            Some(1),
            "loaded on the release tick"
        );
        let heard: Vec<&str> = game
            .audio
            .capture
            .as_ref()
            .unwrap()
            .iter()
            .map(|s| s.event.as_str())
            .collect();
        assert!(
            heard.contains(&"minecraft:item.crossbow.loading_end"),
            "{heard:?}"
        );
        assert_eq!(game.using, None);
    }
}
